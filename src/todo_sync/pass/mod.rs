//! One pass over both sides. `plan` reads them and decides, `apply` carries it out, and whatever is
//! in doubt stays as it is until the next pass.

mod apply;
mod local;
mod plan;
mod series;
#[cfg(test)]
mod tests;
mod turn;

use jiff::tz::TimeZone;

use super::ical::Change;
use super::merge::{Here, Verdict};
use super::{Account, Series, Side};
use crate::core::Core;
use crate::core::moments::{default_zone_name, zone};
use crate::store::todo_links::Link;

pub use apply::apply;
use local::Local;
pub use plan::plan;
use turn::{Act, Ask, Turn};

pub struct Settings<'a> {
    pub account: &'a Account,
    /// Where engram is reached, for the link back to a note.
    pub public_url: Option<&'a str>,
}

/// What a pass is going to do. Nothing of it has happened yet.
pub struct Plan {
    pub steps: Vec<Step>,
    /// The open pairs, which a caller measures the removals against. Without the kept ones, none of
    /// which can become a removal.
    pub linked_open: usize,
    /// Ticked lists Nextcloud no longer has. What was in them is planned as deleted, and `apply`
    /// ends no pair while one is named here: the caller empties it on a person's word.
    pub missing_lists: Vec<String>,
    /// Open pairs whose to-do was not where it was, and nobody can say where it is. Nothing is
    /// done for them; a caller counts them with the removals, which they may turn out to be.
    pub unplaced: Vec<Unplaced>,
    /// Something in the ticked lists was not read, so there may be more than is planned.
    pub is_partial: bool,
    /// The missing lists, and still known once a person has said to go on.
    known_missing: Vec<String>,
}

pub struct Unplaced {
    pub uid: String,
    pub title: String,
    /// Where the to-do was.
    pub list: String,
    /// The reminder was removed in engram, so it is the to-do that may go.
    pub there: bool,
    /// A list could not be searched for it.
    pub unsearched: bool,
    /// A person has said that the reminder stays, whatever became of the to-do.
    pub kept: bool,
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
    /// The to-do of a kept pair is there, and there is nothing else to do for it now.
    Found(Link),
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
    twin: Twin,
    local: Local,
}

/// Where a to-do under the UID it had has to be ruled out before a reminder goes out.
enum Twin {
    Nowhere,
    Ticked,
    Everywhere,
    /// It is known to be there, and no longer the pair's while it repeats.
    Repeats {
        list: String,
        href: String,
    },
}

pub struct Pair {
    /// With the place the to-do is at now.
    pub link: Link,
    pub verdict: Verdict,
    /// engram's side as the verdict was made from it.
    local: Local,
    here: Here,
    there: Option<Entry>,
    /// It has a rule engram cannot follow now, so it is no longer this pair's.
    repeats: bool,
    /// Where the to-do repeats: its open date, which the verdict says nothing of. Not set where the
    /// pair ends, or comes back.
    turn: Option<Box<Turn>>,
}

/// A to-do as a pass found it.
#[derive(Clone)]
struct Entry {
    etag: String,
    side: Side,
    tz: Option<String>,
    /// `None` where its ETag was the known one, so that nothing was fetched.
    ics: Option<String>,
    /// These three as in `Todo`.
    series: Option<Series>,
    closed_early: bool,
    drops_rules: bool,
    /// The entry on the server is behind what is read from it: dates ticked by exceptions, or a rule
    /// left behind by its date.
    is_owed: bool,
    /// As in `Todo`.
    done_at: Option<i64>,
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

    /// The to-do itself repeats, so the pair is a series and not a single date.
    pub fn is_series(&self) -> bool {
        self.link.series.is_some() || self.turn.is_some()
    }

    /// Whether the open date is written on this side: ticked, moved, or its rule.
    fn turns(&self, in_engram: bool) -> bool {
        self.turn.as_ref().is_some_and(|t| match in_engram {
            // Once the entry is written, engram's row follows what it says then.
            true => {
                let is_there = matches!(t.ask, Ask::Nothing | Ask::CatchUp);
                t.act != Act::Keep || (is_there && self.is_misplaced(t))
            }
            false => t.asks(),
        })
    }

