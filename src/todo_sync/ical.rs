//! VTODOs as another program wrote them. An edit works on content lines, so that what engram does
//! not know comes back byte for byte.

use jiff::civil::{Date, DateTime, Time, Weekday, time};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, ToSpan};

use super::{MAX_DATES, Series, Side};
use crate::core::moments::{
    DEFAULT_HOUR, adopt_rule, next_after_anchored, resolve_local, rule_count,
};
use crate::core::zones::{self, day_in, local_in};
use crate::web::dav::ical::{escape, fold, utc};

#[derive(Debug, Clone, PartialEq)]
pub struct Todo {
    pub uid: String,
    pub side: Side,
    /// The zone a timed due names, where it is one engram knows. For a series the zone its dates are
    /// counted in, UTC included.
    pub tz: Option<String>,
    /// Set where engram can follow the rule. A finished one has no dates left and stands at its last.
    pub series: Option<Series>,
    /// It repeats in a way engram cannot follow.
    pub repeats: bool,
    /// Completed as a whole although dates are left; `side` is open at the same date.
    pub closed_early: bool,
    /// Written by a program known to drop rules.
    pub drops_rules: bool,
    /// Exceptions ticked the date the entry itself is still at.
    pub is_behind: bool,
    /// When it was completed, where it says so.
    pub done_at: Option<i64>,
}

impl Todo {
    /// Somebody finished it, whatever dates are left.
    pub fn is_closed(&self) -> bool {
        self.side.done || self.closed_early
    }
}

/// What to write into an entry; `None` leaves a field as it is.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Change {
    pub title: Option<String>,
    pub description: Option<String>,
    pub due: Option<Option<i64>>,
    pub done: Option<bool>,
}

/// Why an entry was not written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// There is no to-do in it, or no series where one was to be moved: read it again.
    Unreadable,
    /// A series engram could not follow, or not at that date, once written. It stays so however
    /// often it is tried.
    Unfollowable,
}

const PRODID: &str = "-//engram//todo sync//EN";

/// How the BOOX calendar signs. It writes an entry anew, without its rule and its start.
const DROPS_RULES: &str = "-//com.onyx.mail//";

/// One content line: unfolded for reading, and as it stood in the file for writing back.
struct Line {
    raw: String,
    name: String,
    /// Each with its leading `;`.
    params: Vec<String>,
    value: String,
}

impl Line {
    fn parse(raw: String) -> Self {
        let mut text = String::with_capacity(raw.len());
        for (i, part) in raw.lines().enumerate() {
            text.push_str(if i == 0 { part } else { &part[1..] });
        }
        // A quoted parameter value may hold `:` and `;`.
        let mut quoted = false;
        let mut cuts = Vec::new();
        let mut colon = text.len();
        for (i, c) in text.char_indices() {
            match c {
                '"' => quoted = !quoted,
                ';' if !quoted => cuts.push(i),
                ':' if !quoted => {
                    colon = i;
                    break;
                }
                _ => {}
            }
        }
        cuts.push(colon);
        let name = text[..cuts[0]].to_ascii_uppercase();
        let params = cuts
            .windows(2)
            .map(|w| text[w[0]..w[1]].to_owned())
            .collect();
        let value = text.get(colon + 1..).unwrap_or("").to_owned();
        Line {
            raw,
            name,
            params,
            value,
        }
    }

    fn param(&self, key: &str) -> Option<&str> {
        self.params.iter().find_map(|p| {
            let (k, v) = p[1..].split_once('=')?;
            k.eq_ignore_ascii_case(key).then(|| v.trim_matches('"'))
        })
    }

    fn is(&self, name: &str, value: &str) -> bool {
        self.name == name && self.value.trim().eq_ignore_ascii_case(value)
    }
}

fn content_lines(ics: &str) -> Vec<Line> {
    let mut raws: Vec<String> = Vec::new();
    for piece in ics.split_inclusive('\n') {
        match raws.last_mut() {
            Some(last) if piece.starts_with([' ', '\t']) => last.push_str(piece),
            _ => raws.push(piece.to_owned()),
        }
    }
    raws.into_iter().map(Line::parse).collect()
}

/// Where one VTODO stands: indices into the content lines.
struct Component {
    end: usize,
    /// Its own properties, not those of anything nested in it.
    props: Vec<usize>,
    /// The `TRIGGER`s of its alarms.
    triggers: Vec<usize>,
    /// The first nested component, or `END:VTODO`: new properties go before it.
    insert: usize,
}

impl Component {
    fn find<'a>(&self, lines: &'a [Line], name: &str) -> Option<&'a Line> {
        self.props
            .iter()
            .map(|&i| &lines[i])
            .find(|l| l.name == name)
    }
}

fn vtodos(lines: &[Line]) -> Vec<Component> {
    let mut stack: Vec<String> = Vec::new();
    let mut found = Vec::new();
    let mut open: Option<Component> = None;
    for (i, l) in lines.iter().enumerate() {
        match l.name.as_str() {
            "BEGIN" => {
                let name = l.value.trim().to_ascii_uppercase();
                if let Some(c) = open.as_mut() {
                    c.insert = c.insert.min(i);
                } else if name == "VTODO" {
                    open = Some(Component {
                        end: i,
                        props: Vec::new(),
                        triggers: Vec::new(),
                        insert: usize::MAX,
                    });
                }
                stack.push(name);
            }
            "END" => {
                if stack.pop().as_deref() == Some("VTODO")
                    && l.value.trim().eq_ignore_ascii_case("VTODO")
                    && let Some(mut c) = open.take()
                {
                    c.end = i;
                    c.insert = c.insert.min(i);
                    found.push(c);
                }
            }
            name => {
                if let Some(c) = open.as_mut() {
                    match stack.last().map(String::as_str) {
                        Some("VTODO") => c.props.push(i),
                        Some("VALARM") if name == "TRIGGER" => c.triggers.push(i),
                        _ => {}
                    }
                }
            }
        }
    }
    found
}

/// The series' own component where the file also holds single occurrences of it.
fn master<'a>(todos: &'a [Component], lines: &[Line]) -> Option<&'a Component> {
    todos
        .iter()
        .find(|c| c.find(lines, "RECURRENCE-ID").is_none())
        .or_else(|| todos.first())
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// A `TZID` as an IANA zone. Some programs put a path in front of the name.
fn named_zone(tzid: &str) -> Option<TimeZone> {
    zones::named(tzid).or_else(|| {
        let mut parts = tzid.rsplit('/');
        let (city, area) = (parts.next()?, parts.next()?);
        zones::named(&format!("{area}/{city}"))
    })
}

/// A `DUE` or `DTSTART`.
#[derive(Clone)]
struct When {
    at: i64,
    /// Set for a day without an hour.
    day: Option<Date>,
    /// The zone its `TZID` names, where known.
    zone: Option<TimeZone>,
}

fn when(line: &Line, default_tz: &TimeZone) -> Option<When> {
    let value = line.value.trim();
    if value.len() == 8 {
        let day = Date::strptime("%Y%m%d", value).ok()?;
        let at = resolve_local(at_default_hour(day), default_tz)?;
        return Some(When {
            at,
            day: Some(day),
            zone: None,
        });
    }
    let (local, is_utc) = match value.strip_suffix('Z') {
        Some(v) => (v, true),
        None => (value, false),
    };
    let local = DateTime::strptime("%Y%m%dT%H%M%S", local).ok()?;
    let zone = line.param("TZID").filter(|_| !is_utc).and_then(named_zone);
    let at = if is_utc {
        zones::from_utc(local)
    } else {
        resolve_local(local, zone.as_ref().unwrap_or(default_tz))?
    };
    Some(When {
        at,
        day: None,
        zone,
    })
}

/// A `DURATION` (§3.3.6) as whole days, which keep the wall clock, and the seconds beyond them.
fn duration(text: &str) -> Option<(i64, i64)> {
    let text = text.trim();
    let (sign, text) = match text.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, text.strip_prefix('+').unwrap_or(text)),
    };
    let (mut days, mut seconds, mut number) = (0i64, 0i64, None::<i64>);
    for c in text.strip_prefix('P')?.chars() {
        if let Some(d) = c.to_digit(10) {
            number = Some(number.unwrap_or(0).checked_mul(10)?.checked_add(d.into())?);
            continue;
        }
        if c == 'T' {
            continue;
        }
        let n = number.take()?;
        match c {
            'W' => days = days.checked_add(n.checked_mul(7)?)?,
            'D' => days = days.checked_add(n)?,
            'H' => seconds = seconds.checked_add(n.checked_mul(3_600)?)?,
            'M' => seconds = seconds.checked_add(n.checked_mul(60)?)?,
            'S' => seconds = seconds.checked_add(n)?,
            _ => return None,
        }
    }
    Some((sign * days, sign * seconds))
}

/// `DUE`, or what `DTSTART` and `DURATION` add up to.
fn due_of(c: &Component, lines: &[Line], default_tz: &TimeZone) -> Option<When> {
    if let Some(due) = c.find(lines, "DUE") {
        return when(due, default_tz);
    }
    let start = when(c.find(lines, "DTSTART")?, default_tz)?;
    let (days, seconds) = duration(&c.find(lines, "DURATION")?.value)?;
    let tz = start.zone.as_ref().unwrap_or(default_tz);
    let days = SignedDuration::from_secs(days.checked_mul(86_400)?);
    let local = local_in(start.at, tz)?.checked_add(days).ok()?;
    let day = match start.day {
        Some(_) if seconds == 0 => Some(local.date()),
        _ => None,
    };
    Some(When {
        at: resolve_local(local, tz)?.checked_add(seconds)?,
        day,
        zone: start.zone,
    })
}

fn is_done(c: &Component, lines: &[Line]) -> bool {
    c.find(lines, "COMPLETED").is_some()
        || c.find(lines, "STATUS")
            .is_some_and(|l| l.is("STATUS", "COMPLETED") || l.is("STATUS", "CANCELLED"))
}

/// The date of an entry in a series, which may have a start alone.
fn date_of(c: &Component, lines: &[Line], default_tz: &TimeZone) -> Option<When> {
    if c.find(lines, "DUE").is_some() || c.find(lines, "DURATION").is_some() {
        return due_of(c, lines, default_tz);
    }
    when(c.find(lines, "DTSTART")?, default_tz)
}

/// The zone a timed value is written in, UTC included; `None` where it is the reader's.
fn clock(line: &Line) -> Option<TimeZone> {
    if line.value.trim().ends_with('Z') {
        return Some(TimeZone::UTC);
    }
    line.param("TZID").and_then(named_zone)
}

fn is_day(line: &Line) -> bool {
    line.value.trim().len() == 8
}

fn at_default_hour(day: Date) -> DateTime {
    day.at(DEFAULT_HOUR, 0, 0, 0)
}

/// As `BYDAY` names it.
fn code_of(day: Weekday) -> &'static str {
    match day {
        Weekday::Monday => "MO",
        Weekday::Tuesday => "TU",
        Weekday::Wednesday => "WE",
        Weekday::Thursday => "TH",
        Weekday::Friday => "FR",
        Weekday::Saturday => "SA",
        Weekday::Sunday => "SU",
    }
}

/// The day a series of whole days means by a time: a midnight, or the end of a day, by the reader's
/// clock, else the day as written.
fn day_meant(written: DateTime, is_utc: bool, zone: &TimeZone) -> Option<Date> {
    let here = match is_utc {
        true => local_in(zones::from_utc(written), zone)?,
        false => written,
    };
    let is_edge = [Time::midnight(), time(23, 59, 59, 0)].contains(&here.time());
    Some(if is_edge { here.date() } else { written.date() })
}

fn part<'a>(rule: &'a str, key: &str) -> Option<&'a str> {
    rule.split(';').find_map(|p| {
        let (k, v) = p.split_once('=')?;
        k.trim().eq_ignore_ascii_case(key).then_some(v)
    })
}

/// The rule with one part set or, for `None`, left out; the others as they stood.
fn with_part(rule: &str, key: &str, value: Option<&str>) -> String {
    let new = value.map(|v| format!("{key}={v}"));
    if part(rule, key).is_none() {
        return match new {
            Some(new) => format!("{};{new}", rule.trim_end_matches(';')),
            None => rule.to_owned(),
        };
    }
    let parts = rule
        .split(';')
        .filter_map(|p| match part(p, key).is_some() {
            true => new.as_deref(),
            false => Some(p),
        });
    parts.collect::<Vec<_>>().join(";")
}

/// How a series counts: from its start, by the clock of one zone. The due keeps its distance.
struct Count {
    zone: TimeZone,
    /// `zone`, where the entry names it.
    named: Option<TimeZone>,
    default_tz: TimeZone,
    /// The first start by that zone's clock; a day stands at the default hour.
    first: DateTime,
    starts_on_days: bool,
    due_on_days: bool,
    /// From a start to its due, by the clock.
    distance: SignedDuration,
    /// By which the starts are counted, without `COUNT`.
    by_start: String,
    /// The same for the dues, which is what engram counts.
    by_due: String,
    count: Option<u32>,
}

impl Count {
    /// `None` for whatever engram cannot follow.
    fn of(c: &Component, lines: &[Line], default_tz: &TimeZone) -> Option<Count> {
        let mut rules = c.props.iter().filter(|&&i| lines[i].name == "RRULE");
        let rule = &lines[*rules.next()?];
        let has = |name| c.find(lines, name).is_some();
        if rules.next().is_some() || has("RDATE") || has("EXRULE") {
            return None;
        }
        let start_line = c.find(lines, "DTSTART");
        let due = date_of(c, lines, default_tz)?;
        let start = match start_line {
            Some(l) => when(l, default_tz)?,
            None => due.clone(),
        };
        let mut times = [start_line, c.find(lines, "DUE")].into_iter().flatten();
        let named = times.find(|l| !is_day(l)).and_then(clock);
        let zone = named.as_ref().unwrap_or(default_tz);
        let local = |w: &When| match w.day {
            Some(day) => Some(at_default_hour(day)),
            None => local_in(w.at, zone),
        };
        let (first, first_due) = (local(&start)?, local(&due)?);

        let rule = adopt_rule(&rule.value, resolve_local(first, zone)?, zone).ok()?;
        let count = rule_count(&rule);
        let rule = with_part(&rule, "COUNT", None);
        // The last day a start may fall on.
        let last = match part(&rule, "UNTIL") {
            Some(until) => Some(last_day(until, first, start.day.is_some(), zone)?),
            None => None,
        };
        let ending = |rule: &str, day: Option<Date>| {
            let day = day.map(|d| d.strftime("%Y%m%d").to_string());
            with_part(rule, "UNTIL", day.as_deref())
        };
        let by_start = match start.day {
            Some(_) => ending(&rule, last),
            None => rule.clone(),
        };
        let by_due = if first == first_due && start.day.is_none() && due.day.is_none() {
            rule
        } else {
            let days = first_due.date().duration_since(first.date());
            let last = match last {
                Some(day) => Some(day.checked_add(days).ok()?),
                None => None,
            };
            ending(&for_dues(rule, first.date(), first_due.date())?, last)
        };
        Some(Count {
            zone: zone.clone(),
            named,
            default_tz: default_tz.clone(),
            first,
            starts_on_days: start.day.is_some(),
            due_on_days: due.day.is_some(),
            distance: first_due.duration_since(first),
            by_start,
            by_due,
            count,
        })
    }

