//! The "Nextcloud reminders" section of the settings page. Showing how the sync stands contacts
//! nobody; the lists are asked for once the section is on screen. The password goes in and never
//! comes out: nothing here hands an `Account` to a template.

use crate::core::Core;
use crate::error::{Error, Result};
use crate::tenants::Tenant;
use crate::todo_sync::client::{Client, List};
use crate::todo_sync::run::{Answer, Phase, State as Sync, account_stored, answer, state};
use crate::todo_sync::{Account, TodoError};
use crate::web::auth_routes::HtmlTemplate;
use crate::web::settings::points_inward;
use crate::web::state::AppState;
use crate::web::tenant::InBrowser;
use crate::web::ui_error::{UiError, UiResult};
use askama::Template;
use axum::Router;
use axum::extract::{Form, Query, RawForm, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use sha2::Digest as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// More titles than this are folded away.
const OPEN_TITLES: usize = 10;
const REFUSED: &str = "The server refused the user name or password. Change it to go on.";

const WORKING: &str = "Working on it. This can take a few minutes.";

#[derive(Default)]
struct Section {
    account: Option<Connected>,
    form: Option<AccountForm>,
    error: Option<String>,
    /// What a test found.
    said: Option<String>,
    back: bool,
    /// The answer to an undo, whose button swaps nothing itself.
    oob: bool,
}

#[derive(Default)]
struct AccountForm {
    url: String,
    user: String,
    /// Change, not Connect: a blank password can keep the stored one.
    stored: bool,
}

struct Connected {
    /// Without the scheme, which is said only where it is not https.
    server: String,
    user: String,
    plain_http: bool,
    paused: bool,
    lists: Lists,
    /// `None` until lists are chosen: before that there is nothing to sync.
    standing: Option<Standing>,
}

enum Lists {
    /// The page asks for them once it is shown.
    Unread,
    /// Not asked for with a password that was refused: Nextcloud locks out who keeps trying.
    Withheld,
    Failed(String),
    Read(Vec<ListRow>),
}

struct ListRow {
    href: String,
    name: String,
    writable: bool,
    ticked: bool,
    target: bool,
}

struct Titles {
    text: String,
    titles: Vec<String>,
    /// Beside a button that deletes them: never folded away.
    loss: bool,
}

impl Titles {
    fn is_long(&self) -> bool {
        self.titles.len() > OPEN_TITLES
    }
}

/// The buttons a waiting sync offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    Nothing,
    Start,
    DeleteOrKeep,
    /// Nothing is lost that could be deleted.
    Keep,
}

struct Standing {
    kind: &'static str,
    headline: String,
    /// What waits for Start while the rest goes on. Apart, as a status does not wrap.
    waiting: String,
    groups: Vec<Titles>,
    problem: Option<String>,
    changed: bool,
    held_back: bool,
    ask: Ask,
    digest: String,
    unsynced: Vec<String>,
    phase: Phase,
    /// What an answer was given to, as it goes into an address: see `asked`.
    seen: Option<String>,
    /// Of what is shown, so that the same is not swapped in again.
    mark: String,
    /// The answer may have been carried out before this was on the page to hear of it.
    once_more: bool,
}

impl Standing {
    /// To be called last. How it is read again is not part of what is shown.
    fn seal(&mut self) -> Result<()> {
        self.mark.clear();
        let once_more = std::mem::take(&mut self.once_more);
        let html = StateTemplate { s: self }.render();
        self.once_more = once_more;
        let html = html.map_err(|e| Error::Internal(e.to_string()))?;
        let digest = hex::encode(sha2::Sha256::digest(html.as_bytes()));
        self.mark = digest.chars().take(16).collect();
        Ok(())
    }
}

/// An answer on its way, so that a second press is not another one.
struct Pending(Arc<AtomicBool>);

impl Pending {
    fn claim(core: &Core) -> Option<Pending> {
        let taken = core.todo_answer.swap(true, Ordering::SeqCst);
        (!taken).then(|| Pending(core.todo_answer.clone()))
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

#[derive(Template)]
#[template(path = "_nextcloud_state.html")]
struct StateTemplate<'a> {
    s: &'a Standing,
}

#[derive(Template)]
#[template(path = "_nextcloud.html")]
struct SectionTemplate {
    nc: Section,
}

#[derive(Template)]
#[template(path = "_nextcloud_lists.html")]
struct ListsTemplate {
    lists: Lists,
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn ago(secs: i64) -> String {
    let n = |n: i64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match secs {
        s if s < 60 => "less than a minute ago".into(),
        s if s < 3_600 => n(s / 60, "minute"),
        s if s < 86_400 => n(s / 3_600, "hour"),
        s => n(s / 86_400, "day"),
    }
}

fn is_auth(problem: Option<&str>) -> bool {
    problem == Some(TodoError::Auth.to_string().as_str())
}

fn is_refused(s: &Sync) -> bool {
    s.phase == Phase::Stopped || is_auth(s.problem.as_deref())
}

fn named(title: String) -> String {
    match title.trim() {
        "" => "(no title)".into(),
        _ => title,
    }
}

fn problem_of(s: &Sync, now: i64) -> Option<String> {
    if is_refused(s) {
        return Some(REFUSED.into());
    }
    let problem = s.problem.as_deref()?;
    Some(match s.next_try {
        Some(at) => {
            let minutes = usize::try_from((at - now + 59) / 60).unwrap_or(0).max(1);
            let wait = count(minutes, "minute", "minutes");
            format!("{problem} Trying again in {wait}.")
        }
        None => problem.into(),
    })
}

fn unsynced_of(s: &Sync) -> Vec<String> {
    let mut lines = Vec::new();
    if !s.repeating.is_empty() {
        let titles: Vec<String> = s
            .repeating
            .iter()
            .map(|t| format!("\"{}\"", named(t.clone())))
            .collect();
        let n = count(titles.len(), "to-do repeats", "to-dos repeat");
        let titles = titles.join(", ");
        lines.push(format!("{n} in a way engram cannot follow: {titles}"));
    }
    for (n, why) in [
        (s.refused, "could not be written to the server"),
        (s.unreadable, "engram could not read"),
    ] {
        if n > 0 {
            lines.push(format!("{} {why}", count(n, "entry", "entries")));
        }
    }
    lines
}

/// How the page says it. `pending` while an answer is still to be carried out; a look under way
/// takes no button away, since an answer waits for its end.
fn standing(s: Sync, now: i64, paused: bool, pending: bool) -> Standing {
    let synced = s
        .last_ok
        .map(|t| format!("Synced {}", ago(now.saturating_sub(t))));
    let mut out = Standing {
        kind: "none",
        headline: String::new(),
        waiting: String::new(),
        groups: Vec::new(),
        problem: problem_of(&s, now),
        changed: false,
        held_back: s.held_back,
        ask: Ask::Nothing,
        unsynced: unsynced_of(&s),
        digest: s.digest,
        phase: s.phase,
        seen: None,
        mark: String::new(),
        once_more: false,
    };
    if paused {
        out.headline = match synced {
            Some(synced) => format!("Paused. {synced}"),
            None => "Paused.".into(),
        };
        out.problem = None;
        out.held_back = false;
        return out;
    }
    match s.phase {
        Phase::Running => {
            if synced.is_some() && out.problem.is_none() {
                out.kind = "success";
            }
            out.headline = synced.unwrap_or_else(|| "The first sync is under way.".into());
            let waiting = s.shown.map(|s| s.added_here).unwrap_or_default();
            if waiting.is_empty() {
                return out;
            }
            if pending {
                out.kind = "none";
                out.headline = WORKING.into();
                return out;
            }
            let n = count(waiting.len(), "repeating to-do", "repeating to-dos");
            let wait = if waiting.len() == 1 { "waits" } else { "wait" };
            out.waiting = format!("{n} {wait} for Start.");
            out.groups.push(Titles {
                text: format!("{n} for engram"),
                titles: waiting.into_iter().map(named).collect(),
                loss: false,
            });
            out.ask = Ask::Start;
            return out;
        }
        Phase::Stopped => {
            out.headline = synced.unwrap_or_default();
            return out;
        }
        Phase::Preview | Phase::Held | Phase::Review => {}
    }
    let Some(shown) = s.shown else {
        out.headline = match out.problem {
            Some(_) => "Nothing is written yet.".into(),
            None => "Reading both sides…".into(),
        };
        return out;
    };
    if pending {
        out.headline = WORKING.into();
        return out;
    }

    let groups = &mut out.groups;
    let mut group = |loss: bool, text: String, titles: Vec<String>| {
        if !titles.is_empty() {
            let titles = titles.into_iter().map(named).collect();
            groups.push(Titles { text, titles, loss });
        }
    };
    let entries = |titles: &[String]| match titles.len() {
        1 => "1 entry is".to_string(),
        n => format!("{n} entries are"),
    };
    let todos = count(shown.added_here.len(), "to-do", "to-dos");
    let reminders = count(shown.added_there.len(), "reminder", "reminders");
    let gone = !shown.removed_here.is_empty() || !shown.removed_there.is_empty();
    let only_unclear = !gone && !s.unclear.is_empty();
    let mut changes = String::new();
    if s.phase != Phase::Held {
        group(false, format!("{todos} for engram"), shown.added_here);
        group(
            false,
            format!("{reminders} for the server"),
            shown.added_there,
        );
        if !s.changed_here.is_empty() || !s.changed_there.is_empty() {
            let here = count(s.changed_here.len(), "reminder", "reminders");
            let there = count(s.changed_there.len(), "to-do", "to-dos");
            changes = format!(" {here} would change in engram, {there} on the server.");
            group(false, format!("{here} to change in engram"), s.changed_here);
            group(
                false,
                format!("{there} to change on the server"),
                s.changed_there,
            );
        }
    }
    // In Preview they go with Start, so it is said what that does.
    let (from_nextcloud, from_engram) = match s.phase {
        Phase::Preview => (
            "gone from the server and would be deleted in engram.",
            "gone from engram and would be deleted on the server.",
        ),
        _ => (
            "gone from the server. Nothing was deleted.",
            "gone from engram. Nothing was deleted.",
        ),
    };
    let text = format!("{} {from_nextcloud}", entries(&shown.removed_here));
    group(true, text, shown.removed_here);
    let text = format!("{} {from_engram}", entries(&shown.removed_there));
    group(true, text, shown.removed_there);
    let n = count(s.unclear.len(), "entry", "entries");
    group(true, format!("{n} could not be checked."), s.unclear);

    (out.headline, out.ask) = match s.phase {
        Phase::Review => (
            format!(
                "engram was restored from a backup. Check what differs, then start again.{changes}"
            ),
            match () {
                () if gone => Ask::DeleteOrKeep,
                // Start could end in Held, which asks this.
                () if only_unclear => Ask::Keep,
                () => Ask::Start,
            },
        ),
        Phase::Held if only_unclear => ("The sync waits for your answer.".into(), Ask::Keep),
        Phase::Held => ("The sync waits for your answer.".into(), Ask::DeleteOrKeep),
        _ => (
            format!(
                "Nothing is written yet. {todos} would be added to engram, {reminders} to the server.{changes}"
            ),
            Ask::Start,
        ),
    };
    out
}

/// The address as it is stored: without user info, which would be shown again, and in one
/// spelling, since the links belong to it.
fn address(raw: &str) -> std::result::Result<String, &'static str> {
    const UNREADABLE: &str = "Enter the server address, such as cloud.example.org.";
    let raw = raw.trim();
    let whole = match raw.contains("://") {
        true => raw.to_string(),
        false => format!("https://{raw}"),
    };
    let mut url = url::Url::parse(&whole).map_err(|_| UNREADABLE)?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(UNREADABLE);
    }
    let host = url.host().ok_or(UNREADABLE)?;
    if points_inward(&host) {
        return Err(
            "That address is engram's own machine. Enter the address the server has on the network.",
        );
    }
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    Ok(url.as_str().trim_end_matches('/').to_string())
}

