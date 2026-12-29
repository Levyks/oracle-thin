//! Several statements in one trip.

use std::borrow::Cow;

use super::{Cached, Connection, Inner, QueryResult, Sent, State};
use crate::buffer::Output;
use crate::error::{Error, Result};
use crate::params::{Given, Params};
use crate::reply::{Asked, Reply};
use crate::request::{self, function};
use crate::statement::StatementKind;
use crate::value::Value;

/// Several statements that are sent together, so that waiting for one doesn't take as long as
/// waiting for each. Made by [`Connection::pipeline`].
#[must_use = "nothing is sent before `run`"]
#[derive(Debug)]
pub struct Pipeline<'a> {
    connection: &'a Connection,
    steps: Vec<Step<'a>>,
}

#[derive(Debug)]
struct Step<'a> {
    sql: &'a str,
    given: Vec<Given<'a>>,
    /// The same in the order of the statement, once that is known.
    rows: Vec<Cow<'a, [Value]>>,
}

/// Why a [`Pipeline`] didn't get to its end.
///
/// It turns into the [`Error`] with `?`, for programs that don't need to know where it was.
#[derive(Debug)]
pub struct PipelineError {
    /// Which statement failed, counted from 0. If [`Pipeline::run_and_commit`] couldn't commit, it is
    /// the number after the last one.
    pub at: usize,
    pub error: Error,
    /// The results of the ones before it, which worked.
    pub results: Vec<QueryResult>,
}

impl std::fmt::Display for PipelineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "statement {} of a pipeline: {}", self.at + 1, self.error)
    }
}

impl std::error::Error for PipelineError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

impl From<PipelineError> for Error {
    fn from(e: PipelineError) -> Self {
        e.error
    }
}

impl Connection {
    /// Collects statements to send together. They run one after the other, and if one fails, the ones
    /// after it don't run.
    ///
    /// ```no_run
    /// # async fn run(connection: oracle_thin::Connection) -> oracle_thin::Result<()> {
    /// let mut pipeline = connection.pipeline();
    /// pipeline.add("UPDATE meters SET reading = :1 WHERE id = :2", (12.5, 7));
    /// pipeline.add("INSERT INTO readings (meter, reading) VALUES (:1, :2)", (7, 12.5));
    /// pipeline.add("SELECT COUNT(*) FROM readings WHERE meter = :1", (7,));
    /// let results = pipeline.run_and_commit().await?;
    /// println!("{} readings", results[2].rows[0].get::<i64>(0)?);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// Servers before Oracle 23 can't do that, so it takes a trip for each there, with the same
    /// results.
    pub fn pipeline(&self) -> Pipeline<'_> {
        Pipeline { connection: self, steps: Vec::new() }
    }
}

impl<'a> Pipeline<'a> {
    /// Adds a statement. A query brings its first rows, as with [`Connection::execute`].
    pub fn add(&mut self, sql: &'a str, params: impl Params<'a>) -> &mut Self {
        self.steps.push(Step { sql, given: vec![params.given()], rows: Vec::new() });
        self
    }

    /// Adds a statement that runs for each list of parameters, as with
    /// [`Connection::execute_batch`].
    pub fn add_batch(
        &mut self,
        sql: &'a str,
        rows: impl IntoIterator<Item = impl Params<'a>>,
    ) -> &mut Self {
        let given = rows.into_iter().map(Params::given).collect();
        self.steps.push(Step { sql, given, rows: Vec::new() });
        self
    }

    /// Runs them, and returns a result for each. This empties the pipeline.
    ///
    /// If its future is dropped before the end, the connection can't be used any more.
    pub async fn run(&mut self) -> Result<Vec<QueryResult>, PipelineError> {
        self.start(false).await
    }

    /// The same, and commits if every statement worked.
    ///
    /// If its future is dropped, the changes may still be made and committed later.
    pub async fn run_and_commit(&mut self) -> Result<Vec<QueryResult>, PipelineError> {
        self.start(true).await
    }

    async fn start(&mut self, commits: bool) -> Result<Vec<QueryResult>, PipelineError> {
        let steps = std::mem::take(&mut self.steps);
        let mut results = Vec::with_capacity(steps.len());
        let ended = async {
            let mut inner = self.connection.ready().await?;
            inner.pipeline(steps, commits, &mut results).await
        };
        match ended.await {
            Ok(()) => Ok(results),
            Err(error) => Err(PipelineError { at: results.len(), error, results }),
        }
    }
}

/// Statements that are sent together. A long pipeline takes several of these.
#[derive(Default)]
struct Group {
    /// The message of each step.
    messages: Vec<Output>,
    /// What its answer is about, and which of the `statements` it is.
    sent: Vec<(usize, Sent)>,
    statements: Vec<(Box<str>, Cached)>,
    size: usize,
}

