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
        let row: Option<(Option<i64>, Option<i64>)> = sqlx::query_as(
            "SELECT upload_max_bytes, storage_max_bytes
             FROM server_appearance WHERE id = true",
        )
        .fetch_optional(&self.0)
        .await?;
        Ok(row.and_then(|(upload, storage)| match (upload, storage) {
            (Some(upload), Some(storage)) if upload > 0 && storage >= 0 => {
                Some(AttachmentSettings {
                    upload_max_bytes: upload as u64,
                    storage_max_bytes: storage as u64,
                })
            }
            _ => None,
        }))
    }

    pub(crate) async fn set_attachment_settings(
        &self,
        settings: &AttachmentSettings,
    ) -> Result<(), DatabaseError> {
        sqlx::query(
            "UPDATE server_appearance
             SET upload_max_bytes = $1, storage_max_bytes = $2 WHERE id = true",
        )
        .bind(settings.upload_max_bytes as i64)
        .bind(settings.storage_max_bytes as i64)
        .execute(&self.0)
        .await?;
        Ok(())
    }

    pub(crate) async fn remove_member(&self, id: Uuid) -> Result<bool, DatabaseError> {
        let result = sqlx::query(
            "UPDATE memberships SET removed_at = statement_timestamp(),
             thumbnail = NULL, thumbnail_hash = NULL
             WHERE id = $1 AND removed_at IS NULL",
        )
        .bind(id)
        .execute(&self.0)
        .await?;
        Ok(result.rows_affected() != 0)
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
        let session_bound: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sessions WHERE token_digest = $1)")
                .bind(token_digest.as_slice())
                .fetch_one(&mut *transaction)
                .await?;
        if session_bound {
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
                if error.constraint() == Some("memberships_active_username") =>
            {
                return Err(SignupError::UsernameTaken);
            }
            Err(sqlx::Error::Database(error))
                if error.constraint() == Some("memberships_active_display_name") =>
            {
                return Err(SignupError::NameTaken);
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
        Ok(sqlx::query_as::<_, ChannelRow>(
            "INSERT INTO channels (name, kind) VALUES ($1, $2)
             RETURNING id, name, kind, archived",
        )
        .bind(name)
        .bind(StoredChannelKind::from(kind))
        .fetch_one(&self.0)
        .await?
        .into())
    }

    pub(crate) async fn rename_channel(
        &self,
        id: Uuid,
        name: &str,
    ) -> Result<Option<Channel>, DatabaseError> {
        Ok(sqlx::query_as::<_, ChannelRow>(
            "UPDATE channels SET name = $2 WHERE id = $1
             RETURNING id, name, kind, archived",
        )
        .bind(id)
        .bind(name)
        .fetch_optional(&self.0)
        .await?
        .map(Channel::from))
    }

    pub(crate) async fn set_channel_archived(
        &self,
        id: Uuid,
        archived: bool,
    ) -> Result<Option<Channel>, DatabaseError> {
        Ok(sqlx::query_as::<_, ChannelRow>(
            "UPDATE channels SET archived = $2 WHERE id = $1
             RETURNING id, name, kind, archived",
        )
        .bind(id)
        .bind(archived)
        .fetch_optional(&self.0)
        .await?
        .map(Channel::from))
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
    LimitReached,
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
        let active: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM server_emotes WHERE deleted_at IS NULL")
                .fetch_one(&mut *transaction)
                .await?;
        if active >= 64 {
            return Ok(EmoteCreateOutcome::LimitReached);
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
mod tests {
    use caseless::Caseless;
    use unicode_normalization::UnicodeNormalization;

    use super::{ChangeNameOutcome, HomeContents, MembershipAccess, SignupError, Store, TextError};
    use crate::secret::{Digest, provided_digest};
    use uuid::Uuid;

    fn key(value: &str) -> String {
        value.nfd().default_case_fold().nfc().collect()
    }

    fn digest(code: &str) -> Digest {
        provided_digest(code).expect("43-character test code")
    }

    fn unique_code() -> String {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        let value = nanos
            .wrapping_mul(1_000_003)
            .wrapping_add(u128::from(sequence));
        format!("{:0>43}", value)
    }

    fn unique_name(tag: &str) -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        format!("{tag}{}", nanos % 1_000_000)
    }

    async fn signup(
        store: &Store,
        invite: &str,
        token: &str,
        username: &str,
        display_name: &str,
    ) -> Result<HomeContents, SignupError> {
        store
            .signup(
                &digest(invite),
                &digest(token),
                display_name.to_owned(),
                &key(display_name),
                username.to_owned(),
                &key(username),
                "$argon2id$test-hash".to_owned(),
            )
            .await
    }

    // These tests share the DATABASE_URL database, so they skip (pass) when it
    // is unset and use distinct invites/usernames when it is set.
    async fn test_store() -> Option<Store> {
        let url = std::env::var("DATABASE_URL").ok()?;
        Store::connect(&url).await.ok()
    }

    #[tokio::test]
    async fn signup_consumes_the_invite() {
        let Some(store) = test_store().await else {
            return;
        };
        let invite = unique_code();
        let username = unique_name("isha");
        let display = unique_name("Isha");
        store.create_invite(&digest(&invite), 24).await.unwrap();
        assert!(
            signup(&store, &invite, &unique_code(), &username, &display)
                .await
                .is_ok()
        );
        let reused = signup(
            &store,
            &invite,
            &unique_code(),
            &unique_name("other"),
            &unique_name("Other"),
        )
        .await;
        assert!(matches!(reused, Err(SignupError::InviteUnusable)));
    }

    #[tokio::test]
    async fn rejected_signup_leaves_the_invite_usable() {
        let Some(store) = test_store().await else {
            return;
        };
        let first = unique_code();
        let second = unique_code();
        let username = unique_name("misha");
        store.create_invite(&digest(&first), 24).await.unwrap();
        store.create_invite(&digest(&second), 24).await.unwrap();
        assert!(
            signup(
                &store,
                &first,
                &unique_code(),
                &username,
                &unique_name("Misha")
            )
            .await
            .is_ok()
        );
        let duplicate = signup(
            &store,
            &second,
            &unique_code(),
            &username.to_uppercase(),
            &unique_name("Other"),
        )
        .await;
        assert!(matches!(duplicate, Err(SignupError::UsernameTaken)));
        assert!(
            signup(
                &store,
                &second,
                &unique_code(),
                &unique_name("other"),
                &unique_name("OtherTwo")
            )
            .await
            .is_ok()
        );
    }

    #[tokio::test]
    async fn sessions_coexist_with_the_installation_token() {
        let Some(store) = test_store().await else {
            return;
        };
        let invite = unique_code();
        let installation = unique_code();
        let username = unique_name("sessionuser");
        store.create_invite(&digest(&invite), 24).await.unwrap();
        let created = signup(
            &store,
            &invite,
            &installation,
            &username,
            &unique_name("SessionUser"),
        )
        .await;
        let created = created.ok().expect("signup succeeds");
        let (membership_id, _, _) = store
            .password_account(&key(&username))
            .await
            .unwrap()
            .expect("account exists");
        assert_eq!(created.membership.id, membership_id.to_string());

        let second_installation = unique_code();
        assert!(
            store
                .create_session(&digest(&second_installation), membership_id, None)
                .await
                .unwrap()
        );
        for token in [&installation, &second_installation] {
            let access = store.home(&digest(token)).await.unwrap();
            assert!(matches!(
                &access,
                super::MembershipAccess::Active(contents)
                    if contents.membership.id == membership_id.to_string()
            ));
        }
        assert!(
            !store
                .create_session(&digest(&second_installation), uuid::Uuid::new_v4(), None)
                .await
                .unwrap()
        );
        assert!(
            !store
                .create_session(&digest(&installation), uuid::Uuid::new_v4(), None)
                .await
                .unwrap(),
            "an installation token bound to another membership cannot become its session"
        );

        let invite = unique_code();
        store.create_invite(&digest(&invite), 24).await.unwrap();
        let bound = signup(
            &store,
            &invite,
            &second_installation,
            &unique_name("bounduser"),
            &unique_name("BoundUser"),
        )
        .await;
        assert!(matches!(bound, Err(SignupError::TokenInUse)));
        assert!(
            signup(
                &store,
                &invite,
                &unique_code(),
                &unique_name("bounduser"),
                &unique_name("BoundUser")
            )
            .await
            .is_ok(),
            "the invite stays usable after a token-bound rejection"
        );
    }

    #[tokio::test]
    async fn upgrade_preserves_identity_and_rejects_duplicates() {
        let Some(store) = test_store().await else {
            return;
        };
        async fn legacy_member(store: &Store, token: &str, display: &str) -> uuid::Uuid {
            let invite_id: uuid::Uuid = sqlx::query_scalar(
                "INSERT INTO invites (code_digest, expires_at)
                 VALUES ($1, statement_timestamp() + interval '1 day') RETURNING id",
            )
            .bind(digest(token).as_slice())
            .fetch_one(&store.0)
            .await
            .unwrap();
            sqlx::query_scalar(
                "INSERT INTO memberships (invite_id, token_digest, display_name, display_name_key)
                 VALUES ($1, $2, $3, $4) RETURNING id",
            )
            .bind(invite_id)
            .bind(digest(token).as_slice())
            .bind(display)
            .bind(key(display))
            .fetch_one(&store.0)
            .await
            .unwrap()
        }
        let display = unique_name("Legacy");
        let id = legacy_member(&store, &unique_code(), &display).await;
        let channel_id: uuid::Uuid =
            sqlx::query_scalar("SELECT id FROM channels WHERE kind = 'text' ORDER BY id LIMIT 1")
                .fetch_one(&store.0)
                .await
                .unwrap();
        sqlx::query(
            "INSERT INTO text_messages (channel_id, author_id, author_name, body)
             VALUES ($1, $2, $3, 'before upgrade')",
        )
        .bind(channel_id)
        .bind(id)
        .bind(&display)
        .execute(&store.0)
        .await
        .unwrap();
        let username = unique_name("upgraded");
        let upgraded = store
            .upgrade_account(
                id,
                username.clone(),
                &key(&username),
                "$argon2id$hash".into(),
            )
            .await
            .unwrap();
        let super::UpgradeOutcome::Upgraded(member) = upgraded else {
            panic!("first upgrade succeeds");
        };
        assert_eq!(member.id, id.to_string());
        assert_eq!(member.username.as_deref(), Some(username.as_str()));

        let again = store
            .upgrade_account(
                id,
                unique_name("second"),
                &key("second-upgrade-unused"),
                "$argon2id$hash".into(),
            )
            .await
            .unwrap();
        assert!(matches!(again, super::UpgradeOutcome::AlreadyUpgraded));

        let other_display = unique_name("LegacyOther");
        let other = legacy_member(&store, &unique_code(), &other_display).await;
        let duplicate = store
            .upgrade_account(
                other,
                username.clone(),
                &key(&username),
                "$argon2id$hash".into(),
            )
            .await
            .unwrap();
        assert!(matches!(duplicate, super::UpgradeOutcome::UsernameTaken));
        assert!(
            store
                .username_taken(&key(&username), Some(id))
                .await
                .unwrap()
                == false
        );
        assert!(store.username_taken(&key(&username), None).await.unwrap());

        // Authorship and identity survive: a second installation signs in
        // after the upgrade and the pre-upgrade message keeps its author.
        let second_installation = unique_code();
        assert!(
            store
                .create_session(&digest(&second_installation), id, None)
                .await
                .unwrap()
        );
        let access = store.home(&digest(&second_installation)).await.unwrap();
        assert!(matches!(
            &access,
            super::MembershipAccess::Active(contents)
                if contents.membership.id == id.to_string()
                    && contents.membership.display_name == display
                    && contents.membership.username.as_deref() == Some(username.as_str())
        ));
        let author: (uuid::Uuid, String) = sqlx::query_as(
            "SELECT m.id, m.display_name FROM text_messages t
             JOIN memberships m ON m.id = t.author_id WHERE t.author_id = $1",
        )
        .bind(id)
        .fetch_one(&store.0)
        .await
        .unwrap();
        assert_eq!(author, (id, display.clone()));

        // A removed member's username stays reserved.
        let removed_display = unique_name("LegacyGone");
        let removed = legacy_member(&store, &unique_code(), &removed_display).await;
        let removed_username = unique_name("goneuser");
        let upgraded_removed = store
            .upgrade_account(
                removed,
                removed_username.clone(),
                &key(&removed_username),
                "$argon2id$hash".into(),
            )
            .await
            .unwrap();
        assert!(matches!(
            upgraded_removed,
            super::UpgradeOutcome::Upgraded(_)
        ));
        assert!(store.remove_member(removed).await.unwrap());
        let late_display = unique_name("LegacyLate");
        let late = legacy_member(&store, &unique_code(), &late_display).await;
        let duplicate_removed = store
            .upgrade_account(
                late,
                removed_username.clone(),
                &key(&removed_username),
                "$argon2id$hash".into(),
            )
            .await
            .unwrap();
        assert!(matches!(
            duplicate_removed,
            super::UpgradeOutcome::UsernameTaken
        ));

        assert!(store.remove_member(late).await.unwrap());
        let removed_upgrade = store
            .upgrade_account(
                late,
                unique_name("lateuser"),
                &key("lateuser-unused-key"),
                "$argon2id$hash".into(),
            )
            .await
            .unwrap();
        assert!(matches!(removed_upgrade, super::UpgradeOutcome::Removed));
    }

    #[tokio::test]
    async fn password_reset_replaces_revokes_and_preserves_identity() {
        let Some(store) = test_store().await else {
            return;
        };
        let invite = unique_code();
        let installation = unique_code();
        let username = unique_name("resetuser");
        let display = unique_name("ResetUser");
        store.create_invite(&digest(&invite), 24).await.unwrap();
        assert!(
            signup(&store, &invite, &installation, &username, &display)
                .await
                .is_ok()
        );
        let (id, _, _) = store
            .password_account(&key(&username))
            .await
            .unwrap()
            .expect("account exists");
        let session_one = unique_code();
        let session_two = unique_code();
        for session in [&session_one, &session_two] {
            assert!(
                store
                    .create_session(&digest(session), id, None)
                    .await
                    .unwrap()
            );
        }

        let wrong = store
            .reset_password(
                &key(&username),
                &digest(&unique_code()),
                "$argon2id$new-hash".into(),
                &digest(&unique_code()),
            )
            .await
            .unwrap();
        assert!(matches!(wrong, super::ResetOutcome::Invalid));

        let first_token = unique_code();
        assert!(
            store
                .issue_password_reset(id, &digest(&first_token), 1)
                .await
                .unwrap()
        );
        let resetting_session = unique_code();
        let reset = store
            .reset_password(
                &key(&username),
                &digest(&first_token),
                "$argon2id$new-hash".into(),
                &digest(&resetting_session),
            )
            .await
            .unwrap();
        match &reset {
            super::ResetOutcome::Reset(contents) => {
                assert_eq!(contents.membership.id, id.to_string());
                assert_eq!(contents.membership.display_name, display);
            }
            super::ResetOutcome::Invalid => panic!("valid reset token succeeds"),
        }
        for session in [&session_one, &session_two] {
            let access = store.home(&digest(session)).await.unwrap();
            assert!(matches!(access, super::MembershipAccess::Unknown));
        }
        let access = store.home(&digest(&resetting_session)).await.unwrap();
        assert!(matches!(
            &access,
            super::MembershipAccess::Active(contents)
                if contents.membership.id == id.to_string()
        ));
        let access = store.home(&digest(&installation)).await.unwrap();
        assert!(
            matches!(access, super::MembershipAccess::Unknown),
            "the original installation credential is revoked by the reset"
        );

        let reused = store
            .reset_password(
                &key(&username),
                &digest(&first_token),
                "$argon2id$another-hash".into(),
                &digest(&unique_code()),
            )
            .await
            .unwrap();
        assert!(matches!(reused, super::ResetOutcome::Invalid));

        let second_token = unique_code();
        let third_token = unique_code();
        assert!(
            store
                .issue_password_reset(id, &digest(&second_token), 1)
                .await
                .unwrap()
        );
        assert!(
            store
                .issue_password_reset(id, &digest(&third_token), 1)
                .await
                .unwrap()
        );
        let replaced = store
            .reset_password(
                &key(&username),
                &digest(&second_token),
                "$argon2id$another-hash".into(),
                &digest(&unique_code()),
            )
            .await
            .unwrap();
        assert!(matches!(replaced, super::ResetOutcome::Invalid));
        let replacement = store
            .reset_password(
                &key(&username),
                &digest(&third_token),
                "$argon2id$another-hash".into(),
                &digest(&unique_code()),
            )
            .await
            .unwrap();
        assert!(matches!(replacement, super::ResetOutcome::Reset(_)));

        let other_invite = unique_code();
        let other_username = unique_name("resetother");
        store
            .create_invite(&digest(&other_invite), 24)
            .await
            .unwrap();
        assert!(
            signup(
                &store,
                &other_invite,
                &unique_code(),
                &other_username,
                &unique_name("ResetOther")
            )
            .await
            .is_ok()
        );
        let (other_id, _, _) = store
            .password_account(&key(&other_username))
            .await
            .unwrap()
            .expect("other account exists");
        let other_token = unique_code();
        assert!(
            store
                .issue_password_reset(other_id, &digest(&other_token), 1)
                .await
                .unwrap()
        );
        let wrong_account = store
            .reset_password(
                &key(&username),
                &digest(&other_token),
                "$argon2id$wrong-account-hash".into(),
                &digest(&unique_code()),
            )
            .await
            .unwrap();
        assert!(matches!(wrong_account, super::ResetOutcome::Invalid));

        let expired_token = unique_code();
        assert!(
            store
                .issue_password_reset(id, &digest(&expired_token), 1)
                .await
                .unwrap()
        );
        sqlx::query(
            "UPDATE password_resets SET expires_at = statement_timestamp() - interval '1 minute'",
        )
        .execute(&store.0)
        .await
        .unwrap();
        let expired = store
            .reset_password(
                &key(&username),
                &digest(&expired_token),
                "$argon2id$expired-hash".into(),
                &digest(&unique_code()),
            )
            .await
            .unwrap();
        assert!(matches!(expired, super::ResetOutcome::Invalid));
    }

    #[tokio::test]
    async fn admin_grant_revoke_and_require() {
        let Some(store) = test_store().await else {
            return;
        };
        let invite = unique_code();
        let username = unique_name("adminuser");
        let display = unique_name("AdminUser");
        store.create_invite(&digest(&invite), 24).await.unwrap();
        assert!(
            signup(&store, &invite, &unique_code(), &username, &display)
                .await
                .is_ok()
        );
        let (id, _, _) = store
            .password_account(&key(&username))
            .await
            .unwrap()
            .expect("account exists");
        assert!(!store.require_admin(id).await.unwrap());

        let not_admin = store
            .set_admin_by_username(&key(&username), false)
            .await
            .unwrap();
        assert!(matches!(not_admin, super::AdminOutcome::NotAdmin));

        assert!(matches!(
            store
                .set_admin_by_username(&key(&username), true)
                .await
                .unwrap(),
            super::AdminOutcome::Done
        ));
        assert!(store.require_admin(id).await.unwrap());

        assert!(matches!(
            store.set_admin_by_id(id, false).await.unwrap(),
            super::AdminOutcome::Done
        ));
        assert!(!store.require_admin(id).await.unwrap());

        // The host CLI grant recovers a server with no administrators.
        assert!(matches!(
            store
                .set_admin_by_username(&key(&username), true)
                .await
                .unwrap(),
            super::AdminOutcome::Done
        ));
        assert!(store.require_admin(id).await.unwrap());

        assert!(matches!(
            store
                .set_admin_by_username(&key(&unique_name("ghost")), true)
                .await
                .unwrap(),
            super::AdminOutcome::UnknownAccount
        ));

        let legacy_display = unique_name("LegacyNoAdmin");
        let legacy_id: uuid::Uuid = {
            let invite_id: uuid::Uuid = sqlx::query_scalar(
                "INSERT INTO invites (code_digest, expires_at)
                 VALUES ($1, statement_timestamp() + interval '1 day') RETURNING id",
            )
            .bind(digest(&unique_code()).as_slice())
            .fetch_one(&store.0)
            .await
            .unwrap();
            sqlx::query_scalar(
                "INSERT INTO memberships (invite_id, token_digest, display_name, display_name_key)
                 VALUES ($1, $2, $3, $4) RETURNING id",
            )
            .bind(invite_id)
            .bind(digest(&unique_code()).as_slice())
            .bind(&legacy_display)
            .bind(key(&legacy_display))
            .fetch_one(&store.0)
            .await
            .unwrap()
        };
        assert!(matches!(
            store.set_admin_by_id(legacy_id, true).await.unwrap(),
            super::AdminOutcome::NotAnAccount
        ));
        assert!(!store.require_admin(legacy_id).await.unwrap());
    }

    #[tokio::test]
    async fn appearance_round_trip() {
        use super::MembershipAccess;
        use uuid::Uuid;
        use voice_protocol::ServerTheme;

        let Some(store) = test_store().await else {
            return;
        };
        // Server appearance is global to the shared test database; start clean.
        store.clear_server_icon().await.unwrap();
        store.clear_theme().await.unwrap();

        let invite = unique_code();
        let token = unique_code();
        let username = unique_name("lookuser");
        let display = unique_name("Look");
        store.create_invite(&digest(&invite), 24).await.unwrap();
        let created = match signup(&store, &invite, &token, &username, &display).await {
            Ok(created) => created,
            Err(_) => panic!("signup should succeed"),
        };
        let id: Uuid = created.membership.id.parse().unwrap();
        assert!(created.membership.avatar.is_none());
        let listed = created
            .members
            .iter()
            .find(|member| member.id == created.membership.id)
            .expect("self in members");
        assert!(listed.avatar.is_none());
        assert!(created.server_icon.is_none());
        assert!(created.theme.is_none());

        let hash = "a".repeat(64);
        assert!(
            store
                .set_avatar(id, b"fake-png-bytes", &hash)
                .await
                .unwrap()
        );
        assert_eq!(
            store.member_avatar(id).await.unwrap(),
            Some((b"fake-png-bytes".to_vec(), hash.clone()))
        );

        let theme = ServerTheme {
            accent: "#ff8800".to_owned(),
            background: "#101010".to_owned(),
            surface: "#202020".to_owned(),
            text: "#eeeeee".to_owned(),
        };
        store.set_theme(&theme).await.unwrap();
        let limits = voice_protocol::AttachmentSettings {
            upload_max_bytes: 2 * 1024 * 1024,
            storage_max_bytes: 4 * 1024 * 1024 * 1024,
        };
        store.set_attachment_settings(&limits).await.unwrap();
        assert_eq!(store.attachment_settings().await.unwrap(), Some(limits));
        store
            .set_server_icon(b"icon-bytes", &"b".repeat(64))
            .await
            .unwrap();

        let home = match store.home(&digest(&token)).await.unwrap() {
            MembershipAccess::Active(home) => home,
            _ => panic!("active home"),
        };
        let expected_avatar = format!("/v1/members/{id}/avatar?v={}", &hash[..16]);
        assert_eq!(
            home.membership.avatar.as_deref(),
            Some(expected_avatar.as_str())
        );
        assert_eq!(
            home.members
                .iter()
                .find(|member| member.id == home.membership.id)
                .and_then(|member| member.avatar.as_deref()),
            Some(expected_avatar.as_str())
        );
        assert_eq!(
            home.server_icon.as_deref(),
            Some("/v1/server-icon?v=bbbbbbbbbbbbbbbb")
        );
        assert_eq!(home.theme, Some(theme));

        assert!(store.clear_avatar(id).await.unwrap());
        assert!(store.member_avatar(id).await.unwrap().is_none());
        store.clear_server_icon().await.unwrap();
        store.clear_theme().await.unwrap();
        let home = match store.home(&digest(&token)).await.unwrap() {
            MembershipAccess::Active(home) => home,
            _ => panic!("active home"),
        };
        assert!(home.membership.avatar.is_none());
        assert!(home.server_icon.is_none());
        assert!(home.theme.is_none());

        // Removal hides the avatar from members and serving queries.
        assert!(
            store
                .set_avatar(id, b"fake-png-bytes", &hash)
                .await
                .unwrap()
        );
        assert!(store.remove_member(id).await.unwrap());
        assert!(store.member_avatar(id).await.unwrap().is_none());
        let stored: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT thumbnail FROM memberships WHERE id = $1")
                .bind(id)
                .fetch_one(&store.0)
                .await
                .unwrap();
        assert!(stored.is_none());
    }

    async fn direct_member(store: &Store, tag: &str) -> uuid::Uuid {
        let invite = unique_code();
        store.create_invite(&digest(&invite), 24).await.unwrap();
        let home = signup(
            store,
            &invite,
            &unique_code(),
            &unique_name(tag),
            &unique_name(tag),
        )
        .await
        .ok()
        .expect("signup");
        home.membership.id.parse().unwrap()
    }

    fn rejected_message<T>(result: Result<T, TextError>) -> &'static str {
        match result {
            Err(TextError::Rejected(message)) => message,
            _ => panic!("expected rejection"),
        }
    }

    #[tokio::test]
    async fn direct_conversations_are_unique_per_pair_and_reject_self() {
        let Some(store) = test_store().await else {
            return;
        };
        let a = direct_member(&store, "dma").await;
        let b = direct_member(&store, "dmb").await;
        let c = direct_member(&store, "dmc").await;
        let ab = store
            .open_direct_conversation(a, &b.to_string(), None)
            .await
            .unwrap();
        let ba = store
            .open_direct_conversation(b, &a.to_string(), None)
            .await
            .unwrap();
        assert_eq!(ab.id, ba.id, "opening either direction reuses the pair");
        assert_eq!(ab.member.id, b.to_string());
        assert_eq!(ba.member.id, a.to_string());
        assert!(ab.available && ab.last_message.is_none());

        let ac = store
            .open_direct_conversation(a, &c.to_string(), None)
            .await
            .unwrap();
        assert_ne!(ab.id, ac.id);
        assert!(matches!(
            store
                .open_direct_conversation(a, &a.to_string(), None)
                .await,
            Err(TextError::Rejected(_))
        ));
        assert!(matches!(
            store.open_direct_conversation(a, "not-a-uuid", None).await,
            Err(TextError::Rejected(_))
        ));
    }

    #[tokio::test]
    async fn direct_messages_are_participant_only_and_scoped_in_lists() {
        let Some(store) = test_store().await else {
            return;
        };
        let a = direct_member(&store, "dma").await;
        let b = direct_member(&store, "dmb").await;
        let c = direct_member(&store, "dmc").await;
        let d = direct_member(&store, "dmd").await;
        assert!(matches!(
            store.set_admin_by_id(a, true).await.unwrap(),
            super::AdminOutcome::Done
        ));

        let ab = store
            .open_direct_conversation(a, &b.to_string(), None)
            .await
            .unwrap();
        let send_id = uuid::Uuid::new_v4().to_string();
        let first = store
            .send_direct(a, &ab.id, &send_id, "hello".into(), None, &[], None)
            .await
            .unwrap()
            .expect("sent");
        assert_eq!(first.body, "hello");
        // Retrying the same send id is idempotent.
        let retried = store
            .send_direct(a, &ab.id, &send_id, "hello".into(), None, &[], None)
            .await
            .unwrap()
            .expect("retained");
        assert_eq!(retried.id, first.id);

        let reply = store
            .send_direct(
                b,
                &ab.id,
                &uuid::Uuid::new_v4().to_string(),
                "reply".into(),
                None,
                &[],
                None,
            )
            .await
            .unwrap()
            .expect("sent");
        let page = store.direct_history(b, &ab.id, None, None).await.unwrap();
        let bodies: Vec<_> = page.messages.iter().map(|m| m.body.as_str()).collect();
        assert_eq!(bodies, ["hello", "reply"]);

        let list_a = store.direct_conversations(a, None).await.unwrap();
        assert_eq!(list_a.len(), 1);
        assert_eq!(list_a[0].id, ab.id);
        assert_eq!(list_a[0].member.id, b.to_string());
        let preview = list_a[0].last_message.as_ref().expect("preview");
        assert_eq!(preview.body, "reply");
        assert!(preview.sent_at_unix_ms.is_some());
        let list_b = store.direct_conversations(b, None).await.unwrap();
        assert_eq!(list_b[0].member.id, a.to_string());
        assert_eq!(
            list_b[0].last_message.as_ref().map(|m| m.body.as_str()),
            Some("reply")
        );
        assert!(
            store
                .direct_conversations(c, None)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .direct_conversations(d, None)
                .await
                .unwrap()
                .is_empty()
        );

        // B-C conversation: admin A is a third party and gets the same
        // rejection as outsider D (and as a missing conversation id).
        let bc = store
            .open_direct_conversation(b, &c.to_string(), None)
            .await
            .unwrap();
        let from_admin = rejected_message(store.direct_history(a, &bc.id, None, None).await);
        let from_outsider = rejected_message(store.direct_history(d, &bc.id, None, None).await);
        let from_missing = rejected_message(
            store
                .direct_history(d, &uuid::Uuid::new_v4().to_string(), None, None)
                .await,
        );
        assert_eq!(from_admin, from_outsider);
        assert_eq!(from_admin, from_missing);
        let send_admin = rejected_message(
            store
                .send_direct(
                    a,
                    &bc.id,
                    &uuid::Uuid::new_v4().to_string(),
                    "peek".into(),
                    None,
                    &[],
                    None,
                )
                .await,
        );
        let send_outsider = rejected_message(
            store
                .send_direct(
                    d,
                    &bc.id,
                    &uuid::Uuid::new_v4().to_string(),
                    "peek".into(),
                    None,
                    &[],
                    None,
                )
                .await,
        );
        assert_eq!(send_admin, send_outsider);
        assert!(
            store
                .direct_conversations(a, None)
                .await
                .unwrap()
                .iter()
                .all(|conversation| conversation.id != bc.id)
        );
        store
            .send_direct(
                c,
                &bc.id,
                &uuid::Uuid::new_v4().to_string(),
                "private".into(),
                None,
                &[],
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            store
                .direct_history(b, &bc.id, None, None)
                .await
                .unwrap()
                .messages
                .len(),
            1
        );
        assert_eq!(reply.author_id, b.to_string());

        // Latest-page history is ordered oldest-to-newest with cursor paging.
        for index in 0..52 {
            store
                .send_direct(
                    a,
                    &ab.id,
                    &uuid::Uuid::new_v4().to_string(),
                    format!("page {index}"),
                    None,
                    &[],
                    None,
                )
                .await
                .unwrap();
        }
        let latest = store.direct_history(b, &ab.id, None, None).await.unwrap();
        assert_eq!(latest.messages.len(), 50);
        assert!(latest.has_more);
        assert_eq!(latest.messages.first().unwrap().body, "page 2");
        assert_eq!(latest.messages.last().unwrap().body, "page 51");
        let older = store
            .direct_history(b, &ab.id, Some(latest.messages[0].id), None)
            .await
            .unwrap();
        assert!(!older.has_more);
        assert_eq!(
            older
                .messages
                .iter()
                .map(|m| m.body.as_str())
                .collect::<Vec<_>>(),
            ["hello", "reply", "page 0", "page 1"]
        );
    }

    #[tokio::test]
    async fn text_history_paginates_only_retained_messages() {
        let Ok(url) = std::env::var("DATABASE_URL") else {
            return;
        };
        let store = Store::connect(&url).await.expect("connect test database");
        let author = direct_member(&store, "history-pages").await;
        let channel = store
            .create_channel(
                &unique_name("history-pages"),
                voice_protocol::ChannelKind::Text,
            )
            .await
            .unwrap();
        let mut ids = Vec::new();
        for page in 0..52 {
            let message = store
                .send_text(
                    author,
                    &channel.id,
                    &Uuid::new_v4().to_string(),
                    format!("page {page}"),
                    None,
                    &[],
                    &[],
                    None,
                )
                .await
                .unwrap()
                .unwrap();
            ids.push(message.id);
        }
        let expired = ids.pop().unwrap();
        sqlx::query(
            "UPDATE text_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
        )
        .bind(expired)
        .execute(&store.0)
        .await
        .unwrap();

        let latest = store
            .text_history(author, &channel.id, None, Some(7))
            .await
            .unwrap();
        assert!(latest.has_more);
        assert_eq!(
            latest
                .messages
                .iter()
                .map(|message| message.id)
                .collect::<Vec<_>>(),
            ids[1..]
        );
        assert!(
            latest
                .messages
                .iter()
                .all(|m| m.expires_in_ms.is_some_and(|ms| ms > 0))
        );
        let older = store
            .text_history(author, &channel.id, Some(latest.messages[0].id), Some(7))
            .await
            .unwrap();
        assert!(!older.has_more);
        assert_eq!(
            older.messages.iter().map(|message| message.id).collect::<Vec<_>>(),
            ids[..1]
        );
    }

    #[tokio::test]
    async fn removed_members_lose_access_but_remaining_history_stays_readable() {
        let Some(store) = test_store().await else {
            return;
        };
        let a = direct_member(&store, "dma").await;
        let b = direct_member(&store, "dmb").await;
        let ab = store
            .open_direct_conversation(a, &b.to_string(), None)
            .await
            .unwrap();
        store
            .send_direct(
                a,
                &ab.id,
                &uuid::Uuid::new_v4().to_string(),
                "kept".into(),
                None,
                &[],
                None,
            )
            .await
            .unwrap();
        assert!(store.remove_member(b).await.unwrap());

        let list = store.direct_conversations(a, None).await.unwrap();
        let conversation = list
            .iter()
            .find(|conversation| conversation.id == ab.id)
            .expect("conversation remains listed");
        assert!(!conversation.available);
        assert_eq!(conversation.member.id, b.to_string());
        assert_eq!(
            conversation.last_message.as_ref().map(|m| m.body.as_str()),
            Some("kept")
        );
        let history = store.direct_history(a, &ab.id, None, None).await.unwrap();
        assert_eq!(history.messages.len(), 1);
        assert_eq!(history.messages[0].body, "kept");
        let message = rejected_message(
            store
                .send_direct(
                    a,
                    &ab.id,
                    &uuid::Uuid::new_v4().to_string(),
                    "blocked".into(),
                    None,
                    &[],
                    None,
                )
                .await,
        );
        assert!(message.contains("no longer available"));
        assert!(matches!(
            store
                .open_direct_conversation(a, &b.to_string(), None)
                .await,
            Err(TextError::Rejected(_))
        ));

        assert!(matches!(
            store.direct_conversations(b, None).await,
            Err(TextError::MembershipRemoved)
        ));
        assert!(matches!(
            store.direct_history(b, &ab.id, None, None).await,
            Err(TextError::MembershipRemoved)
        ));
        assert!(matches!(
            store
                .send_direct(
                    b,
                    &ab.id,
                    &uuid::Uuid::new_v4().to_string(),
                    "gone".into(),
                    None,
                    &[],
                    None
                )
                .await,
            Err(TextError::MembershipRemoved)
        ));
        assert!(matches!(
            store
                .open_direct_conversation(b, &a.to_string(), None)
                .await,
            Err(TextError::MembershipRemoved)
        ));
    }

    #[tokio::test]
    async fn reciprocal_direct_sends_run_concurrently() {
        let Some(store) = test_store().await else {
            return;
        };
        let a = direct_member(&store, "dma").await;
        let b = direct_member(&store, "dmb").await;
        let ab = store
            .open_direct_conversation(a, &b.to_string(), None)
            .await
            .unwrap();
        for index in 0..12 {
            let send_a = uuid::Uuid::new_v4().to_string();
            let send_b = uuid::Uuid::new_v4().to_string();
            let (from_a, from_b) = tokio::join!(
                store.send_direct(a, &ab.id, &send_a, format!("a{index}"), None, &[], None),
                store.send_direct(b, &ab.id, &send_b, format!("b{index}"), None, &[], None)
            );
            assert!(from_a.is_ok() && from_b.is_ok());
        }
        assert_eq!(
            store
                .direct_history(a, &ab.id, None, None)
                .await
                .unwrap()
                .messages
                .len(),
            24
        );
    }

    #[tokio::test]
    async fn display_name_change_updates_membership_and_authored_messages() {
        use voice_protocol::ChannelKind;
        let Some(store) = test_store().await else {
            return;
        };
        let a_token = unique_code();
        let b_token = unique_code();
        let a_username = unique_name("renuser");
        let b_username = unique_name("otheruser");
        let a_name = unique_name("Rename");
        let b_name = unique_name("Other");
        let invite = unique_code();
        store.create_invite(&digest(&invite), 24).await.unwrap();
        let a_home = signup(&store, &invite, &a_token, &a_username, &a_name)
            .await
            .ok()
            .expect("signup a");
        let a: uuid::Uuid = a_home.membership.id.parse().unwrap();
        let invite = unique_code();
        store.create_invite(&digest(&invite), 24).await.unwrap();
        let b_home = signup(&store, &invite, &b_token, &b_username, &b_name)
            .await
            .ok()
            .expect("signup b");
        let b: uuid::Uuid = b_home.membership.id.parse().unwrap();

        let channel = store
            .list_channels(ChannelKind::Text)
            .await
            .unwrap()
            .into_iter()
            .find(|channel| !channel.archived)
            .expect("text channel")
            .id;
        let send_id = uuid::Uuid::new_v4().to_string();
        store
            .send_text(
                a,
                &channel,
                &send_id,
                "before rename".into(),
                None,
                &[],
                &[],
                None,
            )
            .await
            .unwrap()
            .expect("text message sent");
        let ab = store
            .open_direct_conversation(a, &b.to_string(), None)
            .await
            .unwrap();
        let send_id = uuid::Uuid::new_v4().to_string();
        store
            .send_direct(
                a,
                &ab.id,
                &send_id,
                "dm before rename".into(),
                None,
                &[],
                None,
            )
            .await
            .unwrap()
            .expect("direct message sent");

        let renamed = unique_name("Renamed");
        assert!(matches!(
            store
                .change_display_name(a, renamed.clone(), &key(&renamed))
                .await
                .unwrap(),
            ChangeNameOutcome::Renamed
        ));
        let home = match store.home(&digest(&a_token)).await.unwrap() {
            MembershipAccess::Active(home) => home,
            _ => panic!("active home"),
        };
        assert_eq!(home.membership.id, a.to_string());
        assert_eq!(home.membership.display_name, renamed);
        assert_eq!(
            home.membership.username.as_deref(),
            Some(a_username.as_str())
        );
        assert_eq!(
            home.members
                .iter()
                .find(|member| member.id == a.to_string())
                .map(|member| member.display_name.as_str()),
            Some(renamed.as_str())
        );
        let text_author: String = sqlx::query_scalar(
            "SELECT author_name FROM text_messages WHERE author_id = $1 ORDER BY id DESC LIMIT 1",
        )
        .bind(a)
        .fetch_one(&store.0)
        .await
        .unwrap();
        assert_eq!(text_author, renamed);
        let dm_author: String = sqlx::query_scalar(
            "SELECT author_name FROM direct_messages WHERE author_id = $1 ORDER BY id DESC LIMIT 1",
        )
        .bind(a)
        .fetch_one(&store.0)
        .await
        .unwrap();
        assert_eq!(dm_author, renamed);
        let dm_list = store.direct_conversations(b, None).await.unwrap();
        let other = dm_list
            .iter()
            .find(|conversation| conversation.id == ab.id)
            .expect("conversation listed for b");
        assert_eq!(other.member.display_name, renamed);

        // Another active member's name (including case variants) is a conflict.
        let upper = b_name.to_uppercase();
        assert!(matches!(
            store
                .change_display_name(a, upper, &key(&b_name))
                .await
                .unwrap(),
            ChangeNameOutcome::NameTaken
        ));
        // Renaming to the member's own normalized name still succeeds.
        assert!(matches!(
            store
                .change_display_name(a, renamed.clone(), &key(&renamed))
                .await
                .unwrap(),
            ChangeNameOutcome::Renamed
        ));

        // Removed members cannot rename.
        assert!(store.remove_member(b).await.unwrap());
        let gone = unique_name("Gone");
        assert!(matches!(
            store
                .change_display_name(b, gone.clone(), &key(&gone))
                .await
                .unwrap(),
            ChangeNameOutcome::Removed
        ));
    }

    #[tokio::test]
    async fn text_replies_mentions_summaries_and_activity() {
        use uuid::Uuid;
        use voice_protocol::ChannelKind;

        let Some(store) = test_store().await else {
            return;
        };
        let author = direct_member(&store, "ctxa").await;
        let mentioned = direct_member(&store, "ctxm").await;
        let other = direct_member(&store, "ctxo").await;
        let removed = direct_member(&store, "ctxr").await;
        assert!(store.remove_member(removed).await.unwrap());
        let channel = store
            .create_channel(&unique_name("context"), ChannelKind::Text)
            .await
            .unwrap();

        let long_body = format!("  {}\n\tbody   text  ", "word ".repeat(40));
        let collapsed = long_body.split_whitespace().collect::<Vec<_>>().join(" ");
        let expected_excerpt: String = collapsed.chars().take(160).collect();
        assert_eq!(expected_excerpt.chars().count(), 160);
        let original = store
            .send_text(
                author,
                &channel.id,
                &Uuid::new_v4().to_string(),
                long_body,
                None,
                &[],
                &[],
                None,
            )
            .await
            .unwrap()
            .expect("original");
        assert_eq!(original.mentions, Vec::<String>::new());
        assert!(original.reply_to.is_none());

        let reply = store
            .send_text(
                author,
                &channel.id,
                &Uuid::new_v4().to_string(),
                "reply".into(),
                Some(original.id),
                &[
                    author.to_string(),
                    mentioned.to_string(),
                    mentioned.to_string(),
                    removed.to_string(),
                    "not-a-uuid".into(),
                    Uuid::new_v4().to_string(),
                ],
                &[],
                None,
            )
            .await
            .unwrap()
            .expect("reply");
        assert_eq!(reply.mentions, vec![mentioned.to_string()]);
        let preview = reply.reply_to.as_ref().expect("reply preview");
        assert_eq!(preview.id, original.id);
        assert_eq!(preview.author_id, author.to_string());
        assert_eq!(preview.excerpt, expected_excerpt);
        assert!(preview.sent_at_unix_ms.is_some());

        let page = store
            .text_history(mentioned, &channel.id, None, None)
            .await
            .unwrap();
        let stored_reply = page
            .messages
            .iter()
            .find(|message| message.id == reply.id)
            .expect("reply in history");
        assert_eq!(
            stored_reply.reply_to.as_ref().map(|preview| preview.id),
            Some(original.id)
        );
        assert_eq!(stored_reply.mentions, vec![mentioned.to_string()]);

        let other_channel = store
            .create_channel(&unique_name("context"), ChannelKind::Text)
            .await
            .unwrap();
        let cross = rejected_message(
            store
                .send_text(
                    author,
                    &other_channel.id,
                    &Uuid::new_v4().to_string(),
                    "bad reply".into(),
                    Some(original.id),
                    &[],
                    &[],
                    None,
                )
                .await,
        );
        assert!(cross.contains("reply target"));
        let missing = rejected_message(
            store
                .send_text(
                    author,
                    &channel.id,
                    &Uuid::new_v4().to_string(),
                    "missing target".into(),
                    Some(original.id + 1_000_000_000),
                    &[],
                    &[],
                    None,
                )
                .await,
        );
        assert!(missing.contains("reply target"));

        let latest = store
            .send_text(
                other,
                &channel.id,
                &Uuid::new_v4().to_string(),
                "latest".into(),
                None,
                &[],
                &[],
                None,
            )
            .await
            .unwrap()
            .expect("latest");
        let summaries = store
            .channel_summaries(mentioned, None)
            .await
            .unwrap()
            .expect("active member");
        let mention_summary = summaries
            .iter()
            .find(|summary| summary.channel_id == channel.id)
            .expect("channel summary");
        assert_eq!(mention_summary.latest_message_id, Some(latest.id));
        assert_eq!(mention_summary.latest_mention_id, Some(reply.id));
        let author_summary = store
            .channel_summaries(author, None)
            .await
            .unwrap()
            .unwrap()
            .into_iter()
            .find(|summary| summary.channel_id == channel.id)
            .unwrap();
        assert_eq!(author_summary.latest_message_id, Some(latest.id));
        assert_eq!(author_summary.latest_mention_id, None);
        let other_summary = store
            .channel_summaries(other, None)
            .await
            .unwrap()
            .unwrap()
            .into_iter()
            .find(|summary| summary.channel_id == channel.id)
            .unwrap();
        assert_eq!(other_summary.latest_mention_id, None);

        let own_latest = store
            .send_text(
                author,
                &channel.id,
                &Uuid::new_v4().to_string(),
                "own latest".into(),
                None,
                &[],
                &[],
                None,
            )
            .await
            .unwrap()
            .expect("own latest");
        let author_after_own = store
            .channel_summaries(author, None)
            .await
            .unwrap()
            .unwrap()
            .into_iter()
            .find(|summary| summary.channel_id == channel.id)
            .unwrap();
        assert_eq!(author_after_own.latest_message_id, Some(latest.id));
        assert_ne!(author_after_own.latest_message_id, Some(own_latest.id));

        let activity = store
            .live_text_activity(mentioned, reply.id, None)
            .await
            .unwrap()
            .expect("mentioned member gets activity");
        assert!(activity.mentions_caller);
        assert_eq!(
            store
                .live_text_activity(author, reply.id, None)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            store
                .live_text_activity(author, own_latest.id, None)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            store
                .live_text_activity(mentioned, reply.id + 1_000_000_000, None)
                .await
                .unwrap(),
            None
        );
        assert!(matches!(
            store.live_text_activity(removed, reply.id, None).await,
            Err(TextError::MembershipRemoved)
        ));
        assert!(
            store
                .channel_summaries(removed, None)
                .await
                .unwrap()
                .is_none()
        );

        // An expired target no longer produces reply context, even before pruning.
        sqlx::query(
            "UPDATE text_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
        )
        .bind(original.id)
        .execute(&store.0)
        .await
        .unwrap();
        let cutoff = store
            .text_history(mentioned, &channel.id, None, Some(7))
            .await
            .unwrap();
        assert!(
            cutoff
                .messages
                .iter()
                .all(|message| message.id != original.id)
        );
        let reply_cutoff = cutoff
            .messages
            .iter()
            .find(|message| message.id == reply.id)
            .expect("reply remains");
        assert!(reply_cutoff.reply_to.is_none());
        let expired = rejected_message(
            store
                .send_text(
                    author,
                    &channel.id,
                    &Uuid::new_v4().to_string(),
                    "expired target".into(),
                    Some(original.id),
                    &[],
                    &[],
                    Some(7),
                )
                .await,
        );
        assert!(expired.contains("reply target"));

        // Pruning the target clears the FK relation while the reply remains.
        store.prune_text(7).await.unwrap();
        let after_delete = store
            .text_history(mentioned, &channel.id, None, None)
            .await
            .unwrap();
        assert!(
            after_delete
                .messages
                .iter()
                .all(|message| message.id != original.id)
        );
        let reply_after = after_delete
            .messages
            .iter()
            .find(|message| message.id == reply.id)
            .expect("reply remains after target prune");
        assert!(reply_after.reply_to.is_none());

        // Archived channels stay in summaries and reject new sends.
        let channel_uuid = Uuid::parse_str(&channel.id).unwrap();
        assert!(
            store
                .set_channel_archived(channel_uuid, true)
                .await
                .unwrap()
                .is_some()
        );
        let archived = rejected_message(
            store
                .send_text(
                    author,
                    &channel.id,
                    &Uuid::new_v4().to_string(),
                    "archived send".into(),
                    None,
                    &[],
                    &[],
                    None,
                )
                .await,
        );
        assert!(archived.contains("archived"));
        let archived_summary = store
            .channel_summaries(mentioned, None)
            .await
            .unwrap()
            .unwrap()
            .into_iter()
            .find(|summary| summary.channel_id == channel.id)
            .expect("archived summary remains");
        assert_eq!(archived_summary.latest_message_id, Some(own_latest.id));
        assert_eq!(archived_summary.latest_mention_id, Some(reply.id));
        let archived_history = store
            .text_history(mentioned, &channel.id, None, None)
            .await
            .unwrap();
        assert!(
            archived_history
                .messages
                .iter()
                .any(|message| message.id == own_latest.id)
        );
    }

    #[tokio::test]
    async fn mention_list_is_capped_at_sixteen_active_members() {
        use uuid::Uuid;
        use voice_protocol::ChannelKind;

        let Some(store) = test_store().await else {
            return;
        };
        let author = direct_member(&store, "capa").await;
        let mut mentions = Vec::new();
        let mut expected = std::collections::HashSet::new();
        for index in 0..17 {
            let member = direct_member(&store, &format!("cap{index}")).await;
            expected.insert(member.to_string());
            mentions.push(member.to_string());
        }
        let channel = store
            .create_channel(&unique_name("cap"), ChannelKind::Text)
            .await
            .unwrap();
        let message = store
            .send_text(
                author,
                &channel.id,
                &Uuid::new_v4().to_string(),
                "everyone".into(),
                None,
                &mentions,
                &[],
                None,
            )
            .await
            .unwrap()
            .expect("message");
        assert_eq!(message.mentions.len(), 16);
        assert!(message.mentions.iter().all(|id| expected.contains(id)));
        assert!(message.mentions.iter().all(|id| id != &author.to_string()));
    }

    #[tokio::test]
    async fn direct_replies_are_scoped_to_conversation_and_retained_target() {
        use uuid::Uuid;

        let Some(store) = test_store().await else {
            return;
        };
        let a = direct_member(&store, "dra").await;
        let b = direct_member(&store, "drb").await;
        let c = direct_member(&store, "drc").await;
        let ab = store
            .open_direct_conversation(a, &b.to_string(), None)
            .await
            .unwrap();
        let ac = store
            .open_direct_conversation(a, &c.to_string(), None)
            .await
            .unwrap();

        let original = store
            .send_direct(
                a,
                &ab.id,
                &Uuid::new_v4().to_string(),
                "  first\n dm   message ".into(),
                None,
                &[],
                None,
            )
            .await
            .unwrap()
            .expect("original");
        let reply = store
            .send_direct(
                b,
                &ab.id,
                &Uuid::new_v4().to_string(),
                "response".into(),
                Some(original.id),
                &[],
                None,
            )
            .await
            .unwrap()
            .expect("reply");
        let preview = reply.reply_to.as_ref().expect("reply preview");
        assert_eq!(preview.id, original.id);
        assert_eq!(preview.author_id, a.to_string());
        assert_eq!(preview.excerpt, "first dm message");

        let history = store.direct_history(a, &ab.id, None, None).await.unwrap();
        let stored = history
            .messages
            .iter()
            .find(|message| message.id == reply.id)
            .expect("reply in history");
        assert_eq!(
            stored.reply_to.as_ref().map(|preview| preview.id),
            Some(original.id)
        );
        let list = store.direct_conversations(a, None).await.unwrap();
        let conversation = list
            .iter()
            .find(|conversation| conversation.id == ab.id)
            .expect("conversation");
        assert_eq!(
            conversation
                .last_message
                .as_ref()
                .and_then(|message| message.reply_to.as_ref())
                .map(|preview| preview.id),
            Some(original.id)
        );

        let cross = rejected_message(
            store
                .send_direct(
                    a,
                    &ac.id,
                    &Uuid::new_v4().to_string(),
                    "bad".into(),
                    Some(original.id),
                    &[],
                    None,
                )
                .await,
        );
        assert!(cross.contains("reply target"));
        let missing = rejected_message(
            store
                .send_direct(
                    a,
                    &ab.id,
                    &Uuid::new_v4().to_string(),
                    "bad".into(),
                    Some(original.id + 1_000_000_000),
                    &[],
                    None,
                )
                .await,
        );
        assert!(missing.contains("reply target"));

        sqlx::query(
            "UPDATE direct_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
        )
        .bind(original.id)
        .execute(&store.0)
        .await
        .unwrap();
        let cutoff = store
            .direct_history(a, &ab.id, None, Some(7))
            .await
            .unwrap();
        let reply_cutoff = cutoff
            .messages
            .iter()
            .find(|message| message.id == reply.id)
            .expect("reply remains");
        assert!(reply_cutoff.reply_to.is_none());
        let conversation_id = ab.id.parse().unwrap();
        for live in [
            store
                .live_direct_message(a, conversation_id, reply.id, Some(7))
                .await
                .unwrap()
                .expect("retained live reply"),
            store
                .live_direct_last_message(a, conversation_id, Some(7))
                .await
                .unwrap()
                .expect("participant can read latest live message")
                .expect("latest live reply"),
        ] {
            assert_eq!(live.id, reply.id);
            assert!(live.reply_to.is_none());
            assert!(live.expires_in_ms.is_some_and(|ms| ms > 0));
        }
        let cutoff_list = store.direct_conversations(a, Some(7)).await.unwrap();
        let conversation_cutoff = cutoff_list
            .iter()
            .find(|conversation| conversation.id == ab.id)
            .expect("conversation remains");
        assert!(
            conversation_cutoff
                .last_message
                .as_ref()
                .is_some_and(|message| message.reply_to.is_none())
        );
        let expired = rejected_message(
            store
                .send_direct(
                    a,
                    &ab.id,
                    &Uuid::new_v4().to_string(),
                    "expired target".into(),
                    Some(original.id),
                    &[],
                    Some(7),
                )
                .await,
        );
        assert!(expired.contains("reply target"));

        store.prune_text(7).await.unwrap();
        let after_delete = store.direct_history(a, &ab.id, None, None).await.unwrap();
        assert!(
            after_delete
                .messages
                .iter()
                .all(|message| message.id != original.id)
        );
        let reply_after = after_delete
            .messages
            .iter()
            .find(|message| message.id == reply.id)
            .expect("reply remains after target prune");
        assert!(reply_after.reply_to.is_none());
    }

    #[tokio::test]
    async fn legacy_messages_read_without_reply_or_mentions() {
        use uuid::Uuid;
        use voice_protocol::ChannelKind;

        let Some(store) = test_store().await else {
            return;
        };
        let author = direct_member(&store, "lega").await;
        let other = direct_member(&store, "legb").await;
        let channel = store
            .create_channel(&unique_name("legacy"), ChannelKind::Text)
            .await
            .unwrap();
        let legacy_text_id: i64 = sqlx::query_scalar(
            "INSERT INTO text_messages (channel_id, author_id, author_name, body)
             VALUES ($1, $2, 'Legacy', 'legacy text') RETURNING id",
        )
        .bind(Uuid::parse_str(&channel.id).unwrap())
        .bind(author)
        .fetch_one(&store.0)
        .await
        .unwrap();
        let page = store
            .text_history(author, &channel.id, None, None)
            .await
            .unwrap();
        let legacy_text = page
            .messages
            .iter()
            .find(|message| message.id == legacy_text_id)
            .expect("legacy text message");
        assert!(legacy_text.reply_to.is_none());
        assert!(legacy_text.mentions.is_empty());

        let conversation = store
            .open_direct_conversation(author, &other.to_string(), None)
            .await
            .unwrap();
        let legacy_direct_id: i64 = sqlx::query_scalar(
            "INSERT INTO direct_messages (conversation_id, author_id, author_name, body)
             VALUES ($1, $2, 'Legacy', 'legacy direct') RETURNING id",
        )
        .bind(Uuid::parse_str(&conversation.id).unwrap())
        .bind(author)
        .fetch_one(&store.0)
        .await
        .unwrap();
        let history = store
            .direct_history(author, &conversation.id, None, None)
            .await
            .unwrap();
        let legacy_direct = history
            .messages
            .iter()
            .find(|message| message.id == legacy_direct_id)
            .expect("legacy direct message");
        assert!(legacy_direct.reply_to.is_none());
    }

    fn test_upload(bytes: &[u8]) -> super::AttachmentFile {
        super::AttachmentFile {
            kind: voice_protocol::AttachmentKind::Image,
            display_name: "photo.png".to_owned(),
            media_type: "image/png".to_owned(),
            bytes: bytes.to_vec(),
            width: Some(1),
            height: Some(1),
            content_hash: "a".repeat(64),
        }
    }

    #[tokio::test]
    async fn message_mutations_enforce_channel_permissions_and_release_storage() {
        use super::AttachmentTarget;
        use voice_protocol::{ChannelKind, LinkPreview};

        let Some(store) = test_store().await else {
            return;
        };
        let author = direct_member(&store, "muta").await;
        let reader = direct_member(&store, "mutb").await;
        let admin = direct_member(&store, "mutc").await;
        let removed = direct_member(&store, "mutd").await;
        store.set_admin_by_id(admin, true).await.unwrap();
        store.remove_member(removed).await.unwrap();
        let channel = store
            .create_channel(&unique_name("mutate"), ChannelKind::Text)
            .await
            .unwrap();
        let channel_id = channel.id.parse().unwrap();
        let draft = store
            .create_attachment_draft(
                author,
                AttachmentTarget::Channel(channel.id.clone()),
                test_upload(b"test"),
                1 << 40,
            )
            .await
            .unwrap();
        let send_id = Uuid::new_v4().to_string();
        let first = store
            .send_text(
                author,
                &channel.id,
                &Uuid::new_v4().to_string(),
                "First".into(),
                None,
                &[reader.to_string()],
                &[],
                None,
            )
            .await
            .unwrap()
            .unwrap();
        let target = store
            .send_text(
                author,
                &channel.id,
                &send_id,
                "Original".into(),
                Some(first.id),
                &[reader.to_string()],
                &[draft.id.clone()],
                None,
            )
            .await
            .unwrap()
            .unwrap();
        for actor in [reader, admin] {
            assert!(
                rejected_message(
                    store
                        .edit_text(actor, &channel.id, target.id, "Unowned".into(), &[], None)
                        .await
                )
                .contains("own")
            );
        }
        assert!(
            rejected_message(
                store
                    .delete_text(reader, &channel.id, target.id, None)
                    .await
            )
            .contains("author")
        );
        assert!(matches!(
            store
                .edit_text(removed, &channel.id, target.id, "Removed".into(), &[], None)
                .await,
            Err(TextError::MembershipRemoved)
        ));
        assert!(matches!(
            store
                .delete_text(removed, &channel.id, target.id, None)
                .await,
            Err(TextError::MembershipRemoved)
        ));
        assert!(
            rejected_message(
                store
                    .edit_text(author, &channel.id, first.id, " ".into(), &[], None)
                    .await
            )
            .contains("Enter a message")
        );
        assert!(
            rejected_message(
                store
                    .edit_text(author, &channel.id, target.id, "\u{000c}".into(), &[], None)
                    .await
            )
            .contains("control characters")
        );
        assert!(
            rejected_message(
                store
                    .edit_text(author, &channel.id, target.id, "é".repeat(2049), &[], None)
                    .await
            )
            .contains("4096")
        );
        let mentions = [
            admin.to_string(),
            admin.to_string(),
            removed.to_string(),
            author.to_string(),
        ];
        let edited = store
            .edit_text(
                author,
                &channel.id,
                target.id,
                String::new(),
                &mentions,
                None,
            )
            .await
            .unwrap();
        assert_eq!(edited.id, target.id);
        assert_eq!(edited.sent_at_unix_ms, target.sent_at_unix_ms);
        assert_eq!(edited.author_id, target.author_id);
        assert_eq!(edited.reply_to, target.reply_to);
        assert_eq!(edited.attachments, target.attachments);
        assert_eq!(edited.mentions, [admin.to_string()]);
        assert!(edited.body.is_empty());
        assert!(edited.edited_at_unix_ms.is_some());
        let latest = store
            .edit_text(
                author,
                &channel.id,
                target.id,
                "Latest".into(),
                &mentions,
                None,
            )
            .await
            .unwrap();
        assert!(latest.edited_at_unix_ms > edited.edited_at_unix_ms);

        let reply = store
            .send_text(
                reader,
                &channel.id,
                &Uuid::new_v4().to_string(),
                "Reply".into(),
                Some(target.id),
                &[],
                &[],
                None,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply.reply_to.unwrap().excerpt, "Latest");
        let summary = store
            .channel_summary(reader, channel_id, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(summary.latest_message_id, Some(target.id));
        assert_eq!(summary.latest_mention_id, Some(first.id));

        let preview = LinkPreview {
            url: "https://example.com/".into(),
            domain: "example.com".into(),
            title: "Test".into(),
        };
        assert!(
            store
                .save_text_preview(
                    target.id,
                    channel_id,
                    &preview,
                    latest.edited_at_unix_ms,
                    None
                )
                .await
                .unwrap()
        );
        let draft_id: Uuid = draft.id.parse().unwrap();
        let stored_bytes = || {
            sqlx::query_scalar::<_, i64>(
                "SELECT COALESCE(SUM(byte_size), 0)::bigint FROM attachments WHERE id = $1",
            )
            .bind(draft_id)
            .fetch_one(&store.0)
        };
        assert_eq!(stored_bytes().await.unwrap(), 4);

        store.set_channel_archived(channel_id, true).await.unwrap();
        assert!(
            rejected_message(
                store
                    .edit_text(author, &channel.id, target.id, "Archived".into(), &[], None)
                    .await
            )
            .contains("archived")
        );
        store
            .delete_text(admin, &channel.id, target.id, None)
            .await
            .unwrap();
        store
            .delete_text(admin, &channel.id, target.id, None)
            .await
            .unwrap();
        assert!(
            store
                .send_text(
                    author,
                    &channel.id,
                    &send_id,
                    "Retry".into(),
                    None,
                    &[],
                    &[],
                    None
                )
                .await
                .unwrap()
                .is_none()
        );
        let page = store
            .text_history(reader, &channel.id, None, None)
            .await
            .unwrap();
        assert!(!page.messages.iter().any(|message| message.id == target.id));
        assert!(
            page.messages
                .iter()
                .find(|message| message.id == reply.id)
                .unwrap()
                .reply_to
                .is_none()
        );
        let summary = store
            .channel_summary(reader, channel_id, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(summary.latest_message_id, Some(first.id));
        assert_eq!(summary.latest_mention_id, Some(first.id));
        assert!(
            store
                .live_text_preview(reader, target.id, channel_id, None)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .fetch_attachment(reader, draft_id, None)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(stored_bytes().await.unwrap(), 0);
        store
            .delete_text(author, &channel.id, first.id, None)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn message_mutations_enforce_direct_participants_and_retention() {
        use super::AttachmentTarget;

        let Some(store) = test_store().await else {
            return;
        };
        let a = direct_member(&store, "mdira").await;
        let b = direct_member(&store, "mdirb").await;
        let admin = direct_member(&store, "mdirc").await;
        store.set_admin_by_id(admin, true).await.unwrap();
        let ab = store
            .open_direct_conversation(a, &b.to_string(), None)
            .await
            .unwrap();
        let ac = store
            .open_direct_conversation(a, &admin.to_string(), None)
            .await
            .unwrap();
        let first = store
            .send_direct(
                a,
                &ab.id,
                &Uuid::new_v4().to_string(),
                "First".into(),
                None,
                &[],
                None,
            )
            .await
            .unwrap()
            .unwrap();
        let draft = store
            .create_attachment_draft(
                a,
                AttachmentTarget::Direct(ab.id.clone()),
                test_upload(b"dm"),
                1 << 40,
            )
            .await
            .unwrap();
        let send_id = Uuid::new_v4().to_string();
        let target = store
            .send_direct(
                a,
                &ab.id,
                &send_id,
                "Original".into(),
                Some(first.id),
                &[draft.id.clone()],
                None,
            )
            .await
            .unwrap()
            .unwrap();
        let admin_chat = store
            .send_direct(
                a,
                &ac.id,
                &Uuid::new_v4().to_string(),
                "No admin override".into(),
                None,
                &[],
                None,
            )
            .await
            .unwrap()
            .unwrap();
        assert!(
            rejected_message(
                store
                    .edit_direct(admin, &ac.id, admin_chat.id, "Unowned".into(), None)
                    .await
            )
            .contains("own")
        );
        assert!(
            rejected_message(
                store
                    .delete_direct(admin, &ac.id, admin_chat.id, None)
                    .await
            )
            .contains("own")
        );
        for actor in [b, admin] {
            assert!(matches!(
                store
                    .edit_direct(actor, &ab.id, target.id, "Unowned".into(), None)
                    .await,
                Err(TextError::Rejected(_))
            ));
            assert!(matches!(
                store.delete_direct(actor, &ab.id, target.id, None).await,
                Err(TextError::Rejected(_))
            ));
        }
        assert!(matches!(
            store
                .edit_direct(a, &ac.id, target.id, "Wrong chat".into(), None)
                .await,
            Err(TextError::Rejected(_))
        ));
        store
            .delete_direct(a, &ac.id, target.id, None)
            .await
            .unwrap();
        assert!(
            rejected_message(
                store
                    .edit_direct(a, &ab.id, first.id, String::new(), None)
                    .await
            )
            .contains("Enter a message")
        );
        assert!(
            rejected_message(
                store
                    .edit_direct(a, &ab.id, target.id, "\0".into(), None)
                    .await
            )
            .contains("control characters")
        );
        let edited = store
            .edit_direct(a, &ab.id, target.id, String::new(), None)
            .await
            .unwrap();
        assert_eq!(edited.sent_at_unix_ms, target.sent_at_unix_ms);
        assert_eq!(edited.reply_to, target.reply_to);
        assert_eq!(edited.attachments, target.attachments);
        let list = store.direct_conversations(b, None).await.unwrap();
        let last = list
            .iter()
            .find(|conversation| conversation.id == ab.id)
            .unwrap()
            .last_message
            .as_ref()
            .unwrap();
        assert_eq!(last.id, target.id);
        assert!(last.body.is_empty());
        assert_eq!(last.edited_at_unix_ms, edited.edited_at_unix_ms);

        let reply = store
            .send_direct(
                b,
                &ab.id,
                &Uuid::new_v4().to_string(),
                "Reply".into(),
                Some(target.id),
                &[],
                None,
            )
            .await
            .unwrap()
            .unwrap();
        store
            .delete_direct(a, &ab.id, target.id, None)
            .await
            .unwrap();
        store
            .delete_direct(a, &ab.id, target.id, None)
            .await
            .unwrap();
        assert!(
            store
                .send_direct(a, &ab.id, &send_id, "Retry".into(), None, &[], None)
                .await
                .unwrap()
                .is_none()
        );
        let messages = store
            .direct_history(b, &ab.id, None, None)
            .await
            .unwrap()
            .messages;
        assert_eq!(
            messages
                .iter()
                .map(|message| message.id)
                .collect::<Vec<_>>(),
            [first.id, reply.id]
        );
        assert!(messages[1].reply_to.is_none());
        assert!(
            store
                .fetch_attachment(b, draft.id.parse().unwrap(), None)
                .await
                .unwrap()
                .is_none()
        );

        sqlx::query(
            "UPDATE direct_messages SET created_at = now() - interval '2 days' WHERE id = $1",
        )
        .bind(first.id)
        .execute(&store.0)
        .await
        .unwrap();
        assert!(matches!(
            store
                .edit_direct(a, &ab.id, first.id, "Expired".into(), Some(1))
                .await,
            Err(TextError::Rejected(_))
        ));
        store
            .delete_direct(a, &ab.id, first.id, Some(1))
            .await
            .unwrap();
        assert_eq!(
            store
                .direct_history(a, &ab.id, None, Some(1))
                .await
                .unwrap()
                .messages[0]
                .id,
            reply.id
        );
        store.remove_member(b).await.unwrap();
        let conversation_id = ab.id.parse().unwrap();
        assert!(
            store
                .live_direct_message(a, conversation_id, reply.id, None)
                .await
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            store
                .live_direct_message(b, conversation_id, reply.id, None)
                .await,
            Err(TextError::MembershipRemoved)
        ));
        assert!(matches!(
            store
                .edit_direct(a, &ab.id, first.id, "Unavailable".into(), None)
                .await,
            Err(TextError::Rejected(_))
        ));
        assert!(matches!(
            store.delete_direct(a, &ab.id, first.id, None).await,
            Err(TextError::Rejected(_))
        ));
        assert!(matches!(
            store.delete_direct(b, &ab.id, reply.id, None).await,
            Err(TextError::MembershipRemoved)
        ));
    }

    async fn active_attachment_storage(store: &Store) -> i64 {
        sqlx::query_scalar(
            "SELECT COALESCE(SUM(byte_size), 0)::bigint FROM attachments
             WHERE NOT (text_message_id IS NULL AND direct_message_id IS NULL
                        AND created_at <= statement_timestamp() - interval '1 hour')",
        )
        .fetch_one(&store.0)
        .await
        .unwrap()
    }

    async fn remove_attachment(store: &Store, id: &str) {
        sqlx::query("DELETE FROM attachments WHERE id = $1")
            .bind(Uuid::parse_str(id).unwrap())
            .execute(&store.0)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn attachments_are_scoped_attached_once_and_fetched_by_active_members() {
        use super::{AttachmentTarget, UploadError};
        use voice_protocol::{AttachmentKind, ChannelKind};

        let Some(store) = test_store().await else {
            return;
        };
        let a = direct_member(&store, "atta").await;
        let b = direct_member(&store, "attb").await;
        let c = direct_member(&store, "attc").await;
        let removed = direct_member(&store, "attd").await;
        assert!(store.remove_member(removed).await.unwrap());
        let channel_one = store
            .create_channel(&unique_name("attach1"), ChannelKind::Text)
            .await
            .unwrap();
        let channel_two = store
            .create_channel(&unique_name("attach2"), ChannelKind::Text)
            .await
            .unwrap();
        let huge_quota = 1_u64 << 40;

        let draft = store
            .create_attachment_draft(
                a,
                AttachmentTarget::Channel(channel_one.id.clone()),
                test_upload(b"attachment-one"),
                huge_quota,
            )
            .await
            .unwrap();
        assert_eq!(draft.kind, AttachmentKind::Image);
        assert_eq!(draft.name, "photo.png");
        assert_eq!(draft.media_type, "image/png");
        assert_eq!(draft.size_bytes, 14);
        assert_eq!(draft.width, Some(1));
        assert_eq!(draft.height, Some(1));
        let draft_id = Uuid::parse_str(&draft.id).unwrap();
        assert!(
            store
                .fetch_attachment(a, draft_id, None)
                .await
                .unwrap()
                .is_none()
        );

        // Drafts belong to their uploader and target.
        let stolen = store
            .send_text(
                b,
                &channel_one.id,
                &Uuid::new_v4().to_string(),
                "stolen".into(),
                None,
                &[],
                &[draft.id.clone()],
                None,
            )
            .await;
        assert!(matches!(stolen, Err(TextError::Rejected(_))));
        let wrong_channel = store
            .send_text(
                a,
                &channel_two.id,
                &Uuid::new_v4().to_string(),
                "wrong".into(),
                None,
                &[],
                &[draft.id.clone()],
                None,
            )
            .await;
        assert!(matches!(wrong_channel, Err(TextError::Rejected(_))));

        // Empty bodies need an attachment, and attachment lists are bounded.
        let empty = store
            .send_text(
                a,
                &channel_one.id,
                &Uuid::new_v4().to_string(),
                "   ".into(),
                None,
                &[],
                &[],
                None,
            )
            .await;
        assert!(matches!(empty, Err(TextError::Rejected(_))));
        let duplicate = store
            .send_text(
                a,
                &channel_one.id,
                &Uuid::new_v4().to_string(),
                "dupe".into(),
                None,
                &[],
                &[draft.id.clone(), draft.id.clone()],
                None,
            )
            .await;
        assert!(matches!(duplicate, Err(TextError::Rejected(_))));
        let too_many = (0..5)
            .map(|_| Uuid::new_v4().to_string())
            .collect::<Vec<_>>();
        let too_many = store
            .send_text(
                a,
                &channel_one.id,
                &Uuid::new_v4().to_string(),
                "many".into(),
                None,
                &[],
                &too_many,
                None,
            )
            .await;
        assert!(matches!(too_many, Err(TextError::Rejected(_))));

        let send_id = Uuid::new_v4().to_string();
        let message = store
            .send_text(
                a,
                &channel_one.id,
                &send_id,
                String::new(),
                None,
                &[],
                &[draft.id.clone()],
                None,
            )
            .await
            .unwrap()
            .expect("attachment message");
        assert!(message.body.is_empty());
        assert_eq!(message.attachments.len(), 1);
        assert_eq!(message.attachments[0].id, draft.id);
        assert_eq!(
            message.attachments[0].url,
            format!("/v1/attachments/{}", draft.id)
        );
        let fetched = store
            .fetch_attachment(b, draft_id, None)
            .await
            .unwrap()
            .expect("channel member can fetch");
        assert_eq!(fetched.media_type, "image/png");
        assert_eq!(fetched.data, b"attachment-one");
        assert_eq!(fetched.content_hash, "a".repeat(64));
        assert!(
            store
                .fetch_attachment(removed, draft_id, None)
                .await
                .unwrap()
                .is_none()
        );

        // Retrying the same send returns the retained message without
        // attaching the draft twice.
        let retried = store
            .send_text(
                a,
                &channel_one.id,
                &send_id,
                String::new(),
                None,
                &[],
                &[draft.id.clone()],
                None,
            )
            .await
            .unwrap()
            .expect("retained attachment message");
        assert_eq!(retried.id, message.id);
        assert_eq!(retried.attachments, message.attachments);
        let linked: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM attachments WHERE text_message_id = $1")
                .bind(message.id)
                .fetch_one(&store.0)
                .await
                .unwrap();
        assert_eq!(linked, 1);
        let reused = store
            .send_text(
                a,
                &channel_one.id,
                &Uuid::new_v4().to_string(),
                "again".into(),
                None,
                &[],
                &[draft.id.clone()],
                None,
            )
            .await;
        assert!(matches!(reused, Err(TextError::Rejected(_))));

        // Archived channels reject uploads and sends but keep retained
        // attachments readable.
        let archived_draft = store
            .create_attachment_draft(
                a,
                AttachmentTarget::Channel(channel_one.id.clone()),
                test_upload(b"pending-before-archive"),
                huge_quota,
            )
            .await
            .unwrap();
        assert!(
            store
                .set_channel_archived(Uuid::parse_str(&channel_one.id).unwrap(), true)
                .await
                .unwrap()
                .is_some()
        );
        assert!(matches!(
            store
                .create_attachment_draft(
                    a,
                    AttachmentTarget::Channel(channel_one.id.clone()),
                    test_upload(b"after-archive"),
                    huge_quota
                )
                .await,
            Err(UploadError::ChannelArchived)
        ));
        let archived_send = store
            .send_text(
                a,
                &channel_one.id,
                &Uuid::new_v4().to_string(),
                "archived".into(),
                None,
                &[],
                &[archived_draft.id],
                None,
            )
            .await;
        assert!(matches!(archived_send, Err(TextError::Rejected(_))));
        assert!(
            store
                .fetch_attachment(b, draft_id, None)
                .await
                .unwrap()
                .is_some()
        );
        assert!(matches!(
            store
                .create_attachment_draft(
                    removed,
                    AttachmentTarget::Channel(channel_two.id),
                    test_upload(b"removed"),
                    huge_quota
                )
                .await,
            Err(UploadError::MembershipRemoved)
        ));

        // Direct-message drafts are bound to one participant pair.
        let ab = store
            .open_direct_conversation(a, &b.to_string(), None)
            .await
            .unwrap();
        let ac = store
            .open_direct_conversation(a, &c.to_string(), None)
            .await
            .unwrap();
        let direct_draft = store
            .create_attachment_draft(
                a,
                AttachmentTarget::Direct(ab.id.clone()),
                test_upload(b"direct-attachment"),
                huge_quota,
            )
            .await
            .unwrap();
        let direct_id = Uuid::parse_str(&direct_draft.id).unwrap();
        assert!(
            store
                .fetch_attachment(a, direct_id, None)
                .await
                .unwrap()
                .is_none()
        );
        let wrong_conversation = store
            .send_direct(
                a,
                &ac.id,
                &Uuid::new_v4().to_string(),
                "wrong".into(),
                None,
                &[direct_draft.id.clone()],
                None,
            )
            .await;
        assert!(matches!(wrong_conversation, Err(TextError::Rejected(_))));
        let wrong_uploader = store
            .send_direct(
                b,
                &ab.id,
                &Uuid::new_v4().to_string(),
                "stolen".into(),
                None,
                &[direct_draft.id.clone()],
                None,
            )
            .await;
        assert!(matches!(wrong_uploader, Err(TextError::Rejected(_))));
        let direct_message = store
            .send_direct(
                a,
                &ab.id,
                &Uuid::new_v4().to_string(),
                String::new(),
                None,
                &[direct_draft.id.clone()],
                None,
            )
            .await
            .unwrap()
            .expect("direct attachment message");
        assert_eq!(direct_message.attachments.len(), 1);
        assert_eq!(
            store
                .fetch_attachment(b, direct_id, None)
                .await
                .unwrap()
                .unwrap()
                .data,
            b"direct-attachment"
        );
        assert!(
            store
                .fetch_attachment(c, direct_id, None)
                .await
                .unwrap()
                .is_none()
        );

        let expired_draft = store
            .create_attachment_draft(
                a,
                AttachmentTarget::Direct(ab.id.clone()),
                test_upload(b"expired"),
                huge_quota,
            )
            .await
            .unwrap();
        sqlx::query(
            "UPDATE attachments SET created_at = statement_timestamp() - interval '2 hours'
             WHERE id = $1",
        )
        .bind(Uuid::parse_str(&expired_draft.id).unwrap())
        .execute(&store.0)
        .await
        .unwrap();
        let expired_send = store
            .send_direct(
                a,
                &ab.id,
                &Uuid::new_v4().to_string(),
                "late".into(),
                None,
                &[expired_draft.id.clone()],
                None,
            )
            .await;
        assert!(matches!(expired_send, Err(TextError::Rejected(_))));
        store.prune_expired_attachment_drafts().await.unwrap();
        let expired_rows: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM attachments WHERE id = $1")
                .bind(Uuid::parse_str(&expired_draft.id).unwrap())
                .fetch_one(&store.0)
                .await
                .unwrap();
        assert_eq!(expired_rows, 0);

        // A removed partner blocks new drafts, while the remaining participant
        // can still read retained direct-message attachments.
        assert!(store.remove_member(b).await.unwrap());
        assert!(matches!(
            store
                .create_attachment_draft(
                    a,
                    AttachmentTarget::Direct(ab.id.clone()),
                    test_upload(b"late"),
                    huge_quota
                )
                .await,
            Err(UploadError::Rejected(_))
        ));
        assert!(
            store
                .fetch_attachment(b, direct_id, None)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .fetch_attachment(a, direct_id, None)
                .await
                .unwrap()
                .is_some()
        );
    }

    #[tokio::test]
    async fn attachment_quota_counts_pending_and_concurrent_uploads_and_frees_on_retention() {
        use super::AttachmentTarget;
        use voice_protocol::ChannelKind;

        let Some(store) = test_store().await else {
            return;
        };
        let a = direct_member(&store, "quota-a").await;
        let b = direct_member(&store, "quota-b").await;
        let channel = store
            .create_channel(&unique_name("quota"), ChannelKind::Text)
            .await
            .unwrap();
        let baseline = active_attachment_storage(&store).await;

        // Two concurrent uploads compete for the same remaining quota; only
        // one can commit.
        let limit = baseline as u64 + 100;
        let first = store.create_attachment_draft(
            a,
            AttachmentTarget::Channel(channel.id.clone()),
            test_upload(&[1_u8; 60]),
            limit,
        );
        let second = store.create_attachment_draft(
            a,
            AttachmentTarget::Channel(channel.id.clone()),
            test_upload(&[2_u8; 60]),
            limit,
        );
        let (first, second) = tokio::join!(first, second);
        let mut successes = vec![first, second]
            .into_iter()
            .filter_map(|result| result.ok())
            .collect::<Vec<_>>();
        assert_eq!(successes.len(), 1);
        let concurrent = successes.pop().unwrap();
        remove_attachment(&store, &concurrent.id).await;

        // Pending drafts count toward storage and remain counted after attach.
        let baseline = active_attachment_storage(&store).await;
        let limit = baseline as u64 + 100;
        let pending = store
            .create_attachment_draft(
                a,
                AttachmentTarget::Channel(channel.id.clone()),
                test_upload(&[3_u8; 100]),
                limit,
            )
            .await
            .unwrap();
        assert!(matches!(
            store
                .create_attachment_draft(
                    a,
                    AttachmentTarget::Channel(channel.id.clone()),
                    test_upload(&[4_u8; 1]),
                    limit
                )
                .await,
            Err(super::UploadError::StorageFull)
        ));
        let text_message = store
            .send_text(
                a,
                &channel.id,
                &Uuid::new_v4().to_string(),
                "with file".into(),
                None,
                &[],
                &[pending.id.clone()],
                None,
            )
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            store
                .create_attachment_draft(
                    a,
                    AttachmentTarget::Channel(channel.id.clone()),
                    test_upload(&[5_u8; 1]),
                    limit
                )
                .await,
            Err(super::UploadError::StorageFull)
        ));

        // Text retention removes attached bytes and frees quota.
        let text_attachment = Uuid::parse_str(&pending.id).unwrap();
        assert!(
            store
                .fetch_attachment(a, text_attachment, Some(7))
                .await
                .unwrap()
                .is_some()
        );
        sqlx::query(
            "UPDATE text_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
        )
        .bind(text_message.id)
        .execute(&store.0)
        .await
        .unwrap();
        assert!(
            store
                .fetch_attachment(a, text_attachment, None)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            store
                .fetch_attachment(a, text_attachment, Some(7))
                .await
                .unwrap()
                .is_none()
        );
        store.prune_text(7).await.unwrap();
        assert_eq!(active_attachment_storage(&store).await, baseline);
        assert!(
            store
                .fetch_attachment(a, text_attachment, None)
                .await
                .unwrap()
                .is_none()
        );

        // Direct-message retention frees its attachments too.
        let direct_draft = store
            .create_attachment_draft(
                a,
                AttachmentTarget::Direct(
                    store
                        .open_direct_conversation(a, &b.to_string(), None)
                        .await
                        .unwrap()
                        .id,
                ),
                test_upload(&[6_u8; 100]),
                limit,
            )
            .await
            .unwrap();
        let conversation = store.direct_conversations(a, None).await.unwrap();
        let direct_message = store
            .send_direct(
                a,
                &conversation[0].id,
                &Uuid::new_v4().to_string(),
                "dm file".into(),
                None,
                &[direct_draft.id.clone()],
                None,
            )
            .await
            .unwrap()
            .unwrap();
        let direct_attachment = Uuid::parse_str(&direct_draft.id).unwrap();
        assert!(
            store
                .fetch_attachment(a, direct_attachment, Some(7))
                .await
                .unwrap()
                .is_some()
        );
        sqlx::query(
            "UPDATE direct_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
        )
        .bind(direct_message.id)
        .execute(&store.0)
        .await
        .unwrap();
        assert!(
            store
                .fetch_attachment(a, direct_attachment, None)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            store
                .fetch_attachment(a, direct_attachment, Some(7))
                .await
                .unwrap()
                .is_none()
        );
        store.prune_text(7).await.unwrap();
        assert_eq!(active_attachment_storage(&store).await, baseline);
        assert!(
            store
                .fetch_attachment(a, direct_attachment, None)
                .await
                .unwrap()
                .is_none()
        );
        let freed = store
            .create_attachment_draft(
                a,
                AttachmentTarget::Channel(channel.id.clone()),
                test_upload(&[7_u8; 100]),
                limit,
            )
            .await
            .unwrap();
        remove_attachment(&store, &freed.id).await;

        // Expired drafts are excluded from quota even before cleanup.
        let baseline = active_attachment_storage(&store).await;
        let limit = baseline as u64 + 80;
        let expired = store
            .create_attachment_draft(
                a,
                AttachmentTarget::Channel(channel.id.clone()),
                test_upload(&[8_u8; 80]),
                limit,
            )
            .await
            .unwrap();
        sqlx::query(
            "UPDATE attachments SET created_at = statement_timestamp() - interval '2 hours'
             WHERE id = $1",
        )
        .bind(Uuid::parse_str(&expired.id).unwrap())
        .execute(&store.0)
        .await
        .unwrap();
        let fresh = store
            .create_attachment_draft(
                a,
                AttachmentTarget::Channel(channel.id.clone()),
                test_upload(&[9_u8; 80]),
                limit,
            )
            .await
            .unwrap();
        store.prune_expired_attachment_drafts().await.unwrap();
        let expired_rows: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM attachments WHERE id = $1")
                .bind(Uuid::parse_str(&expired.id).unwrap())
                .fetch_one(&store.0)
                .await
                .unwrap();
        assert_eq!(expired_rows, 0);
        remove_attachment(&store, &fresh.id).await;

        // Zero disables uploads entirely.
        assert!(matches!(
            store
                .create_attachment_draft(
                    a,
                    AttachmentTarget::Channel(channel.id),
                    test_upload(b"disabled"),
                    0
                )
                .await,
            Err(super::UploadError::StorageDisabled)
        ));
    }

    #[tokio::test]
    async fn link_previews_persist_authorize_and_follow_retention() {
        use voice_protocol::{ChannelKind, LinkPreview};

        let Some(store) = test_store().await else {
            return;
        };
        let a = direct_member(&store, "lpva").await;
        let b = direct_member(&store, "lpvb").await;
        let c = direct_member(&store, "lpvc").await;
        let channel = store
            .create_channel(&unique_name("lprev"), ChannelKind::Text)
            .await
            .unwrap();
        let other_channel = store
            .create_channel(&unique_name("lprev"), ChannelKind::Text)
            .await
            .unwrap();
        let channel_uuid = Uuid::parse_str(&channel.id).unwrap();
        let other_channel_uuid = Uuid::parse_str(&other_channel.id).unwrap();

        let message = store
            .send_text(
                a,
                &channel.id,
                &Uuid::new_v4().to_string(),
                "Read https://example.com/page.".into(),
                None,
                &[],
                &[],
                None,
            )
            .await
            .unwrap()
            .expect("text message");
        assert!(message.preview.is_none());
        assert!(
            store
                .claim_text_preview_attempt(message.id, None, None)
                .await
                .unwrap()
        );
        assert!(
            !store
                .claim_text_preview_attempt(message.id, None, None)
                .await
                .unwrap()
        );
        let preview = LinkPreview {
            url: "https://example.com/page".into(),
            domain: "example.com".into(),
            title: "Example".into(),
        };
        assert!(
            !store
                .save_text_preview(message.id, other_channel_uuid, &preview, None, None)
                .await
                .unwrap()
        );
        assert!(
            store
                .save_text_preview(message.id, channel_uuid, &preview, None, None)
                .await
                .unwrap()
        );
        assert!(
            !store
                .save_text_preview(message.id, channel_uuid, &preview, None, None)
                .await
                .unwrap()
        );
        // An edit can preserve the body and URL but still invalidate an in-flight preview.
        let edited = store
            .edit_text(a, &channel.id, message.id, message.body, &[], None)
            .await
            .unwrap();
        assert!(edited.preview.is_none());
        let revision = edited.edited_at_unix_ms.expect("text edit revision");
        assert!(
            !store
                .claim_text_preview_attempt(message.id, None, None)
                .await
                .unwrap()
        );
        assert!(
            !store
                .save_text_preview(message.id, channel_uuid, &preview, None, None)
                .await
                .unwrap()
        );
        assert!(
            store
                .claim_text_preview_attempt(message.id, Some(revision), None)
                .await
                .unwrap()
        );
        assert!(
            store
                .save_text_preview(message.id, channel_uuid, &preview, Some(revision), None)
                .await
                .unwrap()
        );
        let history = store
            .text_history(b, &channel.id, None, None)
            .await
            .unwrap();
        assert_eq!(
            history
                .messages
                .iter()
                .find(|m| m.id == message.id)
                .unwrap()
                .preview,
            Some(preview.clone())
        );
        assert_eq!(
            store
                .live_text_preview(b, message.id, channel_uuid, None)
                .await
                .unwrap(),
            Some(preview.clone())
        );
        assert_eq!(
            store
                .live_text_preview(b, message.id, other_channel_uuid, None)
                .await
                .unwrap(),
            None
        );

        let ab = store
            .open_direct_conversation(a, &b.to_string(), None)
            .await
            .unwrap();
        let ac = store
            .open_direct_conversation(a, &c.to_string(), None)
            .await
            .unwrap();
        let ab_uuid = Uuid::parse_str(&ab.id).unwrap();
        let ac_uuid = Uuid::parse_str(&ac.id).unwrap();
        let direct = store
            .send_direct(
                a,
                &ab.id,
                &Uuid::new_v4().to_string(),
                "Direct https://direct.example/path".into(),
                None,
                &[],
                None,
            )
            .await
            .unwrap()
            .expect("direct message");
        assert!(direct.preview.is_none());
        assert!(
            store
                .claim_direct_preview_attempt(direct.id, None, None)
                .await
                .unwrap()
        );
        assert!(
            !store
                .claim_direct_preview_attempt(direct.id, None, None)
                .await
                .unwrap()
        );
        let direct_preview = LinkPreview {
            url: "https://direct.example/path".into(),
            domain: "direct.example".into(),
            title: "Direct preview".into(),
        };
        assert!(
            !store
                .save_direct_preview(direct.id, ac_uuid, &direct_preview, None, None)
                .await
                .unwrap()
        );
        assert!(
            store
                .save_direct_preview(direct.id, ab_uuid, &direct_preview, None, None)
                .await
                .unwrap()
        );
        let edited = store
            .edit_direct(a, &ab.id, direct.id, direct.body, None)
            .await
            .unwrap();
        assert!(edited.preview.is_none());
        let revision = edited.edited_at_unix_ms.expect("direct edit revision");
        assert!(
            !store
                .claim_direct_preview_attempt(direct.id, None, None)
                .await
                .unwrap()
        );
        assert!(
            !store
                .save_direct_preview(direct.id, ab_uuid, &direct_preview, None, None)
                .await
                .unwrap()
        );
        assert!(
            store
                .claim_direct_preview_attempt(direct.id, Some(revision), None)
                .await
                .unwrap()
        );
        assert!(
            store
                .save_direct_preview(direct.id, ab_uuid, &direct_preview, Some(revision), None)
                .await
                .unwrap()
        );
        let direct_history = store.direct_history(b, &ab.id, None, None).await.unwrap();
        assert_eq!(
            direct_history
                .messages
                .iter()
                .find(|m| m.id == direct.id)
                .unwrap()
                .preview,
            Some(direct_preview.clone())
        );
        let other_history = store.direct_history(a, &ac.id, None, None).await.unwrap();
        assert!(other_history.messages.is_empty());
        let list = store.direct_conversations(b, None).await.unwrap();
        assert_eq!(
            list.iter()
                .find(|conversation| conversation.id == ab.id)
                .unwrap()
                .last_message
                .as_ref()
                .unwrap()
                .preview,
            Some(direct_preview.clone())
        );
        assert!(matches!(
            store.direct_history(c, &ab.id, None, None).await,
            Err(TextError::Rejected(_))
        ));

        assert!(store.remove_member(b).await.unwrap());
        assert!(matches!(
            store
                .live_text_preview(b, message.id, channel_uuid, None)
                .await,
            Err(TextError::MembershipRemoved)
        ));
        let retained_direct = store.direct_history(a, &ab.id, None, None).await.unwrap();
        assert_eq!(
            retained_direct.messages[0].preview.as_ref(),
            Some(&direct_preview)
        );

        // A preview that completes after retention expiry or deletion is discarded.
        let expired_text = store
            .send_text(
                a,
                &other_channel.id,
                &Uuid::new_v4().to_string(),
                "expired https://expired.example".into(),
                None,
                &[],
                &[],
                None,
            )
            .await
            .unwrap()
            .unwrap();
        sqlx::query(
            "UPDATE text_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
        )
        .bind(expired_text.id)
        .execute(&store.0)
        .await
        .unwrap();
        let expired_preview = LinkPreview {
            url: "https://expired.example".into(),
            domain: "expired.example".into(),
            title: "Expired".into(),
        };
        assert!(
            !store
                .claim_text_preview_attempt(expired_text.id, None, Some(7))
                .await
                .unwrap()
        );
        assert!(
            !store
                .save_text_preview(
                    expired_text.id,
                    other_channel_uuid,
                    &expired_preview,
                    None,
                    Some(7),
                )
                .await
                .unwrap()
        );
        assert!(
            store
                .save_text_preview(
                    expired_text.id,
                    other_channel_uuid,
                    &expired_preview,
                    None,
                    None
                )
                .await
                .unwrap()
        );

        let expired_direct = store
            .send_direct(
                a,
                &ac.id,
                &Uuid::new_v4().to_string(),
                "expired https://expired.example/dm".into(),
                None,
                &[],
                None,
            )
            .await
            .unwrap()
            .unwrap();
        sqlx::query(
            "UPDATE direct_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
        )
        .bind(expired_direct.id)
        .execute(&store.0)
        .await
        .unwrap();
        let expired_direct_preview = LinkPreview {
            url: "https://expired.example/dm".into(),
            domain: "expired.example".into(),
            title: "Expired direct".into(),
        };
        assert!(
            !store
                .claim_direct_preview_attempt(expired_direct.id, None, Some(7))
                .await
                .unwrap()
        );
        assert!(
            !store
                .save_direct_preview(
                    expired_direct.id,
                    ac_uuid,
                    &expired_direct_preview,
                    None,
                    Some(7),
                )
                .await
                .unwrap()
        );
        assert!(
            store
                .save_direct_preview(
                    expired_direct.id,
                    ac_uuid,
                    &expired_direct_preview,
                    None,
                    None
                )
                .await
                .unwrap()
        );

        store.prune_text(7).await.unwrap();
        let expired_previews: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM link_previews
             WHERE text_message_id = $1 OR direct_message_id = $2",
        )
        .bind(expired_text.id)
        .bind(expired_direct.id)
        .fetch_one(&store.0)
        .await
        .unwrap();
        assert_eq!(expired_previews, 0);
        assert!(
            !store
                .save_text_preview(
                    expired_text.id,
                    other_channel_uuid,
                    &expired_preview,
                    None,
                    None
                )
                .await
                .unwrap()
        );
        assert!(
            !store
                .save_direct_preview(
                    expired_direct.id,
                    ac_uuid,
                    &expired_direct_preview,
                    None,
                    None
                )
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn channel_read_markers_validate_counts_rewind_and_isolation() {
        use voice_protocol::ChannelKind;

        let Some(store) = test_store().await else {
            return;
        };
        let author = direct_member(&store, "rda").await;
        let reader = direct_member(&store, "rdb").await;
        let other = direct_member(&store, "rdc").await;
        let removed = direct_member(&store, "rdr").await;
        let channel = store
            .create_channel(&unique_name("reads"), ChannelKind::Text)
            .await
            .unwrap();
        let other_channel = store
            .create_channel(&unique_name("reads"), ChannelKind::Text)
            .await
            .unwrap();
        let channel_uuid = uuid::Uuid::parse_str(&channel.id).unwrap();
        let send = |body: &'static str, mentions: Vec<String>| {
            let store = store.clone();
            let channel_id = channel.id.clone();
            async move {
                store
                    .send_text(
                        author,
                        &channel_id,
                        &uuid::Uuid::new_v4().to_string(),
                        body.into(),
                        None,
                        &mentions,
                        &[],
                        None,
                    )
                    .await
                    .unwrap()
                    .expect("sent")
            }
        };
        let mentioned = send("one", vec![reader.to_string()]).await;
        let unread = send("two", Vec::new()).await;
        let own = store
            .send_text(
                reader,
                &channel.id,
                &uuid::Uuid::new_v4().to_string(),
                "mine".into(),
                None,
                &[],
                &[],
                None,
            )
            .await
            .unwrap()
            .expect("own");
        let summary = |member| {
            let store = store.clone();
            let channel_id = channel.id.clone();
            async move {
                store
                    .channel_summaries(member, None)
                    .await
                    .unwrap()
                    .expect("active member")
                    .into_iter()
                    .find(|summary| summary.channel_id == channel_id)
                    .unwrap()
            }
        };
        let before = summary(reader).await;
        assert_eq!(before.latest_message_id, Some(unread.id));
        assert_eq!(before.latest_mention_id, Some(mentioned.id));
        assert_eq!(before.last_read_message_id, None);
        assert_eq!(before.unread_count, 2);
        assert_eq!(before.mention_count, 1);

        let after_mention = store
            .mark_channel_read(reader, &channel.id, Some(mentioned.id), None)
            .await
            .unwrap();
        assert_eq!(after_mention.last_read_message_id, Some(mentioned.id));
        assert_eq!(after_mention.unread_count, 1);
        assert_eq!(after_mention.mention_count, 0);
        let author_summary = summary(author).await;
        assert_eq!(author_summary.last_read_message_id, None);
        assert_eq!(author_summary.unread_count, 1, "own messages are excluded");
        assert_eq!(summary(other).await.last_read_message_id, None);

        let rewound = store
            .mark_channel_unread(reader, &channel.id, mentioned.id, None)
            .await
            .unwrap();
        assert_eq!(rewound.last_read_message_id, None);
        assert_eq!(rewound.unread_count, 2);
        assert_eq!(rewound.mention_count, 1);
        store
            .mark_channel_read(reader, &channel.id, Some(unread.id), None)
            .await
            .unwrap();
        let partial = store
            .mark_channel_unread(reader, &channel.id, unread.id, None)
            .await
            .unwrap();
        assert_eq!(partial.last_read_message_id, Some(mentioned.id));
        assert_eq!(partial.unread_count, 1);
        assert_eq!(partial.mention_count, 0);
        assert!(partial.last_read_message_id.is_none_or(|id| id != own.id));

        assert!(matches!(
            store
                .mark_channel_read(reader, &other_channel.id, Some(mentioned.id), None)
                .await,
            Err(TextError::Rejected(_))
        ));
        assert!(matches!(
            store
                .mark_channel_read(reader, &channel.id, Some(own.id + 1_000_000), None)
                .await,
            Err(TextError::Rejected(_))
        ));
        assert!(matches!(
            store
                .mark_channel_unread(reader, &channel.id, own.id + 1_000_000, None)
                .await,
            Err(TextError::Rejected(_))
        ));

        store
            .delete_text(author, &channel.id, unread.id, None)
            .await
            .unwrap();
        let after_delete = summary(reader).await;
        assert_eq!(after_delete.last_read_message_id, Some(mentioned.id));
        assert_eq!(after_delete.unread_count, 0);
        assert!(matches!(
            store
                .mark_channel_read(reader, &channel.id, Some(unread.id), None)
                .await,
            Err(TextError::Rejected(_))
        ));
        let newest = send("newest", Vec::new()).await;
        let after_new = summary(reader).await;
        assert_eq!(after_new.unread_count, 1);
        store
            .mark_channel_read(reader, &channel.id, Some(newest.id), None)
            .await
            .unwrap();
        assert_eq!(summary(reader).await.unread_count, 0);

        sqlx::query(
            "UPDATE text_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
        )
        .bind(mentioned.id)
        .execute(&store.0)
        .await
        .unwrap();
        let limited = store
            .channel_summaries(reader, Some(7))
            .await
            .unwrap()
            .unwrap()
            .into_iter()
            .find(|summary| summary.channel_id == channel.id)
            .unwrap();
        assert_eq!(
            limited.unread_count, 0,
            "deleted and expired messages are excluded"
        );
        assert_eq!(limited.mention_count, 0);
        assert!(matches!(
            store
                .mark_channel_read(reader, &channel.id, Some(mentioned.id), Some(7))
                .await,
            Err(TextError::Rejected(_))
        ));
        assert!(matches!(
            store
                .mark_channel_unread(reader, &channel.id, mentioned.id, Some(7))
                .await,
            Err(TextError::Rejected(_))
        ));

        store.remove_member(removed).await.unwrap();
        assert!(matches!(
            store
                .mark_channel_read(removed, &channel.id, Some(newest.id), None)
                .await,
            Err(TextError::MembershipRemoved)
        ));
        assert!(
            store
                .channel_summaries(removed, None)
                .await
                .unwrap()
                .is_none(),
            "removed membership markers are not readable"
        );
        let _ = channel_uuid;
    }

    #[tokio::test]
    async fn direct_read_markers_validate_counts_rewind_and_isolation() {
        let Some(store) = test_store().await else {
            return;
        };
        let a = direct_member(&store, "read_a").await;
        let b = direct_member(&store, "read_b").await;
        let c = direct_member(&store, "read_c").await;
        let removed = direct_member(&store, "read_r").await;
        let conversation = store
            .open_direct_conversation(a, &b.to_string(), None)
            .await
            .unwrap();
        let conversation_id = conversation.id.clone();
        let send = |author: uuid::Uuid, body: &'static str| {
            let store = store.clone();
            let conversation_id = conversation_id.clone();
            async move {
                store
                    .send_direct(
                        author,
                        &conversation_id,
                        &uuid::Uuid::new_v4().to_string(),
                        body.into(),
                        None,
                        &[],
                        None,
                    )
                    .await
                    .unwrap()
                    .expect("sent")
            }
        };
        let mentioned = send(a, "one").await;
        let unread = send(a, "two").await;
        let own = send(b, "mine").await;
        let before = store
            .direct_conversation(b, &conversation_id, None)
            .await
            .unwrap();
        assert_eq!(before.last_read_message_id, None);
        assert_eq!(before.unread_count, 2);
        assert_eq!(before.mention_count, 0);
        assert_eq!(
            before.last_message.as_ref().map(|message| message.id),
            Some(own.id)
        );
        let author_view = store
            .direct_conversation(a, &conversation_id, None)
            .await
            .unwrap();
        assert_eq!(author_view.last_read_message_id, None);
        assert_eq!(author_view.unread_count, 1);

        let after = store
            .mark_direct_read(b, &conversation_id, Some(unread.id), None)
            .await
            .unwrap();
        assert_eq!(after.last_read_message_id, Some(unread.id));
        assert_eq!(after.unread_count, 0);
        assert_eq!(
            store
                .direct_conversation(a, &conversation_id, None)
                .await
                .unwrap()
                .last_read_message_id,
            None
        );
        let rewound = store
            .mark_direct_unread(b, &conversation_id, unread.id, None)
            .await
            .unwrap();
        assert_eq!(rewound.last_read_message_id, Some(mentioned.id));
        assert_eq!(rewound.unread_count, 1);

        let ac = store
            .open_direct_conversation(a, &c.to_string(), None)
            .await
            .unwrap();
        let other_message = store
            .send_direct(
                a,
                &ac.id,
                &uuid::Uuid::new_v4().to_string(),
                "other".into(),
                None,
                &[],
                None,
            )
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            store
                .mark_direct_read(b, &conversation_id, Some(other_message.id), None)
                .await,
            Err(TextError::Rejected(_))
        ));
        assert!(matches!(
            store.direct_conversation(c, &conversation_id, None).await,
            Err(TextError::Rejected(_))
        ));
        assert!(matches!(
            store
                .mark_direct_read(c, &conversation_id, Some(unread.id), None)
                .await,
            Err(TextError::Rejected(_))
        ));

        store
            .delete_direct(a, &conversation_id, unread.id, None)
            .await
            .unwrap();
        let after_delete = store
            .direct_conversation(b, &conversation_id, None)
            .await
            .unwrap();
        assert_eq!(after_delete.last_read_message_id, Some(mentioned.id));
        assert_eq!(after_delete.unread_count, 0);
        assert!(matches!(
            store
                .mark_direct_read(b, &conversation_id, Some(unread.id), None)
                .await,
            Err(TextError::Rejected(_))
        ));
        let newest = send(a, "newest").await;
        assert_eq!(
            store
                .direct_conversation(b, &conversation_id, None)
                .await
                .unwrap()
                .unread_count,
            1
        );
        store
            .mark_direct_read(b, &conversation_id, Some(newest.id), None)
            .await
            .unwrap();

        sqlx::query(
            "UPDATE direct_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
        )
        .bind(mentioned.id)
        .execute(&store.0)
        .await
        .unwrap();
        assert!(matches!(
            store
                .mark_direct_read(b, &conversation_id, Some(mentioned.id), Some(7))
                .await,
            Err(TextError::Rejected(_))
        ));

        store.remove_member(removed).await.unwrap();
        assert!(matches!(
            store
                .mark_direct_read(removed, &conversation_id, None, None)
                .await,
            Err(TextError::MembershipRemoved)
        ));
        assert!(matches!(
            store
                .direct_conversation(removed, &conversation_id, None)
                .await,
            Err(TextError::MembershipRemoved)
        ));
    }

    #[tokio::test]
    async fn pruning_retargets_read_markers_to_retained_messages() {
        use uuid::Uuid;
        use voice_protocol::ChannelKind;

        let Some(store) = test_store().await else {
            return;
        };
        let author = direct_member(&store, "pra").await;
        let reader = direct_member(&store, "prb").await;
        let channel = store
            .create_channel(&unique_name("prune"), ChannelKind::Text)
            .await
            .unwrap();
        let send_channel = |body: &'static str| {
            let store = store.clone();
            let channel_id = channel.id.clone();
            async move {
                store
                    .send_text(
                        author,
                        &channel_id,
                        &Uuid::new_v4().to_string(),
                        body.into(),
                        None,
                        &[],
                        &[],
                        None,
                    )
                    .await
                    .unwrap()
                    .unwrap()
            }
        };
        let first = send_channel("first").await;
        let second = send_channel("second").await;
        store
            .mark_channel_read(reader, &channel.id, Some(second.id), None)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE text_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
        )
        .bind(second.id)
        .execute(&store.0)
        .await
        .unwrap();
        assert!(store.prune_text(7).await.unwrap());
        let summary = store
            .channel_summaries(reader, Some(7))
            .await
            .unwrap()
            .unwrap()
            .into_iter()
            .find(|summary| summary.channel_id == channel.id)
            .unwrap();
        assert_eq!(summary.last_read_message_id, Some(first.id));
        assert_eq!(summary.unread_count, 0);
        sqlx::query(
            "UPDATE text_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
        )
        .bind(first.id)
        .execute(&store.0)
        .await
        .unwrap();
        store.prune_text(7).await.unwrap();
        let summary = store
            .channel_summaries(reader, None)
            .await
            .unwrap()
            .unwrap()
            .into_iter()
            .find(|summary| summary.channel_id == channel.id)
            .unwrap();
        assert_eq!(summary.last_read_message_id, None);
        assert_eq!(summary.unread_count, 0);

        let conversation = store
            .open_direct_conversation(author, &reader.to_string(), None)
            .await
            .unwrap();
        let send_direct = |body: &'static str| {
            let store = store.clone();
            let conversation_id = conversation.id.clone();
            async move {
                store
                    .send_direct(
                        author,
                        &conversation_id,
                        &Uuid::new_v4().to_string(),
                        body.into(),
                        None,
                        &[],
                        None,
                    )
                    .await
                    .unwrap()
                    .unwrap()
            }
        };
        let dm_first = send_direct("one").await;
        let dm_second = send_direct("two").await;
        store
            .mark_direct_read(reader, &conversation.id, Some(dm_second.id), None)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE direct_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
        )
        .bind(dm_second.id)
        .execute(&store.0)
        .await
        .unwrap();
        store.prune_text(7).await.unwrap();
        let direct = store
            .direct_conversation(reader, &conversation.id, Some(7))
            .await
            .unwrap();
        assert_eq!(direct.last_read_message_id, Some(dm_first.id));
        assert_eq!(direct.unread_count, 0);
        sqlx::query(
            "UPDATE direct_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
        )
        .bind(dm_first.id)
        .execute(&store.0)
        .await
        .unwrap();
        store.prune_text(7).await.unwrap();
        let direct = store
            .direct_conversation(reader, &conversation.id, None)
            .await
            .unwrap();
        assert_eq!(direct.last_read_message_id, None);
        assert_eq!(direct.unread_count, 0);
    }
}
