//! To-dos that repeat on the server, ticked by every app, and passes stopped anywhere.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use super::*;
use crate::core::zones;
use crate::todo_sync::Series;
use crate::todo_sync::ical::Todo;

pub(super) const BERLIN: &TimeZone = zones::BERLIN;

/// Tuesdays from 2026-09-29 on, across the change of the clocks on 25 October.
pub(super) const PLANTS: &[&str] = &[
    "SUMMARY:Water the plants",
    "DESCRIPTION:The fern first",
    "LOCATION:Balcony",
    "DTSTART;TZID=Europe/Berlin:20260929T080000",
    "DUE;TZID=Europe/Berlin:20260929T090000",
    "RRULE:FREQ=WEEKLY;COUNT=10",
];

/// The `n`th of those dues, from 0.
pub(super) fn week(n: i64) -> i64 {
    at("2026-09-29T09:00:00", n * 7)
}

/// That time in Berlin, so many days later.
pub(super) fn at(local: &str, days: i64) -> i64 {
    let local: jiff::civil::DateTime = local.parse().unwrap();
    let local = local + jiff::SignedDuration::from_hours(24 * days);
    zones::earliest(local, BERLIN).unwrap()
}

/// Ways the date that is open gets ticked.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum App {
    Engram,
    /// Moves the entry to its next date.
    Mover,
    /// Completes the entry as a whole.
    Closer,
    /// Adds a completed exception.
    Excepter,
    /// The BOOX calendar: writes the entry anew, without its rule.
    Tablet,
}

impl World {
    pub(super) async fn series(lines: &[&str]) -> World {
        let w = world().await;
        w.put("s1", lines);
        assert_eq!(w.pass().await.written, 1);
        w.is_quiet("arrived").await;
        w
    }

    /// One whose first date was ticked by exception before engram knew it: the entry stays there.
    async fn behind(lines: &[&str]) -> World {
        let w = world().await;
        w.put("s1", lines);
        w.except("20260929", "STATUS:COMPLETED");
        assert_eq!(w.pass().await.written, 1);
        w.is_quiet("arrived").await;
        assert_eq!(plain(&w.ics()).due, Some(week(0)));
        w
    }

    /// The date that starts on `day` gets a VTODO of its own.
    pub(super) fn except(&self, day: &str, line: &str) {
        let ics = self.ics();
        let id = match ics.contains("VALUE=DATE") {
            true => format!(";VALUE=DATE:{day}"),
            false => format!(";TZID=Europe/Berlin:{day}T080000"),
        };
        let one = format!(
            "BEGIN:VTODO\r\nUID:s1\r\nRECURRENCE-ID{id}\r\n{line}\r\nEND:VTODO\r\nEND:VCALENDAR"
        );
        self.set(&ics.replace("END:VCALENDAR", &one));
    }

    pub(super) fn ics(&self) -> String {
        self.nc.get("tasks", "s1").unwrap()
    }

    pub(super) fn todo(&self) -> Todo {
        ical::read(&self.ics(), BERLIN).unwrap()
    }

    pub(super) fn set(&self, ics: &str) {
        self.nc.put("tasks", "s1", ics);
    }

    /// The open reminders on the to-do's note.
    pub(super) async fn standing(&self) -> Moment {
        let open = self.open().await;
        assert_eq!(open.len(), 1, "{open:?}");
        let aid = self.link().await.artifact_id;
        let m = self.core.store.open_due_for_artifact(&aid).await.unwrap();
        m.unwrap()
    }

    pub(super) async fn finished(&self) -> usize {
        let l = self.link().await;
        let dates = self.core.store.finished_dates(&l.moment_id, &l.moment_id);
        dates.await.unwrap().len()
    }

    pub(super) async fn tick(&self, by: App) {
        let (ics, todo) = (self.ics(), self.todo());
        match by {
            App::Engram => {
                let m = self.standing().await;
                assert!(self.core.complete_moment(&m.id).await.unwrap());
            }
            App::Mover => {
                let s = todo.series.unwrap();
                let zone = ical::zone_of(&s, BERLIN);
                let from = Series {
                    slot: todo.side.due.unwrap(),
                    ..s
                };
                let next = from.after(0, &zone);
                let (to, left) = next.map_or((None, None), |n| (Some(n.slot), n.left));
                self.set(&ical::advance(&ics, to, left, None, BERLIN, NOW).unwrap());
            }
            App::Closer => self.set(&ical::edit(&ics, &done(true), BERLIN, NOW).unwrap()),
            App::Excepter => {
                let id = todo.series.unwrap().slot;
                // By its start, an hour before.
                let id = zones::local_in(id - 3_600, BERLIN).unwrap();
                let id = id.strftime("%Y%m%dT%H%M%S");
                let one = format!(
                    "BEGIN:VTODO\r\nUID:s1\r\nSUMMARY:{}\r\n\
                     RECURRENCE-ID;TZID=Europe/Berlin:{id}\r\nSTATUS:COMPLETED\r\nEND:VTODO\r\n\
                     END:VCALENDAR",
                    todo.side.title
                );
                self.set(&ics.replace("END:VCALENDAR", &one));
            }
            App::Tablet => self.set(&tablet(&plain(&ics), Some(self.core.clock.now()), BERLIN)),
        }
    }
}

/// The to-do as an app reads it that knows neither rules nor exceptions.
fn plain(ics: &str) -> Side {
    let end = ics.find("END:VTODO").unwrap();
    let lines = ics[..end].split_inclusive("\r\n");
    let kept = lines.filter(|l| !l.starts_with("RRULE") && !l.starts_with("EXDATE"));
    let one = kept.collect::<String>() + "END:VTODO\r\nEND:VCALENDAR\r\n";
    ical::read(&one, BERLIN).unwrap().side
}

/// What the BOOX calendar leaves of an entry: a timed due in its own zone, whatever that had been.
fn tablet(side: &Side, ticked: Option<i64>, zone: &TimeZone) -> String {
    let due = |tz| zones::local_in(side.due.unwrap(), tz).unwrap();
    let due = match side.all_day {
        true => format!("VALUE=DATE:{}", due(BERLIN).strftime("%Y%m%d")),
        false => {
            let due = due(zone).strftime("%Y%m%dT%H%M%S");
            format!("TZID={}:{due}", zones::name_of(zone))
        }
    };
    let state = match ticked {
        Some(at) => format!("COMPLETED:{}", crate::web::dav::ical::utc(at)),
        None => "STATUS:NEEDS-ACTION".into(),
    };
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//com.onyx.mail//iCal4j//EN\r\nBEGIN:VTODO\r\n\
         UID:s1\r\nSUMMARY:{}\r\nDESCRIPTION:{}\r\nDUE;{due}\r\n{state}\r\n\
         END:VTODO\r\nEND:VCALENDAR\r\n",
        side.title, side.description,
    )
}

#[tokio::test]
async fn a_repeating_todo_comes_in_as_one_repeating_reminder() {
    let w = World::series(PLANTS).await;
    let m = w.standing().await;
    assert_eq!((m.at, m.slot), (Some(week(0)), None));
    assert_eq!(m.rule.as_deref(), Some("FREQ=WEEKLY"));
    assert_eq!(w.writes(), 0);
    let s = w.link().await.series.unwrap();
    assert_eq!((s.slot, s.left, s.row), (week(0), Some(10), Some(m.id)));
    // One completed as a whole before anybody synced it is not brought back to life.
    w.nc.put("tasks", "old", &w.ics().replace("UID:s1", "UID:old"));
    let old = w.nc.get("tasks", "old").unwrap();
    let old = ical::edit(&old, &done(true), BERLIN, NOW).unwrap();
    w.nc.put("tasks", "old", &old);
    assert_eq!(w.pass().await, Outcome::default());
    assert_eq!(w.nc.get("tasks", "old").unwrap(), old);
    assert_eq!(w.open().await.len(), 1);
    assert_eq!(w.seen().await[0].why, Why::Done);
    w.is_quiet("one of two").await;
}

#[tokio::test]
async fn every_app_ticks_in_turn() {
    use App::*;
    let mut w = World::series(PLANTS).await;
    let apps = [
        Mover, Excepter, Tablet, Engram, Closer, Excepter, Engram, Tablet, Mover,
    ];
    for (n, app) in (1..).zip(apps) {
        let case = format!("{n}: {app:?}");
        w.core.clock = Clock::Fixed(week(n - 1));
        w.tick(app).await;
        let plan = w.plan().await.unwrap();
        assert!(plan.removed_here().is_empty() && plan.removed_there().is_empty());
        assert_eq!(w.apply(plan).await.unwrap().written, 1, "{case}");
        w.is_quiet(&case).await;

        let m = w.standing().await;
        assert_eq!(m.at, Some(week(n)), "{case}: 09:00 stays 09:00");
        assert_eq!(w.finished().await as i64, n, "{case}");
        let t = w.todo();
        assert_eq!((t.side.due, t.side.done), (Some(week(n)), false), "{case}");
        assert_eq!(plain(&w.ics()).due, Some(week(n)), "{case}: in every app");
        assert!(!t.closed_early, "{case}");
        let s = t.series.unwrap();
        assert_eq!((s.slot, s.left), (week(n), Some(10 - n as u32)), "{case}");
        assert_eq!(t.side.title, "Water the plants", "{case}");
        assert!(w.ics().contains("DUE;TZID=Europe/Berlin:"), "{case}");
        let l = w.link().await;
        let s = l.series.unwrap();
        assert_eq!((s.slot, s.left), (week(n), Some(10 - n as u32)), "{case}");
        assert_eq!((l.moment_id, s.row), (m.id.clone(), Some(m.id)), "{case}");
    }
}

