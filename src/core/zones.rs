//! Instants, stored as Unix seconds, and the wall clocks of a zone. The seconds are counted on the
//! civil calendar and jiff only names the offset: its `Timestamp` stops a day short of the end of
//! 9999, and `99991231T235959Z` is how some programs write "never".

use jiff::civil::{Date, DateTime};
use jiff::tz::{AmbiguousOffset, TimeZone, TimeZoneDatabase};
use jiff::{SignedDuration, Timestamp};
use std::sync::LazyLock;

/// The table built in, never the host's: every install knows the same names, a bare container too.
static ZONES: LazyLock<TimeZoneDatabase> = LazyLock::new(TimeZoneDatabase::bundled);

const EPOCH: DateTime = DateTime::constant(1970, 1, 1, 0, 0, 0, 0);

/// An IANA zone; `None` for a name the table does not have.
pub fn named(name: &str) -> Option<TimeZone> {
    // jiff's placeholder for "no zone" has a name of its own.
    ZONES.get(name).ok().filter(|tz| !tz.is_unknown())
}

/// The name as the table spells it.
pub fn name_of(tz: &TimeZone) -> &str {
    tz.iana_name().unwrap_or("UTC")
}

/// `None` outside the years jiff can spell.
pub fn in_utc(at: i64) -> Option<DateTime> {
    EPOCH.checked_add(SignedDuration::from_secs(at)).ok()
}

/// A wall clock in UTC as its instant, a fraction of a second dropped.
pub fn from_utc(dt: DateTime) -> i64 {
    let since = dt.duration_since(EPOCH);
    since.as_secs() - i64::from(since.subsec_nanos() < 0)
}

pub fn local_in(at: i64, tz: &TimeZone) -> Option<DateTime> {
    let (min, max) = (Timestamp::MIN.as_second(), Timestamp::MAX.as_second());
    let offset = tz.to_offset(Timestamp::from_second(at.clamp(min, max)).ok()?);
    in_utc(at.checked_add(offset.seconds().into())?)
}

pub fn day_in(at: i64, tz: &TimeZone) -> Option<Date> {
    Some(local_in(at, tz)?.date())
}

/// The instant a wall clock shows `dt`, the first of two where an hour repeats. `None` where the
/// clocks skip it.
pub fn earliest(dt: DateTime, tz: &TimeZone) -> Option<i64> {
    let offset = match tz.to_ambiguous_timestamp(dt).offset() {
        AmbiguousOffset::Unambiguous { offset } => offset,
        AmbiguousOffset::Fold { before, .. } => before,
        AmbiguousOffset::Gap { .. } => return None,
    };
    Some(from_utc(dt) - i64::from(offset.seconds()))
}

#[cfg(test)]
pub const BERLIN: &TimeZone = &jiff::tz::get!("Europe/Berlin");

/// The instant of a date and time that a test knows to exist.
#[cfg(test)]
pub fn at(tz: &TimeZone, (y, m, d): (i16, i8, i8), (hour, minute): (i8, i8)) -> i64 {
    earliest(jiff::civil::date(y, m, d).at(hour, minute, 0, 0), tz).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3_600;

    #[test]
    fn a_repeated_hour_is_its_first_and_a_skipped_one_is_none() {
        let berlin = named("Europe/Berlin").unwrap();
        // 2026-10-25 01:00 UTC, when 03:00 becomes 02:00.
        let change = from_utc("2026-10-25T01:00:00".parse().unwrap());
        let half_past = "2026-10-25T02:30:00".parse().unwrap();
        assert_eq!(earliest(half_past, &berlin), Some(change - HOUR / 2));
        assert_eq!(local_in(change - HOUR / 2, &berlin), Some(half_past));
        assert_eq!(local_in(change + HOUR / 2, &berlin), Some(half_past));
        let skipped = "2027-03-28T02:30:00".parse().unwrap();
        assert_eq!(earliest(skipped, &berlin), None);
    }

    #[test]
    fn the_last_day_of_9999_is_an_instant_like_any_other() {
        let never: DateTime = "9999-12-31T23:59:59".parse().unwrap();
        let at = from_utc(never);
        assert_eq!(at, crate::core::moments::END_OF_9999);
        assert_eq!(in_utc(at), Some(never));
        assert_eq!(in_utc(at + 1), None);
        let new_york = named("America/New_York").unwrap();
        let there = local_in(at, &new_york).unwrap();
        assert_eq!(there, "9999-12-31T18:59:59".parse().unwrap());
        assert_eq!(earliest(there, &new_york), Some(at));
        assert_eq!(local_in(at, &named("Europe/Berlin").unwrap()), None);
        assert_eq!(local_in(i64::MAX, &new_york), None);
        assert_eq!(local_in(i64::MIN, &new_york), None);
    }

    #[test]
    fn a_name_is_looked_up_in_the_built_in_table() {
        for name in ["UTC", "Europe/Berlin", "America/Argentina/Buenos_Aires"] {
            assert_eq!(name_of(&named(name).unwrap()), name);
        }
        for name in ["", "Mars/Olympus", "Etc/Unknown", "+02:00", "CET-1CEST"] {
            assert_eq!(named(name), None, "{name:?}");
        }
    }

    #[test]
    fn a_fraction_before_1970_is_dropped_downwards() {
        assert_eq!(from_utc("1969-12-31T23:59:58.5".parse().unwrap()), -2);
        assert_eq!(from_utc("1970-01-01T00:00:01.5".parse().unwrap()), 1);
    }
}
