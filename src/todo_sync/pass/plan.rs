//! What a pass is going to do, read from both sides. Nothing is written but what the page lists as
//! not synced, and which of its rows a series stands at in engram.

use std::collections::{HashMap, HashSet};

use chrono_tz::Tz;

use super::local::{Local, unstored};
use super::turn::{Act, Ask, Known, Theirs, Turn, judge, ours_at};
use super::{Entry, Export, Import, Pair, Plan, Settings, Step, Twin, Unplaced, home_zone};
use crate::core::Core;
use crate::core::moments::default_zone_name;
use crate::core::todo_note::text_of;
use crate::store::moments::Kind;
use crate::store::todo_links::{Link, Seen, State, Why};
use crate::todo_sync::client::Client;
use crate::todo_sync::ical::{self, Change, Todo};
use crate::todo_sync::merge::{Here, PairRules, There, Verdict, come_back, merge};
use crate::todo_sync::{Series, Side, TodoError};

/// An entry of a ticked list.
struct Found {
    list: String,
    href: String,
    etag: String,
    content: Content,
    /// It belongs to a link.
    taken: bool,
}

enum Content {
    /// Not fetched: as it was when its ETag was noted.
    Known,
    /// Listed, and missing from the answer when asked for.
    Unanswered,
    Unreadable(String),
    Todo(Box<Todo>, String),
}

/// Where the entry of a link is.
enum Place {
    At(usize),
    Elsewhere,
    Gone,
    /// Nobody can say; true where a list could not be searched.
    Unclear(bool),
}

/// The lists as they are now.
struct Remote<'a> {
    client: &'a Client,
    ticked: Vec<String>,
    missing: Vec<String>,
    entries: Vec<Found>,
    /// Lists that are not ticked, once somebody had to know.
    others: Option<Vec<String>>,
}

impl<'a> Remote<'a> {
    async fn read(client: &'a Client, lists: &[String]) -> Result<Self, TodoError> {
        let mut remote = Remote {
            client,
            ticked: Vec::new(),
            missing: Vec::new(),
            entries: Vec::new(),
            others: None,
        };
        for list in lists {
            if remote.ticked.contains(list) {
                continue;
            }
            remote.ticked.push(list.clone());
            match client.etags(list).await {
                Ok(etags) => remote
                    .entries
                    .extend(etags.into_iter().map(|(href, etag)| Found {
                        list: list.clone(),
                        href,
                        etag,
                        content: Content::Known,
                        taken: false,
                    })),
                Err(TodoError::NotFound) => remote.missing.push(list.clone()),
                Err(e) => return Err(e),
            }
        }
        if !remote.missing.is_empty() {
            remote.look_for_others().await?;
        }
        Ok(remote)
    }

    /// Which lists there are besides the ticked ones. A ticked list that is not among them is
    /// missing too: Nextcloud still answers for one in its trash bin.
    async fn look_for_others(&mut self) -> Result<(), TodoError> {
        if self.others.is_some() {
            return Ok(());
        }
        let all: Vec<String> = match self.client.lists().await {
            Ok(lists) => lists.into_iter().map(|l| l.href).collect(),
            Err(TodoError::NoLists) if !self.missing.is_empty() => Vec::new(),
            Err(e) => return Err(e),
        };
        // Named and not found at once: one of the two answers is wrong.
        if self.missing.iter().any(|m| all.contains(m)) {
            return Err(TodoError::NotFound);
        }
        for list in &self.ticked {
            if !all.contains(list) && !self.missing.contains(list) {
                self.missing.push(list.clone());
            }
        }
        let others = all.into_iter().filter(|l| !self.ticked.contains(l));
        self.others = Some(others.collect());
        Ok(())
    }

    async fn fetch(&mut self, tz: Tz, wanted: impl Fn(&Found) -> bool) -> Result<(), TodoError> {
        for list in &self.ticked {
            let mut asked: HashMap<String, &mut Found> = self
                .entries
                .iter_mut()
                .filter(|e| e.list == *list && matches!(e.content, Content::Known) && wanted(e))
                .map(|e| (e.href.clone(), e))
                .collect();
            if asked.is_empty() {
                continue;
            }
            let hrefs: Vec<String> = asked.keys().cloned().collect();
            for found in asked.values_mut() {
                found.content = Content::Unanswered;
            }
            for entry in self.client.fetch(list, &hrefs).await? {
                let Some(found) = asked.get_mut(&entry.href) else {
                    continue;
                };
                found.etag = entry.etag;
                found.content = match ical::read(&entry.ics, tz) {
                    Some(todo) => Content::Todo(Box::new(todo), entry.ics),
                    None => Content::Unreadable(entry.ics),
                };
            }
        }
        Ok(())
    }

    /// Whether an entry nobody could read may be the one of `link`, moved.
    fn may_be_hidden(&self, link: &Link) -> bool {
        let name = |href: &str| href.rsplit('/').next().map(str::to_owned);
        self.entries.iter().any(|e| match &e.content {
            Content::Unanswered => true,
            Content::Unreadable(ics) => {
                let whole = ics.replace("\r\n ", "").replace("\n ", "");
                whole.contains(&link.uid) || name(&e.href) == name(&link.href)
            }
            Content::Known | Content::Todo(..) => false,
        })
    }