#[tokio::test]
async fn after_the_last_date_nothing_is_armed_and_an_undo_opens_it() {
    use App::*;
    for app in [Engram, Mover, Closer, Excepter, Tablet] {
        let case = format!("{app:?}");
        let w = World::series(&[&PLANTS[..5], &["RRULE:FREQ=WEEKLY;COUNT=2"]].concat()).await;
        w.tick(Mover).await;
        w.pass().await;
        let last = w.standing().await;
        w.tick(app).await;
        w.pass().await;
        assert!(w.open().await.is_empty(), "{case}");
        assert_eq!(w.finished().await, 2, "{case}");
        assert!(w.todo().side.done, "{case}");
        let l = w.link().await;
        assert!(l.base.done && l.moment_id == last.id, "{case}");
        w.is_quiet(&case).await;

        w.core.uncomplete_moment(&last.id).await.unwrap();
        w.pass().await;
        let t = w.todo();
        assert_eq!((t.side.due, t.side.done), (Some(week(1)), false), "{case}");
        assert_eq!(t.series.unwrap().left, Some(1), "{case}");
        assert_eq!(w.standing().await.id, last.id, "{case}");
        w.is_quiet(&case).await;

        // And opened there.
        w.tick(Engram).await;
        w.pass().await;
        w.is_quiet(&case).await;
        w.set(&ical::edit(&w.ics(), &done(false), BERLIN, NOW).unwrap());
        w.pass().await;
        if app != Excepter {
            assert_eq!(w.standing().await.at, Some(week(1)), "{case}");
        }
        w.is_quiet(&case).await;
    }
}

#[tokio::test]
async fn both_sides_tick_the_same_date_between_two_passes() {
    use App::*;
    for app in [Mover, Closer, Excepter, Tablet] {
        let case = format!("{app:?}");
        let w = World::series(PLANTS).await;
        w.tick(app).await;
        w.tick(Engram).await;
        w.pass().await;
        w.is_quiet(&case).await;
        assert_eq!(w.standing().await.at, Some(week(1)), "{case}");
        assert_eq!(w.finished().await, 1, "{case}");
        let t = w.todo();
        assert_eq!(t.side.due, Some(week(1)), "{case}");
        assert_eq!(t.series.unwrap().left, Some(9), "{case}");
    }
}

#[tokio::test]
async fn several_dates_ticked_here_are_as_many_there() {
    let w = World::series(PLANTS).await;
    for _ in 0..3 {
        w.tick(App::Engram).await;
    }
    w.tick(App::Mover).await;
    w.pass().await;
    w.is_quiet("three").await;
    assert_eq!(w.standing().await.at, Some(week(3)));
    let s = w.todo().series.unwrap();
    assert_eq!((s.slot, s.left), (week(3), Some(7)));
}

/// Of months nobody ticked there is one reminder, and it goes on ahead of now.
#[tokio::test]
async fn a_daily_todo_nobody_ticked_for_months_is_one_reminder() {
    for app in [App::Engram, App::Closer, App::Tablet] {
        let w = World::series(&[
            "SUMMARY:Vitamins",
            "DUE;TZID=Europe/Berlin:20260301T180000",
            "RRULE:FREQ=DAILY",
        ])
        .await;
        assert_eq!(w.standing().await.at, Some(at("2026-03-01T18:00:00", 0)));
        w.tick(app).await;
        w.pass().await;
        let next = at("2026-08-21T18:00:00", 0);
        assert_eq!(w.standing().await.at, Some(next), "{app:?}");
        assert_eq!(w.there("s1").due, Some(next));
        assert_eq!(w.finished().await, 1);
        w.is_quiet("one").await;
    }
}

#[tokio::test]
async fn nine_o_clock_stays_nine_o_clock() {
    let berlin = |day: u32| at("2026-10-01T09:00:00", i64::from(day) - 1);
    for (lines, before, after) in [
        (
            ["DUE;TZID=Europe/Berlin:20261024T090000", "X-A:1"],
            berlin(24),
            berlin(25),
        ),
        (["DUE:20261024T090000", "X-A:1"], berlin(24), berlin(25)),
        (["DUE;VALUE=DATE:20261024", "X-A:1"], berlin(24), berlin(25)),
        (
            ["DTSTART;VALUE=DATE:20261024", "DUE;VALUE=DATE:20261024"],
            berlin(24),
            berlin(25),
        ),
        // Written in UTC, it repeats by that clock, in every app.
        (
            ["DUE:20261024T070000Z", "X-A:1"],
            berlin(24),
            berlin(25) - HOUR,
        ),
    ] {
        for app in [App::Engram, App::Mover, App::Closer, App::Tablet] {
            let case = format!("{} by {app:?}", lines[0]);
            let all = [&["SUMMARY:Vitamins"], &lines[..], &["RRULE:FREQ=DAILY"]].concat();
            let w = World::series(&all).await;
            assert_eq!(w.standing().await.at, Some(before), "{case}");
            w.tick(app).await;
            w.pass().await;
            assert_eq!(w.standing().await.at, Some(after), "{case}");
            assert_eq!(w.there("s1").due, Some(after), "{case}");
            w.is_quiet(&case).await;
        }
    }
}

/// An hour the clocks skip on one day is not lost for the days after.
#[tokio::test]
async fn an_hour_skipped_once_comes_back() {
    let w = World::series(&[
        "SUMMARY:Vitamins",
        "DUE;TZID=Europe/Berlin:20270327T023000",
        "RRULE:FREQ=DAILY",
    ])
    .await;
    for app in [App::Engram, App::Engram, App::Mover, App::Engram] {
        w.tick(app).await;
        w.pass().await;
        w.is_quiet("ticked").await;
    }
    let due = w.standing().await.at;
    assert_eq!(due, Some(at("2027-03-31T02:30:00", 0)));
    assert_eq!(w.there("s1").due, due);
}

#[tokio::test]
async fn an_undo_puts_the_date_back_unless_the_entry_went_on() {
    for app in [App::Engram, App::Mover, App::Excepter, App::Tablet] {
        for goes_on in [false, true] {
            let case = format!("{app:?}, went on: {goes_on}");
            let w = World::series(PLANTS).await;
            let first = w.standing().await;
            w.tick(app).await;
            w.pass().await;
            if goes_on {
                w.tick(App::Mover).await;
            }
            w.core.uncomplete_moment(&first.id).await.unwrap();
            w.pass().await;
            w.is_quiet(&case).await;
            let (n, left) = if goes_on { (2, 8) } else { (0, 10) };
            let m = w.standing().await;
            assert_eq!(m.at, Some(week(n)), "{case}");
            assert_eq!(m.id == first.id, !goes_on, "{case}");
            let s = w.todo().series.unwrap();
            assert_eq!((s.slot, s.left), (week(n), Some(left)), "{case}");
        }
    }
    // Before any pass saw the tick, nothing is to be done.
    let w = World::series(PLANTS).await;
    let first = w.standing().await;
    w.tick(App::Engram).await;
    w.core.uncomplete_moment(&first.id).await.unwrap();
    w.is_quiet("undone at once").await;
}

#[tokio::test]
async fn a_moved_date_is_ticked_on_either_side() {
    const NAMED: &[&str] = &[
        "SUMMARY:Bins",
        "DUE;TZID=Europe/Berlin:20260929T090000",
        "RRULE:FREQ=WEEKLY;BYDAY=TU;COUNT=10",
    ];
    let due = |to| Change {
        due: Some(Some(to)),
        ..Change::default()
    };
    for (lines, to, next, left) in [
        // To the day before: "every Tuesday" goes on, "every week" goes along.
        (NAMED, week(0) - DAY, week(1), 9),
        (PLANTS, week(0) - DAY, week(1) - DAY, 9),
        // Past the next one, and onto its day at an earlier hour.
        (NAMED, week(1) + 2 * DAY, week(2), 8),
        (NAMED, week(1) - HOUR, week(2), 8),
    ] {
        for moved_here in [true, false] {
            for app in [App::Engram, App::Closer, App::Tablet] {
                let case = format!("{to} {moved_here} {app:?}");
                let w = World::series(lines).await;
                if moved_here {
                    let m = w.standing().await;
                    let rule = m.rule.as_deref();
                    let edit = w.core.edit_reminder(&m.artifact_id, to, &m.tz, rule);
                    edit.await.unwrap();
                } else {
                    w.set(&ical::edit(&w.ics(), &due(to), BERLIN, NOW).unwrap());
                }
                w.pass().await;
                w.is_quiet(&case).await;
                assert_eq!(w.standing().await.at, Some(to), "{case}");
                assert_eq!(w.there("s1").due, Some(to), "{case}");
                assert_eq!(w.finished().await, 0, "{case}: moved, not done");

                w.tick(app).await;
                w.pass().await;
                w.is_quiet(&case).await;
                assert_eq!(w.standing().await.at, Some(next), "{case}");
                let t = w.todo();
                assert_eq!(t.side.due, Some(next), "{case}");
                assert_eq!(t.series.unwrap().left, Some(left), "{case}");
                assert_eq!(w.finished().await, 1, "{case}");
            }
        }
    }
}

