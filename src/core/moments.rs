//! Time as the base keeps it: intent vocabulary and refusals, the zone table, the recurrence
//! subset. Pure functions: no store, no model, no clock of its own.

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Intent {
    Remind,
}

impl Intent {
    pub fn as_str(&self) -> &'static str {
        match self {
            Intent::Remind => "remind",
        }
    }
}

/// Example phrasings per intent and language; `examples_for` reads each language's first row.
pub const PROTOTYPES: &[(Intent, &str, &str)] = &[
    (
        Intent::Remind,
        "en",
        "remind me to send the invoice on friday",
    ),
    (Intent::Remind, "en", "remind me next week to call the bank"),
    (
        Intent::Remind,
        "en",
        "don't forget to book the train tickets tomorrow",
    ),
    (
        Intent::Remind,
        "en",
        "i need to renew my passport before the end of the month",
    ),
    (
        Intent::Remind,
        "de",
        "erinnere mich morgen an den zahnarzttermin",
    ),
    (
        Intent::Remind,
        "de",
        "erinnere mich nächste woche an die steuererklärung",
    ),
    (
        Intent::Remind,
        "de",
        "nicht vergessen: am freitag die rechnung abschicken",
    ),
    (
        Intent::Remind,
        "de",
        "ich muss bis ende des monats den pass verlängern",
    ),
    (
        Intent::Remind,
        "de",
        "erinnerung termin foto ausweis mittwoch 0900 zimmer a323",
    ),
    (
        Intent::Remind,
        "fr",
        "rappelle-moi d'appeler la banque lundi",
    ),
    (
        Intent::Remind,
        "fr",
        "rappelle-moi la semaine prochaine de renouveler l'assurance",
    ),
    (
        Intent::Remind,
        "fr",
        "ne pas oublier d'envoyer la facture vendredi",
    ),
    (
        Intent::Remind,
        "fr",
        "je dois refaire mon passeport avant la fin du mois",
    ),
    (
        Intent::Remind,
        "es",
        "recuérdame pagar el alquiler el día uno",
    ),
    (
        Intent::Remind,
        "es",
        "recuérdame la semana que viene llamar al banco",
    ),
    (
        Intent::Remind,
        "es",
        "no olvidar enviar la factura el viernes",
    ),
    (
        Intent::Remind,
        "es",
        "tengo que renovar el pasaporte antes de fin de mes",
    ),
    (
        Intent::Remind,
        "pt",
        "lembre-me de renovar o passaporte em setembro",
    ),
    (
        Intent::Remind,
        "pt",
        "lembre-me na próxima semana de ligar para o banco",
    ),
    (
        Intent::Remind,
        "pt",
        "não esquecer de enviar a fatura na sexta",
    ),
    (
        Intent::Remind,
        "pt",
        "preciso pagar o aluguel até o dia primeiro",
    ),
    (
        Intent::Remind,
        "it",
        "ricordami di comprare i biglietti domani",
    ),
    (
        Intent::Remind,
        "it",
        "ricordami la settimana prossima di chiamare la banca",
    ),
    (
        Intent::Remind,
        "it",
        "non dimenticare di mandare la fattura venerdì",
    ),
    (
        Intent::Remind,
        "it",
        "devo rinnovare il passaporto entro fine mese",
    ),
    (
        Intent::Remind,
        "nl",
        "herinner me eraan om de huur te betalen",
    ),
    (
        Intent::Remind,
        "nl",
        "herinner me volgende week aan het gesprek met de bank",
    ),
    (
        Intent::Remind,
        "nl",
        "niet vergeten om vrijdag de factuur te versturen",
    ),
    (
        Intent::Remind,
        "nl",
        "ik moet mijn paspoort verlengen voor het eind van de maand",
    ),
    (
        Intent::Remind,
        "pl",
        "przypomnij mi jutro o spotkaniu z lekarzem",
    ),
    (
        Intent::Remind,
        "pl",
        "przypomnij mi w przyszłym tygodniu zadzwonić do banku",
    ),
    (
        Intent::Remind,
        "pl",
        "nie zapomnieć wysłać faktury w piątek",
    ),
    (
        Intent::Remind,
        "pl",
        "muszę wyrobić paszport do końca miesiąca",
    ),
    (Intent::Remind, "tr", "yarın bana faturayı ödemeyi hatırlat"),
    (
        Intent::Remind,
        "tr",
        "gelecek hafta bankayı aramayı hatırlat",
    ),
    (Intent::Remind, "tr", "cuma günü faturayı göndermeyi unutma"),
    (
        Intent::Remind,
        "tr",
        "ay sonuna kadar pasaportu yenilemem lazım",
    ),
    (Intent::Remind, "ru", "напомни мне завтра позвонить маме"),
    (
        Intent::Remind,
        "ru",
        "напомни мне на следующей неделе про страховку",
    ),
    (Intent::Remind, "ru", "не забыть отправить счёт в пятницу"),
    (
        Intent::Remind,
        "ru",
        "нужно продлить паспорт до конца месяца",
    ),
];

/// The language `examples_for` answered in (`en` where it fell back), so markup can say the
/// language changed.
pub fn examples_lang_for(accept_language: &str) -> &'static str {
    let want = crate::infer::lang::primary_subtag(accept_language);
    PROTOTYPES
        .iter()
        .find(|(i, l, _)| *i == Intent::Remind && *l == want)
        .map(|(_, l, _)| *l)
        .unwrap_or("en")
}

pub fn examples_for(accept_language: &str) -> &'static str {
    // Same reading as `infer::lang`: the examples and the synthesizer's language are one decision.
    let want = crate::infer::lang::primary_subtag(accept_language);
    let of = |lang: &str| {
        PROTOTYPES
            .iter()
            .find(|(i, l, _)| *i == Intent::Remind && *l == lang)
            .map(|(_, _, p)| *p)
    };
    of(&want).or_else(|| of("en")).unwrap_or("")
}

/// `metadata.intent_refused` must outlive a re-read, which derives the intent again each time.
pub fn intent_refused(meta: &serde_json::Value, intent: Intent) -> bool {
    meta["intent_refused"]
        .as_array()
        .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(intent.as_str())))
}

/// Record a refusal. Idempotent.
pub fn refuse_intent(meta: &mut serde_json::Value, intent: Intent) {
    if intent_refused(meta, intent) {
        return;
    }
    let mut all: Vec<serde_json::Value> = meta["intent_refused"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    all.push(serde_json::Value::String(intent.as_str().to_string()));
    meta["intent_refused"] = serde_json::Value::Array(all);
}

/// Turning a filing back on by hand says the note may be read again.
pub fn allow_intent(meta: &mut serde_json::Value, intent: Intent) {
    if let Some(a) = meta["intent_refused"].as_array() {
        let kept: Vec<serde_json::Value> = a
            .iter()
            .filter(|v| v.as_str() != Some(intent.as_str()))
            .cloned()
            .collect();
        if kept.is_empty() {
            if let Some(m) = meta.as_object_mut() {
                m.remove("intent_refused");
            }
        } else {
            meta["intent_refused"] = serde_json::Value::Array(kept);
        }
    }
}

use chrono::{Datelike, NaiveDate, TimeZone, Weekday};
use chrono_tz::Tz;
use std::sync::LazyLock;

pub const DEFAULT_HOUR: u32 = 9;

pub fn zone(name: Option<&str>) -> Tz {
    name.and_then(|n| n.parse::<Tz>().ok()).unwrap_or(Tz::UTC)
}

/// Resolved once: it is read for every capture that arrives without a zone.
static SERVER_ZONE: LazyLock<String> = LazyLock::new(|| {
    match iana_time_zone::get_timezone()
        .ok()
        .filter(|n| n.parse::<Tz>().is_ok())
    {
        Some(n) => n,
        None => {
            tracing::info!(
                "the platform cannot name its zone; dates from doors that send none are read in UTC"
            );
            Tz::UTC.name().to_string()
        }
    }
});

/// `time.default_tz`, or the server's own zone where that is empty (the default).
pub fn default_zone_name(configured: &str) -> String {
    let configured = configured.trim();
    if configured.is_empty() {
        return SERVER_ZONE.clone();
    }
    configured.to_string()
}

/// The RRULE subset: FREQ, INTERVAL, BYDAY (with ordinals under MONTHLY), BYMONTHDAY, and UNTIL or
/// COUNT.
#[derive(Debug)]
struct Rule {
    freq: Freq,
    interval: u32,
    by_day: Vec<Weekday>,
    /// `2TU` is the second Tuesday of the month, `-1FR` its last Friday.
    by_ordinal: Vec<(i8, Weekday)>,
    by_month_day: Option<u32>,
    until: Option<Until>,
    count: Option<u32>,
}

/// Kept in the rule's own terms: the parser has no zone, and a date-only UNTIL read as UTC drops a
/// day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Until {
    /// `UNTIL=20260901T235959Z`: an instant, as written, in UTC.
    Instant(i64),
    /// Floating DATE-TIME, read in the reader's zone per RFC 5545.
    Local(chrono::NaiveDateTime),
    /// The last calendar day, read in the zone the occurrences resolve in.
    LastDay(NaiveDate),
}

/// `next_after` walks day by day with a bound scaling with the interval; larger is a typo or an
/// attack.
pub const MAX_INTERVAL: u32 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Freq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

fn weekday_of(code: &str) -> Option<Weekday> {
    Some(match code {
        "MO" => Weekday::Mon,
        "TU" => Weekday::Tue,
        "WE" => Weekday::Wed,
        "TH" => Weekday::Thu,
        "FR" => Weekday::Fri,
        "SA" => Weekday::Sat,
        "SU" => Weekday::Sun,
        _ => return None,
    })
}

/// `2TU` as its number and its day; no month has a sixth of any weekday.
fn ordinal_of(day: &str) -> Option<(i8, Weekday)> {
    let (n, code) = day.split_at_checked(day.len().checked_sub(2)?)?;
    let n = n.parse::<i8>().ok()?;
    ((1..=5).contains(&n) || (-5..=-1).contains(&n)).then_some((n, weekday_of(code)?))
}

fn is_ordinal(date: NaiveDate, n: i8, day: Weekday) -> bool {
    let before = date.day0() / 7 + 1;
    let after = (date.num_days_in_month() as u32 - date.day()) / 7 + 1;
    let place = if n > 0 { before } else { after };
    date.weekday() == day && place == n.unsigned_abs() as u32
}

