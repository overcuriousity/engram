//! Which reminder belongs to which Nextcloud to-do, and what a person removed since the last
//! pass. Without a link none of this changes a thing.

use crate::core::moments::{Intent, allow_intent, intent_refused, refuse_intent};
use crate::error::{Error, Result};
use crate::store::Store;
use crate::store::moments::{Moment, Source};
use crate::todo_sync::{Series, Side};

/// `dropped` of a reminder whose note is gone too: removed, and nothing to bring back.
const GONE: &str = "{}";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Its UID is fixed and the entry not yet known to be written.
    New,
    Linked,
    /// The to-do sits in a list that is not ticked; both copies stay.
    Aside,
    /// It has no to-do any more, and what is left in engram can come back: then it goes out again
    /// under another UID.
    Removed,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::New => "new",
            State::Linked => "linked",
            State::Aside => "aside",
            State::Removed => "removed",
        }
    }
    pub fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "new" => State::New,
            "linked" => State::Linked,
            "aside" => State::Aside,
            "removed" => State::Removed,
            other => return Err(Error::Store(format!("todo_links: unknown state {other}"))),
        })
    }
}

/// The columns of `todo_links`; see the schema's comments.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub uid: String,
    pub account: String,
    pub moment_id: String,
    pub artifact_id: String,
    pub list: String,
    pub href: String,
    pub etag: Option<String>,
    pub state: State,
    pub made_there: bool,
    pub base: Side,
    pub note_text: Option<String>,
    /// Edits by a person since `base`; see `settle_todo_link`.
    pub edited: i64,
    pub dropped: Option<String>,
    /// What Nextcloud would not take, so that it is not asked again for the same.
    pub refused: Option<Side>,
    /// A person's word that the reminder stays, should its to-do turn out to be gone. Set by
    /// `keep_todo_link`, and over once the to-do is found or written again.
    pub keep: bool,
    /// Where the to-do itself repeats. `moment_id` is then the row of its open date; see
    /// `follow_open_rows`. `None` for what only engram repeats: there each date has its own link.
    pub series: Option<Series>,
}

impl Link {
    /// The reminder a person removed, where it can still be brought back.
    pub fn removed_moment(&self) -> Option<Moment> {
        let kept = self.dropped.as_deref().filter(|d| *d != GONE)?;
        serde_json::from_str::<Kept>(kept).ok().map(|k| k.moment)
    }
}

struct LinkRow {
    uid: String,
    account: String,
    moment_id: String,
    artifact_id: String,
    list: String,
    href: String,
    etag: Option<String>,
    state: String,
    made_there: i64,
    base: String,
    note_text: Option<String>,
    edited: i64,
    dropped: Option<String>,
    refused: Option<String>,
    keep: i64,
    series: Option<String>,
}

macro_rules! link_rows {
    ($($rest:tt)+) => {
        sqlx::query_as!(
            LinkRow,
            "SELECT uid, account, moment_id, artifact_id, list, href, etag, state, made_there,
                    base, note_text, edited, dropped, refused, keep, series
               FROM todo_links "
                + $($rest)+
        )
    };
}

/// Without the parser's message, which can quote the title.
fn side_of(json: &str) -> Result<Side> {
    serde_json::from_str(json).map_err(|_| Error::Store("todo_links: unreadable side".into()))
}

fn json_of(side: &Side) -> Result<String> {
    serde_json::to_string(side).map_err(|_| Error::Internal("todo_links: side not written".into()))
}

/// As `side_of`: the kept lines are the entry's own.
fn series_of(json: &str) -> Result<Series> {
    serde_json::from_str(json).map_err(|_| Error::Store("todo_links: unreadable series".into()))
}

fn json_of_series(series: Option<&Series>) -> Result<Option<String>> {
    series
        .map(serde_json::to_string)
        .transpose()
        .map_err(|_| Error::Internal("todo_links: series not written".into()))
}

fn link_of(r: LinkRow) -> Result<Link> {
    Ok(Link {
        uid: r.uid,
        account: r.account,
        moment_id: r.moment_id,
        artifact_id: r.artifact_id,
        list: r.list,
        href: r.href,
        etag: r.etag,
        state: State::parse(&r.state)?,
        made_there: r.made_there != 0,
        base: side_of(&r.base)?,
        note_text: r.note_text,
        edited: r.edited,
        dropped: r.dropped,
        refused: r.refused.as_deref().map(side_of).transpose()?,
        keep: r.keep != 0,
        series: r.series.as_deref().map(series_of).transpose()?,
    })
}

/// Why an entry in a ticked list has no link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    Done,
    Repeats,
    Unreadable,
    /// Its UID is already linked from another list.
    Twice,
}

impl Why {
    pub fn as_str(self) -> &'static str {
        match self {
            Why::Done => "done",
            Why::Repeats => "repeats",
            Why::Unreadable => "unreadable",
            Why::Twice => "twice",
        }
    }
    pub fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "done" => Why::Done,
            "repeats" => Why::Repeats,
            "unreadable" => Why::Unreadable,
            "twice" => Why::Twice,
            other => return Err(Error::Store(format!("todo_seen: unknown reason {other}"))),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Seen {
    pub href: String,
    pub list: String,
    pub etag: String,
    pub why: Why,
    pub title: Option<String>,
}

/// How the sync stands. The default is a base that never synced: nothing starts by itself.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub phase: String,
    pub last_ok: Option<i64>,
    pub failures: i64,
    pub next_try: i64,
    pub problem: Option<String>,
    /// `Account::key` of the account this speaks of.
    pub account: Option<String>,
    /// JSON, as `todo_sync::run` writes it; so is `shown`.
    pub lists: Option<String>,
    pub shown: Option<String>,
    pub held_back: bool,
    /// Entries the last pass left out because Nextcloud failed on them.
    pub skipped: i64,
    /// A person agreed to repeating to-dos coming in.
    pub series_ok: bool,
    /// They were asked and have not agreed yet. Kept in the same column.
    pub series_asked: bool,
}

impl Default for Run {
    fn default() -> Self {
        Run {
            phase: "preview".into(),
            last_ok: None,
            failures: 0,
            next_try: 0,
            problem: None,
            account: None,
            lists: None,
            shown: None,
            held_back: false,
            skipped: 0,
            series_ok: false,
            series_asked: false,
        }
    }
}

/// What `dropped` holds.
#[derive(serde::Serialize, serde::Deserialize)]
struct Kept {
    #[serde(flatten)]
    moment: Moment,
    /// The same press removed a row without a link, which only another read brings back.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    reread: bool,
}

/// What `undo_removal` put back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restored {
    Nothing,
    All,
    /// The linked ones; the press also took one the model had read, which was not kept.
    NotTheRead,
}