    /// The place of a link whose entry is in none of the ticked lists.
    async fn place_of_lost(&mut self, link: &Link) -> Result<Place, TodoError> {
        // A kept one is looked for all the same: its list may be unticked because it is gone.
        if !self.ticked.contains(&link.list) && !link.keep {
            return Ok(Place::Elsewhere);
        }
        if self.may_be_hidden(link) {
            return Ok(Place::Unclear(false));
        }
        self.look_for_others().await?;
        for list in self.others.iter().flatten() {
            match self.client.find_uid(list, &link.uid).await {
                Ok(true) => return Ok(Place::Elsewhere),
                Ok(false) => {}
                Err(e @ (TodoError::Auth | TodoError::Unreachable)) => return Err(e),
                Err(_) => return Ok(Place::Unclear(true)),
            }
        }
        // Moved while the lists were read, it is in none of the answers.
        for list in self.ticked.iter().filter(|l| !self.missing.contains(l)) {
            match self.client.find_uid(list, &link.uid).await {
                Ok(false) => {}
                Err(e @ (TodoError::Auth | TodoError::Unreachable)) => return Err(e),
                Ok(true) => return Ok(Place::Unclear(false)),
                Err(_) => return Ok(Place::Unclear(true)),
            }
        }
        Ok(Place::Gone)
    }
}

/// A reminder without a link, and how it would go out.
struct Candidate {
    local: Local,
    side: Side,
}

struct Planner<'a> {
    core: &'a Core,
    s: &'a Settings<'a>,
    account: String,
    tz: Tz,
    steps: Vec<Step>,
    unplaced: Vec<Unplaced>,
    seen: Vec<Seen>,
    /// The series, by engram's name for them, that a to-do has taken over: no date of theirs goes
    /// out by itself.
    claimed: HashSet<String>,
}

pub async fn plan(core: &Core, client: &Client, s: &Settings<'_>) -> Result<Plan, TodoError> {
    let account = s.account.key();
    let tz = home_zone(core);
    let known = core.store.todo_seen(&account).await?;
    core.store.follow_open_dates().await?;
    let mut locals = Vec::new();
    for link in core.store.todo_links(&account).await? {
        locals.push(Local::read(core, link).await?);
    }

    let mut remote = Remote::read(client, &s.account.lists).await?;
    let at = locate(&mut remote, &locals, &known, tz).await?;

    let mut p = Planner {
        core,
        s,
        account,
        tz,
        steps: Vec::new(),
        unplaced: Vec::new(),
        seen: Vec::new(),
        claimed: HashSet::new(),
    };
    for (local, at) in locals.iter().zip(&at) {
        let steps = p.steps.len();
        p.linked(&mut remote, local, *at).await?;
        let is_found = at.is_some_and(|n| match &remote.entries[n].content {
            Content::Unanswered => false,
            Content::Todo(todo, _) => !todo.repeats,
            Content::Known | Content::Unreadable(_) => true,
        });
        // Any other step of the pair clears the mark itself.
        if local.link.keep && is_found && p.steps.len() == steps {
            p.steps.push(Step::Found(local.link.clone()));
        }
    }
    let mut candidates = p.candidates(&locals).await?;
    p.unlinked(&remote, &locals, &known, &mut candidates)
        .await?;
    for c in candidates {
        let list = series_list(&c.local, &locals, &at, &remote);
        p.export(c.local, c.side, list, None, Twin::Nowhere, &remote.missing);
    }

    // A copy in a list not read now is still one when the list is back.
    let away = |s: &&Seen| {
        s.why == Why::Twice
            && (!remote.ticked.contains(&s.list) || remote.missing.contains(&s.list))
            && !remote.entries.iter().any(|e| e.href == s.href)
    };
    p.seen.extend(known.iter().filter(away).cloned());
    p.seen.sort_by(|a, b| a.href.cmp(&b.href));
    if p.seen != known {
        core.store.replace_todo_seen(&p.account, &p.seen).await?;
    }
    let open = |l: &&Local| l.link.state == State::Linked && !l.link.base.done && !l.link.keep;
    let is_unread = |e: &Found| matches!(e.content, Content::Unanswered);
    Ok(Plan {
        steps: p.steps,
        is_partial: !remote.missing.is_empty() || remote.entries.iter().any(is_unread),
        unplaced: p.unplaced,
        linked_open: locals.iter().filter(open).count(),
        known_missing: remote.missing.clone(),
        missing_lists: remote.missing,
    })
}

