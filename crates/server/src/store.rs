mod attachments;
mod dm;
mod previews;
mod retained;
mod text;

pub(crate) use attachments::{AttachmentFile, AttachmentTarget, UploadError};

use std::fmt;

use anyhow::Context;
use sqlx::{PgConnection, PgPool, migrate::MigrateError};
use uuid::Uuid;
use voice_protocol::{AttachmentSettings, Channel, ChannelKind, Emote, Membership, ServerTheme};

use crate::secret::Digest;

pub(crate) use text::TextError;

async fn notify_membership(
    connection: &mut PgConnection,
    membership_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_notify($1, format('membership:%s', $2::text))")
        .bind(text::TEXT_EVENTS)
        .bind(membership_id)
        .execute(connection)
        .await?;
    Ok(())
}

async fn notify_channels(connection: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_notify($1, 'channels')")
        .bind(text::TEXT_EVENTS)
        .execute(connection)
        .await?;
    Ok(())
}

#[derive(Clone)]
pub(crate) struct Store(PgPool);

pub(crate) struct HomeContents {
    pub(crate) membership: Membership,
    pub(crate) members: Vec<Membership>,
    pub(crate) channels: Vec<Channel>,
    pub(crate) server_icon: Option<String>,
    pub(crate) theme: Option<ServerTheme>,
    pub(crate) emotes: Vec<Emote>,
}

pub(crate) enum MembershipAccess<T> {
    Active(T),
    Unknown,
    Removed,
}

pub(crate) enum VoiceAccess {
    Active(i64),
    MembershipRemoved,
    ChannelMissing,
    ChannelArchived,
}

pub(crate) enum ResetOutcome {
    Reset(HomeContents),
    Invalid,
}

pub(crate) enum ChangeNameOutcome {
    Renamed,
    NameTaken,
    Removed,
}

pub(crate) enum SignupError {
    InviteUnusable,
    NameTaken,
    UsernameTaken,
    TokenInUse,
    Database(DatabaseError),
}

impl From<sqlx::Error> for SignupError {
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

    pub(crate) async fn password_account(
        &self,
        username_key: &str,
    ) -> Result<Option<(Uuid, Option<String>, bool)>, DatabaseError> {
        Ok(sqlx::query_as(
            "SELECT id, password_hash, removed_at IS NOT NULL FROM memberships
             WHERE username_key = $1",
        )
        .bind(username_key)
        .fetch_optional(&self.0)
        .await?)
    }

