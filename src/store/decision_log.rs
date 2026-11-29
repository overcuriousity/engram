//! The record of every background decision: what was asked, what came back, the band, what became of it.

use super::{Store, new_id, now};
use crate::core::judging::band::{Band, Thresholds, era};
use crate::error::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Waiting,
    Done,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Waiting => "waiting",
            State::Done => "done",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "waiting" => State::Waiting,
            "done" => State::Done,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Kept,
    Undone,
    Confirmed,
    Corrected,
    Refused,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Kept => "kept",
            Outcome::Undone => "undone",
            Outcome::Confirmed => "confirmed",
            Outcome::Corrected => "corrected",
            Outcome::Refused => "refused",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "kept" => Outcome::Kept,
            "undone" => Outcome::Undone,
            "confirmed" => Outcome::Confirmed,
            "corrected" => Outcome::Corrected,
            "refused" => Outcome::Refused,
            _ => return None,
        })
    }
}

fn parse_band(s: &str) -> Option<Band> {
    Some(match s {
        "act" => Band::Act,
        "leave" => Band::Leave,
        _ => return None,
    })
}

#[derive(Debug, Clone)]
pub struct NewLogged {
    pub question_id: String,
    pub question_version: u32,
    pub model: String,
    pub subject_kind: &'static str,
    pub subject_a: String,
    pub subject_b: Option<String>,
    pub rev_a: Option<i64>,
    pub rev_b: Option<i64>,
    pub answer: String,
    pub top: f64,
    pub pick: String,
    pub swapped_agree: Option<bool>,
    pub band: Band,
    pub reason: Option<String>,
    pub state: State,
}

#[derive(Debug, Clone)]
pub struct Logged {
    pub id: String,
    pub question_id: String,
    pub question_version: i64,
    pub model: String,
    pub era: String,
    pub subject_kind: String,
    pub subject_a: String,
    pub subject_b: Option<String>,
    pub rev_a: Option<i64>,
    pub rev_b: Option<i64>,
    pub answer: String,
    pub top: f64,
    pub pick: String,
    pub swapped_agree: Option<bool>,
    pub band: Band,
    pub reason: Option<String>,
    pub state: State,
    pub outcome: Option<Outcome>,
    pub outcome_at: Option<i64>,
    pub answered_pick: Option<String>,
    pub decided_at: i64,
}

struct Row {
    id: String,
    question_id: String,
    question_version: i64,
    model: String,
    era: String,
    subject_kind: String,
    subject_a: String,
    subject_b: Option<String>,
    rev_a: Option<i64>,
    rev_b: Option<i64>,
    answer: String,
    top: f64,
    pick: String,
    swapped_agree: Option<i64>,
    band: String,
    reason: Option<String>,
    state: String,
    outcome: Option<String>,
    outcome_at: Option<i64>,
    answered_pick: Option<String>,
    decided_at: i64,
}

impl Row {
    fn read(self) -> Result<Logged> {
        let bad = |what: &str, v: &str| {
            crate::error::Error::Store(format!("decision {}: bad {what} {v:?}", self.id))
        };
        Ok(Logged {
            band: parse_band(&self.band).ok_or_else(|| bad("band", &self.band))?,
            state: State::parse(&self.state).ok_or_else(|| bad("state", &self.state))?,
            outcome: match &self.outcome {
                None => None,
                Some(o) => Some(Outcome::parse(o).ok_or_else(|| bad("outcome", o))?),
            },
            swapped_agree: self.swapped_agree.map(|v| v != 0),
            id: self.id,
            question_id: self.question_id,
            question_version: self.question_version,
            model: self.model,
            era: self.era,
            subject_kind: self.subject_kind,
            subject_a: self.subject_a,
            subject_b: self.subject_b,
            rev_a: self.rev_a,
            rev_b: self.rev_b,
            answer: self.answer,
            top: self.top,
            pick: self.pick,
            reason: self.reason,
            outcome_at: self.outcome_at,
            answered_pick: self.answered_pick,
            decided_at: self.decided_at,
        })
    }
}

#[derive(Debug, Clone)]
pub struct ThresholdMove {
    pub question_id: String,
    pub era: String,
    pub act_at: f64,
    pub ask_at: f64,
    pub reason: String,
    pub moved_at: i64,
}

/// What a question's line rests on since it last moved, in one era.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ActRecord {
    /// Model acts whose window closed or that were undone, and rows a person once answered.
    pub acted: usize,
    /// Of those, undone acts, corrected answers, and answers whose action was undone since.
    pub undone: usize,
    /// Reads left a step or less under the line whose swapped read did not disagree: what a
    /// lower line would act on. Not one left for a reason no line changes.
    pub near_misses: usize,
}

/// One column list for every read of a whole row, checked at compile time: `tail` is a literal.
macro_rules! logged_rows {
    ($tail:tt $(, $arg:expr)* $(,)?) => {
        sqlx::query_as!(
            Row,
            r#"SELECT id AS "id!", question_id, question_version, model, era, subject_kind,
                      subject_a, subject_b, rev_a, rev_b, answer, top, pick, swapped_agree, band,
                      reason, state, outcome, outcome_at, answered_pick, decided_at
                 FROM decisions "#
                + $tail,
            $($arg),*
        )
    };
}

fn read_all(rows: Vec<Row>) -> Result<Vec<Logged>> {
    rows.into_iter().map(Row::read).collect()
}

