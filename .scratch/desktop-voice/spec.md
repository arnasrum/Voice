# 0.2: Better voice and a better desktop layout

Status: needs-triage

Source: [Product vision](../../docs/vision.md#better-voice-and-a-better-desktop-layout--02). Builds on the [first release](../first-release/spec.md).

## Problem

Friends opening Voice want to find the group, check that their audio setup works, and start talking. Today they have to join a room to find anyone, the app uses system-default audio devices, and servers, channels, and chat compete for space in one view. The desktop layout should make these actions obvious before later releases add more screens.

## Scope

### Desktop layout

- A server rail shows saved servers and identifies the selected server and offline servers. When server names match, the address is available to tell them apart. A channel sidebar separates text and voice channels, and the main pane shows the selected text conversation.
- The main pane keeps its channel title and message composer visible while scrolling history. Message authors, timestamps, and delivery states are readable; pending, failed, and unconfirmed sends remain distinguishable from accepted messages.
- A call strip shows the active voice server and channel, connection state, microphone state, and mute and leave controls. It stays visible when browsing text in another channel or on another server. Joining a different voice channel still ends the old call; merely selecting a server or text channel never does.
- On a narrow window, navigation can collapse without hiding the active call or preventing access to the server and channel selectors. Use consistent spacing and typography, visible keyboard focus, labeled controls, and indicators that do not depend on color alone.

### Voice room presence

- Active members can see which members are in each active voice channel on the selected server without joining voice. Show when a room is empty. A member still connecting is not shown to others as present until their voice connection is established.
- Show which participants are muted and who is speaking. Muted participants are never shown as speaking. Update on join, leave, mute, speaking, channel switch, and confirmed disconnect without a manual refresh. If connection to a server is lost, mark its presence unavailable rather than showing a stale list as current or calling its rooms empty.
- Archive or membership removal clears affected participants. Presence is scoped to the server, is visible only to its active members, and is not recorded as history. The speaking indicator represents voice activity, not a guarantee that any particular listener heard the audio.

### Audio setup

- One settings screen lets members choose an input and output independently, or follow the system default. Choices belong to the client installation, apply across servers, and persist across restarts. The app indicates which devices are in use.
- A microphone test shows input level and a speaker test plays a short local tone. Neither test sends audio to a server. Keep the mic test separate from calls: it is available outside voice and stops capturing when the test is closed or the member joins a call.
- Apply device choices on the next voice join. When a device stops working mid-call, explain which device failed and provide a way to select a new one and rejoin. Never substitute another microphone for an explicitly selected one or unmute automatically. A microphone permission error gives a clear recovery action, and audio errors do not disable text.

### Noise suppression

- Add an off-by-default **Noise suppression** setting in Audio Settings. It reduces steady background noise such as fans and hum in outgoing voice. Process the microphone locally before encoding; switching it on or off does not move the call, change mute state, or affect incoming audio.
- Let members compare the same short, explicitly recorded microphone sample with suppression off and on in the local mic test. Keep the sample in memory only, discard it on closing the test, and never send it to the server.

## Release acceptance criteria

1. On Apple Silicon macOS and x86-64 Linux, a member with two saved servers can identify the selected server and channel, navigate by keyboard and mouse, read history with the composer visible, and tell pending, failed, and unconfirmed sends apart. The main flows work in both normal and narrow windows, and a live call remains visible and controllable while the member switches servers and sends text.
2. With two independent servers and more than one voice room, a member not in voice can see who is in rooms on their selected server. An explicit join starts muted; unmuting and sending known audio shows speaking only for the correct member and room, and muting clears it without stopping playback. Leaving, switching rooms, losing the connection, archiving a room, and removing a membership update the roster. An offline server's presence is unavailable; the other server's presence remains usable.
3. With multiple input and output devices, select and test each independently, verify the tests do not reach another member, then reopen the app and confirm the chosen devices are used in the next call. When the chosen microphone is unavailable or permission is denied, the app explains the problem without silently capturing from another device. Text still works, and an explicit rejoin after recovery starts muted.
4. Exercise real microphone and speaker operation on the desktop and use a known signal through the normal audio input and output for repeatable routing and speaking-indicator checks. The release preserves the first release's server and channel isolation, text reconnect, explicit voice rejoin, and text operation when UDP is blocked.
5. On both desktop targets, compare the same speech sample with fan noise with suppression off and on. Verify the processed output reduces noise during pauses, preserves intelligible quiet speech, and does not add noticeable delay in a call. Confirm the local comparison reaches no other member, and toggling suppression while muted neither unmutes the microphone nor stops incoming audio.

## Delivery order

1. Prototype server and channel navigation, the conversation, and the pinned call strip at normal and narrow widths. Validate the switching and in-call flows before committing to the layout.
2. Ship the shared layout and voice room presence together. Add device selection and local audio tests on that foundation, then use the mic test to compare noise suppression off and on.
3. Refine labels, focus, and error states against the acceptance scenarios. Defer decorative polish that does not make these flows easier to use.

## Implementation tickets

- [01: Prototype server switching during a call](issues/01-prototype-desktop-layout.md)
- [02: Build the desktop layout](issues/02-build-desktop-layout.md)
- [03: Show voice room participants and mute states](issues/03-show-room-participants-and-mute.md)
- [04: Show who is speaking](issues/04-show-speaking-activity.md)
- [05: Select microphone and playback devices](issues/05-select-voice-devices.md)
- [06: Test microphone and speakers locally](issues/06-test-audio-devices-locally.md)
- [07: Reduce steady microphone noise](issues/07-reduce-steady-microphone-noise.md)
- [08: Verify the 0.2 desktop and voice release](issues/08-verify-02-release.md)

## Out of scope

- Push-to-talk is not a release requirement. Revisit it after confirming that a hotkey can be used while a game has focus on macOS and Linux, including Wayland.
- Unread counts, mentions, and replies (0.3); server accounts, password reset, and in-app host tools (0.4).
- Screen sharing, call recording, nearby-voice removal, echo cancellation, a theme editor, and a UI toolkit rewrite as a release goal.
