//! A CalDAV client for one account's to-dos. It talks to that origin only, and its errors carry no
//! address, name or entry. A gone entry deletes its reminder, so an answer that is not whole is an
//! error and never a shorter list.

use std::time::Duration;

use jiff::tz::TimeZone;
use reqwest::{Method, RequestBuilder, Response, StatusCode, header, redirect};
use sha2::Digest as _;
use url::Url;

use super::{Account, TodoError, ical};
use crate::web::dav::xml::{CALDAV, DAV, escape};

/// Room for a long list; a larger answer is not read.
const MAX_BODY: usize = 64 * 1024 * 1024;
const BATCH: usize = 50;
const MAX_REDIRECTS: usize = 5;
const NEXTCLOUD: &str = "http://nextcloud.com/ns";
const TIMEOUT: Duration = Duration::from_secs(30);
/// Somebody waits on the page while the address is first tried.
const FIRST_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct List {
    /// As the server writes it, a path; so are the hrefs of entries.
    pub href: String,
    pub name: String,
    pub writable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub href: String,
    pub etag: String,
    pub ics: String,
}

pub struct Client {
    http: reqwest::Client,
    /// Follows no redirect: a write lands where it was aimed or not at all.
    writer: reqwest::Client,
    /// The address as entered, without user info.
    base: Url,
    user: String,
    password: String,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").finish_non_exhaustive()
    }
}

/// One `<response>` of a multistatus: its href, a status of its own where it has one, and the
/// properties that were found.
struct Item<'a, 'i> {
    href: Option<&'a str>,
    status: Option<u16>,
    props: Vec<roxmltree::Node<'a, 'i>>,
}

impl<'a, 'i> Item<'a, 'i> {
    fn prop(&self, ns: &str, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
        self.props
            .iter()
            .copied()
            .find(|n| n.has_tag_name((ns, name)))
    }

    fn text(&self, ns: &str, name: &str) -> Option<&'a str> {
        self.prop(ns, name)?.text()
    }

    /// Whether the property holds an element of this name, at any depth.
    fn holds(&self, ns: &str, name: &str, inner: (&str, &str)) -> bool {
        self.prop(ns, name)
            .is_some_and(|p| p.descendants().any(|n| n.has_tag_name(inner)))
    }
}

/// No DTDs, as in `web::dav::xml`.
fn parse(body: &str) -> Result<roxmltree::Document<'_>, TodoError> {
    let opts = roxmltree::ParsingOptions {
        allow_dtd: false,
        ..Default::default()
    };
    let doc =
        roxmltree::Document::parse_with_options(body, opts).map_err(|_| TodoError::Unreadable)?;
    if !doc.root_element().has_tag_name((DAV, "multistatus")) {
        return Err(TodoError::Unreadable);
    }
    Ok(doc)
}

fn items<'a, 'i>(doc: &'a roxmltree::Document<'i>) -> impl Iterator<Item = Item<'a, 'i>> {
    let responses = doc.root_element().children();
    responses
        .filter(|n| n.has_tag_name((DAV, "response")))
        .map(|response| {
            let child = |n: roxmltree::Node<'a, 'i>, name| {
                n.children().find(|c| c.has_tag_name((DAV, name)))
            };
            let href = child(response, "href")
                .and_then(|h| h.text())
                .map(str::trim);
            // Unreadable as a number counts as a failure, not as no status.
            let status = child(response, "status").map(|s| {
                let code = s.text().and_then(|t| t.split_whitespace().nth(1));
                code.and_then(|c| c.parse().ok()).unwrap_or(0)
            });
            let props = response
                .children()
                .filter(|n| n.has_tag_name((DAV, "propstat")))
                .filter(|&ps| {
                    child(ps, "status")
                        .and_then(|s| s.text())
                        .is_some_and(|s| s.contains(" 200"))
                })
                .filter_map(|ps| child(ps, "prop"))
                .flat_map(|p| p.children().filter(|c| c.is_element()))
                .collect();
            Item {
                href,
                status,
                props,
            }
        })
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.origin() == b.origin()
}

fn sent(e: reqwest::Error) -> TodoError {
    if e.is_redirect() {
        TodoError::Redirect
    } else {
        TodoError::Unreachable
    }
}

fn check(status: StatusCode) -> Result<(), TodoError> {
    match status.as_u16() {
        200..=299 => Ok(()),
        300..=399 => Err(TodoError::Redirect),
        401 => Err(TodoError::Auth),
        403 => Err(TodoError::Refused),
        404 => Err(TodoError::NotFound),
        412 => Err(TodoError::Changed),
        other => Err(TodoError::Status(other)),
    }
}

