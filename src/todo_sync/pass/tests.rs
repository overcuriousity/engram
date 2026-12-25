mod series;
mod series_races;

use super::*;
use crate::core::context::Clock;
use crate::core::test_support::{seed_artifact, test_core};
use crate::store::Store;
use crate::store::artifacts::{ArtifactStatus, Chunk};
use crate::store::control::Control;
use crate::store::moments::{Kind, Moment, NewMoment, Source};
use crate::store::todo_links::{Seen, State, Why};
use crate::todo_sync::TodoError;
use crate::todo_sync::client::Client;
use crate::todo_sync::fake::{FakeCalDav, USER};
use crate::todo_sync::ical::{self, Change};
use std::task::Poll;

/// 2026-08-21, 15:52 in Berlin.
const NOW: i64 = 1_787_320_320;
/// 2026-09-01, 09:00 in Berlin.
const AT: i64 = 1_788_246_000;
const HOUR: i64 = 3_600;
const DAY: i64 = 86_400;

struct World {
    core: Core,
    nc: FakeCalDav,
    account: Account,
}

async fn world() -> World {
    let mut core = test_core().await;
    core.clock = Clock::Fixed(NOW);
    core.time.default_tz = "Europe/Berlin".into();
    let nc = FakeCalDav::start().await;
    let mut account = nc.account();
    account.target = nc.add_list("tasks", "Tasks");
    account.lists = vec![account.target.clone(), nc.add_list("home", "Home")];
    nc.add_list("other", "Not ticked");
    World { core, nc, account }
}

fn todo(uid: &str, lines: &[&str]) -> String {
    let lines: String = lines.iter().map(|l| format!("{l}\r\n")).collect();
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:{uid}\r\n{lines}END:VTODO\r\nEND:VCALENDAR\r\n"
    )
}

const PLANTS: &[&str] = &[
    "SUMMARY:Water the plants",
    "DESCRIPTION:The fern first",
    "DUE:20260901T070000Z",
];

impl World {
    fn settings(&self) -> Settings<'_> {
        Settings {
            account: &self.account,
            public_url: Some("https://engram.example/"),
        }
    }

    fn client(&self) -> Client {
        Client::new(&self.account).unwrap()
    }

    async fn plan(&self) -> Result<Plan, TodoError> {
        plan(&self.core, &self.client(), &self.settings()).await
    }

    async fn apply(&self, plan: Plan) -> Result<Outcome, TodoError> {
        let store = &self.core.store;
        store.control.provision(&store.subject, None).await.unwrap();
        let set = store
            .control
            .set_nextcloud(&store.subject, Some(&self.account));
        set.await.unwrap();
        apply(&self.core, &self.client(), &self.settings(), plan).await
    }

    async fn try_pass(&self) -> Result<Outcome, TodoError> {
        self.apply(self.plan().await?).await
    }

    async fn pass(&self) -> Outcome {
        self.try_pass().await.unwrap()
    }

    fn writes(&self) -> usize {
        self.nc.count("PUT") + self.nc.count("DELETE")
    }

    /// Another pass has nothing to do and leaves everything as it is.
    async fn is_quiet(&self, case: &str) {
        let (writes, links) = (self.writes(), self.links().await);
        let plan = self.plan().await.unwrap();
        let named = [
            plan.added_here(),
            plan.added_there(),
            plan.removed_here(),
            plan.removed_there(),
        ];
        assert_eq!(named.concat(), [""; 0], "{case}: a second pass names some");
        assert_eq!(plan.steps.len(), 0, "{case}: a second pass has steps");
        assert_eq!(self.apply(plan).await.unwrap(), Outcome::default());
        assert_eq!(self.writes(), writes, "{case}: a second pass wrote");
        assert_eq!(self.links().await, links, "{case}: a link changed");
    }

    async fn links(&self) -> Vec<Link> {
        let key = self.account.key();
        self.core.store.todo_links(&key).await.unwrap()
    }

    async fn link(&self) -> Link {
        let mut links = self.links().await;
        assert_eq!(links.len(), 1);
        links.remove(0)
    }

    async fn seen(&self) -> Vec<Seen> {
        let key = self.account.key();
        self.core.store.todo_seen(&key).await.unwrap()
    }

    fn put(&self, uid: &str, lines: &[&str]) {
        self.nc.put("tasks", uid, &todo(uid, lines));
    }

    /// Another program edits the to-do.
    fn change(&self, uid: &str, change: Change) {
        let ics = self.nc.get("tasks", uid).unwrap();
        let new = ical::edit(&ics, &change, &jiff::tz::TimeZone::UTC, NOW).unwrap();
        self.nc.put("tasks", uid, &new);
    }

    fn there_in(&self, list: &str, uid: &str) -> Option<Side> {
        let ics = self.nc.get(list, uid)?;
        Some(ical::read(&ics, crate::core::zones::BERLIN).unwrap().side)
    }

    fn there(&self, uid: &str) -> Side {
        self.there_in("tasks", uid).unwrap()
    }

    /// A to-do from Nextcloud, already linked.
    async fn arrived(&self) -> Link {
        self.put("u1", PLANTS);
        assert_eq!(self.pass().await.written, 1);
        self.link().await
    }

    /// A note written in engram with a reminder on it.
    async fn written(&self, title: &str, rule: Option<&str>) -> Moment {
        let artifact_id = seed_artifact(&self.core, title).await;
        self.remind(&artifact_id, Kind::Due, Source::Set, rule)
            .await
    }

    async fn remind(
        &self,
        artifact_id: &str,
        kind: Kind,
        source: Source,
        rule: Option<&str>,
    ) -> Moment {
        let new = NewMoment {
            artifact_id: artifact_id.into(),
            kind,
            at: Some(AT),
            tz: "Europe/Berlin".into(),
            rule: rule.map(str::to_owned),
            source,
            span: None,
            series_id: None,
        };
        let id = self.core.store.insert_moment(&new).await.unwrap();
        self.moment(&id).await.unwrap()
    }

    /// The same, sent out already.
    async fn sent(&self, title: &str, rule: Option<&str>) -> (Moment, String) {
        let m = self.written(title, rule).await;
        assert_eq!(self.pass().await.written, 1);
        let uid = format!("engram-{}-0", m.id);
        (self.moment(&m.id).await.unwrap(), uid)
    }

    async fn moment(&self, id: &str) -> Option<Moment> {
        self.core.store.moment(id).await.unwrap()
    }

    async fn note(&self, id: &str) -> Chunk {
        self.core.store.get_artifact(id).await.unwrap()
    }

    /// Every open reminder engram shows: its name and its time.
    async fn open(&self) -> Vec<(String, Option<i64>)> {
        let rows = self.core.store.calendar_rows(i64::MAX).await.unwrap();
        let rows = rows.into_iter().filter(|r| r.moment.kind == Kind::Due);
        let mut open: Vec<_> = rows.map(|r| (r.title, r.moment.effective())).collect();
        open.sort();
        open
    }

    /// As the web page saves a person's edit.
    async fn write_text(&self, artifact_id: &str, text: &str) {
        let store = &self.core.store;
        store.update_artifact_text(artifact_id, text).await.unwrap();
        store.person_edited(artifact_id, false).await.unwrap();
    }

    async fn retitle(&self, artifact_id: &str, title: &str) {
        let store = &self.core.store;
        store
            .update_artifact_title(artifact_id, Some(title))
            .await
            .unwrap();
        store.person_edited(artifact_id, true).await.unwrap();
    }
}

fn title(s: &str) -> Change {
    Change {
        title: Some(s.into()),
        ..Change::default()
    }
}

fn description(s: &str) -> Change {
    Change {
        description: Some(s.into()),
        ..Change::default()
    }
}

fn due(at: Option<i64>) -> Change {
    Change {
        due: Some(at),
        ..Change::default()
    }
}

fn done(done: bool) -> Change {
    Change {
        done: Some(done),
        ..Change::default()
    }
}

#[tokio::test]
async fn every_action_travels() {
    for action in [
        "create", "rename", "describe", "move", "tick", "reopen", "delete",
    ] {
        for in_engram in [false, true] {
            let case = format!("{action}, in engram: {in_engram}");
            let w = world().await;
            if action == "create" && in_engram {
                let (m, uid) = w.sent("Pay rent", None).await;
                let link = format!("https://engram.example/ui/artifacts/{}", m.artifact_id);
                let side = w.there(&uid);
                assert_eq!((side.title.as_str(), side.due), ("Pay rent", Some(AT)));
                assert_eq!(side.description, format!("text of Pay rent\n\n{link}"));
                let ics = w.nc.get("tasks", &uid).unwrap();
                assert!(ics.contains("URL:https://engram.example/ui/"));
                assert!(ics.contains("BEGIN:VALARM"));
                w.is_quiet(&case).await;
                continue;
            }
            let l = w.arrived().await;
            let aid = l.artifact_id.as_str();
            let mut want = l.base.clone();
            assert_eq!(w.note(aid).await.text, "Water the plants\n\nThe fern first");
            assert_eq!(w.open().await, [("Water the plants".into(), Some(AT))]);
            w.is_quiet(&case).await;

            match (action, in_engram) {
                ("create", _) => continue,
                ("rename", false) => w.change("u1", title("Feed the cat")),
                ("rename", true) => w.retitle(aid, "Feed the cat").await,
                ("describe", false) => w.change("u1", description("Twice")),
                ("describe", true) => w.write_text(aid, "Water the plants\n\nTwice").await,
                ("move", false) => w.change("u1", due(Some(AT + HOUR))),
                ("move", true) => {
                    let at = AT + HOUR;
                    let moved = w.core.edit_reminder(aid, at, "Europe/Berlin", None);
                    moved.await.unwrap();
                }
                ("tick" | "reopen", false) => w.change("u1", done(true)),
                ("tick" | "reopen", true) => {
                    assert!(w.core.complete_moment(&l.moment_id).await.unwrap());
                }
                ("delete", false) => w.nc.delete("tasks", "u1"),
                (_, _) => w.core.trash_artifact(aid).await.unwrap(),
            }
            if action == "delete" {
                let plan = w.plan().await.unwrap();
                let (here, there) = (plan.removed_here(), plan.removed_there());
                let gone = vec!["Water the plants"];
                assert_eq!(
                    (here, there),
                    if in_engram {
                        (vec![], gone)
                    } else {
                        (gone, vec![])
                    }
                );
                assert_eq!(plan.linked_open, 1);
                assert_eq!(w.apply(plan).await.unwrap().written, 1, "{case}");
                assert_eq!(w.note(aid).await.status, ArtifactStatus::Trashed, "{case}");
                assert!(w.nc.uids("tasks").is_empty(), "{case}");
                assert_eq!(w.link().await.state, State::Removed);
                w.is_quiet(&case).await;
                continue;
            }
            assert_eq!(w.pass().await.written, 1, "{case}");
            w.is_quiet(&case).await;
            if action == "reopen" {
                assert!(w.there("u1").done && w.open().await.is_empty(), "{case}");
                if in_engram {
                    w.core.uncomplete_moment(&l.moment_id).await.unwrap();
                } else {
                    w.change("u1", done(false));
                }
                assert_eq!(w.pass().await.written, 1, "{case}");
                w.is_quiet(&case).await;
            }
            match action {
                "rename" => want.title = "Feed the cat".into(),
                "describe" => want.description = "Twice".into(),
                "move" => want.due = Some(AT + HOUR),
                "tick" => want.done = true,
                _ => {}
            }
            assert_eq!(w.there("u1"), want, "{case}");
            assert_eq!(w.link().await.base, want, "{case}");
            let text = format!("{}\n\n{}", want.title, want.description);
            assert_eq!(w.note(aid).await.text, text, "{case}");
            assert_eq!(w.note(aid).await.title, Some(want.title.clone()), "{case}");
            let m = w.moment(&l.moment_id).await.unwrap();
            assert_eq!((m.at, m.done_at.is_some()), (want.due, want.done), "{case}");
            assert_eq!(w.open().await.len(), usize::from(!want.done), "{case}");
        }
    }
}