/// Removes `rows` (id, linked) of one note. What an earlier press removed there can no longer be
/// undone: the undo is the last press's.
async fn remove_on(
    conn: &mut sqlx::SqliteConnection,
    artifact_id: &str,
    rows: &[(String, bool)],
    reread: bool,
) -> Result<()> {
    sqlx::query!(
        "UPDATE todo_links SET dropped = ? WHERE artifact_id = ? AND dropped IS NOT NULL",
        GONE,
        artifact_id
    )
    .execute(&mut *conn)
    .await?;
    for (id, linked) in rows {
        if *linked && let Some(moment) = super::moments::moment_on(&mut *conn, id).await? {
            let kept = serde_json::to_string(&Kept { moment, reread })
                .map_err(|_| Error::Internal("todo_links: moment not written".into()))?;
            sqlx::query!(
                "UPDATE todo_links SET dropped = ?, artifact_id = ? WHERE moment_id = ?",
                kept,
                artifact_id,
                id
            )
            .execute(&mut *conn)
            .await?;
        }
        sqlx::query!("DELETE FROM moments WHERE id = ?", id)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// The kept reminder on its note again, for every account that has a link to it. Whether the press
/// that removed it also took one that was not kept.
async fn put_back(
    conn: &mut sqlx::SqliteConnection,
    dropped: &str,
    artifact_id: &str,
) -> Result<bool> {
    // As with `base`: the message could quote the label.
    let Kept { mut moment, reread } = serde_json::from_str(dropped)
        .map_err(|_| Error::Store("todo_links: unreadable moment".into()))?;
    moment.artifact_id = artifact_id.into();
    super::moments::put_back_on(&mut *conn, &moment).await?;
    sqlx::query!(
        "UPDATE todo_links SET dropped = NULL WHERE moment_id = ?",
        &moment.id
    )
    .execute(&mut *conn)
    .await?;
    Ok(reread)
}

async fn withdraw_refusal(conn: &mut sqlx::SqliteConnection, corpus_id: &str) -> Result<()> {
    let meta: String = sqlx::query_scalar!("SELECT metadata FROM corpora WHERE id = ?", corpus_id)
        .fetch_one(&mut *conn)
        .await?;
    if let Ok(mut meta) = serde_json::from_str::<serde_json::Value>(&meta)
        && intent_refused(&meta, Intent::Remind)
    {
        allow_intent(&mut meta, Intent::Remind);
        sqlx::query!(
            "UPDATE corpora SET metadata = ?, updated_at = ? WHERE id = ?",
            meta.to_string(),
            super::now(),
            corpus_id
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// A date ticked in engram opens the next row at once, and what a person does before the next pass is
/// about that one: so links follow before anything marks them or changes their rows, in the same
/// transaction. Never to an earlier date, which is one reopened; after the last one they stay.
async fn follow_open_rows(conn: &mut sqlx::SqliteConnection) -> Result<()> {
    // `MIN` picks the row that `open` is read from.
    let behind = sqlx::query!(
        r#"WITH dates AS (
             SELECT id, series_id, done_at, COALESCE(slot, at) AS slot FROM moments
             UNION ALL
             SELECT id, series_id, done_at, COALESCE(slot, at) AS slot FROM held_moments)
           SELECT l.account, l.uid, o.id AS "open!: String", MIN(o.slot) AS "slot?: i64"
             FROM todo_links l
             JOIN dates d ON d.id = l.moment_id
             JOIN dates o ON o.series_id = d.series_id
            WHERE l.series IS NOT NULL AND l.dropped IS NULL
              AND d.done_at IS NOT NULL AND o.done_at IS NULL AND o.slot > d.slot
              AND NOT EXISTS (SELECT 1 FROM todo_links t
                               WHERE t.account = l.account AND t.moment_id = o.id)
            GROUP BY l.account, l.uid"#
    )
    .fetch_all(&mut *conn)
    .await?;
    for l in &behind {
        sqlx::query!(
            "UPDATE todo_links SET moment_id = ? WHERE account = ? AND uid = ?",
            &l.open,
            &l.account,
            &l.uid
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// After moments changed artifact, and before links are marked, in the same transaction.
pub(super) async fn follow_moments(conn: &mut sqlx::SqliteConnection) -> Result<()> {
    follow_open_rows(&mut *conn).await?;
    sqlx::query!(
        "UPDATE todo_links
            SET artifact_id = (SELECT m.artifact_id FROM moments m
                                WHERE m.id = todo_links.moment_id)
          WHERE EXISTS (SELECT 1 FROM moments m
                         WHERE m.id = todo_links.moment_id
                           AND m.artifact_id <> todo_links.artifact_id)"
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Before engram itself deletes `from`: what is linked goes on to `to`, as only a person's
/// removal may end it. An earlier removal's undo goes along.
pub(super) async fn move_linked_on(
    conn: &mut sqlx::SqliteConnection,
    from: &str,
    to: &str,
) -> Result<()> {
    follow_moments(conn).await?;
    sqlx::query!(
        "UPDATE moments SET artifact_id = ?
          WHERE artifact_id = ?
            AND EXISTS (SELECT 1 FROM todo_links l WHERE l.moment_id = moments.id)",
        to,
        from
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE todo_links SET artifact_id = ? WHERE artifact_id = ?",
        to,
        from
    )
    .execute(&mut *conn)
    .await?;
    follow_moments(conn).await
}

/// After a reopening deleted the row its completion had armed. The to-do of that one date goes for
/// good; the link of one that repeats goes back to the reopened row, never marked, which would end
/// the whole to-do. Its `series` stays and tells the pass that the date was put back.
pub(super) async fn take_back_armed(
    conn: &mut sqlx::SqliteConnection,
    gone: &str,
    reopened: &str,
) -> Result<()> {
    sqlx::query!(
        "UPDATE todo_links SET moment_id = ?1
          WHERE moment_id = ?2 AND series IS NOT NULL",
        reopened,
        gone
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE todo_links SET dropped = ? WHERE moment_id = ? AND series IS NULL",
        GONE,
        gone
    )
    .execute(&mut *conn)
    .await?;
    follow_moments(conn).await
}

/// Before a note is deleted: its reminders, and those removed earlier, whose undo needs it.
pub(super) async fn mark_artifact_gone(
    conn: &mut sqlx::SqliteConnection,
    artifact_id: &str,
) -> Result<()> {
    follow_moments(conn).await?;
    sqlx::query!(
        "UPDATE todo_links SET dropped = ?1
          WHERE moment_id IN (SELECT id FROM moments WHERE artifact_id = ?2)
             OR (dropped IS NOT NULL AND artifact_id = ?2)",
        GONE,
        artifact_id
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Before a source is read again: the reminders that went to Trash with their note would come back
/// on a live one. Finished ones do not count.
pub(super) async fn mark_trashed_gone(
    conn: &mut sqlx::SqliteConnection,
    corpus_id: &str,
) -> Result<()> {
    follow_moments(conn).await?;
    sqlx::query!(
        "UPDATE todo_links SET dropped = ?
          WHERE moment_id IN (SELECT m.id FROM moments m JOIN artifacts a ON a.id = m.artifact_id
                               WHERE a.corpus_id = ? AND a.provenance != 'note'
                                 AND a.status = 'trashed' AND m.done_at IS NULL)",
        GONE,
        corpus_id
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Before a source is deleted: every reminder on it, those put aside for a rerun included, and
/// those removed earlier.
pub(super) async fn mark_corpus_gone(
    conn: &mut sqlx::SqliteConnection,
    corpus_id: &str,
) -> Result<()> {
    follow_moments(conn).await?;
    sqlx::query!(
        "UPDATE todo_links SET dropped = ?1
          WHERE moment_id IN (SELECT m.id FROM moments m JOIN artifacts a ON a.id = m.artifact_id
                               WHERE a.corpus_id = ?2)
             OR moment_id IN (SELECT id FROM held_moments WHERE corpus_id = ?2)
             OR (dropped IS NOT NULL
                 AND artifact_id IN (SELECT id FROM artifacts WHERE corpus_id = ?2))",
        GONE,
        corpus_id
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// An upsert, within a transaction, that keeps what a person did after the pass read the link:
/// `dropped` stands while the moment is the same, and of `edited` only `settled` goes. The link of a
/// series is given another moment only where that one is open, as it may have moved on since.
pub(super) async fn save_on(
    conn: &mut sqlx::SqliteConnection,
    l: &Link,
    settled: i64,
) -> Result<()> {
    let base = json_of(&l.base)?;
    let refused = l.refused.as_ref().map(json_of).transpose()?;
    let series = json_of_series(l.series.as_ref())?;
    let moved_on = sqlx::query!(
        "SELECT moment_id, artifact_id FROM todo_links
          WHERE account = ?1 AND uid = ?2 AND series IS NOT NULL AND moment_id <> ?3
            AND NOT EXISTS (SELECT 1 FROM moments WHERE id = ?3 AND done_at IS NULL)
            AND NOT EXISTS (SELECT 1 FROM held_moments WHERE id = ?3 AND done_at IS NULL)",
        &l.account,
        &l.uid,
        &l.moment_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    let (moment_id, artifact_id) = moved_on
        .as_ref()
        .map_or((&l.moment_id, &l.artifact_id), |now| {
            (&now.moment_id, &now.artifact_id)
        });
    sqlx::query!(
        "INSERT INTO todo_links (uid, account, moment_id, artifact_id, list, href, etag, state,
                                 made_there, base, note_text, edited, dropped, refused, keep,
                                 series)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (account, uid) DO UPDATE SET
           dropped = CASE WHEN moment_id = excluded.moment_id
                          THEN COALESCE(dropped, excluded.dropped)
                          ELSE excluded.dropped END,
           moment_id = excluded.moment_id, artifact_id = excluded.artifact_id,
           list = excluded.list, href = excluded.href, etag = excluded.etag,
           state = excluded.state, made_there = excluded.made_there, base = excluded.base,
           note_text = excluded.note_text, edited = MAX(edited - ?, 0),
           refused = excluded.refused, keep = excluded.keep,
           series = excluded.series",
        &l.uid,
        &l.account,
        moment_id,
        artifact_id,
        &l.list,
        &l.href,
        &l.etag,
        l.state.as_str(),
        l.made_there,
        base,
        &l.note_text,
        l.edited,
        &l.dropped,
        refused,
        l.keep,
        series,
        settled
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

impl Store {
    pub async fn todo_links(&self, account: &str) -> Result<Vec<Link>> {
        link_rows!("WHERE account = ? ORDER BY uid", account)
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(link_of)
            .collect()
    }

    pub async fn todo_link(&self, account: &str, uid: &str) -> Result<Option<Link>> {
        link_rows!("WHERE account = ? AND uid = ?", account, uid)
            .fetch_optional(&self.pool)
            .await?
            .map(link_of)
            .transpose()
    }

    /// See `save_on`. A person's edit stays marked.
    pub async fn save_todo_link(&self, l: &Link) -> Result<()> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        save_on(&mut tx, l, 0).await?;
        tx.commit().await?;
        Ok(())
    }

    /// `save_todo_link` once `base` holds what a person had edited when the link was read. An edit
    /// made since stays marked.
    pub async fn settle_todo_link(&self, l: &Link) -> Result<()> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        save_on(&mut tx, l, l.edited).await?;
        tx.commit().await?;
        Ok(())
    }

    /// `Link::keep` alone.
    pub async fn keep_todo_link(&self, account: &str, uid: &str, keep: bool) -> Result<()> {
        sqlx::query!(
            "UPDATE todo_links SET keep = ? WHERE account = ? AND uid = ?",
            keep,
            account,
            uid
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// `settle_todo_link` under a UID of its own, in place of the link that had `old`.
    pub async fn renew_todo_link(&self, old: &str, l: &Link) -> Result<()> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query!(
            "UPDATE todo_links SET uid = ? WHERE account = ? AND uid = ?",
            &l.uid,
            &l.account,
            old
        )
        .execute(&mut *tx)
        .await?;
        save_on(&mut tx, l, l.edited).await?;
        tx.commit().await?;
        Ok(())
    }

    /// See `follow_open_rows`.
    pub async fn follow_open_dates(&self) -> Result<()> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        follow_moments(&mut tx).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn delete_todo_link(&self, account: &str, uid: &str) -> Result<()> {
        sqlx::query!(
            "DELETE FROM todo_links WHERE account = ? AND uid = ?",
            account,
            uid
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn replace_todo_seen(&self, account: &str, seen: &[Seen]) -> Result<()> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query!("DELETE FROM todo_seen WHERE account = ?", account)
            .execute(&mut *tx)
            .await?;
        for s in seen {
            sqlx::query!(
                "INSERT INTO todo_seen (account, href, list, etag, why, title)
                 VALUES (?, ?, ?, ?, ?, ?)",
                account,
                &s.href,
                &s.list,
                &s.etag,
                s.why.as_str(),
                &s.title
            )
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn todo_seen(&self, account: &str) -> Result<Vec<Seen>> {
        sqlx::query!(
            "SELECT href, list, etag, why, title FROM todo_seen WHERE account = ? ORDER BY href",
            account
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|r| {
            Ok(Seen {
                href: r.href,
                list: r.list,
                etag: r.etag,
                why: Why::parse(&r.why)?,
                title: r.title,
            })
        })
        .collect()
    }

    pub async fn todo_run(&self) -> Result<Run> {
        Ok(sqlx::query!(
            "SELECT phase, last_ok, failures, next_try, problem, account, lists, shown,
                    held_back, skipped, series_ok
               FROM todo_sync WHERE id = 1"
        )
        .fetch_optional(&self.pool)
        .await?
        .map(|r| Run {
            phase: r.phase,
            last_ok: r.last_ok,
            failures: r.failures,
            next_try: r.next_try,
            problem: r.problem,
            account: r.account,
            lists: r.lists,
            shown: r.shown,
            held_back: r.held_back != 0,
            skipped: r.skipped,
            series_ok: r.series_ok == 1,
            series_asked: r.series_ok == 2,
        })
        .unwrap_or_default())
    }

    pub async fn save_todo_run(&self, r: &Run) -> Result<()> {
        let series_ok = match (r.series_ok, r.series_asked) {
            (true, _) => 1,
            (false, true) => 2,
            (false, false) => 0,
        };
        sqlx::query!(
            "INSERT OR REPLACE INTO todo_sync (id, phase, last_ok, failures, next_try, problem,
                                               account, lists, shown, held_back,
                                               skipped, series_ok)
             VALUES (1, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &r.phase,
            r.last_ok,
            r.failures,
            r.next_try,
            &r.problem,
            &r.account,
            &r.lists,
            &r.shown,
            r.held_back,
            r.skipped,
            series_ok
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// After a person stored the account: what was wrong with it, or shown for it, no longer
    /// counts. One statement, so that it need not wait for a pass.
    pub async fn renew_todo_run(&self) -> Result<()> {
        sqlx::query!(
            "UPDATE todo_sync
                SET phase = CASE phase WHEN 'stopped' THEN 'running' ELSE phase END,
                    failures = 0, next_try = 0, problem = NULL, shown = NULL"
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Also true of the open row that a link has yet to follow to; see `follow_open_rows`.
    pub async fn is_linked(&self, moment_id: &str) -> Result<bool> {
        let n: i64 = sqlx::query_scalar!(
            "SELECT COUNT(*) FROM todo_links l
              WHERE l.moment_id = ?1
                 OR (l.series IS NOT NULL AND l.dropped IS NULL
                     AND EXISTS (SELECT 1 FROM moments o JOIN moments d ON d.series_id = o.series_id
                                  WHERE o.id = ?1 AND o.done_at IS NULL
                                    AND d.id = l.moment_id AND d.done_at IS NOT NULL
                                    AND COALESCE(o.slot, o.at) > COALESCE(d.slot, d.at)))",
            moment_id
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(n > 0)
    }

    /// A person's removal, and only that: the sync deletes the to-do for it. False, and nothing
    /// done, where the moment has no link.
    pub async fn drop_linked(&self, moment_id: &str) -> Result<bool> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let Some(m) = super::moments::moment_on(&mut tx, moment_id).await? else {
            return Ok(false);
        };
        follow_moments(&mut tx).await?;
        let linked: i64 = sqlx::query_scalar!(
            "SELECT COUNT(*) FROM todo_links WHERE moment_id = ?",
            moment_id
        )
        .fetch_one(&mut *tx)
        .await?;
        if linked == 0 {
            return Ok(false);
        }
        remove_on(&mut tx, &m.artifact_id, &[(m.id, true)], false).await?;
        tx.commit().await?;
        Ok(true)
    }

    /// The to-do of an open reminder is gone from Nextcloud: the reminder goes, and its note is not
    /// read for one again. The link is marked like a removal, so a pass that stops here finds
    /// both sides ended.
    pub async fn end_linked_reminder(&self, l: &Link) -> Result<()> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let corpus: Option<Option<String>> = sqlx::query_scalar!(
            "SELECT a.corpus_id FROM moments m JOIN artifacts a ON a.id = m.artifact_id
              WHERE m.id = ? AND m.done_at IS NULL",
            &l.moment_id
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(corpus) = corpus else {
            return Ok(());
        };
        sqlx::query!("DELETE FROM moments WHERE id = ?", &l.moment_id)
            .execute(&mut *tx)
            .await?;
        // This link only: a to-do of another account is not this deletion's.
        sqlx::query!(
            "UPDATE todo_links SET dropped = ? WHERE account = ? AND uid = ?",
            GONE,
            &l.account,
            &l.uid
        )
        .execute(&mut *tx)
        .await?;
        if let Some(cid) = corpus {
            let meta: String =
                sqlx::query_scalar!("SELECT metadata FROM corpora WHERE id = ?", &cid)
                    .fetch_one(&mut *tx)
                    .await?;
            let mut meta = serde_json::from_str::<serde_json::Value>(&meta)
                .ok()
                .filter(serde_json::Value::is_object)
                .unwrap_or_else(|| serde_json::json!({}));
            refuse_intent(&mut meta, Intent::Remind);
            sqlx::query!(
                "UPDATE corpora SET metadata = ?, updated_at = ? WHERE id = ?",
                meta.to_string(),
                super::now(),
                &cid
            )
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// One press of a person's: the note's open reminders go, history or not, and the linked ones
    /// are remembered as the last removal. What a person set goes only on `set_too`, or where it is
    /// `pressed` and linked. Returns how many went.
    pub async fn remove_due(
        &self,
        artifact_id: &str,
        set_too: bool,
        pressed: Option<&str>,
    ) -> Result<u64> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        follow_moments(&mut tx).await?;
        let rows = sqlx::query!(
            r#"SELECT m.id AS "id!", m.source,
                      EXISTS (SELECT 1 FROM todo_links l WHERE l.moment_id = m.id)
                        AS "linked!: bool"
                 FROM moments m
                WHERE m.artifact_id = ? AND m.kind = 'due' AND m.done_at IS NULL"#,
            artifact_id
        )
        .fetch_all(&mut *tx)
        .await?;
        let set = Source::Set.as_str();
        let going: Vec<_> = rows
            .into_iter()
            .filter(|r| set_too || r.source != set || (r.linked && pressed == Some(r.id.as_str())))
            .collect();
        if going.is_empty() {
            return Ok(0);
        }
        let read = going.iter().any(|r| !r.linked && r.source != set);
        let ids: Vec<(String, bool)> = going.into_iter().map(|r| (r.id, r.linked)).collect();
        remove_on(&mut tx, artifact_id, &ids, read).await?;
        tx.commit().await?;
        Ok(ids.len() as u64)
    }

    /// `undo_removal`, where only the linked reminders matter.
    pub async fn restore_dropped(&self, artifact_id: &str) -> Result<bool> {
        Ok(self.undo_removal(artifact_id).await? != Restored::Nothing)
    }

    /// The undo of the last `remove_due` or `drop_linked` on a note: the same rows under the same
    /// ids, and the note's refusal to be a reminder withdrawn. `artifact_id` may be the note's id
    /// at the removal, which an open page still has. The caller re-arms Remind.
    pub async fn undo_removal(&self, artifact_id: &str) -> Result<Restored> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        // `DISTINCT`: two accounts may hold a link to the same moment.
        let kept = sqlx::query!(
            r#"SELECT DISTINCT l.dropped AS "dropped!", l.artifact_id, a.corpus_id
                 FROM todo_links l JOIN artifacts a ON a.id = l.artifact_id
                WHERE l.dropped IS NOT NULL AND l.dropped <> ?1
                  AND (json_extract(l.dropped, '$.artifact_id') = ?2
                       OR (l.artifact_id = ?2
                           AND NOT EXISTS (SELECT 1 FROM todo_links o
                                            WHERE o.dropped IS NOT NULL
                                              AND json_extract(o.dropped, '$.artifact_id') = ?2)))"#,
            GONE,
            artifact_id
        )
        .fetch_all(&mut *tx)
        .await?;
        let mut restored = Restored::Nothing;
        for row in &kept {
            let reread = put_back(&mut tx, &row.dropped, &row.artifact_id).await?;
            restored = match reread {
                true => Restored::NotTheRead,
                false => Restored::All,
            };
            if let Some(cid) = &row.corpus_id {
                withdraw_refusal(&mut tx, cid).await?;
            }
        }
        tx.commit().await?;
        Ok(restored)
    }

    /// One reminder of those a person removed, back on its note. The others stay removed, and with
    /// them the note's refusal to be read for one.
    pub async fn restore_removed(&self, moment_id: &str) -> Result<bool> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let Some(row) = sqlx::query!(
            r#"SELECT l.dropped AS "dropped!", l.artifact_id, a.corpus_id
                 FROM todo_links l JOIN artifacts a ON a.id = l.artifact_id
                WHERE l.moment_id = ?1 AND l.dropped IS NOT NULL AND l.dropped <> ?2
                LIMIT 1"#,
            moment_id,
            GONE
        )
        .fetch_optional(&mut *tx)
        .await?
        else {
            return Ok(false);
        };
        put_back(&mut tx, &row.dropped, &row.artifact_id).await?;
        let others: i64 = sqlx::query_scalar!(
            "SELECT COUNT(*) FROM todo_links
              WHERE artifact_id = ? AND dropped IS NOT NULL AND dropped <> ?",
            &row.artifact_id,
            GONE
        )
        .fetch_one(&mut *tx)
        .await?;
        if others == 0
            && let Some(cid) = &row.corpus_id
        {
            withdraw_refusal(&mut tx, cid).await?;
        }
        tx.commit().await?;
        Ok(true)
    }

    /// After a person's edit of the note, never a model's: only theirs is sent out. A new title
    /// also takes the place of the name its reminders were given in Nextcloud.
    pub async fn person_edited(&self, artifact_id: &str, title_too: bool) -> Result<()> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query!(
            "UPDATE todo_links SET edited = edited + 1
              WHERE moment_id IN (SELECT id FROM moments WHERE artifact_id = ?)",
            artifact_id
        )
        .execute(&mut *tx)
        .await?;
        if title_too {
            sqlx::query!(
                "UPDATE moments SET label = NULL WHERE artifact_id = ? AND label IS NOT NULL",
                artifact_id
            )
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Whether a linked reminder hangs on this artifact now.
    pub async fn carries_linked(&self, artifact_id: &str) -> Result<bool> {
        let n: i64 = sqlx::query_scalar!(
            "SELECT COUNT(*) FROM moments m JOIN todo_links l ON l.moment_id = m.id
              WHERE m.artifact_id = ?",
            artifact_id
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(n > 0)
    }

    /// Whether the note has a reminder that is not the link's: the finished dates of its own series
    /// are.
    pub async fn has_moments_beside(&self, l: &Link, artifact_id: &str) -> Result<bool> {
        let n: i64 = sqlx::query_scalar!(
            "SELECT COUNT(*) FROM moments m
              WHERE m.artifact_id = ?1 AND m.id <> ?2
                AND NOT (?3 AND m.series_id IS NOT NULL
                         AND m.series_id IS (SELECT o.series_id FROM moments o WHERE o.id = ?2))",
            artifact_id,
            &l.moment_id,
            l.series.is_some()
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(n > 0)
    }

    /// See `move_linked_on`.
    pub async fn move_linked(&self, from: &str, to: &str) -> Result<()> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        move_linked_on(&mut tx, from, to).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Where one source gives way to another that holds the same thing: its linked reminders go
    /// over, held until the other has an artifact to hang them on.
    pub async fn hand_linked_over(&self, from: &str, to: &str) -> Result<()> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        follow_moments(&mut tx).await?;
        let mut n = sqlx::query!(
            "UPDATE held_moments SET corpus_id = ?1, origin_corpus_id = ?1
              WHERE corpus_id = ?2
                AND EXISTS (SELECT 1 FROM todo_links l WHERE l.moment_id = held_moments.id)",
            to,
            from
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        n += sqlx::query!(
            "INSERT INTO held_moments (id, corpus_id, kind, at, until, tz, rule, source, span,
                                       done_at, snoozed_until, notified_at, moved_from, moved_at,
                                       series_id, origin_corpus_id, label, slot, created_at)
             SELECT m.id, ?1, m.kind, m.at, m.until, m.tz, m.rule, m.source, m.span,
                    m.done_at, m.snoozed_until, m.notified_at, m.moved_from, m.moved_at,
                    m.series_id, ?1, m.label, m.slot, m.created_at
               FROM moments m JOIN artifacts a ON a.id = m.artifact_id
              WHERE a.corpus_id = ?2
                AND EXISTS (SELECT 1 FROM todo_links l WHERE l.moment_id = m.id)",
            to,
            from
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if n == 0 {
            return Ok(());
        }
        sqlx::query!(
            "DELETE FROM moments WHERE id IN (SELECT id FROM held_moments WHERE corpus_id = ?)",
            to
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        self.return_held_moments(to).await?;
        self.rearm_remind().await
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::core::Core;
    use crate::core::ingest::Capture;
    use crate::core::moments::{Intent, intent_refused};
    use crate::core::test_support::test_core;
    use crate::jobs::test_support::drain;
    use crate::store::jobs::Stage;
    use crate::store::moments::{Kind, NewMoment};
    use crate::web::test_support::{
        app_with_cookie, app_with_token, body_of, form, json_of, put_form,
    };
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    pub(crate) const ACCOUNT: &str = "ada@https://cloud.example";
    const AT: i64 = 4_000_000_000;

    fn link(account: &str, uid: &str, m: &Moment) -> Link {
        Link {
            uid: uid.into(),
            account: account.into(),
            moment_id: m.id.clone(),
            artifact_id: m.artifact_id.clone(),
            list: "/cal/tasks/".into(),
            href: format!("/cal/tasks/{uid}.ics"),
            etag: Some("\"1\"".into()),
            state: State::Linked,
            made_there: false,
            base: Side {
                title: "Water the plants".into(),
                due: m.at,
                ..Side::default()
            },
            note_text: None,
            edited: 0,
            dropped: None,
            refused: None,
            keep: false,
            series: None,
        }
    }

    async fn note(core: &Core, text: &str) -> (String, String) {
        let out = core.ingest_capture(Capture::new(text, "ui")).await.unwrap();
        drain(core).await;
        let aid = live(core, &out.id).await;
        (out.id, aid)
    }

    async fn live(core: &Core, corpus_id: &str) -> String {
        core.store
            .artifacts_for_corpus(corpus_id)
            .await
            .unwrap()
            .into_iter()
            .find(|c| c.in_results())
            .expect("a live artifact")
            .id
    }

    async fn remind(core: &Core, aid: &str, source: Source, rule: Option<&str>) -> Moment {
        let id = core
            .store
            .insert_moment(&NewMoment {
                artifact_id: aid.into(),
                kind: Kind::Due,
                at: Some(AT),
                tz: "Europe/Berlin".into(),
                rule: rule.map(str::to_string),
                source,
                span: None,
                series_id: None,
            })
            .await
            .unwrap();
        core.store.moment(&id).await.unwrap().unwrap()
    }

    pub(crate) async fn linked(
        core: &Core,
        aid: &str,
        source: Source,
        rule: Option<&str>,
    ) -> Moment {
        let m = remind(core, aid, source, rule).await;
        core.store
            .save_todo_link(&link(ACCOUNT, &m.id, &m))
            .await
            .unwrap();
        m
    }

    pub(crate) async fn only_link(core: &Core) -> Link {
        let mut all = core.store.todo_links(ACCOUNT).await.unwrap();
        assert_eq!(all.len(), 1);
        all.remove(0)
    }

    fn series() -> Series {
        Series {
            rule: "FREQ=DAILY".into(),
            slot: AT,
            left: Some(4),
            lines: vec![
                "DTSTART;TZID=Europe/Berlin:20961002T090640".into(),
                "RRULE:FREQ=DAILY;COUNT=4".into(),
            ],
            ..Series::default()
        }
    }

    /// A linked reminder whose to-do repeats itself.
    async fn in_series(core: &Core, aid: &str) -> Moment {
        let m = remind(core, aid, Source::Set, Some("FREQ=DAILY")).await;
        let mut l = link(ACCOUNT, "u1", &m);
        l.series = Some(series());
        core.store.save_todo_link(&l).await.unwrap();
        m
    }

    /// Ticks the open date; the row of the next one.
    async fn tick(core: &Core, m: &Moment) -> Moment {
        assert!(core.complete_moment(&m.id).await.unwrap());
        core.store
            .open_due_for_artifact(&m.artifact_id)
            .await
            .unwrap()
            .unwrap()
    }

    /// As a pass leaves the link.
    async fn follow(core: &Core, m: &Moment) {
        let mut l = only_link(core).await;
        l.moment_id.clone_from(&m.id);
        l.series = Some(Series {
            slot: m.at.unwrap(),
            left: Some(3),
            ..series()
        });
        core.store.settle_todo_link(&l).await.unwrap();
    }

    async fn is_refused(core: &Core, corpus_id: &str) -> bool {
        let c = core.store.get_corpus(corpus_id).await.unwrap();
        intent_refused(&c.metadata, Intent::Remind)
    }

    fn json(m: &Moment) -> serde_json::Value {
        serde_json::to_value(m).unwrap()
    }

    fn api(method: &str, uri: &str, token: &str, body: Option<&str>) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
            .unwrap()
    }

    #[tokio::test]
    async fn links_round_trip() {
        let core = test_core().await;
        let (_, aid) = note(&core, "Water the plants").await;
        let m = remind(&core, &aid, Source::Set, None).await;
        assert!(!core.store.is_linked(&m.id).await.unwrap());
        let mut l = link(ACCOUNT, "u1", &m);
        l.state = State::New;
        l.made_there = true;
        l.note_text = Some("Water the plants".into());
        l.etag = None;
        core.store.save_todo_link(&l).await.unwrap();
        assert_eq!(only_link(&core).await, l);
        assert!(core.store.is_linked(&m.id).await.unwrap());

        l.state = State::Aside;
        l.etag = Some("\"2\"".into());
        l.base.done = true;
        l.refused = Some(l.base.clone());
        core.store.save_todo_link(&l).await.unwrap();
        assert_eq!(only_link(&core).await, l, "saved again, not twice");
        assert_eq!(
            core.store.todo_link(ACCOUNT, "u1").await.unwrap(),
            Some(l.clone())
        );

        l.state = State::Removed;
        l.uid = "u2".into();
        core.store.renew_todo_link("u1", &l).await.unwrap();
        assert_eq!(only_link(&core).await, l, "the same link under a new UID");

        core.store.delete_todo_link(ACCOUNT, "u2").await.unwrap();
        assert!(core.store.todo_links(ACCOUNT).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_edit_made_during_a_pass_stays_marked() {
        let core = test_core().await;
        let (_, aid) = note(&core, "Water the plants").await;
        linked(&core, &aid, Source::Set, None).await;
        core.store.person_edited(&aid, false).await.unwrap();
        let read = only_link(&core).await;
        core.store.person_edited(&aid, false).await.unwrap();

        core.store.save_todo_link(&read).await.unwrap();
        assert_eq!(only_link(&core).await.edited, 2, "nothing was compared");
        core.store.settle_todo_link(&read).await.unwrap();
        assert_eq!(only_link(&core).await.edited, 1);
    }

    #[tokio::test]
    async fn links_of_another_account_are_not_listed() {
        let core = test_core().await;
        let (_, aid) = note(&core, "Water the plants").await;
        let m = remind(&core, &aid, Source::Set, None).await;
        core.store
            .save_todo_link(&link("bo@https://cloud.example", "u1", &m))
            .await
            .unwrap();
        assert!(core.store.todo_links(ACCOUNT).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn seen_entries_are_replaced_per_account() {
        let core = test_core().await;
        let seen = |href: &str, why| Seen {
            href: href.into(),
            list: "/cal/tasks/".into(),
            etag: "\"1\"".into(),
            why,
            title: Some("Take out the bins".into()),
        };
        let old = [seen("/a", Why::Done), seen("/b", Why::Unreadable)];
        core.store.replace_todo_seen(ACCOUNT, &old).await.unwrap();
        core.store.replace_todo_seen("other", &old).await.unwrap();
        let new = [seen("/b", Why::Repeats), seen("/c", Why::Twice)];
        core.store.replace_todo_seen(ACCOUNT, &new).await.unwrap();
        assert_eq!(core.store.todo_seen(ACCOUNT).await.unwrap(), new);
        assert_eq!(core.store.todo_seen("other").await.unwrap(), old);
    }

    #[tokio::test]
    async fn the_run_state_is_one_row() {
        let core = test_core().await;
        assert_eq!(core.store.todo_run().await.unwrap(), Run::default());
        let mut r = Run {
            phase: "running".into(),
            last_ok: Some(5),
            failures: 2,
            next_try: 9,
            problem: Some("The server did not answer.".into()),
            account: Some(ACCOUNT.into()),
            lists: Some("[]".into()),
            shown: Some("{}".into()),
            held_back: true,
            skipped: 1,
            series_ok: true,
            series_asked: false,
        };
        core.store.save_todo_run(&r).await.unwrap();
        r.failures = 3;
        core.store.save_todo_run(&r).await.unwrap();
        assert_eq!(core.store.todo_run().await.unwrap(), r);
    }

    #[tokio::test]
    async fn a_stored_account_starts_a_stopped_sync_again_and_no_other() {
        let core = test_core().await;
        for (before, after) in [("stopped", "running"), ("held", "held")] {
            let r = Run {
                phase: before.into(),
                last_ok: Some(5),
                failures: 2,
                next_try: 9,
                problem: Some("The server did not answer.".into()),
                account: Some(ACCOUNT.into()),
                lists: Some("[]".into()),
                shown: Some("{}".into()),
                held_back: false,
                skipped: 0,
                series_ok: false,
                series_asked: true,
            };
            core.store.save_todo_run(&r).await.unwrap();
            core.store.renew_todo_run().await.unwrap();
            let want = Run {
                phase: after.into(),
                last_ok: r.last_ok,
                account: r.account,
                lists: r.lists,
                series_asked: true,
                ..Run::default()
            };
            assert_eq!(core.store.todo_run().await.unwrap(), want);
        }
    }

    /// A person can press while a pass still holds the link as it read it.
    #[tokio::test]
    async fn a_pass_saving_what_it_read_does_not_forget_a_removal() {
        let core = test_core().await;
        let (_, aid) = note(&core, "Water the plants").await;
        let m = linked(&core, &aid, Source::Set, None).await;
        let read = only_link(&core).await;
        assert!(core.store.drop_linked(&m.id).await.unwrap());
        core.store.save_todo_link(&read).await.unwrap();
        assert!(only_link(&core).await.dropped.is_some());

        let next = remind(&core, &aid, Source::Set, None).await;
        let mut again = link(ACCOUNT, &m.id, &next);
        again.dropped = None;
        core.store.save_todo_link(&again).await.unwrap();
        assert_eq!(
            only_link(&core).await.dropped,
            None,
            "another reminder on the link starts clean"
        );
    }

    #[tokio::test]
    async fn not_a_reminder_on_a_linked_one_is_remembered_and_undone() {
        for source in [Source::Classified, Source::Set] {
            for over_api in [false, true] {
                let core = test_core().await;
                let (cid, aid) = note(&core, "Water the plants").await;
                let m = linked(&core, &aid, source, Some("FREQ=DAILY")).await;
                core.store
                    .set_moment_label(&m.id, Some("Plants"))
                    .await
                    .unwrap();
                core.store
                    .move_one(&m.id, AT + 60, "Europe/Berlin")
                    .await
                    .unwrap();
                let before = core.store.moment(&m.id).await.unwrap().unwrap();
                assert!(before.slot.is_some());

                let off = format!("/moments/{}/not-a-reminder", m.id);
                let on = format!("/artifacts/{aid}/is-a-reminder");
                if over_api {
                    let (app, token) = app_with_token(core.clone()).await;
                    let uri = format!("/api/v1{off}");
                    let res = app.oneshot(api("POST", &uri, &token, None)).await.unwrap();
                    assert_eq!(json_of(res).await["undo"], aid.as_str());
                } else {
                    let (app, cookie) = app_with_cookie(core.clone()).await;
                    let uri = format!("/ui{off}");
                    let res = app
                        .oneshot(form(&uri, &cookie, "tz=Europe/Berlin"))
                        .await
                        .unwrap();
                    assert!(body_of(res).await.contains(&on), "the undo is offered");
                }
                assert!(core.store.moment(&m.id).await.unwrap().is_none());
                assert!(is_refused(&core, &cid).await, "a re-read files nothing");
                let l = only_link(&core).await;
                let kept: serde_json::Value =
                    serde_json::from_str(l.dropped.as_deref().unwrap()).unwrap();
                assert_eq!(kept, json(&before));

                let status = if over_api {
                    let (app, token) = app_with_token(core.clone()).await;
                    let uri = format!("/api/v1{on}");
                    app.oneshot(api("POST", &uri, &token, None)).await
                } else {
                    let (app, cookie) = app_with_cookie(core.clone()).await;
                    let uri = format!("/ui{on}");
                    app.oneshot(form(&uri, &cookie, "tz=Europe/Berlin")).await
                }
                .unwrap()
                .status();
                assert!(status.is_success());
                let back = core.store.moment(&m.id).await.unwrap().unwrap();
                assert_eq!(json(&back), json(&before));
                assert_eq!(only_link(&core).await.dropped, None);
                assert!(!is_refused(&core, &cid).await);
                assert!(
                    !core
                        .store
                        .live_job(
                            Stage::SegmentWindow,
                            &crate::jobs::window::unit_target(&cid, 0)
                        )
                        .await
                        .unwrap(),
                    "no model is asked"
                );
            }
        }
    }

    #[tokio::test]
    async fn not_a_reminder_leaves_a_hand_made_one_beside_it() {
        let core = test_core().await;
        let (_, aid) = note(&core, "Water the plants").await;
        let read = linked(&core, &aid, Source::Classified, None).await;
        let set = linked(&core, &aid, Source::Set, None).await;
        core.not_a_reminder(&read.id).await.unwrap().unwrap();
        assert!(core.store.moment(&read.id).await.unwrap().is_none());
        assert!(core.store.moment(&set.id).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn removing_the_reminder_in_the_pane_is_remembered() {
        for source in [Source::Classified, Source::Set] {
            let core = test_core().await;
            let (cid, aid) = note(&core, "Water the plants").await;
            let m = linked(&core, &aid, source, None).await;
            assert!(core.clear_reminder(&aid).await.unwrap());
            assert!(core.store.moment(&m.id).await.unwrap().is_none());
            assert!(is_refused(&core, &cid).await);
            assert!(only_link(&core).await.dropped.unwrap().contains(&m.id));
        }
    }

    async fn asked_again(core: &Core, corpus_id: &str) -> bool {
        core.store
            .live_job(
                Stage::SegmentWindow,
                &crate::jobs::window::unit_target(corpus_id, 0),
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn an_undo_brings_back_only_the_last_removal() {
        let core = test_core().await;
        let (cid, aid) = note(&core, "Water the plants").await;
        let old = linked(&core, &aid, Source::Set, None).await;
        core.clear_reminder(&aid).await.unwrap();
        let new = linked(&core, &aid, Source::Set, None).await;
        core.not_a_reminder(&new.id).await.unwrap().unwrap();
        assert!(core.set_reminder(&aid, true).await.unwrap());
        assert!(core.store.moment(&new.id).await.unwrap().is_some());
        assert!(core.store.moment(&old.id).await.unwrap().is_none());
        assert!(!asked_again(&core, &cid).await);
        let links = core.store.todo_links(ACCOUNT).await.unwrap();
        let old = links.iter().find(|l| l.moment_id == old.id).unwrap();
        assert_eq!(old.dropped.as_deref(), Some("{}"), "still removed");
    }

    #[tokio::test]
    async fn undoing_an_unlinked_removal_asks_the_model_and_not_an_older_one() {
        let core = test_core().await;
        let (cid, aid) = note(&core, "Water the plants").await;
        let old = linked(&core, &aid, Source::Set, None).await;
        core.clear_reminder(&aid).await.unwrap();
        let new = remind(&core, &aid, Source::Classified, None).await;
        core.not_a_reminder(&new.id).await.unwrap().unwrap();
        assert!(core.set_reminder(&aid, true).await.unwrap());
        assert!(core.store.moment(&old.id).await.unwrap().is_none());
        assert!(asked_again(&core, &cid).await);
        assert!(!is_refused(&core, &cid).await);
    }

    #[tokio::test]
    async fn what_one_press_removed_comes_back_together() {
        let core = test_core().await;
        let (cid, aid) = note(&core, "Water the plants").await;
        let a = linked(&core, &aid, Source::Classified, None).await;
        let b = linked(&core, &aid, Source::Set, None).await;
        core.not_a_reminder(&b.id).await.unwrap().unwrap();
        assert!(core.store.open_due(0, i64::MAX).await.unwrap().is_empty());
        // Nothing is left to remove, so this is no newer removal.
        assert!(!core.clear_reminder(&aid).await.unwrap());
        assert!(core.set_reminder(&aid, true).await.unwrap());
        for m in [&a, &b] {
            assert!(core.store.moment(&m.id).await.unwrap().is_some());
        }
        assert!(!asked_again(&core, &cid).await);
    }

    #[tokio::test]
    async fn a_press_that_took_an_unlinked_reading_too_is_undone_by_both_ways() {
        let core = test_core().await;
        let (cid, aid) = note(&core, "Water the plants").await;
        let kept = linked(&core, &aid, Source::Classified, None).await;
        remind(&core, &aid, Source::Classified, None).await;
        core.not_a_reminder(&kept.id).await.unwrap().unwrap();
        assert!(core.set_reminder(&aid, true).await.unwrap());
        let back = core.store.moment(&kept.id).await.unwrap().unwrap();
        assert_eq!(json(&back), json(&kept));
        assert!(asked_again(&core, &cid).await);
    }

    #[tokio::test]
    async fn a_removal_can_be_undone_after_the_note_was_split() {
        let core = test_core().await;
        let (cid, aid) = note(&core, "Water the plants").await;
        let m = linked(&core, &aid, Source::Set, None).await;
        core.clear_reminder(&aid).await.unwrap();
        let part = crate::store::artifacts::NewArtifact {
            text: "Water the plants".into(),
            ..Default::default()
        };
        let made = core
            .store
            .replace_with_siblings(&cid, &aid, 0, &[part])
            .await
            .unwrap();
        // Under the id the open page still has.
        assert!(core.set_reminder(&aid, true).await.unwrap());
        let back = core.store.moment(&m.id).await.unwrap().unwrap();
        assert_eq!(back.artifact_id, made[0].id);
        assert!(!is_refused(&core, &cid).await);
    }

    #[tokio::test]
    async fn deleting_the_source_is_remembered() {
        let core = test_core().await;
        let (cid, aid) = note(&core, "Water the plants").await;
        let gone = linked(&core, &aid, Source::Set, None).await;
        let removed = linked(&core, &aid, Source::Set, None).await;
        core.store.drop_linked(&removed.id).await.unwrap();
        let (_, other) = note(&core, "Something else entirely").await;
        let stays = linked(&core, &other, Source::Set, None).await;

        core.delete_corpus(&cid).await.unwrap();
        for l in core.store.todo_links(ACCOUNT).await.unwrap() {
            let want = (l.moment_id != stays.id).then_some("{}");
            assert_eq!(l.dropped.as_deref(), want, "{}", l.moment_id == gone.id);
        }
        assert!(!core.store.restore_dropped(&aid).await.unwrap());
    }

    #[tokio::test]
    async fn a_held_reminder_deleted_with_its_source_is_remembered() {
        let core = test_core().await;
        let (cid, aid) = note(&core, "Water the plants").await;
        linked(&core, &aid, Source::Classified, None).await;
        assert_eq!(core.store.forget_derived_rows(&cid).await.unwrap(), 1);
        core.delete_corpus(&cid).await.unwrap();
        assert_eq!(only_link(&core).await.dropped.as_deref(), Some("{}"));
    }

    #[tokio::test]
    async fn a_re_read_leaves_the_open_linked_reminder_of_a_note_in_trash_behind() {
        let core = test_core().await;
        let (cid, aid) = note(&core, "Water the plants").await;
        let open = linked(&core, &aid, Source::Set, None).await;
        let done = linked(&core, &aid, Source::Set, None).await;
        let unlinked = remind(&core, &aid, Source::Set, None).await;
        assert!(core.store.mark_done(&done.id, AT).await.unwrap());
        core.trash_artifact(&aid).await.unwrap();

        assert_eq!(core.store.forget_derived_rows(&cid).await.unwrap(), 2);
        for (m, held, dropped) in [(&open, false, Some("{}")), (&done, true, None)] {
            assert_eq!(core.store.is_moment_held(&m.id).await.unwrap(), held);
            let links = core.store.todo_links(ACCOUNT).await.unwrap();
            let l = links.iter().find(|l| l.moment_id == m.id).unwrap();
            assert_eq!(l.dropped.as_deref(), dropped);
        }
        assert!(core.store.is_moment_held(&unlinked.id).await.unwrap());
    }

    #[tokio::test]
    async fn emptying_trash_is_remembered() {
        let core = test_core().await;
        let (_, aid) = note(&core, "Water the plants").await;
        linked(&core, &aid, Source::Set, None).await;
        core.trash_artifact(&aid).await.unwrap();
        assert_eq!(only_link(&core).await.dropped, None, "Trash can be undone");
        assert_eq!(core.purge_trash(-1).await.unwrap(), 1);
        assert_eq!(only_link(&core).await.dropped.as_deref(), Some("{}"));
    }

    #[tokio::test]
    async fn reopening_marks_the_armed_successor() {
        let mut core = test_core().await;
        let (_, aid) = note(&core, "Water the plants").await;
        let first = remind(&core, &aid, Source::Set, Some("FREQ=DAILY")).await;
        core.clock = crate::core::context::Clock::Fixed(AT + 60);
        assert!(core.complete_moment(&first.id).await.unwrap());
        let next = core.store.open_due_for_artifact(&aid).await.unwrap();
        let next = next.unwrap();
        core.store
            .save_todo_link(&link(ACCOUNT, "u2", &next))
            .await
            .unwrap();
        core.uncomplete_moment(&first.id).await.unwrap();
        assert!(core.store.moment(&next.id).await.unwrap().is_none());
        assert_eq!(only_link(&core).await.dropped.as_deref(), Some("{}"));
    }

    fn judged(intent: &str, when: Option<&str>) -> crate::infer::Judgement {
        crate::infer::Judgement {
            intent: Some(intent.into()),
            when: when.map(str::to_string),
            rule: None,
            events: vec![],
        }
    }

    #[tokio::test]
    async fn a_re_read_leaves_a_linked_reminder_alone() {
        use crate::jobs::judgement::apply;
        let core = test_core().await;
        let (cid, aid) = note(&core, "Water the plants").await;
        let m = linked(&core, &aid, Source::Classified, None).await;
        let same = chrono::DateTime::from_timestamp(AT, 0).unwrap();
        let same = same.format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let repeats = crate::infer::Judgement {
            rule: Some("FREQ=DAILY".into()),
            ..judged("remind", Some(&same))
        };
        for j in [
            judged("remind", Some("2098-01-01T09:00")),
            judged("remind", None),
            repeats,
            judged("none", None),
        ] {
            apply(&core, &cid, &aid, &j).await.unwrap();
            let rows = core.store.open_due(0, i64::MAX).await.unwrap();
            assert_eq!(rows.len(), 1, "{j:?}");
            assert_eq!(json(&rows[0].moment), json(&m), "{j:?}");
        }
        assert_eq!(only_link(&core).await.dropped, None);

        let (cid, aid) = note(&core, "Something else entirely").await;
        let unlinked = remind(&core, &aid, Source::Classified, None).await;
        let j = judged("remind", Some("2098-01-01T09:00"));
        apply(&core, &cid, &aid, &j).await.unwrap();
        assert!(core.store.moment(&unlinked.id).await.unwrap().is_none());
        assert!(
            core.store
                .open_due_for_artifact(&aid)
                .await
                .unwrap()
                .is_some()
        );
    }

    #[tokio::test]
    async fn a_reprocess_keeps_a_linked_reminder_and_its_id() {
        let core = test_core().await;
        let (cid, aid) = note(&core, "Water the plants").await;
        let m = linked(&core, &aid, Source::Classified, None).await;
        core.reprocess(&cid, Stage::Synthesize).await.unwrap();
        drain(&core).await;
        assert!(core.store.get_artifact(&aid).await.is_err());
        let after = core.store.moment(&m.id).await.unwrap().unwrap();
        assert_eq!((after.at, after.source), (Some(AT), Source::Classified));
        let l = only_link(&core).await;
        assert_eq!(l.artifact_id, after.artifact_id, "the link followed");
        assert_eq!(l.artifact_id, live(&core, &cid).await);
        assert_eq!(l.dropped, None);
        assert!(l.edited == 0, "a promotion is no person's edit");
    }

    #[tokio::test]
    async fn a_carried_reminder_keeps_its_link_there_and_back() {
        let core = test_core().await;
        let (_, a) = note(&core, "Water the plants").await;
        let (_, b) = note(&core, "Something else entirely").await;
        linked(&core, &a, Source::Set, None).await;
        core.store.carry_moments(&a, &b).await.unwrap();
        assert_eq!(only_link(&core).await.artifact_id, b);
        core.store.return_moments(&b, &a).await.unwrap();
        assert_eq!(only_link(&core).await.artifact_id, a);
    }

    #[tokio::test]
    async fn a_split_note_hands_a_linked_reminder_to_its_first_part() {
        let core = test_core().await;
        let (cid, aid) = note(&core, "Water the plants").await;
        let m = linked(&core, &aid, Source::Set, None).await;
        let part = |i, t: &str| crate::store::artifacts::NewArtifact {
            ordinal: i,
            text: t.into(),
            ..Default::default()
        };
        let made = core
            .store
            .replace_with_siblings(&cid, &aid, 0, &[part(0, "Water"), part(1, "the plants")])
            .await
            .unwrap();
        let after = core.store.moment(&m.id).await.unwrap().unwrap();
        assert_eq!(after.artifact_id, made[0].id);
        assert_eq!(only_link(&core).await.artifact_id, made[0].id);
    }

    #[tokio::test]
    async fn a_held_link_that_gives_way_hands_its_linked_reminder_over() {
        let core = test_core().await;
        let (from, a) = note(&core, "Water the plants").await;
        let (to, b) = note(&core, "Something else entirely").await;
        let m = linked(&core, &a, Source::Classified, None).await;
        let plain = remind(&core, &a, Source::Set, None).await;
        core.store.hand_linked_over(&from, &to).await.unwrap();
        core.delete_corpus(&from).await.unwrap();
        let after = core.store.moment(&m.id).await.unwrap().unwrap();
        assert_eq!(after.artifact_id, b);
        assert_eq!(after.origin_corpus_id.as_deref(), Some(to.as_str()));
        assert_eq!(only_link(&core).await.dropped, None);
        assert!(core.store.moment(&plain.id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_persons_edit_is_marked_and_a_models_is_not() {
        let core = test_core().await;
        let (_, aid) = note(&core, "Water the plants").await;
        let m = linked(&core, &aid, Source::Set, None).await;
        core.store
            .set_moment_label(&m.id, Some("Plants"))
            .await
            .unwrap();
        let label = async || core.store.moment(&m.id).await.unwrap().unwrap().label;
        let unmark = async || {
            let l = only_link(&core).await;
            core.store.settle_todo_link(&l).await.unwrap();
        };
        let (app, cookie) = app_with_cookie(core.clone()).await;
        let (over_api, token) = app_with_token(core.clone()).await;
        let ui = format!("/ui/artifacts/{aid}");
        let uri = format!("/api/v1/artifacts/{aid}");
        let patch = async |body: &str| {
            let req = api("PATCH", &uri, &token, Some(body));
            let res = over_api.clone().oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::OK);
        };

        let held = core.store.get_artifact(&aid).await.unwrap().text;
        let same = format!("text={}", held.trim().replace(' ', "+"));
        patch(&format!("{{\"text\": {:?}}}", held.trim())).await;
        app.clone()
            .oneshot(put_form(&ui, &cookie, &same))
            .await
            .unwrap();
        patch(r#"{"tags": ["home"]}"#).await;
        assert_eq!(only_link(&core).await.edited, 0, "nothing it says changed");

        let res = app
            .oneshot(put_form(&ui, &cookie, "text=Water+the+cactus"))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(only_link(&core).await.edited, 1);
        unmark().await;

        patch(r#"{"text": "Water the fern"}"#).await;
        assert_eq!(only_link(&core).await.edited, 1);
        assert_eq!(label().await.as_deref(), Some("Plants"));
        unmark().await;

        patch(r#"{"title": "The fern"}"#).await;
        assert_eq!(only_link(&core).await.edited, 1);
        assert_eq!(label().await, None, "the person's title shows again");
    }

    #[tokio::test]
    async fn a_link_keeps_its_series() {
        let core = test_core().await;
        let (_, aid) = note(&core, "Water the plants").await;
        let first = in_series(&core, &aid).await;
        assert_eq!(only_link(&core).await.series, Some(series()));

        let next = tick(&core, &first).await;
        assert_eq!(only_link(&core).await.moment_id, first.id, "not by itself");
        follow(&core, &next).await;
        let l = only_link(&core).await;
        assert_eq!((&l.moment_id, l.dropped.as_ref()), (&next.id, None));
        let s = l.series.unwrap();
        assert_eq!((Some(s.slot), s.left), (next.at, Some(3)));
        assert_eq!(s.lines, series().lines);

        // A link to nothing would tell neither a removal nor a date.
        let mut l = only_link(&core).await;
        l.moment_id = "nothing".into();
        core.store.settle_todo_link(&l).await.unwrap();
        assert_eq!(only_link(&core).await.moment_id, next.id);
        l.moment_id.clone_from(&next.id);
        l.series = None;
        core.store.settle_todo_link(&l).await.unwrap();
        assert_eq!(only_link(&core).await.series, None);
    }

    #[tokio::test]
    async fn an_unreadable_series_is_not_quoted() {
        let core = test_core().await;
        let (_, aid) = note(&core, "Water the plants").await;
        in_series(&core, &aid).await;
        sqlx::query!("UPDATE todo_links SET series = '\"SUMMARY:secret\"'")
            .execute(&core.store.pool)
            .await
            .unwrap();
        let e = core.store.todo_links(ACCOUNT).await.unwrap_err();
        assert!(!format!("{e} {e:?}").contains("secret"));
    }

    #[tokio::test]
    async fn only_the_open_row_speaks_for_the_link() {
        // Finished earlier, and left behind on another note when the open row was carried away.
        for (purged, followed) in [(false, false), (false, true), (true, false), (true, true)] {
            let core = test_core().await;
            let (_, a) = note(&core, "Water the plants").await;
            let (_, b) = note(&core, "Something else entirely").await;
            let first = in_series(&core, &a).await;
            let next = tick(&core, &first).await;
            if followed {
                follow(&core, &next).await;
            }
            core.store.carry_moments(&a, &b).await.unwrap();
            assert!(!core.store.drop_linked(&first.id).await.unwrap());
            core.trash_artifact(&a).await.unwrap();
            if purged {
                assert_eq!(core.purge_trash(-1).await.unwrap(), 1);
                assert!(core.store.moment(&first.id).await.unwrap().is_none());
            }
            let l = only_link(&core).await;
            assert_eq!(
                (&l.moment_id, &l.artifact_id, l.dropped),
                (&next.id, &b, None)
            );

            core.store.purge_artifact(&b).await.unwrap();
            assert_eq!(only_link(&core).await.dropped.as_deref(), Some("{}"));
        }
    }

    #[tokio::test]
    async fn reopening_a_date_of_a_series_takes_the_link_back() {
        let mut core = test_core().await;
        let (_, aid) = note(&core, "Water the plants").await;
        core.clock = crate::core::context::Clock::Fixed(AT + 60);
        let first = in_series(&core, &aid).await;
        let second = tick(&core, &first).await;
        follow(&core, &second).await;
        let third = tick(&core, &second).await;
        follow(&core, &third).await;
        let before = only_link(&core).await;

        core.uncomplete_moment(&second.id).await.unwrap();
        assert!(core.store.moment(&third.id).await.unwrap().is_none());
        let l = only_link(&core).await;
        assert_eq!((&l.moment_id, l.dropped.as_ref()), (&second.id, None));
        assert_eq!(l.series, before.series, "what the server has is known yet");
    }

    /// The one open date of the server is no reason to end a reminder of engram's own.
    #[tokio::test]
    async fn an_own_reminder_beside_a_series_goes_on() {
        for (restated, older) in [(false, false), (true, false), (true, true)] {
            let core = test_core().await;
            let (_, aid) = note(&core, "Water the plants").await;
            let first = in_series(&core, &aid).await;
            let next = tick(&core, &first).await;
            let later = next.at.unwrap() + 30 * 86_400;
            core.store
                .move_moment(&next.id, later, "UTC")
                .await
                .unwrap();
            if restated {
                let rule = Some("FREQ=DAILY");
                assert!(core.store.restate_rule(&next.id, rule).await.unwrap());
            }
            let own = remind(&core, &aid, Source::Set, Some("FREQ=WEEKLY")).await;
            if older {
                sqlx::query!("UPDATE moments SET created_at = 0 WHERE id = ?", own.id)
                    .execute(&core.store.pool)
                    .await
                    .unwrap();
            }
            assert!(core.complete_moment(&own.id).await.unwrap());
            let rows = core.store.calendar_rows(i64::MAX).await.unwrap();
            let weekly = |r: &&crate::store::moments::DueRow| {
                r.moment.rule.as_deref() == Some("FREQ=WEEKLY") && r.moment.done_at.is_none()
            };
            assert_eq!(
                rows.iter().filter(weekly).count(),
                1,
                "restated: {restated}, older: {older}"
            );
        }
    }

    #[tokio::test]
    async fn a_removed_series_comes_back_whole() {
        // Before and after a pass saw the tick.
        for followed in [false, true] {
            for trashed in [false, true] {
                let core = test_core().await;
                let (_, aid) = note(&core, "Water the plants").await;
                let first = in_series(&core, &aid).await;
                let next = tick(&core, &first).await;
                if followed {
                    follow(&core, &next).await;
                }
                let at = next.at.unwrap() + 60;
                core.store.move_one(&next.id, at, "UTC").await.unwrap();
                let before = core.store.moment(&next.id).await.unwrap().unwrap();
                assert!(before.slot.is_some() && before.rule.is_some());
                let kept = only_link(&core).await.series;

                if trashed {
                    core.trash_artifact(&aid).await.unwrap();
                    assert_eq!(only_link(&core).await.dropped, None);
                    core.restore_artifact(&aid).await.unwrap();
                } else {
                    let off = core.not_a_reminder(&next.id).await.unwrap().unwrap();
                    assert_eq!(off.undo.as_ref(), Some(&aid), "followed: {followed}");
                    let l = only_link(&core).await;
                    assert_eq!(l.moment_id, next.id);
                    assert_eq!(l.removed_moment().as_ref(), Some(&before));
                    assert!(core.set_reminder(&aid, true).await.unwrap());
                }
                let back = core.store.moment(&next.id).await.unwrap();
                assert_eq!(back, Some(before));
                let l = only_link(&core).await;
                assert_eq!((l.dropped, l.series), (None, kept));
            }
        }
    }

    #[tokio::test]
    async fn a_series_moves_house_with_its_open_date() {
        let core = test_core().await;
        let (from, a) = note(&core, "Water the plants").await;
        let (to, b) = note(&core, "Something else entirely").await;
        let first = in_series(&core, &a).await;
        let next = tick(&core, &first).await;
        core.store.hand_linked_over(&from, &to).await.unwrap();
        core.delete_corpus(&from).await.unwrap();
        let l = only_link(&core).await;
        assert_eq!(
            (&l.moment_id, &l.artifact_id, l.dropped),
            (&next.id, &b, None)
        );
        assert!(core.store.moment(&next.id).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn a_reprocess_brings_a_series_back_as_it_was() {
        let core = test_core().await;
        let (cid, aid) = note(&core, "Water the plants").await;
        let first = in_series(&core, &aid).await;
        let next = tick(&core, &first).await;
        follow(&core, &next).await;
        let at = next.at.unwrap() + 60;
        core.store.move_one(&next.id, at, "UTC").await.unwrap();
        let before = core.store.moment(&next.id).await.unwrap().unwrap();
        core.reprocess(&cid, Stage::Synthesize).await.unwrap();
        drain(&core).await;
        let l = only_link(&core).await;
        assert_eq!((&l.moment_id, l.dropped.as_ref()), (&next.id, None));
        let after = core.store.moment(&next.id).await.unwrap().unwrap();
        assert_eq!(
            after,
            Moment {
                artifact_id: l.artifact_id,
                ..before
            }
        );
    }

    async fn open_ids(core: &Core) -> Vec<String> {
        let rows = core.store.open_due(0, i64::MAX).await.unwrap();
        rows.into_iter().map(|r| r.moment.id).collect()
    }

    /// Later, and before the date that was finished.
    #[tokio::test]
    async fn a_next_date_edited_before_a_pass_is_still_the_links() {
        for at in [AT + 90_000, AT - 3_600] {
            let core = test_core().await;
            let (_, aid) = note(&core, "Water the plants").await;
            let first = in_series(&core, &aid).await;
            let next = tick(&core, &first).await;
            let edited = core
                .edit_reminder(&aid, at, "Europe/Berlin", Some("FREQ=WEEKLY"))
                .await
                .unwrap();
            assert_eq!(edited, next.id);
            let before = core.store.moment(&next.id).await.unwrap().unwrap();

            let off = core.not_a_reminder(&next.id).await.unwrap().unwrap();
            assert_eq!(off.undo.as_ref(), Some(&aid));
            let l = only_link(&core).await;
            assert_eq!(l.moment_id, next.id);
            assert_eq!(l.removed_moment().as_ref(), Some(&before));
            assert!(core.set_reminder(&aid, true).await.unwrap());
            assert_eq!(
                core.store.moment(&next.id).await.unwrap(),
                Some(before),
                "as it was edited"
            );
            assert_eq!(only_link(&core).await.dropped, None);
        }
    }

    #[tokio::test]
    async fn a_reopened_date_of_the_past_does_not_take_the_link() {
        let core = test_core().await;
        let (_, aid) = note(&core, "Water the plants").await;
        let first = in_series(&core, &aid).await;
        let second = tick(&core, &first).await;
        follow(&core, &second).await;
        let third = tick(&core, &second).await;
        core.uncomplete_moment(&first.id).await.unwrap();
        assert_eq!(open_ids(&core).await, [&*first.id, &*third.id]);
        assert_eq!(only_link(&core).await.moment_id, second.id);

        assert!(!core.store.is_linked(&first.id).await.unwrap());
        assert!(core.store.is_linked(&third.id).await.unwrap());
        core.not_a_reminder(&third.id).await.unwrap().unwrap();
        let l = only_link(&core).await;
        assert_eq!(l.moment_id, third.id);
        assert_eq!(l.removed_moment(), Some(third));
    }

    #[tokio::test]
    async fn a_pass_saving_an_older_row_of_a_series_changes_no_row() {
        let core = test_core().await;
        let (_, aid) = note(&core, "Water the plants").await;
        let first = in_series(&core, &aid).await;
        let next = tick(&core, &first).await;
        let mut read = only_link(&core).await;
        core.not_a_reminder(&next.id).await.unwrap().unwrap();
        let removed = only_link(&core).await;
        assert_eq!(removed.moment_id, next.id);
        read.etag = Some("\"2\"".into());
        core.store.settle_todo_link(&read).await.unwrap();
        let l = only_link(&core).await;
        assert_eq!((&l.moment_id, &l.dropped), (&next.id, &removed.dropped));
        assert_eq!(l.etag, read.etag, "all else is saved");

        // A row that is gone, over the one that was reopened.
        assert!(core.set_reminder(&aid, true).await.unwrap());
        let read = only_link(&core).await;
        core.uncomplete_moment(&first.id).await.unwrap();
        core.store.save_todo_link(&read).await.unwrap();
        let l = only_link(&core).await;
        assert_eq!((l.moment_id, l.dropped), (first.id, None));
    }

    /// Reopened before the removal or after it: an undo brings back what was removed.
    #[tokio::test]
    async fn an_undo_brings_the_date_back_beside_a_reopened_one() {
        for reopened_first in [false, true] {
            let core = test_core().await;
            let (_, aid) = note(&core, "Water the plants").await;
            let first = in_series(&core, &aid).await;
            let second = tick(&core, &first).await;
            let third = tick(&core, &second).await;
            follow(&core, &third).await;
            if reopened_first {
                core.uncomplete_moment(&first.id).await.unwrap();
            }
            core.not_a_reminder(&third.id).await.unwrap().unwrap();
            if !reopened_first {
                core.uncomplete_moment(&first.id).await.unwrap();
            }
            assert_eq!(open_ids(&core).await, [&*first.id]);
            assert!(core.set_reminder(&aid, true).await.unwrap());
            assert_eq!(open_ids(&core).await, [&*first.id, &*third.id]);
            let l = only_link(&core).await;
            assert_eq!((l.moment_id, l.dropped), (third.id, None));
        }
    }

    /// The armed row was saved once more, which makes it the head of a series of its own.
    #[tokio::test]
    async fn reopening_takes_the_link_back_from_a_row_saved_again() {
        let core = test_core().await;
        let (_, aid) = note(&core, "Water the plants").await;
        let first = in_series(&core, &aid).await;
        let next = tick(&core, &first).await;
        follow(&core, &next).await;
        core.edit_reminder(&aid, next.at.unwrap(), &next.tz, next.rule.as_deref())
            .await
            .unwrap();
        core.uncomplete_moment(&first.id).await.unwrap();
        assert_eq!(open_ids(&core).await, [&*first.id]);
        let l = only_link(&core).await;
        assert_eq!((l.moment_id, l.dropped), (first.id, None));
    }

    #[tokio::test]
    async fn reopening_takes_the_link_back_from_a_next_date_moved_with_its_series() {
        for followed in [false, true] {
            let core = test_core().await;
            let (_, aid) = note(&core, "Water the plants").await;
            let first = in_series(&core, &aid).await;
            let next = tick(&core, &first).await;
            if followed {
                follow(&core, &next).await;
            }
            let later = next.at.unwrap() + 6 * 3_600;
            core.store
                .move_moment(&next.id, later, &next.tz)
                .await
                .unwrap();
            assert_eq!(only_link(&core).await.moment_id, next.id);
            core.uncomplete_moment(&first.id).await.unwrap();
            assert_eq!(open_ids(&core).await, [&*first.id], "followed: {followed}");
            let l = only_link(&core).await;
            assert_eq!((l.moment_id, l.dropped), (first.id, None));
        }
    }

    /// engram sent the first date out as a to-do of its own, and the second one's gained a rule.
    #[tokio::test]
    async fn reopening_a_date_with_a_to_do_of_its_own_leaves_the_later_one() {
        for saved_again in [false, true] {
            let core = test_core().await;
            let (_, aid) = note(&core, "Water the plants").await;
            let first = linked(&core, &aid, Source::Set, Some("FREQ=DAILY")).await;
            let next = tick(&core, &first).await;
            let mut l = link(ACCOUNT, "u1", &next);
            l.series = Some(series());
            core.store.save_todo_link(&l).await.unwrap();
            if saved_again {
                core.edit_reminder(&aid, next.at.unwrap(), &next.tz, next.rule.as_deref())
                    .await
                    .unwrap();
            }

            core.uncomplete_moment(&first.id).await.unwrap();
            assert_eq!(open_ids(&core).await, [&*first.id, &*next.id]);
            let links = core.store.todo_links(ACCOUNT).await.unwrap();
            assert_eq!(links.len(), 2);
            for l in links {
                assert_eq!(l.dropped, None, "a mark would end the whole to-do");
                let own = if l.uid == "u1" { &next.id } else { &first.id };
                assert_eq!(&l.moment_id, own);
            }
        }
    }
}
