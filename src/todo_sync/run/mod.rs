//! When a pass runs and whether it may write: nothing before a person pressed Start, nothing while
//! too much would be deleted, and not at once again after a failure.

mod ticker;

#[cfg(test)]
mod tests;

use std::collections::HashSet;

use sha2::Digest as _;

use super::client::Client;
use super::merge::Verdict;
use super::pass::{Outcome, Pair, Plan, Settings, Step, Unplaced, apply, is_current, plan};
use super::{Account, TodoError};
use crate::core::Core;
use crate::core::moments::default_zone_name;
use crate::error::{Error, Result};
use crate::store::artifacts::ArtifactStatus;
use crate::store::todo_links::{Link, Run, Why};
use crate::web::live::LiveEvent;

pub use ticker::spawn_ticker;

const MINUTE: i64 = 60;
/// The longest pause, and how often is looked while a person's answer is awaited.
const LONG: i64 = 15 * MINUTE;
/// A pass may delete this many entries on a side, or half of the linked ones.
const FREE_DELETIONS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// Nothing is written before Start.
    Preview,
    Running,
    /// Too much would be deleted.
    Held,
    /// After a restored backup.
    Review,
    /// The password was refused while running.
    Stopped,
}

impl Phase {
    fn as_str(self) -> &'static str {
        match self {
            Phase::Preview => "preview",
            Phase::Running => "running",
            Phase::Held => "held",
            Phase::Review => "review",
            Phase::Stopped => "stopped",
        }
    }

    /// What is not known writes nothing.
    fn parse(s: &str) -> Phase {
        match s {
            "running" => Phase::Running,
            "held" => Phase::Held,
            "review" => Phase::Review,
            "stopped" => Phase::Stopped,
            _ => Phase::Preview,
        }
    }
}

/// `Start` answers Preview and Review, and in Running the question about repeating to-dos; the other
/// two answer Held and Review. Elsewhere none does anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Start,
    DeleteThem,
    KeepAndRestore,
}

/// What the last look found that a pass would do, as titles.
#[derive(Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Shown {
    pub added_here: Vec<String>,
    pub added_there: Vec<String>,
    /// Gone from Nextcloud, so to be deleted in engram.
    pub removed_here: Vec<String>,
    /// Gone from engram, so to be deleted in Nextcloud.
    pub removed_there: Vec<String>,
    /// How many of the ticked lists Nextcloud no longer has.
    pub missing_lists: usize,
    /// Their to-do was not where it was, and nobody can say where it is. Nothing is done for them.
    pub unclear: Vec<String>,
    /// Edited or finished in Nextcloud, so to be changed in engram.
    pub changed_here: Vec<String>,
    /// The same the other way round.
    pub changed_there: Vec<String>,
    of: Of,
}

/// What the titles stand for: a person's answer is about these and no others.
#[derive(Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Of {
    lists: Vec<String>,
    target: String,
    missing: Vec<String>,
    added: Vec<String>,
    lost: Vec<String>,
    unplaced: Vec<String>,
    changed: Vec<String>,
}

impl Of {
    fn new(account: &Account, plan: &Plan) -> Of {
        Of {
            lists: account.lists.clone(),
            target: account.target.clone(),
            missing: plan.missing_lists.clone(),
            added: plan.additions(),
            lost: lost(plan).map(|p| p.link.uid.clone()).collect(),
            unplaced: in_doubt(plan).map(|u| u.uid.clone()).collect(),
            changed: plan.changes(),
        }
    }

