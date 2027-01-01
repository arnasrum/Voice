//! Offline Opus encode + packet-loss decode using the same libopus 1.6.x
//! controls and FEC -> DRED -> PLC order as `crates/client/src/audio/playback.rs`.
//! Raw f32le mono 48 kHz I/O; loss mask has one 0/1 per 20 ms frame.

use std::fs;
use std::ptr;

use anyhow::{bail, Context, Result};
use opusic_sys as ffi;

const RATE: i32 = 48_000;
const FRAME_SAMPLES: usize = 960;
const MAX_PACKET: usize = 1500;

fn parse_arg(name: &str) -> Result<Option<String>> {
    let args: Vec<String> = std::env::args().collect();
    Ok(args
        .iter()
        .position(|arg| arg == name)
        .and_then(|index| args.get(index + 1))
        .cloned())
}

fn parse_num<T: std::str::FromStr>(name: &str, default: T) -> Result<T> {
    match parse_arg(name)? {
        Some(value) => value.parse().map_err(|_| anyhow::anyhow!("invalid {name}")),
        None => Ok(default),
    }
}

fn ctl(ptr: *mut ffi::OpusEncoder, request: i32, value: i32) -> Result<()> {
    let code = unsafe { ffi::opus_encoder_ctl(ptr, request, value) };
    if code < 0 {
        bail!("encoder ctl {request} failed: {code}");
    }
    Ok(())
}

