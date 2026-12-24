//! What a person does while a pass is at work, or several times between two of them.

use super::series::{App, BERLIN, PLANTS, at, week};
use super::*;
use crate::todo_sync::ical;

const LAST: &[&str] = &[
    "SUMMARY:Water the plants",
    "DUE;TZID=Europe/Berlin:20260929T090000",
    "RRULE:FREQ=WEEKLY;COUNT=1",
];

/// The open reminder is moved, put off or given another rule during a write that is not about it.
#[tokio::test]
async fn an_act_on_the_open_date_during_any_write_stands() {
    for sent in ["tick", "rename", "refused"] {
        for act in ["move", "snooze", "rule"] {
            let case = format!("{sent}, {act}");
            let w = World::series(PLANTS).await;
            let aid = w.link().await.artifact_id;
            match sent {
                "tick" => w.tick(App::Engram).await,
                _ => w.retitle(&aid, "Water them all").await,
            }
            if sent == "refused" {
                w.nc.read_only("tasks");
            }
            let m = w.standing().await;
            let to = m.at.unwrap() + DAY;
            let (core, id) = (w.core.clone(), m.id.clone());
            w.nc.before_next_write(move |_| async move {
                match act {
                    "move" => core
                        .store
                        .move_moment(&id, to, "Europe/Berlin")
                        .await
                        .unwrap(),
                    "snooze" => assert!(core.store.snooze(&id, to).await.unwrap()),
                    _ => assert!(
                        core.store
                            .restate_rule(&id, Some("FREQ=DAILY"))
                            .await
                            .unwrap()
                    ),
                }
            });
            for _ in 0..3 {
                w.pass().await;
            }
            w.is_quiet(&case).await;
            let now = w.standing().await;
            assert_eq!(now.id, m.id, "{case}");
            let due = if act == "rule" { m.at } else { Some(to) };
            assert_eq!(now.effective(), due, "{case}");
            assert_eq!(now.snoozed_until.is_some(), act == "snooze", "{case}");
            let rule = if act == "rule" {
                "FREQ=DAILY"
            } else {
                "FREQ=WEEKLY"
            };
            assert_eq!(now.rule.as_deref(), Some(rule), "{case}");
            if sent != "refused" {
                let t = w.todo();
                assert_eq!(t.side.due, due, "{case}");
                assert_eq!(t.series.unwrap().rule, rule, "{case}");
            }
        }
    }
}

/// The entry went on for a tick that is taken back at that moment, whatever engram still owed.
#[tokio::test]
async fn an_undo_during_the_write_stands() {
    let out = [PLANTS, &["EXDATE;TZID=Europe/Berlin:20261006T080000"]].concat();
    for (lines, left) in [(LAST, 1), (&out[..], 10), (PLANTS, 10)] {
        for edited in [false, true] {
            let case = format!("{left} left, edited there: {edited}");
            let w = World::series(lines).await;
            let first = w.standing().await;
            w.tick(App::Engram).await;
            if edited {
                w.set(&ical::edit(&w.ics(), &description("Twice"), BERLIN, NOW).unwrap());
            }
            let (core, id) = (w.core.clone(), first.id.clone());
            w.nc.before_next_write(move |_| async move {
                core.uncomplete_moment(&id).await.unwrap();
            });
            for _ in 0..3 {
                w.pass().await;
            }
            w.is_quiet(&case).await;
            assert_eq!(w.standing().await.id, first.id, "{case}");
            assert_eq!(w.finished().await, 0, "{case}");
            let t = w.todo();
            assert_eq!((t.side.due, t.side.done), (Some(week(0)), false), "{case}");
            assert_eq!(t.series.unwrap().left, Some(left), "{case}");
            if edited {
                assert_eq!(t.side.description, "Twice", "{case}");
                let text = w.note(&first.artifact_id).await.text;
                assert_eq!(text, "Water the plants\n\nTwice", "{case}");
            }
        }
    }
}

