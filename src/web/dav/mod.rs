//! CalDAV at `/dav/`: reminders as VTODO and dates as VEVENT, one calendar per person. Read-only
//! but for ticking a reminder done or open again. The password is an API token, sent as HTTP Basic.

pub mod ical;
pub mod sync;
pub mod xml;

use crate::store::moments::{DueRow, Kind};
use crate::tenants::Tenant;
use crate::web::state::AppState;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use base64::Engine as _;
use sha2::Digest as _;
use xml::{CALDAV, CS, DAV, Entry, Prop, Report, Want};

const ROOT: &str = "/dav/";
const PRINCIPAL: &str = "/dav/principal/";
const HOME: &str = "/dav/calendars/";
const CALENDAR: &str = "/dav/calendars/engram/";
const FEED: &str = "/dav/engram.ics";
const ALLOW: &str = "OPTIONS, GET, HEAD, PROPFIND, REPORT, PUT";
const ASK: &str = "Basic realm=\"engram\", charset=\"UTF-8\"";
/// How long a reminder ticked done stays on the calendar, struck through.
const DONE_SHOWN_SECS: i64 = 30 * 24 * 3_600;

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/.well-known/caldav", any(well_known))
        .route("/dav", any(dav))
        .route("/dav/", any(dav))
        .route("/dav/{*rest}", any(dav))
        .layer(axum::middleware::from_fn(basic_as_bearer))
        .layer(crate::web::security::rate_limit(
            crate::web::API_PER_MINUTE,
            crate::web::API_BURST,
        ))
}

/// RFC 6764: a client given only the host name finds the calendar here.
async fn well_known() -> Response {
    (StatusCode::MOVED_PERMANENTLY, [(header::LOCATION, ROOT)]).into_response()
}

/// Calendar apps speak HTTP Basic; the password is an API token, handed on as a bearer so the
/// token check and the allow-list are the API's own. A refusal asks for Basic.
async fn basic_as_bearer(mut req: Request, next: Next) -> Response {
    if req.method() == Method::OPTIONS || !req.uri().path().starts_with("/dav") {
        return next.run(req).await;
    }
    let basic = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"))
        .map(|(_, value)| value.trim().to_string());
    if let Some(value) = basic {
        let password = base64::engine::general_purpose::STANDARD
            .decode(value)
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|s| s.split_once(':').map(|(_, p)| p.to_string()))
            .filter(|p| p.starts_with(crate::auth::tokens::TOKEN_PREFIX));
        match password.and_then(|p| HeaderValue::from_str(&format!("Bearer {p}")).ok()) {
            Some(bearer) => {
                req.headers_mut().insert(header::AUTHORIZATION, bearer);
            }
            None => return ask_for_password(),
        }
    }
    let mut res = next.run(req).await;
    if res.status() == StatusCode::UNAUTHORIZED {
        res.headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static(ASK));
    }
    res
}

fn ask_for_password() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, ASK)],
        "Use an engram API token as the password.",
    )
        .into_response()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Res {
    Root,
    Principal,
    Home,
    Calendar,
    Item(String),
    Feed,
}

fn resolve(path: &str) -> Option<Res> {
    let p = path.trim_end_matches('/');
    match p {
        "/dav" => Some(Res::Root),
        "/dav/principal" => Some(Res::Principal),
        "/dav/calendars" => Some(Res::Home),
        "/dav/calendars/engram" => Some(Res::Calendar),
        "/dav/engram.ics" => Some(Res::Feed),
        _ => p
            .strip_prefix(CALENDAR)
            .and_then(|f| f.strip_suffix(".ics"))
            .filter(|id| !id.is_empty() && !id.contains('/'))
            .map(|id| Res::Item(id.to_string())),
    }
}

fn href(res: &Res) -> String {
    match res {
        Res::Root => ROOT.into(),
        Res::Principal => PRINCIPAL.into(),
        Res::Home => HOME.into(),
        Res::Calendar => CALENDAR.into(),
        Res::Feed => FEED.into(),
        Res::Item(id) => format!("{CALENDAR}{id}.ics"),
    }
}

