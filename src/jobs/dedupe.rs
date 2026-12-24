//! The pair decision: `pair_relation` through the judgement layer; `PairApplier` carries out the
//! pick, and a duplicate asks `Stage::Merge` to write. A merged member shows its roots as context,
//! dropped oldest-first; a value conflict is kept as a disagreement, never merged.

use crate::core::Core;
use crate::core::judging::band::{Band, era};
use crate::core::judging::{self, Applier, Subjects, catalogue, state};
use crate::error::{Error, Result};
use crate::store::actions::{Job, Kind, NewAction};
use crate::store::artifacts::{Chunk, Provenance};
use crate::store::decision_log::Logged;
use crate::store::jobs::Stage;
use crate::store::pairs::{ArtifactPair, DecidedBy, PairState};
use async_trait::async_trait;

pub(crate) fn action(
    kind: Kind,
    pair: &ArtifactPair,
    subject: &str,
    survivor: Option<&str>,
    detail: Option<&str>,
) -> NewAction {
    NewAction {
        job: Job::Dedupe,
        kind,
        subject_id: subject.to_string(),
        survivor_id: survivor.map(str::to_string),
        detail: detail.map(str::to_string),
        evidence: serde_json::json!({ "pair_id": pair.id, "a": pair.a_id, "b": pair.b_id }),
        pair_score: Some(pair.score),
    }
}

/// A row a decision wrote names it; a person's is marked theirs, as `Store::band_record` reads.
pub(crate) fn decided(mut row: NewAction, by: DecidedBy, decision_id: Option<&str>) -> NewAction {
    if let Some(evidence) = row.evidence.as_object_mut() {
        if let Some(d) = decision_id {
            evidence.insert("decision".into(), serde_json::json!(d));
        }
        if by == DecidedBy::Operator {
            evidence.insert("asked_by".into(), serde_json::json!("operator"));
        }
    }
    row
}

