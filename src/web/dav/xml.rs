//! The WebDAV and CalDAV request bodies engram reads, and the multistatus it answers with.

pub const DAV: &str = "DAV:";
pub const CALDAV: &str = "urn:ietf:params:xml:ns:caldav";
pub const CS: &str = "http://calendarserver.org/ns/";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prop {
    pub ns: String,
    pub name: String,
}

impl Prop {
    pub fn is(&self, ns: &str, name: &str) -> bool {
        self.ns == ns && self.name == name
    }
}

/// The properties a request names, or `All` for `allprop` and an empty body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Want {
    All,
    Props(Vec<Prop>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// `comp` is the component asked for under VCALENDAR; `range` a time-range on it.
    Query {
        want: Want,
        comp: Option<String>,
        range: Option<(Option<i64>, Option<i64>)>,
    },
    Multiget {
        want: Want,
        hrefs: Vec<String>,
    },
    /// RFC 6578: what changed since `token` (empty for everything).
    Sync {
        want: Want,
        token: String,
    },
    Unsupported,
}

#[derive(Debug)]
pub struct BadBody;

fn parse(body: &str) -> Result<roxmltree::Document<'_>, BadBody> {
    // No DTDs: a calendar has no use for entities, and they are how XML bodies are made to explode.
    let opts = roxmltree::ParsingOptions {
        allow_dtd: false,
        ..Default::default()
    };
    roxmltree::Document::parse_with_options(body, opts).map_err(|_| BadBody)
}

fn want_of(node: Option<roxmltree::Node<'_, '_>>) -> Want {
    match node {
        Some(prop) => Want::Props(
            prop.children()
                .filter(|c| c.is_element())
                .map(|c| Prop {
                    ns: c.tag_name().namespace().unwrap_or("").to_string(),
                    name: c.tag_name().name().to_string(),
                })
                .collect(),
        ),
        None => Want::All,
    }
}

fn child<'a, 'i>(
    n: roxmltree::Node<'a, 'i>,
    ns: &str,
    name: &str,
) -> Option<roxmltree::Node<'a, 'i>> {
    n.children().find(|c| {
        c.is_element() && c.tag_name().namespace() == Some(ns) && c.tag_name().name() == name
    })
}

pub fn propfind(body: &str) -> Result<Want, BadBody> {
    if body.trim().is_empty() {
        return Ok(Want::All);
    }
    let doc = parse(body)?;
    Ok(want_of(child(doc.root_element(), DAV, "prop")))
}

/// `YYYYMMDDTHHMMSSZ`, the only form CalDAV allows in a time-range.
fn instant(s: &str) -> Option<i64> {
    chrono::NaiveDateTime::parse_from_str(s, "%Y%m%dT%H%M%SZ")
        .ok()
        .map(|t| t.and_utc().timestamp())
}

pub fn report(body: &str) -> Result<Report, BadBody> {
    let doc = parse(body)?;
    let root = doc.root_element();
    let want = want_of(child(root, DAV, "prop"));
    if root.tag_name().namespace() == Some(DAV) && root.tag_name().name() == "sync-collection" {
        let token = child(root, DAV, "sync-token")
            .and_then(|t| t.text())
            .unwrap_or("")
            .trim()
            .to_string();
        return Ok(Report::Sync { want, token });
    }
    if root.tag_name().namespace() != Some(CALDAV) {
        return Ok(Report::Unsupported);
    }
    match root.tag_name().name() {
        "calendar-multiget" => Ok(Report::Multiget {
            want,
            hrefs: root
                .children()
                .filter(|c| {
                    c.is_element()
                        && c.tag_name().namespace() == Some(DAV)
                        && c.tag_name().name() == "href"
                })
                .filter_map(|c| c.text())
                .map(|t| t.trim().to_string())
                .collect(),
        }),
        "calendar-query" => {
            let inner = child(root, CALDAV, "filter")
                .and_then(|f| child(f, CALDAV, "comp-filter"))
                .and_then(|cal| child(cal, CALDAV, "comp-filter"));
            let comp = inner
                .and_then(|c| c.attribute("name"))
                .map(|n| n.to_ascii_uppercase());
            let range = inner.and_then(|c| child(c, CALDAV, "time-range")).map(|r| {
                (
                    r.attribute("start").and_then(instant),
                    r.attribute("end").and_then(instant),
                )
            });
            Ok(Report::Query { want, comp, range })
        }
        _ => Ok(Report::Unsupported),
    }
}

pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn tag(p: &Prop) -> (String, String) {
    let prefix = match p.ns.as_str() {
        DAV => "d",
        CALDAV => "c",
        CS => "cs",
        _ => "",
    };
    if prefix.is_empty() {
        (
            format!("x:{} xmlns:x=\"{}\"", p.name, escape(&p.ns)),
            format!("x:{}", p.name),
        )
    } else {
        (
            format!("{prefix}:{}", p.name),
            format!("{prefix}:{}", p.name),
        )
    }
}

/// One `<d:response>`: the properties found with their inner XML, those missing, or a bare status.
pub struct Entry {
    pub href: String,
    pub found: Vec<(Prop, String)>,
    pub missing: Vec<Prop>,
    pub status: Option<&'static str>,
}

pub fn multistatus(entries: &[Entry]) -> String {
    multistatus_with_token(entries, None)
}

/// A sync-collection answer ends with the token to come back with.
pub fn multistatus_with_token(entries: &[Entry], token: Option<&str>) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:cs="http://calendarserver.org/ns/">"#,
    );
    for e in entries {
        out.push_str("<d:response><d:href>");
        out.push_str(&escape(&e.href));
        out.push_str("</d:href>");
        if let Some(status) = e.status {
            out.push_str(&format!("<d:status>HTTP/1.1 {status}</d:status>"));
        }
        if !e.found.is_empty() {
            out.push_str("<d:propstat><d:prop>");
            for (p, inner) in &e.found {
                let (open, close) = tag(p);
                if inner.is_empty() {
                    out.push_str(&format!("<{open}/>"));
                } else {
                    out.push_str(&format!("<{open}>{inner}</{close}>"));
                }
            }
            out.push_str("</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat>");
        }
        if !e.missing.is_empty() {
            out.push_str("<d:propstat><d:prop>");
            for p in &e.missing {
                out.push_str(&format!("<{}/>", tag(p).0));
            }
            out.push_str("</d:prop><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat>");
        }
        out.push_str("</d:response>");
    }
    if let Some(t) = token {
        out.push_str("<d:sync-token>");
        out.push_str(&escape(t));
        out.push_str("</d:sync-token>");
    }
    out.push_str("</d:multistatus>");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_propfind_names_its_properties_with_their_namespaces() {
        let w = propfind(r#"<d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/><c:calendar-data/></d:prop></d:propfind>"#).unwrap();
        let Want::Props(p) = w else { panic!("props") };
        assert!(p[0].is(DAV, "getetag") && p[1].is(CALDAV, "calendar-data"));
        assert_eq!(propfind("").unwrap(), Want::All);
        assert_eq!(
            propfind(r#"<propfind xmlns="DAV:"><allprop/></propfind>"#).unwrap(),
            Want::All
        );
    }

    #[test]
    fn a_body_with_a_dtd_is_refused() {
        let bomb = r#"<?xml version="1.0"?><!DOCTYPE l [<!ENTITY a "aaaa">]><d:propfind xmlns:d="DAV:"><d:prop>&a;</d:prop></d:propfind>"#;
        assert!(propfind(bomb).is_err());
    }

    #[test]
    fn a_time_range_is_read_in_utc() {
        let r = report(r#"<c:calendar-query xmlns:c="urn:ietf:params:xml:ns:caldav"><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="vevent"><c:time-range start="20260901T070000Z"/></c:comp-filter></c:comp-filter></c:filter></c:calendar-query>"#).unwrap();
        assert_eq!(
            r,
            Report::Query {
                want: Want::All,
                comp: Some("VEVENT".into()),
                range: Some((Some(1_788_246_000), None))
            }
        );
    }

    #[test]
    fn values_are_escaped_and_unknown_namespaces_declared() {
        let x = multistatus(&[Entry {
            href: "/a&b".into(),
            found: vec![],
            missing: vec![Prop {
                ns: "urn:x".into(),
                name: "y".into(),
            }],
            status: None,
        }]);
        assert!(x.contains("<d:href>/a&amp;b</d:href>"));
        assert!(x.contains(r#"<x:y xmlns:x="urn:x"/>"#));
    }
}
