//! The self-audit: a quiet base reads its own rewrites against their sources again and takes back
//! the ones that no longer pass. The after-write check is one read under one judge; this is the
//! second read, owed again to every standing rewrite when the judge or a check question changes.

use crate::core::Core;
use crate::core::judging::catalogue::{adds_nothing, complete};
use crate::core::judging::check::{Checked, FLAG_UNCHECKED, Which, check};
use crate::core::judging::state::Note;
use crate::error::{Error, Result};
use crate::jobs::retract::asked_by_a_person;
use crate::store::Cursor;
use crate::store::actions::{Action, Kind, UndoneBy};
use crate::store::artifacts::{Chunk, Provenance};
use crate::store::pairs::DecidedBy;

/// On the journal row of an act the audit took back.
pub const REASON: &str = "audit: the rewrite no longer passes its check";
/// `sweep_runs.stage` of a pass; its detail is `Audited`.
pub const STAGE: &str = "audit";
/// On a rewrite that failed and has no journal row to take it back by: a rescue, a write-up, a
/// capture's own artifact. It stays, marked.
pub const FLAG_UNFAITHFUL: &str = "unfaithful";
const UNFAITHFUL_DETAIL: &str = "audit: it does not pass its check against its sources";
/// Wraps: what the judge would not read stays due behind the cursor.
const AFTER: &str = "audit.after";
/// Calls one act costs: see `twice`.
const READS: usize = 2;

/// Flat counts, so `jobs::did_work` reads them.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Audited {
    /// Rewrites a verdict was reached on: `passed + undone + kept`.
    pub audited: usize,
    pub passed: usize,
    /// Taken back through the journal, each by `UndoneBy::Evidence` with `REASON`.
    pub undone: usize,
    /// Left standing though not passed: a person asked for it or edited it since, its sources are
    /// gone, or it failed with nothing journaled to undo and is flagged `unfaithful`.
    pub kept: usize,
    /// The judge would not answer; due again on a later pass.
    pub unjudged: usize,
}

/// The judge and both check questions: a change in any makes every standing rewrite due again.
pub fn era(core: &Core) -> String {
    format!(
        "{}/c{}a{}",
        core.decider.model(),
        complete().version,
        adds_nothing().version
    )
}

enum Undo {
    Merge,
    Condense(Action),
    Promote(String, i64),
    /// Nothing journaled stands behind it.
    Flag,
}

/// One act behind a note: what its text is read against, and how the act is taken back.
struct Act {
    originals: Vec<(Option<String>, String)>,
    which: Which,
    undo: Undo,
}

enum Verdict {
    Passed,
    Undone,
    Kept,
    Unjudged,
}

/// Up to `evolve.audit_per_run` due rewrites, oldest first, inside the tick's judging budget.
/// Stops for a search and while frozen: it acts on the judge's word, which a freeze holds.
pub async fn run(core: &Core) -> Result<Audited> {
    let mut out = Audited::default();
    let started = crate::store::now();
    let idle = started - core.evolve.idle_secs.max(0);
    if core.evolve.audit_per_run == 0
        || !core.decides()
        || core.used_since(idle)
        || core.store.activity_since(idle).await?
        || core.frozen().await?
    {
        return Ok(out);
    }
    let era = era(core);
    let limit = i64::try_from(core.evolve.audit_per_run).unwrap_or(i64::MAX);
    let mut cursor = core
        .store
        .meta_get(AFTER)
        .await?
        .map(|s| Cursor::parse(&s))
        .unwrap_or_default();
    let mut due = core.store.audit_due(&era, &cursor, limit).await?;
    // The end of a lap: what stayed due behind the cursor is read again.
    if due.is_empty() && cursor != Cursor::default() {
        cursor = Cursor::default();
        due = core.store.audit_due(&era, &cursor, limit).await?;
    }
    for c in due {
        if core.store.activity_since(started).await? {
            break;
        }
        // Read again: a promotion taken back earlier in this pass retired its siblings.
        let c = match core.store.get_artifact(&c.id).await {
            Ok(c) if c.in_results() => c,
            Ok(_) | Err(Error::NotFound) => continue,
            Err(e) => return Err(e),
        };
        let verdict = match one(core, &c, &era).await {
            Ok(Some(v)) => v,
            // The tick's judging is spent: this one and the rest wait.
            Ok(None) => break,
            // An outage is the endpoint's and ends the pass; the note stays due.
            Err(e) => {
                tracing::warn!(artifact_id = %c.id, error = %e, "the audit could not read a rewrite; the pass ends");
                break;
            }
        };
        cursor = Cursor {
            at: c.created_at,
            id: c.id.clone(),
        };
        match verdict {
            Verdict::Passed => out.passed += 1,
            Verdict::Undone => out.undone += 1,
            Verdict::Kept => out.kept += 1,
            Verdict::Unjudged => out.unjudged += 1,
        }
    }
    out.audited = out.passed + out.undone + out.kept;
    core.store.meta_set(AFTER, &cursor.encode()).await?;
    Ok(out)
}