    /// The day of every start, the first included.
    fn starts(&self) -> impl Iterator<Item = Date> + '_ {
        let first = resolve_local(self.first, &self.zone);
        std::iter::successors(first, move |&at| {
            next_after_anchored(&self.by_start, at, &self.zone, first)
        })
        .map_while(|at| day_in(at, &self.zone))
        .take(self.count.map_or(MAX_DATES, |n| MAX_DATES.min(n as usize)))
    }

    /// The due of the date that starts on `day`.
    fn due(&self, day: Date) -> Option<i64> {
        let start = day.to_datetime(self.first.time());
        let due = start.checked_add(self.distance).ok()?;
        match self.due_on_days {
            true => resolve_local(at_default_hour(due.date()), &self.default_tz),
            false => resolve_local(due, &self.zone),
        }
    }

    /// The start that belongs to a due at `at`. A time that the change of the clocks moved is put
    /// back, or it would stay moved.
    fn start_for(&self, at: i64) -> Option<DateTime> {
        let tz = match self.due_on_days {
            true => &self.default_tz,
            false => &self.zone,
        };
        let start = local_in(at, tz)?.checked_sub(self.distance).ok()?;
        let by_rule = [start.date().yesterday().ok()?, start.date()]
            .into_iter()
            .find(|&day| self.due(day) == Some(at))
            .map(|day| day.to_datetime(self.first.time()));
        by_rule.or(Some(start))
    }

    /// The day a `RECURRENCE-ID` or an `EXDATE` speaks of, and its instant where it says one. No
    /// two dates share a day, so the day is enough, whatever zone or kind of value names it.
    fn named_by(&self, line: &Line, value: &str) -> Option<(Date, i64)> {
        let value = value.trim();
        if value.len() == 8 {
            return Some((Date::strptime("%Y%m%d", value).ok()?, i64::MAX));
        }
        let (local, is_utc) = match value.strip_suffix('Z') {
            Some(v) => (v, true),
            None => (value, false),
        };
        let local = DateTime::strptime("%Y%m%dT%H%M%S", local).ok()?;
        if self.starts_on_days {
            return Some((day_meant(local, is_utc, &self.zone)?, i64::MAX));
        }
        let zone = line.param("TZID").and_then(named_zone);
        let at = match is_utc {
            true => zones::from_utc(local),
            false => resolve_local(local, zone.as_ref().unwrap_or(&self.zone))?,
        };
        Some((day_in(at, &self.zone)?, at))
    }
}

/// The last day `UNTIL` leaves for a start.
fn last_day(until: &str, first: DateTime, on_days: bool, zone: &TimeZone) -> Option<Date> {
    if until.len() == 8 {
        return Date::strptime("%Y%m%d", until).ok();
    }
    let utc = until.strip_suffix('Z');
    let written = DateTime::strptime("%Y%m%dT%H%M%S", utc.unwrap_or(until)).ok()?;
    if on_days {
        return day_meant(written, utc.is_some(), zone);
    }
    let here = match utc {
        Some(_) => local_in(zones::from_utc(written), zone)?,
        None => written,
    };
    match first.time() <= here.time() {
        true => Some(here.date()),
        false => here.date().yesterday().ok(),
    }
}

/// A yearly rule that names its own date, for the date it is moved to.
fn with_date(rule: String, old: Date, new: Date) -> String {
    let is = |key, n: i8| part(&rule, key).map(|v| v.trim().parse() == Ok(n));
    let is_yearly = part(&rule, "FREQ").is_some_and(|f| f.trim().eq_ignore_ascii_case("YEARLY"));
    let is_day = is("BYMONTHDAY", old.day());
    if !is_yearly || is("BYMONTH", old.month()) != Some(true) || is_day == Some(false) {
        return rule;
    }
    let moved = with_part(&rule, "BYMONTH", Some(&new.month().to_string()));
    match is_day {
        Some(_) => with_part(&moved, "BYMONTHDAY", Some(&new.day().to_string())),
        None => moved,
    }
}

/// A rule that names the one day it starts on, for another start.
fn named_anew(rule: &str, start: Date) -> String {
    let mut new = rule.to_owned();
    let mut name = |key, is_one: &dyn Fn(&str) -> bool, value: String| {
        if part(rule, key).is_some_and(|v| is_one(v.trim())) {
            new = with_part(&new, key, Some(&value));
        }
    };
    let is_freq = |f: &str| part(rule, "FREQ").is_some_and(|v| v.trim().eq_ignore_ascii_case(f));
    let is_number = |v: &str| v.parse::<u32>().is_ok();
    if is_freq("WEEKLY") {
        name("BYDAY", &|v| v.len() == 2, code_of(start.weekday()).into());
    }
    if is_freq("MONTHLY") || is_freq("YEARLY") {
        name("BYMONTHDAY", &is_number, start.day().to_string());
    }
    if is_freq("YEARLY") {
        name("BYMONTH", &is_number, start.month().to_string());
    }
    new
}

/// Whether the entry still has the rule of `known`, so that only its dates can have been changed. Its
/// end is no matter here.
pub fn has_rule_of(ics: &str, known: &Series) -> bool {
    let bare = |rule: &str| with_part(&with_part(rule, "COUNT", None), "UNTIL", None);
    let lines = content_lines(ics);
    let todos = vtodos(&lines);
    let rule = master(&todos, &lines).and_then(|c| c.find(&lines, "RRULE"));
    let mut kept = known.lines.iter().cloned().map(Line::parse);
    let old = kept.find(|l| l.name == "RRULE");
    matches!((rule, old), (Some(now), Some(old)) if is_same_rule(&bare(&now.value), &bare(&old.value)))
}

/// An entry whose dates another app moved off the day its rule names, with the rule moved along, and
/// as it reads then; its `lines` have the rule still on the server. `None` where that does not do.
pub fn refit(ics: &str, known: &Series, default_tz: &TimeZone, now: i64) -> Option<(String, Todo)> {
    if !has_rule_of(ics, known) {
        return None;
    }
    let lines = content_lines(ics);
    let todos = vtodos(&lines);
    let c = master(&todos, &lines)?;
    let rule = c.find(&lines, "RRULE")?;
    let first = c
        .find(&lines, "DTSTART")
        .or_else(|| c.find(&lines, "DUE"))?;
    let start = when(first, default_tz)?;
    let zone = clock(first);
    let zone = zone.as_ref().unwrap_or(default_tz);
    let day = start.day.or_else(|| day_in(start.at, zone))?;
    let (new, ()) = rewrite(ics, &lines, c, |e| {
        let value = named_anew(&rule.value, day);
        e.set("RRULE", &rule.params.concat(), &value);
        e.stamp(now);
    });
    let bare = |rule: &str| with_part(rule, "UNTIL", None);
    let mut todo = read(&new, default_tz)?;
    let series = todo.series.as_mut()?;
    let is_rule = |l: &String| Line::parse(l.clone()).name == "RRULE";
    series.lines.clone_from(&known.lines);
    for line in series.lines.iter_mut().filter(|l| is_rule(l)) {
        *line = rule.raw.trim_end_matches(['\r', '\n']).to_owned();
    }
    is_same_rule(&bare(&series.rule), &bare(&known.rule)).then_some((new, todo))
}

/// The starts' rule as one for the dues. Where these fall on other days, only a rule that says the
/// same of both will do: "every Monday" is not when a thing begun on Mondays is due.
fn for_dues(mut rule: String, start: Date, due: Date) -> Option<String> {
    if start == due {
        return Some(rule);
    }
    let freq = part(&rule, "FREQ")?.to_owned();
    // A part that only repeats what the start says anyway.
    if freq == "WEEKLY" && part(&rule, "BYDAY") == Some(code_of(start.weekday())) {
        rule = with_part(&rule, "BYDAY", None);
    }
    if part(&rule, "BYMONTHDAY").and_then(|d| d.parse().ok()) == Some(start.day()) {
        rule = with_part(&rule, "BYMONTHDAY", None);
    }
    if part(&rule, "BYDAY").is_some() || part(&rule, "BYMONTHDAY").is_some() {
        return None;
    }
    if matches!(freq.as_str(), "DAILY" | "WEEKLY") {
        return Some(rule);
    }
    // Both days must be there each time, as far apart, or one skips where the other does not.
    let is_steady = if freq == "YEARLY" {
        (1..=4).all(|n| {
            let later = |day: Date| day.with().year(day.year() + n).build().ok();
            later(start)
                .is_some_and(|s| later(due) == s.checked_add(due.duration_since(start)).ok())
        })
    } else {
        let same_month = (start.year(), start.month()) == (due.year(), due.month());
        same_month && start.day().max(due.day()) <= 28
    };
    is_steady.then_some(rule)
}

/// Where a series stands.
struct Standing {
    count: Count,
    /// The series' own component, and one for the open date alone; indices into the VTODOs.
    master: usize,
    alone: Option<usize>,
    /// How many dates lie before the open one.
    before: usize,
    /// The start of the open date, or of the last one where every date has passed.
    day: Date,
    is_over: bool,
    /// Exceptions ticked or cancelled the date the entry itself is at.
    is_behind: bool,
    /// Dates follow the open one.
    has_more: bool,
    /// What `EXDATE` names. Stepped over, never a sign that the dates before it have passed.
    left_out: Vec<(Date, i64)>,
}

impl Standing {
    /// `None` for whatever engram cannot follow.
    fn of(todos: &[Component], lines: &[Line], default_tz: &TimeZone) -> Option<Standing> {
        let master = todos
            .iter()
            .position(|c| c.find(lines, "RECURRENCE-ID").is_none())?;
        let c = &todos[master];
        let count = Count::of(c, lines, default_tz)?;
        let uid = |c: &Component| c.find(lines, "UID").map(|l| l.value.clone());

        // The latest date ticked or cancelled: whatever is before it has passed.
        let mut passed: Option<(Date, i64)> = None;
        let mut open = Vec::new();
        for (i, other) in todos.iter().enumerate().filter(|(i, _)| *i != master) {
            let id = other.find(lines, "RECURRENCE-ID")?;
            if id.param("RANGE").is_some() || uid(other) != uid(c) {
                return None;
            }
            let date = count.named_by(id, &id.value)?;
            match is_done(other, lines) {
                true => passed = passed.max(Some(date)),
                false => open.push((date.0, i)),
            }
        }
        let mut left_out = Vec::new();
        for line in c.props.iter().map(|&i| &lines[i]) {
            if line.name == "EXDATE" {
                for value in line.value.split(',') {
                    left_out.push(count.named_by(line, value)?);
                }
            }
        }

        let first = resolve_local(count.first, &count.zone)?;
        // An entry moved to a later hour of the day it was last ticked is ahead of that tick, and
        // is not the date left out on that day.
        let is_later = |n: usize, at: i64| n == 0 && first > at;
        let is_ahead = |n: usize, day: Date| {
            passed.is_none_or(|(p, at)| day > p || (day == p && is_later(n, at)))
        };
        let is_out =
            |n: usize, day: Date| left_out.iter().any(|&(d, at)| d == day && !is_later(n, at));
        let (mut before, mut last) = (0, None);
        let mut starts = count.starts();
        let found = starts.by_ref().enumerate().find(|&(n, day)| {
            before = n;
            let is_out = is_out(n, day);
            if !is_out || last.is_none() {
                last = Some(day);
            }
            !is_out && is_ahead(n, day)
        });
        let has_more = found.is_some() && starts.any(|day| !is_out(1, day));
        drop(starts);
        // Given up on, not come to an end.
        if before + 1 >= MAX_DATES {
            return None;
        }
        let day = last?;
        let own = count.first.date();
        let is_behind = passed.is_some() && !is_ahead(0, own);
        Some(Standing {
            alone: open.iter().find(|(d, _)| *d == day).map(|(_, i)| *i),
            count,
            master,
            before,
            day,
            is_over: found.is_none(),
            is_behind,
            has_more,
            left_out,
        })
    }

    /// Start and due of the open date once a person has moved it to be due at `to`.
    fn moved_by_hand(&self, to: i64) -> Option<(DateTime, DateTime)> {
        let count = &self.count;
        let due = local_in(to, &count.zone)?;
        let start = self.day.to_datetime(count.first.time());
        let is_one_day = start.date() == start.checked_add(count.distance).ok()?.date();
        match is_one_day || start > due {
            true => Some((due.checked_sub(count.distance).ok()?, due)),
            false => Some((start, due)),
        }
    }

    fn is_left_out(&self, day: Date) -> bool {
        self.left_out.iter().any(|(d, _)| *d == day)
    }

    /// `to` where it is not left out, else the next date that is not, and how many lie between.
    /// Counted from `to` with `left` dates to go, as the entry may stand at a moved date. The inner
    /// `None` where none follows.
    fn step_over(&self, to: i64, left: Option<u32>) -> Option<Option<(i64, u32)>> {
        let count = &self.count;
        let start = count.start_for(to)?;
        let at = resolve_local(start, &count.zone)?;
        let is_out = |&(d, left_out): &(Date, i64)| d == start.date() && at <= left_out;
        if !self.left_out.iter().any(is_out) {
            return Some(Some((to, 0)));
        }
        let anchor = resolve_local(count.first, &count.zone);
        let ahead = std::iter::successors(Some(at), |&at| {
            next_after_anchored(&count.by_start, at, &count.zone, anchor)
        });
        let dates = left.map_or(MAX_DATES, |n| MAX_DATES.min(n as usize));
        for (n, at) in ahead.take(dates).enumerate().skip(1) {
            let day = day_in(at, &count.zone)?;
            if !self.is_left_out(day) {
                return Some(Some((count.due(day)?, u32::try_from(n).ok()?)));
            }
        }
        Some(None)
    }

    fn left(&self) -> Option<u32> {
        let before = u32::try_from(self.before).unwrap_or(u32::MAX);
        self.count.count.map(|n| n.saturating_sub(before))
    }
}

/// What a series is put back from. The due is among them for its zone and its distance.
const KEPT: [&str; 5] = ["DTSTART", "DUE", "DURATION", "RRULE", "EXDATE"];

fn kept_lines(c: &Component, lines: &[Line]) -> Vec<String> {
    let props = c.props.iter().map(|&i| &lines[i]);
    props
        .filter(|l| KEPT.contains(&l.name.as_str()))
        .map(|l| l.raw.trim_end_matches(['\r', '\n']).to_owned())
        .collect()
}

/// The zone a series is counted in, as `Todo::tz` says of a whole entry.
pub fn zone_of(series: &Series, default_tz: &TimeZone) -> TimeZone {
    let lines: Vec<Line> = series.lines.iter().cloned().map(Line::parse).collect();
    let find = |name| lines.iter().find(|l: &&Line| l.name == name);
    let (start, due) = (find("DTSTART"), find("DUE"));
    if due.or(start).is_none_or(is_day) {
        return default_tz.clone();
    }
    let timed = [start, due].into_iter().flatten().find(|l| !is_day(l));
    timed.and_then(clock).unwrap_or_else(|| default_tz.clone())
}

