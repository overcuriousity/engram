//! A scripted Nextcloud for tests: CalDAV over real HTTP on a loopback port, answering as SabreDAV
//! does. Written on the bare socket so that an answer can be left out after a write was made.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};

use base64::Engine as _;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::Account;
use crate::web::dav::xml::{CALDAV, DAV, escape};

pub const USER: &str = "anna@example.org";
pub const PASSWORD: &str = "app-pass-7Kq2x";

type Hook = Box<dyn FnOnce(FakeCalDav) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

/// A handle; clones speak of the same server.
#[derive(Clone)]
pub struct FakeCalDav {
    url: String,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    /// Where the DAV tree hangs, decoded, with both slashes.
    root: String,
    lists: BTreeMap<String, List>,
    etags: u64,
    /// Methods, and for a REPORT its kind too.
    log: Vec<String>,
    fail_next: Option<u16>,
    refused: BTreeMap<String, u16>,
    unwritable: std::collections::BTreeSet<String>,
    withheld: Vec<String>,
    drop_answer: bool,
    before_write: Option<Hook>,
    /// Requests still to come before the hook's.
    before_request: Option<(usize, Hook)>,
    redirect: Option<String>,
    stray: Option<String>,
    extra: String,
    redirect_next: Option<u16>,
    put_etag: Option<String>,
}

struct List {
    name: String,
    components: Vec<String>,
    read_only: bool,
    /// In Nextcloud's calendar trash bin.
    deleted: bool,
    /// By file name.
    entries: BTreeMap<String, Stored>,
}

struct Stored {
    etag: String,
    ics: String,
}

impl State {
    fn etag(&mut self) -> String {
        self.etags += 1;
        format!("\"{:032x}\"", self.etags)
    }

    fn home(&self) -> String {
        format!("{}calendars/{USER}/", self.root)
    }

    fn principal(&self) -> String {
        format!("{}principals/users/{USER}/", self.root)
    }
}

fn uid_of(ics: &str) -> Option<&str> {
    ics.lines().find_map(|l| l.strip_prefix("UID:"))
}

fn name_of<'a>(list: &'a List, uid: &str) -> Option<&'a String> {
    list.entries
        .iter()
        .find(|(_, e)| uid_of(&e.ics) == Some(uid))
        .map(|(name, _)| name)
}

/// SabreDAV's `encodePath`.
fn encode(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"_-.~()/:@".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02x}"));
        }
    }
    out
}

