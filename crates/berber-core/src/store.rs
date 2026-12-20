use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::source::Source;
use crate::{Error, Result};

const MIGRATIONS: &[&str] = &[r#"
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
"#];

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
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub id: i64,
    pub stream_id: i64,
    pub stage: String,
    pub status: JobStatus,
    pub progress: f64,
    pub error: Option<String>,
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
    pub reject_reason: Option<String>,
    pub shared: bool,
    pub created_at: String,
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
            created_at: row.get("created_at")?,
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
            shared: row.get("shared")?,
            created_at: row.get("created_at")?,
        })
    }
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
}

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

    #[test]
    fn duplicate_job_stage_is_rejected() {
        let store = Store::open_in_memory().unwrap();
        let id = store.add_stream(&twitch("1")).unwrap().stream.id;
        let insert = "INSERT INTO jobs (stream_id, stage) VALUES (?1, 'transcribe')";
        store.conn.execute(insert, [id]).unwrap();
        assert!(store.conn.execute(insert, [id]).is_err());
    }
}
