use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::chat::ChatMessage;
use crate::framing::Layout;
use crate::moments::cut::{self, Ranges};
use crate::settings::Profile;
use crate::source::Source;
use crate::{Error, ErrorKind, Failure, Result};

mod review;

pub use review::{
    Action, Decision, RejectReason, Share, SharePlatform, ShortCounts, ShortOrder, ShortQuery,
};

const MIGRATIONS: &[&str] = &[
    r#"
CREATE TABLE streams (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source_kind TEXT NOT NULL CHECK (source_kind IN ('twitch', 'file')),
    source_ref TEXT NOT NULL UNIQUE,
    title TEXT,
    channel TEXT,
    duration_s REAL,
    status TEXT NOT NULL DEFAULT 'queued' CHECK (status IN ('queued', 'running', 'done', 'failed')),
    error TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

CREATE TABLE jobs (
    id INTEGER PRIMARY KEY,
    stream_id INTEGER NOT NULL REFERENCES streams (id) ON DELETE CASCADE,
    stage TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'running', 'done', 'failed', 'cancelled')),
    progress REAL NOT NULL DEFAULT 0,
    error TEXT,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    UNIQUE (stream_id, stage)
);

CREATE TABLE shorts (
    id INTEGER PRIMARY KEY,
    stream_id INTEGER NOT NULL REFERENCES streams (id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    start_s REAL NOT NULL,
    end_s REAL NOT NULL,
    score REAL,
    title TEXT,
    description TEXT,
    why TEXT,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'rejected')),
    reject_reason TEXT,
    shared INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

CREATE INDEX shorts_stream ON shorts (stream_id, position);
"#,
    r#"
ALTER TABLE shorts ADD COLUMN ranges TEXT NOT NULL DEFAULT '[]';
ALTER TABLE shorts ADD COLUMN chat_message TEXT;
ALTER TABLE shorts ADD COLUMN model TEXT;
ALTER TABLE shorts ADD COLUMN input_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE shorts ADD COLUMN output_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE shorts ADD COLUMN cost_usd REAL;
"#,
    r#"
ALTER TABLE shorts ADD COLUMN layout TEXT;
ALTER TABLE shorts ADD COLUMN layout_why TEXT;
"#,
    r#"
ALTER TABLE streams ADD COLUMN profile TEXT;
ALTER TABLE streams ADD COLUMN error_kind TEXT;
ALTER TABLE jobs ADD COLUMN error_kind TEXT;
ALTER TABLE shorts ADD COLUMN reject_note TEXT;
ALTER TABLE shorts ADD COLUMN original_title TEXT;
ALTER TABLE shorts ADD COLUMN original_description TEXT;
ALTER TABLE shorts ADD COLUMN shared_on TEXT;
ALTER TABLE shorts ADD COLUMN shared_url TEXT;
ALTER TABLE shorts ADD COLUMN shared_at TEXT;
ALTER TABLE shorts ADD COLUMN decided_at TEXT;

UPDATE shorts SET reject_note = reject_reason, reject_reason = 'other'
 WHERE reject_reason IS NOT NULL
   AND reject_reason NOT IN ('too_long', 'boring', 'cut_badly', 'personal', 'bad_av', 'other');
UPDATE shorts SET reject_reason = 'other' WHERE status = 'rejected' AND reject_reason IS NULL;
UPDATE shorts SET reject_reason = NULL WHERE status != 'rejected';

-- No foreign keys: the history outlives the shorts and streams it is about.
CREATE TABLE decisions (
    id INTEGER PRIMARY KEY,
    short_id INTEGER NOT NULL,
    stream_id INTEGER NOT NULL,
    action TEXT NOT NULL,
    reason TEXT,
    platform TEXT,
    text TEXT,
    profile TEXT,
    channel TEXT,
    duration_s REAL NOT NULL,
    score REAL,
    title TEXT,
    learn INTEGER NOT NULL DEFAULT 1,
    at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX decisions_short ON decisions (short_id, id);

INSERT INTO decisions (short_id, stream_id, action, reason, text, channel, duration_s, score, title)
SELECT shorts.id, shorts.stream_id,
       CASE shorts.status WHEN 'approved' THEN 'approve' ELSE 'reject' END,
       shorts.reject_reason, shorts.reject_note, streams.channel,
       coalesce((SELECT sum(json_extract(value, '$[1]') - json_extract(value, '$[0]'))
                 FROM json_each(shorts.ranges)), shorts.end_s - shorts.start_s),
       shorts.score, shorts.title
  FROM shorts JOIN streams ON streams.id = shorts.stream_id
 WHERE shorts.status != 'pending'
 ORDER BY shorts.id;
"#,
    r#"
ALTER TABLE shorts ADD COLUMN shares TEXT NOT NULL DEFAULT '[]';
ALTER TABLE shorts ADD COLUMN exported_to TEXT;
ALTER TABLE shorts ADD COLUMN exported_at TEXT;

UPDATE shorts SET shares = json_array(json_object(
    'platform', coalesce(shared_on, 'other'), 'url', shared_url, 'at', shared_at))
 WHERE shared;

ALTER TABLE shorts DROP COLUMN shared_on;
ALTER TABLE shorts DROP COLUMN shared_url;
ALTER TABLE shorts DROP COLUMN shared_at;
"#,
];

text_enum! {
    pub enum StreamStatus {
        Queued => "queued",
        Running => "running",
        Done => "done",
        Failed => "failed",
    }
}

text_enum! {
    pub enum JobStatus {
        Pending => "pending",
        Running => "running",
        Done => "done",
        Failed => "failed",
        Cancelled => "cancelled",
    }
}