fn parse_rule(rule: &str) -> Result<Rule, String> {
    let mut r = Rule {
        freq: Freq::Daily,
        interval: 1,
        by_day: vec![],
        by_ordinal: vec![],
        by_month_day: None,
        until: None,
        count: None,
    };
    let mut has_freq = false;
    for part in rule.split(';').filter(|p| !p.is_empty()) {
        let (k, v) = part
            .split_once('=')
            .ok_or_else(|| format!("not key=value: {part}"))?;
        match k {
            "FREQ" => {
                r.freq = match v {
                    "DAILY" => Freq::Daily,
                    "WEEKLY" => Freq::Weekly,
                    "MONTHLY" => Freq::Monthly,
                    "YEARLY" => Freq::Yearly,
                    other => return Err(format!("FREQ={other} is outside the subset")),
                };
                has_freq = true;
            }
            "INTERVAL" => {
                r.interval = v
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (1..=MAX_INTERVAL).contains(n))
                    .ok_or_else(|| format!("INTERVAL must be between 1 and {MAX_INTERVAL}"))?
            }
            "BYDAY" => {
                // Deduped, which also bounds it: `next_after` scans `BYDAY` once per day walked.
                for d in v.split(',') {
                    if let Some(day) = weekday_of(d) {
                        if !r.by_day.contains(&day) {
                            r.by_day.push(day);
                        }
                    } else if let Some(nth) = ordinal_of(d) {
                        if !r.by_ordinal.contains(&nth) {
                            r.by_ordinal.push(nth);
                        }
                    } else {
                        return Err(format!(
                            "BYDAY={d}: a weekday code, with 1 to 5 or -1 to -5 before it at most"
                        ));
                    }
                }
            }
            "BYMONTHDAY" => {
                r.by_month_day = Some(
                    v.parse::<u32>()
                        .ok()
                        .filter(|n| (1..=31).contains(n))
                        .ok_or("BYMONTHDAY out of range")?,
                )
            }
            "UNTIL" => {
                // `...Z` is a UTC instant; a bare date is a calendar day and a bare DATE-TIME is
                // floating (RFC 5545), both read in the reader's zone, or every zone west of
                // Greenwich loses the last day.
                r.until = Some(
                    chrono::NaiveDateTime::parse_from_str(v, "%Y%m%dT%H%M%SZ")
                        .map(|dt| Until::Instant(dt.and_utc().timestamp()))
                        .or_else(|_| {
                            chrono::NaiveDateTime::parse_from_str(v, "%Y%m%dT%H%M%S")
                                .map(Until::Local)
                        })
                        .or_else(|_| NaiveDate::parse_from_str(v, "%Y%m%d").map(Until::LastDay))
                        .map_err(|_| format!("UNTIL={v} is not a date"))?,
                );
            }
            "COUNT" => {
                r.count = Some(
                    v.parse::<u32>()
                        .ok()
                        .filter(|n| *n >= 1)
                        .ok_or("COUNT must be a positive integer")?,
                );
            }
            other => return Err(format!("{other} is outside the subset")),
        }
    }
    if !has_freq {
        return Err("FREQ is required".into());
    }
    if !r.by_ordinal.is_empty() {
        if r.freq != Freq::Monthly {
            return Err("BYDAY with a number is only for FREQ=MONTHLY".into());
        }
        if r.by_month_day.is_some() {
            return Err(
                "BYDAY with a number and BYMONTHDAY together are outside the subset".into(),
            );
        }
    }
    // Refused rather than ignored: `next_after`'s Yearly arm never reads `by_day`.
    if !r.by_day.is_empty() && r.freq == Freq::Yearly {
        return Err("BYDAY under FREQ=YEARLY is outside the subset".into());
    }
    // `next_after`'s Daily and Weekly arms never read `by_month_day`; RFC 5545 forbids the WEEKLY
    // pairing.
    if r.by_month_day.is_some() && matches!(r.freq, Freq::Daily | Freq::Weekly) {
        return Err("BYMONTHDAY under FREQ=DAILY or FREQ=WEEKLY is outside the subset".into());
    }
    Ok(r)
}

pub fn validate_rule(rule: &str) -> Result<(), String> {
    parse_rule(rule).map(|_| ())
}

/// A rule as another program wrote it, in engram's own subset; `at` is the open date it belongs to.
/// What says nothing here is dropped, the rest is refused with the reason. `COUNT` and `UNTIL` stay
/// as written.
pub fn adopt_rule(raw: &str, at: i64, tz: Tz) -> Result<String, String> {
    let upper = raw.trim().to_ascii_uppercase();
    let mut parts: Vec<(&str, String)> = vec![];
    for part in upper.split(';').filter(|p| !p.is_empty()) {
        let (k, v) = part
            .split_once('=')
            .ok_or_else(|| format!("not key=value: {part}"))?;
        // Which of the two is meant is a guess, and a wrong one is a wrong date.
        if value_of(&parts, k).is_some() {
            return Err(format!("{k} is given twice"));
        }
        parts.push((k, v.to_string()));
    }
    let freq = value_of(&parts, "FREQ").map(str::to_string);
    let freq = freq.as_deref();
    if let Some(start) = value_of(&parts, "WKST").map(str::to_string) {
        if weekday_of(&start).is_none() {
            return Err(format!("WKST={start} is not a weekday"));
        }
        // The week's first day only matters where weeks are counted off.
        let counts_weeks = freq == Some("WEEKLY")
            && value_of(&parts, "INTERVAL").is_some_and(|n| n.parse() != Ok(1));
        if start != "MO" && counts_weeks {
            return Err(format!(
                "WKST={start} with INTERVAL above 1 is outside the subset"
            ));
        }
        parts.retain(|(k, _)| *k != "WKST");
    }
    if freq == Some("YEARLY")
        && let Some(date) = tz.timestamp_opt(at, 0).single()
    {
        let names = |key, n| value_of(&parts, key).and_then(|v| v.parse().ok()) == Some(n);
        let (is_month, is_day) = (
            names("BYMONTH", date.month()),
            names("BYMONTHDAY", date.day()),
        );
        // By RFC 5545 a day without a month is that day of every month.
        if value_of(&parts, "BYMONTHDAY").is_some() && !is_month {
            return Err("BYMONTHDAY under FREQ=YEARLY needs the BYMONTH of its date".into());
        }
        parts.retain(|(k, _)| match *k {
            "BYMONTH" => !is_month,
            "BYMONTHDAY" => !is_day,
            _ => true,
        });
    }
    // "The second of the month's Tuesdays" is `2TU`. Left standing otherwise, for the parser to
    // refuse.
    if freq == Some("MONTHLY")
        && let Some(n) = value_of(&parts, "BYSETPOS").and_then(|n| n.parse::<i32>().ok())
        && let Some(day) = value_of(&parts, "BYDAY").filter(|d| weekday_of(d).is_some())
    {
        let nth = format!("{n}{day}");
        parts.retain(|(k, _)| *k != "BYSETPOS");
        for (_, v) in parts.iter_mut().filter(|(k, _)| *k == "BYDAY") {
            v.clone_from(&nth);
        }
    }
    let rule = parts
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(";");
    validate_rule_from(&rule, at, tz)?;
    Ok(rule)
}

fn value_of<'a>(parts: &'a [(&str, String)], key: &str) -> Option<&'a str> {
    parts
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v.as_str())
}

/// `None` for open-ended; enforced by `complete_moment` counting the rule's rows.
pub fn rule_count(rule: &str) -> Option<u32> {
    parse_rule(rule).ok()?.count
}

/// Every reader of a moment can do arithmetic in this range; `resolve_local` and `api::set_moment`
/// hold to it.
pub const YEAR_ONE: i64 = -62_135_596_800;
pub const END_OF_9999: i64 = 253_402_300_799;

/// An ambiguous fall-back hour takes its earlier reading; a spring-forward gap rolls to the first
/// valid instant. `None` outside years 1 to 9999: `%Y` parses six-digit years and an unchecked add
/// at chrono's ceiling panics.
pub(crate) fn resolve_local(dt: chrono::NaiveDateTime, tz: Tz) -> Option<i64> {
    let stamped = |d: chrono::DateTime<Tz>| {
        let ts = d.timestamp();
        (YEAR_ONE..=END_OF_9999).contains(&ts).then_some(ts)
    };
    if let Some(d) = tz.from_local_datetime(&dt).earliest() {
        return stamped(d);
    }
    // Gaps are 30 or 60 minutes almost everywhere; three hours of quarter-hour steps covers
    // historical 2 h ones.
    (1..=12)
        .find_map(|q| {
            dt.checked_add_signed(chrono::Duration::minutes(15 * q))
                .and_then(|shifted| tz.from_local_datetime(&shifted).earliest())
        })
        .and_then(stamped)
}

/// Strictly after `at`, keeping `at`'s wall-clock in `tz`. COUNT is enforced by `complete_moment`.
pub fn next_after(rule: &str, at: i64, tz: Tz) -> Option<i64> {
    next_after_anchored(rule, at, tz, None)
}

/// Takes the wall-clock from `anchor`, so a time rolled out of a DST gap does not become the new
/// time. See `Store::series_anchor`; `None` reads it off `at`.
pub fn next_after_anchored(rule: &str, at: i64, tz: Tz, anchor: Option<i64>) -> Option<i64> {
    occurrence_after(&parse_rule(rule).ok()?, at, tz, anchor)
}

/// Every occurrence after `at`, as `next_after_anchored` steps from one to the next. A rule without
/// an end has them up to the year 9999: the caller says when to stop.
pub(crate) fn dates_after(
    rule: &str,
    at: i64,
    tz: Tz,
    anchor: Option<i64>,
) -> impl Iterator<Item = i64> {
    let rule = parse_rule(rule).ok();
    let next = move |&at: &i64| occurrence_after(rule.as_ref()?, at, tz, anchor);
    std::iter::successors(Some(at), next).skip(1)
}

/// A rule in the subset can still have no occurrence after `at`: every seventh day from a
/// Wednesday, narrowed to Tuesdays. `UNTIL` is set aside, as a rule that has run out is sound.
pub fn validate_rule_from(rule: &str, at: i64, tz: Tz) -> Result<(), String> {
    let mut r = parse_rule(rule)?;
    r.until = None;
    match occurrence_after(&r, at, tz, None) {
        Some(_) => Ok(()),
        None => Err(format!("{rule} has no occurrence after its first date")),
    }
}

fn occurrence_after(r: &Rule, at: i64, tz: Tz, anchor: Option<i64>) -> Option<i64> {
    let start = tz.timestamp_opt(at, 0).single()?;
    let time = anchor
        .and_then(|a| tz.timestamp_opt(a, 0).single())
        .map(|a| a.time())
        .unwrap_or_else(|| start.time());
    let origin = start.date_naive();
    let mut date = origin;
    // Bounded: one interval step never needs more than four years of days (a yearly 29 Feb).
    for _ in 0..(366 * 4 * r.interval as usize + 1) {
        date += chrono::Duration::days(1);
        let hit = match r.freq {
            // BYDAY narrows a daily rule rather than expanding it (RFC 5545).
            Freq::Daily => {
                (date - origin).num_days() % r.interval as i64 == 0
                    && (r.by_day.is_empty() || r.by_day.contains(&date.weekday()))
            }
            Freq::Weekly => {
                let own = [origin.weekday()];
                let days: &[Weekday] = if r.by_day.is_empty() { &own } else { &r.by_day };
                // RFC 5545 counts calendar weeks (WKST defaults to Monday), not 7-day blocks from
                // the origin.
                let monday = |d: chrono::NaiveDate| {
                    d - chrono::Duration::days(d.weekday().num_days_from_monday() as i64)
                };
                let weeks = (monday(date) - monday(origin)).num_days() / 7;
                days.contains(&date.weekday()) && weeks % r.interval as i64 == 0
            }
            Freq::Monthly => {
                let months = (date.year() - origin.year()) * 12
                    + (date.month() as i32 - origin.month() as i32);
                // BYDAY without an ordinal names every such weekday; with BYMONTHDAY the two
                // intersect.
                let any_day = r.by_day.is_empty() && r.by_ordinal.is_empty();
                let day = match (r.by_month_day, any_day) {
                    (Some(dom), _) => date.day() == dom,
                    (None, false) => true,
                    (None, true) => date.day() == origin.day(),
                };
                let named = r.by_day.contains(&date.weekday())
                    || r.by_ordinal.iter().any(|(n, d)| is_ordinal(date, *n, *d));
                day && (any_day || named) && months % r.interval as i32 == 0
            }
            // BYDAY is refused for YEARLY in `parse_rule`.
            Freq::Yearly => {
                date.month() == origin.month()
                    && date.day() == r.by_month_day.unwrap_or(origin.day())
                    && (date.year() - origin.year()) % r.interval as i32 == 0
            }
        };
        if !hit {
            continue;
        }
        let dt = date.and_time(time);
        let Some(ts) = resolve_local(dt, tz) else {
            continue;
        };
        // Each against its own clock: an instant against the instant, a named day against the
        // reader's day.
        let past = match r.until {
            Some(Until::Instant(u)) => ts > u,
            Some(Until::Local(u)) => dt > u,
            Some(Until::LastDay(d)) => date > d,
            None => false,
        };
        if past {
            return None;
        }
        return Some(ts);
    }
    None
}

