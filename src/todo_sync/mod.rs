//! engram's reminders and Nextcloud's to-dos, kept the same.

pub mod client;
#[cfg(test)]
pub mod fake;
pub mod ical;
pub mod merge;
pub mod pass;
pub mod run;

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
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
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
}

impl Series {
    /// The series once its open date was moved to `due`; `tz` is the zone it is counted in.
    ///
    /// Where the rule names days ("every Tuesday"), the others stay: the moved date keeps the slot it
    /// had. Moved to the next date or past it, it takes the place of the last one it reached, and
    /// those before are passed. A rule that only counts ("every week") goes along.
    pub fn moved_to(&self, due: i64, tz: chrono_tz::Tz) -> Series {
        let mut moved = self.clone();
        if !["BYDAY=", "BYMONTHDAY="]
            .iter()
            .any(|p| self.rule.contains(p))
        {
            moved.slot = due;
            return moved;
        }
        let next =
            |at| crate::core::moments::next_after_anchored(&self.rule, at, tz, Some(self.slot));
        while moved.left != Some(1)
            && let Some(at) = next(moved.slot).filter(|&at| at <= due)
        {
            moved.slot = at;
            moved.left = moved.left.map(|n| n.saturating_sub(1));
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
