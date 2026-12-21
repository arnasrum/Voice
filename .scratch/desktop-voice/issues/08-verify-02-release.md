# 08: Verify the 0.2 desktop and voice release

**What to build:** Run the integrated release acceptance flows against the shipped desktop clients and isolated self-hosted servers. Record what passed and any platform limits before calling 0.2 ready.

**Blocked by:** [04](04-show-speaking-activity.md), [07](07-reduce-steady-microphone-noise.md).

**Status:** ready-for-agent

Spec: [0.2](../spec.md#release-acceptance-criteria), criteria 1–5.

- [ ] Exercise the layout, roster, device selection, local tests, and suppression together on Apple Silicon macOS and x86-64 Linux, including keyboard navigation, narrow windows, a known audio signal, and real microphone and speaker operation.
- [ ] With two independent Compose servers, prove that text, roster, speaking state, and media are scoped to the correct server and channel. Switching text views leaves the call intact and room handoff ends the previous call.
- [ ] Stop one server during a call on the other, then restore it. Verify text reconnects, interrupted sends do not look accepted, stale presence is not shown as current, and dropped voice requires an explicit muted rejoin. Block voice UDP while leaving HTTPS available and verify text still works without a relay.
- [ ] Record outcomes against the five release criteria. Do not mark the release verified if a required scenario or release target went untested.