#[tokio::test]
async fn a_snooze_puts_off_the_one_date() {
    let w = World::series(PLANTS).await;
    let m = w.standing().await;
    let until = week(0) + 5 * HOUR;
    assert!(w.core.store.snooze(&m.id, until).await.unwrap());
    w.pass().await;
    assert_eq!(w.there("s1").due, Some(until));
    w.is_quiet("snoozed").await;
    w.tick(App::Engram).await;
    w.pass().await;
    assert_eq!(w.there("s1").due, Some(week(1)));
    assert_eq!(w.standing().await.at, Some(week(1)));
    w.is_quiet("ticked").await;
}

/// engram knows nothing of dates left out, and armed one of them.
#[tokio::test]
async fn a_date_left_out_is_stepped_over() {
    let lines = [PLANTS, &["EXDATE;TZID=Europe/Berlin:20261006T080000"]].concat();
    for app in [App::Engram, App::Closer, App::Tablet, App::Excepter] {
        let case = format!("{app:?}");
        let w = World::series(&lines).await;
        let first = w.standing().await;
        w.tick(app).await;
        w.pass().await;
        w.is_quiet(&case).await;
        assert_eq!(w.standing().await.at, Some(week(2)), "{case}");
        let t = w.todo();
        assert_eq!(t.side.due, Some(week(2)), "{case}");
        assert_eq!(t.series.unwrap().left, Some(8), "{case}");
        w.core.uncomplete_moment(&first.id).await.unwrap();
        w.pass().await;
        w.is_quiet(&case).await;
        assert_eq!(w.standing().await.id, first.id, "{case}");
        assert_eq!(w.there("s1").due, Some(week(0)), "{case}");
    }
    // All that is left is left out.
    let last = [&PLANTS[..5], &["RRULE:FREQ=WEEKLY;COUNT=2", lines[6]]].concat();
    let w = World::series(&last).await;
    w.tick(App::Engram).await;
    w.pass().await;
    w.is_quiet("the last").await;
    assert!(w.todo().side.done && w.open().await.is_empty());
}

#[tokio::test]
async fn a_rule_changes_on_either_side() {
    let w = World::series(PLANTS).await;
    w.set(
        &w.ics()
            .replace("FREQ=WEEKLY;COUNT=10", "FREQ=DAILY;COUNT=4"),
    );
    w.pass().await;
    w.is_quiet("there").await;
    let m = w.standing().await;
    assert_eq!(m.rule.as_deref(), Some("FREQ=DAILY"));
    assert_eq!(w.link().await.series.unwrap().left, Some(4));

    let edit = |rule| {
        w.core
            .edit_reminder(&m.artifact_id, week(0), "Europe/Berlin", rule)
    };
    edit(Some("FREQ=MONTHLY;COUNT=3")).await.unwrap();
    w.pass().await;
    w.is_quiet("here").await;
    assert!(
        w.ics().contains("RRULE:FREQ=MONTHLY;COUNT=3\r\n"),
        "{}",
        w.ics()
    );
    w.tick(App::Engram).await;
    w.pass().await;
    let next = at("2026-10-29T09:00:00", 0);
    assert_eq!(w.standing().await.at, Some(next));
    assert_eq!(w.todo().series.unwrap().left, Some(2));

    // Taken away here, and the entry stays as a single one.
    let m = w.standing().await;
    let off = w
        .core
        .edit_reminder(&m.artifact_id, next, "Europe/Berlin", None);
    off.await.unwrap();
    w.pass().await;
    w.is_quiet("off").await;
    assert!(!w.ics().contains("RRULE") && w.ics().contains("LOCATION:Balcony"));
    assert_eq!(w.link().await.series, None);
    w.tick(App::Engram).await;
    w.pass().await;
    assert!(w.there("s1").done && w.open().await.is_empty());
    w.is_quiet("done").await;
}

#[tokio::test]
async fn a_rule_taken_away_there_ends_the_repetition_and_not_the_todo() {
    for ticked in [false, true] {
        let w = World::series(PLANTS).await;
        if ticked {
            w.tick(App::Engram).await;
        }
        w.set(&w.ics().replace("RRULE:FREQ=WEEKLY;COUNT=10\r\n", ""));
        w.pass().await;
        w.pass().await;
        w.is_quiet("ended").await;
        assert!(!w.ics().contains("RRULE"));
        assert_eq!(w.link().await.series, None);
        assert_eq!(w.there("s1").done, ticked);
        if ticked {
            assert!(w.open().await.is_empty());
        } else {
            let m = w.standing().await;
            assert_eq!((m.at, m.rule), (Some(week(0)), None));
        }
    }
}

#[tokio::test]
async fn an_edit_on_the_tablet_leaves_the_rule_standing() {
    let w = World::series(PLANTS).await;
    let mut side = w.there("s1");
    side.title = "Water the fern".into();
    side.due = Some(week(0) + HOUR);
    w.set(&tablet(&side, None, BERLIN));
    w.pass().await;
    w.is_quiet("edited").await;
    assert_eq!(
        w.open().await,
        [("Water the fern".into(), Some(week(0) + HOUR))]
    );
    let t = w.todo();
    assert_eq!(
        (t.side.title.as_str(), t.side.due),
        ("Water the fern", side.due)
    );
    assert!(w.ics().contains("RRULE:FREQ=WEEKLY;COUNT=10\r\n"));
    assert!(!t.drops_rules, "or a rule taken away later would come back");
}

/// The entry stays at its first date while exceptions tick it, and the BOOX calendar sees no more
/// than that one.
#[tokio::test]
async fn the_tablet_writes_a_date_that_has_passed() {
    let named = |rule: &'static str| [&PLANTS[..5], &[rule]].concat();
    let left_out = [PLANTS, &["EXDATE;TZID=Europe/Berlin:20260929T080000"]].concat();
    let days = vec![
        "SUMMARY:Water the plants",
        "DUE;VALUE=DATE:20260929",
        "RRULE:FREQ=WEEKLY;COUNT=10",
    ];
    for (lines, is_ticked, left) in [
        (PLANTS.to_vec(), true, Some(9)),
        (named("RRULE:FREQ=WEEKLY;BYDAY=TU;COUNT=10"), true, Some(9)),
        (named("RRULE:FREQ=WEEKLY;BYDAY=TU"), true, None),
        (left_out, false, Some(9)),
        (days, true, Some(9)),
    ] {
        for zone in [BERLIN, &zones::named("America/New_York").unwrap()] {
            for act in [
                "rename",
                "tick before its day",
                "read late",
                "tick on its day",
                "both",
            ] {
                let case = format!("{lines:?} {} {act}", zones::name_of(zone));
                let mut w = match is_ticked {
                    true => World::behind(&lines).await,
                    false => World::series(&lines).await,
                };
                w.is_quiet(&case).await;
                let (first, done) = (w.standing().await, w.finished().await);
                assert_eq!(first.at, Some(week(1)), "{case}");

                let mut side = plain(&w.ics());
                assert_eq!(side.due, Some(week(0)), "{case}: the entry stays there");
                if act == "rename" {
                    side.title = "Water the fern".into();
                }
                if act == "tick on its day" {
                    w.core.clock = Clock::Fixed(week(1) - 2 * HOUR);
                }
                if act == "both" {
                    w.tick(App::Engram).await;
                }
                let ticked = (act != "rename" && act != "both").then(|| w.core.clock.now());
                w.set(&tablet(&side, ticked, zone));
                if act == "read late" {
                    w.core.clock = Clock::Fixed(week(1) + HOUR);
                }
                w.pass().await;
                w.is_quiet(&case).await;

                let n = i64::from(matches!(act, "tick on its day" | "both"));
                let m = w.standing().await;
                assert_eq!(m.at, Some(week(1 + n)), "{case}");
                assert_eq!(m.id == first.id, n == 0, "{case}");
                assert_eq!(w.finished().await as i64, done as i64 + n, "{case}");
                let t = w.todo();
                assert_eq!((t.side.due, t.side.done), (m.at, false), "{case}");
                assert_eq!(t.side.all_day, side.all_day, "{case}");
                assert_eq!(t.side.title, side.title, "{case}");
                let left = left.map(|left| left - n as u32);
                assert_eq!(t.series.unwrap().left, left, "{case}");
                assert_eq!(w.link().await.series.unwrap().left, left, "{case}");
            }
        }
    }
}

