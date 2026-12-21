mod text;

use std::fmt;

use anyhow::Context;
use sqlx::{PgConnection, PgPool, migrate::MigrateError};
use uuid::Uuid;
use voice_protocol::{Channel, ChannelKind, Membership};

use crate::secret::Digest;

pub(crate) use text::TextError;

pub(crate) struct Store(PgPool);

pub(crate) struct HomeContents {
    pub(crate) membership: Membership,
    pub(crate) channels: Vec<Channel>,
}

pub(crate) enum MembershipAccess<T> {
    Active(T),
    Unknown,
    Removed,
}

pub(crate) enum JoinError {
    InviteUnusable,
    NameTaken,
    Database(DatabaseError),
}

impl From<sqlx::Error> for JoinError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error.into())
    }
}

impl Store {
    pub(crate) async fn connect(url: &str) -> anyhow::Result<Self> {
        let pool = PgPool::connect(url)
            .await
            .map_err(DatabaseError::from)
            .context("Could not connect to PostgreSQL using DATABASE_URL")?;
        sqlx::migrate!()
            .run(&pool)
            .await
            .map_err(|error| match error {
                MigrateError::Execute(error) => DatabaseError::from(error).into(),
                MigrateError::ExecuteMigration(error, version) => {
                    anyhow::Error::new(DatabaseError::from(error))
                        .context(format!("Database migration {version}"))
                }
                error => anyhow::Error::new(error),
            })
            .context("Could not apply database migrations")?;
        Ok(Self(pool))
    }

    pub(crate) async fn create_invite(
        &self,
        digest: &Digest,
        hours: i32,
    ) -> Result<Uuid, DatabaseError> {
        Ok(sqlx::query_scalar(
            "INSERT INTO invites (code_digest, expires_at)
             VALUES ($1, statement_timestamp() + make_interval(hours => $2))
             RETURNING id",
        )
        .bind(digest.as_slice())
        .bind(hours)
        .fetch_one(&self.0)
        .await?)
    }

    pub(crate) async fn revoke_invite(&self, id: Uuid) -> Result<bool, DatabaseError> {
        let result = sqlx::query(
            "UPDATE invites SET revoked_at = statement_timestamp()
             WHERE id = $1 AND revoked_at IS NULL AND redeemed_at IS NULL",
        )
        .bind(id)
        .execute(&self.0)
        .await?;
        Ok(result.rows_affected() != 0)
    }

    pub(crate) async fn list_members(&self) -> Result<Vec<Membership>, DatabaseError> {
        Ok(sqlx::query_as::<_, (Uuid, String)>(
            "SELECT id, display_name FROM memberships
             WHERE removed_at IS NULL ORDER BY display_name_key",
        )
        .fetch_all(&self.0)
        .await?
        .into_iter()
        .map(|(id, display_name)| membership(id, display_name))
        .collect())
    }

    pub(crate) async fn remove_member(&self, id: Uuid) -> Result<bool, DatabaseError> {
        let result = sqlx::query(
            "UPDATE memberships SET removed_at = statement_timestamp()
             WHERE id = $1 AND removed_at IS NULL",
        )
        .bind(id)
        .execute(&self.0)
        .await?;
        Ok(result.rows_affected() != 0)
    }

    pub(crate) async fn join(
        &self,
        invite_digest: &Digest,
        token_digest: &Digest,
        display_name: String,
        display_name_key: &str,
    ) -> Result<HomeContents, JoinError> {
        let mut transaction = self.0.begin().await?;
        // Hold the invite row through admission so another join or a host revocation cannot win too.
        let invite_id = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM invites
             WHERE code_digest = $1 AND revoked_at IS NULL AND redeemed_at IS NULL
               AND expires_at > statement_timestamp()
             FOR UPDATE",
        )
        .bind(invite_digest.as_slice())
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(JoinError::InviteUnusable)?;