/// One calendar item as served: the row, its iCalendar text and the ETag of that text.
struct Item {
    row: DueRow,
    link: Option<String>,
    ics: String,
    etag: String,
}

struct Calendar {
    items: Vec<Item>,
    ctag: String,
    sync: sync::State,
}

impl Calendar {
    async fn load(state: &AppState, tenant: &Tenant) -> crate::error::Result<Calendar> {
        let now = tenant.core.clock.now();
        let rows = tenant
            .core
            .store
            .calendar_rows(now - DONE_SHOWN_SECS)
            .await?;
        let mut tag = sha2::Sha256::new();
        let items = rows
            .into_iter()
            .map(|row| {
                let link = link_of(state, &row);
                let ics = ical::item(&row, link.as_deref());
                let etag = format!(
                    "\"{}\"",
                    &hex::encode(sha2::Sha256::digest(ics.as_bytes()))[..32]
                );
                tag.update(row.moment.id.as_bytes());
                tag.update(etag.as_bytes());
                Item {
                    row,
                    link,
                    ics,
                    etag,
                }
            })
            .collect();
        let items: Vec<Item> = items;
        let store = &tenant.core.store;
        let mut sync: sync::State = store
            .meta_get(sync::META_KEY)
            .await?
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or_default();
        let now: Vec<(String, String)> = items
            .iter()
            .map(|i| (i.row.moment.id.clone(), i.etag.clone()))
            .collect();
        if sync.advance(&now) {
            let j = serde_json::to_string(&sync)
                .map_err(|e| crate::error::Error::Store(format!("dav sync state: {e}")))?;
            store.meta_set(sync::META_KEY, &j).await?;
        }
        Ok(Calendar {
            items,
            ctag: hex::encode(tag.finalize())[..32].to_string(),
            sync,
        })
    }

    fn get(&self, id: &str) -> Option<&Item> {
        self.items.iter().find(|i| i.row.moment.id == id)
    }
}

/// The artifact's page, where the deployment states its address.
fn link_of(state: &AppState, row: &DueRow) -> Option<String> {
    state
        .config
        .server
        .public_url
        .as_deref()
        .map(|u| u.trim().trim_end_matches('/'))
        .filter(|u| !u.is_empty())
        .map(|b| format!("{b}/ui/artifacts/{}", row.moment.artifact_id))
}

fn privileges(write: bool) -> String {
    let mut s = String::from(
        "<d:privilege><d:read/></d:privilege><d:privilege><d:read-current-user-privilege-set/></d:privilege>",
    );
    if write {
        s.push_str("<d:privilege><d:write-content/></d:privilege>");
    }
    s
}