fn decoder_ctl(ptr: *mut ffi::OpusDecoder, request: i32, value: i32) -> Result<()> {
    let code = unsafe { ffi::opus_decoder_ctl(ptr, request, value) };
    if code < 0 {
        bail!("decoder ctl {request} failed: {code}");
    }
    Ok(())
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

fn has_lbrr(payload: &[u8]) -> bool {
    if payload.is_empty() {
        return false;
    }
    unsafe { ffi::opus_packet_has_lbrr(payload.as_ptr(), payload.len() as i32) > 0 }
}

struct Decoder {
    ptr: *mut ffi::OpusDecoder,
    dred_decoder: *mut ffi::OpusDREDDecoder,
    dred: *mut ffi::OpusDRED,
}

impl Decoder {
    fn new() -> Result<Self> {
        let mut error = 0;
        let ptr = unsafe { ffi::opus_decoder_create(RATE, 1, &mut error) };
        if error != ffi::OPUS_OK || ptr.is_null() {
            bail!("opus_decoder_create failed: {error}");
        }
        decoder_ctl(ptr, ffi::OPUS_SET_COMPLEXITY_REQUEST, 7)?;
        decoder_ctl(ptr, ffi::OPUS_SET_OSCE_BWE_REQUEST, 1)?;
        let dred_decoder = unsafe { ffi::opus_dred_decoder_create(&mut error) };
        if error != ffi::OPUS_OK || dred_decoder.is_null() {
            bail!("opus_dred_decoder_create failed: {error}");
        }
        let dred = unsafe { ffi::opus_dred_alloc(&mut error) };
        if error != ffi::OPUS_OK || dred.is_null() {
            bail!("opus_dred_alloc failed: {error}");
        }
        Ok(Self {
            ptr,
            dred_decoder,
            dred,
        })
    }

    fn decode(&mut self, payload: &[u8], pcm: &mut [f32], fec: bool) -> Result<usize> {
        let data = if payload.is_empty() {
            ptr::null()
        } else {
            payload.as_ptr()
        };
        let len = unsafe {
            ffi::opus_decode_float(
                self.ptr,
                data,
                payload.len() as i32,
                pcm.as_mut_ptr(),
                FRAME_SAMPLES as i32,
                i32::from(fec),
            )
        };
        if len < 0 {
            bail!("opus_decode_float failed: {len}");
        }
        Ok(len as usize)
    }

    fn parse_dred(&mut self, packet: &[u8], max_samples: i32) -> Result<i32> {
        let mut end = 0;
        let available = unsafe {
            ffi::opus_dred_parse(
                self.dred_decoder,
                self.dred,
                packet.as_ptr(),
                packet.len() as i32,
                max_samples,
                RATE,
                &mut end,
                0,
            )
        };
        if available < 0 {
            bail!("opus_dred_parse failed: {available}");
        }
        Ok(available)
    }

    fn decode_dred(&mut self, offset: i32, pcm: &mut [f32]) -> Result<usize> {
        let decoded = unsafe {
            ffi::opus_decoder_dred_decode_float(
                self.ptr,
                self.dred,
                offset,
                pcm.as_mut_ptr(),
                FRAME_SAMPLES as i32,
            )
        };
        if decoded < 0 {
            bail!("opus_decoder_dred_decode_float failed: {decoded}");
        }
        Ok(decoded as usize)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe {
            if !self.dred.is_null() {
                ffi::opus_dred_free(self.dred);
            }
            if !self.dred_decoder.is_null() {
                ffi::opus_dred_decoder_destroy(self.dred_decoder);
            }
            if !self.ptr.is_null() {
                ffi::opus_decoder_destroy(self.ptr);
            }
        }
    }
}

fn main() -> Result<()> {
    let input_path = parse_arg("--input")?.context("--input required")?;
    let output_path = parse_arg("--output")?.context("--output required")?;
    let mask_path = parse_arg("--loss-mask")?.context("--loss-mask required")?;
    let stats_path = parse_arg("--stats")?.context("--stats required")?;
    let bitrate: i32 = parse_num("--bitrate", 32_000)?;
    let loss_perc: i32 = parse_num("--loss-perc", 10)?;
    let complexity: i32 = parse_num("--complexity", 6)?;
    let inband_fec: i32 = parse_num("--inband-fec", 0)?;
    let dred_frames: i32 = parse_num("--dred-frames", 0)?;

    let input = read_f32(&input_path)?;
    if input.len() % FRAME_SAMPLES != 0 {
        bail!("input length {} is not a multiple of {FRAME_SAMPLES}", input.len());
    }
    let frames = input.len() / FRAME_SAMPLES;
    let mask: Vec<bool> = fs::read_to_string(&mask_path)
        .with_context(|| format!("read {mask_path}"))?
        .chars()
        .filter(|c| *c == '0' || *c == '1')
        .map(|c| c == '1')
        .collect();
    if mask.len() != frames {
        bail!("loss mask has {} entries, expected {frames}", mask.len());
    }

    let mut error = 0;
    let encoder = unsafe {
        ffi::opus_encoder_create(RATE, 1, ffi::OPUS_APPLICATION_VOIP, &mut error)
    };
    if error != ffi::OPUS_OK || encoder.is_null() {
        bail!("opus_encoder_create failed: {error}");
    }
    let configure = || -> Result<()> {
        ctl(encoder, ffi::OPUS_SET_BITRATE_REQUEST, bitrate)?;
        ctl(encoder, ffi::OPUS_SET_COMPLEXITY_REQUEST, complexity)?;
        ctl(encoder, ffi::OPUS_SET_VBR_REQUEST, 1)?;
        ctl(encoder, ffi::OPUS_SET_SIGNAL_REQUEST, ffi::OPUS_SIGNAL_VOICE)?;
        ctl(encoder, ffi::OPUS_SET_INBAND_FEC_REQUEST, inband_fec)?;
        ctl(encoder, ffi::OPUS_SET_PACKET_LOSS_PERC_REQUEST, loss_perc)?;
        ctl(encoder, ffi::OPUS_SET_DRED_DURATION_REQUEST, dred_frames)?;
        Ok(())
    };
    let result = (|| -> Result<serde_json::Value> {
        configure()?;
        let mut lookahead = 0;
        let code = unsafe { ffi::opus_encoder_ctl(encoder, ffi::OPUS_GET_LOOKAHEAD_REQUEST, &mut lookahead) };
        if code < 0 {
            bail!("OPUS_GET_LOOKAHEAD failed: {code}");
        }

        let mut packets: Vec<Vec<u8>> = Vec::with_capacity(frames);
        for frame in 0..frames {
            let pcm = &input[frame * FRAME_SAMPLES..(frame + 1) * FRAME_SAMPLES];
            let mut packet = vec![0_u8; MAX_PACKET];
            let len = unsafe {
                ffi::opus_encode_float(
                    encoder,
                    pcm.as_ptr(),
                    FRAME_SAMPLES as i32,
                    packet.as_mut_ptr(),
                    MAX_PACKET as i32,
                )
            };
            if len < 0 {
                bail!("opus_encode_float failed: {len}");
            }
            packet.truncate(len as usize);
            packets.push(packet);
        }
        let total_payload: usize = packets.iter().map(Vec::len).sum();
        let max_payload: usize = packets.iter().map(Vec::len).max().unwrap_or(0);

        // libopus encoder destroy after encoding; decoder below.
        let mut decoder = Decoder::new()?;
        let mut output = vec![0.0_f32; input.len()];
        let mut fec_recoveries = 0usize;
        let mut dred_recoveries = 0usize;
        let mut plc_concealments = 0usize;
        let mut decode_failures = 0usize;
        let mut dred_for: Option<usize> = None;
        let mut dred_available: i32 = 0;

        for frame in 0..frames {
            let pcm = &mut output[frame * FRAME_SAMPLES..(frame + 1) * FRAME_SAMPLES];
            if !mask[frame] {
                if decoder.decode(&packets[frame], pcm, false)? == FRAME_SAMPLES {
                    dred_for = None;
                    dred_available = 0;
                } else {
                    decode_failures += 1;
                }
                continue;
            }
            // Lost frame: find the next received packet the receiver would have fronted.
            let next_received = (frame + 1..frames).find(|&index| !mask[index]);
            let mut recovered = false;
            if let Some(next) = next_received {
                let distance = (next - frame) as i32;
                // FEC only carries the immediately preceding frame.
                if distance == 1 && has_lbrr(&packets[next]) {
                    if decoder.decode(&packets[next], pcm, true)? == FRAME_SAMPLES {
                        fec_recoveries += 1;
                        dred_for = None;
                        dred_available = 0;
                        recovered = true;
                    }
                }
                if !recovered {
                    let gap = distance.clamp(1, 104);
                    let offset = gap * FRAME_SAMPLES as i32;
                    if dred_for != Some(next) {
                        dred_for = Some(next);
                        // Matches playback.rs after the DRED parse-window fix: parse the
                        // full 104-frame DRED window instead of only the current gap offset.
                        dred_available = decoder
                            .parse_dred(&packets[next], 104 * FRAME_SAMPLES as i32)
                            .unwrap_or(0);
                    }
                    if dred_available >= offset
                        && decoder.decode_dred(offset, pcm)? == FRAME_SAMPLES
                    {
                        dred_recoveries += 1;
                        recovered = true;
                    }
                }
            }
            if !recovered {
                if decoder.decode(&[], pcm, false)? == FRAME_SAMPLES {
                    plc_concealments += 1;
                } else {
                    decode_failures += 1;
                }
            }
        }
        write_f32(&output_path, &output)?;
        Ok(serde_json::json!({
            "bitrate": bitrate,
            "loss_perc": loss_perc,
            "complexity": complexity,
            "inband_fec": inband_fec != 0,
            "dred_frames": dred_frames,
            "encoder_lookahead_samples": lookahead,
            "encoder_lookahead_ms": lookahead as f64 * 1000.0 / RATE as f64,
            "frames": frames,
            "lost": mask.iter().filter(|&&lost| lost).count(),
            "fec_recoveries": fec_recoveries,
            "dred_recoveries": dred_recoveries,
            "plc_concealments": plc_concealments,
            "decode_failures": decode_failures,
            "total_payload_bytes": total_payload,
            "mean_payload_bytes": total_payload as f64 / frames as f64,
            "max_payload_bytes": max_payload,
        }))
    })();
    unsafe { ffi::opus_encoder_destroy(encoder) };
    let stats = result?;
    fs::write(&stats_path, serde_json::to_vec(&stats)?)?;
    Ok(())
}
