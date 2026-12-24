pub mod actions;
pub mod artifacts;
pub mod asks;
pub mod attachments;
pub mod auth;
pub mod context;
pub mod control;
pub mod corpora;
pub mod decision_log;
pub mod decisions;
pub mod deep_looks;
pub mod eval_runs;
pub mod feedback;
pub mod gaps;
pub mod generations;
pub mod grants;
pub mod insights;
pub mod integrations;
pub mod jobs;
pub mod lineage;
pub mod links;
pub mod moments;
pub mod observations;
pub mod pairs;
pub mod pursuits;
pub mod readings;
pub mod rehearsals;
pub mod search_labels;
pub mod segments;
pub mod shingle;
pub mod sleep_runs;
pub mod sweeps;
pub mod todo_links;
pub mod trails;
pub mod versions;

use crate::error::Result;
use sqlx::Row;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use std::str::FromStr;

#[derive(Clone)]
pub struct Store {
    pub pool: sqlx::SqlitePool,
    /// Held by every tenant `Store` so the enqueue paths deep in capture need no second handle.
    pub control: control::Control,
    /// Bound into every queue query; the knowledge tables never see it.
    pub subject: String,
}

const JOURNAL_RETIRED: &str = "journal.retired";

/// Retires journal entries back to ordinary captures, once per base (`JOURNAL_RETIRED`);
/// `json_valid` guards rows whose metadata is not JSON.
const RETIRE_JOURNAL: &str = "
UPDATE corpora
   SET origin = COALESCE(json_extract(metadata, '$.origin_was'), 'web'),
       metadata = json_remove(metadata, '$.origin_was', '$.day')
 WHERE origin = 'journal' AND json_valid(metadata);
UPDATE corpora SET origin = 'web'
 WHERE origin = 'journal';
UPDATE corpora
   SET metadata = json_remove(metadata, '$.intent')
 WHERE json_valid(metadata) AND json_extract(metadata, '$.intent') = 'journal';
UPDATE corpora
   SET metadata = json_remove(metadata, '$.entry_refused')
 WHERE json_valid(metadata) AND json_extract(metadata, '$.entry_refused') IS NOT NULL;
";

impl Store {
    pub async fn connect(path: &str, control: control::Control, subject: &str) -> Result<Store> {
        let opts = SqliteConnectOptions::from_str(&format!("sqlite://{path}"))
            .map_err(|e| crate::error::Error::Store(e.to_string()))?
            .create_if_missing(true)
            // WAL lets readers proceed during writes, which matters because the
            // worker pool writes constantly while the UI reads.
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
            .foreign_keys(true)
            .busy_timeout(std::time::Duration::from_secs(5));

        let pool = SqlitePoolOptions::new()
            // Four, not eight: a hundred open tenants at eight each is a file-descriptor problem.
            .max_connections(4)
            .connect_with(opts)
            .await?;
        let store = Store {
            pool,
            control,
            subject: subject.to_string(),
        };
        store.migrate().await?;
        Ok(store)
    }