    pub(crate) async fn create_session(
        &self,
        token_digest: &Digest,
        membership_id: Uuid,
        expected_password_hash: Option<&str>,
    ) -> Result<bool, DatabaseError> {
        let mut transaction = self.0.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended(encode($1, 'hex'), 0))")
            .bind(token_digest.as_slice())
            .execute(&mut *transaction)
            .await?;
        if let Some(expected) = expected_password_hash {
            // FOR SHARE waits out a concurrent password reset's row update, so
            // a session verified against the old hash cannot be created after it.
            let current: Option<String> =
                sqlx::query_scalar("SELECT password_hash FROM memberships WHERE id = $1 FOR SHARE")
                    .bind(membership_id)
                    .fetch_optional(&mut *transaction)
                    .await?;
            if current.as_deref() != Some(expected) {
                return Ok(false);
            }
        }
        let installation_owner: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM memberships WHERE token_digest = $1")
                .bind(token_digest.as_slice())
                .fetch_optional(&mut *transaction)
                .await?;
        if installation_owner.is_some_and(|owner| owner != membership_id) {
            return Ok(false);
        }
        sqlx::query(
            "INSERT INTO sessions (token_digest, membership_id) VALUES ($1, $2)
             ON CONFLICT (token_digest) DO NOTHING",
        )
        .bind(token_digest.as_slice())
        .bind(membership_id)
        .execute(&mut *transaction)
        .await?;
        let bound: Option<Uuid> =
            sqlx::query_scalar("SELECT membership_id FROM sessions WHERE token_digest = $1")
                .bind(token_digest.as_slice())
                .fetch_optional(&mut *transaction)
                .await?;
        transaction.commit().await?;
        Ok(bound == Some(membership_id))
    }

    pub(crate) async fn issue_password_reset(
        &self,
        membership_id: Uuid,
        token_digest: &Digest,
        hours: i32,
    ) -> Result<bool, DatabaseError> {
        let result = sqlx::query(
            "WITH eligible AS (
                 SELECT id FROM memberships
                 WHERE id = $2 AND removed_at IS NULL AND password_hash IS NOT NULL
             )
             INSERT INTO password_resets (token_digest, membership_id, expires_at)
             SELECT $1, id, statement_timestamp() + make_interval(hours => $3) FROM eligible
             ON CONFLICT (membership_id) DO UPDATE SET
                 token_digest = EXCLUDED.token_digest,
                 expires_at = EXCLUDED.expires_at,
                 created_at = statement_timestamp()",
        )
        .bind(token_digest.as_slice())
        .bind(membership_id)
        .bind(hours)
        .execute(&self.0)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    pub(crate) async fn password_reset_account(
        &self,
        username_key: &str,
        token_digest: &Digest,
    ) -> Result<Option<Uuid>, DatabaseError> {
        Ok(sqlx::query_scalar(
            "SELECT m.id FROM password_resets r
             JOIN memberships m ON m.id = r.membership_id
             WHERE r.token_digest = $1 AND m.username_key = $2
               AND r.expires_at > statement_timestamp()
               AND m.removed_at IS NULL AND m.password_hash IS NOT NULL",
        )
        .bind(token_digest.as_slice())
        .bind(username_key)
        .fetch_optional(&self.0)
        .await?)
    }

    pub(crate) async fn reset_password(
        &self,
        username_key: &str,
        reset_digest: &Digest,
        password_hash: String,
        session_token: &Digest,
    ) -> Result<ResetOutcome, DatabaseError> {
        let mut transaction = self.0.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended(encode($1, 'hex'), 0))")
            .bind(session_token.as_slice())
            .execute(&mut *transaction)
            .await?;
        let account = sqlx::query_as::<_, (Uuid, String, Option<String>, bool)>(
            "SELECT m.id, m.display_name, m.username, m.is_admin FROM password_resets r
             JOIN memberships m ON m.id = r.membership_id
             WHERE r.token_digest = $1 AND m.username_key = $2
               AND r.expires_at > statement_timestamp()
               AND m.removed_at IS NULL AND m.password_hash IS NOT NULL
             FOR UPDATE OF r",
        )
        .bind(reset_digest.as_slice())
        .bind(username_key)
        .fetch_optional(&mut *transaction)
        .await?;
        let Some((membership_id, display_name, username, is_admin)) = account else {
            return Ok(ResetOutcome::Invalid);
        };
        let installation_owner: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM memberships WHERE token_digest = $1")
                .bind(session_token.as_slice())
                .fetch_optional(&mut *transaction)
                .await?;
        let session_owner: Option<Uuid> =
            sqlx::query_scalar("SELECT membership_id FROM sessions WHERE token_digest = $1")
                .bind(session_token.as_slice())
                .fetch_optional(&mut *transaction)
                .await?;
        if installation_owner.is_some_and(|owner| owner != membership_id)
            || session_owner.is_some_and(|owner| owner != membership_id)
        {
            return Ok(ResetOutcome::Invalid);
        }
        let mut rotated_credential = [0_u8; 32];
        getrandom::fill(&mut rotated_credential)
            .map_err(|_| sqlx::Error::Configuration("random generation failed".into()))?;
        sqlx::query("UPDATE memberships SET password_hash = $1, token_digest = $2 WHERE id = $3")
            .bind(password_hash)
            .bind(rotated_credential.as_slice())
            .bind(membership_id)
            .execute(&mut *transaction)
            .await?;
        notify_membership(&mut transaction, membership_id).await?;
        sqlx::query("DELETE FROM sessions WHERE membership_id = $1")
            .bind(membership_id)
            .execute(&mut *transaction)
            .await?;
        sqlx::query("DELETE FROM password_resets WHERE membership_id = $1")
            .bind(membership_id)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            "INSERT INTO sessions (token_digest, membership_id) VALUES ($1, $2)
             ON CONFLICT (token_digest) DO NOTHING",
        )
        .bind(session_token.as_slice())
        .bind(membership_id)
        .execute(&mut *transaction)
        .await?;
        let bound: Option<Uuid> =
            sqlx::query_scalar("SELECT membership_id FROM sessions WHERE token_digest = $1")
                .bind(session_token.as_slice())
                .fetch_optional(&mut *transaction)
                .await?;
        if bound != Some(membership_id) {
            return Ok(ResetOutcome::Invalid);
        }
        let channels = channels(&mut transaction).await?;
        let (members, server_icon, theme, emotes) = appearance(&mut transaction).await?;
        transaction.commit().await?;
        let avatar = members
            .iter()
            .find(|member| member.id == membership_id.to_string())
            .and_then(|member| member.avatar.clone());
        Ok(ResetOutcome::Reset(HomeContents {
            membership: membership(membership_id, display_name, username, is_admin, avatar),
            members,
            channels,
            server_icon,
            theme,
            emotes,
        }))
    }

    pub(crate) async fn require_admin(&self, membership_id: Uuid) -> Result<bool, DatabaseError> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM memberships
             WHERE id = $1 AND removed_at IS NULL AND is_admin)",
        )
        .bind(membership_id)
        .fetch_one(&self.0)
        .await?)
    }

    pub(crate) async fn set_admin_by_username(
        &self,
        username_key: &str,
        admin: bool,
    ) -> Result<AdminOutcome, DatabaseError> {
        let account = sqlx::query_as::<_, (Uuid, Option<String>, bool, bool)>(
            "SELECT id, password_hash, is_admin, removed_at IS NOT NULL FROM memberships
             WHERE username_key = $1",
        )
        .bind(username_key)
        .fetch_optional(&self.0)
        .await?;
        let Some((id, password_hash, is_admin, removed)) = account else {
            return Ok(AdminOutcome::UnknownAccount);
        };
        if removed {
            return Ok(AdminOutcome::Removed);
        }
        if password_hash.is_none() {
            return Ok(AdminOutcome::NotAnAccount);
        }
        if !admin && !is_admin {
            return Ok(AdminOutcome::NotAdmin);
        }
        sqlx::query("UPDATE memberships SET is_admin = $1 WHERE id = $2")
            .bind(admin)
            .bind(id)
            .execute(&self.0)
            .await?;
        Ok(AdminOutcome::Done)
    }

    pub(crate) async fn set_admin_by_id(
        &self,
        membership_id: Uuid,
        admin: bool,
    ) -> Result<AdminOutcome, DatabaseError> {
        let account = sqlx::query_as::<_, (Option<String>, bool, bool)>(
            "SELECT password_hash, is_admin, removed_at IS NOT NULL FROM memberships
             WHERE id = $1",
        )
        .bind(membership_id)
        .fetch_optional(&self.0)
        .await?;
        let Some((password_hash, is_admin, removed)) = account else {
            return Ok(AdminOutcome::Removed);
        };
        if removed {
            return Ok(AdminOutcome::Removed);
        }
        if password_hash.is_none() {
            return Ok(AdminOutcome::NotAnAccount);
        }
        if !admin && !is_admin {
            return Ok(AdminOutcome::NotAdmin);
        }
        sqlx::query("UPDATE memberships SET is_admin = $1 WHERE id = $2")
            .bind(admin)
            .bind(membership_id)
            .execute(&self.0)
            .await?;
        Ok(AdminOutcome::Done)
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
        Ok(
            sqlx::query_as::<_, (Uuid, String, Option<String>, bool, Option<String>)>(
                "SELECT id, display_name, username, is_admin, thumbnail_hash FROM memberships
             WHERE removed_at IS NULL ORDER BY display_name_key",
            )
            .fetch_all(&self.0)
            .await?
            .into_iter()
            .map(|(id, display_name, username, is_admin, hash)| {
                let avatar = hash.as_deref().map(|hash| avatar_url(id, hash));
                membership(id, display_name, username, is_admin, avatar)
            })
            .collect(),
        )
    }

    pub(crate) async fn set_avatar(
        &self,
        membership_id: Uuid,
        png: &[u8],
        hash: &str,
    ) -> Result<bool, DatabaseError> {
        let result = sqlx::query(
            "UPDATE memberships SET thumbnail = $2, thumbnail_hash = $3
             WHERE id = $1 AND removed_at IS NULL",
        )
        .bind(membership_id)
        .bind(png)
        .bind(hash)
        .execute(&self.0)
        .await?;
        Ok(result.rows_affected() != 0)
    }

    pub(crate) async fn clear_avatar(&self, membership_id: Uuid) -> Result<bool, DatabaseError> {
        let result = sqlx::query(
            "UPDATE memberships SET thumbnail = NULL, thumbnail_hash = NULL
             WHERE id = $1 AND removed_at IS NULL",
        )
        .bind(membership_id)
        .execute(&self.0)
        .await?;
        Ok(result.rows_affected() != 0)
    }

    pub(crate) async fn member_avatar(
        &self,
        membership_id: Uuid,
    ) -> Result<Option<(Vec<u8>, String)>, DatabaseError> {
        Ok(sqlx::query_as::<_, (Vec<u8>, String)>(
            "SELECT thumbnail, thumbnail_hash FROM memberships
             WHERE id = $1 AND removed_at IS NULL AND thumbnail IS NOT NULL",
        )
        .bind(membership_id)
        .fetch_optional(&self.0)
        .await?)
    }

    pub(crate) async fn set_server_icon(
        &self,
        png: &[u8],
        hash: &str,
    ) -> Result<(), DatabaseError> {
        sqlx::query("UPDATE server_appearance SET icon = $1, icon_hash = $2 WHERE id = true")
            .bind(png)
            .bind(hash)
            .execute(&self.0)
            .await?;
        Ok(())
    }

    pub(crate) async fn clear_server_icon(&self) -> Result<(), DatabaseError> {
        sqlx::query("UPDATE server_appearance SET icon = NULL, icon_hash = NULL WHERE id = true")
            .execute(&self.0)
            .await?;
        Ok(())
    }

    pub(crate) async fn server_icon(&self) -> Result<Option<(Vec<u8>, String)>, DatabaseError> {
        Ok(sqlx::query_as::<_, (Vec<u8>, String)>(
            "SELECT icon, icon_hash FROM server_appearance
             WHERE id = true AND icon IS NOT NULL",
        )
        .fetch_optional(&self.0)
        .await?)
    }

    pub(crate) async fn set_theme(&self, theme: &ServerTheme) -> Result<(), DatabaseError> {
        sqlx::query(
            "UPDATE server_appearance SET theme_accent = $1, theme_background = $2,
             theme_surface = $3, theme_text = $4 WHERE id = true",
        )
        .bind(&theme.accent)
        .bind(&theme.background)
        .bind(&theme.surface)
        .bind(&theme.text)
        .execute(&self.0)
        .await?;
        Ok(())
    }

    pub(crate) async fn clear_theme(&self) -> Result<(), DatabaseError> {
        sqlx::query(
            "UPDATE server_appearance SET theme_accent = NULL, theme_background = NULL,
             theme_surface = NULL, theme_text = NULL WHERE id = true",
        )
        .execute(&self.0)
        .await?;
        Ok(())
    }

    pub(crate) async fn attachment_settings(
        &self,
    ) -> Result<Option<AttachmentSettings>, DatabaseError> {
        let row: Option<(Option<i64>, Option<i64>, Option<i64>)> = sqlx::query_as(
            "SELECT upload_max_bytes, storage_max_bytes, message_max_bytes
             FROM server_appearance WHERE id = true",
        )
        .fetch_optional(&self.0)
        .await?;
        Ok(
            row.and_then(|(upload, storage, message)| match (upload, storage) {
                (Some(upload), Some(storage)) if upload > 0 && storage >= 0 => {
                    Some(AttachmentSettings {
                        upload_max_bytes: upload as u64,
                        storage_max_bytes: storage as u64,
                        message_max_bytes: message
                            .filter(|value| *value > 0)
                            .map_or(crate::http::DEFAULT_MESSAGE_MAX_BYTES, |value| value as u64),
                    })
                }
                _ => None,
            }),
        )
    }

    pub(crate) async fn set_attachment_settings(
        &self,
        settings: &AttachmentSettings,
    ) -> Result<(), DatabaseError> {
        sqlx::query(
            "UPDATE server_appearance
             SET upload_max_bytes = $1, storage_max_bytes = $2, message_max_bytes = $3
             WHERE id = true",
        )
        .bind(settings.upload_max_bytes as i64)
        .bind(settings.storage_max_bytes as i64)
        .bind(settings.message_max_bytes as i64)
        .execute(&self.0)
        .await?;
        Ok(())
    }

    pub(crate) async fn remove_member(&self, id: Uuid) -> Result<bool, DatabaseError> {
        let mut transaction = self.0.begin().await?;
        let result = sqlx::query(
            "UPDATE memberships SET removed_at = statement_timestamp(),
             thumbnail = NULL, thumbnail_hash = NULL
             WHERE id = $1 AND removed_at IS NULL",
        )
        .bind(id)
        .execute(&mut *transaction)
        .await?;
        let removed = result.rows_affected() != 0;
        if removed {
            notify_membership(&mut transaction, id).await?;
        }
        transaction.commit().await?;
        Ok(removed)
    }

    pub(crate) async fn invite_usable(
        &self,
        invite_digest: &Digest,
    ) -> Result<bool, DatabaseError> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM invites
             WHERE code_digest = $1 AND revoked_at IS NULL AND redeemed_at IS NULL
               AND expires_at > statement_timestamp())",
        )
        .bind(invite_digest.as_slice())
        .fetch_one(&self.0)
        .await?)
    }

    pub(crate) async fn signup(
        &self,
        invite_digest: &Digest,
        token_digest: &Digest,
        display_name: String,
        display_name_key: &str,
        username: String,
        username_key: &str,
        password_hash: String,
    ) -> Result<HomeContents, SignupError> {
        let mut transaction = self.0.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended(encode($1, 'hex'), 0))")
            .bind(token_digest.as_slice())
            .execute(&mut *transaction)
            .await?;
        let token_bound: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE token_digest = $1)
                 OR EXISTS(SELECT 1 FROM memberships WHERE token_digest = $1)",
        )
        .bind(token_digest.as_slice())
        .fetch_one(&mut *transaction)
        .await?;
        if token_bound {
            return Err(SignupError::TokenInUse);
        }
        let invite_id = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM invites
             WHERE code_digest = $1 AND revoked_at IS NULL AND redeemed_at IS NULL
               AND expires_at > statement_timestamp()
             FOR UPDATE",
        )
        .bind(invite_digest.as_slice())
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(SignupError::InviteUnusable)?;

        let username_taken: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM memberships WHERE username_key = $1)")
                .bind(username_key)
                .fetch_one(&mut *transaction)
                .await?;
        if username_taken {
            return Err(SignupError::UsernameTaken);
        }
        let name_taken: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM memberships
             WHERE display_name_key = $1 AND removed_at IS NULL)",
        )
        .bind(display_name_key)
        .fetch_one(&mut *transaction)
        .await?;
        if name_taken {
            return Err(SignupError::NameTaken);
        }

        let id = match sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO memberships
                 (invite_id, token_digest, display_name, display_name_key,
                  username, username_key, password_hash)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             RETURNING id",
        )
        .bind(invite_id)
        .bind(token_digest.as_slice())
        .bind(&display_name)
        .bind(display_name_key)
        .bind(&username)
        .bind(username_key)
        .bind(&password_hash)
        .fetch_one(&mut *transaction)
        .await
        {
            Ok(id) => id,
            Err(sqlx::Error::Database(error))
                if matches!(
                    error.constraint(),
                    Some("memberships_username" | "memberships_active_username")
                ) =>
            {
                return Err(SignupError::UsernameTaken);
            }
            Err(sqlx::Error::Database(error))
                if error.constraint() == Some("memberships_token_digest_key") =>
            {
                return Err(SignupError::TokenInUse);
            }
            Err(sqlx::Error::Database(error))
                if error.constraint() == Some("memberships_active_display_name") =>
            {
                return Err(SignupError::NameTaken);
            }
            Err(sqlx::Error::Database(error))
                if error.constraint() == Some("memberships_invite_id_key") =>
            {
                return Err(SignupError::InviteUnusable);
            }
            Err(error) => return Err(error.into()),
        };
        let channels = channels(&mut transaction).await?;

        let result = sqlx::query(
            "UPDATE invites SET redeemed_at = statement_timestamp()
             WHERE id = $1 AND expires_at > statement_timestamp()",
        )
        .bind(invite_id)
        .execute(&mut *transaction)
        .await?;
        if result.rows_affected() == 0 {
            return Err(SignupError::InviteUnusable);
        }
        let (members, server_icon, theme, emotes) = appearance(&mut transaction).await?;
        transaction.commit().await?;
        Ok(HomeContents {
            membership: membership(id, display_name, Some(username), false, None),
            members,
            channels,
            server_icon,
            theme,
            emotes,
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
            MembershipAccess::Active((id, display_name, username, is_admin, thumbnail_hash)) => {
                let (members, server_icon, theme, emotes) = appearance(&mut connection).await?;
                let avatar = thumbnail_hash.as_deref().map(|hash| avatar_url(id, hash));
                Ok(MembershipAccess::Active(HomeContents {
                    membership: membership(id, display_name, username, is_admin, avatar),
                    members,
                    channels: channels(&mut connection).await?,
                    server_icon,
                    theme,
                    emotes,
                }))
            }
        }
    }

    pub(crate) async fn credential_member(
        &self,
        digest: &Digest,
    ) -> Result<MembershipAccess<Uuid>, DatabaseError> {
        let mut connection = self.0.acquire().await?;
        Ok(match member_for_digest(&mut connection, digest).await? {
            MembershipAccess::Active((id, _, _, _, _)) => MembershipAccess::Active(id),
            MembershipAccess::Unknown => MembershipAccess::Unknown,
            MembershipAccess::Removed => MembershipAccess::Removed,
        })
    }

    pub(crate) async fn authenticate(
        &self,
        digest: &Digest,
    ) -> Result<MembershipAccess<(Uuid, String)>, DatabaseError> {
        let mut connection = self.0.acquire().await?;
        Ok(match member_for_digest(&mut connection, digest).await? {
            MembershipAccess::Active((id, display_name, _, _, _)) => {
                MembershipAccess::Active((id, display_name))
            }
            MembershipAccess::Unknown => MembershipAccess::Unknown,
            MembershipAccess::Removed => MembershipAccess::Removed,
        })
    }

    pub(crate) async fn username_taken(
        &self,
        username_key: &str,
        except: Option<Uuid>,
    ) -> Result<bool, DatabaseError> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM memberships
             WHERE username_key = $1 AND ($2::uuid IS NULL OR id <> $2))",
        )
        .bind(username_key)
        .bind(except)
        .fetch_one(&self.0)
        .await?)
    }

    pub(crate) async fn upgrade_account(
        &self,
        membership_id: Uuid,
        username: String,
        username_key: &str,
        password_hash: String,
    ) -> Result<UpgradeOutcome, DatabaseError> {
        let mut transaction = self.0.begin().await?;
        let updated = match sqlx::query(
            "UPDATE memberships
             SET username = $2, username_key = $3, password_hash = $4
             WHERE id = $1 AND password_hash IS NULL AND removed_at IS NULL",
        )
        .bind(membership_id)
        .bind(&username)
        .bind(username_key)
        .bind(&password_hash)
        .execute(&mut *transaction)
        .await
        {
            Ok(result) => result.rows_affected() == 1,
            Err(sqlx::Error::Database(error))
                if error.constraint() == Some("memberships_username") =>
            {
                return Ok(UpgradeOutcome::UsernameTaken);
            }
            Err(error) => return Err(error.into()),
        };
        if !updated {
            let removed: bool =
                sqlx::query_scalar("SELECT removed_at IS NOT NULL FROM memberships WHERE id = $1")
                    .bind(membership_id)
                    .fetch_one(&mut *transaction)
                    .await?;
            return Ok(if removed {
                UpgradeOutcome::Removed
            } else {
                UpgradeOutcome::AlreadyUpgraded
            });
        }
        let display_name: String =
            sqlx::query_scalar("SELECT display_name FROM memberships WHERE id = $1")
                .bind(membership_id)
                .fetch_one(&mut *transaction)
                .await?;
        transaction.commit().await?;
        Ok(UpgradeOutcome::Upgraded(membership(
            membership_id,
            display_name,
            Some(username),
            false,
            None,
        )))
    }

    pub(crate) async fn change_display_name(
        &self,
        membership_id: Uuid,
        display_name: String,
        display_name_key: &str,
    ) -> Result<ChangeNameOutcome, DatabaseError> {
        let mut transaction = self.0.begin().await?;
        match sqlx::query(
            "UPDATE memberships
             SET display_name = $2, display_name_key = $3
             WHERE id = $1 AND removed_at IS NULL",
        )
        .bind(membership_id)
        .bind(&display_name)
        .bind(display_name_key)
        .execute(&mut *transaction)
        .await
        {
            Ok(result) if result.rows_affected() == 0 => {
                return Ok(ChangeNameOutcome::Removed);
            }
            Ok(_) => {}
            Err(sqlx::Error::Database(error))
                if error.constraint() == Some("memberships_active_display_name") =>
            {
                return Ok(ChangeNameOutcome::NameTaken);
            }
            Err(error) => return Err(error.into()),
        }
        sqlx::query("UPDATE text_messages SET author_name = $2 WHERE author_id = $1")
            .bind(membership_id)
            .bind(&display_name)
            .execute(&mut *transaction)
            .await?;
        sqlx::query("UPDATE direct_messages SET author_name = $2 WHERE author_id = $1")
            .bind(membership_id)
            .bind(&display_name)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(ChangeNameOutcome::Renamed)
    }

    pub(crate) async fn list_channels(
        &self,
        kind: ChannelKind,
    ) -> Result<Vec<Channel>, DatabaseError> {
        Ok(sqlx::query_as::<_, ChannelRow>(
            "SELECT id, name, kind, archived FROM channels WHERE kind = $1 ORDER BY name, id",
        )
        .bind(StoredChannelKind::from(kind))
        .fetch_all(&self.0)
        .await?
        .into_iter()
        .map(Channel::from)
        .collect())
    }

    pub(crate) async fn list_all_channels(&self) -> Result<Vec<Channel>, DatabaseError> {
        let mut connection = self.0.acquire().await?;
        Ok(channels(&mut connection).await?)
    }

    pub(crate) async fn create_channel(
        &self,
        name: &str,
        kind: ChannelKind,
    ) -> Result<Channel, DatabaseError> {
        let mut transaction = self.0.begin().await?;
        let channel: Channel = sqlx::query_as::<_, ChannelRow>(
            "INSERT INTO channels (name, kind) VALUES ($1, $2)
             RETURNING id, name, kind, archived",
        )
        .bind(name)
        .bind(StoredChannelKind::from(kind))
        .fetch_one(&mut *transaction)
        .await?
        .into();
        notify_channels(&mut transaction).await?;
        transaction.commit().await?;
        Ok(channel)
    }

    pub(crate) async fn rename_channel(
        &self,
        id: Uuid,
        name: &str,
    ) -> Result<Option<Channel>, DatabaseError> {
        let mut transaction = self.0.begin().await?;
        let channel = sqlx::query_as::<_, ChannelRow>(
            "UPDATE channels SET name = $2 WHERE id = $1
             RETURNING id, name, kind, archived",
        )
        .bind(id)
        .bind(name)
        .fetch_optional(&mut *transaction)
        .await?
        .map(Channel::from);
        if channel.is_some() {
            notify_channels(&mut transaction).await?;
        }
        transaction.commit().await?;
        Ok(channel)
    }

    pub(crate) async fn set_channel_archived(
        &self,
        id: Uuid,
        archived: bool,
    ) -> Result<Option<Channel>, DatabaseError> {
        let mut transaction = self.0.begin().await?;
        let channel = sqlx::query_as::<_, ChannelRow>(
            "UPDATE channels SET archived = $2 WHERE id = $1
             RETURNING id, name, kind, archived",
        )
        .bind(id)
        .bind(archived)
        .fetch_optional(&mut *transaction)
        .await?
        .map(Channel::from);
        if channel.is_some() {
            notify_channels(&mut transaction).await?;
        }
        transaction.commit().await?;
        Ok(channel)
    }

    pub(crate) async fn admit_voice<T>(
        &self,
        member_id: Uuid,
        channel_id: Uuid,
        expected_revision: i64,
        register: impl FnOnce() -> T,
    ) -> Result<Result<T, VoiceAccess>, DatabaseError> {
        let mut transaction = self.0.begin().await?;
        let member = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM memberships WHERE id = $1 AND removed_at IS NULL FOR SHARE",
        )
        .bind(member_id)
        .fetch_optional(&mut *transaction)
        .await?;
        if member.is_none() {
            return Ok(Err(VoiceAccess::MembershipRemoved));
        }
        let channel = sqlx::query_as::<_, (i64, bool)>(
            "SELECT archive_revision, archived FROM channels WHERE id = $1 AND kind = 'voice' FOR SHARE",
        )
        .bind(channel_id)
        .fetch_optional(&mut *transaction)
        .await?;
        match channel {
            None => Ok(Err(VoiceAccess::ChannelMissing)),
            Some((revision, false)) if revision == expected_revision => {
                // Registration is synchronous and ordered against member removal and archiving.
                let participation = register();
                transaction.commit().await?;
                Ok(Ok(participation))
            }
            Some(_) => Ok(Err(VoiceAccess::ChannelArchived)),
        }
    }

    pub(crate) async fn voice_access(
        &self,
        member_id: Uuid,
        channel_id: Uuid,
    ) -> Result<VoiceAccess, DatabaseError> {
        let (active, revision, archived) = sqlx::query_as::<_, (bool, Option<i64>, Option<bool>)>(
            "SELECT access.active, c.archive_revision, c.archived
                 FROM (SELECT EXISTS (
                     SELECT 1 FROM memberships WHERE id = $1 AND removed_at IS NULL
                 ) AS active) AS access
                 LEFT JOIN channels AS c ON c.id = $2 AND c.kind = 'voice'",
        )
        .bind(member_id)
        .bind(channel_id)
        .fetch_one(&self.0)
        .await?;

        Ok(match (active, revision, archived) {
            (false, _, _) => VoiceAccess::MembershipRemoved,
            (true, _, Some(true)) => VoiceAccess::ChannelArchived,
            (true, Some(revision), _) => VoiceAccess::Active(revision),
            _ => VoiceAccess::ChannelMissing,
        })
    }
}

