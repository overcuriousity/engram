-- The control plane: who exists, and what work is queued for them.
--
-- Separate from `schema.sql` because these tables are about people and
-- scheduling rather than knowledge. Every knowledge table lives in a
-- per-tenant database that never learns other tenants exist, which is what
-- makes isolation structural rather than a predicate: there is no query
-- anywhere that could be written without a tenant filter, because below this
-- file no tenant filter exists.

CREATE TABLE IF NOT EXISTS users (
  subject      TEXT PRIMARY KEY,
  email        TEXT,
  -- Filesystem- and collection-safe tenant key. Derived once from `subject`
  -- and stored, not recomputed: an OIDC subject may contain anything at all,
  -- an email can change, and the mapping has to survive a later change to how
  -- the derivation works.
  slug         TEXT NOT NULL UNIQUE,
  -- Where a due reminder is pushed, namespaced JSON: {"gotify": {"url",
  -- "token"}, "unifiedpush": {"endpoint", "p256dh", "auth", "device",
  -- "registered_at"}}. '{}' means nowhere, and the Remind unit is never
  -- armed for this user. A `unifiedpush` entry with an endpoint and no keys
  -- is a registration from before Web Push, and it is pushed to in
  -- plaintext — see `jobs::remind::push`.
  notify       TEXT NOT NULL DEFAULT '{}',
  -- The Nextcloud whose to-dos are kept the same as the reminders:
  -- {"account": `todo_sync::Account`}, or for ten minutes after its removal
  -- {"removed": the same, "removed_at"}, so that Undo can bring it back. '{}'
  -- means none. Holds the app password, as `notify` holds Gotify's token.
  nextcloud    TEXT NOT NULL DEFAULT '{}',
  -- Which of the ten languages this account's captures are read in. '' means
  -- automatic: the browser's Accept-Language decides, per capture, which is
  -- what an account that has never opened Settings gets. The resolved value is
  -- stamped onto each corpus at capture — see `Capture::with_lang` — because a
  -- background job holds a cached `Core` that knows no subject and could not
  -- read this column when it matters.
  lang         TEXT NOT NULL DEFAULT '',
  -- The OIDC issuer this subject belongs to; '' for a local user.
  issuer       TEXT NOT NULL DEFAULT '',
  -- 'system' | 'light' | 'dark', and 'default' | 'compact'.
  theme        TEXT NOT NULL DEFAULT 'system',
  density      TEXT NOT NULL DEFAULT 'default',
  created_at   INTEGER NOT NULL
);

-- One row of facts about the deployment itself, which the tables above have
-- no home for: they hold people and their work, and this holds what the
-- instance is. `CHECK (id = 1)` is what makes it one row. The VAPID keypair
-- identifies the *sender* to a push service (RFC 8292), and the sender is
-- the deployment, not the user — so it is instance-wide, generated on first
-- boot by `Control::ensure_instance`, and never rotated by anything here.
CREATE TABLE IF NOT EXISTS instance (
  id            INTEGER PRIMARY KEY CHECK (id = 1),
  -- base64url without padding: the 32-byte P-256 scalar, and the 65-byte
  -- uncompressed point — the form a push client is handed as its
  -- `applicationServerKey`.
  vapid_private TEXT NOT NULL,
  vapid_public  TEXT NOT NULL,
  created_at    INTEGER NOT NULL
);

-- ── Auth ─────────────────────────────────────────────────────────────────────
-- Browser sessions live in `tower_sessions`, created by its store.
CREATE TABLE IF NOT EXISTS api_tokens (
  id           TEXT PRIMARY KEY,
  name         TEXT NOT NULL,
  token_hash   TEXT NOT NULL,
  subject      TEXT NOT NULL,
  created_at   INTEGER NOT NULL,
  last_used_at INTEGER,
  revoked_at   INTEGER,
  -- What asked for the token, as it announced itself. The extension mints
  -- every one of its tokens under the same name, so without this two rows can
  -- be identical in everything a person can read.
  user_agent   TEXT,
  -- 1: a whole-token hash, looked up by scanning (removed at upgrade); 2: `engram_<id>.<secret>`.
  scheme       INTEGER NOT NULL DEFAULT 1
);

-- A code drawn on a screen for the app to scan, and nothing more: two
-- minutes of life, spent by one claim, exchanged for a real `api_tokens` row
-- over TLS (`auth::grants::claim`). Only the SHA-256 of the code is kept, so
-- a reader of this table holds nothing a photographer of the screen did not.
-- SHA-256 and not argon2id, deliberately: argon2 exists to slow the guessing
-- of low-entropy secrets, and this one has 256 bits and is dead in two
-- minutes. A fast hash also makes the claim one indexed lookup rather than a
-- pass hashing every live row. Expired rows are purged at every mint — the
-- table only grows when someone presses the button, so no reaper is needed.
CREATE TABLE IF NOT EXISTS pair_grants (
  id         TEXT PRIMARY KEY,
  code_hash  TEXT NOT NULL UNIQUE,
  subject    TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  claimed_at INTEGER
);

