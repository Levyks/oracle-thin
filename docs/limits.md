# Known limits

**It is experimental.** Test it with your own data before you depend on it. Nobody has tried it on a real server of version 19 yet, and it doesn't work before 12.1.

## Not there

- Wallets, Kerberos, and logging in with a token.
- Oracle's own network encryption. If a server insists on it, connecting fails with ORA-12660. TLS works.
- `tnsnames.ora`, and descriptors with several addresses. A server that sends the connection to another one works.
- Object types and collections, `VECTOR`, `BFILE`, `UROWID`, and cursors inside a query.
- `INTERVAL YEAR TO MONTH` is read as text, such as `+01-02`.
- Scrollable cursors.
- Batches that go on after an error.
- Reading or writing a part of a LOB.
- Changing a password while logging in, and proxy users.
- Notifications about changes, and queues.

## Good to know

- An empty text is NULL, as always in Oracle.
- `TIMESTAMP WITH LOCAL TIME ZONE` can't be read if the time zone of the database has a name such as `Europe/Warsaw`. Convert it with `CAST(… AS TIMESTAMP WITH TIME ZONE)`.
- A time in a named zone, such as `Europe/Lisbon`, arrives in UTC, with the database's number for the zone.
- A JSON value has to fit in 32 MB.
- It needs tokio.