/// A property's inner XML on a resource, or `None` where the resource has no such property.
fn value(res: &Res, p: &Prop, cal: Option<&Calendar>, item: Option<&Item>) -> Option<String> {
    let principal = format!("<d:href>{PRINCIPAL}</d:href>");
    match (p.ns.as_str(), p.name.as_str(), res) {
        (DAV, "resourcetype", Res::Root | Res::Home) => Some("<d:collection/>".into()),
        (DAV, "resourcetype", Res::Principal) => Some("<d:collection/><d:principal/>".into()),
        (DAV, "resourcetype", Res::Calendar) => Some("<d:collection/><c:calendar/>".into()),
        (DAV, "resourcetype", Res::Item(_)) => Some(String::new()),
        (DAV, "displayname", Res::Root | Res::Principal | Res::Home | Res::Calendar) => {
            Some("engram".into())
        }
        (DAV, "current-user-principal", _) => Some(principal),
        (DAV, "principal-URL" | "owner", Res::Principal | Res::Calendar) => Some(principal),
        (CALDAV, "calendar-home-set", Res::Root | Res::Principal) => {
            Some(format!("<d:href>{HOME}</d:href>"))
        }
        (CALDAV, "supported-calendar-component-set", Res::Calendar) => {
            Some(r#"<c:comp name="VTODO"/><c:comp name="VEVENT"/>"#.into())
        }
        (DAV, "supported-report-set", Res::Calendar) => Some(
            "<d:supported-report><d:report><c:calendar-query/></d:report></d:supported-report>\
             <d:supported-report><d:report><c:calendar-multiget/></d:report></d:supported-report>\
             <d:supported-report><d:report><d:sync-collection/></d:report></d:supported-report>"
                .into(),
        ),
        (CS, "getctag", Res::Calendar) => cal.map(|c| c.ctag.clone()),
        (DAV, "sync-token", Res::Calendar) => cal.map(|c| xml::escape(&c.sync.token())),
        (DAV, "current-user-privilege-set", Res::Calendar | Res::Item(_)) => Some(privileges(true)),
        (DAV, "current-user-privilege-set", _) => Some(privileges(false)),
        (DAV, "getetag", Res::Item(_)) => item.map(|i| xml::escape(&i.etag)),
        (DAV, "getcontenttype", Res::Item(_)) => item.map(|i| {
            let comp = match i.row.moment.kind {
                Kind::Due => "vtodo",
                Kind::Event => "vevent",
            };
            format!("text/calendar; charset=utf-8; component={comp}")
        }),
        (CALDAV, "calendar-data", Res::Item(_)) => item.map(|i| xml::escape(&i.ics)),
        _ => None,
    }
}

fn all_props() -> Vec<Prop> {
    [
        (DAV, "resourcetype"),
        (DAV, "displayname"),
        (DAV, "getetag"),
        (DAV, "getcontenttype"),
        (CS, "getctag"),
    ]
    .into_iter()
    .map(|(ns, name)| Prop {
        ns: ns.into(),
        name: name.into(),
    })
    .collect()
}

fn entry(res: &Res, want: &Want, cal: Option<&Calendar>, item: Option<&Item>) -> Entry {
    let (all, asked) = match want {
        Want::All => (true, all_props()),
        Want::Props(p) => (false, p.clone()),
    };
    let mut found = Vec::new();
    let mut missing = Vec::new();
    for p in asked {
        match value(res, &p, cal, item) {
            Some(v) => found.push((p, v)),
            // `allprop` lists what is there; it is not a question about each name.
            None if !all => missing.push(p),
            None => {}
        }
    }
    Entry {
        href: href(res),
        found,
        missing,
        status: None,
    }
}

fn item_entry(want: &Want, cal: &Calendar, i: &Item) -> Entry {
    entry(
        &Res::Item(i.row.moment.id.clone()),
        want,
        Some(cal),
        Some(i),
    )
}

fn multistatus(entries: &[Entry]) -> Response {
    (
        StatusCode::MULTI_STATUS,
        [(header::CONTENT_TYPE, "application/xml; charset=utf-8")],
        xml::multistatus(entries),
    )
        .into_response()
}

fn refused(status: StatusCode, why: &'static str) -> Response {
    (status, why).into_response()
}

async fn dav(
    State(state): State<AppState>,
    method: Method,
    uri: axum::http::Uri,
    headers: HeaderMap,
    tenant: Option<Tenant>,
    body: String,
) -> Response {
    if method == Method::OPTIONS {
        return (
            StatusCode::OK,
            [
                (
                    header::HeaderName::from_static("dav"),
                    "1, 3, calendar-access",
                ),
                (header::ALLOW, ALLOW),
            ],
        )
            .into_response();
    }
    let Some(tenant) = tenant else {
        return ask_for_password();
    };
    let Some(res) = resolve(uri.path()) else {
        return refused(StatusCode::NOT_FOUND, "Nothing here.");
    };
    match answer(&state, &tenant, &method, &headers, &res, &body).await {
        Ok(r) => r,
        Err(e) => e.into_response(),
    }
}

async fn answer(
    state: &AppState,
    tenant: &Tenant,
    method: &Method,
    headers: &HeaderMap,
    res: &Res,
    body: &str,
) -> crate::error::Result<Response> {
    let cal = match res {
        Res::Calendar | Res::Item(_) | Res::Feed | Res::Home => {
            Some(Calendar::load(state, tenant).await?)
        }
        _ => None,
    };
    let item = match res {
        Res::Item(id) => cal.as_ref().and_then(|c| c.get(id)),
        _ => None,
    };
    let depth_one = headers
        .get("depth")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|d| d.trim() != "0");
    Ok(match method.as_str() {
        "GET" | "HEAD" => match (res, item, &cal) {
            (Res::Item(_), Some(i), _) => calendar_text(i.ics.clone(), Some(&i.etag)),
            (Res::Feed, _, Some(c)) => {
                let rows: Vec<_> = c
                    .items
                    .iter()
                    .map(|i| (i.row.clone(), i.link.clone()))
                    .collect();
                calendar_text(ical::feed(&rows), None)
            }
            (Res::Item(_), None, _) => refused(StatusCode::NOT_FOUND, "No such item."),
            _ => refused(StatusCode::METHOD_NOT_ALLOWED, "A collection has no body."),
        },
        "PROPFIND" => {
            let Ok(want) = xml::propfind(body) else {
                return Ok(bad_body());
            };
            if matches!(res, Res::Item(_)) && item.is_none() {
                return Ok(refused(StatusCode::NOT_FOUND, "No such item."));
            }
            let mut entries = vec![entry(res, &want, cal.as_ref(), item)];
            if depth_one {
                match (res, &cal) {
                    (Res::Root, _) => {
                        entries.push(entry(&Res::Principal, &want, None, None));
                        entries.push(entry(&Res::Home, &want, None, None));
                    }
                    (Res::Home, _) => {
                        entries.push(entry(&Res::Calendar, &want, cal.as_ref(), None));
                    }
                    (Res::Calendar, Some(c)) => {
                        entries.extend(c.items.iter().map(|i| item_entry(&want, c, i)));
                    }
                    _ => {}
                }
            }
            multistatus(&entries)
        }
        "REPORT" => {
            let Ok(report) = xml::report(body) else {
                return Ok(bad_body());
            };
            let Some(c) = cal.as_ref().filter(|_| matches!(res, Res::Calendar)) else {
                return Ok(refused(
                    StatusCode::FORBIDDEN,
                    "Reports are answered on the calendar.",
                ));
            };
            match report {
                Report::Query { want, comp, range } => {
                    let entries: Vec<_> = c
                        .items
                        .iter()
                        .filter(|i| matches_query(&i.row, comp.as_deref(), range))
                        .map(|i| item_entry(&want, c, i))
                        .collect();
                    multistatus(&entries)
                }
                Report::Multiget { want, hrefs } => {
                    let entries: Vec<_> = hrefs
                        .iter()
                        .map(|h| match resolve(path_of(h)) {
                            Some(Res::Item(id)) => match c.get(&id) {
                                Some(i) => item_entry(&want, c, i),
                                None => gone(h),
                            },
                            _ => gone(h),
                        })
                        .collect();
                    multistatus(&entries)
                }
                Report::Sync { want, token } => match c.sync.since(&token) {
                    Some((changed, left)) => {
                        let mut entries: Vec<Entry> = changed
                            .iter()
                            .filter_map(|id| c.get(id))
                            .map(|i| item_entry(&want, c, i))
                            .collect();
                        entries.extend(left.iter().map(|id| gone(&href(&Res::Item(id.clone())))));
                        (
                            StatusCode::MULTI_STATUS,
                            [(header::CONTENT_TYPE, "application/xml; charset=utf-8")],
                            xml::multistatus_with_token(&entries, Some(&c.sync.token())),
                        )
                            .into_response()
                    }
                    // RFC 6578 3.2: the client starts over with an empty token.
                    None => (
                        StatusCode::FORBIDDEN,
                        [(header::CONTENT_TYPE, "application/xml; charset=utf-8")],
                        r#"<?xml version="1.0" encoding="utf-8"?><d:error xmlns:d="DAV:"><d:valid-sync-token/></d:error>"#,
                    )
                        .into_response(),
                },
                Report::Unsupported => refused(
                    StatusCode::FORBIDDEN,
                    "engram answers calendar-query and calendar-multiget.",
                ),
            }
        }
        "PUT" => put(tenant, headers, item, body).await?,
        "DELETE" | "MKCALENDAR" | "MKCOL" | "PROPPATCH" | "MOVE" | "COPY" | "LOCK" | "UNLOCK"
        | "ACL" => refused(
            StatusCode::FORBIDDEN,
            "engram's calendar is read-only, but for ticking a reminder done.",
        ),
        _ => (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, ALLOW)]).into_response(),
    })
}

