use crate::core::Core;
use crate::store::moments::{Kind, NewMoment, Source};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use base64::Engine as _;
use tower::ServiceExt as _;

// 2026-09-01 07:00:00 UTC.
const AT: i64 = 1_788_246_000;

struct Dav {
    app: axum::Router,
    core: Core,
    auth: String,
}

async fn dav() -> Dav {
    let core = crate::core::test_support::test_core().await;
    let (app, token) = crate::web::test_support::app_with_token(core.clone()).await;
    let auth = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("anyone:{token}"))
    );
    Dav { app, core, auth }
}

impl Dav {
    async fn send(
        &self,
        method: &str,
        uri: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> (StatusCode, axum::http::HeaderMap, String) {
        let mut r = Request::builder()
            .method(Method::from_bytes(method.as_bytes()).unwrap())
            .uri(uri)
            .header(header::AUTHORIZATION, &self.auth);
        for (k, v) in headers {
            r = r.header(*k, *v);
        }
        let res = self
            .app
            .clone()
            .oneshot(r.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let (status, h) = (res.status(), res.headers().clone());
        (status, h, crate::web::test_support::body_of(res).await)
    }

    async fn propfind(&self, uri: &str, depth: &str, props: &str) -> (StatusCode, String) {
        let body = format!(
            r#"<?xml version="1.0"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:cs="http://calendarserver.org/ns/"><d:prop>{props}</d:prop></d:propfind>"#
        );
        let (s, _, b) = self
            .send(
                "PROPFIND",
                uri,
                &[("depth", depth), ("content-type", "application/xml")],
                &body,
            )
            .await;
        (s, b)
    }

    async fn moment(&self, text: &str, kind: Kind, at: Option<i64>) -> String {
        let out = self
            .core
            .ingest_capture(crate::core::ingest::Capture::new(text, "ui"))
            .await
            .unwrap();
        crate::jobs::test_support::drain(&self.core).await;
        let aid = self
            .core
            .store
            .artifacts_for_corpus(&out.id)
            .await
            .unwrap()
            .into_iter()
            .find(|c| c.in_results())
            .expect("a live artifact")
            .id;
        self.core
            .store
            .insert_moment(&NewMoment {
                artifact_id: aid,
                kind,
                at,
                tz: "Europe/Berlin".into(),
                rule: None,
                source: Source::Set,
                span: None,
                series_id: None,
            })
            .await
            .unwrap()
    }
}

fn todo(status: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:x\r\nSTATUS:{status}\r\nEND:VTODO\r\nEND:VCALENDAR\r\n"
    )
}

#[tokio::test]
async fn the_well_known_address_leads_to_dav() {
    let d = dav().await;
    let res = d
        .app
        .clone()
        .oneshot(
            Request::get("/.well-known/caldav")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(res.status().is_redirection(), "{}", res.status());
    assert_eq!(res.headers()[header::LOCATION], "/dav/");
}

#[tokio::test]
async fn without_a_password_the_calendar_is_asked_for_one_and_not_sent_to_the_login_page() {
    let d = dav().await;
    for method in ["PROPFIND", "GET"] {
        let res = d
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::from_bytes(method.as_bytes()).unwrap())
                    .uri("/dav/calendars/engram/")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "{method}");
        let asks = res.headers()[header::WWW_AUTHENTICATE].to_str().unwrap();
        assert!(asks.starts_with("Basic realm=\"engram\""), "{asks}");
    }
}

#[tokio::test]
async fn a_wrong_password_is_refused() {
    let mut d = dav().await;
    d.auth = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode("anyone:engram_x.nope")
    );
    let (s, _) = d
        .propfind("/dav/", "0", "<d:current-user-principal/>")
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    d.auth = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode("anyone:hunter2")
    );
    let (s, _) = d
        .propfind("/dav/", "0", "<d:current-user-principal/>")
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn options_names_calendar_access() {
    let d = dav().await;
    let (s, h, _) = d.send("OPTIONS", "/dav/", &[], "").await;
    assert!(s.is_success(), "{s}");
    let dav = h["dav"].to_str().unwrap();
    assert!(dav.contains("calendar-access"), "{dav}");
}