/// Apps that know no exceptions see the entry alone, so it goes on to the open date itself.
#[tokio::test]
async fn an_entry_goes_on_past_the_dates_ticked_by_exception() {
    let with = |rule: &'static str| [&PLANTS[..5], &[rule]].concat();
    let days = vec![
        PLANTS[0],
        "DTSTART;VALUE=DATE:20260929",
        "DUE;VALUE=DATE:20260929",
        PLANTS[5],
    ];
    let out = [PLANTS, &["EXDATE;TZID=Europe/Berlin:20261006T080000"]].concat();
    let out_first = [PLANTS, &["EXDATE;TZID=Europe/Berlin:20260929T080000"]].concat();
    let done = "STATUS:COMPLETED";
    for (lines, ticked, n, left) in [
        (PLANTS.to_vec(), vec![("20260929", done)], 1, Some(9)),
        (
            PLANTS.to_vec(),
            vec![("20260929", "STATUS:CANCELLED")],
            1,
            Some(9),
        ),
        (
            PLANTS.to_vec(),
            vec![("20260929", done), ("20261006", done), ("20261013", done)],
            3,
            Some(7),
        ),
        (
            with("RRULE:FREQ=WEEKLY;BYDAY=TU;COUNT=10"),
            vec![("20260929", done)],
            1,
            Some(9),
        ),
        (
            with("RRULE:FREQ=WEEKLY;UNTIL=20261110T220000Z"),
            vec![("20260929", done)],
            1,
            None,
        ),
        (out, vec![("20260929", done)], 2, Some(8)),
        (out_first, vec![("20261006", done)], 2, Some(8)),
        (days, vec![("20260929", done)], 1, Some(9)),
    ] {
        for is_writable in [true, false] {
            let case = format!("{lines:?} {ticked:?} {is_writable}");
            let w = World::series(&lines).await;
            let is_day = plain(&w.ics()).all_day;
            for (day, line) in &ticked {
                w.except(day, line);
            }
            let href = w.link().await.href;
            if !is_writable {
                w.nc.refuse_writes(&href);
            }
            let out = w.pass().await;
            assert_eq!(out.refused, usize::from(!is_writable), "{case}");
            w.is_quiet(&case).await;
            let m = w.standing().await;
            assert_eq!(m.at, Some(week(n)), "{case}");
            assert_eq!(w.finished().await, 1, "{case}");
            if !is_writable {
                assert_eq!(plain(&w.ics()).due, Some(week(0)), "{case}");
                // Changed there once more, and writable: now it goes over.
                w.nc.accept(&href);
                w.set(
                    &w.ics()
                        .replace("SUMMARY:Water the plants", "SUMMARY:Water them"),
                );
                w.pass().await;
                w.is_quiet(&case).await;
                assert_eq!(w.standing().await.id, m.id, "{case}");
            }
            let own = plain(&w.ics());
            assert_eq!((own.due, own.all_day), (Some(week(n)), is_day), "{case}");
            let ids = w.ics().matches("RECURRENCE-ID").count();
            assert_eq!(ids, ticked.len(), "{case}: they stay");
            assert_eq!(w.todo().series.unwrap().left, left, "{case}");

            // Taken back there, the tick is over all the same.
            w.set(&w.ics().replace(ticked[0].1, "STATUS:NEEDS-ACTION"));
            w.pass().await;
            w.is_quiet(&case).await;
            assert_eq!(w.standing().await.id, m.id, "{case}");
            assert_eq!(w.finished().await, 1, "{case}");

            w.tick(App::Engram).await;
            w.pass().await;
            w.is_quiet(&case).await;
            assert_eq!(w.standing().await.at, Some(week(n + 1)), "{case}");
            assert_eq!(plain(&w.ics()).due, Some(week(n + 1)), "{case}");
            let left = left.map(|left| left - 1);
            assert_eq!(w.todo().series.unwrap().left, left, "{case}");
        }
    }
    // With the last one the entry itself is done.
    for is_writable in [true, false] {
        for rule in ["RRULE:FREQ=WEEKLY;COUNT=1", "RRULE:FREQ=WEEKLY;COUNT=2"] {
            let w = World::series(&with(rule)).await;
            w.except("20260929", done);
            if rule.ends_with('2') {
                w.except("20261006", done);
            }
            if !is_writable {
                w.nc.read_only("tasks");
            }
            w.pass().await;
            w.is_quiet(rule).await;
            assert!(w.open().await.is_empty(), "{rule}");
            assert_eq!(plain(&w.ics()).done, is_writable, "{rule}");
        }
    }
}

/// The BOOX calendar sends what it last saw, however old, over whatever is there by then.
#[tokio::test]
async fn an_old_copy_from_the_tablet_ticks_and_opens_nothing() {
    let named = [&PLANTS[..5], &["RRULE:FREQ=WEEKLY;BYDAY=TU"]].concat();
    let days = [PLANTS[0], PLANTS[1], "DUE;VALUE=DATE:20260929", PLANTS[5]];
    for (lines, left) in [
        (PLANTS.to_vec(), Some(10)),
        (named, None),
        (days.to_vec(), Some(10)),
    ] {
        for app in [App::Engram, App::Mover, App::Excepter] {
            for back in 1..=2 {
                for act in ["tick", "rename", "untick", "tick, and one here"] {
                    let case = format!("{} {app:?} {back} {act}", lines[lines.len() - 1]);
                    let mut w = World::series(&lines).await;
                    let mut old = plain(&w.ics());
                    for n in 0..back {
                        match app {
                            App::Excepter if old.all_day => {
                                w.except(["20260929", "20261006"][n], "STATUS:COMPLETED");
                            }
                            _ => w.tick(app).await,
                        }
                        w.pass().await;
                    }
                    let mut n = i64::try_from(back).unwrap();
                    assert_eq!(w.standing().await.at, Some(week(n)), "{case}");
                    if act.ends_with("here") {
                        w.tick(App::Engram).await;
                        n += 1;
                    }
                    let open = w.standing().await;
                    if act == "rename" {
                        old.title = "Water the fern".into();
                    }
                    w.core.clock = Clock::Fixed(week(n) + HOUR);
                    let ticked = act.starts_with("tick").then(|| w.core.clock.now());
                    w.set(&tablet(
                        &old,
                        ticked,
                        &zones::named("America/New_York").unwrap(),
                    ));
                    w.pass().await;
                    w.is_quiet(&case).await;

                    let m = w.standing().await;
                    assert_eq!((&m.id, m.at), (&open.id, Some(week(n))), "{case}");
                    assert_eq!(w.finished().await as i64, n, "{case}");
                    let own = plain(&w.ics());
                    assert_eq!((own.due, own.done), (Some(week(n)), false), "{case}");
                    assert_eq!(
                        (own.all_day, &own.title),
                        (old.all_day, &old.title),
                        "{case}"
                    );
                    let left = left.map(|left| left - n as u32);
                    assert_eq!(w.todo().series.unwrap().left, left, "{case}");
                    assert_eq!(w.link().await.series.unwrap().left, left, "{case}");
                }
            }
        }
    }
}

/// The same for dates that had no reminder of their own, were moved, or came before the last.
#[tokio::test]
async fn an_old_copy_of_a_date_passed_otherwise_is_one_too() {
    for act in [
        "passed over",
        "moved before",
        "moved since",
        "put off",
        "the end",
    ] {
        for is_ticked in [true, false] {
            let case = format!("{act}, ticked: {is_ticked}");
            let mut w = match act {
                "the end" => {
                    World::series(&[&PLANTS[..5], &["RRULE:FREQ=WEEKLY;COUNT=2"]].concat()).await
                }
                _ => World::series(PLANTS).await,
            };
            let mut old = plain(&w.ics());
            let m = w.standing().await;
            let to = week(0) + DAY;
            match act {
                "passed over" => {
                    for day in ["20260929", "20261006", "20261013"] {
                        w.except(day, "STATUS:COMPLETED");
                    }
                    old.due = Some(week(1));
                }
                "moved before" | "moved since" => {
                    let rule = m.rule.as_deref();
                    let edit = w.core.edit_reminder(&m.artifact_id, to, &m.tz, rule);
                    edit.await.unwrap();
                }
                "put off" => assert!(w.core.store.snooze(&m.id, to).await.unwrap()),
                _ => {}
            }
            w.pass().await;
            if act == "moved before" || act == "put off" {
                old = plain(&w.ics());
                assert_eq!(old.due, Some(to), "{case}");
            }
            let ticks = match act {
                "passed over" => 0,
                "the end" => 2,
                _ => 1,
            };
            for _ in 0..ticks {
                w.tick(App::Engram).await;
                w.pass().await;
            }
            w.is_quiet(&case).await;
            let (open, done) = (w.open().await, w.finished().await);
            let before = w.todo();
            w.core.clock = Clock::Fixed(week(3) + HOUR);
            let ticked = is_ticked.then(|| w.core.clock.now());
            w.set(&tablet(&old, ticked, BERLIN));
            w.pass().await;
            w.is_quiet(&case).await;
            assert_eq!((w.open().await, w.finished().await), (open, done), "{case}");
            assert_eq!(w.todo().side.done, before.side.done, "{case}");
            if act != "the end" {
                assert_eq!(w.todo().side.due, before.side.due, "{case}");
                let left = w.todo().series.unwrap().left;
                assert_eq!(left, before.series.unwrap().left, "{case}");
            }
        }
    }
}