/// A multiget's name for something that is not, or no longer, on the calendar.
fn gone(href: &str) -> Entry {
    Entry {
        href: href.to_string(),
        found: vec![],
        missing: vec![],
        status: Some("404 Not Found"),
    }
}

fn bad_body() -> Response {
    refused(
        StatusCode::BAD_REQUEST,
        "The request body is not XML engram reads.",
    )
}

/// A multiget may name an item by its whole URL.
fn path_of(href: &str) -> &str {
    match href.split_once("://") {
        Some((_, rest)) => rest.find('/').map_or("/", |i| &rest[i..]),
        None => href,
    }
}

fn calendar_text(ics: String, etag: Option<&str>) -> Response {
    let mut res = (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/calendar; charset=utf-8")],
        ics,
    )
        .into_response();
    if let Some(e) = etag.and_then(|e| HeaderValue::from_str(e).ok()) {
        res.headers_mut().insert(header::ETAG, e);
    }
    res
}

/// Only events are filtered by time: an undated or overdue reminder is always worth showing,
/// and a client unsure of the answer is better served more than less.
fn matches_query(
    row: &DueRow,
    comp: Option<&str>,
    range: Option<(Option<i64>, Option<i64>)>,
) -> bool {
    let kind = match row.moment.kind {
        Kind::Due => "VTODO",
        Kind::Event => "VEVENT",
    };
    if comp.is_some_and(|c| c != kind) {
        return false;
    }
    match (row.moment.kind, range, row.moment.at) {
        (Kind::Event, Some((start, end)), Some(at)) => {
            let until = row.moment.until.unwrap_or(at);
            start.is_none_or(|s| until >= s) && end.is_none_or(|e| at < e)
        }
        _ => true,
    }
}

