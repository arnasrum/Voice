//! Offline DeepFilterNet3 runner mirroring `crates/client/src/audio/denoise.rs`
//! (`DfTract::default()` on 48 kHz mono 10 ms frames). Raw f32le mono I/O.

use std::fs;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use deep_filter_rt::tract::DfTract;
use ndarray::{ArrayView2, ArrayViewMut2};

const HOP: usize = 480;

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
        bail!("input is not f32le: {} bytes", bytes.len());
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

fn run_pass(df: &mut DfTract, input: &[f32], output: &mut [f32], timings: Option<&mut Vec<u64>>) -> Result<()> {
    let mut timings = timings;
    for (frame_index, frame) in input.chunks_exact(HOP).enumerate() {
        let start_index = frame_index * HOP;
        let noisy = ArrayView2::from_shape((1, HOP), frame)?;
        let enhanced =
            ArrayViewMut2::from_shape((1, HOP), &mut output[start_index..start_index + HOP])?;
        let started = Instant::now();
        let _lsnr = df.process(noisy, enhanced)?;
        if let Some(timings) = timings.as_deref_mut() {
            timings.push(started.elapsed().as_nanos() as u64);
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let input_path = parse_arg("--input")?.context("--input required")?;
    let output_path = parse_arg("--output")?.context("--output required")?;
    let stats_path = parse_arg("--stats")?.context("--stats required")?;
    let repeats: usize = parse_arg("--repeats")?
        .unwrap_or_else(|| "3".to_owned())
        .parse()
        .context("--repeats")?;

    let input = read_f32(&input_path)?;
    if input.len() % HOP != 0 {
        bail!("input length {} is not a multiple of {HOP}", input.len());
    }
    let mut output = vec![0.0_f32; input.len()];
    let mut df = DfTract::default();
    let delay = df.delay();

    // Output from a fresh model, matching a new call's Enhanced suppressor.
    let mut output_df = DfTract::default();
    run_pass(&mut output_df, &input, &mut output, None)?;

    let mut frame_ns: Vec<u64> = Vec::new();
    let mut pass_ns: Vec<u64> = Vec::new();
    if repeats > 0 {
        // One untimed pass warms the tract plan and allocator before CPU measurement.
        let mut buffer = vec![0.0_f32; input.len()];
        run_pass(&mut df, &input, &mut buffer, None)?;
        frame_ns.reserve(input.len() / HOP * repeats);
        pass_ns.reserve(repeats);
        for _ in 0..repeats {
            let mut timings = Vec::with_capacity(input.len() / HOP);
            let pass_start = Instant::now();
            run_pass(&mut df, &input, &mut buffer, Some(&mut timings))?;
            pass_ns.push(pass_start.elapsed().as_nanos() as u64);
            frame_ns.extend(timings);
        }
    }
    write_f32(&output_path, &output)?;

    let stats = serde_json::json!({
        "model": "DeepFilterNet3 (deep-filter-rt 0.2.1 DfTract::default)",
        "sample_rate": 48000,
        "hop_samples": HOP,
        "delay_samples": delay,
        "delay_ms": delay as f64 * 1000.0 / 48000.0,
        "repeats": repeats,
        "frames": input.len() / HOP,
        "frame_ns": frame_ns,
        "pass_ns": pass_ns,
    });
    fs::write(&stats_path, serde_json::to_vec(&stats)?)?;
    Ok(())
}