/// The first occurrence after both `at` and `after`: a reminder ticked late is next due ahead of
/// the tick, with the rule's phase kept. Occurrences passed over are not rows, so not `COUNT`ed.
pub fn next_after_both(
    rule: &str,
    at: i64,
    tz: Tz,
    anchor: Option<i64>,
    after: i64,
) -> Option<i64> {
    let mut next = next_after_anchored(rule, at, tz, anchor)?;
    while next <= after {
        next = next_after_anchored(rule, next, tz, anchor)?;
    }
    Some(next)
}

/// What `Core::complete_series` left behind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Completed {
    /// The row of the series now open.
    Open(String),
    /// This call finished it, and no date was given to follow.
    Last,
    /// It was done before and nothing of the series is open. That is not the end of the series:
    /// `complete_moment` arms nothing where another reminder on the note holds the next instant.
    /// Not enough to complete the server's entry on.
    Before,
}

impl Completed {
    pub fn open(self) -> Option<String> {
        match self {
            Completed::Open(id) => Some(id),
            Completed::Last | Completed::Before => None,
        }
    }
}

/// The row a completion of `m` puts on the band.
fn successor_of(
    m: &crate::store::moments::Moment,
    at: i64,
    rule: Option<String>,
) -> crate::store::moments::NewMoment {
    crate::store::moments::NewMoment {
        artifact_id: m.artifact_id.clone(),
        kind: crate::store::moments::Kind::Due,
        at: Some(at),
        tz: m.tz.clone(),
        rule,
        // Not the parent's `cue`: a re-read would take a `cue` row for its own and delete it. See
        // `Source::Armed`.
        source: crate::store::moments::Source::Armed,
        span: m.span.clone(),
        // A NULL series is a pre-migration row, which is the head; `None` would restart the
        // `COUNT`.
        series_id: m.series_id.clone().or_else(|| Some(m.id.clone())),
    }
}

impl crate::core::Core {
    /// `None` for a row from before `series_id`; a store error only costs the unanchored reading.
    async fn series_anchor_of(&self, m: &crate::store::moments::Moment) -> Option<i64> {
        let series = m.series_id.as_deref()?;
        self.store.series_anchor(series).await.unwrap_or_else(|e| {
            tracing::warn!(series, error = %e, "no anchor for this recurrence");
            None
        })
    }

    pub async fn complete_moment(&self, id: &str) -> crate::error::Result<bool> {
        let now = self.clock.now();
        let Some(m) = self.store.moment(id).await? else {
            return Ok(false);
        };
        // Read before the claim and written with it: `complete_and_arm` is the gate, so a second
        // press arms nothing. A bounded recurrence is bounded by its rows, this one included.
        let mut next = None;
        // From `slot` where only this occurrence was moved, so the series keeps its rhythm.
        if let (Some(rule), Some(at)) = (m.rule.as_deref(), m.slot.or(m.at))
            && !self
                .store
                .rule_is_exhausted(&m.artifact_id, rule, m.series_id.as_deref())
                .await?
            && let Some(at) = next_after_both(
                rule,
                at,
                zone(Some(&m.tz)),
                self.series_anchor_of(&m).await,
                now,
            )
        {
            next = Some(successor_of(&m, at, m.rule.clone()));
        }
        let anchor = self.series_anchor_of(&m).await;
        let is_date = |date: i64| {
            let tz = zone(Some(&m.tz));
            let day = |at| {
                chrono::DateTime::from_timestamp(at, 0).map(|d| d.with_timezone(&tz).date_naive())
            };
            let (Some(rule), Some(at)) = (m.rule.as_deref(), m.slot.or(m.at)) else {
                return false;
            };
            dates_after(rule, at, tz, anchor)
                .map(day)
                .take_while(|&d| d <= day(date))
                .any(|d| d == day(date))
        };
        let next = next.as_ref();
        if !self.store.complete_and_arm(id, now, next, is_date).await? {
            return Ok(false);
        }
        self.after_a_completion(id, now).await;
        Ok(true)
    }

    /// Done, with the next date given instead of reckoned. `None`: that was the last one. For a
    /// series another program counts: `COUNT` is not counted by rows here, and a row already done
    /// changes nothing.
    pub async fn complete_series(
        &self,
        id: &str,
        next: Option<i64>,
        rule: &str,
    ) -> crate::error::Result<Completed> {
        let now = self.clock.now();
        // Not `None`, which would say the series is over.
        let m = self
            .store
            .moment(id)
            .await?
            .ok_or(crate::error::Error::NotFound)?;
        let next = next.map(|at| successor_of(&m, at, Some(rule.to_string())));
        let (claimed, open) = self
            .store
            .complete_and_arm_given(id, now, next.as_ref())
            .await?;
        if claimed {
            self.after_a_completion(id, now).await;
        }
        Ok(match open {
            Some(id) => Completed::Open(id),
            None if claimed => Completed::Last,
            None => Completed::Before,
        })
    }

    /// The next date of a series whose last one is done and armed nothing, as `complete_series`
    /// would have given it. `None` where that is no longer so.
    pub async fn arm_series(
        &self,
        id: &str,
        next: i64,
        rule: &str,
    ) -> crate::error::Result<Option<String>> {
        let m = self
            .store
            .moment(id)
            .await?
            .ok_or(crate::error::Error::NotFound)?;
        let next = successor_of(&m, next, Some(rule.to_string()));
        let armed = self.store.arm_after(id, &next).await?;
        // As a new reminder does: the note may have been retired with the last date.
        if armed.is_some()
            && let Some(cid) = self.store.corpus_of_moment(id).await?
            && self.store.is_retired(&cid).await?
        {
            self.store.unretire_corpus(&cid).await?;
        }
        self.store.rearm_remind().await?;
        Ok(armed)
    }

    /// Best-effort: the completion has committed.
    async fn after_a_completion(&self, id: &str, now: i64) {
        // Warn and carry on: failing here would block the retirement for good.
        if let Err(e) = self.store.rearm_remind().await {
            tracing::warn!(error = %e, moment_id = id, "could not re-arm Remind after a completion");
        }
        // Last, after the successor is armed: "no open reminder remains" is about the state this
        // leaves.
        if let Err(e) = self.retire_the_note_if_nothing_is_owed_on_it(id, now).await {
            tracing::warn!(error = %e, moment_id = id, "could not retire the note behind a completed reminder");
        }
    }

    async fn retire_the_note_if_nothing_is_owed_on_it(
        &self,
        moment_id: &str,
        now: i64,
    ) -> crate::error::Result<()> {
        if let Some(cid) = self.store.corpus_of_moment(moment_id).await?
            && !self.store.has_open_reminder_for_corpus(&cid).await?
            && self.store.corpus_was_read_as_reminder(&cid).await?
        {
            self.store.retire_corpus(&cid, now).await?;
        }
        Ok(())
    }

    /// The exact inverse of `complete_moment` and `complete_series`: the armed successor is deleted
    /// and the retired note restored.
    pub async fn uncomplete_moment(&self, id: &str) -> crate::error::Result<()> {
        let Some(m) = self.store.moment(id).await? else {
            return Ok(());
        };
        // While the row is still done, its `done_at` is the instant the successor was placed after.
        let reckoned = match (m.rule.as_deref(), m.slot.or(m.at)) {
            (Some(rule), Some(at)) => next_after_both(
                rule,
                at,
                zone(Some(&m.tz)),
                self.series_anchor_of(&m).await,
                m.done_at.unwrap_or(at),
            ),
            _ => None,
        };
        // Before the row is open again: a failure here leaves it done, to be pressed once more.
        if m.done_at.is_some() {
            self.show_the_note_again(&m.artifact_id).await?;
        }
        self.store.reopen(id, reckoned).await?;
        // Unconditional: a corpus that was never retired is already NULL here.
        if let Some(cid) = self.store.corpus_of_moment(id).await? {
            self.store.unretire_corpus(&cid).await?;
        }
        self.store.rearm_remind().await?;
        Ok(())
    }

    /// A finished note may have been hidden for another. With a reminder open it is wanted, whoever
    /// hid it: on a hidden note the reminder would never fire. Trash is left alone, and so is a note
    /// a person retired.
    async fn show_the_note_again(&self, artifact_id: &str) -> crate::error::Result<()> {
        use crate::store::actions::{Kind, UndoneBy};
        use crate::store::artifacts::ArtifactStatus;
        let note = self.store.get_artifact(artifact_id).await?;
        match note.status {
            ArtifactStatus::Trashed => return Ok(()),
            _ if note.superseded_by.is_some() => {}
            ArtifactStatus::Deprecated
                if self
                    .store
                    .open_action_on(artifact_id, Kind::Discard)
                    .await?
                    .is_some() => {}
            _ => return Ok(()),
        }
        self.reactivate(artifact_id).await?;
        // It may have been buried since, too.
        for kind in [Kind::Discard, Kind::Reap, Kind::Supersede] {
            self.store
                .undo_action_on(
                    artifact_id,
                    kind,
                    UndoneBy::Evidence,
                    "its reminder was opened again",
                )
                .await?;
        }
        Ok(())
    }

    /// The rule is restated on every save, so the row stops being the model's to re-read. Answers
    /// the id.
    pub async fn edit_reminder(
        &self,
        artifact_id: &str,
        at: i64,
        tz: &str,
        rule: Option<&str>,
    ) -> crate::error::Result<String> {
        if let Some(r) = rule {
            validate_rule_from(r, at, zone(Some(tz))).map_err(crate::error::Error::Validation)?;
        }
        let art = self.store.get_artifact(artifact_id).await?;
        let id = match self.store.open_due_for_artifact(artifact_id).await? {
            Some(m) => {
                if m.at != Some(at) || m.tz != tz {
                    self.store.move_moment(&m.id, at, tz).await?;
                }
                self.store.restate_rule(&m.id, rule).await?;
                m.id
            }
            None => {
                // The operator now makes it a reminder, so a past refusal is withdrawn rather than
                // left contradicting it.
                if let Some(cid) = art.corpus_id.as_deref() {
                    let mut meta = self.store.get_corpus(cid).await?.metadata;
                    if meta.is_object() && intent_refused(&meta, Intent::Remind) {
                        allow_intent(&mut meta, Intent::Remind);
                        self.store.set_corpus_metadata(cid, &meta).await?;
                    }
                }
                let id = self
                    .store
                    .insert_moment(&crate::store::moments::NewMoment {
                        artifact_id: artifact_id.to_string(),
                        kind: crate::store::moments::Kind::Due,
                        at: Some(at),
                        tz: tz.to_string(),
                        rule: rule.map(str::to_string),
                        source: crate::store::moments::Source::Set,
                        span: None,
                        series_id: None,
                    })
                    .await?;
                // A new reminder brings back the note a finished one retired.
                if let Some(cid) = self.store.corpus_of_moment(&id).await?
                    && self.store.is_retired(&cid).await?
                {
                    self.store.unretire_corpus(&cid).await?;
                }
                id
            }
        };
        self.store.rearm_remind().await?;
        Ok(id)
    }

