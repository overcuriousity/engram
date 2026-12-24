//! A Nextcloud to-do as a note: kept as written, never read for dates, and its reminder with it.

use crate::core::Core;
use crate::error::{Error, Result};
use crate::store::artifacts::ArtifactStatus;
use crate::store::corpora::{CorpusStatus, NewTodoNote};
use crate::store::jobs::Stage;
use crate::store::todo_links::Link;
use crate::todo_sync::Side;

/// Its own value: what engram does to a capture by itself, it does not do to one of these.
pub const ORIGIN_TODO: &str = "nextcloud";

const UNTITLED: &str = "Untitled to-do";

/// The note's whole text. A to-do without a title is named by what `parts_of` finds first.
pub fn text_of(title: &str, description: &str) -> String {
    // On one line, or `parts_of` would take the rest of a title for the description.
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    match (title.is_empty(), description.trim().is_empty()) {
        (true, true) => UNTITLED.into(),
        (true, false) => description.trim().into(),
        (false, true) => title,
        (false, false) => format!("{title}\n\n{description}"),
    }
}

/// The title and the description a note's text stands for: the first line that says something, and
/// the rest.
pub fn parts_of(text: &str) -> (String, String) {
    let text = text.trim();
    let (title, rest) = text.split_once('\n').unwrap_or((text, ""));
    (title.trim().into(), rest.trim().into())
}

impl Core {
    /// Corpus, note, moment and link in one transaction, so a crash leaves all or nothing. Fills
    /// `moment_id`, `artifact_id`, `made_there` and `note_text` of `link`.
    pub async fn note_from_todo(&self, side: &Side, tz: &str, link: Link) -> Result<Link> {
        let text = text_of(&side.title, &side.description);
        let (title, _) = parts_of(&text);
        let now = self.clock.now();
        let slot = link.series.as_ref().map(|s| s.slot);
        let rule = link.series.as_ref().map(|s| s.rule.clone());
        // A series has no date without a day, so the rule's stands in.
        let due = side.due.or(slot);
        let link = self
            .store
            .insert_todo_note(
                NewTodoNote {
                    title: &title,
                    text: &text,
                    tz,
                    due,
                    rule: rule.as_deref(),
                    slot: slot.filter(|slot| Some(*slot) != due),
                    // What is overdue on arrival is not news to the person who wrote it.
                    notified_at: due.filter(|due| *due <= now).map(|_| now),
                },
                link,
            )
            .await?;
        // The note stands from here on: reconcile and the background pass arm what these do not.
        if let Err(e) = self
            .store
            .enqueue(Stage::Embed, "artifact", &link.artifact_id)
            .await
        {
            tracing::warn!(artifact_id = %link.artifact_id, error = %e, "could not queue a to-do's note for indexing");
        }
        if let Err(e) = self.store.rearm_remind().await {
            tracing::warn!(error = %e, "could not re-arm Remind after a to-do came in");
        }
        Ok(link)
    }

    /// The to-do's text over the note's and its kept original, the latter alone where a person's
    /// edit already says this. The caller stores `text_of` as the link's `note_text`. Untouched: a
    /// note in Trash, one the to-do did not make, or one its reminder has left.
    pub async fn rewrite_todo_note(
        &self,
        link: &Link,
        title: &str,
        description: &str,
    ) -> Result<()> {
        let text = text_of(title, description);
        let (title, _) = parts_of(&text);
        self.free_what_it_stood_for(link, &text).await?;
        if let Some(artifact_id) = self
            .store
            .rewrite_todo_note(&link.uid, &link.moment_id, &title, &text)
            .await?
        {
            self.store
                .enqueue(Stage::Embed, "artifact", &artifact_id)
                .await?;
        }
        Ok(())
    }

    /// A person may have hidden another note behind this one. Under a new text it no longer says
    /// what that note said. Before the rewrite, so a failure here is met again by the next one.
    async fn free_what_it_stood_for(&self, link: &Link, text: &str) -> Result<()> {
        use crate::store::actions::{Kind, UndoneBy};
        let Some(m) = self.store.moment(&link.moment_id).await? else {
            return Ok(());
        };
        let note = self.store.get_artifact(&m.artifact_id).await?;
        if note.text == text
            || note.status == ArtifactStatus::Trashed
            || !self.store.is_todo_note(&m.id, &note.id).await?
        {
            return Ok(());
        }
        for id in self.store.artifacts_superseded_by(&note.id).await? {
            // What a person put in Trash since stays there.
            if self.store.get_artifact(&id).await?.status == ArtifactStatus::Trashed {
                continue;
            }
            self.unsupersede(&id).await?;
            self.store
                .undo_action_on(
                    &id,
                    Kind::Supersede,
                    UndoneBy::Evidence,
                    "what replaced it was rewritten on the server",
                )
                .await?;
        }
        Ok(())
    }

    /// The to-do of an open reminder was deleted in Nextcloud. Its note goes to Trash, the reminder
    /// still on it, where nobody added anything to it; else the reminder alone goes. True when the
    /// note went to Trash or is there already, so a pass may ask again.
    pub async fn remove_for_todo(&self, link: &Link) -> Result<bool> {
        let Some(m) = self.store.moment(&link.moment_id).await? else {
            return Ok(false);
        };
        if m.done_at.is_some() {
            return Ok(false);
        }
        if self.store.get_artifact(&m.artifact_id).await?.status == ArtifactStatus::Trashed {
            return Ok(true);
        }
        let trashed = link.made_there && self.is_untouched(link, &m.artifact_id).await?;
        if trashed {
            self.trash_artifact(&m.artifact_id).await?;
        } else {
            self.store.end_linked_reminder(link).await?;
        }
        self.store.rearm_remind().await?;
        Ok(trashed)
    }

    async fn is_untouched(&self, link: &Link, artifact_id: &str) -> Result<bool> {
        let note = self.store.get_artifact(artifact_id).await?;
        let Some(synced) = link.note_text.as_deref() else {
            return Ok(false);
        };
        Ok(note.text == synced
            && note.title.as_deref() == Some(parts_of(synced).0.as_str())
            && self
                .store
                .is_todo_note(&link.moment_id, artifact_id)
                .await?
            && !self.store.has_moments_beside(link, artifact_id).await?)
    }

