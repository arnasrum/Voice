# 01: Voice bar icon controls

**What to build:** Replace the active call bar's text buttons with compact,
consistent icon controls and accessible labels/tooltips. See the
[polish spec](../spec.md).

**Blocked by:** none.

**Status:** ready-for-agent

- [ ] Convert the call bar mute/unmute, deafen/undeafen and leave actions from
      text buttons to icon-only controls with clear hover/focus/disabled/danger
      states. Keep existing ids (`voice-mute-btn`, `voice-deafen-btn`,
      `voice-leave-btn`) and accessible labels for behavior and tests.
- [ ] Convert the next-call microphone and speaker device controls to compact
      icon buttons (microphone/device and speaker/device icons), with active/
      open styling matching the device picker. Preserve existing ids
      (`voice-input-device-btn`, `voice-output-device-btn`) and expose the
      current device and action through tooltip/aria label; keep the picker and
      in-use summary text readable.
- [ ] Add/reuse monochrome SVG icons (mic on/off, headphones/undeafen, phone
      hangup, device picker/chevron) consistent with the existing icon set;
      no text labels visible inside these buttons. Ensure labels are not
      clipped in compact width and icons remain centered on Linux and macOS.
- [ ] Add rendered tests asserting the call bar controls remain present,
      label-free icon controls, keyboard operable, and that mute/deafen/leave/
      device-picker click behavior and focus restoration still work.