    fn is_misplaced(&self, t: &Turn) -> bool {
        let tz = &self.local.home;
        self.local.is_misplaced(t.series.as_ref(), t.due, tz)
    }

    /// Whether something is written on this side that both keep.
    fn changes(&self, in_engram: bool) -> bool {
        if self.turns(in_engram) {
            return true;
        }
        match &self.verdict {
            Verdict::Write { here, .. } if in_engram => {
                *here != Change::default() && !self.comes_back()
            }
            Verdict::Write { there, .. } => *there != Change::default(),
            _ => false,
        }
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

impl Import {
    /// The to-do repeats, and comes in as one repeating reminder.
    pub fn is_series(&self) -> bool {
        self.link.series.is_some()
    }
}

impl Step {
    fn new_series(&self) -> Option<(&str, &str)> {
        match self {
            Step::ImportNew(i) if i.is_series() => Some((&i.link.uid, &i.link.base.title)),
            Step::Link(p) | Step::Pair(p) if p.comes_back() => {
                let there = p.there.as_ref()?;
                there.series.as_ref()?;
                Some((&p.link.uid, &there.side.title))
            }
            _ => None,
        }
    }
}

impl Plan {
    fn pairs(&self) -> impl Iterator<Item = &Pair> {
        self.steps.iter().filter_map(|s| match s {
            Step::Link(p) | Step::Pair(p) => Some(p),
            Step::ImportNew(_) | Step::ExportNew(_) | Step::Found(_) => None,
        })
    }

    /// What names each addition in the next plan too, on both sides.
    pub fn additions(&self) -> Vec<String> {
        let one = |s: &Step| match s {
            Step::ImportNew(i) => Some(format!("here {}", i.link.uid)),
            // Its UID may be another one next time.
            Step::ExportNew(e) => Some(format!("there {}", e.link.moment_id)),
            Step::Link(p) | Step::Pair(p) if p.comes_back() => Some(format!("here {}", p.link.uid)),
            Step::Link(_) | Step::Pair(_) | Step::Found(_) => None,
        };
        self.steps.iter().filter_map(one).collect()
    }

    /// The repeating to-dos that would come in, a removed reminder that comes back as one included:
    /// the name each has in `additions`, and its title.
    pub fn new_series(&self) -> Vec<(String, String)> {
        let new = self.steps.iter().filter_map(Step::new_series);
        new.map(|(uid, title)| (format!("here {uid}"), title.to_owned()))
            .collect()
    }

    /// Leaves those out. Nothing is noted of them, so the next plan has them again.
    pub fn hold_new_series(&mut self) {
        self.steps.retain(|s| s.new_series().is_none());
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

    /// The pairs that stay and are written to on one side, a done mark included.
    fn changed(&self, in_engram: bool) -> impl Iterator<Item = &Pair> {
        self.pairs().filter(move |p| p.changes(in_engram))
    }

    pub fn changed_here(&self) -> Vec<&str> {
        self.changed(true).map(Pair::title).collect()
    }

    pub fn changed_there(&self) -> Vec<&str> {
        self.changed(false).map(Pair::title).collect()
    }

    /// What names each change in the next plan too, on both sides.
    pub fn changes(&self) -> Vec<String> {
        let here = self.changed(true).map(|p| format!("here {}", p.link.uid));
        let there = self.changed(false).map(|p| format!("there {}", p.link.uid));
        here.chain(there).collect()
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

/// How many entries were written, on either side, how many Nextcloud would not take, and how many
/// it failed on, which the next pass tries again.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub written: usize,
    pub refused: usize,
    pub skipped: usize,
}

/// Whether a person still has this account connected, as it is here and not paused.
pub async fn is_current(core: &Core, account: &Account) -> crate::error::Result<bool> {
    let store = &core.store;
    let stored = store.control.nextcloud(&store.subject).await?;
    Ok(!account.paused && stored.as_ref() == Some(account))
}

/// The zone of a day without an hour, and of a time that names none.
fn home_zone(core: &Core) -> TimeZone {
    zone(Some(&default_zone_name(&core.time.default_tz)))
}
