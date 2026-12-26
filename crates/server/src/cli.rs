use std::{
    env,
    io::{self, Write},
    net::{IpAddr, SocketAddr},
};

use anyhow::{Context, Result, anyhow, bail};
use caseless::Caseless;
use clap::{Parser, Subcommand, ValueEnum};
use serde::Serialize;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;
use voice_protocol::ChannelKind;

use crate::{
    http,
    name::{self, NameError},
    secret::Secret,
    store::Store,
};

#[derive(Parser)]
#[command(version, about = "Run and administer a voice server")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Start the server.
    Serve,
    /// Grant or revoke administrator access by account username.
    Admin {
        #[command(subcommand)]
        command: AdminCommand,
    },
    /// Manage single-use invites.
    Invite {
        #[command(subcommand)]
        command: InviteCommand,
    },
    /// Manage memberships.
    Member {
        #[command(subcommand)]
        command: MemberCommand,
    },
    /// Manage text and voice channels.
    Channel {
        #[command(subcommand)]
        command: ChannelCommand,
    },
}

#[derive(Subcommand)]
enum InviteCommand {
    /// Issue an invite and print its ID and code as JSON.
    Create {
        /// Hours until the invite expires.
        #[arg(long, default_value_t = 24, value_parser = clap::value_parser!(i32).range(1..))]
        hours: i32,
    },
    /// Revoke an unused invite by ID.
    Revoke { id: Uuid },
}

#[derive(Subcommand)]
enum AdminCommand {
    /// Grant administrator access to an account.
    Grant { username: String },
    /// Revoke administrator access from an account.
    Revoke { username: String },
}

#[derive(Subcommand)]
enum MemberCommand {
    /// List active memberships as JSON.
    List,
    /// Remove a membership by ID.
    Remove { id: Uuid },
    /// Issue a single-use password reset token for an account username and print it as JSON.
    ResetPassword {
        username: String,
        /// Hours until the reset token expires.
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(i32).range(1..=24))]
        hours: i32,
    },
}

#[derive(Subcommand)]
enum ChannelCommand {
    /// List active and archived channels of the chosen kind as JSON.
    List {
        #[arg(long, value_enum, default_value = "text")]
        kind: ChannelKindArg,
    },
    /// Create an active channel and print its record as JSON.
    Create {
        name: String,
        #[arg(long, value_enum, default_value = "text")]
        kind: ChannelKindArg,
    },
    /// Rename a channel by ID.
    Rename { id: Uuid, name: String },
    /// Archive a channel by ID without deleting its history.
    Archive { id: Uuid },
    /// Restore an archived channel by ID.
    Restore { id: Uuid },
}

#[derive(Clone, Copy, ValueEnum)]
enum ChannelKindArg {
    Text,
    Voice,
}

impl From<ChannelKindArg> for ChannelKind {
    fn from(kind: ChannelKindArg) -> Self {
        match kind {
            ChannelKindArg::Text => Self::Text,
            ChannelKindArg::Voice => Self::Voice,
        }
    }
}