/// Decision (g): the one write a calendar may make is the done mark on a reminder. Anything else
/// in the body is ignored, and no ETag is returned, so the client fetches what engram kept.
async fn put(
    tenant: &Tenant,
    headers: &HeaderMap,
    item: Option<&Item>,
    body: &str,
) -> crate::error::Result<Response> {
    let Some(item) = item else {
        return Ok(refused(
            StatusCode::FORBIDDEN,
            "A calendar cannot add to engram.",
        ));
    };
    if let Some(m) = headers.get(header::IF_MATCH).and_then(|v| v.to_str().ok())
        && m.trim() != "*"
        && !m.split(',').any(|e| e.trim() == item.etag)
    {
        return Ok(refused(
            StatusCode::PRECONDITION_FAILED,
            "The item changed in engram.",
        ));
    }
    if item.row.moment.kind != Kind::Due {
        return Ok(refused(
            StatusCode::FORBIDDEN,
            "A date is changed in engram.",
        ));
    }
    let Some(asked) = ical::completion(body) else {
        return Ok(refused(StatusCode::BAD_REQUEST, "The body holds no VTODO."));
    };
    let id = &item.row.moment.id;
    match (asked, item.row.moment.done_at) {
        (ical::Completion::Done, None) => {
            tenant.core.complete_moment(id).await?;
        }
        (ical::Completion::Open, Some(_)) => tenant.core.uncomplete_moment(id).await?,
        _ => {}
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[cfg(test)]
mod tests;
