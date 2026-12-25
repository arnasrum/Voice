# 0.4: Server accounts and host controls

Status: needs-triage

## Server accounts

- New members create their account and choose their password in one signup step. They submit the single-use invite token, their chosen username and password, and their display name together. The server consumes the invite only when the account is successfully created. The invite authorizes signup; it is not a password or a reset token.
- Returning members sign in with the server URL, username, and password. Sign-in on another device does not require a new invite. Accounts are local to each server; there is no global Voice account.
- **Upgrade existing memberships in place.** A member who is still signed in on an existing client can add a username and password without a new invite. The account keeps that membership's identity, display name, and authorship of past messages. Entering a matching display name does not give another member access to the old identity.

The upgrade replaces the device-only limit from [the first release](../../docs/adr/0001-scope-membership-to-client-installations.md) for memberships that become accounts. Each host still controls admission to its own server.

## Admin-assisted password reset

1. The member asks an administrator for help. The administrator generates a reset token for that specific account and shares it privately with the member.
2. On that server's sign-in screen, the member enters their username, reset token, and new password.
3. The server accepts the token only for its intended account. The token is single-use, expires, and is replaced if another token is issued for that account. Completing the reset signs out existing sessions and preserves the member's identity and history.

There is no email service or public reset toggle. Keep a host CLI recovery path for lockout of the only administrator.

## Desktop account screens

Opening a server shows **Sign in** and **Join with an invite** as separate paths. **Reset password** is available from sign-in. All three paths keep the server name or address visible; switching between them must not ask the member to enter the server address again. Existing members add sign-in credentials from the selected server's membership settings. Administrator tools live under that server's settings rather than in the chat composer or call controls.

## Acceptance scenarios

- A new member submits a valid invite token and their chosen password together. They can then sign in on another installation without an invite. Missing, invalid, expired, revoked, or used invite tokens do not create accounts. A rejected signup does not consume a valid invite. Credentials work only on servers where the member registered.
- An existing member upgrades from an already-signed-in client and signs in on a second installation. Both installations show the same name and authorship of existing messages, without an invite for the upgrade.
- A reset token for one username does not reset another. Expired, replaced, and already-used tokens are rejected. After a successful reset, existing sessions stop working, the old password no longer signs in, and the new one does.

## Decisions before implementation

- **First administrator:** granted by the host CLI (`voice-server admin grant <username>`). A fresh server starts with zero admins; the CLI grant is also the lockout recovery path for the only administrator.
- **Lost-client identity:** no recovery in 0.4. A first-release member who loses their only signed-in client before upgrading is removed by the host and rejoins as a new identity.
- **Host controls:** CLI (invite create, member remove, reset-token generation, admin grant) plus an in-app administrator section under the server's settings; administrators can also create single-use invite codes there.

Tickets: [01](issues/01-signup-with-invite-and-password.md), [02](issues/02-sign-in-on-client.md), [03](issues/03-upgrade-membership-in-place.md), [04](issues/04-admin-assisted-password-reset.md), [05](issues/05-admin-role-and-host-controls.md), [06](issues/06-verify-server-accounts.md), [07](issues/07-per-ip-auth-rate-limit.md), [08](issues/08-per-account-signin-throttling.md).
