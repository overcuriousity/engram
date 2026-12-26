use super::ticker::every_account;
use super::*;
use crate::core::context::Clock;
use crate::core::test_support::{seed_artifact, test_core};
use crate::store::Store;
use crate::store::control::Control;
use crate::store::moments::{Kind, NewMoment, Source};
use crate::tenants::Tenants;
use crate::tenants::test_support::{test_tenants, two_tenants};
use crate::todo_sync::fake::{FakeCalDav, PASSWORD, USER};
use crate::todo_sync::ical::{self, Change};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;
use tokio::sync::watch;

/// 2026-08-21, 15:52 in Berlin.
const NOW: i64 = 1_787_320_320;
/// 2026-09-01, 09:00 in Berlin.
const AT: i64 = 1_788_246_000;

struct World {
    core: Core,
    nc: FakeCalDav,
}

/// An account with two ticked lists, stored and not started.
async fn world() -> World {
    world_with(test_core().await).await
}

async fn world_with(mut core: Core) -> World {
    core.clock = Clock::Fixed(NOW);
    let nc = FakeCalDav::start().await;
    let store = &core.store;
    store.control.provision(&store.subject, None).await.unwrap();
    let w = World { core, nc };
    let mut account = w.nc.account();
    account.target = w.nc.add_list("tasks", "Tasks");
    account.lists = vec![account.target.clone(), w.nc.add_list("home", "Home")];
    w.store_account(&account).await;
    w
}

/// The same with `n` to-dos that came in after Start.
async fn running(n: usize) -> World {
    started(world().await, n).await
}

async fn started(w: World, n: usize) -> World {
    for i in 0..n {
        w.put("tasks", i);
    }
    w.answer(Answer::Start).await;
    assert_eq!(w.phase().await, Phase::Running);
    assert_eq!(w.open().await, n);
    w
}

fn put(nc: &FakeCalDav, list: &str, uid: &str, title: &str) {
    nc.put(
        list,
        uid,
        &format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:{uid}\r\nSUMMARY:{title}\r\n\
             DUE:20260901T070000Z\r\nEND:VTODO\r\nEND:VCALENDAR\r\n"
        ),
    );
}

/// The same, due every week.
fn put_weekly(nc: &FakeCalDav, uid: &str, title: &str) {
    put(nc, "tasks", uid, title);
    let ics = nc.get("tasks", uid).unwrap();
    let ics = ics.replace("END:VTODO", "RRULE:FREQ=WEEKLY\r\nEND:VTODO");
    nc.put("tasks", uid, &ics);
}

fn errands(of: std::ops::Range<usize>) -> Vec<String> {
    of.map(|i| format!("Errand {i}")).collect()
}

async fn remind(core: &Core, title: &str) -> String {
    let artifact_id = seed_artifact(core, title).await;
    let new = NewMoment {
        artifact_id: artifact_id.clone(),
        kind: Kind::Due,
        at: Some(AT),
        tz: "Europe/Berlin".into(),
        rule: None,
        source: Source::Set,
        span: None,
        series_id: None,
    };
    core.store.insert_moment(&new).await.unwrap();
    artifact_id
}

async fn start(core: &Core, account: &Account) -> Result<()> {
    once(core, account, None).await?;
    let digest = state(core, account).await?.digest;
    answer(core, account, None, Answer::Start, &digest).await
}

/// The names of the open reminders.
async fn open_in(core: &Core) -> Vec<String> {
    let rows = core.store.calendar_rows(i64::MAX).await.unwrap();
    let mut names: Vec<_> = rows.into_iter().map(|r| r.title).collect();
    names.sort();
    names
}

impl World {
    async fn store_account(&self, a: &Account) {
        let store = &self.core.store;
        store
            .control
            .set_nextcloud(&store.subject, Some(a))
            .await
            .unwrap();
        account_stored(&self.core).await.unwrap();
    }

    async fn account(&self) -> Account {
        let store = &self.core.store;
        let stored = store.control.nextcloud(&store.subject).await.unwrap();
        stored.unwrap()
    }

    async fn once(&self) {
        once(&self.core, &self.account().await, None).await.unwrap();
    }

    /// As the page does it: what is answered was shown before.
    async fn answer(&self, a: Answer) {
        let waits = matches!(
            self.phase().await,
            Phase::Preview | Phase::Held | Phase::Review
        );
        if waits && self.state().await.shown.is_none() {
            self.once().await;
        }
        self.answer_to(a, &self.state().await.digest).await;
    }

    async fn answer_to(&self, a: Answer, digest: &str) {
        let account = self.account().await;
        answer(&self.core, &account, None, a, digest).await.unwrap();
    }

    /// The list `other` is there, not ticked, and cannot be searched, so nobody can say whether a
    /// missing to-do was moved to it.
    fn hide_other(&self) {
        let href = self.nc.add_list("other", "Other");
        self.nc.refuse(&href, 500);
    }

    /// Has nobody say whether a missing to-do is gone: for want of a list that can be searched, or
    /// as one entry is listed and never returned.
    fn hide(&self, share: bool) {
        if share {
            self.hide_other();
            return;
        }
        put(&self.nc, "home", "broken", "Never seen");
        let href = self.nc.href("home", "broken").unwrap();
        self.nc.withhold(&href);
    }

    fn unhide(&self, share: bool) {
        if share {
            self.nc.remove_list("other");
        } else {
            self.nc.delete("home", "broken");
        }
    }

    async fn move_in_engram(&self, uid: &str) {
        let links = self.links().await;
        let l = links.iter().find(|l| l.uid == uid).unwrap();
        let core = &self.core;
        let moved = core.edit_reminder(&l.artifact_id, AT + 3_600, "Europe/Berlin", None);
        moved.await.unwrap();
    }

    /// How many requests one look takes.
    async fn requests_of_a_look(&self) -> usize {
        let before = self.nc.requests();
        self.once().await;
        self.nc.requests() - before
    }

    /// As the update to the version that follows rules leaves a base.
    async fn update(&self) {
        let store = &self.core.store;
        // runtime: takes the base back to the older schema.
        sqlx::raw_sql("ALTER TABLE todo_sync DROP COLUMN series_ok")
            .execute(&store.pool)
            .await
            .unwrap();
        store.migrate().await.unwrap();
    }

    async fn agreed(&self) -> bool {
        self.core.store.todo_run().await.unwrap().series_ok
    }

    /// Running, updated, and two to-dos that repeat wait.
    async fn waiting(n: usize) -> World {
        let w = running(n).await;
        w.update().await;
        put_weekly(&w.nc, "r1", "Take out the bins");
        put_weekly(&w.nc, "r2", "Water the plants");
        w.once().await;
        assert_eq!(w.waits().await, ["Take out the bins", "Water the plants"]);
        w
    }

    /// The repeating to-dos that wait while the rest goes on.
    async fn waits(&self) -> Vec<String> {
        let state = self.state().await;
        assert_eq!(state.phase, Phase::Running);
        assert_eq!(state.shown.is_some(), !state.digest.is_empty());
        state.shown.map(|s| s.added_here).unwrap_or_default()
    }

    async fn state(&self) -> State {
        state(&self.core, &self.account().await).await.unwrap()
    }

    async fn phase(&self) -> Phase {
        self.state().await.phase
    }

    async fn shown(&self) -> Shown {
        self.state().await.shown.unwrap()
    }

    fn put(&self, list: &str, i: usize) {
        put(&self.nc, list, &format!("u{i}"), &format!("Errand {i}"));
    }

    fn tick(&self, uid: &str) {
        let done = Change {
            done: Some(true),
            ..Change::default()
        };
        let ics = self.nc.get("tasks", uid).unwrap();
        let new = ical::edit(&ics, &done, &jiff::tz::TimeZone::UTC, NOW).unwrap();
        self.nc.put("tasks", uid, &new);
    }

    fn writes(&self) -> usize {
        self.nc.count("PUT") + self.nc.count("DELETE")
    }

    async fn open(&self) -> usize {
        open_in(&self.core).await.len()
    }

    async fn links(&self) -> Vec<Link> {
        let key = self.account().await.key();
        self.core.store.todo_links(&key).await.unwrap()
    }

    /// Deletes the first `n` entries on one side.
    async fn delete(&self, n: usize, in_engram: bool) {
        for i in 0..n {
            let uid = format!("u{i}");
            if in_engram {
                let links = self.links().await;
                let l = links.iter().find(|l| l.uid == uid).unwrap();
                self.core.trash_artifact(&l.artifact_id).await.unwrap();
            } else {
                self.nc.delete("tasks", &uid);
            }
        }
    }

    /// Runs, and another pass has nothing to do.
    async fn is_quiet(&self, case: &str) {
        let (writes, links, open) = (self.writes(), self.links().await, self.open().await);
        self.once().await;
        assert_eq!(self.phase().await, Phase::Running, "{case}");
        assert_eq!(self.writes(), writes, "{case}: a second pass wrote");
        assert_eq!(self.links().await, links, "{case}: a link changed");
        assert_eq!(self.open().await, open, "{case}");
    }
}

