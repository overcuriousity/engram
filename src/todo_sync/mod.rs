//! engram's reminders and Nextcloud's to-dos, kept the same.

pub mod ical;
pub mod merge;

/// What both sides are compared by. `due` is an instant; `all_day` says it stands for a whole day.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct Side {
    pub title: String,
    pub description: String,
    pub due: Option<i64>,
    pub all_day: bool,
    pub done: bool,
}
