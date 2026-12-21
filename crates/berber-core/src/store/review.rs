//! What the user decides about shorts. Every change is one transaction that also writes a
//! row to `decisions`, the history berber learns from.

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use super::{Short, ShortStatus, Store};
use crate::settings::Profile;
use crate::{Error, Result};

text_enum! {
    /// Why a short was rejected.
    #[derive(PartialOrd, Ord)]
    pub enum RejectReason {
        TooLong => "too_long",
        Boring => "boring",
        /// The start or the end is cut off.
        CutBadly => "cut_badly",
        /// Too personal or private to post.
        Personal => "personal",
        /// Bad picture or sound.
        BadAv => "bad_av",
        Other => "other",
    }
}

impl RejectReason {
    /// English, for the CLI; a UI words the reason by its name.
    pub fn describe(self) -> &'static str {
        match self {
            Self::TooLong => "too long",
            Self::Boring => "boring",
            Self::CutBadly => "the start or the end is cut off",
            Self::Personal => "too personal",
            Self::BadAv => "bad picture or sound",
            Self::Other => "something else",
        }
    }
}

text_enum! {
    /// Where a short was posted.
    pub enum SharePlatform {
        YouTube => "youtube",
        TikTok => "tiktok",
        Instagram => "instagram",
        Other => "other",
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Share {
    pub platform: SharePlatform,
    pub url: Option<String>,
    pub at: Option<String>,
}

text_enum! {
    pub enum Action {
        Approve => "approve",
        Reject => "reject",
        /// Back to pending.
        Reset => "reset",
        Title => "title",
        Description => "description",
        Share => "share",
        Unshare => "unshare",
    }
}

impl Action {
    /// Approving, rejecting and putting back to pending: what says how good a short was.
    pub fn is_verdict(self) -> bool {
        matches!(self, Self::Approve | Self::Reject | Self::Reset)
    }
}

/// One row of the history, with what the short and its stream were at that moment.
#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub id: i64,
    pub short_id: i64,
    pub stream_id: i64,
    pub action: Action,
    pub reason: Option<RejectReason>,
    pub platform: Option<SharePlatform>,
    /// The note of a rejection, the new title or description, or the shared link.
    pub text: Option<String>,
    pub profile: Option<Profile>,
    pub channel: Option<String>,
    pub duration_s: f64,
    pub score: Option<f64>,
    pub title: Option<String>,
    /// Still counted by learning; `berber learned --reset` turns it off.
    pub learn: bool,
    pub at: String,
}

impl TryFrom<&Row<'_>> for Decision {
    type Error = rusqlite::Error;

    fn try_from(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            short_id: row.get("short_id")?,
            stream_id: row.get("stream_id")?,
            action: row.get("action")?,
            reason: row.get("reason")?,
            platform: row.get("platform")?,
            text: row.get("text")?,
            profile: row.get("profile")?,
            channel: row.get("channel")?,
            duration_s: row.get("duration_s")?,
            score: row.get("score")?,
            title: row.get("title")?,
            learn: row.get("learn")?,
            at: row.get("at")?,
        })
    }
}