/// Where the server does not let engram put it right, the open date stands in engram all the same.
#[tokio::test]
async fn an_old_copy_engram_may_not_replace_ticks_nothing() {
    for is_ticked in [true, false] {
        let w = World::series(PLANTS).await;
        let old = plain(&w.ics());
        w.tick(App::Engram).await;
        w.pass().await;
        let open = w.standing().await;
        let href = w.link().await.href;
        w.nc.refuse_writes(&href);
        w.set(&tablet(&old, is_ticked.then_some(NOW), BERLIN));
        assert_eq!(w.pass().await.refused, 1);
        w.is_quiet("refused").await;
        assert_eq!(w.standing().await, open);
        w.nc.accept(&href);
        w.tick(App::Engram).await;
        for _ in 0..2 {
            w.pass().await;
        }
        w.is_quiet("taken").await;
        assert_eq!(w.standing().await.at, Some(week(2)));
        assert_eq!(plain(&w.ics()).due, Some(week(2)));
        assert_eq!(w.todo().series.unwrap().left, Some(8));
        assert_eq!(w.finished().await, 2);
    }
}

/// The tablet writes the entry anew over a tick by exception that no pass had seen.
#[tokio::test]
async fn the_tablet_writes_over_a_tick_by_exception() {
    for is_ticked in [true, false] {
        let w = World::series(PLANTS).await;
        w.tick(App::Excepter).await;
        let ticked = is_ticked.then(|| w.core.clock.now());
        w.set(&tablet(&plain(&w.ics()), ticked, BERLIN));
        w.pass().await;
        w.is_quiet("over it").await;
        let n = i64::from(is_ticked);
        assert_eq!(w.standing().await.at, Some(week(n)));
        assert_eq!(plain(&w.ics()).due, Some(week(n)));
        assert_eq!(w.finished().await as i64, n);
    }
}

/// Another day chosen for the rule alone is a person's choice, though the start names the old one.
#[tokio::test]
async fn a_rule_changed_there_without_its_dates_is_not_turned_back() {
    for (lines, old, new) in [
        (
            vec![
                "DTSTART;TZID=Europe/Berlin:20260928T080000",
                "DUE;TZID=Europe/Berlin:20260930T090000",
                "RRULE:FREQ=WEEKLY;BYDAY=MO",
            ],
            "BYDAY=MO",
            "BYDAY=FR",
        ),
        (
            vec![
                "DTSTART;TZID=Europe/Berlin:20261005T080000",
                "DUE;TZID=Europe/Berlin:20261007T090000",
                "RRULE:FREQ=MONTHLY;BYMONTHDAY=5",
            ],
            "BYMONTHDAY=5",
            "BYMONTHDAY=20",
        ),
        (
            vec![
                "DUE;TZID=Europe/Berlin:20260930T090000",
                "RRULE:FREQ=YEARLY;BYMONTH=9;BYMONTHDAY=30",
            ],
            "BYMONTH=9;BYMONTHDAY=30",
            "BYMONTH=10;BYMONTHDAY=1",
        ),
    ] {
        let w = World::series(&[&["SUMMARY:Pay rent"], &lines[..]].concat()).await;
        let changed = w.ics().replace(old, new);
        w.set(&changed);
        w.pass().await;
        w.is_quiet(new).await;
        assert_eq!(w.ics(), changed, "nobody writes the old rule back");
        assert!(
            w.open().await.is_empty(),
            "as any rule engram cannot follow"
        );
    }
}

/// On a list engram may not write to, its own half is done all the same.
#[tokio::test]
async fn what_the_entry_owes_is_refused_once_and_goes_over_later() {
    let yearly = [
        "SUMMARY:Pay rent",
        "DUE;TZID=Europe/Berlin:20260930T090000",
        "RRULE:FREQ=YEARLY;BYMONTH=9;BYMONTHDAY=30",
    ];
    for again in ["renamed here", "changed there"] {
        for is_rule in [true, false] {
            let case = format!("{again}, the rule: {is_rule}");
            let w = match is_rule {
                true => World::series(&yearly).await,
                false => World::behind(PLANTS).await,
            };
            let first = w.standing().await;
            let due = match is_rule {
                true => at("2026-10-01T09:00:00", 0),
                false => week(1),
            };
            w.set(&match is_rule {
                true => w.ics().replace(":20260930", ":20261001"),
                false => w.ics().replace("RRULE:FREQ=WEEKLY;COUNT=10\r\n", ""),
            });
            let href = w.link().await.href;
            w.nc.refuse_writes(&href);
            let there = w.ics();
            assert_eq!(w.pass().await.refused, 1, "{case}");
            let puts = w.nc.count("PUT");
            w.is_quiet(&case).await;
            assert_eq!((w.nc.count("PUT"), w.ics()), (puts, there), "{case}");
            let m = w.standing().await;
            assert_eq!((&m.id, m.at), (&first.id, Some(due)), "{case}");
            assert_eq!(m.rule.is_some(), is_rule, "{case}");

            w.nc.accept(&href);
            match again {
                "renamed here" => w.retitle(&m.artifact_id, "Another name").await,
                _ => {
                    let old = format!("SUMMARY:{}", w.there("s1").title);
                    w.set(&w.ics().replace(&old, "SUMMARY:Another name"));
                }
            }
            for _ in 0..2 {
                w.pass().await;
            }
            w.is_quiet(&case).await;
            assert_eq!(w.standing().await.at, Some(due), "{case}");
            let own = plain(&w.ics());
            assert_eq!(
                (own.due, own.title.as_str()),
                (Some(due), "Another name"),
                "{case}"
            );
            assert_eq!(
                w.ics().contains("BYMONTH=10;BYMONTHDAY=1"),
                is_rule,
                "{case}"
            );
            assert!(w.link().await.refused.is_none(), "{case}");
        }
    }
}

/// Another app moves a date, and the rule goes on naming the day it was on.
#[tokio::test]
async fn a_date_moved_off_its_rule_there_takes_the_rule_along() {
    let yearly = "RRULE:FREQ=YEARLY;BYMONTH=9;BYMONTHDAY=30;COUNT=5";
    let nine = |day: &str| at(&format!("{day}T09:00:00"), 0);
    for (lines, moves, to, rule, next) in [
        (
            vec!["DUE;TZID=Europe/Berlin:20260930T090000", yearly],
            vec![("20260930", "20261001")],
            "2026-10-01",
            "FREQ=YEARLY;BYMONTH=10;BYMONTHDAY=1;COUNT=5",
            "2027-10-01",
        ),
        (
            vec!["DUE;VALUE=DATE:20260930", yearly],
            vec![("20260930", "20261001")],
            "2026-10-01",
            "FREQ=YEARLY;BYMONTH=10;BYMONTHDAY=1;COUNT=5",
            "2027-10-01",
        ),
        // From Monday to Wednesday.
        (
            vec![
                "DTSTART;TZID=Europe/Berlin:20260928T080000",
                "DUE;TZID=Europe/Berlin:20260930T090000",
                "RRULE:FREQ=WEEKLY;BYDAY=MO;COUNT=5",
            ],
            vec![("20260930", "20261001"), ("20260928", "20260929")],
            "2026-10-01",
            "FREQ=WEEKLY;BYDAY=TU;COUNT=5",
            "2026-10-08",
        ),
        (
            vec![
                "DTSTART;TZID=Europe/Berlin:20261005T080000",
                "DUE;TZID=Europe/Berlin:20261007T090000",
                "RRULE:FREQ=MONTHLY;BYMONTHDAY=5;COUNT=5",
            ],
            vec![("20261007", "20261008"), ("20261005", "20261006")],
            "2026-10-08",
            "FREQ=MONTHLY;BYMONTHDAY=6;COUNT=5",
            "2026-11-08",
        ),
    ] {
        let case = lines.join(" ");
        let w = World::series(&[&["SUMMARY:Pay rent"], &lines[..]].concat()).await;
        let first = w.standing().await;
        let put = |back: bool| {
            let ics = moves.iter().fold(w.ics(), |ics, (from, to)| match back {
                true => ics.replace(&format!(":{to}"), &format!(":{from}")),
                false => ics.replace(&format!(":{from}"), &format!(":{to}")),
            });
            w.set(&ics);
        };
        for back in [false, true, false] {
            put(back);
            let there = plain(&w.ics());
            w.pass().await;
            w.is_quiet(&case).await;
            let m = w.standing().await;
            let due = if back { first.at } else { Some(nine(to)) };
            assert_eq!((&m.id, m.at), (&first.id, due), "{case}");
            assert_eq!(plain(&w.ics()), there, "{case}: the dates stay as given");
            assert_eq!(w.ics().contains(rule), !back, "{case}: {}", w.ics());
            assert_eq!(w.todo().series.unwrap().left, Some(5), "{case}");
            assert!(w.seen().await.is_empty(), "{case}");
        }
        w.tick(App::Engram).await;
        w.pass().await;
        w.is_quiet(&case).await;
        assert_eq!(w.standing().await.at, Some(nine(next)), "{case}");
        assert_eq!(w.there("s1").due, Some(nine(next)), "{case}");
        assert_eq!(w.todo().series.unwrap().left, Some(4), "{case}");
    }
}