#[tokio::test]
async fn discovery_leads_from_the_root_to_the_calendar() {
    let d = dav().await;
    let (s, b) = d
        .propfind("/dav/", "0", "<d:current-user-principal/>")
        .await;
    assert_eq!(s, StatusCode::MULTI_STATUS, "{b}");
    assert!(
        b.contains("<d:current-user-principal><d:href>/dav/principal/</d:href>"),
        "{b}"
    );

    let (_, b) = d
        .propfind(
            "/dav/principal/",
            "0",
            "<c:calendar-home-set/><d:displayname/>",
        )
        .await;
    assert!(
        b.contains("<c:calendar-home-set><d:href>/dav/calendars/</d:href>"),
        "{b}"
    );

    let (s, b) = d
        .propfind(
            "/dav/calendars/",
            "1",
            "<d:resourcetype/><d:displayname/><c:supported-calendar-component-set/><cs:getctag/><d:current-user-privilege-set/><x:unknown xmlns:x=\"urn:x\"/>",
        )
        .await;
    assert_eq!(s, StatusCode::MULTI_STATUS);
    assert!(b.contains("<d:href>/dav/calendars/engram/</d:href>"), "{b}");
    assert!(b.contains("<c:calendar/>"), "{b}");
    assert!(
        b.contains("<c:comp name=\"VTODO\"/>") && b.contains("<c:comp name=\"VEVENT\"/>"),
        "{b}"
    );
    assert!(b.contains("<cs:getctag>"), "{b}");
    assert!(
        b.contains("<d:write-content/>"),
        "ticking done is allowed: {b}"
    );
    assert!(!b.contains("<d:bind/>"), "creating is not: {b}");
    assert!(
        b.contains("HTTP/1.1 404 Not Found"),
        "an unknown property is answered as missing: {b}"
    );
}