fn decode(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%')
            .then(|| path.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(bytes[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl FakeCalDav {
    pub async fn start() -> FakeCalDav {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fake = FakeCalDav {
            url: format!("http://{}", listener.local_addr().unwrap()),
            state: Arc::new(Mutex::new(State {
                root: "/remote.php/dav/".into(),
                ..State::default()
            })),
        };
        let served = fake.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(served.clone().serve(stream));
            }
        });
        fake
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// The right credentials, no list ticked.
    pub fn account(&self) -> Account {
        Account {
            url: self.url.clone(),
            user: USER.into(),
            password: PASSWORD.into(),
            lists: Vec::new(),
            target: String::new(),
            paused: false,
        }
    }

    /// Hangs the DAV tree elsewhere than Nextcloud does.
    pub fn mount(&self, root: &str) {
        self.state().root = root.into();
    }

    /// A to-do list; returns its href as the server writes it.
    pub fn add_list(&self, id: &str, name: &str) -> String {
        self.add_calendar(id, name, &["VTODO"])
    }

    pub fn add_calendar(&self, id: &str, name: &str, components: &[&str]) -> String {
        self.state().lists.insert(
            id.into(),
            List {
                name: name.into(),
                components: components.iter().map(|c| c.to_string()).collect(),
                read_only: false,
                deleted: false,
                entries: BTreeMap::new(),
            },
        );
        self.list_href(id)
    }

    pub fn list_href(&self, id: &str) -> String {
        encode(&format!("{}{id}/", self.state().home()))
    }

    pub fn remove_list(&self, id: &str) {
        self.state().lists.remove(id);
    }

    pub fn read_only(&self, id: &str) {
        self.state().lists.get_mut(id).unwrap().read_only = true;
    }

    /// Nextcloud goes on listing a calendar that was deleted, marked as such.
    pub fn trash_list(&self, id: &str) {
        self.state().lists.get_mut(id).unwrap().deleted = true;
    }

    /// Adds these `<d:response>` elements, as given, to every multistatus.
    pub fn extra_response(&self, xml: &str) {
        self.state().extra = xml.into();
    }

    /// The next request is redirected to its own path, so that following it would succeed.
    pub fn redirect_next(&self, status: u16) {
        self.state().redirect_next = Some(status);
    }

    /// The `ETag` header of every later PUT answer.
    pub fn answer_puts_with_etag(&self, etag: &str) {
        self.state().put_etag = Some(etag.into());
    }

    /// Adds an entry, or replaces the one with this UID, as another program would.
    pub fn put(&self, list: &str, uid: &str, ics: &str) -> String {
        let mut state = self.state();
        let etag = state.etag();
        let l = state.lists.get_mut(list).unwrap();
        let name = name_of(l, uid)
            .cloned()
            .unwrap_or_else(|| format!("{uid}.ics"));
        l.entries.insert(
            name.clone(),
            Stored {
                etag,
                ics: ics.into(),
            },
        );
        let path = format!("{}{list}/{name}", state.home());
        encode(&path)
    }

    pub fn get(&self, list: &str, uid: &str) -> Option<String> {
        let state = self.state();
        let l = state.lists.get(list)?;
        Some(l.entries[name_of(l, uid)?].ics.clone())
    }

    pub fn href(&self, list: &str, uid: &str) -> Option<String> {
        let state = self.state();
        let name = name_of(state.lists.get(list)?, uid)?;
        Some(encode(&format!("{}{list}/{name}", state.home())))
    }

    pub fn uids(&self, list: &str) -> Vec<String> {
        let state = self.state();
        let entries = state.lists.get(list).into_iter().flat_map(|l| &l.entries);
        entries
            .filter_map(|(_, e)| uid_of(&e.ics).map(str::to_owned))
            .collect()
    }

    pub fn delete(&self, list: &str, uid: &str) {
        let mut state = self.state();
        let l = state.lists.get_mut(list).unwrap();
        let name = name_of(l, uid).unwrap().clone();
        l.entries.remove(&name);
    }

    /// As Nextcloud moves an entry: same file name and content, in another list.
    pub fn move_to(&self, from: &str, to: &str, uid: &str) {
        let mut state = self.state();
        let l = state.lists.get_mut(from).unwrap();
        let name = name_of(l, uid).unwrap().clone();
        let entry = l.entries.remove(&name).unwrap();
        state.lists.get_mut(to).unwrap().entries.insert(name, entry);
    }

    /// Requests seen: by method, or by REPORT kind (`calendar-query`, `calendar-multiget`).
    pub fn count(&self, what: &str) -> usize {
        self.state().log.iter().filter(|l| *l == what).count()
    }

    pub fn requests(&self) -> usize {
        let state = self.state();
        state
            .log
            .iter()
            .filter(|l| !l.starts_with("calendar-"))
            .count()
    }

    /// The next request is answered with `status` and does nothing.
    pub fn fail_next(&self, status: u16) {
        self.state().fail_next = Some(status);
    }

    /// Every request for this href is answered with `status`.
    pub fn refuse(&self, href: &str, status: u16) {
        self.state().refused.insert(decode(href), status);
    }

    pub fn accept(&self, href: &str) {
        self.state().refused.remove(&decode(href));
        self.state().unwritable.remove(&decode(href));
    }

    /// Only a write to it is refused, with a 403.
    pub fn refuse_writes(&self, href: &str) {
        self.state().unwritable.insert(decode(href));
    }

    /// The entry at `href` is listed, and missing from the answer when asked for.
    pub fn withhold(&self, href: &str) {
        self.state().withheld.push(decode(href));
    }

    /// The next write that succeeds gets no answer: the connection is closed.
    pub fn drop_answer_after_write(&self) {
        self.state().drop_answer = true;
    }

    /// Runs `f` when the next PUT or DELETE has arrived, before it is looked at.
    pub fn before_next_write<F, Fut>(&self, f: F)
    where
        F: FnOnce(FakeCalDav) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.state().before_write = Some(Box::new(move |fake| Box::pin(f(fake))));
    }

    /// Runs `f` when the `n`th request from now has arrived, before it is looked at.
    pub fn before_request<F, Fut>(&self, n: usize, f: F)
    where
        F: FnOnce(FakeCalDav) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let hook: Hook = Box::new(move |fake| Box::pin(f(fake)));
        self.state().before_request = Some((n - 1, hook));
    }

    /// Every request is answered with a redirect to the same path under `url`.
    pub fn redirect_to(&self, url: &str) {
        self.state().redirect = Some(url.into());
    }

    /// Adds a calendar with this href, as given, to the listing of the calendar home.
    pub fn stray_href(&self, href: &str) {
        self.state().stray = Some(href.into());
    }

    async fn serve(self, mut stream: TcpStream) {
        let Some(request) = read_request(&mut stream).await else {
            return;
        };
        let write = matches!(request.method.as_str(), "PUT" | "DELETE");
        let hook = if write {
            self.state().before_write.take()
        } else {
            None
        };
        if let Some(hook) = hook {
            hook(self.clone()).await;
        }
        let hook = {
            let mut state = self.state();
            match state.before_request.take() {
                Some((0, hook)) => Some(hook),
                later => {
                    state.before_request = later.map(|(n, hook)| (n - 1, hook));
                    None
                }
            }
        };
        if let Some(hook) = hook {
            hook(self.clone()).await;
        }
        let answer = self.answer(&request);
        if write && answer.status < 300 && std::mem::take(&mut self.state().drop_answer) {
            return;
        }
        let mut out = format!(
            "HTTP/1.1 {} X\r\nConnection: close\r\nContent-Length: {}\r\n",
            answer.status,
            answer.body.len()
        );
        for (name, value) in &answer.headers {
            out.push_str(&format!("{name}: {value}\r\n"));
        }
        out.push_str("\r\n");
        out.push_str(&answer.body);
        // The client may have gone; nothing to do then.
        let _ = stream.write_all(out.as_bytes()).await;
        let _ = stream.shutdown().await;
    }

    fn answer(&self, r: &Request) -> Answer {
        let mut state = self.state();
        state.log.push(r.method.clone());
        if let Some(status) = state.fail_next.take() {
            return Answer::status(status);
        }
        if let Some(status) = state.redirect_next.take() {
            return Answer::status(status).with("Location", r.path.clone());
        }
        if let Some(to) = &state.redirect {
            let location = format!("{to}{}", r.path);
            return Answer::status(301).with("Location", location);
        }
        let wanted = base64::engine::general_purpose::STANDARD.encode(format!("{USER}:{PASSWORD}"));
        if r.header("authorization") != Some(&format!("Basic {wanted}")) {
            return Answer::status(401).with("WWW-Authenticate", "Basic realm=\"x\"".into());
        }
        let path = decode(&r.path);
        if r.method == "PUT" && state.unwritable.contains(&path) {
            return Answer::status(403);
        }
        if let Some(status) = state.refused.get(&path) {
            return Answer::status(*status);
        }
        if path == "/.well-known/caldav" {
            let location = encode(&state.root);
            return Answer::status(301).with("Location", location);
        }
        let mut answer = match r.method.as_str() {
            "PROPFIND" => propfind(&state, &path, r.header("depth") == Some("1")),
            "REPORT" => report(&mut state, &path, &r.body),
            "GET" | "PUT" | "DELETE" => object(&mut state, &path, r),
            _ => Answer::status(405),
        };
        if answer.status == 207 {
            let end = "</d:multistatus>";
            answer.body = answer.body.replace(end, &format!("{}{end}", state.extra));
        }
        if r.method == "PUT"
            && let Some(etag) = &state.put_etag
        {
            for (name, value) in &mut answer.headers {
                if *name == "ETag" {
                    value.clone_from(etag);
                }
            }
        }
        answer
    }
}

struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        let found = self.headers.iter().find(|(n, _)| n == name);
        found.map(|(_, v)| v.as_str())
    }
}

async fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut data = Vec::new();
    let mut chunk = [0; 4096];
    let head_end = loop {
        if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        let n = stream.read(&mut chunk).await.ok().filter(|n| *n > 0)?;
        data.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8(data[..head_end].to_vec()).ok()?;
    let mut lines = head.lines();
    let mut first = lines.next()?.split(' ');
    let (method, path) = (first.next()?.to_owned(), first.next()?.to_owned());
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let length = headers
        .iter()
        .find(|(n, _)| n == "content-length")
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    while data.len() < head_end + length {
        let n = stream.read(&mut chunk).await.ok().filter(|n| *n > 0)?;
        data.extend_from_slice(&chunk[..n]);
    }
    let body = String::from_utf8(data[head_end..].to_vec()).ok()?;
    Some(Request {
        method,
        path,
        headers,
        body,
    })
}

struct Answer {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: String,
}

impl Answer {
    fn status(status: u16) -> Answer {
        Answer {
            status,
            headers: Vec::new(),
            body: String::new(),
        }
    }

    fn with(mut self, name: &'static str, value: String) -> Answer {
        self.headers.push((name, value));
        self
    }

    fn multistatus(responses: String) -> Answer {
        let mut answer =
            Answer::status(207).with("Content-Type", "application/xml; charset=utf-8".into());
        answer.body = format!(
            "<?xml version=\"1.0\"?>\n<d:multistatus xmlns:d=\"{DAV}\" xmlns:cal=\"{CALDAV}\">{responses}</d:multistatus>"
        );
        answer
    }
}