pub(crate) async fn run() -> Result<()> {
    let cli = Cli::parse();
    let store = {
        let database_url = env::var("DATABASE_URL").map_err(|_| {
            anyhow!("Set DATABASE_URL to a PostgreSQL connection URL before running this command.")
        })?;
        Store::connect(&database_url).await?
    };

    match cli.command {
        Command::Admin { command } => {
            let (username, admin) = match command {
                AdminCommand::Grant { username } => (username, true),
                AdminCommand::Revoke { username } => (username, false),
            };
            let username_key: String = username.trim().nfd().default_case_fold().nfc().collect();
            match store
                .set_admin_by_username(&username_key, admin)
                .await
                .context("Could not change administrator access")?
            {
                crate::store::AdminOutcome::Done => print_json(&AdminGrantResult {
                    username: username.trim().to_owned(),
                    is_admin: admin,
                }),
                crate::store::AdminOutcome::UnknownAccount => {
                    bail!("No account has that username.")
                }
                crate::store::AdminOutcome::NotAnAccount => {
                    bail!("That membership has no account username or password.")
                }
                crate::store::AdminOutcome::Removed => {
                    bail!("That account was removed.")
                }
                crate::store::AdminOutcome::NotAdmin => {
                    bail!("That account is not an administrator.")
                }
            }
        }
        Command::Serve => {
            let listen = setting("VOICE_LISTEN", "0.0.0.0:8080")?;
            let server_name = setting("VOICE_SERVER_NAME", "Voice")?;
            let retention_days = text_retention_days()?;
            let attachment_limits = attachment_limits()?;
            let link_previews = link_previews_enabled()?;
            let trusted_proxies = trusted_proxies()?;
            http::serve(
                store,
                &listen,
                server_name,
                retention_days,
                attachment_limits,
                link_previews,
                trusted_proxies,
                media_settings(),
            )
            .await
        }
        Command::Invite { command } => match command {
            InviteCommand::Create { hours } => {
                let secret = Secret::generate()
                    .map_err(|_| anyhow!("Could not generate an invite code."))?;
                let id = store
                    .create_invite(&secret.digest, hours)
                    .await
                    .context("Could not create the invite")?;
                print_json(&CreatedInvite {
                    id,
                    code: secret.value,
                })
            }
            InviteCommand::Revoke { id } => {
                if !store
                    .revoke_invite(id)
                    .await
                    .context("Could not revoke the invite")?
                {
                    bail!(
                        "No unused invite has that ID. Revoking an invite does not remove a membership."
                    );
                }
                Ok(())
            }
        },
        Command::Member { command } => match command {
            MemberCommand::List => {
                let members = store
                    .list_members()
                    .await
                    .context("Could not list memberships")?;
                print_json(&members)
            }
            MemberCommand::Remove { id } => {
                if !store
                    .remove_member(id)
                    .await
                    .context("Could not remove the membership")?
                {
                    bail!("No active membership has that ID.");
                }
                Ok(())
            }
            MemberCommand::ResetPassword { username, hours } => {
                let username_key: String =
                    username.trim().nfd().default_case_fold().nfc().collect();
                let account = store
                    .password_account(&username_key)
                    .await
                    .context("Could not look up the account")?;
                let Some((membership_id, password_hash, removed)) = account else {
                    bail!("No account has that username.");
                };
                if removed || password_hash.is_none() {
                    bail!("That membership has no account password to reset.");
                }
                let secret =
                    Secret::generate().map_err(|_| anyhow!("Could not generate a reset token."))?;
                if !store
                    .issue_password_reset(membership_id, &secret.digest, hours)
                    .await
                    .context("Could not create the reset token")?
                {
                    bail!("That membership has no account password to reset.");
                }
                print_json(&CreatedPasswordReset {
                    username: username.trim().to_owned(),
                    token: secret.value,
                    expires_in_hours: hours,
                })
            }
        },
        Command::Channel { command } => match command {
            ChannelCommand::List { kind } => {
                let channels = store
                    .list_channels(kind.into())
                    .await
                    .context("Could not list channels")?;
                print_json(&channels)
            }
            ChannelCommand::Create { name, kind } => {
                let name = channel_name(&name)?;
                let channel = store
                    .create_channel(&name, kind.into())
                    .await
                    .context("Could not create the channel")?;
                print_json(&channel)
            }
            ChannelCommand::Rename { id, name } => {
                let name = channel_name(&name)?;
                if store
                    .rename_channel(id, &name)
                    .await
                    .context("Could not rename the channel")?
                    .is_none()
                {
                    bail!("No channel has that ID.");
                }
                Ok(())
            }
            ChannelCommand::Archive { id } => set_archived(&store, id, true).await,
            ChannelCommand::Restore { id } => set_archived(&store, id, false).await,
        },
    }
}

#[derive(Serialize)]
struct CreatedInvite {
    id: Uuid,
    code: String,
}