    /// Whether a plan adds, loses and changes nothing that was not shown. To keep what is lost also
    /// speaks for what was in doubt; and while a sync that ran is held, changes are nothing new.
    fn covers(&self, now: &Of, phase: Phase, a: Answer) -> bool {
        let all = |now: &[String], seen: &[String]| {
            let seen: HashSet<&String> = seen.iter().collect();
            now.iter().all(|n| seen.contains(n))
        };
        let doubtful = [&self.lost[..], &self.unplaced[..]].concat();
        all(&now.missing, &self.missing)
            && all(&now.added, &self.added)
            && match a {
                Answer::KeepAndRestore => all(&now.lost, &doubtful),
                Answer::Start | Answer::DeleteThem => all(&now.lost, &self.lost),
            }
            && all(&now.unplaced, &doubtful)
            && (phase == Phase::Held || all(&now.changed, &self.changed))
    }
}

/// How the sync stands, for the page. Reading it contacts nobody.
pub struct State {
    pub phase: Phase,
    /// When a pass last went through.
    pub last_ok: Option<i64>,
    /// After a failure that is tried again by itself.
    pub next_try: Option<i64>,
    pub problem: Option<String>,
    /// In Preview, Held and Review; `None` there until Nextcloud has been read. In Running only
    /// where repeating to-dos wait for Start while the rest goes on: they are its `added_here`.
    pub shown: Option<Shown>,
    /// The titles of the to-dos that repeat in a way engram cannot follow, which are not synced.
    pub repeating: Vec<String>,
    /// Entries Nextcloud would not take, or failed on in the last pass.
    pub refused: usize,
    /// Entries engram could not read.
    pub unreadable: usize,
    /// Names what is shown; an answer hands it back. Empty where nothing is.
    pub digest: String,
    /// A list that is not ticked cannot be searched, and some of the missing to-dos may be there.
    pub held_back: bool,
    /// As in `shown`, and empty where nothing is. Where these are all there is to a hold, only
    /// `KeepAndRestore` ends it: there is nothing to delete.
    pub unclear: Vec<String>,
    pub changed_here: Vec<String>,
    pub changed_there: Vec<String>,
}

/// `Shown` as stored, with the phase it was found in: a restored base has changed its own since.
#[derive(serde::Serialize, serde::Deserialize)]
struct Stored {
    phase: Phase,
    shown: Shown,
}

/// The stored row as it counts for this account. What was agreed to for another one, or for fewer
/// lists, is no leave to write.
async fn stands(core: &Core, account: &Account) -> Result<(Run, Phase)> {
    let mut run = core.store.todo_run().await?;
    let key = account.key();
    if run.account.as_ref() != Some(&key) {
        run = Run {
            account: Some(key),
            ..Run::default()
        };
    }
    let mut phase = Phase::parse(&run.phase);
    let agreed: Vec<String> = run
        .lists
        .as_deref()
        .and_then(|l| serde_json::from_str(l).ok())
        .unwrap_or_default();
    let further = account.lists.iter().any(|l| !agreed.contains(l));
    if matches!(phase, Phase::Running | Phase::Held) && further {
        phase = Phase::Preview;
        run.shown = None;
        run.next_try = 0;
    }
    Ok((run, phase))
}

/// What waits for an answer, and the digest that names it.
fn shown_in(run: &Run, phase: Phase, account: &Account) -> Option<(Shown, String)> {
    let raw = run.shown.as_deref()?;
    let Stored { phase: of, shown } = serde_json::from_str(raw).ok()?;
    let is_now = of == phase
        && shown.of.lists == account.lists
        && shown.of.target == account.target
        && run.account.as_ref() == Some(&account.key());
    is_now.then(|| (shown, hex::encode(sha2::Sha256::digest(raw.as_bytes()))))
}

fn is_refused(run: &Run) -> bool {
    run.problem.as_deref() == Some(TodoError::Auth.to_string().as_str())
}

/// Growing with each failure in a row.
fn pause(failures: i64) -> i64 {
    let doubled = MINUTE << failures.clamp(1, 4);
    doubled.min(LONG)
}

/// Whether the ticker looks now. A refused password is not tried again until the account is
/// stored anew: Nextcloud locks out who keeps trying.
fn is_due(run: &Run, phase: Phase, now: i64) -> bool {
    // A time further off than any pause was set by a clock that ran ahead.
    let waits = now < run.next_try && run.next_try <= now + LONG;
    phase != Phase::Stopped && !is_refused(run) && !waits
}