text_enum! {
    #[derive(Default)]
    pub enum ShortOrder {
        /// By number, as the shorts were made.
        #[default]
        Position => "position",
        /// Best first.
        Score => "score",
        /// Shortest first.
        Length => "length",
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShortQuery {
    pub status: Option<ShortStatus>,
    pub shared: Option<bool>,
    pub min_score: Option<f64>,
    pub order: ShortOrder,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShortCounts {
    pub pending: usize,
    pub approved: usize,
    pub rejected: usize,
    pub shared: usize,
}

impl ShortCounts {
    pub fn total(&self) -> usize {
        self.pending + self.approved + self.rejected
    }
}

/// What one change does to a short and writes to the history.
struct Change<'a> {
    action: Action,
    sql: &'static str,
    params: &'a [&'a dyn rusqlite::ToSql],
    reason: Option<RejectReason>,
    platform: Option<SharePlatform>,
    text: Option<&'a str>,
}

impl Store {
    pub fn short(&self, id: i64) -> Result<Short> {
        short_in(&self.conn, id)
    }

    /// The short numbered `position` in the stream's list.
    pub fn short_at(&self, stream_id: i64, position: i64) -> Result<Short> {
        self.conn
            .query_row(
                "SELECT * FROM shorts WHERE stream_id = ?1 AND position = ?2",
                [stream_id, position],
                |row| Short::try_from(row),
            )
            .optional()?
            .ok_or(Error::ShortNotFound {
                stream_id,
                position,
            })
    }

    pub fn find_shorts(&self, stream_id: i64, query: &ShortQuery) -> Result<Vec<Short>> {
        let mut shorts: Vec<Short> = self
            .shorts(stream_id)?
            .into_iter()
            .filter(|s| query.status.is_none_or(|status| s.status == status))
            .filter(|s| query.shared.is_none_or(|shared| s.shared == shared))
            .filter(|s| {
                query
                    .min_score
                    .is_none_or(|min| s.score.is_some_and(|score| score >= min))
            })
            .collect();
        match query.order {
            ShortOrder::Position => {}
            ShortOrder::Score => shorts.sort_by(|a, b| {
                let score = |s: &Short| s.score.unwrap_or(f64::NEG_INFINITY);
                score(b).total_cmp(&score(a))
            }),
            ShortOrder::Length => shorts.sort_by(|a, b| a.duration().total_cmp(&b.duration())),
        }
        Ok(shorts)
    }

    /// Every approved short of every stream: newest stream first, then the latest approved.
    pub fn approved_shorts(&self) -> Result<Vec<Short>> {
        let mut stmt = self.conn.prepare(
            "SELECT * FROM shorts WHERE status = 'approved'
             ORDER BY stream_id DESC, decided_at DESC, position",
        )?;
        let shorts = stmt
            .query_map([], |row| Short::try_from(row))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(shorts)
    }

    pub fn short_counts(&self, stream_id: i64) -> Result<ShortCounts> {
        let counts = self.conn.query_row(
            "SELECT
                count(*) FILTER (WHERE status = 'pending'),
                count(*) FILTER (WHERE status = 'approved'),
                count(*) FILTER (WHERE status = 'rejected'),
                count(*) FILTER (WHERE shared)
             FROM shorts WHERE stream_id = ?1",
            [stream_id],
            |row| {
                let count = |i| row.get::<_, i64>(i).map(|n| n.max(0) as usize);
                Ok(ShortCounts {
                    pending: count(0)?,
                    approved: count(1)?,
                    rejected: count(2)?,
                    shared: count(3)?,
                })
            },
        )?;
        Ok(counts)
    }

    /// The next pending short after `after` in `order`, going round to the start; the first
    /// pending one when `after` is `None`.
    pub fn next_pending(
        &self,
        stream_id: i64,
        after: Option<i64>,
        order: ShortOrder,
    ) -> Result<Option<Short>> {
        let shorts = self.find_shorts(
            stream_id,
            &ShortQuery {
                order,
                ..ShortQuery::default()
            },
        )?;
        let start = after
            .and_then(|id| shorts.iter().position(|s| s.id == id))
            .map_or(0, |at| at + 1);
        Ok(shorts
            .iter()
            .cycle()
            .skip(start)
            .take(shorts.len())
            .find(|s| s.status == ShortStatus::Pending && Some(s.id) != after)
            .cloned())
    }

    pub fn approve(&self, id: i64) -> Result<Short> {
        self.verdict(id, ShortStatus::Approved, None, None)
    }

    /// An empty note is no note.
    pub fn reject(&self, id: i64, reason: RejectReason, note: Option<&str>) -> Result<Short> {
        let note = note.map(str::trim).filter(|note| !note.is_empty());
        self.verdict(id, ShortStatus::Rejected, Some(reason), note)
    }

    /// Takes back an approval or a rejection.
    pub fn reset_decision(&self, id: i64) -> Result<Short> {
        self.verdict(id, ShortStatus::Pending, None, None)
    }

    fn verdict(
        &self,
        id: i64,
        status: ShortStatus,
        reason: Option<RejectReason>,
        note: Option<&str>,
    ) -> Result<Short> {
        let short = self.short(id)?;
        if short.status == status
            && short.reject_reason == reason
            && short.reject_note.as_deref() == note
        {
            return Ok(short);
        }
        let action = match status {
            ShortStatus::Approved => Action::Approve,
            ShortStatus::Rejected => Action::Reject,
            ShortStatus::Pending => Action::Reset,
        };
        self.change(
            &short,
            Change {
                action,
                sql: "UPDATE shorts SET status = ?2, reject_reason = ?3, reject_note = ?4,
                        decided_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
                      WHERE id = ?1",
                params: &[&id, &status, &reason, &note],
                reason,
                platform: None,
                text: note,
            },
        )
    }

    /// `None`, or what Claude wrote, puts Claude's title back.
    pub fn set_title(&self, id: i64, title: Option<&str>) -> Result<Short> {
        let short = self.short(id)?;
        let title = match title.map(str::trim) {
            Some("") => return Err(Error::EmptyTitle),
            title => title,
        };
        let (new, original) = edited(&short.title, &short.original_title, title);
        if new == short.title {
            return Ok(short);
        }
        self.change(
            &short,
            Change {
                action: Action::Title,
                sql: "UPDATE shorts SET title = ?2, original_title = ?3 WHERE id = ?1",
                params: &[&id, &new, &original],
                reason: None,
                platform: None,
                text: new.as_deref(),
            },
        )
    }

    /// `None`, or what Claude wrote, puts Claude's description back. It may be empty.
    pub fn set_description(&self, id: i64, description: Option<&str>) -> Result<Short> {
        let short = self.short(id)?;
        let (new, original) = edited(
            &short.description,
            &short.original_description,
            description.map(str::trim),
        );
        if new == short.description {
            return Ok(short);
        }
        self.change(
            &short,
            Change {
                action: Action::Description,
                sql: "UPDATE shorts SET description = ?2, original_description = ?3 WHERE id = ?1",
                params: &[&id, &new, &original],
                reason: None,
                platform: None,
                text: new.as_deref(),
            },
        )
    }

    /// Marks the short as posted on `platform`, next to wherever else it is posted.
    pub fn mark_shared(
        &self,
        id: i64,
        platform: SharePlatform,
        url: Option<&str>,
    ) -> Result<Short> {
        let short = self.short(id)?;
        let url = url.map(str::trim).filter(|url| !url.is_empty());
        let old = short.shares.iter().find(|share| share.platform == platform);
        if old.is_some_and(|share| share.url.as_deref() == url) {
            return Ok(short);
        }
        let share = Share {
            platform,
            url: url.map(str::to_string),
            at: old
                .and_then(|share| share.at.clone())
                .or_else(|| Some(format!("{:.0}", jiff::Timestamp::now()))),
        };
        let mut shares: Vec<Share> = short
            .shares
            .iter()
            .filter(|share| share.platform != platform)
            .cloned()
            .collect();
        shares.push(share);
        self.set_shares(&short, &shares, Action::Share, Some(platform), url)
    }

    /// Takes the mark off for `platform`, or for every platform when `None`.
    pub fn unmark_shared(&self, id: i64, platform: Option<SharePlatform>) -> Result<Short> {
        let short = self.short(id)?;
        let shares: Vec<Share> = short
            .shares
            .iter()
            .filter(|share| platform.is_some_and(|p| share.platform != p))
            .cloned()
            .collect();
        if shares.len() == short.shares.len() {
            return Ok(short);
        }
        self.set_shares(&short, &shares, Action::Unshare, platform, None)
    }

    fn set_shares(
        &self,
        short: &Short,
        shares: &[Share],
        action: Action,
        platform: Option<SharePlatform>,
        url: Option<&str>,
    ) -> Result<Short> {
        let json = serde_json::to_string(shares).expect("plain data serializes");
        self.change(
            short,
            Change {
                action,
                sql: "UPDATE shorts SET shares = ?2, shared = ?3 WHERE id = ?1",
                params: &[&short.id, &json, &!shares.is_empty()],
                reason: None,
                platform,
                text: url,
            },
        )
    }

    fn change(&self, short: &Short, change: Change<'_>) -> Result<Short> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(change.sql, change.params)?;
        tx.execute(
            "INSERT INTO decisions (short_id, stream_id, action, reason, platform, text, profile,
                channel, duration_s, score, title)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, profile, channel, ?7, ?8, ?9
               FROM streams WHERE id = ?2",
            params![
                short.id,
                short.stream_id,
                change.action,
                change.reason,
                change.platform,
                change.text,
                short.duration(),
                short.score,
                short.title,
            ],
        )?;
        let changed = short_in(&tx, short.id)?;
        tx.commit()?;
        Ok(changed)
    }

    /// The history of one short, oldest first.
    pub fn decisions(&self, short_id: i64) -> Result<Vec<Decision>> {
        self.query_decisions(
            "SELECT * FROM decisions WHERE short_id = ?1 ORDER BY id",
            [short_id],
        )
    }

    /// What learning counts for `profile`, oldest first: decisions made under it, and ones
    /// from before berber kept the profile, which count for any.
    pub fn learning_decisions(&self, profile: Profile) -> Result<Vec<Decision>> {
        self.query_decisions(
            "SELECT * FROM decisions
             WHERE learn AND (profile = ?1 OR profile IS NULL) ORDER BY id",
            [profile],
        )
    }

    /// Stops learning from the decisions [`learning_decisions`](Self::learning_decisions)
    /// returns; the history itself stays. Returns how many there were.
    pub fn forget_learning(&self, profile: Profile) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE decisions SET learn = 0 WHERE learn AND (profile = ?1 OR profile IS NULL)",
            [profile],
        )?)
    }

    fn query_decisions(&self, sql: &str, params: impl rusqlite::Params) -> Result<Vec<Decision>> {
        let mut stmt = self.conn.prepare(sql)?;
        let decisions = stmt
            .query_map(params, |row| Decision::try_from(row))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(decisions)
    }
}