#[tokio::test]
async fn nothing_is_written_before_start() {
    let w = world().await;
    w.put("tasks", 1);
    remind(&w.core, "Pay rent").await;
    assert!(w.state().await.shown.is_none(), "nothing has been read yet");
    w.once().await;
    w.once().await;
    let account = w.account().await;
    let plan = preview(&w.core, &account, None).await.unwrap();
    assert_eq!(plan.steps.len(), 2);

    let requests = w.nc.requests();
    let state = w.state().await;
    assert_eq!(state.phase, Phase::Preview);
    assert_eq!((state.last_ok, state.next_try), (None, None));
    let shown = state.shown.unwrap();
    assert_eq!(shown.added_here, ["Errand 1"]);
    assert_eq!(shown.added_there, ["Pay rent"]);
    assert!(shown.removed_here.is_empty() && shown.removed_there.is_empty());
    assert_eq!(w.nc.requests(), requests, "the page contacts nobody");
    // The two buttons of another phase do nothing here.
    w.answer(Answer::DeleteThem).await;
    w.answer(Answer::KeepAndRestore).await;
    assert_eq!((w.writes(), w.open().await), (0, 1));
    assert!(w.links().await.is_empty());
}

#[tokio::test]
async fn start_links_equal_ones_and_adds_the_rest() {
    let w = world().await;
    w.put("tasks", 1);
    w.put("tasks", 2);
    remind(&w.core, "Errand 1").await;
    remind(&w.core, "Pay rent").await;
    w.answer(Answer::Start).await;
    let state = w.state().await;
    assert_eq!((state.phase, state.last_ok), (Phase::Running, Some(NOW)));
    assert!(state.shown.is_none() && state.problem.is_none());
    assert_eq!(open_in(&w.core).await, ["Errand 1", "Errand 2", "Pay rent"]);
    assert_eq!(w.nc.uids("tasks").len(), 3);
    w.is_quiet("started").await;
}

/// With `n` of `of` gone on one side: whether the brake holds.
async fn holds(n: usize, of: usize, in_engram: bool) -> bool {
    let w = running(of).await;
    w.delete(n, in_engram).await;
    remind(&w.core, "Pay rent").await;
    let (writes, open) = (w.writes(), w.open().await);
    w.once().await;
    if w.phase().await == Phase::Running {
        assert_eq!(w.nc.uids("tasks").len(), of - n + 1);
        assert_eq!(w.open().await, of - n + 1);
        return false;
    }
    assert_eq!(w.phase().await, Phase::Held);
    assert_eq!((w.writes(), w.open().await), (writes, open), "not a thing");
    let shown = w.shown().await;
    let gone = (shown.removed_here.len(), shown.removed_there.len());
    assert_eq!(gone, if in_engram { (0, n) } else { (n, 0) });
    true
}

#[tokio::test]
async fn the_brake_holds_at_six_of_ten() {
    for in_engram in [false, true] {
        assert!(holds(6, 10, in_engram).await, "in engram: {in_engram}");
    }
}

#[tokio::test]
async fn the_brake_does_not_hold_at_five() {
    for in_engram in [false, true] {
        assert!(!holds(5, 5, in_engram).await, "in engram: {in_engram}");
    }
}

#[tokio::test]
async fn the_brake_does_not_hold_at_six_of_twenty() {
    for in_engram in [false, true] {
        assert!(!holds(6, 20, in_engram).await, "in engram: {in_engram}");
    }
}

#[tokio::test]
async fn each_side_is_measured_by_itself() {
    let w = running(8).await;
    w.delete(4, false).await;
    for l in w.links().await.iter().filter(|l| l.uid.as_str() > "u3") {
        w.core.trash_artifact(&l.artifact_id).await.unwrap();
    }
    w.once().await;
    assert_eq!(w.phase().await, Phase::Running, "four on each side");
    assert_eq!(w.open().await, 0);
}

#[tokio::test]
async fn a_missing_list_holds_and_each_answer_ends_it() {
    for keep in [false, true] {
        let case = format!("keep: {keep}");
        let w = running(1).await;
        w.put("home", 9);
        w.once().await;
        assert_eq!(w.open().await, 2);
        w.nc.remove_list("home");
        w.once().await;
        assert_eq!(w.phase().await, Phase::Held, "{case}");
        assert_eq!(w.open().await, 2, "{case}");
        let shown = w.shown().await;
        assert_eq!(shown.missing_lists, 1);
        assert_eq!(shown.removed_here, ["Errand 9"]);

        let word = if keep {
            Answer::KeepAndRestore
        } else {
            Answer::DeleteThem
        };
        w.answer(word).await;
        let account = w.account().await;
        assert_eq!(
            account.lists,
            std::slice::from_ref(&account.target),
            "{case}"
        );
        let left = 1 + usize::from(keep);
        assert_eq!(w.nc.uids("tasks").len(), left, "{case}");
        assert_eq!(w.open().await, left, "{case}");
        assert!(w.state().await.problem.is_none(), "{case}");
        w.is_quiet(&case).await;
    }
}

#[tokio::test]
async fn a_missing_list_with_nothing_in_it_only_says_so() {
    let w = running(1).await;
    w.nc.remove_list("home");
    w.put("tasks", 2);
    w.once().await;
    let state = w.state().await;
    assert_eq!((state.phase, w.open().await), (Phase::Running, 2));
    assert!(state.problem.unwrap().contains("no longer on the server"));
}

#[tokio::test]
async fn a_gone_list_for_new_reminders_is_asked_for_again() {
    let w = running(1).await;
    w.nc.remove_list("tasks");
    w.once().await;
    w.answer(Answer::KeepAndRestore).await;
    let state = w.state().await;
    assert_eq!((state.phase, w.open().await), (Phase::Running, 1));
    assert!(state.problem.unwrap().contains("new reminders"));
    let mut account = w.account().await;
    account.target = account.lists[0].clone();
    w.store_account(&account).await;
    w.once().await;
    assert_eq!(w.nc.uids("home").len(), 1, "kept, and sent out now");
    assert!(w.state().await.problem.is_none());
}

#[tokio::test]
async fn delete_them_deletes() {
    for in_engram in [false, true] {
        let w = running(8).await;
        w.delete(6, in_engram).await;
        w.once().await;
        w.answer(Answer::Start).await;
        assert_eq!(w.phase().await, Phase::Held, "Start is no answer to this");
        w.answer(Answer::DeleteThem).await;
        assert_eq!(w.nc.uids("tasks").len(), 2);
        assert_eq!(w.open().await, 2);
        w.is_quiet(&format!("in engram: {in_engram}")).await;
    }
}

#[tokio::test]
async fn delete_them_deletes_only_what_was_shown() {
    let w = running(10).await;
    w.delete(6, false).await;
    w.once().await;
    w.nc.delete("tasks", "u8");
    w.answer(Answer::DeleteThem).await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Held, 10));
    assert_eq!(w.shown().await.removed_here.len(), 7);
    w.answer(Answer::DeleteThem).await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Running, 3));
}

#[tokio::test]
async fn keep_and_restore_restores() {
    for in_engram in [false, true] {
        let w = running(8).await;
        let before = open_in(&w.core).await;
        w.delete(6, in_engram).await;
        w.once().await;
        w.answer(Answer::KeepAndRestore).await;
        let mut uids = w.nc.uids("tasks");
        uids.sort();
        assert_eq!(uids.len(), 8);
        let renewed = uids.iter().filter(|u| u.starts_with("engram-")).count();
        assert_eq!(renewed, if in_engram { 0 } else { 6 });
        assert_eq!(open_in(&w.core).await, before);
        w.is_quiet(&format!("in engram: {in_engram}")).await;
    }
}

/// A write of a stopped answer that lands after the look: nothing is done unseen, and the next
/// answer goes through.
#[tokio::test]
async fn what_was_kept_only_after_the_look_is_shown_before_it_goes_out() {
    let w = running(8).await;
    w.delete(6, false).await;
    w.once().await;
    let key = w.account().await.key();
    let kept = w.core.store.keep_todo_link(&key, "u0", true).await;
    kept.unwrap();
    w.answer(Answer::KeepAndRestore).await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Held, 8));
    assert_eq!(w.nc.uids("tasks").len(), 2);
    w.answer(Answer::KeepAndRestore).await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Running, 8));
    assert_eq!(w.nc.uids("tasks").len(), 8);
}

/// An answer dropped at one point after another, as a stop of engram would.
#[tokio::test]
async fn an_answer_stopped_anywhere_is_kept_to_or_asked_for_again() {
    for a in [Answer::KeepAndRestore, Answer::DeleteThem] {
        for in_engram in [false, true] {
            for turns in (1..).step_by(61) {
                // On disk: a store in memory ends with the connection that was stopped.
                let dir = tempfile::tempdir().unwrap();
                let file = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
                let control = Control::connect(&file("control.db")).await.unwrap();
                let mut core = test_core().await;
                let store = Store::connect(&file("engram.db"), control, "someone").await;
                core.store = store.unwrap();
                let w = started(world_with(core).await, 8).await;
                w.delete(6, in_engram).await;
                w.once().await;
                let account = w.account().await;
                let digest = w.state().await.digest;
                let mut left = turns;
                let mut work = Box::pin(answer(&w.core, &account, None, a, &digest));
                let whole = std::future::poll_fn(|cx| {
                    if work.as_mut().poll(cx).is_ready() {
                        return Poll::Ready(true);
                    }
                    left -= 1;
                    if left == 0 {
                        Poll::Ready(false)
                    } else {
                        Poll::Pending
                    }
                })
                .await;
                drop(work);
                w.once().await;
                // Twice at most: a write that was under way when the answer was dropped can land
                // after this look, and what was not shown is asked about again.
                for _ in 0..2 {
                    if w.phase().await == Phase::Held {
                        w.answer(a).await;
                    }
                }
                let case = format!("{a:?}, in engram: {in_engram}, after {turns}");
                let want = if a == Answer::DeleteThem { 2 } else { 8 };
                assert_eq!(w.open().await, want, "{case}");
                assert_eq!(w.nc.uids("tasks").len(), want, "{case}");
                w.is_quiet(&case).await;
                if whole {
                    break;
                }
            }
        }
    }
}