    /// All that is left to do for a to-do's note, whichever stage was asked for: nothing cuts,
    /// rewrites or reads it.
    pub(crate) async fn index_todo_note(&self, corpus_id: &str) -> Result<()> {
        self.store
            .set_corpus_status(corpus_id, CorpusStatus::Embedding)
            .await?;
        self.store
            .rearm_idle_seq(Stage::Embed, "corpus", corpus_id, 0)
            .await
    }

    pub(crate) async fn is_todo_corpus(&self, corpus_id: &str) -> Result<bool> {
        Ok(self
            .store
            .corpus_origin(corpus_id)
            .await?
            .ok_or(Error::NotFound)?
            .origin
            == ORIGIN_TODO)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::context::Clock;
    use crate::core::moments::{Intent, intent_refused};
    use crate::core::search::SearchQuery;
    use crate::core::test_support::test_core;
    use crate::infer::fake::{FAKE_BUDGET, FakeDecider, RecordingSynthesizer, StrictEmbedder};
    use crate::jobs::test_support::drain;
    use crate::store::artifacts::{Chunk, EmbedState};
    use crate::store::moments::{Kind, Moment, NewMoment, Source};
    use crate::store::pairs::PairState;
    use crate::store::segments::SegmentState;
    use crate::store::todo_links::State;
    use crate::store::todo_links::tests::only_link;
    use std::sync::Arc;

    const ACCOUNT: &str = "ada@https://cloud.example";
    const NOW: i64 = 1_787_320_320;
    /// Ahead of the real clock too, which most of these run on.
    const LATER: i64 = 4_000_000_000;

    fn side(title: &str, description: &str, due: Option<i64>) -> Side {
        Side {
            title: title.into(),
            description: description.into(),
            due,
            ..Side::default()
        }
    }

    fn unlinked(uid: &str, base: &Side) -> Link {
        Link {
            uid: uid.into(),
            account: ACCOUNT.into(),
            moment_id: String::new(),
            artifact_id: String::new(),
            list: "/cal/tasks/".into(),
            href: format!("/cal/tasks/{uid}.ics"),
            etag: Some("\"1\"".into()),
            state: State::Linked,
            made_there: true,
            base: base.clone(),
            note_text: None,
            edited: 0,
            dropped: None,
            refused: None,
            keep: false,
            series: None,
        }
    }

    async fn arrives(core: &Core, uid: &str, s: &Side) -> Link {
        core.note_from_todo(s, "Europe/Berlin", unlinked(uid, s))
            .await
            .unwrap()
    }

    async fn note(core: &Core, l: &Link) -> Chunk {
        core.store.get_artifact(&l.artifact_id).await.unwrap()
    }

    async fn corpus_of(core: &Core, l: &Link) -> crate::store::corpora::Corpus {
        let id = note(core, l).await.corpus_id.unwrap();
        core.store.get_corpus(&id).await.unwrap()
    }

    async fn moment(core: &Core, l: &Link) -> Option<Moment> {
        core.store.moment(&l.moment_id).await.unwrap()
    }

    async fn found(core: &Core, q: &str) -> Vec<String> {
        let q = SearchQuery {
            q: q.into(),
            limit: 10,
            tags: vec![],
            category: None,
            mark: false,
            include_deprecated: false,
            include_superseded: false,
            rerank: false,
            explain: false,
        };
        core.search(&q, crate::store::feedback::Door::Judge)
            .await
            .unwrap()
            .into_iter()
            .map(|h| h.artifact_id)
            .collect()
    }

    async fn is_refused(core: &Core, l: &Link) -> bool {
        intent_refused(&corpus_of(core, l).await.metadata, Intent::Remind)
    }

    #[test]
    fn parts_and_text_round_trip() {
        for (title, description) in [
            ("Water the plants", ""),
            ("Water the plants", "The fern first.\n\nThen the rest."),
            ("Grüße an Zoë", "- eins\n- zwei"),
        ] {
            let text = text_of(title, description);
            assert_eq!(parts_of(&text), (title.into(), description.into()));
        }
        assert_eq!(text_of("A", "b"), "A\n\nb");
        assert_eq!(text_of("  two\nlines ", "b"), "two lines\n\nb");
        assert_eq!(
            parts_of(&text_of(" ", "\nThe fern\nand the rest")),
            ("The fern".into(), "and the rest".into())
        );
        assert_eq!(text_of("", " \n"), "Untitled to-do");
        assert_eq!(
            parts_of("\n\n A \n\n\n b\nc \n"),
            ("A".into(), "b\nc".into())
        );
        assert_eq!(parts_of(""), (String::new(), String::new()));
    }

    #[tokio::test]
    async fn a_todo_becomes_one_searchable_note() {
        let mut core = test_core().await;
        let synth = Arc::new(RecordingSynthesizer::new(FAKE_BUDGET));
        core.synthesizer = Some(synth.clone());
        let s = side("Water the plants", "The fern first.", Some(LATER));
        let l = arrives(&core, "u1", &s).await;
        assert_eq!(
            core.store.todo_links(ACCOUNT).await.unwrap(),
            vec![l.clone()],
            "the link is stored with the note"
        );
        drain(&core).await;

        let c = corpus_of(&core, &l).await;
        assert_eq!(c.origin, ORIGIN_TODO);
        assert_eq!(c.title_hint.as_deref(), Some("Water the plants"));
        assert_eq!(c.status, CorpusStatus::Ready);
        let all = core.store.artifacts_for_corpus(&c.id).await.unwrap();
        assert_eq!(all.len(), 1);
        let n = &all[0];
        assert!(n.in_results());
        assert!(
            !n.protected,
            "the mark is a person's; the origin keeps the text"
        );
        assert_eq!(n.title.as_deref(), Some("Water the plants"));
        assert_eq!(n.text, "Water the plants\n\nThe fern first.");
        assert_eq!(l.note_text.as_deref(), Some(n.text.as_str()));
        assert_eq!(found(&core, "fern").await, vec![n.id.clone()]);
        assert!(synth.judged().is_empty(), "nothing wrote or judged it");

        let m = moment(&core, &l).await.unwrap();
        assert_eq!((m.at, m.source), (Some(LATER), Source::Set));
        assert_eq!(m.tz, "Europe/Berlin");
        assert_eq!(m.artifact_id, n.id);
    }

    #[tokio::test]
    async fn a_date_in_its_text_makes_no_second_reminder() {
        let core = test_core().await;
        let s = side("Remind me tomorrow at 9", "or on 2027-01-05", Some(LATER));
        let l = arrives(&core, "u1", &s).await;
        drain(&core).await;
        let c = corpus_of(&core, &l).await;

        // Every way back into the reading stages.
        core.reprocess(&c.id, Stage::Synthesize).await.unwrap();
        drain(&core).await;
        core.release_parked(&c.id).await.unwrap();
        drain(&core).await;
        assert!(!core.reread_uncovered(&c.id, 1, i64::MAX).await.unwrap());
        core.store.reset_segment(&c.id, 0, true).await.unwrap();
        crate::jobs::reconcile::run(&core).await.unwrap();
        drain(&core).await;

        assert_eq!(
            core.store.segment_state(&c.id, 0).await.unwrap(),
            Some(SegmentState::Done)
        );
        assert_eq!(corpus_of(&core, &l).await.status, CorpusStatus::Ready);
        assert_eq!(
            core.store.count_moments_on(&l.artifact_id).await.unwrap(),
            1
        );
        assert_eq!(
            core.store.artifacts_for_corpus(&c.id).await.unwrap().len(),
            1
        );
        assert!(!core.can_be_a_reminder(&l.artifact_id).await.unwrap());
    }

    #[tokio::test]
    async fn equal_todos_stay_two_notes() {
        let mut core = test_core().await;
        core.decider = Arc::new(FakeDecider::saying(0.99));
        let s = side("Water the plants", "", Some(LATER));
        let a = arrives(&core, "u1", &s).await;
        let b = arrives(&core, "u2", &s).await;
        assert_ne!(a.artifact_id, b.artifact_id);
        drain(&core).await;

        core.store
            .record_pair(&a.artifact_id, &b.artifact_id, 1.0)
            .await
            .unwrap();
        crate::jobs::consolidate::run(&core).await.unwrap();
        drain(&core).await;
        let pair = {
            let id: i64 = sqlx::query_scalar!(r#"SELECT id AS "id!" FROM artifact_pairs"#)
                .fetch_one(&core.store.pool)
                .await
                .unwrap();
            core.store.get_pair(id).await.unwrap()
        };
        for pick in ["a_replaces_b", "b_replaces_a", "duplicate", "vacuous"] {
            crate::jobs::dedupe::carry_out(&core, &pair, pick, "d")
                .await
                .unwrap();
            drain(&core).await;
        }
        core.store
            .set_pair_state(
                pair.id,
                PairState::NearIdentical,
                None,
                crate::store::pairs::DecidedBy::Model,
            )
            .await
            .unwrap();
        crate::jobs::consolidate::run(&core).await.unwrap();
        drain(&core).await;

        for l in [&a, &b] {
            assert!(core.complete_moment(&l.moment_id).await.unwrap());
        }
        crate::jobs::consolidate::run(&core).await.unwrap();
        crate::jobs::dedupe::carry_out(&core, &pair, "duplicate", "d")
            .await
            .unwrap();
        for l in [&a, &b] {
            assert!(note(&core, l).await.in_results());
            assert_eq!(moment(&core, l).await.unwrap().artifact_id, l.artifact_id);
        }
        assert!(
            corpus_of(&core, &b).await.near_dupe_of.is_none(),
            "nor is one flagged against the other"
        );
    }

    #[tokio::test]
    async fn a_todo_that_comes_back_beside_its_trashed_note_is_a_new_note() {
        let core = test_core().await;
        let s = side("Water the plants", "", Some(LATER));
        let old = arrives(&core, "u1", &s).await;
        assert!(core.remove_for_todo(&old).await.unwrap());
        core.store.delete_todo_link(ACCOUNT, "u1").await.unwrap();

        let new = arrives(&core, "u1", &s).await;
        assert_ne!(new.artifact_id, old.artifact_id);
        assert!(note(&core, &new).await.in_results());
        // Away from the shared text and back to it.
        core.rewrite_todo_note(&new, "Water the fern", "")
            .await
            .unwrap();
        core.rewrite_todo_note(&new, "Water the plants", "")
            .await
            .unwrap();
        assert_eq!(corpus_of(&core, &new).await.raw_text, "Water the plants");
    }

    #[tokio::test]
    async fn a_long_todo_stays_one_note() {
        // Over the configured limit, and over one only the endpoint knows of.
        for limit in [1_000, 100_000] {
            let mut core = test_core().await;
            core.embedder = Arc::new(StrictEmbedder::new(
                crate::core::test_support::TEST_DIM,
                limit,
            ));
            let body = "word and\n\nanother ".repeat(6_667);
            let l = arrives(&core, "u1", &side("A long one", &body, Some(LATER))).await;
            drain(&core).await;

            let c = corpus_of(&core, &l).await;
            assert_eq!(c.status, CorpusStatus::Ready, "limit {limit}");
            let all = core.store.artifacts_for_corpus(&c.id).await.unwrap();
            assert_eq!(all.len(), 1, "limit {limit}");
            assert_eq!(all[0].id, l.artifact_id);
            assert_eq!(all[0].text, text_of("A long one", &body));
            assert_eq!(all[0].embed_state, EmbedState::Embedded);
            assert_eq!(moment(&core, &l).await.unwrap().artifact_id, l.artifact_id);
        }
    }

    #[tokio::test]
    async fn a_title_longer_than_the_embedder_takes_is_still_indexed() {
        let mut core = test_core().await;
        core.embedder = Arc::new(StrictEmbedder::new(
            crate::core::test_support::TEST_DIM,
            1_000,
        ));
        let l = arrives(&core, "u1", &side(&"fern ".repeat(12_000), "", Some(LATER))).await;
        drain(&core).await;
        assert_eq!(note(&core, &l).await.embed_state, EmbedState::Embedded);
        assert_eq!(corpus_of(&core, &l).await.status, CorpusStatus::Ready);
    }

    #[tokio::test]
    async fn a_rewrite_replaces_the_source_too() {
        let core = test_core().await;
        let l = arrives(
            &core,
            "u1",
            &side("Water the plants", "The fern first.", Some(LATER)),
        )
        .await;
        drain(&core).await;
        let before = corpus_of(&core, &l).await;

        core.rewrite_todo_note(&l, "Feed the cat", "Dry food.\nAnd water.\nTwice.")
            .await
            .unwrap();
        drain(&core).await;
        core.reprocess(&before.id, Stage::Synthesize).await.unwrap();
        drain(&core).await;

        let text = "Feed the cat\n\nDry food.\nAnd water.\nTwice.";
        let c = corpus_of(&core, &l).await;
        assert_eq!(c.raw_text, text);
        assert_ne!(c.content_hash, before.content_hash);
        assert_eq!(c.title_hint.as_deref(), Some("Feed the cat"));
        let all = core.store.artifacts_for_corpus(&c.id).await.unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, l.artifact_id);
        assert_eq!(all[0].text, text);
        assert_eq!(all[0].title.as_deref(), Some("Feed the cat"));
        assert_eq!(all[0].corpus_span.as_ref().unwrap().end_line, 5);
        let w = core.store.segments_for_corpus(&c.id).await.unwrap();
        assert_eq!((w.len(), w[0].text.as_str()), (1, text));
        assert_eq!(found(&core, "cat").await, vec![l.artifact_id.clone()]);
        assert!(moment(&core, &l).await.is_some());
        assert!(
            core.store.todo_links(ACCOUNT).await.unwrap()[0].edited == 0,
            "the server's edit is not a person's in engram"
        );
    }

    #[tokio::test]
    async fn settling_an_edit_made_here_moves_only_the_kept_original() {
        let core = test_core().await;
        let l = arrives(&core, "u1", &side("Water the plants", "", Some(LATER))).await;
        core.store
            .update_artifact_text(&l.artifact_id, "Water the plants\n\nNot the cactus.")
            .await
            .unwrap();
        core.store
            .enqueue(Stage::Embed, "artifact", &l.artifact_id)
            .await
            .unwrap();
        drain(&core).await;
        let before = note(&core, &l).await;
        assert_eq!(corpus_of(&core, &l).await.raw_text, "Water the plants");

        let (title, description) = parts_of(&before.text);
        core.rewrite_todo_note(&l, &title, &description)
            .await
            .unwrap();
        let after = note(&core, &l).await;
        assert_eq!(after.embed_rev, before.embed_rev);
        assert_eq!(after.embed_state, EmbedState::Embedded);
        assert!(
            !core
                .store
                .live_job(Stage::Embed, &l.artifact_id)
                .await
                .unwrap()
        );
        assert_eq!(corpus_of(&core, &l).await.raw_text, before.text);
        assert_eq!(after.corpus_span.unwrap().end_line, 3);
    }

    #[tokio::test]
    async fn a_rewrite_never_reaches_a_note_the_todo_did_not_make() {
        let core = test_core().await;
        let a = arrives(&core, "u1", &side("Water the plants", "", Some(LATER))).await;
        let b = arrives(&core, "u2", &side("Feed the cat", "", None)).await;
        drain(&core).await;
        // As when a person replaces the one by the other.
        core.supersede(&a.artifact_id, &b.artifact_id)
            .await
            .unwrap();
        assert_eq!(
            moment(&core, &a).await.unwrap().artifact_id,
            b.artifact_id,
            "the reminder went along"
        );
        core.rewrite_todo_note(&a, "Water the fern", "")
            .await
            .unwrap();
        assert_eq!(note(&core, &b).await.text, "Feed the cat");
        assert!(!core.remove_for_todo(&a).await.unwrap());
        assert!(note(&core, &b).await.in_results());
        assert!(moment(&core, &b).await.is_some());
    }

    async fn repeats(core: &Core, s: &Side, slot: i64) -> Link {
        let mut l = unlinked("u1", s);
        l.series = Some(crate::todo_sync::Series {
            rule: "FREQ=WEEKLY".into(),
            slot,
            left: None,
            lines: vec!["RRULE:FREQ=WEEKLY".into()],
            ..Default::default()
        });
        core.note_from_todo(s, "Europe/Berlin", l).await.unwrap()
    }

    #[tokio::test]
    async fn a_series_becomes_one_note_and_one_reminder() {
        const WEEK: i64 = 7 * 86_400;
        // As the rule has it, moved alone, and an entry with a start only.
        for (due, at, slot) in [
            (Some(LATER), LATER, None),
            (Some(LATER + 60), LATER + 60, Some(LATER)),
            (None, LATER, None),
        ] {
            let core = test_core().await;
            let l = repeats(&core, &side("Water the plants", "", due), LATER).await;
            drain(&core).await;
            assert_eq!(only_link(&core).await, l);
            assert_eq!(l.series.as_ref().unwrap().slot, LATER);
            let c = corpus_of(&core, &l).await;
            let notes = core.store.artifacts_for_corpus(&c.id).await.unwrap();
            assert_eq!(notes.len(), 1);
            let on_it = core.store.count_moments_on(&l.artifact_id).await.unwrap();
            assert_eq!(on_it, 1);
            let m = moment(&core, &l).await.unwrap();
            assert_eq!(m.rule.as_deref(), Some("FREQ=WEEKLY"));
            assert_eq!((m.at, m.slot, m.done_at), (Some(at), slot, None));
            assert_eq!(m.series_id.as_ref(), Some(&m.id));

            assert!(core.complete_moment(&m.id).await.unwrap());
            let next = core.store.open_due_for_artifact(&l.artifact_id).await;
            let next = next.unwrap().unwrap();
            // Berlin's clocks do not change in that week.
            assert_eq!(next.at, Some(LATER + WEEK), "counted from the rule's date");
        }
    }

    #[tokio::test]
    async fn an_untouched_series_note_goes_to_trash_with_its_finished_dates() {
        for added in [false, true] {
            let core = test_core().await;
            let s = side("Water the plants", "", Some(LATER));
            let mut l = repeats(&core, &s, LATER).await;
            drain(&core).await;
            assert!(core.complete_moment(&l.moment_id).await.unwrap());
            let next = core.store.open_due_for_artifact(&l.artifact_id).await;
            l.moment_id = next.unwrap().unwrap().id;
            core.store.save_todo_link(&l).await.unwrap();
            if added {
                let own = NewMoment {
                    artifact_id: l.artifact_id.clone(),
                    kind: Kind::Due,
                    at: Some(LATER + 5),
                    tz: "UTC".into(),
                    rule: None,
                    source: Source::Set,
                    span: None,
                    series_id: None,
                };
                core.store.insert_moment(&own).await.unwrap();
            }
            assert_eq!(core.remove_for_todo(&l).await.unwrap(), !added);
            let trashed = note(&core, &l).await.status == ArtifactStatus::Trashed;
            assert_eq!(trashed, !added, "a reminder of the person's own keeps it");
        }
    }

    #[tokio::test]
    async fn finishing_retires_the_note_and_reopening_returns_it() {
        let core = test_core().await;
        let l = arrives(&core, "u1", &side("Water the plants", "", Some(LATER))).await;
        drain(&core).await;
        let c = corpus_of(&core, &l).await;
        assert!(core.complete_moment(&l.moment_id).await.unwrap());
        assert!(core.store.is_retired(&c.id).await.unwrap());
        core.uncomplete_moment(&l.moment_id).await.unwrap();
        assert!(!core.store.is_retired(&c.id).await.unwrap());
    }

    #[tokio::test]
    async fn an_overdue_todo_is_not_pushed_on_arrival() {
        let mut core = test_core().await;
        core.clock = Clock::Fixed(NOW);
        let l = arrives(&core, "u1", &side("Water the plants", "", Some(NOW - 60))).await;
        assert_eq!(moment(&core, &l).await.unwrap().notified_at, Some(NOW));
        for at in [NOW, NOW + 86_400] {
            assert!(core.store.due_owed(at).await.unwrap().is_empty());
        }
        assert_eq!(core.store.open_due(NOW, NOW).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_future_one_is_pushed_when_due() {
        let mut core = test_core().await;
        core.clock = Clock::Fixed(NOW);
        let l = arrives(&core, "u1", &side("Water the plants", "", Some(LATER))).await;
        assert!(core.store.due_owed(NOW).await.unwrap().is_empty());
        let owed = core.store.due_owed(LATER).await.unwrap();
        assert_eq!(owed.len(), 1);
        assert_eq!(owed[0].moment.id, l.moment_id);
        assert_eq!(owed[0].title, "Water the plants");
    }

    #[tokio::test]
    async fn removal_trashes_an_untouched_note() {
        let core = test_core().await;
        let l = arrives(&core, "u1", &side("Water the plants", "", Some(LATER))).await;
        drain(&core).await;
        assert!(core.remove_for_todo(&l).await.unwrap());
        assert_eq!(note(&core, &l).await.status, ArtifactStatus::Trashed);
        assert!(core.store.open_due(NOW, i64::MAX).await.unwrap().is_empty());
        assert!(found(&core, "plants").await.is_empty());

        core.restore_artifact(&l.artifact_id).await.unwrap();
        let open = core.store.open_due(NOW, i64::MAX).await.unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].moment.id, l.moment_id);
        assert_eq!(open[0].moment.at, Some(LATER));
    }

    #[tokio::test]
    async fn removal_keeps_an_edited_note() {
        let core = test_core().await;
        let s = side("Water the plants", "", Some(LATER));
        let text = arrives(&core, "u1", &s).await;
        let title = arrives(&core, "u2", &s).await;
        core.store
            .update_artifact_text(&text.artifact_id, "Water the plants\n\nNot the cactus.")
            .await
            .unwrap();
        core.store
            .update_artifact_title(&title.artifact_id, Some("Plants"))
            .await
            .unwrap();
        for l in [&text, &title] {
            assert!(!core.remove_for_todo(l).await.unwrap());
            assert!(note(&core, l).await.in_results());
            assert!(moment(&core, l).await.is_none());
            assert!(is_refused(&core, l).await);
        }
    }

    #[tokio::test]
    async fn removal_keeps_a_note_with_another_date() {
        let core = test_core().await;
        let l = arrives(&core, "u1", &side("Water the plants", "", Some(LATER))).await;
        let other = core
            .store
            .insert_moment(&NewMoment {
                artifact_id: l.artifact_id.clone(),
                kind: Kind::Event,
                at: Some(LATER + 60),
                tz: "UTC".into(),
                rule: None,
                source: Source::Set,
                span: None,
                series_id: None,
            })
            .await
            .unwrap();
        assert!(!core.remove_for_todo(&l).await.unwrap());
        assert!(note(&core, &l).await.in_results());
        assert!(moment(&core, &l).await.is_none());
        assert!(core.store.moment(&other).await.unwrap().is_some());
    }

    /// A reminder on a note written in engram, linked to the to-do it was sent out as.
    async fn sent_out(core: &Core, rule: Option<&str>) -> Link {
        let out = core
            .ingest_capture(crate::core::ingest::Capture::new("Water the plants", "ui"))
            .await
            .unwrap();
        drain(core).await;
        let aid = core
            .store
            .artifacts_for_corpus(&out.id)
            .await
            .unwrap()
            .into_iter()
            .find(Chunk::in_results)
            .unwrap()
            .id;
        core.store.remove_due(&aid, true, None).await.unwrap();
        let mut l = unlinked("u1", &side("Water the plants", "", Some(LATER)));
        l.made_there = false;
        l.moment_id = core.edit_reminder(&aid, LATER, "UTC", rule).await.unwrap();
        l.artifact_id = aid;
        core.store.save_todo_link(&l).await.unwrap();
        l
    }

    #[tokio::test]
    async fn removal_keeps_a_written_note() {
        let core = test_core().await;
        let l = sent_out(&core, None).await;
        core.rewrite_todo_note(&l, "Something else", "")
            .await
            .unwrap();
        let before = note(&core, &l).await;
        assert!(!before.text.contains("Something else"));
        assert!(!core.remove_for_todo(&l).await.unwrap());
        assert_eq!(note(&core, &l).await.text, before.text);
        assert!(note(&core, &l).await.in_results());
        assert!(moment(&core, &l).await.is_none());
        assert!(is_refused(&core, &l).await);
        assert!(!core.remove_for_todo(&l).await.unwrap(), "again is nothing");
    }

    #[tokio::test]
    async fn removing_the_open_occurrence_ends_the_series() {
        let core = test_core().await;
        let mut l = sent_out(&core, Some("FREQ=WEEKLY")).await;
        let first = l.moment_id.clone();
        assert!(core.complete_moment(&first).await.unwrap());
        assert!(!core.remove_for_todo(&l).await.unwrap());
        assert_eq!(
            core.store.count_moments_on(&l.artifact_id).await.unwrap(),
            2,
            "a done occurrence is not one to remove"
        );
        l.moment_id = core
            .store
            .open_due_for_artifact(&l.artifact_id)
            .await
            .unwrap()
            .unwrap()
            .id;
        core.store.save_todo_link(&l).await.unwrap();

        assert!(!core.remove_for_todo(&l).await.unwrap());
        assert!(core.store.open_due(NOW, i64::MAX).await.unwrap().is_empty());
        let done = core.store.moment(&first).await.unwrap().unwrap();
        assert!(done.done_at.is_some());
    }

    /// A person's note that says what the to-do says, and the pair of the two.
    async fn beside_an_equal_note(core: &Core) -> (Link, String, i64) {
        let l = arrives(core, "u1", &side("Water the plants", "", Some(LATER))).await;
        drain(core).await;
        let ordinary = crate::jobs::consolidate::tests::seed_rows(
            core,
            "my own list",
            &[(Some("Water the plants"), "Water the plants", [1.0, 0.0])],
        )
        .await
        .remove(0);
        // Newest wins, so each of the two is once the one to be kept.
        let pair = crate::jobs::dedupe::tests::queue_pair(core, &l.artifact_id, &ordinary).await;
        (l, ordinary, pair)
    }

    async fn made_at(core: &Core, id: &str, at: i64) {
        sqlx::query!("UPDATE artifacts SET created_at = ? WHERE id = ?", at, id)
            .execute(&core.store.pool)
            .await
            .unwrap();
    }

    async fn near_identical(core: &Core, pair: i64) {
        core.store
            .set_pair_state(
                pair,
                PairState::NearIdentical,
                None,
                crate::store::pairs::DecidedBy::Model,
            )
            .await
            .unwrap();
    }

    async fn both_visible(core: &Core, l: &Link, ordinary: &str) {
        assert!(note(core, l).await.in_results());
        assert!(
            core.store
                .get_artifact(ordinary)
                .await
                .unwrap()
                .in_results()
        );
    }

    #[tokio::test]
    async fn the_sweep_hides_no_note_behind_an_equal_todo_nor_the_reverse() {
        for todo_is_newer in [true, false] {
            let core = test_core().await;
            let (l, ordinary, pair) = beside_an_equal_note(&core).await;
            made_at(&core, &l.artifact_id, 100 + i64::from(todo_is_newer)).await;
            made_at(&core, &ordinary, 101 - i64::from(todo_is_newer)).await;
            near_identical(&core, pair).await;
            crate::jobs::consolidate::run(&core).await.unwrap();
            both_visible(&core, &l, &ordinary).await;
            assert_eq!(
                core.store.get_pair(pair).await.unwrap().state,
                PairState::NearIdentical,
                "kept for when the to-do is finished"
            );
        }
    }

    #[tokio::test]
    async fn a_todo_ties_no_two_notes_into_one_cluster() {
        let core = test_core().await;
        let (l, ordinary, _) = beside_an_equal_note(&core).await;
        let other = crate::jobs::consolidate::tests::seed_rows(
            &core,
            "another list",
            &[(None, "Water the plants, but the big ones", [1.0, 0.0])],
        )
        .await
        .remove(0);
        crate::jobs::dedupe::tests::queue_pair(&core, &l.artifact_id, &other).await;
        sqlx::query!("UPDATE artifact_pairs SET state = 'near_identical'")
            .execute(&core.store.pool)
            .await
            .unwrap();
        assert_eq!(
            core.store
                .pairs_by_state(PairState::NearIdentical, 10)
                .await
                .unwrap()
                .len(),
            2
        );
        crate::jobs::consolidate::run(&core).await.unwrap();
        both_visible(&core, &l, &ordinary).await;
        assert!(core.store.get_artifact(&other).await.unwrap().in_results());
    }

    /// Whether a sweep would have the pair judged.
    async fn may_be_judged(core: &Core) -> bool {
        !core
            .store
            .pairs_to_judge("era", 10)
            .await
            .unwrap()
            .is_empty()
    }

    #[tokio::test]
    async fn a_pair_with_an_open_todo_waits_unasked() {
        for pick in ["a_replaces_b", "b_replaces_a", "duplicate", "vacuous"] {
            let mut core = test_core().await;
            let (l, ordinary, pair) = beside_an_equal_note(&core).await;
            let decider = crate::jobs::dedupe::tests::deciding(&mut core, pick, 0.99);
            assert!(!may_be_judged(&core).await);
            crate::jobs::dedupe::run(&core, &pair.to_string())
                .await
                .unwrap();
            assert_eq!(decider.calls(), 0);

            // Reopened between the answer and the act.
            let p = core.store.get_pair(pair).await.unwrap();
            crate::jobs::dedupe::carry_out(&core, &p, pick, "d")
                .await
                .unwrap();
            both_visible(&core, &l, &ordinary).await;
            let p = core.store.get_pair(pair).await.unwrap();
            assert_eq!(p.state, PairState::Pending, "settled, it is never asked");
            assert!(!p.synthesis_asked);

            assert!(core.complete_moment(&l.moment_id).await.unwrap());
            assert!(may_be_judged(&core).await);
        }
    }

    /// The answer that hides `obsolete`, in the letters of this pair.
    async fn replacing(core: &Core, pair: i64, obsolete: &str) -> &'static str {
        if core.store.get_pair(pair).await.unwrap().a_id == obsolete {
            "b_replaces_a"
        } else {
            "a_replaces_b"
        }
    }

