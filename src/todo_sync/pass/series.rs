//! Carries out what a pass decided for a to-do that repeats. The entry is written first, as only
//! that can be turned down; a pass stopped after it finds the entry at its new date, and does
//! engram's half.

use jiff::tz::TimeZone;

use super::apply::{Applier, Did, Sent, Writing, with, without};
use super::local::{Local, is_misplaced};
use super::turn::{Act, Ask, Turn};
use super::{Entry, Pair};
use crate::core::moments::Completed;
use crate::core::zones;
use crate::store::moments::{Moment, Place};
use crate::store::todo_links::Link;
use crate::todo_sync::ical::{self, Change, Refusal, Todo};
use crate::todo_sync::merge::{Here, Verdict};
use crate::todo_sync::{Series, Side, TodoError, Underway};

/// The entry as it is to be written, and as it then reads.
fn compose(
    ics: &str,
    turn: &Turn,
    texts: &Change,
    known: Option<&Series>,
    tz: &TimeZone,
    now: i64,
) -> Result<(String, Todo), Refusal> {
    let mut new = ics.to_owned();
    let mut was = ical::read(ics, tz).ok_or(Refusal::Unreadable)?;
    // One the server would not take before is fetched as it is there.
    if was.repeats {
        let fits = known.and_then(|k| ical::refit(ics, k, tz, now));
        (new, was) = fits.ok_or(Refusal::Unreadable)?;
    }
    let restore = known.filter(|_| was.series.is_none());
    let left = turn.series.as_ref().and_then(|s| s.left);
    let mut change = Change {
        done: None,
        ..texts.clone()
    };
    let ask = match &turn.rule {
        // A new rule counts from the open date, so the entry has to stand there itself.
        Some(Some(_)) if !turn.over => Ask::Advance,
        _ => turn.ask,
    };
    let with_rule = |ics: &str| {
        let rule = turn.rule.as_ref().and_then(|r| r.as_deref());
        let rule = rule.map(|r| ical::without_count(r).0);
        ical::set_rule(ics, rule.as_deref(), left, tz, now)
    };
    match ask {
        Ask::Nothing => {}
        Ask::CatchUp => {
            let open = was.series.as_ref().filter(|_| !turn.over);
            new = ical::advance(&new, open.map(|s| s.slot), left, None, tz, now)?;
        }
        Ask::Bring => {
            let at = turn.due.ok_or(Refusal::Unfollowable)?;
            new = ical::bring_to(&new, at, tz, now)?;
        }
        // Only by a new rule may this date be the last one.
        Ask::Finish if matches!(turn.rule, Some(Some(_))) => {
            new = with_rule(&new)?;
            new = ical::advance(&new, None, None, None, tz, now)?;
        }
        Ask::Finish => new = ical::advance(&new, None, None, restore, tz, now)?,
        Ask::Advance => {
            new = ical::advance(&new, turn.due, left, restore, tz, now)?;
            // A day has no hour, and engram's own due may.
            let read = ical::read(&new, tz).ok_or(Refusal::Unreadable)?;
            if !turn.all_day && read.side.all_day && !read.side.done {
                change.due = Some(turn.due);
            }
        }
        Ask::Move => change.due = Some(turn.due),
    }
    if turn.rule.is_some() && ask != Ask::Finish {
        new = with_rule(&new)?;
    }
    if change != Change::default() {
        new = ical::edit(&new, &change, tz, now)?;
    }
    let read = ical::read(&new, tz).ok_or(Refusal::Unreadable)?;
    if read.repeats || (turn.series.is_some() && read.series.is_none()) {
        return Err(Refusal::Unfollowable);
    }
    Ok((new, read))
}