/// Removed in each way engram has: the reminder alone, and with nothing left to bring back.
#[tokio::test]
async fn keep_and_restore_brings_back_what_left_no_trace() {
    let w = world().await;
    for i in 0..6 {
        remind(&w.core, &format!("Errand {i}")).await;
    }
    w.answer(Answer::Start).await;
    let names = open_in(&w.core).await;
    for (i, l) in w.links().await.iter().enumerate() {
        if i % 2 == 0 {
            assert!(w.core.clear_reminder(&l.artifact_id).await.unwrap());
        } else {
            w.core.trash_artifact(&l.artifact_id).await.unwrap();
        }
    }
    w.core.purge_trash(-1).await.unwrap();
    w.once().await;
    assert_eq!(w.phase().await, Phase::Held);
    assert_eq!(w.shown().await.removed_there.len(), 6);
    w.answer(Answer::KeepAndRestore).await;
    assert_eq!(open_in(&w.core).await, names);
    assert_eq!(w.nc.uids("tasks").len(), 6);
    assert!(w.links().await.iter().all(|l| l.dropped.is_none()));
    w.is_quiet("brought back").await;
}

#[tokio::test]
async fn what_is_put_back_in_nextcloud_ends_the_hold() {
    let w = running(8).await;
    w.delete(6, false).await;
    w.once().await;
    for i in 0..5 {
        w.put("tasks", i);
    }
    w.once().await;
    assert_eq!(w.phase().await, Phase::Held, "one is still asked about");
    assert_eq!((w.shown().await.removed_here.len(), w.open().await), (1, 8));
    w.put("tasks", 5);
    w.once().await;
    assert_eq!(w.open().await, 8);
    w.is_quiet("all back").await;
}

#[tokio::test]
async fn a_failed_answer_changes_nothing() {
    for a in [Answer::DeleteThem, Answer::KeepAndRestore] {
        let w = running(8).await;
        w.delete(6, false).await;
        w.once().await;
        w.nc.fail_next(503);
        w.answer(a).await;
        let state = w.state().await;
        assert_eq!((state.phase, w.open().await), (Phase::Held, 8));
        assert_eq!(
            state.problem.as_deref(),
            Some("The server answered with status 503.")
        );
        assert_eq!(state.shown.unwrap().removed_here.len(), 6, "still asked");
    }
}

#[tokio::test]
async fn a_refused_password_stops_until_changed() {
    let mut w = running(1).await;
    let mut account = w.account().await;
    account.password = "wrong".into();
    let store = w.core.store.clone();
    let set = async |a: &Account| {
        let set = store.control.set_nextcloud(&store.subject, Some(a));
        set.await.unwrap();
    };
    set(&account).await;
    w.once().await;
    let state = w.state().await;
    assert_eq!((state.phase, state.next_try), (Phase::Stopped, None));
    assert_eq!(state.last_ok, Some(NOW));
    let problem = state.problem.unwrap();
    assert_eq!(problem, "The server refused the user name or password.");

    let requests = w.nc.requests();
    w.core.clock = Clock::Fixed(NOW + 86_400);
    if_due(&w.core, None).await.unwrap();
    w.once().await;
    assert_eq!(w.nc.requests(), requests, "not contacted again");

    account.password = PASSWORD.into();
    w.store_account(&account).await;
    if_due(&w.core, None).await.unwrap();
    let state = w.state().await;
    assert_eq!((state.phase, state.problem), (Phase::Running, None));
    assert_eq!(state.last_ok, Some(NOW + 86_400));
}

#[tokio::test]
async fn a_refused_password_keeps_a_phase_that_waits() {
    for phase in [Phase::Preview, Phase::Held, Phase::Review] {
        let mut w = running(8).await;
        match phase {
            Phase::Preview => {
                let mut account = w.account().await;
                account.lists.push(w.nc.add_list("more", "More"));
                w.store_account(&account).await;
            }
            Phase::Held => w.delete(6, false).await,
            _ => {
                let mut run = w.core.store.todo_run().await.unwrap();
                run.phase = "review".into();
                w.core.store.save_todo_run(&run).await.unwrap();
            }
        }
        w.once().await;
        assert_eq!(w.phase().await, phase);
        w.nc.fail_next(401);
        w.once().await;
        let state = w.state().await;
        assert_eq!(state.phase, phase);
        assert!(state.problem.unwrap().contains("refused the user name"));
        assert_eq!(state.next_try, None);

        let requests = w.nc.requests();
        w.core.clock = Clock::Fixed(NOW + 86_400);
        if_due(&w.core, None).await.unwrap();
        assert_eq!(w.nc.requests(), requests, "{phase:?}: not tried again");
        w.store_account(&w.account().await).await;
        if_due(&w.core, None).await.unwrap();
        let state = w.state().await;
        assert_eq!((state.phase, state.problem), (phase, None));
        assert!(state.shown.is_some());
    }
}

/// The page stores a new password while a pass still asks with the old one.
#[tokio::test]
async fn an_answer_to_an_old_password_does_not_stop_the_new_one() {
    let w = running(1).await;
    let mut new = w.account().await;
    new.password = "another".into();
    let core = w.core.clone();
    w.nc.before_request(1, |nc| async move {
        let store = &core.store;
        let set = store.control.set_nextcloud(&store.subject, Some(&new));
        set.await.unwrap();
        nc.fail_next(401);
    });
    w.once().await;
    let state = w.state().await;
    assert_eq!((state.phase, state.problem), (Phase::Running, None));
}

#[tokio::test]
async fn pauses_grow_to_fifteen_minutes_and_reset() {
    let mut w = running(1).await;
    let mut now = NOW;
    for minutes in [2, 4, 8, 15, 15] {
        w.nc.fail_next(503);
        if_due(&w.core, None).await.unwrap();
        let state = w.state().await;
        assert_eq!(state.phase, Phase::Running);
        assert_eq!(state.next_try, Some(now + minutes * 60));
        assert_eq!(state.last_ok, Some(NOW));

        let requests = w.nc.requests();
        now += minutes * 60;
        w.core.clock = Clock::Fixed(now - 1);
        if_due(&w.core, None).await.unwrap();
        assert_eq!(w.nc.requests(), requests, "within {minutes} minutes");
        w.core.clock = Clock::Fixed(now);
    }
    if_due(&w.core, None).await.unwrap();
    let state = w.state().await;
    assert_eq!((state.last_ok, state.next_try), (Some(now), None));
    assert_eq!(state.problem, None);
    w.nc.fail_next(503);
    if_due(&w.core, None).await.unwrap();
    assert_eq!(w.state().await.next_try, Some(now + 120));
}

#[tokio::test]
async fn a_waiting_sync_is_looked_at_every_fifteen_minutes_and_at_once_on_an_answer() {
    let mut w = running(8).await;
    w.delete(6, false).await;
    if_due(&w.core, None).await.unwrap();
    assert_eq!(w.phase().await, Phase::Held);
    let requests = w.nc.requests();
    w.core.clock = Clock::Fixed(NOW + 899);
    if_due(&w.core, None).await.unwrap();
    assert_eq!(w.nc.requests(), requests);
    w.core.clock = Clock::Fixed(NOW + 900);
    if_due(&w.core, None).await.unwrap();
    assert!(w.nc.requests() > requests);
    w.answer(Answer::DeleteThem).await;
    assert_eq!(w.open().await, 2);
    // A clock that was ahead does not keep it waiting.
    let mut run = w.core.store.todo_run().await.unwrap();
    run.next_try = NOW + 86_400;
    w.core.store.save_todo_run(&run).await.unwrap();
    let requests = w.nc.requests();
    if_due(&w.core, None).await.unwrap();
    assert!(w.nc.requests() > requests);
}

#[tokio::test]
async fn a_paused_account_is_not_contacted() {
    let (tenants, t, _, _dir) = two_tenants().await;
    let nc = FakeCalDav::start().await;
    let mut account = nc.account();
    account.lists = vec![nc.add_list("tasks", "Tasks")];
    account.target = account.lists[0].clone();
    account.paused = true;
    let control = tenants.control();
    control
        .set_nextcloud("sub-a", Some(&account))
        .await
        .unwrap();
    every_account(&tenants).await;
    once(&t.core, &account, None).await.unwrap();
    answer(&t.core, &account, None, Answer::Start, "")
        .await
        .unwrap();
    assert_eq!(nc.requests(), 0);
    account.paused = false;
    control
        .set_nextcloud("sub-a", Some(&account))
        .await
        .unwrap();
    every_account(&tenants).await;
    assert!(nc.requests() > 0);
}

#[tokio::test]
async fn removing_and_connecting_again_doubles_nothing() {
    let w = running(3).await;
    remind(&w.core, "Pay rent").await;
    w.once().await;
    let account = w.account().await;
    let store = &w.core.store;
    let removed = store.control.set_nextcloud(&store.subject, None);
    removed.await.unwrap();
    w.put("tasks", 7);
    if_due(&w.core, None).await.unwrap();
    assert_eq!(open_in(&w.core).await.len(), 4, "nobody asks any more");

    w.store_account(&account).await;
    w.once().await;
    assert_eq!((w.open().await, w.nc.uids("tasks").len()), (5, 5));
    w.is_quiet("connected again").await;
}