    /// A finished to-do hidden by the base behind the note it repeats.
    async fn finished_and_hidden(core: &mut Core) -> (Link, String, i64) {
        let (l, ordinary, pair) = beside_an_equal_note(core).await;
        assert!(core.complete_moment(&l.moment_id).await.unwrap());
        crate::jobs::dedupe::tests::deciding(core, "duplicate", 0.99);
        crate::jobs::dedupe::run(core, &pair.to_string())
            .await
            .unwrap();
        (l, ordinary, pair)
    }

    #[tokio::test]
    async fn a_finished_todo_is_the_one_hidden() {
        for todo_is_newer in [true, false] {
            for same in [true, false] {
                let mut core = test_core().await;
                let (l, ordinary, pair) = beside_an_equal_note(&core).await;
                made_at(&core, &l.artifact_id, 100 + i64::from(todo_is_newer)).await;
                made_at(&core, &ordinary, 101 - i64::from(todo_is_newer)).await;
                assert!(core.complete_moment(&l.moment_id).await.unwrap());
                let pick = match same {
                    true => "duplicate",
                    false => replacing(&core, pair, &l.artifact_id).await,
                };
                crate::jobs::dedupe::tests::deciding(&mut core, pick, 0.99);
                crate::jobs::dedupe::run(&core, &pair.to_string())
                    .await
                    .unwrap();

                let n = note(&core, &l).await;
                if todo_is_newer && !same {
                    // The older of two never replaces the newer.
                    both_visible(&core, &l, &ordinary).await;
                    continue;
                }
                assert_eq!(
                    n.superseded_by.as_deref(),
                    Some(ordinary.as_str()),
                    "{pick}"
                );
                assert_eq!(n.text, "Water the plants");
                assert!(
                    core.store
                        .get_artifact(&ordinary)
                        .await
                        .unwrap()
                        .in_results()
                );
                assert!(!core.store.get_pair(pair).await.unwrap().synthesis_asked);
            }
        }
    }