    /// As `Control::open_read_only`: a tenant's base opened to be looked at, never migrated.
    pub async fn open_read_only(
        path: &str,
        control: control::Control,
        subject: &str,
    ) -> Result<Store> {
        let opts = SqliteConnectOptions::from_str(&format!("sqlite://{path}"))
            .map_err(|e| crate::error::Error::Store(e.to_string()))?
            .read_only(true)
            .busy_timeout(std::time::Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(2)
            .connect_with(opts)
            .await?;
        Ok(Store {
            pool,
            control,
            subject: subject.to_string(),
        })
    }

    pub fn for_subject(&self, subject: &str) -> Store {
        Store {
            subject: subject.to_string(),
            ..self.clone()
        }
    }

    /// Checks columns before applying `schema.sql`: `CREATE TABLE IF NOT EXISTS` keeps old tables,
    /// and the file's index drop would commit before its create failed, outside a transaction.
    pub async fn migrate(&self) -> Result<()> {
        const SCHEMA: &str = include_str!("schema.sql");

        let mut missing = missing_columns(&self.pool, SCHEMA).await?;
        // Columns safe to add in place: their default (or NULL) is true of every existing row.
        // Named one by one; any other missing column still refuses.
        const ADDITIVE: [(&str, &str, &str); 50] = [
            (
                "artifacts",
                "trashed_at",
                "ALTER TABLE artifacts ADD COLUMN trashed_at INTEGER",
            ),
            (
                "artifacts",
                "trashed_from",
                "ALTER TABLE artifacts ADD COLUMN trashed_from TEXT",
            ),
            (
                "artifacts",
                "updated_at",
                "ALTER TABLE artifacts ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "artifact_pairs",
                "decided_by",
                "ALTER TABLE artifact_pairs ADD COLUMN decided_by TEXT",
            ),
            (
                "search_events",
                "judged_by",
                "ALTER TABLE search_events ADD COLUMN judged_by TEXT",
            ),
            (
                "search_events",
                "opened_at",
                "ALTER TABLE search_events ADD COLUMN opened_at INTEGER",
            ),
            (
                "artifact_pairs",
                "synthesis_asked",
                "ALTER TABLE artifact_pairs ADD COLUMN synthesis_asked INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "corpora",
                "retired_at",
                "ALTER TABLE corpora ADD COLUMN retired_at INTEGER",
            ),
            (
                "corpora",
                "auto_reread_at",
                "ALTER TABLE corpora ADD COLUMN auto_reread_at INTEGER",
            ),
            // NULL: the reap sweep stamps it fresh before judging; no migration invents a date.
            (
                "artifacts",
                "retired_at",
                "ALTER TABLE artifacts ADD COLUMN retired_at INTEGER",
            ),
            (
                "artifacts",
                "reaped_at",
                "ALTER TABLE artifacts ADD COLUMN reaped_at INTEGER",
            ),
            (
                "moments",
                "moved_from",
                "ALTER TABLE moments ADD COLUMN moved_from INTEGER",
            ),
            (
                "moments",
                "moved_at",
                "ALTER TABLE moments ADD COLUMN moved_at INTEGER",
            ),
            // A moment with no `series_id` counts by the rows on its artifact.
            (
                "moments",
                "series_id",
                "ALTER TABLE moments ADD COLUMN series_id TEXT",
            ),
            (
                "moments",
                "origin_corpus_id",
                "ALTER TABLE moments ADD COLUMN origin_corpus_id TEXT",
            ),
            // NULL: no calendar had named a reminder or moved one occurrence alone.
            (
                "moments",
                "label",
                "ALTER TABLE moments ADD COLUMN label TEXT",
            ),
            (
                "moments",
                "slot",
                "ALTER TABLE moments ADD COLUMN slot INTEGER",
            ),
            (
                "held_moments",
                "label",
                "ALTER TABLE held_moments ADD COLUMN label TEXT",
            ),
            (
                "held_moments",
                "slot",
                "ALTER TABLE held_moments ADD COLUMN slot INTEGER",
            ),
            (
                "observations",
                "event_id",
                "ALTER TABLE observations ADD COLUMN event_id TEXT",
            ),
            (
                "search_candidates",
                "band",
                "ALTER TABLE search_candidates ADD COLUMN band INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "search_candidates",
                "explored_from",
                "ALTER TABLE search_candidates ADD COLUMN explored_from INTEGER",
            ),
            // NULL: no trail lifted a row from before.
            (
                "search_candidates",
                "trail_id",
                "ALTER TABLE search_candidates ADD COLUMN trail_id TEXT",
            ),
            (
                "search_events",
                "generation_id",
                "ALTER TABLE search_events ADD COLUMN generation_id TEXT",
            ),
            (
                "graveyard",
                "vec",
                "ALTER TABLE graveyard ADD COLUMN vec BLOB",
            ),
            (
                "graveyard",
                "embed_model",
                "ALTER TABLE graveyard ADD COLUMN embed_model TEXT",
            ),
            (
                "gap_coverage",
                "covered_by",
                "ALTER TABLE gap_coverage ADD COLUMN covered_by TEXT",
            ),
            // NULL reads as a person's press: every ask before the column was one.
            (
                "artifact_pairs",
                "synthesis_by",
                "ALTER TABLE artifact_pairs ADD COLUMN synthesis_by TEXT",
            ),
            // NULL: a link judged before kinds keeps its written reason.
            (
                "artifact_links",
                "kind",
                "ALTER TABLE artifact_links ADD COLUMN kind TEXT",
            ),
            (
                "artifact_links",
                "first",
                "ALTER TABLE artifact_links ADD COLUMN first TEXT",
            ),
            // 0: every link from before was bound by searches or made by an answer.
            (
                "artifact_links",
                "shown",
                "ALTER TABLE artifact_links ADD COLUMN shown INTEGER NOT NULL DEFAULT 0",
            ),
            // NULL on older rows; a reading fills only a null category.
            (
                "artifacts",
                "category_by",
                "ALTER TABLE artifacts ADD COLUMN category_by TEXT",
            ),
            // NULL: every pair filed before the wide net was a plain one.
            (
                "artifact_pairs",
                "net",
                "ALTER TABLE artifact_pairs ADD COLUMN net TEXT",
            ),
            // NULL: a pair that never moved; every decision about it still stands.
            (
                "artifact_pairs",
                "moved_at",
                "ALTER TABLE artifact_pairs ADD COLUMN moved_at INTEGER",
            ),
            // NULL: a decision from before counts toward no tuned line, like a new era.
            (
                "decide_events",
                "decider",
                "ALTER TABLE decide_events ADD COLUMN decider TEXT",
            ),
            // A row from before moved both lines as far as anyone can tell.
            (
                "decision_thresholds",
                "act_moved",
                "ALTER TABLE decision_thresholds ADD COLUMN act_moved INTEGER NOT NULL DEFAULT 1",
            ),
            (
                "decision_thresholds",
                "ask_moved",
                "ALTER TABLE decision_thresholds ADD COLUMN ask_moved INTEGER NOT NULL DEFAULT 1",
            ),
            // 0: every row from before was a move.
            (
                "decision_thresholds",
                "held",
                "ALTER TABLE decision_thresholds ADD COLUMN held INTEGER NOT NULL DEFAULT 0",
            ),
            // NULL: read under the first wording of `bears`, the only one there was.
            (
                "decide_events",
                "bears_version",
                "ALTER TABLE decide_events ADD COLUMN bears_version INTEGER",
            ),
            // NULL: a row seated before lapses from when it was decided, as it did.
            (
                "decisions",
                "opened_at",
                "ALTER TABLE decisions ADD COLUMN opened_at INTEGER",
            ),
            // 0: a row from before had a bearing passage or none was weighed.
            (
                "decide_events",
                "weak",
                "ALTER TABLE decide_events ADD COLUMN weak INTEGER NOT NULL DEFAULT 0",
            ),
            // 0: nobody had marked a note before there was a mark.
            (
                "artifacts",
                "protected",
                "ALTER TABLE artifacts ADD COLUMN protected INTEGER NOT NULL DEFAULT 0",
            ),
            // NULL: never audited, so every rewrite standing is due once.
            (
                "artifacts",
                "audited_era",
                "ALTER TABLE artifacts ADD COLUMN audited_era TEXT",
            ),
            // NULL in all three: nobody has pressed Start, so the sync waits for it.
            (
                "todo_sync",
                "account",
                "ALTER TABLE todo_sync ADD COLUMN account TEXT",
            ),
            (
                "todo_sync",
                "lists",
                "ALTER TABLE todo_sync ADD COLUMN lists TEXT",
            ),
            (
                "todo_sync",
                "shown",
                "ALTER TABLE todo_sync ADD COLUMN shown TEXT",
            ),
            // 0: said anew by every look.
            (
                "todo_sync",
                "held_back",
                "ALTER TABLE todo_sync ADD COLUMN held_back INTEGER NOT NULL DEFAULT 0",
            ),
            // 0: counted anew by every pass.
            (
                "todo_sync",
                "skipped",
                "ALTER TABLE todo_sync ADD COLUMN skipped INTEGER NOT NULL DEFAULT 0",
            ),
            // NULL: no pair repeated on the server before the column.
            (
                "todo_links",
                "series",
                "ALTER TABLE todo_links ADD COLUMN series TEXT",
            ),
            // 0: a person is asked before the first repeating to-dos come in. Those noted as not
            // synced are forgotten, so that the next pass reads them again: most can be followed.
            (
                "todo_sync",
                "series_ok",
                "DELETE FROM todo_seen WHERE why = 'repeats';
                 ALTER TABLE todo_sync ADD COLUMN series_ok INTEGER NOT NULL DEFAULT 0",
            ),
        ];
        apply_additive(&self.pool, &ADDITIVE, &mut missing).await?;

        if !missing.is_empty() {
            return Err(crate::error::Error::Store(format!(
                "this database is older than the schema: {} missing. \
                 Recreate it, or add the columns by hand.",
                missing.join(", ")
            )));
        }

        // Dropped only after the refusal, so a refused base can still run the previous binary.
        // The index over the two columns must go first or SQLite refuses the drop.
        const REMOVED: [(&str, &str, &str); 2] = [
            (
                "eval_runs",
                "recommended",
                "DROP INDEX IF EXISTS idx_eval_runs_open;
                 ALTER TABLE eval_runs DROP COLUMN recommended",
            ),
            (
                "eval_runs",
                "applied_at",
                "DROP INDEX IF EXISTS idx_eval_runs_open;
                 ALTER TABLE eval_runs DROP COLUMN applied_at",
            ),
        ];
        drop_removed(&self.pool, &REMOVED).await?;

        // runtime: the schema is one script of many statements, applied whole.
        sqlx::raw_sql(SCHEMA)
            .execute(&self.pool)
            .await
            .map_err(|e| crate::error::Error::Store(e.to_string()))?;

        // Once per base: four scans of `corpora` are not something every open should pay.
        if self.meta_get(JOURNAL_RETIRED).await?.is_none() {
            // runtime: a script of several statements.
            sqlx::raw_sql(RETIRE_JOURNAL)
                .execute(&self.pool)
                .await
                .map_err(|e| crate::error::Error::Store(e.to_string()))?;
            self.meta_set(JOURNAL_RETIRED, "1").await?;
        }

        self.retire_ask_band().await
    }

    /// A row from when the base asked a person becomes one of the two bands: answered, an act
    /// carried out; unanswered, left and marked so its subject is nominated afresh. Run at every
    /// open, since a base may come back from an older binary.
    async fn retire_ask_band(&self) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query!(
            "UPDATE decisions SET band = 'act', state = 'done'
              WHERE band = 'ask' AND (answered_pick IS NOT NULL OR outcome IS NOT NULL)"
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "UPDATE decisions SET band = 'leave', state = 'done', reason = 'asked_again'
              WHERE band = 'ask'"
        )
        .execute(&mut *tx)
        .await?;
        Ok(tx.commit().await?)
    }

    /// Builds its own in-memory control database too.
    pub async fn memory() -> Result<Store> {
        Store::memory_with(control::Control::memory().await?).await
    }

    pub async fn memory_with(control: control::Control) -> Result<Store> {
        control.provision(TEST_SUBJECT, None).await?;
        let opts = SqliteConnectOptions::from_str("sqlite::memory:")
            .map_err(|e| crate::error::Error::Store(e.to_string()))?
            .foreign_keys(true);
        // One connection: every `sqlite::memory:` connection is a separate database.
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await?;
        let store = Store {
            pool,
            control,
            subject: TEST_SUBJECT.to_string(),
        };
        store.migrate().await?;
        Ok(store)
    }
}

