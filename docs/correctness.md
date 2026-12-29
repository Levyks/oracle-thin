# Correctness

A driver that is wrong is worse than one that fails. So this one gives you the value that the database has, or an error. This page says what that means, and how it is checked.

## What it promises

- **All rows.** `query` and `rows` go on until the server says that there are no more. The one method that returns only the first rows, `execute`, says so with `has_more_rows`.
- **Exact numbers.** A `NUMBER` keeps all of its digits. Reading it as a type that can't hold it is an error, and nothing is cut off or wraps around. Only `f64` rounds, to the nearest one.
- **No NULL that looks like something else.** It is an error, unless you read an `Option`.
- **Times that exist.** A date that isn't in the calendar is an error before it is sent, because the server would store it as it is.
- **Text that is text.** What isn't valid UTF-8 is an error, and no characters are replaced. Servers before 23 destroy some emoji when they turn a long `CLOB` into UTF-8, so the driver asks for another form there.
- **Objects as they are.** One of a subtype is read with all of its attributes. If the bytes of an object don't fit its type exactly, that is an error.
- **The right server.** While logging in, the server has to prove that it knows the password too. One that doesn't is refused.
- **Nothing half known.** If a statement worked but its result can't be read, the connection is closed, so that the change isn't saved without you knowing. Only `execute_and_commit` can't take it back, and its error says so.
- **Statements are closed.** A server allows 300 open ones by default. This driver closes what nobody uses any more, also after errors and cancelled calls.
- **Lists that fail.** You are told how many rows worked before the one that failed. Oracle 11g gives a wrong number for this in some cases, which the driver corrects.
- **Tables may change.** If the columns of a table become others while a statement is kept open, it is parsed again, and isn't read with the old types.

## How it is checked

**On real servers.** Every test that needs a database runs on Oracle 11g, 19c, 21c and 23ai, and on the last two again in the protocol that a driver from the time of Oracle 19 speaks. Only what a server doesn't have is left out, such as the `JSON` type before 21. They cover each type at the edges of what it can hold, values of every length around the limits where the protocol changes, cursors, batches, cancelled calls and broken connections.

**With packets that end anywhere.** An answer can be cut into packets at any byte. Recorded answers of all four servers are read cut at every single position, and in tiny pieces, and have to give the same.

**With damaged answers.** Tens of thousands of answers with changed, missing and repeated bytes are read, and objects and vectors with each of their bytes changed. Each has to end quickly, with a result or an error. None may crash the program or make it wait.

**With numbers compared in two ways.** 200,000 numbers are turned into Rust's types and into text, and compared with what Rust itself makes of the same digits.

The driver has no `unsafe` code, and the compiler refuses to add some.

## What isn't checked

- Versions 12 and 18, which speak what 11g and 19c do, or something in between.
- Clusters, and servers on systems other than Linux.
- Character sets of the database other than AL32UTF8. The server converts them, but no test does.
