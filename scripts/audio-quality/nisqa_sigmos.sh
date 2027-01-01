#!/usr/bin/env bash
# Score the harness denoiser outputs with NISQA v2 and SIGMOS.
# Uses a separate temp venv because NISQA pulls PyTorch; weights stay under
# ${VOICEQ_TMP:-/tmp/voiceq}. Run scripts/audio-quality/run.sh once first.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TMP="${VOICEQ_TMP:-/tmp/voiceq}"
NISQA_TMP="${VOICEQ_NISQA_TMP:-$TMP/nisqa}"
VENV="$NISQA_TMP/venv"

if [ ! -x "$TMP/target/release/dfn3" ] || \
   [ ! -f "$TMP/models/dpdfnet2_48khz_hr.onnx" ] || \
   [ ! -f "$TMP/models/gigaedge_quality48.onnx" ]; then
  echo "run scripts/audio-quality/run.sh once first (temp tools/models are missing under $TMP)" >&2
  exit 1
fi

if [ ! -x "$VENV/bin/python" ] || \
   ! "$VENV/bin/python" -c 'import nisqa, onnxruntime, torch, speechmos, pesq, librosa, soundfile, scipy' >/dev/null 2>&1; then
  echo "setting up NISQA/SIGMOS venv in $VENV" >&2
  python3 -m venv "$VENV"
  "$VENV/bin/pip" -q install --upgrade pip
  "$VENV/bin/pip" -q install nisqa==2.0.post2 onnxruntime==1.19.2 speechmos==0.0.1.1 pesq==0.0.4
fi

exec "$VENV/bin/python" "$ROOT/scripts/audio-quality/nisqa_sigmos.py" \
  --tools-dir "$TMP/target/release" \
  --denoiser-models-dir "$TMP/models" \
  --models-dir "$NISQA_TMP/models" \
  --work-dir "$NISQA_TMP/work" \
  --baseline-dir "$ROOT/.scratch/audio-transmission/baseline" \
  "$@"
