//! Wrapper module for the production NLMS echo canceller.

#[allow(dead_code)]
#[path = "../../../../crates/client/src/audio/aec.rs"]
mod prod;

pub const FRAME_SAMPLES: usize = 960;
pub const OPUS_RATE: u32 = 48_000;

pub fn run(lpb: &[f32], mic: &[f32]) -> Vec<f32> {
    let mut canceller = prod::EchoCanceller::new();
    let mut output = Vec::with_capacity(mic.len());
    for (reference, microphone) in
        lpb.chunks_exact(FRAME_SAMPLES).zip(mic.chunks_exact(FRAME_SAMPLES))
    {
        let reference: [f32; FRAME_SAMPLES] = reference.try_into().unwrap();
        let mut frame: [f32; FRAME_SAMPLES] = microphone.try_into().unwrap();
        canceller.push_reference(&reference);
        canceller.process(&mut frame);
        output.extend_from_slice(&frame);
    }
    output
}