/// `run`, with its counts in `sweep_runs` under `STAGE` when it read anything.
pub async fn run_accounted(core: &Core) -> Result<Audited> {
    let started = crate::store::now();
    let out = run(core).await?;
    if out != Audited::default() {
        let detail = serde_json::to_string(&out).unwrap_or_else(|_| "{}".into());
        core.store
            .record_sweep_run(STAGE, started, "ok", &detail)
            .await?;
    }
    Ok(out)
}

/// `None` when the tick has no room left for this note's reads.
async fn one(core: &Core, c: &Chunk, era: &str) -> Result<Option<Verdict>> {
    let acts = acts(core, c).await?;
    // Not the base's to judge: recorded, so it is not due again in this era.
    if acts.is_empty() {
        core.store.set_audited(&c.id, era).await?;
        return Ok(Some(Verdict::Kept));
    }
    if core.judging_budget().await? < READS * acts.len() {
        return Ok(None);
    }
    let rewrite = Note {
        title: c.title.as_deref(),
        day: None,
        text: &c.text,
    };
    for act in acts {
        match twice(core, &c.id, &act.originals, &rewrite, act.which).await? {
            Checked::Passed => {}
            Checked::TooLong | Checked::Unjudged { .. } => return Ok(Some(Verdict::Unjudged)),
            Checked::Refused { question, yes } => {
                tracing::info!(artifact_id = %c.id, question, yes, "the audit refused a rewrite");
                return take_back(core, c, act.undo, era).await.map(Some);
            }
        }
    }
    core.store.set_audited(&c.id, era).await?;
    reflag(core, c, None).await?;
    Ok(Some(Verdict::Passed))
}

/// The audit's second read: a noul has no swapped read, so the rewrite is read twice, the second
/// time with its originals reversed (a single one plainly again), and the lower `yes` of each
/// question decides. Both reads are logged on the note and spend the tick as armed judging does.
async fn twice(
    core: &Core,
    id: &str,
    originals: &[(Option<String>, String)],
    rewrite: &Note<'_>,
    which: Which,
) -> Result<Checked> {
    let mut notes: Vec<Note> = originals
        .iter()
        .map(|(title, text)| Note {
            title: title.as_deref(),
            day: None,
            text,
        })
        .collect();
    for read in 0..READS {
        if read > 0 {
            notes.reverse();
        }
        let got = check(core, id, &notes, rewrite, which).await?;
        // A check is not counted by the meter, being paced by a writer everywhere else.
        if got != Checked::TooLong {
            core.calls.record(crate::store::now());
        }
        if got != Checked::Passed {
            return Ok(got);
        }
    }
    Ok(Checked::Passed)
}

