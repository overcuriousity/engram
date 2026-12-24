-- The whole database, in one place.
--
-- One statement of what the schema is, rather than a chain of diffs describing
-- how it came to be. Every database is created from nothing by this file.
--
-- Applied on every connect, which is why every object is IF NOT EXISTS. It
-- creates what is missing and leaves what is there alone; it does not alter an
-- existing table. Changing a column means changing it here and recreating the
-- database.

-- ── Corpora ──────────────────────────────────────────────────────────────────
-- A captured source in full. The raw text is kept verbatim and forever: every
-- artifact is a claim about a passage of it, and a claim whose source is gone
-- cannot be checked.
CREATE TABLE IF NOT EXISTS corpora (
  id              TEXT PRIMARY KEY,
  raw_text        TEXT NOT NULL,
  origin          TEXT NOT NULL,
  title_hint      TEXT,
  content_hash    TEXT NOT NULL UNIQUE,
  status          TEXT NOT NULL,
  created_at      INTEGER NOT NULL,
  updated_at      INTEGER NOT NULL,
  -- Fraction of the corpus that reached an artifact. A window the synthesizer
  -- never managed leaves a hole, and this is how the hole stays visible.
  coverage        REAL,
  -- Bottom-k shingle hashes of raw_text, for near-duplicate detection.
  shingles        TEXT,
  near_dupe_of    TEXT,
  near_dupe_score REAL,
  -- Where this text was read, when it was read somewhere. `origin` is the
  -- channel it arrived through and this is the location it came from; one
  -- column cannot be both without losing the channel.
  source_url      TEXT,
  restored_at     INTEGER,
  -- Set when the last reminder read out of this note was completed. The note
  -- stays: it is still searchable, still on its day page, still the corpus its
  -- artifacts belong to. What it stops being is a *recent capture* and a
  -- competitor in the ranked half of a result list. NULL is the ordinary
  -- state, and `undone` writes NULL back.
  retired_at      INTEGER,
  -- When the reconcile sweep read this capture's uncovered lines again without
  -- being asked. NULL until it has; it does so once.
  auto_reread_at  INTEGER,
  -- What a door knew about the capture beyond the text: a note, file facts,
  -- EXIF. Namespaced JSON, '{}' when nothing was recorded.
  metadata        TEXT NOT NULL DEFAULT '{}'
);