#[tokio::test]
async fn a_recognised_reminder_goes_out_and_a_plain_date_does_not() {
    let w = world().await;
    let aid = seed_artifact(&w.core, "Pay rent").await;
    w.remind(&aid, Kind::Event, Source::Extracted, None).await;
    let m = w.remind(&aid, Kind::Due, Source::Cue, None).await;
    let plan = w.plan().await.unwrap();
    assert_eq!(plan.added_there(), ["Pay rent"]);
    assert!(plan.added_here().is_empty());
    assert_eq!(w.writes(), 0, "a plan writes nothing");
    assert!(w.links().await.is_empty());
    w.apply(plan).await.unwrap();
    assert_eq!(w.nc.uids("tasks"), [format!("engram-{}-0", m.id)]);
    w.is_quiet("sent").await;
}

#[tokio::test]
async fn a_snooze_moves_the_due_and_does_not_come_back() {
    let w = world().await;
    let l = w.arrived().await;
    let until = AT + 2 * HOUR;
    assert!(w.core.store.snooze(&l.moment_id, until).await.unwrap());
    w.pass().await;
    assert_eq!(w.there("u1").due, Some(until));
    w.is_quiet("snoozed").await;
    let m = w.moment(&l.moment_id).await.unwrap();
    assert_eq!((m.at, m.snoozed_until), (Some(AT), Some(until)));
}

#[tokio::test]
async fn a_new_due_ends_the_snooze() {
    let w = world().await;
    let l = w.arrived().await;
    w.core.store.snooze(&l.moment_id, AT + HOUR).await.unwrap();
    w.pass().await;
    w.change("u1", due(Some(AT + DAY)));
    w.pass().await;
    let m = w.moment(&l.moment_id).await.unwrap();
    assert_eq!((m.at, m.snoozed_until), (Some(AT + DAY), None));
    w.is_quiet("moved").await;
}

#[tokio::test]
async fn an_undated_todo_arrives_undated() {
    let w = world().await;
    w.put("u1", &["SUMMARY:Read the book"]);
    w.pass().await;
    assert_eq!(w.open().await, [("Read the book".into(), None)]);
    w.is_quiet("undated").await;
}

#[tokio::test]
async fn taking_the_due_away_arrives() {
    let w = world().await;
    let l = w.arrived().await;
    w.change("u1", due(None));
    w.pass().await;
    assert_eq!(w.moment(&l.moment_id).await.unwrap().at, None);
    w.is_quiet("undated").await;
}

#[tokio::test]
async fn a_series_keeps_its_date_when_nextcloud_takes_it_away() {
    let w = world().await;
    let (m, uid) = w.sent("Pay rent", Some("FREQ=DAILY")).await;
    w.change(&uid, due(None));
    w.pass().await;
    assert_eq!(w.there(&uid).due, Some(AT));
    assert_eq!(w.moment(&m.id).await.unwrap().at, Some(AT));
    w.is_quiet("dated").await;
}

#[tokio::test]
async fn a_day_without_an_hour_stays_one_until_engram_moves_it() {
    let w = world().await;
    w.put("u1", &["SUMMARY:Tax", "DUE;VALUE=DATE:20260901"]);
    w.pass().await;
    assert_eq!(w.open().await, [("Tax".into(), Some(AT))]);
    let l = w.link().await;
    w.retitle(&l.artifact_id, "Taxes").await;
    w.pass().await;
    let there = w.there("u1");
    assert_eq!((there.title.as_str(), there.all_day), ("Taxes", true));
    w.core.store.snooze(&l.moment_id, AT + HOUR).await.unwrap();
    w.pass().await;
    let there = w.there("u1");
    assert_eq!((there.due, there.all_day), (Some(AT + HOUR), false));
    w.is_quiet("moved").await;
}

#[tokio::test]
async fn unknown_fields_survive_every_edit() {
    let w = world().await;
    let own = ["X-APPLE-SORT-ORDER:77", "CATEGORIES:garden", "PRIORITY:3"];
    w.put("u1", &[PLANTS, &own].concat());
    w.pass().await;
    let l = w.link().await;
    let kept = |step: &str| {
        let ics = w.nc.get("tasks", "u1").unwrap();
        for line in own {
            assert!(ics.contains(line), "{step}: {line}");
        }
    };
    w.retitle(&l.artifact_id, "Feed the cat").await;
    w.pass().await;
    kept("renamed");
    w.write_text(&l.artifact_id, "Feed the cat\n\nTwice").await;
    w.pass().await;
    kept("described");
    w.core.store.snooze(&l.moment_id, AT + HOUR).await.unwrap();
    w.pass().await;
    kept("moved");
    w.core.complete_moment(&l.moment_id).await.unwrap();
    w.pass().await;
    kept("ticked");
    w.core.uncomplete_moment(&l.moment_id).await.unwrap();
    w.pass().await;
    kept("reopened");
    assert_eq!(w.nc.count("PUT"), 5);
    w.is_quiet("edited").await;
}

#[tokio::test]
async fn a_model_title_is_not_sent_and_a_persons_is() {
    let w = world().await;
    let (m, uid) = w.sent("Pay rent", None).await;
    let store = &w.core.store;
    store
        .update_artifact_title(&m.artifact_id, Some("Rent, monthly"))
        .await
        .unwrap();
    w.is_quiet("a model's title").await;
    assert_eq!(w.there(&uid).title, "Pay rent");

    w.retitle(&m.artifact_id, "The rent").await;
    w.pass().await;
    assert_eq!(w.there(&uid).title, "The rent");
    assert_eq!(w.link().await.edited, 0);
    w.is_quiet("a person's title").await;
}

#[tokio::test]
async fn a_title_from_nextcloud_labels_a_written_note() {
    let w = world().await;
    let (m, uid) = w.sent("Pay rent", None).await;
    w.change(&uid, title("Rent!"));
    w.change(&uid, description("only seen there"));
    w.pass().await;
    assert_eq!(w.open().await, [("Rent!".into(), Some(AT))]);
    let note = w.note(&m.artifact_id).await;
    assert_eq!(note.text, "text of Pay rent");
    assert_eq!(note.title.as_deref(), Some("Pay rent"));
    assert_eq!(w.there(&uid).description, "only seen there");
    w.is_quiet("labelled").await;
}

#[tokio::test]
async fn ticking_a_series_brings_the_next_todo() {
    for in_engram in [false, true] {
        let w = world().await;
        let (m, uid) = w.sent("Pay rent", Some("FREQ=DAILY")).await;
        w.nc.move_to("tasks", "home", &uid);
        w.pass().await;
        if in_engram {
            w.core.complete_moment(&m.id).await.unwrap();
        } else {
            let ics = w.nc.get("home", &uid).unwrap();
            let ticked = ical::edit(&ics, &done(true), &jiff::tz::TimeZone::UTC, NOW).unwrap();
            w.nc.put("home", &uid, &ticked);
        }
        w.pass().await;
        w.pass().await;
        assert!(w.there_in("home", &uid).unwrap().done);
        let uids = w.nc.uids("home");
        let next = uids.iter().find(|u| **u != uid).unwrap();
        let next = w.there_in("home", next).unwrap();
        assert_eq!((next.due, next.done), (Some(AT + DAY), false));
        assert!(
            w.nc.uids("tasks").is_empty(),
            "it stays in its series' list"
        );
        w.is_quiet("next").await;
    }
}

#[tokio::test]
async fn reopening_takes_it_back_there_too() {
    for in_engram in [false, true] {
        let w = world().await;
        let (m, uid) = w.sent("Pay rent", Some("FREQ=DAILY")).await;
        w.core.complete_moment(&m.id).await.unwrap();
        w.pass().await;
        assert_eq!(w.nc.uids("tasks").len(), 2);
        if in_engram {
            w.core.uncomplete_moment(&m.id).await.unwrap();
        } else {
            w.change(&uid, done(false));
            w.pass().await;
        }
        w.pass().await;
        assert_eq!(w.nc.uids("tasks"), std::slice::from_ref(&uid));
        assert!(!w.there(&uid).done);
        assert_eq!(w.open().await.len(), 1);
        assert_eq!(w.links().await.len(), 1);
        w.is_quiet("reopened").await;
    }
}

#[tokio::test]
async fn deleting_the_open_occurrence_ends_the_series() {
    let w = world().await;
    let (m, _) = w.sent("Pay rent", Some("FREQ=DAILY")).await;
    w.core.complete_moment(&m.id).await.unwrap();
    w.pass().await;
    let links = w.links().await;
    let open = links.iter().find(|l| l.moment_id != m.id).unwrap();
    w.nc.delete("tasks", &open.uid);
    w.pass().await;
    assert!(w.open().await.is_empty());
    assert!(w.moment(&m.id).await.unwrap().done_at.is_some());
    assert!(w.note(&m.artifact_id).await.in_results(), "written here");
    w.is_quiet("ended").await;
}

