//! Offline runner for the production NLMS echo canceller on raw f32le mono
//! 48 kHz reference and microphone tracks.

#[path = "../audio.rs"]
mod audio;

use std::fs;

use anyhow::{bail, Context, Result};

const FRAME_SAMPLES: usize = 960;

fn parse_arg(name: &str) -> Result<Option<String>> {
    let args: Vec<String> = std::env::args().collect();
    Ok(args
        .iter()
        .position(|arg| arg == name)
        .and_then(|index| args.get(index + 1))
        .cloned())
}

fn read_f32(path: &str) -> Result<Vec<f32>> {
    let bytes = fs::read(path).with_context(|| format!("read {path}"))?;
    if bytes.len() % 4 != 0 {
        bail!("input is not f32le");
    }
    Ok(bytes
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes(chunk.try_into().unwrap()))
        .collect())
}

fn write_f32(path: &str, samples: &[f32]) -> Result<()> {
    let mut bytes = Vec::with_capacity(samples.len() * 4);
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    fs::write(path, bytes).with_context(|| format!("write {path}"))
}

fn main() -> Result<()> {
    let lpb_path = parse_arg("--lpb")?.context("--lpb required")?;
    let mic_path = parse_arg("--mic")?.context("--mic required")?;
    let output_path = parse_arg("--output")?.context("--output required")?;
    let lpb = read_f32(&lpb_path)?;
    let mic = read_f32(&mic_path)?;
    if lpb.len() != mic.len() {
        bail!("lpb and mic lengths differ: {} vs {}", lpb.len(), mic.len());
    }
    if lpb.len() % FRAME_SAMPLES != 0 {
        bail!("length {} is not a multiple of 960", lpb.len());
    }
    let output = audio::run(&lpb, &mic);
    write_f32(&output_path, &output)
}
