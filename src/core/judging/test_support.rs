//! What judging tests share: an applier that records what it was asked to do, a decider that
//! answers by its state, and decisions seeded in a band.

use super::*;
use crate::core::Core;
use crate::error::{Error, Result};
use crate::infer::decide::{Answer, Answers, Kind, Question};
use crate::infer::fake::RuleDecider;
use crate::store::actions::{Job, Kind as ActionKind, NewAction};
use crate::store::decision_log::Logged;
use async_trait::async_trait;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub(crate) const CHOICE: &str = "test_same";
pub(crate) const NOUL: &str = "test_keep";

/// Records what it was asked to do; journals one discard per apply unless told otherwise.
pub(crate) struct TestApplier {
    id: &'static str,
    job: Option<Job>,
    fails: AtomicBool,
    changed: AtomicBool,
    disarmed: AtomicBool,
    applied: Mutex<Vec<String>>,
    reopened: Mutex<Vec<String>>,
}

impl TestApplier {
    pub(crate) fn new(id: &'static str) -> Self {
        Self {
            id,
            job: Some(Job::Judgement),
            fails: AtomicBool::new(false),
            changed: AtomicBool::new(false),
            disarmed: AtomicBool::new(false),
            applied: Mutex::new(vec![]),
            reopened: Mutex::new(vec![]),
        }
    }
    pub(crate) fn spending(mut self, job: Option<Job>) -> Self {
        self.job = job;
        self
    }
    pub(crate) fn set_failing(&self, on: bool) {
        self.fails.store(on, Ordering::SeqCst);
    }
    pub(crate) fn set_changed(&self, on: bool) {
        self.changed.store(on, Ordering::SeqCst);
    }
    /// Whether the base may carry out this question's acts on its own.
    pub(crate) fn set_armed(&self, on: bool) {
        self.disarmed.store(!on, Ordering::SeqCst);
    }
    /// The pick of each apply call.
    pub(crate) fn applied(&self) -> Vec<String> {
        self.applied.lock().unwrap().clone()
    }
    /// Decision ids reopened.
    pub(crate) fn reopened(&self) -> Vec<String> {
        self.reopened.lock().unwrap().clone()
    }
}

#[async_trait]
impl Applier for TestApplier {
    fn question_id(&self) -> &'static str {
        self.id
    }
    fn label(&self) -> &'static str {
        if self.id == CHOICE {
            "Same thing?"
        } else {
            "Worth keeping?"
        }
    }
    fn job(&self) -> Option<Job> {
        self.job
    }
    async fn unchanged(&self, _: &Core, _: &Logged) -> Result<bool> {
        Ok(!self.changed.load(Ordering::SeqCst))
    }
    async fn apply(&self, core: &Core, d: &Logged, pick: &str) -> Result<Vec<String>> {
        self.applied.lock().unwrap().push(pick.to_string());
        // A real applier awaits the store; let a second worker in here.
        tokio::task::yield_now().await;
        if self.fails.load(Ordering::SeqCst) {
            return Err(Error::Store("the test applier failed".into()));
        }
        let id = core
            .store
            .record_action(&NewAction {
                job: self.job.unwrap_or(Job::Judgement),
                kind: ActionKind::Discard,
                subject_id: d.subject_a.clone(),
                survivor_id: None,
                detail: None,
                evidence: serde_json::json!({}),
                pair_score: None,
            })
            .await?;
        Ok(vec![id])
    }
    async fn reopen(&self, _: &Core, d: &Logged) -> Result<()> {
        // A real applier awaits the store; let a second worker in here.
        tokio::task::yield_now().await;
        self.reopened.lock().unwrap().push(d.id.clone());
        Ok(())
    }
    fn armed(&self, _: &Core) -> bool {
        !self.disarmed.load(Ordering::SeqCst)
    }
}

/// Whether `key` is the reversed twin's in a swapped read. Mirrors `swapped_questions`
/// (`infer/decide/swapped.rs`), which sends question `i` as `q{i}` and its twin as `q{i}r`.
pub(crate) fn reversed_twin(key: &str) -> bool {
    key.strip_prefix('q')
        .and_then(|k| k.strip_suffix('r'))
        .is_some_and(|i| !i.is_empty() && i.bytes().all(|b| b.is_ascii_digit()))
}

