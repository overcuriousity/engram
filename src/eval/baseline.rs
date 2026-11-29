//! `--replay-searches`: what the adaptive ranking earns over plain hybrid retrieval and the
//! reranker. Reads only: `Door::Judge` and `mark: false` as the sweep replays, stored query
//! vectors, and no write to SQLite or the vector store.

use crate::core::Core;
use crate::core::ranking::RankingParams;
use crate::error::{Error, Result};
use crate::eval::metrics::{mrr, recall_at};
use crate::eval::sweep::{self, LIMIT, Pair};
use std::collections::BTreeMap;

/// Printed above the table and carried in the JSON: what the figures cannot say.
pub const CAVEATS: [&str; 2] = [
    "Replayed on today's corpus, trails and links, not the ones each search saw; \
     the associated band is not replayed.",
    "Units are few: read the counts and the p, not the deltas. \
     \"improved\" is a unit placed better with the mechanism than without it.",
];

/// One month of recorded use at the doors that record opens (`ui`, `app`), or all of them.
#[derive(Debug, Default, Clone, PartialEq, serde::Serialize)]
pub struct Month {
    pub month: String,
    pub searches: i64,
    /// Ended in an open or a "yes".
    pub answered: i64,
    pub gave_up: i64,
    pub gaps: i64,
    /// The rank of the first open: 1, 2–3, 4–5, 6–10, past 10.
    pub first_open: [i64; 5],
    pub asks: i64,
    pub abstained: i64,
}

/// One configuration over every unit. `ranks` counts 1, 2–3, 4–5, 6–10 and misses.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Arm {
    pub name: &'static str,
    pub recall_at_10: f64,
    pub mrr: f64,
    pub ranks: [usize; 5],
    /// The knob this arm turns off is already off in the live generation: `full` again.
    pub same_as_full: bool,
}