/// The reference database for `cargo sqlx prepare`: control and tenant schema in one file.
pub async fn dev_schema(path: &std::path::Path) -> Result<()> {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
    let control = control::Control::connect(&path.to_string_lossy()).await?;
    let store = Store {
        pool: control.pool.clone(),
        control: control.clone(),
        subject: String::new(),
    };
    store.migrate().await?;
    control.pool.close().await;
    Ok(())
}

/// Columns `schema` declares that the database lacks, as `table.column`. Parsed from the file
/// (one column per line); a table with no columns is absent and contributes nothing.
pub(crate) async fn missing_columns(pool: &sqlx::SqlitePool, schema: &str) -> Result<Vec<String>> {
    let mut missing = Vec::new();
    for (table, columns) in schema_columns(schema) {
        // The table-valued form takes a bind parameter; the pragma statement would need splicing.
        // runtime: reads the live schema of the database at hand.
        let have: Vec<String> = sqlx::query("SELECT name FROM pragma_table_info(?)")
            .bind(&table)
            .fetch_all(pool)
            .await?
            .iter()
            .map(|r| r.get::<String, _>("name"))
            .collect();
        if have.is_empty() {
            continue;
        }
        for c in columns {
            if !have.iter().any(|h| h.eq_ignore_ascii_case(&c)) {
                missing.push(format!("{table}.{c}"));
            }
        }
    }
    Ok(missing)
}