/// engram armed one after the last. Given a date of its own by a person, it is one to be done.
#[tokio::test]
async fn a_date_after_the_last_that_somebody_moved_is_not_finished() {
    let w = World::series(LAST).await;
    w.tick(App::Engram).await;
    let armed = w.standing().await;
    let to = armed.at.unwrap() + DAY;
    let (core, id) = (w.core.clone(), armed.id.clone());
    w.nc.before_next_write(move |_| async move {
        core.store
            .move_moment(&id, to, "Europe/Berlin")
            .await
            .unwrap();
    });
    for _ in 0..3 {
        w.pass().await;
    }
    w.is_quiet("moved").await;
    let now = w.standing().await;
    assert_eq!((now.id, now.at), (armed.id, Some(to)));
    let t = w.todo();
    assert_eq!((t.side.due, t.side.done), (Some(to), false));
}

/// A tick during the write is told from a date the entry leaves out.
#[tokio::test]
async fn a_tick_during_a_write_counts_once() {
    let out = [PLANTS, &["EXDATE;TZID=Europe/Berlin:20261006T080000"]].concat();
    let w = World::series(&out).await;
    w.tick(App::Engram).await;
    let armed = w.standing().await;
    let (core, id) = (w.core.clone(), armed.id.clone());
    w.nc.before_next_write(move |_| async move {
        assert!(core.complete_moment(&id).await.unwrap());
    });
    for _ in 0..3 {
        w.pass().await;
    }
    w.is_quiet("ticked").await;
    // The one left out was ticked, and the one after it is still to do.
    assert_eq!(w.standing().await.at, Some(week(2)));
    assert_eq!(w.there("s1").due, Some(week(2)));
}

#[tokio::test]
async fn moved_and_ticked_at_once_is_as_with_a_pass_between() {
    let lines = |rule| {
        [
            "SUMMARY:Bins",
            "DUE;TZID=Europe/Berlin:20260929T090000",
            rule,
        ]
    };
    for (rule, to, next, left) in [
        (
            "RRULE:FREQ=WEEKLY;BYDAY=TU;COUNT=10",
            week(0) + 9 * HOUR,
            week(1),
            9,
        ),
        (
            "RRULE:FREQ=WEEKLY;BYDAY=TU;COUNT=10",
            week(0) - DAY,
            week(1),
            9,
        ),
        (
            "RRULE:FREQ=WEEKLY;BYDAY=TU;COUNT=10",
            week(1) + 2 * DAY,
            week(2),
            8,
        ),
        (
            "RRULE:FREQ=WEEKLY;INTERVAL=2;BYDAY=TU;COUNT=10",
            week(0) + 7 * DAY,
            week(2),
            9,
        ),
        (
            "RRULE:FREQ=DAILY;INTERVAL=7;BYDAY=TU;COUNT=10",
            week(0) + DAY,
            week(1),
            9,
        ),
        (
            "RRULE:FREQ=WEEKLY;COUNT=10",
            week(0) + 9 * HOUR,
            week(1) + 9 * HOUR,
            9,
        ),
        (
            "RRULE:FREQ=WEEKLY;COUNT=10",
            week(0) - DAY,
            week(1) - DAY,
            9,
        ),
    ] {
        for between in [true, false] {
            let case = format!("{rule} to {to}, a pass between: {between}");
            let w = World::series(&lines(rule)).await;
            let m = w.standing().await;
            w.core
                .store
                .move_moment(&m.id, to, "Europe/Berlin")
                .await
                .unwrap();
            if between {
                w.pass().await;
                w.is_quiet(&case).await;
            }
            assert!(w.core.complete_moment(&m.id).await.unwrap());
            w.pass().await;
            w.is_quiet(&case).await;
            assert_eq!(w.standing().await.at, Some(next), "{case}");
            let t = w.todo();
            assert_eq!((t.side.due, t.side.done), (Some(next), false), "{case}");
            assert_eq!(t.series.unwrap().left, Some(left), "{case}");
            assert_eq!(w.finished().await, 1, "{case}");
        }
    }
}