    #[tokio::test]
    async fn a_finished_todo_hides_nothing() {
        for vacuous in [true, false] {
            let mut core = test_core().await;
            let (l, ordinary, pair) = beside_an_equal_note(&core).await;
            made_at(&core, &ordinary, 100).await;
            assert!(core.complete_moment(&l.moment_id).await.unwrap());
            let pick = match vacuous {
                true => "vacuous",
                false => replacing(&core, pair, &ordinary).await,
            };
            crate::jobs::dedupe::tests::deciding(&mut core, pick, 0.99);
            crate::jobs::dedupe::run(&core, &pair.to_string())
                .await
                .unwrap();
            both_visible(&core, &l, &ordinary).await;
            assert_eq!(
                core.store.get_pair(pair).await.unwrap().state,
                PairState::NoConflict
            );
        }
    }

    #[tokio::test]
    async fn a_finished_todo_that_says_more_stays() {
        for sweep in [true, false] {
            let mut core = test_core().await;
            let (l, ordinary, pair) = beside_an_equal_note(&core).await;
            core.rewrite_todo_note(&l, "Water the 12 plants", "")
                .await
                .unwrap();
            drain(&core).await;
            assert!(core.complete_moment(&l.moment_id).await.unwrap());
            crate::jobs::dedupe::tests::deciding(&mut core, "duplicate", 0.99);
            if sweep {
                near_identical(&core, pair).await;
                crate::jobs::consolidate::run(&core).await.unwrap();
            } else {
                core.pair_synthesizer =
                    Some(Arc::new(crate::infer::fake::ScriptedCompleter::new(vec![])));
                crate::jobs::dedupe::run(&core, &pair.to_string())
                    .await
                    .unwrap();
            }
            both_visible(&core, &l, &ordinary).await;
            let p = core.store.get_pair(pair).await.unwrap();
            assert_eq!(p.state, PairState::NoConflict);
            assert!(!p.synthesis_asked, "its text goes into no merge");
        }
    }