-- The bytes an image corpus was captured from. `bytes` is the upload exactly
-- as it arrived — the verbatim source, as `raw_text` is for a paste — and
-- `preview` is the one derived copy: orientation applied, downscaled, JPEG.
CREATE TABLE IF NOT EXISTS attachments (
  id         INTEGER PRIMARY KEY,
  corpus_id  TEXT    NOT NULL REFERENCES corpora(id) ON DELETE CASCADE,
  kind       TEXT    NOT NULL,
  mime       TEXT    NOT NULL,
  filename   TEXT,
  bytes      BLOB    NOT NULL,
  preview    BLOB    NOT NULL,
  width      INTEGER,
  height     INTEGER,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS attachments_corpus ON attachments(corpus_id);
CREATE INDEX IF NOT EXISTS idx_corpora_status  ON corpora(status);
CREATE INDEX IF NOT EXISTS idx_corpora_created ON corpora(created_at DESC);

-- ── Artifacts ────────────────────────────────────────────────────────────────
-- One atomic piece of knowledge, rewritten to stand alone. Superseding hides
-- an artifact and names its replacement; a captured artifact's text is never
-- rewritten in place. The dedupe pass may write a *new* artifact out of several
-- others — see `provenance` and `artifact_sources` — but it never edits one,
-- and the artifacts it was written from stay stored and one write from active.
CREATE TABLE IF NOT EXISTS artifacts (
  id               TEXT PRIMARY KEY,
  -- NULL for a merged artifact, which belongs to no single corpus. Claiming a
  -- corpus it did not come from would put the wrong lines beside it in the
  -- detail pane, which is the one dishonesty merging must not commit.
  corpus_id        TEXT REFERENCES corpora(id) ON DELETE CASCADE,
  -- 'passage' | 'captured' | 'merged' | 'synthesized'. The discriminator every
  -- consumer branches on, rather
  -- than `corpus_id IS NULL`: a null is an absence, and the failure modes
  -- merging can produce want to hang off an assertion.
  provenance       TEXT NOT NULL DEFAULT 'captured',
  -- How many captured roots a merge was written from — the number of
  -- `artifact_sources` rows it started with, not the number of arguments it was
  -- called with, which for a merge of a merge is fewer. Compared against the
  -- surviving rows to notice a source that has since been deleted; without it
  -- "lost a source" cannot be told from "only ever had two".
  source_count     INTEGER NOT NULL DEFAULT 0,
  -- Set in the same UPDATE that changes status/superseded_by, cleared once the
  -- payload write is acknowledged. The lifecycle repair reads this instead of
  -- scanning, so its cost is the open writes rather than the set of hidden
  -- artifacts — which merging makes grow without bound.
  lifecycle_dirty  INTEGER NOT NULL DEFAULT 0,
  ordinal          INTEGER NOT NULL,
  text             TEXT NOT NULL,
  -- Line range in the corpus this came from, as JSON.
  corpus_span      TEXT,
  title            TEXT,
  category         TEXT,
  tags             TEXT NOT NULL DEFAULT '[]',
  embed_state      TEXT NOT NULL DEFAULT 'pending',
  embed_model      TEXT,
  created_at       INTEGER NOT NULL,
  -- Bumped on every edit. An embed job carries the revision it read, so a
  -- chunk edited mid-embed is not reported as indexed.
  embed_rev        INTEGER NOT NULL DEFAULT 0,
  -- Bumped in the same UPDATE that bumps `embed_rev`. Unrelated to
  -- recommendation, and the one question the base could not previously answer
  -- about itself: when did this artifact last change. `created_at` answers when
  -- it arrived, and `last_verified_at` answers when someone vouched for it;
  -- neither says whether the text on screen is the text that was captured.
  updated_at       INTEGER NOT NULL DEFAULT 0,
  -- Which window of the corpus produced it. Artifacts are replaced per
  -- window, so a retry of one window cannot disturb the others.
  segment_idx      INTEGER,
  -- What verification could not vouch for, and why.
  flags            TEXT,
  flag_detail      TEXT,
  superseded_by    TEXT,
  caveats          TEXT NOT NULL DEFAULT '[]',
  status           TEXT NOT NULL DEFAULT 'active',
  last_verified_at INTEGER,
  activation       REAL    NOT NULL DEFAULT 1.0,
  -- Current accessibility above is raised by being captured, retrieved,
  -- opened and confirmed; read through the same lazy decay as a link's
  -- weight. In SQLite rather than the vector payload because the query path
  -- already needs one SQLite read for links, and the same read returns this
  -- — one crossing.
  activated_at     INTEGER NOT NULL DEFAULT 0,
  -- For a synthesized artifact: the questions it was written for, JSON list.
  cues             TEXT    NOT NULL DEFAULT '[]',
  -- When this artifact left `active` (deprecate or supersede), cleared on the
  -- way back. The reap sweep's age rule reads this; NULL on a retired row
  -- means "never stamped" and the sweep stamps it fresh before judging.
  retired_at       INTEGER,
  -- When the reap sweep wiped this row's text into `graveyard`. A stub row —
  -- links intact, text gone — never a candidate again.
  reaped_at        INTEGER,
  -- In Trash since then; `trashed_from` is the status it goes back to.
  trashed_at       INTEGER,
  trashed_from     TEXT,
  -- Who set `category`: 'person' | 'reading' | 'writer'; NULL on older rows. A
  -- reading fills only a null category nobody cleared.
  category_by      TEXT,
  -- A person's "keep as written": the base never rewrites, merges, supersedes,
  -- retires or buries this row on its own.
  protected        INTEGER NOT NULL DEFAULT 0,
  -- The judge and check versions the self-audit last passed this row's text
  -- under; NULL is never audited. See `jobs::audit`.
  audited_era      TEXT
);
CREATE INDEX IF NOT EXISTS idx_artifacts_corpus     ON artifacts(corpus_id, ordinal);
CREATE INDEX IF NOT EXISTS idx_artifacts_embed      ON artifacts(embed_state);
CREATE INDEX IF NOT EXISTS idx_artifacts_window     ON artifacts(corpus_id, segment_idx);
CREATE INDEX IF NOT EXISTS idx_artifacts_superseded ON artifacts(superseded_by);
CREATE INDEX IF NOT EXISTS idx_artifacts_status     ON artifacts(status);
-- Partial: the repair's work list is the open writes, which is almost always
-- empty. A full index on a column that is 0 for every row but a handful would
-- be paid for on every lifecycle write and read nothing back.
CREATE INDEX IF NOT EXISTS idx_artifacts_dirty      ON artifacts(lifecycle_dirty) WHERE lifecycle_dirty = 1;
CREATE INDEX IF NOT EXISTS idx_artifacts_provenance ON artifacts(provenance);

-- What the decision model read off a note once it was embedded: its kind, a
-- pin, a shelf life, whether it stands alone. The newest answer per question;
-- a reading is not a decision, so it is never banded or put to a person.
CREATE TABLE IF NOT EXISTS artifact_readings (
  artifact_id TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
  question_id TEXT NOT NULL,
  question_version INTEGER NOT NULL,
  answer TEXT NOT NULL,
  model TEXT NOT NULL,
  at INTEGER NOT NULL,
  PRIMARY KEY (artifact_id, question_id)
);

-- The reader's last visit to a note: the text it saw, what it asked, how it
-- went. Readings of that text stand through a re-embed; a note that could not
-- be read is left alone until its text, the questions or — for 'rejected' —
-- the hour changes.
CREATE TABLE IF NOT EXISTS artifact_reads (
  artifact_id TEXT NOT NULL PRIMARY KEY REFERENCES artifacts(id) ON DELETE CASCADE,
  -- Of the title and the text, the two things a reading is of.
  text_hash   TEXT NOT NULL,
  -- Question id to version, as JSON: a new version is a new visit.
  asked       TEXT NOT NULL,
  -- The tokens the note had to fit in. 'no_room' stands while this is the same.
  room        INTEGER NOT NULL,
  -- 'read' | 'no_room' | 'rejected'
  visit       TEXT NOT NULL,
  -- Rejected visits in a row; the wait doubles with each.
  tries       INTEGER NOT NULL DEFAULT 0,
  retry_at    INTEGER NOT NULL DEFAULT 0,
  at          INTEGER NOT NULL
);

-- ── Lineage ──────────────────────────────────────────────────────────────────
-- What a merged artifact is made of, as resolved captured roots rather than as
-- parent edges. `root_id` always names source text — `captured` or `note`, the
-- test in `roots_of` being `!is_model_written()` rather than one literal — so
-- a re-merge reads the leaves in one query and is never written from text a
-- model produced — which is what keeps information loss one generation deep
-- however many times a group is merged. That sentence is about *merging*: a
-- `synthesized` artifact may be written from another synthesized one, and then
-- `root_id` still names source text while `via_id` names the intermediate.
--
-- The closure duplicates what edges would imply. That is the trade: the fan-in
-- cap bounds how much, and it buys a hot-path read with no recursive CTE.
CREATE TABLE IF NOT EXISTS artifact_sources (
  child_id   TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
  root_id    TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
  -- The direct parent through which root_id entered this child; equal to
  -- root_id for a first-generation merge. Rendering only. SET NULL rather than
  -- CASCADE because a deleted intermediate does not invalidate the root.
  via_id     TEXT REFERENCES artifacts(id) ON DELETE SET NULL,
  created_at INTEGER NOT NULL,
  -- Set when an operator explicitly restored this root out of the merge. The
  -- unfinished-merge repair must never hide such a root again; a *new* merge
  -- decision writes fresh rows with 0, which is new evidence rather than a
  -- repair of old state.
  restored   INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (child_id, root_id)
);
CREATE INDEX IF NOT EXISTS idx_sources_root ON artifact_sources(root_id);

-- ── Segments ─────────────────────────────────────────────────────────────────
-- The windows a corpus was split into for synthesis. One window is one
-- inference call and one queue unit, so these rows say what the units are and
-- which of them have resolved; the attempt count and the backoff belong to the
-- job, not here.
CREATE TABLE IF NOT EXISTS segments (
  corpus_id  TEXT    NOT NULL REFERENCES corpora(id) ON DELETE CASCADE,
  idx        INTEGER NOT NULL,
  -- Where the window came from. Used to render an artifact's source, and only
  -- for that: it cannot reproduce the window, because the splitter cuts inside
  -- a line when a corpus has no line boundaries.
  start_line INTEGER NOT NULL,
  end_line   INTEGER NOT NULL,
  -- The window itself, as the splitter produced it. Authoritative.
  text       TEXT    NOT NULL DEFAULT '',
  -- How many leading lines of `text` come from outside start_line..end_line:
  -- the heading the splitter carries into a window that continues a section.
  -- An offset measured inside the window is that much too high without it.
  carry_lines INTEGER NOT NULL DEFAULT 0,
  state      TEXT    NOT NULL DEFAULT 'pending',  -- pending | done | failed | verbatim
  -- Set when this window is being read again to pick up lines the first read
  -- missed, and cleared once the window reaches `done`. It is what tells
  -- `window::write_segment_artifacts` to append rather than replace: see there
  -- for why the two reasons to re-run a window want opposite answers.
  keep_artifacts INTEGER NOT NULL DEFAULT 0,
  -- Set when an operator undid this window's promotion. The passages keep the
  -- activation that earned the promotion in the first place, so `verbatim`
  -- alone would let the very next open promote it again and undo the undo.
  -- Cleared when the window is re-split: that is a different window.
  no_promote INTEGER NOT NULL DEFAULT 0,
  -- Dead since 2026-08-13. A window is its own queue unit now, so `jobs.attempts`
  -- is the count that governs its backoff and its settling, and two counters for
  -- one thing is exactly what made the incident behind that change so hard to
  -- read. Left in place because `migrate` cannot drop a column; remove it
  -- whenever the database is next recreated, and do not start writing to it.
  attempts   INTEGER NOT NULL DEFAULT 0,
  last_error TEXT,
  PRIMARY KEY (corpus_id, idx)
);
CREATE INDEX IF NOT EXISTS idx_segments_state ON segments(corpus_id, state);

-- ── Jobs ─────────────────────────────────────────────────────────────────────
-- The work queue. There is no terminal state: attempts past the maximum only
-- widen the backoff, because an endpoint that was loading a model says nothing
-- about the work.

-- One row per completed run of a periodic unit: what the memory did while
-- nobody was looking.
--
-- There is no "night" to group these by. Units that reschedule themselves on
-- their own periods do not line up into one cycle, and inventing a cycle
-- identity to group them by would be inventing it. What Ops shows instead is
-- the last day, and under it this history -- which is the thing a single
-- overwritten summary could never give: whether a sweep started going wrong
-- yesterday or has been going wrong for a week.
CREATE TABLE IF NOT EXISTS sweep_runs (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  stage      TEXT NOT NULL,
  started_at INTEGER NOT NULL,
  ended_at   INTEGER NOT NULL,
  -- 'ok' | 'failed'. A sweep that failed is exactly the run an operator needs
  -- to see, so it is recorded like any other rather than only logged.
  outcome    TEXT NOT NULL,
  -- What it did, JSON: the counts each sweep already returns.
  detail     TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX IF NOT EXISTS idx_sweep_runs_at ON sweep_runs(started_at DESC);

-- ── Consolidation ────────────────────────────────────────────────────────────
-- Two artifacts that may say the same thing differently. The only question a
-- person is ever asked.
CREATE TABLE IF NOT EXISTS artifact_pairs (
  id             INTEGER PRIMARY KEY AUTOINCREMENT,
  a_id           TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
  b_id           TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
  score          REAL NOT NULL,
  state          TEXT NOT NULL DEFAULT 'pending',
  detail         TEXT,
  created_at     INTEGER NOT NULL,
  judge_attempts INTEGER NOT NULL DEFAULT 0,
  -- Of those attempts, the ones the endpoint answered and the answer could not
  -- be read. Counted apart from `judge_attempts` because only this half says
  -- anything about the pair: a call an outage ate says something about the
  -- endpoint, and shelving a pair for that would empty the review queue every
  -- time the model is down.
  judge_unreadable INTEGER NOT NULL DEFAULT 0,
  obsolete_id    TEXT REFERENCES artifacts(id),
  -- Which merged artifact answered this pair, when the settlement was an
  -- applied merge. The stranded-merge reap reopens pairs by it.
  merged_into    TEXT,
  -- Who settled this pair: 'model' or 'operator'. NULL for a row still open,
  -- and for the rows a base carried before this column existed — an absence,
  -- honestly, rather than a guess.
  --
  -- Reconstructing it was impossible before: `dismiss_pair_ui` passes no detail
  -- and so nulls it, while `apply_supersede_ui` carries the judge's through, so
  -- the only trace of a person's decision was which string survived. For a
  -- subsystem whose defence is that every decision is reversible and
  -- reviewable, who decided is not something to infer.
  decided_by     TEXT,
  -- An operator pressed Synthese: they judged that these two cover the same
  -- ground, and only the writing is left. A column and not a `state`, because
  -- `state` records what the judge found and this records what a person
  -- decided to do about it — two facts about one pair, and storing the second
  -- on top of the first would lose the finding that put it on the queue.
  synthesis_asked INTEGER NOT NULL DEFAULT 0,
  -- Who asked for the writing: 'model' (a decision) or 'operator'. NULL on rows
  -- asked before the column, which were all a person's press.
  synthesis_by   TEXT,
  -- Which net filed the pair, when it is not one that may act alone: 'wide'
  -- (similarity alone, or below the review line) or 'decide' (a judged decision
  -- queued it). NULL: containment or one shared document at the review line,
  -- or a link.
  net            TEXT,
  -- When a pending row's members were last rewritten (a merge, a supersession).
  -- A decision logged before it was made about other notes and no longer counts.
  moved_at       INTEGER,
  UNIQUE(a_id, b_id)
);
CREATE INDEX IF NOT EXISTS idx_pairs_state ON artifact_pairs(state, created_at DESC);

-- ── Relevance feedback ───────────────────────────────────────────────────────
-- A search, its query vector, and what came back — so a judgement made later
-- can be scored against the ranking that produced it.
CREATE TABLE IF NOT EXISTS search_events (
  id          TEXT PRIMARY KEY,
  query       TEXT NOT NULL,
  door        TEXT NOT NULL,
  -- Who searched, where the door knows. Coalescing needs it: a typing burst
  -- belongs to one person, and folding keyed on the door alone let one
  -- operator's half-typed query swallow another's finished one.
  scope       TEXT,
  filters     TEXT NOT NULL DEFAULT '{}',
  query_vec   BLOB NOT NULL,
  vec_dim     INTEGER NOT NULL,
  embed_model TEXT NOT NULL,
  created_at  INTEGER NOT NULL,
  judged_at   INTEGER,
  verdict     TEXT,
  expect_id   TEXT,
  -- Who gave the verdict: `confirm` from the bar under an opened result or the
  -- gap button on the rail, NULL from the judge deck. A `confirm` with no
  -- verdict is a person having said "not this one" — the search stays pending
  -- and the column records that the answer came from the moment rather than
  -- from the deck. A third value, `dwell`, was written by a read long enough
  -- to count as a hit on its own; that is gone, and rows still carrying it are
  -- verdicts nobody gave out loud.
  judged_by   TEXT,
  -- When a result from this search was opened. Freezes the pool: a rewording
  -- after an open starts its own event rather than folding into the list the
  -- person actually read.
  opened_at   INTEGER,
  skips       INTEGER NOT NULL DEFAULT 0,
  -- Set when the operator says a `gap` search has since been covered.
  dismissed_at INTEGER,
  -- A synthesized artifact led the list above `weak_below`: the base
  -- answered, and the pursuit this lands in closes satisfied.
  answered    INTEGER NOT NULL DEFAULT 0,
  -- The generation live when this list was drawn, and what a give-up on it is
  -- charged to. The give-up sweep reads a search a window later at the
  -- earliest, and whatever is live by then need not be what served it. NULL
  -- on a row recorded before the column, which nothing can charge.
  generation_id TEXT
);
CREATE INDEX IF NOT EXISTS idx_events_pending ON search_events(judged_at, skips, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_events_verdict ON search_events(verdict);
-- The association sweep's own read: `created_at > watermark AND < cutoff`,
-- ordered by the same column. `idx_events_pending` cannot serve it — it leads
-- with `judged_at` — so without this the sweep full-scans and sorts the whole
-- log every `associate.interval_mins`, and with `feedback.retain_days = 0` that
-- log is never trimmed.
CREATE INDEX IF NOT EXISTS idx_events_created ON search_events(created_at);

CREATE TABLE IF NOT EXISTS search_candidates (
  event_id    TEXT NOT NULL REFERENCES search_events(id) ON DELETE CASCADE,
  rank        INTEGER NOT NULL,
  artifact_id TEXT NOT NULL,
  score       REAL NOT NULL,
  similarity  REAL,
  shown       INTEGER NOT NULL,
  -- 1 for an artifact appended under the ranked list by association. It was
  -- shown, at the rank after the pool, and an open on it is an observation
  -- like any other; the spread rule reads how often that happens.
  band        INTEGER NOT NULL DEFAULT 0,
  -- Where this artifact would have stood, 0-based, had the search not
  -- explored. NULL on every row of an ordinary search, and on every row but
  -- one of an exploring search.
  --
  -- The one thing the tuner could never learn on its own. A positive
  -- observation exists only for an artifact the live ranking put on screen, so
  -- a replay can reward reordering what was already shown and can never
  -- discover what was hidden: widening the pool can never be shown to help,
  -- and recency ratchets upward because people click among the recency-boosted
  -- rows they were given. An exploring search lifts the top unshown candidate
  -- into the last visible row, which is the only way an artifact the ranking
  -- hid can ever earn an open. This column is what keeps the evidence honest
  -- afterwards: the observation is charged to the rank the ranking actually
  -- chose, not to the row the exploration lent it. See `Core::explores`.
  explored_from INTEGER,
  -- The trail that lifted or brought this candidate, if one did.
  trail_id    TEXT,
  PRIMARY KEY (event_id, rank)
);
-- `dealable!` asks two things of this table for every unjudged event, and the
-- nav asks `dealable!` on every page render: whether the event has a pool at
-- all, and the strongest similarity in it. The primary key answers the first
-- one, and answered the second by seeking every row of the pool to read a
-- column it does not carry. Holding `similarity` in the index makes that a
-- covering read.
CREATE INDEX IF NOT EXISTS idx_candidates_similarity
  ON search_candidates(event_id, similarity);

-- What priming read at the moment of one search: the activation of the
-- candidates, the artifacts this sitting had been in, and the due reminders.
-- Recorded so the idle pass can replay the search at another `prime_lift` and
-- see what the searcher would have seen; observations alone do not carry it.
-- One row per event that primed, none for a door that never primes. JSON,
-- for the reason `generations.params` is.
CREATE TABLE IF NOT EXISTS search_context (
  event_id  TEXT PRIMARY KEY REFERENCES search_events(id) ON DELETE CASCADE,
  context   TEXT NOT NULL
);

-- What the decision model said of each candidate of a recorded search: would
-- this note help someone who searched for the query? One row per candidate,
-- the newest era kept; never the person's verdict, which stays on the event.
CREATE TABLE IF NOT EXISTS search_labels (
  event_id TEXT NOT NULL REFERENCES search_events(id) ON DELETE CASCADE,
  artifact_id TEXT NOT NULL,
  yes REAL NOT NULL,
  question_version INTEGER NOT NULL,
  model TEXT NOT NULL,
  at INTEGER NOT NULL,
  PRIMARY KEY (event_id, artifact_id)
);

-- A search the decision model failed to label, under the newest era that
-- tried: when it may be tried again, and how often the model refused it. From
-- `LABEL_GIVE_UP` refusals on it is given up until the question or the model
-- changes; a failure that waiting fixes is never counted. Gone once labelled.
CREATE TABLE IF NOT EXISTS search_label_failures (
  event_id TEXT PRIMARY KEY REFERENCES search_events(id) ON DELETE CASCADE,
  question_version INTEGER NOT NULL,
  model TEXT NOT NULL,
  refused INTEGER NOT NULL,
  retry_at INTEGER NOT NULL
);

-- What the decision model said of notes a search did not show, per source of a
-- deep look. No foreign key: the source is one of several tables, so
-- `trim_gap_coverage` drops rows whose source is gone.
CREATE TABLE IF NOT EXISTS deep_looks (
  -- A gap kind ('ask' | 'search' | 'unmatched' | 'pursuit' | 'subject' | 'decide'),
  -- 'weak_right', 'second_reading' or 'labelled'.
  source_kind TEXT NOT NULL,
  source_id TEXT NOT NULL,
  -- '' marks the look as done, as the labeller's step-aside row does.
  artifact_id TEXT NOT NULL,
  yes REAL NOT NULL,
  question_version INTEGER NOT NULL,
  model TEXT NOT NULL,
  at INTEGER NOT NULL,
  PRIMARY KEY (source_kind, source_id, artifact_id)
);

-- `search_label_failures` for a deep look: keyed by its source.
CREATE TABLE IF NOT EXISTS deep_look_failures (
  source_kind TEXT NOT NULL,
  source_id TEXT NOT NULL,
  question_version INTEGER NOT NULL,
  model TEXT NOT NULL,
  refused INTEGER NOT NULL,
  retry_at INTEGER NOT NULL,
  PRIMARY KEY (source_kind, source_id)
);

-- ── Idle passes ──────────────────────────────────────────────────────────────
-- One row per idle pass over the evidence: what the running configuration
-- scored, the best the ladder found, and the pairs that moved between them.
-- The generation the pass adopted or refused names this row. A number recorded
-- without the configuration that produced it cannot be compared against
-- anything, so the settings are stored beside the figures rather than left to
-- a commit message to remember.
--
-- `diff` holds query prefixes and ranks. No artifact text is written here, for
-- the same reason the harness never prints any.
CREATE TABLE IF NOT EXISTS eval_runs (
  id            TEXT PRIMARY KEY,
  created_at    INTEGER NOT NULL,
  -- Verdicts given when this ran: how much of what the pass replayed a person
  -- had said out loud.
  judged_count  INTEGER NOT NULL,
  pairs_used    INTEGER NOT NULL,
  -- Pairs whose artifact is gone. Housekeeping, not a ranking result, and
  -- counted rather than scored as a miss.
  pairs_skipped INTEGER NOT NULL,
  base_params   TEXT NOT NULL,
  base_recall   REAL NOT NULL,
  base_mrr      REAL NOT NULL,
  -- Equal to the baseline when nothing passed the gate, which is what a quiet
  -- sweep is: recorded, so the silence can be explained.
  best_params   TEXT NOT NULL,
  best_recall   REAL NOT NULL,
  best_mrr      REAL NOT NULL,
  diff          TEXT NOT NULL
);

-- ── Ask feedback ─────────────────────────────────────────────────────────────
-- A question asked on the page, the answer it got and the excerpts the model
-- was shown — so a verdict given later can be scored against exactly what
-- happened. Only the UI door records; see `Core::ask`.
CREATE TABLE IF NOT EXISTS ask_events (
  id           TEXT PRIMARY KEY,
  question     TEXT NOT NULL,
  scope        TEXT,
  filters      TEXT NOT NULL DEFAULT '{}',
  -- Stored so a "nothing here" can be clustered with other gaps later without
  -- paying for the embedding again.
  query_vec    BLOB NOT NULL,
  vec_dim      INTEGER NOT NULL,
  embed_model  TEXT NOT NULL,
  answer       TEXT NOT NULL,
  abstained    INTEGER NOT NULL,
  dropped      INTEGER NOT NULL,
  truncated    INTEGER NOT NULL,
  created_at   INTEGER NOT NULL,
  judged_at    INTEGER,
  verdict      TEXT,
  -- Set when the operator says a "nothing here" gap has since been covered.
  dismissed_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_asks_verdict ON ask_events(verdict, dismissed_at);
CREATE INDEX IF NOT EXISTS idx_asks_created ON ask_events(created_at);

CREATE TABLE IF NOT EXISTS ask_citations (
  event_id    TEXT NOT NULL REFERENCES ask_events(id) ON DELETE CASCADE,
  -- The [n] the model was shown, 1-based, in the order it was shown.
  n           INTEGER NOT NULL,
  artifact_id TEXT NOT NULL,
  score       REAL NOT NULL,
  -- The operator said this excerpt carried the answer.
  carried     INTEGER NOT NULL DEFAULT 0,
  -- The answer actually referenced this [n]. Being shown to the model is not
  -- engagement: the pursuit sweep scores what the answer drew on, and an
  -- abstention draws on nothing.
  used        INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (event_id, n)
);

-- A subject the answer's excerpts did not cover, named by the planning call and
-- then found by nothing.
--
-- `[infer.ask] plan` asks the model once, after the first round, which subjects
-- the excerpts miss; each becomes a search of its own. A subject whose search
-- came back with every candidate under `vector.weak_below` is a hole in the
-- base stated in the model's own words, for a question a person actually asked
-- — and it cost nothing to find, because the planning call was already paid
-- for. Only the uncovered ones are written; a subject the fan-out answered is
-- not a gap and leaves no row.
--
-- A child of its question rather than a row of its own kind. It is a fact about
-- one ask: the ask going takes it, because a subject naming a plan whose
-- question no longer exists says nothing anybody can act on.
--
-- `query_vec` costs no embedding call. The fan-out already embedded this
-- subject to search for it, so the vector is read back out of the query cache
-- at write time.
CREATE TABLE IF NOT EXISTS ask_subjects (
  id           TEXT PRIMARY KEY,
  event_id     TEXT NOT NULL REFERENCES ask_events(id) ON DELETE CASCADE,
  subject      TEXT NOT NULL,
  query_vec    BLOB NOT NULL,
  vec_dim      INTEGER NOT NULL,
  embed_model  TEXT NOT NULL,
  created_at   INTEGER NOT NULL,
  -- Set when the operator says this subject has since been covered.
  dismissed_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_ask_subjects_open
  ON ask_subjects(dismissed_at, created_at DESC);

-- ── Decisions ────────────────────────────────────────────────────────────────
-- What Decide read and said, with every passage read: the evidence cannot be
-- rebuilt later. A verdict is the person's, and never changes a note.
CREATE TABLE IF NOT EXISTS decide_events (
  id           TEXT PRIMARY KEY,
  question     TEXT NOT NULL,
  -- System One's shape.
  questions    TEXT NOT NULL,
  situation    TEXT,
  scope        TEXT,
  filters      TEXT NOT NULL DEFAULT '{}',
  -- NULL when not held.
  answers      TEXT,
  prior        TEXT NOT NULL,
  -- {key: standing}
  standing     TEXT NOT NULL,
  not_held     INTEGER NOT NULL,
  -- As the server named itself.
  model        TEXT NOT NULL,
  -- The configured decision model, which the tuner and the figures read; NULL before it was kept.
  decider      TEXT,
  read         INTEGER NOT NULL,
  dropped      INTEGER NOT NULL,
  query_vec    BLOB NOT NULL,
  vec_dim      INTEGER NOT NULL,
  embed_model  TEXT NOT NULL,
  created_at   INTEGER NOT NULL,
  judged_at    INTEGER,
  verdict      TEXT,
  -- {key: answer}, the right answer when known.
  correct      TEXT,
  dismissed_at INTEGER,
  -- The wording of `bears` it was read under; NULL before it was kept, when there was only 1.
  bears_version INTEGER,
  -- 1: nothing reached the line and the closest were weighed.
  weak         INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_decides_created ON decide_events(created_at);
CREATE INDEX IF NOT EXISTS idx_decides_open ON decide_events(not_held, verdict, dismissed_at);
CREATE TABLE IF NOT EXISTS decide_evidence (
  event_id    TEXT NOT NULL REFERENCES decide_events(id) ON DELETE CASCADE,
  -- Retrieval order; every passage read has a row.
  rank        INTEGER NOT NULL,
  artifact_id TEXT NOT NULL,
  bears       REAL NOT NULL,
  bearing     INTEGER NOT NULL,
  joint       INTEGER NOT NULL,
  -- Place in the evidence; NULL when it did not bear.
  n           INTEGER,
  -- {key: answer}
  read        TEXT NOT NULL,
  PRIMARY KEY (event_id, rank)
);

-- ── Knowledge gaps ───────────────────────────────────────────────────────────
-- Unanswered questions and gap searches, grouped by their stored vectors and
-- named once. Membership is identity: a group whose members change is a new
-- row with a new name, so the same members are never named twice.
CREATE TABLE IF NOT EXISTS gap_clusters (
  key         TEXT PRIMARY KEY,
  label       TEXT NOT NULL,
  labelled_by TEXT NOT NULL,
  members     TEXT NOT NULL,
  created_at  INTEGER NOT NULL
);

-- A gap the base has since answered, and the capture that answered it.
--
-- Its own table rather than a column on the source row, which is deliberately
-- left untouched: nothing an automatic score decides should overwrite what a
-- person judged, and an operator who disagrees reopens the gap by deleting the
-- row here rather than by re-judging anything. The cascades are that
-- reversibility for free — delete the capture that closed a gap and the gap
-- comes back.
CREATE TABLE IF NOT EXISTS gap_coverage (
  -- The `GapKind` and the id of the row it came from: an ask event, a search
  -- event, a pursuit. Not a foreign key, because it names one of three tables
  -- — so nothing cascades from the row it points at, and retention deletes
  -- those rows routinely. `Store::trim_gap_coverage`, on the repair pass, is
  -- the collection this cannot have declaratively.
  kind        TEXT NOT NULL,
  gap_id      TEXT NOT NULL,
  corpus_id   TEXT NOT NULL REFERENCES corpora(id) ON DELETE CASCADE,
  artifact_id TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
  -- Similarity of the best new hit. Kept so the page can say how strong a
  -- claim this was; a hit at exactly `weak_below` is a weak one.
  score       REAL NOT NULL,
  -- How the hole came to be closed: 'distance' for the coverage check's own
  -- measurement, 'capture' for a capture typed into the box the query was
  -- typed into, 'model' for a note the decision model said answers the gap's
  -- question. They are not the same claim and are not collected the same
  -- way — `trim_gap_coverage` drops a measurement that has fallen under the
  -- line, and neither a capture nor a model's answer scored against one. NULL
  -- on every row written before the column, all of which were measurements.
  covered_by  TEXT,
  covered_at  INTEGER NOT NULL,
  PRIMARY KEY (kind, gap_id)
);
CREATE INDEX IF NOT EXISTS idx_gap_coverage_corpus ON gap_coverage(corpus_id);

-- What the decision model said of a note put to a gap's question, when that
-- did not close the gap: the same note is not put to the same question about
-- the same gap again until the note, the question's words or the era changes.
-- One row per gap and note, the newest asking kept. `kind` and `gap_id` are as
-- in `gap_coverage`, and `trim_gap_coverage` collects the rows of a gap that
-- is gone.
CREATE TABLE IF NOT EXISTS gap_rejections (
  kind        TEXT NOT NULL,
  gap_id      TEXT NOT NULL,
  artifact_id TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
  -- The note's `embed_rev` when it was asked about.
  rev         INTEGER NOT NULL,
  -- The gap's question as it was put.
  question    TEXT NOT NULL,
  -- The model and the wording of `answers_query`.
  era         TEXT NOT NULL,
  yes         REAL NOT NULL,
  at          INTEGER NOT NULL,
  PRIMARY KEY (kind, gap_id, artifact_id)
);

-- ── Association ──────────────────────────────────────────────────────────────
-- Two artifacts that keep being retrieved by the same searches. The other half
-- of relatedness: `artifact_pairs` is about two texts saying the same thing,
-- this is about two texts being needed together. A pair can be both — filed by
-- `Relate` at 0.89 and judged distinct, and co-retrieved and related — and one
-- row cannot hold two verdicts, so they are separate tables.
CREATE TABLE IF NOT EXISTS artifact_links (
  a_id        TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
  b_id        TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
  -- Strength as of `bumped_at`. Read through decay; never decayed in place, so
  -- learning is one UPDATE and forgetting costs no writes at all.
  weight      REAL NOT NULL,
  bumped_at   INTEGER NOT NULL,
  -- Distinct normalised query texts that bound this pair. What separates a
  -- link from one search typed twice.
  queries     INTEGER NOT NULL DEFAULT 1,
  -- Up to three binding queries with counts, JSON: [{"q":..,"n":..}].
  cues        TEXT NOT NULL DEFAULT '[]',
  -- 'learning' | 'related' | 'unrelated' | 'dismissed'
  state       TEXT NOT NULL DEFAULT 'learning',
  -- A fixed hand-over line, or the line a judge wrote before kinds. Never the
  -- decision model's text: a kind's line is rendered at read time.
  reason      TEXT,
  -- Revisions the judge read. A re-embed of either side reopens the verdict:
  -- the text changed under it.
  judged_rev_a INTEGER,
  judged_rev_b INTEGER,
  judge_attempts INTEGER NOT NULL DEFAULT 0,
  created_at  INTEGER NOT NULL,
  -- `link_kind`'s pick: 'continues' | 'example' | 'alternative' | 'background'
  -- | 'contradicts' | 'unrelated'. NULL for a link judged before kinds, and
  -- for a duplicate, whose hand-over line is in `reason`.
  kind        TEXT,
  -- For a directional kind, the end that comes first: 'a' | 'b'. NULL when the
  -- direction did not hold.
  first       TEXT,
  -- 1 when the row was recorded for a neighbour the writer was shown at
  -- capture: its question is owed whatever its weight, and a hand-over to
  -- consolidation from it may not act alone.
  shown       INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (a_id, b_id),
  CHECK (a_id < b_id)
);
CREATE INDEX IF NOT EXISTS idx_links_b ON artifact_links(b_id);
CREATE INDEX IF NOT EXISTS idx_links_state ON artifact_links(state, weight DESC);

-- ── Pursuits ─────────────────────────────────────────────────────────────────
-- What happened after a result list rendered. Joined to a pursuit through
-- time and scope at analysis, never by a stored pursuit id: the clustering
-- decides, and re-clustering never has to rewrite these.
CREATE TABLE IF NOT EXISTS interaction_events (
  id          INTEGER PRIMARY KEY,
  artifact_id TEXT REFERENCES artifacts(id) ON DELETE CASCADE,
  -- 'opened' | 'pivoted' | 'dwell'
  kind        TEXT NOT NULL,
  -- The artifact this was reached from, for 'pivoted'.
  via         TEXT,
  -- Seconds, for 'dwell'. Read on Ops; the sweep parses it.
  detail      TEXT,
  scope       TEXT,
  at          INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_interactions_at ON interaction_events(at);

-- ── The situation a page view happened in ────────────────────────────────────
-- Joined to `search_events` and `interaction_events` through `scope` and `at`,
-- never through a stored id — the same rule `interaction_events` states just
-- above for pursuits. The clustering decides what belongs together, and
-- re-clustering never has to rewrite these.
CREATE TABLE IF NOT EXISTS context_events (
  id          INTEGER PRIMARY KEY,
  scope       TEXT,
  at          INTEGER NOT NULL,
  -- The whole bundle as received, including fields the encoder ignores. That
  -- is what makes a new block cheap: a reindex plus a sweep, rather than the
  -- loss of every situation recorded before it existed.
  bundle      TEXT NOT NULL,
  -- Hash over the stable fields only: platform, UA family, screen dimensions,
  -- hardwareConcurrency, deviceMemory, language. Not canvas, WebGL or fonts —
  -- those are what identify a device across a population, and here the
  -- population is one authenticated person, so they are constant and say
  -- nothing about *which situation* this is. They are also randomised per
  -- session and origin by a hardened browser, so every day would look like a
  -- new device.
  device_key  TEXT,
  -- Denormalised for whoever opens this table with `sqlite3`: "what does my
  -- Friday afternoon look like" should not require decoding a JSON bundle per
  -- row. The sweep does not read them — it re-derives all three through the
  -- encoder, which is the only reader that must agree with itself.
  --
  -- REAL, not INTEGER: the encoder keeps the fractional hour on purpose, so
  -- that 14:55 costs almost nothing against a 15:00 pattern. Truncating here
  -- would make 14:05 and 14:55 the same row and quietly disagree with the
  -- vector beside it.
  local_hour  REAL,
  weekday     INTEGER,
  tz          TEXT
);
CREATE INDEX IF NOT EXISTS idx_context_scope_at ON context_events(scope, at);

-- The situations one artifact is opened in, agglomerated. The centroids
-- themselves live in the vector store as the `ctx` multivector; this is the
-- bookkeeping, for two reasons: Qdrant holds numbers and cannot produce a
-- reason, and this table survives a `--reindex` while the vectors are rewritten.
CREATE TABLE IF NOT EXISTS context_clusters (
  id              INTEGER PRIMARY KEY,
  scope           TEXT,
  artifact_id     TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
  -- Position of this centroid within the point's `ctx` multivector. Unique per
  -- artifact and NOT per (scope, artifact): the multivector is one array on one
  -- point, shared by every scope that has opened this artifact, so a slot
  -- numbered per scope would have two owners writing index 0.
  slot            INTEGER NOT NULL,
  centroid        BLOB NOT NULL,
  weight          REAL NOT NULL,
  -- How many events this cluster was built from, undecayed. `weight` answers
  -- "how much does this still count", which is the right question for ranking
  -- and the wrong one for the line under the offer: nobody can read 1.9 and
  -- know it means twice. This is what the wording says out loud.
  events          INTEGER NOT NULL DEFAULT 0,
  last_at         INTEGER NOT NULL,
  -- What layout `centroid` was written under. A reader that does not recognise
  -- it skips the cluster rather than explaining a hit with the wrong blocks.
  encoder_version INTEGER NOT NULL,
  -- The member nearest the centroid, as `{"at": <unix>, "bundle": {…}}` — what
  -- the display quotes. The stamp is carried with it because a bundle does not
  -- contain one and the line says "like 08.08., 15:04".
  representative  TEXT NOT NULL,
  UNIQUE (artifact_id, slot)
);
CREATE INDEX IF NOT EXISTS idx_context_clusters_artifact ON context_clusters(artifact_id);

-- A coherent thing that was wanted: its queries, and what came of it.
CREATE TABLE IF NOT EXISTS pursuits (
  id           TEXT PRIMARY KEY,
  opened_at    INTEGER NOT NULL,
  closed_at    INTEGER,
  -- open | satisfied | unsatisfied | generated | dismissed
  state        TEXT NOT NULL DEFAULT 'open',
  -- Why it closed, in one line. Read on Ops; never parsed.
  reason       TEXT,
  -- The clustered queries, JSON. Becomes the artifact's `cues` on generation.
  queries      TEXT NOT NULL DEFAULT '[]',
  -- The engaged artifact ids, JSON, in engagement order. What generation reads.
  sources      TEXT NOT NULL DEFAULT '[]',
  -- The generated artifact, once there is one.
  artifact_id  TEXT REFERENCES artifacts(id) ON DELETE SET NULL,
  -- The leading clustered query's vector, carried forward when the pursuit is
  -- written. A pursuit that closes unsatisfied is a gap, and a gap is a
  -- question plus the vector it was found by — `queries` holds the words and
  -- the words alone, and re-embedding them to group the gap would be a call
  -- spent on a vector that was already computed. Null on a pursuit written
  -- before this column existed, which is why `vec_dim > 0` is the test: an
  -- uncomparable vector is exactly what `open_gaps` already leaves out.
  query_vec    BLOB,
  vec_dim      INTEGER NOT NULL DEFAULT 0,
  embed_model  TEXT
);
CREATE INDEX IF NOT EXISTS idx_pursuits_state ON pursuits(state, opened_at);

-- ── Moments ──────────────────────────────────────────────────────────────────
-- A time attached to an artifact. `due` is a reminder; `event` is a date the
-- note refers to. The note is the reminder text — there is none apart from it.
-- A wrong date is corrected on the row itself — see `moved_from`, which keeps
-- the misreading — so that a recurrence still has exactly one row per firing.
CREATE TABLE IF NOT EXISTS moments (
  id            TEXT PRIMARY KEY,
  artifact_id   TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
  -- 'due' | 'event'
  kind          TEXT NOT NULL,
  -- Unix seconds. NULL for a reminder the base heard and could not date:
  -- kept, and shown asking for its date, rather than dropped.
  at            INTEGER,
  until         INTEGER,
  -- IANA zone the moment was read in. Recurrence and the day page need the
  -- wall-clock, and a Unix integer alone cannot give it back across DST.
  tz            TEXT NOT NULL,
  -- RRULE subset (FREQ, INTERVAL, BYDAY, BYMONTHDAY, UNTIL, COUNT), or NULL.
  rule          TEXT,
  -- 'set' | 'cue' | 'classified' | 'extracted' | 'armed'. `armed` is the next
  -- occurrence a completed recurrence put on the band: nobody set it and no
  -- reading of the prose would make it again, so the moments stage must not
  -- delete it the way it deletes what it read.
  source        TEXT NOT NULL,
  -- The text the date was read from, verbatim, so a misread is visible.
  span          TEXT,
  done_at       INTEGER,
  snoozed_until INTEGER,
  -- Set once the push went out, so a restart never sends it twice.
  notified_at   INTEGER,
  -- The instant this row was first read at, kept when somebody moves the row
  -- to the date they meant. Two jobs: it is the misreading, still visible, and
  -- it is what stops the moments stage re-inserting a fresh row at the date the
  -- operator explicitly corrected away from on the next re-read. NULL where the
  -- row had no instant to move off — a reminder nobody could date.
  moved_from    INTEGER,
  -- When somebody moved it. The fourth mark that says a row has a history, and
  -- separate from `moved_from` because dating an undated reminder is a move
  -- with no old instant to record and must still leave a mark.
  moved_at      INTEGER,
  -- The recurrence this row is one occurrence of: the id of the first moment
  -- of the series, copied onto every successor an `armed` completion inserts.
  -- A bounded `COUNT=n` is bounded by its occurrences, and its occurrences are
  -- the rows carrying this id -- not the rows that happen to sit on one
  -- artifact today, because `carry_moments` moves the open row across a
  -- supersession and leaves the done ones behind. NULL for a one-shot.
  series_id     TEXT,
  -- The corpus the artifact belonged to when this row was written. Completing
  -- a reminder retires the note it was read out of, and after a carry the
  -- row's current artifact can belong to a different note entirely -- which
  -- sank a note nobody had set a reminder on. Stamped once, never re-derived.
  origin_corpus_id TEXT,
  -- A name given to this reminder in a calendar, shown instead of the note's.
  label         TEXT,
  -- The instant the series counts from, set when this one occurrence was moved
  -- alone. NULL where the row sits on the series' own instant.
  slot          INTEGER,
  created_at    INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_moments_open     ON moments(kind, done_at, at);
CREATE INDEX IF NOT EXISTS idx_moments_artifact ON moments(artifact_id);
CREATE INDEX IF NOT EXISTS idx_moments_series   ON moments(series_id);

-- Each time an open moment was carried off a note that a merge or a replacement
-- hid, so undoing that step puts it back where it was.
CREATE TABLE IF NOT EXISTS moment_carries (
  moment_id TEXT NOT NULL REFERENCES moments(id) ON DELETE CASCADE,
  from_id   TEXT NOT NULL,
  to_id     TEXT NOT NULL,
  at        INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_moment_carries_step ON moment_carries(to_id, from_id);

-- Moments a person set or acted on, put aside while a reprocess replaces the
-- artifact under them. The rerun hands them back, under their own ids, onto
-- the first passage it writes. A row a re-read would file again is not held.
CREATE TABLE IF NOT EXISTS held_moments (
  id            TEXT PRIMARY KEY,
  corpus_id     TEXT NOT NULL REFERENCES corpora(id) ON DELETE CASCADE,
  kind          TEXT NOT NULL,
  at            INTEGER,
  until         INTEGER,
  tz            TEXT NOT NULL,
  rule          TEXT,
  source        TEXT NOT NULL,
  span          TEXT,
  done_at       INTEGER,
  snoozed_until INTEGER,
  notified_at   INTEGER,
  moved_from    INTEGER,
  moved_at      INTEGER,
  series_id     TEXT,
  origin_corpus_id TEXT,
  label         TEXT,
  slot          INTEGER,
  created_at    INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_held_moments_corpus ON held_moments(corpus_id);

-- One reminder and its Nextcloud to-do. No foreign keys: a link outlives what it
-- names, or the sync could not tell a removal from an entry it never knew.
CREATE TABLE IF NOT EXISTS todo_links (
  uid         TEXT NOT NULL,
  -- "<user>@<server address>": connecting the same account again continues here.
  account     TEXT NOT NULL,
  moment_id   TEXT NOT NULL,
  -- Where the moment was last seen; `moment_id` is what counts.
  artifact_id TEXT NOT NULL,
  list        TEXT NOT NULL,
  href        TEXT NOT NULL,
  etag        TEXT,
  -- 'new' | 'linked' | 'aside' | 'removed'
  state       TEXT NOT NULL,
  -- 1: the note was made from the to-do.
  made_there  INTEGER NOT NULL,
  -- `todo_sync::Side` as JSON, as last synced.
  base        TEXT NOT NULL,
  -- With `made_there`: the note as the sync last wrote it; else the description engram last sent.
  note_text   TEXT,
  -- How often a person changed the note's title or text since.
  edited      INTEGER NOT NULL DEFAULT 0,
  -- The moment as JSON, when a person removed it; '{}' where it is gone for good.
  dropped     TEXT,
  -- What Nextcloud would not take, as `base`.
  refused     TEXT,
  -- 1: its to-do could not be found, and a person wants the reminder kept. Once the to-do turns
  -- out to be gone, the reminder goes out again.
  keep        INTEGER NOT NULL DEFAULT 0,
  -- `todo_sync::Series` as JSON where the to-do itself repeats; `moment_id` is then the row of its
  -- open date and moves on with it.
  series      TEXT,
  PRIMARY KEY (account, uid),
  UNIQUE (account, moment_id)
);
CREATE INDEX IF NOT EXISTS idx_todo_links_moment ON todo_links(moment_id);

-- Entries in ticked lists that have no link.
CREATE TABLE IF NOT EXISTS todo_seen (
  account TEXT NOT NULL,
  href    TEXT NOT NULL,
  list    TEXT NOT NULL,
  etag    TEXT NOT NULL,
  -- 'done' | 'repeats' | 'unreadable' | 'twice'
  why     TEXT NOT NULL,
  title   TEXT,
  PRIMARY KEY (account, href)
);

-- One row: how the sync with Nextcloud stands.
CREATE TABLE IF NOT EXISTS todo_sync (
  id       INTEGER PRIMARY KEY CHECK (id = 1),
  phase    TEXT NOT NULL,
  last_ok  INTEGER,
  failures INTEGER NOT NULL DEFAULT 0,
  next_try INTEGER NOT NULL DEFAULT 0,
  problem  TEXT,
  -- The account this row speaks of, as in `todo_links`; another one starts anew.
  account  TEXT,
  -- The lists a person pressed Start for, as JSON; a further one asks again.
  lists    TEXT,
  -- `todo_sync::run::Shown` as JSON: what waits for a person's word.
  shown    TEXT,
  -- 1: a list that cannot be searched keeps some of the missing to-dos from being deleted here.
  held_back INTEGER NOT NULL DEFAULT 0,
  -- Entries the last pass left out because Nextcloud failed on them.
  skipped   INTEGER NOT NULL DEFAULT 0,
  -- 1: a person agreed to repeating to-dos coming in. 2: they were asked and have not answered.
  series_ok INTEGER NOT NULL DEFAULT 0
);

-- Where a reaped artifact's text goes. Never read by search, FTS, or the
-- embedder; permanent by design — its purpose is that no reap verdict is
-- ever wrong invisibly. `meta_json` snapshots what the stub no longer says:
-- provenance, tags, span, and the judge's one-line reason.
CREATE TABLE IF NOT EXISTS graveyard (
  id          TEXT PRIMARY KEY,
  title       TEXT,
  text        TEXT NOT NULL,
  meta_json   TEXT NOT NULL,
  reaped_at   INTEGER NOT NULL,
  -- The dense vector the point carried and the model that made it, kept so a
  -- search given up on can be compared with what was buried without an
  -- embedding. NULL for rows buried before the vector was kept, and for a
  -- point the store no longer had.
  vec         BLOB,
  embed_model TEXT
);

-- ── The corpus journal ───────────────────────────────────────────────────────
-- Every action a corpus job takes on its own: what was hidden, buried or
-- created, in favour of what, on what evidence, and whether it was later taken
-- back — by a person, or by the base on what use showed. The record the
-- ranking side has in `generations`, for the corpus. Rows are never deleted;
-- retention leaves them alone, as it leaves observations alone.
CREATE TABLE IF NOT EXISTS corpus_actions (
  id            TEXT PRIMARY KEY,
  at            INTEGER NOT NULL,
  -- dedupe | reap | promote | judgement | sleep
  -- Also the unit the weekly budget is counted over: see `actions_since`.
  job           TEXT NOT NULL,
  -- merge | supersede | discard | reap | promote | moment | condense
  kind          TEXT NOT NULL,
  -- The artifact hidden or buried, the window promoted (`corpus_id#idx`), or
  -- the moment written.
  subject_id    TEXT NOT NULL,
  -- For merge and supersede: what now answers for the subject.
  survivor_id   TEXT,
  detail        TEXT,
  evidence_json TEXT NOT NULL,
  -- The pair's cosine, for the dedupe kinds. A column rather than a JSON
  -- path, because the review threshold's bands read it in aggregate.
  pair_score    REAL,
  undone_at     INTEGER,
  -- operator | evidence
  undone_by     TEXT,
  undone_reason TEXT
);

-- Every background decision, whatever it led to: what was asked, what came back, which band, what became of it.
CREATE TABLE IF NOT EXISTS decisions (
  id TEXT PRIMARY KEY,
  question_id TEXT NOT NULL,
  question_version INTEGER NOT NULL,
  model TEXT NOT NULL,
  era TEXT NOT NULL,
  subject_kind TEXT NOT NULL,      -- pair | link | artifact | pursuit | write | search
  subject_a TEXT NOT NULL,
  subject_b TEXT,
  rev_a INTEGER,                   -- what the subjects were when asked
  rev_b INTEGER,
  answer TEXT NOT NULL,            -- probabilities as returned
  top REAL NOT NULL,
  pick TEXT NOT NULL,
  swapped_agree INTEGER,
  band TEXT NOT NULL,              -- act | leave
  reason TEXT,                     -- too_long, restricted, ...
  state TEXT NOT NULL,             -- waiting | done
  outcome TEXT,                    -- kept | undone | confirmed | corrected | refused
  outcome_at INTEGER,
  answered_pick TEXT,              -- what a person chose, while the base still asked
  decided_at INTEGER NOT NULL,
  opened_at INTEGER                -- unused: when a question to a person was seated
);
CREATE INDEX IF NOT EXISTS idx_decisions_subject ON decisions(question_id, subject_a, subject_b, era);
CREATE INDEX IF NOT EXISTS idx_decisions_band ON decisions(band, state, top DESC);
CREATE INDEX IF NOT EXISTS idx_decisions_at ON decisions(decided_at);
CREATE TABLE IF NOT EXISTS decision_actions (
  decision_id TEXT NOT NULL REFERENCES decisions(id) ON DELETE CASCADE,
  action_id TEXT NOT NULL,
  PRIMARY KEY (decision_id, action_id)
);
CREATE TABLE IF NOT EXISTS decision_thresholds (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  question_id TEXT NOT NULL,
  era TEXT NOT NULL,
  act_at REAL NOT NULL,
  ask_at REAL NOT NULL,
  reason TEXT NOT NULL,
  moved_at INTEGER NOT NULL,
  -- 0 on a row from when `ask_at` was tuned that moved only it: the act line's evidence is
  -- counted from the last row with 1. `ask_at` is a plain lower cut-off now and nothing moves it.
  act_moved INTEGER NOT NULL DEFAULT 1,
  ask_moved INTEGER NOT NULL DEFAULT 1,   -- unused
  -- 1 on a row from then that moved no line; nothing reads such a row as a line or a move.
  held INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_corpus_actions_open
  ON corpus_actions(kind, at) WHERE undone_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_corpus_actions_subject
  ON corpus_actions(subject_id, kind);
CREATE INDEX IF NOT EXISTS idx_corpus_actions_survivor
  ON corpus_actions(survivor_id) WHERE survivor_id IS NOT NULL;

-- Cursors that have no row to live on. Three keys so far:
-- `associate.events_after`, `associate.judged_after`, `pursuit.events_after`.
CREATE TABLE IF NOT EXISTS meta (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

-- One named, immutable bundle of everything that decides what is retrieved and
-- in what order, together with the identity of the models that computed under
-- it. Exactly one row is `live`.
--
-- `params` is JSON rather than a column per knob because the set it holds is
-- meant to widen, and a column per knob would make every widening a recreated
-- database — which is the price this schema's doctrine charges for an altered
-- column, and not one a tuning knob should cost.
--
-- The models are named because they are inside the measurement. Change the ask
-- model and every citation-derived number shifts underneath the evidence; a
-- generation that does not say who computed under it is a row of numbers
-- nothing can be compared to.
CREATE TABLE IF NOT EXISTS generations (
  id            TEXT PRIMARY KEY,
  created_at    INTEGER NOT NULL,
  params        TEXT NOT NULL,
  embed_recipe  TEXT NOT NULL,
  chat_model    TEXT NOT NULL,
  -- NULL for the generation a base starts with.
  parent_id     TEXT,
  -- Filled when a generation is proposed by a run rather than by a boot.
  run_id        TEXT,
  predicted     REAL,
  -- `live` | `superseded`.
  state         TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_generations_live ON generations(state, created_at DESC);

-- What use left behind: one statement that a particular artifact mattered, or
-- did not, for a query somebody really asked, under a named generation.
--
-- Never updated except to exclude. An observation is a fact about a moment, and
-- a moment does not change its mind.
CREATE TABLE IF NOT EXISTS observations (
  id            TEXT PRIMARY KEY,
  created_at    INTEGER NOT NULL,
  generation_id TEXT NOT NULL REFERENCES generations(id),
  -- The query as asked, and its vector, so replaying it costs no embedding.
  query         TEXT NOT NULL,
  query_vec     BLOB NOT NULL,
  vec_dim       INTEGER NOT NULL,
  embed_model   TEXT NOT NULL,
  -- What it is about. NULL where the observation is about the retrieval as a
  -- whole rather than one artifact: an unsupported literal says the set failed
  -- to carry the answer and names nothing inside it.
  artifact_id   TEXT,
  -- Where the artifact stood, 1-based, in the list this is about. NULL with a
  -- NULL artifact.
  rank          INTEGER,
  -- `cited` | `opened` | `unsupported` | `gave_up`
  source        TEXT NOT NULL,
  -- Positive above zero, negative below. A weight class, not a tuned number.
  -- That a weak negative may revert and may never adopt is enforced where
  -- these are read, not here.
  strength      REAL NOT NULL,
  -- Set when the artifact this names has gone. An excluded observation is not
  -- scored as a miss: a miss is a claim about ordering, and this is not one.
  excluded_at   INTEGER,
  -- The search event this came from, where it came from one: opened and
  -- gave-up observations. NULL for a citation, which comes from an ask.
  event_id      TEXT
);
CREATE INDEX IF NOT EXISTS idx_observations_generation
  ON observations(generation_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_observations_artifact
  ON observations(artifact_id) WHERE artifact_id IS NOT NULL;
-- The give-up sweep asks, of every search it reads, whether that search has
-- already been written down (`jobs::observe`).
CREATE INDEX IF NOT EXISTS idx_observations_event
  ON observations(event_id) WHERE event_id IS NOT NULL;
-- The anchor check reads observations by the query they were recorded under,
-- twice per verdict, for up to 500 verdicts a pass (`eval::anchor::agreement`).
-- Without this that is a thousand full scans of the largest table a busy base
-- has — on the path that gates every adopt and every revert, holding the idle
-- pass's claim throughout.
CREATE INDEX IF NOT EXISTS idx_observations_query ON observations(query);

-- ── Rehearsal ────────────────────────────────────────────────────────────────
-- A probe: a question the base can ask itself about one artifact, with the
-- vector it was embedded with, so the replay costs no inference. `capture`
-- probes are the text of a later capture that landed on this artifact at
-- integration — worded by a person who was not looking at the answer. `cue`
-- probes are the questions a model-written artifact was written for. Nothing
-- is minted from an artifact's own title or body.
CREATE TABLE IF NOT EXISTS rehearsals (
  id           TEXT PRIMARY KEY,
  created_at   INTEGER NOT NULL,
  -- capture | cue
  class        TEXT NOT NULL,
  query        TEXT NOT NULL,
  query_vec    BLOB NOT NULL,
  vec_dim      INTEGER NOT NULL,
  embed_model  TEXT NOT NULL,
  artifact_id  TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
  -- capture: the artifact whose text is the query. NULL for a cue.
  source_id    TEXT,
  -- Set when the owner leaves results for good or the probe's model is no
  -- longer the live embedder. Not replayed, not counted, never deleted.
  retired_at   INTEGER
);
-- Once per *live* probe, not once for ever. Without the partial clause a
-- retired row went on blocking its own replacement: `sleep::rehearse` retires
-- every probe whose `embed_model` is no longer the live embedder's, and the
-- fresh row minted at the new model — by `probe::run` after the re-embed, or
-- by `rehearse` itself — was silently ignored by `INSERT OR IGNORE`. Change
-- the embedder and that artifact had no probes again, ever; on a base with no
-- human verdicts the rehearsal anchor then answered `no_evidence` for good,
-- and the anchor is what refuses a candidate and reverts a generation.
--
-- The old name is dropped rather than reused: `CREATE ... IF NOT EXISTS` will
-- not replace an index that is already there, so a base that has booted before
-- would have kept the total one. The drop is a no-op on every boot after the
-- first.
DROP INDEX IF EXISTS idx_rehearsals_once;
CREATE UNIQUE INDEX IF NOT EXISTS idx_rehearsals_live
  ON rehearsals(artifact_id, class, query) WHERE retired_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_rehearsals_lap ON rehearsals(created_at, id) WHERE retired_at IS NULL;

-- ── Integration ──────────────────────────────────────────────────────────────
-- What the base found when a new artifact was run against the rest of it,
-- once, when it arrived. The tag is surprise at encoding: novel (nothing near),
-- known (something near that agrees), conflict (something near enough to be
-- the same statement, carrying different values). Written once; a re-embed
-- does not re-tag, because what the base knew when the artifact came is the
-- meaning of the word.
CREATE TABLE IF NOT EXISTS integrations (
  artifact_id   TEXT PRIMARY KEY REFERENCES artifacts(id) ON DELETE CASCADE,
  at            INTEGER NOT NULL,
  -- novel | known | conflict
  tag           TEXT NOT NULL,
  nearest_id    TEXT,
  nearest_score REAL,
  -- For a conflict: the fact tokens each side carries that the other does not.
  detail        TEXT
);
CREATE INDEX IF NOT EXISTS idx_integrations_tag ON integrations(tag);

-- One replay of one probe under one generation: where the owner landed, and
-- who stood above it. Expired on `feedback.retain_days` with the observations.
CREATE TABLE IF NOT EXISTS rehearsal_results (
  id            TEXT PRIMARY KEY,
  rehearsal_id  TEXT NOT NULL REFERENCES rehearsals(id) ON DELETE CASCADE,
  generation_id TEXT NOT NULL REFERENCES generations(id),
  at            INTEGER NOT NULL,
  -- 1-based, like observations.rank; NULL past LIMIT.
  rank          INTEGER,
  -- JSON list of artifact ids that stood above the owner, in order.
  outranked_by  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_rehearsal_results_probe ON rehearsal_results(rehearsal_id, at DESC);
CREATE INDEX IF NOT EXISTS idx_rehearsal_results_generation ON rehearsal_results(generation_id, at DESC);

-- ── Sleep ────────────────────────────────────────────────────────────────────
-- One row per sleep, whatever it did: the journal a person reads in the
-- morning. Flat counts, so `jobs::did_work` reads them; ids where a person
-- can follow one to its undo.
CREATE TABLE IF NOT EXISTS sleep_runs (
  id             TEXT PRIMARY KEY,
  started        INTEGER NOT NULL,
  ended          INTEGER NOT NULL,
  -- Why it stopped: finished | activity | suspended | no_evidence | budget
  stopped        TEXT NOT NULL,
  generation_id  TEXT NOT NULL,
  integrated     INTEGER NOT NULL DEFAULT 0,
  novel          INTEGER NOT NULL DEFAULT 0,
  known          INTEGER NOT NULL DEFAULT 0,
  conflicts      INTEGER NOT NULL DEFAULT 0,
  rehearsed      INTEGER NOT NULL DEFAULT 0,
  found          INTEGER NOT NULL DEFAULT 0,
  adopted        TEXT,
  reverted       TEXT,
  refused        TEXT,
  undone         INTEGER NOT NULL DEFAULT 0,
  restored       INTEGER NOT NULL DEFAULT 0,
  interference   INTEGER NOT NULL DEFAULT 0,
  condensed      INTEGER NOT NULL DEFAULT 0,
  budget_used    INTEGER NOT NULL DEFAULT 0,
  budget         INTEGER NOT NULL DEFAULT 0,
  -- JSON: the corpus_actions ids and artifact_pairs ids this pass wrote.
  detail         TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX IF NOT EXISTS idx_sleep_runs_started ON sleep_runs(started DESC);

-- ── Versions ─────────────────────────────────────────────────────────────────
-- The versions a condensation retired. The live text stays in `artifacts`;
-- every earlier one is here, readable in place and one call from live. The
-- row is written in the same transaction as the text it retires and the
-- journal row that says so: nothing may read a condensed artifact with no
-- record of what it was.
CREATE TABLE IF NOT EXISTS artifact_versions (
  artifact_id TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
  n           INTEGER NOT NULL,
  text        TEXT NOT NULL,
  title       TEXT,
  caveats     TEXT NOT NULL DEFAULT '[]',
  created_at  INTEGER NOT NULL,
  -- The corpus_actions row that retired this version.
  action_id   TEXT NOT NULL,
  PRIMARY KEY (artifact_id, n)
);

-- One query a note was confirmed to answer, kept with its vector so search can find the
-- note through similar queries. The tier is read off `trail_sources`, never stored.
CREATE TABLE IF NOT EXISTS trails (
  id TEXT PRIMARY KEY,
  artifact_id TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
  query TEXT NOT NULL,
  query_vec BLOB NOT NULL,
  vec_dim INTEGER NOT NULL,
  embed_model TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  -- Times a search it lifted a note in was then confirmed, and contradicted.
  matched INTEGER NOT NULL DEFAULT 0,
  missed INTEGER NOT NULL DEFAULT 0,
  -- The last confirmation, else `created_at`; what ageing reads.
  used_at INTEGER NOT NULL,
  retired_at INTEGER
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_trails_live
  ON trails(artifact_id, query) WHERE retired_at IS NULL;

-- Every pairing that stands behind a trail. A trail with none is retired.
CREATE TABLE IF NOT EXISTS trail_sources (
  trail_id TEXT NOT NULL REFERENCES trails(id) ON DELETE CASCADE,
  -- 'verdict' | 'ask' | 'decide' | 'label' | 'deep'
  source TEXT NOT NULL,
  -- The event the pairing came from.
  source_id TEXT NOT NULL,
  at INTEGER NOT NULL,
  PRIMARY KEY (trail_id, source, source_id)
);