/// `href` as it is to stand in the answer; `found` the properties of the 200 propstat.
fn response(href: &str, found: &str) -> String {
    format!(
        "<d:response><d:href>{}</d:href><d:propstat><d:prop>{found}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>",
        escape(href)
    )
}

fn calendar_props(list: &List) -> String {
    let comps: String = list
        .components
        .iter()
        .map(|c| format!("<cal:comp name=\"{c}\"/>"))
        .collect();
    let writes: &[&str] = if list.read_only {
        // Nextcloud lets the reader of a share set its own colour.
        &["read", "write-properties"]
    } else {
        &[
            "read",
            "write",
            "write-properties",
            "write-content",
            "bind",
            "unbind",
        ]
    };
    let privileges: String = writes
        .iter()
        .map(|p| format!("<d:privilege><d:{p}/></d:privilege>"))
        .collect();
    let trashed = if list.deleted {
        "<nc:deleted-calendar xmlns:nc=\"http://nextcloud.com/ns\"/>"
    } else {
        ""
    };
    format!(
        "<d:resourcetype><d:collection/><cal:calendar/>{trashed}</d:resourcetype><d:displayname>{}</d:displayname>\
         <cal:supported-calendar-component-set>{comps}</cal:supported-calendar-component-set>\
         <d:current-user-privilege-set>{privileges}</d:current-user-privilege-set>",
        escape(&list.name)
    )
}

fn propfind(state: &State, path: &str, deep: bool) -> Answer {
    let (root, principal, home) = (&state.root, state.principal(), state.home());
    if path == root {
        let inner = format!(
            "<d:current-user-principal><d:href>{}</d:href></d:current-user-principal>",
            encode(&principal)
        );
        return Answer::multistatus(response(&encode(path), &inner));
    }
    if path == principal {
        let inner = format!(
            "<cal:calendar-home-set><d:href>{}</d:href></cal:calendar-home-set>",
            encode(&home)
        );
        return Answer::multistatus(response(&encode(path), &inner));
    }
    if path != home {
        return Answer::status(404);
    }
    let collection = "<d:resourcetype><d:collection/></d:resourcetype>";
    let mut out = response(&encode(&home), collection);
    if deep {
        for (id, list) in &state.lists {
            out.push_str(&response(
                &encode(&format!("{home}{id}/")),
                &calendar_props(list),
            ));
        }
        out.push_str(&response(
            &encode(&format!("{home}inbox/")),
            "<d:resourcetype><d:collection/><cal:schedule-inbox/></d:resourcetype>",
        ));
        if let Some(href) = &state.stray {
            let list = List {
                name: "Stray".into(),
                components: vec!["VTODO".into()],
                read_only: false,
                deleted: false,
                entries: BTreeMap::new(),
            };
            out.push_str(&response(href, &calendar_props(&list)));
        }
    }
    Answer::multistatus(out)
}

/// As SabreDAV writes text: a bare CR would be lost to the reader's line-end handling.
fn data(ics: &str) -> String {
    escape(ics).replace('\r', "&#13;")
}

