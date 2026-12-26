//! Carries a plan out, one entry at a time. The link is saved between the two sides' writes, so
//! that a pass that stops anywhere is met again as a change on one side only.

use jiff::tz::TimeZone;

use super::local::Local;
use super::{
    Entry, Export, Import, Outcome, Pair, Plan, Settings, Step, Twin, home_zone, is_current,
};
use crate::core::Core;
use crate::core::zones;
use crate::store::todo_links::{Link, State};
use crate::todo_sync::client::Client;
use crate::todo_sync::ical::{self, Change};
use crate::todo_sync::merge::{Here, Verdict};
use crate::todo_sync::{Series, Side, TodoError};

/// What came of one step.
pub(super) enum Did {
    Wrote,
    /// Something changed since the plan, or only the link was saved.
    Nothing,
    Refused,
}

pub(super) struct Applier<'a> {
    pub(super) core: &'a Core,
    client: &'a Client,
    pub(super) s: &'a Settings<'a>,
    pub(super) tz: TimeZone,
    /// Lists that were gone when the plan was made.
    missing: Vec<String>,
}

/// Ends no pair while the plan names a missing list; see `Plan::missing_lists`. Stops with
/// `TodoError::Account` before the first step after a person changed, paused or removed the account.
/// One entry Nextcloud fails on is left for the next pass; with a second one it is Nextcloud itself.
pub async fn apply(
    core: &Core,
    client: &Client,
    s: &Settings<'_>,
    plan: Plan,
) -> Result<Outcome, TodoError> {
    let a = Applier {
        core,
        client,
        s,
        tz: home_zone(core),
        missing: plan.known_missing,
    };
    let hold = !plan.missing_lists.is_empty();
    let mut out = Outcome::default();
    for step in plan.steps {
        if !is_current(core, s.account).await? {
            return Err(TodoError::Account);
        }
        let did = match step {
            Step::ImportNew(i) => a.import(i).await,
            Step::ExportNew(e) => a.export(e).await,
            Step::Link(p) | Step::Pair(p) if hold && p.ends() => Ok(Did::Nothing),
            Step::Link(p) | Step::Pair(p) => a.pair(p).await,
            Step::Found(l) => {
                core.store.keep_todo_link(&l.account, &l.uid, false).await?;
                Ok(Did::Nothing)
            }
        };
        match did {
            Ok(Did::Wrote) => out.written += 1,
            Ok(Did::Refused) => out.refused += 1,
            Ok(Did::Nothing) => {}
            Err(TodoError::Status(500..)) if out.skipped == 0 => out.skipped = 1,
            Err(e) => return Err(e),
        }
    }
    if out != Outcome::default() {
        tracing::info!(
            written = out.written,
            refused = out.refused,
            skipped = out.skipped,
            "synced reminders with the server"
        );
    }
    Ok(out)
}

fn repeats_there(p: &Pair) -> bool {
    p.link.series.is_some() || p.there.as_ref().is_some_and(|e| e.series.is_some())
}

/// Whether Nextcloud objects to this one entry, which says nothing about the others.
fn is_refusal(e: &TodoError) -> bool {
    matches!(
        e,
        TodoError::Refused | TodoError::Status(400 | 409 | 413 | 415 | 422)
    )
}

/// `base` without what `change` was to bring: those fields as they were in `old`.
pub(super) fn without(base: &Side, change: &Change, old: &Side) -> Side {
    let mut side = base.clone();
    if change.title.is_some() {
        side.title.clone_from(&old.title);
    }
    if change.description.is_some() {
        side.description.clone_from(&old.description);
    }
    if change.due.is_some() {
        (side.due, side.all_day) = (old.due, old.all_day);
    }
    if change.done.is_some() {
        side.done = old.done;
    }
    side
}

/// The entry as it reads once `change` is written: a due engram wrote is a timed one.
pub(super) fn with(side: &Side, change: &Change) -> Side {
    let mut now = side.clone();
    if let Some(title) = &change.title {
        now.title.clone_from(title);
    }
    if let Some(description) = &change.description {
        now.description.clone_from(description);
    }
    if let Some(due) = change.due {
        (now.due, now.all_day) = (due, false);
    }
    if let Some(done) = change.done {
        now.done = done;
    }
    now
}