/// Strikes each added column off `missing`; what remains is what the caller refuses over.
/// `'static` DDL is sqlx's requirement: the SQL must be written here, not assembled.
pub(crate) async fn apply_additive(
    pool: &sqlx::SqlitePool,
    additive: &[(&'static str, &'static str, &'static str)],
    missing: &mut Vec<String>,
) -> Result<()> {
    for &(table, column, ddl) in additive {
        let key = format!("{table}.{column}");
        let Some(i) = missing.iter().position(|m| *m == key) else {
            continue;
        };
        // runtime: one step out of the migrator's table of statements.
        sqlx::raw_sql(ddl)
            .execute(pool)
            .await
            .map_err(|e| crate::error::Error::Store(e.to_string()))?;
        tracing::info!(column = %key, "added a column the schema expects");
        missing.remove(i);
    }
    Ok(())
}

/// Takes the DDL rather than generating `ALTER`: a column under an index must lose it first.
/// Skipped where already gone, so it runs on every connect.
pub(crate) async fn drop_removed(
    pool: &sqlx::SqlitePool,
    removed: &[(&'static str, &'static str, &'static str)],
) -> Result<()> {
    for &(table, column, ddl) in removed {
        // runtime: reads the live schema of the database at hand.
        let have: Vec<String> = sqlx::query("SELECT name FROM pragma_table_info(?)")
            .bind(table)
            .fetch_all(pool)
            .await?
            .iter()
            .map(|r| r.get::<String, _>("name"))
            .collect();
        if !have.iter().any(|h| h.eq_ignore_ascii_case(column)) {
            continue;
        }
        // runtime: one step out of the migrator's table of statements.
        sqlx::raw_sql(ddl)
            .execute(pool)
            .await
            .map_err(|e| crate::error::Error::Store(e.to_string()))?;
        tracing::info!(column = %format!("{table}.{column}"), "dropped a column the schema no longer has");
    }
    Ok(())
}

fn schema_columns(sql: &str) -> Vec<(String, Vec<String>)> {
    const CONSTRAINTS: [&str; 5] = ["PRIMARY", "FOREIGN", "UNIQUE", "CHECK", "CONSTRAINT"];
    let mut tables: Vec<(String, Vec<String>)> = Vec::new();
    let mut open: Option<(String, Vec<String>)> = None;

    for line in sql.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("CREATE TABLE IF NOT EXISTS ") {
            let name = rest.trim_end_matches('(').trim();
            open = Some((name.to_string(), Vec::new()));
            continue;
        }
        let Some((_, columns)) = open.as_mut() else {
            continue;
        };
        if line.starts_with(')') {
            if let Some(t) = open.take() {
                tables.push(t);
            }
            continue;
        }
        if line.is_empty() || line.starts_with("--") {
            continue;
        }
        let first = line.split([' ', '(', ',']).next().unwrap_or_default();
        if first.is_empty() || CONSTRAINTS.iter().any(|k| k.eq_ignore_ascii_case(first)) {
            continue;
        }
        columns.push(first.to_string());
    }
    tables
}

/// `user-1` because the web fixtures sign in as it: the door and the data must be one person.
pub const TEST_SUBJECT: &str = "user-1";

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

pub fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

/// Seconds are the clock, so the row id breaks ties; readers order by `(at, id)`.
/// Written as `at|id`; a bare integer reads as `(at, "")`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cursor {
    pub at: i64,
    pub id: String,
}

impl Cursor {
    pub fn parse(s: &str) -> Self {
        match s.split_once('|') {
            Some((at, id)) => Cursor {
                at: at.parse().unwrap_or(0),
                id: id.to_string(),
            },
            None => Cursor {
                at: s.parse().unwrap_or(0),
                id: String::new(),
            },
        }
    }

    pub fn encode(&self) -> String {
        format!("{}|{}", self.at, self.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn table_names(pool: &sqlx::SqlitePool) -> Vec<String> {
        sqlx::query_scalar!(
            r#"SELECT name AS "name!" FROM sqlite_master WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%'"#
        )
            .fetch_all(pool)
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn dev_schema_builds_a_database_with_both_schemas() {
        let control = control::Control::memory().await.unwrap();
        let store = Store::memory().await.unwrap();
        let ours = table_names(&store.pool).await;
        let clash: Vec<_> = table_names(&control.pool)
            .await
            .into_iter()
            .filter(|t| ours.contains(t))
            .collect();
        assert!(clash.is_empty(), "defined by both schemas: {clash:?}");

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prepare.db");
        dev_schema(&path).await.unwrap();
        let both = control::Control::connect(&path.to_string_lossy())
            .await
            .unwrap();
        let names = table_names(&both.pool).await;
        assert!(names.contains(&"users".to_string()), "{names:?}");
        assert!(names.contains(&"artifacts".to_string()), "{names:?}");
    }

    #[tokio::test]
    async fn a_base_without_updated_at_gains_the_column_instead_of_being_refused() {
        let opts = SqliteConnectOptions::from_str("sqlite::memory:")
            .unwrap()
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        let store = Store {
            pool,
            control: control::Control::memory().await.unwrap(),
            subject: TEST_SUBJECT.to_string(),
        };
        // The real schema with the column dropped, not a hand-written cut-down table.
        store.migrate().await.unwrap();
        // runtime: an older schema, written out by hand for this test.
        sqlx::raw_sql(
            "INSERT INTO corpora (id, raw_text, origin, content_hash, status, created_at, updated_at)
                  VALUES ('c', 'hours', 'web', 'h', 'ready', 1, 1);
             INSERT INTO artifacts (id, corpus_id, ordinal, text, created_at)
                  VALUES ('a', 'c', 0, 'hours', 1);
             ALTER TABLE artifacts DROP COLUMN updated_at;",
        )
        .execute(&store.pool)
        .await
        .unwrap();

        store.migrate().await.unwrap();
        let (text, stamp): (String, i64) =
            sqlx::query!("SELECT text, updated_at FROM artifacts WHERE id = 'a'")
                .fetch_one(&store.pool)
                .await
                .map(|r| (r.text, r.updated_at))
                .unwrap();
        assert_eq!(text, "hours", "the row was rewritten");
        assert_eq!(stamp, 0, "a stamp nobody has set is not a claim about when");
        // migrate runs on every connect.
        store.migrate().await.unwrap();
    }

    #[tokio::test]
    async fn a_journal_from_before_autonomy_loses_the_columns_that_waited_for_a_press() {
        // `recommended` was `NOT NULL` with no default and failed the idle pass's journal write.
        let store = Store::memory().await.unwrap();
        // runtime: an older schema, written out by hand for this test.
        sqlx::raw_sql(
            "ALTER TABLE eval_runs ADD COLUMN recommended INTEGER NOT NULL DEFAULT 1;
             ALTER TABLE eval_runs ADD COLUMN applied_at INTEGER;
             CREATE INDEX IF NOT EXISTS idx_eval_runs_open
               ON eval_runs(recommended, applied_at, created_at DESC);
             INSERT INTO eval_runs (id, created_at, judged_count, pairs_used, pairs_skipped,
                                    base_params, base_recall, base_mrr,
                                    best_params, best_recall, best_mrr, diff,
                                    recommended, applied_at)
                  VALUES ('r', 1, 50, 12, 0,
                          '{\"recency_weight\":0.05,\"per_source_cap\":3}', 0.7, 0.5,
                          '{\"recency_weight\":0.1,\"per_source_cap\":null}', 0.8, 0.6,
                          '[]', 1, NULL);",
        )
        .execute(&store.pool)
        .await
        .unwrap();

        store.migrate().await.unwrap();
        // runtime: reads the live schema of the database at hand.
        let cols: Vec<String> = sqlx::query("SELECT name FROM pragma_table_info('eval_runs')")
            .fetch_all(&store.pool)
            .await
            .unwrap()
            .iter()
            .map(|r| r.get::<String, _>("name"))
            .collect();
        assert!(!cols.iter().any(|c| c == "recommended"), "{cols:?}");
        assert!(!cols.iter().any(|c| c == "applied_at"), "{cols:?}");
        let run = store.latest_eval_run().await.unwrap().unwrap();
        assert_eq!(run.id, "r", "the journal row survived the drop");
        store
            .record_eval_run(&eval_runs::NewEvalRun {
                judged_count: 0,
                pairs_used: 0,
                pairs_skipped: 0,
                base: Default::default(),
                base_recall: 0.0,
                base_mrr: 0.0,
                best: Default::default(),
                best_recall: 0.0,
                best_mrr: 0.0,
                diff: vec![],
            })
            .await
            .unwrap();
        // migrate runs on every connect.
        store.migrate().await.unwrap();
    }

    #[tokio::test]
    async fn a_base_from_before_gains_the_columns() {
        let store = Store::memory().await.unwrap();
        // runtime: an older schema, written out by hand for this test.
        sqlx::raw_sql(
            "INSERT INTO corpora (id, raw_text, origin, content_hash, status, created_at, updated_at)
                  VALUES ('c', 'hours', 'web', 'h', 'ready', 1, 1);
             INSERT INTO artifacts (id, corpus_id, ordinal, text, created_at)
                  VALUES ('a', 'c', 0, 'hours', 1);
             INSERT INTO moments (id, artifact_id, kind, at, tz, source, created_at)
                  VALUES ('m', 'a', 'due', 5, 'UTC', 'set', 1);
             ALTER TABLE moments DROP COLUMN label;
             ALTER TABLE moments DROP COLUMN slot;
             ALTER TABLE held_moments DROP COLUMN label;
             ALTER TABLE held_moments DROP COLUMN slot;",
        )
        .execute(&store.pool)
        .await
        .unwrap();

        store.migrate().await.unwrap();
        let m = store.moment("m").await.unwrap().unwrap();
        assert_eq!(
            (m.at, m.label, m.slot, m.created_at),
            (Some(5), None, None, 1)
        );
        let open = store.open_due_for_artifact("a").await.unwrap().unwrap();
        assert_eq!((open.label, open.created_at), (None, 1));
        assert_eq!(store.forget_derived_rows("c").await.unwrap(), 1);
    }

    #[tokio::test]
    async fn an_older_base_gains_the_columns() {
        let store = Store::memory().await.unwrap();
        // runtime: an older schema, written out by hand for this test.
        sqlx::raw_sql(
            r#"INSERT INTO todo_links (uid, account, moment_id, artifact_id, list, href, state,
                                       made_there, base)
                    VALUES ('u', 'ada', 'm', 'a', '/l/', '/l/u.ics', 'linked', 1,
                            '{"title":"A","description":"","due":5,"all_day":false,"done":false}');
               INSERT INTO todo_sync (id, phase) VALUES (1, 'running');
               ALTER TABLE todo_links DROP COLUMN series;
               ALTER TABLE todo_sync DROP COLUMN series_ok;"#,
        )
        .execute(&store.pool)
        .await
        .unwrap();

        store.migrate().await.unwrap();
        let links = store.todo_links("ada").await.unwrap();
        assert_eq!((links.len(), &links[0].series), (1, &None));
        let run = store.todo_run().await.unwrap();
        assert_eq!((run.phase.as_str(), run.series_ok), ("running", false));
    }

    #[tokio::test]
    async fn a_base_judged_only_from_the_deck_gains_the_two_search_columns() {
        let store = Store::memory().await.unwrap();
        // runtime: an older schema, written out by hand for this test.
        sqlx::raw_sql(
            "INSERT INTO search_events (id, query, door, query_vec, vec_dim, embed_model,
                                        created_at, judged_at, verdict)
                  VALUES ('e', 'fat32', 'ui', x'00', 0, 'fake', 1, 2, 'gap');
             ALTER TABLE search_events DROP COLUMN judged_by;
             ALTER TABLE search_events DROP COLUMN opened_at;",
        )
        .execute(&store.pool)
        .await
        .unwrap();

        store.migrate().await.unwrap();
        let (verdict, by, opened): (String, Option<String>, Option<i64>) =
            sqlx::query!(r#"SELECT verdict AS "verdict!", judged_by, opened_at FROM search_events WHERE id = 'e'"#)
                .fetch_one(&store.pool)
                .await
                .map(|r| (r.verdict, r.judged_by, r.opened_at))
                .unwrap();
        assert_eq!((verdict.as_str(), by, opened), ("gap", None, None));
    }

    #[tokio::test]
    async fn a_base_that_never_explored_gains_the_borrowed_rank_column() {
        let store = Store::memory().await.unwrap();
        // runtime: an older schema, written out by hand for this test.
        sqlx::raw_sql(
            "INSERT INTO search_events (id, query, door, query_vec, vec_dim, embed_model,
                                        created_at)
                  VALUES ('e', 'fat32', 'ui', x'00', 0, 'fake', 1);
             INSERT INTO corpora (id, raw_text, origin, content_hash, status, created_at,
                                  updated_at)
                  VALUES ('c', 'hours', 'web', 'h', 'ready', 1, 1);
             INSERT INTO artifacts (id, corpus_id, ordinal, text, created_at)
                  VALUES ('a', 'c', 0, 'hours', 1);
             INSERT INTO search_candidates (event_id, rank, artifact_id, score, shown)
                  VALUES ('e', 0, 'a', 0.5, 1);
             ALTER TABLE search_candidates DROP COLUMN explored_from;",
        )
        .execute(&store.pool)
        .await
        .unwrap();

        store.migrate().await.unwrap();
        let (shown, explored): (i64, Option<i64>) =
            sqlx::query!("SELECT shown, explored_from FROM search_candidates WHERE event_id = 'e'")
                .fetch_one(&store.pool)
                .await
                .map(|r| (r.shown, r.explored_from))
                .unwrap();
        assert_eq!(
            (shown, explored),
            (1, None),
            "the candidate kept its row and gained a rank nobody borrowed"
        );
    }

    #[tokio::test]
    async fn applying_the_schema_twice_changes_nothing() {
        let store = Store::memory().await.unwrap();
        let before: Vec<(String, String)> = sqlx::query!(
            r#"SELECT type AS "type!", name AS "name!" FROM sqlite_master ORDER BY type, name"#
        )
        .fetch_all(&store.pool)
        .await
        .map(|v| {
            v.into_iter()
                .map(|r| (r.r#type, r.name))
                .collect::<Vec<_>>()
        })
        .unwrap();

        store.migrate().await.unwrap();
        store.migrate().await.unwrap();

        let after: Vec<(String, String)> = sqlx::query!(
            r#"SELECT type AS "type!", name AS "name!" FROM sqlite_master ORDER BY type, name"#
        )
        .fetch_all(&store.pool)
        .await
        .map(|v| {
            v.into_iter()
                .map(|r| (r.r#type, r.name))
                .collect::<Vec<_>>()
        })
        .unwrap();
        assert_eq!(before, after);
        assert!(
            before.iter().any(|(_, n)| n == "artifacts"),
            "the schema must actually have been applied"
        );
    }

    /// A decision row as a base from before the two bands holds it. The pair question's subject
    /// is `subject`; a reap question's is the note.
    async fn legacy_decision(
        store: &Store,
        id: &str,
        subject: &str,
        (band, state): (&str, &str),
        reason: Option<&str>,
        outcome: Option<&str>,
        answered_pick: Option<&str>,
    ) {
        // runtime: test-only rows in shapes the store no longer writes.
        sqlx::query(
            "INSERT INTO decisions
               (id, question_id, question_version, model, era, subject_kind, subject_a, rev_a,
                rev_b, answer, top, pick, band, reason, state, outcome, outcome_at, answered_pick,
                decided_at, opened_at)
             VALUES (?1, 'pair_relation', 1, 'm', 'm/v1', 'pair', ?2, 0, 0, '{}', 0.8, 'duplicate',
                     ?3, ?4, ?5, ?6, 5, ?7, 1, 2)",
        )
        .bind(id)
        .bind(subject)
        .bind(band)
        .bind(reason)
        .bind(state)
        .bind(outcome)
        .bind(answered_pick)
        .execute(&store.pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_base_that_asked_a_person_is_rewritten_into_two_bands_and_reads() {
        use crate::core::judging::band::{Band, Thresholds};
        use crate::store::artifacts::NewArtifact;
        use crate::store::decision_log::{Outcome, State};
        let store = Store::memory().await.unwrap();
        // A pending pair whose only decision is an ask nobody answered.
        let src = store.insert_corpus("x", "web", None).await.unwrap();
        let made = store
            .insert_artifacts(
                &src.id,
                &[
                    NewArtifact {
                        text: "one".into(),
                        ..Default::default()
                    },
                    NewArtifact {
                        ordinal: 1,
                        text: "two".into(),
                        ..Default::default()
                    },
                ],
            )
            .await
            .unwrap();
        store
            .record_pair(&made[0].id, &made[1].id, 0.91)
            .await
            .unwrap();
        let pair = store.pairs_to_judge("m/v1", 10).await.unwrap()[0].id;
        let pair = pair.to_string();

        // (id, subject, band and state, reason, outcome, answered pick).
        type Shape<'a> = (
            &'static str,
            &'a str,
            (&'static str, &'static str),
            Option<&'static str>,
            Option<&'static str>,
            Option<&'static str>,
        );
        let never_answered: [Shape; 7] = [
            ("waiting", &pair, ("ask", "waiting"), None, None, None),
            (
                "demoted",
                "p2",
                ("ask", "waiting"),
                Some("restricted"),
                None,
                None,
            ),
            (
                "refused",
                "p3",
                ("ask", "waiting"),
                Some("rescue_refused"),
                None,
                None,
            ),
            ("open", "p4", ("ask", "open"), None, None, None),
            ("lapsed", "p5", ("ask", "lapsed"), None, None, None),
            ("left", "p6", ("ask", "done"), None, None, None),
            (
                "changed",
                "p7",
                ("ask", "done"),
                Some("changed"),
                None,
                None,
            ),
        ];
        let answered: [Shape; 5] = [
            (
                "confirmed",
                "p8",
                ("ask", "done"),
                None,
                Some("confirmed"),
                Some("duplicate"),
            ),
            (
                "corrected",
                "p9",
                ("ask", "done"),
                None,
                Some("corrected"),
                Some("distinct"),
            ),
            (
                "undone",
                "p10",
                ("ask", "done"),
                None,
                Some("undone"),
                Some("duplicate"),
            ),
            (
                "midway",
                "p11",
                ("ask", "done"),
                None,
                None,
                Some("duplicate"),
            ),
            (
                "again",
                "p12",
                ("ask", "done"),
                Some("asked_again"),
                Some("confirmed"),
                Some("yes"),
            ),
        ];
        let untouched: [Shape; 3] = [
            ("kept", "p13", ("act", "done"), None, Some("kept"), None),
            (
                "sure",
                "p14",
                ("act", "waiting"),
                Some("unsettled"),
                None,
                None,
            ),
            (
                "weak",
                "p15",
                ("leave", "done"),
                Some("too_long"),
                None,
                None,
            ),
        ];
        for (id, subject, at, reason, outcome, pick) in
            never_answered.iter().chain(&answered).chain(&untouched)
        {
            legacy_decision(&store, id, subject, *at, *reason, *outcome, *pick).await;
        }
        // runtime: test-only rows as the ask line's tuner wrote them: a move and a hold.
        sqlx::query(
            "INSERT INTO decision_thresholds
               (question_id, era, act_at, ask_at, reason, moved_at, act_moved, ask_moved, held)
             VALUES ('pair_relation', 'm/v1', 0.92, 0.66, 'moved', 0, 1, 1, 0),
                    ('pair_relation', 'm/v1', 0.92, 0.90, 'held', 0, 0, 1, 1)",
        )
        .execute(&store.pool)
        .await
        .unwrap();
        assert!(
            store.logged("open").await.is_err(),
            "the shapes above are the ones this binary cannot read"
        );
        assert!(store.pairs_to_judge("m/v1", 10).await.unwrap().is_empty());

        // Twice: the second finds nothing to do.
        for _ in 0..2 {
            store.migrate().await.unwrap();
            for (id, ..) in never_answered {
                let d = store.logged(id).await.unwrap().unwrap();
                assert_eq!(
                    (d.band, d.state, d.reason.as_deref(), d.outcome),
                    (Band::Leave, State::Done, Some("asked_again"), None),
                    "{id}"
                );
                assert_eq!(d.answered_pick, None, "{id}");
            }
            for (id, _, _, reason, outcome, pick) in answered {
                let d = store.logged(id).await.unwrap().unwrap();
                assert_eq!((d.band, d.state), (Band::Act, State::Done), "{id}");
                assert_eq!(
                    (d.reason.as_deref(), d.answered_pick.as_deref()),
                    (reason, pick),
                    "{id}"
                );
                assert_eq!(d.outcome, outcome.and_then(Outcome::parse), "{id}");
            }
            for (id, _, (band, state), reason, ..) in untouched {
                let d = store.logged(id).await.unwrap().unwrap();
                assert_eq!(
                    (d.band.as_str(), d.state.as_str(), d.reason.as_deref()),
                    (band, state, reason),
                    "{id}"
                );
            }
            // runtime: test-only count over values no compiled query names any more.
            let stale: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM decisions
                  WHERE band = 'ask' OR state IN ('open', 'lapsed')",
            )
            .fetch_one(&store.pool)
            .await
            .unwrap();
            assert_eq!(stale, 0);
        }
        // The pair whose question nobody answered is nominated afresh; one settled otherwise
        // would not be.
        let again = store.pairs_to_judge("m/v1", 10).await.unwrap();
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].id.to_string(), pair);
        // The tuner's rows stay: the move is the line in force, the hold is ignored as before.
        assert_eq!(
            store
                .thresholds_in_force("pair_relation", "m/v1")
                .await
                .unwrap(),
            Some(Thresholds {
                act_at: 0.92,
                ask_at: 0.66
            })
        );
        assert_eq!(store.threshold_moves(10).await.unwrap().len(), 1);
        // What a person answered still counts for the line beside the model's kept act.
        let r = store
            .act_record("pair_relation", "m/v1", 0.90, 0.92)
            .await
            .unwrap();
        assert_eq!((r.acted, r.undone), (5, 2));
    }

    #[tokio::test]
    async fn a_base_older_than_the_schema_is_named_before_anything_is_touched() {
        // Checked before applying: the drop would commit and the create fail, losing both indexes.
        let opts = SqliteConnectOptions::from_str("sqlite::memory:")
            .unwrap()
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        // runtime: an older schema, written out by hand for this test.
        sqlx::raw_sql(
            "CREATE TABLE segments (
               id TEXT PRIMARY KEY, corpus_id TEXT NOT NULL, idx INTEGER NOT NULL,
               start_line INTEGER NOT NULL, end_line INTEGER NOT NULL,
               text TEXT NOT NULL DEFAULT '', carry_lines INTEGER NOT NULL DEFAULT 0,
               state TEXT NOT NULL DEFAULT 'pending',
               keep_artifacts INTEGER NOT NULL DEFAULT 0,
               attempts INTEGER NOT NULL DEFAULT 0, last_error TEXT);",
        )
        .execute(&pool)
        .await
        .unwrap();
        let store = Store {
            pool,
            control: control::Control::memory().await.unwrap(),
            subject: TEST_SUBJECT.to_string(),
        };

        let err = store.migrate().await.unwrap_err().to_string();
        assert!(
            err.contains("older than the schema") && err.contains("segments.no_promote"),
            "the operator has to be told which column is missing, not shown \
             a bare column error from the middle of the file: {err}"
        );
        let tables: Vec<(String,)> =
            sqlx::query!(r#"SELECT name AS "name!" FROM sqlite_master WHERE type='table'"#)
                .fetch_all(&store.pool)
                .await
                .map(|v| v.into_iter().map(|r| (r.name,)).collect::<Vec<_>>())
                .unwrap();
        assert!(
            tables.len() == 1,
            "a refused migration must not have applied half the file: {tables:?}"
        );
    }

    #[tokio::test]
    async fn a_fresh_file_database_gets_the_whole_schema() {
        let dir = std::env::temp_dir().join(format!("engram-schema-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("engram.db");
        let store = Store::connect(
            path.to_str().unwrap(),
            control::Control::memory().await.unwrap(),
            TEST_SUBJECT,
        )
        .await
        .unwrap();
        let tables: Vec<(String,)> = sqlx::query!(
            r#"SELECT name AS "name!" FROM sqlite_master WHERE type='table' ORDER BY name"#
        )
        .fetch_all(&store.pool)
        .await
        .map(|v| v.into_iter().map(|r| (r.name,)).collect::<Vec<_>>())
        .unwrap();
        let names: Vec<&str> = tables.iter().map(|t| t.0.as_str()).collect();
        for expected in [
            "artifact_pairs",
            "artifacts",
            "corpora",
            "search_candidates",
            "search_events",
            "segments",
        ] {
            assert!(
                names.contains(&expected),
                "{expected} is missing: {names:?}"
            );
        }
        // A tenant database holds nothing about who may read it.
        for control_side in ["users", "sessions", "api_tokens", "jobs"] {
            assert!(
                !names.contains(&control_side),
                "{control_side} belongs to the control database: {names:?}"
            );
        }

        drop(store);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_schema_parses_into_the_columns_it_declares() {
        let tables = schema_columns(include_str!("schema.sql"));
        let segments = tables
            .iter()
            .find(|(t, _)| t == "segments")
            .expect("segments is in the schema");
        assert_eq!(
            segments.1,
            vec![
                "corpus_id",
                "idx",
                "start_line",
                "end_line",
                "text",
                "carry_lines",
                "state",
                "keep_artifacts",
                "no_promote",
                "attempts",
                "last_error",
            ],
            "comments and the PRIMARY KEY line must not be read as columns"
        );
        assert!(
            tables.len() >= 9,
            "every CREATE TABLE must be found, got {}",
            tables.len()
        );
    }

    #[tokio::test]
    async fn a_database_missing_a_column_is_refused_with_the_column_named() {
        let opts = SqliteConnectOptions::from_str("sqlite::memory:")
            .unwrap()
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        // runtime: builds an older schema than the reference database holds.
        sqlx::query(
            "CREATE TABLE segments (
               corpus_id TEXT NOT NULL, idx INTEGER NOT NULL,
               start_line INTEGER NOT NULL, end_line INTEGER NOT NULL,
               state TEXT NOT NULL DEFAULT 'pending',
               attempts INTEGER NOT NULL DEFAULT 0, last_error TEXT,
               PRIMARY KEY (corpus_id, idx))",
        )
        .execute(&pool)
        .await
        .unwrap();
        let store = Store {
            pool,
            control: control::Control::memory().await.unwrap(),
            subject: TEST_SUBJECT.to_string(),
        };

        let err = store.migrate().await.unwrap_err().to_string();
        assert!(err.contains("segments.text"), "unhelpful message: {err}");
        assert!(err.contains("segments.carry_lines"), "{err}");
    }

    #[tokio::test]
    async fn a_journal_entry_from_before_comes_back_as_the_capture_it_was() {
        let store = Store::memory().await.unwrap();
        let set = |id: String, origin: &'static str, meta: serde_json::Value| {
            let pool = store.pool.clone();
            async move {
                sqlx::query!(
                    "UPDATE corpora SET origin = ?, metadata = ? WHERE id = ?",
                    origin,
                    meta.to_string(),
                    id
                )
                .execute(&pool)
                .await
                .unwrap();
            }
        };
        let filed = store.insert_corpus("Long day.", "web", None).await.unwrap();
        set(
            filed.id.clone(),
            "journal",
            serde_json::json!({"origin_was": "cli", "intent": "journal", "tz": "Europe/Berlin"}),
        )
        .await;
        let typed = store
            .insert_corpus("Quiet evening.", "web", None)
            .await
            .unwrap();
        set(
            typed.id.clone(),
            "journal",
            serde_json::json!({"day": "2026-09-01"}),
        )
        .await;
        let refused = store
            .insert_corpus("The port is 8443.", "web", None)
            .await
            .unwrap();
        set(
            refused.id.clone(),
            "share",
            serde_json::json!({"entry_refused": true}),
        )
        .await;
        let broken = store.insert_corpus("not json", "web", None).await.unwrap();
        sqlx::query!(
            "UPDATE corpora SET origin = 'journal', metadata = 'nope' WHERE id = ?",
            &broken.id
        )
        .execute(&store.pool)
        .await
        .unwrap();

        // A base from before: this build has not been over it yet.
        sqlx::query!("DELETE FROM meta WHERE key = 'journal.retired'")
            .execute(&store.pool)
            .await
            .unwrap();
        store.migrate().await.unwrap();
        store.migrate().await.unwrap();
        assert_eq!(
            store.meta_get("journal.retired").await.unwrap().as_deref(),
            Some("1"),
            "every open scans the captures four times over"
        );

        let c = store.get_corpus(&filed.id).await.unwrap();
        assert_eq!(c.origin, "cli");
        assert_eq!(c.metadata, serde_json::json!({"tz": "Europe/Berlin"}));
        let c = store.get_corpus(&typed.id).await.unwrap();
        assert_eq!(
            c.origin, "web",
            "a day-page entry has no channel but the web"
        );
        assert_eq!(c.metadata, serde_json::json!({}));
        let c = store.get_corpus(&refused.id).await.unwrap();
        assert_eq!(c.origin, "share");
        assert_eq!(c.metadata, serde_json::json!({}));
        let origin: String =
            sqlx::query_scalar!("SELECT origin FROM corpora WHERE id = ?", &broken.id)
                .fetch_one(&store.pool)
                .await
                .unwrap();
        assert_eq!(
            origin, "web",
            "metadata that is not JSON still loses the filing"
        );
    }

    /// The tables of `schema` without the columns `migrator` adds: a base from before all of them.
    /// Tables only; the indexes and triggers come with the migration.
    fn schema_before(schema: &str, migrator: &str) -> String {
        let production = migrator.split("#[cfg(test)]").next().unwrap();
        let added: Vec<(&str, &str)> = production
            .lines()
            .filter_map(|l| l.trim().strip_prefix("\"ALTER TABLE "))
            .filter_map(|l| l.split_once(" ADD COLUMN "))
            .map(|(table, rest)| (table, rest.split(' ').next().unwrap()))
            .collect();
        assert!(added.len() >= 8, "the list was not found: {added:?}");
        let mut dropped = 0;
        let mut out = String::new();
        for block in schema.split("CREATE TABLE IF NOT EXISTS ").skip(1) {
            let (table, body) = block.split_once(" (\n").unwrap();
            let (body, _) = body.split_once("\n)").unwrap();
            let kept: Vec<&str> = body
                .lines()
                .map(|l| l.split("--").next().unwrap().trim())
                .filter(|l| !l.is_empty())
                .filter(|l| {
                    let column = l.split(' ').next().unwrap();
                    let gone = added.contains(&(table, column));
                    dropped += usize::from(gone);
                    !gone
                })
                .collect();
            let columns = kept.join("\n");
            out.push_str(&format!(
                "CREATE TABLE {table} (\n{}\n);\n",
                columns.trim_end_matches(',')
            ));
        }
        assert_eq!(dropped, added.len(), "a column was not in the schema");
        out
    }

    async fn write_base(path: &std::path::Path, schema: String) {
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new().connect_with(opts).await.unwrap();
        // runtime: an older schema, cut down from today's for this test.
        sqlx::raw_sql(sqlx::AssertSqlSafe(schema))
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    }

    /// Both databases from before every added column, opened by this build.
    async fn updated_base(dir: &std::path::Path) -> Store {
        let (knowledge, control) = (dir.join("engram.db"), dir.join("control.db"));
        write_base(
            &knowledge,
            schema_before(include_str!("schema.sql"), include_str!("mod.rs")),
        )
        .await;
        write_base(
            &control,
            schema_before(
                include_str!("control_schema.sql"),
                include_str!("control.rs"),
            ),
        )
        .await;
        let control = control::Control::connect(control.to_str().unwrap())
            .await
            .unwrap();
        control
            .provision(TEST_SUBJECT, Some("someone@example.org"))
            .await
            .unwrap();
        let store = Store::connect(knowledge.to_str().unwrap(), control, TEST_SUBJECT)
            .await
            .unwrap();
        // runtime: reads the live schema of the database at hand.
        let last: String = sqlx::query_scalar(
            "SELECT name FROM pragma_table_info('corpora') ORDER BY cid DESC LIMIT 1",
        )
        .fetch_one(&store.pool)
        .await
        .unwrap();
        assert_eq!(last, "auto_reread_at", "the base has today's column order");
        store
    }

    #[tokio::test]
    async fn an_updated_base_reads_a_corpus_as_it_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let store = updated_base(dir.path()).await;
        let other = store.insert_corpus("another", "web", None).await.unwrap();
        let mut want = store
            .insert_corpus_with_signature(
                "a made up text",
                "cli",
                Some("a title"),
                vec![1, 2, 3],
                Some("https://example.org/a"),
                &serde_json::json!({"tz": "Europe/Berlin"}),
                corpora::Followup::Nothing,
            )
            .await
            .unwrap()
            .into_corpus();
        let id = want.id.clone();
        let meta = serde_json::json!({"tz": "Europe/Berlin", "lang": "de"});
        store.set_corpus_metadata(&id, &meta).await.unwrap();
        store.set_corpus_coverage(&id, Some(0.5)).await.unwrap();
        store
            .set_near_dupe(&id, Some(&other.id), Some(0.75))
            .await
            .unwrap();
        store.retire_corpus(&id, 77).await.unwrap();

        let got = store.get_corpus(&id).await.unwrap();
        want.metadata = meta;
        want.coverage = Some(0.5);
        want.near_dupe_of = Some(other.id.clone());
        want.near_dupe_score = Some(0.75);
        want.updated_at = got.updated_at;
        assert_eq!(format!("{got:?}"), format!("{want:?}"));

        store.mark_auto_reread(&id).await.unwrap();
        let got = store.get_corpus(&id).await.unwrap();
        assert!(got.auto_reread_at.is_some_and(|at| at >= want.created_at));
        want.auto_reread_at = got.auto_reread_at;
        want.updated_at = got.updated_at;
        let want = format!("{want:?}");
        assert_eq!(format!("{got:?}"), want);
        for read in [
            store.find_by_hash(&got.content_hash).await.unwrap(),
            store.list_corpora(10, 0).await.unwrap().into_iter().next(),
            store.list_corpora_after(None, 10).await.unwrap().pop(),
            store.corpora_between(0, i64::MAX).await.unwrap().pop(),
        ] {
            assert_eq!(format!("{:?}", read.unwrap()), want);
        }
    }

    #[tokio::test]
    async fn an_updated_base_reads_an_artifact_as_it_was_written() {
        use artifacts::{ArtifactStatus, CorpusSpan, NewArtifact};
        let dir = tempfile::tempdir().unwrap();
        let store = updated_base(dir.path()).await;
        let corpus = store.insert_corpus("a text", "web", None).await.unwrap();
        let new = |ordinal| NewArtifact {
            ordinal,
            text: format!("part {ordinal}"),
            corpus_span: Some(CorpusSpan {
                start_line: 1,
                end_line: 2,
                source: Default::default(),
            }),
            title: Some("a title".into()),
            category: None,
            tags: vec!["one".into()],
            segment_idx: Some(3),
            caveats: vec!["a caveat".into()],
        };
        let made = store
            .insert_artifacts(&corpus.id, &[new(0), new(1)])
            .await
            .unwrap();
        let (winner, mut want) = (made[0].clone(), made[1].clone());
        let id = want.id.clone();
        store
            .update_artifact_category_by(&id, Some("howto"), "person")
            .await
            .unwrap();
        store
            .set_artifact_flags(&id, &["unchecked".into()], Some("why"))
            .await
            .unwrap();
        assert!(store.mark_embedded(&id, "m", 0).await.unwrap());
        store.set_last_verified_at(&id, 55).await.unwrap();
        store.set_protected(&id, true).await.unwrap();
        store.set_audited(&id, "era").await.unwrap();
        want.category = Some("howto".into());
        want.flags = vec!["unchecked".into()];
        want.flag_detail = Some("why".into());
        want.embed_state = artifacts::EmbedState::Embedded;
        want.embed_model = Some("m".into());
        want.last_verified_at = Some(55);
        want.protected = true;
        let got = store.get_artifact(&id).await.unwrap();
        assert_eq!(format!("{got:?}"), format!("{want:?}"));

        store
            .set_superseded_by(&id, Some(&winner.id))
            .await
            .unwrap();
        let got = store.get_artifact(&id).await.unwrap();
        assert!(got.retired_at.is_some_and(|at| at >= want.created_at));
        want.retired_at = got.retired_at;
        want.superseded_by = Some(winner.id.clone());
        want.status = ArtifactStatus::Superseded;
        assert_eq!(format!("{got:?}"), format!("{want:?}"));
        let listed = store.artifacts_for_corpus(&corpus.id).await.unwrap();
        assert_eq!(format!("{listed:?}"), format!("{:?}", [&winner, &want]));

        store.trash_artifact(&winner.id, 99).await.unwrap();
        let trash = store.trash().await.unwrap();
        assert_eq!(trash.len(), 1);
        assert_eq!((trash[0].0.id.as_str(), trash[0].1), (&*winner.id, 99));
        assert_eq!(trash[0].0.reaped_at, None);
    }

    #[tokio::test]
    async fn an_updated_base_reads_a_moment_as_it_was_written() {
        use moments::{Kind, NewMoment, Source};
        let dir = tempfile::tempdir().unwrap();
        let store = updated_base(dir.path()).await;
        let corpus = store.insert_corpus("a text", "web", None).await.unwrap();
        let new = artifacts::NewArtifact::default();
        let made = store
            .insert_artifacts(&corpus.id, std::slice::from_ref(&new))
            .await
            .unwrap();
        let id = store
            .insert_moment(&NewMoment {
                artifact_id: made[0].id.clone(),
                kind: Kind::Due,
                at: Some(100),
                tz: "UTC".into(),
                rule: Some("FREQ=DAILY".into()),
                source: Source::Classified,
                span: Some("daily".into()),
                series_id: None,
            })
            .await
            .unwrap();
        store.move_moment(&id, 200, "Europe/Berlin").await.unwrap();
        store.move_one(&id, 250, "UTC").await.unwrap();
        store.set_moment_label(&id, Some("a name")).await.unwrap();
        assert!(store.snooze(&id, 300).await.unwrap());
        store
            .mark_notified(std::slice::from_ref(&id), 250)
            .await
            .unwrap();
        let open = store.open_due_for_artifact(&made[0].id).await.unwrap();
        assert_eq!(open.unwrap().id, id);
        assert!(store.mark_done(&id, 400).await.unwrap());

        let got = store.moment(&id).await.unwrap().unwrap();
        assert!(got.moved_at.is_some_and(|at| at >= corpus.created_at));
        assert!(got.created_at >= corpus.created_at);
        let want = moments::Moment {
            id: id.clone(),
            artifact_id: made[0].id.clone(),
            kind: Kind::Due,
            at: Some(250),
            until: None,
            tz: "Europe/Berlin".into(),
            rule: Some("FREQ=DAILY".into()),
            source: Source::Classified,
            span: Some("daily".into()),
            done_at: Some(400),
            snoozed_until: Some(300),
            notified_at: Some(250),
            moved_from: Some(100),
            moved_at: got.moved_at,
            series_id: Some(id.clone()),
            origin_corpus_id: Some(corpus.id.clone()),
            label: Some("a name".into()),
            slot: Some(200),
            created_at: got.created_at,
        };
        assert_eq!(format!("{got:?}"), format!("{want:?}"));

        // Through `held_moments` and back, whose columns stand in another order than here.
        assert_eq!(store.forget_derived_rows(&corpus.id).await.unwrap(), 1);
        let again = store.insert_artifacts(&corpus.id, &[new]).await.unwrap();
        assert_eq!(store.return_held_moments(&corpus.id).await.unwrap(), 1);
        let got = store.moment(&id).await.unwrap().unwrap();
        let want = moments::Moment {
            artifact_id: again[0].id.clone(),
            ..want
        };
        assert_eq!(format!("{got:?}"), format!("{want:?}"));
    }

    #[tokio::test]
    async fn an_updated_base_reads_pairs_and_links_as_they_were_written() {
        use links::{LinkKind, LinkState};
        use pairs::{DecidedBy, Net, PairState};
        let dir = tempfile::tempdir().unwrap();
        let store = updated_base(dir.path()).await;
        let corpus = store.insert_corpus("a text", "web", None).await.unwrap();
        let part = |ordinal| artifacts::NewArtifact {
            ordinal,
            ..Default::default()
        };
        let made = store
            .insert_artifacts(&corpus.id, &[part(0), part(1)])
            .await
            .unwrap();
        let (a, b) = links::canonical(&made[0].id, &made[1].id);

        store
            .record_pair_in(a, b, 0.5, Some(Net::Wide), Some("why"))
            .await
            .unwrap();
        let pair = store.pair_between(a, b).await.unwrap().unwrap();
        assert!(
            store
                .ask_pair_synthesis_by(pair.id, DecidedBy::Operator)
                .await
                .unwrap()
        );
        let pair = store.get_pair(pair.id).await.unwrap();
        assert_eq!((pair.a_id.as_str(), pair.b_id.as_str()), (a, b));
        assert_eq!((pair.score, pair.state), (0.5, PairState::Pending));
        assert_eq!(pair.detail.as_deref(), Some("why"));
        assert_eq!(pair.net, Some(Net::Wide));
        assert!(pair.synthesis_asked);
        assert_eq!(pair.synthesis_by, Some(DecidedBy::Operator));
        assert_eq!((pair.decided_by, pair.moved_at), (None, None));

        store.record_shown_link(a, b, 2.0, 0.0).await.unwrap();
        store
            .set_link_kind(
                a,
                b,
                LinkState::Related,
                Some(LinkKind::Continues),
                Some(true),
                Some((4, 5)),
            )
            .await
            .unwrap();
        let link = store.get_link(a, b).await.unwrap().unwrap();
        assert_eq!((link.weight, link.queries), (2.0, 0));
        assert_eq!(link.state, LinkState::Related);
        assert_eq!((link.judged_rev_a, link.judged_rev_b), (Some(4), Some(5)));
        assert_eq!(link.kind, Some(LinkKind::Continues));
        assert_eq!(link.first_is_a, Some(true));
        assert!(link.shown && link.created_at >= corpus.created_at);
    }

    #[tokio::test]
    async fn an_updated_control_database_reads_users_tokens_and_jobs_as_they_were_written() {
        use crate::web::prefs::{Density, Prefs, Theme};
        let dir = tempfile::tempdir().unwrap();
        let store = updated_base(dir.path()).await;
        let control = &store.control;
        let prefs = Prefs {
            theme: Theme::Dark,
            density: Density::Compact,
        };
        control.set_prefs(TEST_SUBJECT, prefs).await.unwrap();
        let de = crate::infer::lang::Lang::parse("de");
        assert!(de.is_some());
        control.set_lang(TEST_SUBJECT, de).await.unwrap();
        let notify = serde_json::json!({"push": true});
        control.set_notify(TEST_SUBJECT, &notify).await.unwrap();
        assert!(control.bind_issuer(TEST_SUBJECT, "iss").await.unwrap());

        let got = control.prefs(TEST_SUBJECT).await.unwrap();
        assert_eq!((got.theme, got.density), (prefs.theme, prefs.density));
        assert_eq!(control.lang(TEST_SUBJECT).await.unwrap(), de);
        assert_eq!(control.notify(TEST_SUBJECT).await.unwrap(), notify);
        let issuer = control.issuer_of(TEST_SUBJECT).await.unwrap();
        assert_eq!(issuer.as_deref(), Some("iss"));
        let user = control.user(TEST_SUBJECT).await.unwrap().unwrap();
        assert_eq!(user.subject, TEST_SUBJECT);
        assert_eq!(user.email.as_deref(), Some("someone@example.org"));
        assert!(user.created_at > 0);

        control
            .insert_token("t", "a tablet", "a hash", TEST_SUBJECT, Some("agent"))
            .await
            .unwrap();
        let token = control.active_token("t").await.unwrap().unwrap();
        assert_eq!(token.subject, TEST_SUBJECT);
        assert_eq!(token.token_hash, "a hash");
        let listed = control.list_tokens(TEST_SUBJECT).await.unwrap();
        assert_eq!(listed[0].name, "a tablet");
        assert_eq!(listed[0].user_agent.as_deref(), Some("agent"));
        assert_eq!((listed[0].last_used_at, listed[0].revoked_at), (None, None));

        store
            .enqueue(jobs::Stage::Embed, "corpus", "c")
            .await
            .unwrap();
        let job = store.claim_job().await.unwrap().unwrap();
        assert_eq!(job.stage, jobs::Stage::Embed);
        assert_eq!(
            (job.target_kind.as_str(), job.target_id.as_str()),
            ("corpus", "c")
        );
    }
}