/// The acts standing behind a note, newest first: a condensation, then what wrote the text it
/// condensed. Empty where none is the base's to judge.
async fn acts(core: &Core, c: &Chunk) -> Result<Vec<Act>> {
    let mut out = Vec::new();
    // Marked "keep as written": a person vouches for this text, and no undo rewords or retires it.
    if c.protected {
        return Ok(out);
    }
    if let Some(a) = core.store.open_action_on(&c.id, Kind::Condense).await? {
        // Edited since: the text is a person's now, whatever wrote it first.
        if !core.condensation_stands(&a).await? {
            return Ok(out);
        }
        let n = serde_json::from_str::<serde_json::Value>(&a.evidence_json)
            .ok()
            .and_then(|v| v.get("version").and_then(|n| n.as_i64()));
        let versions = core.store.versions_of(&c.id).await?;
        if let Some(v) = versions.into_iter().find(|v| Some(v.n) == n) {
            out.push(Act {
                originals: vec![(v.title, v.text)],
                which: Which::Both,
                undo: Undo::Condense(a),
            });
        }
    }
    match c.provenance {
        // As `merge_unit::faithless` read it: against the notes folded in.
        Provenance::Merged => {
            let rows = core.store.open_merge_rows(&c.id).await?;
            // A person's merge is theirs to take back; a condensation of it is still the base's.
            if rows.iter().any(asked_by_a_person) {
                return Ok(out);
            }
            let mut originals = Vec::new();
            for r in &rows {
                match core.store.get_artifact(&r.subject_id).await {
                    Ok(m) if !m.text.trim().is_empty() => {
                        let title = m.provenance.names_its_own_text().then_some(m.title);
                        originals.push((title.flatten(), m.text));
                    }
                    // Buried or deleted since: there is no longer anything to read it against.
                    Ok(_) | Err(Error::NotFound) => return Ok(out),
                    Err(e) => return Err(e),
                }
            }
            if !originals.is_empty() {
                out.push(Act {
                    originals,
                    which: Which::Both,
                    undo: Undo::Merge,
                });
            }
        }
        // A rescue as `rescue_unit` read it, complete against its roots; a write-up as `pursuit`
        // did, adding nothing to them.
        Provenance::Synthesized => {
            let roots = core
                .store
                .roots_of(std::slice::from_ref(&c.id))
                .await?
                .remove(&c.id)
                .unwrap_or_default();
            let originals: Vec<_> = core
                .store
                .artifacts_by_ids(&roots)
                .await?
                .into_iter()
                .filter(|r| !r.text.trim().is_empty())
                .map(|r| (r.title, r.text))
                .collect();
            if !originals.is_empty() {
                let rescue = c.cues.iter().any(|q| q.starts_with("reap rescue"));
                out.push(Act {
                    originals,
                    which: if rescue {
                        Which::Both
                    } else {
                        Which::AddsNothingOnly
                    },
                    undo: Undo::Flag,
                });
            }
        }
        // The window writer's, as `window::faithful` read it: adding nothing to its window.
        Provenance::Captured => {
            let (Some(corpus_id), Some(idx)) = (c.corpus_id.as_deref(), c.segment_idx) else {
                return Ok(out);
            };
            let window = core
                .store
                .segments_for_corpus(corpus_id)
                .await?
                .into_iter()
                .find(|s| s.idx == idx);
            if let Some(w) = window {
                let key = crate::jobs::promote::window_key(corpus_id, idx);
                let undo = match core.store.open_action_on(&key, Kind::Promote).await? {
                    Some(a) if !asked_by_a_person(&a) => Undo::Promote(corpus_id.to_string(), idx),
                    _ => Undo::Flag,
                };
                out.push(Act {
                    originals: vec![(None, w.text)],
                    which: Which::AddsNothingOnly,
                    undo,
                });
            }
        }
        Provenance::Passage | Provenance::Note => {}
    }
    Ok(out)
}

/// Through the kind's own undo. An undone note is not stamped: it is out of results, or back to
/// an earlier text whose own act is read on a later pass.
async fn take_back(core: &Core, c: &Chunk, undo: Undo, era: &str) -> Result<Verdict> {
    match undo {
        Undo::Merge => {
            if crate::jobs::merge::undo(core, &c.id, DecidedBy::Evidence)
                .await?
                .happened()
            {
                core.store
                    .undo_actions_under(&c.id, UndoneBy::Evidence, REASON)
                    .await?;
                return Ok(Verdict::Undone);
            }
        }
        // An edit that landed during the reads wins, as it does over `retract`.
        Undo::Condense(a) => {
            if core.condensation_stands(&a).await? {
                core.uncondense_because(&a.id, UndoneBy::Evidence, REASON)
                    .await?;
                return Ok(Verdict::Undone);
            }
        }
        Undo::Promote(corpus_id, idx) => {
            core.undo_promotion(&corpus_id, idx).await?;
            core.store
                .undo_action_on(
                    &crate::jobs::promote::window_key(&corpus_id, idx),
                    Kind::Promote,
                    UndoneBy::Evidence,
                    REASON,
                )
                .await?;
            return Ok(Verdict::Undone);
        }
        Undo::Flag => reflag(core, c, Some(FLAG_UNFAITHFUL)).await?,
    }
    core.store.set_audited(&c.id, era).await?;
    Ok(Verdict::Kept)
}