/// The pairs an open reminder of which would be deleted, on either side.
fn lost(plan: &Plan) -> impl Iterator<Item = &Pair> {
    plan.steps.iter().filter_map(|s| match s {
        Step::Link(p) | Step::Pair(p)
            if matches!(p.verdict, Verdict::RemoveHere | Verdict::RemoveThere)
                && !p.loses_nothing() =>
        {
            Some(p)
        }
        _ => None,
    })
}

/// The pairs that may turn out to be lost, which a kept one cannot.
fn in_doubt(plan: &Plan) -> impl Iterator<Item = &Unplaced> {
    plan.unplaced.iter().filter(|u| !u.kept)
}

/// Whether nothing is to be deleted and nothing may turn out to be.
fn is_whole(plan: &Plan) -> bool {
    lost(plan).next().is_none() && in_doubt(plan).next().is_none()
}

/// Whether a person has to be asked first. What cannot be placed counts: found gone in one pass
/// after another, too much would go in small parts.
fn is_too_much(plan: &Plan) -> bool {
    let many = |n: usize| n > FREE_DELETIONS && 2 * n > plan.linked_open;
    let (there, here): (Vec<_>, Vec<_>) = in_doubt(plan).partition(|u| u.there);
    many(plan.removed_here().len() + here.len())
        || many(plan.removed_there().len() + there.len())
        || (!plan.missing_lists.is_empty() && !is_whole(plan))
}

/// The missing lists that no pair depends on any more.
fn emptied(plan: &Plan) -> Vec<String> {
    let used: HashSet<&String> = lost(plan)
        .map(|p| &p.link.list)
        .chain(in_doubt(plan).map(|u| &u.list))
        .collect();
    let missing = plan.missing_lists.iter();
    missing.filter(|l| !used.contains(l)).cloned().collect()
}

/// A look at both sides, and in `Running` a pass. Nothing is contacted for an account that is
/// paused, or is not the stored one any more. What goes wrong with Nextcloud is noted for the page;
/// an error is engram's own.
pub async fn once(core: &Core, account: &Account, public_url: Option<&str>) -> Result<()> {
    let _one = core.todo_lock.lock().await;
    look(core, account, public_url).await
}

/// The ticker's `once`, with the account as it is stored now. A user whose sync is busy is left
/// for the next minute, so that the others need not wait.
async fn if_due(core: &Core, public_url: Option<&str>) -> Result<()> {
    let Ok(_one) = core.todo_lock.try_lock() else {
        return Ok(());
    };
    let Some(account) = core.store.control.nextcloud(&core.store.subject).await? else {
        return Ok(());
    };
    let (run, phase) = stands(core, &account).await?;
    if !is_due(&run, phase, core.clock.now()) {
        return Ok(());
    }
    look(core, &account, public_url).await
}

async fn look(core: &Core, account: &Account, public_url: Option<&str>) -> Result<()> {
    let (run, phase) = stands(core, account).await?;
    if phase == Phase::Stopped || !is_current(core, account).await? {
        return Ok(());
    }
    let sync = Sync::new(core, account, public_url);
    let plan = match sync.plan().await {
        Ok(plan) => plan,
        Err(e) => return sync.failed(run, phase, &e).await,
    };
    match phase {
        Phase::Running => sync.go_on(run, plan).await,
        // They were put back.
        Phase::Held if is_whole(&plan) => sync.carry_out(run, plan).await.map(drop),
        _ => sync.wait(run, phase, &plan).await,
    }
}