#[tokio::test]
async fn moving_one_there_moves_only_that_one() {
    let w = world().await;
    let (m, uid) = w.sent("Pay rent", Some("FREQ=DAILY")).await;
    w.change(&uid, due(Some(AT + 5 * HOUR)));
    w.pass().await;
    assert_eq!(w.moment(&m.id).await.unwrap().at, Some(AT + 5 * HOUR));
    w.is_quiet("moved").await;
    w.change(&uid, done(true));
    w.pass().await;
    assert_eq!(w.open().await, [("Pay rent".into(), Some(AT + DAY))]);
}

const RENT: &[&str] = &[
    "SUMMARY:Pay rent",
    "DUE:20260901T070000Z",
    "RRULE:FREQ=MONTHLY;BYSETPOS=1;BYDAY=MO,TU",
];

#[tokio::test]
async fn an_unsupported_rule_is_listed_and_left_alone() {
    let w = world().await;
    w.put("r1", RENT);
    let before = w.nc.get("tasks", "r1");
    assert_eq!(w.pass().await, Outcome::default());
    let seen = w.seen().await;
    assert_eq!(seen.len(), 1);
    assert_eq!(
        (seen[0].why, seen[0].title.as_deref()),
        (Why::Repeats, Some("Pay rent"))
    );
    let fetched = w.nc.count("calendar-multiget");
    w.is_quiet("listed").await;
    assert_eq!(w.nc.count("calendar-multiget"), fetched, "read once");
    assert!(w.open().await.is_empty());
    assert_eq!(w.nc.get("tasks", "r1"), before);
}

#[tokio::test]
async fn an_unsupported_rule_added_later_ends_the_pair() {
    let w = world().await;
    let l = w.arrived().await;
    w.put("u1", &[PLANTS, &["RRULE:FREQ=HOURLY"]].concat());
    let before = w.nc.get("tasks", "u1");
    w.pass().await;
    assert!(w.open().await.is_empty());
    assert_eq!(w.note(&l.artifact_id).await.status, ArtifactStatus::Trashed);
    assert_eq!(w.nc.get("tasks", "u1"), before);
    assert_eq!(w.seen().await[0].why, Why::Repeats);
    w.is_quiet("unlinked").await;

    w.put("u1", PLANTS);
    w.pass().await;
    assert_eq!(
        w.open().await.len(),
        1,
        "without the rule it is synced again"
    );
    w.is_quiet("linked").await;
}

#[tokio::test]
async fn a_rule_removed_syncs_it() {
    let w = world().await;
    w.put("r1", RENT);
    w.pass().await;
    w.put("r1", &RENT[..2]);
    w.pass().await;
    assert_eq!(w.open().await, [("Pay rent".into(), Some(AT))]);
    assert!(w.seen().await.is_empty());
    w.is_quiet("synced").await;
}

#[tokio::test]
async fn finished_ones_cleared_there_change_nothing_here() {
    let w = world().await;
    let l = w.arrived().await;
    w.change("u1", done(true));
    w.pass().await;
    w.nc.delete("tasks", "u1");
    let plan = w.plan().await.unwrap();
    assert!(plan.removed_here().is_empty() && plan.removed_there().is_empty());
    assert_eq!(w.apply(plan).await.unwrap(), Outcome::default());
    assert!(w.moment(&l.moment_id).await.unwrap().done_at.is_some());
    assert!(w.note(&l.artifact_id).await.status != ArtifactStatus::Trashed);
    w.is_quiet("cleared").await;

    // Reopened, it is owed again on both sides.
    w.core.uncomplete_moment(&l.moment_id).await.unwrap();
    w.pass().await;
    let uid = format!("engram-{}-0", l.moment_id);
    assert_eq!(w.there(&uid).description, "The fern first");
    w.is_quiet("reopened").await;
}

#[tokio::test]
async fn finished_ones_cleared_here_change_nothing_there() {
    let w = world().await;
    let l = w.arrived().await;
    w.change("u1", done(true));
    w.pass().await;
    w.core.trash_artifact(&l.artifact_id).await.unwrap();
    let plan = w.plan().await.unwrap();
    assert!(plan.removed_there().is_empty());
    w.apply(plan).await.unwrap();
    assert!(w.there("u1").done);
    w.is_quiet("cleared").await;
}

#[tokio::test]
async fn todos_finished_before_are_not_brought_in() {
    let w = world().await;
    w.put("u1", &["SUMMARY:Old", "STATUS:COMPLETED"]);
    assert_eq!(w.pass().await, Outcome::default());
    assert_eq!(w.seen().await[0].why, Why::Done);
    w.is_quiet("done").await;
}

#[tokio::test]
async fn trash_and_restore_delete_and_recreate() {
    let w = world().await;
    let l = w.arrived().await;
    for n in 0..2 {
        w.core.trash_artifact(&l.artifact_id).await.unwrap();
        w.pass().await;
        assert!(w.nc.uids("tasks").is_empty());
        w.is_quiet("in trash").await;
        w.core.restore_artifact(&l.artifact_id).await.unwrap();
        w.pass().await;
        let uid = format!("engram-{}-{n}", l.moment_id);
        assert_eq!(w.nc.uids("tasks"), std::slice::from_ref(&uid));
        assert_eq!(w.there(&uid), l.base);
        assert_eq!(w.link().await.moment_id, l.moment_id);
        w.is_quiet("restored").await;
    }
}

#[tokio::test]
async fn an_undone_removal_goes_out_again() {
    let w = world().await;
    let (m, _) = w.sent("Pay rent", None).await;
    assert!(w.core.clear_reminder(&m.artifact_id).await.unwrap());
    assert_eq!(w.plan().await.unwrap().removed_there(), ["Pay rent"]);
    w.pass().await;
    assert!(w.nc.uids("tasks").is_empty());
    w.is_quiet("removed").await;
    assert!(w.core.set_reminder(&m.artifact_id, true).await.unwrap());
    w.pass().await;
    let again = format!("engram-{}-1", m.id);
    assert_eq!(w.nc.uids("tasks"), [again]);
    assert_eq!(w.moment(&m.id).await.unwrap().at, Some(AT));
    w.is_quiet("undone").await;
}

#[tokio::test]
async fn deleting_the_source_deletes_the_todo_and_its_link() {
    let w = world().await;
    let (m, _) = w.sent("Pay rent", None).await;
    let corpus = w.note(&m.artifact_id).await.corpus_id.unwrap();
    w.core.store.delete_corpus(&corpus).await.unwrap();
    w.pass().await;
    assert!(w.nc.uids("tasks").is_empty());
    assert!(w.links().await.is_empty());
    w.is_quiet("deleted").await;
}

#[tokio::test]
async fn a_note_purged_from_trash_takes_its_link_along() {
    let w = world().await;
    let l = w.arrived().await;
    w.core.trash_artifact(&l.artifact_id).await.unwrap();
    w.pass().await;
    w.core.delete_artifact(&l.artifact_id).await.unwrap();
    w.pass().await;
    assert!(w.links().await.is_empty());
    w.is_quiet("purged").await;
}

#[tokio::test]
async fn removed_here_and_changed_there_comes_back() {
    let w = world().await;
    let l = w.arrived().await;
    w.core.trash_artifact(&l.artifact_id).await.unwrap();
    w.change("u1", title("Feed the cat"));
    let plan = w.plan().await.unwrap();
    assert_eq!(plan.added_here(), ["Feed the cat"]);
    w.apply(plan).await.unwrap();
    assert_eq!(w.open().await, [("Feed the cat".into(), Some(AT))]);
    assert_eq!(
        w.note(&l.artifact_id).await.text,
        "Feed the cat\n\nThe fern first"
    );
    assert_eq!(w.link().await.moment_id, l.moment_id);
    w.is_quiet("from trash").await;

    let w = world().await;
    let (m, uid) = w.sent("Pay rent", None).await;
    w.core.clear_reminder(&m.artifact_id).await.unwrap();
    w.change(&uid, due(Some(AT + HOUR)));
    w.pass().await;
    assert_eq!(w.open().await, [("Pay rent".into(), Some(AT + HOUR))]);
    assert_eq!(w.moment(&m.id).await.unwrap().label, None);
    assert_eq!(w.link().await.dropped, None);
    w.is_quiet("from a removal").await;

    // Nothing is left to bring back, so the to-do is a note of its own.
    let w = world().await;
    let (m, uid) = w.sent("Pay rent", None).await;
    let corpus = w.note(&m.artifact_id).await.corpus_id.unwrap();
    w.core.store.delete_corpus(&corpus).await.unwrap();
    w.change(&uid, title("Rent!"));
    w.pass().await;
    assert_eq!(w.open().await, [("Rent!".into(), Some(AT))]);
    let l = w.link().await;
    assert!(l.made_there);
    assert_eq!(l.dropped, None);
    w.is_quiet("from nothing").await;
}

/// As Nextcloud takes an entry out of its trash bin: the same UID, as it was.
#[tokio::test]
async fn a_todo_that_is_there_again_brings_its_reminder_back() {
    // Deleted there, or the note put in Trash here.
    for in_engram in [false, true] {
        let w = world().await;
        let l = w.arrived().await;
        if in_engram {
            w.core.trash_artifact(&l.artifact_id).await.unwrap();
        } else {
            w.nc.delete("tasks", "u1");
        }
        w.pass().await;
        assert_eq!(w.link().await.state, State::Removed);

        w.put("u1", PLANTS);
        let plan = w.plan().await.unwrap();
        assert_eq!(plan.added_here(), ["Water the plants"]);
        assert!(plan.added_there().is_empty() && plan.removed_there().is_empty());
        w.apply(plan).await.unwrap();
        assert_eq!(w.open().await, [("Water the plants".into(), Some(AT))]);
        assert!(w.note(&l.artifact_id).await.in_results());
        let now = w.link().await;
        assert_eq!((now.state, now.moment_id), (State::Linked, l.moment_id));
        assert_eq!(w.nc.uids("tasks"), ["u1"]);
        assert!(w.seen().await.is_empty());
        w.is_quiet("back").await;
    }

    // The reminder alone was removed.
    let w = world().await;
    let (m, uid) = w.sent("Pay rent", Some("FREQ=DAILY")).await;
    let entry = w.nc.get("tasks", &uid).unwrap();
    w.core.clear_reminder(&m.artifact_id).await.unwrap();
    w.pass().await;
    assert!(w.nc.uids("tasks").is_empty());
    w.nc.put("tasks", &uid, &entry);
    w.pass().await;
    let back = w.moment(&m.id).await.unwrap();
    assert_eq!((back.at, back.rule, back.label), (m.at, m.rule, None));
    assert_eq!(w.link().await.dropped, None);
    assert_eq!(w.nc.uids("tasks"), [uid]);
    w.is_quiet("the reminder back").await;
}