#[derive(Serialize)]
struct AdminGrantResult {
    username: String,
    is_admin: bool,
}

#[derive(Serialize)]
struct CreatedPasswordReset {
    username: String,
    token: String,
    expires_in_hours: i32,
}

fn media_settings() -> Result<http::MediaSettings> {
    let listen = setting("VOICE_MEDIA_LISTEN", "0.0.0.0:8444")?
        .parse::<SocketAddr>()
        .context("VOICE_MEDIA_LISTEN must be an IP address and UDP port")?;
    let advertise = setting("VOICE_MEDIA_IP", "")?;
    let advertise = if advertise.is_empty() {
        None
    } else {
        let ip = advertise
            .parse::<IpAddr>()
            .context("VOICE_MEDIA_IP must be an IP address")?;
        if ip.is_unspecified() || ip.is_multicast() || ip.is_ipv4() != listen.is_ipv4() {
            bail!(
                "VOICE_MEDIA_IP must be a unicast address in the VOICE_MEDIA_LISTEN address family."
            );
        }
        Some(ip)
    };
    Ok(http::MediaSettings { listen, advertise })
}

const MIN_UPLOAD_MAX_BYTES: u64 = 1024;
const MAX_UPLOAD_MAX_BYTES: u64 = 256 * 1024 * 1024;
const DEFAULT_UPLOAD_MAX_BYTES: u64 = 100 * 1024 * 1024;
const DEFAULT_STORAGE_MAX_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_STORAGE_MAX_BYTES: u64 = 1024 * 1024 * 1024 * 1024;

fn attachment_limits() -> Result<http::AttachmentLimits> {
    let upload = setting("VOICE_UPLOAD_MAX_BYTES", "")?;
    let storage = setting("VOICE_STORAGE_MAX_BYTES", "")?;
    let message = setting("VOICE_MESSAGE_MAX_BYTES", "")?;
    parse_attachment_limits(&upload, &storage, &message)
}

fn parse_attachment_limits(
    upload: &str,
    storage: &str,
    message: &str,
) -> Result<http::AttachmentLimits> {
    let upload_max_bytes = if upload.is_empty() {
        DEFAULT_UPLOAD_MAX_BYTES
    } else {
        upload
            .parse::<u64>()
            .ok()
            .filter(|value| (MIN_UPLOAD_MAX_BYTES..=MAX_UPLOAD_MAX_BYTES).contains(value))
            .ok_or_else(|| {
                anyhow!("VOICE_UPLOAD_MAX_BYTES must be between 1024 and 268435456 bytes.")
            })?
    };
    let storage_max_bytes = if storage.is_empty() {
        DEFAULT_STORAGE_MAX_BYTES
    } else {
        storage
            .parse::<u64>()
            .ok()
            .filter(|value| *value <= MAX_STORAGE_MAX_BYTES)
            .ok_or_else(|| {
                anyhow!("VOICE_STORAGE_MAX_BYTES must be between 0 and 1099511627776 bytes.")
            })?
    };
    let message_max_bytes = if message.is_empty() {
        http::DEFAULT_MESSAGE_MAX_BYTES
    } else {
        message
            .parse::<u64>()
            .ok()
            .filter(|value| {
                (http::MIN_MESSAGE_MAX_BYTES..=http::MAX_MESSAGE_MAX_BYTES).contains(value)
            })
            .ok_or_else(|| {
                anyhow!("VOICE_MESSAGE_MAX_BYTES must be between 256 and 1048576 bytes.")
            })?
    };
    Ok(http::AttachmentLimits {
        upload_max_bytes,
        storage_max_bytes,
        message_max_bytes,
    })
}

fn trusted_proxies() -> Result<http::TrustedProxies> {
    let raw = setting("VOICE_TRUSTED_PROXIES", "")?;
    if raw.trim().is_empty() {
        Ok(http::TrustedProxies::loopback())
    } else {
        http::TrustedProxies::parse(&raw).map_err(anyhow::Error::msg)
    }
}