/// Whether this job already did this to any of these artifacts and had it taken back.
async fn taken_back_before(core: &Core, kind: Kind, subjects: &[&str]) -> Result<bool> {
    for id in subjects {
        if core.store.action_was_undone(id, kind).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

const TAKEN_BACK: &str =
    "This was done to one of these before and taken back, so both stay as they are.";

/// Older bases' wording for the same refusal; the drain reads it.
#[cfg(test)]
pub(crate) const TAKEN_BACK_OLD: &str =
    "This was done to one of these before and taken back. Resolve by hand.";

/// The reason on a pair left because the base's pick would have hidden a note a person marked.
pub(crate) const PROTECTED: &str = "protected";

/// The reason on a pair left because a to-do's note would have been kept for another, merged, or
/// hidden with something only it says.
pub(crate) const TODO: &str = "one of these is a to-do's note; both stay as they are";

/// Whether hiding `hidden` behind `kept` loses no command and no number. Prose is the judge's.
pub(crate) fn covers(kept: &Chunk, hidden: &Chunk) -> bool {
    let says = |c: &Chunk| {
        let mut s = c.title.clone().unwrap_or_default();
        for part in std::iter::once(&c.text).chain(&c.caveats) {
            s.push('\n');
            s.push_str(part);
        }
        s
    };
    crate::infer::verify::holds_whole(&says(kept), &says(hidden))
}

/// What finished reminders say about which of two notes gives way, before any judging.
pub(crate) enum Side {
    /// Nothing: the judged side goes.
    AsJudged,
    /// A to-do's note stays out until the to-do is finished: Nextcloud can put other text on it at
    /// any time. The pair is kept unasked until then. So are two to-dos: neither may be the keeper.
    Waits,
    /// `hidden` is finished and `kept` is not, or `hidden` is a finished to-do (`todo`), which is
    /// never kept for another.
    GivesWay {
        hidden: String,
        kept: String,
        todo: bool,
    },
}

impl Side {
    /// The notes to hide and to keep where the two were found to say the same.
    pub(crate) async fn of_a_duplicate(&self, core: &Core) -> Result<Option<(&str, &str)>> {
        let Side::GivesWay { hidden, kept, .. } = self else {
            return Ok(None);
        };
        let covered = covers(
            &core.store.get_artifact(kept).await?,
            &core.store.get_artifact(hidden).await?,
        );
        Ok(covered.then_some((hidden, kept)))
    }

    /// Whether the pair is no model's to merge.
    pub(crate) async fn bars_a_merge(&self, core: &Core) -> Result<bool> {
        Ok(match self {
            Side::AsJudged => false,
            Side::Waits | Side::GivesWay { todo: true, .. } => true,
            Side::GivesWay { .. } => self.of_a_duplicate(core).await?.is_some(),
        })
    }
}

pub(crate) async fn side_of(core: &Core, a: &str, b: &str) -> Result<Side> {
    let sa = core.store.standing_of(a).await?;
    let sb = core.store.standing_of(b).await?;
    if (sa.todo && !sa.finished) || (sb.todo && !sb.finished) || (sa.todo && sb.todo) {
        return Ok(Side::Waits);
    }
    let a_goes = match (sa.todo, sb.todo) {
        (true, _) => true,
        (_, true) => false,
        _ if sa.finished == sb.finished => return Ok(Side::AsJudged),
        _ => sa.finished,
    };
    let (hidden, kept) = if a_goes { (a, b) } else { (b, a) };
    Ok(Side::GivesWay {
        hidden: hidden.to_string(),
        kept: kept.to_string(),
        todo: sa.todo || sb.todo,
    })
}

/// Whether carrying out `pick` would hide a note marked "keep as written".
async fn hides_a_protected(core: &Core, pair: &ArtifactPair, pick: &str) -> Result<bool> {
    let hidden: &[&String] = match pick {
        "a_replaces_b" | "keep_a" => &[&pair.b_id],
        "b_replaces_a" | "keep_b" => &[&pair.a_id],
        "vacuous" | "duplicate" => &[&pair.a_id, &pair.b_id],
        _ => &[],
    };
    for id in hidden {
        if core.store.get_artifact(id).await?.protected {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A pair's members in letter order, the roots of each, and those roots.
pub(crate) struct Members {
    pub(crate) members: Vec<Chunk>,
    root_map: std::collections::BTreeMap<String, Vec<String>>,
    roots: Vec<Chunk>,
}

/// `None` when the pair was settled here because no answer about it could be carried out. `by`:
/// whose answer came to that, so a person's can be asked again.
pub(crate) async fn members_of(
    core: &Core,
    p: &ArtifactPair,
    by: DecidedBy,
) -> Result<Option<Members>> {
    // Pairs cascade on artifact delete, so a missing artifact is a store failure, not a deletion.
    let a = core.store.get_artifact(&p.a_id).await?;
    let b = core.store.get_artifact(&p.b_id).await?;
    // Re-checked: a member can leave results while this waits out a backoff.
    if !a.in_results() || !b.in_results() {
        // A cleared flag stops the card promising a synthesis nothing will write.
        if p.synthesis_asked {
            core.store.clear_pair_synthesis(p.id).await?;
        }
        settle(
            core,
            p,
            PairState::Dismissed,
            Some("a member is no longer in results"),
        )
        .await?;
        return Ok(None);
    }

    let members = vec![a, b];
    let member_ids: Vec<String> = members.iter().map(|c| c.id.clone()).collect();
    let root_map = core.store.roots_of(&member_ids).await?;
    // No roots: a merge whose sources were deleted, a paraphrase with nothing behind it.
    if members
        .iter()
        .any(|c| root_map.get(&c.id).is_none_or(|r| r.is_empty()))
    {
        leave_both(
            core,
            p,
            "a merged member has lost its sources; both stay as they are",
            by,
        )
        .await?;
        return Ok(None);
    }
    let one_contains_the_other = root_map[&members[0].id].contains(&members[1].id)
        || root_map[&members[1].id].contains(&members[0].id);
    if one_contains_the_other {
        settle(
            core,
            p,
            PairState::Dismissed,
            Some("one of these is a source of the other"),
        )
        .await?;
        return Ok(None);
    }

    // Refused here, before the call: the merge path's `Validation` error would leave the pair
    // `Pending` and buy the same refusal every tick. Every merge root must be a captured artifact.
    let all_roots: Vec<String> = root_map.values().flatten().cloned().collect();
    let roots = core.store.artifacts_by_ids(&all_roots).await?;
    if let Some(r) = roots.iter().find(|r| r.provenance != Provenance::Captured) {
        tracing::info!(
            pair = p.id,
            root = %r.id,
            provenance = r.provenance.as_str(),
            "a member's lineage names something a merge may not rewrite; both stay as they are"
        );
        leave_both(
            core,
            p,
            "These cannot be written as one: what one of them is made of is stored source \
             text, which a merge must not rewrite, so both stay as they are.",
            by,
        )
        .await?;
        return Ok(None);
    }
    Ok(Some(Members {
        members,
        root_map,
        roots,
    }))
}

fn day(at: i64) -> Option<String> {
    chrono::DateTime::from_timestamp(at, 0).map(|d| d.format("%Y-%m-%d").to_string())
}

fn note(c: &Chunk) -> state::Note<'_> {
    state::Note {
        title: c.title.as_deref(),
        day: day(c.created_at),
        text: &c.text,
    }
}

pub(crate) fn pair_era(core: &Core) -> String {
    era(core.decider.model(), catalogue::pair_relation().version)
}

/// Asked in this era about the members as they are now, and not put back since.
async fn asked_already(core: &Core, p: &ArtifactPair, a: &Chunk, b: &Chunk) -> Result<bool> {
    let last = core
        .store
        .last_logged("pair_relation", &p.id.to_string(), None, &pair_era(core))
        .await?;
    Ok(last.is_some_and(|d| {
        d.decided_at > p.moved_at.unwrap_or(0)
            && d.rev_a == Some(a.embed_rev)
            && d.rev_b == Some(b.embed_rev)
            && !matches!(d.reason.as_deref(), Some("asked_again" | "changed"))
    }))
}

/// A moved pair's cosine is its former members', and it gates acting alone and tunes the review
/// line: measured again from the vectors, and where one is missing the pair waits for a person.
/// A link's pair has no cosine (`score` zero) and keeps none.
async fn remeasured(
    core: &Core,
    mut p: ArtifactPair,
    a: &Chunk,
    b: &Chunk,
) -> Result<ArtifactPair> {
    if p.moved_at.is_none() || p.score <= 0.0 {
        return Ok(p);
    }
    let vectors = (
        core.vectors.dense_of(&a.id).await?,
        core.vectors.dense_of(&b.id).await?,
    );
    match vectors {
        (Some(va), Some(vb)) => {
            p.score = crate::vector::cosine(&va, &vb);
            core.store.set_pair_score(p.id, p.score).await?;
        }
        _ => {
            p.net.get_or_insert(crate::store::pairs::Net::Wide);
        }
    }
    Ok(p)
}

/// Whether this pair may act without a person.
pub(crate) fn restricted(pair: &ArtifactPair, live_review_min: f32) -> bool {
    pair.net.is_some() || (pair.score > 0.0 && pair.score < live_review_min)
}

/// `restricted`, against the review line in force, which the tuner moves.
pub(crate) fn restricted_now(core: &Core, pair: &ArtifactPair) -> bool {
    let live = core
        .ranking
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .review_min;
    restricted(pair, live)
}

/// What a restricted pair's sure answer may still do alone: open a disagreement, or close it.
fn acts_alone_when_restricted(pick: &str) -> bool {
    matches!(pick, "conflict" | "distinct")
}

/// `Stage::Dedupe`: ask `pair_relation` about one pair and settle the answer.
pub async fn run(core: &Core, pair_id: &str) -> Result<()> {
    let id: i64 = pair_id.parse().map_err(|_| Error::NotFound)?;
    let p = core.store.get_pair(id).await?;
    // A pair asked for writing is the merge unit's, not a question any more.
    if p.state != PairState::Pending || p.synthesis_asked {
        return Ok(());
    }
    let side = side_of(core, &p.a_id, &p.b_id).await?;
    if matches!(side, Side::Waits) {
        return Ok(());
    }
    let Some(Members {
        members,
        root_map,
        roots,
    }) = members_of(core, &p, DecidedBy::Model).await?
    else {
        return Ok(());
    };
    let (a, b) = (&members[0], &members[1]);
    // A retried or second unit must not ask what is already answered.
    if asked_already(core, &p, a, b).await? {
        return Ok(());
    }
    let p = remeasured(core, p, a, b).await?;

    // Context, oldest first: only a merge shows what it was made of.
    let sources = |c: &Chunk| -> Vec<&Chunk> {
        if !c.provenance.is_model_written() {
            return vec![];
        }
        let mut v: Vec<&Chunk> = roots
            .iter()
            .filter(|r| root_map.get(&c.id).is_some_and(|ids| ids.contains(&r.id)))
            .collect();
        v.sort_by_key(|r| r.created_at);
        v
    };
    let sa: Vec<state::Note> = sources(a).into_iter().map(note).collect();
    let sb: Vec<state::Note> = sources(b).into_iter().map(note).collect();
    let asked = catalogue::pair_relation();
    let room = state::room(core, &[&asked]);
    let s = state::pair(&note(a), &note(b), &sa, &sb, &core.counter, room);
    if s.is_some() {
        // Before the call, so a pair the decider keeps failing on drops behind the queue.
        core.store.record_judge_attempt(p.id).await?;
    }
    let subjects = Subjects {
        kind: "pair",
        a: p.id.to_string(),
        b: None,
        rev_a: Some(a.embed_rev),
        rev_b: Some(b.embed_rev),
    };
    let d = judging::ask(core, &asked, subjects, s.as_deref()).await?;
    // Below the review line, or put forward by similarity or a judged decision alone: left, and
    // the pair stays pending.
    let d = if d.band == Band::Act
        && !acts_alone_when_restricted(&d.pick)
        && restricted_now(core, &p)
    {
        judging::demote_to_leave(core, d, "restricted").await?
    // Nothing can write a merge: a sure duplicate is left as it is, unless one side just goes.
    } else if d.band == Band::Act
        && d.pick == "duplicate"
        && core.pair_synthesizer.is_none()
        && !side.bars_a_merge(core).await?
    {
        judging::demote_to_leave(core, d, "no_writer").await?
    } else {
        d
    };
    judging::settle(core, d).await?;
    Ok(())
}

/// What the model's pick does to a pair, guards included. Returns the journal rows written.
pub(crate) async fn carry_out(
    core: &Core,
    pair: &ArtifactPair,
    pick: &str,
    decision_id: &str,
) -> Result<Vec<String>> {
    let by = DecidedBy::Model;
    let side = side_of(core, &pair.a_id, &pair.b_id).await?;
    if matches!(side, Side::Waits) {
        // Opened again since it was asked: put back, to be asked once it is finished.
        core.store
            .set_decision_reason(decision_id, "changed")
            .await?;
        return Ok(vec![]);
    }
    if pick == "duplicate"
        && let Some((hidden, kept)) = side.of_a_duplicate(core).await?
    {
        if core.store.get_artifact(hidden).await?.protected {
            leave_both(core, pair, PROTECTED, by).await?;
            return Ok(vec![]);
        }
        return replace(core, pair, hidden, kept, decision_id).await;
    }
    if let Side::GivesWay {
        hidden, todo: true, ..
    } = &side
    {
        let stays = match pick {
            "a_replaces_b" | "keep_a" => *hidden == pair.a_id,
            "b_replaces_a" | "keep_b" => *hidden == pair.b_id,
            "distinct" | "conflict" => false,
            _ => true,
        };
        if stays {
            leave_both(core, pair, TODO, by).await?;
            return Ok(vec![]);
        }
    }
    if hides_a_protected(core, pair, pick).await? {
        leave_both(core, pair, PROTECTED, by).await?;
        return Ok(vec![]);
    }
    match pick {
        "distinct" => {
            settle_as(core, pair, PairState::NoConflict, None, by).await?;
            Ok(vec![])
        }
        "conflict" => {
            tracing::info!(
                pair = pair.id,
                "artifacts disagree; kept as a disagreement rather than merged"
            );
            settle_as(core, pair, PairState::Contradiction, None, by).await?;
            Ok(vec![])
        }
        // Both sides stay one press from active, readable under `include_deprecated`.
        "vacuous" => discard_both(core, pair, None, by, Some(decision_id)).await,
        "a_replaces_b" | "b_replaces_a" | "keep_a" | "keep_b" => {
            let (obsolete, winner) = if matches!(pick, "a_replaces_b" | "keep_a") {
                (&pair.b_id, &pair.a_id)
            } else {
                (&pair.a_id, &pair.b_id)
            };
            // Newest wins: a direction is trusted only when the note it retires is the older;
            // otherwise it is a disagreement.
            let older = core.store.get_artifact(obsolete).await?.created_at
                <= core.store.get_artifact(winner).await?.created_at;
            if !older {
                settle_as(core, pair, PairState::Contradiction, None, by).await?;
                return Ok(vec![]);
            }
            replace(core, pair, obsolete, winner, decision_id).await
        }
        // The writer writes, checks for losses and journals; this only asks it to.
        "duplicate" => {
            if taken_back_before(core, Kind::Merge, &[&pair.a_id, &pair.b_id]).await? {
                leave_both(core, pair, TAKEN_BACK, by).await?;
                return Ok(vec![]);
            }
            // Again on a retry: the ask is idempotent while the pair is open.
            if core.store.ask_pair_synthesis_by(pair.id, by).await? {
                // Behind capture work, as `arm_dedupe` arms it.
                core.store
                    .rearm_idle_seq(
                        Stage::Merge,
                        "pair",
                        &pair.id.to_string(),
                        crate::jobs::consolidate::DEDUPE_SEQ_BASE,
                    )
                    .await?;
            }
            Ok(vec![])
        }
        other => Err(Error::Validation(format!(
            "\"{other}\" is not an answer about a pair"
        ))),
    }
}

/// Retire `obsolete` behind `winner`, after the checks of today.
async fn replace(
    core: &Core,
    pair: &ArtifactPair,
    obsolete: &str,
    winner: &str,
    decision_id: &str,
) -> Result<Vec<String>> {
    let by = DecidedBy::Model;
    // Fresh status: either side can be retired while the decision waits.
    let live = |id: String| async move {
        match core.store.get_artifact(&id).await {
            Ok(c) => Ok(c.in_results()),
            Err(Error::NotFound) => Ok(false),
            Err(e) => Err(e),
        }
    };
    // `Core::supersede` refuses an inactive winner, which would fail the decision for ever.
    if !live(winner.to_string()).await? {
        // `Stale`, not `Dismissed`: `record_pair` is `INSERT OR IGNORE`, so `Dismissed` buries it
        // for good.
        settle_as(
            core,
            pair,
            PairState::Stale,
            Some("the surviving artifact left results before this could be applied"),
            by,
        )
        .await?;
        return Ok(vec![]);
    }
    if !live(obsolete.to_string()).await? {
        settle_as(
            core,
            pair,
            PairState::NoConflict,
            Some("the named replacement is already out of results"),
            by,
        )
        .await?;
        return Ok(vec![]);
    }
    if taken_back_before(core, Kind::Supersede, &[obsolete]).await? {
        leave_both(core, pair, TAKEN_BACK, by).await?;
        return Ok(vec![]);
    }
    // Side effect first: a pair settled first would never be applied.
    let row = core
        .supersede_with(
            obsolete,
            winner,
            Some(decided(
                action(Kind::Supersede, pair, obsolete, Some(winner), None),
                by,
                Some(decision_id),
            )),
        )
        .await?;
    // Linked as written: a failure after this must not leave the action without its decision.
    if let Some(r) = &row {
        core.store
            .link_decision_actions(decision_id, std::slice::from_ref(r))
            .await?;
    }
    tracing::info!(superseded = %obsolete, by = %winner, "applied a replacement");
    settle_as(core, pair, PairState::Dismissed, None, by).await?;
    Ok(row.into_iter().collect())
}

/// What `pair_relation`'s answers do to a pair.
pub struct PairApplier;

async fn pair_of(core: &Core, d: &Logged) -> Result<Option<ArtifactPair>> {
    let Ok(id) = d.subject_a.parse::<i64>() else {
        return Ok(None);
    };
    match core.store.get_pair(id).await {
        Ok(p) => Ok(Some(p)),
        Err(Error::NotFound) => Ok(None),
        Err(e) => Err(e),
    }
}

#[async_trait]
impl Applier for PairApplier {
    fn question_id(&self) -> &'static str {
        "pair_relation"
    }

    fn label(&self) -> &'static str {
        "Same thing?"
    }

    fn job(&self) -> Option<Job> {
        Some(Job::Dedupe)
    }

    async fn unchanged(&self, core: &Core, d: &Logged) -> Result<bool> {
        let Some(p) = pair_of(core, d).await? else {
            return Ok(false);
        };
        // Settled since, or asked for writing: the merge unit's, no longer this decision's.
        if p.state != PairState::Pending || p.synthesis_asked {
            return Ok(false);
        }
        // Moved since: the letters of this decision name other notes now.
        if d.decided_at <= p.moved_at.unwrap_or(0) {
            return Ok(false);
        }
        for (id, rev) in [(&p.a_id, d.rev_a), (&p.b_id, d.rev_b)] {
            let c = match core.store.get_artifact(id).await {
                Ok(c) => c,
                Err(Error::NotFound) => return Ok(false),
                Err(e) => return Err(e),
            };
            if !c.in_results() || Some(c.embed_rev) != rev {
                return Ok(false);
            }
        }
        Ok(true)
    }

    async fn apply(&self, core: &Core, d: &Logged, pick: &str) -> Result<Vec<String>> {
        let Some(p) = pair_of(core, d).await? else {
            return Ok(vec![]);
        };
        // Settled since it was asked, by a person or the sweep: nothing is left to do. `settle`
        // comes here straight from `ask`, without `unchanged`.
        if p.state != PairState::Pending {
            return Ok(vec![]);
        }
        // Asked for writing since: the model may only repeat that ask, as a retry does.
        if p.synthesis_asked && pick != "duplicate" {
            return Ok(vec![]);
        }
        // `run` demotes these before `settle`; nothing else may act on them as the model either.
        // Put back to be asked again, where it is left as restricted.
        if !acts_alone_when_restricted(pick) && restricted_now(core, &p) {
            tracing::warn!(
                pair = p.id,
                decision = d.id,
                pick,
                "refused to act alone on a restricted pair"
            );
            core.store.set_decision_reason(&d.id, "changed").await?;
            return Ok(vec![]);
        }
        carry_out(core, &p, pick, &d.id).await
    }

    async fn reopen(&self, core: &Core, d: &Logged) -> Result<()> {
        let Some(p) = pair_of(core, d).await? else {
            return Ok(());
        };
        // Settled since, or asked for writing, which is the merge unit's: left as it is.
        if p.state != PairState::Pending || p.synthesis_asked {
            return Ok(());
        }
        core.store.requeue_pending_pair(p.id).await?;
        Ok(())
    }
}

/// Whether this ask for a merge came from `d`: the model's own sure `duplicate`, or a row from
/// before the two bands that a person answered with it. A press on the pair itself came from no
/// decision.
pub(crate) fn asked_for_merge(d: &Logged, by: DecidedBy) -> bool {
    match by {
        DecidedBy::Model => {
            d.band == Band::Act && d.pick == "duplicate" && d.answered_pick.is_none()
        }
        DecidedBy::Operator => d.answered_pick.as_deref() == Some("duplicate"),
        DecidedBy::Evidence => false,
    }
}

/// For two artifacts that state nothing. `by` is a parameter so a person's press is not recorded as
/// the model's. The journal rows name `decision_id`; returns them.
pub(crate) async fn discard_both(
    core: &Core,
    pair: &ArtifactPair,
    detail: Option<&str>,
    by: DecidedBy,
    decision_id: Option<&str>,
) -> Result<Vec<String>> {
    // Superseded sides are skipped: `core.deprecate` refuses them, and deprecating in sequence
    // would strand the pair half-retired.
    let mut retire = Vec::new();
    for id in [&pair.a_id, &pair.b_id] {
        if core.store.get_artifact(id).await?.superseded_by.is_none() {
            retire.push(id.clone());
        }
    }
    if by == DecidedBy::Model
        && taken_back_before(
            core,
            Kind::Discard,
            &retire.iter().map(String::as_str).collect::<Vec<_>>(),
        )
        .await?
    {
        leave_both(core, pair, TAKEN_BACK, by).await?;
        return Ok(vec![]);
    }
    // A supersession winner is not this pass's to retire: `A -> W` would leave both ends out of
    // results.
    for id in &retire {
        let hidden = core.store.artifacts_superseded_by(id).await?;
        if !hidden.is_empty() {
            tracing::warn!(
                pair = pair.id,
                winner = %id,
                hidden = hidden.join(", "),
                "refused to retire an artifact others are hidden behind"
            );
            let why = "One of these is the current version of another artifact, so retiring \
                       both would leave that one pointing at nothing; both stay as they are.";
            leave_both(core, pair, why, by).await?;
            return Ok(vec![]);
        }
    }
    // Side effects first, then the pair: a failure part-way leaves it answerable.
    let mut rows = Vec::new();
    for id in &retire {
        // The journal is what the base did to itself; a person's press is not journaled.
        let journal = (by == DecidedBy::Model).then(|| {
            decided(
                action(Kind::Discard, pair, id, None, detail),
                by,
                decision_id,
            )
        });
        let row = core.deprecate_with(id, journal).await?;
        // Linked as written, so a failure on the second side leaves the first one undoable.
        if let (Some(r), Some(d)) = (&row, decision_id) {
            core.store
                .link_decision_actions(d, std::slice::from_ref(r))
                .await?;
        }
        rows.extend(row);
    }
    // The only record of an unattended discard; `core.deprecate` logs like an operator press.
    tracing::info!(
        pair = pair.id,
        a = %pair.a_id,
        b = %pair.b_id,
        retired = retire.len(),
        detail = detail.unwrap_or("none given"),
        "retired both sides of a pair that states nothing"
    );
    // `set_pair_state` writes `detail` unconditionally, so `None` would null the reason.
    settle_as(core, pair, PairState::Dismissed, detail, by).await?;
    Ok(rows)
}

/// Close the question with both sides as they are; the reason is kept on the row. `by` is whose
/// ask or answer came to this, so a person's is not recorded as the model's.
pub(crate) async fn leave_both(
    core: &Core,
    p: &ArtifactPair,
    why: &str,
    by: DecidedBy,
) -> Result<()> {
    if p.synthesis_asked {
        core.store.clear_pair_synthesis(p.id).await?;
    }
    settle_as(core, p, PairState::NoConflict, Some(why), by).await
}

async fn settle(
    core: &Core,
    pair: &ArtifactPair,
    state: PairState,
    detail: Option<&str>,
) -> Result<()> {
    settle_as(core, pair, state, detail, DecidedBy::Model).await
}

async fn settle_as(
    core: &Core,
    pair: &ArtifactPair,
    state: PairState,
    detail: Option<&str>,
    by: DecidedBy,
) -> Result<()> {
    core.store.set_pair_state(pair.id, state, detail, by).await
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::core::judging::band::{Band, era};
    use crate::core::judging::catalogue::pair_relation;
    use crate::core::test_support::test_core;
    use crate::infer::decide::{Answer, Answers, Kind as QKind, Question};
    use crate::infer::fake::{RuleDecider, ScriptedCompleter};
    use crate::infer::prompt::MergedDraft;
    use crate::jobs::consolidate::tests::{seed, seed_titled};
    use crate::store::artifacts::ArtifactStatus;
    use crate::store::decision_log::{Logged, Outcome, State};
    use crate::store::jobs::Stage;
    use crate::store::pairs::Net;
    use std::sync::Arc;

    /// Every choice answered `pick` at `top`; the reversed read picks `reversed` when given.
    fn rule(
        pick: &str,
        top: f64,
        reversed: Option<&str>,
    ) -> impl Fn(&str, &[Question]) -> Result<Answers> + Send + Sync + 'static {
        let (pick, reversed) = (pick.to_string(), reversed.map(str::to_string));
        move |_, qs| {
            // An after-write check passes; any other noul is not this decider's.
            if let Some(a) = crate::core::judging::check::test_support::answering(qs, 0.9, 0.9) {
                return Ok(a);
            }
            let mut answers = std::collections::HashMap::new();
            for q in qs {
                let QKind::Choice { options } = &q.kind else {
                    return Err(Error::Validation("a choice only".into()));
                };
                let rest = (1.0 - top) / (options.len() - 1) as f64;
                let said = match &reversed {
                    Some(r) if q.key.ends_with('r') => r.clone(),
                    _ => pick.clone(),
                };
                answers.insert(
                    q.key.clone(),
                    Answer::Choice {
                        pick: said,
                        probabilities: options
                            .iter()
                            .map(|(n, _)| if *n == pick { top } else { rest })
                            .collect(),
                        confidence: top,
                    },
                );
            }
            Ok(Answers {
                answers,
                model: "rule-decider".into(),
                input_tokens: 0,
            })
        }
    }

    /// A decider answering `pair_relation` with `pick` at `top`, both reads agreeing.
    pub(crate) fn deciding(core: &mut Core, pick: &str, top: f64) -> Arc<RuleDecider> {
        let d = Arc::new(RuleDecider::new(rule(pick, top, None)));
        core.decider = d.clone();
        d
    }

    fn pair_era(core: &Core) -> String {
        era(core.decider.model(), pair_relation().version)
    }

    pub(crate) async fn decision(core: &Core, pair: i64) -> Logged {
        core.store
            .last_logged("pair_relation", &pair.to_string(), None, &pair_era(core))
            .await
            .unwrap()
            .expect("the pair was asked")
    }

    pub(crate) async fn queue_pair(core: &Core, a: &str, b: &str) -> i64 {
        core.store.record_pair(a, b, 0.91).await.unwrap();
        core.store
            .pairs_by_state(PairState::Pending, 100)
            .await
            .unwrap()
            .into_iter()
            .find(|p| (p.a_id == a || p.b_id == a) && (p.a_id == b || p.b_id == b))
            .expect("the pair was just recorded")
            .id
    }

    async fn a_passage_and_a_synthesis_over_it(core: &Core) -> (String, String) {
        let src = core
            .store
            .insert_corpus("skript", "web", None)
            .await
            .unwrap();
        let passage = core
            .store
            .insert_artifacts_with_provenance(
                &src.id,
                &[crate::store::artifacts::NewArtifact {
                    text: "Spuren sind materielle Veraenderungen.".into(),
                    segment_idx: Some(0),
                    ..Default::default()
                }],
                Provenance::Passage,
            )
            .await
            .unwrap()
            .remove(0)
            .id;
        let synth = core
            .store
            .insert_synthesized_artifact(
                &crate::store::artifacts::NewSynthesized {
                    text: "Spuren sind Veraenderungen am Material.".into(),
                    title: Some("Spurenkunde".into()),
                    category: None,
                    tags: vec![],
                    caveats: vec![],
                    cues: vec![],
                },
                std::slice::from_ref(&passage),
            )
            .await
            .unwrap()
            .id;
        (passage, synth)
    }

    pub(crate) async fn disagreeing(core: &Core) -> Vec<String> {
        seed(
            core,
            &[
                ("engram needs Rust 1.21.4 to build.", [1.0, 0.0]),
                ("engram needs Rust 1.30.0 to build.", [0.93, 0.37]),
            ],
        )
        .await
    }

    pub(crate) async fn disagreeing_commands(core: &Core) -> Vec<String> {
        seed(
            core,
            &[
                (
                    "Mount the image with `mount -o ro /dev/loop0 /mnt/case`.",
                    [1.0, 0.0],
                ),
                (
                    "Mount the image with `mount -o rw /dev/loop0 /mnt/case`.",
                    [0.93, 0.37],
                ),
            ],
        )
        .await
    }

    pub(crate) async fn merged_from(
        core: &Core,
        title: &str,
        text: &str,
        sources: &[String],
    ) -> String {
        let m = crate::jobs::merge::write(
            core,
            &MergedDraft {
                title: Some(title.into()),
                text: text.into(),
                category: None,
                tags: vec![],
                caveats: vec![],
            },
            sources,
        )
        .await
        .unwrap();
        m.id
    }

    pub(crate) async fn superseded_by(core: &Core, id: &str) -> Option<String> {
        core.store.get_artifact(id).await.unwrap().superseded_by
    }

    // ---- structural refusals, before any call ----

    #[tokio::test]
    async fn a_pair_a_merge_could_not_write_is_left_as_it_is_before_the_call() {
        let mut core = test_core().await;
        let dec = deciding(&mut core, "distinct", 0.95);
        let (_passage, synth) = a_passage_and_a_synthesis_over_it(&core).await;
        let other = seed(&core, &[("Spuren am Material", [1.0, 0.0])])
            .await
            .remove(0);
        let pair = queue_pair(&core, &synth, &other).await;

        run(&core, &pair.to_string()).await.unwrap();

        assert_eq!(dec.calls(), 0, "a pair no merge can write was still judged");
        let read = core.store.get_pair(pair).await.unwrap();
        assert_eq!(
            read.state,
            PairState::NoConflict,
            "the pair was left for `arm_dedupe` to buy again, or for a person"
        );
        for id in [&synth, &other] {
            assert!(core.store.get_artifact(id).await.unwrap().in_results());
        }
    }

    #[tokio::test]
    async fn a_pair_naming_a_passage_is_left_as_it_is_before_the_call() {
        let mut core = test_core().await;
        let dec = deciding(&mut core, "distinct", 0.95);
        let (passage, _synth) = a_passage_and_a_synthesis_over_it(&core).await;
        let other = seed(&core, &[("Spuren am Material", [1.0, 0.0])])
            .await
            .remove(0);
        let pair = queue_pair(&core, &passage, &other).await;

        run(&core, &pair.to_string()).await.unwrap();

        assert_eq!(dec.calls(), 0, "a passage pair was sent to the judge");
        assert_eq!(
            core.store.get_pair(pair).await.unwrap().state,
            PairState::NoConflict
        );
    }

    #[tokio::test]
    async fn a_pair_whose_member_was_retired_is_dismissed_without_a_call() {
        let mut core = test_core().await;
        let dec = deciding(&mut core, "distinct", 0.95);
        let ids = disagreeing(&core).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;
        core.deprecate(&ids[0]).await.unwrap();

        run(&core, &pair.to_string()).await.unwrap();

        assert_eq!(dec.calls(), 0, "a retired artifact cost a call");
        assert_eq!(
            core.store
                .pairs_by_state(PairState::Dismissed, 10)
                .await
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn a_merge_that_lost_its_sources_is_never_shown_as_an_original() {
        let mut core = test_core().await;
        let dec = deciding(&mut core, "distinct", 0.95);
        let ids = disagreeing(&core).await;
        let m = core
            .store
            .insert_merged_artifact(
                &crate::store::artifacts::NewMerged {
                    text: "a paraphrase".into(),
                    ..Default::default()
                },
                &[ids[0].clone()],
            )
            .await
            .unwrap();
        sqlx::query!("DELETE FROM artifact_sources WHERE child_id = ?", &m.id)
            .execute(&core.store.pool)
            .await
            .unwrap();

        let pair = queue_pair(&core, &m.id, &ids[1]).await;
        run(&core, &pair.to_string()).await.unwrap();

        assert_eq!(
            dec.calls(),
            0,
            "a rootless merge reached the model as an original"
        );
        assert_eq!(
            core.store.get_pair(pair).await.unwrap().state,
            PairState::NoConflict,
            "both stay as they are rather than being judged on a paraphrase"
        );
    }

    #[tokio::test]
    async fn a_merge_and_one_of_its_own_sources_is_dismissed_without_a_call() {
        let mut core = test_core().await;
        let dec = deciding(&mut core, "distinct", 0.95);
        let ids = seed(&core, &[("a text", [1.0, 0.0]), ("b text", [0.99, 0.05])]).await;
        let m = merged_from(
            &core,
            "Merged",
            "a text and b text",
            &[ids[0].clone(), ids[1].clone()],
        )
        .await;
        let pair = queue_pair(&core, &m, &ids[0]).await;

        run(&core, &pair.to_string()).await.unwrap();

        assert_eq!(
            dec.calls(),
            0,
            "a call was spent asking whether an artifact matches itself"
        );
        assert_eq!(
            core.store
                .pairs_by_state(PairState::Dismissed, 10)
                .await
                .unwrap()
                .len(),
            1
        );
    }

    // ---- discard_both ----

    #[tokio::test]
    async fn discarding_both_records_whoever_asked_for_it() {
        let core = test_core().await;
        let ids = seed(&core, &[("a", [1.0, 0.0]), ("b", [0.93, 0.37])]).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;
        let row = core.store.get_pair(pair).await.unwrap();

        discard_both(
            &core,
            &row,
            Some("each body is its own file path"),
            DecidedBy::Operator,
            None,
        )
        .await
        .unwrap();

        assert_eq!(
            core.store.get_pair(pair).await.unwrap().decided_by,
            Some(DecidedBy::Operator),
            "a person's press was recorded as the model's decision"
        );
    }

    #[tokio::test]
    async fn a_discard_by_a_person_journals_nothing() {
        let core = test_core().await;
        let ids = seed(&core, &[("a", [1.0, 0.0]), ("b", [0.93, 0.37])]).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;
        let row = core.store.get_pair(pair).await.unwrap();

        discard_both(&core, &row, Some("mine"), DecidedBy::Operator, None)
            .await
            .unwrap();

        assert!(
            core.store
                .open_actions(&[Kind::Discard], 10)
                .await
                .unwrap()
                .is_empty(),
            "a person's press is theirs, not the base's"
        );
    }

    #[tokio::test]
    async fn discarding_a_pair_skips_a_side_that_is_already_hidden() {
        let core = test_core().await;
        let ids = seed(
            &core,
            &[
                ("notes/a.md", [1.0, 0.0]),
                ("notes/b.md", [0.99, 0.01]),
                ("ext4 needs a journal to be enabled", [0.2, 0.98]),
            ],
        )
        .await;
        let pid = queue_pair(&core, &ids[0], &ids[1]).await;
        // The row alone: `Core::supersede` would move the loser's open pairs onto the winner.
        core.store
            .set_superseded_by(&ids[0], Some(&ids[2]))
            .await
            .unwrap();
        let pair = core.store.get_pair(pid).await.unwrap();

        discard_both(
            &core,
            &pair,
            Some("each body is its own file path"),
            DecidedBy::Model,
            None,
        )
        .await
        .unwrap();

        assert_eq!(
            core.store.get_artifact(&ids[1]).await.unwrap().status,
            ArtifactStatus::Deprecated,
            "the side that could be retired was not"
        );
        assert_eq!(
            core.store.get_pair(pid).await.unwrap().state,
            PairState::Dismissed,
            "the pair was left answerable with half of it already gone"
        );
    }

    #[tokio::test]
    async fn discarding_a_pair_leaves_both_when_others_are_hidden_behind_a_side() {
        let core = test_core().await;
        let ids = seed(
            &core,
            &[
                ("notes/a.md", [1.0, 0.0]),
                ("notes/b.md", [0.99, 0.01]),
                ("ext4 needs a journal to be enabled", [0.2, 0.98]),
            ],
        )
        .await;
        let pid = queue_pair(&core, &ids[0], &ids[1]).await;
        core.supersede(&ids[2], &ids[0]).await.unwrap();
        let pair = core.store.get_pair(pid).await.unwrap();

        discard_both(
            &core,
            &pair,
            Some("each body is its own file path"),
            DecidedBy::Model,
            None,
        )
        .await
        .unwrap();

        for id in &ids[..2] {
            assert_eq!(
                core.store.get_artifact(id).await.unwrap().status,
                ArtifactStatus::Active,
                "a side was retired out from under an artifact hidden behind it"
            );
        }
        let p = core.store.get_pair(pid).await.unwrap();
        assert_eq!(
            p.state,
            PairState::NoConflict,
            "a discard nothing can carry out was recorded as carried out, or handed over"
        );
        assert!(
            p.detail
                .as_deref()
                .unwrap_or_default()
                .contains("both stay as they are"),
            "{:?}",
            p.detail
        );
    }

    // ---- the picks, on the decider ----

    #[tokio::test]
    async fn the_pair_is_judged_by_the_decider_and_never_by_a_chat_model() {
        let mut core = test_core().await;
        let asker = Arc::new(ScriptedCompleter::new(vec![]));
        core.completer = Some(asker.clone());
        let dec = deciding(&mut core, "distinct", 0.95);
        let ids = seed(&core, &[("a text", [1.0, 0.0]), ("b text", [0.93, 0.37])]).await;
        let seed_pair = queue_pair(&core, &ids[0], &ids[1]).await;

        run(&core, &seed_pair.to_string()).await.unwrap();

        assert_eq!(dec.calls(), 1, "the decider was not the one asked");
        assert_eq!(asker.calls(), 0, "the sweep called the ask model");
    }

    #[tokio::test]
    async fn two_artifacts_about_different_subjects_are_never_merged() {
        // FAT12/16/32 sit at 0.91 and every number differs.
        let mut core = test_core().await;
        deciding(&mut core, "distinct", 0.95);
        let ids = seed_titled(
            &core,
            &[
                (
                    "FAT16 Specifications",
                    "Maximale Partitionsgröße 2 GB, 65524 Cluster.",
                    [1.0, 0.0],
                ),
                (
                    "FAT32 Specifications",
                    "32 Bit Clusternummern, 268435445 Cluster.",
                    [0.93, 0.37],
                ),
            ],
        )
        .await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();

        assert_eq!(
            core.store
                .pairs_by_state(PairState::NoConflict, 10)
                .await
                .unwrap()
                .len(),
            1
        );
        for id in &ids {
            assert!(
                superseded_by(&core, id).await.is_none(),
                "a reference document's sections were consolidated into each other"
            );
        }
    }

    #[tokio::test]
    async fn a_value_conflict_is_kept_as_a_disagreement_and_never_merged() {
        let mut core = test_core().await;
        deciding(&mut core, "conflict", 0.95);
        let ids = disagreeing(&core).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();

        let found = core
            .store
            .pairs_by_state(PairState::Contradiction, 10)
            .await
            .unwrap();
        assert_eq!(found.len(), 1);
        // No text of the model's is stored.
        assert_eq!(found[0].detail, None);
        for id in &ids {
            let c = core.store.get_artifact(id).await.unwrap();
            assert_eq!(
                c.status,
                ArtifactStatus::Active,
                "a conflict hid an artifact"
            );
            assert!(c.superseded_by.is_none());
        }
    }

    #[tokio::test]
    async fn a_vacuous_verdict_retires_both_sides_without_waiting_for_an_operator() {
        let mut core = test_core().await;
        deciding(&mut core, "vacuous", 0.95);
        let ids = seed(
            &core,
            &[("notes/a.md", [1.0, 0.0]), ("notes/b.md", [0.99, 0.01])],
        )
        .await;
        let pid = queue_pair(&core, &ids[0], &ids[1]).await;

        run(&core, &pid.to_string()).await.unwrap();

        for id in &ids {
            assert_eq!(
                core.store.get_artifact(id).await.unwrap().status,
                ArtifactStatus::Deprecated,
                "a side of a vacuous pair was left in results"
            );
        }
        let pair = core.store.get_pair(pid).await.unwrap();
        assert_eq!(
            pair.state,
            PairState::Dismissed,
            "an applied discard is still listed as awaiting confirmation"
        );
        // No text of the model's is stored; the decision row is the record.
        assert_eq!(pair.detail, None);
        let rows = core.store.open_actions(&[Kind::Discard], 10).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| r.survivor_id.is_none()));
        assert!(rows.iter().all(|r| ids.contains(&r.subject_id)));
        let d = decision(&core, pid).await;
        assert_eq!(
            core.store.decision_action_ids(&d.id).await.unwrap().len(),
            2
        );
    }

    #[tokio::test]
    async fn a_replacement_journals_the_loser_naming_the_winner() {
        let mut core = test_core().await;
        deciding(&mut core, "b_replaces_a", 0.95);
        let ids = disagreeing(&core).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();

        let rows = core
            .store
            .open_actions(&[Kind::Supersede], 10)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].subject_id, ids[0]);
        assert_eq!(rows[0].survivor_id.as_deref(), Some(ids[1].as_str()));
        assert_eq!(rows[0].detail, None, "no text of the model's is stored");
        assert!(rows[0].pair_score.is_some());
    }

    #[tokio::test]
    async fn a_plain_replacement_supersedes_rather_than_merging() {
        let mut core = test_core().await;
        deciding(&mut core, "b_replaces_a", 0.95);
        let ids = disagreeing(&core).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();

        assert_eq!(
            superseded_by(&core, &ids[0]).await.as_deref(),
            Some(ids[1].as_str())
        );
        let winner = core.store.get_artifact(&ids[1]).await.unwrap();
        assert_eq!(
            winner.provenance,
            Provenance::Captured,
            "a replacement wrote synthetic text where an original would do"
        );
        assert_eq!(winner.text, "engram needs Rust 1.30.0 to build.");
    }

    #[tokio::test]
    async fn an_applied_replacement_does_not_wait_for_an_operator() {
        let mut core = test_core().await;
        deciding(&mut core, "b_replaces_a", 0.95);
        let ids = disagreeing(&core).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();

        assert!(
            superseded_by(&core, &ids[0]).await.is_some(),
            "the replacement was not applied"
        );
        assert!(
            core.store
                .pairs_by_state(PairState::Superseded, 10)
                .await
                .unwrap()
                .is_empty(),
            "an applied replacement is still listed as awaiting confirmation"
        );
        assert_eq!(
            core.store
                .pairs_by_state(PairState::Dismissed, 10)
                .await
                .unwrap()
                .len(),
            1,
            "the applied pair should be settled the way the manual apply settles it"
        );
    }

    #[tokio::test]
    async fn a_replacement_naming_the_newer_artifact_is_not_trusted() {
        let mut core = test_core().await;
        let ids = disagreeing(&core).await;
        // `now()` is second-grained; a tie passes the guard, so force b strictly newer.
        sqlx::query!(
            "UPDATE artifacts SET created_at = created_at + 100 WHERE id = ?",
            &ids[1]
        )
        .execute(&core.store.pool)
        .await
        .unwrap();
        deciding(&mut core, "a_replaces_b", 0.95);
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();

        for id in &ids {
            assert!(superseded_by(&core, id).await.is_none());
        }
        assert_eq!(
            core.store
                .pairs_by_state(PairState::Contradiction, 10)
                .await
                .unwrap()
                .len(),
            1,
            "an untrusted direction must land as a conflict, not vanish"
        );
    }

    #[tokio::test]
    async fn a_replacement_whose_survivor_left_results_settles_rather_than_failing() {
        let core = test_core().await;
        let ids = disagreeing(&core).await;
        let pair_id = queue_pair(&core, &ids[0], &ids[1]).await;
        let pair = core.store.get_pair(pair_id).await.unwrap();
        let obsolete = pair.a_id.clone();
        let winner = pair.b_id.clone();
        // Hidden after the model was asked and before the verdict is applied.
        core.deprecate(&winner).await.unwrap();

        carry_out(&core, &pair, "b_replaces_a", "d")
            .await
            .expect("a survivor that left results is a settlement, not a failure");

        assert!(
            core.store
                .get_artifact(&obsolete)
                .await
                .unwrap()
                .in_results(),
            "the loser was hidden behind an artifact that is itself out of results"
        );
        assert!(
            core.store
                .pairs_by_state(PairState::Pending, 10)
                .await
                .unwrap()
                .is_empty(),
            "the pair is still pending, so the same call will be spent again"
        );
        assert_eq!(
            core.store.get_pair(pair_id).await.unwrap().state,
            PairState::Stale,
            "a lifecycle event settled the pair as though a person had decided it"
        );

        core.reactivate(&winner).await.unwrap();
        assert_eq!(
            core.store.get_pair(pair_id).await.unwrap().state,
            PairState::Pending,
            "reactivating the survivor left the duplicate buried"
        );
    }

    #[tokio::test]
    async fn an_action_taken_back_is_not_taken_again_on_the_same_subject() {
        use crate::store::actions::UndoneBy;
        let mut core = test_core().await;
        deciding(&mut core, "b_replaces_a", 0.95);
        let ids = disagreeing(&core).await;
        core.store
            .record_action(&NewAction {
                job: Job::Dedupe,
                kind: Kind::Supersede,
                subject_id: ids[0].clone(),
                survivor_id: Some(ids[1].clone()),
                detail: None,
                evidence: serde_json::json!({}),
                pair_score: None,
            })
            .await
            .unwrap();
        core.store
            .undo_action_on(&ids[0], Kind::Supersede, UndoneBy::Operator, "put back")
            .await
            .unwrap();
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();

        let p = core.store.get_pair(pair).await.unwrap();
        assert_eq!(
            p.state,
            PairState::NoConflict,
            "left as it is, neither repeated nor handed to a person"
        );
        assert_eq!(p.detail.as_deref(), Some(TAKEN_BACK));
        assert!(!crate::store::pairs::AWAITING_REVIEW.contains(&p.state));
        assert!(!p.synthesis_asked);
        for id in &ids {
            assert!(core.store.get_artifact(id).await.unwrap().in_results());
        }
        assert!(
            core.store
                .open_actions(&[Kind::Supersede], 10)
                .await
                .unwrap()
                .is_empty(),
            "no new row for a verdict that was not applied"
        );
    }

    #[tokio::test]
    async fn a_merge_taken_back_is_not_written_again() {
        use crate::store::actions::UndoneBy;
        let mut core = test_core().await;
        let writer = Arc::new(ScriptedCompleter::new(vec![]));
        core.pair_synthesizer = Some(writer.clone());
        let dec = deciding(&mut core, "duplicate", 0.95);
        let ids = seed_titled(
            &core,
            &[
                ("Pool sizing", "sixteen connections", [1.0, 0.0]),
                ("Connections", "sixteen connections", [0.93, 0.37]),
            ],
        )
        .await;
        core.store
            .record_action(&NewAction {
                job: Job::Dedupe,
                kind: Kind::Merge,
                subject_id: ids[0].clone(),
                survivor_id: None,
                detail: None,
                evidence: serde_json::json!({}),
                pair_score: None,
            })
            .await
            .unwrap();
        core.store
            .undo_action_on(&ids[0], Kind::Merge, UndoneBy::Operator, "put back")
            .await
            .unwrap();
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();

        assert_eq!(dec.calls(), 1);
        assert_eq!(writer.calls(), 0);
        let p = core.store.get_pair(pair).await.unwrap();
        assert_eq!(p.state, PairState::NoConflict);
        assert_eq!(p.detail.as_deref(), Some(TAKEN_BACK));
        assert!(!p.synthesis_asked, "the merge was asked for again");
        assert!(p.merged_into.is_none(), "the merge was written again");
        assert!(core.store.merged_artifacts(10).await.unwrap().is_empty());
        assert!(
            !core
                .store
                .live_job(Stage::Merge, &pair.to_string())
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn a_second_unit_for_a_pair_already_settled_is_a_no_op() {
        let mut core = test_core().await;
        let dec = deciding(&mut core, "distinct", 0.95);
        let ids = seed(
            &core,
            &[
                ("timeout is 30 seconds", [1.0, 0.0]),
                ("timeout is 60 seconds", [0.93, 0.37]),
            ],
        )
        .await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();
        run(&core, &pair.to_string()).await.unwrap();

        assert_eq!(dec.calls(), 1, "the second unit asked again");
    }

    #[tokio::test]
    async fn a_failed_dedupe_leaves_the_pair_pending() {
        let mut core = test_core().await;
        core.decider = Arc::new(RuleDecider::new(|_, _| {
            Err(Error::InferenceRejected {
                role: "decide",
                detail: "down".into(),
            })
        }));
        let ids = disagreeing(&core).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;

        assert!(run(&core, &pair.to_string()).await.is_err());

        assert_eq!(
            core.store
                .pairs_by_state(PairState::Pending, 10)
                .await
                .unwrap()
                .len(),
            1
        );
        // Nothing logged, so it is asked again.
        let era = pair_era(&core);
        assert_eq!(core.store.pairs_to_judge(&era, 10).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_unit_settles_only_its_own_pair() {
        let mut core = test_core().await;
        deciding(&mut core, "distinct", 0.95);
        let ids = seed(
            &core,
            &[
                ("a text", [1.0, 0.0]),
                ("b text", [0.93, 0.37]),
                ("c text", [0.90, 0.44]),
            ],
        )
        .await;
        let seed_pair = queue_pair(&core, &ids[0], &ids[1]).await;
        queue_pair(&core, &ids[1], &ids[2]).await;

        run(&core, &seed_pair.to_string()).await.unwrap();

        assert_eq!(
            core.store
                .pairs_by_state(PairState::NoConflict, 10)
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            core.store
                .pairs_by_state(PairState::Pending, 10)
                .await
                .unwrap()
                .len(),
            1,
            "the sibling pair was answered by a call that was not about it"
        );
    }

    #[tokio::test]
    async fn a_cluster_past_the_old_cap_is_asked_about_rather_than_refused() {
        let mut core = test_core().await;
        deciding(&mut core, "distinct", 0.95);
        let rows: Vec<(&str, [f32; 2])> = vec![
            ("t0", [1.00, 0.00]),
            ("t1", [0.99, 0.01]),
            ("t2", [0.98, 0.02]),
            ("t3", [0.97, 0.03]),
            ("t4", [0.96, 0.04]),
            ("t5", [0.95, 0.05]),
            ("t6", [0.94, 0.06]),
            ("t7", [0.93, 0.07]),
            ("t8", [0.92, 0.08]),
            ("t9", [0.91, 0.09]),
            ("t10", [0.90, 0.10]),
            ("t11", [0.89, 0.11]),
        ];
        let ids = seed(&core, &rows).await;
        let seed_pair = queue_pair(&core, &ids[0], &ids[1]).await;
        for w in ids.windows(2).skip(1) {
            queue_pair(&core, &w[0], &w[1]).await;
        }

        run(&core, &seed_pair.to_string()).await.unwrap();

        assert!(
            core.store
                .pairs_by_state(PairState::Oversized, 20)
                .await
                .unwrap()
                .is_empty(),
            "a twelve-artifact cluster was refused instead of asked about"
        );
        assert_eq!(
            core.store
                .pairs_by_state(PairState::NoConflict, 20)
                .await
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn a_letter_names_a_member_and_never_one_of_its_sources() {
        let mut core = test_core().await;
        let ids = seed_titled(
            &core,
            &[
                ("Old", "the pool holds eight", [1.0, 0.0]),
                ("Aside", "unrelated text", [0.99, 0.05]),
                ("Stale", "the pool holds four", [0.60, 0.80]),
            ],
        )
        .await;
        let m = merged_from(
            &core,
            "Merged",
            "the pool holds eight, and unrelated text",
            &[ids[0].clone(), ids[1].clone()],
        )
        .await;
        let pair = queue_pair(&core, &m, &ids[2]).await;
        // `record_pair` stores sides in id order, so the direction is not the caller's to choose.
        let stored = core.store.get_pair(pair).await.unwrap();
        let pick = if stored.a_id == ids[2] {
            "b_replaces_a"
        } else {
            "a_replaces_b"
        };
        deciding(&mut core, pick, 0.95);

        run(&core, &pair.to_string()).await.unwrap();

        assert_eq!(
            superseded_by(&core, &ids[2]).await.as_deref(),
            Some(m.as_str()),
            "the direction did not name the member it was shown as"
        );
        for src in &ids[..2] {
            assert!(
                core.store.get_artifact(src).await.unwrap().in_results(),
                "a source the model was shown as context was superseded by the verdict"
            );
        }
    }

    #[tokio::test]
    async fn a_merged_member_reaches_the_model_with_its_sources() {
        let mut core = test_core().await;
        let dec = deciding(&mut core, "distinct", 0.95);
        let ids = seed_titled(
            &core,
            &[
                ("Pool sizing", "max_connections is 16", [1.0, 0.0]),
                ("Pool notes", "raise it for batch jobs", [0.99, 0.05]),
                ("Connections", "sixteen connections", [0.93, 0.37]),
            ],
        )
        .await;
        let m = merged_from(
            &core,
            "Pool",
            "the pool holds sixteen",
            &[ids[0].clone(), ids[1].clone()],
        )
        .await;
        let pair = queue_pair(&core, &m, &ids[2]).await;

        run(&core, &pair.to_string()).await.unwrap();

        let sent = dec.requests();
        let (sent, _) = sent.first().expect("the decider was asked");
        assert!(
            sent.contains("the pool holds sixteen"),
            "the merge's own words were withheld: {sent}"
        );
        assert!(
            sent.contains("max_connections is 16"),
            "a source was not shown as context: {sent}"
        );
        assert!(sent.contains("Earlier versions merged into"), "{sent}");
        assert!(sent.contains("(captured "), "members are dated: {sent}");
    }

    #[tokio::test]
    async fn a_context_block_too_big_for_the_window_is_trimmed_not_refused() {
        let mut core = test_core().await;
        let dec = deciding(&mut core, "distinct", 0.95);
        let long = "verylongsourcetoken ".repeat(4000);
        let ids = seed_titled(
            &core,
            &[
                ("Root one", long.as_str(), [1.0, 0.0]),
                ("Root two", "raise it for batch jobs", [0.99, 0.05]),
                ("Other", "sixteen connections", [0.93, 0.37]),
            ],
        )
        .await;
        let m = merged_from(
            &core,
            "Pool",
            "the pool holds sixteen",
            &[ids[0].clone(), ids[1].clone()],
        )
        .await;
        let pair = queue_pair(&core, &m, &ids[2]).await;

        run(&core, &pair.to_string()).await.unwrap();

        assert_eq!(dec.calls(), 1, "the call was refused instead of trimmed");
        let (sent, _) = dec.requests().first().cloned().unwrap();
        assert!(
            sent.contains("the pool holds sixteen"),
            "a member was trimmed away"
        );
        assert!(
            sent.contains("sixteen connections"),
            "a member was trimmed away"
        );
        assert!(
            !sent.contains("verylongsourcetoken"),
            "the oversized source was not trimmed"
        );
    }

    #[tokio::test]
    async fn merge_sources_are_dropped_before_the_pair_is_refused() {
        let mut core = test_core().await;
        let dec = deciding(&mut core, "distinct", 0.95);
        let long = "verylongsourcetoken ".repeat(4000);
        let ids = seed_titled(
            &core,
            &[
                ("Root one", long.as_str(), [1.0, 0.0]),
                ("Root two", "raise it for batch jobs", [0.99, 0.05]),
                ("Other", "sixteen connections", [0.93, 0.37]),
            ],
        )
        .await;
        // The newer source is kept while the older one alone does not fit.
        sqlx::query!(
            "UPDATE artifacts SET created_at = created_at + 100 WHERE id = ?",
            &ids[1]
        )
        .execute(&core.store.pool)
        .await
        .unwrap();
        let m = merged_from(
            &core,
            "Pool",
            "the pool holds sixteen",
            &[ids[0].clone(), ids[1].clone()],
        )
        .await;
        let pair = queue_pair(&core, &m, &ids[2]).await;

        run(&core, &pair.to_string()).await.unwrap();

        let d = decision(&core, pair).await;
        assert_ne!(
            d.reason.as_deref(),
            Some("too_long"),
            "the pair was refused"
        );
        assert_eq!(dec.calls(), 1);
        let (sent, _) = dec.requests().first().cloned().unwrap();
        assert!(!sent.contains("verylongsourcetoken"));
        assert!(sent.contains("raise it for batch jobs"), "{sent}");
    }

    #[tokio::test]
    async fn members_that_do_not_fit_are_left_and_counted_without_a_call() {
        let mut core = test_core().await;
        let dec = deciding(&mut core, "distinct", 0.95);
        let long = "verylongartifacttoken ".repeat(3000);
        let ids = seed_titled(
            &core,
            &[
                ("One", long.as_str(), [1.0, 0.0]),
                ("Two", long.as_str(), [0.93, 0.37]),
            ],
        )
        .await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();

        assert_eq!(dec.calls(), 0, "a call that cannot fit was sent anyway");
        let d = decision(&core, pair).await;
        assert_eq!(d.reason.as_deref(), Some("too_long"));
        assert_eq!(d.band, Band::Leave);
        assert_eq!(
            core.store.get_pair(pair).await.unwrap().state,
            PairState::Pending,
            "left as it is, not closed"
        );
        assert!(
            core.store
                .pairs_to_judge(&pair_era(&core), 10)
                .await
                .unwrap()
                .is_empty(),
            "and not asked again while nothing changed"
        );
    }

    // ---- the decision record ----

    #[tokio::test]
    async fn a_sure_replacement_links_its_journal_row_to_the_decision() {
        let mut core = test_core().await;
        deciding(&mut core, "b_replaces_a", 0.95);
        let ids = disagreeing(&core).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();

        let d = decision(&core, pair).await;
        assert_eq!((d.band, d.state), (Band::Act, State::Done));
        let row = core
            .store
            .open_action_on(&ids[0], Kind::Supersede)
            .await
            .unwrap()
            .expect("the supersede was journaled");
        assert_eq!(
            core.store.decision_action_ids(&d.id).await.unwrap(),
            vec![row.id]
        );
    }

    #[tokio::test]
    async fn undoing_that_replacement_marks_the_decision_undone() {
        let mut core = test_core().await;
        deciding(&mut core, "b_replaces_a", 0.95);
        let ids = disagreeing(&core).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;
        run(&core, &pair.to_string()).await.unwrap();

        let tenant = crate::tenants::Tenant {
            core: core.clone(),
            user: crate::store::control::User {
                subject: core.store.subject.clone(),
                email: None,
                slug: "u".into(),
                created_at: 0,
            },
        };
        crate::web::ops::unsupersede_artifact(&tenant, &ids[0])
            .await
            .unwrap();

        assert!(superseded_by(&core, &ids[0]).await.is_none());
        assert_eq!(decision(&core, pair).await.outcome, Some(Outcome::Undone));
    }

    /// Makes the next statement matching `when` on `table` fail, as a crash part-way would.
    async fn fail_on(core: &Core, table: &str, when: &str) {
        // runtime: a test-only trigger, the seam for a failure after the first side effect.
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE TRIGGER fail_here BEFORE UPDATE ON {table} WHEN {when}
             BEGIN SELECT RAISE(ABORT, 'injected'); END"
        )))
        .execute(&core.store.pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_replacement_that_fails_after_the_supersede_still_links_its_row() {
        let mut core = test_core().await;
        deciding(&mut core, "b_replaces_a", 0.95);
        let ids = disagreeing(&core).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;
        fail_on(&core, "artifact_pairs", "NEW.state = 'dismissed'").await;

        assert!(run(&core, &pair.to_string()).await.is_err());

        let row = core
            .store
            .open_action_on(&ids[0], Kind::Supersede)
            .await
            .unwrap()
            .expect("the supersede was written before the failure");
        let d = decision(&core, pair).await;
        assert_eq!(
            core.store.decision_action_ids(&d.id).await.unwrap(),
            vec![row.id],
            "an action done for a decision was left unlinked"
        );
        core.store
            .undo_action_on(
                &ids[0],
                Kind::Supersede,
                crate::store::actions::UndoneBy::Operator,
                "put back",
            )
            .await
            .unwrap();
        assert_eq!(decision(&core, pair).await.outcome, Some(Outcome::Undone));
    }

    #[tokio::test]
    async fn a_discard_that_fails_on_the_second_side_links_the_first() {
        let mut core = test_core().await;
        deciding(&mut core, "vacuous", 0.95);
        let ids = seed(
            &core,
            &[("notes/a.md", [1.0, 0.0]), ("notes/b.md", [0.99, 0.01])],
        )
        .await;
        let pid = queue_pair(&core, &ids[0], &ids[1]).await;
        let p = core.store.get_pair(pid).await.unwrap();
        fail_on(
            &core,
            "artifacts",
            &format!("NEW.status = 'deprecated' AND NEW.id = '{}'", p.b_id),
        )
        .await;

        assert!(run(&core, &pid.to_string()).await.is_err());

        let row = core
            .store
            .open_action_on(&p.a_id, Kind::Discard)
            .await
            .unwrap()
            .expect("the first side was retired before the failure");
        let d = decision(&core, pid).await;
        assert_eq!(
            core.store.decision_action_ids(&d.id).await.unwrap(),
            vec![row.id]
        );
        core.store
            .undo_action_on(
                &p.a_id,
                Kind::Discard,
                crate::store::actions::UndoneBy::Operator,
                "put back",
            )
            .await
            .unwrap();
        assert_eq!(decision(&core, pid).await.outcome, Some(Outcome::Undone));
    }

    #[tokio::test]
    async fn a_torn_pair_is_left_and_stays_pending() {
        let mut core = test_core().await;
        deciding(&mut core, "b_replaces_a", 0.7);
        let ids = disagreeing(&core).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();

        let d = decision(&core, pair).await;
        assert_eq!(
            (d.band, d.state, d.reason),
            (Band::Leave, State::Done, None)
        );
        assert!(core.store.recent_actions(10).await.unwrap().is_empty());
        assert_eq!(
            core.store.get_pair(pair).await.unwrap().state,
            PairState::Pending
        );
        assert!(superseded_by(&core, &ids[0]).await.is_none());
    }

    #[tokio::test]
    async fn a_sure_pick_whose_reversed_read_disagrees_is_left_instead_of_acting() {
        let mut core = test_core().await;
        core.decider = Arc::new(RuleDecider::new(rule(
            "b_replaces_a",
            0.99,
            Some("distinct"),
        )));
        let ids = disagreeing(&core).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();

        let d = decision(&core, pair).await;
        assert_eq!((d.band, d.state), (Band::Leave, State::Done));
        assert_eq!(d.reason.as_deref(), Some("order"));
        assert_eq!(d.swapped_agree, Some(false));
        assert!(superseded_by(&core, &ids[0]).await.is_none());
        assert_eq!(
            core.store.get_pair(pair).await.unwrap().state,
            PairState::Pending
        );
    }

    #[tokio::test]
    async fn a_weak_answer_is_left_and_not_asked_again_until_a_member_changes() {
        let mut core = test_core().await;
        let dec = deciding(&mut core, "distinct", 0.4);
        let ids = disagreeing(&core).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;
        let era = pair_era(&core);
        assert_eq!(core.store.pairs_to_judge(&era, 10).await.unwrap().len(), 1);

        run(&core, &pair.to_string()).await.unwrap();

        assert_eq!(decision(&core, pair).await.band, Band::Leave);
        assert_eq!(
            core.store.get_pair(pair).await.unwrap().state,
            PairState::Pending
        );
        for _ in 0..3 {
            assert!(
                core.store
                    .pairs_to_judge(&era, 10)
                    .await
                    .unwrap()
                    .is_empty()
            );
            run(&core, &pair.to_string()).await.unwrap();
        }
        assert_eq!(dec.calls(), 1, "an untouched pair was asked again");

        sqlx::query!(
            "UPDATE artifacts SET embed_rev = embed_rev + 1 WHERE id = ?",
            &ids[1]
        )
        .execute(&core.store.pool)
        .await
        .unwrap();
        let back = core.store.pairs_to_judge(&era, 10).await.unwrap();
        assert_eq!(back.len(), 1, "an edited member's pair was not asked again");
        assert_eq!(back[0].id, pair);
        run(&core, &pair.to_string()).await.unwrap();
        assert_eq!(dec.calls(), 2);
    }

    #[tokio::test]
    async fn a_new_era_asks_everything_again() {
        let mut core = test_core().await;
        deciding(&mut core, "distinct", 0.4);
        let ids = disagreeing(&core).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();

        assert!(
            core.store
                .pairs_to_judge(&pair_era(&core), 10)
                .await
                .unwrap()
                .is_empty()
        );
        let next = era("another-model", pair_relation().version);
        let back = core.store.pairs_to_judge(&next, 10).await.unwrap();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].id, pair);
    }

    #[tokio::test]
    async fn a_spent_budget_leaves_the_pair_pending_without_spending_the_judge() {
        // The daily cap: the decision is made once and waits; a later sweep applies it without a
        // second call.
        let mut core = test_core().await;
        let dec = deciding(&mut core, "b_replaces_a", 0.95);
        core.evolve.max_actions_per_day = 0;
        let ids = disagreeing(&core).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();

        assert_eq!(dec.calls(), 1, "the decision is made once");
        let d = decision(&core, pair).await;
        assert_eq!((d.band, d.state), (Band::Act, State::Waiting));
        assert_eq!(
            core.store.get_pair(pair).await.unwrap().state,
            PairState::Pending
        );
        assert!(
            superseded_by(&core, &ids[0]).await.is_none(),
            "a note was superseded though the day was spent"
        );
        run(&core, &pair.to_string()).await.unwrap();
        assert_eq!(dec.calls(), 1, "a waiting decision was asked again");

        core.evolve.max_actions_per_day = 20;
        let r = crate::jobs::decisions::run(&core).await.unwrap();
        assert_eq!(r.applied, 1);
        assert_eq!(dec.calls(), 1);
        assert_eq!(
            superseded_by(&core, &ids[0]).await.as_deref(),
            Some(ids[1].as_str())
        );
        assert_eq!(
            core.store.get_pair(pair).await.unwrap().state,
            PairState::Dismissed
        );
    }

    // ---- duplicates and the writer ----

    #[tokio::test]
    async fn a_sure_duplicate_asks_for_the_merge_and_writes_nothing_itself() {
        let mut core = test_core().await;
        let writer = Arc::new(ScriptedCompleter::new(vec![]));
        core.pair_synthesizer = Some(writer.clone());
        deciding(&mut core, "duplicate", 0.95);
        let ids = seed_titled(
            &core,
            &[
                ("Pool sizing", "sixteen connections", [1.0, 0.0]),
                ("Connections", "sixteen connections", [0.93, 0.37]),
            ],
        )
        .await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();

        let p = core.store.get_pair(pair).await.unwrap();
        assert!(p.synthesis_asked);
        assert_eq!(p.synthesis_by, Some(DecidedBy::Model));
        assert!(
            core.store
                .live_job(Stage::Merge, &pair.to_string())
                .await
                .unwrap(),
            "no writer unit was armed"
        );
        assert!(core.store.merged_artifacts(10).await.unwrap().is_empty());
        assert!(core.store.recent_actions(10).await.unwrap().is_empty());
        assert_eq!(writer.calls(), 0);
        let d = decision(&core, pair).await;
        assert_eq!((d.band, d.state), (Band::Act, State::Done));
        // The pair waits for the writer, not for another decision.
        assert!(
            core.store
                .pairs_to_judge(&pair_era(&core), 10)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn a_sure_duplicate_with_no_writer_is_left_and_the_pair_stays_pending() {
        let mut core = test_core().await;
        core.pair_synthesizer = None;
        deciding(&mut core, "duplicate", 0.95);
        let ids = disagreeing(&core).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();

        let d = decision(&core, pair).await;
        assert_eq!((d.band, d.state), (Band::Leave, State::Done));
        assert_eq!(d.reason.as_deref(), Some("no_writer"));
        let p = core.store.get_pair(pair).await.unwrap();
        assert_eq!((p.state, p.synthesis_asked), (PairState::Pending, false));
        assert!(core.store.recent_actions(10).await.unwrap().is_empty());
        // Left with a reason: the sweep finds nothing waiting, and the pair is not asked again.
        assert_eq!(crate::jobs::decisions::run(&core).await.unwrap().applied, 0);
        assert!(
            core.store
                .pairs_to_judge(&pair_era(&core), 10)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn leaving_both_records_whoever_it_was_done_for() {
        let core = test_core().await;
        let ids = seed(&core, &[("a", [1.0, 0.0]), ("b", [0.93, 0.37])]).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;
        core.store.ask_pair_synthesis(pair).await.unwrap();
        let row = core.store.get_pair(pair).await.unwrap();

        leave_both(&core, &row, "both stay", DecidedBy::Operator)
            .await
            .unwrap();

        let p = core.store.get_pair(pair).await.unwrap();
        assert_eq!(p.state, PairState::NoConflict);
        assert!(!p.synthesis_asked);
        assert_eq!(
            p.decided_by,
            Some(DecidedBy::Operator),
            "what a person's press came to was recorded as the model's decision"
        );
    }

    #[tokio::test]
    async fn a_waiting_act_on_a_pair_whose_members_moved_is_asked_again() {
        let mut core = test_core().await;
        deciding(&mut core, "b_replaces_a", 0.95);
        core.evolve.max_actions_per_day = 0;
        let ids = disagreeing(&core).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;
        run(&core, &pair.to_string()).await.unwrap();
        let d = decision(&core, pair).await;
        assert!(PairApplier.unchanged(&core, &d).await.unwrap());

        // One member goes into a merge: the row now names the merge, and the letters may swap.
        let merge = merged_from(&core, "Rust", "engram needs Rust.", &ids[..1]).await;
        core.store
            .repoint_open_pairs(&ids[..1], &merge)
            .await
            .unwrap();
        let moved = core.store.get_pair(pair).await.unwrap();
        assert!(moved.a_id == merge || moved.b_id == merge);

        assert!(
            !PairApplier.unchanged(&core, &d).await.unwrap(),
            "a judgement about two notes is applied to a third"
        );
        let back = core
            .store
            .pairs_to_judge(&pair_era(&core), 10)
            .await
            .unwrap();
        assert_eq!(back.len(), 1, "the moved pair is never judged again");
    }

    #[tokio::test]
    async fn a_moved_pair_is_judged_on_the_cosine_of_the_members_it_has_now() {
        let mut core = test_core().await;
        deciding(&mut core, "no_conflict", 0.95);
        let ids = disagreeing(&core).await;
        // Filed at the cosine of two other notes, before one of them was replaced.
        core.store
            .record_pair(&ids[0], &ids[1], 0.42)
            .await
            .unwrap();
        let pair = core
            .store
            .pair_between(&ids[0], &ids[1])
            .await
            .unwrap()
            .unwrap()
            .id;
        sqlx::query!("UPDATE artifact_pairs SET moved_at = 1 WHERE id = ?", pair)
            .execute(&core.store.pool)
            .await
            .unwrap();

        run(&core, &pair.to_string()).await.unwrap();

        let now = core.store.get_pair(pair).await.unwrap().score;
        assert!(
            (now - 0.93).abs() < 0.01,
            "{now}: the old pair's cosine still decides whether the base may act alone"
        );
    }

    #[tokio::test]
    async fn a_waiting_act_on_a_pair_that_changed_is_asked_again() {
        let mut core = test_core().await;
        deciding(&mut core, "b_replaces_a", 0.95);
        core.evolve.max_actions_per_day = 0;
        let ids = disagreeing(&core).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;
        run(&core, &pair.to_string()).await.unwrap();
        let d = decision(&core, pair).await;
        assert!(PairApplier.unchanged(&core, &d).await.unwrap());

        sqlx::query!(
            "UPDATE artifacts SET embed_rev = embed_rev + 1 WHERE id = ?",
            &ids[0]
        )
        .execute(&core.store.pool)
        .await
        .unwrap();
        assert!(!PairApplier.unchanged(&core, &d).await.unwrap());
        core.evolve.max_actions_per_day = 20;
        let r = crate::jobs::decisions::run(&core).await.unwrap();
        assert_eq!((r.applied, r.reasked), (0, 1));
        assert!(superseded_by(&core, &ids[0]).await.is_none());
        assert_eq!(
            core.store
                .pairs_to_judge(&pair_era(&core), 10)
                .await
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn the_dedupe_unit_no_longer_holds_for_generation_or_waits_out_the_cooldown() {
        use std::time::Duration;
        assert!(!Stage::GENERATORS.contains(&Stage::Dedupe));
        assert!(!Stage::Dedupe.calls_a_generator());
        let mut core = test_core().await;
        let dec = deciding(&mut core, "distinct", 0.95);
        core.gate = Arc::new(crate::infer::gate::InferenceGate::new(Duration::from_secs(
            600,
        )));
        core.gate.call_finished();
        let ids = disagreeing(&core).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;

        tokio::time::timeout(Duration::from_secs(10), run(&core, &pair.to_string()))
            .await
            .expect("the decision waited out the cooldown")
            .unwrap();

        assert_eq!(dec.calls(), 1);
    }

    #[tokio::test]
    async fn arming_stops_at_what_the_tick_has_left() {
        let mut core = test_core().await;
        core.decide_cfg.max_per_tick = 2;
        let ids = seed(
            &core,
            &[
                ("one", [1.0, 0.0]),
                ("two", [0.9, 0.1]),
                ("three", [0.8, 0.2]),
                ("four", [0.7, 0.3]),
                ("five", [0.6, 0.4]),
                ("six", [0.5, 0.5]),
            ],
        )
        .await;
        for w in ids.windows(2) {
            core.store.record_pair(&w[0], &w[1], 0.91).await.unwrap();
        }
        assert_eq!(
            core.store
                .pairs_by_state(PairState::Pending, 10)
                .await
                .unwrap()
                .len(),
            5
        );

        assert_eq!(
            crate::jobs::consolidate::arm_dedupe(&core).await.unwrap(),
            2
        );
    }

    // ---- the writer (Stage::Merge) is `merge_unit`'s; only the hand-off is the unit's ----

    #[tokio::test]
    async fn a_pair_awaiting_its_writer_is_not_the_decision_units_business() {
        let mut core = test_core().await;
        let dec = deciding(&mut core, "distinct", 0.95);
        let ids = disagreeing(&core).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;
        core.store.ask_pair_synthesis(pair).await.unwrap();

        run(&core, &pair.to_string()).await.unwrap();

        assert_eq!(dec.calls(), 0);
        let p = core.store.get_pair(pair).await.unwrap();
        assert!(p.synthesis_asked);
        assert_eq!(p.state, PairState::Pending);
    }

    // ---- the wide net: nothing below the review line acts alone ----

    /// A pair filed by similarity alone, below the review line.
    async fn queue_wide(core: &Core, a: &str, b: &str) -> i64 {
        core.store
            .record_pair_in(a, b, 0.74, Some(Net::Wide), None)
            .await
            .unwrap();
        core.store.pair_between(a, b).await.unwrap().unwrap().id
    }

    /// The decision on `pair` was sure and left because the pair may not be acted on alone.
    async fn left_restricted(core: &Core, pair: i64) -> Logged {
        let d = decision(core, pair).await;
        assert_eq!((d.band, d.state), (Band::Leave, State::Done));
        assert_eq!(d.reason.as_deref(), Some("restricted"));
        assert_eq!(
            core.store.get_pair(pair).await.unwrap().state,
            PairState::Pending
        );
        d
    }

    #[tokio::test]
    async fn a_sure_conflict_in_the_wide_net_opens_a_disagreement() {
        let mut core = test_core().await;
        deciding(&mut core, "conflict", 0.95);
        let ids = disagreeing(&core).await;
        let pair = queue_wide(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();

        assert_eq!(
            core.store.get_pair(pair).await.unwrap().state,
            PairState::Contradiction
        );
        let d = decision(&core, pair).await;
        assert_eq!((d.band, d.state), (Band::Act, State::Done));
        for id in &ids {
            assert!(core.store.get_artifact(id).await.unwrap().in_results());
        }
    }

    #[tokio::test]
    async fn a_sure_duplicate_in_the_wide_net_is_left_and_nothing_is_merged() {
        let mut core = test_core().await;
        core.pair_synthesizer = Some(Arc::new(ScriptedCompleter::new(vec![])));
        deciding(&mut core, "duplicate", 0.95);
        let ids = disagreeing(&core).await;
        let pair = queue_wide(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();

        left_restricted(&core, pair).await;
        assert!(!core.store.get_pair(pair).await.unwrap().synthesis_asked);
        assert!(
            !core
                .store
                .live_job(Stage::Merge, &pair.to_string())
                .await
                .unwrap()
        );
        assert!(core.store.merged_artifacts(10).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_sure_replacement_in_the_wide_net_is_left_and_nothing_is_superseded() {
        let mut core = test_core().await;
        deciding(&mut core, "b_replaces_a", 0.95);
        let ids = disagreeing(&core).await;
        let pair = queue_wide(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();

        left_restricted(&core, pair).await;
        for id in &ids {
            assert!(superseded_by(&core, id).await.is_none());
        }
        assert!(core.store.recent_actions(10).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_sure_vacuous_in_the_wide_net_is_left_and_nothing_is_discarded() {
        let mut core = test_core().await;
        deciding(&mut core, "vacuous", 0.95);
        let ids = disagreeing(&core).await;
        let pair = queue_wide(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();

        left_restricted(&core, pair).await;
        for id in &ids {
            assert_eq!(
                core.store.get_artifact(id).await.unwrap().status,
                ArtifactStatus::Active
            );
        }
    }

    #[tokio::test]
    async fn a_distinct_or_weak_answer_in_the_wide_net_is_recorded_and_left() {
        let mut core = test_core().await;
        deciding(&mut core, "distinct", 0.95);
        let ids = disagreeing(&core).await;
        let pair = queue_wide(&core, &ids[0], &ids[1]).await;
        run(&core, &pair.to_string()).await.unwrap();
        assert_eq!(
            core.store.get_pair(pair).await.unwrap().state,
            PairState::NoConflict
        );

        let mut core = test_core().await;
        deciding(&mut core, "duplicate", 0.4);
        let ids = disagreeing(&core).await;
        let pair = queue_wide(&core, &ids[0], &ids[1]).await;
        run(&core, &pair.to_string()).await.unwrap();
        assert_eq!(decision(&core, pair).await.band, Band::Leave);
        assert_eq!(
            core.store.get_pair(pair).await.unwrap().state,
            PairState::Pending
        );
    }

    #[tokio::test]
    async fn a_restricted_pair_that_was_left_stays_pending_and_is_not_asked_again() {
        let mut core = test_core().await;
        core.pair_synthesizer = Some(Arc::new(ScriptedCompleter::new(vec![])));
        deciding(&mut core, "duplicate", 0.95);
        let ids = disagreeing(&core).await;
        let pair = queue_wide(&core, &ids[0], &ids[1]).await;
        run(&core, &pair.to_string()).await.unwrap();
        left_restricted(&core, pair).await;
        // Nothing waits and nothing asks the pair again.
        assert_eq!(crate::jobs::decisions::run(&core).await.unwrap().applied, 0);
        assert!(
            core.store
                .pairs_to_judge(&pair_era(&core), 10)
                .await
                .unwrap()
                .is_empty()
        );
        let p = core.store.get_pair(pair).await.unwrap();
        assert_eq!((p.state, p.synthesis_asked), (PairState::Pending, false));
        assert!(core.store.merged_artifacts(10).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_pair_a_judged_decision_queued_is_judged_below_scan_min_and_left() {
        let mut core = test_core().await;
        deciding(&mut core, "b_replaces_a", 0.95);
        let ids = disagreeing(&core).await;
        core.store
            .record_pair_in(
                &ids[0],
                &ids[1],
                0.0,
                Some(Net::Decide),
                Some(crate::core::decide::verdict::PAIR_DETAIL),
            )
            .await
            .unwrap();
        let queued = core
            .store
            .pairs_to_judge(&pair_era(&core), 10)
            .await
            .unwrap();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].net, Some(Net::Decide));
        let pair = queued[0].id;

        run(&core, &pair.to_string()).await.unwrap();

        left_restricted(&core, pair).await;
        assert!(superseded_by(&core, &ids[0]).await.is_none());
    }

    #[tokio::test]
    async fn a_pair_handed_over_from_a_link_still_acts_alone() {
        let mut core = test_core().await;
        deciding(&mut core, "b_replaces_a", 0.95);
        let ids = disagreeing(&core).await;
        core.store
            .record_pair_with_detail(&ids[0], &ids[1], 0.0, "link")
            .await
            .unwrap();
        let p = core
            .store
            .pair_between(&ids[0], &ids[1])
            .await
            .unwrap()
            .unwrap();
        assert!(!restricted(&p, 0.88));

        run(&core, &p.id.to_string()).await.unwrap();

        assert_eq!(
            superseded_by(&core, &p.a_id).await.as_deref(),
            Some(p.b_id.as_str())
        );
    }

    #[tokio::test]
    async fn a_plain_pair_below_the_live_review_line_is_left_not_acted() {
        let mut core = test_core().await;
        deciding(&mut core, "b_replaces_a", 0.95);
        let ids = disagreeing(&core).await;
        core.store
            .record_pair(&ids[0], &ids[1], 0.86)
            .await
            .unwrap();
        let p = core
            .store
            .pair_between(&ids[0], &ids[1])
            .await
            .unwrap()
            .unwrap();
        assert!(restricted(&p, 0.88));
        assert!(!restricted(&p, 0.84), "the live line, not the file's");

        run(&core, &p.id.to_string()).await.unwrap();

        left_restricted(&core, p.id).await;
        assert!(superseded_by(&core, &ids[0]).await.is_none());
    }

    #[tokio::test]
    async fn the_model_never_acts_on_a_restricted_pair_through_the_applier() {
        // Defence in depth: an act that waited while its pair became restricted is not carried out.
        for pick in ["b_replaces_a", "a_replaces_b", "vacuous", "duplicate"] {
            let mut core = test_core().await;
            core.pair_synthesizer = Some(Arc::new(ScriptedCompleter::new(vec![])));
            deciding(&mut core, pick, 0.95);
            core.evolve.max_actions_per_day = 0;
            let ids = disagreeing(&core).await;
            let pair = queue_pair(&core, &ids[0], &ids[1]).await;
            run(&core, &pair.to_string()).await.unwrap();
            let d = decision(&core, pair).await;
            assert_eq!((d.band, d.state), (Band::Act, State::Waiting), "{pick}");
            core.store
                .restrict_pending_pair(&ids[0], &ids[1], Net::Decide)
                .await
                .unwrap();
            core.evolve.max_actions_per_day = 20;

            let d = crate::core::judging::settle(&core, d).await.unwrap();

            assert_eq!(
                (d.state, d.reason.as_deref()),
                (State::Done, Some("changed")),
                "{pick}"
            );
            let p = core.store.get_pair(pair).await.unwrap();
            assert_eq!(p.state, PairState::Pending, "{pick}");
            assert!(!p.synthesis_asked, "{pick}");
            for id in &ids {
                let c = core.store.get_artifact(id).await.unwrap();
                assert!(c.in_results() && c.superseded_by.is_none(), "{pick}");
            }
            assert!(
                core.store.recent_actions(10).await.unwrap().is_empty(),
                "{pick}"
            );
            // Put back to be asked again, where it is left as restricted.
            assert_eq!(
                core.store
                    .pairs_to_judge(&pair_era(&core), 10)
                    .await
                    .unwrap()
                    .len(),
                1,
                "{pick}"
            );
        }
    }

    #[tokio::test]
    async fn the_model_does_not_act_on_a_pair_asked_for_writing_since() {
        let mut core = test_core().await;
        deciding(&mut core, "b_replaces_a", 0.95);
        core.evolve.max_actions_per_day = 0;
        let ids = disagreeing(&core).await;
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;
        run(&core, &pair.to_string()).await.unwrap();
        let d = decision(&core, pair).await;
        assert!(core.store.ask_pair_synthesis(pair).await.unwrap());

        let rows = PairApplier.apply(&core, &d, "b_replaces_a").await.unwrap();

        assert!(rows.is_empty());
        for id in &ids {
            assert!(
                superseded_by(&core, id).await.is_none(),
                "a note was retired under a merge a person asked for"
            );
        }
        let p = core.store.get_pair(pair).await.unwrap();
        assert!(p.synthesis_asked, "the person's ask was lost");
        assert_eq!(p.state, PairState::Pending);
    }

    // ---- what a decision may still do to a pair that moved on without it ----

    /// A sure `b_replaces_a` held by the daily cap: the pair is pending and the act waits.
    async fn a_waiting_act(core: &mut Core) -> (Vec<String>, i64, Logged) {
        deciding(core, "b_replaces_a", 0.95);
        core.evolve.max_actions_per_day = 0;
        let ids = disagreeing(core).await;
        let pair = queue_pair(core, &ids[0], &ids[1]).await;
        run(core, &pair.to_string()).await.unwrap();
        let d = decision(core, pair).await;
        assert_eq!((d.band, d.state), (Band::Act, State::Waiting));
        (ids, pair, d)
    }

    #[tokio::test]
    async fn a_pair_settled_or_asked_for_writing_since_is_no_longer_what_was_asked_about() {
        let mut core = test_core().await;
        let (_ids, pair, d) = a_waiting_act(&mut core).await;
        assert!(PairApplier.unchanged(&core, &d).await.unwrap());

        core.store.ask_pair_synthesis(pair).await.unwrap();
        assert!(
            !PairApplier.unchanged(&core, &d).await.unwrap(),
            "a pair asked for writing is still this decision's to carry out"
        );
        core.store.clear_pair_synthesis(pair).await.unwrap();
        assert!(PairApplier.unchanged(&core, &d).await.unwrap());

        core.store
            .set_pair_state(pair, PairState::NoConflict, None, DecidedBy::Operator)
            .await
            .unwrap();
        assert!(
            !PairApplier.unchanged(&core, &d).await.unwrap(),
            "a pair a person settled is still this decision's to carry out"
        );
    }

    #[tokio::test]
    async fn a_waiting_act_leaves_a_pair_a_person_merged_since_exactly_as_it_is() {
        let mut core = test_core().await;
        let (ids, pair, d) = a_waiting_act(&mut core).await;
        // A person asked for the merge meanwhile and it was written.
        let merged = merged_from(&core, "Rust", "engram needs Rust 1.30.0 to build.", &ids).await;
        core.store
            .set_pair_merged(pair, &merged, Some("theirs"), DecidedBy::Operator)
            .await
            .unwrap();
        core.evolve.max_actions_per_day = 20;

        crate::jobs::decisions::run(&core).await.unwrap();
        PairApplier.reopen(&core, &d).await.unwrap();

        let p = core.store.get_pair(pair).await.unwrap();
        assert_eq!(
            p.state,
            PairState::NoConflict,
            "a settled pair was reopened"
        );
        assert_eq!(
            p.merged_into.as_deref(),
            Some(merged.as_str()),
            "undoing the merge would no longer find its pair"
        );
        assert_eq!(p.decided_by, Some(DecidedBy::Operator));
        assert_eq!(p.detail.as_deref(), Some("theirs"));
        assert!(
            core.store
                .pairs_to_judge(&pair_era(&core), 10)
                .await
                .unwrap()
                .is_empty(),
            "a pair a person merged went back to the model"
        );
        for id in &ids {
            assert!(superseded_by(&core, id).await.is_none());
        }
    }

    #[tokio::test]
    async fn a_pending_pair_is_put_back_fresh_and_someone_elses_ask_is_left_standing() {
        let mut core = test_core().await;
        let (_ids, pair, d) = a_waiting_act(&mut core).await;
        core.store.record_unreadable_judgement(pair).await.unwrap();

        PairApplier.reopen(&core, &d).await.unwrap();

        let p = core.store.get_pair(pair).await.unwrap();
        assert_eq!(
            (p.state, p.judge_attempts, p.judge_unreadable),
            (PairState::Pending, 0, 0),
            "a pair asked again does not start from nothing"
        );

        // A person asks for the merge; the decision that never asked for it may not drop that.
        core.store.ask_pair_synthesis(pair).await.unwrap();
        PairApplier.reopen(&core, &d).await.unwrap();
        let p = core.store.get_pair(pair).await.unwrap();
        assert!(p.synthesis_asked, "a person's ask was dropped");
        assert_eq!(p.synthesis_by, Some(DecidedBy::Operator));
    }

    #[tokio::test]
    async fn a_sure_pick_never_hides_a_note_marked_keep_as_written() {
        // The marked note is the one each pick would hide.
        for (pick, marked) in [("b_replaces_a", 0), ("vacuous", 1), ("duplicate", 0)] {
            let mut core = test_core().await;
            core.pair_synthesizer = Some(Arc::new(ScriptedCompleter::new(vec![])));
            let dec = deciding(&mut core, pick, 0.95);
            let ids = disagreeing(&core).await;
            core.store.set_protected(&ids[marked], true).await.unwrap();
            let pair = queue_pair(&core, &ids[0], &ids[1]).await;

            run(&core, &pair.to_string()).await.unwrap();

            for id in &ids {
                let c = core.store.get_artifact(id).await.unwrap();
                assert!(c.in_results(), "{pick} hid a note");
            }
            let p = core.store.get_pair(pair).await.unwrap();
            assert_eq!(p.state, PairState::NoConflict, "{pick}");
            assert_eq!(p.detail.as_deref(), Some(PROTECTED), "{pick}");
            assert!(!p.synthesis_asked, "{pick} asked for a merge");
            assert!(
                core.store.recent_actions(10).await.unwrap().is_empty(),
                "{pick} journaled an act"
            );
            // Settled: the pair is not asked about again.
            let calls = dec.calls();
            run(&core, &pair.to_string()).await.unwrap();
            assert_eq!(dec.calls(), calls);
        }
    }

    #[tokio::test]
    async fn a_replacement_that_keeps_the_marked_note_still_happens() {
        let mut core = test_core().await;
        deciding(&mut core, "b_replaces_a", 0.95);
        let ids = disagreeing(&core).await;
        core.store.set_protected(&ids[1], true).await.unwrap();
        let pair = queue_pair(&core, &ids[0], &ids[1]).await;

        run(&core, &pair.to_string()).await.unwrap();

        assert_eq!(
            superseded_by(&core, &ids[0]).await.as_deref(),
            Some(ids[1].as_str()),
            "the mark is on the survivor, which nothing hides"
        );
    }

    /// One reminder on the note, ticked off: the last one retires its source.
    pub(crate) async fn finish(core: &Core, artifact: &str) -> String {
        use crate::store::moments::{Kind as Moment, NewMoment, Source};
        let id = core
            .store
            .insert_moment(&NewMoment {
                artifact_id: artifact.to_string(),
                kind: Moment::Due,
                at: None,
                tz: "UTC".into(),
                rule: None,
                source: Source::Classified,
                span: None,
                series_id: None,
            })
            .await
            .unwrap();
        assert!(core.complete_moment(&id).await.unwrap());
        id
    }

    const SAME: [&str; 2] = [
        "engram needs Rust 1.30.0 to build.",
        "To build engram, Rust 1.30.0 is needed.",
    ];

    /// Two notes of one captured text each, their pair queued; `finished` had their reminder
    /// ticked off. The second is the newer one.
    async fn two_captures(
        core: &Core,
        texts: [&str; 2],
        finished: [bool; 2],
    ) -> ([String; 2], i64) {
        let mut ids = Vec::new();
        for (i, text) in texts.into_iter().enumerate() {
            let v = [[1.0, 0.0], [0.93, 0.37]][i];
            let id = crate::jobs::consolidate::tests::seed_rows(core, text, &[(None, text, v)])
                .await
                .remove(0);
            let at = 100 + i as i64;
            sqlx::query!("UPDATE artifacts SET created_at = ? WHERE id = ?", at, id)
                .execute(&core.store.pool)
                .await
                .unwrap();
            if finished[i] {
                finish(core, &id).await;
            }
            ids.push(id);
        }
        let pair = queue_pair(core, &ids[0], &ids[1]).await;
        ([ids.remove(0), ids.remove(0)], pair)
    }

    async fn hides(core: &Core, pair: i64, obsolete: &str) -> &'static str {
        if core.store.get_pair(pair).await.unwrap().a_id == obsolete {
            "b_replaces_a"
        } else {
            "a_replaces_b"
        }
    }

    #[tokio::test]
    async fn of_two_that_say_the_same_the_finished_one_is_hidden() {
        for done in [0, 1] {
            let mut core = test_core().await;
            deciding(&mut core, "duplicate", 0.95);
            let (ids, pair) = two_captures(&core, SAME, [done == 0, done == 1]).await;
            // The mark is on the note that stays, which nothing touches.
            core.store
                .set_protected(&ids[1 - done], true)
                .await
                .unwrap();

            run(&core, &pair.to_string()).await.unwrap();

            assert_eq!(
                superseded_by(&core, &ids[done]).await.as_deref(),
                Some(ids[1 - done].as_str())
            );
            let p = core.store.get_pair(pair).await.unwrap();
            assert_eq!(p.state, PairState::Dismissed);
            assert!(!p.synthesis_asked, "no merge is needed");
            assert!(
                core.store
                    .open_action_on(&ids[done], Kind::Supersede)
                    .await
                    .unwrap()
                    .is_some()
            );
        }
    }

    #[tokio::test]
    async fn two_finished_or_two_open_notes_are_merged_as_before() {
        for finished in [true, false] {
            let mut core = test_core().await;
            core.pair_synthesizer = Some(Arc::new(ScriptedCompleter::new(vec![])));
            deciding(&mut core, "duplicate", 0.95);
            let (_, pair) = two_captures(&core, SAME, [finished; 2]).await;
            run(&core, &pair.to_string()).await.unwrap();
            assert!(core.store.get_pair(pair).await.unwrap().synthesis_asked);
        }
    }

    #[tokio::test]
    async fn a_finished_note_that_is_the_newer_statement_still_replaces_the_older() {
        let mut core = test_core().await;
        let (ids, pair) = two_captures(&core, SAME, [false, true]).await;
        let pick = hides(&core, pair, &ids[0]).await;
        deciding(&mut core, pick, 0.95);
        run(&core, &pair.to_string()).await.unwrap();
        assert_eq!(
            superseded_by(&core, &ids[0]).await.as_deref(),
            Some(ids[1].as_str())
        );
    }

    #[tokio::test]
    async fn a_finished_note_that_is_the_newer_is_not_replaced_by_the_older() {
        let mut core = test_core().await;
        let (ids, pair) = two_captures(&core, SAME, [false, true]).await;
        let pick = hides(&core, pair, &ids[1]).await;
        deciding(&mut core, pick, 0.95);
        run(&core, &pair.to_string()).await.unwrap();
        for id in &ids {
            assert!(core.store.get_artifact(id).await.unwrap().in_results());
        }
        assert_eq!(
            core.store.get_pair(pair).await.unwrap().state,
            PairState::Contradiction
        );
    }

    #[tokio::test]
    async fn a_finished_note_that_says_more_goes_the_way_of_any_duplicate() {
        // A number, a command.
        for more in [
            "engram needs Rust 1.30.0 to build, and 16 GB.",
            "engram needs Rust 1.30.0 to build: `cargo build --release`.",
        ] {
            for done in [0, 1] {
                let mut texts = [SAME[0]; 2];
                texts[done] = more;
                let mut core = test_core().await;
                core.pair_synthesizer = Some(Arc::new(ScriptedCompleter::new(vec![])));
                deciding(&mut core, "duplicate", 0.95);
                let (ids, pair) = two_captures(&core, texts, [done == 0, done == 1]).await;
                run(&core, &pair.to_string()).await.unwrap();
                for id in &ids {
                    assert!(core.store.get_artifact(id).await.unwrap().in_results());
                }
                assert!(core.store.get_pair(pair).await.unwrap().synthesis_asked);
                // The writer is reached, not sent round again.
                let _ = crate::jobs::merge_unit::run(&core, &pair.to_string()).await;
                assert!(core.store.get_pair(pair).await.unwrap().synthesis_asked);
            }
        }
    }

    #[tokio::test]
    async fn another_note_of_the_same_capture_is_not_finished() {
        let mut core = test_core().await;
        core.pair_synthesizer = Some(Arc::new(ScriptedCompleter::new(vec![])));
        deciding(&mut core, "duplicate", 0.95);
        let two = crate::jobs::consolidate::tests::seed_rows(
            &core,
            "one capture",
            &[
                (None, "Order the part.", [0.0, 1.0]),
                (None, SAME[0], [1.0, 0.0]),
            ],
        )
        .await;
        finish(&core, &two[0]).await;
        let other = crate::jobs::consolidate::tests::seed_rows(
            &core,
            "another",
            &[(None, SAME[1], [0.93, 0.37])],
        )
        .await
        .remove(0);
        let pair = queue_pair(&core, &two[1], &other).await;
        run(&core, &pair.to_string()).await.unwrap();
        assert!(core.store.get_artifact(&two[1]).await.unwrap().in_results());
        assert!(core.store.get_pair(pair).await.unwrap().synthesis_asked);
    }

    #[tokio::test]
    async fn opening_one_again_leaves_a_sibling_replaced_since() {
        let mut core = test_core().await;
        let old = ["Order the part.", "The wifi password is fern."];
        let new = ["Order the part.", "The wifi password is moss."];
        let rows = |t: [&'static str; 2]| t.map(|t| (None, t, [1.0, 0.0]));
        let mine = crate::jobs::consolidate::tests::seed_rows(&core, "a capture", &rows(old)).await;
        let theirs = crate::jobs::consolidate::tests::seed_rows(&core, "newer", &rows(new)).await;
        let reminder = finish(&core, &mine[0]).await;
        let own = queue_pair(&core, &mine[0], &theirs[0]).await;
        deciding(&mut core, "duplicate", 0.95);
        run(&core, &own.to_string()).await.unwrap();
        let sibling = queue_pair(&core, &mine[1], &theirs[1]).await;
        let pick = hides(&core, sibling, &mine[1]).await;
        deciding(&mut core, pick, 0.95);
        run(&core, &sibling.to_string()).await.unwrap();
        for id in &mine {
            assert!(!core.store.get_artifact(id).await.unwrap().in_results());
        }

        core.uncomplete_moment(&reminder).await.unwrap();
        assert!(
            core.store
                .get_artifact(&mine[0])
                .await
                .unwrap()
                .in_results()
        );
        assert_eq!(
            superseded_by(&core, &mine[1]).await.as_deref(),
            Some(theirs[1].as_str())
        );
        assert!(
            core.store
                .open_action_on(&mine[1], Kind::Supersede)
                .await
                .unwrap()
                .is_some()
        );
    }

    #[tokio::test]
    async fn a_note_covers_another_by_whole_numbers_and_commands() {
        let core = test_core().await;
        for (kept, hidden, covered) in [
            ("Buy 12 pots.", "Buy 2 pots.", false),
            ("Buy 2 pots, or 12.", "Pots to buy: 2", true),
            ("Rust 1.30.01 is needed.", "Rust 1.30.0 is needed.", false),
            ("Rust 1.30.0 is needed.", "Needs Rust (1.30.0).", true),
            ("It takes 116GB.", "It takes 16GB.", false),
            ("Run `rm -r /mnt/ab`.", "Run `rm -r /mnt/a`.", false),
            (
                "First run `rm -r /mnt/a` there.",
                "Run `rm -r /mnt/a`.",
                true,
            ),
        ] {
            let ids = seed(&core, &[(kept, [1.0, 0.0]), (hidden, [0.0, 1.0])]).await;
            let k = core.store.get_artifact(&ids[0]).await.unwrap();
            let h = core.store.get_artifact(&ids[1]).await.unwrap();
            assert_eq!(covers(&k, &h), covered, "{kept} / {hidden}");
        }
    }

    #[tokio::test]
    async fn opening_one_again_leaves_what_a_person_hid_of_its_source() {
        let core = test_core().await;
        let rows = [
            (None, "Order the part.", [1.0, 0.0]),
            (None, "Call the workshop.", [1.0, 0.0]),
        ];
        let mine = crate::jobs::consolidate::tests::seed_rows(&core, "a capture", &rows).await;
        let theirs = crate::jobs::consolidate::tests::seed_rows(&core, "others", &rows).await;
        let first = finish(&core, &mine[0]).await;
        let id = queue_pair(&core, &mine[1], &theirs[1]).await;
        let pair = core.store.get_pair(id).await.unwrap();
        core.supersede_with(
            &mine[1],
            &theirs[1],
            Some(decided(
                action(Kind::Supersede, &pair, &mine[1], Some(&theirs[1]), None),
                DecidedBy::Operator,
                None,
            )),
        )
        .await
        .unwrap();
        core.uncomplete_moment(&first).await.unwrap();
        assert!(
            !core
                .store
                .get_artifact(&mine[1])
                .await
                .unwrap()
                .in_results()
        );
    }

    #[tokio::test]
    async fn a_finished_note_stays_where_it_is_marked_or_the_pair_may_not_act() {
        for marked in [true, false] {
            let mut core = test_core().await;
            deciding(&mut core, "duplicate", 0.95);
            let (ids, pair) = two_captures(&core, SAME, [true, false]).await;
            if marked {
                core.store.set_protected(&ids[0], true).await.unwrap();
            } else {
                sqlx::query!("UPDATE artifact_pairs SET net = 'wide' WHERE id = ?", pair)
                    .execute(&core.store.pool)
                    .await
                    .unwrap();
            }
            run(&core, &pair.to_string()).await.unwrap();
            for id in &ids {
                assert!(core.store.get_artifact(id).await.unwrap().in_results());
            }
        }
    }

    #[tokio::test]
    async fn a_retired_note_with_a_reminder_still_open_is_not_finished() {
        use crate::store::moments::{Kind as Moment, NewMoment, Source};
        let mut core = test_core().await;
        core.pair_synthesizer = Some(Arc::new(ScriptedCompleter::new(vec![])));
        deciding(&mut core, "duplicate", 0.95);
        let (ids, pair) = two_captures(&core, SAME, [true, false]).await;
        core.store
            .insert_moment(&NewMoment {
                artifact_id: ids[0].clone(),
                kind: Moment::Due,
                at: None,
                tz: "UTC".into(),
                rule: None,
                source: Source::Set,
                span: None,
                series_id: None,
            })
            .await
            .unwrap();
        run(&core, &pair.to_string()).await.unwrap();
        assert!(core.store.get_artifact(&ids[0]).await.unwrap().in_results());
        assert!(core.store.get_pair(pair).await.unwrap().synthesis_asked);
    }

    #[tokio::test]
    async fn a_merge_asked_for_before_one_was_finished_is_asked_about_again() {
        let mut core = test_core().await;
        core.pair_synthesizer = Some(Arc::new(ScriptedCompleter::new(vec![])));
        deciding(&mut core, "duplicate", 0.95);
        let (ids, pair) = two_captures(&core, SAME, [false, false]).await;
        run(&core, &pair.to_string()).await.unwrap();
        assert!(core.store.get_pair(pair).await.unwrap().synthesis_asked);

        finish(&core, &ids[0]).await;
        crate::jobs::merge_unit::run(&core, &pair.to_string())
            .await
            .unwrap();
        assert!(!core.store.get_pair(pair).await.unwrap().synthesis_asked);
        run(&core, &pair.to_string()).await.unwrap();
        assert_eq!(
            superseded_by(&core, &ids[0]).await.as_deref(),
            Some(ids[1].as_str())
        );
    }

    #[tokio::test]
    async fn opening_a_reminder_again_shows_the_note_the_base_hid() {
        use crate::store::moments::{Kind as Moment, NewMoment, Source};
        // Hidden behind the other note, or retired with it.
        for pick in ["duplicate", "vacuous"] {
            let mut core = test_core().await;
            deciding(&mut core, pick, 0.95);
            let (ids, pair) = two_captures(&core, SAME, [false, false]).await;
            let moment = core
                .store
                .insert_moment(&NewMoment {
                    artifact_id: ids[0].clone(),
                    kind: Moment::Due,
                    at: None,
                    tz: "UTC".into(),
                    rule: None,
                    source: Source::Classified,
                    span: None,
                    series_id: None,
                })
                .await
                .unwrap();
            assert!(core.complete_moment(&moment).await.unwrap());
            run(&core, &pair.to_string()).await.unwrap();
            assert!(!core.store.get_artifact(&ids[0]).await.unwrap().in_results());

            core.uncomplete_moment(&moment).await.unwrap();
            assert!(
                core.store.get_artifact(&ids[0]).await.unwrap().in_results(),
                "{pick}"
            );
            for kind in [Kind::Supersede, Kind::Discard] {
                assert!(
                    core.store
                        .open_action_on(&ids[0], kind)
                        .await
                        .unwrap()
                        .is_none()
                );
            }
        }
    }
}
