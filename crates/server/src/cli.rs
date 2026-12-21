use std::{
    env,
    io::{self, Write},
};

use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand};
use serde::Serialize;
use uuid::Uuid;

use crate::{http, secret::Secret, store::Store};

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
enum MemberCommand {
    /// List active memberships as JSON.
    List,
    /// Remove a membership by ID.
    Remove { id: Uuid },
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
        Command::Serve => {
            let listen = setting("VOICE_LISTEN", "0.0.0.0:8080")?;
            let server_name = setting("VOICE_SERVER_NAME", "Voice")?;
            http::serve(store, &listen, server_name).await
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
        },
    }
}

#[derive(Serialize)]
struct CreatedInvite {
    id: Uuid,
    code: String,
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