-- ── Queue ───────────────────────────────────────────────────────────────────
CREATE TABLE IF NOT EXISTS jobs (
  id          INTEGER PRIMARY KEY AUTOINCREMENT,
  -- Whose work this is.
  --
  -- The queue is instance-wide because the inference endpoints are:
  -- `server.workers` is the admission point in front of one GPU, and it has to
  -- stay one number however many people sign up. A pool per user would let ten
  -- signed-in users fire ten times that many concurrent requests at a single
  -- endpoint, where throughput does not scale but collapses, and the queueing
  -- moves somewhere nobody can see it.
  subject     TEXT NOT NULL REFERENCES users(subject) ON DELETE CASCADE,
  stage       TEXT NOT NULL,
  target_kind TEXT NOT NULL,
  target_id   TEXT NOT NULL,
  state       TEXT NOT NULL DEFAULT 'pending',
  attempts    INTEGER NOT NULL DEFAULT 0,
  run_after   INTEGER NOT NULL DEFAULT 0,
  last_error  TEXT,
  claimed_at  INTEGER,
  created_at  INTEGER NOT NULL DEFAULT 0,
  -- Position within the batch of units armed together: the window index, the
  -- judge pair's index, the embed batch number. Zero for singletons. Claiming
  -- orders by it, so every document's first window runs before any document's
  -- second — which is what stops a large ingest starving a small one behind it.
  seq         INTEGER NOT NULL DEFAULT 0,
  -- Is someone waiting on this? 0 = foreground (the capture pipeline the
  -- operator is watching move raw → ready), 1 = background (work nobody is
  -- standing in front of). One distinction and not a scale: a priority the
  -- operator can set wrong presents as "the capture is hanging", with nothing
  -- anywhere saying why. Default 0 because a row written before this column
  -- existed is foreground, which is the safe direction to be wrong in; the
  -- backfill in `migrate` puts the sweeps where they belong.
  class       INTEGER NOT NULL DEFAULT 0,
  -- How many consecutive runs of this periodic unit found nothing to do. Read
  -- by `rearm_periodic` to widen the wait, reset by any run that did work and
  -- by `arm_now`, so new data cancels a backoff without anything having to
  -- remember it was in one.
  empty_runs  INTEGER NOT NULL DEFAULT 0,
  UNIQUE(subject, stage, target_id)
);
-- Ready work in the order `claim_job` takes it: what someone is waiting on
-- first, then least-tried, then oldest.
--
-- The column order is the query's, not the filter's. `run_after` last looks
-- wrong until you try it the other way round: an inequality ends an index's
-- usable ordering, so `(state, run_after, attempts, id)` finds the ready rows
-- and then sorts them in a temp B-tree on every poll. This walks `state`,
-- `class`, `attempts`, `id` in claim order, tests `run_after` on each entry,
-- and stops at the first row that is ready — covering, and no sort. `class`
-- leads for the same reason `run_after` trails: it is an equality the walk can
-- carry, so priority costs the hot path nothing. Ageing is a written column
-- rather than a computed age precisely so that stays true — see
-- `Store::age_background`.
--
-- Superseded index dropped by name: `CREATE INDEX IF NOT EXISTS` leaves an
-- existing index's columns alone, so a base that already had `idx_jobs_claim2`
-- would keep claiming through the old order — silently, and on exactly the
-- installs the new one exists to serve.
DROP INDEX IF EXISTS idx_jobs_claim2;
CREATE INDEX IF NOT EXISTS idx_jobs_claim3  ON jobs(state, class, attempts, seq, id, run_after);
CREATE INDEX IF NOT EXISTS idx_jobs_created ON jobs(created_at);
-- Ageing, which asks one tenant at a time. `idx_jobs_claim3` leads on `state`
-- and cannot narrow to a subject at all, so without this the hourly pass walks
-- every waiting background unit on the instance once per registered user.
CREATE INDEX IF NOT EXISTS idx_jobs_age ON jobs(subject, state, class);

-- The turn each tenant was last handed a unit on. Within a class the claim
-- gives the next unit to whoever has ready work and the oldest turn, so one
-- tenant's large import does not make another's capture wait behind it.
CREATE TABLE IF NOT EXISTS served (
  subject TEXT PRIMARY KEY REFERENCES users(subject) ON DELETE CASCADE,
  turn    INTEGER NOT NULL
);