/// Fetches what is new or changed and finds the entry of each link: at its address, else by UID.
async fn locate(
    remote: &mut Remote<'_>,
    locals: &[Local],
    known: &[Seen],
    tz: Tz,
) -> Result<Vec<Option<usize>>, TodoError> {
    let owners: HashMap<&str, usize> = locals
        .iter()
        .enumerate()
        .filter(|(_, l)| l.link.state != State::Removed && !l.link.href.is_empty())
        .map(|(i, l)| (l.link.href.as_str(), i))
        .collect();
    let seen: HashMap<&str, &Seen> = known.iter().map(|s| (s.href.as_str(), s)).collect();
    remote
        .fetch(tz, |e| match owners.get(e.href.as_str()) {
            Some(&i) => locals[i].link.etag.as_ref() != Some(&e.etag),
            // The other copy may be gone by now.
            None => seen
                .get(e.href.as_str())
                .is_none_or(|s| s.etag != e.etag || s.why == Why::Twice),
        })
        .await?;

    let mut at = vec![None; locals.len()];
    for (n, e) in remote.entries.iter_mut().enumerate() {
        if let Some(&i) = owners.get(e.href.as_str())
            && !matches!(&e.content, Content::Todo(t, _) if t.uid != locals[i].link.uid)
        {
            at[i] = Some(n);
            e.taken = true;
        }
    }
    adopt(remote, locals, &seen, &mut at);
    // A reminder open again may have left its to-do there, finished. One still finished needs
    // nothing, and would have everything fetched in every pass once its to-do is cleared.
    let lost = |(l, at): (&Local, &Option<usize>)| {
        let reopened = || matches!(l.here(None), Some(Here::Open(_)));
        at.is_none()
            && (l.link.state == State::Linked || l.link.state == State::Removed && reopened())
    };
    if locals.iter().zip(&at).any(lost) {
        // One of those passed over as known may be the lost one.
        remote.fetch(tz, |e| !e.taken).await?;
        adopt(remote, locals, &seen, &mut at);
    }
    follow_moved(remote, locals, &mut at, tz).await?;
    Ok(at)
}

/// A second entry with the UID of a pair is a copy, or the pair's own, moved while the lists were
/// read: then the one it was listed as is not there any more.
async fn follow_moved(
    remote: &mut Remote<'_>,
    locals: &[Local],
    at: &mut [Option<usize>],
    tz: Tz,
) -> Result<(), TodoError> {
    let mut doubles = Vec::new();
    for (n, e) in remote.entries.iter().enumerate().filter(|(_, e)| !e.taken) {
        if let Content::Todo(todo, _) = &e.content
            && let Some(i) = locals.iter().position(|l| l.link.uid == todo.uid)
            && let Some(first) = at[i]
        {
            doubles.push((i, first, n));
        }
    }
    let firsts: HashSet<String> = doubles
        .iter()
        .map(|&(_, first, _)| remote.entries[first].href.clone())
        .collect();
    if firsts.is_empty() {
        return Ok(());
    }
    remote.fetch(tz, |e| firsts.contains(&e.href)).await?;
    for (i, first, n) in doubles {
        if at[i] == Some(first) && matches!(remote.entries[first].content, Content::Unanswered) {
            at[i] = Some(n);
            remote.entries[n].taken = true;
        }
    }
    Ok(())
}

fn adopt(
    remote: &mut Remote<'_>,
    locals: &[Local],
    seen: &HashMap<&str, &Seen>,
    at: &mut [Option<usize>],
) {
    let by_uid: HashMap<&str, usize> = locals
        .iter()
        .enumerate()
        .map(|(i, l)| (l.link.uid.as_str(), i))
        .collect();
    for (n, e) in remote.entries.iter_mut().enumerate() {
        if e.taken {
            continue;
        }
        let Content::Todo(todo, _) = &e.content else {
            continue;
        };
        let Some(&i) = by_uid.get(todo.uid.as_str()) else {
            continue;
        };
        // The to-do of an ended pair was gone, so one that is there now came back. Not so a copy
        // that was there all along, nor a finished one, which may stay when its note goes.
        let copy = seen
            .get(e.href.as_str())
            .is_some_and(|s| s.why == Why::Twice);
        let ours = match (locals[i].link.state, locals[i].here(None)) {
            (State::Removed, _) if todo.repeats => false,
            (State::Removed, Some(Here::Removed)) => !todo.is_closed() && !copy,
            (State::Removed, Some(Here::Hidden)) => !copy,
            _ => true,
        };
        if at[i].is_none() && ours {
            at[i] = Some(n);
            e.taken = true;
        }
    }
}

/// The list of the occurrence before this one, where it is still ticked.
fn series_list(
    local: &Local,
    locals: &[Local],
    at: &[Option<usize>],
    remote: &Remote<'_>,
) -> Option<String> {
    let series = local.moment.as_ref()?.series_id.as_deref()?;
    let of_series = locals.iter().zip(at).filter_map(|(l, at)| {
        let m = l.moment.as_ref()?;
        (m.series_id.as_deref() == Some(series) || m.id == series).then_some((m.at, l, at))
    });
    let (_, last, at) = of_series.max_by_key(|(due, ..)| *due)?;
    let list = at.map_or(&last.link.list, |n| &remote.entries[n].list);
    remote.ticked.contains(list).then(|| list.clone())
}

fn changes(verdict: &Verdict) -> bool {
    match verdict {
        Verdict::Same => false,
        Verdict::Write { here, there, .. } => {
            *here != Change::default() || *there != Change::default()
        }
        _ => true,
    }
}