/// An instant with the time of day the series is due at. Not always the open date's own: the change
/// of the clocks may have moved that one, and the entry still says the hour.
pub(super) fn anchor_of(series: &Series, zone: &TimeZone) -> i64 {
    let hour = || {
        let lines: Vec<Line> = series.lines.iter().cloned().map(Line::parse).collect();
        let find = |name| lines.iter().find(|l: &&Line| l.name == name);
        let has_length = find("DURATION").is_some();
        let due = find("DUE").or_else(|| find("DTSTART").filter(|_| !has_length))?;
        if clock(due).is_some_and(|tz| tz != *zone) || when(due, zone)?.at != series.slot {
            return None;
        }
        let value = due.value.trim().trim_end_matches('Z');
        let local = DateTime::strptime("%Y%m%dT%H%M%S", value).ok()?;
        if local_in(series.slot, zone)? == local {
            return None;
        }
        resolve_local(local.checked_add(1.day()).ok()?, zone)
    };
    hour().unwrap_or(series.slot)
}

/// The due of the entry itself, which stays behind the open date where exceptions tick it.
pub(super) fn written_due(series: &Series, default_tz: &TimeZone) -> Option<i64> {
    let lines: Vec<Line> = series.lines.iter().cloned().map(Line::parse).collect();
    let all = Component {
        end: lines.len(),
        props: (0..lines.len()).collect(),
        triggers: Vec::new(),
        insert: lines.len(),
    };
    Some(date_of(&all, &lines, default_tz)?.at)
}

/// `COUNT` as the entry has it, which ticks by exception leave alone.
pub fn count_of(series: &Series) -> Option<u32> {
    let mut lines = series.lines.iter().cloned().map(Line::parse);
    let rule = lines.find(|l| l.name == "RRULE")?;
    part(&rule.value, "COUNT")?.trim().parse().ok()
}

/// The rule without `COUNT`, and that.
pub fn without_count(rule: &str) -> (String, Option<u32>) {
    let count = part(rule, "COUNT").and_then(|n| n.trim().parse().ok());
    (with_part(rule, "COUNT", None), count)
}

/// The rule without `UNTIL`; `None` where it has none.
pub(super) fn without_until(rule: &str) -> Option<String> {
    part(rule, "UNTIL").map(|_| with_part(rule, "UNTIL", None))
}

/// Whether two rules in engram's subset say the same, however they are written.
pub fn is_same_rule(a: &str, b: &str) -> bool {
    let parts = |rule: &str| {
        let mut parts: Vec<String> = rule
            .to_ascii_uppercase()
            .split(';')
            .map(str::trim)
            .filter(|p| !p.is_empty() && *p != "INTERVAL=1")
            .map(|p| match p.split_once('=') {
                Some((key, list)) => {
                    let mut list: Vec<&str> = list.split(',').collect();
                    list.sort_unstable();
                    format!("{key}={}", list.join(","))
                }
                None => p.to_owned(),
            })
            .collect();
        parts.sort_unstable();
        parts
    };
    parts(a) == parts(b)
}

/// `None` where there is no readable VTODO with a UID.
pub fn read(ics: &str, default_tz: &TimeZone) -> Option<Todo> {
    let lines = content_lines(ics);
    let todos = vtodos(&lines);
    let c = master(&todos, &lines)?;
    let uid = c.find(&lines, "UID").filter(|l| !l.value.is_empty())?;
    let text = |name| {
        c.find(&lines, name)
            .map(|l| unescape(&l.value))
            .unwrap_or_default()
    };
    let due = due_of(c, &lines, default_tz);
    let mut todo = Todo {
        uid: uid.value.clone(),
        side: Side {
            title: text("SUMMARY"),
            description: text("DESCRIPTION"),
            due: due.as_ref().map(|d| d.at),
            all_day: due.as_ref().is_some_and(|d| d.day.is_some()),
            done: is_done(c, &lines),
        },
        tz: due
            .and_then(|d| d.zone)
            .map(|z| zones::name_of(&z).to_owned()),
        series: None,
        repeats: false,
        closed_early: false,
        is_behind: false,
        done_at: c
            .find(&lines, "COMPLETED")
            .and_then(|l| when(l, default_tz))
            .map(|w| w.at),
        drops_rules: lines
            .iter()
            .any(|l| l.name == "PRODID" && l.value.trim().starts_with(DROPS_RULES)),
    };
    let has = |name| c.find(&lines, name).is_some();
    if (has("RRULE") || has("RDATE") || !is_single(c, &todos, &lines))
        && read_series(&mut todo, &todos, &lines, default_tz).is_none()
    {
        todo.repeats = true;
    }
    Some(todo)
}

/// Whether a to-do without a rule is the one VTODO that counts: single occurrences that an app left
/// behind when it took the rule away say nothing any more.
fn is_single(c: &Component, todos: &[Component], lines: &[Line]) -> bool {
    let id = |c: &Component| c.find(lines, "RECURRENCE-ID").is_some();
    let uid = |c: &Component| c.find(lines, "UID").map(|l| l.value.clone());
    let others = todos.iter().filter(|o| o.end != c.end);
    todos.len() == 1 || (!id(c) && others.into_iter().all(|o| id(o) && uid(o) == uid(c)))
}

/// What `read` says of an entry that repeats. `None`, with `todo` as it was, where engram cannot
/// follow it.
fn read_series(
    todo: &mut Todo,
    todos: &[Component],
    lines: &[Line],
    default_tz: &TimeZone,
) -> Option<()> {
    let s = Standing::of(todos, lines, default_tz)?;
    let own = date_of(&todos[s.master], lines, default_tz)?;
    let slot = match s.before {
        0 => own.at,
        _ => s.count.due(s.day)?,
    };
    let alone = s.alone.filter(|_| !s.is_over).map(|i| &todos[i]);
    let text = |name| Some(unescape(&alone?.find(lines, name)?.value));
    let moved = alone.and_then(|c| date_of(c, lines, default_tz));
    let side = &mut todo.side;
    if let Some(title) = text("SUMMARY") {
        side.title = title;
    }
    if let Some(description) = text("DESCRIPTION") {
        side.description = description;
    }
    side.due = Some(moved.as_ref().map_or(slot, |m| m.at));
    side.all_day = moved.map_or(s.count.due_on_days, |m| m.day.is_some());
    let is_closed = side.done;
    side.done = s.is_over || (is_closed && !s.has_more);
    todo.closed_early = is_closed && !side.done;
    todo.is_behind = s.is_behind && !(is_closed && s.is_over);
    let zone = s.count.named.as_ref().filter(|_| !s.count.due_on_days);
    todo.tz = zone.map(|z| zones::name_of(z).to_owned());
    todo.series = Some(Series {
        left: s.left().map(|n| if side.done { 0 } else { n }),
        rule: s.count.by_due,
        slot,
        lines: kept_lines(&todos[s.master], lines),
        ..Series::default()
    });
    Some(())
}

/// A content line, folded and ended.
fn written(head: &str, value: &str, eol: &str) -> String {
    let folded = fold(&format!("{head}:{value}"));
    format!("{}{eol}", folded.replace("\r\n", eol))
}

/// The parameters and value that say `at`: in `zone` where its wall clock there means `at` again,
/// else in UTC, as in the repeated hour of an autumn night.
fn timed(at: i64, zone: Option<(&TimeZone, &str)>) -> (String, String) {
    if let Some((tz, param)) = zone
        && let Some(local) = local_in(at, tz)
        && resolve_local(local, tz) == Some(at)
    {
        return (
            param.to_owned(),
            local.strftime("%Y%m%dT%H%M%S").to_string(),
        );
    }
    (String::new(), utc(at))
}

/// The moment a UID of engram's own names, `engram-<moment id>-<n>`, and its `n`.
pub(super) fn own_uid(uid: &str) -> Option<(&str, u64)> {
    let (id, n) = uid.strip_prefix("engram-")?.rsplit_once('-')?;
    Some((id, n.parse().ok()?))
}

fn alarm(title: &str, (head, value): (&str, &str), eol: &str) -> String {
    [
        ("BEGIN", "VALARM"),
        ("ACTION", "DISPLAY"),
        ("DESCRIPTION", &escape(title)),
        (head, value),
        ("END", "VALARM"),
    ]
    .map(|(head, value)| written(head, value, eol))
    .concat()
}

const AT_DUE: (&str, &str) = ("TRIGGER;RELATED=END", "PT0S");

/// The lines of the file as they will be: an empty string is a removed line.
struct Edit<'a> {
    lines: &'a [Line],
    todo: &'a Component,
    out: Vec<String>,
    added: String,
    /// Goes after every property.
    alarm: String,
    eol: &'static str,
}

impl<'a> Edit<'a> {
    /// On to another VTODO of the file.
    fn turn_to(&mut self, todo: &'a Component) {
        self.settle();
        self.todo = todo;
    }

    fn indices(&self, name: &str) -> Vec<usize> {
        let props = self.todo.props.iter().copied();
        props.filter(|&i| self.lines[i].name == name).collect()
    }

    /// Writes `name` once, in the place it had; `params` as they go between name and value.
    fn set(&mut self, name: &str, params: &str, value: &str) {
        let new = written(&format!("{name}{params}"), value, self.eol);
        match self.indices(name).split_first() {
            Some((&first, rest)) => {
                self.out[first] = new;
                rest.iter().for_each(|&i| self.out[i].clear());
            }
            None => self.added.push_str(&new),
        }
    }

    fn remove(&mut self, name: &str) {
        for i in self.indices(name) {
            self.out[i].clear();
        }
    }

    /// Keeps the property's parameters, except a rich-text copy of what it used to say.
    fn set_text(&mut self, name: &str, text: &str) {
        if text.is_empty() {
            return self.remove(name);
        }
        let params: String = self
            .todo
            .find(self.lines, name)
            .map_or_else(String::new, |l| {
                l.params
                    .iter()
                    .filter(|p| !p.to_ascii_uppercase().starts_with(";ALTREP="))
                    .map(String::as_str)
                    .collect()
            });
        self.set(name, &params, &escape(text));
    }

    fn set_due(&mut self, due: Option<i64>, default_tz: &TimeZone) {
        let (lines, todo) = (self.lines, self.todo);
        self.remove("DURATION");
        let Some(at) = due else {
            self.remove_orphaned_alarms();
            return self.remove("DUE");
        };
        let old = due_of(todo, lines, default_tz);
        let start_line = todo.find(lines, "DTSTART");
        let start = start_line.and_then(|l| when(l, default_tz));
        // The zone of the old due, else of the start, with the parameter as the file spells it.
        let source = todo.find(lines, "DUE").or(start_line);
        let zone = source.and_then(|l| {
            let param = l
                .params
                .iter()
                .find(|p| p.to_ascii_uppercase().starts_with(";TZID="))?;
            Some((when(l, default_tz)?.zone?, param.as_str()))
        });
        let zone = zone.as_ref().map(|(tz, param)| (tz, *param));
        let (params, value) = timed(at, zone);
        self.set("DUE", &params, &value);

        // Start and due must be the same kind of value, and the start not the later one.
        if let (Some(start), Some(line)) = (start, start_line) {
            let distance = old
                .as_ref()
                .map_or(0, |o| o.at.saturating_sub(start.at).max(0));
            // A floating start beside a due in UTC would be two kinds of time.
            let floating = start.day.is_none()
                && line.param("TZID").is_none()
                && !line.value.trim().ends_with('Z');
            let moved = if start.at > at {
                Some(at.saturating_sub(distance))
            } else if floating {
                Some(start.at)
            } else {
                start.day.map(|day| {
                    let tz = zone.map_or(default_tz, |z| z.0);
                    resolve_local(at_default_hour(day), tz).unwrap_or(start.at)
                })
            };
            if let Some(moved) = moved {
                let (params, value) = timed(moved, zone);
                self.set("DTSTART", &params, &value);
            }
        }

        let Some(old) = old else { return };
        // A day given an hour keeps its alarms' time of day: they move by whole days.
        let shift = match old.day {
            Some(day) => day_in(at, default_tz).map_or(0, |d| d.duration_since(day).as_secs()),
            None => at.saturating_sub(old.at),
        };
        self.move_alarms(old.at, at, shift);
    }

    /// The alarms set to a fixed time, by `shift`.
    fn move_alarms(&mut self, old: i64, at: i64, shift: i64) {
        for &i in &self.todo.triggers {
            let trigger = &self.lines[i];
            // Only a fixed time parses; a relative trigger follows by itself.
            let Some(fixed) = trigger.value.trim().strip_suffix('Z') else {
                continue;
            };
            let Ok(fixed) = DateTime::strptime("%Y%m%dT%H%M%S", fixed) else {
                continue;
            };
            let head = format!("TRIGGER{}", trigger.params.concat());
            let fixed = zones::from_utc(fixed);
            // One set to the due time itself stays with it, whatever hour a day is given.
            let moved = if fixed == old {
                at
            } else {
                fixed.saturating_add(shift)
            };
            self.out[i] = written(&head, &utc(moved), self.eol);
        }
    }

    /// engram's own entry went out without an alarm where it had no due, or one that was past: it
    /// gets one with a due ahead. Any other without one is a person's.
    fn ring_at(&mut self, at: i64, title: Option<&str>, default_tz: &TimeZone, now: i64) {
        let (lines, todo) = (self.lines, self.todo);
        let is_own = todo
            .find(lines, "UID")
            .is_some_and(|l| own_uid(l.value.trim()).is_some());
        let created = todo
            .find(lines, "CREATED")
            .and_then(|l| when(l, default_tz));
        let went_without = due_of(todo, lines, default_tz)
            .is_none_or(|due| created.is_some_and(|c| due.at <= c.at));
        if !is_own || !went_without || !todo.triggers.is_empty() || at <= now {
            return;
        }
        let old = || todo.find(lines, "SUMMARY").map(|l| unescape(&l.value));
        let title = title.map(str::to_owned).or_else(old).unwrap_or_default();
        self.alarm = alarm(&title, AT_DUE, self.eol);
    }

    /// Alarms counted from a due that is going, or from nothing at all without a start.
    fn remove_orphaned_alarms(&mut self) {
        let lines = self.lines;
        let has_start = self.todo.find(lines, "DTSTART").is_some();
        for &i in &self.todo.triggers {
            let trigger = &lines[i];
            let relative = trigger.value.trim().starts_with(['P', '+', '-']);
            let from_end = trigger
                .param("RELATED")
                .is_some_and(|r| r.eq_ignore_ascii_case("END"));
            if !relative || (has_start && !from_end) {
                continue;
            }
            let begin = lines[..i].iter().rposition(|l| l.is("BEGIN", "VALARM"));
            let end = lines[i..].iter().position(|l| l.is("END", "VALARM"));
            if let (Some(begin), Some(end)) = (begin, end) {
                self.out[begin..=i + end].iter_mut().for_each(String::clear);
            }
        }
    }

    fn set_done(&mut self, done: bool, now: i64) {
        let cancelled = self
            .todo
            .find(self.lines, "STATUS")
            .is_some_and(|l| l.is("STATUS", "CANCELLED"));
        if done {
            // A cancelled to-do already reads as done, and stays cancelled.
            if !cancelled {
                self.set("STATUS", "", "COMPLETED");
                self.set("COMPLETED", "", &utc(now));
                self.set("PERCENT-COMPLETE", "", "100");
            }
        } else {
            self.set("STATUS", "", "NEEDS-ACTION");
            self.set("PERCENT-COMPLETE", "", "0");
            self.remove("COMPLETED");
        }
    }

