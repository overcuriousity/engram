# Changelog

All notable changes are listed here, in the format of [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
Versions are CalVer (`YYYY.MMDD.N`); the release workflow turns `[Unreleased]` into the version it publishes.

## [Unreleased]

## [2026.1224.1] - 2026-12-24

### Added
- Repeating to-dos on the CalDAV server sync too, both ways: each becomes one repeating reminder. Ticking a date, in engram or in any app, moves the to-do on to the next one, so the server keeps no list of ticked dates; deleting it ends the series. The BOOX calendar drops the rule when it ticks a date, and engram puts it back. An account that is already connected lists the repeating to-dos under Settings → CalDAV reminders and brings them in after **Start**; everything else keeps syncing meanwhile. To-dos that repeat in a way engram cannot follow, such as hourly, stay untouched and are named there. [docs/api.md](docs/api.md#caldav-reminders)

### Changed
- "Nextcloud reminders" in Settings is now "CalDAV reminders", and its messages speak of the server. It always used standard CalDAV; besides Nextcloud, other CalDAV servers should work but have not been tried. Accounts and lists already set up stay. [docs/api.md](docs/api.md#caldav-reminders)

## [2026.1224.0] - 2026-12-24

### Added
- Reminders sync with Nextcloud's to-dos, both ways. Each person connects in Settings → Nextcloud reminders with an app password, ticks the lists, sees what would be added and presses Start. A to-do becomes a note; engram's open reminders go to one list you choose, with an alarm at the due time. When a pass would delete much at once, and after a restored backup, the sync waits for your answer. Appointments and repeating to-dos made in Nextcloud are not synced. [docs/api.md](docs/api.md#caldav-reminders)

### Changed
- When upkeep finds that two notes say the same, it hides the one whose reminder is already done, if the other holds every number and command in it. Opening that reminder again brings the note back.

### Fixed
- A base first made by an older version and updated since read some columns from the wrong place. A source's recorded details came back empty: its time zone, its language, the note given with it, "not a reminder". The next step that recorded something about the source then stored it without them. Affected are bases first made by a version before 2026.1010.0, from the update to 2026.1113.0 on. On bases from before 2026.904.0 updated straight to 2026.1113.0 or later, the marks for a retired and a trashed artifact were mixed up as well. Every column is now read by its name. Details already overwritten do not come back; those not yet overwritten are read again.

## [2026.1223.0] - 2026-12-23

### Changed
- The Android app is easier to read and to press. Type is 2 sp larger on every screen, and 2 sp larger again on paper, so nothing is set below 14 sp, or 16 sp on paper. Every button is a box with a border instead of a bare word, the pills are gone, and deleting is marked. A chosen chip takes the accent, not a stock lavender. On paper a disabled button stays readable. The open tab is filled and marked from above, and a reminder's title may take two lines.

### Security
- `ammonia` 4.2.7, which cleans the HTML engram shows, closes RUSTSEC-2026-0716. engram does not name the `set` tag it concerns among those it adds.

## [2026.1221.1] - 2026-12-21

### Added
- `[infer.rerank].scores`: `"logit"` (the default) or `"probability"`, for a reranker that answers 0 to 1, such as Qwen3-Reranker on llama.cpp. Probabilities are converted to log-odds before the relevance cliff is read; unconverted, the cliff fell too early and ask packed too few notes.

### Fixed
- A reranker served by text-embeddings-inference (`style = "tei"`) is asked for raw scores. By default it answers with a sigmoid applied, which moved the relevance cliff.

## [2026.1219.4] - 2026-12-19

### Fixed
- The BOOX calendar showed nothing from engram's calendar: it syncs only by `sync-collection` (RFC 6578), which engram refused. engram now answers it, with a sync token that says what changed and what left since the last sync.

## [2026.1219.3] - 2026-12-19

### Added
- Paper mode in the Android app, for e-ink: Settings → Theme → Paper, on by default on a BOOX (Onyx) device. Black on white with no translucent fills, muted text at 7:1, outlined cards, no ripples, overscroll stretch or screen fades, a static "Working…" in place of moving bars, download progress at most once a second, Ask's answer redrawn at most every 700 ms or at a paragraph's end, and the two small type sizes 2 sp larger.

## [2026.1219.1] - 2026-12-19

### Added
- A calendar app can show engram's reminders and dates: CalDAV at `/dav/` (found from `/.well-known/caldav`), with an API token as the password. Open reminders are to-dos due at their time, or at the snooze end; dates are events. Ticking a to-do done in the calendar completes the reminder, and unticking it reopens it; nothing else is written. Apps that only subscribe get the same calendar at `/dav/engram.ics`. Settings shows the address under Devices.
- Pair the app shows the pairing link as a button, "Open in the app", for the device the page is open on: a tablet without a camera pairs by tapping it in its own browser.

### Fixed
- The Android app no longer ends while pairing on a device without a usable camera. With no camera, the camera permission refused, or a camera that does not start, the Pair screen says to open the pairing page in this device's browser and tap the link, above the paste field. A device with only a front camera scans with that.

## [2026.1129.2] - 2026-11-29

### Added
- `engram --replay-searches --user SUBJECT` replays the searches you opened, confirmed or had cited under plain retrieval with the reranker, under the live ranking, and under the live ranking less one mechanism each (recency, priming, the sitting, trails, the per-source cap). It prints recall@10, MRR and where the answers landed for each, the searches placed better and worse with an exact sign test, and the recorded use by month. It changes nothing and runs beside the server; `--json` for JSON.
- The base audits its own rewrites. While it is quiet it reads merges, condensed and promoted notes, rescues and anything stored unchecked against what they were written from, twice, and takes back the ones that do not pass: the journal row says "audit: the rewrite no longer passes its check". Each is read once per judge and wording of the check, so a new decision model reads them all again. A rewrite with no journal row to undo it by is kept and flagged `unfaithful`. `evolve.audit_per_run` (5); the counts are in the sweep history as `audit`.
- Keep as written: `PATCH /api/v1/artifacts/{id}` with `protected: true` marks a note the base then never condenses, merges away, supersedes, retires or buries on its own; a pair that would have hidden it is left with the reason `protected`, and a marked passage stays in results beside the rewrite of its window. The artifact carries `protected`.
- A freeze switch: `POST /api/v1/freeze` with `{ "frozen": true }` stops every change the base makes on its own, and `GET /api/v1/status` says `frozen`. Sure decisions wait and are carried out once it is cleared; capture, search, ask, recording and undos on retrieval evidence go on.
- Insights opens with one line: something is failing, frozen, suspended, or working on its own. Freeze and Resume are beside it.
- Insights says what the audit did in the last day ("Checked 12 rewrites, took back 1"), the journal says which acts the base's own check took back, and the sweep history words the audit's counts.
- Keep as written is a toggle on a note's page, with its mark under the text.
- A note's page says how many answers cited it and when last, and a promoted rewrite says when it was rewritten and how often its passages had been opened by then (#80).
- A condensed note says a model shortened it, and its earlier versions can be read where they are listed.

### Changed
- Background judgement has two bands: from a question's line the base acts, below it it leaves, and nobody is asked. A sure pick whose swapped read disagreed is left. A sure pick on a pair that may not be acted on alone, or a duplicate nothing can write, is left and the pair stays pending.
- A line moves from undos and near misses: more than `undo_target` of what was acted on undone raises it a step; under half of that, with a read left less than a step under the line, lowers it. `ask_at` stays as a plain lower cut-off for decisions, search labels and the pursuit gate, and nothing moves it.
- Burials act alone from 0.90 (`reap_worth`, before 0.99): a burial keeps the text in the graveyard, is journaled with its undo, and evidence exhumes it.
- A rescue that cannot be written is refused and nothing is asked; the note stays retired and unburied.
- Existing bases are rewritten at start: a question nobody answered is left and its subject judged afresh; one you answered counts as an act that was carried out. A note you once called valuable is still never buried.
- The replay reports "would act · leave" and suggests an act line only.
- The idle pass adopts a ranking change only on an exact sign test: the searches it placed better against those it placed worse, at 0.05 divided by the number of candidates the pass scored. The same question asked several times counts once. Before, two net better searches were enough, with no correction for the twenty-odd candidates tried. Taking a change back is as easy as before.
- `config.example.toml` carries a filled-in `[infer.rerank]` block and the README the one command that serves it. Starting without a reranker is logged as a warning that says what is lost.
- Condensing rewrites only text a model wrote and nobody has edited. Before, the note typed beside a capture and a rewrite a person had edited could be shortened in place.
- A note flagged `unfaithful` says "failed the check against its sources" on its page. A merge says "Written by a model from N artifacts"; a rescue says it was rescued before its sources were buried, and no longer lists the job's name as a question that was asked.
- The browser no longer reads device memory, the battery or the number of audio outputs (#136). The phone still sends them, so `recommend.weights.power` and `environment` stay; a browser's device is told apart without its memory, so what was learned on one starts again.

### Removed
- The `Details` disclosure on the offer card, with the raw bundle and the contribution numbers (#136).
- The Unsure list: its block on Insights, `GET /api/v1/unsure`, `POST /api/v1/unsure/{id}/answer` and `/again`, `unsure` in `GET /api/v1/status` and in `engram status`, and `decide.ask_open_max` and `decide.ask_lapse_days`. A config that still sets the two keys loads; they are ignored.
- `evolve.autonomous`. The base always curates itself; Freeze on Insights is the one way to stop it. A config that still sets the key loads and logs that it is no longer read.

## [2026.1129.1] - 2026-11-29

### Changed
- A note that asks to be reminded but names no time is kept as an undated reminder, and the due band asks for the date. So is one whose only date has already passed. Before, only `engram -r` did this; otherwise the request was filed as a plain note.

## [2026.1129.0] - 2026-11-29

### Added
- `scripts/probe-decide.sh` measures a decision endpoint.
- Insights shows what the base is unsure about, with a button per answer. Nothing produces these rows yet.
- Decide: a typed question answered from the notes that bear on it, with each note's own reading. Judging a decision confirms the notes that agree and sends the ones against to the pair judge. `POST /api/v1/decide`, `/decide/stream`, `/decisions/{id}/verdict`; thresholds under `[decide]`. In the web UI beside Search and Ask (Alt+Enter). Also the MCP tool decide and engram -d. Not on the Android app, which runs no decision model.
- The Decide form: Decide runs at once as yes or no; a toggle beside it opens the answer's shape, and that row has its own Decide. Options are one line each, the name and what it means. A rating runs from 1 to N (2 to 10), with an optional label for each end, and is sent as a score.
- The base looks at more of itself: pairs down to 0.70 similarity are judged for contradictions and replacements, and nothing below the review line is acted on without you. Notes from before are read while the base is quiet. Recorded searches are labelled by the decision model, shown beside your own verdicts on Insights.
- The lines at which the base acts or asks move with what you undo and answer; Insights shows each line and why it moved.
- Trails: a note keeps the searches and questions it was confirmed to answer, and a later query that reads like one finds the note, with "found before for a similar query" beside it; the words themselves are not shown, since another member may have typed them. `[trails]` in the config; `weight` is moved by the idle pass.
- The deep look: while the base is quiet, the decision model asks about notes further down for searches, questions and decisions that found nothing. What it finds closes the gap and becomes a trail. `decide.deep_max`; Insights counts the looks.
- Decide weighs the closest notes when none clears the line, and says "from loose matches"; `weak` in the API. Its line tunes itself from your verdicts and from a second reading while the base is quiet. `decide.weak_take`.

### Changed
- The model's labels count toward ranking sweeps unless your verdicts or their own selectivity show them bad. Before, they counted only after thirty judged searches.
- **`[infer.decide]` is required.** engram needs a decision model (System One, `POST {base_url}/systemone`); a config without the block is refused at start. Copy it from `config.example.toml`.
- engram follows the overcuriousity dev manifest v2026.11.1, profile everyday; deviations are listed in `AGENTS.md`.
- Pages, the extension panel and the READMEs say less: labels and short glosses only.
- The interface uses the manifest's tokens, Atkinson Hyperlegible Next and Lucide icons; theme and text size are stored per user.
- The top bar and phone tab bar are the kit's; prose pages are one centred column of at most 46rem.
- The queue, the idle line and the due band update over server-sent events instead of polling.
- Deleting an artifact moves it to Trash, with Undo; Trash is emptied after 30 days. `DELETE /api/v1/artifacts/{id}` trashes, `POST /api/v1/artifacts/{id}/restore` restores.
- Revoking a token acts at once, with Undo for 30 days.
- Purging recorded searches and deleting a source need their name typed.
- The extension panel takes its palette and fonts from the server's own token file.
- Duplicates, links and burials are judged by the decision model, not a chat model. A judgement it is sure of is carried out, one it is torn on is asked on Insights under "Unsure", the rest are left. Merges and rescues are still written by the chat model, each as its own unit after a decision asked for it.
- A link shows its kind ("An example of this", "Another way to do this") instead of a written sentence. Burials are no longer explained by a reason.
- Defaults raised: `consolidate.max_dedupe_per_tick` 20, `associate.judge_per_sweep` 30, `reap.max_judged_per_run` 50.
- Every note is read once by the decision model: its kind, whether it records a decision, whether it will go out of date, whether it stands alone. Verbatim passages get a category this way. A category you set is never overwritten.
- The chat model no longer categorises, pins or links at capture; it writes. Reminders are still read by it, when two quick questions say there may be one.
- Background rewrites (merge, rescue, condense, generate, capture synthesis) are checked against their originals and refused when they drop or add something.
- A pursuit is written only when its sources hold the answer; a used passage that already stands alone is not rewritten.
- An Unsure row lapses 30 days after it was shown, not after it was decided. A row whose notes changed or were settled elsewhere is closed and asked again. A late press goes back to Insights, which says what became of it.
- A burial or a rescue the base is sure of waits while `[reap]` is off or `evolve.autonomous` is below `full`. Your own answers are never held.
- A rescue that could not be written is put to you under Unsure. A merge, a rescue or a condensation whose check the decision model will not answer is not written.
- A pair handed over from a neighbour shown at capture never merges or replaces without you.
- A note is read again when its text changes, not each time it is embedded. A note the model said does not answer a gap is not put to that gap again until the note, the gap's words, the model or the line changes.
- `consolidate.scan_min` below 0.70 is refused at start.
- `--replay-decisions` logs to stderr, ends at the first call the endpoint does not answer and then exits 1 with what it had.
- What is due, the offer and the idle line stay under the box at every width; the third column on very wide windows is gone.
- A snooze that ends before a reminder is due only hides it: the due time and its pushes stay, and a snooze no longer brings a reminder forward.
- Ticking off a recurring reminder late arms the next occurrence after now, not the one after its own date.
- A repetition that can never come round from its date (`FREQ=DAILY;INTERVAL=7;BYDAY=TU` on a Wednesday) is refused by hand and over the API; read from a note, it is a single reminder.
- Every API error is `{"error": …}`, also for an unknown route, a body that is not JSON and a refused method. `GET /consolidation/stale` answers `{ items, next }`. `GET` and `PATCH /artifacts/{id}` answer `404` for an artifact in Trash.
- Within a class of work the queue serves users in turn, so one user's import does not hold another's capture.
- A link pasted alone into the web box is read as a page, as the API and the CLI read it. A link keeps the zone it was captured in.
- A source with no name is deleted with one confirmation; a named one still needs its name typed.
- `[capture] pdf_timeout_secs` (600): a PDF that does not extract in that time is parked as failed.
- A list key (`server.trusted_proxies`, `auth.oidc.allowed_subs`, …) can be set from the environment, comma-separated.
- `engram --config …` is the server whatever is on stdin. The CLI gives up on a host that does not answer after ten seconds.
- `install.sh --system` and `--prefix` work without `--archive`.
- Both llama crates are pinned at 0.1.156 again.
- Android: app data is left out of Android's backup and device transfer; a new phone pairs again.
- The release commits the stamped changelog to master, so each release's notes are its own.

### Removed
- `auth.oidc.redirect_url`: derived from `server.public_url`. A config that still sets it is refused.
- `auth.oidc.allowed_emails`: admission is by subject or group. A config that still sets it is refused.
- `--i-know-this-is-insecure`: local auth binds to loopback only; put a proxy in front.
- The bookmarklet. iOS uses the Shortcut.
- Native `confirm()` dialogs, inline scripts, inline styles and handlers.

### Fixed
- Reprocessing a note keeps the reminders a person set, snoozed or completed, and forgets the old reading in one step or not at all.
- Capturing text that sits in Trash takes it out again; text whose artifacts were purged is read again. Neither answers "already stored" with nothing to find.
- "Remind me" sent again on stored text is read against the day it was asked. A recurring reminder whose stated start is past keeps its hour and weekday. A forced reminder whose reply was cut off is filed undated.
- Ticking off a recurrence can no longer end the series with nothing armed.
- A page that declares its charset in a `<meta>` tag is read in it. A held link that was filled is recognised as the page it holds.
- A failed action in the pane says so and keeps what was typed. Keys pressed in a dropdown stay in the dropdown. The shortcuts dialog lists `s` and `r`.
- An artifact in Trash is out of the artifact page, the source page's bands and edits. A note with no title is named by its own words where two notes disagree.
- A browser that was disconnected refetches the queue, the idle line and the due band when it comes back.
- The web Ask stream and the MCP tools no longer pass internal error text to the client.
- The nginx example leaves every stream unbuffered, and each stream says so itself.
- `--delete-user` names the files it could not remove. The secret-in-config warning reads the parsed file, not its text.
- A PDF that never finishes extracting no longer holds a worker.
- A restart no longer strands a queued unit, a panic no longer takes a worker with it, and a unit re-armed mid-run keeps its place.
- Undoing a merge returns its reminders. The base does not put old text over a person's later edit, and does not take back what a person decided.
- Each paired device keeps its own push registration. A capture stops reading as partial once its last chunk embeds.
- Search, Ask and the three vector stores apply the same filters; a streamed search or answer stops when its reader goes.
- `--verify-stores` only looks. Deleting recorded searches is one transaction and takes the wording derived from them.
- The CLI sends a text file of any extension as text; prose that opens like an image header is captured as prose.
- Android: a capture is copied off the main thread, survives a rotation and says when it failed; a model that finished downloading is verified, not fetched again; notifications are asked for where a reminder is shown; the contained core gets the patched PDF reader and keeps its endpoint key out of storage.
- Extension: context-menu work goes to the panel of its own window; host access is asked after a navigation as well as a tab switch.

### Security
- **All API tokens from before this version stop working.** Tokens are now `engram_<id>.<secret>`; the upgrade deletes the old ones and logs how many. Mint new tokens in Settings and pair the extension, the phone and MCP clients again.
- **Everyone is signed out once.** Sessions move to tower-sessions in the control database; the cookie is `__Host-engram-session` (HttpOnly, Secure, SameSite=Lax), or `engram-session` over allowed plain http. Deleting a user signs every browser out.
- New `[server]` keys: `public_url` (required unless `bind` is loopback), `trusted_proxies`, `allow_plain_http`. Secrets may come from `ENGRAM__…_FILE` or a `file://` value.
- Every HTML response carries a strict CSP, `nosniff`, a referrer policy, COOP and, over https, HSTS; a foreign `Host` gets 421.
- Cookie-authenticated writes must come from this origin. Sign-in and pairing are limited to 10 a minute per client, `/api/v1` and `/mcp` to 600.
- OIDC users are bound to the issuer that first signed them in. With OIDC, `/mcp` accepts IdP access tokens and serves `/.well-known/oauth-protected-resource`.
- `Authorization`, `Cookie` and `Set-Cookie` are redacted from traces.
- `cargo-deny` replaces `cargo-audit`; the advisory ignores and their reasons are in `deny.toml`.
- Under OIDC a fetched link cannot reach the server's own network; `[capture] fetch_private` opens it.
- An OIDC callback is honoured only in the browser that began the login. A subject taken off the allow-list is out at the next request.
- A bearer token cannot mint or bring back another credential. Sign-in attempts meet one ceiling across every address.
- Written content cannot borrow the app's classes. The Android app offers a pairing link with its origin and never claims one unasked; it refuses a shared `file:` path.