impl Planner<'_> {
    /// One link and what became of its two sides.
    async fn linked(
        &mut self,
        remote: &mut Remote<'_>,
        local: &Local,
        at: Option<usize>,
    ) -> Result<(), TodoError> {
        let link = &local.link;
        let unanswered = at.is_some_and(|n| {
            let content = &remote.entries[n].content;
            matches!(content, Content::Unanswered)
        });
        let Some(here) = local.here(self.s.public_url) else {
            // Put aside for now. Its to-do may be gone all the same, and would be deleted later.
            if at.is_none() || unanswered {
                self.note_unplaced(local, None, false);
            }
            return Ok(());
        };
        let place = match (at, link.state) {
            (Some(n), _) => Place::At(n),
            (None, State::Aside) => return Ok(()),
            (None, State::New | State::Removed) => {
                self.without_entry(local, here, remote);
                return Ok(());
            }
            // Nothing would follow from knowing where it went.
            (None, State::Linked) if here == Here::Hidden && local.moment.is_some() => {
                return Ok(());
            }
            (None, State::Linked) => remote.place_of_lost(link).await?,
        };
        let (there, entry) = match place {
            Place::Unclear(unsearched) => {
                self.note_unplaced(local, Some(&here), unsearched);
                return Ok(());
            }
            Place::Elsewhere => (There::Elsewhere, None),
            Place::Gone => (There::Gone, None),
            Place::At(n) => {
                let e = &remote.entries[n];
                match &e.content {
                    Content::Unanswered => {
                        self.note_unplaced(local, Some(&here), false);
                        return Ok(());
                    }
                    Content::Unreadable(_) => {
                        self.note_seen(e, Why::Unreadable, None);
                        return Ok(());
                    }
                    Content::Known => {
                        let known = Entry {
                            etag: e.etag.clone(),
                            side: link.base.clone(),
                            tz: None,
                            ics: None,
                            series: link.series.clone(),
                            closed_early: false,
                            drops_rules: false,
                            is_owed: link.refused.is_some()
                                && link.series.as_ref().is_some_and(|s| s.owed),
                            done_at: None,
                        };
                        (there_of(&known.side), Some(known))
                    }
                    Content::Todo(todo, ics)
                        if todo.repeats
                            && link
                                .series
                                .as_ref()
                                .is_some_and(|s| ical::has_rule_of(ics, s)) =>
                    {
                        // Only its dates left the rule: nobody ended this pair.
                        let now = self.core.clock.now();
                        let known = link.series.as_ref();
                        let refit = known.and_then(|s| ical::refit(ics, s, self.tz, now));
                        let Some((new, todo)) = refit else {
                            self.note_seen(e, Why::Repeats, Some(&todo.side.title));
                            return Ok(());
                        };
                        let entry = Entry {
                            is_owed: true,
                            ..fetched(e, &todo, &new)
                        };
                        (there_of(&todo.side), Some(entry))
                    }
                    Content::Todo(todo, ics) => {
                        if todo.repeats {
                            self.note_seen(e, Why::Repeats, Some(&todo.side.title));
                        }
                        let there = match todo.repeats {
                            true => There::Repeats,
                            false => there_of(&todo.side),
                        };
                        (there, Some(fetched(e, todo, ics)))
                    }
                }
            }
        };
        let mut now = link.clone();
        if let Place::At(n) = place {
            let e = &remote.entries[n];
            now.list.clone_from(&e.list);
            now.href.clone_from(&e.href);
            now.state = State::Linked;
            now.keep = false;
        }
        if there == There::Elsewhere {
            now.keep = false;
        }
        // There again after the pair ended: a person's act, whatever became of the reminder.
        let gone = here == Here::Removed || local.moment.is_none();
        let here = match link.state {
            State::Removed if gone => Here::Removed,
            _ => here,
        };
        let twin = match there {
            There::Repeats => Twin::Repeats {
                list: now.list.clone(),
                href: now.href.clone(),
            },
            _ => Twin::Everywhere,
        };
        let pair = self.judge(local.clone(), now, here, there, entry);
        if link.keep
            && let Some(p) = &pair
            && p.verdict == Verdict::RemoveHere
            && !p.loses_nothing()
        {
            self.send_again(local, twin, &remote.missing);
            return Ok(());
        }
        if let Some(pair) = pair
            && (changes(&pair.verdict) || !is_settled(&pair))
        {
            self.steps.push(Step::Pair(pair));
        }
        Ok(())
    }

    /// A pair that may turn out to be a removal, where one of an open reminder would count.
    fn note_unplaced(&mut self, local: &Local, here: Option<&Here>, unsearched: bool) {
        let link = &local.link;
        let there = here == Some(&Here::Removed);
        let ended = link.state != State::Linked || link.base.done || local.is_done();
        // Removed here, it can only be in the list that is not searched, or gone as well.
        if ended || here == Some(&Here::Hidden) || there && unsearched {
            return;
        }
        self.unplaced.push(Unplaced {
            uid: link.uid.clone(),
            title: match here {
                Some(Here::Open(s)) => s.title.clone(),
                _ => link.base.title.clone(),
            },
            list: link.list.clone(),
            there,
            unsearched,
            // Removed since, it is no longer what was to be kept.
            kept: link.keep && !there,
        });
    }

    /// `None` where Nextcloud would refuse the same again.
    fn judge(
        &mut self,
        local: Local,
        mut link: Link,
        here: Here,
        there: There,
        entry: Option<Entry>,
    ) -> Option<Pair> {
        let entry = match entry {
            Some(e) if there != There::Repeats && (link.series.is_some() || e.series.is_some()) => {
                return self.judge_series(local, link, here, e);
            }
            entry => entry,
        };
        let rules = PairRules {
            made_there: link.made_there && (local.is_own() || local.moment.is_none()),
        };
        let mut verdict = match &there {
            There::Open(t) if here == Here::Removed && local.link.state == State::Removed => {
                come_back(t, rules)
            }
            _ => merge(&link.base, &here, &there, rules),
        };
        if let Verdict::Write { here, there, base } = &mut verdict {
            keep_series_dated(&local, here, there, base);
        }
        if verdict == Verdict::Same && there == There::Gone && local.moment.is_none() {
            verdict = Verdict::Forget;
        }
        let known = local.link.etag.as_ref();
        let unchanged_there = entry.as_ref().is_some_and(|e| Some(&e.etag) == known);
        if unchanged_there && let Some(refused) = &link.refused {
            match &verdict {
                Verdict::Write { here, there, base }
                    if base == refused
                        && *here == Change::default()
                        && *there != Change::default() =>
                {
                    return None;
                }
                Verdict::RemoveThere if link.base == *refused => return None,
                _ => {}
            }
        }
        if verdict == Verdict::Same {
            link.refused = None;
        }
        Some(Pair {
            link,
            verdict,
            here,
            repeats: there == There::Repeats,
            there: entry,
            local,
            turn: None,
        })
    }

    /// `judge` for a to-do that repeats: the open date first, then the texts as for any pair.
    /// `None` also where there is nothing to do or to note.
    fn judge_series(&mut self, local: Local, link: Link, here: Here, entry: Entry) -> Option<Pair> {
        let rules = PairRules {
            made_there: link.made_there && (local.is_own() || local.moment.is_none()),
        };
        let stored = &local.link;
        let is_known = stored.etag.as_ref() == Some(&entry.etag);
        let is_closed = entry.side.done || entry.closed_early;
        // What a person would call the same series, whatever date it is at.
        let is_same_rule = match (&stored.series, &entry.series) {
            (Some(old), Some(now)) => {
                ical::is_same_rule(&old.rule, &now.rule)
                    && ical::count_of(old) == ical::count_of(now)
            }
            (Some(_), None) => entry.drops_rules,
            (None, _) => false,
        };
        let pair = |local, link, here, there, verdict, turn: Option<Turn>| Pair {
            link,
            verdict,
            here,
            repeats: false,
            there: Some(there),
            local,
            turn: turn.map(Box::new),
        };
        let h = match &here {
            Here::Hidden if entry.is_owed => return None,
            Here::Hidden => {
                // Compared once the note shows again; until then only its place is noted.
                let is_same = is_same_rule && entry.series.is_some() && !entry.closed_early;
                let is_noted = is_known && link == *stored;
                return (is_same && entry.side == stored.base && !is_noted)
                    .then(|| pair(local, link, here, entry, Verdict::Same, None));
            }
            // One date was ticked there and the rest removed here: both have ended.
            Here::Removed if is_closed => {
                return Some(pair(local, link, here, entry, Verdict::Forget, None));
            }
            Here::Removed => {
                let is_back = stored.state == State::Removed;
                let there = There::Open(entry.side.clone());
                let verdict = match is_same_rule && !is_back {
                    true => merge(&link.base, &here, &there, rules),
                    false => come_back(&entry.side, rules),
                };
                let is_refused = is_known && link.refused.as_ref() == Some(&link.base);
                if verdict == Verdict::RemoveThere && is_refused {
                    return None;
                }
                return Some(pair(local, link, here, entry, verdict, None));
            }
            Here::Open(h) | Here::Done(h) => h,
        };

        let mut turn = self.turn_of(&local, &entry)?;
        if entry.is_owed && !turn.asks() && turn.series.is_some() {
            turn.ask = Ask::CatchUp;
        }
        // Without the date and the done mark, which the turn settles.
        let texts = |s: &Side| Side {
            title: s.title.clone(),
            description: s.description.clone(),
            ..Side::default()
        };
        let (base, h, t) = (texts(&link.base), texts(h), texts(&entry.side));
        let merged = merge(&base, &Here::Open(h), &There::Open(t), rules);
        let (to_here, to_there, text) = match merged {
            Verdict::Write { here, there, base } => (here, there, base),
            _ => (Change::default(), Change::default(), base),
        };
        let base = Side {
            due: turn.due,
            all_day: turn.all_day,
            done: turn.over,
            ..text
        };
        if let Some(series) = &mut turn.series {
            series.row = match turn.act {
                Act::TakeBack => local.last_finished().map(str::to_owned),
                _ => Some(link.moment_id.clone()),
            };
        }
        let is_sent = turn.asks() || to_there != Change::default();
        let is_owed_here = turn.act != Act::Keep
            || to_here != Change::default()
            || (!turn.asks() && local.is_misplaced(turn.series.as_ref(), turn.due, local.home));
        if is_sent && !is_owed_here && is_known && link.refused.as_ref() == Some(&base) {
            let asked = stored.series.as_ref().and_then(|s| s.asked.as_ref());
            let rule = turn.rule.as_ref().map(|r| r.clone().unwrap_or_default());
            if rule.is_none() || rule.as_ref() == asked {
                return None;
            }
        }
        let mut link = link;
        if !is_sent && !is_owed_here {
            link.series.clone_from(&turn.series);
            link.refused = None;
            if is_known && base == link.base && link == *stored && stored.edited == 0 {
                return None;
            }
        }
        let verdict = Verdict::Write {
            here: to_here,
            there: to_there,
            base,
        };
        Some(pair(local, link, here, entry, verdict, Some(turn)))
    }

    /// Where the series is to stand on both sides. `None` where that cannot be said: the pair waits.
    fn turn_of(&mut self, local: &Local, entry: &Entry) -> Option<Turn> {
        let link = &local.link;
        let theirs = Theirs {
            side: &entry.side,
            series: entry.series.as_ref(),
            closed_early: entry.closed_early,
            drops_rules: entry.drops_rules,
            done_at: entry.done_at,
        };
        let series = link.series.as_ref().or(entry.series.as_ref())?;
        let ours = local.ours(series)?;
        let is_new = link.series.is_none();
        if is_new && let Some(m) = &local.moment {
            self.claimed
                .insert(m.series_id.clone().unwrap_or_else(|| m.id.clone()));
            // Ticked here before it repeated: first the link takes the series on, and with it the
            // date engram may have armed. The next pass finds that date ticked.
            if m.done_at.is_some() && !link.base.done && !entry.side.done {
                let mut series = series.clone();
                // Its own rule is from before, and no change of this one.
                series.asked = Some(m.rule.clone().unwrap_or_default());
                return Some(Turn {
                    series: Some(series.clone()),
                    due: entry.side.due,
                    all_day: entry.side.all_day,
                    over: false,
                    act: Act::Keep,
                    ask: Ask::Nothing,
                    rule: None,
                    seen: series,
                });
            }
        }
        let known = Known {
            series,
            base: &link.base,
            is_new,
        };
        let now = self.core.clock.now();
        judge(&known, &ours, &theirs, now, self.tz)
            .filter(|t| t.act != Act::Arm || !local.is_next_linked)
    }

    /// A link with no to-do: one never known to be written, or one whose to-do was deleted.
    fn without_entry(&mut self, local: &Local, here: Here, remote: &Remote<'_>) {
        let (link, missing) = (&local.link, &remote.missing);
        // It may have been written after all.
        if link.state == State::New && remote.may_be_hidden(link) {
            return;
        }
        if let Here::Open(_) = here {
            if link.state == State::Removed {
                // A copy in a list that is not ticked is no concern of a new UID.
                return self.send_again(local, Twin::Ticked, missing);
            }
            let Some(side) = local.fresh(self.s.public_url) else {
                return;
            };
            // It may have been written before, in a pass that did not hear of it.
            let twin = match link.refused {
                Some(_) => Twin::Nowhere,
                None => Twin::Everywhere,
            };
            return self.export(
                local.clone(),
                side,
                self.own_list(link),
                None,
                twin,
                missing,
            );
        }
        let unread = !remote.ticked.contains(&link.list) || missing.contains(&link.list);
        if link.state == State::New && link.refused.is_none() && unread {
            return;
        }
        // Finished or removed before it was ever written, or removed for good since.
        if link.state == State::New && here != Here::Hidden || !local.can_come_back() {
            self.steps.push(Step::Pair(Pair {
                link: link.clone(),
                verdict: Verdict::Forget,
                local: local.clone(),
                here,
                there: None,
                repeats: false,
                turn: None,
            }));
        }
    }

    /// The list a reminder was in, where it can go out there again. One that refused it is given
    /// up for the one chosen now.
    fn own_list(&self, link: &Link) -> Option<String> {
        let is_ticked = self.s.account.lists.contains(&link.list);
        (is_ticked && link.refused.is_none()).then(|| link.list.clone())
    }

    /// A reminder whose to-do is gone goes out under the next UID.
    fn send_again(&mut self, local: &Local, twin: Twin, missing: &[String]) {
        let Some(side) = local.fresh(self.s.public_url) else {
            return;
        };
        let link = &local.link;
        let own = self.own_list(link);
        // A kept one does not wait until its missing list is unticked.
        let own = own.filter(|l| !link.keep || !missing.contains(l));
        let old = Some(link.uid.clone());
        self.export(local.clone(), side, own, old, twin, missing);
    }

    fn export(
        &mut self,
        local: Local,
        side: Side,
        list: Option<String>,
        renews: Option<String>,
        twin: Twin,
        missing: &[String],
    ) {
        let account = self.s.account;
        let list = list.unwrap_or_else(|| account.target.clone());
        // In a list that is not ticked it would be set aside at once.
        if !account.lists.contains(&list) || missing.contains(&list) {
            return;
        }
        let mut link = local.link.clone();
        if link.refused.as_ref() == Some(&side) && link.list == list {
            return;
        }
        if let Some(old) = &renews {
            let n = ical::own_uid(old).filter(|(id, _)| *id == link.moment_id);
            let n = n.map_or(0, |(_, n)| n + 1);
            link.uid = format!("engram-{}-{n}", link.moment_id);
        }
        link.series = self.series_again(&local);
        link.state = State::New;
        link.list = list;
        link.href = String::new();
        link.etag = None;
        link.made_there = local.is_own();
        if !local.is_own() {
            link.note_text = Some(side.description.clone());
        }
        link.base = side;
        link.refused = None;
        link.keep = false;
        self.steps.push(Step::ExportNew(Export {
            link,
            renews,
            twin,
            local,
        }));
    }

    /// The series of a to-do that goes out anew, at engram's open date. `None` where it does not
    /// repeat any more: what only engram repeats goes out one date at a time.
    fn series_again(&self, local: &Local) -> Option<Series> {
        let known = local.link.series.as_ref()?;
        let ours = local.ours(known)?;
        let row = ours.open.as_ref()?;
        let rule = row.rule.as_ref()?;
        let (mut at, _) = ours_at(known, local.link.base.due, &ours, self.tz)?;
        if !ical::is_same_rule(rule, &at.rule) {
            (at.rule, at.left) = ical::without_count(rule);
            at.slot = row.date.unwrap_or(at.slot);
        }
        at.row = Some(local.link.moment_id.clone());
        at.asked = None;
        Some(at)
    }

    /// Every open reminder no link names.
    async fn candidates(&self, locals: &[Local]) -> Result<Vec<Candidate>, TodoError> {
        let linked: HashSet<&str> = locals.iter().map(|l| l.link.moment_id.as_str()).collect();
        let mut out = Vec::new();
        // Of the finished ones, none.
        for row in self.core.store.calendar_rows(i64::MAX).await? {
            let m = row.moment;
            let is_claimed = m
                .series_id
                .as_ref()
                .is_some_and(|s| self.claimed.contains(s));
            if m.kind != Kind::Due || linked.contains(m.id.as_str()) || is_claimed {
                continue;
            }
            let uid = format!("engram-{}-0", m.id);
            let link = unstored(&self.account, uid, &m.id, &m.artifact_id);
            let local = Local::read(self.core, link).await?;
            if let Some(side) = local.fresh(self.s.public_url) {
                out.push(Candidate { local, side });
            }
        }
        Ok(out)
    }

    /// The entries without a link: brought in, linked to a reminder that is the same, or noted.
    async fn unlinked(
        &mut self,
        remote: &Remote<'_>,
        locals: &[Local],
        known: &[Seen],
        candidates: &mut Vec<Candidate>,
    ) -> Result<(), TodoError> {
        let linked: HashSet<&str> = locals.iter().map(|l| l.link.moment_id.as_str()).collect();
        let mut uids: HashSet<String> = locals.iter().map(|l| l.link.uid.clone()).collect();
        for e in remote.entries.iter().filter(|e| !e.taken) {
            let (todo, ics) = match &e.content {
                Content::Known => {
                    self.seen
                        .extend(known.iter().find(|s| s.href == e.href).cloned());
                    continue;
                }
                Content::Unanswered => continue,
                Content::Unreadable(_) => {
                    self.note_seen(e, Why::Unreadable, None);
                    continue;
                }
                Content::Todo(todo, ics) => (todo, ics),
            };
            let title = Some(todo.side.title.as_str());
            if todo.repeats {
                self.note_seen(e, Why::Repeats, title);
                continue;
            }
            // Its pair ended with it, and it may still be opened again.
            let ended = |l: &Local| l.link.uid == todo.uid && l.link.state == State::Removed;
            if todo.is_closed() && locals.iter().any(ended) {
                self.note_seen(e, Why::Done, None);
                continue;
            }
            let ours = ical::own_uid(&todo.uid).map(|(id, _)| id);
            if ours.is_some_and(|id| linked.contains(id)) || !uids.insert(todo.uid.clone()) {
                self.note_seen(e, Why::Twice, title);
                continue;
            }
            let mut same = match ours {
                Some(id) => candidates.iter().position(|c| c.local.link.moment_id == id),
                None => None,
            };
            let named = same.is_some();
            if !named && todo.is_closed() {
                self.note_seen(e, Why::Done, None);
                continue;
            }
            if let (None, Some(id)) = (same, ours)
                && self.core.store.is_moment_held(id).await?
            {
                continue;
            }
            same = same.or_else(|| {
                candidates
                    .iter()
                    .position(|c| self.are_equal(&c.side, &todo.side) && is_like(&c.local, todo))
            });
            let entry = fetched(e, todo, ics);
            match same {
                Some(i) => {
                    let c = candidates.remove(i);
                    self.link(c, e, &todo.uid, named, entry);
                }
                None => {
                    let mut link = unstored(&self.account, todo.uid.clone(), "", "");
                    link.list.clone_from(&e.list);
                    link.href.clone_from(&e.href);
                    link.etag = Some(entry.etag);
                    link.state = State::Linked;
                    link.base = entry.side;
                    link.series = entry.series;
                    let tz = entry
                        .tz
                        .unwrap_or_else(|| default_zone_name(&self.core.time.default_tz));
                    self.steps.push(Step::ImportNew(Import { link, tz }));
                }
            }
        }
        Ok(())
    }

    fn link(&mut self, c: Candidate, e: &Found, uid: &str, named: bool, entry: Entry) {
        let Candidate { mut local, side } = c;
        let t = &entry.side;
        let link = &mut local.link;
        link.uid = uid.into();
        // Named by its UID they were one before, so what differs is Nextcloud's to say. Else they
        // are alike but for an hour, which a day in Nextcloud gains.
        link.base = if named {
            Side {
                all_day: t.all_day && t.due == side.due,
                ..side.clone()
            }
        } else {
            Side {
                done: false,
                ..t.clone()
            }
        };
        let same_text =
            text_of(&side.title, &side.description) == text_of(&t.title, &t.description);
        let own = local.is_own() && (named || same_text);
        if !own {
            // What a note's opening says below its title is no change of anybody's.
            local.link.base.description.clone_from(&t.description);
        }
        local.link.made_there = own;
        let Some(here) = local.here(self.s.public_url) else {
            return;
        };
        let mut link = local.link.clone();
        link.list.clone_from(&e.list);
        link.href.clone_from(&e.href);
        link.state = State::Linked;
        let there = there_of(&entry.side);
        if let Some(pair) = self.judge(local, link, here, there, Some(entry)) {
            self.steps.push(Step::Link(pair));
        }
    }

    /// The same title at the same time; for a day without an hour, on the same day.
    fn are_equal(&self, ours: &Side, theirs: &Side) -> bool {
        let day = |due: Option<i64>| {
            let at = chrono::DateTime::from_timestamp(due?, 0)?;
            Some(at.with_timezone(&self.tz).date_naive())
        };
        ours.title.trim() == theirs.title.trim()
            && (ours.due == theirs.due || (theirs.all_day && day(ours.due) == day(theirs.due)))
    }

    fn note_seen(&mut self, e: &Found, why: Why, title: Option<&str>) {
        self.seen.push(Seen {
            href: e.href.clone(),
            list: e.list.clone(),
            etag: e.etag.clone(),
            why,
            title: title.map(str::to_owned),
        });
    }
}