#[tokio::test]
async fn another_account_starts_with_no_links() {
    let w = running(2).await;
    let other = FakeCalDav::start().await;
    let mut account = other.account();
    account.target = other.add_list("tasks", "Tasks");
    account.lists = vec![account.target.clone()];
    put(&other, "tasks", "x1", "Errand 1");
    w.store_account(&account).await;
    let state = w.state().await;
    assert_eq!((state.phase, state.last_ok), (Phase::Preview, None));
    w.once().await;
    assert_eq!(other.count("PUT"), 0);
    let shown = w.shown().await;
    assert_eq!(shown.added_there, ["Errand 0"], "the equal one is linked");
    assert!(shown.added_here.is_empty() && shown.removed_here.is_empty());
    w.answer(Answer::Start).await;
    assert_eq!((w.open().await, other.uids("tasks").len()), (2, 2));
    assert_eq!(w.links().await.len(), 2);
}

#[tokio::test]
async fn a_further_list_waits_for_start_and_one_less_does_not() {
    let w = running(1).await;
    let mut account = w.account().await;
    let home = account.lists.pop().unwrap();
    w.store_account(&account).await;
    w.once().await;
    assert_eq!(w.phase().await, Phase::Running);

    w.put("home", 5);
    account.lists.push(home);
    w.store_account(&account).await;
    w.once().await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Preview, 1));
    assert_eq!(w.shown().await.added_here, ["Errand 5"]);
    w.answer(Answer::Start).await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Running, 2));
}

#[tokio::test]
async fn start_does_not_pass_the_brake() {
    let w = running(8).await;
    let mut account = w.account().await;
    account.lists.push(w.nc.add_list("more", "More"));
    w.store_account(&account).await;
    w.delete(6, false).await;
    w.answer_to(Answer::Start, "").await;
    assert_eq!(w.phase().await, Phase::Preview, "these were not shown yet");
    w.answer(Answer::Start).await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Held, 8));
    w.answer(Answer::DeleteThem).await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Running, 2));
}

#[tokio::test]
async fn the_page_reads_what_is_not_synced() {
    let w = running(1).await;
    w.nc.put(
        "tasks",
        "r1",
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:r1\r\nSUMMARY:Pay rent\r\n\
         DUE:20260901T070000Z\r\nRRULE:FREQ=HOURLY\r\nEND:VTODO\r\nEND:VCALENDAR\r\n",
    );
    w.nc.put("tasks", "bad", "BEGIN:VTODO nonsense");
    let l = w.links().await.remove(0);
    w.nc.refuse(&l.href, 403);
    let done = w.core.complete_moment(&l.moment_id).await.unwrap();
    assert!(done);
    w.once().await;
    let state = w.state().await;
    assert_eq!(state.repeating, ["Pay rent"]);
    assert_eq!((state.unreadable, state.refused), (1, 1));

    // One it always fails on is counted with them, for as long as it does.
    let w = running(2).await;
    let l = w.links().await.remove(0);
    w.nc.refuse(&l.href, 500);
    w.core.complete_moment(&l.moment_id).await.unwrap();
    for _ in 0..2 {
        w.once().await;
        let state = w.state().await;
        assert_eq!((state.phase, state.refused), (Phase::Running, 1));
        assert_eq!(state.problem, None);
    }
    w.nc.accept(&l.href);
    w.once().await;
    assert_eq!(w.state().await.refused, 0);
}

#[tokio::test]
async fn a_restored_base_waits_for_the_owner() {
    use crate::backup::manifest::Backend;
    use crate::backup::restore::{RestoreOpts, restore_with, tests::backed_up};
    use crate::backup::take::take_with;

    let base = backed_up().await;
    let subject = base.subjects[0].clone();
    let nc = FakeCalDav::start().await;
    let open = async || {
        let control = Control::connect(&base.cfg.store.control_path).await;
        let mut core = test_core().await;
        core.clock = Clock::Fixed(NOW);
        let path = base.db(0);
        core.store = Store::connect(path.to_str().unwrap(), control.unwrap(), &subject)
            .await
            .unwrap();
        World {
            core,
            nc: nc.clone(),
        }
    };
    let close = async |w: World| {
        w.core.background.wait_idle().await;
        w.core.store.pool.close().await;
        w.core.store.control.pool.close().await;
    };

    let w = open().await;
    let mut account = nc.account();
    account.target = nc.add_list("tasks", "Tasks");
    account.lists = vec![account.target.clone()];
    w.store_account(&account).await;
    for i in 0..3 {
        w.put("tasks", i);
    }
    w.answer(Answer::Start).await;
    assert_eq!(w.open().await, 3);
    close(w).await;

    let archive = base.archive.with_file_name("synced");
    take_with(&base.cfg, &archive, false, Backend::Qdrant, &base.gens)
        .await
        .unwrap();
    let opts = RestoreOpts::default();
    let out = restore_with(&base.cfg, &archive, &opts, Backend::Qdrant, &base.gens);
    out.await.unwrap();

    let w = open().await;
    w.tick("u0");
    nc.delete("tasks", "u1");
    let writes = w.writes();
    assert_eq!(w.phase().await, Phase::Review);
    if_due(&w.core, None).await.unwrap();
    assert_eq!((w.phase().await, w.open().await), (Phase::Review, 3));
    assert_eq!(w.writes(), writes);
    let state = w.state().await;
    assert_eq!(state.shown.unwrap().removed_here, ["Errand 1"]);
    assert_eq!(state.changed_here, ["Errand 0"], "done since the backup");

    w.answer(Answer::Start).await;
    assert_eq!(open_in(&w.core).await, ["Errand 2"]);
    w.is_quiet("after the restore").await;
    close(w).await;
}

#[tokio::test]
async fn a_removed_password_is_erased() {
    // Nobody has an account any more, and the ticker erases it all the same, at its start.
    let (tenants, _dir) = test_tenants(8).await;
    let control = tenants.control();
    control.provision("sub-a", None).await.unwrap();
    let account = FakeCalDav::start().await.account();
    control
        .set_nextcloud("sub-a", Some(&account))
        .await
        .unwrap();
    control.set_nextcloud("sub-a", None).await.unwrap();
    let stored = async || {
        sqlx::query_scalar!("SELECT nextcloud FROM users WHERE subject = 'sub-a'")
            .fetch_one(&control.pool)
            .await
            .unwrap()
    };
    control
        .purge_removed_nextcloud(crate::store::now())
        .await
        .unwrap();
    assert!(stored().await.contains(PASSWORD), "it can still be undone");
    sqlx::query!(
        "UPDATE users SET nextcloud = json_set(nextcloud, '$.removed_at',
                                               json_extract(nextcloud, '$.removed_at') - 600)"
    )
    .execute(&control.pool)
    .await
    .unwrap();

    let (stop, stopped) = watch::channel(false);
    let ticker = spawn_ticker(tenants.clone(), stopped);
    tokio::time::timeout(Duration::from_secs(10), async {
        while stored().await.contains(PASSWORD) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("erased at the start");
    stop.send(true).unwrap();
    ticker.await.unwrap();
}

#[tokio::test]
async fn two_users_do_not_mix() {
    let (tenants, a, b, _dir) = two_tenants().await;
    let mut servers = Vec::new();
    for (t, name) in [(&a, "Apples"), (&b, "Bread")] {
        let nc = FakeCalDav::start().await;
        let mut account = nc.account();
        account.lists = vec![nc.add_list("tasks", "Tasks")];
        account.target = account.lists[0].clone();
        put(&nc, "tasks", "u1", name);
        remind(&t.core, &format!("{name}, mine")).await;
        let subject = &t.user.subject;
        let control = tenants.control();
        control
            .set_nextcloud(subject, Some(&account))
            .await
            .unwrap();
        servers.push((nc, account));
    }
    start(&a.core, &servers[0].1).await.unwrap();
    every_account(&tenants).await;
    assert_eq!(open_in(&a.core).await, ["Apples", "Apples, mine"]);
    assert_eq!(open_in(&b.core).await, ["Bread, mine"], "not started");
    start(&b.core, &servers[1].1).await.unwrap();
    every_account(&tenants).await;
    assert_eq!(open_in(&a.core).await, ["Apples", "Apples, mine"]);
    assert_eq!(open_in(&b.core).await, ["Bread", "Bread, mine"]);
    for (nc, _) in &servers {
        assert_eq!(nc.uids("tasks").len(), 2);
    }
}

/// Where one tenant answers for every subject, only its own account is synced with it.
#[tokio::test]
async fn an_account_never_reaches_another_users_base() {
    let w = world().await;
    let store = &w.core.store;
    let user = store.control.user(&store.subject).await.unwrap().unwrap();
    store.control.provision("other", None).await.unwrap();
    let other = FakeCalDav::start().await;
    let mut account = other.account();
    account.lists = vec![other.add_list("tasks", "Tasks")];
    store
        .control
        .set_nextcloud("other", Some(&account))
        .await
        .unwrap();
    let cfg = Arc::new(crate::config::Config::test_default());
    let tenants = Tenants::single(cfg, w.core.clone(), user);
    every_account(&tenants).await;
    assert_eq!(other.requests(), 0);
    assert!(w.nc.requests() > 0);
}

#[tokio::test]
async fn a_press_wakes_the_ticker_and_the_ticker_stops_on_shutdown() {
    let (tenants, t, _, _dir) = two_tenants().await;
    let nc = FakeCalDav::start().await;
    let (stop, stopped) = watch::channel(false);
    let ticker = spawn_ticker(tenants.clone(), stopped);
    // Its first round finds nobody.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let mut account = nc.account();
    account.lists = vec![nc.add_list("tasks", "Tasks")];
    account.target = account.lists[0].clone();
    let control = tenants.control();
    control
        .set_nextcloud("sub-a", Some(&account))
        .await
        .unwrap();
    account_stored(&t.core).await.unwrap();
    tenants.wake_todo_sync();
    tokio::time::timeout(Duration::from_secs(10), async {
        while state(&t.core, &account).await.unwrap().shown.is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("looked before the minute was over");

    // Also in the middle of a pass.
    let (arrived, arrives) = tokio::sync::oneshot::channel();
    nc.before_request(1, |_| async move {
        arrived.send(()).unwrap();
        tokio::time::sleep(Duration::from_secs(20)).await;
    });
    account_stored(&t.core).await.unwrap();
    tenants.wake_todo_sync();
    arrives.await.unwrap();
    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), ticker)
        .await
        .expect("stops")
        .unwrap();
}

#[tokio::test]
async fn a_page_action_and_the_ticker_take_turns() {
    let w = world().await;
    for i in 0..4 {
        w.put("tasks", i);
    }
    remind(&w.core, "Pay rent").await;
    tokio::join!(
        w.answer(Answer::Start),
        w.once(),
        w.answer(Answer::Start),
        w.once()
    );
    assert_eq!((w.open().await, w.nc.uids("tasks").len()), (5, 5));
    w.is_quiet("after all").await;

    let account = w.account().await;
    let requests = w.nc.requests();
    let _held = w.core.todo_lock.lock().await;
    let short = Duration::from_millis(400);
    let start = answer(&w.core, &account, None, Answer::Start, "");
    assert!(tokio::time::timeout(short, w.once()).await.is_err());
    assert!(tokio::time::timeout(short, start).await.is_err());
    let read = preview(&w.core, &account, None);
    assert!(tokio::time::timeout(short, read).await.is_err());
    assert_eq!(w.nc.requests(), requests);
}

#[tokio::test]
async fn an_answer_to_an_older_list_does_nothing() {
    for a in [Answer::DeleteThem, Answer::KeepAndRestore] {
        let w = running(10).await;
        w.delete(6, false).await;
        w.once().await;
        let older = w.state().await.digest;
        w.once().await;
        assert_eq!(w.state().await.digest, older, "the same list");
        w.nc.delete("tasks", "u8");
        // The ticker looks before the person presses.
        w.once().await;
        let writes = w.writes();
        w.answer_to(a, &older).await;
        assert_eq!((w.phase().await, w.open().await), (Phase::Held, 10));
        assert_eq!(w.writes(), writes);
        assert_eq!(w.shown().await.removed_here.len(), 7);
        w.answer(a).await;
        let left = if a == Answer::DeleteThem { 3 } else { 10 };
        assert_eq!((w.phase().await, w.open().await), (Phase::Running, left));
        assert_eq!(w.state().await.digest, "", "nothing is asked");
    }
}

#[tokio::test]
async fn start_from_an_old_tab_brings_in_nothing_unseen() {
    let w = world().await;
    w.put("tasks", 1);
    w.once().await;
    let older = w.state().await.digest;
    let mut account = w.account().await;
    account.lists.push(w.nc.add_list("more", "More"));
    w.put("more", 2);
    w.store_account(&account).await;
    w.answer_to(Answer::Start, &older).await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Preview, 0));
    assert_eq!(w.shown().await.added_here.len(), 2, "shown now");
    w.answer_to(Answer::Start, &older).await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Preview, 0));
    w.answer(Answer::Start).await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Running, 2));
}