#[tokio::test]
async fn the_calendar_lists_reminders_and_dates_and_serves_each() {
    let d = dav().await;
    let due = d.moment("Pay rent & <tax>", Kind::Due, Some(AT)).await;
    let event = d.moment("Dentist appointment", Kind::Event, Some(AT)).await;

    let (s, b) = d
        .propfind(
            "/dav/calendars/engram/",
            "1",
            "<d:getetag/><d:getcontenttype/>",
        )
        .await;
    assert_eq!(s, StatusCode::MULTI_STATUS);
    assert!(
        b.contains(&format!("<d:href>/dav/calendars/engram/{due}.ics</d:href>")),
        "{b}"
    );
    assert!(
        b.contains(&format!(
            "<d:href>/dav/calendars/engram/{event}.ics</d:href>"
        )),
        "{b}"
    );

    let (s, h, ics) = d
        .send("GET", &format!("/dav/calendars/engram/{due}.ics"), &[], "")
        .await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        h[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/calendar")
    );
    assert!(
        ics.contains("BEGIN:VTODO") && ics.contains("DUE:20260901T070000Z"),
        "{ics}"
    );
    let etag = h[header::ETAG].to_str().unwrap().to_string();
    assert!(
        b.contains(&format!(
            "<d:getetag>{}</d:getetag>",
            etag.replace('"', "&quot;")
        )),
        "{etag} in {b}"
    );

    let (s, _, _) = d
        .send("GET", "/dav/calendars/engram/nothing.ics", &[], "")
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_calendar_query_filters_by_component_and_a_multiget_returns_the_data() {
    let d = dav().await;
    let due = d.moment("Pay rent & <tax>", Kind::Due, Some(AT)).await;
    let event = d.moment("Dentist appointment", Kind::Event, Some(AT)).await;

    let query = r#"<?xml version="1.0"?><c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/><c:calendar-data/></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VTODO"/></c:comp-filter></c:filter></c:calendar-query>"#;
    let (s, _, b) = d
        .send("REPORT", "/dav/calendars/engram/", &[("depth", "1")], query)
        .await;
    assert_eq!(s, StatusCode::MULTI_STATUS, "{b}");
    assert!(
        b.contains(&format!("{due}.ics")) && !b.contains(&format!("{event}.ics")),
        "{b}"
    );
    assert!(b.contains("BEGIN:VTODO"), "{b}");
    assert!(
        b.contains("&amp; &lt;tax&gt;"),
        "calendar data is escaped as XML: {b}"
    );

    let range = r#"<c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"><c:time-range start="20270101T000000Z" end="20270201T000000Z"/></c:comp-filter></c:comp-filter></c:filter></c:calendar-query>"#;
    let (_, _, b) = d
        .send("REPORT", "/dav/calendars/engram/", &[("depth", "1")], range)
        .await;
    assert!(
        !b.contains(&format!("{event}.ics")),
        "outside the range: {b}"
    );

    let multiget = format!(
        r#"<c:calendar-multiget xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/><c:calendar-data/></d:prop><d:href>/dav/calendars/engram/{event}.ics</d:href><d:href>/dav/calendars/engram/gone.ics</d:href></c:calendar-multiget>"#
    );
    let (s, _, b) = d
        .send("REPORT", "/dav/calendars/engram/", &[], &multiget)
        .await;
    assert_eq!(s, StatusCode::MULTI_STATUS);
    assert!(
        b.contains("BEGIN:VEVENT") && b.contains("DTSTART:20260901T070000Z"),
        "{b}"
    );
    assert!(b.contains("<d:href>/dav/calendars/engram/gone.ics</d:href><d:status>HTTP/1.1 404 Not Found</d:status>"), "{b}");
}

#[tokio::test]
async fn ticking_a_reminder_done_completes_it_and_unticking_reopens_it() {
    let d = dav().await;
    let due = d.moment("Pay rent", Kind::Due, Some(AT)).await;
    let uri = format!("/dav/calendars/engram/{due}.ics");
    let (_, before, _) = d.send("GET", &uri, &[], "").await;
    let (_, ctag_before) = d
        .propfind("/dav/calendars/engram/", "0", "<cs:getctag/>")
        .await;

    let (s, _, _) = d
        .send(
            "PUT",
            &uri,
            &[("content-type", "text/calendar")],
            &todo("COMPLETED"),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert!(
        d.core
            .store
            .moment(&due)
            .await
            .unwrap()
            .unwrap()
            .done_at
            .is_some()
    );

    let (s, after, ics) = d.send("GET", &uri, &[], "").await;
    assert_eq!(s, StatusCode::OK, "a done reminder stays, completed");
    assert!(ics.contains("STATUS:COMPLETED"), "{ics}");
    assert_ne!(before[header::ETAG], after[header::ETAG]);
    let (_, ctag_after) = d
        .propfind("/dav/calendars/engram/", "0", "<cs:getctag/>")
        .await;
    assert_ne!(
        ctag_before, ctag_after,
        "the calendar's tag follows its items"
    );

    let (s, _, _) = d.send("PUT", &uri, &[], &todo("NEEDS-ACTION")).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert!(
        d.core
            .store
            .moment(&due)
            .await
            .unwrap()
            .unwrap()
            .done_at
            .is_none()
    );
}

#[tokio::test]
async fn a_stale_edit_is_refused() {
    let d = dav().await;
    let due = d.moment("Pay rent", Kind::Due, Some(AT)).await;
    let uri = format!("/dav/calendars/engram/{due}.ics");
    let (s, _, _) = d
        .send(
            "PUT",
            &uri,
            &[("if-match", "\"stale\"")],
            &todo("COMPLETED"),
        )
        .await;
    assert_eq!(s, StatusCode::PRECONDITION_FAILED);
    assert!(
        d.core
            .store
            .moment(&due)
            .await
            .unwrap()
            .unwrap()
            .done_at
            .is_none()
    );
}

#[tokio::test]
async fn a_calendar_cannot_create_delete_or_change_a_date() {
    let d = dav().await;
    let due = d.moment("Pay rent", Kind::Due, Some(AT)).await;
    let event = d.moment("Dentist appointment", Kind::Event, Some(AT)).await;
    let (s, _, _) = d
        .send(
            "PUT",
            "/dav/calendars/engram/new.ics",
            &[],
            &todo("NEEDS-ACTION"),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "create");
    let (s, _, _) = d
        .send(
            "DELETE",
            &format!("/dav/calendars/engram/{due}.ics"),
            &[],
            "",
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "delete");
    let (s, _, _) = d
        .send(
            "PUT",
            &format!("/dav/calendars/engram/{event}.ics"),
            &[],
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "a date");
    for m in ["MKCALENDAR", "MKCOL", "PROPPATCH", "MOVE", "COPY"] {
        let (s, _, _) = d.send(m, "/dav/calendars/engram/", &[], "").await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{m}");
    }
    assert!(d.core.store.moment(&due).await.unwrap().is_some());
}

#[tokio::test]
async fn the_feed_serves_the_whole_calendar_for_subscriptions() {
    let d = dav().await;
    let due = d.moment("Pay rent", Kind::Due, Some(AT)).await;
    let event = d.moment("Dentist appointment", Kind::Event, Some(AT)).await;
    let (s, h, ics) = d.send("GET", "/dav/engram.ics", &[], "").await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        h[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/calendar")
    );
    assert!(
        ics.contains(&format!("UID:{due}@engram")) && ics.contains(&format!("UID:{event}@engram")),
        "{ics}"
    );
}

#[tokio::test]
async fn a_bad_request_body_is_a_bad_request() {
    let d = dav().await;
    let (s, _, _) = d
        .send("PROPFIND", "/dav/", &[("depth", "0")], "<not xml")
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _, _) = d
        .send(
            "REPORT",
            "/dav/calendars/engram/",
            &[],
            "<c:free-busy-query xmlns:c=\"urn:ietf:params:xml:ns:caldav\"/>",
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "an unsupported report");
}

fn sync_body(token: &str) -> String {
    format!(
        r#"<?xml version="1.0"?><d:sync-collection xmlns:d="DAV:"><d:sync-token>{token}</d:sync-token><d:sync-level>1</d:sync-level><d:prop><d:getetag/></d:prop></d:sync-collection>"#
    )
}

/// The token a multistatus ends with.
fn token_of(body: &str) -> String {
    let start = body.rfind("<d:sync-token>").expect("a sync-token") + "<d:sync-token>".len();
    let end = body[start..].find("</d:sync-token>").unwrap() + start;
    body[start..end].to_string()
}

#[tokio::test]
async fn the_calendar_offers_a_sync_token_and_the_sync_collection_report() {
    let d = dav().await;
    let (_, b) = d
        .propfind(
            "/dav/calendars/engram/",
            "0",
            "<d:sync-token/><d:supported-report-set/>",
        )
        .await;
    assert!(b.contains("<d:sync-token>urn:engram:sync:"), "{b}");
    assert!(b.contains("<d:sync-collection/>"), "{b}");
}

#[tokio::test]
async fn a_sync_starts_with_everything_and_then_sends_only_what_changed() {
    let d = dav().await;
    let due = d.moment("Pay rent", Kind::Due, Some(AT)).await;
    let event = d.moment("Dentist appointment", Kind::Event, Some(AT)).await;
    let cal = "/dav/calendars/engram/";

    // An empty token: every item, and a token to come back with.
    let (s, _, b) = d.send("REPORT", cal, &[], &sync_body("")).await;
    assert_eq!(s, StatusCode::MULTI_STATUS, "{b}");
    assert!(
        b.contains(&format!("{due}.ics")) && b.contains(&format!("{event}.ics")),
        "{b}"
    );
    assert!(b.contains("<d:getetag>"), "{b}");
    let first = token_of(&b);

    // Nothing changed: nothing listed, the same token.
    let (_, _, b) = d.send("REPORT", cal, &[], &sync_body(&first)).await;
    assert!(!b.contains("<d:response>"), "{b}");
    assert_eq!(token_of(&b), first);

    // A reminder ticked done: only it is listed.
    let (s, _, _) = d
        .send("PUT", &format!("{cal}{due}.ics"), &[], &todo("COMPLETED"))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, _, b) = d.send("REPORT", cal, &[], &sync_body(&first)).await;
    assert!(
        b.contains(&format!("{due}.ics")) && !b.contains(&format!("{event}.ics")),
        "{b}"
    );
    let second = token_of(&b);
    assert_ne!(second, first);

    // A date that is gone is listed as gone, from either token.
    // runtime: a test removing a row behind the calendar's back.
    sqlx::query("DELETE FROM moments WHERE id = ?")
        .bind(&event)
        .execute(&d.core.store.pool)
        .await
        .unwrap();
    for from in [&first, &second] {
        let (_, _, b) = d.send("REPORT", cal, &[], &sync_body(from)).await;
        assert!(
            b.contains(&format!(
                "<d:href>{cal}{event}.ics</d:href><d:status>HTTP/1.1 404 Not Found</d:status>"
            )),
            "{b}"
        );
    }
}

#[tokio::test]
async fn a_token_engram_never_gave_asks_for_a_fresh_sync() {
    let d = dav().await;
    let (s, _, b) = d
        .send(
            "REPORT",
            "/dav/calendars/engram/",
            &[],
            &sync_body("urn:engram:sync:999"),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert!(b.contains("<d:valid-sync-token/>"), "{b}");
}