fn short_in(conn: &Connection, id: i64) -> Result<Short> {
    conn.query_row("SELECT * FROM shorts WHERE id = ?1", [id], |row| {
        Short::try_from(row)
    })
    .optional()?
    .ok_or(Error::NoSuchShort(id))
}

/// The text and what Claude wrote after an edit to `wanted`; `None` wants Claude's back.
fn edited(
    current: &Option<String>,
    original: &Option<String>,
    wanted: Option<&str>,
) -> (Option<String>, Option<String>) {
    let claude = original.clone().or_else(|| current.clone());
    match wanted {
        None => (claude, None),
        Some(text) if claude.as_deref() == Some(text) => (claude, None),
        Some(text) => (Some(text.to_string()), claude),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Source;
    use crate::store::{NewShort, StreamInfo};

    fn new_short(start: f64, length: f64, score: f64, title: &str) -> NewShort {
        NewShort {
            ranges: vec![(start, start + length)],
            score,
            title: title.into(),
            description: "Claude's description".into(),
            why: String::new(),
            chat_message: None,
            model: "claude-opus-5-5".into(),
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: None,
        }
    }

    /// A stream with four shorts: 60 s/8, 120 s/9, 30 s/7, 90 s/6.
    fn setup() -> (Store, i64, Vec<i64>) {
        let store = Store::open_in_memory().unwrap();
        let id = store
            .add_stream(&Source::Twitch { vod_id: "1".into() })
            .unwrap()
            .stream
            .id;
        store
            .set_stream_info(
                id,
                &StreamInfo {
                    title: None,
                    channel: Some("examplechannel".into()),
                    duration_s: None,
                },
            )
            .unwrap();
        store.set_stream_profile(id, Profile::Software).unwrap();
        store
            .sync_shorts(
                id,
                &[
                    new_short(100.0, 60.0, 8.0, "one"),
                    new_short(300.0, 120.0, 9.0, "two"),
                    new_short(600.0, 30.0, 7.0, "three"),
                    new_short(900.0, 90.0, 6.0, "four"),
                ],
            )
            .unwrap();
        let ids = store.shorts(id).unwrap().iter().map(|s| s.id).collect();
        (store, id, ids)
    }

    fn actions(store: &Store, short: i64) -> Vec<Action> {
        store
            .decisions(short)
            .unwrap()
            .iter()
            .map(|d| d.action)
            .collect()
    }

    #[test]
    fn approve_reject_and_reset_leave_history() {
        let (store, _, ids) = setup();
        let approved = store.approve(ids[0]).unwrap();
        assert_eq!(approved.status, ShortStatus::Approved);
        assert!(approved.decided_at.is_some());
        assert_eq!(store.approve(ids[0]).unwrap(), approved, "no change");

        let rejected = store
            .reject(ids[0], RejectReason::TooLong, Some("  drags on  "))
            .unwrap();
        assert_eq!(rejected.status, ShortStatus::Rejected);
        assert_eq!(rejected.reject_reason, Some(RejectReason::TooLong));
        assert_eq!(rejected.reject_note.as_deref(), Some("drags on"));

        let pending = store.reset_decision(ids[0]).unwrap();
        assert_eq!(
            (pending.status, pending.reject_reason, pending.reject_note),
            (ShortStatus::Pending, None, None)
        );
        assert_eq!(
            actions(&store, ids[0]),
            [Action::Approve, Action::Reject, Action::Reset]
        );

        let history = store.decisions(ids[0]).unwrap();
        let reject = &history[1];
        assert_eq!(reject.reason, Some(RejectReason::TooLong));
        assert_eq!(reject.text.as_deref(), Some("drags on"));
        assert_eq!(reject.profile, Some(Profile::Software));
        assert_eq!(reject.channel.as_deref(), Some("examplechannel"));
        assert_eq!(reject.duration_s, 60.0);
        assert_eq!(reject.score, Some(8.0));
        assert_eq!(reject.title.as_deref(), Some("one"));
        assert!(reject.learn);

        store
            .reject(ids[1], RejectReason::Other, Some("   "))
            .unwrap();
        assert_eq!(store.short(ids[1]).unwrap().reject_note, None);
        assert!(matches!(store.approve(9999), Err(Error::NoSuchShort(9999))));
    }

    #[test]
    fn titles_keep_what_claude_wrote() {
        let (store, _, ids) = setup();
        let short = store.set_title(ids[0], Some(" A better title ")).unwrap();
        assert_eq!(short.title.as_deref(), Some("A better title"));
        assert_eq!(short.original_title.as_deref(), Some("one"));
        assert!(short.is_edited());

        let again = store.set_title(ids[0], Some("Even better")).unwrap();
        assert_eq!(
            again.original_title.as_deref(),
            Some("one"),
            "still Claude's"
        );

        let back = store.set_title(ids[0], Some("one")).unwrap();
        assert_eq!(
            (back.title.as_deref(), back.original_title.as_deref()),
            (Some("one"), None)
        );
        assert!(!back.is_edited());
        assert_eq!(
            store.set_title(ids[0], None).unwrap(),
            back,
            "nothing to restore"
        );

        assert!(matches!(
            store.set_title(ids[0], Some("  ")),
            Err(Error::EmptyTitle)
        ));

        let described = store.set_description(ids[1], Some("")).unwrap();
        assert_eq!(described.description.as_deref(), Some(""));
        assert_eq!(
            described.original_description.as_deref(),
            Some("Claude's description")
        );
        let restored = store.set_description(ids[1], None).unwrap();
        assert_eq!(
            restored.description.as_deref(),
            Some("Claude's description")
        );
        assert_eq!(restored.original_description, None);

        assert_eq!(
            actions(&store, ids[0]),
            [Action::Title, Action::Title, Action::Title]
        );
        let history = store.decisions(ids[0]).unwrap();
        assert_eq!(history[0].text.as_deref(), Some("A better title"));
        assert_eq!(history[0].title.as_deref(), Some("one"), "the title before");
    }

    #[test]
    fn a_rerun_keeps_titles_the_user_changed() {
        let (store, id, ids) = setup();
        store.set_title(ids[0], Some("Mine")).unwrap();
        let sync = store
            .sync_shorts(id, &[new_short(100.0, 60.0, 8.0, "Claude again")])
            .unwrap();
        assert_eq!(sync.removed, [2, 3, 4], "untouched pending shorts go");
        assert_eq!(sync.decided, 1);
        let kept = store.short(ids[0]).unwrap();
        assert_eq!(kept.title.as_deref(), Some("Mine"));
        assert_eq!(kept.original_title.as_deref(), Some("one"));
    }

    #[test]
    fn sharing_on_each_platform() {
        let (store, id, ids) = setup();
        let shared = store
            .mark_shared(
                ids[0],
                SharePlatform::YouTube,
                Some(" https://example.com/s/1 "),
            )
            .unwrap();
        assert!(shared.shared);
        assert!(shared.is_shared_on(SharePlatform::YouTube));
        assert_eq!(
            shared.shares[0].url.as_deref(),
            Some("https://example.com/s/1")
        );
        assert!(shared.shares[0].at.is_some());
        let same = store
            .mark_shared(
                ids[0],
                SharePlatform::YouTube,
                Some("https://example.com/s/1"),
            )
            .unwrap();
        assert_eq!(same, shared);

        let both = store
            .mark_shared(ids[0], SharePlatform::TikTok, None)
            .unwrap();
        let platforms = |s: &Short| s.shares.iter().map(|x| x.platform).collect::<Vec<_>>();
        assert_eq!(
            platforms(&both),
            [SharePlatform::YouTube, SharePlatform::TikTok]
        );
        assert_eq!(store.short_counts(id).unwrap().shared, 1);

        let youtube_off = store
            .unmark_shared(ids[0], Some(SharePlatform::YouTube))
            .unwrap();
        assert_eq!(platforms(&youtube_off), [SharePlatform::TikTok]);
        assert!(youtube_off.shared);
        assert_eq!(
            store
                .unmark_shared(ids[0], Some(SharePlatform::Instagram))
                .unwrap(),
            youtube_off,
            "not shared there, no change"
        );

        store
            .mark_shared(ids[0], SharePlatform::Instagram, None)
            .unwrap();
        let unshared = store.unmark_shared(ids[0], None).unwrap();
        assert!(!unshared.shared && unshared.shares.is_empty());
        assert_eq!(store.short_counts(id).unwrap().shared, 0);

        let history: Vec<(Action, Option<SharePlatform>)> = store
            .decisions(ids[0])
            .unwrap()
            .iter()
            .map(|d| (d.action, d.platform))
            .collect();
        assert_eq!(
            history,
            [
                (Action::Share, Some(SharePlatform::YouTube)),
                (Action::Share, Some(SharePlatform::TikTok)),
                (Action::Unshare, Some(SharePlatform::YouTube)),
                (Action::Share, Some(SharePlatform::Instagram)),
                (Action::Unshare, None),
            ]
        );
    }

    #[test]
    fn approved_across_streams_newest_first() {
        let (store, first, ids) = setup();
        let second = store
            .add_stream(&Source::Twitch { vod_id: "2".into() })
            .unwrap()
            .stream
            .id;
        store
            .sync_shorts(second, &[new_short(50.0, 40.0, 8.0, "other")])
            .unwrap();
        let other = store.shorts(second).unwrap()[0].id;
        store.approve(ids[2]).unwrap();
        store.approve(other).unwrap();
        store.approve(ids[0]).unwrap();
        store
            .conn
            .execute(
                "UPDATE shorts SET decided_at = '2026-12-01T10:00:00Z' WHERE id = ?1",
                [ids[2]],
            )
            .unwrap();
        let approved: Vec<(i64, i64)> = store
            .approved_shorts()
            .unwrap()
            .iter()
            .map(|s| (s.stream_id, s.id))
            .collect();
        assert_eq!(
            approved,
            [(second, other), (first, ids[0]), (first, ids[2])]
        );
    }

    #[test]
    fn remembers_where_it_was_exported() {
        let (store, _, ids) = setup();
        assert_eq!(store.short(ids[0]).unwrap().exported_to, None);
        let short = store
            .set_exported(ids[0], std::path::Path::new("/out/a - b.mp4"))
            .unwrap();
        assert_eq!(
            short.exported_to.as_deref(),
            Some(std::path::Path::new("/out/a - b.mp4"))
        );
        assert!(short.exported_at.is_some());
        assert!(
            store.decisions(ids[0]).unwrap().is_empty(),
            "not a decision"
        );
    }

    #[test]
    fn queries_for_the_screens() {
        let (store, id, ids) = setup();
        store.approve(ids[1]).unwrap();
        store.reject(ids[2], RejectReason::Boring, None).unwrap();
        store
            .mark_shared(ids[1], SharePlatform::TikTok, None)
            .unwrap();

        assert_eq!(
            store.short_counts(id).unwrap(),
            ShortCounts {
                pending: 2,
                approved: 1,
                rejected: 1,
                shared: 1
            }
        );
        assert_eq!(store.short_counts(id).unwrap().total(), 4);
        assert_eq!(store.short_counts(404).unwrap(), ShortCounts::default());

        let titles = |query: ShortQuery| -> Vec<String> {
            store
                .find_shorts(id, &query)
                .unwrap()
                .into_iter()
                .map(|s| s.title.unwrap())
                .collect()
        };
        assert_eq!(
            titles(ShortQuery::default()),
            ["one", "two", "three", "four"]
        );
        assert_eq!(
            titles(ShortQuery {
                order: ShortOrder::Score,
                ..ShortQuery::default()
            }),
            ["two", "one", "three", "four"]
        );
        assert_eq!(
            titles(ShortQuery {
                order: ShortOrder::Length,
                ..ShortQuery::default()
            }),
            ["three", "one", "four", "two"]
        );
        assert_eq!(
            titles(ShortQuery {
                status: Some(ShortStatus::Pending),
                ..ShortQuery::default()
            }),
            ["one", "four"]
        );
        assert_eq!(
            titles(ShortQuery {
                shared: Some(true),
                ..ShortQuery::default()
            }),
            ["two"]
        );
        assert_eq!(
            titles(ShortQuery {
                min_score: Some(8.0),
                ..ShortQuery::default()
            }),
            ["one", "two"]
        );

        let next = |after, order| {
            store
                .next_pending(id, after, order)
                .unwrap()
                .map(|s| s.title.unwrap())
        };
        assert_eq!(next(None, ShortOrder::Position).as_deref(), Some("one"));
        assert_eq!(
            next(Some(ids[0]), ShortOrder::Position).as_deref(),
            Some("four")
        );
        assert_eq!(
            next(Some(ids[3]), ShortOrder::Position).as_deref(),
            Some("one"),
            "goes round"
        );
        assert_eq!(
            next(Some(ids[1]), ShortOrder::Score).as_deref(),
            Some("one")
        );
        store.approve(ids[0]).unwrap();
        assert_eq!(
            next(Some(ids[3]), ShortOrder::Position),
            None,
            "only itself left"
        );
        store.approve(ids[3]).unwrap();
        assert_eq!(next(None, ShortOrder::Position), None);

        assert_eq!(store.short_at(id, 2).unwrap().id, ids[1]);
        assert!(matches!(
            store.short_at(id, 9),
            Err(Error::ShortNotFound { position: 9, .. })
        ));
    }

    #[test]
    fn learning_history_and_forgetting() {
        let (store, _, ids) = setup();
        store.approve(ids[0]).unwrap();
        store.reject(ids[1], RejectReason::TooLong, None).unwrap();
        store.set_title(ids[2], Some("x")).unwrap();
        let other = store
            .add_stream(&Source::Twitch { vod_id: "2".into() })
            .unwrap()
            .stream
            .id;
        store.set_stream_profile(other, Profile::Gaming).unwrap();
        store
            .sync_shorts(other, &[new_short(10.0, 40.0, 8.0, "game")])
            .unwrap();
        let game = store.shorts(other).unwrap()[0].id;
        store.reject(game, RejectReason::Boring, None).unwrap();

        assert_eq!(
            store.learning_decisions(Profile::Software).unwrap().len(),
            3
        );
        assert_eq!(store.learning_decisions(Profile::Gaming).unwrap().len(), 1);
        assert_eq!(store.forget_learning(Profile::Software).unwrap(), 3);
        assert!(
            store
                .learning_decisions(Profile::Software)
                .unwrap()
                .is_empty()
        );
        assert_eq!(store.learning_decisions(Profile::Gaming).unwrap().len(), 1);
        assert_eq!(store.decisions(ids[0]).unwrap().len(), 1, "history stays");
        assert!(!store.decisions(ids[0]).unwrap()[0].learn);

        store.remove_stream(other).unwrap();
        assert_eq!(
            store.learning_decisions(Profile::Gaming).unwrap().len(),
            1,
            "outlives its stream"
        );
    }
}