#[tokio::test]
async fn start_adds_only_what_was_shown() {
    for in_engram in [false, true] {
        let w = world().await;
        w.put("tasks", 1);
        w.once().await;
        if in_engram {
            remind(&w.core, "Pay rent").await;
        } else {
            w.put("tasks", 2);
        }
        w.answer(Answer::Start).await;
        assert_eq!((w.phase().await, w.writes()), (Phase::Preview, 0));
        assert!(w.links().await.is_empty(), "in engram: {in_engram}");
        let shown = w.shown().await;
        assert_eq!(shown.added_here.len() + shown.added_there.len(), 2);
        w.answer(Answer::Start).await;
        assert_eq!((w.phase().await, w.open().await), (Phase::Running, 2));
    }
}

/// The lists were changed, and nobody has looked since: the stored list speaks of the old ones.
#[tokio::test]
async fn a_list_read_for_other_lists_is_not_shown() {
    let w = world().await;
    w.put("tasks", 1);
    w.once().await;
    let older = w.state().await.digest;
    let mut account = w.account().await;
    account.target = account.lists[1].clone();
    let store = &w.core.store;
    let set = store.control.set_nextcloud(&store.subject, Some(&account));
    set.await.unwrap();
    let state = w.state().await;
    assert!(state.shown.is_none() && state.digest.is_empty());
    w.answer_to(Answer::Start, &older).await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Preview, 0));
}

#[tokio::test]
async fn pairs_that_cannot_be_placed_count_for_the_brake() {
    let w = running(10).await;
    w.hide_other();
    w.delete(5, false).await;
    w.once().await;
    let state = w.state().await;
    assert_eq!((state.phase, w.open().await), (Phase::Running, 10));
    assert!(state.held_back, "five may go, and nobody knows whether");

    w.nc.delete("tasks", "u5");
    remind(&w.core, "Pay rent").await;
    let writes = w.writes();
    w.once().await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Held, 11));
    assert_eq!(w.writes(), writes, "nothing else either");
    assert!(w.state().await.held_back);
    // One after the other they turn out to be gone: together they are too many all the same.
    w.nc.remove_list("other");
    w.once().await;
    let state = w.state().await;
    assert_eq!((state.phase, state.held_back), (Phase::Held, false));
    assert_eq!(state.shown.unwrap().removed_here.len(), 6);
    w.answer(Answer::DeleteThem).await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Running, 5));
    w.is_quiet("deleted").await;
}

#[tokio::test]
async fn a_hold_does_not_end_while_a_pair_cannot_be_placed() {
    let w = running(8).await;
    w.delete(6, false).await;
    w.once().await;
    for i in 0..5 {
        w.put("tasks", i);
    }
    w.hide_other();
    w.once().await;
    assert_eq!(w.phase().await, Phase::Held);
    assert!(w.shown().await.removed_here.is_empty());
    assert!(w.state().await.held_back);
    w.put("tasks", 5);
    w.once().await;
    assert!(!w.state().await.held_back);
    w.is_quiet("all back").await;
}

/// A broken share, or one entry that is listed and never returned: either may last for good, so
/// there is an answer that lets everything else go on.
#[tokio::test]
async fn keeping_ends_a_hold_that_nobody_can_clear_up() {
    for share in [true, false] {
        let case = format!("a share: {share}");
        let w = running(8).await;
        w.hide(share);
        w.delete(6, false).await;
        w.once().await;
        let state = w.state().await;
        assert_eq!((state.phase, state.held_back), (Phase::Held, share));
        assert_eq!(state.unclear, errands(0..6), "{case}");
        assert_eq!(state.shown.unwrap().unclear, state.unclear);

        remind(&w.core, "Pay rent").await;
        let writes = w.writes();
        w.once().await;
        w.answer(Answer::DeleteThem).await;
        assert_eq!((w.phase().await, w.open().await), (Phase::Held, 9));
        assert_eq!(w.writes(), writes, "{case}: there is nothing to delete");

        w.answer(Answer::KeepAndRestore).await;
        assert_eq!((w.phase().await, w.open().await), (Phase::Running, 9));
        assert_eq!(w.nc.uids("tasks").len(), 3, "{case}: the rest syncs");
        assert_eq!(w.state().await.held_back, share);
        w.is_quiet(&case).await;

        // Now it shows that they are gone.
        w.unhide(share);
        w.once().await;
        let uids = w.nc.uids("tasks");
        let sent = uids.iter().filter(|u| u.starts_with("engram-")).count();
        assert_eq!((uids.len(), sent, w.open().await), (9, 7, 9), "{case}");
        assert!(w.links().await.iter().all(|l| !l.keep), "{case}");
        w.is_quiet(&case).await;
    }
}

#[tokio::test]
async fn a_kept_pair_that_is_found_is_a_pair_like_any_other() {
    let w = running(8).await;
    w.hide(true);
    w.delete(6, false).await;
    w.once().await;
    w.answer(Answer::KeepAndRestore).await;
    assert_eq!(w.links().await.iter().filter(|l| l.keep).count(), 6);
    for i in 0..5 {
        w.put("tasks", i);
    }
    // One was moved to a list that is not ticked.
    w.unhide(true);
    w.nc.add_list("more", "More");
    w.put("more", 5);
    w.once().await;
    assert!(w.links().await.iter().all(|l| !l.keep));
    assert_eq!((w.open().await, w.nc.uids("tasks").len()), (8, 7));
    w.is_quiet("found").await;
    w.delete(5, false).await;
    w.nc.delete("tasks", "u6");
    w.once().await;
    assert_eq!(w.phase().await, Phase::Held, "the word was not for these");
    assert_eq!(w.shown().await.removed_here.len(), 6);
}