fn report(state: &mut State, path: &str, body: &str) -> Answer {
    let Ok(doc) = roxmltree::Document::parse(body) else {
        return Answer::status(400);
    };
    let root = doc.root_element();
    state.log.push(root.tag_name().name().to_owned());
    let Some(id) = path
        .strip_prefix(&state.home())
        .and_then(|p| p.strip_suffix('/'))
    else {
        return Answer::status(404);
    };
    let Some(list) = state.lists.get(id) else {
        return Answer::status(404);
    };
    let with_data = root
        .descendants()
        .any(|n| n.has_tag_name((CALDAV, "calendar-data")));
    let one = |href: &str, e: &Stored| {
        let mut props = format!("<d:getetag>{}</d:getetag>", escape(&e.etag));
        if with_data {
            props.push_str(&format!(
                "<cal:calendar-data>{}</cal:calendar-data>",
                data(&e.ics)
            ));
        }
        response(href, &props)
    };
    let out: String = match root.tag_name().name() {
        "calendar-multiget" => root
            .children()
            .filter(|n| n.has_tag_name((DAV, "href")))
            .filter_map(|n| n.text())
            .map(|href| {
                let wanted = decode(href);
                let name = wanted.strip_prefix(path);
                let withheld = state.withheld.contains(&wanted);
                match name.and_then(|n| list.entries.get(n)).filter(|_| !withheld) {
                    Some(e) => one(&encode(&wanted), e),
                    None => format!(
                        "<d:response><d:href>{}</d:href><d:status>HTTP/1.1 404 Not Found</d:status></d:response>",
                        escape(href)
                    ),
                }
            })
            .collect(),
        "calendar-query" => {
            let comps: Vec<&str> = root
                .descendants()
                .filter(|n| n.has_tag_name((CALDAV, "comp-filter")))
                .filter_map(|n| n.attribute("name"))
                .filter(|n| *n != "VCALENDAR")
                .collect();
            // `text-match` asks whether the value holds the text, not whether it is it.
            let uid = root
                .descendants()
                .find(|n| n.has_tag_name((CALDAV, "text-match")))
                .and_then(|n| n.text());
            list.entries
                .iter()
                .filter(|(_, e)| {
                    comps.iter().all(|c| e.ics.contains(&format!("BEGIN:{c}")))
                        && uid.is_none_or(|u| uid_of(&e.ics).is_some_and(|v| v.contains(u)))
                })
                .map(|(name, e)| one(&encode(&format!("{path}{name}")), e))
                .collect()
        }
        _ => return Answer::status(403),
    };
    Answer::multistatus(out)
}

fn object(state: &mut State, path: &str, r: &Request) -> Answer {
    let home = state.home();
    let Some((id, name)) = path.strip_prefix(&home).and_then(|p| p.split_once('/')) else {
        return Answer::status(404);
    };
    let etag = state.etag();
    let Some(list) = state.lists.get_mut(id) else {
        return Answer::status(if r.method == "PUT" { 409 } else { 404 });
    };
    let current = list.entries.get(name).map(|e| e.etag.clone());
    // Preconditions come first, also for an entry that is gone.
    if r.header("if-match")
        .is_some_and(|m| current.as_deref() != Some(m))
        || (r.header("if-none-match") == Some("*") && current.is_some())
    {
        return Answer::status(412);
    }
    if r.method != "GET" && list.read_only {
        return Answer::status(403);
    }
    match r.method.as_str() {
        "GET" => match list.entries.get(name) {
            Some(e) => {
                let mut answer = Answer::status(200).with("ETag", e.etag.clone());
                answer.body = e.ics.clone();
                answer
            }
            None => Answer::status(404),
        },
        "DELETE" => match list.entries.remove(name) {
            Some(_) => Answer::status(204),
            None => Answer::status(404),
        },
        _ => {
            // Nextcloud keeps a UID to one entry per list.
            if uid_of(&r.body)
                .and_then(|uid| name_of(list, uid))
                .is_some_and(|other| other != name)
            {
                return Answer::status(400);
            }
            list.entries.insert(
                name.to_owned(),
                Stored {
                    etag: etag.clone(),
                    ics: r.body.clone(),
                },
            );
            Answer::status(if current.is_some() { 204 } else { 201 }).with("ETag", etag)
        }
    }
}