impl Group {
    /// More than this isn't written before the answers are read, as each side could end up waiting for
    /// the other one to read.
    const MOST: usize = 0x8000;
    /// Each may be a new one, and servers allow 300 open statements.
    const MOST_STEPS: usize = 100;

    /// Where the statement is that would run again. It can't if it returns rows, which somebody may
    /// still want.
    fn find(&self, sql: &str) -> Option<usize> {
        let runs_again = |s: &Cached| s.parsed.kind != StatementKind::Query;
        self.statements.iter().position(|(key, s)| **key == *sql && runs_again(s))
    }
}

impl Inner {
    /// Runs the steps, and adds a result for each that worked.
    async fn pipeline(
        &mut self,
        mut steps: Vec<Step<'_>>,
        commits: bool,
        results: &mut Vec<QueryResult>,
    ) -> Result<()> {
        while results.len() < steps.len() {
            let first = results.len();
            if !self.caps.pipelines() {
                let Step { sql, given, .. } = &mut steps[first];
                let result = self.execute(sql, checked(sql, std::mem::take(given))?, false).await?;
                results.push(result);
                continue;
            }
            let mut group = Group::default();
            let mut failure = None;
            for step in &mut steps[first..] {
                match self.add(&mut group, step) {
                    Ok(true) => {}
                    Ok(false) => break,
                    // The ones before it run nevertheless.
                    Err(e) => {
                        failure = Some(e);
                        break;
                    }
                }
            }
            let is_last = first + group.sent.len() == steps.len();
            if group.sent.is_empty() {
                self.keep_all(group.statements);
                if let Some(e) = failure {
                    return Err(e);
                }
                // The server asks something while it runs, or needs a trip for each list.
                let step = &steps[first];
                let result = self.run_alone(step.sql, &step.rows).await?;
                results.push(result);
                continue;
            }
            let ends = is_last && commits;
            let all_ran = self.run_group(group, results, ends).await?;
            if all_ran && let Some(e) = failure {
                return Err(e);
            }
            if all_ran && ends {
                return Ok(());
            }
        }
        if commits { self.simple(function::COMMIT).await } else { Ok(()) }
    }

    fn keep_all(&mut self, statements: Vec<(Box<str>, Cached)>) {
        for (key, statement) in statements {
            self.keep(key, statement);
        }
    }

