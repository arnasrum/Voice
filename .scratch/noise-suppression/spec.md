# Noise suppression quality

Noise suppression runs locally on the outgoing microphone, before Opus encoding.
It must remove steady and non-steady background noise (fans, hum, keyboard
clicks, room chatter) without damaging quiet speech, adding perceptible call
latency, or glitching when toggled live.

## Acceptance criteria

- Two suppression models are available: Standard (RNNoise, light on CPU) and
  Enhanced (DeepFilterNet3). The setting persists and old profiles keep their
  existing behavior.
- With suppression off, suppression adds zero algorithmic lookahead from
  capture to encoder (device-rate conversion has its own fixed resampler group
  delay). Suppression adds at most 30 ms (three 10 ms frames) of algorithmic
  lookahead while enabled. Toggling suppression or switching models
  mid-call stays intelligible and glitch-free: the latency adjustment is bounded
  to a one-frame crossfade (no hard click or silent gap), and a fresh model warms
  before its output replaces the previous source.
- Non-steady noise such as keyboard clicks is substantially attenuated, not just
  lowered.
- Quiet speech stays intelligible; suppression does not hollow out or clip
  speech.
- The local microphone comparison plays the same recorded sample with and
  without the selected suppression model at the same length and alignment.
- Processing stays within the realtime frame budget on Apple Silicon and x86_64.
- Everything runs locally; no audio leaves the machine.