text_enum! {
    pub enum ShortStatus {
        Pending => "pending",
        Approved => "approved",
        Rejected => "rejected",
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stream {
    pub id: i64,
    pub source: Source,
    pub title: Option<String>,
    pub channel: Option<String>,
    pub duration_s: Option<f64>,
    pub status: StreamStatus,
    pub error: Option<String>,
    pub error_kind: Option<ErrorKind>,
    pub created_at: String,
    /// The profile its shorts were last cut with.
    pub profile: Option<Profile>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub id: i64,
    pub stream_id: i64,
    pub stage: String,
    pub status: JobStatus,
    pub progress: f64,
    pub error: Option<String>,
    pub error_kind: Option<ErrorKind>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Short {
    pub id: i64,
    pub stream_id: i64,
    pub position: i64,
    pub start_s: f64,
    pub end_s: f64,
    pub score: Option<f64>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub why: Option<String>,
    pub status: ShortStatus,
    /// Set while the short is rejected.
    pub reject_reason: Option<RejectReason>,
    /// The user's own words on the rejection.
    pub reject_note: Option<String>,
    /// When it was last approved, rejected or put back to pending.
    pub decided_at: Option<String>,
    pub shared: bool,
    pub shares: Vec<Share>,
    /// Where it was last copied out to, and when.
    pub exported_to: Option<PathBuf>,
    pub exported_at: Option<String>,
    /// What Claude wrote, kept once the user changes the title; unset while unchanged.
    pub original_title: Option<String>,
    pub original_description: Option<String>,
    pub created_at: String,
    /// The parts of the stream the short is made of, in order; `start_s` and `end_s` span them.
    pub ranges: Ranges,
    /// The viewer message the short answers, as written in chat.
    pub chat_message: Option<ChatMessage>,
    /// The model that cut the short.
    pub model: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: Option<f64>,
    /// How the short is laid out, chosen for it; unset means the stream's framing decides.
    pub layout: Option<Layout>,
    pub layout_why: Option<String>,
}

impl Short {
    pub fn duration(&self) -> f64 {
        cut::duration(&self.ranges)
    }

    /// The user changed its title or description.
    pub fn is_edited(&self) -> bool {
        self.original_title.is_some() || self.original_description.is_some()
    }

    pub fn is_shared_on(&self, platform: SharePlatform) -> bool {
        self.shares.iter().any(|share| share.platform == platform)
    }
}

/// A short as the pipeline makes it, before it is stored.
#[derive(Debug, Clone, PartialEq)]
pub struct NewShort {
    pub ranges: Ranges,
    pub score: f64,
    pub title: String,
    pub description: String,
    pub why: String,
    pub chat_message: Option<ChatMessage>,
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: Option<f64>,
}

/// What storing a fresh set of shorts did to the ones already there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShortsSync {
    pub added: usize,
    /// Pending shorts cut again exactly the same way, updated in place.
    pub updated: usize,
    /// Approved or rejected shorts, left as the user decided.
    pub decided: usize,
    /// Numbers of the pending shorts the new run no longer makes, now gone.
    pub removed: Vec<i64>,
    /// Ids of the shorts added or updated, best first.
    pub stored: Vec<i64>,
}

impl TryFrom<&Row<'_>> for Stream {
    type Error = rusqlite::Error;

    fn try_from(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            source: Source::from_parts(row.get("source_kind")?, row.get("source_ref")?),
            title: row.get("title")?,
            channel: row.get("channel")?,
            duration_s: row.get("duration_s")?,
            status: row.get("status")?,
            error: row.get("error")?,
            error_kind: row.get("error_kind")?,
            created_at: row.get("created_at")?,
            profile: row.get("profile")?,
        })
    }
}

impl TryFrom<&Row<'_>> for Job {
    type Error = rusqlite::Error;

    fn try_from(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            stream_id: row.get("stream_id")?,
            stage: row.get("stage")?,
            status: row.get("status")?,
            progress: row.get("progress")?,
            error: row.get("error")?,
            error_kind: row.get("error_kind")?,
            updated_at: row.get("updated_at")?,
        })
    }
}

impl TryFrom<&Row<'_>> for Short {
    type Error = rusqlite::Error;

    fn try_from(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            stream_id: row.get("stream_id")?,
            position: row.get("position")?,
            start_s: row.get("start_s")?,
            end_s: row.get("end_s")?,
            score: row.get("score")?,
            title: row.get("title")?,
            description: row.get("description")?,
            why: row.get("why")?,
            status: row.get("status")?,
            reject_reason: row.get("reject_reason")?,
            reject_note: row.get("reject_note")?,
            decided_at: row.get("decided_at")?,
            shared: row.get("shared")?,
            shares: json_column(row, "shares")?,
            exported_to: row
                .get::<_, Option<String>>("exported_to")?
                .map(PathBuf::from),
            exported_at: row.get("exported_at")?,
            original_title: row.get("original_title")?,
            original_description: row.get("original_description")?,
            created_at: row.get("created_at")?,
            ranges: json_column(row, "ranges")?,
            chat_message: row
                .get::<_, Option<String>>("chat_message")?
                .map(|text| parse_json(&text, "chat_message"))
                .transpose()?,
            model: row.get("model")?,
            input_tokens: row.get::<_, i64>("input_tokens")?.max(0) as u64,
            output_tokens: row.get::<_, i64>("output_tokens")?.max(0) as u64,
            cost_usd: row.get("cost_usd")?,
            layout: row.get("layout")?,
            layout_why: row.get("layout_why")?,
        })
    }
}

