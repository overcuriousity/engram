//! Which date of a repeating to-do is open, read from both sides against what the link remembers.
//! Every app's way of ticking comes down to that date, so a pass that was stopped after a write
//! finds the other side already there, and only does what is left.

use chrono_tz::Tz;

use crate::todo_sync::ical::{self, is_same_rule};
use crate::todo_sync::{Series, Side};

/// What the link remembers.
pub(super) struct Known<'a> {
    pub series: &'a Series,
    pub base: &'a Side,
    /// It remembers nothing: the to-do has only just begun to repeat, and `series` is as read now.
    pub is_new: bool,
}

/// What became in engram of the date the link stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stand {
    Open,
    /// Finished, the last one at `at`.
    Ticked {
        at: i64,
    },
    /// Not known any more: a date before it was opened again.
    Reopened,
}

/// engram's open reminder.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Row {
    /// The date by the rule, and when it is due.
    pub date: Option<i64>,
    pub due: Option<i64>,
    /// By a person, since it was armed.
    pub moved: bool,
    pub snoozed: bool,
    pub rule: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Ours {
    pub stand: Stand,
    pub open: Option<Row>,
    /// The dates finished since the link was last alike, in order, each where a person moved it to.
    pub since: Vec<i64>,
    /// The last of those that a person gave another rule before it was finished, and that rule.
    pub restated: Option<(i64, Option<String>)>,
    /// Every date finished in engram.
    pub finished: Vec<i64>,
    /// Every instant one finished on the note was due at, moved or put off too, however long ago.
    pub past: Vec<i64>,
}

/// The entry as read now.
pub(super) struct Theirs<'a> {
    pub side: &'a Side,
    pub series: Option<&'a Series>,
    pub closed_early: bool,
    pub drops_rules: bool,
    pub done_at: Option<i64>,
}

/// What engram's rows need, besides being placed at the open date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Act {
    Keep,
    /// The open one is done, and the next is armed.
    Complete,
    /// The last one is done, and the next was not armed.
    Arm,
    /// The last one of all is open again.
    Reopen,
    /// engram armed one after the last.
    TakeBack,
}

/// What the date in the entry needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ask {
    Nothing,
    /// On to the open date, or back to it, open and with its rule.
    Advance,
    /// The open date gets another due.
    Move,
    /// The last date is done.
    Finish,
    /// The entry itself goes where it reads as being; see `Entry::is_owed`.
    CatchUp,
    /// No series any more, it goes from the date it was left at to the open one.
    Bring,
}

/// Where both sides are to stand, and what that takes.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Turn {
    /// The series at its open date; after the end at its last one, for an undo. `None`: it repeats
    /// no more.
    pub series: Option<Series>,
    pub due: Option<i64>,
    pub all_day: bool,
    pub over: bool,
    pub act: Act,
    pub ask: Ask,
    /// A rule a person gave the reminder in engram; the inner `None` where they took it away.
    pub rule: Option<Option<String>>,
    /// The series as the entry has it now, which stays known where the server takes no change.
    pub seen: Series,
}