#[tokio::test]
async fn a_finished_one_in_trash_comes_back_when_it_is_opened_there() {
    let w = world().await;
    let l = w.arrived().await;
    w.change("u1", done(true));
    w.pass().await;
    w.core.trash_artifact(&l.artifact_id).await.unwrap();
    w.pass().await;
    w.is_quiet("finished").await;
    assert_eq!(w.note(&l.artifact_id).await.status, ArtifactStatus::Trashed);
    assert_eq!(w.seen().await[0].why, Why::Done);
    let fetched = w.nc.count("calendar-multiget");
    w.is_quiet("finished, again").await;
    assert_eq!(w.nc.count("calendar-multiget"), fetched);
    w.change("u1", done(false));
    w.pass().await;
    assert_eq!(w.open().await.len(), 1);
    assert!(w.note(&l.artifact_id).await.in_results());
    w.is_quiet("opened").await;
}

#[tokio::test]
async fn a_todo_whose_deletion_did_not_go_through_brings_nothing_back() {
    // The request failed before it did anything.
    let w = world().await;
    let l = w.arrived().await;
    w.core.trash_artifact(&l.artifact_id).await.unwrap();
    w.nc.before_next_write(|nc| async move { nc.fail_next(500) });
    assert_eq!(w.pass().await.skipped, 1);
    assert_eq!(w.nc.uids("tasks"), ["u1"]);
    w.pass().await;
    assert!(w.nc.uids("tasks").is_empty() && w.open().await.is_empty());
    w.is_quiet("failed").await;

    // Refused, and then changed only in its ETag.
    let w = world().await;
    let l = w.arrived().await;
    w.nc.refuse(&l.href, 403);
    w.core.trash_artifact(&l.artifact_id).await.unwrap();
    assert_eq!(w.pass().await.refused, 1);
    w.put("u1", PLANTS);
    assert_eq!(w.pass().await.refused, 1, "tried again, not brought back");
    assert!(w.open().await.is_empty());

    // Never known to be written, and unreadable when its reminder was removed.
    let w = world().await;
    let m = w.written("Pay rent", None).await;
    w.nc.drop_answer_after_write();
    assert!(w.try_pass().await.is_err());
    let uid = format!("engram-{}-0", m.id);
    let entry = w.nc.get("tasks", &uid).unwrap();
    let broken = format!("BEGIN:VCALENDAR\r\nBEGIN:VTODO\r\nUID:{uid}\r\n");
    w.nc.put("tasks", &uid, &broken);
    w.core.clear_reminder(&m.artifact_id).await.unwrap();
    w.pass().await;
    w.nc.put("tasks", &uid, &entry);
    w.pass().await;
    assert!(w.nc.uids("tasks").is_empty() && w.open().await.is_empty());
    w.is_quiet("never known").await;
}

#[tokio::test]
async fn a_copy_left_in_a_second_list_brings_nothing_back() {
    let w = world().await;
    let l = w.arrived().await;
    w.nc.put("home", "u1", &todo("u1", PLANTS));
    w.pass().await;
    w.core.trash_artifact(&l.artifact_id).await.unwrap();
    w.pass().await;
    assert!(w.nc.uids("tasks").is_empty());
    w.is_quiet("the copy").await;
    assert!(w.open().await.is_empty());
    assert_eq!(w.seen().await[0].why, Why::Twice);
}

#[tokio::test]
async fn a_finished_todo_left_there_is_opened_again_with_its_reminder() {
    let w = world().await;
    let l = w.arrived().await;
    w.core.complete_moment(&l.moment_id).await.unwrap();
    w.pass().await;
    w.core.trash_artifact(&l.artifact_id).await.unwrap();
    w.pass().await;
    w.pass().await;
    w.core.restore_artifact(&l.artifact_id).await.unwrap();
    let fetched = w.nc.count("calendar-multiget");
    w.is_quiet("restored, still finished").await;
    assert_eq!(w.nc.count("calendar-multiget"), fetched);
    w.core.uncomplete_moment(&l.moment_id).await.unwrap();
    w.pass().await;
    assert!(!w.there("u1").done);
    assert_eq!(w.nc.uids("tasks"), ["u1"]);
    assert_eq!(w.link().await.state, State::Linked);
    assert_eq!(w.open().await.len(), 1);
    w.is_quiet("opened").await;

    // Ticked there while the note of an open one went to Trash.
    let w = world().await;
    let l = w.arrived().await;
    w.core.trash_artifact(&l.artifact_id).await.unwrap();
    w.change("u1", done(true));
    w.pass().await;
    w.pass().await;
    w.core.restore_artifact(&l.artifact_id).await.unwrap();
    w.pass().await;
    assert!(w.moment(&l.moment_id).await.unwrap().done_at.is_some());
    w.is_quiet("the tick arrived").await;
    w.core.uncomplete_moment(&l.moment_id).await.unwrap();
    w.pass().await;
    assert!(!w.there("u1").done);
    assert_eq!(w.nc.uids("tasks"), ["u1"]);
    w.is_quiet("opened again").await;
}

#[tokio::test]
async fn a_known_copy_in_a_list_that_was_away_brings_nothing_back() {
    let mut w = world().await;
    let l = w.arrived().await;
    w.nc.put("home", "u1", &todo("u1", PLANTS));
    w.pass().await;
    w.core.trash_artifact(&l.artifact_id).await.unwrap();
    w.pass().await;
    let home = w.account.lists.pop().unwrap();
    w.pass().await;
    w.account.lists.push(home);
    w.pass().await;
    assert!(w.open().await.is_empty());
    assert_eq!(w.nc.uids("home"), ["u1"]);
    w.is_quiet("ticked again").await;
}

#[tokio::test]
async fn what_nextcloud_objects_to_in_one_entry_stops_no_other() {
    for status in [400, 403, 409, 413, 415, 422] {
        let w = world().await;
        let l = w.arrived().await;
        w.nc.refuse(&l.href, status);
        w.retitle(&l.artifact_id, "Feed the cat").await;
        w.written("Pay rent", None).await;
        let did = w.pass().await;
        assert_eq!((did.written, did.refused), (1, 1), "{status}");
        w.is_quiet("refused").await;
    }
    for (status, error) in [(401, TodoError::Auth), (429, TodoError::Status(429))] {
        let w = world().await;
        let l = w.arrived().await;
        w.retitle(&l.artifact_id, "Feed the cat").await;
        w.nc.before_next_write(move |nc| async move { nc.fail_next(status) });
        assert_eq!(w.try_pass().await, Err(error));
        assert_eq!(w.link().await.refused, None);
    }
}

#[tokio::test]
async fn an_entry_nextcloud_fails_on_stops_the_pass_only_with_a_second_one() {
    for removed in [false, true] {
        let w = world().await;
        let l = w.arrived().await;
        w.put("u2", &["SUMMARY:Call home"]);
        w.pass().await;
        w.nc.refuse(&l.href, 500);
        if removed {
            w.core.trash_artifact(&l.artifact_id).await.unwrap();
        } else {
            w.retitle(&l.artifact_id, "Feed the cat").await;
        }
        w.written("Pay rent", None).await;
        let want = |written| Outcome {
            written,
            refused: 0,
            skipped: 1,
        };
        assert_eq!(w.pass().await, want(1), "the others are not held up");
        assert_eq!(w.pass().await, want(0), "tried again");

        let links = w.links().await;
        let other = links.iter().find(|l| l.uid == "u2").unwrap();
        w.nc.refuse(&other.href, 503);
        w.retitle(&other.artifact_id, "Call them").await;
        assert!(matches!(w.try_pass().await, Err(TodoError::Status(_))));

        w.nc.accept(&l.href);
        w.nc.accept(&other.href);
        assert_eq!(w.pass().await.written, 2);
        w.is_quiet("taken at last").await;
    }
}

#[tokio::test]
async fn an_entry_of_engrams_rings_once_it_has_a_time_ahead() {
    let rings = |w: &World, uid: &str| {
        let ics = w.nc.get("tasks", uid).unwrap();
        ics.matches("BEGIN:VALARM").count()
    };
    let w = world().await;
    let undated = w.written("Pay rent", None).await;
    w.core.store.undate(&undated.id).await.unwrap();
    let overdue = w.written("Tax", None).await;
    let store = &w.core.store;
    store
        .move_moment(&overdue.id, NOW - HOUR, "Europe/Berlin")
        .await
        .unwrap();
    w.put("u1", &["SUMMARY:Water the plants"]);
    w.pass().await;
    let theirs = w.links().await.into_iter().find(|l| l.uid == "u1");
    let theirs = theirs.unwrap().artifact_id;
    let uid = |m: &Moment| format!("engram-{}-0", m.id);
    for m in [&undated, &overdue] {
        assert_eq!(rings(&w, &uid(m)), 0);
    }
    for (aid, uid, alarms) in [
        (&undated.artifact_id, uid(&undated), 1),
        (&overdue.artifact_id, uid(&overdue), 1),
        (&theirs, "u1".to_owned(), 0),
    ] {
        for at in [AT, AT + HOUR] {
            let moved = w.core.edit_reminder(aid, at, "Europe/Berlin", None);
            moved.await.unwrap();
            w.pass().await;
            assert_eq!(w.there(&uid).due, Some(at));
            assert_eq!(rings(&w, &uid), alarms, "{uid}");
        }
    }
    w.is_quiet("dated").await;
}

#[tokio::test]
async fn a_move_between_ticked_lists_is_a_move() {
    let w = world().await;
    let l = w.arrived().await;
    w.nc.move_to("tasks", "home", "u1");
    let plan = w.plan().await.unwrap();
    assert!(plan.removed_here().is_empty() && plan.added_here().is_empty());
    assert_eq!(w.apply(plan).await.unwrap(), Outcome::default());
    let now = w.link().await;
    assert_eq!(
        (now.list, now.moment_id),
        (w.nc.list_href("home"), l.moment_id)
    );
    w.is_quiet("moved").await;
    assert_eq!(w.nc.count("PROPFIND"), 0, "nobody had to look further");
    w.retitle(&l.artifact_id, "Feed the cat").await;
    w.pass().await;
    assert_eq!(w.there_in("home", "u1").unwrap().title, "Feed the cat");
}

