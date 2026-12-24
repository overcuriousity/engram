//! VTODOs as another program wrote them. An edit works on content lines, so that what engram does
//! not know comes back byte for byte.

use chrono::{NaiveDate, NaiveDateTime};
use chrono_tz::Tz;

use super::Side;
use crate::core::moments::{DEFAULT_HOUR, resolve_local};
use crate::web::dav::ical::{escape, fold, utc};

#[derive(Debug, Clone, PartialEq)]
pub struct Todo {
    pub uid: String,
    pub side: Side,
    /// The zone a timed due names, where it is one engram knows.
    pub tz: Option<String>,
    pub repeats: bool,
}

/// What to write into an entry; `None` leaves a field as it is.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Change {
    pub title: Option<String>,
    pub description: Option<String>,
    pub due: Option<Option<i64>>,
    pub done: Option<bool>,
}

const PRODID: &str = "-//engram//todo sync//EN";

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
fn named_zone(tzid: &str) -> Option<Tz> {
    tzid.parse().ok().or_else(|| {
        let mut parts = tzid.rsplit('/');
        let (city, area) = (parts.next()?, parts.next()?);
        format!("{area}/{city}").parse().ok()
    })
}

/// A `DUE` or `DTSTART`.
#[derive(Clone, Copy)]
struct When {
    at: i64,
    /// Set for a day without an hour.
    day: Option<NaiveDate>,
    /// The zone its `TZID` names, where known.
    zone: Option<Tz>,
}