fn is_plain(url: &str) -> bool {
    let scheme = url.trim_start().get(..5);
    scheme.is_some_and(|s| s.eq_ignore_ascii_case("http:"))
}

fn rows(lists: Vec<List>, ticked: &[String], target: &str) -> Lists {
    // Nothing chosen yet: one list is proposed, and it takes a press to take part.
    let first = lists
        .iter()
        .find(|l| l.writable && ticked.is_empty())
        .map(|l| l.href.clone());
    let is = |href: &str, chosen: bool| chosen || first.as_deref() == Some(href);
    Lists::Read(
        lists
            .into_iter()
            .map(|l| ListRow {
                ticked: is(&l.href, ticked.contains(&l.href)),
                target: is(&l.href, l.href == target),
                href: l.href,
                name: l.name,
                writable: l.writable,
            })
            .collect(),
    )
}

async fn stored(tenant: &Tenant) -> Result<Option<Account>> {
    let store = &tenant.core.store;
    store.control.nextcloud(&store.subject).await
}

async fn store(app: &AppState, tenant: &Tenant, account: &Account) -> Result<()> {
    let store = &tenant.core.store;
    store
        .control
        .set_nextcloud(&store.subject, Some(account))
        .await?;
    renewed(app, tenant).await
}

async fn renewed(app: &AppState, tenant: &Tenant) -> Result<()> {
    account_stored(&tenant.core).await?;
    app.tenants.wake_todo_sync();
    Ok(())
}

async fn ask_lists(account: &Account) -> std::result::Result<Vec<List>, TodoError> {
    Client::new(account)?.lists().await
}

impl Section {
    fn unconnected() -> Section {
        Section {
            form: Some(AccountForm::default()),
            ..Section::default()
        }
    }

    async fn of(tenant: &Tenant, account: &Account, lists: Option<Lists>) -> Result<Section> {
        let core = &tenant.core;
        let sync = state(core, account).await?;
        let lists = match lists {
            _ if account.paused => Lists::Withheld,
            Some(lists) => lists,
            None if is_refused(&sync) => Lists::Withheld,
            None => Lists::Unread,
        };
        let pending = core.todo_answer.load(Ordering::SeqCst);
        let standing = (!account.lists.is_empty())
            .then(|| standing(sync, core.clock.now(), account.paused, pending));
        let plain_http = is_plain(&account.url);
        Ok(Section {
            account: Some(Connected {
                server: match account.url.split_once("://") {
                    Some((_, rest)) if !plain_http => rest.to_string(),
                    _ => account.url.clone(),
                },
                user: account.user.clone(),
                plain_http,
                paused: account.paused,
                lists,
                standing,
            }),
            ..Section::default()
        })
    }

    fn standing(&mut self) -> Option<&mut Standing> {
        self.account.as_mut()?.standing.as_mut()
    }

    fn html(mut self) -> Result<String> {
        if let Some(s) = self.standing() {
            s.seal()?;
        }
        SectionTemplate { nc: self }
            .render()
            .map_err(|e| Error::Internal(e.to_string()))
    }

    fn page(self) -> Response {
        match self.html() {
            Ok(html) => Html(html).into_response(),
            Err(e) => UiError(e).into_response(),
        }
    }

    /// Swapped in place as well, with what is wrong in it.
    fn refused(mut self, why: impl Into<String>) -> Response {
        self.error = Some(why.into());
        (StatusCode::UNPROCESSABLE_ENTITY, self.page()).into_response()
    }
}

/// For the settings page, which must not wait for another server.
pub(crate) async fn section_html(tenant: &Tenant) -> Result<String> {
    section(tenant).await?.html()
}

async fn section(tenant: &Tenant) -> Result<Section> {
    match stored(tenant).await? {
        Some(account) => Section::of(tenant, &account, None).await,
        None => Ok(Section::unconnected()),
    }
}

#[derive(serde::Deserialize)]
struct Shown {
    /// The form in place of the account.
    #[serde(default)]
    change: bool,
    /// From that form, so the button that opened it takes the focus again.
    #[serde(default)]
    back: bool,
    /// `asked`, once an answer was given.
    seen: Option<String>,
    /// `Standing::mark` of what the page has.
    state: Option<String>,
}

/// The phase and the digest of what was answered. A Start can end in Held, which is another list
/// but not a changed one.
fn asked(phase: Phase, digest: &str) -> String {
    let digest: String = url::form_urlencoded::byte_serialize(digest.as_bytes()).collect();
    format!("{phase:?}.{digest}")
}