#[tokio::test]
async fn to_an_unticked_list_sets_it_aside_and_back_resumes() {
    let w = world().await;
    let l = w.arrived().await;
    w.nc.move_to("tasks", "other", "u1");
    assert_eq!(w.pass().await, Outcome::default());
    assert_eq!(w.link().await.state, State::Aside);
    assert_eq!(w.open().await.len(), 1);
    w.is_quiet("aside").await;
    // Changes on both sides meanwhile, against the old base.
    w.retitle(&l.artifact_id, "Feed the cat").await;
    w.is_quiet("changed aside").await;
    let ics = w.nc.get("other", "u1").unwrap();
    let ics = ical::edit(&ics, &due(Some(AT + HOUR)), &jiff::tz::TimeZone::UTC, NOW).unwrap();
    w.nc.put("other", "u1", &ics);

    w.nc.move_to("other", "tasks", "u1");
    w.pass().await;
    assert_eq!(w.link().await.state, State::Linked);
    assert_eq!(w.nc.uids("tasks"), ["u1"]);
    assert_eq!(w.there("u1").title, "Feed the cat");
    assert_eq!(w.open().await, [("Feed the cat".into(), Some(AT + HOUR))]);
    w.is_quiet("resumed").await;
}

#[tokio::test]
async fn unticking_a_list_sets_its_pairs_aside() {
    let mut w = world().await;
    w.nc.put("home", "u1", &todo("u1", PLANTS));
    w.pass().await;
    let home = w.account.lists.pop().unwrap();
    w.pass().await;
    assert_eq!(w.link().await.state, State::Aside);
    assert_eq!(w.open().await.len(), 1);
    w.is_quiet("unticked").await;
    w.account.lists.push(home);
    w.pass().await;
    assert_eq!(w.link().await.state, State::Linked);
    assert_eq!(w.open().await.len(), 1);
    assert_eq!(w.nc.uids("home"), ["u1"]);
    w.is_quiet("ticked again").await;
}

#[tokio::test]
async fn a_missing_list_ends_nothing_until_a_person_says_so() {
    let w = world().await;
    let l = w.arrived().await;
    w.nc.remove_list("tasks");
    for _ in 0..2 {
        let plan = w.plan().await.unwrap();
        assert_eq!(plan.missing_lists, [w.nc.list_href("tasks")]);
        assert_eq!(plan.removed_here(), ["Water the plants"]);
        assert_eq!(w.apply(plan).await.unwrap(), Outcome::default());
        assert_eq!(w.link().await, l);
        assert_eq!(w.open().await.len(), 1);
    }
    let mut plan = w.plan().await.unwrap();
    plan.missing_lists.clear();
    w.apply(plan).await.unwrap();
    assert!(w.open().await.is_empty());
}

#[tokio::test]
async fn a_list_in_the_trash_bin_is_missing() {
    let w = world().await;
    w.arrived().await;
    w.nc.delete("tasks", "u1");
    w.nc.trash_list("tasks");
    let plan = w.plan().await.unwrap();
    assert_eq!(plan.missing_lists.len(), 1);
}

#[tokio::test]
async fn a_hidden_note_deletes_nothing_there() {
    let w = world().await;
    let (m, uid) = w.sent("Pay rent", None).await;
    let keeper = seed_artifact(&w.core, "Rent and power").await;
    w.core.supersede(&m.artifact_id, &keeper).await.unwrap();
    w.is_quiet("hidden").await;
    assert_eq!(w.nc.uids("tasks"), std::slice::from_ref(&uid));
    // A row that is gone without a person's word is no removal either.
    let gone = sqlx::query!("DELETE FROM moments WHERE id = ?", m.id);
    gone.execute(&w.core.store.pool).await.unwrap();
    w.is_quiet("without a row").await;
    assert_eq!(w.nc.uids("tasks"), std::slice::from_ref(&uid));
    w.nc.delete("tasks", &uid);
    w.pass().await;
    assert!(w.links().await.is_empty(), "nothing is left on either side");
}

#[tokio::test]
async fn a_tick_reaches_a_hidden_note_and_leaves_its_text() {
    for made_there in [true, false] {
        let w = world().await;
        let uid = match made_there {
            true => w.arrived().await.uid,
            false => w.sent("Pay rent", None).await.1,
        };
        let l = w.link().await;
        w.core.deprecate(&l.artifact_id).await.unwrap();
        w.retitle(&l.artifact_id, "Water the ferns").await;
        let text = w.note(&l.artifact_id).await.text;
        w.change(&uid, done(true));
        w.pass().await;
        assert!(w.moment(&l.moment_id).await.unwrap().done_at.is_some());
        let note = w.note(&l.artifact_id).await;
        assert_eq!(note.text, text);
        assert_eq!(note.title.as_deref(), Some("Water the ferns"));
        // Finished, it is compared again, and the edit goes out.
        w.pass().await;
        assert_eq!(w.there(&uid).title, "Water the ferns");
        w.is_quiet("ticked").await;
    }
}

#[tokio::test]
async fn a_reminder_put_aside_for_a_re_read_is_left_alone() {
    let w = world().await;
    let (m, uid) = w.sent("Pay rent", None).await;
    let corpus = w.note(&m.artifact_id).await.corpus_id.unwrap();
    w.core.store.forget_derived_rows(&corpus).await.unwrap();
    assert!(w.core.store.is_moment_held(&m.id).await.unwrap());
    w.change(&uid, done(true));
    w.is_quiet("held").await;
}

#[tokio::test]
async fn one_failed_list_writes_nothing() {
    let w = world().await;
    let l = w.arrived().await;
    w.nc.delete("tasks", "u1");
    w.written("Pay rent", None).await;
    let writes = w.writes();
    w.nc.refuse(&w.nc.list_href("home"), 500);
    assert_eq!(w.try_pass().await, Err(TodoError::Status(500)));
    assert_eq!(w.writes(), writes);
    assert_eq!(w.link().await, l);
    assert_eq!(w.open().await.len(), 2);
}

#[tokio::test]
async fn an_unreadable_entry_harms_no_other() {
    let w = world().await;
    let l = w.arrived().await;
    w.put("u2", &["SUMMARY:Feed the cat"]);
    w.pass().await;
    w.nc.put("tasks", "bad", "BEGIN:VTODO nonsense");
    // The pair's own entry cannot be read, and neither side is touched.
    w.nc.put(
        "tasks",
        "u1",
        "BEGIN:VCALENDAR\r\nBEGIN:VTODO\r\nUID:u1\r\n",
    );
    w.nc.delete("tasks", "u2");
    w.pass().await;
    assert_eq!(w.open().await, [("Water the plants".into(), Some(AT))]);
    let links = w.links().await;
    assert!(links.contains(&l));
    let seen = w.seen().await;
    assert!(seen.iter().all(|s| s.why == Why::Unreadable));
    assert_eq!(seen.len(), 2);
    w.is_quiet("unreadable").await;

    w.put("u1", PLANTS);
    w.pass().await;
    assert_eq!(w.open().await.len(), 1);
    w.is_quiet("readable again").await;
}

#[tokio::test]
async fn an_unreadable_entry_may_be_the_one_that_moved() {
    let w = world().await;
    w.arrived().await;
    w.nc.delete("tasks", "u1");
    let broken = "BEGIN:VCALENDAR\r\nBEGIN:VTODO\r\nUID:u1\r\n";
    w.nc.put("home", "u1", broken);
    w.is_quiet("in doubt").await;
    assert_eq!(w.open().await.len(), 1);
}

#[tokio::test]
async fn one_refused_entry_does_not_stop_the_rest() {
    let w = world().await;
    let l = w.arrived().await;
    w.put("u2", &["SUMMARY:Feed the cat"]);
    w.pass().await;
    w.nc.refuse(&l.href, 403);
    w.retitle(&l.artifact_id, "Water the ferns").await;
    let links = w.links().await;
    let cat = links.iter().find(|l| l.uid == "u2").unwrap();
    w.retitle(&cat.artifact_id, "Feed both cats").await;
    let did = w.pass().await;
    assert_eq!((did.written, did.refused), (1, 1));
    assert_eq!(w.there("u2").title, "Feed both cats");
    let refused = async || {
        let links = w.links().await;
        let l = links.into_iter().find(|l| l.uid == "u1").unwrap();
        (l.refused.is_some(), l.edited)
    };
    assert_eq!(refused().await, (true, 1), "the edit is still owed");
    w.is_quiet("not asked again for the same").await;

    w.core.store.snooze(&l.moment_id, AT + HOUR).await.unwrap();
    assert_eq!(w.pass().await.refused, 1, "a change is tried");
    w.nc.refuse(&l.href, 200);
    w.is_quiet("refused again").await;
}

#[tokio::test]
async fn a_refused_new_entry_is_tried_when_it_changes() {
    let w = world().await;
    w.nc.read_only("tasks");
    let m = w.written("Pay rent", None).await;
    w.put("u2", &["SUMMARY:Feed the cat"]);
    let did = w.pass().await;
    assert_eq!((did.written, did.refused), (1, 1));
    w.is_quiet("refused").await;
    w.core.store.snooze(&m.id, AT + HOUR).await.unwrap();
    assert_eq!(w.pass().await.refused, 1);
}

#[tokio::test]
async fn a_refused_deletion_is_tried_once() {
    let w = world().await;
    let l = w.arrived().await;
    w.nc.read_only("tasks");
    w.core.trash_artifact(&l.artifact_id).await.unwrap();
    assert_eq!(w.pass().await.refused, 1);
    assert_eq!(w.nc.uids("tasks"), ["u1"]);
    w.is_quiet("refused").await;
    w.core.restore_artifact(&l.artifact_id).await.unwrap();
    w.pass().await;
    assert_eq!(w.link().await.refused, None);
    w.is_quiet("restored").await;
}