/// Mondays undone on the evening after, day by day. The next date had been announced, or put off.
#[tokio::test]
async fn an_undo_after_the_next_date_was_announced_leaves_one_series() {
    for touch in ["nothing", "announced", "put off", "moved in the form"] {
        for between in [true, false] {
            let case = format!("{touch}, a pass between: {between}");
            let mut w = world().await;
            let day = |n: i64| at("2026-09-28T09:00:00", n);
            w.core.clock = Clock::Fixed(day(0) + HOUR);
            w.put(
                "s1",
                &[
                    "SUMMARY:Vitamins",
                    "DUE;TZID=Europe/Berlin:20260928T090000",
                    "RRULE:FREQ=DAILY",
                ],
            );
            w.pass().await;
            let first = w.standing().await;
            w.tick(App::Engram).await;
            if between {
                w.pass().await;
            }
            let second = w.standing().await;
            assert_eq!(second.at, Some(day(1)), "{case}");
            w.core.clock = Clock::Fixed(day(0) + 12 * HOUR);
            let store = w.core.store.clone();
            match touch {
                "announced" => {
                    let ids = [second.id.clone()];
                    store.mark_notified(&ids, day(0) + 12 * HOUR).await.unwrap();
                }
                "put off" => assert!(store.snooze(&second.id, day(1) + HOUR).await.unwrap()),
                "moved in the form" => {
                    let (aid, rule) = (&second.artifact_id, second.rule.as_deref());
                    let edit = w.core.edit_reminder(aid, day(1) + HOUR, &second.tz, rule);
                    edit.await.unwrap();
                }
                _ => {}
            }
            w.core.uncomplete_moment(&first.id).await.unwrap();
            for _ in 0..2 {
                w.pass().await;
            }
            w.is_quiet(&format!("{case}: undone")).await;
            let is_moved = touch == "moved in the form";
            let is_spared = is_moved || touch == "put off";
            // Every day an hour later, from the one that was moved on.
            let day_of = |n: i64| day(n) + if is_moved && n > 0 { HOUR } else { 0 };
            assert_eq!(w.open().await.len(), 1 + usize::from(is_spared), "{case}");
            // From here on every reminder is ticked on its day.
            for n in 0..4 {
                w.core.clock = Clock::Fixed(day(n) + 2 * HOUR);
                let rows = w.core.store.calendar_rows(i64::MAX).await.unwrap();
                for r in rows.iter().map(|r| &r.moment) {
                    if r.slot.or(r.at) == Some(day_of(n)) {
                        assert!(w.core.complete_moment(&r.id).await.unwrap(), "{case}");
                    }
                }
                for _ in 0..3 {
                    w.pass().await;
                }
                let case = format!("{case}: day {n}");
                w.is_quiet(&case).await;
                let open = w.open().await;
                let due = if n == 0 && is_spared {
                    day(1) + HOUR
                } else {
                    day_of(n + 1)
                };
                assert_eq!(open, [("Vitamins".into(), Some(due))], "{case}");
                // The one put off had gone out by itself: the entry waits until that is done.
                let is_waiting = n == 0 && touch == "put off" && !between;
                let there = if is_waiting { day(0) } else { due };
                assert_eq!(w.there("s1").due, Some(there), "{case}");
                let uids = w.nc.uids("tasks");
                let open = uids.iter().filter(|u| !w.there(u).done).count();
                assert_eq!(open, 1 + usize::from(is_waiting), "{case}");
            }
        }
    }
}

/// The same with that date as the last one: nothing is left open, here or there.
#[tokio::test]
async fn the_last_date_gone_out_by_itself_ends_the_series_too() {
    let w = World::series(&[LAST[0], LAST[1], "RRULE:FREQ=WEEKLY;COUNT=2"]).await;
    let first = w.standing().await;
    w.tick(App::Engram).await;
    let second = w.standing().await;
    let store = &w.core.store;
    assert!(store.snooze(&second.id, week(1) + HOUR).await.unwrap());
    w.core.uncomplete_moment(&first.id).await.unwrap();
    for id in [&first.id, &second.id] {
        for _ in 0..2 {
            w.pass().await;
        }
        w.is_quiet("before").await;
        assert!(w.core.complete_moment(id).await.unwrap());
    }
    for _ in 0..2 {
        w.pass().await;
    }
    w.is_quiet("both").await;
    assert!(w.open().await.is_empty());
    assert!(w.nc.uids("tasks").iter().all(|u| w.there(u).done));
}