fn link_previews_enabled() -> Result<bool> {
    parse_link_previews(&setting("VOICE_LINK_PREVIEWS", "on")?)
}

fn parse_link_previews(value: &str) -> Result<bool> {
    if value.is_empty() {
        return Ok(true);
    }
    match value.to_ascii_lowercase().as_str() {
        "on" | "true" | "1" => Ok(true),
        "off" | "false" | "0" => Ok(false),
        _ => bail!("VOICE_LINK_PREVIEWS must be on or off."),
    }
}

fn text_retention_days() -> Result<Option<i32>> {
    let value = setting("VOICE_TEXT_RETENTION_DAYS", "")?;
    if value.is_empty() {
        return Ok(None);
    }
    value
        .parse::<i32>()
        .ok()
        .filter(|days| (1..=36_500).contains(days))
        .map(Some)
        .ok_or_else(|| {
            anyhow!("VOICE_TEXT_RETENTION_DAYS must be between 1 and 36500 days, or empty.")
        })
}

fn channel_name(input: &str) -> Result<String> {
    name::normalize(input).map_err(|error| match error {
        NameError::Length => anyhow!("Enter a channel name between 1 and 64 characters."),
        NameError::Control => anyhow!("Channel names cannot contain control characters."),
    })
}

async fn set_archived(store: &Store, id: Uuid, archived: bool) -> Result<()> {
    let operation = if archived { "archive" } else { "restore" };
    if store
        .set_channel_archived(id, archived)
        .await
        .with_context(|| format!("Could not {operation} the channel"))?
        .is_none()
    {
        bail!("No channel has that ID.");
    }
    Ok(())
}

fn setting(name: &str, default: &str) -> Result<String> {
    match env::var(name) {
        Ok(value) => Ok(value),
        Err(env::VarError::NotPresent) => Ok(default.into()),
        Err(env::VarError::NotUnicode(_)) => bail!("{name} must be valid UTF-8."),
    }
}

fn print_json(value: &impl Serialize) -> Result<()> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, value).context("Could not write JSON output")?;
    writeln!(stdout).context("Could not finish writing JSON output")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_limits_parse_defaults_boundaries_and_empty_values() {
        let defaults = parse_attachment_limits("", "", "").unwrap();
        assert_eq!(defaults.upload_max_bytes, 100 * 1024 * 1024);
        assert_eq!(defaults.storage_max_bytes, 1024 * 1024 * 1024);
        assert_eq!(defaults.message_max_bytes, 4096);

        let bounds = parse_attachment_limits("1024", "0", "256").unwrap();
        assert_eq!(bounds.upload_max_bytes, 1024);
        assert_eq!(bounds.storage_max_bytes, 0);
        assert_eq!(bounds.message_max_bytes, 256);

        let maximum = parse_attachment_limits("268435456", "1099511627776", "1048576").unwrap();
        assert_eq!(maximum.upload_max_bytes, 268_435_456);
        assert_eq!(maximum.storage_max_bytes, 1_099_511_627_776);
        assert_eq!(maximum.message_max_bytes, 1_048_576);

        assert!(parse_attachment_limits("1023", "", "").is_err());
        assert!(parse_attachment_limits("268435457", "", "").is_err());
        assert!(parse_attachment_limits("1024.5", "", "").is_err());
        assert!(parse_attachment_limits("1024", "1099511627777", "").is_err());
        assert!(parse_attachment_limits("1024", "-1", "").is_err());
        assert!(parse_attachment_limits("1024", "1024", "255").is_err());
        assert!(parse_attachment_limits("1024", "1024", "1048577").is_err());
    }

    #[test]
    fn link_previews_parse_default_off_and_invalid_values() {
        assert!(parse_link_previews("").unwrap());
        assert!(parse_link_previews("on").unwrap());
        assert!(parse_link_previews("ON").unwrap());
        assert!(!parse_link_previews("off").unwrap());
        assert!(!parse_link_previews("false").unwrap());
        assert!(parse_link_previews("maybe").is_err());
    }
}
