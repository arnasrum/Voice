#!/usr/bin/env bash
# Repeatable offline voice-quality harness.
# Setup stays outside the repository: a temp Python venv, temp Cargo target and
# pinned Hugging Face ONNX weights under ${VOICEQ_TMP:-/tmp/voiceq}.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TMP="${VOICEQ_TMP:-/tmp/voiceq}"
VENV="$TMP/venv"
MODELS="$TMP/models"
TARGET="$TMP/target"
WORK="$TMP/work"

mkdir -p "$TMP" "$MODELS" "$WORK"

if [ ! -x "$VENV/bin/python" ] || ! "$VENV/bin/python" -c 'import speechmos, onnxruntime, librosa, soundfile, pesq, scipy' >/dev/null 2>&1; then
  echo "setting up Python venv in $VENV" >&2
  python3 -m venv "$VENV"
  "$VENV/bin/pip" -q install --upgrade pip
  "$VENV/bin/pip" -q install speechmos onnxruntime librosa soundfile requests pesq scipy
fi

if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo is required to build the temp DFN3/Opus/AEC runners" >&2
  exit 1
fi
echo "building Rust runners into $TARGET (not the repository target/)" >&2
CARGO_TARGET_DIR="$TARGET" cargo build --release --quiet \
  --manifest-path "$ROOT/scripts/audio-quality/tools/Cargo.toml"

exec "$VENV/bin/python" "$ROOT/scripts/audio-quality/harness.py" \
  --tools-dir "$TARGET/release" \
  --models-dir "$MODELS" \
  --work-dir "$WORK" \
  --baseline-dir "$ROOT/.scratch/audio-transmission/baseline" \
  "$@"