/// The turn as the entry took it: `EXDATE` can have it stand later, or leave no date at all.
fn as_written(turn: Turn, read: &Todo) -> Turn {
    let mut t = turn;
    let is_later = t.ask == Ask::Advance && read.side.due != t.due;
    let is_new_rule = t.rule.is_some();
    (t.due, t.all_day) = (read.side.due, read.side.all_day);
    if read.side.done && !t.over {
        t.over = true;
        t.act = match t.act {
            Act::Complete => Act::Complete,
            Act::Keep => Act::TakeBack,
            _ => Act::Keep,
        };
    }
    if let (Some(at), Some(now)) = (&mut t.series, &read.series) {
        at.rule.clone_from(&now.rule);
        at.lines.clone_from(&now.lines);
        (at.sent, at.owed) = (None, false);
        // A pass that only brings the entry along has settled nothing about engram's rule.
        if t.ask != Ask::CatchUp {
            at.asked = None;
        }
        // The date has a VTODO of its own where its due is not the rule's.
        if !t.over && (is_later || is_new_rule || Some(now.slot) != read.side.due) {
            (at.slot, at.left) = (now.slot, now.left);
        }
    }
    t
}

impl Applier<'_> {
    /// The entry is written again, as its reminder stands. `None` where the series cannot be made
    /// again: then its open date goes out alone.
    pub(super) fn series_anew(&self, ics: &str, link: &Link) -> Option<(String, Todo)> {
        let at = link.series.as_ref()?;
        let (tz, now) = (&self.tz, self.core.clock.now());
        let mut new = ical::advance(ics, link.base.due, at.left, Some(at), tz, now).ok()?;
        let read = ical::read(&new, tz)?;
        if !ical::is_same_rule(&read.series.as_ref()?.rule, &at.rule) {
            new = ical::set_rule(&new, Some(&at.rule), at.left, tz, now).ok()?;
        }
        let read = ical::read(&new, tz)?;
        (read.series.is_some() && !read.is_closed()).then_some((new, read))
    }

    async fn send(
        &self,
        local: &Local,
        link: &mut Link,
        entry: &Entry,
        turn: &Turn,
        texts: &Change,
    ) -> Result<(Sent, Option<Todo>), TodoError> {
        let stored = &local.link;
        let known = stored.series.as_ref();
        let Some(ics) = self.content(link, entry).await? else {
            return Ok((Sent::Changed, None));
        };
        let now = self.core.clock.now();
        let (new, read) = match compose(&ics, turn, texts, known, &self.tz, now) {
            Ok(new) => new,
            Err(Refusal::Unreadable) => return Ok((Sent::Changed, None)),
            Err(Refusal::Unfollowable) => return Ok((Sent::Refused, None)),
        };
        let ticks = known.and_then(|k| local.ours(k)).map(|o| o.since.len());
        if let (Some(known), Some(due), Some(ticks)) = (known, read.side.due, ticks)
            && turn.ask == Ask::Advance
            && entry.side.due != stored.base.due
            && ticks > 0
        {
            link.series = Some(Series {
                sent: Some(Underway { due, ticks }),
                ..known.clone()
            });
            self.core.store.save_todo_link(link).await?;
        }
        Ok((self.put(link, entry, &new).await?, Some(read)))
    }

    /// See `write`; here the open date is settled too.
    pub(super) async fn write_series(&self, p: Pair, turn: Turn) -> Result<Did, TodoError> {
        let Verdict::Write { here, there, base } = p.verdict else {
            return Ok(Did::Nothing);
        };
        let Some(entry) = p.there else {
            return Ok(Did::Nothing);
        };
        let store = &self.core.store;
        let (local, stored) = (&p.local, &p.local.link);
        let mut link = p.link;
        link.refused = None;
        let is_sent = turn.asks() || there != Change::default();
        let mut turn = turn;
        let mut etag = Some(entry.etag.clone());
        let mut is_refused = false;
        // What the texts of the entry are after this pass.
        let mut there_now = entry.side.clone();
        if is_sent {
            let (sent, read) = self.send(local, &mut link, &entry, &turn, &there).await?;
            match (sent, read) {
                (Sent::Written(answered), Some(read)) => {
                    there_now = with(&entry.side, &there);
                    let side = read.side.clone();
                    etag = self
                        .written_etag(&link.list, &link.href, answered, &side)
                        .await;
                    turn = as_written(turn, &read);
                }
                (Sent::Refused, _) => is_refused = true,
                _ => return Ok(Did::Nothing),
            }
        }

        // The opening engram sent last, as in `write`.
        if let Here::Open(h) | Here::Done(h) = &p.here
            && !local.is_own()
            && !is_refused
            && link.note_text.as_ref() == Some(&stored.base.description)
            && base.description == h.description
        {
            link.note_text = Some(base.description.clone());
        }

        // What the entry owes changes no date of engram's.
        let is_owed_there = matches!(turn.ask, Ask::CatchUp | Ask::Bring);
        let is_date_refused = is_refused && turn.asks() && !is_owed_there;
        let retitle =
            local.is_own() && !is_refused && local.note.as_ref().is_some_and(|n| n.is_renamed());
        let is_texted = here.title.is_some() || here.description.is_some() || retitle;
        let is_misplaced = match is_date_refused {
            // The rule may be new to engram all the same.
            true => stored.series.is_none(),
            false => local.is_misplaced(turn.series.as_ref(), turn.due, &self.tz),
        };
        let is_owed_here = turn.act != Act::Keep || is_texted || is_misplaced;

        let settled = |link: &Link| {
            let mut l = link.clone();
            l.base = Side {
                due: turn.due,
                all_day: turn.all_day,
                done: turn.over,
                ..base.clone()
            };
            l.series.clone_from(&turn.series);
            l
        };
        // A name that is not in the note's first line yet is told from an old one only by the old base.
        let texts = match retitle {
            true => stored.base.clone(),
            false => without(&base, &here, &stored.base),
        };
        if is_sent && !is_refused && is_owed_here {
            // Where engram's row is due as the entry is, both stand at the new date already. Else
            // the old one stays the known one, or engram's row would look moved.
            // Nor may a rule from there count as known before the row has it.
            let has_rule = |m: &Moment| {
                turn.rule.is_some() || m.rule.as_ref() == turn.series.as_ref().map(|s| &s.rule)
            };
            let is_there = turn.act == Act::Keep
                && local
                    .moment
                    .as_ref()
                    .is_none_or(|m| m.effective() == turn.due && has_rule(m));
            let mut now = if is_there {
                settled(&link)
            } else {
                link.clone()
            };
            (now.base.title, now.base.description) =
                (texts.title.clone(), texts.description.clone());
            now.etag = None;
            if retitle {
                store.save_todo_link(&now).await?;
            } else {
                store.settle_todo_link(&now).await?;
                link.edited = 0;
            }
        }
        // Whatever was sent, a person may have acted meanwhile, and the next pass carries that.
        if is_sent && !local.is_unchanged(self.core).await? {
            if is_refused {
                return Ok(Did::Refused);
            }
            let rule = |s: &Option<Series>| s.as_ref().map(|s| s.rule.clone());
            let is_moved_there = entry.side.due != stored.base.due
                || (turn.rule.is_none() && rule(&turn.series) != rule(&stored.series));
            let is_closed_there = (entry.side.done || entry.closed_early) && !stored.base.done;
            let current = store.todo_link(&link.account, &link.uid).await?;
            let current = Local::read(self.core, current.unwrap_or_else(|| link.clone())).await?;
            // engram's own write must not look like a change from there, which a removal gives way
            // to and which finishes a date put back.
            let is_known = !is_owed_here
                || match current.here(self.s.public_url) {
                    // A tick there is no change either: without the race, that had ended both.
                    Some(Here::Removed) => !is_moved_there && here == Change::default(),
                    // One ticked since is counted from the old date.
                    Some(Here::Open(_)) => {
                        // Put back, or the one armed after the last date, moved: that is a date now.
                        let is_undone = current.moment.as_ref().is_some_and(|m| {
                            local.finished.iter().any(|f| f.id == m.id)
                                || (turn.act == Act::TakeBack
                                    && (m.moved_at.is_some() || m.snoozed_until.is_some()))
                        });
                        matches!(turn.act, Act::Keep | Act::TakeBack)
                            && is_undone
                            && !is_moved_there
                            && !is_closed_there
                    }
                    _ => false,
                };
            if is_known {
                let mut now = settled(&link);
                (now.base.title, now.base.description) = (texts.title, texts.description);
                now.etag = None;
                match retitle {
                    true => store.save_todo_link(&now).await?,
                    false => store.settle_todo_link(&now).await?,
                }
            }
            return Ok(Did::Wrote);
        }

        if is_texted {
            let writing = Writing {
                change: &Change {
                    title: here.title.clone(),
                    description: here.description.clone(),
                    ..Change::default()
                },
                base: &base,
                text: true,
                from_here: there.title.is_some() || there.description.is_some(),
                tz: entry.tz.as_deref(),
            };
            self.write_here(local, &mut link, &writing).await?;
        }
        let row = if is_date_refused {
            self.act_refused(local, &turn).await?
        } else {
            match self.act(local, &turn).await? {
                Some(row) => row,
                // Not as it was read any more: the next pass sees what it is now.
                None if is_sent || is_texted => return Ok(Did::Wrote),
                None => return Ok(Did::Nothing),
            }
        };

        if is_date_refused {
            // The date is still owed; the rest of the entry is known.
            let old_done = stored.base.done;
            link.base = Side {
                due: entry.side.due,
                all_day: entry.side.all_day,
                done: old_done,
                ..without(&base, &there, &entry.side)
            };
            let mut seen = turn.seen.clone();
            if seen.row.is_none() {
                seen.row.clone_from(&stored.moment_id.clone().into());
            }
            seen.asked = turn.rule.map(Option::unwrap_or_default);
            link.series = Some(seen);
            link.moment_id = row;
            link.refused = Some(base);
            link.etag = Some(entry.etag);
            store.save_todo_link(&link).await?;
            return Ok(Did::Refused);
        }
        let mut link = settled(&link);
        if let Some(series) = &mut link.series {
            series.row = Some(row.clone());
        }
        link.moment_id = row;
        if is_refused {
            link.refused = Some(link.base.clone());
            let texts = without(&base, &there, &entry.side);
            (link.base.title, link.base.description) = (texts.title, texts.description);
            match (&mut link.series, turn.ask) {
                (Some(series), Ask::CatchUp) => series.owed = true,
                (None, Ask::Bring) => {
                    (link.base.due, link.base.all_day) = (entry.side.due, entry.side.all_day);
                }
                _ => {}
            }
            link.etag = Some(entry.etag);
            store.save_todo_link(&link).await?;
            return Ok(Did::Refused);
        }
        let is_said =
            there_now.title == link.base.title && there_now.description == link.base.description;
        link.etag = etag.filter(|_| is_said);
        store.settle_todo_link(&link).await?;
        Ok(if is_sent || is_owed_here {
            Did::Wrote
        } else {
            Did::Nothing
        })
    }

    /// engram's half of a turn. Returns the row the series stands at then; `None` where engram is
    /// not as it was read, and the rest waits.
    async fn act(&self, local: &Local, turn: &Turn) -> Result<Option<String>, TodoError> {
        let core = self.core;
        let Some(m) = &local.moment else {
            return Ok(None);
        };
        let slot = turn.series.as_ref().map(|s| s.slot).or(turn.due);
        let rule = turn.series.as_ref().map_or("", |s| s.rule.as_str());
        let is_by_hand = local.finished.is_empty();
        let row = match turn.act {
            Act::Keep => {
                self.place(&m.id, turn, is_by_hand).await?;
                m.id.clone()
            }
            Act::Complete => {
                let next = if turn.over { None } else { slot };
                match core.complete_series(&m.id, next, rule).await? {
                    _ if turn.over => m.id.clone(),
                    Completed::Open(id) => {
                        self.place_armed(&id, turn).await?;
                        id
                    }
                    Completed::Last | Completed::Before => return Ok(None),
                }
            }
            Act::Arm => {
                let Some(slot) = slot else { return Ok(None) };
                let Some(id) = core.arm_series(&m.id, slot, rule).await? else {
                    return Ok(None);
                };
                self.place_armed(&id, turn).await?;
                id
            }
            Act::Reopen => {
                core.uncomplete_moment(&m.id).await?;
                self.place(&m.id, turn, true).await?;
                m.id.clone()
            }
            Act::TakeBack => {
                let last = local.last_finished();
                let others = local.finished.iter().rev().map(|f| f.id.as_str());
                let finished: Vec<&str> = last.into_iter().chain(others).collect();
                let Some(last) = core.store.take_armed_back(&m.id, &finished).await? else {
                    return Ok(None);
                };
                core.store.rearm_remind().await?;
                last
            }
        };
        Ok(Some(row))
    }

    /// The same where the server does not take the date: what was ticked is done here all the
    /// same, and engram goes on by itself. Returns the row the link stands at.
    async fn act_refused(&self, local: &Local, turn: &Turn) -> Result<String, TodoError> {
        let stays = || local.link.moment_id.clone();
        if turn.act != Act::Keep {
            return Ok(self.act(local, turn).await?.unwrap_or_else(stays));
        }
        if local.link.series.is_none()
            && let Some(m) = local.moment.as_ref().filter(|m| m.done_at.is_none())
        {
            let own = Turn {
                series: Some(turn.seen.clone()),
                due: m.effective(),
                ..turn.clone()
            };
            self.place(&m.id, &own, true).await?;
        }
        Ok(stays())
    }

    /// `place` for the next date. A row that was there before and that a person moved or put off stays
    /// as it is, and the next pass takes that to the entry.
    async fn place_armed(&self, id: &str, turn: &Turn) -> Result<(), TodoError> {
        let m = self.core.store.moment(id).await?;
        if m.is_some_and(|m| m.moved_at.is_some() || m.snoozed_until.is_some()) {
            return Ok(());
        }
        self.place(id, turn, false).await
    }

    /// Puts an open reminder where the series stands, unless it is there.
    async fn place(&self, id: &str, turn: &Turn, by_hand: bool) -> Result<(), TodoError> {
        let store = &self.core.store;
        let Some(m) = store.moment(id).await?.filter(|m| m.done_at.is_none()) else {
            return Ok(());
        };
        let series = turn.series.as_ref();
        if !is_misplaced(&m, series, turn.due, &self.tz) {
            return Ok(());
        }
        let zone = series.map(|s| ical::zone_of(s, &self.tz));
        let is_due = m.effective() == turn.due;
        let place = Place {
            at: if is_due { m.at } else { turn.due },
            slot: series.map(|s| s.slot),
            rule: series.map(|s| s.rule.as_str()),
            tz: zone.as_ref().map_or(m.tz.as_str(), zones::name_of),
            keeps_snooze: is_due,
            by_hand: by_hand && !is_due,
        };
        store.place_in_series(id, &place).await?;
        store.rearm_remind().await?;
        Ok(())
    }

    /// Removed in engram, and changed there since: the reminder is back as it was, and the next
    /// pass compares the two. Where nothing is left of it, the to-do is a new note.
    pub(super) async fn return_series(&self, p: Pair) -> Result<Did, TodoError> {
        let Some(entry) = p.there else {
            return Ok(Did::Nothing);
        };
        let mut link = p.link;
        link.refused = None;
        link.etag = None;
        if self.restore(&p.local, &link).await?.moment.is_some() {
            self.core.store.rearm_remind().await?;
            // The row says so no longer.
            link.dropped = None;
            self.core.store.save_todo_link(&link).await?;
            return Ok(Did::Wrote);
        }
        let known = link.series.take();
        link.series = entry.series.or_else(|| known.filter(|_| entry.drops_rules));
        link.dropped = None;
        link.base = entry.side;
        let zone = link.series.as_ref().map(|s| ical::zone_of(s, &self.tz));
        let tz = zone.as_ref().map(zones::name_of).or(entry.tz.as_deref());
        let tz = tz.unwrap_or(zones::name_of(&self.tz));
        let side = link.base.clone();
        self.core.note_from_todo(&side, tz, link).await?;
        Ok(Did::Wrote)
    }
}