    fn stamp(&mut self, now: i64) {
        self.set("DTSTAMP", "", &utc(now));
        self.set("LAST-MODIFIED", "", &utc(now));
        if let Some(n) = self
            .todo
            .find(self.lines, "SEQUENCE")
            .and_then(|l| l.value.trim().parse::<u32>().ok())
        {
            self.set("SEQUENCE", "", &n.saturating_add(1).to_string());
        }
    }

    /// The whole series on to a date from `start` to `due`, by the clock it is counted in, each
    /// written in its own zone. `keeps_days`: a day stays one, else it gets the hour. `rang`: the
    /// due the alarms were set for.
    fn move_series(
        &mut self,
        count: &Count,
        (start, due): (DateTime, DateTime),
        left: Option<u32>,
        keeps_days: bool,
        rang: i64,
    ) -> Option<()> {
        let (lines, todo) = (self.lines, self.todo);
        let start_line = todo.find(lines, "DTSTART");
        // A length does for a due only while it stays the same.
        let has_length = todo.find(lines, "DURATION").is_some();
        let due_line = todo.find(lines, "DUE").or_else(|| {
            let is_new = has_length && due.duration_since(start) != count.distance;
            start_line.filter(|_| is_new)
        });
        let dates = [("DTSTART", start, start_line), ("DUE", due, due_line)];
        let timed = dates.iter().find_map(|(_, _, l)| l.filter(|l| !is_day(l)));
        for (name, local, line) in dates {
            let Some(line) = line else { continue };
            if is_day(line) && keeps_days {
                let day = local.strftime("%Y%m%d").to_string();
                self.set(name, &line.params.concat(), &day);
                continue;
            }
            // A day given an hour is written as the other value is, else in the reader's clock.
            let like = if is_day(line) { timed } else { Some(line) };
            let zone = like.and_then(clock);
            let zone = zone.as_ref().unwrap_or(&count.default_tz);
            let local = match *zone == count.zone {
                true => local,
                false => local_in(resolve_local(local, &count.zone)?, zone)?,
            };
            let mut value = local.strftime("%Y%m%dT%H%M%S").to_string();
            if like.is_some_and(|l| l.value.trim().ends_with('Z')) {
                value.push('Z');
            }
            let params = like.map_or_else(String::new, |l| l.params.concat());
            self.set(name, &params, &value);
        }
        if has_length && due_line.is_some() {
            self.remove("DURATION");
        }
        if let Some(rule) = todo.find(lines, "RRULE") {
            let left = left.map(|n| n.to_string());
            let value = with_part(&rule.value, "COUNT", left.as_deref());
            let value = with_date(value, count.first.date(), start.date());
            if value != rule.value {
                self.set("RRULE", &rule.params.concat(), &value);
            }
        }
        let zone = if count.due_on_days && keeps_days {
            &count.default_tz
        } else {
            &count.zone
        };
        let to = resolve_local(due, zone)?;
        self.move_alarms(rang, to, to.saturating_sub(rang));
        Some(())
    }

    /// What another program dropped, in place of what it left of it. Signed by engram from here on,
    /// or a rule somebody takes away later would look dropped as well.
    fn put_back(&mut self, series: &Series) {
        KEPT.iter().for_each(|name| self.remove(name));
        for line in &series.lines {
            let line = line.replace("\r\n", "\n").replace('\n', self.eol);
            self.added.push_str(&(line + self.eol));
        }
        if let Some(i) = self.lines.iter().position(|l| l.name == "PRODID") {
            self.out[i] = written("PRODID", PRODID, self.eol);
        }
    }

    /// What was added goes into its place.
    fn settle(&mut self) {
        let at = self.todo.insert.min(self.todo.end);
        let new = std::mem::take(&mut self.added) + &std::mem::take(&mut self.alarm);
        self.out[at].insert_str(0, &new);
    }

    fn finish(mut self) -> String {
        self.settle();
        self.out.concat()
    }
}

/// The file with `change` made to one of its VTODOs, every other line as it was.
fn rewrite<'a, T>(
    ics: &str,
    lines: &'a [Line],
    todo: &'a Component,
    change: impl FnOnce(&mut Edit<'a>) -> T,
) -> (String, T) {
    let mut e = Edit {
        out: lines.iter().map(|l| l.raw.clone()).collect(),
        lines,
        todo,
        added: String::new(),
        alarm: String::new(),
        eol: if ics.contains("\r\n") { "\r\n" } else { "\n" },
    };
    let result = change(&mut e);
    (e.finish(), result)
}

/// The entry with `change` made to it, every other line as it was, `COUNT` too. The texts are those
/// of the whole series; a due is the open date's, alone where that has a VTODO of its own. For the
/// later dates see `Series::moved_to`. The start goes along on one day, or if it would come later.
pub fn edit(
    ics: &str,
    change: &Change,
    default_tz: &TimeZone,
    now: i64,
) -> Result<String, Refusal> {
    let lines = content_lines(ics);
    let todos = vtodos(&lines);
    let todo = master(&todos, &lines).ok_or(Refusal::Unreadable)?;
    let standing = match todo.find(&lines, "RRULE") {
        Some(_) => Standing::of(&todos, &lines, default_tz),
        None => None,
    };
    // A series has no date to take away, and one that is over none to move.
    if let (Some(s), Some(due)) = (&standing, change.due)
        && (due.is_none() || s.is_over)
    {
        return Err(Refusal::Unfollowable);
    }
    if let Some(s) = &standing
        && let Some(alone) = s.alone.filter(|_| !s.is_over)
    {
        let alone = &todos[alone];
        return Ok(edit_alone(
            ics,
            &lines,
            (todo, alone),
            change,
            default_tz,
            now,
        ));
    }
    let (new, moved) = rewrite(ics, &lines, todo, |e| {
        if let Some(title) = &change.title {
            e.set_text("SUMMARY", title);
        }
        if let Some(description) = &change.description {
            e.set_text("DESCRIPTION", description);
        }
        let mut moved = Some(());
        if let Some(due) = change.due {
            match (&standing, due) {
                (Some(s), Some(at)) => {
                    let rang = date_of(todo, &lines, default_tz).map_or(at, |d| d.at);
                    moved = s
                        .moved_by_hand(at)
                        .and_then(|dates| e.move_series(&s.count, dates, s.left(), false, rang));
                }
                _ => e.set_due(due, default_tz),
            }
            if let Some(at) = due {
                e.ring_at(at, change.title.as_deref(), default_tz, now);
            }
        }
        if let Some(done) = change.done {
            e.set_done(done, now);
        }
        e.stamp(now);
        moved
    });
    let is_moved = standing.is_some() && change.due.is_some();
    if moved.is_none() || (is_moved && !is_at_its_own(&new, default_tz)) {
        return Err(Refusal::Unfollowable);
    }
    Ok(new)
}

/// Whether the open date is the entry's own, no tick or exception having passed it.
fn is_at_its_own(ics: &str, default_tz: &TimeZone) -> bool {
    let lines = content_lines(ics);
    Standing::of(&vtodos(&lines), &lines, default_tz).is_some_and(|s| s.before == 0 && !s.is_over)
}

/// `edit` where the open date has a VTODO of its own. Texts that one has are changed along, or the
/// date would go on saying the old ones.
fn edit_alone(
    ics: &str,
    lines: &[Line],
    (master, alone): (&Component, &Component),
    change: &Change,
    default_tz: &TimeZone,
    now: i64,
) -> String {
    let texts = [
        ("SUMMARY", &change.title),
        ("DESCRIPTION", &change.description),
    ];
    let texts = texts
        .iter()
        .filter_map(|(name, text)| Some((*name, text.as_ref()?)));
    let (new, ()) = rewrite(ics, lines, master, |e| {
        for (name, text) in texts.clone() {
            e.set_text(name, text);
        }
        if let Some(done) = change.done {
            e.set_done(done, now);
        }
        if texts.clone().next().is_some() || change.done.is_some() {
            e.stamp(now);
        }
        e.turn_to(alone);
        let own = texts.filter(|(name, _)| alone.find(lines, name).is_some());
        let mut is_changed = change.due.is_some();
        for (name, text) in own {
            e.set_text(name, text);
            is_changed = true;
        }
        if let Some(due) = change.due {
            e.set_due(due, default_tz);
        }
        if is_changed {
            e.stamp(now);
        }
    });
    new
}

/// The entry, with the lines of `restore` put back, moved on to the due `to` with `left` dates from
/// there on, and open again; without `to` it is completed. A date left out by `EXDATE` is stepped
/// over and counted, so read the result for where it stands.
pub fn advance(
    ics: &str,
    to: Option<i64>,
    left: Option<u32>,
    restore: Option<&Series>,
    tz: &TimeZone,
    now: i64,
) -> Result<String, Refusal> {
    let lines = content_lines(ics);
    let todos = vtodos(&lines);
    let todo = master(&todos, &lines).ok_or(Refusal::Unreadable)?;
    let old = date_of(todo, &lines, tz);
    let restored = match restore {
        Some(series) => rewrite(ics, &lines, todo, |e| e.put_back(series)).0,
        None => ics.to_owned(),
    };
    let lines = content_lines(&restored);
    let todos = vtodos(&lines);
    if master(&todos, &lines).is_none_or(|c| c.find(&lines, "RRULE").is_none()) {
        return Err(Refusal::Unreadable);
    }
    let s = Standing::of(&todos, &lines, tz).ok_or(Refusal::Unfollowable)?;
    let todo = &todos[s.master];
    // The alarms belong to the due the entry came with.
    let rang = old.or_else(|| date_of(todo, &lines, tz));
    let rang = rang.ok_or(Refusal::Unfollowable)?.at;

    let to = match to {
        Some(to) => s.step_over(to, left).ok_or(Refusal::Unfollowable)?,
        None => None,
    };
    let Some((to, skipped)) = to else {
        return complete(&restored, &lines, todo, &s, rang, now).ok_or(Refusal::Unfollowable);
    };
    let left = left.map(|n| n.saturating_sub(skipped));
    let start = s.count.start_for(to).ok_or(Refusal::Unfollowable)?;
    let (new, moved) = rewrite(&restored, &lines, todo, |e| {
        e.set_done(false, now);
        e.stamp(now);
        let due = start.checked_add(s.count.distance).ok()?;
        e.move_series(&s.count, (start, due), left, true, rang)?;
        // Back to a date that was ticked by itself: that tick is taken back too.
        for other in &todos {
            let id = other.find(&lines, "RECURRENCE-ID");
            let date = id.and_then(|l| s.count.named_by(l, &l.value));
            if date.is_some_and(|(day, _)| day >= start.date()) && is_done(other, &lines) {
                e.turn_to(other);
                e.set_done(false, now);
                e.stamp(now);
            }
        }
        Some(())
    });
    if moved.is_none() || !is_at_its_own(&new, tz) {
        return Err(Refusal::Unfollowable);
    }
    Ok(new)
}

/// A single to-do, start and due, brought to the date `at`, each written as it was.
pub fn bring_to(ics: &str, at: i64, default_tz: &TimeZone, now: i64) -> Result<String, Refusal> {
    let lines = content_lines(ics);
    let todos = vtodos(&lines);
    let todo = master(&todos, &lines).ok_or(Refusal::Unreadable)?;
    let old = date_of(todo, &lines, default_tz).ok_or(Refusal::Unreadable)?;
    let (new, moved) = rewrite(ics, &lines, todo, |e| {
        for name in ["DTSTART", "DUE"] {
            let Some(line) = todo.find(&lines, name) else {
                continue;
            };
            let zone = clock(line);
            let zone = zone.as_ref().unwrap_or(default_tz);
            let by = local_in(at, zone)?.duration_since(local_in(old.at, zone)?);
            let to = local_in(when(line, default_tz)?.at, zone)?;
            let to = to.checked_add(by).ok()?;
            let value = match (is_day(line), line.value.trim().ends_with('Z')) {
                (true, _) => to.strftime("%Y%m%d"),
                (_, true) => to.strftime("%Y%m%dT%H%M%SZ"),
                _ => to.strftime("%Y%m%dT%H%M%S"),
            };
            e.set(name, &line.params.concat(), &value.to_string());
        }
        e.move_alarms(old.at, at, at.saturating_sub(old.at));
        e.stamp(now);
        Some(())
    });
    moved.map(|()| new).ok_or(Refusal::Unfollowable)
}

/// The entry with the rule a person gave its reminder in engram and `left` dates to go, or, for
/// `None`, without one. Its open date stays. Single occurrences would be left without a series, so
/// an entry that holds some keeps its rule.
pub fn set_rule(
    ics: &str,
    rule: Option<&str>,
    left: Option<u32>,
    default_tz: &TimeZone,
    now: i64,
) -> Result<String, Refusal> {
    let lines = content_lines(ics);
    let todos = vtodos(&lines);
    let todo = master(&todos, &lines).ok_or(Refusal::Unreadable)?;
    let Some(rule) = rule else {
        if todos.len() > 1 {
            return Err(Refusal::Unfollowable);
        }
        let (new, ()) = rewrite(ics, &lines, todo, |e| {
            ["RRULE", "EXDATE", "RDATE", "EXRULE"]
                .iter()
                .for_each(|name| e.remove(name));
            e.stamp(now);
        });
        return Ok(new);
    };
    let left = left.map(|n| n.to_string());
    let mut value = with_part(rule, "COUNT", left.as_deref());
    // Where the start has an hour, so has the end.
    let start = todo
        .find(&lines, "DTSTART")
        .or_else(|| todo.find(&lines, "DUE"));
    if let Some(start) = start.filter(|l| !is_day(l))
        && let Some(day) = part(rule, "UNTIL").filter(|u| u.len() == 8)
        && let Ok(day) = Date::strptime("%Y%m%d", day)
        && let zone = clock(start)
        && let Some(end) = resolve_local(day.at(23, 59, 59, 0), zone.as_ref().unwrap_or(default_tz))
    {
        value = with_part(&value, "UNTIL", Some(&utc(end)));
    }
    let (new, ()) = rewrite(ics, &lines, todo, |e| {
        e.set("RRULE", "", &value);
        e.stamp(now);
    });
    let due = |ics: &str| {
        read(ics, default_tz)
            .filter(|t| !t.repeats)
            .map(|t| t.side.due)
    };
    let is_kept = read(&new, default_tz).is_some_and(|t| t.series.is_some());
    match is_kept && (due(&new) == due(ics) || due(ics).is_none()) {
        true => Ok(new),
        false => Err(Refusal::Unfollowable),
    }
}

/// The entry completed for good. Dates missed before the end are passed over: only at its last one
/// does it read as done. `None` where the rule has no end.
fn complete(
    ics: &str,
    lines: &[Line],
    todo: &Component,
    s: &Standing,
    rang: i64,
    now: i64,
) -> Option<String> {
    let mut last = None;
    if s.has_more {
        let days: Vec<Date> = s.count.starts().collect();
        if days.len() >= MAX_DATES {
            return None;
        }
        let day = days.into_iter().rfind(|&day| !s.is_left_out(day))?;
        let start = day.to_datetime(s.count.first.time());
        last = Some((start, start.checked_add(s.count.distance).ok()?));
    }
    let (new, moved) = rewrite(ics, lines, todo, |e| {
        e.set_done(true, now);
        e.stamp(now);
        let left = s.count.count.map(|_| 1);
        last.is_none_or(|dates| e.move_series(&s.count, dates, left, true, rang).is_some())
    });
    moved.then_some(new)
}