/// Where the rule cannot go along, both sides wait as they are until it fits again.
#[tokio::test]
async fn a_date_the_known_rule_does_not_fit_waits() {
    let lines = [
        "SUMMARY:Pay rent",
        "DTSTART;TZID=Europe/Berlin:20261005T080000",
        "DUE;TZID=Europe/Berlin:20261007T090000",
        "RRULE:FREQ=MONTHLY;BYMONTHDAY=5",
    ];
    let first = at("2026-10-07T09:00:00", 0);
    for act in ["nothing", "ticked", "removed", "another rule"] {
        let w = World::series(&lines).await;
        let m = w.standing().await;
        let fits = w.ics();
        w.set(&fits.replace(
            "DUE;TZID=Europe/Berlin:20261007",
            "DUE;TZID=Europe/Berlin:20261030",
        ));
        let (there, link) = (w.ics(), w.link().await);
        let waits = async || {
            assert_eq!(w.pass().await, Outcome::default(), "{act}");
            w.is_quiet(act).await;
            assert_eq!((w.ics(), w.link().await), (there.clone(), link.clone()));
            let seen = w.seen().await;
            assert_eq!(seen.len(), 1, "{act}");
            assert_eq!(seen[0].why, Why::Repeats, "{act}");
        };
        waits().await;
        assert_eq!(w.standing().await.at, Some(first), "{act}");
        match act {
            "ticked" => {
                w.tick(App::Engram).await;
                w.pass().await;
                w.is_quiet(act).await;
                assert_eq!(w.ics(), there);
            }
            "removed" => {
                drop(w.core.not_a_reminder(&m.id).await.unwrap().unwrap());
                w.pass().await;
                w.is_quiet(act).await;
                assert_eq!(w.ics(), there);
            }
            "another rule" => {
                w.set(&there.replace("FREQ=MONTHLY;BYMONTHDAY=5", "FREQ=HOURLY"));
                w.pass().await;
                assert!(w.open().await.is_empty(), "as a rule changed always did");
                continue;
            }
            _ => {}
        }
        w.set(&fits);
        w.pass().await;
        w.is_quiet(act).await;
        assert!(w.seen().await.is_empty(), "{act}");
        if act == "removed" {
            assert!(w.nc.uids("tasks").is_empty() && w.open().await.is_empty());
            continue;
        }
        let due = match act {
            "ticked" => at("2026-11-07T09:00:00", 0),
            _ => first,
        };
        assert_eq!(w.standing().await.at, Some(due), "{act}");
        assert_eq!(w.there("s1").due, Some(due), "{act}");
    }
}

/// An app that knows no exceptions takes the rule away and leaves them in the file.
#[tokio::test]
async fn a_rule_taken_away_beside_exceptions_leaves_the_open_date() {
    let days = [PLANTS[0], "DUE;VALUE=DATE:20260929", PLANTS[5]];
    for lines in [PLANTS, &days] {
        for done_here in [false, true] {
            let case = format!("{} {done_here}", lines.len());
            let w = World::behind(lines).await;
            let m = w.standing().await;
            assert_eq!(m.at, Some(week(1)), "{case}");
            if done_here {
                w.tick(App::Engram).await;
            }
            w.set(&w.ics().replace("RRULE:FREQ=WEEKLY;COUNT=10\r\n", ""));
            for _ in 0..2 {
                w.pass().await;
            }
            w.is_quiet(&case).await;
            let side = w.there("s1");
            assert_eq!((side.due, side.done), (Some(week(1)), done_here), "{case}");
            assert_eq!(side.all_day, lines.len() == 3, "{case}");
            assert_eq!(w.link().await.series, None, "{case}");
            if done_here {
                assert!(w.open().await.is_empty(), "{case}");
            } else {
                let now = w.standing().await;
                assert_eq!((now.id, now.at), (m.id, Some(week(1))), "{case}");
                assert_eq!(now.rule, None, "{case}");
            }
        }
    }
}

#[tokio::test]
async fn texts_go_both_ways_along_with_a_tick() {
    let w = World::series(PLANTS).await;
    let aid = w.link().await.artifact_id;
    w.retitle(&aid, "Water them all").await;
    w.tick(App::Engram).await;
    w.set(&ical::edit(&w.ics(), &description("Twice"), BERLIN, NOW).unwrap());
    w.pass().await;
    w.is_quiet("both").await;
    assert_eq!(w.note(&aid).await.text, "Water them all\n\nTwice");
    let side = w.there("s1");
    assert_eq!(
        (side.title.as_str(), side.description.as_str()),
        ("Water them all", "Twice")
    );
    assert_eq!(side.due, Some(week(1)));
}

#[tokio::test]
async fn deleting_a_series_and_undo() {
    // Deleted there: the note goes to Trash, and comes back as a to-do that repeats.
    for ticked in [false, true] {
        let w = World::series(PLANTS).await;
        let aid = w.link().await.artifact_id;
        if ticked {
            w.tick(App::Engram).await;
        }
        w.nc.delete("tasks", "s1");
        let plan = w.plan().await.unwrap();
        assert_eq!(plan.removed_here(), ["Water the plants"]);
        w.apply(plan).await.unwrap();
        w.is_quiet("deleted there").await;
        assert_eq!(w.note(&aid).await.status, ArtifactStatus::Trashed);
        w.core.restore_artifact(&aid).await.unwrap();
        w.pass().await;
        w.is_quiet("restored").await;
        let uids = w.nc.uids("tasks");
        assert_eq!(uids.len(), 1);
        let ics = w.nc.get("tasks", &uids[0]).unwrap();
        let t = ical::read(&ics, BERLIN).unwrap();
        let n = i64::from(ticked);
        assert_eq!(t.side.due, Some(week(n)), "{ics}");
        assert_eq!(t.series.unwrap().left, Some(10 - n as u32));
    }
    // Deleted here.
    let w = World::series(PLANTS).await;
    w.tick(App::Engram).await;
    w.pass().await;
    let m = w.standing().await;
    w.core.not_a_reminder(&m.id).await.unwrap().unwrap();
    let plan = w.plan().await.unwrap();
    assert_eq!(plan.removed_there(), ["Water the plants"]);
    w.apply(plan).await.unwrap();
    w.is_quiet("deleted here").await;
    assert!(w.nc.uids("tasks").is_empty());
    assert!(w.core.set_reminder(&m.artifact_id, true).await.unwrap());
    w.pass().await;
    w.is_quiet("undone").await;
    let uids = w.nc.uids("tasks");
    let t = ical::read(&w.nc.get("tasks", &uids[0]).unwrap(), BERLIN).unwrap();
    assert_eq!(
        (t.side.due, t.series.unwrap().left),
        (Some(week(1)), Some(9))
    );
}

/// Undone before a pass could delete the to-do, nothing has happened.
#[tokio::test]
async fn a_removal_between_a_tick_and_the_pass() {
    for undone in [false, true] {
        let w = World::series(PLANTS).await;
        w.tick(App::Engram).await;
        let m = w.standing().await;
        w.core.not_a_reminder(&m.id).await.unwrap().unwrap();
        if undone {
            assert!(w.core.set_reminder(&m.artifact_id, true).await.unwrap());
        }
        w.pass().await;
        w.is_quiet("removed").await;
        assert_eq!(w.nc.uids("tasks").len(), usize::from(undone));
        if undone {
            assert_eq!(w.there("s1").due, Some(week(1)));
        }
    }
    // Ticked there and removed here: it comes back, as anything changed there does.
    let w = World::series(PLANTS).await;
    let m = w.standing().await;
    w.tick(App::Mover).await;
    w.core.not_a_reminder(&m.id).await.unwrap().unwrap();
    for _ in 0..2 {
        w.pass().await;
    }
    w.is_quiet("back").await;
    assert_eq!(w.standing().await.at, Some(week(1)));
    // Completed as a whole there and removed here, both have ended.
    let w = World::series(PLANTS).await;
    let m = w.standing().await;
    w.tick(App::Closer).await;
    w.core.not_a_reminder(&m.id).await.unwrap().unwrap();
    let before = w.ics();
    w.pass().await;
    w.is_quiet("ended").await;
    assert_eq!((w.ics(), w.open().await.len()), (before, 0));
}

/// What a person does while the entry is being written stands.
#[tokio::test]
async fn an_act_during_the_write_wins() {
    for act in ["reopen", "remove", "tick", "trash"] {
        let w = World::series(PLANTS).await;
        let first = w.standing().await;
        w.tick(App::Engram).await;
        let next = w.standing().await;
        let (core, one, two) = (w.core.clone(), first.id.clone(), next.id.clone());
        let aid = next.artifact_id.clone();
        w.nc.before_next_write(move |_| async move {
            match act {
                "reopen" => core.uncomplete_moment(&one).await.unwrap(),
                "remove" => drop(core.not_a_reminder(&two).await.unwrap().unwrap()),
                "trash" => core.trash_artifact(&aid).await.unwrap(),
                _ => assert!(core.complete_moment(&two).await.unwrap()),
            }
        });
        w.pass().await;
        w.pass().await;
        w.is_quiet(act).await;
        match act {
            "reopen" => {
                assert_eq!(w.standing().await.id, first.id);
                assert_eq!(w.there("s1").due, Some(week(0)));
                assert_eq!(w.todo().series.unwrap().left, Some(10));
            }
            "tick" => {
                assert_eq!(w.standing().await.at, Some(week(2)));
                assert_eq!(w.there("s1").due, Some(week(2)));
                assert_eq!(w.finished().await, 2);
            }
            _ => {
                assert!(
                    w.nc.uids("tasks").is_empty() && w.open().await.is_empty(),
                    "{act}"
                );
                assert_eq!(w.link().await.state, State::Removed);
            }
        }
    }
}