    /// Every open row goes and the refusal is recorded, so a re-read does not file it again.
    pub async fn clear_reminder(&self, artifact_id: &str) -> crate::error::Result<bool> {
        self.refuse_reminder(artifact_id, true, None).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn an_artifact(core: &crate::core::Core, text: &str) -> String {
        let out = core
            .ingest_capture(crate::core::ingest::Capture::new(text, "ui"))
            .await
            .unwrap();
        crate::jobs::test_support::drain(core).await;
        core.store
            .artifacts_for_corpus(&out.id)
            .await
            .unwrap()
            .into_iter()
            .find(|c| c.in_results())
            .expect("a live artifact")
            .id
    }

    #[tokio::test]
    async fn an_invented_rule_taken_off_by_hand_stays_off_and_done_retires() {
        use crate::store::moments::{Kind, NewMoment, Source};
        let core = crate::core::test_support::test_core().await;
        let aid = an_artifact(&core, "Reisenthel Rucksack kaufen").await;
        let at = berlin()
            .with_ymd_and_hms(2026, 10, 27, 19, 0, 0)
            .unwrap()
            .timestamp();
        let invented = "FREQ=DAILY;INTERVAL=1;BYDAY=TU";
        core.store
            .insert_moment(&NewMoment {
                artifact_id: aid.clone(),
                kind: Kind::Due,
                at: Some(at),
                tz: "Europe/Berlin".into(),
                rule: Some(invented.into()),
                source: Source::Classified,
                span: None,
                series_id: None,
            })
            .await
            .unwrap();

        let id = core
            .edit_reminder(&aid, at, "Europe/Berlin", None)
            .await
            .unwrap();
        assert!(
            !core
                .store
                .set_rule_of_open_due(&aid, Some(at), invented)
                .await
                .unwrap(),
            "a re-read at the same instant leaves the operator's answer alone"
        );
        assert!(
            core.store
                .has_operator_moment(&aid, Kind::Due)
                .await
                .unwrap()
        );
        let m = core.store.moment(&id).await.unwrap().unwrap();
        assert_eq!(m.rule, None);
        assert_eq!(m.series_id, None);
        assert_eq!(
            m.source,
            Source::Classified,
            "how the date got here is unchanged"
        );

        assert!(core.complete_moment(&id).await.unwrap());
        assert!(
            core.store.open_due(0, i64::MAX).await.unwrap().is_empty(),
            "nothing armed"
        );
    }

    #[tokio::test]
    async fn an_entry_becomes_a_reminder_and_back() {
        use crate::store::moments::Source;
        let core = crate::core::test_support::test_core().await;
        let aid = an_artifact(&core, "Signal-Gruppe bereinigen").await;
        let at = berlin()
            .with_ymd_and_hms(2026, 10, 30, 11, 0, 0)
            .unwrap()
            .timestamp();

        let id = core
            .edit_reminder(&aid, at, "Europe/Berlin", Some("FREQ=WEEKLY"))
            .await
            .unwrap();
        let m = core.store.moment(&id).await.unwrap().unwrap();
        assert_eq!(m.source, Source::Set);
        assert_eq!(m.rule.as_deref(), Some("FREQ=WEEKLY"));
        assert_eq!(m.series_id.as_deref(), Some(id.as_str()));

        let later = at + 3_600;
        let again = core
            .edit_reminder(&aid, later, "Europe/Berlin", Some("FREQ=MONTHLY"))
            .await
            .unwrap();
        assert_eq!(again, id, "restated in place, not a second row");
        let m = core.store.moment(&id).await.unwrap().unwrap();
        assert_eq!(
            (m.at, m.rule.as_deref()),
            (Some(later), Some("FREQ=MONTHLY"))
        );

        assert!(
            core.edit_reminder(&aid, at, "Europe/Berlin", Some("FREQ=HOURLY"))
                .await
                .is_err(),
            "a rule outside the subset is refused, not stored"
        );

        assert!(core.clear_reminder(&aid).await.unwrap());
        assert!(
            core.store
                .open_due_for_artifact(&aid)
                .await
                .unwrap()
                .is_none()
        );
        let cid = core
            .store
            .get_artifact(&aid)
            .await
            .unwrap()
            .corpus_id
            .unwrap();
        let meta = core.store.get_corpus(&cid).await.unwrap().metadata;
        assert!(
            intent_refused(&meta, Intent::Remind),
            "a re-read does not file it again"
        );

        core.edit_reminder(&aid, at, "Europe/Berlin", None)
            .await
            .unwrap();
        let meta = core.store.get_corpus(&cid).await.unwrap().metadata;
        assert!(
            !intent_refused(&meta, Intent::Remind),
            "made a reminder by hand, the refusal is withdrawn"
        );
    }

    #[tokio::test]
    async fn a_counted_recurrence_stops_at_its_count() {
        use crate::store::moments::{Kind, NewMoment, Source};
        let core = crate::core::test_support::test_core().await;
        let out = core
            .ingest_capture(crate::core::ingest::Capture::new("Water the plants", "ui"))
            .await
            .unwrap();
        crate::jobs::test_support::drain(&core).await;
        let aid = core
            .store
            .artifacts_for_corpus(&out.id)
            .await
            .unwrap()
            .into_iter()
            .find(|c| c.in_results())
            .expect("a live artifact")
            .id;
        let rule = "FREQ=DAILY;COUNT=2";
        let first = core
            .store
            .insert_moment(&NewMoment {
                artifact_id: aid.clone(),
                kind: Kind::Due,
                at: Some(
                    berlin()
                        .with_ymd_and_hms(2026, 8, 31, 9, 0, 0)
                        .unwrap()
                        .timestamp(),
                ),
                tz: "Europe/Berlin".into(),
                rule: Some(rule.into()),
                source: Source::Cue,
                span: None,
                series_id: None,
            })
            .await
            .unwrap();

        core.complete_moment(&first).await.unwrap();
        assert_eq!(
            core.store.occurrences_of_rule(&aid, rule).await.unwrap(),
            2,
            "the second occurrence is armed"
        );
        let second = core.store.open_due(0, i64::MAX).await.unwrap();
        assert_eq!(second.len(), 1);
        core.complete_moment(&second[0].moment.id).await.unwrap();
        assert_eq!(
            core.store.occurrences_of_rule(&aid, rule).await.unwrap(),
            2,
            "two of two, and no third"
        );
        assert!(core.store.open_due(0, i64::MAX).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_counted_recurrence_with_several_rows_from_before_the_column_stops_on_its_count() {
        use crate::store::moments::{Kind, NewMoment, Source};
        let core = crate::core::test_support::test_core().await;
        let out = core
            .ingest_capture(crate::core::ingest::Capture::new("Feed the cat", "ui"))
            .await
            .unwrap();
        crate::jobs::test_support::drain(&core).await;
        let aid = core
            .store
            .artifacts_for_corpus(&out.id)
            .await
            .unwrap()
            .into_iter()
            .find(|c| c.in_results())
            .expect("a live artifact")
            .id;
        let rule = "FREQ=DAILY;COUNT=3";
        let mut rows = Vec::new();
        for day in [30, 31] {
            rows.push(
                core.store
                    .insert_moment(&NewMoment {
                        artifact_id: aid.clone(),
                        kind: Kind::Due,
                        at: Some(
                            berlin()
                                .with_ymd_and_hms(2026, 8, day, 9, 0, 0)
                                .unwrap()
                                .timestamp(),
                        ),
                        tz: "Europe/Berlin".into(),
                        rule: Some(rule.into()),
                        source: Source::Cue,
                        span: None,
                        series_id: None,
                    })
                    .await
                    .unwrap(),
            );
        }
        sqlx::query!(
            "UPDATE moments SET series_id = NULL WHERE artifact_id = ?",
            &aid
        )
        .execute(&core.store.pool)
        .await
        .unwrap();
        sqlx::query!(
            "UPDATE moments SET done_at = ? WHERE id = ?",
            crate::store::now() - 86_400,
            &rows[0]
        )
        .execute(&core.store.pool)
        .await
        .unwrap();

        core.complete_moment(&rows[1]).await.unwrap();
        let third = core.store.open_due(0, i64::MAX).await.unwrap();
        assert_eq!(third.len(), 1, "the third occurrence is armed");
        core.complete_moment(&third[0].moment.id).await.unwrap();

        assert!(
            core.store.open_due(0, i64::MAX).await.unwrap().is_empty(),
            "three of three, and a fourth was armed"
        );
    }

    #[tokio::test]
    async fn a_counted_recurrence_on_an_upgraded_base_still_stops() {
        use crate::store::moments::{Kind, NewMoment, Source};
        let core = crate::core::test_support::test_core().await;
        let out = core
            .ingest_capture(crate::core::ingest::Capture::new("Water the plants", "ui"))
            .await
            .unwrap();
        crate::jobs::test_support::drain(&core).await;
        let aid = core
            .store
            .artifacts_for_corpus(&out.id)
            .await
            .unwrap()
            .into_iter()
            .find(|c| c.in_results())
            .expect("a live artifact")
            .id;
        let rule = "FREQ=DAILY;COUNT=2";
        let first = core
            .store
            .insert_moment(&NewMoment {
                artifact_id: aid.clone(),
                kind: Kind::Due,
                at: Some(
                    berlin()
                        .with_ymd_and_hms(2026, 8, 31, 9, 0, 0)
                        .unwrap()
                        .timestamp(),
                ),
                tz: "Europe/Berlin".into(),
                rule: Some(rule.into()),
                source: Source::Cue,
                span: None,
                series_id: None,
            })
            .await
            .unwrap();
        sqlx::query!("UPDATE moments SET series_id = NULL WHERE id = ?", &first)
            .execute(&core.store.pool)
            .await
            .unwrap();

        core.complete_moment(&first).await.unwrap();
        let second = core.store.open_due(0, i64::MAX).await.unwrap();
        assert_eq!(second.len(), 1, "the second occurrence is armed");
        core.complete_moment(&second[0].moment.id).await.unwrap();

        assert!(
            core.store.open_due(0, i64::MAX).await.unwrap().is_empty(),
            "two of two, and the count started over"
        );
    }

    #[tokio::test]
    async fn a_recurrence_moved_off_its_next_occurrence_still_arms_one() {
        use crate::store::moments::{Kind, NewMoment, Source};
        let mut core = crate::core::test_support::test_core().await;
        let out = core
            .ingest_capture(crate::core::ingest::Capture::new("Take the tablets", "ui"))
            .await
            .unwrap();
        crate::jobs::test_support::drain(&core).await;
        let aid = core
            .store
            .artifacts_for_corpus(&out.id)
            .await
            .unwrap()
            .into_iter()
            .find(|c| c.in_results())
            .expect("a live artifact")
            .id;
        let rule = "FREQ=DAILY";
        let wed = berlin()
            .with_ymd_and_hms(2026, 9, 2, 9, 0, 0)
            .unwrap()
            .timestamp();
        let id = core
            .store
            .insert_moment(&NewMoment {
                artifact_id: aid.clone(),
                kind: Kind::Due,
                at: Some(wed),
                tz: "Europe/Berlin".into(),
                rule: Some(rule.into()),
                source: Source::Cue,
                span: None,
                series_id: None,
            })
            .await
            .unwrap();
        let tue = wed - 86_400;
        core.store
            .move_moment(&id, tue, "Europe/Berlin")
            .await
            .unwrap();

        core.clock = crate::core::context::Clock::Fixed(tue + 60);
        assert!(core.complete_moment(&id).await.unwrap());
        let open = core.store.open_due(0, i64::MAX).await.unwrap();
        assert_eq!(open.len(), 1, "the next occurrence is armed: {open:?}");
        assert_eq!(open[0].moment.at, Some(wed));
        assert_eq!(open[0].moment.rule.as_deref(), Some(rule));
    }

    #[tokio::test]
    async fn a_recurrence_does_not_arm_an_occurrence_that_is_already_there() {
        use crate::store::moments::{Kind, NewMoment, Source};
        let mut core = crate::core::test_support::test_core().await;
        let out = core
            .ingest_capture(crate::core::ingest::Capture::new("Water the plants", "ui"))
            .await
            .unwrap();
        crate::jobs::test_support::drain(&core).await;
        let aid = core
            .store
            .artifacts_for_corpus(&out.id)
            .await
            .unwrap()
            .into_iter()
            .find(|c| c.in_results())
            .expect("a live artifact")
            .id;
        let rule = "FREQ=DAILY";
        let day = |d| {
            berlin()
                .with_ymd_and_hms(2026, 9, d, 9, 0, 0)
                .unwrap()
                .timestamp()
        };
        let row = |at: i64| NewMoment {
            artifact_id: aid.clone(),
            kind: Kind::Due,
            at: Some(at),
            tz: "Europe/Berlin".into(),
            rule: Some(rule.into()),
            source: Source::Cue,
            span: None,
            series_id: None,
        };
        let first = core.store.insert_moment(&row(day(2))).await.unwrap();
        core.store.insert_moment(&row(day(3))).await.unwrap();
        core.clock = crate::core::context::Clock::Fixed(day(2) + 60);
        assert!(core.complete_moment(&first).await.unwrap());
        let open = core.store.open_due(0, i64::MAX).await.unwrap();
        assert_eq!(open.len(), 1, "no second row on the same instant: {open:?}");
        assert_eq!(open[0].moment.at, Some(day(3)));
    }

    async fn daily_from(core: &crate::core::Core, text: &str, at: i64) -> String {
        use crate::store::moments::{Kind, NewMoment, Source};
        let out = core
            .ingest_capture(crate::core::ingest::Capture::new(text, "ui"))
            .await
            .unwrap();
        crate::jobs::test_support::drain(core).await;
        let aid = core
            .store
            .artifacts_for_corpus(&out.id)
            .await
            .unwrap()
            .into_iter()
            .find(|c| c.in_results())
            .expect("a live artifact")
            .id;
        core.store
            .insert_moment(&NewMoment {
                artifact_id: aid,
                kind: Kind::Due,
                at: Some(at),
                tz: "Europe/Berlin".into(),
                rule: Some("FREQ=DAILY".into()),
                source: Source::Cue,
                span: None,
                series_id: None,
            })
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_recurrence_ticked_late_is_next_due_after_now() {
        let mut core = crate::core::test_support::test_core().await;
        let day = |d, h| {
            berlin()
                .with_ymd_and_hms(2026, 9, d, h, 0, 0)
                .unwrap()
                .timestamp()
        };
        let id = daily_from(&core, "Take the tablets", day(2, 9)).await;
        core.clock = crate::core::context::Clock::Fixed(day(5, 12));

        assert!(core.complete_moment(&id).await.unwrap());
        let open = core.store.open_due(0, i64::MAX).await.unwrap();
        assert_eq!(open.len(), 1, "one successor: {open:?}");
        assert_eq!(
            open[0].moment.at,
            Some(day(6, 9)),
            "the next nine o'clock after the tick, not three overdue days"
        );

        core.uncomplete_moment(&id).await.unwrap();
        let open = core.store.open_due(0, i64::MAX).await.unwrap();
        assert_eq!(
            open.len(),
            1,
            "the undo takes that successor back: {open:?}"
        );
        assert_eq!(open[0].moment.id, id);
    }

    fn berlin_at(d: u32, h: u32, m: u32) -> i64 {
        berlin()
            .with_ymd_and_hms(2026, 9, d, h, m, 0)
            .unwrap()
            .timestamp()
    }

    async fn complete_at(core: &mut crate::core::Core, id: &str, now: i64) -> Vec<i64> {
        core.clock = crate::core::context::Clock::Fixed(now);
        assert!(core.complete_moment(id).await.unwrap());
        let open = core.store.open_due(0, i64::MAX).await.unwrap();
        open.iter().filter_map(|r| r.moment.at).collect()
    }

    #[tokio::test]
    async fn moving_one_occurrence_leaves_the_series() {
        let mut core = crate::core::test_support::test_core().await;
        let id = daily_from(&core, "Take the tablets", berlin_at(1, 9, 0)).await;
        // A calendar may write the instant in UTC; the series stays on the reader's clock.
        core.store
            .move_one(&id, berlin_at(1, 15, 0), "UTC")
            .await
            .unwrap();
        // Twice: the series still counts from where it stood before the first.
        core.store
            .move_one(&id, berlin_at(1, 15, 1), "UTC")
            .await
            .unwrap();
        let m = core.store.moment(&id).await.unwrap().unwrap();
        assert_eq!(
            (m.at, m.slot, m.tz.as_str()),
            (
                Some(berlin_at(1, 15, 1)),
                Some(berlin_at(1, 9, 0)),
                "Europe/Berlin"
            )
        );
        assert_eq!(
            complete_at(&mut core, &id, berlin_at(1, 15, 5)).await,
            [berlin_at(2, 9, 0)]
        );

        let mut core = crate::core::test_support::test_core().await;
        // 1 September 2026 is a Tuesday.
        let id = daily_from(&core, "Put the bins out", berlin_at(1, 9, 0)).await;
        core.store
            .restate_rule(&id, Some("FREQ=WEEKLY"))
            .await
            .unwrap();
        core.store
            .move_one(&id, berlin_at(2, 9, 0), "Europe/Berlin")
            .await
            .unwrap();
        assert_eq!(
            complete_at(&mut core, &id, berlin_at(2, 9, 5)).await,
            [berlin_at(8, 9, 0)],
            "Tuesday again"
        );
    }

    #[tokio::test]
    async fn moving_one_occurrence_onto_the_next_does_not_end_the_series() {
        let mut core = crate::core::test_support::test_core().await;
        let id = daily_from(&core, "Take the tablets", berlin_at(1, 9, 0)).await;
        core.store
            .move_one(&id, berlin_at(2, 9, 0), "Europe/Berlin")
            .await
            .unwrap();
        assert_eq!(
            complete_at(&mut core, &id, berlin_at(1, 12, 0)).await,
            [berlin_at(2, 9, 0)],
            "the finished row does not stand in for the next one"
        );
    }

    #[tokio::test]
    async fn moving_in_engram_still_moves_the_series() {
        let mut core = crate::core::test_support::test_core().await;
        let first = daily_from(&core, "Take the tablets", berlin_at(1, 9, 0)).await;
        complete_at(&mut core, &first, berlin_at(1, 9, 5)).await;
        let id = core.store.open_due(0, i64::MAX).await.unwrap()[0]
            .moment
            .id
            .clone();
        core.store
            .move_one(&id, berlin_at(2, 11, 0), "Europe/Berlin")
            .await
            .unwrap();
        core.store
            .move_moment(&id, berlin_at(2, 15, 0), "Europe/Berlin")
            .await
            .unwrap();
        assert_eq!(core.store.moment(&id).await.unwrap().unwrap().slot, None);
        // One occurrence moved after the series was: the series keeps its new time.
        core.store
            .move_one(&id, berlin_at(2, 18, 0), "Europe/Berlin")
            .await
            .unwrap();
        assert_eq!(
            complete_at(&mut core, &id, berlin_at(2, 18, 5)).await,
            [berlin_at(3, 15, 0)]
        );
    }

    #[tokio::test]
    async fn reopening_a_moved_occurrence_takes_its_successor_back() {
        let mut core = crate::core::test_support::test_core().await;
        let id = daily_from(&core, "Take the tablets", berlin_at(1, 9, 0)).await;
        core.store
            .move_one(&id, berlin_at(1, 15, 0), "Europe/Berlin")
            .await
            .unwrap();
        complete_at(&mut core, &id, berlin_at(1, 15, 5)).await;
        core.uncomplete_moment(&id).await.unwrap();
        let open = core.store.open_due(0, i64::MAX).await.unwrap();
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0].moment.id, id);
        assert_eq!(open[0].moment.at, Some(berlin_at(1, 15, 0)));
    }

    #[tokio::test]
    async fn completing_again_does_not_arm_beside_a_successor_moved_alone() {
        let mut core = crate::core::test_support::test_core().await;
        let id = daily_from(&core, "Take the tablets", berlin_at(1, 9, 0)).await;
        complete_at(&mut core, &id, berlin_at(1, 9, 5)).await;
        let next = core.store.open_due(0, i64::MAX).await.unwrap().remove(0);
        core.store
            .move_one(&next.moment.id, berlin_at(2, 15, 0), "Europe/Berlin")
            .await
            .unwrap();
        core.uncomplete_moment(&id).await.unwrap();
        assert_eq!(
            complete_at(&mut core, &id, berlin_at(1, 9, 10)).await,
            [berlin_at(2, 15, 0)],
            "its slot is taken, wherever it was moved to"
        );
    }

    #[tokio::test]
    async fn reopening_spares_a_successor_named_since() {
        let mut core = crate::core::test_support::test_core().await;
        let id = daily_from(&core, "Take the tablets", berlin_at(1, 9, 0)).await;
        core.store
            .set_moment_label(&id, Some("Morning dose"))
            .await
            .unwrap();
        complete_at(&mut core, &id, berlin_at(1, 9, 5)).await;
        let next = core.store.open_due(0, i64::MAX).await.unwrap().remove(0);
        core.store
            .set_moment_label(&next.moment.id, Some("Half a dose"))
            .await
            .unwrap();
        core.uncomplete_moment(&id).await.unwrap();
        let left = core.store.moment(&next.moment.id).await.unwrap();
        assert_eq!(left.unwrap().label.as_deref(), Some("Half a dose"));

        core.store
            .set_moment_label(&next.moment.id, Some("Morning dose"))
            .await
            .unwrap();
        complete_at(&mut core, &id, berlin_at(1, 9, 5)).await;
        core.uncomplete_moment(&id).await.unwrap();
        let left = core.store.moment(&next.moment.id).await.unwrap();
        assert!(left.is_none(), "an inherited name is no mark of its own");
    }

    #[tokio::test]
    async fn the_next_occurrence_keeps_the_label() {
        let mut core = crate::core::test_support::test_core().await;
        let id = daily_from(&core, "Take the tablets", berlin_at(1, 9, 0)).await;
        core.store
            .set_moment_label(&id, Some("Morning dose"))
            .await
            .unwrap();
        complete_at(&mut core, &id, berlin_at(1, 9, 5)).await;
        let open = core.store.open_due(0, i64::MAX).await.unwrap();
        assert_eq!(open.len(), 1);
        assert_ne!(open[0].moment.id, id);
        assert_eq!(open[0].title, "Morning dose");
    }

    #[tokio::test]
    async fn a_completion_that_cannot_arm_its_successor_is_not_a_completion() {
        let mut core = crate::core::test_support::test_core().await;
        let at = berlin()
            .with_ymd_and_hms(2026, 9, 2, 9, 0, 0)
            .unwrap()
            .timestamp();
        let id = daily_from(&core, "Water the plants", at).await;
        core.clock = crate::core::context::Clock::Fixed(at + 60);
        // runtime: a trigger that exists only in this test.
        sqlx::query(
            "CREATE TRIGGER no_successor BEFORE INSERT ON moments WHEN NEW.source = 'armed'
             BEGIN SELECT RAISE(ABORT, 'refused'); END",
        )
        .execute(&core.store.pool)
        .await
        .unwrap();

        assert!(core.complete_moment(&id).await.is_err());
        let m = core.store.moment(&id).await.unwrap().unwrap();
        assert_eq!(
            m.done_at, None,
            "ticked off without a successor, the series would end silently"
        );
    }

    #[test]
    fn a_rule_with_no_occurrence_after_its_date_is_refused() {
        let wed = berlin()
            .with_ymd_and_hms(2026, 9, 2, 9, 0, 0)
            .unwrap()
            .timestamp();
        let z = berlin();
        assert!(
            validate_rule_from("FREQ=DAILY;INTERVAL=7;BYDAY=TU", wed, z).is_err(),
            "every seventh day from a Wednesday is never a Tuesday"
        );
        assert!(validate_rule_from("FREQ=DAILY;INTERVAL=7;BYDAY=WE", wed, z).is_ok());
        assert!(validate_rule_from("FREQ=YEARLY;BYMONTHDAY=31", wed, z).is_err());
        assert!(
            validate_rule_from("FREQ=DAILY;UNTIL=20200101", wed, z).is_ok(),
            "a rule that has run out is not malformed"
        );
        assert!(validate_rule_from("FREQ=HOURLY", wed, z).is_err());
    }

    #[tokio::test]
    async fn a_hand_set_rule_that_never_recurs_from_its_date_is_refused() {
        let core = crate::core::test_support::test_core().await;
        let wed = berlin()
            .with_ymd_and_hms(2027, 9, 1, 9, 0, 0)
            .unwrap()
            .timestamp();
        let id = daily_from(&core, "Put the bins out", wed).await;
        let aid = core.store.moment(&id).await.unwrap().unwrap().artifact_id;
        let refused = core
            .edit_reminder(
                &aid,
                wed,
                "Europe/Berlin",
                Some("FREQ=DAILY;INTERVAL=7;BYDAY=TU"),
            )
            .await;
        assert!(
            refused.is_err(),
            "stored, it would fire once and never again"
        );
        let m = core.store.moment(&id).await.unwrap().unwrap();
        assert_eq!(
            m.rule.as_deref(),
            Some("FREQ=DAILY"),
            "the row is untouched"
        );
    }

    #[test]
    fn examples_come_from_the_prototypes_in_the_readers_language() {
        let remind = examples_for("de-DE,de;q=0.9,en;q=0.8");
        assert!(remind.starts_with("erinnere mich"), "{remind}");

        let remind = examples_for("");
        assert!(
            remind.starts_with("remind me"),
            "English is the fallback: {remind}"
        );

        let remind = examples_for("xx-YY");
        assert!(
            remind.starts_with("remind me"),
            "an unknown language falls back too"
        );
    }

    #[test]
    fn every_language_carries_reminders_and_no_sentence_twice() {
        let langs: std::collections::BTreeSet<&str> =
            PROTOTYPES.iter().map(|(_, l, _)| *l).collect();
        assert!(
            langs.contains("en"),
            "English is the fallback and must exist"
        );
        for l in &langs {
            let n = PROTOTYPES
                .iter()
                .filter(|(i, x, _)| *i == Intent::Remind && x == l)
                .count();
            assert!(n >= 2, "{l} has {n} remind prototypes");
            assert!(!examples_for(l).is_empty(), "{l} resolves to an example");
        }
        let mut seen = std::collections::BTreeSet::new();
        for (_, _, p) in PROTOTYPES {
            assert!(seen.insert(*p), "duplicate prototype: {p}");
        }
    }

    #[test]
    fn a_refusal_is_recorded_and_withdrawn() {
        let mut meta = serde_json::json!({});
        assert!(!intent_refused(&meta, Intent::Remind));
        refuse_intent(&mut meta, Intent::Remind);
        refuse_intent(&mut meta, Intent::Remind);
        assert_eq!(
            meta["intent_refused"],
            serde_json::json!(["remind"]),
            "idempotent"
        );
        assert!(intent_refused(&meta, Intent::Remind));

        allow_intent(&mut meta, Intent::Remind);
        assert!(!intent_refused(&meta, Intent::Remind));
        assert!(
            meta.get("intent_refused").is_none(),
            "the last one takes the key with it"
        );

        let mut old = serde_json::json!({"intent_refused": ["journal"]});
        assert!(!intent_refused(&old, Intent::Remind));
        allow_intent(&mut old, Intent::Remind);
        assert_eq!(old["intent_refused"], serde_json::json!(["journal"]));
    }

    fn berlin() -> chrono_tz::Tz {
        chrono_tz::Tz::Europe__Berlin
    }

    #[test]
    fn a_year_no_calendar_can_spell_is_refused_rather_than_panicked_over() {
        let ceiling = chrono::NaiveDateTime::MAX;
        assert_eq!(resolve_local(ceiling, berlin()), None);
        assert_eq!(resolve_local(chrono::NaiveDateTime::MIN, berlin()), None);
        let past_9999 = chrono::NaiveDate::from_ymd_opt(20_000, 1, 1)
            .expect("chrono spells it even though a moment may not")
            .and_hms_opt(0, 0, 0)
            .unwrap();
        assert_eq!(resolve_local(past_9999, berlin()), None);
        // The bound is on the instant, not the local year, so 10000-01-01 east of UTC is still
        // allowed.
        let just_inside = chrono::NaiveDate::from_ymd_opt(10_000, 1, 1)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap();
        assert!(resolve_local(just_inside, berlin()).is_some_and(|at| at <= END_OF_9999));
        let ordinary = chrono::NaiveDate::from_ymd_opt(2026, 9, 11)
            .unwrap()
            .and_hms_opt(9, 0, 0)
            .unwrap();
        let at = resolve_local(ordinary, berlin()).expect("an ordinary date");
        assert!((YEAR_ONE..=END_OF_9999).contains(&at));
    }
    fn local(at: i64) -> String {
        berlin()
            .timestamp_opt(at, 0)
            .unwrap()
            .format("%Y-%m-%d %H:%M")
            .to_string()
    }

    #[test]
    fn the_subset_is_accepted_and_the_rest_refused() {
        for ok in [
            "FREQ=DAILY",
            "FREQ=WEEKLY;BYDAY=MO,WE",
            "FREQ=MONTHLY;BYMONTHDAY=1",
            "FREQ=YEARLY",
            "FREQ=WEEKLY;INTERVAL=2;UNTIL=20271231T000000Z",
            "FREQ=DAILY;COUNT=5",
        ] {
            assert!(validate_rule(ok).is_ok(), "{ok}");
        }
        for bad in [
            "FREQ=HOURLY",
            "FREQ=WEEKLY;BYDAY=2MO",
            "BYDAY=MO",
            "FREQ=WEEKLY;BYSETPOS=1",
            "",
            "FREQ=DAILY;INTERVAL=0",
            "FREQ=DAILY;INTERVAL=4000000000",
            "FREQ=DAILY;BYMONTHDAY=15",
            "FREQ=WEEKLY;BYMONTHDAY=15",
        ] {
            assert!(validate_rule(bad).is_err(), "{bad}");
        }
        assert_eq!(
            rule_count("FREQ=DAILY;COUNT=5"),
            Some(5),
            "COUNT is kept, not discarded"
        );
        assert_eq!(rule_count("FREQ=DAILY"), None);
    }

    #[test]
    fn weekly_keeps_the_wall_clock_across_dst() {
        // Monday 2026-10-19 09:00 CEST → Monday 2026-10-26 09:00 CET (DST ends 25 Oct).
        let at = berlin()
            .with_ymd_and_hms(2026, 10, 19, 9, 0, 0)
            .unwrap()
            .timestamp();
        let next = next_after("FREQ=WEEKLY;BYDAY=MO", at, berlin()).unwrap();
        assert_eq!(local(next), "2026-10-26 09:00");
        assert_eq!(
            next - at,
            7 * 86_400 + 3_600,
            "one week and the hour DST gave back"
        );
    }

    #[test]
    fn a_spring_forward_does_not_move_a_daily_reminder_for_good() {
        let anchor = berlin()
            .with_ymd_and_hms(2027, 3, 26, 2, 30, 0)
            .unwrap()
            .timestamp();
        let gap_day = next_after("FREQ=DAILY", anchor, berlin()).unwrap();
        assert_eq!(
            local(gap_day),
            "2027-03-27 02:30",
            "the day before the change"
        );
        let rolled = next_after("FREQ=DAILY", gap_day, berlin()).unwrap();
        assert_eq!(
            local(rolled),
            "2027-03-28 03:00",
            "the Sunday has no 02:30, so the occurrence rolls out of the gap"
        );

        assert_eq!(
            local(next_after("FREQ=DAILY", rolled, berlin()).unwrap()),
            "2027-03-29 03:00",
            "unanchored, the roll becomes the new time"
        );
        assert_eq!(
            local(next_after_anchored("FREQ=DAILY", rolled, berlin(), Some(anchor)).unwrap()),
            "2027-03-29 02:30",
            "anchored, the reminder goes back to the time it was set for"
        );
    }

    #[test]
    fn byday_picks_the_next_listed_day() {
        let mon = berlin()
            .with_ymd_and_hms(2026, 8, 31, 9, 0, 0)
            .unwrap()
            .timestamp();
        assert_eq!(
            local(next_after("FREQ=WEEKLY;BYDAY=MO,WE", mon, berlin()).unwrap()),
            "2026-09-02 09:00"
        );
    }

    #[test]
    fn a_byday_list_is_bounded_by_the_days_that_exist() {
        assert_eq!(
            parse_rule("FREQ=WEEKLY;BYDAY=MO,MO,MO,TU,MO")
                .unwrap()
                .by_day,
            vec![Weekday::Mon, Weekday::Tue]
        );
        let huge = format!(
            "FREQ=MONTHLY;INTERVAL=100;BYDAY={}",
            "MO,".repeat(50_000) + "MO"
        );
        assert_eq!(parse_rule(&huge).unwrap().by_day, vec![Weekday::Mon]);
        let mon = berlin()
            .with_ymd_and_hms(2026, 8, 31, 9, 0, 0)
            .unwrap()
            .timestamp();
        assert_eq!(
            local(next_after("FREQ=WEEKLY;BYDAY=MO,WE,MO,WE", mon, berlin()).unwrap()),
            "2026-09-02 09:00"
        );
    }

    #[test]
    fn monthly_on_the_31st_skips_short_months() {
        let at = berlin()
            .with_ymd_and_hms(2026, 8, 31, 9, 0, 0)
            .unwrap()
            .timestamp();
        assert_eq!(
            local(next_after("FREQ=MONTHLY;BYMONTHDAY=31", at, berlin()).unwrap()),
            "2026-10-31 09:00"
        );
    }

    #[test]
    fn until_ends_the_rule() {
        let at = berlin()
            .with_ymd_and_hms(2026, 8, 31, 9, 0, 0)
            .unwrap()
            .timestamp();
        assert!(next_after("FREQ=DAILY;UNTIL=20260831T235959Z", at, berlin()).is_none());
        assert!(next_after("FREQ=DAILY;UNTIL=20260901T235959Z", at, berlin()).is_some());
    }

    #[test]
    fn a_date_only_until_is_the_readers_day_not_a_utc_instant() {
        let la: Tz = "America/Los_Angeles".parse().unwrap();
        let at = la
            .with_ymd_and_hms(2026, 8, 31, 18, 0, 0)
            .unwrap()
            .timestamp();
        let next = next_after("FREQ=DAILY;UNTIL=20260901", at, la)
            .expect("the last day the operator named was dropped");
        assert_eq!(
            la.timestamp_opt(next, 0)
                .unwrap()
                .format("%Y-%m-%d %H:%M")
                .to_string(),
            "2026-09-01 18:00"
        );
        assert!(next_after("FREQ=DAILY;UNTIL=20260901", next, la).is_none());

        // The `Z` form means its UTC instant for everyone.
        assert!(next_after("FREQ=DAILY;UNTIL=20260901T000000Z", at, la).is_none());
    }

    #[test]
    fn a_floating_until_is_a_wall_clock_in_the_readers_zone() {
        let la: Tz = "America/Los_Angeles".parse().unwrap();
        let at = la
            .with_ymd_and_hms(2026, 8, 31, 18, 0, 0)
            .unwrap()
            .timestamp();
        let next = next_after("FREQ=DAILY;UNTIL=20260901T235959", at, la)
            .expect("a floating UNTIL is not a rule outside the subset");
        assert_eq!(
            la.timestamp_opt(next, 0)
                .unwrap()
                .format("%Y-%m-%d %H:%M")
                .to_string(),
            "2026-09-01 18:00"
        );
        assert!(next_after("FREQ=DAILY;UNTIL=20260901T235959", next, la).is_none());
        assert!(next_after("FREQ=DAILY;UNTIL=20260901T235959", at, la).is_some());
    }

    #[test]
    fn interval_and_yearly() {
        let at = berlin()
            .with_ymd_and_hms(2026, 8, 31, 9, 0, 0)
            .unwrap()
            .timestamp();
        assert_eq!(
            local(next_after("FREQ=DAILY;INTERVAL=3", at, berlin()).unwrap()),
            "2026-09-03 09:00"
        );
        assert_eq!(
            local(next_after("FREQ=YEARLY", at, berlin()).unwrap()),
            "2027-08-31 09:00"
        );
    }

    #[test]
    fn a_weekly_interval_counts_calendar_weeks_not_day_blocks() {
        let wed = resolve_local(
            chrono::NaiveDate::from_ymd_opt(2026, 9, 2)
                .unwrap()
                .and_hms_opt(9, 0, 0)
                .unwrap(),
            berlin(),
        )
        .unwrap();
        let next = next_after("FREQ=WEEKLY;INTERVAL=2;BYDAY=MO", wed, berlin()).unwrap();
        assert_eq!(local(next), "2026-09-14 09:00");
    }

    #[test]
    fn byday_narrows_a_daily_rule_instead_of_being_ignored() {
        let fri = berlin()
            .with_ymd_and_hms(2026, 9, 4, 9, 0, 0)
            .unwrap()
            .timestamp();
        assert_eq!(
            local(next_after("FREQ=DAILY;BYDAY=MO,TU,WE,TH,FR", fri, berlin()).unwrap()),
            "2026-09-07 09:00",
            "the weekend is skipped, not fired through"
        );
    }

    #[test]
    fn byday_under_monthly_names_every_such_weekday_of_the_month() {
        let mon = berlin()
            .with_ymd_and_hms(2026, 9, 7, 9, 0, 0)
            .unwrap()
            .timestamp();
        assert_eq!(
            local(next_after("FREQ=MONTHLY;BYDAY=MO", mon, berlin()).unwrap()),
            "2026-09-14 09:00"
        );
    }

    #[test]
    fn monthly_with_both_parts_is_their_intersection() {
        let at = berlin()
            .with_ymd_and_hms(2026, 9, 13, 9, 0, 0)
            .unwrap()
            .timestamp();
        assert_eq!(
            local(next_after("FREQ=MONTHLY;BYMONTHDAY=13;BYDAY=SU", at, berlin()).unwrap()),
            "2026-12-13 09:00"
        );
    }

    #[test]
    fn bymonthday_moves_a_yearly_rule_off_the_origin_day() {
        let at = berlin()
            .with_ymd_and_hms(2026, 8, 31, 9, 0, 0)
            .unwrap()
            .timestamp();
        assert_eq!(
            local(next_after("FREQ=YEARLY;BYMONTHDAY=15", at, berlin()).unwrap()),
            "2027-08-15 09:00"
        );
    }

    #[test]
    fn byday_under_yearly_is_refused_rather_than_ignored() {
        assert!(validate_rule("FREQ=YEARLY;BYDAY=MO").is_err());
        assert!(validate_rule("FREQ=DAILY;BYDAY=MO").is_ok());
        assert!(validate_rule("FREQ=MONTHLY;BYDAY=MO").is_ok());
    }

    #[test]
    fn a_time_in_the_spring_forward_gap_rolls_to_the_gap_close() {
        let dt = chrono::NaiveDate::from_ymd_opt(2027, 3, 28)
            .unwrap()
            .and_hms_opt(2, 30, 0)
            .unwrap();
        let ts = resolve_local(dt, berlin()).unwrap();
        assert_eq!(local(ts), "2027-03-28 03:00");
    }

    fn at_nine(y: i32, m: u32, d: u32) -> i64 {
        berlin()
            .with_ymd_and_hms(y, m, d, 9, 0, 0)
            .unwrap()
            .timestamp()
    }

    fn dates(rule: &str, from: i64, n: usize) -> Vec<String> {
        std::iter::successors(next_after(rule, from, berlin()), |at| {
            next_after(rule, *at, berlin())
        })
        .take(n)
        .map(local)
        .collect()
    }

    #[test]
    fn second_tuesday_and_last_friday() {
        assert_eq!(
            dates("FREQ=MONTHLY;BYDAY=2TU", at_nine(2026, 9, 8), 3),
            ["2026-10-13 09:00", "2026-11-10 09:00", "2026-12-08 09:00"]
        );
        assert_eq!(
            dates("FREQ=MONTHLY;BYDAY=-1FR", at_nine(2026, 9, 25), 3),
            ["2026-10-30 09:00", "2026-11-27 09:00", "2026-12-25 09:00"]
        );
        assert_eq!(
            dates(
                "FREQ=MONTHLY;INTERVAL=2;BYDAY=1MO,3MO",
                at_nine(2026, 9, 7),
                3
            ),
            ["2026-09-21 09:00", "2026-11-02 09:00", "2026-11-16 09:00"]
        );
        assert_eq!(
            dates("FREQ=MONTHLY;BYDAY=1MO,FR", at_nine(2026, 9, 25), 3),
            ["2026-10-02 09:00", "2026-10-05 09:00", "2026-10-09 09:00"],
            "a plain weekday beside an ordinal still names each one"
        );
        assert!(
            validate_rule_from("FREQ=MONTHLY;BYDAY=2TU", at_nine(2026, 9, 8), berlin()).is_ok()
        );
    }

    #[test]
    fn a_fifth_monday_skips_months_without_one() {
        assert_eq!(
            dates("FREQ=MONTHLY;BYDAY=5MO", at_nine(2026, 8, 31), 2),
            ["2026-11-30 09:00", "2027-03-29 09:00"]
        );
        assert_eq!(
            dates("FREQ=MONTHLY;BYDAY=-5MO", at_nine(2026, 8, 3), 2),
            ["2026-11-02 09:00", "2027-03-01 09:00"]
        );
    }

    #[test]
    fn ordinals_with_a_month_day_are_refused() {
        for bad in [
            "FREQ=MONTHLY;BYDAY=2TU;BYMONTHDAY=13",
            "FREQ=MONTHLY;BYMONTHDAY=13;BYDAY=2TU",
            "FREQ=MONTHLY;BYDAY=0TU",
            "FREQ=MONTHLY;BYDAY=6TU",
            "FREQ=MONTHLY;BYDAY=-6TU",
            "FREQ=MONTHLY;BYDAY=2",
            "FREQ=MONTHLY;BYDAY=-TU",
            "FREQ=MONTHLY;BYDAY=2ü",
            "FREQ=WEEKLY;BYDAY=2TU",
            "FREQ=DAILY;BYDAY=2TU",
            "FREQ=YEARLY;BYDAY=2TU",
        ] {
            assert!(validate_rule(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn what_other_programs_add_to_a_rule_is_dropped() {
        // Tuesday 8 December 2026.
        let at = at_nine(2026, 12, 8);
        for (raw, ours) in [
            ("FREQ=WEEKLY;WKST=MO", "FREQ=WEEKLY"),
            ("freq=weekly;byday=tu;", "FREQ=WEEKLY;BYDAY=TU"),
            ("FREQ=WEEKLY;WKST=SU;BYDAY=TU", "FREQ=WEEKLY;BYDAY=TU"),
            ("FREQ=MONTHLY;INTERVAL=2;WKST=SU", "FREQ=MONTHLY;INTERVAL=2"),
            ("FREQ=WEEKLY;INTERVAL=2;WKST=MO", "FREQ=WEEKLY;INTERVAL=2"),
            ("FREQ=YEARLY;BYMONTH=12", "FREQ=YEARLY"),
            ("FREQ=YEARLY;BYMONTHDAY=8;BYMONTH=12", "FREQ=YEARLY"),
            ("FREQ=MONTHLY;BYDAY=TU;BYSETPOS=2", "FREQ=MONTHLY;BYDAY=2TU"),
            (
                "FREQ=MONTHLY;BYSETPOS=-1;BYDAY=FR",
                "FREQ=MONTHLY;BYDAY=-1FR",
            ),
            (
                "FREQ=DAILY;COUNT=5;UNTIL=20271231T000000Z",
                "FREQ=DAILY;COUNT=5;UNTIL=20271231T000000Z",
            ),
        ] {
            assert_eq!(adopt_rule(raw, at, berlin()).as_deref(), Ok(ours), "{raw}");
        }
        for bad in [
            "FREQ=WEEKLY;INTERVAL=2;WKST=SU",
            "FREQ=WEEKLY;WKST=XX",
            "FREQ=YEARLY;BYMONTH=11",
            // Every month's 8th, by RFC 5545.
            "FREQ=YEARLY;BYMONTHDAY=8",
            "FREQ=YEARLY;BYMONTHDAY=8;BYMONTH=11",
            "FREQ=YEARLY;BYMONTH=6,12",
            "FREQ=MONTHLY;BYMONTH=12",
            "FREQ=MONTHLY;BYDAY=MO,TU;BYSETPOS=1",
            "FREQ=MONTHLY;BYDAY=2TU;BYSETPOS=1",
            "FREQ=MONTHLY;BYDAY=TU;BYSETPOS=6",
            "FREQ=MONTHLY;BYDAY=TU;BYSETPOS=1,2",
            "FREQ=MONTHLY;BYSETPOS=1",
            "FREQ=MONTHLY;BYDAY=TU;BYDAY=WE;BYSETPOS=1",
            "FREQ=WEEKLY;BYDAY=TU;BYSETPOS=1",
            "FREQ=HOURLY",
            "FREQ=DAILY;INTERVAL=7;BYDAY=WE",
            "",
        ] {
            assert!(adopt_rule(bad, at, berlin()).is_err(), "{bad}");
        }
        // The month is the reader's: 00:30 in Berlin is still December in UTC.
        let new_year = berlin()
            .with_ymd_and_hms(2027, 1, 1, 0, 30, 0)
            .unwrap()
            .timestamp();
        assert!(adopt_rule("FREQ=YEARLY;BYMONTH=1", new_year, berlin()).is_ok());
    }

    async fn open_ids(core: &crate::core::Core) -> Vec<String> {
        let open = core.store.open_due(0, i64::MAX).await.unwrap();
        open.into_iter().map(|r| r.moment.id).collect()
    }

    #[tokio::test]
    async fn a_given_next_date_is_armed() {
        let mut core = crate::core::test_support::test_core().await;
        let id = daily_from(&core, "Take the tablets", berlin_at(1, 9, 0)).await;
        core.store
            .set_moment_label(&id, Some("Morning dose"))
            .await
            .unwrap();
        core.clock = crate::core::context::Clock::Fixed(berlin_at(1, 9, 5));
        // Two rows are there soon, and the rule counts to two: rows do not end this series.
        let rule = "FREQ=WEEKLY;COUNT=2";
        let second = core
            .complete_series(&id, Some(berlin_at(4, 9, 0)), rule)
            .await
            .unwrap()
            .open()
            .expect("the next one is open");
        let m = core.store.moment(&second).await.unwrap().unwrap();
        assert_eq!(
            m.at,
            Some(berlin_at(4, 9, 0)),
            "the given date, not the 2nd"
        );
        assert_eq!(m.rule.as_deref(), Some(rule));
        assert_eq!(m.series_id.as_deref(), Some(id.as_str()));
        assert_eq!(m.label.as_deref(), Some("Morning dose"));
        let done = core.store.moment(&id).await.unwrap().unwrap();
        assert_eq!(done.done_at, Some(berlin_at(1, 9, 5)));

        let third = core
            .complete_series(&second, Some(berlin_at(5, 9, 0)), rule)
            .await
            .unwrap()
            .open()
            .expect("not counted by rows");
        assert_eq!(open_ids(&core).await, [third]);
    }

    #[tokio::test]
    async fn a_given_date_is_armed_beside_another_reminder_at_that_instant() {
        let mut core = crate::core::test_support::test_core().await;
        let id = daily_from(&core, "Take the tablets", berlin_at(1, 9, 0)).await;
        let aid = core.store.moment(&id).await.unwrap().unwrap().artifact_id;
        let other = core
            .store
            .insert_moment(&crate::store::moments::NewMoment {
                artifact_id: aid,
                kind: crate::store::moments::Kind::Due,
                at: Some(berlin_at(2, 9, 0)),
                tz: "Europe/Berlin".into(),
                rule: None,
                source: crate::store::moments::Source::Set,
                span: None,
                series_id: None,
            })
            .await
            .unwrap();
        core.clock = crate::core::context::Clock::Fixed(berlin_at(1, 9, 5));
        let next = core
            .complete_series(&id, Some(berlin_at(2, 9, 0)), "FREQ=DAILY")
            .await
            .unwrap()
            .open()
            .expect("another reminder does not end the series");
        assert_ne!(next, other);
        assert_eq!(open_ids(&core).await.len(), 2);
    }

    #[tokio::test]
    async fn the_last_date_arms_nothing() {
        let mut core = crate::core::test_support::test_core().await;
        let id = daily_from(&core, "Take the tablets", berlin_at(1, 9, 0)).await;
        core.clock = crate::core::context::Clock::Fixed(berlin_at(1, 9, 5));
        assert_eq!(
            core.complete_series(&id, None, "FREQ=DAILY").await.unwrap(),
            Completed::Last
        );
        assert_eq!(
            core.complete_series(&id, None, "FREQ=DAILY").await.unwrap(),
            Completed::Before,
            "who finished it, and why nothing follows, is not known here"
        );
        assert!(open_ids(&core).await.is_empty());
        core.uncomplete_moment(&id).await.unwrap();
        assert_eq!(open_ids(&core).await, [id]);
        assert!(
            core.complete_series("no-such-row", None, "FREQ=DAILY")
                .await
                .is_err(),
            "a row that is not there is not a series at its end"
        );
    }

    #[tokio::test]
    async fn completed_twice_arms_once() {
        let mut core = crate::core::test_support::test_core().await;
        let id = daily_from(&core, "Take the tablets", berlin_at(1, 9, 0)).await;
        core.clock = crate::core::context::Clock::Fixed(berlin_at(1, 9, 5));
        let first = core
            .complete_series(&id, Some(berlin_at(4, 9, 0)), "FREQ=DAILY")
            .await
            .unwrap();
        for next in [Some(berlin_at(4, 9, 0)), Some(berlin_at(6, 9, 0)), None] {
            let again = core.complete_series(&id, next, "FREQ=DAILY").await.unwrap();
            assert_eq!(again, first);
        }
        assert_eq!(open_ids(&core).await, [first.open().unwrap()]);
    }

    #[tokio::test]
    async fn an_undo_takes_the_given_date_back() {
        let mut core = crate::core::test_support::test_core().await;
        let id = daily_from(&core, "Take the tablets", berlin_at(1, 9, 0)).await;
        core.clock = crate::core::context::Clock::Fixed(berlin_at(1, 9, 5));
        let rule = "FREQ=WEEKLY";
        let second = core
            .complete_series(&id, Some(berlin_at(4, 9, 0)), rule)
            .await
            .unwrap()
            .open()
            .unwrap();
        core.uncomplete_moment(&id).await.unwrap();
        assert_eq!(open_ids(&core).await, [id.as_str()]);
        assert!(core.store.moment(&second).await.unwrap().is_none());

        // Of two finished ones, each undo takes back only what that one armed.
        let second = core
            .complete_series(&id, Some(berlin_at(4, 9, 0)), rule)
            .await
            .unwrap()
            .open()
            .unwrap();
        let third = core
            .complete_series(&second, Some(berlin_at(6, 9, 0)), rule)
            .await
            .unwrap()
            .open()
            .unwrap();
        core.uncomplete_moment(&id).await.unwrap();
        assert_eq!(open_ids(&core).await, [id.as_str(), third.as_str()]);
        core.uncomplete_moment(&second).await.unwrap();
        assert_eq!(open_ids(&core).await, [id.as_str(), second.as_str()]);
        // Pressed again on an open row, it takes nothing.
        core.uncomplete_moment(&id).await.unwrap();
        assert_eq!(open_ids(&core).await, [id.as_str(), second.as_str()]);
    }

    #[tokio::test]
    async fn a_late_undo_leaves_what_a_later_completion_armed() {
        let mut core = crate::core::test_support::test_core().await;
        let rule = "FREQ=DAILY";
        let first = daily_from(&core, "Take the tablets", berlin_at(1, 9, 0)).await;
        // Ticked on day 3: reckoned from then, the first one's successor would be day 3 as well.
        core.clock = crate::core::context::Clock::Fixed(berlin_at(3, 8, 0));
        let second = core
            .complete_series(&first, Some(berlin_at(2, 9, 0)), rule)
            .await
            .unwrap()
            .open()
            .unwrap();
        let third = core
            .complete_series(&second, Some(berlin_at(3, 9, 0)), rule)
            .await
            .unwrap()
            .open()
            .unwrap();
        core.uncomplete_moment(&first).await.unwrap();
        assert_eq!(open_ids(&core).await, [first.as_str(), third.as_str()]);
        core.uncomplete_moment(&second).await.unwrap();
        assert_eq!(open_ids(&core).await, [first.as_str(), second.as_str()]);
    }

    #[tokio::test]
    async fn an_undo_takes_back_a_next_date_moved_with_its_series() {
        // To 15:00 for good, and away and back again.
        for hours in [&[15][..], &[15, 9]] {
            let mut core = crate::core::test_support::test_core().await;
            let id = daily_from(&core, "Take the tablets", berlin_at(1, 9, 0)).await;
            complete_at(&mut core, &id, berlin_at(1, 9, 5)).await;
            let next = open_ids(&core).await.remove(0);
            for &h in hours {
                core.store
                    .move_moment(&next, berlin_at(2, h, 0), "Europe/Berlin")
                    .await
                    .unwrap();
            }
            core.uncomplete_moment(&id).await.unwrap();
            assert_eq!(open_ids(&core).await, [id], "{hours:?}");
        }
    }

    #[tokio::test]
    async fn an_undo_takes_back_what_was_armed_beside_an_earlier_next_date() {
        // The earlier one was pushed, so it stays at the first undo; or it was finished meanwhile.
        for is_finished in [false, true] {
            let mut core = crate::core::test_support::test_core().await;
            let first = daily_from(&core, "Take the tablets", berlin_at(1, 9, 0)).await;
            complete_at(&mut core, &first, berlin_at(1, 9, 5)).await;
            let second = open_ids(&core).await.remove(0);
            core.store
                .mark_notified(std::slice::from_ref(&second), berlin_at(2, 9, 0))
                .await
                .unwrap();
            let mut left = vec![first.clone(), second.clone()];
            if is_finished {
                complete_at(&mut core, &second, berlin_at(2, 9, 5)).await;
                left[1] = open_ids(&core).await.remove(0);
            }
            core.uncomplete_moment(&first).await.unwrap();
            assert_eq!(open_ids(&core).await, left);
            // A day later than what stands: a third one is armed beside it.
            let late = if is_finished { 3 } else { 2 };
            complete_at(&mut core, &first, berlin_at(late, 10, 0)).await;
            assert_eq!(open_ids(&core).await.len(), 2);
            core.uncomplete_moment(&first).await.unwrap();
            assert_eq!(open_ids(&core).await, left);
        }
    }

    #[tokio::test]
    async fn an_open_row_at_the_given_date_takes_the_new_rule() {
        let mut core = crate::core::test_support::test_core().await;
        let id = daily_from(&core, "Take the tablets", berlin_at(1, 9, 0)).await;
        core.clock = crate::core::context::Clock::Fixed(berlin_at(1, 9, 5));
        let give = |rule| core.complete_series(&id, Some(berlin_at(4, 9, 0)), rule);
        let next = give("FREQ=DAILY").await.unwrap().open().unwrap();
        // Named since, so the undo leaves it standing.
        core.store
            .set_moment_label(&next, Some("Half a dose"))
            .await
            .unwrap();
        core.uncomplete_moment(&id).await.unwrap();
        let again = give("FREQ=WEEKLY").await.unwrap();
        assert_eq!(again, Completed::Open(next.clone()));
        let m = core.store.moment(&next).await.unwrap().unwrap();
        assert_eq!(m.rule.as_deref(), Some("FREQ=WEEKLY"));
        assert_eq!(m.label.as_deref(), Some("Half a dose"));
    }

    #[tokio::test]
    async fn an_undo_spares_a_given_date_someone_has_touched() {
        let mut core = crate::core::test_support::test_core().await;
        let id = daily_from(&core, "Take the tablets", berlin_at(1, 9, 0)).await;
        core.clock = crate::core::context::Clock::Fixed(berlin_at(1, 9, 5));
        let next = core
            .complete_series(&id, Some(berlin_at(4, 9, 0)), "FREQ=WEEKLY")
            .await
            .unwrap()
            .open()
            .unwrap();
        core.store
            .move_one(&next, berlin_at(4, 15, 0), "Europe/Berlin")
            .await
            .unwrap();
        core.uncomplete_moment(&id).await.unwrap();
        assert_eq!(open_ids(&core).await, [id, next]);
    }
}