    #[tokio::test]
    async fn a_finished_todo_a_person_marked_stays() {
        let mut core = test_core().await;
        let (l, ordinary, pair) = beside_an_equal_note(&core).await;
        core.store
            .set_protected(&l.artifact_id, true)
            .await
            .unwrap();
        assert!(core.complete_moment(&l.moment_id).await.unwrap());
        crate::jobs::dedupe::tests::deciding(&mut core, "duplicate", 0.99);
        crate::jobs::dedupe::run(&core, &pair.to_string())
            .await
            .unwrap();
        both_visible(&core, &l, &ordinary).await;
        near_identical(&core, pair).await;
        crate::jobs::consolidate::run(&core).await.unwrap();
        both_visible(&core, &l, &ordinary).await;
    }

    #[tokio::test]
    async fn the_sweep_hides_a_finished_todo_whichever_is_newer() {
        for todo_is_newer in [true, false] {
            let core = test_core().await;
            let (l, ordinary, pair) = beside_an_equal_note(&core).await;
            made_at(&core, &l.artifact_id, 100 + i64::from(todo_is_newer)).await;
            made_at(&core, &ordinary, 101 - i64::from(todo_is_newer)).await;
            assert!(core.complete_moment(&l.moment_id).await.unwrap());
            near_identical(&core, pair).await;
            crate::jobs::consolidate::run(&core).await.unwrap();
            assert_eq!(
                note(&core, &l).await.superseded_by.as_deref(),
                Some(ordinary.as_str())
            );
            assert_eq!(
                core.store.get_pair(pair).await.unwrap().state,
                PairState::NoConflict
            );
        }
    }