impl Turn {
    /// Whether something about the date or the rule is written to the entry.
    pub fn asks(&self) -> bool {
        self.ask != Ask::Nothing || self.rule.is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Moved {
    /// The due is the known one.
    Same,
    /// It stands at a later date of the rule: those before are done.
    Later,
    /// Any other time: a person moved the date.
    Elsewhere,
}

/// Where the entry stands, by the rule the link knows.
fn place(known: &Known, theirs: &Theirs, due: Option<i64>, tz: Tz) -> (Moved, Series) {
    let old = known.series;
    let base_due = known.base.due;
    // A rule that was dropped is still the known one.
    let now = theirs.series.cloned().unwrap_or_else(|| Series {
        slot: due.unwrap_or(old.slot),
        ..old.clone()
    });
    let stands = |slot, left| Series {
        slot,
        left,
        row: old.row.clone(),
        asked: old.asked.clone(),
        sent: None,
        owed: false,
        ..now.clone()
    };
    if known.is_new {
        let moved = if due == base_due {
            Moved::Same
        } else {
            Moved::Elsewhere
        };
        return (moved, stands(now.slot, now.left));
    }
    let (count, count_now) = (ical::count_of(old), ical::count_of(&now));
    // The link counts for itself, as a moved date can have passed others that the entry still
    // counts; unless somebody changed the count there.
    let kept = |left| if count == count_now { left } else { now.left };
    let is_same = is_same_rule(&now.rule, &old.rule);
    if due == base_due {
        let slot = if is_same { old.slot } else { now.slot };
        return (Moved::Same, stands(slot, kept(old.left)));
    }
    let Some(due) = due else {
        return (Moved::Elsewhere, stands(now.slot, now.left));
    };
    if !is_same {
        return (Moved::Elsewhere, stands(now.slot, now.left));
    }
    let dropped = match (count, count_now) {
        (Some(then), Some(now)) => then.checked_sub(now),
        _ => None,
    };
    let zone = ical::zone_of(old, tz);
    // Another program counts on from where the entry stood, which may be a moved date.
    let from_base = || {
        let base = Series {
            slot: base_due?,
            ..old.clone()
        };
        base.steps_to(now.slot, zone).filter(|&n| n > 0)
    };
    let steps = if now.slot > old.slot {
        old.steps_to(now.slot, zone).or_else(from_base)
    } else if now.slot == old.slot && base_due < Some(due) && dropped.is_some_and(|n| n > 0) {
        // Ticked where it had been moved ahead: the same date once more, and counted.
        Some(1)
    } else {
        None
    };
    if let Some(n) = steps {
        let passed = match dropped {
            Some(0) | None => n,
            Some(by) => by.min(n),
        };
        let left = match (count_now, old.left) {
            (Some(now_count), Some(left)) if count.is_some_and(|c| now_count <= c) => {
                let left = left.saturating_sub(passed).max(1);
                Some(if dropped == Some(0) {
                    left
                } else {
                    left.min(now.left.unwrap_or(left))
                })
            }
            _ => now.left,
        };
        return (Moved::Later, stands(now.slot, left));
    }
    // One date with a VTODO of its own was moved, and the others stay.
    if now.slot != due {
        return (Moved::Elsewhere, stands(now.slot, kept(old.left)));
    }
    let moved = old.moved_to(due, zone);
    (Moved::Elsewhere, stands(moved.slot, kept(moved.left)))
}

/// The series at the last date finished in engram since. One that was moved first goes on from there
/// as `moved_to` says, and by a new rule from the date it was given with: the same as where a pass had
/// seen it.
fn walked(known: &Series, ours: &Ours, since: &[i64], zone: Tz) -> Series {
    since
        .iter()
        .fold(known.clone(), |s, &date| match s.steps_to(date, zone) {
            _ if let Some((at, Some(rule))) = &ours.restated
                && *at == date =>
            {
                let (rule, left) = ical::without_count(rule);
                Series {
                    rule,
                    left,
                    slot: date,
                    ..s
                }
            }
            Some(n) => Series {
                slot: date,
                left: s.left.map(|left| left.saturating_sub(n).max(1)),
                ..s
            },
            None => s.moved_to(date, zone),
        })
}

/// Where the series stands by engram's open reminder, and its due. `known` is where it stood when
/// it was due at `base_due`. `None`: the last date is done.
pub(super) fn ours_at(
    known: &Series,
    base_due: Option<i64>,
    ours: &Ours,
    tz: Tz,
) -> Option<(Series, Option<i64>)> {
    let zone = ical::zone_of(known, tz);
    let open = ours.open.as_ref();
    let by_hand = |s: Series, r: &Row| match r.due {
        // A snooze puts the one date off, and the series keeps its time.
        Some(due) if !r.snoozed => s.moved_to(due, zone),
        _ => s,
    };
    match ours.stand {
        Stand::Open => {
            let r = open?;
            let s = match r.due == base_due {
                true => known.clone(),
                false => by_hand(known.clone(), r),
            };
            Some((s, r.due))
        }
        Stand::Ticked { at } => {
            let done = walked(known, ours, &ours.since, zone);
            let next = done.after(at, zone);
            match open {
                // engram armed it by a reckoning that knows less, and a person has moved it since.
                Some(r) if r.moved || r.snoozed => {
                    let s = next.unwrap_or_else(|| Series {
                        slot: r.date.or(r.due).unwrap_or(done.slot),
                        left: done.left.map(|_| 1),
                        ..done
                    });
                    Some((by_hand(s, r), r.due))
                }
                _ => next.map(|s| (s.clone(), Some(s.slot))),
            }
        }
        Stand::Reopened => {
            let r = open?;
            let slot = r.date.or(r.due)?;
            let mut s = Series {
                slot,
                ..known.clone()
            };
            let back = s.steps_to(known.slot, zone).unwrap_or(1);
            s.left = known.left.map(|n| n.saturating_add(back));
            Some((s, r.due))
        }
    }
}

/// The date the series ended at in engram, with what was left then: an undo opens that one again.
fn last_at(known: &Series, seen: &Series, ours: &Ours, act: Act, tz: Tz) -> Series {
    let zone = ical::zone_of(known, tz);
    let open = ours.open.as_ref().and_then(|r| r.date.or(r.due));
    let last = match (ours.stand, act) {
        (Stand::Ticked { .. }, Act::Complete) => {
            let since: Vec<i64> = ours.since.iter().copied().chain(open).collect();
            walked(known, ours, &since, zone)
        }
        (Stand::Ticked { .. }, _) => walked(known, ours, &ours.since, zone),
        _ => {
            let slot = open.unwrap_or(known.slot);
            let passed = known.steps_to(slot, zone).unwrap_or(0);
            Series {
                slot,
                left: known.left.map(|n| n.saturating_sub(passed).max(1)),
                ..known.clone()
            }
        }
    };
    Series {
        slot: last.slot,
        left: last.left,
        ..seen.clone()
    }
}

/// The rule a person gave the open reminder since both sides were last alike. A row engram armed has
/// the one it was armed with, which is a change only where `Ours::restated` says so.
fn restated(known: &Known, ours: &Ours) -> Option<Option<String>> {
    let row = ours.open.as_ref().filter(|r| r.moved && !known.is_new)?;
    let old = ours.restated.as_ref().and_then(|(_, rule)| rule.as_ref());
    let is_same = |rule: &String| is_same_rule(rule, old.unwrap_or(&known.series.rule));
    (!row.rule.as_ref().is_some_and(is_same)).then(|| row.rule.clone())
}

/// The date after the one that was moved there and is done here, and where it was looked for from.
/// Dates engram finished early are not given again; the move may have taken them along.
fn after_moved(
    known: &Series,
    seen: &Series,
    ours: &Ours,
    at: i64,
    zone: Tz,
) -> (Series, Option<Series>) {
    let next = known.after(known.slot, zone);
    let ticked = ours
        .since
        .last()
        .filter(|_| next.is_none_or(|n| seen.slot < n.slot));
    let ticked = ticked
        .and_then(|&last| known.steps_to(last, zone))
        .unwrap_or(0);
    let is_done = |s: &Series| {
        ours.finished.contains(&s.slot) || seen.steps_to(s.slot, zone).is_some_and(|n| n <= ticked)
    };
    let mut from = seen.clone();
    let mut next = from.after(at, zone);
    while let Some(done) = next.take_if(|s| is_done(s)) {
        next = done.after(done.slot, zone);
        from = done;
    }
    (from, next)
}

/// Whether the entry is what the BOOX calendar had before a date was done: it sends its own copy,
/// however old, over what is there by then.
fn is_old_copy(known: &Known, ours: &Ours, theirs: &Theirs, tz: Tz) -> bool {
    let (side, open) = (theirs.side, known.base.due);
    let Some(due) = side
        .due
        .filter(|_| theirs.drops_rules && theirs.series.is_none())
    else {
        return false;
    };
    let day =
        |at| chrono::DateTime::from_timestamp(at, 0).map(|d| d.with_timezone(&tz).date_naive());
    let is_due = |at: i64| at == due || (side.all_day && day(at) == day(due));
    if known.is_new || open.is_none_or(is_due) {
        return false;
    }
    if ours.past.iter().any(|&at| is_due(at)) {
        return true;
    }
    // One ticked along with others there has no row here: it follows one that has.
    let zone = ical::zone_of(known.series, tz);
    let mut before: Vec<i64> = ours.past.iter().copied().filter(|&f| f < due).collect();
    before.sort_unstable();
    due < known.series.slot
        && before.into_iter().rev().take(4).any(|slot| {
            let from = Series {
                slot,
                ..known.series.clone()
            };
            from.steps_to(due, zone).is_some()
        })
}

/// Exceptions tick a series and leave the entry at the date it had. An app that keeps no rule then
/// writes that date, and means the open one: whether it did, and the side as it is meant.
fn at_open_date(known: &Known, theirs: &Theirs, now: i64, tz: Tz) -> (Side, bool) {
    let mut side = theirs.side.clone();
    let is_written = side.due.is_some() && side.due == ical::written_due(known.series, tz);
    if theirs.series.is_some() || known.is_new || !is_written {
        return (side, false);
    }
    let Some(open) = known.base.due.filter(|&due| Some(due) != side.due) else {
        return (side, false);
    };
    // Before its day, a tick is one of a date that has passed.
    let day =
        |at| chrono::DateTime::from_timestamp(at, 0).map(|d| d.with_timezone(&tz).date_naive());
    if !known.base.done
        && side.due < Some(known.series.slot)
        && day(theirs.done_at.unwrap_or(now)) < day(open)
    {
        side.done = false;
    }
    side.due = Some(open);
    (side, true)
}

/// `None`: there is no next date although the rule has not ended, so nothing is known, and nothing
/// is done.
pub(super) fn judge(known: &Known, ours: &Ours, theirs: &Theirs, now: i64, tz: Tz) -> Option<Turn> {
    let base = known.base;
    let is_lost = theirs.series.is_none() && (theirs.drops_rules || theirs.side.done);
    let is_old = is_old_copy(known, ours, theirs, tz);
    let (side, is_behind) = match is_old {
        // It ticks and opens nothing: the entry is as it was.
        true => (
            Side {
                due: base.due,
                done: base.done,
                ..theirs.side.clone()
            },
            false,
        ),
        false => at_open_date(known, theirs, now, tz),
    };
    let side = &side;
    // The BOOX calendar may drop a due it was not given as one.
    let due = if is_lost {
        side.due.or(base.due)
    } else {
        side.due
    };
    let (moved, seen) = place(known, theirs, due, tz);
    let is_open = ours.open.is_some();
    let is_ticked = matches!(ours.stand, Stand::Ticked { .. });
    let turn = |act, ask, at: Series, due, over| Turn {
        series: Some(at),
        due,
        all_day: side.all_day,
        over,
        act,
        ask,
        rule: None,
        seen: seen.clone(),
    };
    let arm = if is_open { Act::Complete } else { Act::Arm };

    let is_changed_there = theirs
        .series
        .is_some_and(|t| !is_same_rule(&t.rule, &known.series.rule));
    // Where the server has another rule than both, that one wins. Where it has engram's, a pass was
    // stopped after it was written.
    let has_ours = ours.restated.as_ref().is_some_and(|(_, rule)| {
        let same = |t: &Series, r: &str| is_same_rule(&t.rule, &ical::without_count(r).0);
        matches!((theirs.series, rule), (Some(t), Some(r)) if same(t, r))
    });
    let ours = &Ours {
        restated: ours
            .restated
            .clone()
            .filter(|_| !known.is_new && (!is_changed_there || has_ours)),
        ..ours.clone()
    };
    let rule = restated(known, ours).filter(|_| !is_changed_there);
    let is_off = rule == Some(None);
    let is_open_one = rule.is_some();

    // The repetition was taken away, by somebody who meant it.
    if theirs.series.is_none() && !side.done && (base.done || !is_lost) {
        let mut t = turn(Act::Keep, Ask::Nothing, seen.clone(), side.due, false);
        t.series = None;
        let row = ours.open.as_ref();
        let is_moved_here = row.is_some_and(|r| r.moved || r.snoozed);
        if base.done {
            t.act = if is_open { Act::Keep } else { Act::Reopen };
        } else if is_ticked && !(is_open && (moved != Moved::Same || is_moved_here)) {
            // The one date left is done here: the next pass says so there, as of any to-do.
            t.act = if is_open { Act::TakeBack } else { Act::Keep };
        } else if moved == Moved::Same
            && ours.stand != Stand::Reopened
            && let Some(row) = row
            && row.due != side.due
        {
            t.ask = Ask::Move;
            t.due = row.due;
            t.all_day = false;
        }
        if is_behind && t.ask == Ask::Nothing {
            t.ask = Ask::Bring;
        }
        return Some(t);
    }

    // Taken away in engram, and the one date left is done there: the next pass says so, as of any
    // to-do.
    if !base.done && !is_open && matches!(ours.restated, Some((_, None))) {
        let mut t = turn(Act::Keep, Ask::Nothing, seen.clone(), side.due, false);
        t.series = None;
        t.rule = theirs.series.map(|_| None);
        return Some(t);
    }

    // Every date was done when both were last alike.
    if base.done {
        if !side.done && !theirs.closed_early {
            let mut t = turn(Act::Reopen, Ask::Nothing, seen.clone(), due, false);
            t.series = theirs.series.cloned();
            if is_open {
                t.act = Act::Keep;
            }
            return Some(t);
        }
        let mine = ours_at(known.series, base.due, ours, tz).filter(|_| is_open);
        return Some(match mine {
            Some((at, due)) => turn(Act::Keep, Ask::Advance, at, due, false),
            None => {
                let at = Series {
                    slot: known.series.slot,
                    left: known.series.left,
                    ..seen.clone()
                };
                // Reopened and ticked once more since.
                let act = if is_open { Act::TakeBack } else { Act::Keep };
                // An old copy is open again, or done without its rule.
                let ask = if is_old { Ask::Finish } else { Ask::Nothing };
                turn(act, ask, at, side.due, true)
            }
        });
    }

    let zone = ical::zone_of(&seen, tz);
    let from = match moved {
        Moved::Same => &seen,
        _ => known.series,
    };
    let has_ended = match ours.stand {
        Stand::Ticked { at } => walked(from, ours, &ours.since, zone).has_ended(at, zone),
        _ => false,
    };
    let mine = {
        let mut mine = ours_at(from, base.due, ours, tz);
        if let (Some((at, _)), Some(Some(rule)), Some(row)) = (&mut mine, &rule, &ours.open) {
            // Given anew with its date, the rule counts from there.
            let (rule, left) = ical::without_count(rule);
            (at.rule, at.left) = (rule, left);
            at.slot = row.date.unwrap_or(at.slot);
        }
        mine
    };
    let rule = rule.or_else(|| {
        let (_, new) = ours.restated.clone()?;
        let count = ical::without_count(new.as_deref()?).1;
        let left = mine.as_ref().map(|(at, _)| at.left);
        let is_there = has_ours
            && (count.is_none() || left.is_none_or(|n| theirs.series.is_some_and(|t| t.left == n)));
        (!is_there).then_some(new)
    });
    let mine_due = mine.as_ref().and_then(|(_, due)| *due);
    let is_mine = |due: Option<i64>| is_open && mine_due == due;

    // engram's row after the last date: the one finished there, or one armed for nothing.
    let last = |date: i64| match ours.open.as_ref() {
        None => Act::Keep,
        Some(r) if is_ticked && !r.moved && !r.snoozed && r.date > Some(date) => Act::TakeBack,
        Some(_) => Act::Complete,
    };
    let is_finished_here = |date| ours.finished.contains(&date);
    let to_mine = |mine: Option<(Series, Option<i64>)>, has_ended: bool| match mine {
        Some((at, due)) => {
            let act = if is_open { Act::Keep } else { Act::Arm };
            Some(turn(act, Ask::Advance, at, due, false))
        }
        None if has_ended => {
            let act = if is_open { Act::TakeBack } else { Act::Keep };
            Some(turn(act, Ask::Finish, seen.clone(), due, true))
        }
        None => None,
    };

    let mut t = if side.done && theirs.series.is_some() {
        turn(last(seen.slot), Ask::Nothing, seen.clone(), due, true)
    } else if theirs.closed_early || side.done {
        // One date is done there: the one it stands at.
        let is_ahead = ours.open.as_ref().is_some_and(|r| r.date > Some(seen.slot));
        if is_ticked && (moved != Moved::Later || is_finished_here(seen.slot) || is_ahead) {
            to_mine(mine, has_ended)?
        } else {
            match seen.after(now, zone).filter(|_| !is_off) {
                Some(next) => {
                    let due = Some(next.slot);
                    turn(arm, Ask::Advance, next, due, false)
                }
                None if is_off => turn(last(seen.slot), Ask::Nothing, seen.clone(), due, true),
                None if !seen.has_ended(now, zone) => return None,
                None => turn(last(seen.slot), Ask::Finish, seen.clone(), due, true),
            }
        }
    } else if is_mine(due) && (moved != Moved::Same || ours.stand == Stand::Open) {
        // Both are there already: moved alike, or a pass was stopped between the two.
        let at = match (moved, ours.stand, mine) {
            (Moved::Elsewhere, Stand::Ticked { .. } | Stand::Reopened, Some((at, _))) => Series {
                rule: seen.rule.clone(),
                lines: seen.lines.clone(),
                ..at
            },
            _ => seen.clone(),
        };
        turn(Act::Keep, Ask::Nothing, at, due, false)
    } else {
        // The next one is already put off in engram.
        let is_put_off = is_ticked && ours.open.as_ref().is_some_and(|r| r.moved || r.snoozed);
        match (moved, ours.stand) {
            (Moved::Same, Stand::Open) => match mine {
                Some((at, due)) => Turn {
                    all_day: false,
                    ..turn(Act::Keep, Ask::Move, at, due, false)
                },
                None => turn(Act::Keep, Ask::Nothing, seen.clone(), due, false),
            },
            (Moved::Same, _) => to_mine(mine, has_ended)?,
            // By the new rule, from the first date that is not done there.
            (Moved::Later, Stand::Ticked { .. }) if ours.restated.is_some() => {
                let mine = match mine {
                    Some((at, _)) if !is_put_off && at.slot < seen.slot => {
                        let next = at.after(seen.slot - 1, zone);
                        next.map(|s| (s.clone(), Some(s.slot)))
                    }
                    mine => mine,
                };
                to_mine(mine, true)?
            }
            (Moved::Later, Stand::Ticked { .. })
                if is_finished_here(seen.slot) || (is_put_off && due == Some(seen.slot)) =>
            {
                to_mine(mine, has_ended)?
            }
            // The date that was moved there is done here.
            (Moved::Elsewhere, Stand::Ticked { at }) => match mine {
                Some(mine) if is_put_off || ours.restated.is_some() => to_mine(Some(mine), false)?,
                // engram's own write, by a pass that was stopped after it.
                _ if let Some(sent) = known.series.sent
                    && due == Some(sent.due) =>
                {
                    if ours.since.len() > sent.ticks {
                        let next = seen.after(at, zone);
                        let has_ended = seen.has_ended(at, zone);
                        to_mine(next.map(|s| (s.clone(), Some(s.slot))), has_ended)?
                    } else {
                        let act = if is_open { Act::Keep } else { Act::Arm };
                        turn(act, Ask::Nothing, seen.clone(), due, false)
                    }
                }
                _ => {
                    let (from, next) = after_moved(known.series, &seen, ours, at, zone);
                    let has_ended = from.has_ended(at.max(from.slot), zone);
                    to_mine(next.map(|s| (s.clone(), Some(s.slot))), has_ended)?
                }
            },
            (Moved::Later, Stand::Open | Stand::Reopened) | (Moved::Elsewhere, Stand::Reopened)
                if !is_off =>
            {
                turn(Act::Complete, Ask::Nothing, seen.clone(), due, false)
            }
            _ => {
                let act = if is_open { Act::Keep } else { Act::Arm };
                turn(act, Ask::Nothing, seen.clone(), due, false)
            }
        }
    };
    if is_lost && !t.over && !is_off {
        t.ask = Ask::Advance;
    }
    if t.over {
        t.series = Some(last_at(known.series, &seen, ours, t.act, tz));
    }
    if let Some(new) = rule {
        // Where a date other than engram's own won, the rule goes along with it.
        if let (Some(at), Some(new)) = (&mut t.series, &new) {
            let (rule, left) = ical::without_count(new);
            // Only a new COUNT is a change too; of a rule ticked since, the dates are counted already.
            if at.rule != rule || (is_open_one && left.is_some()) {
                (at.rule, at.left) = (rule, left);
            }
        }
        if new.is_none() {
            t.series = None;
        }
        // An entry that has no rule any more needs none taken away.
        t.rule = Some(new).filter(|new| new.is_some() || !is_lost || t.ask == Ask::Advance);
    }
    Some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BERLIN: Tz = Tz::Europe__Berlin;
    const HOUR: i64 = 3_600;
    /// 2026-09-01, a Tuesday, 09:00 in Berlin.
    const D1: i64 = 1_788_246_000;
    const DAY: i64 = 86_400;
    const D2: i64 = D1 + DAY;
    const D3: i64 = D2 + DAY;
    const D4: i64 = D3 + DAY;
    /// Between the second date and the third.
    const NOW: i64 = D2 + HOUR;

    fn series(rule: &str, slot: i64, left: Option<u32>) -> Series {
        let count = left.map_or(String::new(), |n| format!(";COUNT={n}"));
        let local = chrono::DateTime::from_timestamp(slot, 0)
            .unwrap()
            .with_timezone(&BERLIN)
            .format("%Y%m%dT%H%M%S");
        Series {
            rule: rule.into(),
            slot,
            left,
            lines: vec![
                format!("DUE;TZID=Europe/Berlin:{local}"),
                format!("RRULE:{rule}{count}"),
            ],
            row: Some("r".into()),
            asked: None,
            sent: None,
            owed: false,
        }
    }

    fn side(due: i64, done: bool) -> Side {
        Side {
            due: Some(due),
            done,
            ..Side::default()
        }
    }

    fn row(date: i64) -> Row {
        Row {
            date: Some(date),
            due: Some(date),
            rule: Some("FREQ=DAILY".into()),
            ..Row::default()
        }
    }

    fn open() -> Ours {
        Ours {
            stand: Stand::Open,
            open: Some(row(D1)),
            since: vec![],
            restated: None,
            finished: vec![],
            past: vec![],
        }
    }

    /// Finished on these dates, the last one at NOW, and what engram armed.
    fn ticked(finished: &[i64], next: Option<i64>) -> Ours {
        Ours {
            stand: Stand::Ticked { at: NOW },
            open: next.map(row),
            since: finished.to_vec(),
            restated: None,
            finished: finished.to_vec(),
            past: vec![],
        }
    }

    #[derive(Clone, Copy)]
    enum Entry {
        Open(i64, u32),
        /// Completed as a whole.
        Closed(i64, u32),
        /// By the BOOX calendar, done or not.
        Rewritten(i64, bool),
        /// The rule is gone, by another program.
        Ended(i64),
        Over(i64),
    }

    fn turn(known: &Series, base: &Side, ours: &Ours, entry: Entry) -> Turn {
        let (due, left, done) = match entry {
            Entry::Open(due, left) | Entry::Closed(due, left) => (due, Some(left), false),
            Entry::Rewritten(due, done) => (due, None, done),
            Entry::Ended(due) => (due, None, false),
            Entry::Over(due) => (due, Some(0), true),
        };
        let now = series(&known.rule, due, left);
        let theirs = Theirs {
            side: &side(due, done),
            series: left.map(|_| &now),
            closed_early: matches!(entry, Entry::Closed(..)),
            drops_rules: matches!(entry, Entry::Rewritten(..)),
            done_at: None,
        };
        let known = Known {
            series: known,
            base,
            is_new: false,
        };
        judge(&known, ours, &theirs, NOW, BERLIN).expect("something known")
    }

    /// Every seventh day narrowed to Tuesdays has none after a Wednesday, and has not ended.
    #[test]
    fn a_date_the_rule_does_not_name_ends_nothing() {
        let never = |slot| series("FREQ=DAILY;INTERVAL=7;BYDAY=TU", slot, Some(9));
        assert!(never(D2).after(NOW, BERLIN).is_none());
        assert!(!never(D2).has_ended(NOW, BERLIN));
        let known = never(D2);
        let base = side(D2, false);
        for (ours, closed_early) in [(ticked(&[D2], None), false), (open(), true)] {
            let known = Known {
                series: &known,
                base: &base,
                is_new: false,
            };
            let theirs = Theirs {
                side: &base,
                series: Some(known.series),
                closed_early,
                drops_rules: false,
                done_at: None,
            };
            assert_eq!(judge(&known, &ours, &theirs, NOW, BERLIN), None);
        }
        // COUNT used up, by dates missed too, and UNTIL.
        assert!(series("FREQ=DAILY", D1, Some(1)).has_ended(D1 - DAY, BERLIN));
        assert!(series("FREQ=DAILY", D1, Some(2)).has_ended(D2, BERLIN));
        assert!(!series("FREQ=DAILY", D1, Some(3)).has_ended(D2, BERLIN));
        assert!(!series("FREQ=DAILY", D1, None).has_ended(D4, BERLIN));
        let until = series("FREQ=DAILY;UNTIL=20260902T220000Z", D1, None);
        assert!(until.has_ended(D2, BERLIN) && !until.has_ended(D1, BERLIN));
    }

    /// The table of the design: where both stand afterwards, and what it takes.
    #[test]
    fn the_open_date_is_settled() {
        use Act::*;
        use Entry::*;
        let moved = |due| Ours {
            open: Some(Row {
                due: Some(due),
                date: Some(due),
                moved: true,
                ..row(D1)
            }),
            ..open()
        };
        let reopened = Ours {
            stand: Stand::Reopened,
            open: Some(row(D1 - DAY)),
            since: vec![],
            restated: None,
            finished: vec![],
            past: vec![],
        };
        for (case, ours, entry, act, ask, due, slot, left) in [
            (
                "nothing new",
                open(),
                Open(D1, 9),
                Keep,
                Ask::Nothing,
                D1,
                D1,
                9,
            ),
            // The next one lies ahead of now, and the one missed counts.
            (
                "ticked here",
                ticked(&[D1], Some(D3)),
                Open(D1, 9),
                Keep,
                Ask::Advance,
                D3,
                D3,
                7,
            ),
            (
                "and nothing armed",
                ticked(&[D1], None),
                Open(D1, 9),
                Arm,
                Ask::Advance,
                D3,
                D3,
                7,
            ),
            (
                "twice here",
                ticked(&[D1, D3], Some(D4)),
                Open(D1, 9),
                Keep,
                Ask::Advance,
                D4,
                D4,
                6,
            ),
            (
                "ticked there",
                open(),
                Open(D2, 8),
                Complete,
                Ask::Nothing,
                D2,
                D2,
                8,
            ),
            (
                "some there",
                open(),
                Open(D4, 6),
                Complete,
                Ask::Nothing,
                D4,
                D4,
                6,
            ),
            (
                "moved there",
                open(),
                Open(D1 + HOUR, 9),
                Keep,
                Ask::Nothing,
                D1 + HOUR,
                D1 + HOUR,
                9,
            ),
            (
                "moved here",
                moved(D1 + HOUR),
                Open(D1, 9),
                Keep,
                Ask::Move,
                D1 + HOUR,
                D1 + HOUR,
                9,
            ),
            (
                "moved alike",
                moved(D1 + HOUR),
                Open(D1 + HOUR, 9),
                Keep,
                Ask::Nothing,
                D1 + HOUR,
                D1 + HOUR,
                9,
            ),
            (
                "both ticked",
                ticked(&[D1], Some(D3)),
                Open(D3, 7),
                Keep,
                Ask::Nothing,
                D3,
                D3,
                7,
            ),
            (
                "not so far there",
                ticked(&[D1], Some(D3)),
                Open(D2, 8),
                Keep,
                Ask::Nothing,
                D2,
                D2,
                8,
            ),
            (
                "further here",
                ticked(&[D1, D2], Some(D3)),
                Open(D2, 8),
                Keep,
                Ask::Advance,
                D3,
                D3,
                7,
            ),
            (
                "moved there, done here",
                ticked(&[D1], Some(D3)),
                Open(D1 + HOUR, 9),
                Keep,
                Ask::Advance,
                D3 + HOUR,
                D3 + HOUR,
                7,
            ),
            (
                "closed as a whole",
                open(),
                Closed(D1, 9),
                Complete,
                Ask::Advance,
                D3,
                D3,
                7,
            ),
            (
                "closed on both",
                ticked(&[D1], Some(D3)),
                Closed(D1, 9),
                Keep,
                Ask::Advance,
                D3,
                D3,
                7,
            ),
            (
                "closed one further",
                ticked(&[D1], Some(D3)),
                Closed(D3, 7),
                Complete,
                Ask::Advance,
                D4,
                D4,
                6,
            ),
            (
                "by the tablet",
                open(),
                Rewritten(D1, true),
                Complete,
                Ask::Advance,
                D3,
                D3,
                7,
            ),
            (
                "edited there",
                open(),
                Rewritten(D1, false),
                Keep,
                Ask::Advance,
                D1,
                D1,
                9,
            ),
            (
                "moved there by it",
                open(),
                Rewritten(D1 + HOUR, false),
                Keep,
                Ask::Advance,
                D1 + HOUR,
                D1 + HOUR,
                9,
            ),
            (
                "reopened here",
                reopened.clone(),
                Open(D1, 9),
                Keep,
                Ask::Advance,
                D1 - DAY,
                D1 - DAY,
                10,
            ),
            (
                "and put back",
                reopened.clone(),
                Open(D1 - DAY, 10),
                Keep,
                Ask::Nothing,
                D1 - DAY,
                D1 - DAY,
                10,
            ),
            (
                "ticked on since",
                reopened,
                Open(D2, 8),
                Complete,
                Ask::Nothing,
                D2,
                D2,
                8,
            ),
        ] {
            let known = series("FREQ=DAILY", D1, Some(9));
            let t = turn(&known, &side(D1, false), &ours, entry);
            assert_eq!((t.act, t.ask, t.over), (act, ask, false), "{case}");
            let at = t.series.expect(case);
            assert_eq!(
                (t.due, at.slot, at.left),
                (Some(due), slot, Some(left)),
                "{case}"
            );
            assert_eq!(t.rule, None, "{case}");
        }
    }

    #[test]
    fn a_date_moved_there_gives_none_again_that_is_done_here() {
        // 2026-09-01 is a Tuesday: D1 to D4 are its days, by the day and by the hour.
        for (rule, to, next) in [
            ("FREQ=DAILY", D1 + HOUR, D4 + HOUR),
            ("FREQ=DAILY;BYDAY=TU,WE,TH,FR", D1 + HOUR, D4),
            ("FREQ=DAILY;BYDAY=TU,WE,TH,FR", D2 + HOUR, D4),
        ] {
            let known = series(rule, D1, None);
            let ours = ticked(&[D1, D2, D3], Some(D4));
            let mut now = series(rule, to, None);
            now.row = None;
            let base = side(D1, false);
            let known = Known {
                series: &known,
                base: &base,
                is_new: false,
            };
            let theirs = Theirs {
                side: &side(to, false),
                series: Some(&now),
                closed_early: false,
                drops_rules: false,
                done_at: None,
            };
            let t = judge(&known, &ours, &theirs, NOW, BERLIN).unwrap();
            assert_eq!(
                (t.act, t.ask, t.due),
                (Act::Keep, Ask::Advance, Some(next)),
                "{rule} {to}"
            );
        }
    }

    #[test]
    fn the_last_date_ends_it() {
        let one = series("FREQ=DAILY", D1, Some(1));
        for (case, ours, entry, act, ask) in [
            // engram does not count, and armed one more.
            (
                "here",
                ticked(&[D1], Some(D3)),
                Entry::Open(D1, 1),
                Act::TakeBack,
                Ask::Finish,
            ),
            (
                "nothing armed",
                ticked(&[D1], None),
                Entry::Open(D1, 1),
                Act::Keep,
                Ask::Finish,
            ),
            (
                "there",
                open(),
                Entry::Over(D1),
                Act::Complete,
                Ask::Nothing,
            ),
            (
                "both",
                ticked(&[D1], Some(D3)),
                Entry::Over(D1),
                Act::TakeBack,
                Ask::Nothing,
            ),
            (
                "by the tablet",
                open(),
                Entry::Rewritten(D1, true),
                Act::Complete,
                Ask::Finish,
            ),
        ] {
            let t = turn(&one, &side(D1, false), &ours, entry);
            assert_eq!((t.act, t.ask, t.over), (act, ask, true), "{case}");
            // For an undo.
            let at = t.series.expect(case);
            assert_eq!((at.slot, at.left), (D1, Some(1)), "{case}");
        }
        // Ended before.
        for (case, ours, entry, act, ask, over) in [
            (
                "still",
                ticked(&[D1], None),
                Entry::Over(D1),
                Act::Keep,
                Ask::Nothing,
                true,
            ),
            (
                "opened here",
                open(),
                Entry::Over(D1),
                Act::Keep,
                Ask::Advance,
                false,
            ),
            (
                "opened there",
                ticked(&[D1], None),
                Entry::Open(D1, 1),
                Act::Reopen,
                Ask::Nothing,
                false,
            ),
        ] {
            let t = turn(&one, &side(D1, true), &ours, entry);
            assert_eq!((t.act, t.ask, t.over), (act, ask, over), "{case}");
            assert_eq!(t.series.expect(case).left, Some(1), "{case}");
        }
    }

    #[test]
    fn a_rule_taken_away_there_ends_the_repetition() {
        let known = series("FREQ=DAILY", D1, None);
        for (case, ours, entry, act, due) in [
            ("open", open(), D1, Act::Keep, D1),
            ("moved too", open(), D1 + HOUR, Act::Keep, D1 + HOUR),
            // What is left there is the date done here.
            (
                "ticked here",
                ticked(&[D1], Some(D3)),
                D1,
                Act::TakeBack,
                D1,
            ),
            (
                "ticked and moved",
                ticked(&[D1], Some(D3)),
                D2,
                Act::Keep,
                D2,
            ),
        ] {
            let t = turn(&known, &side(D1, false), &ours, Entry::Ended(entry));
            assert_eq!((t.act, t.ask), (act, Ask::Nothing), "{case}");
            assert_eq!(
                (t.series, t.due, t.over),
                (None, Some(due), false),
                "{case}"
            );
        }
    }

    #[test]
    fn a_rule_changed_on_either_side_goes_over() {
        let known = series("FREQ=DAILY", D1, None);
        let restated = |rule: Option<&str>| Ours {
            open: Some(Row {
                moved: true,
                rule: rule.map(str::to_owned),
                ..row(D1)
            }),
            ..open()
        };
        let base = side(D1, false);
        let new = series("FREQ=WEEKLY", D1, None);
        let judge = |ours: &Ours, now: &Series| {
            let known = Known {
                series: &known,
                base: &base,
                is_new: false,
            };
            let theirs = Theirs {
                side: &base,
                series: Some(now),
                closed_early: false,
                drops_rules: false,
                done_at: None,
            };
            super::judge(&known, ours, &theirs, NOW, BERLIN).unwrap()
        };
        let there = judge(&open(), &new);
        assert_eq!(
            (there.asks(), there.series.unwrap().rule),
            (false, "FREQ=WEEKLY".into())
        );
        let here = judge(&restated(Some("FREQ=MONTHLY;COUNT=3")), &known);
        assert_eq!(here.rule, Some(Some("FREQ=MONTHLY;COUNT=3".into())));
        let at = here.series.unwrap();
        assert_eq!((at.rule.as_str(), at.left), ("FREQ=MONTHLY", Some(3)));
        let off = judge(&restated(None), &known);
        assert_eq!((off.rule, off.series), (Some(None), None));
        // The server's wins, and the same rule in other words is none.
        assert_eq!(judge(&restated(Some("FREQ=MONTHLY")), &new).rule, None);
        let same = judge(&restated(Some("INTERVAL=1;FREQ=DAILY")), &known);
        assert_eq!(same.rule, None);
    }

    /// Between a move past the next date and the next tick, the entry counts one date too many.
    #[test]
    fn the_link_counts_where_a_date_was_moved_past_others() {
        let known = Series {
            left: Some(3),
            lines: vec![
                "DUE;TZID=Europe/Berlin:20260910T090000".into(),
                "RRULE:FREQ=WEEKLY;BYDAY=TU;COUNT=4".into(),
            ],
            ..series("FREQ=WEEKLY;BYDAY=TU", D1 + 7 * DAY, None)
        };
        let base = side(D1 + 9 * DAY, false);
        let left = |entry| turn(&known, &base, &open(), entry).series.unwrap().left;
        let here = |ours: &Ours| {
            let same = Entry::Open(D1 + 9 * DAY, 4);
            turn(&known, &base, ours, same).series.unwrap().left
        };
        let mut still = open();
        still.open = Some(Row {
            date: Some(known.slot),
            due: base.due,
            ..row(D1)
        });
        assert_eq!(here(&still), Some(3));
        assert_eq!(left(Entry::Open(D1 + 14 * DAY, 3)), Some(2), "ticked there");
        assert_eq!(
            left(Entry::Open(D1 + 14 * DAY, 9)),
            Some(9),
            "counted anew there"
        );
        let after = ticked(&[known.slot], Some(D1 + 14 * DAY));
        assert_eq!(here(&after), Some(2), "ticked here");
    }
}