fn when(line: &Line, default_tz: Tz) -> Option<When> {
    let value = line.value.trim();
    if value.len() == 8 {
        let day = NaiveDate::parse_from_str(value, "%Y%m%d").ok()?;
        let at = resolve_local(day.and_hms_opt(DEFAULT_HOUR, 0, 0)?, default_tz)?;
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
    let local = NaiveDateTime::parse_from_str(local, "%Y%m%dT%H%M%S").ok()?;
    let zone = line.param("TZID").filter(|_| !is_utc).and_then(named_zone);
    let tz = if is_utc {
        Tz::UTC
    } else {
        zone.unwrap_or(default_tz)
    };
    Some(When {
        at: resolve_local(local, tz)?,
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
fn due_of(c: &Component, lines: &[Line], default_tz: Tz) -> Option<When> {
    if let Some(due) = c.find(lines, "DUE") {
        return when(due, default_tz);
    }
    let start = when(c.find(lines, "DTSTART")?, default_tz)?;
    let (days, seconds) = duration(&c.find(lines, "DURATION")?.value)?;
    let tz = start.zone.unwrap_or(default_tz);
    let local = chrono::DateTime::from_timestamp(start.at, 0)?
        .with_timezone(&tz)
        .naive_local()
        .checked_add_signed(chrono::TimeDelta::try_days(days)?)?;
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

/// `None` where there is no readable VTODO with a UID.
pub fn read(ics: &str, default_tz: Tz) -> Option<Todo> {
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
    let done = c.find(&lines, "COMPLETED").is_some()
        || c.find(&lines, "STATUS")
            .is_some_and(|l| l.is("STATUS", "COMPLETED") || l.is("STATUS", "CANCELLED"));
    let repeats =
        todos.len() > 1 || c.find(&lines, "RRULE").is_some() || c.find(&lines, "RDATE").is_some();
    Some(Todo {
        uid: uid.value.clone(),
        side: Side {
            title: text("SUMMARY"),
            description: text("DESCRIPTION"),
            due: due.map(|d| d.at),
            all_day: due.is_some_and(|d| d.day.is_some()),
            done,
        },
        tz: due.and_then(|d| d.zone).map(|z| z.name().to_owned()),
        repeats,
    })
}

/// A content line, folded and ended.
fn written(head: &str, value: &str, eol: &str) -> String {
    let folded = fold(&format!("{head}:{value}"));
    format!("{}{eol}", folded.replace("\r\n", eol))
}

/// The parameters and value that say `at`: in `zone` where its wall clock there means `at` again,
/// else in UTC, as in the repeated hour of an autumn night.
fn timed(at: i64, zone: Option<(Tz, &str)>) -> (String, String) {
    if let Some((tz, param)) = zone
        && let Some(d) = chrono::DateTime::from_timestamp(at, 0)
    {
        let local = d.with_timezone(&tz).naive_local();
        if resolve_local(local, tz) == Some(at) {
            return (param.to_owned(), local.format("%Y%m%dT%H%M%S").to_string());
        }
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

impl Edit<'_> {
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

    fn set_due(&mut self, due: Option<i64>, default_tz: Tz) {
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
        let (params, value) = timed(at, zone);
        self.set("DUE", &params, &value);

        // Start and due must be the same kind of value, and the start not the later one.
        if let (Some(start), Some(line)) = (start, start_line) {
            let distance = old.map_or(0, |o| o.at.saturating_sub(start.at).max(0));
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
                    day.and_hms_opt(DEFAULT_HOUR, 0, 0)
                        .and_then(|local| resolve_local(local, tz))
                        .unwrap_or(start.at)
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
            Some(day) => chrono::DateTime::from_timestamp(at, 0).map_or(0, |d| {
                (d.with_timezone(&default_tz).date_naive() - day).num_days() * 86_400
            }),
            None => at.saturating_sub(old.at),
        };
        for &i in &todo.triggers {
            let trigger = &lines[i];
            // Only a fixed time parses; a relative trigger follows by itself.
            let Some(fixed) = trigger.value.trim().strip_suffix('Z') else {
                continue;
            };
            let Ok(fixed) = NaiveDateTime::parse_from_str(fixed, "%Y%m%dT%H%M%S") else {
                continue;
            };
            let head = format!("TRIGGER{}", trigger.params.concat());
            let fixed = fixed.and_utc().timestamp();
            // One set to the due time itself stays with it, whatever hour a day is given.
            let moved = if fixed == old.at {
                at
            } else {
                fixed.saturating_add(shift)
            };
            self.out[i] = written(&head, &utc(moved), self.eol);
        }
    }

    /// engram's own entry went out without an alarm where it had no due, or one that was past: it
    /// gets one with a due ahead. Any other without one is a person's.
    fn ring_at(&mut self, at: i64, title: Option<&str>, default_tz: Tz, now: i64) {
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

    fn finish(mut self) -> String {
        let at = self.todo.insert.min(self.todo.end);
        self.out[at].insert_str(0, &(self.added + &self.alarm));
        self.out.concat()
    }
}

/// The entry with `change` made to it, every other line as it was. `None` where there is no VTODO.
pub fn edit(ics: &str, change: &Change, default_tz: Tz, now: i64) -> Option<String> {
    let lines = content_lines(ics);
    let todos = vtodos(&lines);
    let todo = master(&todos, &lines)?;
    let mut e = Edit {
        out: lines.iter().map(|l| l.raw.clone()).collect(),
        lines: &lines,
        todo,
        added: String::new(),
        alarm: String::new(),
        eol: if ics.contains("\r\n") { "\r\n" } else { "\n" },
    };
    if let Some(title) = &change.title {
        e.set_text("SUMMARY", title);
    }
    if let Some(description) = &change.description {
        e.set_text("DESCRIPTION", description);
    }
    if let Some(due) = change.due {
        e.set_due(due, default_tz);
        if let Some(at) = due {
            e.ring_at(at, change.title.as_deref(), default_tz, now);
        }
    }
    if let Some(done) = change.done {
        e.set_done(done, now);
    }
    e.set("DTSTAMP", "", &utc(now));
    e.set("LAST-MODIFIED", "", &utc(now));
    if let Some(n) = todo
        .find(&lines, "SEQUENCE")
        .and_then(|l| l.value.trim().parse::<u32>().ok())
    {
        e.set("SEQUENCE", "", &n.saturating_add(1).to_string());
    }
    Some(e.finish())
}

/// A whole new entry, with an alarm at its due time unless that is past: a calendar app could ring
/// for every overdue one at once.
pub fn create(uid: &str, side: &Side, link: Option<&str>, tz: Tz, now: i64) -> String {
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
            let day = chrono::DateTime::from_timestamp(at, 0)
                .unwrap_or_default()
                .with_timezone(&tz);
            line("DUE;VALUE=DATE", &day.format("%Y%m%d").to_string());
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

    const BERLIN: Tz = Tz::Europe__Berlin;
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
    fn what_repeats_is_said() {
        assert!(read_berlin(&todo(&["RRULE:FREQ=DAILY"])).repeats);
        assert!(read_berlin(&todo(&["RDATE:20260901T070000Z"])).repeats);
        let two = cal(&[
            "BEGIN:VTODO",
            "UID:u1",
            "RECURRENCE-ID:20260901T070000Z",
            "SUMMARY:moved",
            "END:VTODO",
            "BEGIN:VTODO",
            "UID:u1",
            "SUMMARY:master",
            "END:VTODO",
        ]);
        let t = read_berlin(&two);
        assert!(t.repeats);
        assert_eq!(t.side.title, "master");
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
        assert_eq!(edit("", &done(true), BERLIN, NOW), None);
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
        for tz in [Tz::Pacific__Auckland, Tz::America__Los_Angeles] {
            // 09:00 on 2026-12-01 there; in Auckland that is still 30 November in UTC.
            let day = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
            let due = resolve_local(day.and_hms_opt(9, 0, 0).unwrap(), tz);
            let side = Side {
                title: "s".into(),
                due,
                all_day: true,
                ..Side::default()
            };
            let ics = create("u9", &side, None, tz, NOW);
            assert!(has(&ics, "DUE;VALUE=DATE:20261201"), "{tz}: {ics}");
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
}