        let id = sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO memberships (invite_id, token_digest, display_name, display_name_key)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (display_name_key) WHERE removed_at IS NULL DO NOTHING
             RETURNING id",
        )
        .bind(invite_id)
        .bind(token_digest.as_slice())
        .bind(&display_name)
        .bind(display_name_key)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(JoinError::NameTaken)?;
        let channels = channels(&mut transaction).await?;

        // The name insert can wait for competing transactions. Check expiry again using the
        // database clock before committing; failure rolls back the new membership as well.
        let result = sqlx::query(
            "UPDATE invites SET redeemed_at = statement_timestamp()
             WHERE id = $1 AND expires_at > statement_timestamp()",
        )
        .bind(invite_id)
        .execute(&mut *transaction)
        .await?;
        if result.rows_affected() == 0 {
            return Err(JoinError::InviteUnusable);
        }
        transaction.commit().await?;
        Ok(HomeContents {
            membership: membership(id, display_name),
            channels,
        })
    }

    pub(crate) async fn home(
        &self,
        digest: &Digest,
    ) -> Result<MembershipAccess<HomeContents>, DatabaseError> {
        let mut connection = self.0.acquire().await?;
        match member_for_digest(&mut connection, digest).await? {
            MembershipAccess::Unknown => Ok(MembershipAccess::Unknown),
            MembershipAccess::Removed => Ok(MembershipAccess::Removed),
            MembershipAccess::Active((id, display_name)) => {
                Ok(MembershipAccess::Active(HomeContents {
                    membership: membership(id, display_name),
                    channels: channels(&mut connection).await?,
                }))
            }
        }
    }

    pub(crate) async fn authenticate(
        &self,
        digest: &Digest,
    ) -> Result<MembershipAccess<(Uuid, String)>, DatabaseError> {
        let mut connection = self.0.acquire().await?;
        Ok(member_for_digest(&mut connection, digest).await?)
    }
}

async fn member_for_digest(
    connection: &mut PgConnection,
    digest: &Digest,
) -> Result<MembershipAccess<(Uuid, String)>, sqlx::Error> {
    let member = sqlx::query_as::<_, (Uuid, String, bool)>(
        "SELECT id, display_name, removed_at IS NOT NULL FROM memberships
         WHERE token_digest = $1",
    )
    .bind(digest.as_slice())
    .fetch_optional(connection)
    .await?;
    Ok(match member {
        None => MembershipAccess::Unknown,
        Some((_, _, true)) => MembershipAccess::Removed,
        Some((id, display_name, false)) => MembershipAccess::Active((id, display_name)),
    })
}

fn membership(id: Uuid, display_name: String) -> Membership {
    Membership {
        id: id.to_string(),
        display_name,
    }
}

#[derive(sqlx::Type)]
#[sqlx(type_name = "channel_kind", rename_all = "lowercase")]
enum StoredChannelKind {
    Text,
    Voice,
}

#[derive(sqlx::FromRow)]
struct ChannelRow {
    id: Uuid,
    name: String,
    kind: StoredChannelKind,
    archived: bool,
}

impl From<ChannelRow> for Channel {
    fn from(row: ChannelRow) -> Self {
        Self {
            id: row.id.to_string(),
            name: row.name,
            kind: match row.kind {
                StoredChannelKind::Text => ChannelKind::Text,
                StoredChannelKind::Voice => ChannelKind::Voice,
            },
            archived: row.archived,
        }
    }
}

async fn channels(connection: &mut PgConnection) -> Result<Vec<Channel>, sqlx::Error> {
    Ok(sqlx::query_as::<_, ChannelRow>(
        "SELECT id, name, kind, archived FROM channels ORDER BY kind, name, id",
    )
    .fetch_all(connection)
    .await?
    .into_iter()
    .map(Channel::from)
    .collect())
}

pub(crate) struct DatabaseError(sqlx::Error);

impl From<sqlx::Error> for DatabaseError {
    fn from(error: sqlx::Error) -> Self {
        Self(error)
    }
}

impl fmt::Display for DatabaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Driver errors can include connection settings or query values. Report only safe details.
        match &self.0 {
            sqlx::Error::Database(error) => match error.code() {
                Some(code) => write!(f, "PostgreSQL returned SQLSTATE {code}"),
                None => f.write_str("PostgreSQL rejected the operation"),
            },
            sqlx::Error::Configuration(_) => f.write_str("invalid PostgreSQL configuration"),
            sqlx::Error::Io(error) => write!(f, "PostgreSQL connection error: {}", error.kind()),
            sqlx::Error::Tls(_) => f.write_str("could not establish PostgreSQL TLS"),
            sqlx::Error::PoolTimedOut => {
                f.write_str("timed out waiting for a PostgreSQL connection")
            }
            _ => f.write_str("PostgreSQL operation failed"),
        }
    }
}

impl fmt::Debug for DatabaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for DatabaseError {}
