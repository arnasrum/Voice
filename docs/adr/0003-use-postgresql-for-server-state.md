# Use PostgreSQL for server state

Use host-provisioned PostgreSQL as the sole datastore for a server's memberships, invites, channels, and text history. Transactions and constraints fit single-use invites and duplicate-free message retries, and an ordered per-channel index fits history reads. A separately operated database adds a deployment and backup requirement, but a distributed store like [Discord's Cassandra and ScyllaDB deployment](https://discord.com/blog/how-discord-stores-trillions-of-messages) would solve a scale problem this release does not have.