async fn member_for_digest(
    connection: &mut PgConnection,
    digest: &Digest,
) -> Result<MembershipAccess<(Uuid, String, Option<String>, bool, Option<String>)>, sqlx::Error> {
    let member = sqlx::query_as::<_, (Uuid, String, Option<String>, bool, Option<String>, bool)>(
        "SELECT id, display_name, username, is_admin, thumbnail_hash, removed FROM (
             SELECT id, display_name, username, is_admin, thumbnail_hash,
                    removed_at IS NOT NULL AS removed
             FROM memberships WHERE token_digest = $1
             UNION ALL
             SELECT m.id, m.display_name, m.username, m.is_admin, m.thumbnail_hash,
                    m.removed_at IS NOT NULL
             FROM sessions s JOIN memberships m ON m.id = s.membership_id
             WHERE s.token_digest = $1
         ) matched ORDER BY removed LIMIT 1",
    )
    .bind(digest.as_slice())
    .fetch_optional(connection)
    .await?;
    Ok(match member {
        None => MembershipAccess::Unknown,
        Some((_, _, _, _, _, true)) => MembershipAccess::Removed,
        Some((id, display_name, username, is_admin, thumbnail_hash, false)) => {
            MembershipAccess::Active((id, display_name, username, is_admin, thumbnail_hash))
        }
    })
}