/// Sheds the audit's own flags, `unchecked` and `unfaithful`, with their part of the detail, and
/// sets `add`; what the literal checks flagged stands.
async fn reflag(core: &Core, c: &Chunk, add: Option<&str>) -> Result<()> {
    let ours = |f: &str| f == FLAG_UNCHECKED || f == FLAG_UNFAITHFUL;
    if add.is_none() && !c.flags.iter().any(|f| ours(f)) {
        return Ok(());
    }
    let mut flags: Vec<String> = c.flags.iter().filter(|f| !ours(f)).cloned().collect();
    let mut detail: Vec<&str> = c
        .flag_detail
        .as_deref()
        .map(|d| {
            d.split("; ")
                .filter(|p| !p.starts_with("not checked: ") && *p != UNFAITHFUL_DETAIL)
                .collect()
        })
        .unwrap_or_default();
    if let Some(flag) = add {
        flags.push(flag.to_string());
        detail.push(UNFAITHFUL_DETAIL);
    }
    let detail = (!detail.is_empty()).then(|| detail.join("; "));
    core.store
        .set_artifact_flags(&c.id, &flags, detail.as_deref())
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::judging::check::test_support::{answering, judge};
    use crate::core::test_support::test_core;
    use crate::infer::decide::{Answers, Decider, Question};
    use crate::infer::fake::{RuleDecider, ScriptedCompleter};
    use crate::jobs::consolidate::tests::seed_titled;
    use crate::jobs::dedupe::tests::{deciding, queue_pair};
    use crate::store::artifacts::NewSynthesized;
    use std::sync::Arc;

    const POOL: &str = r#"{"merged":{"title":"Pool","text":"the pool holds sixteen connections","category":"reference","caveats":[]}}"#;

    /// A merge of two notes, embedded so its members are hidden. Returns (members, merge).
    async fn merged(core: &mut Core, by: DecidedBy) -> (Vec<String>, String) {
        core.pair_synthesizer = Some(Arc::new(ScriptedCompleter::new(vec![POOL.into()])));
        deciding(core, "duplicate", 0.95);
        let ids = seed_titled(
            core,
            &[
                ("Pool sizing", "sixteen connections", [1.0, 0.0]),
                ("Connections", "sixteen connections", [0.93, 0.37]),
            ],
        )
        .await;
        let pair = queue_pair(core, &ids[0], &ids[1]).await;
        match by {
            DecidedBy::Operator => {
                core.store
                    .ask_pair_synthesis_by(pair, DecidedBy::Operator)
                    .await
                    .unwrap();
            }
            _ => crate::jobs::dedupe::run(core, &pair.to_string())
                .await
                .unwrap(),
        }
        crate::jobs::merge_unit::run(core, &pair.to_string())
            .await
            .unwrap();
        let merge = core
            .store
            .get_pair(pair)
            .await
            .unwrap()
            .merged_into
            .expect("the merge was written");
        crate::jobs::embed::run(core, &merge).await.unwrap();
        for id in &ids {
            assert!(!live(core, id).await, "a member is hidden behind the merge");
        }
        (ids, merge)
    }

    async fn live(core: &Core, id: &str) -> bool {
        core.store.get_artifact(id).await.unwrap().in_results()
    }

    /// A write-up over two notes, stored though nothing checked it.
    async fn unchecked(core: &Core, text: &str) -> String {
        let ids = seed_titled(
            core,
            &[
                ("Port", "the port is 8443", [1.0, 0.0]),
                ("Host", "the host is db1", [0.0, 1.0]),
            ],
        )
        .await;
        let made = core
            .store
            .insert_synthesized_artifact(
                &NewSynthesized {
                    text: text.into(),
                    title: Some("Where it listens".into()),
                    category: None,
                    tags: vec![],
                    caveats: vec![],
                    cues: vec!["where does it listen".into()],
                },
                &ids,
            )
            .await
            .unwrap();
        core.store
            .set_artifact_flags(
                &made.id,
                &["literals".into(), FLAG_UNCHECKED.into()],
                Some("missing literal: 8443; not checked: the endpoint said no"),
            )
            .await
            .unwrap();
        made.id
    }

    fn checks(core: &mut Core, c: f64, a: f64) -> Arc<RuleDecider> {
        let d = Arc::new(judge(c, a));
        core.decider = d.clone();
        d
    }

    #[tokio::test]
    async fn a_merge_whose_check_now_fails_is_undone_and_its_members_are_back() {
        let mut core = test_core().await;
        let (ids, merge) = merged(&mut core, DecidedBy::Model).await;
        checks(&mut core, 0.03, 0.9);

        let out = run_accounted(&core).await.unwrap();
        assert_eq!((out.audited, out.undone, out.passed), (1, 1, 0));
        for id in &ids {
            assert!(live(&core, id).await, "a member is back in results");
        }
        assert!(!live(&core, &merge).await, "the merge is retired");
        let rows = core.store.recent_actions(10).await.unwrap();
        let undone: Vec<_> = rows.iter().filter(|r| r.kind == Kind::Merge).collect();
        assert_eq!(undone.len(), 2);
        for r in undone {
            assert!(r.undone_at.is_some(), "the journal row is closed");
            assert_eq!(r.undone_by, Some(UndoneBy::Evidence));
            assert_eq!(r.undone_reason.as_deref(), Some(REASON));
        }
        // The refusal is a `write` decision on the merge, in the log.
        let refused = core
            .store
            .last_logged(
                "complete",
                &merge,
                None,
                &crate::core::judging::band::era(core.decider.model(), complete().version),
            )
            .await
            .unwrap()
            .expect("the read was logged");
        assert_eq!(refused.subject_kind, "write");
        assert_eq!(
            refused.outcome,
            Some(crate::store::decision_log::Outcome::Refused)
        );
        // And the pass is in the sweep history under its own name.
        let run = core.store.last_sweep_run(STAGE).await.unwrap().unwrap();
        let detail: serde_json::Value = serde_json::from_str(&run.detail).unwrap();
        assert_eq!(
            detail,
            serde_json::json!({"audited": 1, "passed": 0, "undone": 1, "kept": 0, "unjudged": 0})
        );
    }

    #[tokio::test]
    async fn a_passing_merge_is_recorded_and_not_read_again_in_the_same_era() {
        let mut core = test_core().await;
        let (ids, merge) = merged(&mut core, DecidedBy::Model).await;
        let d = checks(&mut core, 0.9, 0.9);

        let out = run(&core).await.unwrap();
        assert_eq!((out.audited, out.passed, out.undone), (1, 1, 0));
        assert_eq!(d.calls(), 2, "read twice");
        assert!(live(&core, &merge).await);
        assert!(!live(&core, &ids[0]).await);

        assert_eq!(run(&core).await.unwrap(), Audited::default());
        assert_eq!(d.calls(), 2, "not read again");
    }

    /// The same answers under another judge's name.
    struct Renamed(RuleDecider);

    #[async_trait::async_trait]
    impl Decider for Renamed {
        async fn decide(&self, state: &str, questions: &[Question]) -> Result<Answers> {
            self.0.decide(state, questions).await
        }
        fn context_tokens(&self) -> usize {
            self.0.context_tokens()
        }
        fn model(&self) -> &str {
            "another-judge"
        }
    }

    #[tokio::test]
    async fn a_new_judge_makes_a_passed_rewrite_due_again() {
        let mut core = test_core().await;
        let (ids, merge) = merged(&mut core, DecidedBy::Model).await;
        checks(&mut core, 0.9, 0.9);
        assert_eq!(run(&core).await.unwrap().passed, 1);
        assert_eq!(run(&core).await.unwrap().audited, 0);

        // The new judge reads the same merge and finds it added something.
        core.decider = Arc::new(Renamed(judge(0.9, 0.03)));
        let out = run(&core).await.unwrap();
        assert_eq!((out.audited, out.undone), (1, 1));
        assert!(!live(&core, &merge).await);
        assert!(live(&core, &ids[0]).await && live(&core, &ids[1]).await);
    }

    #[tokio::test]
    async fn the_second_read_reverses_the_originals_and_its_refusal_counts() {
        let mut core = test_core().await;
        let (ids, merge) = merged(&mut core, DecidedBy::Model).await;
        // Passes the first read, refuses the second.
        let n = std::sync::atomic::AtomicUsize::new(0);
        let d = Arc::new(RuleDecider::new(move |_, qs| {
            let first = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
            Ok(answering(qs, if first { 0.9 } else { 0.03 }, 0.9).expect("a check"))
        }));
        core.decider = d.clone();

        let out = run(&core).await.unwrap();
        assert_eq!((out.undone, out.passed), (1, 0), "the lower answer decides");
        assert!(!live(&core, &merge).await && live(&core, &ids[0]).await);
        let reads = d.requests();
        assert_eq!(reads.len(), 2);
        let (first, second) = (&reads[0].0, &reads[1].0);
        let at = |s: &str, title: &str| s.find(title).expect("the original is shown");
        assert!(at(first, "Pool sizing") < at(first, "Connections"));
        assert!(at(second, "Connections") < at(second, "Pool sizing"));
    }

    #[tokio::test]
    async fn a_merge_a_person_asked_for_is_not_read_and_not_undone() {
        let mut core = test_core().await;
        let (ids, merge) = merged(&mut core, DecidedBy::Operator).await;
        let d = checks(&mut core, 0.03, 0.03);

        let out = run(&core).await.unwrap();
        assert_eq!((out.audited, out.kept, out.undone), (1, 1, 0));
        assert_eq!(d.calls(), 0, "a person's merge is not the base's to judge");
        assert!(live(&core, &merge).await);
        assert!(!live(&core, &ids[0]).await);
        assert_eq!(run(&core).await.unwrap(), Audited::default(), "recorded");
    }

    #[tokio::test]
    async fn a_merge_marked_keep_as_written_is_not_read_and_not_undone() {
        let mut core = test_core().await;
        let (_, merge) = merged(&mut core, DecidedBy::Model).await;
        core.store.set_protected(&merge, true).await.unwrap();
        let d = checks(&mut core, 0.03, 0.03);

        let out = run(&core).await.unwrap();
        assert_eq!((out.kept, out.undone), (1, 0));
        assert_eq!(d.calls(), 0);
        assert!(live(&core, &merge).await);
    }

    #[tokio::test]
    async fn an_unchecked_note_that_passes_loses_the_flag_and_keeps_the_others() {
        let mut core = test_core().await;
        let id = unchecked(&core, "it listens on db1").await;
        checks(&mut core, 0.9, 0.9);

        let out = run(&core).await.unwrap();
        assert_eq!((out.audited, out.passed), (1, 1));
        let c = core.store.get_artifact(&id).await.unwrap();
        assert_eq!(c.flags, ["literals".to_string()]);
        assert_eq!(c.flag_detail.as_deref(), Some("missing literal: 8443"));
        assert_eq!(run(&core).await.unwrap(), Audited::default());
    }

    #[tokio::test]
    async fn a_failing_rewrite_with_no_journal_row_stays_and_is_flagged() {
        let mut core = test_core().await;
        let id = unchecked(&core, "it listens on db1, port 9000").await;
        let d = checks(&mut core, 0.9, 0.03);

        let out = run(&core).await.unwrap();
        assert_eq!((out.audited, out.kept, out.undone), (1, 1, 0));
        assert_eq!(d.calls(), 1, "a refusal needs no second read");
        let c = core.store.get_artifact(&id).await.unwrap();
        assert!(
            c.in_results(),
            "nothing journaled can take it back: it stays"
        );
        assert_eq!(
            c.flags,
            ["literals".to_string(), FLAG_UNFAITHFUL.to_string()]
        );
        assert_eq!(run(&core).await.unwrap(), Audited::default());
    }

    #[tokio::test]
    async fn a_rewrite_the_judge_will_not_read_stays_due_and_is_not_undone() {
        let mut core = test_core().await;
        let (_, merge) = merged(&mut core, DecidedBy::Model).await;
        core.decider = Arc::new(crate::infer::fake::ScriptedDecider::rejecting("no"));

        let out = run(&core).await.unwrap();
        assert_eq!((out.audited, out.unjudged, out.undone), (0, 1, 0));
        assert!(live(&core, &merge).await);
        // Due still: the next judge reads it.
        checks(&mut core, 0.9, 0.9);
        assert_eq!(run(&core).await.unwrap().passed, 1);
    }

    #[tokio::test]
    async fn a_pass_reads_no_more_than_its_bound_and_the_rest_next_time() {
        let mut core = test_core().await;
        for text in ["one on db1", "two on db1", "three on db1"] {
            unchecked(&core, text).await;
        }
        core.evolve.audit_per_run = 2;
        let d = checks(&mut core, 0.9, 0.9);

        assert_eq!(run(&core).await.unwrap().audited, 2);
        assert_eq!(d.calls(), 4);
        assert_eq!(run(&core).await.unwrap().audited, 1);
        assert_eq!(run(&core).await.unwrap().audited, 0);

        // And never past the tick's judging: two reads a note, each counted.
        let mut core = test_core().await;
        for text in ["one on db1", "two on db1", "three on db1"] {
            unchecked(&core, text).await;
        }
        core.decide_cfg.max_per_tick = 3;
        checks(&mut core, 0.9, 0.9);
        assert_eq!(run(&core).await.unwrap().audited, 1);
        assert_eq!(core.judging_budget().await.unwrap(), 1);
    }

    #[tokio::test]
    async fn a_frozen_base_audits_nothing() {
        let mut core = test_core().await;
        let (_, merge) = merged(&mut core, DecidedBy::Model).await;
        let d = checks(&mut core, 0.03, 0.03);
        core.set_frozen(true).await.unwrap();

        assert_eq!(run(&core).await.unwrap(), Audited::default());
        assert_eq!(d.calls(), 0);
        assert!(live(&core, &merge).await);

        core.set_frozen(false).await.unwrap();
        assert_eq!(run(&core).await.unwrap().undone, 1);
    }

    #[tokio::test]
    async fn the_retention_sweep_runs_the_audit_and_counts_it() {
        let mut core = test_core().await;
        let (ids, _) = merged(&mut core, DecidedBy::Model).await;
        checks(&mut core, 0.03, 0.9);

        let report = crate::jobs::retention::run(&core).await.unwrap();
        assert_eq!(report.audited, 1);
        assert!(live(&core, &ids[0]).await && live(&core, &ids[1]).await);
        assert!(core.store.last_sweep_run(STAGE).await.unwrap().is_some());
    }

    /// A model-written note the base condensed. Returns its id.
    async fn condensed(core: &Core) -> String {
        let id = unchecked(
            core,
            "It listens on db1, as the two notes about it say at length.",
        )
        .await;
        core.store.clear_artifact_flags(&id).await.unwrap();
        core.store
            .condense_artifact(
                &id,
                None,
                "Listens on db1.",
                Some("Where it listens"),
                &[],
                serde_json::json!({}),
            )
            .await
            .unwrap()
            .expect("condensed");
        id
    }

    #[tokio::test]
    async fn a_condensation_that_fails_is_taken_back_to_the_earlier_version() {
        let mut core = test_core().await;
        let id = condensed(&core).await;
        let d = checks(&mut core, 0.03, 0.9);

        let out = run(&core).await.unwrap();
        assert_eq!((out.audited, out.undone), (1, 1));
        assert!(
            d.requests()[0]
                .0
                .contains("as the two notes about it say at length")
        );
        let c = core.store.get_artifact(&id).await.unwrap();
        assert!(c.text.starts_with("It listens on db1, as the two notes"));
        let row = core
            .store
            .recent_actions(10)
            .await
            .unwrap()
            .into_iter()
            .find(|r| r.kind == Kind::Condense)
            .unwrap();
        assert_eq!(row.undone_by, Some(UndoneBy::Evidence));
        assert_eq!(row.undone_reason.as_deref(), Some(REASON));
    }

    #[tokio::test]
    async fn a_condensation_a_person_edited_since_is_left_and_recorded() {
        let mut core = test_core().await;
        let id = condensed(&core).await;
        core.store
            .update_artifact_text(&id, "Listens on db1 and db2.")
            .await
            .unwrap();
        let d = checks(&mut core, 0.03, 0.03);

        let out = run(&core).await.unwrap();
        assert_eq!((out.audited, out.kept, out.undone), (1, 1, 0));
        assert_eq!(d.calls(), 0);
        let c = core.store.get_artifact(&id).await.unwrap();
        assert_eq!(c.text, "Listens on db1 and db2.");
        assert_eq!(run(&core).await.unwrap(), Audited::default());
    }
}