/// What a pass would do now. In a phase that waits for a person, it is kept for `state` too.
pub async fn preview(
    core: &Core,
    account: &Account,
    public_url: Option<&str>,
) -> std::result::Result<Plan, TodoError> {
    let _one = core.todo_lock.lock().await;
    if !is_current(core, account).await? {
        return Err(TodoError::Account);
    }
    let (run, phase) = stands(core, account).await?;
    let waits = matches!(phase, Phase::Preview | Phase::Held | Phase::Review);
    let sync = Sync::new(core, account, public_url);
    match sync.plan().await {
        Ok(plan) => {
            if waits {
                sync.wait(run, phase, &plan).await?;
            }
            Ok(plan)
        }
        Err(e) => {
            if waits {
                sync.failed(run, phase, &e).await?;
            }
            Err(e)
        }
    }
}

/// A person's word, carried out at once, which can take as long as a whole first sync. `seen` is
/// `State::digest` as the page had it. The word holds for what was shown then: if that is not what
/// waits now, or more would be added or deleted, nothing is written and the list is shown again.
pub async fn answer(
    core: &Core,
    account: &Account,
    public_url: Option<&str>,
    a: Answer,
    seen: &str,
) -> Result<()> {
    let _one = core.todo_lock.lock().await;
    let (mut run, phase) = stands(core, account).await?;
    let fits = match a {
        Answer::Start => match phase {
            Phase::Preview | Phase::Review => true,
            Phase::Running => !run.series_ok && run.shown.is_some(),
            Phase::Held | Phase::Stopped => false,
        },
        Answer::DeleteThem | Answer::KeepAndRestore => {
            matches!(phase, Phase::Held | Phase::Review)
        }
    };
    if !fits || !is_current(core, account).await? {
        return Ok(());
    }
    let shown = shown_in(&run, phase, account);
    if shown.as_ref().is_some_and(|(_, digest)| digest != seen) {
        return Ok(());
    }
    let mut sync = Sync::new(core, account, public_url);
    let mut plan = match sync.plan().await {
        Ok(plan) => plan,
        Err(e) => return sync.failed(run, phase, &e).await,
    };
    if phase == Phase::Running {
        let seen = shown.map(|(shown, _)| shown.of.added).unwrap_or_default();
        run.series_ok = plan
            .new_series()
            .iter()
            .all(|(name, _)| seen.contains(name));
        return sync.go_on(run, plan).await;
    }
    let mut shown = match shown {
        Some((shown, _)) if shown.of.covers(&Of::new(account, &plan), phase, a) => shown.of,
        _ => return sync.wait(run, phase, &plan).await,
    };
    // The other two are given to what is lost, and say nothing of repeating to-dos.
    run.series_ok |= a == Answer::Start;
    match a {
        Answer::Start if is_too_much(&plan) => sync.wait(run, Phase::Held, &plan).await,
        Answer::Start => sync.carry_out(run, plan).await.map(drop),
        // What is in doubt is not theirs to delete, so there is nothing this word is about.
        Answer::DeleteThem if shown.lost.is_empty() && !is_whole(&plan) => {
            sync.wait(run, phase, &plan).await
        }
        Answer::DeleteThem => {
            let missing = std::mem::take(&mut plan.missing_lists);
            if !sync.carry_out(run, plan).await? || missing.is_empty() {
                return Ok(());
            }
            // Only now, and only where it is done: else the pairs left would be set aside.
            match sync.plan().await {
                Ok(plan) => sync.untick(&emptied(&plan)).await.map(drop),
                Err(e) => {
                    let (run, phase) = stands(core, account).await?;
                    sync.failed(run, phase, &e).await
                }
            }
        }
        Answer::KeepAndRestore => {
            // The phase stays until each is safe: a pass that ran meanwhile would delete the rest.
            let kept = match sync.keep(&plan, &shown).await {
                Ok(kept) => kept,
                Err(e) => return sync.failed(run, phase, &e).await,
            };
            // What is kept goes out again, or meets its to-do as it is now.
            for l in kept {
                shown.added.push(format!("there {}", l.moment_id));
                let sides = ["here", "there"].map(|side| format!("{side} {}", l.uid));
                shown.changed.extend(sides);
            }
            let mut now = sync.plan().await;
            if let Ok(plan) = &now
                && !plan.missing_lists.is_empty()
            {
                if !sync.untick(&emptied(plan)).await? {
                    return Ok(());
                }
                now = sync.plan().await;
            }
            match now {
                Ok(plan) => {
                    let now = Of::new(&sync.account, &plan);
                    // Not so what was lost only now.
                    if is_whole(&plan) && shown.covers(&now, phase, a) {
                        sync.carry_out(run, plan).await.map(drop)
                    } else {
                        sync.wait(run, phase, &plan).await
                    }
                }
                Err(e) => sync.failed(run, phase, &e).await,
            }
        }
    }
}

