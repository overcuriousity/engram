//! engram's side of a pair.

use jiff::tz::TimeZone;

use super::home_zone;
use super::turn::{Ours, Row, Stand};
use crate::core::Core;
use crate::core::moments::zone;
use crate::core::todo_note::{parts_of, text_of};
use crate::error::{Error, Result};
use crate::store::artifacts::{ArtifactStatus, Provenance};
use crate::store::moments::{Finished, Moment, named};
use crate::store::todo_links::{Link, State};
use crate::todo_sync::merge::Here;
use crate::todo_sync::{Series, Side, ical};

/// A link and all of engram's that its comparison depends on, read at one moment. Read again
/// before a write: what differs then is a person's, and the step waits.
#[derive(Clone)]
pub(super) struct Local {
    pub link: Link,
    pub moment: Option<Moment>,
    pub note: Option<Note>,
    /// Put aside while its note is read again.
    held: bool,
    /// The dates finished in engram, where the to-do repeats and its date is not the known one.
    pub finished: Vec<Finished>,
    /// See `Store::past_dues`.
    pub past: Vec<i64>,
    /// The next date is open, with a to-do of its own: the series waits until that is done.
    pub is_next_linked: bool,
    /// The reader's zone, for a series that names none.
    pub home: TimeZone,
}

#[derive(Clone, PartialEq)]
pub(super) struct Note {
    pub id: String,
    pub trashed: bool,
    in_results: bool,
    pub title: Option<String>,
    pub text: String,
    provenance: Provenance,
    /// Made from a to-do, and the reminder is still on it.
    pub own: bool,
}

impl Note {
    pub fn is_renamed(&self) -> bool {
        self.title.as_deref() != Some(parts_of(&self.text).0.as_str())
    }

    /// Whether it still says what the sync last wrote.
    pub fn is_as_written(&self, link: &Link) -> bool {
        link.note_text.as_deref() == Some(self.text.as_str()) && !self.is_renamed()
    }
}