/// A rule changed and its date ticked before any pass: the same as with a pass between.
#[tokio::test]
async fn a_rule_changed_and_ticked_at_once_is_sent() {
    // From Tuesday the 29th.
    const FRIDAY: i64 = 3 * DAY;
    let daily = "RRULE:FREQ=DAILY";
    let tuesdays = "RRULE:FREQ=WEEKLY;BYDAY=TU;COUNT=10";
    for (rule, new, next) in [
        (daily, Some("FREQ=WEEKLY"), Some(week(1))),
        (
            tuesdays,
            Some("FREQ=WEEKLY;BYDAY=FR"),
            Some(week(0) + FRIDAY),
        ),
        (daily, Some("FREQ=WEEKLY;COUNT=3"), Some(week(1))),
        (daily, Some("FREQ=DAILY;COUNT=3"), Some(week(0) + DAY)),
        (daily, Some("FREQ=WEEKLY;COUNT=1"), None),
        (daily, None, None),
    ] {
        for there in [false, true] {
            let mut results = vec![];
            for between in [true, false] {
                let case = format!("{rule} to {new:?}, there too: {there}, between: {between}");
                let w = World::series(&[LAST[0], LAST[1], rule]).await;
                let m = w.standing().await;
                assert!(w.core.store.restate_rule(&m.id, new).await.unwrap());
                if there {
                    w.set(&w.ics().replace(rule, "RRULE:FREQ=WEEKLY;INTERVAL=2"));
                }
                if between {
                    w.pass().await;
                    w.is_quiet(&case).await;
                }
                assert!(w.core.complete_moment(&m.id).await.unwrap());
                for _ in 0..2 {
                    w.pass().await;
                }
                w.is_quiet(&case).await;
                let next = if there { Some(week(2)) } else { next };
                let open: Vec<_> = w.open().await.into_iter().map(|(_, due)| due).collect();
                assert_eq!(open, Vec::from_iter(next.map(Some)), "{case}");
                let t = w.todo();
                assert_eq!(t.side.done, next.is_none(), "{case}: {}", w.ics());
                assert_eq!(w.nc.uids("tasks").len(), 1, "{case}");
                let rule = match next {
                    Some(_) => w.standing().await.rule,
                    None => None,
                };
                let series = t.series.map(|s| (s.rule, s.slot, s.left));
                results.push((t.side, series, rule));
            }
            assert_eq!(
                results[0], results[1],
                "{rule} to {new:?}, there too: {there}"
            );
        }
    }
}

/// Once refused, it is not asked again, and the tick stands.
#[tokio::test]
async fn a_rule_changed_and_ticked_at_once_is_refused_once() {
    let w = World::series(PLANTS).await;
    let m = w.standing().await;
    let store = &w.core.store;
    assert!(store.restate_rule(&m.id, Some("FREQ=DAILY")).await.unwrap());
    w.tick(App::Engram).await;
    w.nc.read_only("tasks");
    assert_eq!(w.pass().await.refused, 1);
    w.is_quiet("refused").await;
    assert_eq!(w.standing().await.at, Some(week(0) + DAY));
}

