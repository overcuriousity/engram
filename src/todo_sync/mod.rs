//! engram's reminders and Nextcloud's to-dos, kept the same.

pub mod client;
#[cfg(test)]
pub mod fake;
pub mod ical;
pub mod merge;
pub mod pass;
pub mod run;

use chrono_tz::Tz;

use crate::core::moments::dates_after;

/// Dates of a series looked at before giving up: 27 years of a daily one.
const MAX_DATES: usize = 10_000;

/// What both sides are compared by. `due` is an instant; `all_day` says it stands for a whole day.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct Side {
    pub title: String,
    pub description: String,
    pub due: Option<i64>,
    pub all_day: bool,
    pub done: bool,
}

/// What a pair remembers of a to-do that repeats on the server.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Series {
    /// In engram's subset, without `COUNT`. It counts the dues, which may not be the starts.
    pub rule: String,
    /// The open date by the rule, before anyone moved it alone: its due, not its start.
    pub slot: i64,
    /// Dates left, the open one included, 0 once all are done; `None` without `COUNT`.
    pub left: Option<u32>,
    /// The `DTSTART`, `RRULE` and `EXDATE` lines as they stood, to be put back; `DUE` and `DURATION`
    /// with them, for the due's zone and its distance from the start.
    pub lines: Vec<String>,
    /// The reminder that stood at `slot` when both sides were last alike. engram moves the link on
    /// after a tick and back on an undo; which of the two it was is told from what became of this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<String>,
    /// A rule of engram's that the server would not take, empty for none at all, so that it is not
    /// asked again for the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<String>,
    /// What a pass was about to write where the date had been moved there and ticked here. Stopped
    /// after it, the next one would take the new date for one more move.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent: Option<Underway>,
    /// The entry itself is not where it reads as being, and the server would not take that.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub owed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Underway {
    pub due: i64,
    /// How many dates engram had finished by then since both sides were last alike.
    pub ticks: usize,
}

impl Series {
    /// The dates after the open one, in the zone `tz`, whatever `left` says.
    fn dates(&self, tz: Tz) -> impl Iterator<Item = i64> {
        let anchor = ical::anchor_of(self, tz);
        dates_after(&self.rule, self.slot, tz, Some(anchor))
    }

    /// How many dates `at` lies after the open one; `None` where the rule does not name it.
    pub fn steps_to(&self, at: i64, tz: Tz) -> Option<u32> {
        if at == self.slot {
            return Some(0);
        }
        let mut dates = self.dates(tz).take(MAX_DATES).take_while(|&d| d <= at);
        let n = dates.position(|d| d == at)?;
        u32::try_from(n + 1).ok()
    }

    /// The series at the first date after both the open one and `now`: those missed in between are
    /// passed over. `None` where no date is left.
    pub fn after(&self, now: i64, tz: Tz) -> Option<Series> {
        let left = self
            .left
            .map_or(usize::MAX, |n| n.saturating_sub(1) as usize);
        let mut dates = self.dates(tz).take(left).enumerate();
        let (n, slot) = dates.find(|&(_, at)| at > now)?;
        let passed = u32::try_from(n + 1).unwrap_or(u32::MAX);
        Some(Series {
            slot,
            left: self.left.map(|n| n.saturating_sub(passed)),
            ..self.clone()
        })
    }

    /// Whether `after` finds nothing because `COUNT` is used up or `UNTIL` has passed. A date the rule
    /// does not name can have none after it either, and that ends nothing.
    pub fn has_ended(&self, now: i64, tz: Tz) -> bool {
        if let Some(left) = self.left {
            let left = left.saturating_sub(1) as usize;
            let passed = self.dates(tz).take(left).take_while(|&at| at <= now);
            if passed.count() == left {
                return true;
            }
        }
        self.after(now, tz).is_none()
            && ical::without_until(&self.rule).is_some_and(|rule| {
                let endless = Series {
                    rule,
                    left: None,
                    ..self.clone()
                };
                endless.after(now, tz).is_some()
            })
    }

    /// The series once its open date was moved to `due`; `tz` is the zone it is counted in. A rule
    /// that only counts ("every week") goes along. Where it names days ("every Tuesday"), the date
    /// keeps its slot, or takes that of the last date it reached, and those before are passed.
    pub fn moved_to(&self, due: i64, tz: Tz) -> Series {
        let mut moved = self.clone();
        if !["BYDAY=", "BYMONTHDAY="]
            .iter()
            .any(|p| self.rule.contains(p))
        {
            moved.slot = due;
            return moved;
        }
        // By the day: moved onto the next date's, it takes that one's place whatever the hour.
        let day = |at| {
            Some(
                chrono::DateTime::from_timestamp(at, 0)?
                    .with_timezone(&tz)
                    .date_naive(),
            )
        };
        let left = self
            .left
            .map_or(MAX_DATES, |n| n.saturating_sub(1) as usize);
        let next = dates_after(&self.rule, self.slot, tz, Some(self.slot));
        let mut passed = 0;
        for at in next.take(left).take_while(|&at| day(at) <= day(due)) {
            passed += 1;
            // Too far off to count: from here on it counts from the moved date.
            moved.slot = if passed < MAX_DATES { at } else { due };
            moved.left = moved.left.map(|n| n.saturating_sub(1));
            if passed == MAX_DATES {
                break;
            }
        }
        moved
    }
}

/// One person's Nextcloud, as entered in Settings, and what takes part.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Account {
    pub url: String,
    pub user: String,
    pub password: String,
    /// The hrefs of the ticked lists.
    pub lists: Vec<String>,
    /// The href of the list new reminders go to.
    pub target: String,
    pub paused: bool,
}

impl Account {
    /// Which account the links belong to, so that connecting it again continues with them.
    pub fn key(&self) -> String {
        format!("{}@{}", self.user, self.url)
    }
}

/// Neither address, names nor password: the hrefs hold the user name too.
impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Account")
            .field("lists", &self.lists.len())
            .field("paused", &self.paused)
            .finish_non_exhaustive()
    }
}

/// Why Nextcloud could not be read or written. Shown on the page and logged, so no text of these
/// carries anything of the account or of an entry.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TodoError {
    #[error("The server refused the user name or password.")]
    Auth,
    #[error("The server refused the request.")]
    Refused,
    #[error("The server has no such list or entry.")]
    NotFound,
    #[error("The entry was changed on the server meanwhile.")]
    Changed,
    #[error("The server answered with status {0}.")]
    Status(u16),
    #[error("The server could not be reached.")]
    Unreachable,
    #[error("The server redirected to another address or too many times; not followed.")]
    Redirect,
    #[error("The server sent an answer that could not be read.")]
    Unreadable,
    #[error("No to-do list was found for this account.")]
    NoLists,
    /// Nothing went wrong: a person changed something while the pass ran, so it ends.
    #[error("The account was changed, paused or removed meanwhile.")]
    Account,
    #[error("engram could not read or write its own notes.")]
    Own,
}

impl From<crate::error::Error> for TodoError {
    fn from(e: crate::error::Error) -> Self {
        use crate::error::Error;
        // A fault of a store or an endpoint; the other kinds can quote what they refuse.
        match e {
            Error::Store(_) | Error::Vector(_) => {
                tracing::warn!(error = %e, "the to-do sync stopped at engram's own side");
            }
            _ => tracing::warn!("the to-do sync stopped at engram's own side"),
        }
        TodoError::Own
    }
}