/// A whole new entry, with an alarm at its due time unless that is past: a calendar app could ring
/// for every overdue one at once.
pub fn create(uid: &str, side: &Side, link: Option<&str>, tz: &TimeZone, now: i64) -> String {
    let mut out = String::new();
    let mut line = |head: &str, value: &str| out.push_str(&written(head, value, "\r\n"));
    line("BEGIN", "VCALENDAR");
    line("VERSION", "2.0");
    line("PRODID", PRODID);
    line("BEGIN", "VTODO");
    line("UID", uid);
    line("DTSTAMP", &utc(now));
    line("CREATED", &utc(now));
    line("LAST-MODIFIED", &utc(now));
    line("SUMMARY", &escape(&side.title));
    if !side.description.is_empty() {
        line("DESCRIPTION", &escape(&side.description));
    }
    if let Some(link) = link {
        line("URL", link);
    }
    if let Some(at) = side.due {
        if side.all_day {
            let day = day_in(at, tz).unwrap_or(jiff::civil::date(1970, 1, 1));
            line("DUE;VALUE=DATE", &day.strftime("%Y%m%d").to_string());
        } else {
            line("DUE", &utc(at));
        }
    }
    if side.done {
        line("STATUS", "COMPLETED");
        line("COMPLETED", &utc(now));
        line("PERCENT-COMPLETE", "100");
    } else {
        line("STATUS", "NEEDS-ACTION");
    }
    if let Some(at) = side.due.filter(|&at| at > now) {
        let day = utc(at);
        // A day has no hour to count from: ring at the instant engram means by it.
        let trigger = match side.all_day {
            true => ("TRIGGER;VALUE=DATE-TIME", day.as_str()),
            false => AT_DUE,
        };
        out.push_str(&alarm(&side.title, trigger, "\r\n"));
    }
    for part in ["VTODO", "VCALENDAR"] {
        out.push_str(&written("END", part, "\r\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    const BERLIN: &TimeZone = zones::BERLIN;
    // 2026-09-01 07:00:00 UTC, 09:00 in Berlin.
    const AT: i64 = 1_788_246_000;
    const NOW: i64 = AT - 86_400;

    fn cal(body: &[&str]) -> String {
        let mut all = vec!["BEGIN:VCALENDAR", "VERSION:2.0"];
        all.extend_from_slice(body);
        all.push("END:VCALENDAR");
        all.join("\r\n") + "\r\n"
    }

    fn todo(props: &[&str]) -> String {
        let mut body = vec!["BEGIN:VTODO", "UID:u1"];
        body.extend_from_slice(props);
        body.push("END:VTODO");
        cal(&body)
    }

    fn read_berlin(ics: &str) -> Todo {
        read(ics, BERLIN).expect("a readable to-do")
    }

    fn has(ics: &str, line: &str) -> bool {
        ics.split("\r\n").any(|l| l == line)
    }

    fn due_to(at: i64) -> Change {
        Change {
            due: Some(Some(at)),
            ..Change::default()
        }
    }

    fn done(done: bool) -> Change {
        Change {
            done: Some(done),
            ..Change::default()
        }
    }

    #[test]
    fn a_todo_is_read() {
        let t = read_berlin(&todo(&[
            "SUMMARY:Bread\\, butter",
            "DESCRIPTION:first\\nsec",
            " ond",
            "DUE;TZID=Europe/Berlin:20260901T090000",
        ]));
        assert_eq!(t.uid, "u1");
        assert_eq!(t.side.title, "Bread, butter");
        assert_eq!(t.side.description, "first\nsecond");
        assert_eq!(t.side.due, Some(1_788_246_000));
        assert!(!t.side.all_day && !t.side.done && !t.repeats);
        assert_eq!(t.tz.as_deref(), Some("Europe/Berlin"));
    }

    #[test]
    fn a_day_without_an_hour_is_nine_o_clock() {
        let t = read_berlin(&todo(&["DUE;VALUE=DATE:20260901"]));
        assert_eq!(t.side.due, Some(AT));
        assert!(t.side.all_day);
        assert_eq!(t.tz, None);
    }

    #[test]
    fn a_foreign_zone_name_is_understood() {
        let t = read_berlin(&todo(&[
            "DUE;TZID=/example.org/20250101/Europe/Berlin:20260901T090000",
        ]));
        assert_eq!(t.side.due, Some(AT));
        assert_eq!(t.tz.as_deref(), Some("Europe/Berlin"));
        let t = read_berlin(&todo(&["DUE;TZID=Nowhere:20260901T090000"]));
        assert_eq!(t.side.due, Some(AT));
        assert_eq!(t.tz, None);
    }

    #[test]
    fn a_start_and_a_duration_say_when_it_is_due() {
        let ics = todo(&["DTSTART:20260901T060000Z", "DURATION:PT1H"]);
        assert_eq!(read_berlin(&ics).side.due, Some(AT));
        let moved = edit(&ics, &due_to(AT + 3_600), BERLIN, NOW).unwrap();
        assert!(has(&moved, "DUE:20260901T080000Z"), "{moved}");
        assert!(has(&moved, "DTSTART:20260901T060000Z"));
        assert!(!moved.contains("DURATION"));
    }

    #[test]
    fn what_engram_cannot_follow_is_said() {
        let due = "DUE:20260901T070000Z";
        for props in [
            vec!["RRULE:FREQ=DAILY"],
            vec![due, "RDATE:20260901T070000Z"],
            vec![due, "RRULE:FREQ=DAILY", "RDATE:20260901T070000Z"],
            vec![due, "RRULE:FREQ=DAILY", "EXRULE:FREQ=WEEKLY"],
            vec![due, "RRULE:FREQ=DAILY", "RRULE:FREQ=WEEKLY"],
            vec![due, "RRULE:FREQ=HOURLY"],
            vec![due, "RRULE:FREQ=DAILY", "EXDATE:nonsense"],
            vec!["DTSTART:nonsense", due, "RRULE:FREQ=DAILY"],
            vec![due, "RRULE:FREQ=DAILY", "RECURRENCE-ID:20260901T070000Z"],
        ] {
            let t = read_berlin(&todo(&props));
            assert!(t.repeats && t.series.is_none(), "{props:?}");
        }
        // Without a rule, what an app left of single dates makes no series.
        let one = ["RECURRENCE-ID:20260901T070000Z", "SUMMARY:moved"];
        let t = read_berlin(&with_exceptions(&["SUMMARY:master"], &[&one]));
        assert!(!t.repeats && t.series.is_none());
        assert_eq!(t.side.title, "master");
        for two in [
            with_exceptions(&["SUMMARY:master"], &[&["SUMMARY:another"]]),
            with_exceptions(&one, &[&one]),
        ] {
            assert!(read_berlin(&two).repeats);
        }
        // From here on, every date: not one engram can keep to one date.
        let range = with_exceptions(
            &WEEKLY,
            &[&["RECURRENCE-ID;RANGE=THISANDFUTURE:20260908T070000Z"]],
        );
        assert!(read_berlin(&range).repeats);
    }

    /// Tuesdays at 09:00 in Berlin, five of them.
    const WEEKLY: [&str; 4] = [
        "SUMMARY:Bins",
        "DTSTART;TZID=Europe/Berlin:20260901T080000",
        "DUE;TZID=Europe/Berlin:20260901T090000",
        "RRULE:FREQ=WEEKLY;COUNT=5",
    ];
    const WEEK: i64 = 7 * 86_400;

    fn with_exceptions(master: &[&str], exceptions: &[&[&str]]) -> String {
        let mut body = Vec::new();
        for props in std::iter::once(&master).chain(exceptions) {
            body.extend(["BEGIN:VTODO", "UID:u1"]);
            body.extend_from_slice(props);
            body.push("END:VTODO");
        }
        cal(&body)
    }

    fn series_of(t: &Todo) -> &Series {
        t.series.as_ref().expect("a series")
    }

    fn at(tz: &TimeZone, (y, m, d): (i16, i8, i8), (h, min): (i8, i8)) -> i64 {
        resolve_local(date(y, m, d).at(h, min, 0, 0), tz).unwrap()
    }

    #[test]
    fn an_open_series_stands_at_its_own_date() {
        let t = read_berlin(&todo(&WEEKLY));
        assert!(!t.repeats && !t.closed_early && !t.drops_rules && !t.side.done);
        assert_eq!(t.side.due, Some(AT));
        assert_eq!(t.tz.as_deref(), Some("Europe/Berlin"));
        assert_eq!(
            series_of(&t),
            &Series {
                rule: "FREQ=WEEKLY".into(),
                slot: AT,
                left: Some(5),
                lines: WEEKLY[1..].iter().map(|l| l.to_string()).collect(),
                ..Series::default()
            }
        );
        // A start alone is the date.
        let t = read_berlin(&todo(&["DTSTART:20260901T070000Z", "RRULE:FREQ=DAILY"]));
        assert_eq!((t.side.due, series_of(&t).left), (Some(AT), None));
        assert_eq!(t.tz.as_deref(), Some("UTC"), "counted by UTC's clock");
    }

    #[test]
    fn closed_as_a_whole_with_dates_left_is_open() {
        for closed in ["STATUS:COMPLETED", "COMPLETED:20260901T080000Z"] {
            let t = read_berlin(&todo(&[&WEEKLY[..], &[closed]].concat()));
            assert!(t.closed_early && !t.side.done, "{closed}");
            assert_eq!((t.side.due, series_of(&t).left), (Some(AT), Some(5)));
        }
    }

    #[test]
    fn closed_with_none_left_is_done() {
        for rule in [
            "RRULE:FREQ=WEEKLY;COUNT=1",
            "RRULE:FREQ=WEEKLY;UNTIL=20260907T215959Z",
            "RRULE:FREQ=WEEKLY;UNTIL=20260907",
        ] {
            let t = read_berlin(&todo(&[WEEKLY[2], rule, "STATUS:COMPLETED"]));
            assert!(t.side.done && !t.closed_early, "{rule}");
            assert_eq!(series_of(&t).slot, AT);
            assert_ne!(series_of(&t).left, Some(1));
        }
    }

    #[test]
    fn every_date_ticked_by_itself_is_done() {
        let ids = ["20260901", "20260908"].map(|d| format!("RECURRENCE-ID:{d}T060000Z"));
        let exceptions = ids.each_ref().map(|id| [id.as_str(), "STATUS:COMPLETED"]);
        let ics = with_exceptions(
            &[WEEKLY[1], WEEKLY[2], "RRULE:FREQ=WEEKLY;COUNT=2"],
            &[&exceptions[0], &exceptions[1]],
        );
        let t = read_berlin(&ics);
        assert!(t.side.done && !t.closed_early);
        assert_eq!(series_of(&t).slot, AT + WEEK);
        assert_eq!(series_of(&t).left, Some(0));
    }

    #[test]
    fn the_boox_calendar_is_known_by_its_signature() {
        let ics = todo(&["DUE:20260901T070000Z"]);
        assert!(!read_berlin(&ics).drops_rules);
        let ics = ics.replace("VERSION:2.0", "PRODID:-//com.onyx.mail//iCal4j//EN");
        assert!(read_berlin(&ics).drops_rules);
    }

    #[test]
    fn the_open_date_follows_the_latest_one_passed() {
        // The dates before it, which nobody ticked, have passed too.
        let id = "RECURRENCE-ID:20260915T060000Z";
        let t = read_berlin(&with_exceptions(&WEEKLY, &[&[id, "STATUS:COMPLETED"]]));
        assert_eq!(t.side.due, Some(AT + 3 * WEEK));
        assert_eq!(series_of(&t).left, Some(2));
        // The same date as a day, in UTC, and in a zone where it is another time.
        for id in [
            ";VALUE=DATE:20260901",
            ":20260901T060000Z",
            ";TZID=America/New_York:20260901T020000",
        ] {
            let id = format!("RECURRENCE-ID{id}");
            for state in ["STATUS:COMPLETED", "STATUS:CANCELLED"] {
                let t = read_berlin(&with_exceptions(&WEEKLY, &[&[&id, state]]));
                assert_eq!(series_of(&t).slot, AT + WEEK, "{id}");
            }
        }
        // Whole days, with a midnight in UTC or in Berlin for their exceptions.
        for id in ["20260901T000000Z", "20260831T220000Z", "20260901"] {
            let days = ["DUE;VALUE=DATE:20260901", "RRULE:FREQ=DAILY"];
            let id = format!("RECURRENCE-ID:{id}");
            let t = read_berlin(&with_exceptions(&days, &[&[&id, "STATUS:COMPLETED"]]));
            assert_eq!(t.side.due, Some(AT + 86_400), "{id}");
            assert!(t.side.all_day);
        }
    }

    #[test]
    fn an_exception_of_the_open_date_speaks_for_it() {
        let ics = with_exceptions(
            &WEEKLY,
            &[
                &["RECURRENCE-ID:20260901T060000Z", "STATUS:COMPLETED"],
                &[
                    "RECURRENCE-ID:20260908T060000Z",
                    "SUMMARY:Bins and glass",
                    "DUE;TZID=Europe/Berlin:20260909T100000",
                ],
                &["RECURRENCE-ID:20260915T060000Z", "SUMMARY:Later"],
            ],
        );
        let t = read_berlin(&ics);
        assert_eq!(t.side.title, "Bins and glass");
        let moved = AT + WEEK + 86_400 + 3_600;
        assert_eq!((t.side.due, series_of(&t).slot), (Some(moved), AT + WEEK));

        // A due goes to that date alone, a title to all of it.
        let out = edit(&ics, &due_to(moved + 3_600), BERLIN, NOW).unwrap();
        let expected = ics.replace("20260909T100000", "20260909T110000");
        assert_eq!(unstamped(&out), expected);
        let change = Change {
            title: Some("Rubbish".into()),
            ..Change::default()
        };
        let out = edit(&ics, &change, BERLIN, NOW).unwrap();
        assert_eq!(read_berlin(&out).side.title, "Rubbish");
        assert_eq!(out.matches("SUMMARY:Rubbish").count(), 2, "{out}");
        assert!(has(&out, "SUMMARY:Later"));
    }

    /// Without the stamps every write sets, which these fixtures lack.
    fn unstamped(ics: &str) -> String {
        let lines = ics.split_inclusive("\r\n");
        lines
            .filter(|l| !l.starts_with("DTSTAMP") && !l.starts_with("LAST-MODIFIED"))
            .collect()
    }

    #[test]
    fn a_new_due_moves_the_whole_series() {
        let out = edit(&todo(&WEEKLY), &due_to(AT + 86_400), BERLIN, NOW).unwrap();
        let expected = todo(&WEEKLY).replace("20260901", "20260902");
        assert_eq!(unstamped(&out), expected);
        // Behind a date ticked by itself, and later on that very day.
        let ticked = with_exceptions(
            &WEEKLY,
            &[&["RECURRENCE-ID:20260901T060000Z", "STATUS:COMPLETED"]],
        );
        for to in [AT + 86_400, AT + 3_600] {
            let out = edit(&ticked, &due_to(to), BERLIN, NOW).unwrap();
            let t = read_berlin(&out);
            assert_eq!((t.side.due, series_of(&t).left), (Some(to), Some(4)));
        }
        assert_eq!(
            edit(&ticked, &due_to(AT - 86_400), BERLIN, NOW),
            Err(Refusal::Unfollowable),
            "it would read as passed"
        );
        let undated = Change {
            due: Some(None),
            ..Change::default()
        };
        for ics in [&ticked, &todo(&WEEKLY)] {
            let out = edit(ics, &undated, BERLIN, NOW);
            assert_eq!(out, Err(Refusal::Unfollowable));
        }
        // A day given an hour keeps to the reader's clock, not to UTC's.
        let days = todo(&[
            "DTSTART;VALUE=DATE:20260901",
            "DUE;VALUE=DATE:20260901",
            "RRULE:FREQ=DAILY",
        ]);
        let out = edit(&days, &due_to(AT + 3_600), BERLIN, NOW).unwrap();
        assert!(has(&out, "DUE:20260901T100000"), "{out}");
        assert!(has(&out, "DTSTART:20260901T100000"), "{out}");
    }

    #[test]
    fn start_and_due_of_different_kinds_keep_their_kinds() {
        for (start, due, next) in [
            (
                "DTSTART;TZID=Europe/Berlin:20260901T140000",
                "DUE;VALUE=DATE:20260901",
                [
                    "DTSTART;TZID=Europe/Berlin:20260908T140000",
                    "DUE;VALUE=DATE:20260908",
                ],
            ),
            (
                "DTSTART;VALUE=DATE:20260901",
                "DUE;TZID=Europe/Berlin:20260901T090000",
                [
                    "DTSTART;VALUE=DATE:20260908",
                    "DUE;TZID=Europe/Berlin:20260908T090000",
                ],
            ),
            // A start after the due.
            (
                "DTSTART;TZID=Europe/Berlin:20260901T100000",
                "DUE;TZID=Europe/Berlin:20260901T090000",
                [
                    "DTSTART;TZID=Europe/Berlin:20260908T100000",
                    "DUE;TZID=Europe/Berlin:20260908T090000",
                ],
            ),
        ] {
            let ics = todo(&[start, due, "RRULE:FREQ=WEEKLY;BYDAY=TU"]);
            let t = read_berlin(&ics);
            assert_eq!((t.side.due, series_of(&t).slot), (Some(AT), AT), "{due}");
            let out = advance(&ics, Some(AT + WEEK), None, None, BERLIN, NOW).unwrap();
            assert!(next.iter().all(|l| has(&out, l)), "{out}");
            assert_eq!(series_of(&read_berlin(&out)).slot, AT + WEEK);
        }
    }

    #[test]
    fn a_due_days_after_its_start_has_a_rule_of_its_own() {
        // Begun on Tuesdays, due on Thursdays.
        let of = |rule: &str| {
            read_berlin(&todo(&[
                "DTSTART;VALUE=DATE:20260901",
                "DUE;VALUE=DATE:20260903",
                &format!("RRULE:{rule}"),
            ]))
        };
        for (theirs, ours) in [
            ("FREQ=WEEKLY;BYDAY=TU", "FREQ=WEEKLY"),
            ("FREQ=MONTHLY;BYMONTHDAY=1", "FREQ=MONTHLY"),
            (
                "FREQ=WEEKLY;BYDAY=TU;UNTIL=20260908",
                "FREQ=WEEKLY;UNTIL=20260910",
            ),
        ] {
            assert_eq!(series_of(&of(theirs)).rule, ours);
        }
        for theirs in ["FREQ=WEEKLY;BYDAY=TU,WE", "FREQ=MONTHLY;BYDAY=1TU"] {
            assert!(of(theirs).repeats, "{theirs}");
        }
        let across = todo(&[
            "DTSTART;VALUE=DATE:20260831",
            "DUE;VALUE=DATE:20260901",
            "RRULE:FREQ=MONTHLY",
        ]);
        assert!(
            read_berlin(&across).repeats,
            "the 31st is not in every month"
        );
    }

    #[test]
    fn an_end_is_read_in_its_own_clock() {
        let ends = |date: &str, until: &str| {
            let rule = format!("RRULE:FREQ=DAILY;UNTIL={until}");
            let ics = todo(&[date, &rule, "STATUS:COMPLETED"]);
            read_berlin(&ics).side.done
        };
        let timed = "DUE;TZID=Europe/Berlin:20260901T090000";
        for (until, is_last) in [
            ("20260901", true),
            ("20260902", false),
            ("20260902T065959Z", true),
            ("20260902T070000Z", false),
            ("20260902T085959", true),
            ("20260902T090000", false),
        ] {
            assert_eq!(ends(timed, until), is_last, "{until}");
        }
        let day = "DUE;VALUE=DATE:20260901";
        for (until, is_last) in [
            ("20260901", true),
            ("20260901T000000Z", true),
            ("20260902T000000Z", false),
            ("20260831T220000Z", true),
            ("20260901T220000Z", false),
        ] {
            assert_eq!(ends(day, until), is_last, "{until}");
        }
    }

    #[test]
    fn each_apps_way_of_ticking_reads_as_the_next_date() {
        let before = todo(&WEEKLY);
        let series = read_berlin(&before).series.unwrap();
        let next = |ics: &str| {
            let t = read_berlin(ics);
            assert!(!t.side.done && !t.closed_early && !t.repeats, "{ics}");
            assert_eq!(t.side.due, Some(AT + WEEK), "{ics}");
            let s = series_of(&t);
            assert_eq!((s.slot, s.left), (AT + WEEK, Some(4)), "{ics}");
            assert_eq!(s.rule, "FREQ=WEEKLY");
        };
        // Nextcloud Tasks and Tasks.org move the entry on.
        next(
            &before
                .replace("20260901", "20260908")
                .replace("COUNT=5", "COUNT=4"),
        );
        // Thunderbird leaves it and adds the ticked date.
        next(&with_exceptions(
            &WEEKLY,
            &[&[
                "RECURRENCE-ID;TZID=Europe/Berlin:20260901T080000",
                "SUMMARY:Bins",
                "STATUS:COMPLETED",
                "PERCENT-COMPLETE:100",
                "COMPLETED:20260901T073000Z",
            ]],
        ));
        // The BOOX calendar writes it anew, without what made it a series.
        let tablet = todo(&[
            "SUMMARY:Bins",
            "DUE:20260901T070000Z",
            "COMPLETED:20260901T073000Z",
        ])
        .replace("VERSION:2.0", "PRODID:-//com.onyx.mail//iCal4j//EN");
        let t = read_berlin(&tablet);
        assert!(t.side.done && t.drops_rules && t.series.is_none() && !t.repeats);
        let to = Some(AT + WEEK);
        let back = advance(&tablet, to, Some(4), Some(&series), BERLIN, NOW).unwrap();
        next(&back);
        assert!(!read_berlin(&back).drops_rules, "engram wrote it last");
        // Nextcloud's status menu closes the whole of it.
        let closed = edit(&before, &done(true), BERLIN, NOW).unwrap();
        assert!(read_berlin(&closed).closed_early);
        next(&advance(&closed, to, Some(4), None, BERLIN, NOW).unwrap());
    }

    #[test]
    fn an_advance_keeps_the_wall_clock() {
        // Germany's clocks change on 25 October 2026 and on 28 March 2027.
        for (from, to) in [
            ((2026, 10, 20), (2026, 10, 27)),
            ((2027, 3, 23), (2027, 3, 30)),
        ] {
            let day = |(y, m, d): (i16, i8, i8)| format!("{y}{m:02}{d:02}");
            for (zone, head, tail) in [
                (BERLIN, "DUE;TZID=Europe/Berlin:", "T090000"),
                (&TimeZone::UTC, "DUE:", "T090000Z"),
                (BERLIN, "DUE:", "T090000"),
                (BERLIN, "DUE;VALUE=DATE:", ""),
            ] {
                let due = |d| format!("{head}{}{tail}", day(d));
                let ics = todo(&[&due(from), "RRULE:FREQ=WEEKLY"]);
                let t = read_berlin(&ics);
                let slot = series_of(&t).slot;
                assert_eq!(slot, at(zone, from, (9, 0)));
                // As engram reckons it, by the zone the entry is counted in.
                let tz =
                    crate::core::moments::zone(Some(t.tz.as_deref().unwrap_or("Europe/Berlin")));
                let next =
                    crate::core::moments::next_after(&series_of(&t).rule, slot, &tz).unwrap();
                assert_eq!(next, at(zone, to, (9, 0)), "{head}{tail}");
                let out = advance(&ics, Some(next), None, None, BERLIN, NOW).unwrap();
                assert!(has(&out, &due(to)), "{out}");
                assert_eq!(series_of(&read_berlin(&out)).slot, next);
            }
        }
        // 02:30 is not there on 28 March, and is again the day after.
        let ics = todo(&["DUE;TZID=Europe/Berlin:20270327T023000", "RRULE:FREQ=DAILY"]);
        let gap = at(BERLIN, (2027, 3, 28), (3, 0));
        let out = advance(&ics, Some(gap), None, None, BERLIN, NOW).unwrap();
        assert!(has(&out, "DUE;TZID=Europe/Berlin:20270328T023000"), "{out}");
        assert_eq!(series_of(&read_berlin(&out)).slot, gap);
    }

    #[test]
    fn count_goes_down_by_the_dates_passed() {
        let left = |ics: &str| series_of(&read_berlin(ics)).left;
        let ticked_third = with_exceptions(
            &WEEKLY,
            &[&["RECURRENCE-ID:20260915T060000Z", "STATUS:COMPLETED"]],
        );
        assert_eq!(left(&ticked_third), Some(2));
        let to = Some(AT + 4 * WEEK);
        let out = advance(&ticked_third, to, Some(1), None, BERLIN, NOW).unwrap();
        assert!(has(&out, "RRULE:FREQ=WEEKLY;COUNT=1"), "{out}");
        assert!(has(&out, "RECURRENCE-ID:20260915T060000Z"));
        assert_eq!(left(&out), Some(1));
    }

    #[test]
    fn without_a_next_date_the_entry_is_completed() {
        for (rule, last) in [
            ("RRULE:FREQ=WEEKLY;COUNT=1", "20260901T090000"),
            // Late: the dates in between are passed over.
            ("RRULE:FREQ=WEEKLY;COUNT=3", "20260915T090000"),
            ("RRULE:FREQ=WEEKLY;UNTIL=20260910", "20260908T090000"),
        ] {
            let ics = todo(&[WEEKLY[1], WEEKLY[2], rule]);
            let out = advance(&ics, None, None, None, BERLIN, NOW).unwrap();
            assert!(
                has(&out, &format!("DUE;TZID=Europe/Berlin:{last}")),
                "{out}"
            );
            let t = read_berlin(&out);
            assert!(t.side.done && !t.closed_early, "{out}");
        }
    }

    #[test]
    fn a_series_goes_back_to_a_date_ticked_by_itself() {
        let ticked = with_exceptions(
            &WEEKLY,
            &[&["RECURRENCE-ID:20260901T060000Z", "STATUS:COMPLETED"]],
        );
        let out = advance(&ticked, Some(AT), Some(5), None, BERLIN, NOW).unwrap();
        let t = read_berlin(&out);
        assert_eq!((t.side.due, series_of(&t).left), (Some(AT), Some(5)));
    }

    #[test]
    fn a_date_left_out_is_only_stepped_over() {
        const DAY: i64 = 86_400;
        let daily = |rule, left_out| todo(&["DUE:20260901T070000Z", rule, left_out]);
        let far = daily("RRULE:FREQ=DAILY", "EXDATE:20261225T070000Z");
        assert_eq!(
            read_berlin(&far).side.due,
            Some(AT),
            "not a day after Christmas"
        );
        let christmas = at(&TimeZone::UTC, (2026, 12, 25), (7, 0));
        let out = advance(&far, Some(christmas), None, None, BERLIN, NOW).unwrap();
        assert_eq!(read_berlin(&out).side.due, Some(christmas + DAY), "{out}");
        assert!(has(&out, "EXDATE:20261225T070000Z"));

        // The one after a tick, and two in a row: passed over, but counted.
        let left_out = "EXDATE:20260902T070000Z,20260903T070000Z";
        let ics = daily("RRULE:FREQ=DAILY;COUNT=5", left_out);
        let read_left = |ics: &str| {
            let t = read_berlin(ics);
            (t.side.due, series_of(&t).left, t.side.done)
        };
        assert_eq!(read_left(&ics), (Some(AT), Some(5), false));
        let next = (Some(AT + 3 * DAY), Some(2), false);
        let ticked = ics.replace(
            "END:VCALENDAR",
            "BEGIN:VTODO\r\nUID:u1\r\nRECURRENCE-ID:20260901T070000Z\r\n\
             STATUS:COMPLETED\r\nEND:VTODO\r\nEND:VCALENDAR",
        );
        assert_eq!(read_left(&ticked), next);
        let out = advance(&ics, Some(AT + DAY), Some(4), None, BERLIN, NOW).unwrap();
        assert_eq!(read_left(&out), next, "{out}");

        // With nothing but dates left out ahead, the open one is the last.
        let ics = daily("RRULE:FREQ=DAILY;COUNT=3", left_out);
        let closed = edit(&ics, &done(true), BERLIN, NOW).unwrap();
        assert_eq!(read_left(&closed), (Some(AT), Some(0), true));
        for to in [Some(AT + DAY), None] {
            let out = advance(&ics, to, Some(2), None, BERLIN, NOW).unwrap();
            assert_eq!(read_left(&out), (Some(AT), Some(0), true), "{out}");
        }
        // Late, the last date itself being left out.
        let ics = daily("RRULE:FREQ=DAILY;COUNT=3", "EXDATE:20260903T070000Z");
        let out = advance(&ics, None, None, None, BERLIN, NOW).unwrap();
        assert_eq!(read_left(&out), (Some(AT + DAY), Some(0), true), "{out}");
    }

    #[test]
    fn a_due_moves_away_from_its_start() {
        for (start, due, rule, to, next) in [
            // Begun on Mondays; the start only goes along where the due would be before it.
            ("0907", "0908", "FREQ=WEEKLY;BYDAY=MO", "0909", "0916"),
            ("0901", "0905", "FREQ=MONTHLY;BYMONTHDAY=1", "0906", "1006"),
            ("0928", "0930", "FREQ=YEARLY;BYMONTH=9", "1001", ""),
        ] {
            let day = |name: &str, d: &str| format!("{name};VALUE=DATE:2026{d}");
            let rule = format!("RRULE:{rule}");
            let ics = todo(&[&day("DTSTART", start), &day("DUE", due), &rule]);
            let at_nine = |d: &str| {
                let (m, d) = d.split_at(2);
                at(
                    BERLIN,
                    (2026, m.parse().unwrap(), d.parse().unwrap()),
                    (9, 0),
                )
            };
            let out = edit(&ics, &due_to(at_nine(to)), BERLIN, NOW).unwrap();
            assert!(has(&out, &format!("DTSTART:2026{start}T090000")), "{out}");
            assert!(has(&out, &format!("DUE:2026{to}T090000")), "{out}");
            assert!(has(&out, &rule), "{out}");
            let t = read_berlin(&out);
            assert_eq!(series_of(&t).slot, at_nine(to));
            let after =
                crate::core::moments::next_after(&series_of(&t).rule, series_of(&t).slot, BERLIN);
            let next = match next {
                "" => at(BERLIN, (2027, 10, 1), (9, 0)),
                next => at_nine(next),
            };
            assert_eq!(after, Some(next), "{out}");
            let out = advance(&out, after, None, None, BERLIN, NOW).unwrap();
            assert_eq!(read_berlin(&out).side.due, after, "{out}");
        }
        let ics = todo(&[
            "DTSTART:20260907T070000Z",
            "DUE:20260908T070000Z",
            "RRULE:FREQ=WEEKLY",
        ]);
        let out = edit(&ics, &due_to(AT), BERLIN, NOW).unwrap();
        assert!(has(&out, "DTSTART:20260831T070000Z"), "{out}");
        // "Every Monday" due on the Sunday before: engram cannot say what it means.
        let ics = ics.replace("WEEKLY", "WEEKLY;BYDAY=MO");
        let out = edit(&ics, &due_to(AT + 5 * 86_400), BERLIN, NOW);
        assert_eq!(out, Err(Refusal::Unfollowable));
        // A length becomes a due once it changes.
        let ics = todo(&[
            "DTSTART:20260907T070000Z",
            "DURATION:P1D",
            "RRULE:FREQ=WEEKLY",
        ]);
        let out = edit(&ics, &due_to(AT + 8 * 86_400), BERLIN, NOW).unwrap();
        assert!(has(&out, "DTSTART:20260907T070000Z"), "{out}");
        assert!(has(&out, "DUE:20260909T070000Z"), "{out}");
        assert!(!out.contains("DURATION"), "{out}");
    }

    #[test]
    fn a_yearly_rule_that_names_its_date_goes_with_it() {
        for (rule, moved) in [
            ("FREQ=YEARLY;BYMONTH=9", "FREQ=YEARLY;BYMONTH=10"),
            (
                "FREQ=YEARLY;BYMONTHDAY=30;BYMONTH=9",
                "FREQ=YEARLY;BYMONTHDAY=1;BYMONTH=10",
            ),
        ] {
            let ics = todo(&[
                "DUE;TZID=Europe/Berlin:20260930T090000",
                &format!("RRULE:{rule}"),
            ]);
            let to = at(BERLIN, (2026, 10, 1), (9, 0));
            let out = edit(&ics, &due_to(to), BERLIN, NOW).unwrap();
            assert!(has(&out, &format!("RRULE:{moved}")), "{out}");
            let t = read_berlin(&out);
            assert_eq!((series_of(&t).slot, t.side.due), (to, Some(to)));
            assert_eq!(series_of(&t).rule, "FREQ=YEARLY");
        }
    }

    #[test]
    fn a_moved_date_keeps_its_place_where_the_rule_names_days() {
        let next = |s: &Series| {
            crate::core::moments::next_after(&s.rule, s.slot, BERLIN).expect("a next date")
        };
        let nine = |m, d| at(BERLIN, (2026, m, d), (9, 0));
        for (due, rule, to, slot, after, left) in [
            // Tuesday to the Monday before, to that evening, and to the day after.
            (
                "20260908",
                "FREQ=WEEKLY;BYDAY=TU",
                nine(9, 7),
                (9, 8),
                (9, 15),
                4,
            ),
            (
                "20260908",
                "FREQ=WEEKLY;BYDAY=TU",
                nine(9, 8) + 36_000,
                (9, 8),
                (9, 15),
                4,
            ),
            (
                "20260908",
                "FREQ=WEEKLY;BYDAY=TU",
                nine(9, 9),
                (9, 8),
                (9, 15),
                4,
            ),
            (
                "20261001",
                "FREQ=MONTHLY;BYMONTHDAY=1",
                nine(9, 30),
                (10, 1),
                (11, 1),
                4,
            ),
            // Onto the next date, and past it: that one is skipped, no more.
            (
                "20260908",
                "FREQ=WEEKLY;BYDAY=TU",
                nine(9, 15),
                (9, 15),
                (9, 22),
                3,
            ),
            (
                "20260908",
                "FREQ=WEEKLY;BYDAY=TU",
                nine(9, 17),
                (9, 15),
                (9, 22),
                3,
            ),
            // Nothing named: the series goes along.
            ("20260908", "FREQ=WEEKLY", nine(9, 7), (9, 7), (9, 14), 4),
            ("20260908", "FREQ=WEEKLY", nine(9, 17), (9, 17), (9, 24), 4),
        ] {
            let due = format!("DUE;TZID=Europe/Berlin:{due}T090000");
            let ics = todo(&[&due, &format!("RRULE:{rule};COUNT=5")]);
            let s = read_berlin(&ics).series.unwrap().moved_to(to, BERLIN);
            assert_eq!(s.slot, nine(slot.0, slot.1), "{rule} {to}");
            assert_eq!(next(&s), nine(after.0, after.1), "{rule} {to}");
            assert_eq!(s.left, Some(left + 1), "{rule} {to}");

            let moved = edit(&ics, &due_to(to), BERLIN, NOW).unwrap();
            assert_eq!(read_berlin(&moved).side.due, Some(to));
            let ticked = advance(&moved, Some(next(&s)), Some(left), None, BERLIN, NOW).unwrap();
            let t = read_berlin(&ticked);
            assert_eq!(t.side.due, Some(next(&s)), "{ticked}");
            assert_eq!(series_of(&t).left, Some(left));
            assert!(
                has(&ticked, &format!("RRULE:{rule};COUNT={left}")),
                "{ticked}"
            );
        }
        // Onto the day of the next date, at an earlier hour: that day does not come up again.
        for (rule, slot, to, want, after) in [
            ("FREQ=WEEKLY;BYDAY=TU", (9, 8), (9, 15), (9, 15), (9, 22)),
            ("FREQ=WEEKLY;BYDAY=TU", (9, 8), (9, 14), (9, 8), (9, 15)),
            (
                "FREQ=DAILY;BYDAY=MO,TU,WE,TH,FR",
                (9, 8),
                (9, 9),
                (9, 9),
                (9, 10),
            ),
        ] {
            let s = Series {
                rule: rule.into(),
                slot: nine(slot.0, slot.1),
                left: Some(5),
                ..Series::default()
            };
            let moved = s.moved_to(nine(to.0, to.1) - 3_600, BERLIN);
            assert_eq!(moved.slot, nine(want.0, want.1), "{rule} {to:?}");
            assert_eq!(next(&moved), nine(after.0, after.1), "{rule} {to:?}");
            let passed = u32::from(want != slot);
            assert_eq!(moved.left, Some(5 - passed), "{rule} {to:?}");
        }
        // A due nobody lives to see is not counted up to.
        let far = at(BERLIN, (9999, 6, 1), (9, 0));
        let s = Series {
            rule: "FREQ=DAILY;BYDAY=MO".into(),
            slot: nine(9, 7),
            left: None,
            ..Series::default()
        };
        assert_eq!(s.moved_to(far, BERLIN).slot, far);

        // The last one, though the moved date counts as one by itself in the entry.
        let ics = todo(&["DUE:20260907T070000Z", "RRULE:FREQ=WEEKLY;BYDAY=TU;COUNT=2"]);
        let to = at(&TimeZone::UTC, (2026, 9, 15), (7, 0));
        let out = advance(&ics, Some(to), Some(1), None, BERLIN, NOW).unwrap();
        let t = read_berlin(&out);
        assert!(!t.side.done);
        assert_eq!((t.side.due, series_of(&t).left), (Some(to), Some(1)));
    }

    #[test]
    fn a_rule_without_an_end_has_no_last_date() {
        let out = advance(
            &todo(&["DUE:20260901T070000Z", "RRULE:FREQ=DAILY"]),
            None,
            None,
            None,
            BERLIN,
            NOW,
        );
        assert_eq!(out, Err(Refusal::Unfollowable));
    }

    #[test]
    fn what_the_boox_calendar_wrote_in_utc_gets_its_own_clock_back() {
        let ics = todo(&[
            "DUE;TZID=Europe/Berlin:20261020T090000",
            "RRULE:FREQ=WEEKLY",
        ]);
        let series = read_berlin(&ics).series.unwrap();
        let tablet = todo(&["DUE:20261020T070000Z", "COMPLETED:20261020T071000Z"]);
        let to = at(BERLIN, (2026, 10, 27), (9, 0));
        let out = advance(&tablet, Some(to), None, Some(&series), BERLIN, NOW).unwrap();
        assert!(has(&out, "DUE;TZID=Europe/Berlin:20261027T090000"), "{out}");
        assert_eq!(read_berlin(&out).tz.as_deref(), Some("Europe/Berlin"));
    }

    #[test]
    fn lost_lines_are_put_back() {
        let ics = todo(&[
            "DTSTART;TZID=Europe/Berlin:20260831T080000",
            "DUE;TZID=Europe/Berlin:20260901T090000",
            "RRULE:FREQ=WEEKLY;INTERVAL=2",
            "EXDATE;TZID=Europe/Berlin:20260803T080000,20260810T080000,20260817T080",
            " 000",
        ]);
        let series = read_berlin(&ics).series.unwrap();
        // Rewritten there, and its due moved by an hour.
        let left = todo(&["SUMMARY:s", "DUE:20260901T080000Z", "STATUS:NEEDS-ACTION"]);
        let to = Some(AT + 3_600);
        let out = advance(&left, to, series.left, Some(&series), BERLIN, NOW).unwrap();
        for line in [
            "DTSTART;TZID=Europe/Berlin:20260831T090000",
            "DUE;TZID=Europe/Berlin:20260901T100000",
            "RRULE:FREQ=WEEKLY;INTERVAL=2",
            " 000",
        ] {
            assert!(has(&out, line), "{line} in {out}");
        }
        assert_eq!(out.matches("DUE").count(), 1);
        let none = advance(&left, to, None, None, BERLIN, NOW);
        assert_eq!(none, Err(Refusal::Unreadable));
    }

    #[test]
    fn the_rest_stays_byte_for_byte() {
        let before = cal(&[
            "PRODID:-//Example//Tasks//EN",
            "BEGIN:VTODO",
            "UID:u1",
            "DTSTAMP:20260101T000000Z",
            "LAST-MODIFIED:20260101T000000Z",
            "SEQUENCE:4",
            "SUMMARY;LANGUAGE=en:Bins",
            "X-APPLE-SORT-ORDER:123",
            "CATEGORIES:home,gar",
            " den",
            "DTSTART;TZID=\"Europe/Berlin\":20260901T080000",
            "DUE;X-A=b;TZID=Europe/Berlin:20260901T090000",
            "RRULE:FREQ=WEEKLY;WKST=MO;COUNT=5;BYDAY=TU",
            "STATUS:COMPLETED",
            "PERCENT-COMPLETE:100",
            "EXDATE:20260701T060000Z",
            "BEGIN:VALARM",
            "TRIGGER;VALUE=DATE-TIME:20260901T063000Z",
            "END:VALARM",
            "BEGIN:VALARM",
            "TRIGGER:-PT5M",
            "END:VALARM",
            "END:VTODO",
            "BEGIN:VTODO",
            "UID:u1",
            "RECURRENCE-ID:20260825T060000Z",
            "STATUS:COMPLETED",
            "END:VTODO",
        ]);
        for before in [before.replace("\r\n", "\n"), before] {
            let stamp = utc(NOW);
            let expected = before
                .replace("20260101T000000Z", &stamp)
                .replace("SEQUENCE:4", "SEQUENCE:5")
                .replace(":20260901T080000", ":20260908T080000")
                .replace(":20260901T090000", ":20260908T090000")
                .replace("20260901T063000Z", "20260908T063000Z")
                .replace("COUNT=5", "COUNT=4")
                .replacen("STATUS:COMPLETED", "STATUS:NEEDS-ACTION", 1)
                .replace("PERCENT-COMPLETE:100", "PERCENT-COMPLETE:0");
            let out = advance(&before, Some(AT + WEEK), Some(4), None, BERLIN, NOW);
            assert_eq!(out.unwrap(), expected);
        }
    }

    #[test]
    fn cancelled_reads_as_done() {
        let ics = todo(&["STATUS:CANCELLED"]);
        assert!(read_berlin(&ics).side.done);
        assert!(has(
            &edit(&ics, &done(true), BERLIN, NOW).unwrap(),
            "STATUS:CANCELLED"
        ));
        let open = edit(&ics, &done(false), BERLIN, NOW).unwrap();
        assert!(has(&open, "STATUS:NEEDS-ACTION") && !open.contains("CANCELLED"));
    }

    #[test]
    fn an_alarm_is_not_the_todo() {
        let ics = todo(&[
            "SUMMARY:s",
            "BEGIN:VALARM",
            "ACTION:DISPLAY",
            "DESCRIPTION:ring",
            "TRIGGER:-PT5M",
            "END:VALARM",
        ]);
        assert_eq!(read_berlin(&ics).side.description, "");
        let change = Change {
            description: Some("mine".into()),
            ..Change::default()
        };
        let out = edit(&ics, &change, BERLIN, NOW).unwrap();
        assert!(has(&out, "DESCRIPTION:ring"));
        assert!(
            out.find("DESCRIPTION:mine").unwrap() < out.find("BEGIN:VALARM").unwrap(),
            "a property goes before the nested components"
        );
    }

    #[test]
    fn garbage_is_none() {
        for ics in [
            String::new(),
            cal(&["BEGIN:VEVENT", "UID:u1", "END:VEVENT"]),
            cal(&["BEGIN:VTODO", "SUMMARY:s", "END:VTODO"]),
            "BEGIN:VTODO\r\nUID:u1\r\n".to_owned(),
        ] {
            assert_eq!(read(&ics, BERLIN), None, "{ics:?}");
        }
        let none = edit("", &done(true), BERLIN, NOW);
        assert_eq!(none, Err(Refusal::Unreadable));
    }

    #[test]
    fn an_edit_leaves_the_rest_alone() {
        let before = cal(&[
            "BEGIN:VTIMEZONE",
            "TZID:Europe/Berlin",
            "BEGIN:STANDARD",
            "DTSTART:19701025T030000",
            "TZOFFSETFROM:+0200",
            "TZOFFSETTO:+0100",
            "END:STANDARD",
            "END:VTIMEZONE",
            "BEGIN:VTODO",
            "UID:u1",
            "DTSTAMP:20260101T000000Z",
            "LAST-MODIFIED:20260101T000000Z",
            "SEQUENCE:4",
            "SUMMARY:Old",
            "X-APPLE-SORT-ORDER:123",
            "RELATED-TO;RELTYPE=PARENT:u0",
            "CATEGORIES:home,gar",
            " den",
            "PRIORITY:5",
            "DUE;TZID=Europe/Berlin:20260901T090000",
            "BEGIN:VALARM",
            "ACTION:DISPLAY",
            "TRIGGER:-PT5M",
            "END:VALARM",
            "END:VTODO",
        ]);
        for before in [before.replace("\r\n", "\n"), before] {
            let change = Change {
                title: Some("New".into()),
                ..Change::default()
            };
            let stamp = utc(NOW);
            let expected = before
                .replace("SUMMARY:Old", "SUMMARY:New")
                .replace("DTSTAMP:20260101T000000Z", &format!("DTSTAMP:{stamp}"))
                .replace(
                    "LAST-MODIFIED:20260101T000000Z",
                    &format!("LAST-MODIFIED:{stamp}"),
                )
                .replace("SEQUENCE:4", "SEQUENCE:5");
            assert_eq!(edit(&before, &change, BERLIN, NOW).unwrap(), expected);
        }
    }

    #[test]
    fn a_rich_text_copy_of_the_old_description_is_dropped() {
        let ics = todo(&["DESCRIPTION;ALTREP=\"data:text/html,old%3A\";LANGUAGE=en:old"]);
        let change = Change {
            description: Some("new".into()),
            ..Change::default()
        };
        let out = edit(&ics, &change, BERLIN, NOW).unwrap();
        assert!(has(&out, "DESCRIPTION;LANGUAGE=en:new"), "{out}");
    }

    #[test]
    fn done_and_back() {
        let closed = edit(&todo(&["SUMMARY:s"]), &done(true), BERLIN, NOW).unwrap();
        assert!(has(&closed, "STATUS:COMPLETED"));
        assert!(has(&closed, &format!("COMPLETED:{}", utc(NOW))));
        assert!(has(&closed, "PERCENT-COMPLETE:100"));
        assert!(read_berlin(&closed).side.done);
        let open = edit(&closed, &done(false), BERLIN, NOW).unwrap();
        assert!(has(&open, "STATUS:NEEDS-ACTION"));
        assert!(has(&open, "PERCENT-COMPLETE:0"));
        assert!(!open.contains("COMPLETED:"));
        assert!(!read_berlin(&open).side.done);
    }

    #[test]
    fn a_moved_due_keeps_its_zone() {
        let berlin = todo(&["DUE;TZID=Europe/Berlin:20260901T090000"]);
        let out = edit(&berlin, &due_to(AT + 3_600), BERLIN, NOW).unwrap();
        assert!(has(&out, "DUE;TZID=Europe/Berlin:20260901T100000"), "{out}");
        let nowhere = todo(&["DUE;TZID=Nowhere:20260901T090000"]);
        let out = edit(&nowhere, &due_to(AT), BERLIN, NOW).unwrap();
        assert!(has(&out, "DUE:20260901T070000Z"), "{out}");
        let day = todo(&["DUE;VALUE=DATE:20260901"]);
        let out = edit(&day, &due_to(AT), BERLIN, NOW).unwrap();
        assert!(has(&out, "DUE:20260901T070000Z"), "{out}");
        assert!(!read_berlin(&out).side.all_day);
    }

    #[test]
    fn the_repeated_hour_is_written_in_utc() {
        // 01:30 UTC on 2026-10-25 is the second 02:30 in Berlin.
        let at = 1_792_891_800;
        let ics = todo(&["DUE;TZID=Europe/Berlin:20260901T090000"]);
        let out = edit(&ics, &due_to(at), BERLIN, NOW).unwrap();
        assert_eq!(read_berlin(&out).side.due, Some(at), "{out}");
    }

    #[test]
    fn a_due_can_be_added_and_taken_away() {
        let added = edit(&todo(&["SUMMARY:s"]), &due_to(AT), BERLIN, NOW).unwrap();
        assert!(has(&added, "DUE:20260901T070000Z"), "{added}");
        let none = Change {
            due: Some(None),
            ..Change::default()
        };
        let gone = edit(&added, &none, BERLIN, NOW).unwrap();
        assert_eq!(read_berlin(&gone).side.due, None);
    }

    #[test]
    fn an_absolute_alarm_moves_along() {
        let ics = todo(&[
            "DUE:20260901T070000Z",
            "BEGIN:VALARM",
            "TRIGGER;VALUE=DATE-TIME:20260901T063000Z",
            "END:VALARM",
            "BEGIN:VALARM",
            "TRIGGER:-PT5M",
            "END:VALARM",
        ]);
        let out = edit(&ics, &due_to(AT + 3_600), BERLIN, NOW).unwrap();
        assert!(
            has(&out, "TRIGGER;VALUE=DATE-TIME:20260901T073000Z"),
            "{out}"
        );
        assert!(has(&out, "TRIGGER:-PT5M"));
    }

    #[test]
    fn a_start_never_ends_up_after_the_due() {
        let timed = todo(&[
            "DTSTART;TZID=Europe/Berlin:20260901T080000",
            "DUE;TZID=Europe/Berlin:20260901T090000",
        ]);
        let out = edit(&timed, &due_to(AT - 86_400), BERLIN, NOW).unwrap();
        assert!(
            has(&out, "DTSTART;TZID=Europe/Berlin:20260831T080000"),
            "{out}"
        );
        let later = edit(&timed, &due_to(AT + 86_400), BERLIN, NOW).unwrap();
        assert!(has(&later, "DTSTART;TZID=Europe/Berlin:20260901T080000"));

        // Start and due must be the same kind of value, or Nextcloud refuses the entry.
        let days = todo(&["DTSTART;VALUE=DATE:20260830", "DUE;VALUE=DATE:20260901"]);
        let out = edit(&days, &due_to(AT), BERLIN, NOW).unwrap();
        assert!(has(&out, "DTSTART:20260830T070000Z"), "{out}");
        let out = edit(&days, &due_to(AT - 4 * 86_400), BERLIN, NOW).unwrap();
        assert!(has(&out, "DTSTART:20260826T070000Z"), "{out}");
    }

    #[test]
    fn a_new_todo_carries_an_alarm() {
        let side = Side {
            title: "Water the plants, all of them; ".to_owned() + &"ä".repeat(60),
            description: "one\ntwo".into(),
            due: Some(AT),
            all_day: false,
            done: false,
        };
        let link = "https://engram.example/ui/artifacts/a1";
        let ics = create("u9", &side, Some(link), BERLIN, NOW);
        assert!(has(&ics, "BEGIN:VALARM"));
        assert!(has(&ics, "ACTION:DISPLAY"));
        assert!(has(&ics, "TRIGGER;RELATED=END:PT0S"));
        assert!(has(&ics, &format!("URL:{link}")));
        assert!(ics.split("\r\n").all(|l| l.len() <= 75));
        let back = read_berlin(&ics);
        assert_eq!((back.uid.as_str(), &back.side), ("u9", &side));

        for other in [
            Side {
                due: None,
                ..side.clone()
            },
            Side {
                all_day: true,
                done: true,
                ..side.clone()
            },
        ] {
            let ics = create("u9", &other, None, BERLIN, NOW);
            assert_eq!(ics.contains("BEGIN:VALARM"), other.due.is_some());
            assert_eq!(read_berlin(&ics).side, other);
        }
    }

    #[test]
    fn a_new_todo_that_is_overdue_has_no_alarm() {
        for all_day in [false, true] {
            let side = Side {
                title: "Pay rent".into(),
                due: Some(AT),
                all_day,
                ..Side::default()
            };
            let of = |now| create("engram-m1-0", &side, None, BERLIN, now);
            assert!(of(AT - 1).contains("BEGIN:VALARM"));
            assert!(!of(AT).contains("VALARM"));
        }
    }

    #[test]
    fn only_engrams_own_entry_gets_an_alarm_with_a_new_time() {
        let new = |uid: &str, due| {
            let side = Side {
                title: "Pay, rent".into(),
                due,
                ..Side::default()
            };
            create(uid, &side, None, BERLIN, NOW)
        };
        let to = |ics: &str, at| edit(ics, &due_to(at), BERLIN, NOW).unwrap();
        for due in [None, Some(NOW - 60)] {
            let out = to(&new("engram-m1-0", due), AT);
            let alarm = "BEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:Pay\\, rent\r\n\
                         TRIGGER;RELATED=END:PT0S\r\nEND:VALARM\r\nEND:VTODO\r\n";
            assert!(out.contains(alarm), "{out}");
            assert_eq!(to(&out, AT + 60).matches("BEGIN:VALARM").count(), 1);
            assert!(!to(&new("engram-m1-0", due), NOW - 30).contains("VALARM"));
            assert!(!to(&new("u1", due), AT).contains("VALARM"));
        }
        // A person took this one out.
        let with = new("engram-m1-0", Some(AT));
        let (head, rest) = with.split_once("BEGIN:VALARM").unwrap();
        let without = format!("{head}{}", rest.split_once("END:VALARM\r\n").unwrap().1);
        assert!(!to(&without, AT + 60).contains("VALARM"));
    }

    #[test]
    fn a_new_all_day_due_keeps_its_day_in_the_zone() {
        for name in ["Pacific/Auckland", "America/Los_Angeles"] {
            let tz = &zones::named(name).unwrap();
            // 09:00 on 2026-12-01 there; in Auckland that is still 30 November in UTC.
            let due = resolve_local(date(2026, 12, 1).at(9, 0, 0, 0), tz);
            let side = Side {
                title: "s".into(),
                due,
                all_day: true,
                ..Side::default()
            };
            let ics = create("u9", &side, None, tz, NOW);
            assert!(has(&ics, "DUE;VALUE=DATE:20261201"), "{name}: {ics}");
            assert_eq!(read(&ics, tz).unwrap().side, side);
        }
    }

    #[test]
    fn an_unknown_zone_is_the_default_one_when_things_move() {
        let ics = todo(&[
            "DTSTART;TZID=Nowhere:20260901T083000",
            "DUE;TZID=Nowhere:20260901T090000",
            "BEGIN:VALARM",
            "TRIGGER;VALUE=DATE-TIME:20260901T063000Z",
            "END:VALARM",
        ]);
        // 09:00 in Berlin is AT, so this is one hour later and nothing more.
        let out = edit(&ics, &due_to(AT + 3_600), BERLIN, NOW).unwrap();
        assert!(
            has(&out, "TRIGGER;VALUE=DATE-TIME:20260901T073000Z"),
            "{out}"
        );
        assert!(has(&out, "DTSTART;TZID=Nowhere:20260901T083000"), "{out}");
        // A due before the start takes the start along, at its old distance.
        let out = edit(&ics, &due_to(AT - 3_600), BERLIN, NOW).unwrap();
        assert!(has(&out, "DTSTART:20260901T053000Z"), "{out}");
    }

    #[test]
    fn an_all_day_alarm_is_a_fixed_time_that_follows_the_due() {
        let side = Side {
            title: "s".into(),
            due: Some(AT),
            all_day: true,
            ..Side::default()
        };
        let ics = create("u9", &side, None, BERLIN, NOW);
        assert!(
            has(&ics, "TRIGGER;VALUE=DATE-TIME:20260901T070000Z"),
            "{ics}"
        );
        assert!(!ics.contains("RELATED"));
        // An hour given on the same day, and another day altogether.
        for (to, rings) in [
            (AT + 6 * 3_600, "20260901T130000Z"),
            (AT + 86_400, "20260902T070000Z"),
        ] {
            let out = edit(&ics, &due_to(to), BERLIN, NOW).unwrap();
            assert!(
                has(&out, &format!("TRIGGER;VALUE=DATE-TIME:{rings}")),
                "{out}"
            );
        }
    }

    #[test]
    fn a_floating_start_and_due_are_written_alike() {
        let ics = todo(&["DTSTART:20260901T080000", "DUE:20260901T090000"]);
        let out = edit(&ics, &due_to(AT + 3_600), BERLIN, NOW).unwrap();
        assert!(has(&out, "DUE:20260901T080000Z"), "{out}");
        assert!(has(&out, "DTSTART:20260901T060000Z"), "{out}");
    }

    #[test]
    fn alarms_left_without_anything_to_point_at_go_with_the_due() {
        let alarms = [
            "BEGIN:VALARM",
            "TRIGGER;RELATED=END:PT0S",
            "END:VALARM",
            "BEGIN:VALARM",
            "TRIGGER:-PT5M",
            "END:VALARM",
            "BEGIN:VALARM",
            "TRIGGER;VALUE=DATE-TIME:20260901T063000Z",
            "END:VALARM",
        ];
        let none = Change {
            due: Some(None),
            ..Change::default()
        };
        for start in [None, Some("DTSTART:20260901T060000Z")] {
            let mut props = vec!["DUE:20260901T070000Z"];
            props.extend(start);
            props.extend(alarms);
            let out = edit(&todo(&props), &none, BERLIN, NOW).unwrap();
            assert!(!out.contains("RELATED=END"), "{out}");
            assert_eq!(has(&out, "TRIGGER:-PT5M"), start.is_some(), "{out}");
            assert!(has(&out, "TRIGGER;VALUE=DATE-TIME:20260901T063000Z"));
            let left = if start.is_some() { 2 } else { 1 };
            assert_eq!(out.matches("BEGIN:VALARM").count(), left, "{out}");
            assert_eq!(out.matches("END:VALARM").count(), left, "{out}");
        }
    }

    #[test]
    fn a_rule_from_engram_is_written_and_taken_away() {
        let ics = todo(&[
            "DTSTART;TZID=Europe/Berlin:20260901T080000",
            "DUE;TZID=Europe/Berlin:20260901T090000",
            "RRULE:FREQ=WEEKLY;COUNT=10",
            "EXDATE;TZID=Europe/Berlin:20260908T080000",
        ]);
        let set = |rule, left| set_rule(&ics, rule, left, BERLIN, NOW);
        let new = set(Some("FREQ=DAILY;UNTIL=20261231"), None).unwrap();
        // Berlin's last day of the year, in the form a start with an hour asks for.
        assert!(
            new.contains("RRULE:FREQ=DAILY;UNTIL=20261231T225959Z\r\n"),
            "{new}"
        );
        let new = set(Some("FREQ=DAILY"), Some(3)).unwrap();
        assert!(new.contains("RRULE:FREQ=DAILY;COUNT=3\r\n"), "{new}");
        let off = set(None, None).unwrap();
        assert!(!off.contains("RRULE") && !off.contains("EXDATE"), "{off}");
        assert!(off.contains("DUE;TZID=Europe/Berlin:20260901T090000\r\n"));
        // A single occurrence would be left without its series.
        let one = "BEGIN:VTODO\r\nUID:u1\r\nRECURRENCE-ID;TZID=Europe/Berlin:20260901T080000\r\n\
                   STATUS:COMPLETED\r\nEND:VTODO\r\nEND:VCALENDAR";
        let with_one = ics.replace("END:VCALENDAR", one);
        let refused = set_rule(&with_one, None, None, BERLIN, NOW);
        assert_eq!(refused, Err(Refusal::Unfollowable));
    }

    #[test]
    fn the_same_rule_is_known_in_other_words() {
        for (a, b, same) in [
            ("FREQ=WEEKLY;BYDAY=MO,TU", "BYDAY=TU,MO;FREQ=WEEKLY", true),
            ("FREQ=DAILY", "freq=daily;INTERVAL=1", true),
            ("FREQ=DAILY", "FREQ=DAILY;INTERVAL=2", false),
            ("FREQ=WEEKLY", "FREQ=WEEKLY;BYDAY=MO", false),
        ] {
            assert_eq!(is_same_rule(a, b), same, "{a} and {b}");
        }
    }
}