/// As iCalendar gives them back; a web form sends the other kind.
fn line_ends(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

impl Local {
    pub async fn read(core: &Core, link: Link) -> Result<Local> {
        let moment = core.store.moment(&link.moment_id).await?;
        let artifact = moment
            .as_ref()
            .map_or(&link.artifact_id, |m| &m.artifact_id);
        let note = match core.store.get_artifact(artifact).await {
            Ok(a) => Some(Note {
                own: core.store.is_todo_note(&link.moment_id, &a.id).await?,
                trashed: a.status == ArtifactStatus::Trashed,
                in_results: a.in_results(),
                id: a.id,
                title: a.title,
                text: a.text,
                provenance: a.provenance,
            }),
            Err(Error::NotFound) => None,
            Err(e) => return Err(e),
        };
        let held = moment.is_none() && core.store.is_moment_held(&link.moment_id).await?;
        let row = link.series.as_ref().and_then(|s| s.row.as_ref());
        let finished = match &moment {
            Some(m) if link.series.is_some() && (m.done_at.is_some() || row != Some(&m.id)) => {
                let known = row.unwrap_or(&m.id);
                core.store.finished_dates(known, &m.id).await?
            }
            _ => Vec::new(),
        };
        let past = match &moment {
            Some(m) if link.series.is_some() => core.store.past_dues(&m.id).await?,
            _ => Vec::new(),
        };
        let is_next_linked = match &moment {
            Some(m) if link.series.is_some() && m.done_at.is_some() => {
                core.store.is_next_linked(&link.account, &m.id).await?
            }
            _ => false,
        };
        Ok(Local {
            link,
            moment,
            is_next_linked,
            note,
            held,
            finished,
            past,
            home: home_zone(core),
        })
    }

    /// engram's side of a to-do that repeats; `None` without a reminder. `known` is the series as
    /// the link has it.
    pub fn ours(&self, known: &Series) -> Option<Ours> {
        let m = self.moment.as_ref()?;
        let date = m.slot.or(m.at);
        let row = known.row.as_ref().unwrap_or(&m.id);
        let known_row = self.finished.iter().find(|f| f.id == *row);
        // Several can be ticked between two passes, and the first be moved to before its date. Later
        // rows have later ids.
        let is_since = |f: &&Finished| {
            f.date >= known.slot || known_row.is_some_and(|k| f.id >= k.id && (k.moved || f.moved))
        };
        let since: Vec<&Finished> = self.finished.iter().filter(is_since).collect();
        let ticked = || {
            let last = since.last().copied().or(known_row).or(self.finished.last());
            Stand::Ticked {
                at: last.map_or(known.slot, |f| f.done_at),
            }
        };
        // engram's next rows have the rule of the one ticked before them, so only a change counts.
        // `asked` alone is what the row had before the to-do repeated; refused, it is still owed.
        let is_from_before = |rule: &Option<String>| {
            self.link.refused.is_none()
                && known.asked.as_deref() == Some(rule.as_deref().unwrap_or_default())
        };
        let mut restated: Option<(i64, Option<String>)> = None;
        for f in since
            .iter()
            .filter(|f| f.touched && !is_from_before(&f.rule))
        {
            let old = match &restated {
                Some((_, rule)) => rule.as_deref(),
                None => Some(known.rule.as_str()),
            };
            let is_same = match (old, &f.rule) {
                (Some(old), Some(new)) => ical::is_same_rule(old, new),
                (old, new) => old.is_none() && new.is_none(),
            };
            if !is_same {
                restated = Some((f.date, f.rule.clone()));
            }
        }
        let is_known_done = known_row.is_some();
        let stand = if m.done_at.is_some() || (*row != m.id && is_known_done) {
            ticked()
        } else if *row == m.id || date == Some(known.slot) {
            Stand::Open
        } else if date < Some(known.slot) {
            Stand::Reopened
        } else {
            ticked()
        };
        Some(Ours {
            stand,
            open: m.done_at.is_none().then(|| Row {
                date,
                due: m.effective(),
                moved: m.moved_at.is_some(),
                snoozed: m.postponed(),
                rule: m.rule.clone(),
            }),
            since: since.iter().map(|f| f.date).collect(),
            restated,
            finished: self.finished.iter().map(|f| f.date).collect(),
            past: self.past.clone(),
        })
    }

    /// The date last finished, which the next one is armed after.
    pub fn last_finished(&self) -> Option<&str> {
        let known = self.link.series.as_ref()?.row.as_deref()?;
        let is_known = |f: &&Finished| f.id == known;
        let last = self.finished.last();
        let last = self
            .finished
            .iter()
            .find(is_known)
            .filter(|k| last.is_none_or(|l| l.date <= k.date))
            .or(last);
        last.map(|f| f.id.as_str())
    }

    /// Whether the open reminder has yet to be placed where the series stands.
    pub fn is_misplaced(&self, series: Option<&Series>, due: Option<i64>, tz: &TimeZone) -> bool {
        let Some(m) = self.moment.as_ref().filter(|m| m.done_at.is_none()) else {
            return false;
        };
        is_misplaced(m, series, due, tz)
    }

    /// Whether engram still has it as it was read.
    pub async fn is_unchanged(&self, core: &Core) -> Result<bool> {
        let (account, uid) = (&self.link.account, &self.link.uid);
        // What is not linked yet has no row.
        let link = core.store.todo_link(account, uid).await?;
        let link = link.unwrap_or_else(|| self.link.clone());
        let now = Local::read(core, link).await?;
        Ok(now.link.moment_id == self.link.moment_id
            && now.link.dropped == self.link.dropped
            && now.moment == self.moment
            && now.note == self.note
            && now.held == self.held)
    }

    pub fn is_done(&self) -> bool {
        self.moment.as_ref().is_some_and(|m| m.done_at.is_some())
    }

    /// The note is the to-do's own, so all of its text belongs to the pair.
    pub fn is_own(&self) -> bool {
        self.note.as_ref().is_some_and(|n| n.own)
    }

    /// Whether it can still come back, by an undo, a restore or a reopening, and is then to go out
    /// again as what it was.
    pub fn can_come_back(&self) -> bool {
        self.moment.is_some() || self.held || self.link.removed_moment().is_some()
    }

    /// The reminder, or the one a person removed.
    pub fn moment_or_removed(&self) -> Option<Moment> {
        self.moment.clone().or_else(|| self.link.removed_moment())
    }

    /// `None` where nothing can be said now.
    pub fn here(&self, public_url: Option<&str>) -> Option<Here> {
        let Some(m) = &self.moment else {
            return match () {
                () if self.held => None,
                () if self.link.dropped.is_some() => Some(Here::Removed),
                // Gone without a person's word.
                () => Some(Here::Hidden),
            };
        };
        let note = self.note.as_ref()?;
        if note.trashed {
            return Some(Here::Removed);
        }
        if m.done_at.is_none() && !note.in_results {
            return Some(Here::Hidden);
        }
        let (title, description) = if note.own {
            self.own_words(note)
        } else if self.link.edited > 0 {
            let (title, opening) = self.shown(m, note, public_url);
            // Only over its own words: whatever else is there, engram never showed to anybody.
            let theirs = &self.link.base.description;
            let is_ours = self.link.note_text.as_ref() == Some(theirs);
            (title, if is_ours { opening } else { theirs.clone() })
        } else {
            // Whatever a model called it since, or Nextcloud put in place of the opening.
            let base = &self.link.base;
            (base.title.clone(), base.description.clone())
        };
        let side = Side {
            title,
            description,
            due: m.effective(),
            all_day: self.link.base.all_day,
            done: m.done_at.is_some(),
        };
        Some(if side.done {
            Here::Done(side)
        } else {
            Here::Open(side)
        })
    }

    /// Title and description of a to-do's note: the base's own words wherever the note says the
    /// same, since a note cannot hold every title as it was.
    fn own_words(&self, note: &Note) -> (String, String) {
        let base = &self.link.base;
        let as_base = || (base.title.clone(), base.description.clone());
        if self.link.edited == 0 && note.is_as_written(&self.link) {
            return as_base();
        }
        let (old_title, old_description) =
            parts_of(&line_ends(&text_of(&base.title, &base.description)));
        let (first_line, rest) = parts_of(&line_ends(&note.text));
        // Of the first line and the stored title, the one that moved is the edited one.
        let title = match note.title.as_deref().map(str::trim) {
            Some(stored) if first_line == old_title && !stored.is_empty() => stored.to_string(),
            _ => first_line,
        };
        if title == old_title && rest == old_description {
            return as_base();
        }
        // The note took its first line from the description, so there is nothing to keep.
        if base.title.trim().is_empty() {
            return (title, rest);
        }
        let pick = |new: String, old: &str, base: &String| {
            if new == old { base.clone() } else { new }
        };
        (
            pick(title, &old_title, &base.title),
            pick(rest, &old_description, &base.description),
        )
    }

    /// A written note as Nextcloud is to show it: its label, and below it the opening where the
    /// label is a name, and the note's address.
    fn shown(&self, m: &Moment, note: &Note, public_url: Option<&str>) -> (String, String) {
        let (name, opening) = named(
            m.label.as_deref(),
            note.title.as_deref(),
            note.provenance,
            &note.text,
        );
        let below = name.is_some().then(|| opening.clone());
        let parts: Vec<String> = below.into_iter().chain(address(note, public_url)).collect();
        (
            line_ends(&name.unwrap_or(opening)),
            line_ends(&parts.join("\n\n")),
        )
    }

    /// What engram calls the reminder now.
    pub fn name(&self) -> Option<String> {
        let (m, note) = (self.moment.as_ref()?, self.note.as_ref()?);
        Some(self.shown(m, note, None).0)
    }

    /// What goes to Nextcloud where it has nothing of this yet. `None` without an open reminder on
    /// a note that can be seen.
    pub fn fresh(&self, public_url: Option<&str>) -> Option<Side> {
        let (m, note) = (self.moment.as_ref()?, self.note.as_ref()?);
        if m.done_at.is_some() || !note.in_results {
            return None;
        }
        let (title, description) = if note.own {
            parts_of(&line_ends(&note.text))
        } else {
            self.shown(m, note, public_url)
        };
        Some(Side {
            title,
            description,
            due: m.effective(),
            all_day: false,
            done: false,
        })
    }

    /// The address that goes into a new entry; a to-do's own note is not worth a way back.
    pub fn address(&self, public_url: Option<&str>) -> Option<String> {
        let note = self.note.as_ref().filter(|n| !n.own)?;
        address(note, public_url)
    }

    pub fn tz(&self) -> Option<TimeZone> {
        self.moment.as_ref().map(|m| zone(Some(&m.tz)))
    }
}

/// `tz` is the reader's zone, for a series that names none.
pub(super) fn is_misplaced(
    m: &Moment,
    series: Option<&Series>,
    due: Option<i64>,
    tz: &TimeZone,
) -> bool {
    let is_there = m.effective() == due && m.rule.as_ref() == series.map(|s| &s.rule);
    let is_counted = series.is_none_or(|s| {
        m.slot.or(m.at) == Some(s.slot) && zone(Some(&m.tz)) == ical::zone_of(s, tz)
    });
    !is_there || !is_counted
}

fn address(note: &Note, public_url: Option<&str>) -> Option<String> {
    let base = public_url?.trim().trim_end_matches('/');
    (!base.is_empty()).then(|| format!("{base}/ui/artifacts/{}", note.id))
}

/// A link for a reminder that has none, not stored yet.
pub(super) fn unstored(account: &str, uid: String, moment_id: &str, artifact_id: &str) -> Link {
    Link {
        uid,
        account: account.into(),
        moment_id: moment_id.into(),
        artifact_id: artifact_id.into(),
        list: String::new(),
        href: String::new(),
        etag: None,
        state: State::New,
        made_there: false,
        base: Side::default(),
        note_text: None,
        edited: 0,
        dropped: None,
        refused: None,
        keep: false,
        series: None,
    }
}