impl Store {
    pub async fn log_decision(&self, d: &NewLogged) -> Result<String> {
        let id = new_id();
        let era = era(&d.model, d.question_version);
        sqlx::query!(
            "INSERT INTO decisions
               (id, question_id, question_version, model, era, subject_kind, subject_a, subject_b,
                rev_a, rev_b, answer, top, pick, swapped_agree, band, reason, state, decided_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            id,
            d.question_id,
            d.question_version,
            d.model,
            era,
            d.subject_kind,
            d.subject_a,
            d.subject_b,
            d.rev_a,
            d.rev_b,
            d.answer,
            d.top,
            d.pick,
            d.swapped_agree,
            d.band.as_str(),
            d.reason,
            d.state.as_str(),
            now()
        )
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    pub async fn logged(&self, id: &str) -> Result<Option<Logged>> {
        logged_rows!("WHERE id = ?", id)
            .fetch_optional(&self.pool)
            .await?
            .map(Row::read)
            .transpose()
    }

    /// The newest decision on these subjects in this era, if any.
    pub async fn last_logged(
        &self,
        question_id: &str,
        subject_a: &str,
        subject_b: Option<&str>,
        era: &str,
    ) -> Result<Option<Logged>> {
        // `IS` so that a missing second subject matches a missing one.
        logged_rows!(
            "WHERE question_id = ? AND subject_a = ? AND subject_b IS ? AND era = ?
              ORDER BY decided_at DESC, id DESC LIMIT 1",
            question_id,
            subject_a,
            subject_b,
            era
        )
        .fetch_optional(&self.pool)
        .await?
        .map(Row::read)
        .transpose()
    }

    /// False: it was no longer `from`.
    pub async fn set_decision_state(&self, id: &str, from: State, to: State) -> Result<bool> {
        Ok(sqlx::query!(
            "UPDATE decisions SET state = ? WHERE id = ? AND state = ?",
            to.as_str(),
            id,
            from.as_str()
        )
        .execute(&self.pool)
        .await?
        .rows_affected()
            == 1)
    }

    pub async fn set_decision_outcome(
        &self,
        id: &str,
        outcome: Outcome,
        answered_pick: Option<&str>,
    ) -> Result<()> {
        sqlx::query!(
            "UPDATE decisions SET outcome = ?, outcome_at = ?, answered_pick = COALESCE(?, answered_pick)
              WHERE id = ?",
            outcome.as_str(),
            now(),
            answered_pick,
            id
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn link_decision_actions(&self, id: &str, action_ids: &[String]) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        for a in action_ids {
            sqlx::query!(
                "INSERT OR IGNORE INTO decision_actions (decision_id, action_id) VALUES (?, ?)",
                id,
                a
            )
            .execute(&mut *tx)
            .await?;
        }
        Ok(tx.commit().await?)
    }

    /// The journal rows a decision wrote.
    pub async fn decision_action_ids(&self, id: &str) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar!(
            "SELECT action_id FROM decision_actions WHERE decision_id = ? ORDER BY action_id",
            id
        )
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn set_decision_reason(&self, id: &str, reason: &str) -> Result<()> {
        sqlx::query!("UPDATE decisions SET reason = ? WHERE id = ?", reason, id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// A read the stage that asked added before settling; only probabilities and picks, no text.
    pub async fn set_decision_answer(&self, id: &str, answer: &str) -> Result<()> {
        sqlx::query!("UPDATE decisions SET answer = ? WHERE id = ?", answer, id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// A waiting act is left, done, with `reason`. False: it was not a waiting act.
    pub async fn demote_decision(&self, id: &str, reason: &str) -> Result<bool> {
        Ok(sqlx::query!(
            "UPDATE decisions SET band = 'leave', state = 'done', reason = ?
              WHERE id = ? AND band = 'act' AND state = 'waiting'",
            reason,
            id
        )
        .execute(&self.pool)
        .await?
        .rows_affected()
            == 1)
    }

    /// An act the stage that asked has settled: the sweep may now claim it.
    pub async fn mark_act_settled(&self, id: &str) -> Result<()> {
        sqlx::query!(
            "UPDATE decisions SET reason = NULL
              WHERE id = ? AND band = 'act' AND state = 'waiting' AND reason = 'unsettled'",
            id
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A settled waiting act to done, for the one worker that acts on it. False: it was not
    /// one (taken, demoted, or not yet settled).
    pub async fn claim_act(&self, id: &str) -> Result<bool> {
        Ok(sqlx::query!(
            "UPDATE decisions SET state = 'done'
              WHERE id = ? AND state = 'waiting' AND band = 'act' AND reason IS NOT 'unsettled'",
            id
        )
        .execute(&self.pool)
        .await?
        .rows_affected()
            == 1)
    }

    /// Acts no stage settled or demoted before `older_than`: the stage died in between.
    pub async fn unsettled_acts(&self, older_than: i64) -> Result<Vec<Logged>> {
        read_all(
            logged_rows!("WHERE band = 'act' AND state = 'waiting' AND reason = 'unsettled' AND decided_at < ?
             ORDER BY decided_at, id LIMIT 200", older_than)
                .fetch_all(&self.pool)
                .await?,
        )
    }

    /// An orphaned unsettled act to done with reason `changed`. False: someone settled it.
    pub async fn close_unsettled(&self, id: &str) -> Result<bool> {
        Ok(sqlx::query!(
            "UPDATE decisions SET state = 'done', reason = 'changed'
              WHERE id = ? AND state = 'waiting' AND band = 'act' AND reason = 'unsettled'",
            id
        )
        .execute(&self.pool)
        .await?
        .rows_affected()
            == 1)
    }

    /// `close_unsettled` taken back when the subject could not be put back, in one statement: the
    /// row is never waiting without `unsettled`, so no worker can claim it in between.
    pub async fn restore_unsettled(&self, id: &str) -> Result<bool> {
        Ok(sqlx::query!(
            "UPDATE decisions SET state = 'waiting', reason = 'unsettled'
              WHERE id = ? AND state = 'done' AND band = 'act' AND reason = 'changed'",
            id
        )
        .execute(&self.pool)
        .await?
        .rows_affected()
            == 1)
    }

    /// A waiting act nothing here can carry out or ask again, settled or not: done, with `reason`.
    pub async fn close_waiting_act(&self, id: &str, reason: &str) -> Result<bool> {
        Ok(sqlx::query!(
            "UPDATE decisions SET state = 'done', reason = ?
              WHERE id = ? AND state = 'waiting' AND band = 'act'",
            reason,
            id
        )
        .execute(&self.pool)
        .await?
        .rows_affected()
            == 1)
    }

    /// Band act, waiting and settled, highest top first.
    pub async fn waiting_acts(&self, limit: i64) -> Result<Vec<Logged>> {
        self.waiting_acts_but(&[], limit).await
    }

    /// `waiting_acts` without the questions in `held`: acts nothing may carry out now would
    /// otherwise fill the window ahead of the ones that can be.
    pub async fn waiting_acts_but(&self, held: &[&str], limit: i64) -> Result<Vec<Logged>> {
        let held = serde_json::json!(held).to_string();
        read_all(
            logged_rows!(
                "WHERE band = 'act' AND state = 'waiting' AND reason IS NOT 'unsettled'
                   AND question_id NOT IN (SELECT value FROM json_each(?))
             ORDER BY top DESC, id LIMIT ?",
                held,
                limit
            )
            .fetch_all(&self.pool)
            .await?,
        )
    }

    /// Whether a person once answered `reap_worth` "yes" about this note as it is, in any era, and
    /// did not ask again since: a model's pick never buries it. Only rows from before the two
    /// bands carry a person's answer.
    pub async fn person_found_valuable(
        &self,
        id: &str,
        superseded_by: Option<&str>,
        rev: i64,
    ) -> Result<bool> {
        Ok(sqlx::query_scalar!(
            r#"SELECT 1 AS "x!: i64" FROM decisions
                WHERE question_id = 'reap_worth' AND subject_a = ? AND subject_b IS ?
                  AND rev_a = ? AND answered_pick = 'yes'
                  AND COALESCE(reason, '') != 'asked_again'
                LIMIT 1"#,
            id,
            superseded_by,
            rev
        )
        .fetch_optional(&self.pool)
        .await?
        .is_some())
    }

    /// Queued or running units of `stage` the queue will still run: one at the retry ceiling waits
    /// out its backoff and holds no share of the tick.
    pub async fn queued_units(&self, stage: crate::store::jobs::Stage) -> Result<i64> {
        Ok(sqlx::query_scalar!(
            "SELECT COUNT(*) FROM jobs
              WHERE subject = ? AND stage = ? AND state IN ('pending', 'running')
                AND attempts < ?",
            &self.subject,
            stage.as_str(),
            crate::store::jobs::MAX_ATTEMPTS
        )
        .fetch_one(&self.control.pool)
        .await?)
    }

    /// The targets `queued_units` counts, oldest first.
    pub async fn queued_unit_targets(
        &self,
        stage: crate::store::jobs::Stage,
        limit: i64,
    ) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar!(
            r#"SELECT target_id AS "target_id!" FROM jobs
                WHERE subject = ? AND stage = ? AND state IN ('pending', 'running')
                  AND attempts < ?
                ORDER BY id LIMIT ?"#,
            &self.subject,
            stage.as_str(),
            crate::store::jobs::MAX_ATTEMPTS,
            limit
        )
        .fetch_all(&self.control.pool)
        .await?)
    }

    /// Done act decisions with no outcome whose newest action is older than `older_than`
    /// become kept: the window runs from the act, not from the decision, which may have waited.
    pub async fn close_outcome_windows(&self, older_than: i64) -> Result<u64> {
        Ok(sqlx::query!(
            "UPDATE decisions SET outcome = 'kept', outcome_at = ?
              WHERE band = 'act' AND state = 'done' AND outcome IS NULL
                AND (SELECT MAX(a.at) FROM decision_actions da
                       JOIN corpus_actions a ON a.id = da.action_id
                      WHERE da.decision_id = decisions.id) < ?",
            now(),
            older_than
        )
        .execute(&self.pool)
        .await?
        .rows_affected())
    }

    /// Armed judging only: an after-write check (`subject_kind = 'write'`) and the gate before a
    /// pursuit is written (`'pursuit'`) ride on a writer unit, which the queue already paces. A
    /// `too_long` leave made no call and is not counted, nor a legacy `rescue_refused` row.
    pub async fn decided_since(&self, at: i64) -> Result<i64> {
        Ok(sqlx::query_scalar!(
            "SELECT COUNT(*) FROM decisions
              WHERE decided_at >= ? AND subject_kind NOT IN ('write', 'pursuit')
                AND COALESCE(reason, '') NOT IN ('too_long', 'rescue_refused')",
            at
        )
        .fetch_one(&self.pool)
        .await?)
    }

    /// Per question: act decisions waiting.
    pub async fn waiting_counts(&self) -> Result<Vec<(String, i64)>> {
        Ok(sqlx::query!(
            r#"SELECT question_id AS "question_id!", COUNT(*) AS "n!: i64" FROM decisions
                WHERE band = 'act' AND state = 'waiting' GROUP BY question_id ORDER BY question_id"#
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|r| (r.question_id, r.n))
        .collect())
    }

    /// The tuner's newest line. A legacy hold (`held`) moved nothing and is not one: where no line
    /// ever moved, the file's stays in force.
    pub async fn thresholds_in_force(
        &self,
        question_id: &str,
        era: &str,
    ) -> Result<Option<Thresholds>> {
        Ok(sqlx::query!(
            "SELECT act_at, ask_at FROM decision_thresholds
              WHERE question_id = ? AND era = ? AND held = 0 ORDER BY id DESC LIMIT 1",
            question_id,
            era
        )
        .fetch_optional(&self.pool)
        .await?
        .map(|r| Thresholds {
            act_at: r.act_at,
            ask_at: r.ask_at,
        }))
    }

    /// A question's lines from here on; its evidence starts over at this row.
    pub async fn move_thresholds(
        &self,
        question_id: &str,
        era: &str,
        t: Thresholds,
        reason: &str,
    ) -> Result<()> {
        sqlx::query!(
            "INSERT INTO decision_thresholds (question_id, era, act_at, ask_at, reason, moved_at)
             VALUES (?, ?, ?, ?, ?, ?)",
            question_id,
            era,
            t.act_at,
            t.ask_at,
            reason,
            now()
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The newest move of a question's line in this era; a legacy hold is not one.
    pub async fn last_threshold_move(
        &self,
        question_id: &str,
        era: &str,
    ) -> Result<Option<ThresholdMove>> {
        Ok(sqlx::query_as!(
            ThresholdMove,
            "SELECT question_id, era, act_at, ask_at, reason, moved_at FROM decision_thresholds
              WHERE question_id = ? AND era = ? AND held = 0 ORDER BY id DESC LIMIT 1",
            question_id,
            era
        )
        .fetch_optional(&self.pool)
        .await?)
    }

    /// When the act line last moved, else 0: what was decided before stands for the line before.
    /// A legacy row that moved or held only the ask line (`act_moved` 0) is not a move.
    pub(crate) async fn moved_at(&self, question_id: &str, era: &str) -> Result<i64> {
        Ok(sqlx::query_scalar!(
            r#"SELECT COALESCE(MAX(moved_at), 0) AS "at!: i64" FROM decision_thresholds
                WHERE question_id = ? AND era = ? AND act_moved = 1"#,
            question_id,
            era
        )
        .fetch_one(&self.pool)
        .await?)
    }

    /// Since the act line last moved: model acts kept or undone and the rows a person once
    /// answered, a correction or a later undo counting as undone, a merge once however many rows
    /// it wrote. No refused act, check or pursuit gate. A near miss is a read left with its top
    /// in `[from, act_at)`; `restricted`, `no_writer` and `too_long` were not left by the line.
    pub async fn act_record(
        &self,
        question_id: &str,
        era: &str,
        from: f64,
        act_at: f64,
    ) -> Result<ActRecord> {
        let since = self.moved_at(question_id, era).await?;
        let r = sqlx::query!(
            r#"SELECT COALESCE(SUM(band = 'act' AND state = 'done'
                                   AND outcome IN ('kept', 'undone', 'confirmed', 'corrected')), 0)
                        AS "acted!: i64",
                      COALESCE(SUM(band = 'act' AND state = 'done'
                                   AND outcome IN ('undone', 'corrected')), 0) AS "undone!: i64",
                      COALESCE(SUM(band = 'leave' AND top >= ? AND top < ?
                                   AND swapped_agree IS NOT 0
                                   AND COALESCE(reason, '') NOT IN
                                       ('restricted', 'no_writer', 'too_long')), 0)
                        AS "near!: i64"
                 FROM decisions
                WHERE question_id = ? AND era = ? AND decided_at > ?
                  AND subject_kind NOT IN ('write', 'pursuit')"#,
            from,
            act_at,
            question_id,
            era,
            since
        )
        .fetch_one(&self.pool)
        .await?;
        let n = |v: i64| v.max(0) as usize;
        Ok(ActRecord {
            acted: n(r.acted),
            undone: n(r.undone),
            near_misses: n(r.near),
        })
    }

    /// Newest first; a legacy hold is not a move.
    pub async fn threshold_moves(&self, limit: i64) -> Result<Vec<ThresholdMove>> {
        Ok(sqlx::query_as!(
            ThresholdMove,
            "SELECT question_id, era, act_at, ask_at, reason, moved_at FROM decision_thresholds
              WHERE held = 0 ORDER BY id DESC LIMIT ?",
            limit
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// `log_decision` for a decision whose outcome is known as it is logged, in one statement: a
    /// crash leaves no such row without its outcome.
    pub async fn log_decision_with_outcome(
        &self,
        d: &NewLogged,
        outcome: Outcome,
    ) -> Result<String> {
        let id = new_id();
        let era = era(&d.model, d.question_version);
        let at = now();
        sqlx::query!(
            "INSERT INTO decisions
               (id, question_id, question_version, model, era, subject_kind, subject_a, subject_b,
                rev_a, rev_b, answer, top, pick, swapped_agree, band, reason, state, decided_at,
                outcome, outcome_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            id,
            d.question_id,
            d.question_version,
            d.model,
            era,
            d.subject_kind,
            d.subject_a,
            d.subject_b,
            d.rev_a,
            d.rev_b,
            d.answer,
            d.top,
            d.pick,
            d.swapped_agree,
            d.band.as_str(),
            d.reason,
            d.state.as_str(),
            at,
            outcome.as_str(),
            at
        )
        .execute(&self.pool)
        .await?;
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::actions::{Job, Kind, NewAction, UndoneBy};

    fn sample(band: Band, state: State, top: f64) -> NewLogged {
        NewLogged {
            question_id: "same_note".into(),
            question_version: 1,
            model: "m".into(),
            subject_kind: "pair",
            subject_a: "a".into(),
            subject_b: Some("b".into()),
            rev_a: Some(1),
            rev_b: Some(2),
            answer: "{\"yes\":0.9}".into(),
            top,
            pick: "yes".into(),
            swapped_agree: Some(true),
            band,
            reason: None,
            state,
        }
    }

    fn merge_of(subject: &str, survivor: &str) -> NewAction {
        NewAction {
            job: Job::Dedupe,
            kind: Kind::Merge,
            subject_id: subject.into(),
            survivor_id: Some(survivor.into()),
            detail: None,
            evidence: serde_json::json!({}),
            pair_score: Some(0.9),
        }
    }

    /// A decision linked to one merge action per source.
    async fn merged(store: &Store, sources: &[&str]) -> String {
        let id = store
            .log_decision(&sample(Band::Act, State::Done, 0.97))
            .await
            .unwrap();
        let mut ids = vec![];
        for s in sources {
            ids.push(store.record_action(&merge_of(s, "m")).await.unwrap());
        }
        store.link_decision_actions(&id, &ids).await.unwrap();
        id
    }

    async fn age(store: &Store, id: &str, at: i64) {
        // runtime: test-only backdating.
        sqlx::query("UPDATE decisions SET decided_at = ? WHERE id = ?")
            .bind(at)
            .bind(id)
            .execute(&store.pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_decision_is_read_back_as_logged() {
        let store = Store::memory().await.unwrap();
        let id = store
            .log_decision(&sample(Band::Act, State::Waiting, 0.8))
            .await
            .unwrap();
        let l = store.logged(&id).await.unwrap().unwrap();
        assert_eq!(l.band, Band::Act);
        assert_eq!(l.state, State::Waiting);
        assert_eq!(l.era, "m/v1");
        assert_eq!(l.subject_b.as_deref(), Some("b"));
        assert_eq!((l.rev_a, l.rev_b), (Some(1), Some(2)));
        assert_eq!(l.swapped_agree, Some(true));
        assert_eq!(l.outcome, None);
        assert!(store.logged("nope").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn the_last_decision_on_a_subject_is_found_per_era() {
        let store = Store::memory().await.unwrap();
        let first = store
            .log_decision(&sample(Band::Act, State::Done, 0.9))
            .await
            .unwrap();
        let mut other = sample(Band::Leave, State::Done, 0.5);
        other.model = "n".into();
        let second = store.log_decision(&other).await.unwrap();
        let find = |a: &'static str, e: &'static str| {
            let store = store.clone();
            async move {
                store
                    .last_logged("same_note", a, Some("b"), e)
                    .await
                    .unwrap()
                    .map(|l| l.id)
            }
        };
        assert_eq!(find("a", "m/v1").await, Some(first));
        assert_eq!(find("a", "n/v1").await, Some(second));
        assert_eq!(find("c", "m/v1").await, None);
    }

    #[tokio::test]
    async fn a_state_moves_only_from_the_state_it_was_in() {
        let store = Store::memory().await.unwrap();
        let id = store
            .log_decision(&sample(Band::Act, State::Waiting, 0.9))
            .await
            .unwrap();
        assert!(
            store
                .set_decision_state(&id, State::Waiting, State::Done)
                .await
                .unwrap()
        );
        assert!(
            !store
                .set_decision_state(&id, State::Waiting, State::Done)
                .await
                .unwrap()
        );
        assert_eq!(store.logged(&id).await.unwrap().unwrap().state, State::Done);
    }

    #[tokio::test]
    async fn waiting_acts_come_highest_top_first() {
        let store = Store::memory().await.unwrap();
        let lo = store
            .log_decision(&sample(Band::Act, State::Waiting, 0.91))
            .await
            .unwrap();
        let hi = store
            .log_decision(&sample(Band::Act, State::Waiting, 0.99))
            .await
            .unwrap();
        store
            .log_decision(&sample(Band::Leave, State::Done, 0.995))
            .await
            .unwrap();
        store
            .log_decision(&sample(Band::Act, State::Done, 0.999))
            .await
            .unwrap();
        let ids: Vec<_> = store
            .waiting_acts(10)
            .await
            .unwrap()
            .into_iter()
            .map(|l| l.id)
            .collect();
        assert_eq!(ids, vec![hi, lo]);
        assert_eq!(
            store.waiting_counts().await.unwrap(),
            vec![("same_note".to_string(), 2)]
        );
    }

    #[tokio::test]
    async fn waiting_acts_of_a_held_question_are_left_out() {
        let store = Store::memory().await.unwrap();
        let held = store
            .log_decision(&sample(Band::Act, State::Waiting, 0.99))
            .await
            .unwrap();
        let mut other = sample(Band::Act, State::Waiting, 0.91);
        other.question_id = "reap_worth".into();
        let free = store.log_decision(&other).await.unwrap();
        let ids = |rows: Vec<Logged>| rows.into_iter().map(|l| l.id).collect::<Vec<_>>();
        assert_eq!(
            ids(store.waiting_acts_but(&["same_note"], 1).await.unwrap()),
            std::slice::from_ref(&free)
        );
        assert_eq!(
            ids(store.waiting_acts(10).await.unwrap()),
            [held, free],
            "none held: highest top first"
        );
    }

    #[tokio::test]
    async fn an_orphan_put_back_is_unsettled_again_and_cannot_be_claimed() {
        let store = Store::memory().await.unwrap();
        let mut d = sample(Band::Act, State::Waiting, 0.97);
        d.reason = Some("unsettled".into());
        let id = store.log_decision(&d).await.unwrap();
        assert!(store.close_unsettled(&id).await.unwrap());
        assert!(store.restore_unsettled(&id).await.unwrap());
        let l = store.logged(&id).await.unwrap().unwrap();
        assert_eq!(
            (l.state, l.reason.as_deref()),
            (State::Waiting, Some("unsettled"))
        );
        assert!(!store.claim_act(&id).await.unwrap());
        // Only what `close_unsettled` closed: a settled act that was applied stays done.
        let done = store
            .log_decision(&sample(Band::Act, State::Done, 0.97))
            .await
            .unwrap();
        assert!(!store.restore_unsettled(&done).await.unwrap());
    }

    #[tokio::test]
    async fn a_waiting_act_nothing_can_carry_out_is_closed_with_its_reason() {
        let store = Store::memory().await.unwrap();
        let mut d = sample(Band::Act, State::Waiting, 0.97);
        d.reason = Some("unsettled".into());
        let unsettled = store.log_decision(&d).await.unwrap();
        let settled = store
            .log_decision(&sample(Band::Act, State::Waiting, 0.97))
            .await
            .unwrap();
        for id in [&unsettled, &settled] {
            assert!(store.close_waiting_act(id, "no_applier").await.unwrap());
            let l = store.logged(id).await.unwrap().unwrap();
            assert_eq!(
                (l.state, l.reason.as_deref()),
                (State::Done, Some("no_applier"))
            );
        }
        assert!(store.unsettled_acts(now() + 1).await.unwrap().is_empty());
        assert!(store.waiting_acts(10).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_leave_that_made_no_call_does_not_spend_the_tick() {
        let store = Store::memory().await.unwrap();
        store
            .log_decision(&sample(Band::Leave, State::Done, 0.8))
            .await
            .unwrap();
        let mut long = sample(Band::Leave, State::Done, 0.0);
        long.reason = Some("too_long".into());
        store.log_decision(&long).await.unwrap();
        assert_eq!(store.decided_since(now() - 60).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn the_last_decision_on_one_subject_is_found_when_there_is_no_second() {
        let store = Store::memory().await.unwrap();
        let mut one = sample(Band::Leave, State::Done, 0.8);
        one.subject_b = None;
        let alone = store.log_decision(&one).await.unwrap();
        // The same first subject with a second is another decision.
        let paired = store
            .log_decision(&sample(Band::Leave, State::Done, 0.8))
            .await
            .unwrap();
        let find = |b: Option<&'static str>| {
            let store = store.clone();
            async move {
                store
                    .last_logged("same_note", "a", b, "m/v1")
                    .await
                    .unwrap()
                    .map(|l| l.id)
            }
        };
        assert_eq!(find(None).await, Some(alone));
        assert_eq!(find(Some("b")).await, Some(paired));
    }

    #[tokio::test]
    async fn undo_actions_under_leaves_a_decision_that_only_superseded() {
        let store = Store::memory().await.unwrap();
        let id = store
            .log_decision(&sample(Band::Act, State::Done, 0.97))
            .await
            .unwrap();
        // A supersession whose winner is the merge "m": not a merge row, so not this undo's.
        let mut a = merge_of("x", "m");
        a.kind = Kind::Supersede;
        let row = store.record_action(&a).await.unwrap();
        store
            .link_decision_actions(&id, std::slice::from_ref(&row))
            .await
            .unwrap();
        assert_eq!(
            store
                .undo_actions_under("m", UndoneBy::Evidence, "gone")
                .await
                .unwrap(),
            0
        );
        assert_eq!(store.logged(&id).await.unwrap().unwrap().outcome, None);
        assert!(
            store
                .action(&row)
                .await
                .unwrap()
                .unwrap()
                .undone_at
                .is_none()
        );
    }

    #[tokio::test]
    async fn undoing_any_action_of_a_decision_marks_it_undone_once() {
        let store = Store::memory().await.unwrap();
        let id = merged(&store, &["x", "y"]).await;
        store
            .undo_action_on("x", Kind::Merge, UndoneBy::Operator, "no")
            .await
            .unwrap();
        let first = store.logged(&id).await.unwrap().unwrap();
        assert_eq!(first.outcome, Some(Outcome::Undone));
        // runtime: test-only backdating.
        sqlx::query("UPDATE decisions SET outcome_at = 1 WHERE id = ?")
            .bind(&id)
            .execute(&store.pool)
            .await
            .unwrap();
        store
            .undo_action_on("y", Kind::Merge, UndoneBy::Operator, "no")
            .await
            .unwrap();
        assert_eq!(
            store.logged(&id).await.unwrap().unwrap().outcome_at,
            Some(1)
        );
    }

    #[tokio::test]
    async fn undo_actions_under_marks_the_merges_decision() {
        let store = Store::memory().await.unwrap();
        let id = merged(&store, &["x", "y"]).await;
        store
            .undo_actions_under("m", UndoneBy::Evidence, "gone")
            .await
            .unwrap();
        assert_eq!(
            store.logged(&id).await.unwrap().unwrap().outcome,
            Some(Outcome::Undone)
        );
    }

    #[tokio::test]
    async fn an_undo_of_an_action_no_decision_made_touches_nothing() {
        let store = Store::memory().await.unwrap();
        let id = merged(&store, &["x"]).await;
        store.record_action(&merge_of("z", "m2")).await.unwrap();
        store
            .undo_action_on("z", Kind::Merge, UndoneBy::Operator, "no")
            .await
            .unwrap();
        assert_eq!(store.logged(&id).await.unwrap().unwrap().outcome, None);
    }

    #[tokio::test]
    async fn a_window_that_closed_without_an_undo_is_kept() {
        let store = Store::memory().await.unwrap();
        let with = merged(&store, &["x"]).await;
        let bare = store
            .log_decision(&sample(Band::Act, State::Done, 0.9))
            .await
            .unwrap();
        let waiting = store
            .log_decision(&sample(Band::Act, State::Waiting, 0.9))
            .await
            .unwrap();
        assert_eq!(store.close_outcome_windows(now() + 10).await.unwrap(), 1);
        assert_eq!(
            store.logged(&with).await.unwrap().unwrap().outcome,
            Some(Outcome::Kept)
        );
        assert_eq!(store.logged(&bare).await.unwrap().unwrap().outcome, None);
        assert_eq!(store.logged(&waiting).await.unwrap().unwrap().outcome, None);
    }

    #[tokio::test]
    async fn kept_is_counted_from_the_action_not_the_decision() {
        let store = Store::memory().await.unwrap();
        let fresh = merged(&store, &["x"]).await;
        let old = merged(&store, &["y"]).await;
        for id in [&fresh, &old] {
            age(&store, id, now() - 40 * 86_400).await;
        }
        for (subject, days) in [("x", 1), ("y", 31)] {
            // runtime: test-only backdating.
            sqlx::query("UPDATE corpus_actions SET at = ? WHERE subject_id = ?")
                .bind(now() - days * 86_400)
                .bind(subject)
                .execute(&store.pool)
                .await
                .unwrap();
        }
        assert_eq!(
            store
                .close_outcome_windows(now() - 30 * 86_400)
                .await
                .unwrap(),
            1
        );
        assert_eq!(store.logged(&fresh).await.unwrap().unwrap().outcome, None);
        assert_eq!(
            store.logged(&old).await.unwrap().unwrap().outcome,
            Some(Outcome::Kept)
        );
    }

    #[tokio::test]
    async fn an_undo_after_kept_still_counts() {
        let store = Store::memory().await.unwrap();
        let id = merged(&store, &["x"]).await;
        store.close_outcome_windows(now() + 10).await.unwrap();
        store
            .undo_action_on("x", Kind::Merge, UndoneBy::Operator, "no")
            .await
            .unwrap();
        assert_eq!(
            store.logged(&id).await.unwrap().unwrap().outcome,
            Some(Outcome::Undone)
        );
    }

    /// A row a person answered as the model picked, before the two bands, as the migrator leaves
    /// it: its answer wrote one merge row.
    async fn confirmed(store: &Store, source: &str, survivor: &str) -> String {
        let id = store
            .log_decision(&sample(Band::Act, State::Done, 0.8))
            .await
            .unwrap();
        let row = store
            .record_action(&merge_of(source, survivor))
            .await
            .unwrap();
        store.link_decision_actions(&id, &[row]).await.unwrap();
        store
            .set_decision_outcome(&id, Outcome::Confirmed, Some("yes"))
            .await
            .unwrap();
        // runtime: test-only backdating of the answer.
        sqlx::query("UPDATE decisions SET outcome_at = 1 WHERE id = ?")
            .bind(&id)
            .execute(&store.pool)
            .await
            .unwrap();
        id
    }

    #[tokio::test]
    async fn an_undo_after_a_confirmed_answer_counts_against_the_line() {
        let store = Store::memory().await.unwrap();
        let on = confirmed(&store, "x", "m").await;
        let under = confirmed(&store, "y", "n").await;
        store
            .undo_action_on("x", Kind::Merge, UndoneBy::Operator, "no")
            .await
            .unwrap();
        store
            .undo_actions_under("n", UndoneBy::Evidence, "gone")
            .await
            .unwrap();
        for id in [&on, &under] {
            let l = store.logged(id).await.unwrap().unwrap();
            assert_eq!(l.outcome, Some(Outcome::Undone));
            // Still the person's answer, given when it was given.
            assert_eq!(
                (l.answered_pick.as_deref(), l.outcome_at),
                (Some("yes"), Some(1))
            );
        }
        assert_eq!(
            store
                .act_record("same_note", "m/v1", 0.88, 0.9)
                .await
                .unwrap(),
            ActRecord {
                acted: 2,
                undone: 2,
                near_misses: 0
            }
        );
    }

    #[tokio::test]
    async fn an_undo_after_a_corrected_answer_leaves_it_corrected_and_counted_once() {
        let store = Store::memory().await.unwrap();
        let id = confirmed(&store, "x", "m").await;
        store
            .set_decision_outcome(&id, Outcome::Corrected, Some("no"))
            .await
            .unwrap();
        store
            .undo_action_on("x", Kind::Merge, UndoneBy::Operator, "no")
            .await
            .unwrap();
        assert_eq!(
            store.logged(&id).await.unwrap().unwrap().outcome,
            Some(Outcome::Corrected)
        );
        assert_eq!(
            store
                .act_record("same_note", "m/v1", 0.88, 0.9)
                .await
                .unwrap(),
            ActRecord {
                acted: 1,
                undone: 1,
                near_misses: 0
            }
        );
    }

    #[tokio::test]
    async fn decisions_are_counted_since_a_time() {
        let store = Store::memory().await.unwrap();
        let old = store
            .log_decision(&sample(Band::Leave, State::Done, 0.4))
            .await
            .unwrap();
        store
            .log_decision(&sample(Band::Leave, State::Done, 0.4))
            .await
            .unwrap();
        age(&store, &old, 100).await;
        assert_eq!(store.decided_since(0).await.unwrap(), 2);
        assert_eq!(store.decided_since(now() - 50).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn the_newest_threshold_move_is_in_force_for_its_era_only() {
        let store = Store::memory().await.unwrap();
        let t = |a, b| Thresholds {
            act_at: a,
            ask_at: b,
        };
        assert_eq!(store.thresholds_in_force("q", "m/v1").await.unwrap(), None);
        store
            .move_thresholds("q", "m/v1", t(0.9, 0.6), "first")
            .await
            .unwrap();
        store
            .move_thresholds("q", "m/v1", t(0.95, 0.7), "second")
            .await
            .unwrap();
        store
            .move_thresholds("q", "n/v1", t(0.8, 0.5), "other")
            .await
            .unwrap();
        assert_eq!(
            store.thresholds_in_force("q", "m/v1").await.unwrap(),
            Some(t(0.95, 0.7))
        );
        assert_eq!(
            store.thresholds_in_force("q", "n/v1").await.unwrap(),
            Some(t(0.8, 0.5))
        );
        let moves = store.threshold_moves(10).await.unwrap();
        assert_eq!(moves.len(), 3);
        assert_eq!(moves[0].reason, "other");
    }

    /// `n` decisions of `question_id` in era `m/v1`, each with `outcome` once logged.
    async fn logged_n(
        store: &Store,
        question_id: &str,
        kind: &'static str,
        band: Band,
        state: State,
        outcome: Option<Outcome>,
        n: usize,
    ) -> Vec<String> {
        let mut ids = vec![];
        for _ in 0..n {
            let mut d = sample(band, state, 0.95);
            d.question_id = question_id.into();
            d.subject_kind = kind;
            let id = store.log_decision(&d).await.unwrap();
            if let Some(o) = outcome {
                store.set_decision_outcome(&id, o, None).await.unwrap();
            }
            ids.push(id);
        }
        ids
    }

    #[tokio::test]
    async fn an_undone_merge_counts_against_pair_relation_once_however_many_rows_it_wrote() {
        let store = Store::memory().await.unwrap();
        let id = merged(&store, &["x", "y", "z"]).await;
        // runtime: test-only relabel.
        sqlx::query("UPDATE decisions SET question_id = 'pair_relation' WHERE id = ?")
            .bind(&id)
            .execute(&store.pool)
            .await
            .unwrap();
        for s in ["x", "y", "z"] {
            store
                .undo_action_on(s, Kind::Merge, UndoneBy::Operator, "no")
                .await
                .unwrap();
        }
        assert_eq!(
            store
                .act_record("pair_relation", "m/v1", 0.88, 0.9)
                .await
                .unwrap(),
            ActRecord {
                acted: 1,
                undone: 1,
                near_misses: 0
            }
        );
    }

    #[tokio::test]
    async fn a_decision_whose_window_is_still_open_does_not_count_as_kept() {
        let store = Store::memory().await.unwrap();
        let open = merged(&store, &["x"]).await;
        merged(&store, &["y"]).await;
        // runtime: test-only backdating.
        sqlx::query("UPDATE corpus_actions SET at = ? WHERE subject_id = 'y'")
            .bind(now() - 31 * 86_400)
            .execute(&store.pool)
            .await
            .unwrap();
        store
            .close_outcome_windows(now() - 30 * 86_400)
            .await
            .unwrap();
        assert_eq!(store.logged(&open).await.unwrap().unwrap().outcome, None);
        assert_eq!(
            store
                .act_record("same_note", "m/v1", 0.88, 0.9)
                .await
                .unwrap(),
            ActRecord {
                acted: 1,
                undone: 0,
                near_misses: 0
            }
        );
    }

    #[tokio::test]
    async fn a_persons_old_answers_count_and_refusals_checks_and_gates_do_not() {
        let store = Store::memory().await.unwrap();
        let q = "same_note";
        logged_n(
            &store,
            q,
            "pair",
            Band::Act,
            State::Done,
            Some(Outcome::Kept),
            2,
        )
        .await;
        logged_n(
            &store,
            q,
            "pair",
            Band::Act,
            State::Done,
            Some(Outcome::Undone),
            1,
        )
        .await;
        logged_n(
            &store,
            q,
            "pair",
            Band::Act,
            State::Done,
            Some(Outcome::Confirmed),
            3,
        )
        .await;
        logged_n(
            &store,
            q,
            "pair",
            Band::Act,
            State::Done,
            Some(Outcome::Corrected),
            1,
        )
        .await;
        // Refused at apply time: done, act, `changed`, nothing linked.
        for id in logged_n(&store, q, "pair", Band::Act, State::Done, None, 2).await {
            store.set_decision_reason(&id, "changed").await.unwrap();
        }
        logged_n(
            &store,
            q,
            "pair",
            Band::Act,
            State::Done,
            Some(Outcome::Refused),
            2,
        )
        .await;
        logged_n(
            &store,
            q,
            "write",
            Band::Act,
            State::Done,
            Some(Outcome::Kept),
            2,
        )
        .await;
        logged_n(
            &store,
            q,
            "pursuit",
            Band::Act,
            State::Done,
            Some(Outcome::Corrected),
            2,
        )
        .await;
        // A waiting act has no outcome yet.
        logged_n(&store, q, "pair", Band::Act, State::Waiting, None, 2).await;
        assert_eq!(
            store.act_record(q, "m/v1", 0.88, 0.9).await.unwrap(),
            ActRecord {
                acted: 7,
                undone: 2,
                near_misses: 0
            }
        );
        assert_eq!(
            store.act_record(q, "n/v1", 0.88, 0.9).await.unwrap(),
            ActRecord::default()
        );
    }

    #[tokio::test]
    async fn only_what_was_decided_after_the_last_move_counts() {
        let store = Store::memory().await.unwrap();
        let q = "same_note";
        let before = logged_n(
            &store,
            q,
            "pair",
            Band::Act,
            State::Done,
            Some(Outcome::Kept),
            2,
        )
        .await;
        for id in &before {
            age(&store, id, now() - 100).await;
        }
        let t = Thresholds {
            act_at: 0.92,
            ask_at: 0.6,
        };
        store.move_thresholds(q, "m/v1", t, "moved").await.unwrap();
        // runtime: test-only backdating.
        sqlx::query("UPDATE decision_thresholds SET moved_at = ?")
            .bind(now() - 50)
            .execute(&store.pool)
            .await
            .unwrap();
        logged_n(
            &store,
            q,
            "pair",
            Band::Act,
            State::Done,
            Some(Outcome::Undone),
            1,
        )
        .await;
        let r = store.act_record(q, "m/v1", 0.90, 0.92).await.unwrap();
        assert_eq!((r.acted, r.undone, r.near_misses), (1, 1, 0));
        left(&store, q, 0.91, None, None).await;
        assert_eq!(
            store
                .act_record(q, "m/v1", 0.90, 0.92)
                .await
                .unwrap()
                .near_misses,
            1
        );
    }

    /// A read of `question_id` left at `top`, long ago.
    async fn left(
        store: &Store,
        question_id: &str,
        top: f64,
        swapped_agree: Option<bool>,
        reason: Option<&str>,
    ) -> String {
        let mut d = sample(Band::Leave, State::Done, top);
        d.question_id = question_id.into();
        d.swapped_agree = swapped_agree;
        d.reason = reason.map(Into::into);
        store.log_decision(&d).await.unwrap()
    }

    #[tokio::test]
    async fn a_near_miss_is_a_read_left_a_step_under_the_line_for_no_other_reason() {
        let store = Store::memory().await.unwrap();
        let q = "same_note";
        let near = |store: Store| async move {
            store
                .act_record(q, "m/v1", 0.88, 0.90)
                .await
                .unwrap()
                .near_misses
        };
        // Over the line, well under it, or left for something no line changes.
        left(&store, q, 0.90, Some(false), Some("order")).await;
        left(&store, q, 0.87, None, None).await;
        left(&store, q, 0.89, Some(false), None).await;
        for reason in ["restricted", "no_writer", "too_long"] {
            left(&store, q, 0.89, None, Some(reason)).await;
        }
        let mut gate = sample(Band::Leave, State::Done, 0.89);
        gate.subject_kind = "pursuit";
        store.log_decision(&gate).await.unwrap();
        left(&store, "reap_worth", 0.89, None, None).await;
        assert_eq!(near(store.clone()).await, 0);
        left(&store, q, 0.88, None, None).await;
        left(&store, q, 0.899, Some(true), None).await;
        // What the migrator made of a row nobody answered.
        left(&store, q, 0.89, None, Some("asked_again")).await;
        assert_eq!(near(store.clone()).await, 3);
        // An act left by a stage is done and is no waiting act.
        let id = store
            .log_decision(&sample(Band::Act, State::Waiting, 0.97))
            .await
            .unwrap();
        assert!(store.demote_decision(&id, "restricted").await.unwrap());
        let l = store.logged(&id).await.unwrap().unwrap();
        assert_eq!(
            (l.band, l.state, l.reason.as_deref()),
            (Band::Leave, State::Done, Some("restricted"))
        );
        assert!(!store.demote_decision(&id, "no_writer").await.unwrap());
        assert_eq!(near(store.clone()).await, 3);
    }

    #[tokio::test]
    async fn a_legacy_hold_or_ask_only_move_is_no_move_of_the_act_line() {
        let store = Store::memory().await.unwrap();
        let q = "same_note";
        // runtime: test-only rows as the ask line's tuner wrote them: a hold, and an ask-only move.
        for (ask_at, held) in [(0.88, 1), (0.62, 0)] {
            sqlx::query(
                "INSERT INTO decision_thresholds
                   (question_id, era, act_at, ask_at, reason, moved_at, act_moved, ask_moved, held)
                 VALUES (?, 'm/v1', 0.9, ?, 'rows lapsed unanswered', ?, 0, 1, ?)",
            )
            .bind(q)
            .bind(ask_at)
            .bind(now())
            .bind(held)
            .execute(&store.pool)
            .await
            .unwrap();
        }
        assert_eq!(store.moved_at(q, "m/v1").await.unwrap(), 0);
        // The move is still the line in force; the hold is nothing.
        let t = Thresholds {
            act_at: 0.9,
            ask_at: 0.62,
        };
        assert_eq!(store.thresholds_in_force(q, "m/v1").await.unwrap(), Some(t));
        assert_eq!(store.threshold_moves(10).await.unwrap().len(), 1);
        store.move_thresholds(q, "m/v1", t, "moved").await.unwrap();
        assert!(store.moved_at(q, "m/v1").await.unwrap() > 0);
    }
}