fn membership(
    id: Uuid,
    display_name: String,
    username: Option<String>,
    is_admin: bool,
    avatar: Option<String>,
) -> Membership {
    Membership {
        id: id.to_string(),
        display_name,
        username,
        is_admin,
        avatar,
    }
}

fn avatar_url(id: Uuid, hash: &str) -> String {
    format!(
        "/v1/members/{id}/avatar?v={}",
        hash.get(..16).unwrap_or(hash)
    )
}

fn icon_url(hash: &str) -> String {
    format!("/v1/server-icon?v={}", hash.get(..16).unwrap_or(hash))
}

fn emote_url(id: Uuid, hash: &str) -> String {
    format!("/v1/emotes/{id}?v={}", hash.get(..16).unwrap_or(hash))
}

/// All active members (with avatar URLs) plus the server icon URL and theme.
async fn appearance(
    connection: &mut PgConnection,
) -> Result<
    (
        Vec<Membership>,
        Option<String>,
        Option<ServerTheme>,
        Vec<Emote>,
    ),
    sqlx::Error,
> {
    let members = sqlx::query_as::<_, (Uuid, String, Option<String>, bool, Option<String>)>(
        "SELECT id, display_name, username, is_admin, thumbnail_hash FROM memberships
         WHERE removed_at IS NULL ORDER BY display_name_key",
    )
    .fetch_all(&mut *connection)
    .await?
    .into_iter()
    .map(|(id, display_name, username, is_admin, hash)| {
        let avatar = hash.as_deref().map(|hash| avatar_url(id, hash));
        membership(id, display_name, username, is_admin, avatar)
    })
    .collect();
    let row = sqlx::query_as::<
        _,
        (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        ),
    >(
        "SELECT icon_hash, theme_accent, theme_background, theme_surface, theme_text
         FROM server_appearance WHERE id = true",
    )
    .fetch_optional(&mut *connection)
    .await?;
    let (icon_hash, accent, background, surface, text) = row.unwrap_or_default();
    let theme = match (accent, background, surface, text) {
        (Some(accent), Some(background), Some(surface), Some(text)) => Some(ServerTheme {
            accent,
            background,
            surface,
            text,
        }),
        _ => None,
    };
    let emotes = sqlx::query_as::<_, (Uuid, String, String)>(
        "SELECT id, name, content_hash FROM server_emotes
         WHERE deleted_at IS NULL ORDER BY name",
    )
    .fetch_all(&mut *connection)
    .await?
    .into_iter()
    .map(|(id, name, hash)| Emote {
        id: id.to_string(),
        name,
        url: emote_url(id, &hash),
    })
    .collect();
    Ok((members, icon_hash.as_deref().map(icon_url), theme, emotes))
}