/// To be called after a person stored an account, whatever changed in it, or took back its removal
/// or a pause; `Tenants::wake_todo_sync` then has it looked at. A stopped sync goes on, and one
/// with another server, user or further list waits for Start by itself.
pub async fn account_stored(core: &Core) -> Result<()> {
    core.store.renew_todo_run().await
}

pub async fn state(core: &Core, account: &Account) -> Result<State> {
    let (run, phase) = stands(core, account).await?;
    let key = account.key();
    let links = core.store.todo_links(&key).await?;
    let seen = core.store.todo_seen(&key).await?;
    let (shown, digest) = shown_in(&run, phase, account).unzip();
    let (unclear, changed_here, changed_there) = shown
        .as_ref()
        .map(|s: &Shown| {
            (
                s.unclear.clone(),
                s.changed_here.clone(),
                s.changed_there.clone(),
            )
        })
        .unwrap_or_default();
    let retried = run.failures > 0 && phase != Phase::Stopped && !is_refused(&run);
    Ok(State {
        phase,
        last_ok: run.last_ok,
        next_try: retried.then_some(run.next_try),
        shown,
        problem: run.problem,
        unreadable: seen.iter().filter(|s| s.why == Why::Unreadable).count(),
        repeating: seen
            .into_iter()
            .filter(|s| s.why == Why::Repeats)
            .map(|s| s.title.unwrap_or_default())
            .collect(),
        refused: links.iter().filter(|l| l.refused.is_some()).count()
            + usize::try_from(run.skipped).unwrap_or(0),
        digest: digest.unwrap_or_default(),
        held_back: run.held_back,
        unclear,
        changed_here,
        changed_there,
    })
}

/// One look, with `todo_lock` held.
struct Sync<'a> {
    core: &'a Core,
    account: Account,
    public_url: Option<&'a str>,
}

impl<'a> Sync<'a> {
    fn new(core: &'a Core, account: &Account, public_url: Option<&'a str>) -> Self {
        Sync {
            core,
            account: account.clone(),
            public_url,
        }
    }