fn etag_of(resp: &Response) -> Option<String> {
    let etag = resp.headers().get(header::ETAG)?.to_str().ok()?;
    // `If-Match` never matches a weak one.
    (!etag.is_empty() && !etag.starts_with("W/")).then(|| etag.to_owned())
}

/// The UID where it is safe in a path; else what is safe of it, and a digest to keep it apart.
fn file_name(uid: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
    if !uid.is_empty() && uid.len() <= 100 && !uid.starts_with('.') && uid.chars().all(safe) {
        return format!("{uid}.ics");
    }
    let kept: String = uid
        .chars()
        .filter(|&c| safe(c) && c != '.')
        .take(40)
        .collect();
    let digest = hex::encode(sha2::Sha256::digest(uid.as_bytes()));
    format!("{kept}-{}.ics", &digest[..32])
}

impl Client {
    pub fn new(a: &Account) -> Result<Client, TodoError> {
        let mut base = Url::parse(a.url.trim()).map_err(|_| TodoError::Unreachable)?;
        if !matches!(base.scheme(), "http" | "https") || base.host().is_none() {
            return Err(TodoError::Unreachable);
        }
        // Credentials come from their own fields, never from the address.
        let _ = base.set_username("");
        let _ = base.set_password(None);
        base.set_query(None);
        base.set_fragment(None);
        let origin = base.clone();
        let build = |policy| {
            reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(5))
                .timeout(TIMEOUT)
                .user_agent("engram")
                .redirect(policy)
                .build()
                .map_err(|_| TodoError::Unreachable)
        };
        let http = build(redirect::Policy::custom(move |hop| {
            if hop.previous().len() > MAX_REDIRECTS || !same_origin(hop.url(), &origin) {
                hop.error("redirect refused")
            } else {
                hop.follow()
            }
        }))?;
        let writer = build(redirect::Policy::none())?;
        Ok(Client {
            http,
            writer,
            base,
            user: a.user.clone(),
            password: a.password.clone(),
        })
    }

    /// An href as an address, refused where it leads away from the account's server.
    fn url_of(&self, href: &str) -> Result<Url, TodoError> {
        let url = self.base.join(href).map_err(|_| TodoError::Unreadable)?;
        if !same_origin(&url, &self.base) {
            return Err(TodoError::Redirect);
        }
        Ok(url)
    }

    /// An href out of an answer as a path, as the server wrote it; `None` for another server.
    /// A proxy may leave the other of `http` and `https` in it; only the path is used.
    fn path_of(&self, from: &Url, href: &str) -> Option<String> {
        let url = from.join(href.trim()).ok()?;
        let web = matches!(url.scheme(), "http" | "https");
        let ours = web && url.host() == self.base.host() && url.port() == self.base.port();
        ours.then(|| url.path().to_owned())
    }

    fn request(
        &self,
        http: &reqwest::Client,
        method: &str,
        url: Url,
    ) -> Result<RequestBuilder, TodoError> {
        let method = Method::from_bytes(method.as_bytes()).map_err(|_| TodoError::Unreadable)?;
        let request = http.request(method, url);
        Ok(request.basic_auth(&self.user, Some(&self.password)))
    }

    /// Sends a PROPFIND or REPORT; returns the multistatus and the address that answered, which
    /// its relative hrefs count from.
    async fn multistatus(
        &self,
        method: &str,
        url: Url,
        depth: &str,
        body: String,
        timeout: Duration,
    ) -> Result<(Url, String), TodoError> {
        let mut resp = self
            .request(&self.http, method, url)?
            .header("Depth", depth)
            .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
            .timeout(timeout)
            .body(body)
            .send()
            .await
            .map_err(sent)?;
        check(resp.status())?;
        if resp.status() != StatusCode::MULTI_STATUS {
            return Err(TodoError::Unreadable);
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(sent)? {
            if body.len() + chunk.len() > MAX_BODY {
                return Err(TodoError::Unreadable);
            }
            body.extend_from_slice(&chunk);
        }
        let text = String::from_utf8(body).map_err(|_| TodoError::Unreadable)?;
        Ok((resp.url().clone(), text))
    }

    /// The address a property of the resource at `url` points to.
    async fn pointer(
        &self,
        url: Url,
        ns: &str,
        name: &str,
        timeout: Duration,
    ) -> Result<Url, TodoError> {
        let body = format!(
            r#"<?xml version="1.0"?><d:propfind xmlns:d="DAV:" xmlns:x="{ns}"><d:prop><x:{name}/></d:prop></d:propfind>"#
        );
        let (from, text) = self
            .multistatus("PROPFIND", url, "0", body, timeout)
            .await?;
        let doc = parse(&text)?;
        items(&doc)
            .find_map(|item| {
                let href = item.prop(ns, name)?.children();
                let href = href.into_iter().find(|n| n.has_tag_name((DAV, "href")))?;
                let path = self.path_of(&from, href.text()?)?;
                self.url_of(&path).ok()
            })
            .ok_or(TodoError::NotFound)
    }

    /// Where the calendars are: by Nextcloud's own path, the address as given, or `.well-known`.
    async fn home(&self) -> Result<Url, TodoError> {
        let mut dir = self.base.clone();
        if !dir.path().ends_with('/') {
            dir.set_path(&format!("{}/", dir.path()));
        }
        let candidates = [
            dir.join("remote.php/dav/"),
            Ok(self.base.clone()),
            self.base.join("/.well-known/caldav"),
        ];
        let mut timeout = FIRST_TIMEOUT;
        let mut fault = None;
        for url in candidates.into_iter().flatten() {
            let found = async {
                let principal = self
                    .pointer(url, DAV, "current-user-principal", timeout)
                    .await?;
                self.pointer(principal, CALDAV, "calendar-home-set", TIMEOUT)
                    .await
            };
            match found.await {
                Ok(home) => return Ok(home),
                // Trying on would not help, and repeated bad passwords get an address throttled.
                Err(e @ (TodoError::Auth | TodoError::Unreachable)) => return Err(e),
                Err(TodoError::NotFound) => {}
                Err(e) => {
                    fault.get_or_insert(e);
                }
            }
            timeout = TIMEOUT;
        }
        Err(fault.unwrap_or(TodoError::NoLists))
    }

    /// The calendars that take to-dos.
    pub async fn lists(&self) -> Result<Vec<List>, TodoError> {
        const BODY: &str = r#"<?xml version="1.0"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:resourcetype/><d:displayname/><c:supported-calendar-component-set/><d:current-user-privilege-set/><x:deleted-calendar xmlns:x="http://nextcloud.com/ns"/></d:prop></d:propfind>"#;
        let home = self.home().await?;
        let (from, text) = self
            .multistatus("PROPFIND", home, "1", BODY.into(), TIMEOUT)
            .await?;
        let doc = parse(&text)?;
        let lists: Vec<List> = items(&doc)
            .filter(|item| item.holds(DAV, "resourcetype", (CALDAV, "calendar")))
            // Nextcloud lists a deleted calendar while it is in the trash bin.
            .filter(|item| {
                let mark = "deleted-calendar";
                item.prop(NEXTCLOUD, mark).is_none()
                    && !item.holds(DAV, "resourcetype", (NEXTCLOUD, mark))
            })
            // A calendar that names no components takes all of them.
            .filter(|item| {
                item.prop(CALDAV, "supported-calendar-component-set")
                    .is_none_or(|set| {
                        set.children().any(|c| {
                            c.attribute("name")
                                .is_some_and(|n| n.eq_ignore_ascii_case("VTODO"))
                        })
                    })
            })
            .filter_map(|item| {
                let href = self.path_of(&from, item.href?)?;
                let name = item
                    .text(DAV, "displayname")
                    .filter(|n| !n.trim().is_empty())
                    .map_or_else(
                        || {
                            let last = href.trim_end_matches('/').rsplit('/').next();
                            last.unwrap_or_default().to_owned()
                        },
                        str::to_owned,
                    );
                // `write-properties` alone is what a read-only share has.
                let privileges = "current-user-privilege-set";
                let writable = item.prop(DAV, privileges).is_none()
                    || ["write", "write-content", "all"]
                        .iter()
                        .any(|p| item.holds(DAV, privileges, (DAV, p)));
                Some(List {
                    href,
                    name,
                    writable,
                })
            })
            .collect();
        if lists.is_empty() {
            return Err(TodoError::NoLists);
        }
        Ok(lists)
    }

    /// A REPORT on a list, asking for the ETag and whatever `wanted` adds, of what `rest` names.
    async fn report(
        &self,
        list: &str,
        kind: &str,
        wanted: &str,
        rest: &str,
    ) -> Result<(Url, String), TodoError> {
        let body = format!(
            r#"<?xml version="1.0"?><c:{kind} xmlns:d="DAV:" xmlns:c="{CALDAV}"><d:prop><d:getetag/>{wanted}</d:prop>{rest}</c:{kind}>"#
        );
        let url = self.url_of(list)?;
        self.multistatus("REPORT", url, "1", body, TIMEOUT).await
    }

    /// The entries a REPORT answered with, by path. Only one the server calls gone is left out;
    /// whatever else is not a whole entry fails the answer.
    fn answered<'a, 'i>(
        &self,
        list: &str,
        from: &Url,
        doc: &'a roxmltree::Document<'i>,
    ) -> Result<Vec<(String, Item<'a, 'i>)>, TodoError> {
        let list = self.url_of(list)?;
        let mut answered = Vec::new();
        for item in items(doc) {
            let path = item.href.and_then(|h| self.path_of(from, h));
            let path = path.ok_or(TodoError::Unreadable)?;
            match item.status {
                None | Some(200) => answered.push((path, item)),
                Some(404) if path.trim_end_matches('/') != list.path().trim_end_matches('/') => {}
                // Among them 507 on the list: Nextcloud cut the answer short.
                Some(_) => return Err(TodoError::Unreadable),
            }
        }
        Ok(answered)
    }

    /// Href and ETag of every to-do in the list. Events in the same calendar are not asked for.
    pub async fn etags(&self, list: &str) -> Result<Vec<(String, String)>, TodoError> {
        const FILTER: &str = r#"<c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VTODO"/></c:comp-filter></c:filter>"#;
        let (from, text) = self.report(list, "calendar-query", "", FILTER).await?;
        let doc = parse(&text)?;
        let answered = self.answered(list, &from, &doc)?.into_iter();
        answered
            .map(|(href, item)| {
                let etag = item.text(DAV, "getetag").ok_or(TodoError::Unreadable)?;
                Ok((href, etag.to_owned()))
            })
            .collect()
    }

    /// The entries at these hrefs; one that is gone is left out.
    pub async fn fetch(&self, list: &str, hrefs: &[String]) -> Result<Vec<Entry>, TodoError> {
        let mut entries = Vec::with_capacity(hrefs.len());
        for batch in hrefs.chunks(BATCH) {
            let named: String = batch
                .iter()
                .map(|h| format!("<d:href>{}</d:href>", escape(h)))
                .collect();
            let (from, text) = self
                .report(list, "calendar-multiget", "<c:calendar-data/>", &named)
                .await?;
            let doc = parse(&text)?;
            entries.extend(self.entries(list, &from, &doc)?);
        }
        Ok(entries)
    }

    fn entries(
        &self,
        list: &str,
        from: &Url,
        doc: &roxmltree::Document<'_>,
    ) -> Result<Vec<Entry>, TodoError> {
        let answered = self.answered(list, from, doc)?.into_iter();
        answered
            .map(|(href, item)| {
                let text = |ns, name| item.text(ns, name).map(str::to_owned);
                Ok(Entry {
                    href,
                    etag: text(DAV, "getetag").ok_or(TodoError::Unreadable)?,
                    ics: text(CALDAV, "calendar-data").ok_or(TodoError::Unreadable)?,
                })
            })
            .collect()
    }

    /// Whether the list holds a to-do with this UID.
    pub async fn find_uid(&self, list: &str, uid: &str) -> Result<bool, TodoError> {
        let filter = format!(
            r#"<c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VTODO"><c:prop-filter name="UID"><c:text-match collation="i;octet">{}</c:text-match></c:prop-filter></c:comp-filter></c:comp-filter></c:filter>"#,
            escape(uid)
        );
        let (from, text) = self
            .report(list, "calendar-query", "<c:calendar-data/>", &filter)
            .await?;
        let doc = parse(&text)?;
        // `text-match` also finds a UID that only holds this one. What cannot be read may be it.
        let mut found = false;
        for e in self.entries(list, &from, &doc)? {
            let todo = ical::read(&e.ics, &TimeZone::UTC).ok_or(TodoError::Unreadable)?;
            found |= todo.uid == uid;
        }
        Ok(found)
    }

    async fn put(
        &self,
        url: Url,
        condition: (header::HeaderName, &str),
        ics: &str,
    ) -> Result<Option<String>, TodoError> {
        let resp = self
            .request(&self.writer, "PUT", url)?
            .header(condition.0, condition.1)
            .header(header::CONTENT_TYPE, "text/calendar; charset=utf-8")
            .body(ics.to_owned())
            .send()
            .await
            .map_err(sent)?;
        check(resp.status())?;
        // Absent where the server did not store the bytes as sent.
        Ok(etag_of(&resp))
    }

    /// Writes a new entry and never over one that is there.
    pub async fn create(
        &self,
        list: &str,
        uid: &str,
        ics: &str,
    ) -> Result<(String, Option<String>), TodoError> {
        let slash = if list.ends_with('/') { "" } else { "/" };
        let url = self.url_of(&format!("{list}{slash}{}", file_name(uid)))?;
        let href = url.path().to_owned();
        let etag = self.put(url, (header::IF_NONE_MATCH, "*"), ics).await?;
        Ok((href, etag))
    }

    pub async fn update(
        &self,
        href: &str,
        etag: &str,
        ics: &str,
    ) -> Result<Option<String>, TodoError> {
        // An empty `If-Match` may pass as none at all.
        if etag.is_empty() {
            return Err(TodoError::Changed);
        }
        let url = self.url_of(href)?;
        self.put(url, (header::IF_MATCH, etag), ics).await
    }

    /// Done too where the entry is gone already; that is `false`, as it may only have moved.
    pub async fn delete(&self, href: &str, etag: &str) -> Result<bool, TodoError> {
        if etag.is_empty() {
            return Err(TodoError::Changed);
        }
        let url = self.url_of(href)?;
        let resp = self
            .request(&self.writer, "DELETE", url.clone())?
            .header(header::IF_MATCH, etag)
            .send()
            .await
            .map_err(sent)?;
        match check(resp.status()) {
            Ok(()) => Ok(true),
            Err(TodoError::NotFound) => Ok(false),
            // SabreDAV fails `If-Match` on a gone entry before it would say 404.
            Err(TodoError::Changed) => {
                let get = self.request(&self.writer, "GET", url)?;
                let there = get.send().await.map_err(sent)?;
                match check(there.status()) {
                    Err(TodoError::NotFound) => Ok(false),
                    Ok(()) => Err(TodoError::Changed),
                    Err(e) => Err(e),
                }
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::todo_sync::fake::{FakeCalDav, PASSWORD, USER};

    fn todo(uid: &str, title: &str) -> String {
        format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:{uid}\r\nSUMMARY:{title}\r\nEND:VTODO\r\nEND:VCALENDAR\r\n"
        )
    }

    async fn server() -> (FakeCalDav, Client, String) {
        let nc = FakeCalDav::start().await;
        let list = nc.add_list("tasks", "Tasks");
        let client = Client::new(&nc.account()).unwrap();
        (nc, client, list)
    }

    #[tokio::test]
    async fn lists_that_take_todos_are_found() {
        let (nc, client, tasks) = server().await;
        nc.add_calendar("events", "Events", &["VEVENT"]);
        let shared = nc.add_calendar("shared", "Theirs & mine", &["VEVENT", "VTODO"]);
        nc.read_only("shared");
        let mut lists = client.lists().await.unwrap();
        lists.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(
            lists,
            [
                List {
                    href: tasks,
                    name: "Tasks".into(),
                    writable: true
                },
                List {
                    href: shared,
                    name: "Theirs & mine".into(),
                    writable: false
                },
            ]
        );
    }

    #[tokio::test]
    async fn an_account_without_todo_lists_is_said_to_have_none() {
        let nc = FakeCalDav::start().await;
        nc.add_calendar("events", "Events", &["VEVENT"]);
        let client = Client::new(&nc.account()).unwrap();
        assert_eq!(client.lists().await.unwrap_err(), TodoError::NoLists);
    }

    #[tokio::test]
    async fn the_lists_are_found_from_the_dav_address_and_over_well_known() {
        let (nc, _, _) = server().await;
        nc.mount("/elsewhere/");
        for url in [format!("{}/elsewhere", nc.url()), nc.url().to_owned()] {
            let mut account = nc.account();
            account.url = url;
            let lists = Client::new(&account).unwrap().lists().await.unwrap();
            assert_eq!(lists.len(), 1);
        }
    }

    #[tokio::test]
    async fn an_href_on_another_host_is_ignored() {
        let (nc, client, _) = server().await;
        nc.stray_href("http://elsewhere.invalid/calendars/x/");
        assert_eq!(client.lists().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn entries_are_read_in_batches() {
        let (nc, client, list) = server().await;
        for i in 0..120 {
            nc.put(
                "tasks",
                &format!("u{i}"),
                &todo(&format!("u{i}"), "Water & <plants>"),
            );
        }
        nc.put(
            "tasks",
            "an event",
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:an event\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        );
        let etags = client.etags(&list).await.unwrap();
        assert_eq!(etags.len(), 120);
        let hrefs: Vec<String> = etags.iter().map(|(h, _)| h.clone()).collect();
        let entries = client.fetch(&list, &hrefs).await.unwrap();
        assert_eq!(nc.count("calendar-multiget"), 3);
        assert_eq!(entries.len(), 120);
        let first = entries
            .iter()
            .find(|e| Some(&e.href) == nc.href("tasks", "u0").as_ref())
            .unwrap();
        // Byte for byte, the line ends included.
        assert_eq!(first.ics, todo("u0", "Water & <plants>"));
        assert!(etags.contains(&(first.href.clone(), first.etag.clone())));
    }

    #[tokio::test]
    async fn an_entry_gone_meanwhile_is_left_out_of_what_is_fetched() {
        let (nc, client, list) = server().await;
        let href = nc.put("tasks", "u1", &todo("u1", "a"));
        nc.delete("tasks", "u1");
        assert_eq!(client.fetch(&list, &[href]).await.unwrap(), []);
    }

    #[tokio::test]
    async fn a_changed_entry_is_not_overwritten() {
        let (nc, client, list) = server().await;
        let (href, etag) = client.create(&list, "u1", &todo("u1", "a")).await.unwrap();
        let etag = etag.unwrap();
        nc.put("tasks", "u1", &todo("u1", "theirs"));
        assert_eq!(
            client.update(&href, &etag, &todo("u1", "ours")).await,
            Err(TodoError::Changed)
        );
        assert_eq!(client.delete(&href, &etag).await, Err(TodoError::Changed));
        assert_eq!(nc.get("tasks", "u1").unwrap(), todo("u1", "theirs"));
    }

    #[tokio::test]
    async fn an_update_answers_with_the_new_etag_and_a_delete_of_a_gone_entry_is_done() {
        let (nc, client, list) = server().await;
        let (href, etag) = client.create(&list, "u1", &todo("u1", "a")).await.unwrap();
        let next = client
            .update(&href, &etag.unwrap(), &todo("u1", "b"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            client.etags(&list).await.unwrap(),
            [(href.clone(), next.clone())]
        );
        assert_eq!(client.delete(&href, &next).await, Ok(true));
        assert_eq!(nc.get("tasks", "u1"), None);
        // SabreDAV answers 412, not 404, when `If-Match` names a gone entry.
        assert_eq!(client.delete(&href, &next).await, Ok(false));
    }

    #[tokio::test]
    async fn creating_twice_is_changed_not_doubled() {
        let (nc, client, list) = server().await;
        client.create(&list, "u1", &todo("u1", "a")).await.unwrap();
        assert_eq!(
            client.create(&list, "u1", &todo("u1", "a")).await,
            Err(TodoError::Changed)
        );
        assert_eq!(nc.uids("tasks"), ["u1"]);
    }

    #[tokio::test]
    async fn any_uid_makes_a_safe_file_name_of_its_own() {
        let (nc, client, list) = server().await;
        let (a, _) = client
            .create(&list, "a/b ?#", &todo("a/b ?#", "a"))
            .await
            .unwrap();
        let (b, _) = client
            .create(&list, "a:b ?#", &todo("a:b ?#", "b"))
            .await
            .unwrap();
        assert_ne!(a, b);
        // What the server lists is what `create` said it would be.
        assert_eq!(Some(a), nc.href("tasks", "a/b ?#"));
        assert_eq!(Some(b), nc.href("tasks", "a:b ?#"));
    }

    #[tokio::test]
    async fn a_wrong_password_is_auth() {
        let (nc, _, list) = server().await;
        let mut account = nc.account();
        account.password = "wrong".into();
        let client = Client::new(&account).unwrap();
        assert_eq!(client.lists().await.unwrap_err(), TodoError::Auth);
        // Asked once: Nextcloud slows down whoever keeps trying.
        assert_eq!(nc.requests(), 1);
        assert_eq!(client.etags(&list).await.unwrap_err(), TodoError::Auth);
    }

    #[tokio::test]
    async fn refusals_are_told_apart() {
        let (nc, client, list) = server().await;
        for (status, error) in [
            (403, TodoError::Refused),
            (404, TodoError::NotFound),
            (500, TodoError::Status(500)),
            (200, TodoError::Unreadable),
        ] {
            nc.fail_next(status);
            assert_eq!(client.etags(&list).await.unwrap_err(), error);
        }
        let href = nc.put("tasks", "u1", &todo("u1", "a"));
        nc.refuse(&href, 403);
        assert_eq!(client.delete(&href, "\"x\"").await, Err(TodoError::Refused));
    }

    #[tokio::test]
    async fn a_redirect_to_another_host_is_refused() {
        let (nc, client, list) = server().await;
        let other = FakeCalDav::start().await;
        nc.redirect_to(other.url());
        assert_eq!(client.lists().await.unwrap_err(), TodoError::Redirect);
        assert_eq!(client.etags(&list).await.unwrap_err(), TodoError::Redirect);
        assert_eq!(
            client.create(&list, "u1", &todo("u1", "a")).await,
            Err(TodoError::Redirect)
        );
        let abroad = format!("{}/x.ics", other.url());
        assert_eq!(
            client.delete(&abroad, "\"x\"").await,
            Err(TodoError::Redirect)
        );
        let scheme_relative = abroad.trim_start_matches("http:");
        assert_eq!(
            client.etags(scheme_relative).await.unwrap_err(),
            TodoError::Redirect
        );
        assert_eq!(other.requests(), 0);
    }

    #[tokio::test]
    async fn an_uid_is_found_in_another_list() {
        let (nc, client, tasks) = server().await;
        let other = nc.add_list("other", "Other");
        nc.put("tasks", "u1", &todo("u1", "a"));
        nc.move_to("tasks", "other", "u1");
        assert!(!client.find_uid(&tasks, "u1").await.unwrap());
        assert!(client.find_uid(&other, "u1").await.unwrap());
        // The server matches a part of the value; only the whole UID counts.
        assert!(!client.find_uid(&other, "u").await.unwrap());
    }

    #[tokio::test]
    async fn the_hooks_lose_an_answer_and_step_in_before_a_write() {
        let (nc, client, list) = server().await;
        nc.drop_answer_after_write();
        assert_eq!(
            client.create(&list, "u1", &todo("u1", "a")).await,
            Err(TodoError::Unreachable)
        );
        assert_eq!(nc.uids("tasks"), ["u1"]);
        let (href, etag) = client.etags(&list).await.unwrap().remove(0);
        nc.before_next_write(|nc| async move {
            nc.put("tasks", "u1", &todo("u1", "theirs"));
        });
        assert_eq!(
            client.update(&href, &etag, &todo("u1", "ours")).await,
            Err(TodoError::Changed)
        );
    }

    #[tokio::test]
    async fn nothing_private_is_printed() {
        let nc = FakeCalDav::start().await;
        let mut account = nc.account();
        account.lists = vec![nc.list_href("tasks")];
        account.target = nc.list_href("tasks");
        let client = Client::new(&account).unwrap();
        let host = nc.url().trim_start_matches("http://");
        let mut printed = vec![format!("{account:?}"), format!("{client:?}")];
        for e in [
            TodoError::Auth,
            TodoError::Refused,
            TodoError::NotFound,
            TodoError::Changed,
            TodoError::Status(500),
            TodoError::Unreachable,
            TodoError::Redirect,
            TodoError::Unreadable,
            TodoError::NoLists,
        ] {
            printed.push(format!("{e} {e:?}"));
        }
        for text in printed {
            for private in [PASSWORD, USER, "anna", host, "127.0.0.1"] {
                assert!(!text.contains(private), "{text}");
            }
        }
        assert_eq!(account.key(), format!("{USER}@{}", nc.url()));
    }

    /// A `<response>` as the fake writes it; `rest` follows the href.
    fn answered(href: &str, rest: &str) -> String {
        format!("<d:response><d:href>{href}</d:href>{rest}</d:response>")
    }

    fn found(props: &str) -> String {
        format!(
            "<d:propstat><d:prop>{props}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat>"
        )
    }

    fn status(line: &str) -> String {
        format!("<d:status>HTTP/1.1 {line}</d:status>")
    }

    /// What `etags`, `fetch` and `find_uid` make of a REPORT answer with `extra` in it.
    async fn reads(extra: &str) -> [Result<usize, TodoError>; 3] {
        let (nc, client, list) = server().await;
        let href = nc.put("tasks", "u1", &todo("u1", "a"));
        nc.extra_response(extra);
        [
            client.etags(&list).await.map(|e| e.len()),
            client.fetch(&list, &[href]).await.map(|e| e.len()),
            client.find_uid(&list, "u1").await.map(usize::from),
        ]
    }

    #[tokio::test]
    async fn an_incomplete_answer_is_unreadable_not_a_shorter_one() {
        let list = FakeCalDav::start().await.list_href("tasks");
        let entry = format!("{list}u2.ics");
        let data = found("<d:getetag>\"2\"</d:getetag><cal:calendar-data>x</cal:calendar-data>");
        let mut cases = vec![
            // Cut short: Nextcloud says so on the collection.
            answered(&list, &status("507 Insufficient Storage")),
            answered(&entry, &status("403 Forbidden")),
            answered(&entry, &status("500 Internal Server Error")),
            answered(
                &entry,
                &found("<d:getcontenttype>text/calendar</d:getcontenttype>"),
            ),
            answered("http://elsewhere.invalid/u2.ics", &data),
            answered("https://127.0.0.1:1/u2.ics", &data),
            format!("<d:response>{data}</d:response>"),
        ];
        for case in cases.drain(..) {
            let unreadable = Err(TodoError::Unreadable);
            assert_eq!(
                reads(&case).await,
                [unreadable.clone(), unreadable.clone(), unreadable],
                "{case}"
            );
        }
        let gone = answered(&entry, &status("404 Not Found"));
        assert_eq!(reads(&gone).await, [Ok(1), Ok(1), Ok(1)]);
    }

    #[tokio::test]
    async fn an_entry_without_its_data_is_unreadable() {
        let (nc, client, list) = server().await;
        let entry = format!("{list}u2.ics");
        let refused = "<d:propstat><d:prop><cal:calendar-data/></d:prop><d:status>HTTP/1.1 403 Forbidden</d:status></d:propstat>";
        nc.extra_response(&answered(
            &entry,
            &format!("{}{refused}", found("<d:getetag>\"2\"</d:getetag>")),
        ));
        let hrefs = [entry];
        assert_eq!(
            client.fetch(&list, &hrefs).await,
            Err(TodoError::Unreadable)
        );
        assert_eq!(
            client.find_uid(&list, "u1").await,
            Err(TodoError::Unreadable)
        );
    }

    #[tokio::test]
    async fn a_proxy_that_writes_the_other_scheme_is_understood() {
        let (nc, client, list) = server().await;
        let abroad = nc.url().replace("http:", "https:");
        nc.extra_response(&answered(
            &format!("{abroad}{list}u2.ics"),
            &found("<d:getetag>\"2\"</d:getetag>"),
        ));
        assert_eq!(
            client.etags(&list).await.unwrap(),
            [(format!("{list}u2.ics"), "\"2\"".to_owned())]
        );
    }

    #[tokio::test]
    async fn nothing_is_written_without_an_etag() {
        let (nc, client, _) = server().await;
        let href = nc.put("tasks", "u1", &todo("u1", "a"));
        assert_eq!(
            client.update(&href, "", &todo("u1", "b")).await,
            Err(TodoError::Changed)
        );
        assert_eq!(client.delete(&href, "").await, Err(TodoError::Changed));
        assert_eq!(nc.requests(), 0);
    }

    #[tokio::test]
    async fn a_write_follows_no_redirect() {
        let (nc, client, list) = server().await;
        let href = nc.put("tasks", "u1", &todo("u1", "a"));
        let (_, etag) = client.etags(&list).await.unwrap().remove(0);
        for status in [301, 302, 303, 307, 308] {
            nc.redirect_next(status);
            assert_eq!(
                client.update(&href, &etag, &todo("u1", "b")).await,
                Err(TodoError::Redirect)
            );
            nc.redirect_next(status);
            assert_eq!(client.delete(&href, &etag).await, Err(TodoError::Redirect));
            nc.redirect_next(status);
            assert_eq!(
                client.create(&list, "u2", &todo("u2", "b")).await,
                Err(TodoError::Redirect)
            );
        }
        assert_eq!(nc.get("tasks", "u1").unwrap(), todo("u1", "a"));
        assert_eq!(nc.uids("tasks"), ["u1"]);
    }

    #[tokio::test]
    async fn an_etag_that_cannot_be_matched_is_none() {
        let (nc, client, list) = server().await;
        for (uid, etag) in [("u1", "W/\"1\""), ("u2", "")] {
            nc.answer_puts_with_etag(etag);
            let (_, got) = client.create(&list, uid, &todo(uid, "a")).await.unwrap();
            assert_eq!(got, None, "{etag}");
        }
    }

    #[tokio::test]
    async fn a_calendar_in_the_trash_bin_is_no_list() {
        let (nc, client, tasks) = server().await;
        nc.add_list("old", "Old");
        nc.trash_list("old");
        // The mark as a property of its own, too.
        nc.extra_response(&answered(
            &nc.list_href("older"),
            &found(
                "<d:resourcetype><cal:calendar/></d:resourcetype><x:deleted-calendar xmlns:x=\"http://nextcloud.com/ns\"/>",
            ),
        ));
        let lists = client.lists().await.unwrap();
        assert_eq!(lists.iter().map(|l| &l.href).collect::<Vec<_>>(), [&tasks]);
    }
}