/// What the reminder was before its to-do repeated is no change of the rule.
#[tokio::test]
async fn a_rule_from_before_the_series_is_not_sent() {
    for (own, is_excepted) in [
        (None, false),
        (Some("FREQ=WEEKLY"), false),
        (None, true),
        (Some("FREQ=WEEKLY"), true),
    ] {
        let w = world().await;
        let (m, uid) = w.sent("Pay rent", own).await;
        let store = &w.core.store;
        store
            .move_moment(&m.id, AT + HOUR, "Europe/Berlin")
            .await
            .unwrap();
        w.pass().await;
        assert!(w.core.complete_moment(&m.id).await.unwrap());
        let ics = w.nc.get("tasks", &uid).unwrap();
        let mut ics = ics.replace("END:VTODO", "RRULE:FREQ=DAILY\r\nEND:VTODO");
        if is_excepted {
            let id = crate::web::dav::ical::utc(AT + HOUR);
            let one = format!(
                "BEGIN:VTODO\r\nUID:{uid}\r\nRECURRENCE-ID:{id}\r\nSTATUS:COMPLETED\r\n\
                 END:VTODO\r\nEND:VCALENDAR"
            );
            ics = ics.replace("END:VCALENDAR", &one);
        }
        w.nc.put("tasks", &uid, &ics);
        for _ in 0..2 {
            w.pass().await;
        }
        w.is_quiet("repeats now").await;
        let now = w.standing().await;
        let case = format!("{own:?}, excepted: {is_excepted}");
        assert_eq!(now.rule.as_deref(), Some("FREQ=DAILY"), "{case}");
        assert_eq!(now.at, Some(AT + HOUR + DAY), "{case}");
    }
}

/// The next date is one the entry leaves out, so engram's row has yet to be moved on.
#[tokio::test]
async fn an_act_on_a_date_left_out_during_the_write_stands() {
    let out = [PLANTS, &["EXDATE;TZID=Europe/Berlin:20261006T080000"]].concat();
    for act in ["rename", "move", "snooze"] {
        let w = World::series(&out).await;
        w.tick(App::Engram).await;
        let armed = w.standing().await;
        let to = armed.at.unwrap() + DAY;
        let (core, id) = (w.core.clone(), armed.id.clone());
        let aid = armed.artifact_id.clone();
        w.nc.before_next_write(move |_| async move {
            let store = &core.store;
            match act {
                "rename" => {
                    let name = Some("Water them all");
                    store.update_artifact_title(&aid, name).await.unwrap();
                    store.person_edited(&aid, true).await.unwrap();
                }
                "move" => store.move_moment(&id, to, "Europe/Berlin").await.unwrap(),
                _ => assert!(store.snooze(&id, to).await.unwrap()),
            }
        });
        for _ in 0..3 {
            w.pass().await;
        }
        w.is_quiet(act).await;
        let now = w.standing().await;
        let due = if act == "rename" { week(2) } else { to };
        assert_eq!((now.effective(), now.id), (Some(due), armed.id), "{act}");
        let title = if act == "rename" {
            "Water them all"
        } else {
            "Water the plants"
        };
        let side = w.there("s1");
        assert_eq!((side.due, side.title.as_str()), (Some(due), title), "{act}");
        assert!(w.link().await.refused.is_none(), "{act}");
    }
}

/// Moved there, ticked here, and the pass that wrote both stopped before it noted so. What a person
/// does until the next one counts from the date the entry has by then.
#[tokio::test]
async fn an_act_after_a_stopped_write_of_a_moved_date_counts_once() {
    let endless = [&PLANTS[..5], &["RRULE:FREQ=WEEKLY"]].concat();
    for (act, next) in [
        ("nothing", week(1) + DAY),
        ("tick", week(2) + DAY),
        ("snooze", week(1) + HOUR),
    ] {
        let w = World::series(&endless).await;
        let to = Change {
            due: Some(Some(week(0) + DAY)),
            ..Change::default()
        };
        w.set(&ical::edit(&w.ics(), &to, BERLIN, NOW).unwrap());
        w.tick(App::Engram).await;
        w.nc.drop_answer_after_write();
        assert!(w.try_pass().await.is_err(), "{act}");
        assert_eq!(w.there("s1").due, Some(week(1) + DAY), "{act}");
        match act {
            "tick" => w.tick(App::Engram).await,
            "snooze" => {
                let id = w.standing().await.id;
                assert!(w.core.store.snooze(&id, next).await.unwrap());
            }
            _ => {}
        }
        for _ in 0..2 {
            w.pass().await;
        }
        w.is_quiet(act).await;
        assert_eq!(w.standing().await.effective(), Some(next), "{act}");
        assert_eq!(w.there("s1").due, Some(next), "{act}");
        let done = 1 + usize::from(act == "tick");
        assert_eq!(w.finished().await, done, "{act}");
    }
}
