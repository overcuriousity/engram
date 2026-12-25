//! engram's moments as iCalendar (RFC 5545). A row is one occurrence (a completed recurrence arms
//! its successor; events are never expanded), so no item carries an RRULE and UTC is exact.

use crate::store::moments::{DueRow, Kind};

/// What a calendar's PUT asks of a reminder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Completion {
    Done,
    Open,
}

const PRODID: &str = "-//engram//CalDAV//EN";

/// TEXT value escaping (RFC 5545 §3.3.11).
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\r' => {
                if chars.peek() != Some(&'\n') {
                    out.push_str("\\n");
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// Lines longer than 75 octets continue on the next, after CRLF and a space (§3.1),
/// never inside a UTF-8 character.
pub fn fold(line: &str) -> String {
    let mut out = String::with_capacity(line.len() + line.len() / 70 * 3);
    let mut used = 0;
    for c in line.chars() {
        let n = c.len_utf8();
        if used + n > 75 {
            out.push_str("\r\n ");
            used = 1;
        }
        out.push(c);
        used += n;
    }
    out
}

/// `YYYYMMDDTHHMMSSZ`.
pub fn utc(ts: i64) -> String {
    crate::core::zones::in_utc(ts)
        .unwrap_or(jiff::civil::date(1970, 1, 1).at(0, 0, 0, 0))
        .strftime("%Y%m%dT%H%M%SZ")
        .to_string()
}

/// The item's address under the calendar, and its `UID`.
pub fn uid(row: &DueRow) -> String {
    format!("{}@engram", row.moment.id)
}

fn line(out: &mut String, name: &str, value: &str) {
    out.push_str(&fold(&format!("{name}:{value}")));
    out.push_str("\r\n");
}

fn component(out: &mut String, row: &DueRow, link: Option<&str>) {
    let m = &row.moment;
    let name = match m.kind {
        Kind::Due => "VTODO",
        Kind::Event => "VEVENT",
    };
    line(out, "BEGIN", name);
    line(out, "UID", &uid(row));
    line(out, "DTSTAMP", &utc(m.created_at));
    line(out, "SUMMARY", &escape(&row.title));
    let mut about = Vec::new();
    if row.named && !row.opening.is_empty() {
        about.push(row.opening.as_str());
    }
    if let Some(l) = link {
        about.push(l);
    }
    if !about.is_empty() {
        line(out, "DESCRIPTION", &escape(&about.join("\n\n")));
    }
    if let Some(l) = link {
        line(out, "URL", l);
    }
    match m.kind {
        Kind::Due => {
            // The snooze end where it is later than the due time: decision (h).
            if let Some(at) = m.effective() {
                line(out, "DUE", &utc(at));
            }
            match m.done_at {
                Some(done) => {
                    line(out, "STATUS", "COMPLETED");
                    line(out, "COMPLETED", &utc(done));
                }
                None => line(out, "STATUS", "NEEDS-ACTION"),
            }
        }
        Kind::Event => {
            if let Some(at) = m.at {
                line(out, "DTSTART", &utc(at));
            }
            if let Some(until) = m.until {
                line(out, "DTEND", &utc(until));
            }
        }
    }
    line(out, "END", name);
}

fn calendar(rows: &mut dyn Iterator<Item = (&DueRow, Option<&str>)>) -> String {
    let mut out = String::new();
    line(&mut out, "BEGIN", "VCALENDAR");
    line(&mut out, "VERSION", "2.0");
    line(&mut out, "PRODID", PRODID);
    line(&mut out, "CALSCALE", "GREGORIAN");
    for (row, link) in rows {
        component(&mut out, row, link);
    }
    line(&mut out, "END", "VCALENDAR");
    out
}

/// One item as a whole VCALENDAR. `link` is the artifact's page, where the deployment has an address.
pub fn item(row: &DueRow, link: Option<&str>) -> String {
    calendar(&mut std::iter::once((row, link)))
}

/// Every item in one VCALENDAR, for subscriptions.
pub fn feed(rows: &[(DueRow, Option<String>)]) -> String {
    calendar(&mut rows.iter().map(|(r, l)| (r, l.as_deref())))
}

/// Reads whether a PUT body's VTODO is completed. `None` where the body holds no VTODO.
pub fn completion(body: &str) -> Option<Completion> {
    let unfolded = body
        .replace("\r\n ", "")
        .replace("\r\n\t", "")
        .replace("\n ", "")
        .replace("\n\t", "");
    let mut in_todo = false;
    let mut seen = false;
    let mut done = false;
    for l in unfolded.lines() {
        let l = l.trim_end_matches('\r');
        let (name, value) = l.split_once(':').unwrap_or((l, ""));
        // Parameters (`;X=…`) do not change what a property says here.
        let name = name.split(';').next().unwrap_or(name).to_ascii_uppercase();
        match (name.as_str(), value.trim().to_ascii_uppercase().as_str()) {
            ("BEGIN", "VTODO") => {
                in_todo = true;
                seen = true;
            }
            ("END", "VTODO") => in_todo = false,
            ("STATUS", "COMPLETED") | ("COMPLETED", _) if in_todo => done = true,
            _ => {}
        }
    }
    seen.then_some(if done {
        Completion::Done
    } else {
        Completion::Open
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::moments::{Moment, Source};

    fn row(kind: Kind, at: Option<i64>) -> DueRow {
        DueRow {
            moment: Moment {
                id: "m1".into(),
                artifact_id: "a1".into(),
                kind,
                at,
                until: None,
                tz: "Europe/Berlin".into(),
                rule: None,
                source: Source::Set,
                span: None,
                done_at: None,
                snoozed_until: None,
                notified_at: None,
                moved_from: None,
                moved_at: None,
                series_id: None,
                origin_corpus_id: None,
                label: None,
                slot: None,
                created_at: 1_767_225_600,
            },
            title: "Pay rent".into(),
            named: false,
            opening: "Pay rent".into(),
        }
    }

    // 2026-09-01 07:00:00 UTC, 09:00 in Berlin.
    const AT: i64 = 1_788_246_000;

    fn lines(ics: &str) -> Vec<&str> {
        ics.split("\r\n").collect()
    }

    #[test]
    fn text_is_escaped() {
        assert_eq!(escape("a;b,c\\d\ne\r\nf"), "a\\;b\\,c\\\\d\\ne\\nf");
    }

    #[test]
    fn long_lines_fold_at_75_octets_and_never_inside_a_character() {
        let long = format!("SUMMARY:{}", "ä".repeat(60));
        let folded = fold(&long);
        for (i, l) in folded.split("\r\n").enumerate() {
            assert!(l.len() <= 75, "line {i} has {} octets", l.len());
            if i > 0 {
                assert!(l.starts_with(' '), "a continuation starts with a space");
            }
        }
        let unfolded = folded.replace("\r\n ", "");
        assert_eq!(unfolded, long);
        assert_eq!(fold("SHORT:x"), "SHORT:x");
    }

    #[test]
    fn instants_are_utc() {
        assert_eq!(utc(AT), "20260901T070000Z");
    }

    #[test]
    fn a_reminder_is_a_todo_due_at_its_time() {
        let ics = item(
            &row(Kind::Due, Some(AT)),
            Some("https://e.example/ui/artifacts/a1"),
        );
        let l = lines(&ics);
        assert_eq!(l.first(), Some(&"BEGIN:VCALENDAR"));
        assert!(l.contains(&"VERSION:2.0"));
        assert!(l.contains(&"BEGIN:VTODO"));
        assert!(l.contains(&"UID:m1@engram"));
        assert!(l.contains(&"DUE:20260901T070000Z"));
        assert!(l.contains(&"STATUS:NEEDS-ACTION"));
        assert!(l.contains(&"SUMMARY:Pay rent"));
        assert!(l.contains(&"URL:https://e.example/ui/artifacts/a1"));
        assert!(l.iter().any(|x| x.starts_with("DTSTAMP:")));
        assert!(!ics.contains("RRULE"), "one row is one occurrence");
        assert!(ics.ends_with("END:VCALENDAR\r\n"));
    }

    #[test]
    fn a_snoozed_reminder_is_due_at_the_snooze_end() {
        let mut r = row(Kind::Due, Some(AT));
        r.moment.snoozed_until = Some(AT + 3_600);
        assert!(lines(&item(&r, None)).contains(&"DUE:20260901T080000Z"));
    }

    #[test]
    fn an_undated_reminder_has_no_due() {
        let ics = item(&row(Kind::Due, None), None);
        assert!(ics.contains("BEGIN:VTODO"));
        assert!(!ics.contains("DUE"));
        assert!(!ics.contains("URL:"), "no address, no link");
    }

    #[test]
    fn a_done_reminder_is_completed() {
        let mut r = row(Kind::Due, Some(AT));
        r.moment.done_at = Some(AT + 60);
        let l = lines(&item(&r, None))
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>();
        assert!(l.contains(&"STATUS:COMPLETED".to_string()));
        assert!(l.contains(&"COMPLETED:20260901T070100Z".to_string()));
    }

    #[test]
    fn an_event_is_an_event_at_its_time() {
        let mut r = row(Kind::Event, Some(AT));
        r.moment.until = Some(AT + 1_800);
        let ics = item(&r, None);
        let l = lines(&ics);
        assert!(l.contains(&"BEGIN:VEVENT"));
        assert!(l.contains(&"DTSTART:20260901T070000Z"));
        assert!(l.contains(&"DTEND:20260901T073000Z"));
        assert!(!ics.contains("VTODO") && !ics.contains("STATUS"));
    }

    #[test]
    fn a_named_entry_carries_its_opening_as_description() {
        let mut r = row(Kind::Due, Some(AT));
        r.named = true;
        r.title = "Rent".into();
        r.opening = "Pay the rent, by Friday".into();
        let ics = item(&r, Some("https://e.example/ui/artifacts/a1"));
        assert!(ics.contains("SUMMARY:Rent\r\n"));
        assert!(
            ics.contains(
                "DESCRIPTION:Pay the rent\\, by Friday\\n\\nhttps://e.example/ui/artifacts/a1\r\n"
            ),
            "{ics}"
        );
    }

    #[test]
    fn the_feed_holds_every_item_in_one_calendar() {
        let mut e = row(Kind::Event, Some(AT));
        e.moment.id = "m2".into();
        let ics = feed(&[(row(Kind::Due, Some(AT)), None), (e, None)]);
        assert_eq!(ics.matches("BEGIN:VCALENDAR").count(), 1);
        assert!(ics.contains("UID:m1@engram") && ics.contains("UID:m2@engram"));
        assert!(ics.contains("BEGIN:VTODO") && ics.contains("BEGIN:VEVENT"));
    }

    #[test]
    fn a_put_says_whether_the_todo_is_done() {
        let done = "BEGIN:VCALENDAR\r\nBEGIN:VTODO\r\nUID:m1@engram\r\nSTATUS:COMPLETED\r\nCOMPLETED:20260901T070100Z\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        assert_eq!(completion(done), Some(Completion::Done));
        let only_stamp = "BEGIN:VTODO\nCOMPLETED:20260901T070100Z\nEND:VTODO\n";
        assert_eq!(completion(only_stamp), Some(Completion::Done));
        let open = "BEGIN:VCALENDAR\r\nBEGIN:VTODO\r\nUID:m1@engram\r\nSTATUS:NEEDS-ACTION\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        assert_eq!(completion(open), Some(Completion::Open));
        let folded = "BEGIN:VTODO\r\nSTATUS:COMPL\r\n ETED\r\nEND:VTODO\r\n";
        assert_eq!(completion(folded), Some(Completion::Done));
        assert_eq!(completion("BEGIN:VEVENT\r\nEND:VEVENT\r\n"), None);
        assert_eq!(completion(""), None);
    }
}