/// The same where the entry is written first and engram's half is still to come.
#[tokio::test]
async fn an_act_before_engrams_half_wins() {
    let later = Change {
        due: Some(Some(week(0) + DAY)),
        ..Change::default()
    };
    for app in [App::Closer, App::Tablet] {
        for act in ["remove", "trash", "tick", "move", "rename"] {
            let case = format!("{app:?}, {act}");
            let w = World::series(PLANTS).await;
            let m = w.standing().await;
            w.set(&ical::edit(&w.ics(), &description("Twice"), BERLIN, NOW).unwrap());
            w.tick(app).await;
            let (core, id, aid) = (w.core.clone(), m.id.clone(), m.artifact_id.clone());
            w.nc.before_next_write(move |_| async move {
                match act {
                    "remove" => drop(core.not_a_reminder(&id).await.unwrap().unwrap()),
                    "trash" => core.trash_artifact(&aid).await.unwrap(),
                    "tick" => assert!(core.complete_moment(&id).await.unwrap()),
                    "move" => {
                        let to = week(0) + DAY;
                        let rule = Some("FREQ=WEEKLY");
                        let edit = core.edit_reminder(&aid, to, "Europe/Berlin", rule);
                        drop(edit.await.unwrap());
                    }
                    _ => {
                        let name = Some("Water them all");
                        let store = &core.store;
                        store.update_artifact_title(&aid, name).await.unwrap();
                        store.person_edited(&aid, true).await.unwrap();
                    }
                }
            });
            for _ in 0..3 {
                w.pass().await;
            }
            w.is_quiet(&case).await;
            assert_eq!(
                w.nc.uids("tasks").len(),
                1,
                "{case}: changed there, it stays"
            );
            let next = w.standing().await;
            assert_eq!(next.at, Some(week(1)), "{case}");
            let t = w.todo();
            assert_eq!(t.side.due, Some(week(1)), "{case}");
            assert_eq!(t.series.unwrap().left, Some(9), "{case}");
            assert_eq!(t.side.description, "Twice", "{case}");
            let name = match act {
                "rename" => "Water them all",
                _ => "Water the plants",
            };
            assert_eq!(t.side.title, name, "{case}");
            let text = w.note(&next.artifact_id).await.text;
            assert_eq!(text, format!("{name}\n\nTwice"), "{case}");
        }
        // Nothing else was changed there: with the reminder removed, it goes.
        let w = World::series(PLANTS).await;
        let m = w.standing().await;
        w.tick(app).await;
        let core = w.core.clone();
        w.nc.before_next_write(move |_| async move {
            drop(core.not_a_reminder(&m.id).await.unwrap().unwrap());
        });
        for _ in 0..2 {
            w.pass().await;
        }
        w.is_quiet("removed").await;
        assert!(
            w.nc.uids("tasks").is_empty() && w.open().await.is_empty(),
            "{app:?}"
        );
    }
    // Moved there by the BOOX calendar, that is a change, and the removal gives way to it.
    let w = World::series(PLANTS).await;
    let m = w.standing().await;
    let moved = ical::edit(&w.ics(), &later, BERLIN, NOW).unwrap();
    w.set(&tablet(&plain(&moved), None, BERLIN));
    let core = w.core.clone();
    w.nc.before_next_write(move |_| async move {
        drop(core.not_a_reminder(&m.id).await.unwrap().unwrap());
    });
    for _ in 0..3 {
        w.pass().await;
    }
    w.is_quiet("moved").await;
    assert_eq!(w.standing().await.at, Some(week(0) + DAY));
    assert_eq!(w.there("s1").due, Some(week(0) + DAY));
}

#[tokio::test]
async fn a_pair_becomes_a_series_once_its_todo_repeats() {
    let rule = "RRULE:FREQ=DAILY\r\nEND:VTODO";
    for (own, ticked) in [(false, false), (false, true), (true, false), (true, true)] {
        let case = format!("own rule: {own}, ticked: {ticked}");
        let w = world().await;
        let (m, uid) = w.sent("Pay rent", own.then_some("FREQ=WEEKLY")).await;
        if ticked {
            w.core.complete_moment(&m.id).await.unwrap();
        }
        let ics = w.nc.get("tasks", &uid).unwrap().replace("END:VTODO", rule);
        w.nc.put("tasks", &uid, &ics);
        w.pass().await;
        w.pass().await;
        w.is_quiet(&case).await;
        assert_eq!(w.nc.uids("tasks"), std::slice::from_ref(&uid), "{case}");
        let m = w.standing().await;
        let due = Some(AT + if ticked { DAY } else { 0 });
        assert_eq!(
            (m.at, m.rule.as_deref()),
            (due, Some("FREQ=DAILY")),
            "{case}"
        );
        assert_eq!(w.there(&uid).due, due, "{case}");
        assert!(w.link().await.series.is_some(), "{case}");
    }
}

#[tokio::test]
async fn only_the_same_rule_links_a_reminder_with_a_repeating_todo() {
    for (rule, links) in [
        (Some("FREQ=WEEKLY"), 1),
        (Some("INTERVAL=1;FREQ=WEEKLY"), 1),
        (Some("FREQ=DAILY"), 2),
        (None, 2),
    ] {
        let w = world().await;
        w.written("Pay rent", rule).await;
        w.put(
            "s1",
            &[
                "SUMMARY:Pay rent",
                "DUE:20260901T070000Z",
                "RRULE:FREQ=WEEKLY",
            ],
        );
        w.pass().await;
        w.is_quiet("linked").await;
        assert_eq!(w.links().await.len(), links, "{rule:?}");
        assert_eq!(w.open().await.len(), links, "{rule:?}");
    }
}

#[tokio::test]
async fn a_series_counts_once_for_the_brake() {
    let w = World::series(PLANTS).await;
    for _ in 0..3 {
        w.tick(App::Mover).await;
        w.pass().await;
    }
    w.nc.delete("tasks", "s1");
    let plan = w.plan().await.unwrap();
    assert_eq!((plan.linked_open, plan.removed_here().len()), (1, 1));
}

/// The server takes nothing: what was ticked is done here, it is said once, and asked once.
#[tokio::test]
async fn a_refused_tick_is_not_sent_over_and_over() {
    for app in [App::Engram, App::Closer] {
        let w = World::series(PLANTS).await;
        w.tick(app).await;
        w.nc.read_only("tasks");
        assert_eq!(w.pass().await.refused, 1, "{app:?}");
        let puts = w.nc.count("PUT");
        w.is_quiet("refused").await;
        assert_eq!(w.nc.count("PUT"), puts);
        assert!(w.link().await.refused.is_some());
        assert_eq!(w.standing().await.at, Some(week(1)));
        assert_eq!(w.finished().await, 1);
        // The next tick is another matter.
        w.tick(App::Engram).await;
        assert_eq!(w.pass().await.refused, 1);
        w.is_quiet("refused again").await;
    }
}

/// An entry with exceptions keeps its rule: they would be left without a series.
#[tokio::test]
async fn an_entry_engram_cannot_follow_once_written_is_said_once() {
    let w = World::series(PLANTS).await;
    w.tick(App::Excepter).await;
    w.pass().await;
    let before = w.ics();
    let m = w.standing().await;
    let edit = |rule| {
        w.core
            .edit_reminder(&m.artifact_id, week(1), "Europe/Berlin", rule)
    };
    edit(None).await.unwrap();
    assert_eq!(w.pass().await.refused, 1);
    w.is_quiet("refused").await;
    assert!(w.link().await.refused.is_some());
    assert_eq!(w.ics(), before);
    // Another rule is another question.
    edit(Some("FREQ=DAILY")).await.unwrap();
    let out = w.pass().await;
    assert_eq!((out.written, out.refused), (1, 0));
    w.is_quiet("taken").await;
    assert!(w.ics().contains("RRULE:FREQ=DAILY\r\n") && w.link().await.refused.is_none());
}

#[tokio::test]
async fn a_hidden_series_waits() {
    let w = World::series(PLANTS).await;
    let aid = w.link().await.artifact_id;
    w.core.deprecate(&aid).await.unwrap();
    w.tick(App::Mover).await;
    w.is_quiet("hidden").await;
    w.core.reactivate(&aid).await.unwrap();
    w.pass().await;
    assert_eq!(w.standing().await.at, Some(week(1)));
    w.is_quiet("shown").await;
}

/// How a pass is stopped.
#[derive(Clone, Copy)]
enum Stop {
    Never,
    /// After so many turns of its work, as a crash would.
    Turns(usize),
    /// The answer to a write never comes.
    Answer,
    /// The `n`th request fails.
    Request(usize),
}

const CASES: &[&str] = &[
    "tick here",
    "tick there",
    "tablet",
    "closed",
    "exception",
    "both",
    "two here",
    "last here",
    "last there",
    "last closed",
    "undo",
    "undo the last",
    "move here",
    "move there",
    "tick and move here",
    "rename and tick",
    "left out",
    "rule here",
    "off here",
    "rule and tick here",
    "off and tick here",
    "off there",
    "repeats now",
    "gone there",
    "removed here",
    "back",
    "moved there and ticked here",
    "several exceptions",
    "the last by exception",
    "exception and moved here",
    "off its rule",
    "off its rule and ticked here",
    "an old copy",
    "renamed behind",
    "off there behind",
];