pub(crate) enum EmoteCreateOutcome {
    Created(Emote),
    NameTaken,
}

impl Store {
    pub(crate) async fn create_emote(
        &self,
        name: &str,
        png: &[u8],
        hash: &str,
    ) -> Result<EmoteCreateOutcome, DatabaseError> {
        let mut transaction = self.0.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('voice_server_emotes', 0))")
            .execute(&mut *transaction)
            .await?;
        if sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM server_emotes WHERE name = $1)",
        )
        .bind(name)
        .fetch_one(&mut *transaction)
        .await?
        {
            return Ok(EmoteCreateOutcome::NameTaken);
        }
        let id = Uuid::new_v4();
        match sqlx::query(
            "INSERT INTO server_emotes (id, name, png, content_hash)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(id)
        .bind(name)
        .bind(png)
        .bind(hash)
        .execute(&mut *transaction)
        .await
        {
            Ok(_) => {}
            Err(sqlx::Error::Database(error))
                if error.constraint() == Some("server_emotes_name_key") =>
            {
                return Ok(EmoteCreateOutcome::NameTaken);
            }
            Err(error) => return Err(error.into()),
        }
        transaction.commit().await?;
        Ok(EmoteCreateOutcome::Created(Emote {
            id: id.to_string(),
            name: name.to_owned(),
            url: emote_url(id, hash),
        }))
    }

    pub(crate) async fn delete_emote(&self, id: Uuid) -> Result<bool, DatabaseError> {
        let result = sqlx::query(
            "UPDATE server_emotes
             SET png = NULL, content_hash = NULL, deleted_at = statement_timestamp()
             WHERE id = $1 AND deleted_at IS NULL",
        )
        .bind(id)
        .execute(&self.0)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    pub(crate) async fn emote(&self, id: Uuid) -> Result<Option<(Vec<u8>, String)>, DatabaseError> {
        Ok(sqlx::query_as::<_, (Vec<u8>, String)>(
            "SELECT png, content_hash FROM server_emotes
             WHERE id = $1 AND deleted_at IS NULL AND png IS NOT NULL",
        )
        .bind(id)
        .fetch_optional(&self.0)
        .await?)
    }

    #[cfg(test)]
    pub(crate) async fn clear_server_emotes(&self) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM server_emotes")
            .execute(&self.0)
            .await?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) async fn emote_record(&self, id: Uuid) -> Result<Option<(bool, bool)>, sqlx::Error> {
        sqlx::query_as(
            "SELECT png IS NOT NULL, content_hash IS NOT NULL
             FROM server_emotes WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.0)
        .await
    }
}

pub(crate) enum AdminOutcome {
    Done,
    UnknownAccount,
    NotAnAccount,
    NotAdmin,
    Removed,
}

pub(crate) enum UpgradeOutcome {
    // The membership payload is used by tests; the handler reloads home.
    #[allow(dead_code)]
    Upgraded(Membership),
    UsernameTaken,
    AlreadyUpgraded,
    Removed,
}

#[derive(sqlx::Type)]
#[sqlx(type_name = "channel_kind", rename_all = "lowercase")]
enum StoredChannelKind {
    Text,
    Voice,
}

impl From<ChannelKind> for StoredChannelKind {
    fn from(kind: ChannelKind) -> Self {
        match kind {
            ChannelKind::Text => Self::Text,
            ChannelKind::Voice => Self::Voice,
        }
    }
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

#[cfg(test)]
mod tests;