fn json_column<T: serde::de::DeserializeOwned>(row: &Row<'_>, column: &str) -> rusqlite::Result<T> {
    parse_json(&row.get::<_, String>(column)?, column)
}

fn parse_json<T: serde::de::DeserializeOwned>(text: &str, column: &str) -> rusqlite::Result<T> {
    serde_json::from_str(text).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            format!("{column}: {err}").into(),
        )
    })
}

fn to_json(value: &impl serde::Serialize) -> String {
    serde_json::to_string(value).expect("plain data serializes")
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct StreamInfo {
    pub title: Option<String>,
    pub channel: Option<String>,
    pub duration_s: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AddedStream {
    pub stream: Stream,
    pub is_new: bool,
}

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            crate::paths::create(dir.to_path_buf())?;
        }
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(()))?;
        conn.pragma_update(None, "foreign_keys", true)?;
        migrate(&mut conn)?;
        Ok(Self { conn })
    }

    pub fn add_stream(&self, source: &Source) -> Result<AddedStream> {
        let reference = source.reference();
        if let Some(stream) = self.stream_by_ref(&reference)? {
            return Ok(AddedStream {
                stream,
                is_new: false,
            });
        }
        let stream = self.conn.query_row(
            "INSERT INTO streams (source_kind, source_ref) VALUES (?1, ?2) RETURNING *",
            params![source.kind(), reference],
            |row| Stream::try_from(row),
        )?;
        Ok(AddedStream {
            stream,
            is_new: true,
        })
    }

    fn stream_by_ref(&self, reference: &str) -> Result<Option<Stream>> {
        let stream = self
            .conn
            .query_row(
                "SELECT * FROM streams WHERE source_ref = ?1",
                [reference],
                |row| Stream::try_from(row),
            )
            .optional()?;
        Ok(stream)
    }

    pub fn streams(&self) -> Result<Vec<Stream>> {
        let mut stmt = self.conn.prepare("SELECT * FROM streams ORDER BY id")?;
        let streams = stmt
            .query_map([], |row| Stream::try_from(row))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(streams)
    }

    pub fn stream(&self, id: i64) -> Result<Option<Stream>> {
        let stream = self
            .conn
            .query_row("SELECT * FROM streams WHERE id = ?1", [id], |row| {
                Stream::try_from(row)
            })
            .optional()?;
        Ok(stream)
    }

    pub fn remove_stream(&self, id: i64) -> Result<()> {
        match self
            .conn
            .execute("DELETE FROM streams WHERE id = ?1", [id])?
        {
            0 => Err(Error::StreamNotFound(id)),
            _ => Ok(()),
        }
    }

    pub fn remove_short(&self, id: i64) -> Result<()> {
        match self
            .conn
            .execute("DELETE FROM shorts WHERE id = ?1", [id])?
        {
            0 => Err(Error::NoSuchShort(id)),
            _ => Ok(()),
        }
    }

    /// Whether any stream has `stage` running, in this berber or another one.
    pub fn stage_running(&self, stage: &str) -> Result<bool> {
        let running = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM jobs WHERE stage = ?1 AND status = 'running')",
            [stage],
            |row| row.get(0),
        )?;
        Ok(running)
    }

    pub fn set_stream_status(
        &self,
        id: i64,
        status: StreamStatus,
        error: Option<&str>,
    ) -> Result<()> {
        self.update_stream(
            id,
            "UPDATE streams SET status = ?2, error = ?3, error_kind = NULL WHERE id = ?1",
            params![id, status, error],
        )
    }

    /// Marks the stage's job and the stream failed with `failure`, at once.
    pub fn record_failure(&self, stream_id: i64, stage: &str, failure: &Failure) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE jobs SET status = 'failed', error = ?3, error_kind = ?4,
                updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
             WHERE stream_id = ?1 AND stage = ?2",
            params![stream_id, stage, failure.message, failure.kind],
        )?;
        let changed = tx.execute(
            "UPDATE streams SET status = 'failed', error = ?2, error_kind = ?3 WHERE id = ?1",
            params![stream_id, failure.message, failure.kind],
        )?;
        if changed == 0 {
            return Err(Error::StreamNotFound(stream_id));
        }
        tx.commit()?;
        Ok(())
    }

    pub fn set_stream_profile(&self, id: i64, profile: Profile) -> Result<()> {
        self.update_stream(
            id,
            "UPDATE streams SET profile = ?2 WHERE id = ?1",
            params![id, profile],
        )
    }

    pub fn set_stream_info(&self, id: i64, info: &StreamInfo) -> Result<()> {
        self.update_stream(
            id,
            "UPDATE streams SET title = ?2, channel = ?3, duration_s = ?4 WHERE id = ?1",
            params![id, info.title, info.channel, info.duration_s],
        )
    }

    fn update_stream(&self, id: i64, sql: &str, params: impl rusqlite::Params) -> Result<()> {
        match self.conn.execute(sql, params)? {
            0 => Err(Error::StreamNotFound(id)),
            _ => Ok(()),
        }
    }

    /// Adds a pending job for each stage the stream does not have yet; existing jobs keep their state.
    pub fn ensure_jobs(&self, stream_id: i64, stages: &[&str]) -> Result<()> {
        let mut stmt = self
            .conn
            .prepare("INSERT OR IGNORE INTO jobs (stream_id, stage) VALUES (?1, ?2)")?;
        for stage in stages {
            stmt.execute(params![stream_id, stage])?;
        }
        Ok(())
    }

    pub fn jobs(&self, stream_id: i64) -> Result<Vec<Job>> {
        let mut stmt = self
            .conn
            .prepare("SELECT * FROM jobs WHERE stream_id = ?1 ORDER BY id")?;
        let jobs = stmt
            .query_map([stream_id], |row| Job::try_from(row))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(jobs)
    }

    /// Starting a job resets its progress, finishing one sets it to 1.
    pub fn set_job_status(
        &self,
        stream_id: i64,
        stage: &str,
        status: JobStatus,
        error: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE jobs SET status = ?3, error = ?4, error_kind = NULL,
                progress = CASE ?3 WHEN 'running' THEN 0 WHEN 'done' THEN 1 ELSE progress END,
                updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
             WHERE stream_id = ?1 AND stage = ?2",
            params![stream_id, stage, status, error],
        )?;
        Ok(())
    }

    pub fn set_job_progress(&self, stream_id: i64, stage: &str, progress: f64) -> Result<()> {
        self.conn.execute(
            "UPDATE jobs SET progress = ?3, updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
             WHERE stream_id = ?1 AND stage = ?2",
            params![stream_id, stage, progress],
        )?;
        Ok(())
    }

    /// Puts a stage back to `pending`, so the next run does it again.
    pub fn reset_job(&self, stream_id: i64, stage: &str) -> Result<()> {
        self.set_job_status(stream_id, stage, JobStatus::Pending, None)?;
        self.set_job_progress(stream_id, stage, 0.0)
    }

    /// In the order they are listed: by `position`, which never changes once given.
    pub fn shorts(&self, stream_id: i64) -> Result<Vec<Short>> {
        let mut stmt = self
            .conn
            .prepare("SELECT * FROM shorts WHERE stream_id = ?1 ORDER BY position, id")?;
        let shorts = stmt
            .query_map([stream_id], |row| Short::try_from(row))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(shorts)
    }

    pub fn set_short_layout(&self, id: i64, layout: Layout, why: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE shorts SET layout = ?2, layout_why = ?3 WHERE id = ?1",
            params![id, layout, why],
        )?;
        Ok(())
    }

    pub fn set_exported(&self, id: i64, path: &Path) -> Result<Short> {
        self.conn.execute(
            "UPDATE shorts SET exported_to = ?2,
                exported_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
             WHERE id = ?1",
            params![id, path.to_string_lossy()],
        )?;
        self.short(id)
    }

    /// Replaces the stream's pending shorts with `shorts`, given best first. A pending short
    /// cut exactly the same way again keeps its id and number; approved and rejected shorts,
    /// and ones the user retitled, are never touched, and a new short that mostly repeats one
    /// of them is left out, so a rejected moment does not come back. New shorts are numbered
    /// after the existing ones.
    pub fn sync_shorts(&self, stream_id: i64, shorts: &[NewShort]) -> Result<ShortsSync> {
        let existing = self.shorts(stream_id)?;
        let tx = self.conn.unchecked_transaction()?;
        let mut sync = ShortsSync::default();
        let mut next = existing.iter().map(|s| s.position).max().unwrap_or(0) + 1;
        let mut kept = Vec::new();
        for short in shorts {
            let same = existing
                .iter()
                .find(|old| cut::same_ranges(&old.ranges, &short.ranges));
            let decided = |old: &&Short| old.status != ShortStatus::Pending || old.is_edited();
            if same.is_some_and(|old| decided(&old))
                || existing
                    .iter()
                    .filter(decided)
                    .any(|old| cut::overlap(&old.ranges, &short.ranges) >= REPEATS)
            {
                continue;
            }
            let (start, end) = cut::span(&short.ranges);
            let values = params![
                stream_id,
                start,
                end,
                short.score,
                short.title,
                short.description,
                short.why,
                to_json(&short.ranges),
                short.chat_message.as_ref().map(to_json),
                short.model,
                short.input_tokens as i64,
                short.output_tokens as i64,
                short.cost_usd,
            ];
            match same {
                Some(old) => {
                    tx.execute(
                        "UPDATE shorts SET stream_id = ?1, start_s = ?2, end_s = ?3, score = ?4,
                            title = ?5, description = ?6, why = ?7, ranges = ?8,
                            chat_message = ?9, model = ?10, input_tokens = ?11,
                            output_tokens = ?12, cost_usd = ?13
                         WHERE id = ?14",
                        rusqlite::params_from_iter(
                            values
                                .iter()
                                .copied()
                                .chain([&old.id as &dyn rusqlite::ToSql]),
                        ),
                    )?;
                    kept.push(old.id);
                    sync.stored.push(old.id);
                    sync.updated += 1;
                }
                None => {
                    let id: i64 = tx.query_row(
                        "INSERT INTO shorts (stream_id, start_s, end_s, score, title, description,
                            why, ranges, chat_message, model, input_tokens, output_tokens,
                            cost_usd, position)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                         RETURNING id",
                        rusqlite::params_from_iter(
                            values
                                .iter()
                                .copied()
                                .chain([&next as &dyn rusqlite::ToSql]),
                        ),
                        |row| row.get(0),
                    )?;
                    kept.push(id);
                    sync.stored.push(id);
                    next += 1;
                    sync.added += 1;
                }
            }
        }
        for old in &existing {
            if old.status != ShortStatus::Pending || old.is_edited() {
                sync.decided += 1;
            } else if !kept.contains(&old.id) {
                tx.execute("DELETE FROM shorts WHERE id = ?1", [old.id])?;
                sync.removed.push(old.position);
            }
        }
        tx.commit()?;
        Ok(sync)
    }

    pub fn waiting_streams(&self) -> Result<Vec<i64>> {
        let mut stmt = self.conn.prepare(
            "SELECT id FROM streams
              WHERE status = 'queued'
                AND NOT EXISTS (SELECT 1 FROM jobs
                                 WHERE jobs.stream_id = streams.id AND jobs.status = 'cancelled')
              ORDER BY created_at, id",
        )?;
        let ids = stmt
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(ids)
    }

    /// Marks a queued stream's first unfinished stage cancelled, as stopping it part way does,
    /// so it waits for the user. Returns false if the stream is not queued.
    pub fn stop_queued(&self, stream_id: i64, stages: &[&str]) -> Result<bool> {
        match self.stream(stream_id)? {
            Some(stream) if stream.status == StreamStatus::Queued => {}
            _ => return Ok(false),
        }
        self.ensure_jobs(stream_id, stages)?;
        let jobs = self.jobs(stream_id)?;
        let next = stages.iter().find(|stage| {
            jobs.iter()
                .any(|job| job.stage == **stage && job.status != JobStatus::Done)
        });
        if let Some(stage) = next {
            self.set_job_status(stream_id, stage, JobStatus::Cancelled, None)?;
        }
        Ok(true)
    }

    /// For startup: work left `running` by a crash goes back to the queue. Returns how many jobs were reset.
    pub fn reset_running(&self) -> Result<usize> {
        let jobs = self.conn.execute(
            "UPDATE jobs SET status = 'pending' WHERE status = 'running'",
            [],
        )?;
        self.conn.execute(
            "UPDATE streams SET status = 'queued' WHERE status = 'running'",
            [],
        )?;
        Ok(jobs)
    }
}

