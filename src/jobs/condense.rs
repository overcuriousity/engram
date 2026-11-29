//! Condense: one artifact, one shorter version of itself. A draft losing a literal
//! (`merge::losses`) or a number (`verify::missing_numbers`) is refused unwritten.

use crate::core::Core;
use crate::core::judging::check::{Checked, Which, check, outage};
use crate::core::judging::state::Note;
use crate::error::{Error, Result};
use crate::store::jobs::Stage;

pub async fn arm(core: &Core, artifact_id: &str) -> Result<()> {
    core.store
        .rearm_idle_seq(Stage::Condense, "artifact", artifact_id, 0)
        .await
}

/// Whether the base may rewrite this note in place: live text a model wrote that nobody has
/// edited or marked. A passage is corpus text and is promoted; a capture's note is a person's.
pub(crate) async fn rewritable(core: &Core, c: &crate::store::artifacts::Chunk) -> Result<bool> {
    Ok(c.provenance.is_a_rewrite()
        && !c.protected
        && c.in_results()
        && !core.store.artifact_edited(&c.id).await?)
}

pub async fn run(core: &Core, artifact_id: &str) -> Result<()> {
    let c = core.store.get_artifact(artifact_id).await?;
    // Read again at the unit: an edit or a mark can land while it waits.
    if !rewritable(core, &c).await? {
        return Ok(());
    }
    // Re-checked at the unit: the write and the `enqueue` are in different databases, so a retry
    // can find the condensation already applied. A second version would make one undo close both
    // rows.
    if let Some(open) = core
        .store
        .open_action_on(&c.id, crate::store::actions::Kind::Condense)
        .await?
    {
        tracing::info!(
            artifact_id,
            action = %open.id,
            "this artifact is already condensed and the condensation stands; nothing written"
        );
        return Ok(());
    }
    // A taken-back condensation leaves no open row, so check that too, or a retry reverses the
    // undo.
    if core
        .store
        .action_was_undone(&c.id, crate::store::actions::Kind::Condense)
        .await?
    {
        tracing::info!(
            artifact_id,
            "this artifact's condensation was taken back; the queued rewrite is dropped"
        );
        return Ok(());
    }
    // Both gates re-read at the unit. `acts_on_corpus()` too: `may_act` is always true below
    // "full", and `jobs::retract` is off there, so nothing could undo it.
    if !core.evolve.autonomous.acts_on_corpus() {
        tracing::info!(
            artifact_id,
            "the corpus rules are switched off; the condensation is dropped"
        );
        return Ok(());
    }
    if !core.may_act(crate::store::actions::Job::Sleep).await? {
        tracing::info!(
            artifact_id,
            "budget spent; the condensation waits for the window to move"
        );
        return Ok(());
    }
    let writer = core
        .generator
        .as_ref()
        .ok_or_else(|| Error::Validation("no generator model configured".into()))?;
    let probes = core.store.rehearsals_of(&c.id).await?;
    let mut user = String::new();
    user.push_str(&format!(
        "Title: {}\n\n{}\n\n",
        c.title.clone().unwrap_or_else(|| "untitled".into()),
        c.text
    ));
    if !c.caveats.is_empty() {
        user.push_str(&format!("Caveats: {}\n\n", c.caveats.join(" | ")));
    }
    user.push_str("----- QUESTIONS IT HAS BEEN ANSWERING -----\n");
    for p in probes.iter().take(10) {
        user.push_str(&format!(
            "- {}\n",
            p.query.chars().take(200).collect::<String>()
        ));
    }
    let permit = core.gate.background().await;
    let reply = writer
        .complete(crate::infer::prompt::CONDENSE_SYSTEM, &user)
        .await;
    permit.finished();
    let g = crate::infer::prompt::parse_generation(&reply?)?;
    if g.text.len() >= c.text.len() {
        tracing::info!(artifact_id, "the rewrite is no shorter; nothing written");
        return Ok(());
    }
    let draft = crate::infer::prompt::MergedDraft {
        title: Some(g.title.clone()),
        text: g.text.clone(),
        category: g.category.clone(),
        tags: g.tags.clone(),
        caveats: g.caveats.clone(),
    };
    let lost = crate::jobs::merge::losses(std::slice::from_ref(&c), &draft);
    // Numbers too, which `merge::losses` must not check: in the same language, "1.22.0 or later"
    // becoming "a recent version" is a silent change. Caveats count: this checks for loss, not
    // prominence.
    let mut kept = g.text.clone();
    for cav in &g.caveats {
        kept.push(' ');
        kept.push_str(cav);
    }
    let numbers = crate::infer::verify::missing_numbers(&c.text, &c.caveats, &kept);
    if !lost.is_empty() || !numbers.is_empty() {
        tracing::info!(
            artifact_id,
            ?lost,
            ?numbers,
            "the rewrite would lose a literal or a number; refused"
        );
        return Ok(());
    }
    // A failed check is an outage, retried; too long to judge rests on the checks above.
    let original = Note {
        title: c.title.as_deref(),
        day: None,
        text: &c.text,
    };
    let rewrite = Note {
        title: Some(&g.title),
        day: None,
        text: &g.text,
    };
    match check(core, &c.id, &[original], &rewrite, Which::Both)
        .await
        .map_err(outage)?
    {
        Checked::Refused { question, yes } => {
            tracing::info!(artifact_id, question, yes, "the check refused the rewrite");
            return Ok(());
        }
        // A rewrite replaces the note's text, so one nothing checked is not written.
        Checked::Unjudged { detail } => {
            tracing::info!(artifact_id, %detail, "the rewrite could not be checked; left as it is");
            return Ok(());
        }
        Checked::Passed | Checked::TooLong => {}
    }
    let evidence = serde_json::json!({
        "rehearsals": probes.iter().map(|p| p.id.clone()).collect::<Vec<_>>(),
        "before_chars": c.text.len(),
        "after_chars": g.text.len(),
    });
    // An edit that landed during the model call wins: it is newer, and `losses()` was computed
    // against the old copy.
    let Some((action_id, n)) = core
        .store
        .condense_artifact(
            &c.id,
            Some(c.embed_rev),
            &g.text,
            Some(&g.title),
            &g.caveats,
            evidence,
        )
        .await?
    else {
        // Dropped, not retried: the rewrite describes text the base no longer holds.
        tracing::info!(
            artifact_id,
            rev = c.embed_rev,
            "the artifact was edited while this was being written; the rewrite is dropped"
        );
        return Ok(());
    };
    core.store.enqueue(Stage::Embed, "artifact", &c.id).await?;
    tracing::info!(artifact_id, action = %action_id, version = n, "condensed");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infer::fake::ScriptedCompleter;
    use crate::store::artifacts::NewSynthesized;
    use std::sync::Arc;

    async fn synthesized(core: &Core) -> String {
        synthesized_with(core, "A long explanation of why the loop mount needs `mount -o loop /dev/loop0` and how it was found after three dead ends.").await
    }

    async fn synthesized_with(core: &Core, text: &str) -> String {
        let src = core.store.insert_corpus("raw", "web", None).await.unwrap();
        let passage = core
            .store
            .insert_artifacts(
                &src.id,
                &[crate::store::artifacts::NewArtifact {
                    text: "verbatim".into(),
                    ..Default::default()
                }],
            )
            .await
            .unwrap()[0]
            .id
            .clone();
        core.store
            .insert_synthesized_artifact(
                &NewSynthesized {
                    text: text.into(),
                    title: Some("Loop mounts".into()),
                    category: None,
                    tags: vec![],
                    caveats: vec![],
                    cues: vec!["how do I loop mount".into()],
                },
                std::slice::from_ref(&passage),
            )
            .await
            .unwrap()
            .id
    }

    fn reply(text: &str) -> String {
        format!(
            r#"{{"artifact":{{"title":"Loop mounts","text":"{text}","category":null,"tags":[],"caveats":[]}}}}"#
        )
    }

    async fn core_with(replies: Vec<String>) -> (Core, Arc<ScriptedCompleter>) {
        let mut core = crate::core::test_support::test_core().await;
        core.evolve.autonomous = crate::config::Autonomy::Full;
        let writer = Arc::new(ScriptedCompleter::new(replies));
        core.generator = Some(writer.clone());
        (core, writer)
    }

    #[tokio::test]
    async fn a_rewrite_that_drops_a_literal_is_refused_without_writing() {
        let (core, writer) = core_with(vec![reply("The loop mount needs a recent version.")]).await;
        let id = synthesized(&core).await;
        let before = core.store.get_artifact(&id).await.unwrap();
        run(&core, &id).await.unwrap();
        assert_eq!(writer.calls(), 1);
        let after = core.store.get_artifact(&id).await.unwrap();
        assert_eq!(after.text, before.text);
        assert!(core.store.versions_of(&id).await.unwrap().is_empty());
        assert!(
            core.store
                .open_action_on(&id, crate::store::actions::Kind::Condense)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn a_rewrite_that_drops_a_number_out_of_prose_is_refused_without_writing() {
        let (core, writer) = core_with(vec![reply(
            "The loop mount needs a recent kernel and `mount -o loop /dev/loop0`.",
        )])
        .await;
        let id = synthesized_with(
            &core,
            "The loop mount requires 1.22.0 or later and is done with `mount -o loop /dev/loop0`, after three dead ends.",
        )
        .await;
        run(&core, &id).await.unwrap();
        assert_eq!(writer.calls(), 1);
        assert!(
            core.store.versions_of(&id).await.unwrap().is_empty(),
            "the version number went missing and the rewrite was written anyway"
        );
    }

    #[tokio::test]
    async fn a_shorter_rewrite_that_keeps_every_token_becomes_version_one_and_is_taken_back_by_uncondense()
     {
        let (core, _) = core_with(vec![reply(
            "The loop mount needs `mount -o loop /dev/loop0`.",
        )])
        .await;
        let id = synthesized(&core).await;
        let before = core.store.get_artifact(&id).await.unwrap();
        run(&core, &id).await.unwrap();
        let after = core.store.get_artifact(&id).await.unwrap();
        assert_eq!(
            after.text,
            "The loop mount needs `mount -o loop /dev/loop0`."
        );
        assert_eq!(after.embed_rev, before.embed_rev + 1);
        let versions = core.store.versions_of(&id).await.unwrap();
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].text, before.text);
        let action = core
            .store
            .open_action_on(&id, crate::store::actions::Kind::Condense)
            .await
            .unwrap()
            .expect("journaled");
        assert!(
            core.store.live_job(Stage::Embed, &id).await.unwrap(),
            "the new text is re-embedded"
        );

        core.uncondense(&action.id, crate::store::actions::UndoneBy::Operator)
            .await
            .unwrap();
        let back = core.store.get_artifact(&id).await.unwrap();
        assert_eq!(back.text, before.text);
        assert!(
            core.store
                .action_was_undone(&id, crate::store::actions::Kind::Condense)
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn an_artifact_that_is_already_condensed_is_not_condensed_again() {
        let (core, writer) = core_with(vec![
            reply("The loop mount needs `mount -o loop /dev/loop0`."),
            reply("Needs `mount -o loop /dev/loop0`."),
        ])
        .await;
        let id = synthesized(&core).await;
        run(&core, &id).await.unwrap();
        assert_eq!(core.store.versions_of(&id).await.unwrap().len(), 1);

        run(&core, &id).await.unwrap();

        assert_eq!(writer.calls(), 1, "the second run spends no model call");
        assert_eq!(
            core.store.versions_of(&id).await.unwrap().len(),
            1,
            "one nomination, one version"
        );
    }

    #[tokio::test]
    async fn a_condensation_that_was_taken_back_is_not_written_again_by_a_retry() {
        let (core, writer) = core_with(vec![
            reply("The loop mount needs `mount -o loop /dev/loop0`."),
            reply("Needs `mount -o loop /dev/loop0`."),
        ])
        .await;
        let id = synthesized(&core).await;
        let before = core.store.get_artifact(&id).await.unwrap().text;
        run(&core, &id).await.unwrap();
        let action = core
            .store
            .open_action_on(&id, crate::store::actions::Kind::Condense)
            .await
            .unwrap()
            .expect("journaled");
        core.uncondense(&action.id, crate::store::actions::UndoneBy::Operator)
            .await
            .unwrap();

        run(&core, &id).await.unwrap();

        assert_eq!(
            writer.calls(),
            1,
            "the retry spent a model call re-doing an undone condensation"
        );
        assert_eq!(
            core.store.get_artifact(&id).await.unwrap().text,
            before,
            "the operator's undo was reversed by a retry"
        );
    }

    #[tokio::test]
    async fn an_edit_made_while_the_rewrite_was_being_written_is_not_reverted() {
        let (core, _) = core_with(vec![reply(
            "The loop mount needs `mount -o loop /dev/loop0`.",
        )])
        .await;
        let id = synthesized(&core).await;
        // The scripted writer answers instantly, so the window is opened by bumping the revision,
        // as an edit does.
        let read_at = core.store.get_artifact(&id).await.unwrap().embed_rev;
        let edited = "Loop mounts need `mount -o loop /dev/loop0` and `losetup -f`.";
        core.store.update_artifact_text(&id, edited).await.unwrap();

        let written = core
            .store
            .condense_artifact(
                &id,
                Some(read_at),
                "The loop mount needs `mount -o loop /dev/loop0`.",
                Some("Loop mounts"),
                &[],
                serde_json::json!({}),
            )
            .await
            .unwrap();

        assert!(written.is_none(), "the stale rewrite was written anyway");
        assert_eq!(
            core.store.get_artifact(&id).await.unwrap().text,
            edited,
            "the edit stands"
        );
        assert!(
            core.store.versions_of(&id).await.unwrap().is_empty(),
            "and nothing was journaled for a write that did not happen"
        );
    }

    #[tokio::test]
    async fn a_rewrite_no_shorter_and_a_spent_budget_both_write_nothing() {
        let (core, writer) = core_with(vec![reply(
            "A long explanation of why the loop mount needs `mount -o loop /dev/loop0` and how it was found after three dead ends, again.",
        )])
        .await;
        let id = synthesized(&core).await;
        run(&core, &id).await.unwrap();
        assert_eq!(writer.calls(), 1);
        assert!(core.store.versions_of(&id).await.unwrap().is_empty());

        let (mut core, writer) = core_with(vec![reply("`mount -o loop /dev/loop0`")]).await;
        core.evolve.max_actions_per_day = 0;
        let id = synthesized(&core).await;
        run(&core, &id).await.unwrap();
        assert_eq!(writer.calls(), 0, "the budget is read before the call");
        assert!(core.store.versions_of(&id).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_row_armed_under_full_writes_nothing_once_the_permission_is_gone() {
        for level in [
            crate::config::Autonomy::Off,
            crate::config::Autonomy::Ranking,
        ] {
            let (mut core, writer) = core_with(vec![reply("`mount -o loop /dev/loop0`")]).await;
            let id = synthesized(&core).await;
            arm(&core, &id).await.unwrap();
            core.evolve.autonomous = level;
            run(&core, &id).await.unwrap();
            assert_eq!(
                writer.calls(),
                0,
                "the permission is read before the call: {level:?}"
            );
            assert!(
                core.store.versions_of(&id).await.unwrap().is_empty(),
                "an artifact the operator did not permit rewriting was rewritten: {level:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_condensation_that_fails_the_check_changes_nothing() {
        let (mut core, writer) = core_with(vec![reply(
            "The loop mount needs `mount -o loop /dev/loop0`.",
        )])
        .await;
        let check = Arc::new(crate::core::judging::check::test_support::judge(0.03, 0.9));
        core.decider = check.clone();
        let id = synthesized(&core).await;
        let before = core.store.get_artifact(&id).await.unwrap();

        run(&core, &id).await.unwrap();

        assert_eq!((writer.calls(), check.calls()), (1, 1));
        assert_eq!(
            core.store.get_artifact(&id).await.unwrap().text,
            before.text
        );
        assert!(core.store.versions_of(&id).await.unwrap().is_empty());
        assert!(
            core.store
                .open_action_on(&id, crate::store::actions::Kind::Condense)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn a_lost_literal_in_a_condensation_is_caught_before_the_model_is_asked() {
        let (mut core, _) = core_with(vec![reply("The loop mount needs a recent version.")]).await;
        let check = Arc::new(crate::core::judging::check::test_support::judge(0.9, 0.9));
        core.decider = check.clone();
        let id = synthesized(&core).await;
        run(&core, &id).await.unwrap();
        assert_eq!(check.calls(), 0);
        assert!(core.store.versions_of(&id).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_condensation_too_long_to_check_rests_on_the_literal_checks() {
        let (mut core, _) = core_with(vec![reply(
            "The loop mount needs `mount -o loop /dev/loop0`.",
        )])
        .await;
        let check = Arc::new(crate::core::judging::check::test_support::judge(0.01, 0.01));
        check.set_context_tokens(200);
        core.decider = check.clone();
        let id = synthesized(&core).await;
        run(&core, &id).await.unwrap();
        assert_eq!(check.calls(), 0);
        assert_eq!(core.store.versions_of(&id).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_condensation_whose_check_errs_is_retried() {
        let (mut core, _) = core_with(vec![reply(
            "The loop mount needs `mount -o loop /dev/loop0`.",
        )])
        .await;
        core.decider = Arc::new(crate::infer::fake::RuleDecider::new(|_, _| {
            Err(Error::Inference {
                role: "decide",
                detail: "down".into(),
            })
        }));
        let id = synthesized(&core).await;
        assert!(run(&core, &id).await.unwrap_err().retryable());
        assert!(core.store.versions_of(&id).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_condensation_the_check_will_not_judge_is_not_written_and_not_retried() {
        let (mut core, _) = core_with(vec![reply(
            "The loop mount needs `mount -o loop /dev/loop0`.",
        )])
        .await;
        core.decider = Arc::new(crate::infer::fake::RuleDecider::new(|_, _| {
            Err(Error::InferenceRejected {
                role: "decide",
                detail: "400".into(),
            })
        }));
        let id = synthesized(&core).await;
        let before = core.store.get_artifact(&id).await.unwrap().text;
        run(&core, &id).await.unwrap();
        assert!(core.store.versions_of(&id).await.unwrap().is_empty());
        assert_eq!(core.store.get_artifact(&id).await.unwrap().text, before);
    }

    #[tokio::test]
    async fn only_text_a_model_wrote_and_nobody_touched_or_marked_is_condensed() {
        use crate::store::artifacts::{NewArtifact, Provenance};
        const LONG: &str = "A long explanation of why the loop mount needs `mount -o loop /dev/loop0` and how it was found after three dead ends.";
        let shorter = "The loop mount needs `mount -o loop /dev/loop0`.";
        let (core, writer) = core_with(vec![reply(shorter)]).await;

        // What a person typed beside a capture, and the source's own words.
        let src = core.store.insert_corpus("raw", "web", None).await.unwrap();
        for provenance in [Provenance::Note, Provenance::Passage] {
            let id = core
                .store
                .insert_artifacts_with_provenance(
                    &src.id,
                    &[NewArtifact {
                        text: LONG.into(),
                        ..Default::default()
                    }],
                    provenance,
                )
                .await
                .unwrap()[0]
                .id
                .clone();
            run(&core, &id).await.unwrap();
            assert_eq!(core.store.get_artifact(&id).await.unwrap().text, LONG);
        }
        // A model's rewrite a person has edited is theirs.
        let edited = synthesized(&core).await;
        core.store
            .update_artifact_text(&edited, LONG)
            .await
            .unwrap();
        run(&core, &edited).await.unwrap();
        assert_eq!(core.store.get_artifact(&edited).await.unwrap().text, LONG);
        // And one marked "keep as written" stays as written.
        let marked = synthesized(&core).await;
        core.store.set_protected(&marked, true).await.unwrap();
        run(&core, &marked).await.unwrap();
        assert_eq!(core.store.get_artifact(&marked).await.unwrap().text, LONG);
        assert_eq!(
            writer.calls(),
            0,
            "the writer was asked to rewrite a person's text"
        );

        // The mark cleared, the same note is the base's to condense again.
        core.store.set_protected(&marked, false).await.unwrap();
        run(&core, &marked).await.unwrap();
        assert_eq!(writer.calls(), 1);
        assert_eq!(
            core.store.get_artifact(&marked).await.unwrap().text,
            shorter
        );
    }
}