impl Applier<'_> {
    /// Corpus, note, reminder and link are one transaction.
    async fn import(&self, i: Import) -> Result<Did, TodoError> {
        let side = i.link.base.clone();
        self.core.note_from_todo(&side, &i.tz, i.link).await?;
        Ok(Did::Wrote)
    }

    async fn export(&self, e: Export) -> Result<Did, TodoError> {
        if !e.local.is_unchanged(self.core).await? {
            return Ok(Did::Nothing);
        }
        // One of the two would be too many.
        let before = e.renews.as_ref().unwrap_or(&e.link.uid);
        let is_free = match &e.twin {
            Twin::Nowhere => true,
            Twin::Ticked => self.is_lost(before, false).await?,
            Twin::Everywhere => self.is_lost(before, true).await?,
            Twin::Repeats { list, href } => self.repeats(list, href, None).await?,
        };
        if !is_free {
            return Ok(Did::Nothing);
        }
        let mut link = e.link;
        let sent = link.base.clone();
        let address = e.local.address(self.s.public_url);
        let now = self.core.clock.now();
        let tz = e.local.tz();
        let tz = tz.as_ref().unwrap_or(&self.tz);
        let mut ics = ical::create(&link.uid, &link.base, address.as_deref(), tz, now);
        match self.series_anew(&ics, &link) {
            Some((repeating, read)) => {
                ics = repeating;
                (link.base.due, link.base.all_day) = (read.side.due, read.side.all_day);
                if let (Some(at), Some(new)) = (&mut link.series, read.series) {
                    (at.rule, at.lines) = (new.rule, new.lines);
                }
            }
            None => link.series = None,
        }
        // Before the entry: a pass that stops after writing it finds it by this UID.
        match &e.renews {
            Some(old) => self.core.store.renew_todo_link(old, &link).await?,
            None => self.core.store.settle_todo_link(&link).await?,
        }
        link.edited = 0;
        match self.client.create(&link.list, &link.uid, &ics).await {
            Ok((href, etag)) => {
                let side = link.base.clone();
                link.etag = self.written_etag(&link.list, &href, etag, &side).await;
                link.href = href;
                link.state = State::Linked;
                self.core.store.save_todo_link(&link).await?;
                Ok(Did::Wrote)
            }
            // Already there: the next pass finds it by its UID.
            Err(TodoError::Changed) => Ok(Did::Nothing),
            Err(e) if is_refusal(&e) => {
                link.refused = Some(sent);
                self.core.store.save_todo_link(&link).await?;
                Ok(Did::Refused)
            }
            Err(e) => Err(e),
        }
    }

    /// The ETag of what was just written. Asked for where the answer named none, and then only
    /// taken for an entry that says what was sent; `None` has the next pass read it again.
    pub(super) async fn written_etag(
        &self,
        list: &str,
        href: &str,
        answered: Option<String>,
        sent: &Side,
    ) -> Option<String> {
        if answered.is_some() {
            return answered;
        }
        let hrefs = [href.to_owned()];
        let entry = self.client.fetch(list, &hrefs).await.ok()?.pop()?;
        let todo = ical::read(&entry.ics, &self.tz)?;
        (todo.side == *sent && !entry.etag.is_empty()).then_some(entry.etag)
    }

    /// Whether the lists hold no such to-do now, `everywhere` or in the ticked ones. False also
    /// where nobody can say.
    async fn is_lost(&self, uid: &str, everywhere: bool) -> Result<bool, TodoError> {
        let ticked = &self.s.account.lists;
        let known_gone = |list: &String| self.missing.contains(list);
        let lists: Vec<String> = match self.client.lists().await {
            Ok(lists) => lists.into_iter().map(|l| l.href).collect(),
            Err(TodoError::NoLists) => Vec::new(),
            Err(e @ (TodoError::Auth | TodoError::Unreachable)) => return Err(e),
            Err(_) => return Ok(false),
        };
        if !ticked.iter().all(|l| lists.contains(l) || known_gone(l)) {
            return Ok(false);
        }
        for list in lists.iter().filter(|l| everywhere || ticked.contains(l)) {
            match self.client.find_uid(list, uid).await {
                Ok(false) => {}
                Err(e @ (TodoError::Auth | TodoError::Unreachable)) => return Err(e),
                Ok(true) | Err(_) => return Ok(false),
            }
        }
        Ok(true)
    }

    /// Whether the entry is there now and has a rule engram cannot follow, other than `known`'s.
    async fn repeats(
        &self,
        list: &str,
        href: &str,
        known: Option<&Series>,
    ) -> Result<bool, TodoError> {
        let entry = self.client.fetch(list, &[href.to_owned()]).await?.pop();
        Ok(entry.is_some_and(|e| {
            ical::read(&e.ics, &self.tz).is_some_and(|t| t.repeats)
                && !known.is_some_and(|k| ical::has_rule_of(&e.ics, k))
        }))
    }

    /// Whether what ends a pair for its to-do's sake is still so.
    async fn still_ends(&self, p: &Pair) -> Result<bool, TodoError> {
        let here_only = matches!(p.here, Here::Done(_)) || p.local.link.state == State::Removed;
        match &p.verdict {
            Verdict::RemoveHere if p.repeats => {
                let known = p.local.link.series.as_ref();
                self.repeats(&p.link.list, &p.link.href, known).await
            }
            // Forgotten while it is still somewhere, it would come back as if restored.
            Verdict::Forget if p.there.is_some() || here_only => Ok(true),
            Verdict::RemoveHere | Verdict::Forget => self.is_lost(&p.local.link.uid, true).await,
            _ => Ok(true),
        }
    }

    async fn pair(&self, mut p: Pair) -> Result<Did, TodoError> {
        // Engram's side last, as nothing may come between it and a write.
        if !self.still_ends(&p).await? || !p.local.is_unchanged(self.core).await? {
            return Ok(Did::Nothing);
        }
        match &p.verdict {
            Verdict::Same => {
                let mut link = p.link;
                link.etag = p.there.map(|e| e.etag);
                // A hidden note was not compared, so an edit of it is still owed.
                match p.here {
                    Here::Hidden => self.core.store.save_todo_link(&link).await?,
                    _ => self.core.store.settle_todo_link(&link).await?,
                }
                Ok(Did::Nothing)
            }
            Verdict::SetAside => {
                let mut link = p.link;
                link.state = State::Aside;
                self.core.store.save_todo_link(&link).await?;
                Ok(Did::Nothing)
            }
            Verdict::Forget => {
                self.end_link(&p.local.link, p.repeats).await?;
                Ok(Did::Nothing)
            }
            Verdict::RemoveHere => {
                self.core.remove_for_todo(&p.local.link).await?;
                self.end_link(&p.local.link, p.repeats).await?;
                Ok(Did::Wrote)
            }
            Verdict::RemoveThere => self.remove_there(p).await,
            Verdict::Write { .. } => match p.turn.take() {
                Some(turn) => self.write_series(p, *turn).await,
                None if p.here == Here::Removed && repeats_there(&p) => self.return_series(p).await,
                None => self.write(p).await,
            },
        }
    }

    async fn remove_there(&self, p: Pair) -> Result<Did, TodoError> {
        let Some(entry) = &p.there else {
            return Ok(Did::Nothing);
        };
        match self.client.delete(&p.link.href, &entry.etag).await {
            // Not there any more: moved, or our own deletion, whose answer was lost.
            Ok(false) if !self.is_lost(&p.local.link.uid, true).await? => Ok(Did::Nothing),
            Ok(_) => {
                self.end_link(&p.local.link, false).await?;
                Ok(Did::Wrote)
            }
            Err(TodoError::Changed) => Ok(Did::Nothing),
            Err(e) if is_refusal(&e) => {
                let mut link = p.link;
                link.base = entry.side.clone();
                link.etag = Some(entry.etag.clone());
                link.refused = Some(link.base.clone());
                self.core.store.save_todo_link(&link).await?;
                Ok(Did::Refused)
            }
            Err(e) => Err(e),
        }
    }

    /// The pair has ended. Its link stays while the reminder can come back, to go out again as what
    /// it was; one that repeats in Nextcloud is free to be brought in anew.
    async fn end_link(&self, link: &Link, repeats: bool) -> Result<(), TodoError> {
        let store = &self.core.store;
        let Some(link) = store.todo_link(&link.account, &link.uid).await? else {
            return Ok(());
        };
        let mut local = Local::read(self.core, link).await?;
        if repeats || !local.can_come_back() {
            let link = &local.link;
            store.delete_todo_link(&link.account, &link.uid).await?;
            return Ok(());
        }
        let link = &mut local.link;
        link.state = State::Removed;
        link.href = String::new();
        link.etag = None;
        link.refused = None;
        link.keep = false;
        store.save_todo_link(link).await?;
        Ok(())
    }

    /// Nextcloud first, as only its write can be turned down; then the link, then engram.
    async fn write(&self, p: Pair) -> Result<Did, TodoError> {
        let Verdict::Write { here, there, base } = p.verdict else {
            return Ok(Did::Nothing);
        };
        let Some(entry) = p.there else {
            return Ok(Did::Nothing);
        };
        let store = &self.core.store;
        let old = p.local.link.base.clone();
        let mut link = p.link;
        link.refused = None;
        let mut now_there = entry.side.clone();
        let mut etag = Some(entry.etag.clone());
        let mut refused = false;
        let to_send = there != Change::default();
        if to_send {
            match self.update(&link, &entry, &there).await? {
                Sent::Written(answered) => {
                    now_there = with(&entry.side, &there);
                    etag = self
                        .written_etag(&link.list, &link.href, answered, &now_there)
                        .await;
                }
                Sent::Changed => return Ok(Did::Nothing),
                Sent::Refused => {
                    refused = true;
                    link.refused = Some(base.clone());
                }
            }
        }

        // The opening engram sent last, by this pass or by one that was stopped before it said so.
        if let Here::Open(h) | Here::Done(h) = &p.here
            && !p.local.is_own()
            && !refused
            && link.note_text.as_ref() == Some(&old.description)
            && base.description == h.description
        {
            link.note_text = Some(base.description.clone());
        }

        // Of a hidden note only the done mark was compared; an edit of it is still owed.
        let hidden = p.here == Here::Hidden;
        // A name given in engram goes into the first line of the to-do's note too.
        let own = p.local.is_own() || p.local.moment.is_none() && link.made_there;
        let retitle =
            own && !hidden && !refused && p.local.note.as_ref().is_some_and(|n| n.is_renamed());
        let to_write = here != Change::default();
        if to_write || retitle {
            if to_send && !refused {
                // A name that is not in the note's first line yet is told from an old one only by
                // the old base.
                if to_write && !retitle {
                    // What Nextcloud took is settled; what it changed is still to be written here.
                    link.base = without(&base, &here, &old);
                    link.etag = None;
                    store.settle_todo_link(&link).await?;
                    link.edited = 0;
                }
                if !p.local.is_unchanged(self.core).await? {
                    return Ok(Did::Wrote);
                }
            }
            let text = to_write && (here.title.is_some() || here.description.is_some()) || retitle;
            let from_here = there.title.is_some() || there.description.is_some();
            let writing = Writing {
                change: &here,
                base: &base,
                text,
                from_here,
                tz: entry.tz.as_deref(),
            };
            match p.here {
                Here::Removed => {
                    if let Some(fresh) = self.bring_back(&p.local, &link, &writing).await? {
                        link = fresh;
                    }
                }
                _ => self.write_here(&p.local, &mut link, &writing).await?,
            }
        }

        // Known only where the base says all the entry does; else it is read again.
        link.base = match refused {
            // Nextcloud keeps what it has of the fields it refused; engram's own stay owed.
            true => without(&base, &there, &entry.side),
            false => base,
        };
        link.etag = etag.filter(|_| now_there == link.base);
        if refused {
            store.save_todo_link(&link).await?;
            return Ok(Did::Refused);
        }
        if hidden {
            store.save_todo_link(&link).await?;
        } else {
            store.settle_todo_link(&link).await?;
        }
        Ok(if to_send || to_write || retitle {
            Did::Wrote
        } else {
            Did::Nothing
        })
    }

    async fn update(&self, link: &Link, entry: &Entry, change: &Change) -> Result<Sent, TodoError> {
        let Some(ics) = self.content(link, entry).await? else {
            return Ok(Sent::Changed);
        };
        if ical::read(&ics, &self.tz).is_none_or(|t| t.repeats || t.series.is_some()) {
            return Ok(Sent::Changed);
        }
        let now = self.core.clock.now();
        let Ok(new) = ical::edit(&ics, change, &self.tz, now) else {
            return Ok(Sent::Changed);
        };
        self.put(link, entry, &new).await
    }

    /// The entry as it was read, fetched where its ETag was the known one. `None` once it is another.
    pub(super) async fn content(
        &self,
        link: &Link,
        entry: &Entry,
    ) -> Result<Option<String>, TodoError> {
        if let Some(ics) = &entry.ics {
            return Ok(Some(ics.clone()));
        }
        let hrefs = [link.href.clone()];
        let now = self.client.fetch(&link.list, &hrefs).await?.pop();
        Ok(now.filter(|e| e.etag == entry.etag).map(|e| e.ics))
    }

    pub(super) async fn put(
        &self,
        link: &Link,
        entry: &Entry,
        new: &str,
    ) -> Result<Sent, TodoError> {
        match self.client.update(&link.href, &entry.etag, new).await {
            Ok(etag) => Ok(Sent::Written(etag)),
            Err(TodoError::Changed) => Ok(Sent::Changed),
            Err(e) if is_refusal(&e) => Ok(Sent::Refused),
            Err(e) => Err(e),
        }
    }

    /// Takes a person's removal back as far as it goes.
    pub(super) async fn restore(&self, local: &Local, link: &Link) -> Result<Local, TodoError> {
        let core = self.core;
        if let Some(note) = local.note.as_ref().filter(|n| n.trashed)
            && local.can_come_back()
        {
            core.restore_artifact(&note.id).await?;
        }
        if local.moment.is_none() {
            core.store.restore_removed(&link.moment_id).await?;
        }
        Ok(Local::read(core, link.clone()).await?)
    }

    /// Removed in engram and changed in Nextcloud since: the reminder comes back as it was and
    /// takes the change. Where nothing is left of it, the to-do is a new note; its link is returned.
    async fn bring_back(
        &self,
        local: &Local,
        link: &Link,
        w: &Writing<'_>,
    ) -> Result<Option<Link>, TodoError> {
        let core = self.core;
        let back = self.restore(local, link).await?;
        if back.moment.is_none() {
            let tz =
                w.tz.map_or_else(|| zones::name_of(&self.tz).to_string(), str::to_string);
            let mut link = link.clone();
            link.dropped = None;
            let fresh = core.note_from_todo(w.base, &tz, link).await?;
            return Ok(Some(fresh));
        }
        core.store.rearm_remind().await?;
        let mut link = link.clone();
        self.write_here(&back, &mut link, w).await?;
        // The row says so no longer.
        link.dropped = None;
        Ok(Some(link))
    }

    /// Reopened first and ticked last: what follows an occurrence is reckoned from the name and
    /// the time it has then.
    pub(super) async fn write_here(
        &self,
        local: &Local,
        link: &mut Link,
        w: &Writing<'_>,
    ) -> Result<(), TodoError> {
        let core = self.core;
        // A hidden reminder may have no row left; its done mark has nowhere to go.
        let Some(m) = &local.moment else {
            return Ok(());
        };
        if w.change.done == Some(false) && m.done_at.is_some() {
            core.uncomplete_moment(&m.id).await?;
        }
        if w.text && local.is_own() {
            let as_written = local.note.as_ref().is_some_and(|n| n.is_as_written(link));
            core.rewrite_todo_note(link, &w.base.title, &w.base.description)
                .await?;
            // With words of a person's in it, it is not the sync's to throw away.
            if as_written && !w.from_here {
                let text = crate::core::todo_note::text_of(&w.base.title, &w.base.description);
                link.note_text = Some(text);
            }
        } else if let Some(title) = &w.change.title
            && local.name().as_ref() != Some(title)
        {
            core.store.set_moment_label(&m.id, Some(title)).await?;
        }
        match w.change.due {
            Some(due) if due == m.effective() => {}
            Some(Some(at)) => {
                core.store
                    .move_one(&m.id, at, w.tz.unwrap_or(&m.tz))
                    .await?;
                core.store.rearm_remind().await?;
            }
            Some(None) => {
                core.store.undate(&m.id).await?;
                core.store.rearm_remind().await?;
            }
            None => {}
        }
        if w.change.done == Some(true) {
            core.complete_moment(&m.id).await?;
        }
        Ok(())
    }
}

pub(super) enum Sent {
    Written(Option<String>),
    Changed,
    Refused,
}

/// What engram is to take over.
pub(super) struct Writing<'a> {
    pub(super) change: &'a Change,
    /// What both sides have afterwards.
    pub(super) base: &'a Side,
    /// Title or description of the to-do's note.
    pub(super) text: bool,
    /// Part of that text was written in engram.
    pub(super) from_here: bool,
    /// The zone Nextcloud's due names.
    pub(super) tz: Option<&'a str>,
}