/// What a person removes in engram after the answer is no longer what was to be kept.
#[tokio::test]
async fn a_kept_reminder_can_still_be_removed() {
    let w = running(8).await;
    w.hide(false);
    w.delete(6, false).await;
    w.once().await;
    w.answer(Answer::KeepAndRestore).await;
    w.delete(6, true).await;
    w.once().await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Held, 2));
    assert_eq!(w.state().await.unclear.len(), 6);
    w.answer(Answer::KeepAndRestore).await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Running, 8));
    w.delete(1, true).await;
    w.unhide(false);
    w.once().await;
    assert_eq!((w.open().await, w.nc.uids("tasks").len()), (7, 7));
    w.is_quiet("removed").await;
}

#[tokio::test]
async fn keeping_lets_go_of_a_missing_list_that_nobody_can_clear_up() {
    let w = running(1).await;
    w.put("home", 9);
    w.once().await;
    w.hide(true);
    w.nc.remove_list("home");
    w.once().await;
    assert_eq!(w.phase().await, Phase::Held);
    assert_eq!(w.state().await.unclear, ["Errand 9"]);
    w.answer(Answer::KeepAndRestore).await;
    let state = w.state().await;
    assert_eq!((state.phase, state.problem), (Phase::Running, None));
    assert_eq!((w.account().await.lists.len(), w.open().await), (1, 2));
    w.is_quiet("kept").await;
    w.unhide(true);
    w.once().await;
    assert_eq!((w.open().await, w.nc.uids("tasks").len()), (2, 2));
    w.is_quiet("written again").await;
}

#[tokio::test]
async fn delete_them_leaves_what_is_unclear() {
    let w = running(9).await;
    w.delete(6, true).await;
    w.hide(true);
    w.nc.delete("tasks", "u6");
    w.nc.delete("tasks", "u7");
    w.once().await;
    let state = w.state().await;
    assert_eq!((state.phase, &state.unclear), (Phase::Held, &errands(6..8)));
    assert_eq!(state.shown.unwrap().removed_there.len(), 6);
    w.answer(Answer::DeleteThem).await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Running, 3));
    assert_eq!(w.nc.uids("tasks"), ["u8"]);
    assert!(w.links().await.iter().all(|l| !l.keep));
    w.is_quiet("deleted").await;
}

#[tokio::test]
async fn a_kept_reminder_does_not_wait_for_a_list_that_went_missing_later() {
    let w = running(0).await;
    for i in 0..8 {
        w.put("home", i);
    }
    w.once().await;
    w.hide(true);
    for i in 0..8 {
        w.nc.delete("home", &format!("u{i}"));
    }
    w.once().await;
    w.answer(Answer::KeepAndRestore).await;
    w.nc.remove_list("home");
    w.unhide(true);
    w.once().await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Running, 8));
    assert_eq!(w.nc.uids("tasks").len(), 8);
    w.is_quiet("written again").await;
}

/// It was moved before it was removed, so its to-do changes with it.
#[tokio::test]
async fn keeping_after_a_restore_brings_a_reminder_back_as_it_was() {
    let w = running(2).await;
    w.move_in_engram("u0").await;
    w.delete(1, true).await;
    let mut run = w.core.store.todo_run().await.unwrap();
    run.phase = "review".into();
    w.core.store.save_todo_run(&run).await.unwrap();
    w.once().await;
    assert_eq!(w.shown().await.removed_there, ["Errand 0"]);
    w.answer(Answer::KeepAndRestore).await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Running, 2));
    w.is_quiet("kept").await;
}

/// Their to-dos are still there and repeat now, so they are no longer these reminders' own.
#[tokio::test]
async fn keeping_sends_out_again_what_repeats_in_nextcloud() {
    let w = running(8).await;
    for i in 0..6 {
        let ics = w.nc.get("tasks", &format!("u{i}")).unwrap();
        let ics = ics.replace("END:VTODO", "RRULE:FREQ=HOURLY\r\nEND:VTODO");
        w.nc.put("tasks", &format!("u{i}"), &ics);
    }
    w.once().await;
    assert_eq!(w.phase().await, Phase::Held);
    w.answer(Answer::KeepAndRestore).await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Running, 8));
    assert_eq!(w.nc.uids("tasks").len(), 14);
    w.is_quiet("kept").await;
}

/// The rule is taken away while the first of them is written: the to-do is the pair's own again.
#[tokio::test]
async fn a_kept_to_do_that_no_longer_repeats_is_not_doubled() {
    let w = running(8).await;
    for i in 0..6 {
        let ics = w.nc.get("tasks", &format!("u{i}")).unwrap();
        let ics = ics.replace("END:VTODO", "RRULE:FREQ=HOURLY\r\nEND:VTODO");
        w.nc.put("tasks", &format!("u{i}"), &ics);
    }
    w.once().await;
    w.nc.before_next_write(|nc| async move { put(&nc, "tasks", "u5", "Errand 5") });
    w.answer(Answer::KeepAndRestore).await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Running, 8));
    assert_eq!(w.nc.uids("tasks").len(), 13, "five beside their old ones");
    w.once().await;
    let links = w.links().await;
    assert!(links.iter().any(|l| l.uid == "u5" && !l.keep));
    w.is_quiet("kept").await;
}

#[tokio::test]
async fn a_kept_to_do_is_found_also_where_nothing_can_be_done_with_it() {
    for unreadable in [true, false] {
        let case = format!("unreadable: {unreadable}");
        let w = running(1).await;
        let l = w.links().await.remove(0);
        if unreadable {
            w.nc.put("tasks", "u0", "BEGIN:VTODO nonsense");
        } else {
            w.nc.refuse(&l.href, 403);
            w.move_in_engram("u0").await;
        }
        w.once().await;
        let before = w.links().await.remove(0);
        assert_eq!(before.refused.is_some(), !unreadable, "{case}");
        let store = &w.core.store;
        let mark = store.keep_todo_link(&l.account, &l.uid, true);
        mark.await.unwrap();
        w.once().await;
        assert_eq!(w.links().await, [before], "{case}: only the mark is gone");
        w.is_quiet(&case).await;
    }
}

#[tokio::test]
async fn what_would_change_is_shown_where_the_sync_waits() {
    let w = running(8).await;
    w.delete(6, false).await;
    w.tick("u7");
    w.move_in_engram("u6").await;
    w.once().await;
    let state = w.state().await;
    assert_eq!(state.phase, Phase::Held);
    assert_eq!(state.changed_here, ["Errand 7"]);
    assert_eq!(state.changed_there, ["Errand 6"]);
    let shown = state.shown.unwrap();
    assert_eq!(shown.changed_here, state.changed_here);
    assert_eq!(shown.changed_there, state.changed_there);
    assert_eq!(shown.removed_here.len(), 6, "a finished one is not removed");
    // It ran before, so a further change need not be shown first.
    w.tick("u6");
    w.answer(Answer::DeleteThem).await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Running, 0));

    let w = world().await;
    let day = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:u1\r\nSUMMARY:Pay rent\r\n\
               DUE;VALUE=DATE:20260901\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
    w.nc.put("tasks", "u1", day);
    let note = remind(&w.core, "Pay rent").await;
    let moved = w
        .core
        .edit_reminder(&note, AT + 3_600, "Europe/Berlin", None);
    moved.await.unwrap();
    w.once().await;
    let state = w.state().await;
    assert_eq!(state.phase, Phase::Preview);
    assert_eq!(state.changed_there, ["Pay rent"], "it gains an hour");
}

#[tokio::test]
async fn an_answer_after_a_restore_changes_only_what_was_shown() {
    for in_engram in [false, true] {
        for a in [Answer::Start, Answer::DeleteThem, Answer::KeepAndRestore] {
            let case = format!("{a:?}, in engram: {in_engram}");
            let w = running(4).await;
            let mut run = w.core.store.todo_run().await.unwrap();
            run.phase = "review".into();
            w.core.store.save_todo_run(&run).await.unwrap();
            w.nc.delete("tasks", "u0");
            w.tick("u1");
            w.once().await;
            let older = w.state().await;
            assert_eq!(older.changed_here, ["Errand 1"], "{case}");
            if in_engram {
                w.move_in_engram("u2").await;
            } else {
                w.tick("u2");
            }
            let writes = w.writes();
            w.answer_to(a, &older.digest).await;
            assert_eq!((w.phase().await, w.open().await), (Phase::Review, 4));
            assert_eq!(w.writes(), writes, "{case}");
            let now = w.state().await;
            assert_ne!(now.digest, older.digest, "{case}");
            assert_eq!(now.changed_here.len() + now.changed_there.len(), 2);
            w.answer(a).await;
            let left = 2 - usize::from(!in_engram) + usize::from(a == Answer::KeepAndRestore);
            assert_eq!(
                (w.phase().await, w.open().await),
                (Phase::Running, left),
                "{case}"
            );
            w.is_quiet(&case).await;
        }
    }
}

/// A deletion that was not to be seen when the list was shown is not covered by the answer.
#[tokio::test]
async fn an_answer_does_not_cover_a_pair_that_could_not_be_placed() {
    let w = running(8).await;
    w.hide_other();
    w.delete(6, false).await;
    w.once().await;
    w.nc.remove_list("other");
    w.answer(Answer::DeleteThem).await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Held, 8));
    assert_eq!(w.shown().await.removed_here.len(), 6);

    // To keep them is meant either way.
    let w = running(8).await;
    w.hide(true);
    w.delete(6, false).await;
    w.once().await;
    w.unhide(true);
    w.answer(Answer::KeepAndRestore).await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Running, 8));
    assert_eq!(w.nc.uids("tasks").len(), 8);
}