    fn settings(&self) -> Settings<'_> {
        Settings {
            account: &self.account,
            public_url: self.public_url,
        }
    }

    async fn plan(&self) -> std::result::Result<Plan, TodoError> {
        let client = Client::new(&self.account)?;
        plan(self.core, &client, &self.settings()).await
    }

    async fn apply(&self, plan: Plan) -> std::result::Result<Outcome, TodoError> {
        let client = Client::new(&self.account)?;
        apply(self.core, &client, &self.settings(), plan).await
    }

    /// What a person has to put right although the sync works.
    fn advice(&self, missing_lists: usize) -> Option<String> {
        let advice = if missing_lists > 0 {
            "A ticked list is no longer on the server. Choose the lists again."
        } else if !self.account.lists.contains(&self.account.target) {
            "The list for new reminders is not ticked, so none are sent to the server."
        } else {
            return None;
        };
        Some(advice.into())
    }

    async fn wait(&self, mut run: Run, phase: Phase, plan: &Plan) -> Result<()> {
        let owned = |titles: Vec<&str>| titles.into_iter().map(str::to_owned).collect();
        let shown = Shown {
            added_here: owned(plan.added_here()),
            added_there: owned(plan.added_there()),
            removed_here: owned(plan.removed_here()),
            removed_there: owned(plan.removed_there()),
            missing_lists: plan.missing_lists.len(),
            unclear: in_doubt(plan).map(|u| u.title.clone()).collect(),
            changed_here: owned(plan.changed_here()),
            changed_there: owned(plan.changed_there()),
            of: Of::new(&self.account, plan),
        };
        if phase == Phase::Held && Phase::parse(&run.phase) != Phase::Held {
            tracing::warn!(
                here = shown.removed_here.len(),
                there = shown.removed_there.len(),
                unclear = shown.unclear.len(),
                missing_lists = shown.missing_lists,
                "the to-do sync deletes nothing until its owner has answered"
            );
        }
        run.problem = self.advice(shown.missing_lists);
        run.held_back = plan.unplaced.iter().any(|u| u.unsearched);
        run.shown = serde_json::to_string(&Stored { phase, shown }).ok();
        run.failures = 0;
        run.next_try = self.core.clock.now() + LONG;
        self.save(run, phase).await
    }

    /// The next pass of a sync that runs.
    async fn go_on(&self, run: Run, plan: Plan) -> Result<()> {
        if is_too_much(&plan) {
            return self.wait(run, Phase::Held, &plan).await;
        }
        self.carry_out(run, plan).await.map(drop)
    }

    /// Before a person agreed to repeating to-dos, those that would come in are taken out of the
    /// plan and shown. With none there is nothing to ask, now or when somebody adds the first; but
    /// a question that lost its to-dos before it was answered is asked again with the next one.
    fn hold_series(&self, run: &mut Run, plan: &mut Plan) {
        if run.series_ok {
            return;
        }
        let mut new = plan.new_series();
        if new.is_empty() {
            run.series_ok = !plan.is_partial && !run.series_asked;
            return;
        }
        run.series_asked = true;
        plan.hold_new_series();
        // In whatever order they are listed, it is the same question.
        new.sort();
        let (added, added_here) = new.into_iter().unzip();
        let of = Of {
            lists: self.account.lists.clone(),
            target: self.account.target.clone(),
            added,
            ..Of::default()
        };
        let shown = Shown {
            added_here,
            of,
            ..Shown::default()
        };
        let phase = Phase::Running;
        run.shown = serde_json::to_string(&Stored { phase, shown }).ok();
    }

    /// From here on it runs, also where this pass does not come to its end. True where it does.
    async fn carry_out(&self, mut run: Run, mut plan: Plan) -> Result<bool> {
        let advice = self.advice(plan.missing_lists.len());
        run.held_back = plan.unplaced.iter().any(|u| u.unsearched);
        run.shown = None;
        let had_agreed = self.core.store.todo_run().await?.series_ok;
        self.hold_series(&mut run, &mut plan);
        // A person's word is kept also where the pass is stopped.
        if Phase::parse(&run.phase) != Phase::Running || run.series_ok != had_agreed {
            self.save(run.clone(), Phase::Running).await?;
        }
        match self.apply(plan).await {
            Ok(out) => run.skipped = i64::try_from(out.skipped).unwrap_or(0),
            Err(e) => {
                self.failed(run, Phase::Running, &e).await?;
                return Ok(false);
            }
        }
        run.last_ok = Some(self.core.clock.now());
        run.problem = advice;
        run.failures = 0;
        run.next_try = 0;
        self.save(run, Phase::Running).await?;
        Ok(true)
    }

    async fn failed(&self, mut run: Run, phase: Phase, e: &TodoError) -> Result<()> {
        if *e == TodoError::Account {
            return Ok(());
        }
        run.failures += 1;
        run.next_try = self.core.clock.now() + pause(run.failures);
        run.problem = Some(e.to_string());
        tracing::warn!(error = %e, failures = run.failures, "the to-do sync did not go through");
        let stops = phase == Phase::Running && *e == TodoError::Auth;
        self.save(run, if stops { Phase::Stopped } else { phase })
            .await
    }

    async fn save(&self, mut run: Run, phase: Phase) -> Result<()> {
        let store = &self.core.store;
        run.phase = phase.as_str().into();
        match phase {
            Phase::Preview => run.lists = None,
            // Only a person's Start leads to these two.
            Phase::Running | Phase::Held => {
                run.lists = serde_json::to_string(&self.account.lists).ok();
            }
            Phase::Review | Phase::Stopped => {}
        }
        store.save_todo_run(&run).await?;
        // Stored anew while Nextcloud was asked: this answer was to the old one.
        let now = store.control.nextcloud(&store.subject).await?;
        if now.is_some_and(|now| now != self.account) {
            store.renew_todo_run().await?;
        }
        self.core.live.send(LiveEvent::Todos);
        Ok(())
    }

    /// Brings back what was removed in engram, and has the passes write again what is gone from
    /// Nextcloud, once that is certain. Returns the links of all that was shown.
    async fn keep(&self, plan: &Plan, shown: &Of) -> std::result::Result<Vec<Link>, TodoError> {
        let store = &self.core.store;
        let account = self.account.key();
        let going = lost(plan).filter(|p| p.verdict == Verdict::RemoveThere);
        let removed: HashSet<&String> = going
            .map(|p| &p.link.uid)
            .chain(in_doubt(plan).filter(|u| u.there).map(|u| &u.uid))
            .collect();
        let mut kept = Vec::new();
        for uid in shown.lost.iter().chain(&shown.unplaced) {
            if !is_current(self.core, &self.account).await? {
                return Err(TodoError::Account);
            }
            let Some(link) = store.todo_link(&account, uid).await? else {
                continue;
            };
            if removed.contains(uid) {
                self.bring_back(link).await?;
            }
            // Only now: a note made anew has its link stored anew.
            store.keep_todo_link(&account, uid, true).await?;
            kept.extend(store.todo_link(&account, uid).await?);
        }
        store.rearm_remind().await?;
        Ok(kept)
    }

    /// A reminder that was removed in engram, as it was; where nothing is left of it, as a note
    /// made from its to-do.
    async fn bring_back(&self, mut link: Link) -> Result<()> {
        let store = &self.core.store;
        let moment = store.moment(&link.moment_id).await?;
        let note = moment
            .as_ref()
            .map_or(&link.artifact_id, |m| &m.artifact_id);
        let trashed = match store.get_artifact(note).await {
            Ok(a) => a.status == ArtifactStatus::Trashed,
            Err(Error::NotFound) => false,
            Err(e) => return Err(e),
        };
        if trashed && (moment.is_some() || link.removed_moment().is_some()) {
            self.core.restore_artifact(note).await?;
        }
        if moment.is_none() {
            store.restore_removed(&link.moment_id).await?;
        }
        if store.moment(&link.moment_id).await?.is_none() {
            let tz = default_zone_name(&self.core.time.default_tz);
            link.dropped = None;
            let side = link.base.clone();
            self.core.note_from_todo(&side, &tz, link).await?;
        }
        Ok(())
    }

    /// A list that is gone is no longer the account's: else it would be missed on every pass. Where
    /// it was the one for new reminders, the page asks for another. False where a person changed
    /// the account meanwhile, which stands.
    async fn untick(&mut self, lists: &[String]) -> Result<bool> {
        if lists.is_empty() {
            return Ok(true);
        }
        let mut new = self.account.clone();
        new.lists.retain(|l| !lists.contains(l));
        let store = &self.core.store;
        let control = &store.control;
        let done = control
            .replace_nextcloud(&store.subject, &self.account, &new)
            .await?;
        if done {
            self.account = new;
        }
        Ok(done)
    }
}