/// Both sides after a stopped pass and some whole ones, and whether that one came to its end.
async fn stopped(case: &str, stop: Stop) -> (bool, String) {
    let mut w = world().await;
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    let control = Control::connect(&file("control.db")).await.unwrap();
    control.provision("someone", None).await.unwrap();
    let store = Store::connect(&file("engram.db"), control, "someone").await;
    w.core.store = store.unwrap();
    let last = [&PLANTS[..5], &["RRULE:FREQ=WEEKLY;COUNT=1"]].concat();
    let out = [PLANTS, &["EXDATE;TZID=Europe/Berlin:20261006T080000"]].concat();
    let endless = [&PLANTS[..5], &["RRULE:FREQ=WEEKLY"]].concat();
    let yearly = [
        "SUMMARY:Pay rent",
        "DUE;TZID=Europe/Berlin:20260930T090000",
        "RRULE:FREQ=YEARLY;BYMONTH=9;BYMONTHDAY=30",
    ];
    w.put(
        "s1",
        match case {
            "moved there and ticked here" => &endless,
            "off its rule" | "off its rule and ticked here" => &yearly,
            "the last by exception" => &last,
            "last here" | "last there" | "last closed" | "undo the last" => &last,
            "left out" => &out,
            "repeats now" => &PLANTS[..5],
            _ => PLANTS,
        },
    );
    if case.ends_with("behind") {
        w.except("20260929", "STATUS:COMPLETED");
    }
    w.pass().await;
    let first = w.standing().await;
    if case.ends_with("behind") {
        w.is_quiet("behind").await;
        assert_eq!(first.at, Some(week(1)));
    }
    let edit = |to, rule| {
        w.core
            .edit_reminder(&first.artifact_id, to, "Europe/Berlin", rule)
    };
    match case {
        "tick here" | "last here" | "left out" => w.tick(App::Engram).await,
        "tick there" | "last there" => w.tick(App::Mover).await,
        "tablet" => w.tick(App::Tablet).await,
        "closed" | "last closed" => w.tick(App::Closer).await,
        "exception" | "the last by exception" => w.tick(App::Excepter).await,
        "an old copy" => {
            let old = plain(&w.ics());
            w.tick(App::Engram).await;
            w.pass().await;
            w.set(&tablet(&old, Some(NOW), BERLIN));
        }
        "several exceptions" => {
            for day in ["20260929", "20261006", "20261013"] {
                w.except(day, "STATUS:COMPLETED");
            }
        }
        "exception and moved here" => {
            w.tick(App::Excepter).await;
            drop(edit(week(0) + DAY, Some("FREQ=WEEKLY")).await.unwrap());
        }
        "both" => {
            w.tick(App::Closer).await;
            w.tick(App::Engram).await;
        }
        "two here" => {
            w.tick(App::Engram).await;
            w.tick(App::Engram).await;
        }
        "undo" | "undo the last" => {
            w.tick(App::Engram).await;
            w.pass().await;
            w.core.uncomplete_moment(&first.id).await.unwrap();
        }
        "move here" => drop(edit(week(0) + DAY, Some("FREQ=WEEKLY")).await.unwrap()),
        "move there" | "moved there and ticked here" => {
            let to = Change {
                due: Some(Some(week(0) + DAY)),
                ..Change::default()
            };
            w.set(&ical::edit(&w.ics(), &to, BERLIN, NOW).unwrap());
            if case != "move there" {
                w.tick(App::Engram).await;
            }
        }
        "tick and move here" => {
            w.tick(App::Engram).await;
            drop(edit(week(1) + DAY, Some("FREQ=WEEKLY")).await.unwrap());
        }
        "rename and tick" => {
            w.retitle(&first.artifact_id, "Water them all").await;
            w.set(&ical::edit(&w.ics(), &description("Twice"), BERLIN, NOW).unwrap());
            w.tick(App::Closer).await;
        }
        "rule here" => drop(edit(week(0), Some("FREQ=DAILY;COUNT=5")).await.unwrap()),
        "off here" => drop(edit(week(0), None).await.unwrap()),
        "rule and tick here" | "off and tick here" => {
            let rule = case.starts_with("rule").then_some("FREQ=DAILY;COUNT=5");
            drop(edit(week(0), rule).await.unwrap());
            assert!(w.core.complete_moment(&first.id).await.unwrap());
        }
        "off there" => {
            w.tick(App::Engram).await;
            w.set(&w.ics().replace("RRULE:FREQ=WEEKLY;COUNT=10\r\n", ""));
        }
        "repeats now" => {
            assert!(w.core.complete_moment(&first.id).await.unwrap());
            w.put("s1", PLANTS);
        }
        "gone there" => {
            w.tick(App::Engram).await;
            w.nc.delete("tasks", "s1");
        }
        "removed here" | "back" => {
            w.tick(App::Engram).await;
            let next = w.standing().await;
            w.core.not_a_reminder(&next.id).await.unwrap().unwrap();
            if case == "back" {
                w.set(&ical::edit(&w.ics(), &title("Water them all"), BERLIN, NOW).unwrap());
            }
        }
        "off its rule" | "off its rule and ticked here" => {
            w.set(&w.ics().replace(":20260930", ":20261001"));
            if case != "off its rule" {
                w.tick(App::Engram).await;
            }
        }
        "renamed behind" | "off there behind" => {
            if case == "renamed behind" {
                let mut side = plain(&w.ics());
                side.title = "Water them all".into();
                w.set(&tablet(&side, None, BERLIN));
            } else {
                w.set(&w.ics().replace("RRULE:FREQ=WEEKLY;COUNT=10\r\n", ""));
            }
        }
        other => panic!("{other}"),
    }
    let ended = match stop {
        Stop::Never => w.try_pass().await.is_ok(),
        Stop::Turns(n) => stopped_after(n, w.try_pass()).await.is_some(),
        Stop::Answer => {
            w.nc.drop_answer_after_write();
            // Some write only in the second pass.
            w.try_pass().await.is_ok() && w.try_pass().await.is_ok()
        }
        Stop::Request(n) => {
            let hit = Arc::new(AtomicBool::new(false));
            let seen = hit.clone();
            w.nc.before_request(n, |nc| async move {
                seen.store(true, Relaxed);
                nc.fail_next(401);
            });
            if let Err(e) = w.try_pass().await {
                assert_eq!(e, TodoError::Auth);
            }
            // Else it would wait for the next pass.
            w.nc.before_request(usize::MAX, |_| async {});
            !hit.load(Relaxed)
        }
    };
    if matches!(stop, Stop::Answer) {
        let writes = w.writes();
        w.pass().await;
        assert!(w.writes() <= writes + 1, "{case}: written over and over");
    }
    for _ in 0..3 {
        w.pass().await;
    }
    w.is_quiet(case).await;

    let mut state = format!("{:?}\n", w.open().await);
    for l in w.links().await {
        let m = w.core.store.moment(&l.moment_id).await.unwrap();
        let m = m.map(|m| (m.at, m.slot, m.done_at.is_some(), m.rule));
        let dates = w.core.store.finished_dates(&l.moment_id, &l.moment_id);
        let dates: Vec<i64> = dates.await.unwrap().iter().map(|f| f.date).collect();
        let series = l.series.map(|s| (s.rule, s.slot, s.left));
        state += &format!("{m:?} {dates:?} {series:?} {:?} {:?}\n", l.base, l.state);
    }
    for uid in w.nc.uids("tasks") {
        let ics = w.nc.get("tasks", &uid).unwrap();
        let t = ical::read(&ics, BERLIN).unwrap();
        let s = t.series.map(|s| (s.rule, s.slot, s.left));
        state += &format!("{uid} {:?} {s:?}\n", t.side);
    }
    (ended, state)
}

/// Every case for itself, side by side.
async fn each_case<F: Future<Output = ()> + Send + 'static>(run: fn(&'static str) -> F) {
    let mut cases = tokio::task::JoinSet::new();
    for case in CASES {
        cases.spawn(run(case));
    }
    while let Some(ended) = cases.join_next().await {
        ended.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn stopped_at_every_request() {
    each_case(|case| async move {
        let (_, whole) = stopped(case, Stop::Never).await;
        let (_, unheard) = stopped(case, Stop::Answer).await;
        assert_eq!(unheard, whole, "{case}: no answer to the write");
        for n in 1.. {
            let (ended, state) = stopped(case, Stop::Request(n)).await;
            assert_eq!(state, whole, "{case}: request {n} failed");
            if ended {
                assert!(n > 1, "{case}: it was never stopped");
                break;
            }
        }
    })
    .await;
}

/// Between any two of engram's own writes too.
#[tokio::test(flavor = "multi_thread")]
async fn a_series_stopped_anywhere_skips_and_doubles_nothing() {
    each_case(|case| async move {
        // Smaller steps take minutes.
        let step = std::env::var("ENGRAM_TEST_STEP").ok();
        let step = step.and_then(|s| s.parse().ok()).unwrap_or(17);
        let (_, whole) = stopped(case, Stop::Never).await;
        for turns in (0..).step_by(step) {
            let (ended, state) = stopped(case, Stop::Turns(turns)).await;
            assert_eq!(state, whole, "{case}: stopped after {turns} turns");
            if ended {
                break;
            }
        }
    })
    .await;
}