/// Of the answers offered then, the page has this one.
#[tokio::test]
async fn keeping_after_a_restore_is_possible_where_everything_is_unclear() {
    for n in [1, 6] {
        let w = running(8).await;
        w.hide(true);
        w.delete(n, false).await;
        let mut run = w.core.store.todo_run().await.unwrap();
        run.phase = "review".into();
        w.core.store.save_todo_run(&run).await.unwrap();
        w.once().await;
        let state = w.state().await;
        assert_eq!((state.phase, state.unclear.len()), (Phase::Review, n));
        assert!(state.shown.unwrap().removed_here.is_empty());
        w.answer(Answer::KeepAndRestore).await;
        assert_eq!((w.phase().await, w.open().await), (Phase::Running, 8));
    }
}

/// Reminders put aside while their note is read again hide a deletion too.
#[tokio::test]
async fn reminders_that_are_put_aside_count_for_the_brake() {
    let w = world().await;
    let mut notes = Vec::new();
    for i in 0..8 {
        notes.push(remind(&w.core, &format!("Errand {i}")).await);
    }
    w.answer(Answer::Start).await;
    for uid in w.nc.uids("tasks") {
        w.nc.delete("tasks", &uid);
    }
    // All of them come from one source.
    let note = w.core.store.get_artifact(&notes[0]).await.unwrap();
    let corpus = note.corpus_id.unwrap();
    assert_eq!(w.core.store.forget_derived_rows(&corpus).await.unwrap(), 8);
    w.once().await;
    assert_eq!((w.phase().await, w.open().await), (Phase::Held, 0));
    let state = w.state().await;
    assert!(!state.held_back, "no list is to blame");
    assert_eq!(state.unclear.len(), 8);
}

#[tokio::test]
async fn a_missing_list_stays_ticked_where_its_pairs_are_still_there() {
    for fails in [true, false] {
        let w = running(1).await;
        w.put("home", 9);
        w.once().await;
        w.nc.remove_list("home");
        w.once().await;
        let look = w.requests_of_a_look().await;
        let links = w.links().await;
        let link = links.into_iter().find(|l| l.uid == "u9").unwrap();
        let core = w.core.clone();
        // The first request of the pass itself.
        w.nc.before_request(look + 1, move |nc| async move {
            if fails {
                nc.fail_next(401);
                return;
            }
            // A person moves the reminder, so its step is left out.
            let moved = core.edit_reminder(&link.artifact_id, AT + 60, "Europe/Berlin", None);
            moved.await.unwrap();
        });
        w.answer(Answer::DeleteThem).await;
        assert_eq!(w.open().await, 2, "fails: {fails}");
        assert_eq!(w.account().await.lists.len(), 2, "fails: {fails}");
        if fails {
            assert_eq!(w.phase().await, Phase::Stopped);
            w.store_account(&w.account().await).await;
        }
        w.once().await;
        assert_eq!(w.phase().await, Phase::Held, "asked again");
        w.answer(Answer::DeleteThem).await;
        assert_eq!(w.account().await.lists.len(), 1);
        assert_eq!(w.open().await, 1);
        w.is_quiet("deleted").await;
    }
}

#[tokio::test]
async fn a_pass_stops_when_the_account_is_paused_removed_or_changed() {
    for how in ["pause", "remove", "password", "lists"] {
        let w = running(0).await;
        for i in 0..4 {
            remind(&w.core, &format!("Errand {i}")).await;
        }
        let mut account = w.account().await;
        match how {
            "pause" => account.paused = true,
            "password" => account.password = "another".into(),
            _ => drop(account.lists.pop()),
        }
        let new = (how != "remove").then_some(account);
        let core = w.core.clone();
        w.nc.before_next_write(|_| async move {
            let store = &core.store;
            let set = store.control.set_nextcloud(&store.subject, new.as_ref());
            set.await.unwrap();
        });
        w.once().await;
        assert_eq!(w.nc.count("PUT"), 1, "{how}: the one on its way, no more");
        let run = w.core.store.todo_run().await.unwrap();
        assert_eq!((run.phase.as_str(), run.problem), ("running", None));
        assert_eq!(run.failures, 0, "{how}: nothing went wrong");
    }
}

#[tokio::test]
async fn an_account_that_is_not_the_stored_one_is_not_used() {
    for how in ["pause", "remove", "password"] {
        let w = running(1).await;
        let old = w.account().await;
        let digest = w.state().await.digest;
        let mut new = old.clone();
        match how {
            "pause" => new.paused = true,
            _ => new.password = "another".into(),
        }
        let store = &w.core.store;
        let new = (how != "remove").then_some(new);
        let set = store.control.set_nextcloud(&store.subject, new.as_ref());
        set.await.unwrap();
        let requests = w.nc.requests();
        once(&w.core, &old, None).await.unwrap();
        for a in [Answer::Start, Answer::DeleteThem, Answer::KeepAndRestore] {
            answer(&w.core, &old, None, a, &digest).await.unwrap();
        }
        assert!(preview(&w.core, &old, None).await.is_err());
        assert_eq!(w.nc.requests(), requests, "{how}");
    }
}

/// The second of two reminders on one note, pressed away together, was ticked in Nextcloud: it has
/// ended, and only the first is brought back.
#[tokio::test]
async fn keeping_brings_back_only_what_would_be_deleted() {
    let w = world().await;
    let mut notes = Vec::new();
    for i in 0..7 {
        notes.push(remind(&w.core, &format!("Errand {i}")).await);
    }
    let second = NewMoment {
        artifact_id: notes[0].clone(),
        kind: Kind::Due,
        at: Some(AT + 3_600),
        tz: "Europe/Berlin".into(),
        rule: None,
        source: Source::Set,
        span: None,
        series_id: None,
    };
    let second = w.core.store.insert_moment(&second).await.unwrap();
    w.answer(Answer::Start).await;
    assert_eq!(w.nc.uids("tasks").len(), 8);
    for note in &notes {
        assert!(w.core.clear_reminder(note).await.unwrap());
    }
    w.tick(&format!("engram-{second}-0"));
    w.once().await;
    assert_eq!(w.shown().await.removed_there.len(), 7);
    w.answer(Answer::KeepAndRestore).await;
    assert_eq!(w.open().await, 7);
    assert!(w.core.store.moment(&second).await.unwrap().is_none());
    w.is_quiet("kept").await;
}

#[tokio::test]
async fn a_busy_user_does_not_hold_up_the_others() {
    let (tenants, a, b, _dir) = two_tenants().await;
    let nc = FakeCalDav::start().await;
    let mut account = nc.account();
    account.lists = vec![nc.add_list("tasks", "Tasks")];
    for t in [&a, &b] {
        let set = tenants
            .control()
            .set_nextcloud(&t.user.subject, Some(&account));
        set.await.unwrap();
    }
    let _busy = a.core.todo_lock.lock().await;
    tokio::time::timeout(Duration::from_secs(10), every_account(&tenants))
        .await
        .expect("goes on without the busy one");
    assert!(state(&b.core, &account).await.unwrap().shown.is_some());
}

#[tokio::test]
async fn erasing_does_not_wait_for_a_pass() {
    let (tenants, _, _, _dir) = two_tenants().await;
    let nc = FakeCalDav::start().await;
    let mut account = nc.account();
    account.lists = vec![nc.add_list("tasks", "Tasks")];
    let control = tenants.control();
    let set = control.set_nextcloud("sub-a", Some(&account));
    set.await.unwrap();
    let (arrived, arrives) = tokio::sync::oneshot::channel();
    nc.before_request(1, |_| async move {
        arrived.send(()).unwrap();
        tokio::time::sleep(Duration::from_secs(20)).await;
    });
    let (_stop, stopped) = watch::channel(false);
    let ticker = super::ticker::spawn_every(Duration::from_millis(20), tenants.clone(), stopped);
    arrives.await.unwrap();

    let set = control.set_nextcloud("sub-b", Some(&account));
    set.await.unwrap();
    control.set_nextcloud("sub-b", None).await.unwrap();
    sqlx::query!(
        "UPDATE users SET nextcloud = json_set(nextcloud, '$.removed_at', 1)
          WHERE subject = 'sub-b'"
    )
    .execute(&control.pool)
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !sqlx::query_scalar!("SELECT nextcloud FROM users WHERE subject = 'sub-b'")
            .fetch_one(&control.pool)
            .await
            .unwrap()
            .eq("{}")
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("erased while the pass hangs");
    ticker.abort();
}

#[derive(Clone, Default)]
struct Log(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn logs_and_problems_name_nothing_of_the_account_or_its_entries() {
    let w = running(8).await;
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter("engram=trace")
        .with_writer(move || writer.clone())
        .finish();
    // See `pass::tests::logs_hold_no_titles`.
    let _second = tracing::Dispatch::new(tracing_subscriber::registry());
    let _guard = tracing::subscriber::set_default(subscriber);

    let mut said = Vec::new();
    for status in [500, 403, 404, 401] {
        w.nc.fail_next(status);
        w.once().await;
        said.extend(w.state().await.problem);
        w.store_account(&w.account().await).await;
    }
    assert_eq!(said.len(), 4);
    w.delete(6, false).await;
    w.once().await;
    w.answer(Answer::KeepAndRestore).await;

    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("did not go through"), "logged: {log}");
    assert!(
        log.contains("until its owner has answered"),
        "logged: {log}"
    );
    let host = w.nc.url().trim_start_matches("http://").to_owned();
    for word in ["Errand", USER, "anna", PASSWORD, &host, "tasks"] {
        assert!(!log.contains(word), "{word} is in the log:\n{log}");
        assert!(!said.iter().any(|s| s.contains(word)), "{word}: {said:?}");
    }
}