    #[tokio::test]
    async fn reopening_a_todo_shows_its_hidden_note_again() {
        use crate::store::actions::Kind;
        let mut core = test_core().await;
        let (l, ordinary, _) = finished_and_hidden(&mut core).await;
        assert!(!note(&core, &l).await.in_results());
        let journaled = core
            .store
            .open_action_on(&l.artifact_id, Kind::Supersede)
            .await
            .unwrap();
        assert!(journaled.is_some());

        core.uncomplete_moment(&l.moment_id).await.unwrap();
        both_visible(&core, &l, &ordinary).await;
        assert!(
            !core
                .store
                .is_retired(&corpus_of(&core, &l).await.id)
                .await
                .unwrap()
        );
        assert!(
            core.store
                .open_action_on(&l.artifact_id, Kind::Supersede)
                .await
                .unwrap()
                .is_none(),
            "an open row would claim it is still hidden"
        );
        let open = core.store.open_due(NOW, i64::MAX).await.unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].moment.id, l.moment_id);
    }

    #[tokio::test]
    async fn reopening_a_buried_note_closes_its_burial_too() {
        use crate::store::actions::{Job, Kind, NewAction};
        let mut core = test_core().await;
        let (l, _, _) = finished_and_hidden(&mut core).await;
        let burial = NewAction {
            job: Job::Reap,
            kind: Kind::Reap,
            subject_id: l.artifact_id.clone(),
            survivor_id: None,
            detail: None,
            evidence: serde_json::json!({}),
            pair_score: None,
        };
        core.store.record_action(&burial).await.unwrap();
        core.uncomplete_moment(&l.moment_id).await.unwrap();
        for kind in [Kind::Reap, Kind::Supersede] {
            let open = core.store.open_action_on(&l.artifact_id, kind).await;
            assert!(open.unwrap().is_none(), "{}", kind.as_str());
        }
    }

    #[tokio::test]
    async fn a_reopened_todo_in_trash_stays_there() {
        let mut core = test_core().await;
        let (l, _, _) = finished_and_hidden(&mut core).await;
        core.trash_artifact(&l.artifact_id).await.unwrap();
        core.uncomplete_moment(&l.moment_id).await.unwrap();
        assert_eq!(note(&core, &l).await.status, ArtifactStatus::Trashed);
    }

    #[tokio::test]
    async fn a_hidden_todo_is_never_buried() {
        let mut core = test_core().await;
        let (l, _, _) = finished_and_hidden(&mut core).await;
        crate::jobs::reap::test_support::backdate_retired_at(&core, &l.artifact_id, 400 * 86_400)
            .await;
        let n = note(&core, &l).await;
        assert!(!n.in_results() && !n.protected);
        assert!(!core.store.reapable(&l.artifact_id, 0).await.unwrap());
    }

    #[tokio::test]
    async fn a_rewrite_frees_what_a_person_hid_behind_the_todo() {
        let core = test_core().await;
        let (l, ordinary, _) = beside_an_equal_note(&core).await;
        core.supersede(&ordinary, &l.artifact_id).await.unwrap();

        core.rewrite_todo_note(&l, "Water the plants", "")
            .await
            .unwrap();
        assert!(
            !core
                .store
                .get_artifact(&ordinary)
                .await
                .unwrap()
                .in_results(),
            "the same text still stands for it"
        );
        core.rewrite_todo_note(&l, "Feed the cat", "")
            .await
            .unwrap();
        both_visible(&core, &l, &ordinary).await;
        assert_eq!(note(&core, &l).await.text, "Feed the cat");
    }

    #[tokio::test]
    async fn a_removal_can_be_repeated() {
        let core = test_core().await;
        let l = arrives(&core, "u1", &side("Water the plants", "", Some(LATER))).await;
        assert!(core.remove_for_todo(&l).await.unwrap());
        assert!(core.remove_for_todo(&l).await.unwrap());
        assert!(!is_refused(&core, &l).await);
        core.restore_artifact(&l.artifact_id).await.unwrap();
        let open = core.store.open_due(NOW, i64::MAX).await.unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].moment.id, l.moment_id);
    }

    #[tokio::test]
    async fn a_rewrite_leaves_a_note_in_trash_alone() {
        let core = test_core().await;
        let l = arrives(&core, "u1", &side("Water the plants", "", Some(LATER))).await;
        drain(&core).await;
        core.trash_artifact(&l.artifact_id).await.unwrap();
        core.rewrite_todo_note(&l, "Feed the cat", "")
            .await
            .unwrap();
        assert_eq!(note(&core, &l).await.text, "Water the plants");
        assert_eq!(corpus_of(&core, &l).await.raw_text, "Water the plants");
        assert!(
            !core
                .store
                .live_job(Stage::Embed, &l.artifact_id)
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn a_restore_from_trash_arms_the_push_again() {
        use crate::jobs::remind::REMIND_TARGET;
        let core = test_core().await;
        core.store
            .control
            .set_notify(
                &core.store.subject,
                &serde_json::json!({"gotify": {"url": "https://push.example/message", "token": "t"}}),
            )
            .await
            .unwrap();
        let armed = || core.store.live_job(Stage::Remind, REMIND_TARGET);
        let l = arrives(&core, "u1", &side("Water the plants", "", Some(LATER))).await;
        assert!(armed().await.unwrap());
        core.remove_for_todo(&l).await.unwrap();
        assert!(!armed().await.unwrap());
        core.restore_artifact(&l.artifact_id).await.unwrap();
        assert!(armed().await.unwrap());
    }
}