    async fn run_alone(&mut self, sql: &str, rows: &[Cow<'_, [Value]>]) -> Result<QueryResult> {
        let (key, mut statement) = self.take(sql);
        let result = if rows.len() > 1 {
            self.one_by_one(sql, &mut statement, rows).await
        } else {
            self.run(sql, &mut statement, rows, false).await
        };
        self.keep(key, statement);
        result
    }

    /// Writes the message of a step. Returns whether it can be sent with the others.
    fn add(&mut self, group: &mut Group, step: &mut Step<'_>) -> Result<bool> {
        let found = group.find(step.sql);
        // Until the first one ran, nobody knows its number, and each more would take another one.
        if found.is_some_and(|index| group.statements[index].1.cursor == 0)
            || group.sent.len() == Group::MOST_STEPS
        {
            return Ok(false);
        }
        let index = found.unwrap_or_else(|| {
            group.statements.push(self.take(step.sql));
            group.statements.len() - 1
        });
        let (_, statement) = &mut group.statements[index];
        let given = std::mem::take(&mut step.given);
        if !given.is_empty() || step.rows.is_empty() {
            let rows = checked(step.sql, given)?.into_iter();
            let rows = rows.map(|row| row.into_places(&statement.parsed));
            step.rows = rows.collect::<Result<_>>()?;
        }
        let fills = step.rows[0].iter().any(Value::is_filled);
        if statement.parsed.kind == StatementKind::PlSql && fills {
            return Ok(false);
        }
        let values = step.rows.iter().flat_map(|row| row.iter()).map(|value| match value {
            Value::String(text) => text.len(),
            Value::Bytes(bytes) => bytes.len(),
            _ => 8,
        });
        let size = step.sql.len() + values.sum::<usize>();
        if !group.sent.is_empty() && group.size + size > Group::MOST {
            return Ok(false);
        }
        if statement.described.is_some() {
            // If its columns have changed, that would be noticed in the middle of the answers.
            self.start_over(statement);
        }
        let token = group.sent.len() as u32 + 1;
        let small_chunks = !self.caps.large_chunks;
        let mut out = Output { token, small_chunks, ..Output::default() };
        let sent = self.write(&mut out, step.sql, statement, &step.rows, false)?;
        group.size += size;
        group.messages.push(out);
        group.sent.push((index, sent));
        Ok(true)
    }

    /// Returns whether all of them ran. Otherwise the next one has to be sent again.
    async fn run_group(
        &mut self,
        group: Group,
        results: &mut Vec<QueryResult>,
        commits: bool,
    ) -> Result<bool> {
        let Group { mut messages, sent, mut statements, .. } = group;
        let mut last = Vec::new();
        if commits {
            let token = messages.len() as u32 + 1;
            let mut out = Output { token, ..Output::default() };
            let sequence = self.sequence();
            request::call(&mut out, &self.caps, function::COMMIT, sequence);
            messages.push(out);
            last.push(token);
        }
        last.push(0);
        let mut replies = Vec::with_capacity(sent.len());
        let ended = self.exchange(messages, sent, &last, &mut replies).await;
        let mut result = match ended {
            Ok(result) => result.map(|()| true),
            // The answers after this one can't be told apart from the rest of it.
            Err(Error::Data(problem)) => {
                let saved =
                    if commits { "all of it may have been committed" } else { "nothing is saved" };
                return Err(Error::Data(format!(
                    "{problem}. The connection is closed, and {saved}"
                )));
            }
            Err(e) => return Err(e),
        };

        // What each statement is now, before anything else is sent.
        let mut done = Vec::with_capacity(replies.len());
        for (index, Sent { mut reply, lists, cursor }) in replies {
            let (_, statement) = &mut statements[index];
            match self.ran(statement, &mut reply, cursor) {
                Ok(more) => done.push((index, reply, more)),
                Err(e) => {
                    statement.cursor = 0;
                    // The columns aren't the ones that were declared last time. The server skipped
                    // everything after it, so it goes on from there.
                    let changed = statement.parsed.kind == StatementKind::Query
                        && cursor != 0
                        && matches!(e.code(), Some(932 | 1007));
                    result = if changed { Ok(false) } else { Err(e.of_batch(lists)) };
                    break;
                }
            }
        }
        for (index, reply, more) in done {
            let (key, statement) = &mut statements[index];
            match self.finished(&key.clone(), statement, reply, more).await {
                Ok(found) => results.push(found),
                Err(Error::Data(problem)) => {
                    let message = format!("{problem}. The statements after it ran nevertheless");
                    result = Err(Error::Data(message));
                    break;
                }
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }
        self.keep_all(statements);
        result
    }

    /// Sends all of them, and then reads every answer: those of the steps up to the first that failed,
    /// and of the calls in `last`, whose error is returned.
    async fn exchange(
        &mut self,
        messages: Vec<Output>,
        sent: Vec<(usize, Sent)>,
        last: &[u32],
        replies: &mut Vec<(usize, Sent)>,
    ) -> Result<Result<()>> {
        /// Said in the packets of a message.
        const BEGINS: u16 = 0x1000;
        const ENDS: u16 = 0x0800;
        // Nobody can go on in the middle of this.
        self.state = State::Sending;
        for (i, out) in messages.into_iter().enumerate() {
            if i > 0 {
                self.wire.send_with(ENDS, &out.data).await?;
                continue;
            }
            let mut first = Output { token: out.token, ..Output::default() };
            let sequence = self.sequence();
            request::begin_pipeline(&mut first, &self.caps, sequence);
            first.raw(&self.message().data);
            first.raw(&out.data);
            self.wire.send_with(BEGINS | ENDS, &first.data).await?;
        }
        let mut end = Output::default();
        let sequence = self.sequence();
        request::call(&mut end, &self.caps, function::END_PIPELINE, sequence);
        end.number(0u32);
        self.wire.send(&end.data).await?;

        let mut failed = false;
        for (index, mut step) in sent {
            step.reply.size = self.wire.receive(&mut step.reply).await?;
            if !failed {
                failed = step.reply.failed();
                replies.push((index, step));
            }
        }
        let mut result = Ok(());
        for token in last {
            let mut reply = Reply::new(self.caps, Asked::Nothing, [].into());
            reply.token = *token;
            self.wire.receive(&mut reply).await?;
            self.in_transaction = reply.end.in_transaction;
            if let Some(e) = reply.end.error
                && !failed
                && result.is_ok()
            {
                result = Err(Error::Oracle(e));
            }
        }
        self.closing.clear();
        self.state = State::Idle;
        Ok(result)
    }
}

/// The lists of a step, if it can have them.
fn checked<'a>(sql: &str, rows: Vec<Given<'a>>) -> Result<Vec<Given<'a>>> {
    super::check_lists(sql, rows.len(), false)?;
    Ok(rows)
}