/// The older version noted them as not synced, under the ETag they still have.
#[tokio::test]
async fn after_an_update_repeating_todos_wait_for_start() {
    let w = running(1).await;
    put_weekly(&w.nc, "r1", "Take out the bins");
    let account = w.account().await;
    let client = Client::new(&account).unwrap();
    let etags = client.etags(&account.target).await.unwrap();
    let href = w.nc.href("tasks", "r1").unwrap();
    let old = crate::store::todo_links::Seen {
        etag: etags.into_iter().find(|(h, _)| *h == href).unwrap().1,
        href,
        list: account.target.clone(),
        why: Why::Repeats,
        title: Some("Take out the bins".into()),
    };
    let store = &w.core.store;
    store
        .replace_todo_seen(&account.key(), &[old])
        .await
        .unwrap();
    w.update().await;

    w.once().await;
    assert_eq!(w.waits().await, ["Take out the bins"]);
    assert!(w.state().await.repeating.is_empty(), "engram can follow it");
    let digest = w.state().await.digest;
    for _ in 0..3 {
        w.is_quiet("while it waits").await;
        assert_eq!(w.state().await.digest, digest, "the same question");
    }
    assert_eq!((w.writes(), w.open().await), (0, 1));

    w.answer(Answer::Start).await;
    assert_eq!(open_in(&w.core).await, ["Errand 0", "Take out the bins"]);
    assert!(w.waits().await.is_empty());
    put_weekly(&w.nc, "r2", "Water the plants");
    w.once().await;
    assert_eq!(w.open().await, 3, "asked once and no more");
    w.is_quiet("started").await;
}

#[tokio::test]
async fn the_rest_goes_on_meanwhile() {
    let w = World::waiting(3).await;
    let kept = w.nc.get("tasks", "r1");
    w.put("tasks", 7);
    w.tick("u0");
    w.nc.delete("tasks", "u1");
    w.move_in_engram("u2").await;
    remind(&w.core, "Pay rent").await;
    w.once().await;
    assert_eq!(open_in(&w.core).await, ["Errand 2", "Errand 7", "Pay rent"]);
    assert!(
        w.nc.get("tasks", "u2")
            .unwrap()
            .contains("20260901T080000Z")
    );
    assert_eq!(w.nc.uids("tasks").len(), 6);
    assert_eq!(w.nc.get("tasks", "r1"), kept);
    assert_eq!(w.waits().await.len(), 2);
    assert_eq!(w.state().await.last_ok, Some(NOW));

    // One that is gone there was never engram's to lose.
    w.nc.delete("tasks", "r1");
    w.once().await;
    assert_eq!(w.waits().await, ["Water the plants"]);
    assert_eq!(w.open().await, 3);
}

#[tokio::test]
async fn a_new_connection_asks_once() {
    for repeating in [true, false] {
        let w = world().await;
        w.put("tasks", 0);
        if repeating {
            put_weekly(&w.nc, "r1", "Take out the bins");
        }
        w.once().await;
        assert_eq!(w.shown().await.added_here.len(), 1 + usize::from(repeating));
        w.answer(Answer::Start).await;
        assert!(w.waits().await.is_empty());
        put_weekly(&w.nc, "r2", "Water the plants");
        w.once().await;
        assert!(w.waits().await.is_empty(), "repeating: {repeating}");
        assert_eq!(w.open().await, 2 + usize::from(repeating));
    }
}

#[tokio::test]
async fn an_update_with_nothing_to_bring_in_never_asks() {
    let w = running(1).await;
    w.update().await;
    // One entry that is listed and not returned may be a repeating one.
    w.hide(false);
    w.once().await;
    assert!(!w.agreed().await, "not all was read");
    w.unhide(false);
    w.once().await;
    assert!(w.waits().await.is_empty());
    assert!(w.agreed().await);
    put_weekly(&w.nc, "r1", "Take out the bins");
    w.once().await;
    assert_eq!((w.waits().await.len(), w.open().await), (0, 2));
}

#[tokio::test]
async fn start_brings_in_only_the_repeating_todos_it_was_about() {
    let w = World::waiting(1).await;
    let digest = w.state().await.digest;
    put_weekly(&w.nc, "r3", "Feed the cat");
    w.answer_to(Answer::Start, "").await;
    assert_eq!(w.waits().await.len(), 2, "of an older page");
    // Unseen until the answer itself finds it.
    w.put("tasks", 1);
    w.answer_to(Answer::Start, &digest).await;
    assert_eq!(w.waits().await.len(), 3, "shown again with the third");
    assert_eq!(open_in(&w.core).await, errands(0..2), "the rest goes on");
    // Those of another phase are no answer to this.
    w.answer(Answer::DeleteThem).await;
    w.answer(Answer::KeepAndRestore).await;
    assert_eq!((w.waits().await.len(), w.open().await), (3, 2));
    // One less is no news.
    w.nc.delete("tasks", "r1");
    w.answer(Answer::Start).await;
    assert_eq!((w.waits().await.len(), w.open().await), (0, 4));
    w.is_quiet("started").await;
}

/// What is asked for in between is answered by itself, and says nothing of repeating to-dos.
#[tokio::test]
async fn repeating_todos_still_wait_after_another_question() {
    for a in [Answer::DeleteThem, Answer::KeepAndRestore] {
        for phase in [Phase::Held, Phase::Review] {
            let case = format!("{a:?} in {phase:?}");
            let w = World::waiting(8).await;
            w.delete(6, false).await;
            if phase == Phase::Review {
                let mut run = w.core.store.todo_run().await.unwrap();
                run.phase = "review".into();
                w.core.store.save_todo_run(&run).await.unwrap();
            }
            w.once().await;
            assert_eq!(w.phase().await, phase, "{case}");
            w.answer(a).await;
            let left = if a == Answer::DeleteThem { 2 } else { 8 };
            assert_eq!(w.open().await, left, "{case}");
            assert_eq!(w.waits().await.len(), 2, "{case}");
            w.answer(Answer::Start).await;
            assert_eq!(w.open().await, left + 2, "{case}");
        }
    }
}

#[tokio::test]
async fn the_question_outlasts_a_failure_a_pause_and_a_restore() {
    let w = World::waiting(1).await;
    let digest = w.state().await.digest;
    let href = w.account().await.target;
    w.nc.refuse(&href, 500);
    w.once().await;
    assert!(w.state().await.problem.is_some());
    assert_eq!(w.state().await.digest, digest);
    w.answer(Answer::Start).await;
    assert_eq!((w.waits().await.len(), w.agreed().await), (2, false));
    w.nc.accept(&href);

    let mut account = w.account().await;
    for paused in [true, false] {
        account.paused = paused;
        w.store_account(&account).await;
        w.once().await;
    }
    assert_eq!(w.state().await.digest, digest);

    // After a restore the whole list is shown, and its Start is about these too.
    let mut run = w.core.store.todo_run().await.unwrap();
    run.phase = "review".into();
    w.core.store.save_todo_run(&run).await.unwrap();
    w.once().await;
    assert_eq!(w.shown().await.added_here.len(), 2);
    w.answer(Answer::Start).await;
    assert_eq!((w.waits().await.len(), w.open().await), (0, 3));
}

/// The only one is ticked on the BOOX calendar, which drops its rule, or deleted, before anybody
/// answered.
#[tokio::test]
async fn a_question_that_lost_its_todos_is_no_consent() {
    for ticked in [true, false] {
        let w = running(1).await;
        w.update().await;
        put_weekly(&w.nc, "r1", "Take out the bins");
        w.once().await;
        assert_eq!(w.waits().await.len(), 1);
        if ticked {
            put(&w.nc, "tasks", "r1", "Take out the bins");
            w.tick("r1");
        } else {
            w.nc.delete("tasks", "r1");
        }
        w.once().await;
        w.once().await;
        assert!(w.waits().await.is_empty(), "ticked: {ticked}");
        assert!(!w.agreed().await, "ticked: {ticked}");
        w.answer_to(Answer::Start, "").await;
        assert!(!w.agreed().await, "there is nothing to say Start to");
        // Clears what was shown, as a stored account does.
        w.store_account(&w.account().await).await;
        w.once().await;

        put_weekly(&w.nc, "r2", "Water the plants");
        w.once().await;
        assert_eq!(w.waits().await, ["Water the plants"], "ticked: {ticked}");
        assert_eq!(w.open().await, 1);
        w.answer(Answer::Start).await;
        assert_eq!((w.waits().await.len(), w.open().await), (0, 2));
    }
}

/// Removed in engram, and given a rule there before the next pass.
#[tokio::test]
async fn a_removed_reminder_that_repeats_there_now_waits_too() {
    let w = running(2).await;
    w.update().await;
    w.delete(1, true).await;
    put_weekly(&w.nc, "u0", "Errand 0");
    for _ in 0..2 {
        w.once().await;
        assert_eq!(w.waits().await, ["Errand 0"]);
        assert_eq!(open_in(&w.core).await, ["Errand 1"]);
        assert!(w.nc.get("tasks", "u0").is_some());
    }
    w.answer(Answer::Start).await;
    assert_eq!(open_in(&w.core).await, errands(0..2));
    assert!(w.waits().await.is_empty());
    // One that comes back takes the series on in the pass after.
    w.once().await;
    w.is_quiet("started").await;
}
