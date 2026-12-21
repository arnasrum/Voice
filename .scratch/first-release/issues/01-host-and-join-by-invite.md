# 01: Host a server and join by invite

**What to build:** A host follows the release instructions to start a Rust server at a reachable address and create an invite. Friends open the shipped Rust client and use the invite to join that server, without signing up for an account operated by the project.

**Blocked by:** None (can start immediately).

**Status:** ready-for-agent

Spec: [First release](../spec.md#release-acceptance-criteria), criterion 1.

- [ ] Document how to run the server on one supported deployment target, publish its reachable address, and create an invite. Provide a runnable client build for one supported target.
- [ ] Two separate client profiles use a valid invite to join the same server and see that they are members. Reopening either client lets that member return without another invite.
- [ ] An invalid invite does not create a membership. A client that only knows the server address is not admitted.
- [ ] The client authenticates the server and encrypts the join and member traffic in transit using established libraries. Joining needs no project-operated account, directory, or service.