#[tokio::test]
async fn a_crash_after_the_write_does_not_double() {
    // A new entry whose answer never came.
    let w = world().await;
    let m = w.written("Pay rent", None).await;
    w.nc.drop_answer_after_write();
    assert_eq!(w.try_pass().await, Err(TodoError::Unreachable));
    assert_eq!(w.link().await.state, State::New);
    w.pass().await;
    assert_eq!(w.nc.uids("tasks"), [format!("engram-{}-0", m.id)]);
    assert_eq!(w.nc.count("PUT"), 1);
    assert_eq!(w.link().await.state, State::Linked);
    w.is_quiet("created").await;

    // An edit from here, beside one from there.
    let w = world().await;
    let l = w.arrived().await;
    w.retitle(&l.artifact_id, "Feed the cat").await;
    w.change("u1", due(Some(AT + HOUR)));
    w.nc.drop_answer_after_write();
    assert_eq!(w.try_pass().await, Err(TodoError::Unreachable));
    w.pass().await;
    assert_eq!(w.nc.count("PUT"), 1);
    assert_eq!(w.open().await, [("Feed the cat".into(), Some(AT + HOUR))]);
    let there = w.there("u1");
    assert_eq!(
        (there.title.as_str(), there.due),
        ("Feed the cat", Some(AT + HOUR))
    );
    w.is_quiet("edited").await;

    // A deletion.
    w.core.trash_artifact(&l.artifact_id).await.unwrap();
    w.nc.drop_answer_after_write();
    assert_eq!(w.try_pass().await, Err(TodoError::Unreachable));
    w.pass().await;
    assert_eq!(w.link().await.state, State::Removed);
    w.core.restore_artifact(&l.artifact_id).await.unwrap();
    w.pass().await;
    assert_eq!(w.nc.uids("tasks").len(), 1);
    w.is_quiet("deleted and restored").await;
}

/// The other direction: engram has written, and the link still says what was before.
#[tokio::test]
async fn a_crash_after_a_write_here_does_not_double() {
    let w = world().await;
    let (m, uid) = w.sent("Pay rent", Some("FREQ=DAILY")).await;
    let before = w.link().await;
    w.change(&uid, title("Rent!"));
    w.change(&uid, done(true));
    w.pass().await;
    let ticked = w.moment(&m.id).await;
    w.core.store.save_todo_link(&before).await.unwrap();
    w.pass().await;
    assert_eq!(w.moment(&m.id).await, ticked);
    assert_eq!(w.open().await, [("Rent!".into(), Some(AT + DAY))]);
    assert_eq!(w.nc.uids("tasks").len(), 2);
    w.is_quiet("ticked").await;

    // Its note is in Trash, and the link does not know yet that the to-do is gone.
    let w = world().await;
    let l = w.arrived().await;
    w.nc.delete("tasks", "u1");
    w.pass().await;
    w.core.store.save_todo_link(&l).await.unwrap();
    assert_eq!(w.pass().await, Outcome::default());
    assert_eq!(w.link().await.state, State::Removed);
    w.is_quiet("removed").await;
}

#[tokio::test]
async fn a_tick_during_the_pass_stands() {
    let w = world().await;
    let l = w.arrived().await;
    w.retitle(&l.artifact_id, "Feed the cat").await;
    // Also with something to write here, which then waits.
    w.change("u1", due(Some(AT + HOUR)));
    let (core, id) = (w.core.clone(), l.moment_id.clone());
    w.nc.before_next_write(move |_| async move {
        assert!(core.complete_moment(&id).await.unwrap());
    });
    w.pass().await;
    assert!(w.moment(&l.moment_id).await.unwrap().done_at.is_some());
    w.pass().await;
    let there = w.there("u1");
    assert!(there.done);
    assert_eq!(
        (there.title.as_str(), there.due),
        ("Feed the cat", Some(AT + HOUR))
    );
    assert_eq!(w.moment(&l.moment_id).await.unwrap().at, Some(AT + HOUR));
    w.is_quiet("ticked").await;
}

/// Nextcloud took engram's change, and its own still waits to be written here.
#[tokio::test]
async fn a_change_from_there_is_not_lost_to_a_tick_during_the_pass() {
    let w = world().await;
    let (m, uid) = w.sent("Pay rent", None).await;
    w.retitle(&m.artifact_id, "The rent").await;
    w.change(&uid, due(Some(AT + HOUR)));
    let (core, id) = (w.core.clone(), m.id.clone());
    w.nc.before_next_write(move |_| async move {
        assert!(core.complete_moment(&id).await.unwrap());
    });
    w.pass().await;
    let now = w.moment(&m.id).await.unwrap();
    assert_eq!(now.at, Some(AT), "it changed, so it waits");
    w.pass().await;
    let now = w.moment(&m.id).await.unwrap();
    assert_eq!((now.at, now.done_at), (Some(AT + HOUR), Some(NOW)));
    let there = w.there(&uid);
    assert_eq!(
        (there.title.as_str(), there.due),
        ("The rent", Some(AT + HOUR))
    );
    assert!(there.done);
    w.is_quiet("ticked").await;
}

#[tokio::test]
async fn an_edit_during_the_pass_is_sent_by_the_next() {
    let w = world().await;
    let (m, uid) = w.sent("Pay rent", None).await;
    w.retitle(&m.artifact_id, "The rent").await;
    let (core, aid) = (w.core.clone(), m.artifact_id.clone());
    w.nc.before_next_write(move |_| async move {
        let store = &core.store;
        store
            .update_artifact_title(&aid, Some("Rent!"))
            .await
            .unwrap();
        store.person_edited(&aid, true).await.unwrap();
    });
    w.pass().await;
    assert_eq!(w.there(&uid).title, "The rent");
    w.pass().await;
    assert_eq!(w.there(&uid).title, "Rent!");
    w.is_quiet("edited twice").await;
}

#[tokio::test]
async fn an_entry_changed_during_the_pass_waits() {
    let w = world().await;
    let l = w.arrived().await;
    w.core.trash_artifact(&l.artifact_id).await.unwrap();
    w.nc.before_next_write(|nc| async move {
        nc.put("tasks", "u1", &todo("u1", &["SUMMARY:Feed the cat"]));
    });
    assert_eq!(w.pass().await, Outcome::default());
    assert_eq!(w.nc.uids("tasks"), ["u1"], "changed there, so not deleted");
    w.pass().await;
    assert_eq!(w.open().await, [("Feed the cat".into(), None)]);
    w.is_quiet("back").await;
}

#[tokio::test]
async fn what_changed_here_since_the_plan_waits() {
    let w = world().await;
    let l = w.arrived().await;
    w.nc.delete("tasks", "u1");
    let plan = w.plan().await.unwrap();
    w.write_text(&l.artifact_id, "Water the plants\n\nAnd the cactus")
        .await;
    assert_eq!(w.apply(plan).await.unwrap(), Outcome::default());
    assert_eq!(w.open().await.len(), 1);
    w.pass().await;
    let note = w.note(&l.artifact_id).await;
    assert!(note.in_results(), "edited by a person, so it stays");
    assert!(w.open().await.is_empty());
}

#[tokio::test]
async fn a_note_edited_here_and_synced_is_still_not_thrown_away() {
    let w = world().await;
    let l = w.arrived().await;
    w.write_text(&l.artifact_id, "Water the plants\n\nAnd the cactus")
        .await;
    w.pass().await;
    w.nc.delete("tasks", "u1");
    w.pass().await;
    assert!(w.note(&l.artifact_id).await.in_results());
    assert!(w.open().await.is_empty());
    assert!(w.links().await.is_empty());
    w.is_quiet("kept").await;
}

#[tokio::test]
async fn equal_ones_are_linked_and_not_doubled() {
    let w = world().await;
    let m = w.written("Pay rent", None).await;
    let second = w.written("Pay rent", None).await;
    let tax = w.written("Tax", None).await;
    w.core
        .store
        .move_moment(&tax.id, AT + 5 * HOUR, "Europe/Berlin")
        .await
        .unwrap();
    w.put(
        "u1",
        &[
            "SUMMARY: Pay rent ",
            "DUE:20260901T070000Z",
            "DESCRIPTION:by card",
        ],
    );
    w.put("u2", &["SUMMARY:Tax", "DUE;VALUE=DATE:20260901"]);
    let plan = w.plan().await.unwrap();
    assert!(plan.added_here().is_empty());
    assert_eq!(plan.added_there(), ["Pay rent"], "one to one");
    w.apply(plan).await.unwrap();
    assert_eq!(w.open().await.len(), 3);
    assert_eq!(w.nc.uids("tasks").len(), 3);
    assert_eq!(w.there("u1").description, "by card");
    assert_eq!(
        w.there("u2").due,
        Some(AT + 5 * HOUR),
        "engram knew the hour"
    );
    let links = w.links().await;
    let l = links.iter().find(|l| l.uid == "u1").unwrap();
    assert!([m.id, second.id].contains(&l.moment_id) && !l.made_there);
    w.is_quiet("linked").await;
}

#[tokio::test]
async fn a_description_only_nextcloud_has_outlives_every_edit_here() {
    for (linked, retitled) in [(true, true), (true, false), (false, true), (false, false)] {
        let case = format!("linked: {linked}, retitled: {retitled}");
        let w = world().await;
        let (m, uid) = if linked {
            let m = w.written("Dentist", None).await;
            let lines = [
                "SUMMARY:Dentist",
                "DUE:20260901T070000Z",
                "DESCRIPTION:door code 1234",
            ];
            w.put("u1", &lines);
            (m, "u1".to_owned())
        } else {
            let (m, uid) = w.sent("Dentist", None).await;
            let more = format!("{}\nbring passport", w.there(&uid).description);
            w.change(&uid, description(&more));
            (m, uid)
        };
        w.pass().await;
        let theirs = w.there(&uid).description;
        w.is_quiet(&case).await;
        for n in 1..=2 {
            let name = format!("Dentist {n}");
            if retitled {
                w.retitle(&m.artifact_id, &name).await;
            } else {
                w.write_text(&m.artifact_id, &format!("{name}\n\nmore"))
                    .await;
            }
            w.pass().await;
            let there = w.there(&uid);
            assert_eq!(there.description, theirs, "{case}");
            assert_eq!(there.title == name, retitled, "{case}");
            assert_eq!(w.link().await.edited, 0, "{case}");
            w.is_quiet(&case).await;
        }
    }
}