async fn show(_here: InBrowser, tenant: Tenant, Query(q): Query<Shown>) -> UiResult<Response> {
    if q.change
        && let Some(a) = stored(&tenant).await?
    {
        let form = AccountForm {
            url: a.url,
            user: a.user,
            stored: true,
        };
        return Ok(Section {
            form: Some(form),
            ..Section::default()
        }
        .page());
    }
    let mut nc = section(&tenant).await?;
    nc.back = q.back;
    if let Some(s) = nc.standing() {
        if let Some(seen) = q.seen {
            // Still asking, and about something else than was answered.
            let was = seen.split_once('.');
            s.changed = s.ask != Ask::Nothing
                && was.is_some_and(|(p, d)| p == format!("{:?}", s.phase) && d != s.digest);
            if s.changed || s.ask == Ask::Nothing {
                s.seen = Some(url::form_urlencoded::byte_serialize(seen.as_bytes()).collect());
            }
        }
        s.seal()?;
        // Swapping the same in would take the focus out of it and close what was opened.
        if q.state.as_deref() == Some(s.mark.as_str()) {
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
    }
    Ok(nc.page())
}

async fn show_lists(_here: InBrowser, tenant: Tenant) -> UiResult<Response> {
    let Some(account) = stored(&tenant).await? else {
        return Ok(().into_response());
    };
    let withheld = account.paused || is_refused(&state(&tenant.core, &account).await?);
    let lists = match withheld {
        true => Lists::Withheld,
        false => match ask_lists(&account).await {
            Ok(lists) => rows(lists, &account.lists, &account.target),
            Err(e) => Lists::Failed(e.to_string()),
        },
    };
    Ok(HtmlTemplate(ListsTemplate { lists }).into_response())
}

#[derive(serde::Deserialize)]
struct ConnectForm {
    #[serde(default)]
    url: String,
    #[serde(default)]
    user: String,
    #[serde(default)]
    password: String,
}

async fn connect(
    State(app): State<AppState>,
    _here: InBrowser,
    tenant: Tenant,
    Form(f): Form<ConnectForm>,
) -> UiResult<Response> {
    let before = stored(&tenant).await?;
    let user = f.user.trim();
    let again = |url: &str| Section {
        form: Some(AccountForm {
            url: url.to_string(),
            user: user.to_string(),
            stored: before.is_some(),
        }),
        ..Section::default()
    };
    let url = match address(&f.url) {
        Ok(url) => url,
        // Not given back: what cannot be read may hold a password.
        Err(why) => return Ok(again("").refused(why)),
    };
    if user.is_empty() {
        return Ok(again(&url).refused("Enter your user name."));
    }
    let same = before
        .as_ref()
        .filter(|a| a.url == url && a.user == user)
        .cloned();
    let typed = f.password.trim();
    let password = match (&same, typed) {
        // The stored one goes to the server and user it was entered for, and to no other.
        (Some(a), "") => a.password.clone(),
        (None, "") => {
            return Ok(again(&url).refused("Enter the app password for this server and user name."));
        }
        _ => typed.to_string(),
    };
    let account = Account {
        password,
        ..same.unwrap_or(Account {
            url: url.clone(),
            user: user.to_string(),
            password: String::new(),
            lists: Vec::new(),
            target: String::new(),
            paused: false,
        })
    };
    connect_to(&app, &tenant, account, again(&url)).await
}

/// Stores an account that answered. Its address has been checked. What was done to the stored one
/// in the meantime stays done.
async fn connect_to(
    app: &AppState,
    tenant: &Tenant,
    account: Account,
    again: Section,
) -> UiResult<Response> {
    let key = |a: &Option<Account>| a.as_ref().map(Account::key);
    let before = key(&stored(tenant).await?);
    let lists = match ask_lists(&account).await {
        Ok(lists) => lists,
        Err(e) => return Ok(again.refused(e.to_string())),
    };
    let now = stored(tenant).await?;
    if key(&now) != before {
        return Ok(section(tenant).await?.page());
    }
    let account = match now {
        Some(now) if now.key() == account.key() => Account {
            password: account.password,
            ..now
        },
        _ => account,
    };
    let lists = rows(lists, &account.lists, &account.target);
    store(app, tenant, &account).await?;
    Ok(Section::of(tenant, &account, Some(lists)).await?.page())
}

/// Not `Form`: a ticked box is a field of its own, and serde_urlencoded does not collect them.
async fn choose_lists(
    State(app): State<AppState>,
    _here: InBrowser,
    tenant: Tenant,
    RawForm(body): RawForm,
) -> UiResult<Response> {
    let Some(asked) = stored(&tenant).await?.filter(|a| !a.paused) else {
        return Ok(section(&tenant).await?.page());
    };
    let (mut ticked, mut target) = (Vec::new(), String::new());
    for (name, value) in url::form_urlencoded::parse(&body) {
        match name.as_ref() {
            "lists" => ticked.push(value.into_owned()),
            "target" => target = value.into_owned(),
            _ => {}
        }
    }
    let lists = match ask_lists(&asked).await {
        Ok(lists) => lists,
        Err(e) => {
            let failed = Lists::Failed(e.to_string());
            return Ok(Section::of(&tenant, &asked, Some(failed)).await?.page());
        }
    };
    ticked.retain(|t| lists.iter().any(|l| l.writable && l.href == *t));
    let wrong = if ticked.is_empty() {
        Some("Tick at least one list.")
    } else if !ticked.contains(&target) {
        Some("New reminders can only go to a ticked list.")
    } else {
        None
    };
    if let Some(why) = wrong {
        let rows = rows(lists, &ticked, &target);
        return Ok(Section::of(&tenant, &asked, Some(rows)).await?.refused(why));
    }
    // Nextcloud took its time: the account may be another one, or paused, by now.
    let Some(mut account) = stored(&tenant).await?.filter(|a| a.key() == asked.key()) else {
        return Ok(section(&tenant).await?.page());
    };
    account.lists = ticked;
    account.target = target;
    store(&app, &tenant, &account).await?;
    let rows = rows(lists, &account.lists, &account.target);
    Ok(Section::of(&tenant, &account, Some(rows)).await?.page())
}

#[derive(serde::Deserialize)]
struct AnswerForm {
    /// Blank for Start, which has a route of its own.
    #[serde(default)]
    answer: String,
    #[serde(default)]
    digest: String,
}

async fn start(
    app: State<AppState>,
    here: InBrowser,
    tenant: Tenant,
    Form(f): Form<AnswerForm>,
) -> UiResult<Response> {
    answered(app, here, tenant, Answer::Start, f.digest).await
}

async fn delete_or_keep(
    app: State<AppState>,
    here: InBrowser,
    tenant: Tenant,
    Form(f): Form<AnswerForm>,
) -> UiResult<Response> {
    let word = match f.answer.as_str() {
        "delete" => Answer::DeleteThem,
        "keep" => Answer::KeepAndRestore,
        _ => return Err(Error::Validation("answer: delete or keep".into()).into()),
    };
    answered(app, here, tenant, word, f.digest).await
}

/// Carried out behind the page's back, which hears of it over `/ui/live`: a first sync can take
/// minutes. Not counted as a background write, since shutdown need not wait for a pass.
async fn answered(
    State(app): State<AppState>,
    _here: InBrowser,
    tenant: Tenant,
    word: Answer,
    seen: String,
) -> UiResult<Response> {
    let Some(account) = stored(&tenant).await? else {
        return Ok(Section::unconnected().page());
    };
    let mut nc = Section::of(&tenant, &account, None).await?;
    let Some(s) = nc.standing().filter(|s| s.ask != Ask::Nothing) else {
        return Ok(nc.page());
    };
    s.seen = Some(asked(s.phase, &seen));
    if s.digest != seen {
        s.changed = true;
        return Ok(nc.page());
    }
    s.kind = "none";
    s.headline = WORKING.into();
    s.waiting.clear();
    s.ask = Ask::Nothing;
    s.groups.clear();
    s.problem = None;
    s.once_more = true;
    let Some(pending) = Pending::claim(&tenant.core) else {
        return Ok(nc.page());
    };
    let core = tenant.core.clone();
    tokio::spawn(async move {
        let public_url = app.config.server.public_url.as_deref();
        if let Err(e) = answer(&core, &account, public_url, word, &seen).await {
            tracing::warn!(error = %e, "an answer to the to-do sync was not carried out");
        }
        drop(pending);
        // Also where it changed nothing: the page waits to hear.
        core.live.send(crate::web::live::LiveEvent::Todos);
    });
    Ok(nc.page())
}

async fn set_paused(app: &AppState, tenant: &Tenant, paused: bool) -> UiResult<Response> {
    if let Some(mut account) = stored(tenant).await? {
        account.paused = paused;
        store(app, tenant, &account).await?;
    }
    Ok(section(tenant).await?.page())
}

async fn pause(
    State(app): State<AppState>,
    _here: InBrowser,
    tenant: Tenant,
) -> UiResult<Response> {
    set_paused(&app, &tenant, true).await
}

async fn resume(
    State(app): State<AppState>,
    _here: InBrowser,
    tenant: Tenant,
) -> UiResult<Response> {
    set_paused(&app, &tenant, false).await
}

async fn test(State(app): State<AppState>, _here: InBrowser, tenant: Tenant) -> UiResult<Response> {
    let Some(account) = stored(&tenant).await? else {
        return Ok(Section::unconnected().page());
    };
    let lists = match ask_lists(&account).await {
        Ok(lists) => lists,
        Err(e) => {
            let mut nc = Section::of(&tenant, &account, Some(Lists::Withheld)).await?;
            nc.error = Some(e.to_string());
            return Ok(nc.page());
        }
    };
    // It works, so what waits for a pause or another password goes on now.
    if state(&tenant.core, &account).await?.problem.is_some() {
        renewed(&app, &tenant).await?;
    }
    let said = count(lists.len(), "to-do list", "to-do lists");
    let rows = rows(lists, &account.lists, &account.target);
    let mut nc = Section::of(&tenant, &account, Some(rows)).await?;
    nc.said = Some(format!("The server answered: {said}."));
    Ok(nc.page())
}

async fn remove(_here: InBrowser, tenant: Tenant) -> UiResult<Response> {
    let Some(account) = stored(&tenant).await? else {
        return Ok(Section::unconnected().page());
    };
    let store = &tenant.core.store;
    store.control.set_nextcloud(&store.subject, None).await?;
    let html = Section::unconnected().html()?;
    let server = account.url.split_once("://").map_or("", |(_, rest)| rest);
    let undo = crate::web::notice::undo(
        &format!("Removed '{server}'"),
        "/ui/settings/nextcloud/undo-remove",
    );
    Ok(Html(format!("{html}{undo}")).into_response())
}

async fn undo_remove(
    State(app): State<AppState>,
    _here: InBrowser,
    tenant: Tenant,
) -> UiResult<Response> {
    let store = &tenant.core.store;
    let back = store.control.undo_nextcloud_removal(&store.subject).await?;
    if back {
        renewed(&app, &tenant).await?;
    }
    let mut nc = section(&tenant).await?;
    if !back && nc.account.is_none() {
        nc.error = Some("It is too late to undo that. Connect again.".into());
    }
    nc.oob = true;
    Ok(nc.page())
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/ui/settings/nextcloud", get(show).post(connect))
        .route(
            "/ui/settings/nextcloud/lists",
            get(show_lists).post(choose_lists),
        )
        .route("/ui/settings/nextcloud/start", post(start))
        .route("/ui/settings/nextcloud/answer", post(delete_or_keep))
        .route("/ui/settings/nextcloud/pause", post(pause))
        .route("/ui/settings/nextcloud/resume", post(resume))
        .route("/ui/settings/nextcloud/test", post(test))
        .route("/ui/settings/nextcloud/remove", post(remove))
        .route("/ui/settings/nextcloud/undo-remove", post(undo_remove))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::test_support::test_core;
    use crate::todo_sync::fake::{FakeCalDav, PASSWORD, USER};
    use crate::todo_sync::run::{Shown as Found, once};
    use crate::web::test_support::{body_of, form, get_body, session_cookie, state_over};
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    const URI: &str = "/ui/settings/nextcloud";

    struct World {
        state: AppState,
        app: Router,
        cookie: String,
        core: Core,
        nc: FakeCalDav,
    }

    /// Nobody connected, and a Nextcloud with the lists Tasks and Shopping.
    async fn world() -> World {
        let core = test_core().await;
        let state = state_over(core.clone(), crate::config::AuthMode::Local).await;
        let subject = core.store.subject.clone();
        let cookie = session_cookie(&core.store.control, &state.auth.deployment, &subject).await;
        let nc = FakeCalDav::start().await;
        nc.add_list("tasks", "Tasks");
        nc.add_list("shopping", "Shopping");
        World {
            app: crate::web::router(state.clone()),
            state,
            cookie,
            core,
            nc,
        }
    }

    fn put(nc: &FakeCalDav, uid: &str, title: &str, more: &str) {
        nc.put(
            "tasks",
            uid,
            &format!(
                "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:{uid}\r\nSUMMARY:{title}\r\n\
                 DUE:20260901T070000Z\r\n{more}END:VTODO\r\nEND:VCALENDAR\r\n"
            ),
        );
    }

    fn encoded(pairs: &[(&str, &str)]) -> String {
        url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(pairs)
            .finish()
    }

    impl World {
        async fn post(&self, path: &str, pairs: &[(&str, &str)]) -> (StatusCode, String) {
            let req = form(&format!("{URI}{path}"), &self.cookie, &encoded(pairs));
            let res = self.app.clone().oneshot(req).await.unwrap();
            (res.status(), body_of(res).await)
        }

        async fn get(&self, path: &str) -> String {
            get_body(&self.app, &self.cookie, &format!("{URI}{path}")).await
        }

        async fn stored(&self) -> Option<Account> {
            let store = &self.core.store;
            store.control.nextcloud(&store.subject).await.unwrap()
        }

        async fn tenant(&self) -> Tenant {
            self.state
                .tenants
                .get(&self.core.store.subject)
                .await
                .unwrap()
        }

        /// Past the check of the address: the scripted server is on loopback.
        async fn connect(&self) -> String {
            let res = connect_to(
                &self.state,
                &self.tenant().await,
                self.nc.account(),
                Section::unconnected(),
            )
            .await
            .unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            body_of(res).await
        }

        async fn choose(&self, lists: &[&str], target: &str) -> (StatusCode, String) {
            let hrefs: Vec<String> = lists.iter().map(|l| self.nc.list_href(l)).collect();
            let target = self.nc.list_href(target);
            let mut pairs: Vec<_> = hrefs.iter().map(|h| ("lists", h.as_str())).collect();
            pairs.push(("target", &target));
            self.post("/lists", &pairs).await
        }

        /// The look the ticker would take.
        async fn look(&self) {
            once(&self.core, &self.stored().await.unwrap(), None)
                .await
                .unwrap();
        }

        async fn sync(&self) -> Sync {
            state(&self.core, &self.stored().await.unwrap())
                .await
                .unwrap()
        }

        async fn until(&self, phase: Phase) {
            let there = async {
                while self.sync().await.phase != phase {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            };
            let limit = std::time::Duration::from_secs(20);
            tokio::time::timeout(limit, there).await.unwrap();
        }
    }

    #[tokio::test]
    async fn without_an_account_only_the_form_shows() {
        let w = world().await;
        let page = get_body(&w.app, &w.cookie, "/ui/settings").await;
        for here in [
            "CalDAV reminders",
            "Server address",
            "User name",
            "Password or app password",
            "Connect",
        ] {
            assert!(page.contains(here), "{here}: {page}");
        }
        for not in [
            "nc-state",
            "Lists",
            "read only",
            "New reminders go to",
            "Pause",
        ] {
            assert!(!page.contains(not), "{not}: {page}");
        }
        assert_eq!(w.nc.requests(), 0);
    }

    #[tokio::test]
    async fn connecting_lists_the_lists_and_writes_nothing() {
        let w = world().await;
        w.nc.add_list("team", "Team");
        w.nc.read_only("team");
        put(&w.nc, "u1", "Buy ink", "");
        let html = w.connect().await;
        for here in ["Tasks", "Shopping", "Team", "read only"] {
            assert!(html.contains(here), "{here}: {html}");
        }
        assert!(html.contains("Their text becomes notes and reaches the models engram uses."));
        assert!(html.contains("can be revoked alone"), "{html}");
        assert_eq!(html.matches("disabled").count(), 1, "{html}");
        let a = w.stored().await.unwrap();
        assert!(
            a.lists.is_empty() && a.target.is_empty(),
            "nothing is ticked unasked"
        );
        assert!(
            !html.contains("Start"),
            "nor is there anything to start: {html}"
        );

        let (status, html) = w.choose(&["tasks"], "tasks").await;
        assert_eq!(status, StatusCode::OK, "{html}");
        assert!(html.contains("Reading both sides"), "{html}");
        w.look().await;
        let html = w.get("").await;
        assert!(html.contains("Nothing is written yet. 1 to-do would be added to engram, 0 reminders to the server."), "{html}");
        assert!(
            html.contains("Buy ink") && html.contains(">Start<"),
            "{html}"
        );
        assert_eq!((w.nc.count("PUT"), w.nc.count("DELETE")), (0, 0));
        assert!(
            w.core
                .store
                .calendar_rows(i64::MAX)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn a_list_that_cannot_be_written_is_not_taken_and_the_target_must_be_ticked() {
        let w = world().await;
        w.nc.add_list("team", "Team");
        w.nc.read_only("team");
        w.connect().await;
        for (lists, target, why) in [
            (vec!["team"], "team", "Tick at least one list."),
            (vec![], "tasks", "Tick at least one list."),
            (vec!["tasks"], "shopping", "only go to a ticked list"),
        ] {
            let (status, html) = w.choose(&lists, target).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            assert!(html.contains(why), "{html}");
            assert!(w.stored().await.unwrap().lists.is_empty());
        }
        w.choose(&["tasks", "shopping", "team"], "shopping").await;
        let a = w.stored().await.unwrap();
        assert_eq!(
            a.lists,
            [w.nc.list_href("tasks"), w.nc.list_href("shopping")]
        );
        assert_eq!(a.target, w.nc.list_href("shopping"));
    }

    #[tokio::test]
    async fn the_password_is_never_rendered() {
        let w = world().await;
        let account = "anna@example.org";
        let mut seen = vec![("connect", w.connect().await, "Save lists")];
        let html = w.choose(&["tasks"], "tasks").await.1;
        seen.push(("lists", html, "Reading both sides"));
        w.look().await;
        for (path, part) in [
            ("", ">Start<"),
            ("?change=true", "nc-password"),
            ("/lists", "nc-target"),
        ] {
            seen.push((path, w.get(path).await, part));
        }
        let digest = w.sync().await.digest;
        for (path, part) in [
            ("/test", "The server answered"),
            ("/start", "Working on it"),
            ("/pause", "Paused."),
            ("/resume", ">Pause<"),
            ("/remove", "undo-remove"),
            ("/undo-remove", account),
        ] {
            if path == "/start" {
                w.look().await;
            }
            seen.push((path, w.post(path, &[("digest", &digest)]).await.1, part));
        }
        let typed = [
            ("url", "http://192.0.2.1:bad"),
            ("user", USER),
            ("password", PASSWORD),
        ];
        seen.push((
            "bad address",
            w.post("", &typed).await.1,
            "Enter the server address",
        ));
        let in_url = format!("https://anna:{PASSWORD}@cloud.example.org/?t={PASSWORD}");
        let html = w.post("", &[("url", &in_url), ("user", USER)]).await.1;
        assert!(html.contains("https://cloud.example.org"), "{html}");
        seen.push(("in the address", html, "Enter the app password"));
        let page = get_body(&w.app, &w.cookie, "/ui/settings").await;
        seen.push(("the page", page, account));
        for (what, html, part) in seen {
            assert!(html.contains(part), "{what} lacks {part}: {html}");
            assert!(!html.contains(PASSWORD), "{what}: {html}");
        }
        assert_eq!(w.stored().await.unwrap().password, PASSWORD);
    }

    #[tokio::test]
    async fn a_blank_password_is_not_sent_to_a_new_server() {
        let w = world().await;
        let mut a = w.nc.account();
        a.url = "http://192.0.2.1".into();
        let store = &w.core.store;
        store
            .control
            .set_nextcloud(&store.subject, Some(&a))
            .await
            .unwrap();
        for (url, user) in [
            ("http://192.0.2.2", USER),
            ("https://192.0.2.1", USER),
            ("http://192.0.2.1:8080", USER),
            ("http://192.0.2.1", "somebody"),
        ] {
            let (status, html) = w.post("", &[("url", url), ("user", user)]).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            assert!(
                html.contains("Enter the app password for this server"),
                "{html}"
            );
        }
        assert_eq!(w.stored().await.unwrap(), a);
    }

    #[tokio::test]
    async fn a_changed_password_keeps_the_lists() {
        let w = world().await;
        w.connect().await;
        w.choose(&["tasks"], "tasks").await;
        let before = w.stored().await.unwrap();
        let mut wrong = before.clone();
        wrong.password = "wrong".into();
        let tenant = w.tenant().await;
        let again = Section::unconnected();
        let res = connect_to(&w.state, &tenant, wrong, again).await.unwrap();
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(
            body_of(res)
                .await
                .contains("refused the user name or password")
        );
        assert_eq!(
            w.stored().await.unwrap(),
            before,
            "one that is refused is not stored"
        );
        w.connect().await;
        w.choose(&["tasks"], "tasks").await;
        assert_eq!(w.stored().await.unwrap(), before);
    }

    #[tokio::test]
    async fn a_loopback_address_is_refused() {
        let w = world().await;
        for url in [
            w.nc.url(),
            "http://localhost/",
            "https://[::1]/",
            "http://169.254.169.254/",
            "http://0.0.0.0",
            "ftp://cloud.example.org",
            "localhost:8080",
            "",
        ] {
            let typed = [("url", url), ("user", USER), ("password", PASSWORD)];
            let (status, html) = w.post("", &typed).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{url}");
            assert!(html.contains("role=\"alert\""), "{html}");
            assert!(w.stored().await.is_none(), "{url}");
        }
        assert_eq!(w.nc.requests(), 0);
    }

    #[test]
    fn an_address_is_stored_in_one_spelling_and_without_a_password() {
        for raw in [
            "https://cloud.example.org",
            "cloud.example.org/",
            " https://Cloud.Example.org/ ",
            "https://anna:secret@cloud.example.org/?a=b#c",
        ] {
            assert_eq!(address(raw).unwrap(), "https://cloud.example.org");
        }
        assert_eq!(
            address("http://10.0.0.9:81/nc/").unwrap(),
            "http://10.0.0.9:81/nc"
        );
    }

    #[tokio::test]
    async fn an_unencrypted_address_is_said_to_be_one() {
        let w = world().await;
        let hint = "With http:// the password travels unencrypted.";
        let warning = "so the password travels unencrypted";
        assert!(w.get("").await.contains(hint), "before anything is sent");
        assert!(w.connect().await.contains(warning));
        assert!(w.get("?change=true").await.contains(hint));
    }

    #[tokio::test]
    async fn titles_are_escaped() {
        let w = world().await;
        w.nc.add_list("odd", "<b>odd</b>");
        put(&w.nc, "u1", "<script>alert(1)</script>", "");
        put(&w.nc, "u2", "<img src=x>", "RRULE:FREQ=HOURLY\r\n");
        let mut html = w.connect().await;
        w.choose(&["tasks"], "tasks").await;
        w.look().await;
        html += &w.get("").await;
        assert!(html.contains("&#60;script&#62;alert(1)"), "{html}");
        assert!(html.contains("&#60;img src=x&#62;"), "{html}");
        assert!(html.contains("&#60;b&#62;odd"), "{html}");
        for raw in ["<script", "<img", "<b>"] {
            assert!(!html.contains(raw), "{raw}: {html}");
        }
    }

    fn sync_in(phase: Phase) -> Sync {
        Sync {
            phase,
            last_ok: None,
            next_try: None,
            problem: None,
            shown: None,
            repeating: Vec::new(),
            refused: 0,
            unreadable: 0,
            digest: "d1".into(),
            held_back: false,
            unclear: Vec::new(),
            changed_here: Vec::new(),
            changed_there: Vec::new(),
        }
    }

    /// As the page says it, on one line.
    fn said(s: Sync, paused: bool, busy: bool) -> String {
        let nc = Section {
            account: Some(Connected {
                server: "cloud.example.org".into(),
                user: "anna".into(),
                plain_http: false,
                paused,
                lists: Lists::Withheld,
                standing: Some(standing(s, 10_000, paused, busy)),
            }),
            ..Section::default()
        };
        crate::web::test_support::flat(&nc.html().unwrap())
    }

    fn titles(n: usize, name: &str) -> Vec<String> {
        (1..=n).map(|i| format!("{name} {i}")).collect()
    }

    #[test]
    fn each_state_says_its_text() {
        let has = |html: &str, all: &[&str], none: &[&str]| {
            for t in all {
                assert!(html.contains(t), "missing {t}: {html}");
            }
            for t in none {
                assert!(!html.contains(t), "has {t}: {html}");
            }
        };
        let (start, delete, keep) = (">Start<", ">Delete them<", ">Keep and restore<");
        let mut added = Found::default();
        added.added_here = titles(3, "Errand");
        added.added_there = titles(1, "Call");
        let mut gone = Found::default();
        gone.removed_here = titles(7, "Bill");
        gone.removed_there = titles(1, "Visit");

        let preview =
            "Nothing is written yet. 3 to-dos would be added to engram, 1 reminder to the server.";
        let mut s = sync_in(Phase::Preview);
        s.shown = Some(added.clone());
        has(
            &said(s, false, false),
            &[
                preview,
                "Errand 3",
                "Call 1",
                start,
                r#"name="digest" value="d1""#,
            ],
            &[delete, keep, "changed"],
        );
        has(
            &said(sync_in(Phase::Preview), false, false),
            &["Reading both sides"],
            &[start],
        );
        let mut s = sync_in(Phase::Preview);
        s.shown = Some(gone.clone());
        has(
            &said(s, false, false),
            &[
                "7 entries are gone from the server and would be deleted in engram.",
                start,
            ],
            &["Nothing was deleted"],
        );
        let mut s = sync_in(Phase::Preview);
        s.shown = Some(added.clone());
        has(
            &said(s, false, true),
            &["Working on it"],
            &[start, "Errand"],
        );

        let mut s = sync_in(Phase::Running);
        s.last_ok = Some(10_000 - 125);
        has(
            &said(s, false, false),
            &["Synced 2 minutes ago", ">Pause<"],
            &[start, "Trying"],
        );
        let mut s = sync_in(Phase::Running);
        s.last_ok = Some(10_000 - 7_200);
        s.problem = Some(TodoError::Unreachable.to_string());
        s.next_try = Some(10_000 + 230);
        has(
            &said(s, false, false),
            &[
                "Synced 2 hours ago",
                "The server could not be reached. Trying again in 4 minutes.",
            ],
            &["circle-check"],
        );

        let mut s = sync_in(Phase::Held);
        s.shown = Some(gone.clone());
        has(
            &said(s, false, false),
            &[
                "7 entries are gone from the server. Nothing was deleted.",
                "1 entry is gone from engram. Nothing was deleted.",
                "Bill 7",
                "Visit 1",
                delete,
                keep,
            ],
            &[start],
        );

        let restored = "engram was restored from a backup. Check what differs, then start again.";
        let mut s = sync_in(Phase::Review);
        s.shown = Some(added);
        has(
            &said(s, false, false),
            &[restored, "Errand 1", start],
            &[delete, keep],
        );
        let mut s = sync_in(Phase::Review);
        s.shown = Some(gone);
        has(
            &said(s, false, false),
            &[restored, "Bill 1", delete, keep],
            &[start],
        );

        let mut s = sync_in(Phase::Stopped);
        s.problem = Some(TodoError::Auth.to_string());
        let html = said(s, false, false);
        has(&html, &[REFUSED], &[start]);
        assert_eq!(html.matches("refused the user name").count(), 1, "{html}");

        let mut s = sync_in(Phase::Running);
        s.last_ok = Some(10_000);
        s.repeating = vec!["Pay rent".into(), " ".into()];
        s.refused = 1;
        s.unreadable = 2;
        s.held_back = true;
        has(
            &said(s, false, false),
            &[
                "2 to-dos repeat in a way engram cannot follow: &#34;Pay rent&#34;, &#34;(no title)&#34;",
                "1 entry could not be written to the server",
                "2 entries engram could not read",
                "A list could not be searched; deletions made there wait.",
            ],
            &[],
        );
        has(
            &said(sync_in(Phase::Running), true, false),
            &["Paused.", ">Resume<"],
            &[">Pause<"],
        );

        let waiting = |n| {
            let mut s = sync_in(Phase::Running);
            s.last_ok = Some(10_000 - 125);
            let mut found = Found::default();
            found.added_here = titles(n, "Bins");
            s.shown = Some(found);
            s
        };
        has(
            &said(waiting(2), false, false),
            &[
                "Synced 2 minutes ago",
                "<p>2 repeating to-dos wait for Start.</p>",
                "2 repeating to-dos for engram",
                "Bins 2",
                start,
                r#"name="digest" value="d1""#,
                "circle-check",
            ],
            &[delete, keep, "Nothing is written", "Not synced"],
        );
        let html = said(waiting(1), false, false);
        has(&html, &["1 repeating to-do waits for Start."], &[]);
        let html = said(waiting(2), false, true);
        has(&html, &["Working on it"], &[start, "Bins", "circle-check"]);
        let html = said(waiting(2), true, false);
        has(&html, &["Paused."], &[start, "Bins"]);
    }

    #[test]
    fn entries_that_could_not_be_checked_are_named_and_offer_no_deletion() {
        let mut s = sync_in(Phase::Held);
        s.shown = Some(Found::default());
        s.unclear = titles(2, "Parcel");
        let html = said(s, false, false);
        assert!(html.contains("2 entries could not be checked."), "{html}");
        assert!(html.contains("Parcel 2"), "{html}");
        assert!(html.contains(">Keep and restore<"), "{html}");
        assert!(!html.contains(">Delete them<"), "{html}");

        let mut gone = Found::default();
        gone.removed_here = titles(1, "Bill");
        let mut s = sync_in(Phase::Held);
        s.shown = Some(gone);
        s.unclear = titles(1, "Parcel");
        let html = said(s, false, false);
        assert!(html.contains("1 entry could not be checked."), "{html}");
        assert!(html.contains(">Delete them<"), "{html}");

        for (phase, button) in [
            (Phase::Preview, ">Start<"),
            (Phase::Review, ">Keep and restore<"),
        ] {
            let mut s = sync_in(phase);
            s.shown = Some(Found::default());
            s.unclear = titles(2, "Parcel");
            let html = said(s, false, false);
            assert!(html.contains("2 entries could not be checked."), "{html}");
            assert!(html.contains("Parcel 2"), "{html}");
            for b in [">Start<", ">Keep and restore<", ">Delete them<"] {
                assert_eq!(html.contains(b), b == button, "{b}: {html}");
            }
        }
    }

    #[test]
    fn changes_are_named_before_start_and_left_out_when_there_are_none() {
        for phase in [Phase::Preview, Phase::Review] {
            let mut s = sync_in(phase);
            s.shown = Some(Found::default());
            assert!(!said(s, false, false).contains("change in"));
            let mut s = sync_in(phase);
            s.shown = Some(Found::default());
            s.changed_here = titles(2, "Errand");
            s.changed_there = titles(1, "Call");
            let html = said(s, false, false);
            let text = "2 reminders would change in engram, 1 to-do on the server.";
            assert!(html.contains(text), "{html}");
            assert!(
                html.contains("Errand 2") && html.contains("Call 1"),
                "{html}"
            );
            assert!(html.contains(">Start<"), "{html}");
        }
    }

    #[test]
    fn many_titles_are_folded_away() {
        for (n, open) in [(OPEN_TITLES, true), (OPEN_TITLES + 1, false)] {
            let mut found = Found::default();
            found.added_here = titles(n, "Errand");
            let mut s = sync_in(Phase::Preview);
            s.shown = Some(found);
            assert_eq!(said(s, false, false).contains("<details open>"), open);
        }
    }

    #[tokio::test]
    async fn start_syncs_behind_the_page_which_hears_of_it() {
        let w = world().await;
        put(&w.nc, "u1", "Buy ink", "");
        w.connect().await;
        w.choose(&["tasks"], "tasks").await;
        let mut live = w.core.live.subscribe();
        w.look().await;
        assert_eq!(
            live.recv().await.unwrap(),
            crate::web::live::LiveEvent::Todos
        );
        let digest = w.sync().await.digest;
        let (_, html) = w.post("/start", &[("digest", &digest)]).await;
        assert!(html.contains("Working on it"), "{html}");
        assert!(!html.contains(">Start<"), "{html}");
        assert!(html.contains("sse:todos"), "{html}");
        w.until(Phase::Running).await;
        while w.sync().await.last_ok.is_none() {
            live.recv().await.unwrap();
        }
        let html = w.get(&format!("?seen=Preview.{digest}")).await;
        assert!(html.contains("Synced less than a minute ago"), "{html}");
        assert!(!html.contains("The list has changed"), "{html}");
        assert_eq!(w.core.store.calendar_rows(i64::MAX).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_answer_given_during_a_look_is_carried_out_after_it_and_once() {
        let w = world().await;
        put(&w.nc, "u1", "Buy ink", "");
        w.connect().await;
        w.choose(&["tasks"], "tasks").await;
        w.look().await;
        let digest = w.sync().await.digest;
        let look = w.core.todo_lock.lock().await;
        assert!(
            w.get("").await.contains(">Start<"),
            "a look takes no button away"
        );
        let mut live = w.core.live.subscribe();
        for _ in 0..2 {
            let (_, html) = w.post("/start", &[("digest", &digest)]).await;
            assert!(html.contains("Working on it"), "{html}");
        }
        let html = w.get("").await;
        assert!(
            html.contains("Working on it"),
            "it is still to come: {html}"
        );
        assert!(!html.contains(">Start<"), "{html}");
        assert_eq!(w.sync().await.phase, Phase::Preview);
        drop(look);
        w.until(Phase::Running).await;
        while w.sync().await.last_ok.is_none() {
            live.recv().await.unwrap();
        }
        assert_eq!(w.core.store.calendar_rows(i64::MAX).await.unwrap().len(), 1);
    }

    impl World {
        /// Running, with eight reminders that came from Nextcloud.
        async fn running(&self) {
            for i in 0..8 {
                put(&self.nc, &format!("u{i}"), &format!("Errand {i}"), "");
            }
            self.connect().await;
            self.choose(&["tasks"], "tasks").await;
            self.look().await;
            self.press("/start", &[]).await;
            self.settled().await;
            assert_eq!(self.sync().await.phase, Phase::Running);
            assert_eq!(self.open().await, 8);
        }

        /// Presses a button of the list that is stored now.
        async fn press(&self, path: &str, more: &[(&str, &str)]) -> String {
            let digest = self.sync().await.digest;
            assert!(!digest.is_empty());
            let mut pairs = vec![("digest", digest.as_str())];
            pairs.extend(more);
            let html = self.post(path, &pairs).await.1;
            assert!(html.contains("Working on it"), "{html}");
            html
        }

        /// Until the answer is through, whatever came of it.
        async fn settled(&self) {
            let over = async {
                while self.core.todo_answer.load(Ordering::SeqCst) {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            };
            let limit = std::time::Duration::from_secs(20);
            tokio::time::timeout(limit, over).await.unwrap();
        }

        async fn open(&self) -> usize {
            let rows = self.core.store.calendar_rows(i64::MAX).await.unwrap();
            rows.len()
        }

        /// As after the update: a repeating to-do waits for Start.
        async fn repeating_wait(&self, uid: &str, title: &str) {
            let mut run = self.core.store.todo_run().await.unwrap();
            run.series_ok = false;
            self.core.store.save_todo_run(&run).await.unwrap();
            put(&self.nc, uid, title, "RRULE:FREQ=WEEKLY\r\n");
            self.look().await;
            assert!(self.sync().await.shown.is_some());
        }

        async fn held(&self) {
            for i in 0..7 {
                self.nc.delete("tasks", &format!("u{i}"));
            }
            self.look().await;
            assert_eq!(self.sync().await.phase, Phase::Held);
        }
    }

    fn reread_uri(html: &str) -> String {
        let at = html.split(r#"id="nc-state""#).nth(1).expect("the state");
        let uri = at.split("hx-get=\"").nth(1).unwrap();
        let uri = uri.split('"').next().unwrap();
        uri.replace("&#38;", "&")
            .strip_prefix(URI)
            .unwrap()
            .to_string()
    }

    #[tokio::test]
    async fn pausing_or_removing_takes_back_a_deletion_that_waits_for_a_look() {
        for then in ["/pause", "/remove"] {
            let w = world().await;
            w.running().await;
            w.held().await;
            let look = w.core.todo_lock.lock().await;
            w.press("/answer", &[("answer", "delete")]).await;
            w.post(then, &[]).await;
            drop(look);
            w.settled().await;
            assert_eq!(w.open().await, 8, "{then}");
            assert_eq!(w.nc.count("DELETE"), 0, "{then}");
        }
    }

    #[tokio::test]
    async fn delete_them_deletes_what_was_shown() {
        let w = world().await;
        w.running().await;
        w.held().await;
        w.press("/answer", &[("answer", "delete")]).await;
        w.settled().await;
        assert_eq!(w.open().await, 1);
        assert_eq!(w.sync().await.phase, Phase::Running);
    }

    #[tokio::test]
    async fn a_digest_from_an_older_page_writes_nothing_and_shows_the_new_list() {
        let w = world().await;
        put(&w.nc, "u1", "Buy ink", "");
        w.connect().await;
        w.choose(&["tasks"], "tasks").await;
        w.look().await;
        let old = w.sync().await.digest;
        put(&w.nc, "u2", "Buy paper", "");
        w.look().await;
        let changed = "The list has changed. Please look again.";
        for digest in [old.as_str(), ""] {
            let (_, html) = w.post("/start", &[("digest", digest)]).await;
            assert!(
                html.contains(changed) && html.contains("Buy paper"),
                "{html}"
            );
        }
        // One that only the answer itself finds out.
        put(&w.nc, "u3", "Buy glue", "");
        let html = w.press("/start", &[]).await;
        w.settled().await;
        let html = w.get(&reread_uri(&html)).await;
        assert!(
            html.contains(changed) && html.contains("Buy glue"),
            "{html}"
        );
        assert_eq!(w.sync().await.phase, Phase::Preview);
        assert_eq!((w.open().await, w.nc.count("PUT")), (0, 0));
    }

    #[tokio::test]
    async fn a_start_that_ends_in_a_hold_does_not_say_the_list_has_changed() {
        let w = world().await;
        w.running().await;
        let mut run = w.core.store.todo_run().await.unwrap();
        run.phase = "preview".into();
        run.shown = None;
        w.core.store.save_todo_run(&run).await.unwrap();
        for i in 0..7 {
            w.nc.delete("tasks", &format!("u{i}"));
        }
        w.look().await;
        let html = w.press("/start", &[]).await;
        w.settled().await;
        assert_eq!(w.sync().await.phase, Phase::Held);
        let html = w.get(&reread_uri(&html)).await;
        assert!(
            html.contains("7 entries are gone from the server."),
            "{html}"
        );
        assert!(!html.contains("The list has changed"), "{html}");
    }

    #[tokio::test]
    async fn a_review_names_what_was_ticked_in_nextcloud_since_the_backup() {
        let w = world().await;
        w.running().await;
        let mut run = w.core.store.todo_run().await.unwrap();
        run.phase = "review".into();
        w.core.store.save_todo_run(&run).await.unwrap();
        put(&w.nc, "u3", "Errand 3", "STATUS:COMPLETED\r\n");
        w.look().await;
        let html = w.get("").await;
        assert!(
            html.contains("engram was restored from a backup."),
            "{html}"
        );
        let text = "1 reminder would change in engram, 0 to-dos on the server.";
        assert!(html.contains(text), "{html}");
        assert!(
            html.contains(r#"<li class="break-long">Errand 3</li>"#),
            "{html}"
        );
        assert!(html.contains(">Start<"), "{html}");
        assert_eq!(w.open().await, 8);
    }

    #[tokio::test]
    async fn the_focus_has_a_place_after_each_button_that_goes_away() {
        let w = world().await;
        put(&w.nc, "u1", "Buy ink", "");
        w.connect().await;
        w.choose(&["tasks"], "tasks").await;
        w.look().await;
        assert!(
            !w.get("").await.contains("autofocus"),
            "nothing is taken unasked"
        );
        let focused = |html: &str| {
            let tag = html.split('<').find(|t| t.contains(" autofocus"));
            let id = tag
                .expect("one that takes it")
                .split("id=\"")
                .nth(1)
                .unwrap();
            id.split('"').next().unwrap().to_string()
        };
        let form = w.get("?change=true").await;
        assert_eq!(focused(&form), "nc-url");
        assert!(form.contains(&format!("{URI}?back=true")), "{form}");
        assert_eq!(focused(&w.get("?back=true").await), "nc-change");
        assert_eq!(focused(&w.press("/start", &[]).await), "nc-state");
    }

    #[tokio::test]
    async fn start_brings_in_the_repeating_todos_that_waited() {
        let w = world().await;
        w.running().await;
        w.repeating_wait("r1", "Take out the bins").await;
        let before = w.sync().await.digest;
        let html = w.get("").await;
        assert!(html.contains("1 repeating to-do for engram"), "{html}");
        assert!(html.contains("Take out the bins"), "{html}");
        let again = reread_uri(&html);
        w.look().await;
        let request = Request::builder()
            .uri(format!("{URI}{again}"))
            .header("cookie", &w.cookie);
        let sent = w.app.clone().oneshot(request.body(Body::empty()).unwrap());
        assert_eq!(sent.await.unwrap().status(), StatusCode::NO_CONTENT);

        // One more, which only the answer finds.
        put(&w.nc, "r2", "Water the plants", "RRULE:FREQ=DAILY\r\n");
        let html = w.press("/start", &[]).await;
        w.settled().await;
        let html = w.get(&reread_uri(&html)).await;
        assert!(html.contains("The list has changed."), "{html}");
        assert!(html.contains("2 repeating to-dos for engram"), "{html}");
        let (_, old) = w.post("/start", &[("digest", &before)]).await;
        assert!(old.contains("The list has changed."), "{old}");
        assert_eq!(w.open().await, 8);

        let html = w.press("/start", &[]).await;
        assert!(!html.contains("for Start."), "{html}");
        w.settled().await;
        let html = w.get(&reread_uri(&html)).await;
        for not in ["The list has changed.", "nc-start", "for engram"] {
            assert!(!html.contains(not), "{not}: {html}");
        }
        assert_eq!(w.open().await, 10);
        assert_eq!(w.nc.count("PUT"), 0);
    }

    #[tokio::test]
    async fn a_state_the_page_has_already_is_not_sent_again() {
        let w = world().await;
        put(&w.nc, "u1", "Buy ink", "");
        w.connect().await;
        w.choose(&["tasks"], "tasks").await;
        w.look().await;
        let again = reread_uri(&w.get("").await);
        let ask = async |path: &str| {
            let r = Request::builder()
                .uri(format!("{URI}{path}"))
                .header("cookie", &w.cookie);
            let sent = w.app.clone().oneshot(r.body(Body::empty()).unwrap());
            sent.await.unwrap().status()
        };
        assert_eq!(ask(&again).await, StatusCode::NO_CONTENT);
        w.look().await;
        assert_eq!(ask(&again).await, StatusCode::NO_CONTENT, "nothing new");
        put(&w.nc, "u2", "Buy paper", "");
        w.look().await;
        let html = w.get(&again).await;
        assert!(html.contains("Buy paper"), "{html}");
        assert_eq!(ask(&reread_uri(&html)).await, StatusCode::NO_CONTENT);
    }

    #[test]
    fn every_button_keeps_its_id_and_what_changes_is_announced() {
        let mut found = Found::default();
        found.removed_here = titles(1, "Bill");
        let mut held = sync_in(Phase::Held);
        held.shown = Some(found);
        let mut preview = sync_in(Phase::Preview);
        preview.shown = Some(Found::default());
        let form = |stored| {
            let form = Some(AccountForm {
                stored,
                ..AccountForm::default()
            });
            let nc = Section {
                form,
                ..Section::default()
            };
            nc.html().unwrap()
        };
        let running = || sync_in(Phase::Running);
        for html in [
            said(held, false, false),
            said(preview, false, false),
            said(running(), false, false),
            said(running(), true, false),
            form(false),
            form(true),
        ] {
            let buttons = html.split("<button ").skip(1);
            for b in buttons {
                let tag = b.split('>').next().unwrap();
                assert!(tag.contains(r#"id="nc-"#), "{tag}");
            }
        }
        let html = said(running(), false, false);
        let live = html.split(r#"<div id="nc-live" aria-live="polite""#).nth(1);
        let live = live.expect("a region of its own").split("</div>").next();
        assert!(
            live.unwrap().contains("The first sync is under way."),
            "{html}"
        );
        assert!(
            html.contains(r##"hx-select-oob="#nc-live:innerHTML""##),
            "{html}"
        );
    }

    #[tokio::test]
    async fn a_paused_account_asks_nextcloud_for_no_lists() {
        let w = world().await;
        w.connect().await;
        w.choose(&["tasks"], "tasks").await;
        w.post("/pause", &[]).await;
        let asked = w.nc.requests();
        let html = w.get("").await;
        assert!(
            html.contains("Paused.") && !html.contains("Reading the lists"),
            "{html}"
        );
        w.get("/lists").await;
        w.choose(&["shopping"], "shopping").await;
        assert_eq!(w.nc.requests(), asked);
        assert_eq!(w.stored().await.unwrap().target, w.nc.list_href("tasks"));
    }

    #[tokio::test]
    async fn connecting_undoes_nothing_that_was_done_meanwhile() {
        let w = world().await;
        w.connect().await;
        w.choose(&["tasks"], "tasks").await;
        let account = w.stored().await.unwrap();
        for meanwhile in [
            Some(Account {
                paused: true,
                target: w.nc.list_href("shopping"),
                lists: vec![w.nc.list_href("shopping")],
                ..account.clone()
            }),
            None,
        ] {
            let (control, subject) = (w.core.store.control.clone(), w.core.store.subject.clone());
            let then = meanwhile.clone();
            w.nc.before_request(1, move |_| async move {
                control
                    .set_nextcloud(&subject, then.as_ref())
                    .await
                    .unwrap();
            });
            let (tenant, again) = (w.tenant().await, Section::unconnected());
            let res = connect_to(&w.state, &tenant, account.clone(), again).await;
            assert_eq!(res.unwrap().status(), StatusCode::OK);
            assert_eq!(w.stored().await, meanwhile);
        }
    }

    #[test]
    fn what_would_be_deleted_is_never_folded_away() {
        for phase in [Phase::Held, Phase::Review, Phase::Preview] {
            let mut found = Found::default();
            found.removed_here = titles(40, "Bill");
            found.removed_there = titles(40, "Visit");
            let mut s = sync_in(phase);
            s.shown = Some(found);
            s.unclear = titles(40, "Parcel");
            let html = said(s, false, false);
            assert!(
                html.contains("Bill 40") && html.contains("Visit 40"),
                "{html}"
            );
            assert!(!html.contains("<details"), "{html}");
        }
    }

    #[tokio::test]
    async fn an_answer_to_another_list_is_not_given_and_said_so() {
        let w = world().await;
        put(&w.nc, "u1", "Buy ink", "");
        w.connect().await;
        w.choose(&["tasks"], "tasks").await;
        w.look().await;
        let asked = w.nc.requests();
        let (_, html) = w.post("/start", &[("digest", "an older one")]).await;
        assert!(
            html.contains("The list has changed. Please look again."),
            "{html}"
        );
        assert!(
            html.contains("Buy ink") && html.contains(">Start<"),
            "{html}"
        );
        // The same, where only the pass itself found it out.
        let html = w.get("?seen=Preview.an+older+one").await;
        assert!(
            html.contains("The list has changed. Please look again."),
            "{html}"
        );
        assert_eq!(w.nc.requests(), asked);
        assert_eq!(w.sync().await.phase, Phase::Preview);
    }

    #[tokio::test]
    async fn a_paused_sync_says_so_and_goes_on_when_resumed() {
        let w = world().await;
        w.connect().await;
        w.choose(&["tasks"], "tasks").await;
        let (_, html) = w.post("/pause", &[]).await;
        assert!(
            html.contains("Paused.") && html.contains("Resume"),
            "{html}"
        );
        assert!(w.stored().await.unwrap().paused);
        let (_, html) = w.post("/resume", &[]).await;
        assert!(!html.contains("Paused."), "{html}");
        assert!(!w.stored().await.unwrap().paused);
    }

    #[tokio::test]
    async fn a_test_says_what_nextcloud_answered_and_lets_a_stopped_sync_go_on() {
        let w = world().await;
        w.connect().await;
        w.choose(&["tasks"], "tasks").await;
        w.look().await;
        let digest = w.sync().await.digest;
        w.post("/start", &[("digest", &digest)]).await;
        w.until(Phase::Running).await;
        w.look().await;
        w.nc.fail_next(401);
        w.look().await;
        assert_eq!(w.sync().await.phase, Phase::Stopped);
        let asked = w.nc.requests();
        let html = w.get("").await + &w.get("/lists").await;
        assert!(html.contains(REFUSED), "{html}");
        assert_eq!(
            w.nc.requests(),
            asked,
            "a refused password is not tried by looking"
        );

        let (_, html) = w.post("/test", &[]).await;
        assert!(
            html.contains("The server answered: 2 to-do lists."),
            "{html}"
        );
        assert_eq!(w.sync().await.phase, Phase::Running);
        w.nc.fail_next(401);
        let (_, html) = w.post("/test", &[]).await;
        assert!(html.contains("refused the user name or password"), "{html}");
    }

    #[tokio::test]
    async fn remove_offers_undo_and_undo_brings_it_back() {
        let w = world().await;
        w.connect().await;
        w.choose(&["tasks"], "tasks").await;
        let before = w.stored().await.unwrap();
        let (_, html) = w.post("/remove", &[]).await;
        assert!(html.contains("Connect"), "{html}");
        assert!(
            html.contains("/ui/settings/nextcloud/undo-remove"),
            "{html}"
        );
        assert!(w.stored().await.is_none());
        let (_, html) = w.post("/undo-remove", &[]).await;
        assert!(
            html.contains("hx-swap-oob=\"true\""),
            "its button swaps nothing: {html}"
        );
        assert!(html.contains("Reading both sides"), "{html}");
        assert_eq!(w.stored().await.unwrap(), before);
    }

    #[tokio::test]
    async fn one_user_never_sees_anothers_account() {
        let (tenants, a, b, _dir) = crate::tenants::test_support::two_tenants().await;
        let nc = FakeCalDav::start().await;
        let list = nc.add_list("tasks", "Tasks of A");
        let mut account = nc.account();
        account.lists = vec![list.clone()];
        account.target = list;
        let control = a.core.store.control.clone();
        control
            .set_nextcloud(&a.user.subject, Some(&account))
            .await
            .unwrap();
        let mut state = state_over(test_core().await, crate::config::AuthMode::Local).await;
        state.tenants = tenants;
        let app = crate::web::router(state.clone());
        let dep = &state.auth.deployment;
        let theirs = session_cookie(&control, dep, &a.user.subject).await;
        let html = get_body(&app, &theirs, URI).await;
        assert!(html.contains(USER), "{html}");

        let cookie = session_cookie(&control, dep, &b.user.subject).await;
        for path in ["", "?change=true", "/lists"] {
            let html = get_body(&app, &cookie, &format!("{URI}{path}")).await;
            assert!(
                !html.contains(USER) && !html.contains("Tasks of A"),
                "{html}"
            );
        }
        for path in [
            "/start",
            "/pause",
            "/resume",
            "/test",
            "/remove",
            "/undo-remove",
        ] {
            let req = form(&format!("{URI}{path}"), &cookie, "");
            let html = body_of(app.clone().oneshot(req).await.unwrap()).await;
            assert!(!html.contains(USER), "{path}: {html}");
        }
        let left = control.nextcloud(&a.user.subject).await.unwrap();
        assert_eq!(left.unwrap(), account);
        assert_eq!(nc.requests(), 0);
    }

    #[tokio::test]
    async fn the_routes_need_a_session_and_an_origin() {
        let w = world().await;
        let peer = std::net::SocketAddr::from(([127, 0, 0, 1], 4000));
        let app = crate::web::app(w.state.clone(), &w.state.auth.deployment)
            .layer(axum::extract::connect_info::MockConnectInfo(peer));
        let control = &w.core.store.control;
        let subject = &w.core.store.subject;
        let (_, token) = crate::auth::tokens::mint(control, "t", subject, None)
            .await
            .unwrap();
        let bearer = format!("Bearer {token}");
        let ask = |method: &str, path: &str, more: &[(&str, &str)]| {
            let mut r = Request::builder()
                .method(method)
                .uri(format!("{URI}{path}"))
                .header("host", "localhost:8080")
                .header("hx-request", "true")
                .header("content-type", "application/x-www-form-urlencoded");
            for (k, v) in more {
                r = r.header(*k, *v);
            }
            let sent = app.clone().oneshot(r.body(Body::empty()).unwrap());
            async { sent.await.unwrap().status() }
        };
        let cookie = ("cookie", w.cookie.as_str());
        let ours = ("origin", "http://localhost:8080");
        for path in [
            "",
            "/lists",
            "/start",
            "/answer",
            "/pause",
            "/resume",
            "/test",
            "/remove",
            "/undo-remove",
        ] {
            let nobody = ask("POST", path, &[ours]).await;
            assert_eq!(nobody, StatusCode::UNAUTHORIZED, "{path}");
            let foreign = ask("POST", path, &[cookie, ("origin", "https://evil.example")]).await;
            assert_eq!(foreign, StatusCode::FORBIDDEN, "{path}");
            let unsaid = ask("POST", path, &[cookie]).await;
            assert_eq!(unsaid, StatusCode::FORBIDDEN, "{path}");
            let token = ask("POST", path, &[("authorization", &bearer)]).await;
            assert_eq!(
                token,
                StatusCode::FORBIDDEN,
                "a token is no session: {path}"
            );
        }
        for path in ["", "/lists"] {
            assert_eq!(ask("GET", path, &[]).await, StatusCode::UNAUTHORIZED);
        }
        assert_eq!(ask("POST", "/pause", &[cookie, ours]).await, StatusCode::OK);
    }

    #[tokio::test]
    #[ignore = "needs node and a headless Chrome; see web::test_support"]
    async fn the_section_fits_at_every_width() {
        let w = world().await;
        w.nc.add_list(
            "team",
            "A list with a rather long name that somebody else shares",
        );
        w.nc.read_only("team");
        let page = async || {
            let html = get_body(&w.app, &w.cookie, "/ui/settings").await;
            let Some(at) = html.find(r#"<div hx-get="/ui/settings/nextcloud/lists""#) else {
                return html;
            };
            // What the browser would have fetched.
            let end = at + html[at..].find("</div>").unwrap() + "</div>".len();
            format!("{}{}{}", &html[..at], w.get("/lists").await, &html[end..])
        };
        let mut pages = vec![("form", page().await)];
        put(&w.nc, "u1", "Buy ink", "");
        put(&w.nc, "u2", &"unbroken".repeat(30), "");
        put(
            &w.nc,
            "u3",
            &"Pay the rent ".repeat(12),
            "RRULE:FREQ=HOURLY\r\n",
        );
        w.connect().await;
        w.choose(&["tasks"], "tasks").await;
        w.look().await;
        pages.push(("preview", page().await));
        let digest = w.sync().await.digest;
        w.post("/start", &[("digest", &digest)]).await;
        w.until(Phase::Running).await;
        w.look().await;
        pages.push(("running", page().await));
        w.repeating_wait("r1", &"Take out the bins ".repeat(12))
            .await;
        let waiting = page().await;
        assert!(waiting.contains("nc-start"), "{waiting}");
        pages.push(("waiting", waiting));
        w.nc.delete("tasks", "u2");
        w.nc.remove_list("tasks");
        w.look().await;
        assert_eq!(w.sync().await.phase, Phase::Held);
        pages.push(("held", page().await));
        let pages: Vec<(String, String)> = pages.into_iter().map(|(n, h)| (n.into(), h)).collect();
        assert!(pages[1].1.contains("nc-target"), "the lists are in it");
        for width in ["390", "700", "1280", "1500", "2560"] {
            let run = crate::web::test_support::measure(&pages, width);
            crate::web::test_support::nothing_is_broken(&run, width);
        }
    }
}