/// The state is the answer: `"0.95"`, or `"0.99 disagree"` for a reversed read that picks otherwise.
pub(crate) fn by_state(state: &str, qs: &[Question]) -> Result<Answers> {
    let mut words = state.split_whitespace();
    let p: f64 = words.next().and_then(|w| w.parse().ok()).unwrap_or(0.5);
    let disagree = words.next() == Some("disagree");
    let mut answers = std::collections::HashMap::new();
    for q in qs {
        let a = match &q.kind {
            Kind::Noul => Answer::Noul { yes: p },
            Kind::Choice { options } => {
                let rest = (1.0 - p) / (options.len() - 1) as f64;
                let reversed = reversed_twin(&q.key);
                Answer::Choice {
                    pick: if reversed && disagree {
                        "different"
                    } else {
                        "same"
                    }
                    .into(),
                    probabilities: options
                        .iter()
                        .map(|(n, _)| if n == "same" { p } else { rest })
                        .collect(),
                    confidence: p,
                }
            }
            Kind::Score { .. } => return Err(Error::Validation("no scores here".into())),
        };
        answers.insert(q.key.clone(), a);
    }
    Ok(Answers {
        answers,
        model: "rule-decider".into(),
        input_tokens: 0,
    })
}

/// A test core whose decider answers by `rule` and whose only applier is `applier`.
pub(crate) async fn core_with(
    applier: TestApplier,
    rule: impl Fn(&str, &[Question]) -> Result<Answers> + Send + Sync + 'static,
) -> (Core, Arc<TestApplier>, Arc<RuleDecider>) {
    let mut core = crate::core::test_support::test_core().await;
    let applier = Arc::new(applier);
    let decider = Arc::new(RuleDecider::new(rule));
    let mut appliers = Appliers::default();
    appliers.register(applier.clone());
    core.appliers = Arc::new(appliers);
    core.decider = decider.clone();
    (core, applier, decider)
}

/// Puts the core's decider behind the tick's meter, as `Core::from_config_with` builds it.
pub(crate) fn metered(core: &mut Core) {
    core.decider = Arc::new(Metered::new(core.decider.clone(), core.calls.clone()));
}

/// A swapped choice: "same" or "different".
pub(crate) fn q_choice() -> Asked {
    Asked {
        id: CHOICE,
        version: 1,
        question: Question {
            key: "same".into(),
            kind: Kind::Choice {
                options: vec![
                    ("same".into(), String::new()),
                    ("different".into(), String::new()),
                ],
            },
            instructions: "Are these the same thing?".into(),
        },
        swapped: true,
    }
}

pub(crate) fn q_noul() -> Asked {
    Asked {
        id: NOUL,
        version: 1,
        question: Question::noul("keep", "Is this worth keeping?"),
        swapped: false,
    }
}

/// A decision about `a` and `a-other` with `answer` as its weights, logged in `band`: a settled
/// waiting act, or a leave that is done.
pub(crate) async fn seeded(
    core: &Core,
    question_id: &str,
    a: &str,
    answer: serde_json::Value,
    band: Band,
) -> Logged {
    let pick = answer
        .as_object()
        .and_then(|m| {
            m.iter()
                .max_by(|x, y| x.1.as_f64().partial_cmp(&y.1.as_f64()).unwrap())
        })
        .map(|(k, _)| k.clone())
        .unwrap_or_default();
    let top = answer[&pick].as_f64().unwrap_or(0.0);
    let id = core
        .store
        .log_decision(&NewLogged {
            question_id: question_id.into(),
            question_version: 1,
            model: core.decider.model().into(),
            subject_kind: "pair",
            subject_a: a.into(),
            subject_b: Some(format!("{a}-other")),
            rev_a: Some(1),
            rev_b: Some(1),
            answer: answer.to_string(),
            top,
            pick,
            swapped_agree: None,
            band,
            reason: None,
            state: match band {
                Band::Act => State::Waiting,
                Band::Leave => State::Done,
            },
        })
        .await
        .unwrap();
    logged(core, &id).await.unwrap()
}

pub(crate) fn subjects(a: &str) -> Subjects {
    Subjects {
        kind: "pair",
        a: a.into(),
        b: Some(format!("{a}-other")),
        rev_a: Some(1),
        rev_b: Some(1),
    }
}