#[tokio::test]
async fn an_opening_nobody_touched_there_follows_the_note() {
    let w = world().await;
    let (m, uid) = w.sent("Pay rent", None).await;
    let follows = async |opening: &str| {
        let sent = w.there(&uid).description;
        assert_eq!(sent.lines().next(), Some(opening));
        w.is_quiet(opening).await;
    };
    w.write_text(&m.artifact_id, "by card\n\nmore").await;
    w.pass().await;
    follows("by card").await;
    w.change(&uid, title("Rent!"));
    w.pass().await;
    w.write_text(&m.artifact_id, "by cheque\n\nmore").await;
    // Written, and nobody told engram.
    w.nc.drop_answer_after_write();
    assert!(w.try_pass().await.is_err());
    w.pass().await;
    follows("by cheque").await;
    w.write_text(&m.artifact_id, "in cash\n\nmore").await;
    w.pass().await;
    follows("in cash").await;
    // Removed and restored, it goes out as a new entry with an opening of its own.
    w.core.trash_artifact(&m.artifact_id).await.unwrap();
    w.pass().await;
    w.core.restore_artifact(&m.artifact_id).await.unwrap();
    w.pass().await;
    w.write_text(&m.artifact_id, "by card again\n\nmore").await;
    w.pass().await;
    let uids = w.nc.uids("tasks");
    assert_eq!(uids.len(), 1);
    let sent = w.there(&uids[0]).description;
    assert_eq!(sent.lines().next(), Some("by card again"));
}

#[tokio::test]
async fn a_lost_link_is_found_by_its_uid() {
    let w = world().await;
    let (m, uid) = w.sent("Pay rent", None).await;
    let key = w.account.key();
    w.core.store.delete_todo_link(&key, &uid).await.unwrap();
    w.change(&uid, title("Rent!"));
    w.pass().await;
    assert_eq!(w.link().await.moment_id, m.id);
    assert_eq!(w.open().await, [("Rent!".into(), Some(AT))]);
    assert_eq!(w.nc.uids("tasks"), [uid]);
    w.is_quiet("found").await;
}

#[tokio::test]
async fn a_copy_in_a_second_list_is_ignored_and_takes_over() {
    let w = world().await;
    let l = w.arrived().await;
    w.nc.put("home", "u1", &todo("u1", PLANTS));
    w.pass().await;
    assert_eq!(w.open().await.len(), 1);
    assert_eq!(w.seen().await[0].why, Why::Twice);
    w.is_quiet("twice").await;
    w.nc.delete("tasks", "u1");
    w.pass().await;
    assert_eq!(w.open().await.len(), 1, "its other copy is still there");
    assert_eq!(w.link().await.list, w.nc.list_href("home"));
    assert_eq!(w.link().await.moment_id, l.moment_id);
    assert!(w.seen().await.is_empty());
    w.is_quiet("the other copy").await;
}

#[tokio::test]
async fn titles_a_note_cannot_hold_are_no_edit() {
    let w = world().await;
    w.put("u1", &["DESCRIPTION:\\nThe fern\\nand the rest"]);
    w.put("u2", &["SUMMARY:two\\nlines"]);
    w.put("u3", &["DUE:20260901T070000Z"]);
    w.pass().await;
    w.is_quiet("arrived").await;
    let links = w.links().await;
    w.write_text(&links[0].artifact_id, "The fern\n\nand the cactus")
        .await;
    w.pass().await;
    let there = w.there("u1");
    assert_eq!(there.title, "The fern", "nothing of it is lost");
    assert_eq!(there.description, "and the cactus");
    w.is_quiet("edited").await;
}

#[tokio::test]
async fn an_etag_that_was_not_answered_is_asked_for() {
    let w = world().await;
    let l = w.arrived().await;
    w.nc.answer_puts_with_etag("");
    w.retitle(&l.artifact_id, "Feed the cat").await;
    w.written("Pay rent", None).await;
    w.pass().await;
    assert!(
        w.links()
            .await
            .iter()
            .all(|l| l.etag.as_ref().is_some_and(|e| !e.is_empty()))
    );
    w.is_quiet("etags").await;
}

#[derive(Clone, Default)]
struct Log(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn logs_hold_no_titles() {
    let w = world().await;
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter("engram=trace")
        .with_writer(move || writer.clone())
        .finish();
    // With a single subscriber, tracing asks whichever thread logs first, and tests without one
    // would switch the message off for all.
    let _second = tracing::Dispatch::new(tracing_subscriber::registry());
    let _guard = tracing::subscriber::set_default(subscriber);

    let l = w.arrived().await;
    let (_, uid) = w.sent("Pay rent", None).await;
    w.change(&uid, title("Rent!"));
    w.retitle(&l.artifact_id, "Feed the cat").await;
    w.pass().await;
    w.nc.delete("tasks", "u1");
    w.pass().await;
    w.nc.fail_next(500);
    assert!(w.try_pass().await.is_err());

    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("synced reminders"), "logged: {log}");
    let host = w.nc.url().trim_start_matches("http://").to_owned();
    for word in [
        "plants",
        "fern",
        "rent",
        "Rent",
        "cat",
        USER,
        "anna",
        &host,
        "127.0.0.1",
    ] {
        assert!(!log.contains(word), "{word} is in the log:\n{log}");
    }
}

#[tokio::test]
async fn a_refused_write_leaves_a_persons_edit_alone() {
    let w = world().await;
    let l = w.arrived().await;
    w.nc.refuse(&l.href, 403);
    w.retitle(&l.artifact_id, "Feed the cat").await;
    w.change("u1", description("Twice"));
    assert_eq!(w.pass().await.refused, 1);
    let note = w.note(&l.artifact_id).await;
    assert_eq!(note.title.as_deref(), Some("Feed the cat"));
    assert_eq!(note.text, "Feed the cat\n\nTwice");
    assert_eq!(w.there("u1").title, "Water the plants");
    w.is_quiet("title").await;

    let w = world().await;
    let l = w.arrived().await;
    w.nc.refuse(&l.href, 403);
    w.write_text(&l.artifact_id, "Water the plants\n\nDaily")
        .await;
    w.change("u1", title("Feed the cat"));
    assert_eq!(w.pass().await.refused, 1);
    assert_eq!(w.note(&l.artifact_id).await.text, "Feed the cat\n\nDaily");
    w.is_quiet("description").await;
}

#[tokio::test]
async fn a_todo_moved_while_the_lists_are_read_is_not_gone() {
    // Into the list that was read already.
    let w = world().await;
    w.nc.put("home", "u1", &todo("u1", PLANTS));
    w.pass().await;
    let l = w.link().await;
    w.nc.before_request(2, |nc| async move { nc.move_to("home", "tasks", "u1") });
    let plan = w.plan().await.unwrap();
    assert!(plan.removed_here().is_empty());
    w.apply(plan).await.unwrap();
    assert_eq!(w.open().await.len(), 1);
    w.pass().await;
    assert_eq!(w.link().await.list, w.nc.list_href("tasks"));
    w.is_quiet("missed").await;

    // The other way it is in both answers.
    w.nc.before_request(2, |nc| async move { nc.move_to("tasks", "home", "u1") });
    w.pass().await;
    assert!(w.seen().await.is_empty(), "it is no copy");
    w.pass().await;
    let now = w.link().await;
    assert_eq!(
        (now.moment_id, now.list),
        (l.moment_id, w.nc.list_href("home"))
    );
    w.is_quiet("in both").await;

    let w = world().await;
    w.put("u1", PLANTS);
    w.nc.before_request(2, |nc| async move { nc.move_to("tasks", "home", "u1") });
    w.pass().await;
    w.pass().await;
    assert_eq!(w.open().await.len(), 1);
    assert_eq!(w.links().await.len(), 1);
    assert!(w.seen().await.is_empty());
    w.is_quiet("new and in both").await;
}

#[tokio::test]
async fn what_is_there_again_since_the_plan_is_not_removed_here() {
    for list in ["tasks", "home", "other"] {
        let w = world().await;
        w.arrived().await;
        w.nc.delete("tasks", "u1");
        let plan = w.plan().await.unwrap();
        assert_eq!(plan.removed_here().len(), 1);
        w.nc.put(list, "u1", &todo("u1", PLANTS));
        assert_eq!(w.apply(plan).await.unwrap(), Outcome::default());
        assert_eq!(w.open().await.len(), 1, "{list}");
    }
    // Nobody could look.
    let w = world().await;
    w.arrived().await;
    w.nc.delete("tasks", "u1");
    let plan = w.plan().await.unwrap();
    w.nc.refuse(&w.nc.list_href("other"), 500);
    assert_eq!(w.apply(plan).await.unwrap(), Outcome::default());
    assert_eq!(w.open().await.len(), 1);

    // Its list went after the plan was made.
    let w = world().await;
    w.arrived().await;
    w.nc.delete("tasks", "u1");
    let plan = w.plan().await.unwrap();
    w.nc.trash_list("tasks");
    assert_eq!(w.apply(plan).await.unwrap(), Outcome::default());
    assert_eq!(w.open().await.len(), 1);

    // The rule is off again.
    let w = world().await;
    w.arrived().await;
    w.put("u1", &[PLANTS, &["RRULE:FREQ=HOURLY"]].concat());
    let plan = w.plan().await.unwrap();
    w.put("u1", PLANTS);
    assert_eq!(w.apply(plan).await.unwrap(), Outcome::default());
    assert_eq!(w.open().await.len(), 1);
    w.pass().await;
    w.is_quiet("no rule").await;
}

#[tokio::test]
async fn a_todo_moved_while_it_is_deleted_brings_nothing_back() {
    let w = world().await;
    let l = w.arrived().await;
    w.core.trash_artifact(&l.artifact_id).await.unwrap();
    w.nc.before_next_write(|nc| async move { nc.move_to("tasks", "home", "u1") });
    w.pass().await;
    w.pass().await;
    assert!(
        w.nc.uids("home").is_empty(),
        "removed in engram, wherever it is"
    );
    assert!(w.open().await.is_empty());
    w.is_quiet("deleted").await;

    // Missed while the lists were read.
    let w = world().await;
    w.nc.put("home", "u1", &todo("u1", PLANTS));
    w.pass().await;
    let l = w.link().await;
    w.core.trash_artifact(&l.artifact_id).await.unwrap();
    w.nc.before_request(2, |nc| async move { nc.move_to("home", "tasks", "u1") });
    w.pass().await;
    w.pass().await;
    assert!(w.nc.uids("tasks").is_empty() && w.open().await.is_empty());
    w.is_quiet("missed").await;
}

