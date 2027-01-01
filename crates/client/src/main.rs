#![recursion_limit = "512"]
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod api;
mod app_icon;
mod audio;
mod call;
mod camera_capture;
mod creds;
mod gpui_shell;
mod media;
mod notifications;
mod private_fs;
mod profile;
mod screen_capture;
mod text;
mod update;
mod video;
mod voice;
mod worker;

use std::{env, path::PathBuf, process::ExitCode};

use crate::profile::Profile;

#[cfg(target_os = "linux")]
unsafe extern "C" {
    fn voice_quiet_alsa_errors();
}

fn main() -> ExitCode {
    #[cfg(target_os = "linux")]
    unsafe {
        voice_quiet_alsa_errors();
    }
    let directory = match profile_directory() {
        Ok(directory) => directory,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };
    match gpui_shell::run(Profile::new(directory)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Could not open Voice: {error}");
            ExitCode::FAILURE
        }
    }
}

fn profile_directory() -> Result<PathBuf, &'static str> {
    const USAGE: &str = "Usage: voice-client [--profile <directory>] [--ui gpui]";
    let mut args = env::args_os().skip(1);
    let mut directory: Option<PathBuf> = None;
    while let Some(flag) = args.next() {
        if flag == "--profile" {
            match args.next() {
                Some(path) if !path.is_empty() && directory.is_none() => {
                    directory = Some(path.into());
                }
                _ => return Err(USAGE),
            }
        } else if flag == "--ui" {
            // `--ui gpui` stays accepted for scripts written during the
            // egui-to-GPUI migration; GPUI is the only UI now.
            match args.next().as_deref() {
                Some(value) if value == "gpui" => {}
                _ => return Err(USAGE),
            }
        } else {
            return Err(USAGE);
        }
    }
    match directory {
        Some(directory) => Ok(directory),
        None => dirs::data_local_dir()
            .map(|directory| directory.join("voice"))
            .ok_or("Could not find your application data directory. Use --profile <directory>."),
    }
}