/// `with` against `without`, unit by unit; `p` is the exact two-sided sign test.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Comparison {
    pub with: &'static str,
    pub without: &'static str,
    pub improved: usize,
    pub worsened: usize,
    pub tied: usize,
    pub p: f64,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Report {
    pub caveats: [&'static str; 2],
    pub embed_model: String,
    pub reranker: bool,
    /// Per month, oldest first, then `all`.
    pub history: Vec<Month>,
    /// Queries a person vouched for, one per normalised wording.
    pub units: usize,
    /// Vouched searches behind them.
    pub vouched: usize,
    /// Vouched searches naming a note that is gone; not replayed.
    pub gone: usize,
    pub arms: Vec<Arm>,
    pub comparisons: Vec<Comparison>,
}

/// `plain`, `full`, then `full` less one mechanism each. `file` is the configuration file's
/// ranking; `live` what the base serves under.
fn arms(file: RankingParams, live: RankingParams) -> Vec<(&'static str, RankingParams)> {
    vec![
        (
            "plain",
            RankingParams {
                recency_weight: 0.0,
                prime_lift: 0,
                trail_weight: 0.0,
                spread_max: 0,
                sitting_prime: false,
                rerank: true,
                ..file
            },
        ),
        ("full", live),
        (
            "no recency",
            RankingParams {
                recency_weight: 0.0,
                ..live
            },
        ),
        (
            "no priming",
            RankingParams {
                prime_lift: 0,
                ..live
            },
        ),
        (
            "no sitting",
            RankingParams {
                sitting_prime: false,
                ..live
            },
        ),
        (
            "no trails",
            RankingParams {
                trail_weight: 0.0,
                ..live
            },
        ),
        (
            "no source cap",
            RankingParams {
                per_source_cap: None,
                ..live
            },
        ),
    ]
}

/// Recorded use by month. Counts only; the shares are the renderer's.
async fn history(core: &Core) -> Result<Vec<Month>> {
    let mut months: BTreeMap<String, Month> = BTreeMap::new();
    for r in sqlx::query!(
        r#"SELECT month AS "month!: String",
                  COUNT(*) AS "searches!: i64",
                  COALESCE(SUM(answered), 0) AS "answered!: i64",
                  COALESCE(SUM(gave_up), 0) AS "gave_up!: i64",
                  COALESCE(SUM(gap), 0) AS "gaps!: i64",
                  COALESCE(SUM(first = 1), 0) AS "r1!: i64",
                  COALESCE(SUM(first BETWEEN 2 AND 3), 0) AS "r3!: i64",
                  COALESCE(SUM(first BETWEEN 4 AND 5), 0) AS "r5!: i64",
                  COALESCE(SUM(first BETWEEN 6 AND 10), 0) AS "r10!: i64",
                  COALESCE(SUM(first > 10), 0) AS "deep!: i64"
             FROM (SELECT strftime('%Y-%m', e.created_at, 'unixepoch') AS month,
                          e.opened_at IS NOT NULL OR e.verdict IS 'hit' AS answered,
                          EXISTS (SELECT 1 FROM observations o
                                   WHERE o.event_id = e.id AND o.source = 'gave_up') AS gave_up,
                          e.verdict IS 'gap' AS gap,
                          (SELECT o.rank FROM observations o
                            WHERE o.event_id = e.id AND o.source = 'opened'
                            ORDER BY o.created_at, o.id LIMIT 1) AS first
                     FROM search_events e
                    WHERE e.door IN ('ui', 'app'))
            GROUP BY month
            ORDER BY month"#
    )
    .fetch_all(&core.store.pool)
    .await?
    {
        months.insert(
            r.month.clone(),
            Month {
                month: r.month,
                searches: r.searches,
                answered: r.answered,
                gave_up: r.gave_up,
                gaps: r.gaps,
                first_open: [r.r1, r.r3, r.r5, r.r10, r.deep],
                ..Default::default()
            },
        );
    }
    for r in sqlx::query!(
        r#"SELECT strftime('%Y-%m', created_at, 'unixepoch') AS "month!: String",
                  COUNT(*) AS "asks!: i64",
                  COALESCE(SUM(abstained), 0) AS "abstained!: i64"
             FROM ask_events
            GROUP BY 1
            ORDER BY 1"#
    )
    .fetch_all(&core.store.pool)
    .await?
    {
        let m = months.entry(r.month.clone()).or_default();
        m.month = r.month;
        m.asks = r.asks;
        m.abstained = r.abstained;
    }
    let mut all = Month {
        month: "all".into(),
        ..Default::default()
    };
    for m in months.values() {
        all.searches += m.searches;
        all.answered += m.answered;
        all.gave_up += m.gave_up;
        all.gaps += m.gaps;
        all.asks += m.asks;
        all.abstained += m.abstained;
        for (a, b) in all.first_open.iter_mut().zip(m.first_open) {
            *a += b;
        }
    }
    Ok(months.into_values().chain([all]).collect())
}

/// Searches a person vouched for under the current embed model, newest first: a "yes", an open,
/// or an excerpt an answer used. No model label and no probe. Also how many named a gone note.
async fn vouched(core: &Core) -> Result<(Vec<Pair>, usize)> {
    let model = core.embedder.model();
    let rows = sqlx::query!(
        r#"SELECT e.id AS "event_id?", e.query AS "query!", e.expect_id AS "artifact_id!",
                  e.query_vec AS "query_vec!", e.created_at AS "created_at!"
             FROM search_events e
            WHERE e.verdict = 'hit' AND e.expect_id IS NOT NULL
              AND e.judged_by IS NOT 'dwell' AND e.embed_model = ?
            UNION ALL
           SELECT o.event_id, o.query, o.artifact_id, o.query_vec, o.created_at
             FROM observations o
            WHERE o.source IN ('opened', 'cited') AND o.artifact_id IS NOT NULL
              AND o.excluded_at IS NULL AND o.embed_model = ?
            ORDER BY 5 DESC"#,
        model,
        model
    )
    .fetch_all(&core.store.pool)
    .await?;
    let mut pairs = Vec::with_capacity(rows.len());
    let mut gone = 0;
    for r in rows {
        match core.store.get_artifact(&r.artifact_id).await {
            Ok(_) => {}
            Err(Error::NotFound) => {
                gone += 1;
                continue;
            }
            Err(e) => return Err(e),
        }
        let priming = match r.event_id.as_deref() {
            Some(e) => core.store.search_context(e).await?,
            None => None,
        };
        pairs.push(Pair {
            query: r.query,
            satisfies: crate::eval::satisfied_by(core, &r.artifact_id).await,
            query_vec: Some(crate::store::feedback::blob_to_vec(&r.query_vec)),
            priming,
            served_rank: None,
            served_reranked: false,
            exclude: Vec::new(),
        });
    }
    Ok((pairs, gone))
}

fn histogram(ranks: &[Option<usize>]) -> [usize; 5] {
    let mut out = [0; 5];
    for r in ranks {
        out[match r {
            Some(0) => 0,
            Some(1..=2) => 1,
            Some(3..=4) => 2,
            Some(_) => 3,
            None => 4,
        }] += 1;
    }
    out
}

fn compare(
    with: &'static str,
    without: &'static str,
    with_ranks: &[Option<usize>],
    without_ranks: &[Option<usize>],
) -> Comparison {
    let (improved, worsened) = sweep::discordant(without_ranks, with_ranks);
    Comparison {
        with,
        without,
        improved,
        worsened,
        tied: with_ranks.len() - improved - worsened,
        p: sweep::sign_test(improved, worsened),
    }
}

/// `core.ranking` is read as the configuration file's: this runs on a core nothing has swapped.
pub async fn run(core: &Core) -> Result<Report> {
    let file = *core
        .ranking
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let live = match core.store.live_generation().await? {
        Some(g) => g.params.into(),
        None => file,
    };
    let (pairs, gone) = vouched(core).await?;
    let vouched = pairs.len();
    let units = sweep::units(pairs);
    let arms = arms(file, live);
    eprintln!(
        "{} units from {vouched} vouched searches, {} searches each",
        units.len(),
        arms.len()
    );

    let mut ranks: Vec<Vec<Option<usize>>> = vec![Vec::with_capacity(units.len()); arms.len()];
    for unit in &units {
        // `plain` is not primed; every other arm is, with what the search recorded.
        let bare = Pair {
            priming: None,
            ..unit.clone()
        };
        for (row, (name, params)) in ranks.iter_mut().zip(&arms) {
            let pair = match *name {
                "plain" => &bare,
                _ => unit,
            };
            // `Door::Judge` leaves out the trail made from this very query; see `TrailIndex::matches`.
            row.push(sweep::rank_of(core, pair, *params, true).await?);
        }
    }

    let full = &ranks[1];
    let mut comparisons = vec![compare("full", "plain", full, &ranks[0])];
    comparisons.extend(
        arms.iter()
            .zip(&ranks)
            .skip(2)
            .map(|((name, _), r)| compare("full", name, full, r)),
    );
    Ok(Report {
        caveats: CAVEATS,
        embed_model: core.embedder.model().to_string(),
        reranker: core.reranks_search(),
        history: history(core).await?,
        units: units.len(),
        vouched,
        gone,
        arms: arms
            .iter()
            .zip(&ranks)
            .map(|((name, params), r)| Arm {
                name,
                recall_at_10: recall_at(r, LIMIT),
                mrr: mrr(r),
                ranks: histogram(r),
                same_as_full: *name != "full" && *params == live,
            })
            .collect(),
        comparisons,
    })
}

fn share(n: i64, of: i64) -> String {
    match of {
        0 => "-".into(),
        _ => format!("{:.1}%", 100.0 * n as f64 / of as f64),
    }
}

pub fn render(r: &Report) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for c in r.caveats {
        let _ = writeln!(out, "# {c}");
    }
    let _ = writeln!(
        out,
        "# embed model {}; reranker {}",
        r.embed_model,
        match r.reranker {
            true => "configured",
            false => "not configured: every arm is in vector order",
        }
    );
    let _ = writeln!(out, "\nRecorded use, doors ui and app; first open by rank");
    let _ = writeln!(
        out,
        "{:<8}{:>9}{:>9}{:>9}{:>7}{:>6}{:>5}{:>5}{:>6}{:>5}{:>7}{:>11}",
        "month",
        "searches",
        "answered",
        "gave up",
        "gap",
        "1",
        "2-3",
        "4-5",
        "6-10",
        ">10",
        "asks",
        "abstained"
    );
    for m in &r.history {
        let f = m.first_open;
        let _ = writeln!(
            out,
            "{:<8}{:>9}{:>9}{:>9}{:>7}{:>6}{:>5}{:>5}{:>6}{:>5}{:>7}{:>11}",
            m.month,
            m.searches,
            share(m.answered, m.searches),
            share(m.gave_up, m.searches),
            share(m.gaps, m.searches),
            f[0],
            f[1],
            f[2],
            f[3],
            f[4],
            m.asks,
            share(m.abstained, m.asks)
        );
    }
    let _ = writeln!(
        out,
        "\nReplay: {} units from {} vouched searches; {} named a note that is gone",
        r.units, r.vouched, r.gone
    );
    let _ = writeln!(
        out,
        "{:<15}{:>10}{:>8}{:>6}{:>5}{:>5}{:>6}{:>6}",
        "arm", "recall@10", "MRR", "1", "2-3", "4-5", "6-10", "miss"
    );
    for a in &r.arms {
        let h = a.ranks;
        let _ = writeln!(
            out,
            "{:<15}{:>10.3}{:>8.3}{:>6}{:>5}{:>5}{:>6}{:>6}{}",
            a.name,
            a.recall_at_10,
            a.mrr,
            h[0],
            h[1],
            h[2],
            h[3],
            h[4],
            match a.same_as_full {
                true => "  (off in the live generation)",
                false => "",
            }
        );
    }
    let _ = writeln!(
        out,
        "\n{:<24}{:>9}{:>9}{:>6}{:>9}",
        "with vs without", "improved", "worsened", "tied", "p"
    );
    for c in &r.comparisons {
        let _ = writeln!(
            out,
            "{:<24}{:>9}{:>9}{:>6}{:>9.4}",
            format!("{} vs {}", c.with, c.without),
            c.improved,
            c.worsened,
            c.tied,
            c.p
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::sweep::test_support::{QUERY, seeded};
    use crate::store::feedback::{Door, Labeller, NewCandidate, NewEvent, Verdict};
    use crate::store::observations::{NewObservation, Source};

    /// The seeded base serving under a cap of two where the file has none, so the cap is what
    /// `full` has over `plain`.
    async fn capped() -> (Core, Vec<String>, String) {
        use crate::store::generations::{GenerationParams, NewGeneration};
        let (core, order) = seeded().await;
        let file = *core
            .ranking
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let generation = core
            .store
            .record_generation(&NewGeneration {
                params: GenerationParams {
                    per_source_cap: Some(2),
                    ..file.into()
                },
                embed_recipe: "recipe-a".into(),
                chat_model: "qwen".into(),
                parent_id: None,
            })
            .await
            .unwrap();
        (core, order, generation)
    }

    async fn searched(core: &Core, query: &str, shown: &[&String]) -> String {
        core.store
            .record_search(
                NewEvent {
                    fold_onto: None,
                    query: query.into(),
                    door: Door::Ui,
                    scope: None,
                    filters: "{}".into(),
                    query_vec: core.embedder.embed_query(QUERY).await.unwrap(),
                    embed_model: core.embedder.model().into(),
                    candidates: shown
                        .iter()
                        .map(|id| NewCandidate {
                            artifact_id: (*id).clone(),
                            score: 1.0,
                            similarity: None,
                            shown: true,
                            band: false,
                            explored_from: None,
                            trail_id: None,
                        })
                        .collect(),
                    answered: false,
                    context: None,
                },
                0,
            )
            .await
            .unwrap()
    }

    async fn rows(core: &Core) -> (i64, i64, i64) {
        let pool = &core.store.pool;
        (
            sqlx::query_scalar!("SELECT COUNT(*) FROM search_events")
                .fetch_one(pool)
                .await
                .unwrap(),
            sqlx::query_scalar!("SELECT COUNT(*) FROM observations")
                .fetch_one(pool)
                .await
                .unwrap(),
            sqlx::query_scalar!("SELECT COUNT(*) FROM search_candidates")
                .fetch_one(pool)
                .await
                .unwrap(),
        )
    }

    #[tokio::test]
    async fn a_unit_the_live_ranking_places_higher_than_plain_is_improved_and_nothing_is_written() {
        let (core, order, _) = capped().await;
        // Uncapped the second source starts fourth; under a cap of two it is third.
        let buried = &order[3];
        let event = searched(&core, QUERY, &[&order[0], buried]).await;
        assert!(core.store.open_event(&event, buried).await.unwrap());
        // The same wording again, judged: one unit, not two.
        let again = searched(&core, &format!("  {} ", QUERY.to_uppercase()), &[buried]).await;
        core.store
            .judge_hit(&again, buried, Labeller::Confirm)
            .await
            .unwrap();
        // What the lead already answers ties everywhere.
        let lead = searched(&core, "the image will not mount?", &[&order[0]]).await;
        assert!(core.store.open_event(&lead, &order[0]).await.unwrap());

        let before = rows(&core).await;
        let used = core.used.load(std::sync::atomic::Ordering::SeqCst);
        let report = run(&core).await.unwrap();
        core.background.wait_idle().await;
        assert_eq!(rows(&core).await, before, "a replay records nothing");
        assert_eq!(
            core.used.load(std::sync::atomic::Ordering::SeqCst),
            used,
            "and is not somebody using the base"
        );

        assert_eq!((report.vouched, report.units, report.gone), (3, 2, 0));
        let vs_plain = &report.comparisons[0];
        assert_eq!((vs_plain.with, vs_plain.without), ("full", "plain"));
        assert_eq!(
            (vs_plain.improved, vs_plain.worsened, vs_plain.tied),
            (1, 0, 1)
        );
        assert!(vs_plain.p > 0.99, "one unit is no evidence, and says so");
        let cap = report
            .comparisons
            .iter()
            .find(|c| c.without == "no source cap")
            .unwrap();
        assert_eq!((cap.improved, cap.worsened), (1, 0), "the cap earned it");
        let recency = report
            .comparisons
            .iter()
            .find(|c| c.without == "no recency")
            .unwrap();
        assert_eq!(
            (recency.improved, recency.worsened, recency.tied),
            (0, 0, 2)
        );

        let arm = |name: &str| report.arms.iter().find(|a| a.name == name).unwrap();
        assert!(arm("full").mrr > arm("plain").mrr);
        assert_eq!(arm("plain").ranks, [1, 0, 1, 0, 0]);
        assert_eq!(arm("full").ranks, [1, 1, 0, 0, 0]);
        assert_eq!(arm("no source cap").ranks, arm("plain").ranks);
    }

    #[tokio::test]
    async fn only_what_a_person_vouched_for_under_the_current_embed_model_is_a_unit() {
        let (core, order, generation) = capped().await;
        let model = core.embedder.model().to_string();
        for (query, model, source) in [
            ("cited under this model", model.as_str(), Source::Cited),
            ("opened under another", "an-older-embedder", Source::Opened),
            ("given up on", model.as_str(), Source::GaveUp),
        ] {
            core.store
                .record_observation(&NewObservation {
                    generation_id: generation.clone(),
                    query: query.into(),
                    query_vec: core.embedder.embed_query(QUERY).await.unwrap(),
                    embed_model: model.into(),
                    artifact_id: Some(order[0].clone()),
                    rank: Some(1),
                    source,
                    event_id: None,
                })
                .await
                .unwrap();
        }
        let gap = searched(&core, "nothing has this", &[&order[0]]).await;
        core.store
            .judge(&gap, Verdict::Gap, Labeller::Confirm)
            .await
            .unwrap();

        let report = run(&core).await.unwrap();
        assert_eq!((report.vouched, report.units), (1, 1));
        let all = report.history.last().unwrap();
        assert_eq!(all.month, "all");
        assert_eq!((all.searches, all.answered, all.gaps), (1, 0, 1));
    }

    #[tokio::test]
    async fn recorded_use_counts_opens_give_ups_gaps_and_the_rank_of_the_first_open() {
        let (core, order, generation) = capped().await;
        let opened = searched(&core, "one", &[&order[0], &order[1], &order[2]]).await;
        assert!(core.store.open_event(&opened, &order[2]).await.unwrap());
        let left = searched(&core, "two", &[&order[0]]).await;
        core.store
            .record_observation(&NewObservation {
                generation_id: generation,
                query: "two".into(),
                query_vec: vec![0.1, 0.2],
                embed_model: "x".into(),
                artifact_id: None,
                rank: None,
                source: Source::GaveUp,
                event_id: Some(left),
            })
            .await
            .unwrap();
        let gap = searched(&core, "three", &[&order[0]]).await;
        core.store
            .judge(&gap, Verdict::Gap, Labeller::Confirm)
            .await
            .unwrap();
        searched(&core, "four", &[&order[0]]).await;
        for abstained in [true, false] {
            core.store
                .record_ask(crate::store::asks::NewAsk {
                    abstained,
                    ..Default::default()
                })
                .await
                .unwrap();
        }

        let history = history(&core).await.unwrap();
        assert_eq!(history.len(), 2, "this month, and all");
        assert_eq!(
            Month {
                month: "all".into(),
                ..history[0].clone()
            },
            history[1]
        );
        let m = &history[1];
        assert_eq!((m.searches, m.answered, m.gave_up, m.gaps), (4, 1, 1, 1));
        assert_eq!(m.first_open, [0, 1, 0, 0, 0], "opened at the third place");
        assert_eq!((m.asks, m.abstained), (2, 1));
        let text = render(&run(&core).await.unwrap());
        assert!(text.starts_with("# Replayed on today's corpus"), "{text}");
        assert!(text.contains("25.0%") && text.contains("50.0%"), "{text}");
    }
}
