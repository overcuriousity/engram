//! One pass over both sides. `plan` reads them and decides, `apply` carries it out, and whatever is
//! in doubt stays as it is until the next pass.

mod apply;
mod local;
mod plan;
#[cfg(test)]
mod tests;

use chrono_tz::Tz;

use super::merge::{Here, Verdict};
use super::{Account, Side};
use crate::core::Core;
use crate::core::moments::{default_zone_name, zone};
use crate::store::todo_links::Link;

pub use apply::apply;
use local::Local;
pub use plan::plan;

pub struct Settings<'a> {
    pub account: &'a Account,
    /// Where engram is reached, for the link back to a note.
    pub public_url: Option<&'a str>,
}

/// What a pass is going to do. Nothing of it has happened yet.
pub struct Plan {
    pub steps: Vec<Step>,
    /// The open pairs, which a caller measures the removals against.
    pub linked_open: usize,
    /// Ticked lists Nextcloud no longer has. What was in them is planned as deleted, and `apply`
    /// ends no pair while one is named here: the caller empties it on a person's word.
    pub missing_lists: Vec<String>,
    /// Open pairs whose to-do was not where it was, and nobody can say where it is. Nothing is
    /// done for them; a caller counts them with the removals, which they may turn out to be.
    pub unplaced: Vec<Unplaced>,
    /// The same, and still known once a person has said to go on.
    known_missing: Vec<String>,
}

pub struct Unplaced {
    pub uid: String,
    /// Where the to-do was.
    pub list: String,
    /// The reminder was removed in engram, so it is the to-do that may go.
    pub there: bool,
    /// A list could not be searched for it.
    pub unsearched: bool,
}

pub enum Step {
    /// A to-do engram does not know becomes a note.
    ImportNew(Import),
    /// A reminder Nextcloud does not have is created there, for the first time or again.
    ExportNew(Export),
    /// A reminder and a to-do that turn out to be the same.
    Link(Pair),
    /// A linked pair, and one that comes back after it was set aside.
    Pair(Pair),
}

pub struct Import {
    /// Without a moment and a note yet.
    link: Link,
    tz: String,
}

pub struct Export {
    /// As it is to be saved; its `base` is what goes out.
    link: Link,
    /// The UID it had, where it goes out again under another one.
    renews: Option<String>,
    /// It may have been written before, in a pass that did not hear of it.
    retry: bool,
    local: Local,
}

pub struct Pair {
    /// With the place the to-do is at now.
    pub link: Link,
    pub verdict: Verdict,
    /// engram's side as the verdict was made from it.
    local: Local,
    here: Here,
    there: Option<Entry>,
    /// It has a rule now, so it is no longer this pair's.
    repeats: bool,
}

/// A to-do as a pass found it.
#[derive(Clone)]
struct Entry {
    etag: String,
    side: Side,
    tz: Option<String>,
    /// `None` where its ETag was the known one, so that nothing was fetched.
    ics: Option<String>,
}

impl Pair {
    /// Whether what goes is finished, judged by the side it goes from.
    pub fn loses_nothing(&self) -> bool {
        match self.verdict {
            Verdict::RemoveThere => self.there.as_ref().is_some_and(|e| e.side.done),
            _ => self.local.is_done(),
        }
    }

    /// Removed in engram, and there again because Nextcloud changed it.
    fn comes_back(&self) -> bool {
        self.here == Here::Removed && matches!(self.verdict, Verdict::Write { .. })
    }

    /// What it is called in engram.
    fn title(&self) -> &str {
        match &self.here {
            Here::Open(s) | Here::Done(s) => &s.title,
            Here::Removed | Here::Hidden => &self.link.base.title,
        }
    }

    /// Whether this takes something away, which only a lost entry may.
    fn ends(&self) -> bool {
        matches!(
            self.verdict,
            Verdict::RemoveHere | Verdict::RemoveThere | Verdict::Forget
        )
    }
}

impl Plan {
    fn pairs(&self) -> impl Iterator<Item = &Pair> {
        self.steps.iter().filter_map(|s| match s {
            Step::Link(p) | Step::Pair(p) => Some(p),
            Step::ImportNew(_) | Step::ExportNew(_) => None,
        })
    }

    /// What names each addition in the next plan too, on both sides.
    pub fn additions(&self) -> Vec<String> {
        let one = |s: &Step| match s {
            Step::ImportNew(i) => Some(format!("here {}", i.link.uid)),
            // Its UID may be another one next time.
            Step::ExportNew(e) => Some(format!("there {}", e.link.moment_id)),
            Step::Link(p) | Step::Pair(p) if p.comes_back() => Some(format!("here {}", p.link.uid)),
            Step::Link(_) | Step::Pair(_) => None,
        };
        self.steps.iter().filter_map(one).collect()
    }

    /// The titles of what engram gains, a removed reminder that changed in Nextcloud included.
    pub fn added_here(&self) -> Vec<&str> {
        let new = self.steps.iter().filter_map(|s| match s {
            Step::ImportNew(i) => Some(i.link.base.title.as_str()),
            _ => None,
        });
        let back = self.pairs().filter_map(|p| match &p.verdict {
            Verdict::Write { base, .. } if p.comes_back() => Some(base.title.as_str()),
            _ => None,
        });
        new.chain(back).collect()
    }

    pub fn added_there(&self) -> Vec<&str> {
        let new = self.steps.iter().filter_map(|s| match s {
            Step::ExportNew(e) => Some(e.link.base.title.as_str()),
            _ => None,
        });
        new.collect()
    }

    /// Finished ones are left out: clearing them away is no loss.
    pub fn removed_here(&self) -> Vec<&str> {
        self.removed(&Verdict::RemoveHere)
    }

    pub fn removed_there(&self) -> Vec<&str> {
        self.removed(&Verdict::RemoveThere)
    }

    fn removed(&self, verdict: &Verdict) -> Vec<&str> {
        let going = self
            .pairs()
            .filter(|p| p.verdict == *verdict && !p.loses_nothing());
        going.map(Pair::title).collect()
    }
}

/// How many entries were written, on either side, and how many Nextcloud would not take.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub written: usize,
    pub refused: usize,
}

/// Whether a person still has this account connected, as it is here and not paused.
pub async fn is_current(core: &Core, account: &Account) -> crate::error::Result<bool> {
    let store = &core.store;
    let stored = store.control.nextcloud(&store.subject).await?;
    Ok(!account.paused && stored.as_ref() == Some(account))
}

/// The zone of a day without an hour, and of a time that names none.
fn home_zone(core: &Core) -> Tz {
    zone(Some(&default_zone_name(&core.time.default_tz)))
}