#[tokio::test]
async fn an_entry_missed_while_reading_is_not_sent_twice() {
    let w = world().await;
    let m = w.written("Pay rent", None).await;
    w.nc.drop_answer_after_write();
    assert!(w.try_pass().await.is_err());
    let uid = format!("engram-{}-0", m.id);
    w.nc.move_to("tasks", "home", &uid);
    let id = uid.clone();
    // Read before it left the other list, so in neither answer.
    w.nc.before_request(2, |nc| async move { nc.move_to("home", "tasks", &id) });
    w.nc.before_next_write(|_| async { panic!("nothing is to be written") });
    w.pass().await;
    w.pass().await;
    assert_eq!(w.nc.uids("tasks"), [uid]);
    assert!(w.nc.uids("home").is_empty());
    w.is_quiet("found").await;
}

#[tokio::test]
async fn an_open_todo_is_named_before_it_is_deleted_for_a_ticked_reminder() {
    let w = world().await;
    let l = w.arrived().await;
    w.core.complete_moment(&l.moment_id).await.unwrap();
    w.core.trash_artifact(&l.artifact_id).await.unwrap();
    let plan = w.plan().await.unwrap();
    assert_eq!(plan.removed_there(), ["Water the plants"]);
    w.apply(plan).await.unwrap();
    assert!(w.nc.uids("tasks").is_empty());
}

#[tokio::test]
async fn only_the_reminder_that_changed_there_comes_back() {
    let w = world().await;
    let a = w.written("Pay rent", None).await;
    let b = w.remind(&a.artifact_id, Kind::Due, Source::Set, None).await;
    w.core
        .store
        .move_moment(&b.id, AT + DAY, "Europe/Berlin")
        .await
        .unwrap();
    w.pass().await;
    assert!(w.core.clear_reminder(&a.artifact_id).await.unwrap());
    w.change(&format!("engram-{}-0", a.id), due(Some(AT + HOUR)));
    w.pass().await;
    w.pass().await;
    assert_eq!(w.open().await, [("Pay rent".into(), Some(AT + HOUR))]);
    assert_eq!(w.nc.uids("tasks"), [format!("engram-{}-0", a.id)]);
    w.is_quiet("one of two").await;
    // The other one can still be undone.
    assert!(w.core.set_reminder(&a.artifact_id, true).await.unwrap());
    w.pass().await;
    assert_eq!(w.open().await.len(), 2);
    assert_eq!(w.nc.uids("tasks").len(), 2);
    w.is_quiet("both").await;
}

#[tokio::test]
async fn an_edit_of_a_hidden_note_is_sent_once_it_shows_again() {
    let w = world().await;
    let (m, uid) = w.sent("Pay rent", None).await;
    w.core.deprecate(&m.artifact_id).await.unwrap();
    w.retitle(&m.artifact_id, "The rent").await;
    w.is_quiet("hidden").await;
    // The same with something to note, as the entry has another ETag.
    let ics = w.nc.get("tasks", &uid).unwrap();
    w.nc.put("tasks", &uid, &ics);
    w.pass().await;
    assert_eq!(w.link().await.edited, 1);
    w.is_quiet("noted").await;
    w.core.reactivate(&m.artifact_id).await.unwrap();
    w.pass().await;
    assert_eq!(w.there(&uid).title, "The rent");
    w.is_quiet("shown").await;
}

#[tokio::test]
async fn one_that_repeats_since_its_note_was_hidden_is_not_written_to() {
    let w = world().await;
    let l = w.arrived().await;
    w.core.deprecate(&l.artifact_id).await.unwrap();
    w.put("u1", &[PLANTS, &["RRULE:FREQ=HOURLY"]].concat());
    let before = w.nc.get("tasks", "u1");
    w.is_quiet("hidden").await;
    w.core.reactivate(&l.artifact_id).await.unwrap();
    w.retitle(&l.artifact_id, "Feed the cat").await;
    w.pass().await;
    assert_eq!(w.nc.get("tasks", "u1"), before);
    assert!(w.open().await.is_empty());
    w.is_quiet("ended").await;
}

#[tokio::test]
async fn a_series_date_refused_there_is_not_sent_over_and_over() {
    let w = world().await;
    let (m, uid) = w.sent("Pay rent", Some("FREQ=DAILY")).await;
    w.change(&uid, due(None));
    w.nc.read_only("tasks");
    assert_eq!(w.pass().await.refused, 1);
    w.is_quiet("refused").await;
    assert_eq!(w.moment(&m.id).await.unwrap().at, Some(AT));
}

#[tokio::test]
async fn a_name_edited_before_the_removal_gives_way_to_nextclouds() {
    let w = world().await;
    let (m, uid) = w.sent("Pay rent", None).await;
    w.retitle(&m.artifact_id, "The rent").await;
    w.core.clear_reminder(&m.artifact_id).await.unwrap();
    w.change(&uid, due(Some(AT + HOUR)));
    w.pass().await;
    assert_eq!(w.open().await, [("Pay rent".into(), Some(AT + HOUR))]);
    assert_eq!(w.there(&uid).title, "Pay rent");
    w.is_quiet("the same name on both sides").await;
}

/// Stops a future after so many turns, as a crash would: between any two of its writes.
async fn stopped_after<T>(turns: usize, work: impl Future<Output = T>) -> Option<T> {
    let mut work = std::pin::pin!(work);
    let mut left = turns;
    std::future::poll_fn(move |cx| {
        if left == 0 {
            return Poll::Ready(None);
        }
        left -= 1;
        work.as_mut().poll(cx).map(Some)
    })
    .await
}

/// Something to do of every kind, on both sides, and a pass stopped after so many turns. Answers
/// whether it got to its end, and what both sides hold once the sync has caught up.
async fn stopped_pass(turns: usize) -> (bool, Vec<String>) {
    let mut w = world().await;
    // On disk: a store in memory ends with the connection that was stopped.
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    let control = Control::connect(&file("control.db")).await.unwrap();
    control.provision("someone", None).await.unwrap();
    let store = Store::connect(&file("engram.db"), control, "someone").await;
    w.core.store = store.unwrap();
    let texts = ["Bake", "Call", "Dust", "Edit", "Fold", "Go", "Hike", "Iron"];
    for (uid, text) in ["b", "c", "d", "e", "f", "g", "h", "i"]
        .into_iter()
        .zip(texts)
    {
        let summary = format!("SUMMARY:{text}");
        w.put(
            uid,
            &[&summary, "DESCRIPTION:below", "DUE:20260901T070000Z"],
        );
    }
    let series = w.written("Pay rent", Some("FREQ=DAILY")).await;
    let label = w.written("Tax", None).await;
    // Two reminders on one note.
    let first = w.written("Twins", None).await;
    let second = w
        .remind(&first.artifact_id, Kind::Due, Source::Set, None)
        .await;
    let store = &w.core.store;
    store
        .move_moment(&second.id, AT + DAY, "Europe/Berlin")
        .await
        .unwrap();
    w.pass().await;
    let links = w.links().await;
    let of = |uid: &str| links.iter().find(|l| l.uid == uid).unwrap().clone();

    // Ended before, and there again.
    let before = w.nc.get("tasks", "i").unwrap();
    w.nc.delete("tasks", "i");
    w.pass().await;
    w.nc.put("tasks", "i", &before);
    // Refused, with a change on each side.
    w.nc.refuse(&of("g").href, 403);
    w.retitle(&of("g").artifact_id, "Go home").await;
    w.change("g", description("by train"));
    // Removed together, and one of them changed there.
    w.core.clear_reminder(&first.artifact_id).await.unwrap();
    let twin = format!("engram-{}-0", first.id);
    w.change(&twin, due(Some(AT + HOUR)));
    // Both sides changed one pair; the rest changed on one side.
    w.retitle(&of("b").artifact_id, "Bake bread").await;
    w.change("b", due(Some(AT + HOUR)));
    w.write_text(&of("c").artifact_id, "Call\n\nbefore noon")
        .await;
    w.change("c", title("Call home"));
    w.nc.delete("tasks", "d");
    w.core.trash_artifact(&of("e").artifact_id).await.unwrap();
    w.core.trash_artifact(&of("f").artifact_id).await.unwrap();
    w.change("f", title("Fold it"));
    let rent = format!("engram-{}-0", series.id);
    w.change(&rent, title("Rent!"));
    w.change(&rent, done(true));
    w.retitle(&label.artifact_id, "Taxes").await;
    w.change(&format!("engram-{}-0", label.id), due(Some(AT + DAY)));
    w.written("New here", None).await;
    w.put("n", &["SUMMARY:New there"]);

    // Moved between the reading of its two lists, which then miss it.
    w.nc.move_to("tasks", "home", "h");
    w.nc.before_request(2, |nc| async move { nc.move_to("home", "tasks", "h") });

    let ended = stopped_after(turns, w.try_pass()).await.is_some();
    for _ in 0..4 {
        w.pass().await;
    }
    w.is_quiet(&format!("stopped after {turns} turns")).await;

    let mut state: Vec<String> = w.open().await.iter().map(|o| format!("{o:?}")).collect();
    let uids = w.nc.uids("tasks");
    let mut there: Vec<_> = uids
        .iter()
        .map(|u| w.there(u))
        .map(|s| {
            // The address in it holds an id.
            let below = s.description.lines().next().unwrap_or_default();
            format!("{:?}", (&s.title, below, s.due, s.done))
        })
        .collect();
    there.sort();
    state.extend(there);
    for uid in ["b", "c", "f", "g", "h", "i"] {
        state.push(w.note(&of(uid).artifact_id).await.text);
    }
    state.push(format!("{} in the other list", w.nc.uids("home").len()));
    let trash = w.core.store.trash().await.unwrap();
    state.push(format!("{} in trash", trash.len()));
    (ended, state)
}

#[tokio::test]
async fn a_pass_stopped_anywhere_loses_and_doubles_nothing() {
    let (_, whole) = stopped_pass(usize::MAX).await;
    for text in [
        "Go home\n\nby train",
        "Hike\n\nbelow",
        "Iron\n\nbelow",
        "2 in trash",
        "0 in the other list",
    ] {
        assert!(whole.iter().any(|s| s == text), "{text}: {whole:#?}");
    }
    assert_eq!(whole.iter().filter(|s| s.contains("Twins")).count(), 2);
    // Every single turn holds too, which takes minutes.
    const STEP: usize = 47;
    let mut turns = 0;
    loop {
        let (ended, state) = stopped_pass(turns).await;
        assert_eq!(state, whole, "stopped after {turns} turns");
        if ended {
            break;
        }
        turns += STEP;
    }
    assert!(turns > STEP, "it was never stopped");
}