/// A new short showing this much of a decided one is the same moment.
const REPEATS: f64 = 0.5;

fn migrate(conn: &mut Connection) -> Result<()> {
    let found: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let applied = usize::try_from(found)
        .ok()
        .filter(|&applied| applied <= MIGRATIONS.len())
        .ok_or(Error::DbTooNew {
            found,
            supported: MIGRATIONS.len(),
        })?;
    if applied == MIGRATIONS.len() {
        return Ok(());
    }
    let tx = conn.transaction()?;
    for sql in &MIGRATIONS[applied..] {
        tx.execute_batch(sql)?;
    }
    tx.pragma_update(None, "user_version", MIGRATIONS.len() as i64)?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn twitch(id: &str) -> Source {
        Source::Twitch {
            vod_id: id.to_string(),
        }
    }

    fn user_version(store: &Store) -> i64 {
        store
            .conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap()
    }

    fn count(store: &Store, table: &str) -> i64 {
        store
            .conn
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
    }

    #[test]
    fn migrations_apply_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data/berber.db");

        let store = Store::open(&path).unwrap();
        assert_eq!(user_version(&store), MIGRATIONS.len() as i64);
        store.add_stream(&twitch("1")).unwrap();
        drop(store);

        let store = Store::open(&path).unwrap();
        assert_eq!(user_version(&store), MIGRATIONS.len() as i64);
        assert_eq!(store.streams().unwrap().len(), 1);

        let journal: String = store
            .conn
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .unwrap();
        assert_eq!(journal, "wal");
        let foreign_keys: bool = store
            .conn
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .unwrap();
        assert!(foreign_keys);
    }

    #[test]
    fn refuses_newer_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("berber.db");
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "user_version", MIGRATIONS.len() as i64 + 1)
            .unwrap();
        drop(conn);
        assert!(matches!(Store::open(&path), Err(Error::DbTooNew { .. })));
    }

    #[test]
    fn add_dedupe_list_remove() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.streams().unwrap().is_empty());

        let first = store.add_stream(&twitch("1234567890")).unwrap();
        assert!(first.is_new);
        assert_eq!(first.stream.source, twitch("1234567890"));
        assert_eq!(first.stream.status, StreamStatus::Queued);
        assert!(first.stream.created_at.ends_with('Z'));

        let again = store.add_stream(&twitch("1234567890")).unwrap();
        assert!(!again.is_new);
        assert_eq!(again.stream, first.stream);

        let file = Source::File("/videos/vod.mp4".into());
        let second = store.add_stream(&file).unwrap();
        assert!(second.is_new);
        assert_eq!(second.stream.id, first.stream.id + 1);
        assert_eq!(second.stream.source, file);

        let ids: Vec<i64> = store.streams().unwrap().iter().map(|s| s.id).collect();
        assert_eq!(ids, [first.stream.id, second.stream.id]);
        assert_eq!(store.stream(second.stream.id).unwrap(), Some(second.stream));

        store.remove_stream(first.stream.id).unwrap();
        assert_eq!(store.stream(first.stream.id).unwrap(), None);
        assert_eq!(store.streams().unwrap().len(), 1);
        assert!(matches!(
            store.remove_stream(first.stream.id),
            Err(Error::StreamNotFound(_))
        ));
    }

    #[test]
    fn ids_are_not_reused() {
        let store = Store::open_in_memory().unwrap();
        let first = store.add_stream(&twitch("1")).unwrap().stream.id;
        store.remove_stream(first).unwrap();
        let second = store.add_stream(&twitch("2")).unwrap().stream.id;
        assert_ne!(first, second);
    }

    #[test]
    fn removing_a_stream_cascades() {
        let store = Store::open_in_memory().unwrap();
        let kept = store.add_stream(&twitch("1")).unwrap().stream.id;
        let removed = store.add_stream(&twitch("2")).unwrap().stream.id;
        for id in [kept, removed] {
            store
                .conn
                .execute(
                    "INSERT INTO jobs (stream_id, stage, status, progress) VALUES (?1, 'download', 'running', 0.5)",
                    [id],
                )
                .unwrap();
            store
                .conn
                .execute(
                    "INSERT INTO shorts (stream_id, position, start_s, end_s, score) VALUES (?1, 1, 10.0, 70.0, 8.5)",
                    [id],
                )
                .unwrap();
        }

        store.remove_stream(removed).unwrap();
        assert_eq!(count(&store, "jobs"), 1);
        assert_eq!(count(&store, "shorts"), 1);

        let job = store
            .conn
            .query_row("SELECT * FROM jobs", [], |row| Job::try_from(row))
            .unwrap();
        assert_eq!(
            (job.stream_id, job.status, job.progress),
            (kept, JobStatus::Running, 0.5)
        );
        let short = store
            .conn
            .query_row("SELECT * FROM shorts", [], |row| Short::try_from(row))
            .unwrap();
        assert_eq!(short.stream_id, kept);
        assert_eq!(short.status, ShortStatus::Pending);
        assert_eq!(short.score, Some(8.5));
        assert!(!short.shared);
    }

    fn job(store: &Store, stream_id: i64, stage: &str) -> Job {
        store
            .jobs(stream_id)
            .unwrap()
            .into_iter()
            .find(|job| job.stage == stage)
            .unwrap()
    }

    #[test]
    fn jobs_lifecycle() {
        let store = Store::open_in_memory().unwrap();
        let id = store.add_stream(&twitch("1")).unwrap().stream.id;
        let other = store.add_stream(&twitch("2")).unwrap().stream.id;

        store.ensure_jobs(id, &["metadata", "download"]).unwrap();
        store
            .set_job_status(id, "metadata", JobStatus::Done, None)
            .unwrap();
        store
            .ensure_jobs(id, &["metadata", "download", "transcribe"])
            .unwrap();
        let jobs = store.jobs(id).unwrap();
        let summary: Vec<(&str, JobStatus, f64)> = jobs
            .iter()
            .map(|job| (job.stage.as_str(), job.status, job.progress))
            .collect();
        assert_eq!(
            summary,
            [
                ("metadata", JobStatus::Done, 1.0),
                ("download", JobStatus::Pending, 0.0),
                ("transcribe", JobStatus::Pending, 0.0),
            ]
        );
        assert!(store.jobs(other).unwrap().is_empty());

        store.set_job_progress(id, "download", 0.4).unwrap();
        store
            .set_job_status(id, "download", JobStatus::Failed, Some("disk full"))
            .unwrap();
        let failed = job(&store, id, "download");
        assert_eq!(failed.status, JobStatus::Failed);
        assert_eq!(failed.progress, 0.4);
        assert_eq!(failed.error.as_deref(), Some("disk full"));

        store
            .set_job_status(id, "download", JobStatus::Running, None)
            .unwrap();
        let running = job(&store, id, "download");
        assert_eq!((running.progress, running.error), (0.0, None));
    }

    #[test]
    fn reset_running_requeues_interrupted_work() {
        let store = Store::open_in_memory().unwrap();
        let id = store.add_stream(&twitch("1")).unwrap().stream.id;
        store.ensure_jobs(id, &["metadata", "download"]).unwrap();
        store
            .set_job_status(id, "metadata", JobStatus::Done, None)
            .unwrap();
        store
            .set_job_status(id, "download", JobStatus::Running, None)
            .unwrap();
        store
            .set_stream_status(id, StreamStatus::Running, None)
            .unwrap();

        assert_eq!(store.reset_running().unwrap(), 1);
        assert_eq!(job(&store, id, "metadata").status, JobStatus::Done);
        assert_eq!(job(&store, id, "download").status, JobStatus::Pending);
        assert_eq!(
            store.stream(id).unwrap().unwrap().status,
            StreamStatus::Queued
        );
        assert_eq!(store.reset_running().unwrap(), 0);
    }

    #[test]
    fn waiting_streams_skip_stopped_and_finished_ones() {
        let store = Store::open_in_memory().unwrap();
        let ids: Vec<i64> = ["1", "2", "3", "4"]
            .iter()
            .map(|n| store.add_stream(&twitch(n)).unwrap().stream.id)
            .collect();
        let stages = ["metadata", "download"];
        store
            .set_stream_status(ids[1], StreamStatus::Done, None)
            .unwrap();
        assert_eq!(store.waiting_streams().unwrap(), [ids[0], ids[2], ids[3]]);

        store.ensure_jobs(ids[2], &stages).unwrap();
        store
            .set_job_status(ids[2], "metadata", JobStatus::Done, None)
            .unwrap();
        assert!(store.stop_queued(ids[2], &stages).unwrap());
        assert_eq!(job(&store, ids[2], "metadata").status, JobStatus::Done);
        assert_eq!(job(&store, ids[2], "download").status, JobStatus::Cancelled);
        assert!(!store.stop_queued(ids[1], &stages).unwrap());
        assert!(!store.stop_queued(99, &stages).unwrap());
        assert_eq!(store.waiting_streams().unwrap(), [ids[0], ids[3]]);
    }

    #[test]
    fn stream_status_and_info() {
        let store = Store::open_in_memory().unwrap();
        let id = store.add_stream(&twitch("1")).unwrap().stream.id;
        store
            .set_stream_status(id, StreamStatus::Failed, Some("boom"))
            .unwrap();
        let info = StreamInfo {
            title: Some("Rust all day".into()),
            channel: Some("somestreamer".into()),
            duration_s: Some(3600.5),
        };
        store.set_stream_info(id, &info).unwrap();
        let stream = store.stream(id).unwrap().unwrap();
        assert_eq!(stream.status, StreamStatus::Failed);
        assert_eq!(stream.error.as_deref(), Some("boom"));
        assert_eq!(stream.title, info.title);
        assert_eq!(stream.channel, info.channel);
        assert_eq!(stream.duration_s, info.duration_s);

        assert!(matches!(
            store.set_stream_status(99, StreamStatus::Done, None),
            Err(Error::StreamNotFound(99))
        ));
        assert!(matches!(
            store.set_stream_info(99, &info),
            Err(Error::StreamNotFound(99))
        ));
    }

    #[test]
    fn duplicate_job_stage_is_rejected() {
        let store = Store::open_in_memory().unwrap();
        let id = store.add_stream(&twitch("1")).unwrap().stream.id;
        let insert = "INSERT INTO jobs (stream_id, stage) VALUES (?1, 'transcribe')";
        store.conn.execute(insert, [id]).unwrap();
        assert!(store.conn.execute(insert, [id]).is_err());
    }

    fn new_short(ranges: &[(f64, f64)], title: &str) -> NewShort {
        NewShort {
            ranges: ranges.to_vec(),
            score: 8.0,
            title: title.into(),
            description: "açıklama".into(),
            why: "net bir görüş".into(),
            chat_message: None,
            model: "claude-opus-5-5".into(),
            input_tokens: 1200,
            output_tokens: 300,
            cost_usd: Some(0.05),
        }
    }

    #[test]
    fn an_older_database_gains_the_new_short_columns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("berber.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(MIGRATIONS[0]).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        conn.execute(
            "INSERT INTO streams (source_kind, source_ref) VALUES ('twitch', '1234567890')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO shorts (stream_id, position, start_s, end_s, status) VALUES (1, 1, 10, 70, 'approved')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO shorts (stream_id, position, start_s, end_s, status, reject_reason)
             VALUES (1, 2, 100, 130, 'rejected', 'needs the screen')",
            [],
        )
        .unwrap();
        drop(conn);

        let store = Store::open(&path).unwrap();
        assert_eq!(user_version(&store), MIGRATIONS.len() as i64);
        let shorts = store.shorts(1).unwrap();
        assert_eq!(shorts.len(), 2);
        let short = &shorts[0];
        assert_eq!(short.status, ShortStatus::Approved);
        assert!(short.ranges.is_empty());
        assert_eq!(short.chat_message, None);
        assert_eq!((short.input_tokens, short.output_tokens), (0, 0));
        assert_eq!((short.layout, short.layout_why.as_deref()), (None, None));
        assert!(!short.is_edited());
        let rejected = &shorts[1];
        assert_eq!(rejected.reject_reason, Some(RejectReason::Other));
        assert_eq!(rejected.reject_note.as_deref(), Some("needs the screen"));

        let history: Vec<(Action, Option<RejectReason>, f64)> = shorts
            .iter()
            .flat_map(|s| store.decisions(s.id).unwrap())
            .map(|d| (d.action, d.reason, d.duration_s))
            .collect();
        assert_eq!(
            history,
            [
                (Action::Approve, None, 60.0),
                (Action::Reject, Some(RejectReason::Other), 30.0)
            ],
            "decisions from before the history are in it"
        );
        let stream = store.stream(1).unwrap().unwrap();
        assert_eq!((stream.profile, stream.error_kind), (None, None));
    }

    #[test]
    fn a_share_from_before_platforms_were_kept_apart_carries_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("berber.db");
        let mut conn = Connection::open(&path).unwrap();
        let tx = conn.transaction().unwrap();
        for sql in &MIGRATIONS[..4] {
            tx.execute_batch(sql).unwrap();
        }
        tx.pragma_update(None, "user_version", 4).unwrap();
        tx.commit().unwrap();
        conn.execute(
            "INSERT INTO streams (source_kind, source_ref) VALUES ('twitch', '1234567890')",
            [],
        )
        .unwrap();
        conn.execute_batch(
            "INSERT INTO shorts (stream_id, position, start_s, end_s, status, shared, shared_on,
                shared_url, shared_at)
             VALUES (1, 1, 10, 70, 'approved', 1, 'tiktok', 'https://example.com/v/1',
                '2026-12-01T10:00:00Z');
             INSERT INTO shorts (stream_id, position, start_s, end_s, status, shared)
             VALUES (1, 2, 80, 120, 'approved', 1);
             INSERT INTO shorts (stream_id, position, start_s, end_s) VALUES (1, 3, 130, 160);",
        )
        .unwrap();
        drop(conn);

        let store = Store::open(&path).unwrap();
        let shorts = store.shorts(1).unwrap();
        assert_eq!(
            shorts[0].shares,
            [Share {
                platform: SharePlatform::TikTok,
                url: Some("https://example.com/v/1".into()),
                at: Some("2026-12-01T10:00:00Z".into()),
            }]
        );
        assert_eq!(
            shorts[1].shares,
            [Share {
                platform: SharePlatform::Other,
                url: None,
                at: None,
            }]
        );
        assert!(shorts[2].shares.is_empty() && !shorts[2].shared);
        assert_eq!(shorts[0].exported_to, None);
        let shared = store
            .mark_shared(shorts[0].id, SharePlatform::YouTube, None)
            .unwrap();
        assert!(shared.is_shared_on(SharePlatform::TikTok));
        assert!(shared.is_shared_on(SharePlatform::YouTube));
    }

    #[test]
    fn failures_keep_their_kind() {
        let store = Store::open_in_memory().unwrap();
        let id = store.add_stream(&twitch("1")).unwrap().stream.id;
        store.ensure_jobs(id, &["video"]).unwrap();
        let failure = Failure::from(&Error::ToolMissing(crate::Tool::YtDlp));
        store.record_failure(id, "video", &failure).unwrap();
        let stream = store.stream(id).unwrap().unwrap();
        assert_eq!(stream.status, StreamStatus::Failed);
        assert_eq!(stream.error_kind, Some(ErrorKind::ToolMissing));
        assert_eq!(stream.error.as_deref(), Some(failure.message.as_str()));
        let job = job(&store, id, "video");
        assert_eq!(
            (job.status, job.error_kind),
            (JobStatus::Failed, Some(ErrorKind::ToolMissing))
        );

        store
            .set_job_status(id, "video", JobStatus::Running, None)
            .unwrap();
        store
            .set_stream_status(id, StreamStatus::Running, None)
            .unwrap();
        assert_eq!(super::tests::job(&store, id, "video").error_kind, None);
        assert_eq!(store.stream(id).unwrap().unwrap().error_kind, None);
        assert!(matches!(
            store.record_failure(99, "video", &failure),
            Err(Error::StreamNotFound(99))
        ));
    }

    #[test]
    fn a_short_keeps_its_layout_when_cut_the_same_again() {
        let store = Store::open_in_memory().unwrap();
        let id = store.add_stream(&twitch("1")).unwrap().stream.id;
        let shorts = [new_short(&[(100.0, 160.0)], "one")];
        store.sync_shorts(id, &shorts).unwrap();
        let short = store.shorts(id).unwrap().remove(0);
        assert_eq!(short.layout, None);
        store
            .set_short_layout(short.id, Layout::Face, Some("nothing on the screen"))
            .unwrap();
        store.sync_shorts(id, &shorts).unwrap();
        let again = store.shorts(id).unwrap().remove(0);
        assert_eq!(again.layout, Some(Layout::Face));
        assert_eq!(again.layout_why.as_deref(), Some("nothing on the screen"));
    }

    #[test]
    fn shorts_roundtrip_with_ranges_and_chat_message() {
        let store = Store::open_in_memory().unwrap();
        let id = store.add_stream(&twitch("1")).unwrap().stream.id;
        let mut short = new_short(&[(100.0, 160.0), (200.5, 230.0)], "Rust mı Go mu?");
        short.chat_message = Some(ChatMessage {
            offset_s: 95.0,
            user: "viewer_one".into(),
            color: Some("#FF0000".into()),
            text: "hocam rust mı go mu".into(),
            badges: Vec::new(),
            emotes: Vec::new(),
        });
        let sync = store.sync_shorts(id, &[short.clone()]).unwrap();
        assert_eq!(sync.added, 1);
        let stored = store.shorts(id).unwrap().remove(0);
        assert_eq!((stored.start_s, stored.end_s), (100.0, 230.0));
        assert_eq!(stored.ranges, short.ranges);
        assert_eq!(stored.duration(), 89.5);
        assert_eq!(stored.chat_message, short.chat_message);
        assert_eq!(stored.title.as_deref(), Some("Rust mı Go mu?"));
        assert_eq!(stored.why.as_deref(), Some("net bir görüş"));
        assert_eq!(stored.model.as_deref(), Some("claude-opus-5-5"));
        assert_eq!((stored.input_tokens, stored.output_tokens), (1200, 300));
        assert_eq!(stored.cost_usd, Some(0.05));
        assert_eq!(stored.position, 1);
        assert_eq!(stored.status, ShortStatus::Pending);
    }

    #[test]
    fn a_rerun_keeps_decisions_and_numbers_and_does_not_duplicate() {
        let store = Store::open_in_memory().unwrap();
        let id = store.add_stream(&twitch("1")).unwrap().stream.id;
        let first = [
            new_short(&[(100.0, 160.0)], "approved one"),
            new_short(&[(300.0, 360.0)], "rejected one"),
            new_short(&[(500.0, 560.0)], "pending, cut the same again"),
            new_short(&[(700.0, 760.0)], "pending, gone next time"),
        ];
        store.sync_shorts(id, &first).unwrap();
        let ids: Vec<i64> = store.shorts(id).unwrap().iter().map(|s| s.id).collect();
        store.approve(ids[0]).unwrap();
        store
            .reject(ids[1], RejectReason::Other, Some("needs the screen"))
            .unwrap();

        let second = [
            new_short(&[(100.0, 160.0)], "approved one, retitled"),
            new_short(
                &[(310.0, 365.0)],
                "the rejected moment, cut a little differently",
            ),
            new_short(&[(500.0, 560.0)], "pending, new title"),
            new_short(&[(900.0, 950.0)], "brand new"),
        ];
        let sync = store.sync_shorts(id, &second).unwrap();
        assert_eq!(
            sync,
            ShortsSync {
                added: 1,
                updated: 1,
                decided: 2,
                removed: vec![4],
                stored: vec![ids[2], sync.stored[1]],
            }
        );
        let again = store.sync_shorts(id, &second).unwrap();
        assert_eq!((again.added, again.updated), (0, 2));
        assert!(again.removed.is_empty());

        let shorts = store.shorts(id).unwrap();
        let summary: Vec<(i64, &str, ShortStatus)> = shorts
            .iter()
            .map(|s| (s.position, s.title.as_deref().unwrap(), s.status))
            .collect();
        assert_eq!(
            summary,
            [
                (1, "approved one", ShortStatus::Approved),
                (2, "rejected one", ShortStatus::Rejected),
                (3, "pending, new title", ShortStatus::Pending),
                (5, "brand new", ShortStatus::Pending),
            ]
        );
        assert_eq!(shorts[0].id, ids[0]);
        assert_eq!(shorts[2].id, ids[2]);
        assert_eq!(shorts[1].reject_reason, Some(RejectReason::Other));
        assert_eq!(shorts[1].reject_note.as_deref(), Some("needs the screen"));
        assert_eq!(sync.stored[1], shorts[3].id);
    }
}