fn there_of(side: &Side) -> There {
    if side.done {
        There::Done(side.clone())
    } else {
        There::Open(side.clone())
    }
}

fn fetched(e: &Found, todo: &Todo, ics: &str) -> Entry {
    Entry {
        etag: e.etag.clone(),
        side: todo.side.clone(),
        tz: todo.tz.clone(),
        ics: Some(ics.to_owned()),
        series: todo.series.clone(),
        closed_early: todo.closed_early,
        drops_rules: todo.drops_rules,
        is_owed: todo.is_behind,
        done_at: todo.done_at,
    }
}

/// A to-do that repeats is only like a reminder that does so by the same rule. One that does not
/// may be the open date of what engram repeats by itself.
fn is_like(local: &Local, todo: &Todo) -> bool {
    let Some(series) = &todo.series else {
        return true;
    };
    let rule = local.moment.as_ref().and_then(|m| m.rule.as_deref());
    let rule = rule.map(ical::without_count);
    rule.is_some_and(|(rule, count)| {
        ical::is_same_rule(&rule, &series.rule) && count == series.left
    })
}

/// A repeating reminder cannot lose its date, so Nextcloud gets it back.
fn keep_series_dated(local: &Local, here: &mut Change, there: &mut Change, base: &mut Side) {
    if here.due == Some(None)
        && let Some(m) = local.moment_or_removed()
        && m.rule.is_some()
    {
        here.due = None;
        there.due = Some(m.effective());
        base.due = m.effective();
        base.all_day = false;
    }
}

/// Whether a pair with nothing to write also has nothing to note.
fn is_settled(pair: &Pair) -> bool {
    let stored = &pair.local.link;
    let Some(entry) = &pair.there else {
        return true;
    };
    match &pair.verdict {
        // Seen while engram hides the note: to be compared once it shows it again.
        Verdict::Same if entry.side != stored.base => true,
        // Its ETag must not become the known one: the rule would be forgotten with it.
        Verdict::Same if pair.repeats => true,
        Verdict::Same => {
            // An edit of a hidden note is still to be compared.
            (stored.edited == 0 || pair.here == Here::Hidden)
                && pair.link == *stored
                && stored.etag.as_ref() == Some(&entry.etag)
        }
        _ => false,
    }
}
