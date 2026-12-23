//! The task table. Same schema and value formats as botasaurus_server's SQLAlchemy model (`tasks`), so a `db.sqlite3` file is
//! interchangeable between the Python and the Rust server.

use chrono::{NaiveDateTime, Utc};
use rusqlite::{params, params_from_iter, types::Value as Sql, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::Mutex;

pub mod status {
    pub const PENDING: &str = "pending";
    pub const IN_PROGRESS: &str = "in_progress";
    pub const COMPLETED: &str = "completed";
    pub const FAILED: &str = "failed";
    pub const ABORTED: &str = "aborted";
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS tasks (
    id INTEGER NOT NULL,
    status VARCHAR,
    sort_id INTEGER,
    task_name VARCHAR,
    scraper_name VARCHAR,
    scraper_type VARCHAR,
    is_all_task BOOLEAN,
    is_sync BOOLEAN,
    parent_task_id INTEGER,
    started_at DATETIME,
    finished_at DATETIME,
    data JSON,
    meta_data JSON,
    result_count INTEGER,
    created_at DATETIME DEFAULT (CURRENT_TIMESTAMP),
    updated_at DATETIME DEFAULT (CURRENT_TIMESTAMP),
    PRIMARY KEY (id),
    FOREIGN KEY(parent_task_id) REFERENCES tasks (id)
);
CREATE INDEX IF NOT EXISTS ix_tasks_status ON tasks (status);
CREATE INDEX IF NOT EXISTS ix_tasks_sort_id ON tasks (sort_id);
CREATE INDEX IF NOT EXISTS ix_tasks_task_name ON tasks (task_name);
CREATE INDEX IF NOT EXISTS ix_tasks_scraper_name ON tasks (scraper_name);
CREATE INDEX IF NOT EXISTS ix_tasks_scraper_type ON tasks (scraper_type);
CREATE INDEX IF NOT EXISTS ix_tasks_is_all_task ON tasks (is_all_task);
CREATE INDEX IF NOT EXISTS ix_tasks_is_sync ON tasks (is_sync);
";

/// A `datetime.now(timezone.utc)` as SQLAlchemy stores it.
pub fn now_string() -> String {
    Utc::now()
        .naive_utc()
        .format("%Y-%m-%d %H:%M:%S%.6f")
        .to_string()
}

pub fn parse_ts(s: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f")
        .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f"))
        .ok()
}

/// Python `datetime.isoformat()` of a naive datetime: no fraction when the microseconds are 0.
pub fn isoformat(s: &str) -> String {
    match parse_ts(s) {
        Some(d) if d.and_utc().timestamp_subsec_micros() == 0 => {
            d.format("%Y-%m-%dT%H:%M:%S").to_string()
        }
        Some(d) => d.format("%Y-%m-%dT%H:%M:%S%.6f").to_string(),
        None => s.to_string(),
    }
}

#[derive(Debug, Clone)]
pub struct TaskRow {
    pub id: i64,
    pub status: String,
    pub sort_id: i64,
    pub task_name: Option<String>,
    pub scraper_name: String,
    pub scraper_type: String,
    pub is_all_task: bool,
    pub is_sync: bool,
    pub parent_task_id: Option<i64>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub data: Value,
    pub meta_data: Value,
    pub result_count: i64,
    pub created_at: String,
    pub updated_at: String,
}

/// What to insert.
#[derive(Debug, Clone)]
pub struct NewTask {
    pub status: &'static str,
    pub sort_id: i64,
    pub task_name: Option<String>,
    pub scraper_name: String,
    pub scraper_type: String,
    pub is_all_task: bool,
    pub is_sync: bool,
    pub parent_task_id: Option<i64>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub data: Value,
    pub meta_data: Value,
    pub result_count: i64,
}

const COLS: &str = "id, status, sort_id, task_name, scraper_name, scraper_type, is_all_task, is_sync, parent_task_id, started_at, finished_at, data, meta_data, result_count, created_at, updated_at";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TaskRow> {
    let json = |i: usize| -> Value {
        r.get::<_, Option<String>>(i)
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or(Value::Null)
    };
    Ok(TaskRow {
        id: r.get(0)?,
        status: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
        sort_id: r.get::<_, Option<i64>>(2)?.unwrap_or(0),
        task_name: r.get(3)?,
        scraper_name: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
        scraper_type: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
        is_all_task: r.get::<_, Option<bool>>(6)?.unwrap_or(false),
        is_sync: r.get::<_, Option<bool>>(7)?.unwrap_or(false),
        parent_task_id: r.get(8)?,
        started_at: r.get(9)?,
        finished_at: r.get(10)?,
        data: json(11),
        meta_data: json(12),
        result_count: r.get::<_, Option<i64>>(13)?.unwrap_or(0),
        created_at: r.get::<_, Option<String>>(14)?.unwrap_or_default(),
        updated_at: r.get::<_, Option<String>>(15)?.unwrap_or_default(),
    })
}

pub struct Db {
    conn: Mutex<Connection>,
}

/// A column to set in [`Db::update`].
pub enum Set<'a> {
    Status(&'a str),
    StartedAt(Option<String>),
    FinishedAt(Option<String>),
    ResultCount(i64),
}

impl Db {
    pub fn open(path: &Path) -> rusqlite::Result<Db> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(30))?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=OFF;")?;
        conn.execute_batch(SCHEMA)?;
        Ok(Db {
            conn: Mutex::new(conn),
        })
    }

    pub fn memory() -> rusqlite::Result<Db> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA)?;
        Ok(Db {
            conn: Mutex::new(conn),
        })
    }

    fn c(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn insert(&self, t: &NewTask) -> rusqlite::Result<i64> {
        let c = self.c();
        c.execute(
            "INSERT INTO tasks (status, sort_id, task_name, scraper_name, scraper_type, is_all_task, is_sync, parent_task_id, started_at, finished_at, data, meta_data, result_count)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![t.status, t.sort_id, t.task_name, t.scraper_name, t.scraper_type, t.is_all_task, t.is_sync, t.parent_task_id, t.started_at, t.finished_at, t.data.to_string(), t.meta_data.to_string(), t.result_count],
        )?;
        Ok(c.last_insert_rowid())
    }

    pub fn get(&self, id: i64) -> rusqlite::Result<Option<TaskRow>> {
        self.c()
            .query_row(
                &format!("SELECT {COLS} FROM tasks WHERE id = ?1"),
                [id],
                row,
            )
            .optional()
    }

    pub fn get_many(&self, ids: &[i64]) -> rusqlite::Result<Vec<TaskRow>> {
        let mut out = Vec::new();
        for id in ids {
            if let Some(t) = self.get(*id)? {
                out.push(t);
            }
        }
        Ok(out)
    }

    /// `UPDATE tasks SET ... WHERE id = ? [AND status IN (...)]`; `updated_at` follows (SQLAlchemy `onupdate`). Returns rows changed.
    pub fn update(
        &self,
        id: i64,
        sets: &[Set<'_>],
        in_status: Option<&[&str]>,
    ) -> rusqlite::Result<usize> {
        let mut cols = Vec::new();
        let mut vals: Vec<Sql> = Vec::new();
        for s in sets {
            let (c, v) = match s {
                Set::Status(x) => ("status", Sql::Text((*x).to_string())),
                Set::StartedAt(x) => ("started_at", x.clone().map_or(Sql::Null, Sql::Text)),
                Set::FinishedAt(x) => ("finished_at", x.clone().map_or(Sql::Null, Sql::Text)),
                Set::ResultCount(n) => ("result_count", Sql::Integer(*n)),
            };
            cols.push(format!("{c} = ?{}", vals.len() + 1));
            vals.push(v);
        }
        cols.push("updated_at = CURRENT_TIMESTAMP".into());
        let mut sql = format!(
            "UPDATE tasks SET {} WHERE id = ?{}",
            cols.join(", "),
            vals.len() + 1
        );
        vals.push(Sql::Integer(id));
        if let Some(st) = in_status {
            let ph: Vec<String> = (0..st.len())
                .map(|i| format!("?{}", vals.len() + 1 + i))
                .collect();
            sql += &format!(" AND status IN ({})", ph.join(", "));
            vals.extend(st.iter().map(|s| Sql::Text((*s).to_string())));
        }
        self.c().execute(&sql, params_from_iter(vals))
    }

    /// `result_count = result_count + n`.
    pub fn add_result_count(&self, id: i64, n: i64) -> rusqlite::Result<()> {
        self.c().execute("UPDATE tasks SET result_count = COALESCE(result_count, 0) + ?1, updated_at = CURRENT_TIMESTAMP WHERE id = ?2", params![n, id]).map(|_| ())
    }

    pub fn set_finished_if_unset(
        &self,
        where_sql: &str,
        id: i64,
        now: &str,
    ) -> rusqlite::Result<usize> {
        self.c().execute(&format!("UPDATE tasks SET finished_at = ?1, updated_at = CURRENT_TIMESTAMP WHERE {where_sql} AND finished_at IS NULL"), params![now, id])
    }

    /// Parent tasks start when their first child does (`started_at IS NULL` only).
    pub fn start_parent(&self, id: i64, now: &str) -> rusqlite::Result<usize> {
        self.c().execute("UPDATE tasks SET status = 'in_progress', started_at = ?1, updated_at = CURRENT_TIMESTAMP WHERE id = ?2 AND started_at IS NULL", params![now, id])
    }

    pub fn delete(&self, id: i64) -> rusqlite::Result<()> {
        self.c()
            .execute("DELETE FROM tasks WHERE id = ?1", [id])
            .map(|_| ())
    }

    pub fn child_ids(&self, parent: i64) -> rusqlite::Result<Vec<i64>> {
        let c = self.c();
        let mut st = c.prepare("SELECT id FROM tasks WHERE parent_task_id = ?1")?;
        let r = st.query_map([parent], |r| r.get(0))?.collect();
        r
    }

    pub fn delete_children(&self, parent: i64) -> rusqlite::Result<()> {
        self.c()
            .execute("DELETE FROM tasks WHERE parent_task_id = ?1", [parent])
            .map(|_| ())
    }

    /// Counts of children of `parent` (excluding `except`) with the given statuses (`None` = any).
    pub fn count_children(
        &self,
        parent: i64,
        except: Option<i64>,
        statuses: Option<&[&str]>,
    ) -> rusqlite::Result<i64> {
        let mut sql = "SELECT COUNT(*) FROM tasks WHERE parent_task_id = ?1".to_string();
        let mut vals: Vec<Sql> = vec![Sql::Integer(parent)];
        if let Some(e) = except {
            vals.push(Sql::Integer(e));
            sql += &format!(" AND id != ?{}", vals.len());
        }
        if let Some(st) = statuses {
            let ph: Vec<String> = (0..st.len())
                .map(|i| format!("?{}", vals.len() + 1 + i))
                .collect();
            sql += &format!(" AND status IN ({})", ph.join(", "));
            vals.extend(st.iter().map(|s| Sql::Text((*s).to_string())));
        }
        self.c()
            .query_row(&sql, params_from_iter(vals), |r| r.get(0))
    }

    pub fn completed_child_ids(
        &self,
        parent: i64,
        except: Option<i64>,
    ) -> rusqlite::Result<Vec<i64>> {
        let c = self.c();
        let mut st = c.prepare("SELECT id FROM tasks WHERE parent_task_id = ?1 AND status = 'completed' AND (?2 IS NULL OR id != ?2) ORDER BY id")?;
        let r = st
            .query_map(params![parent, except], |r| r.get(0))?
            .collect();
        r
    }

    pub fn abort_children(&self, parent: i64, now: &str) -> rusqlite::Result<()> {
        let c = self.c();
        c.execute("UPDATE tasks SET finished_at = ?1, updated_at = CURRENT_TIMESTAMP WHERE parent_task_id = ?2 AND finished_at IS NULL", params![now, parent])?;
        c.execute("UPDATE tasks SET status = 'aborted', updated_at = CURRENT_TIMESTAMP WHERE parent_task_id = ?1", [parent]).map(|_| ())
    }

    pub fn total_count(&self) -> rusqlite::Result<i64> {
        self.c()
            .query_row("SELECT COUNT(*) FROM tasks", [], |r| r.get(0))
    }

    /// One page of tasks, newest `sort_id` first.
    pub fn page(&self, offset: i64, limit: i64) -> rusqlite::Result<Vec<TaskRow>> {
        let c = self.c();
        let mut st = c.prepare(&format!(
            "SELECT {COLS} FROM tasks ORDER BY sort_id DESC LIMIT ?1 OFFSET ?2"
        ))?;
        let r = st.query_map(params![limit, offset], row)?.collect();
        r
    }

    /// Pending non-"all" tasks of a scraper type, `sort_id` desc, synchronous first.
    pub fn pending(&self, scraper_type: &str, limit: i64) -> rusqlite::Result<Vec<TaskRow>> {
        let c = self.c();
        let mut st = c.prepare(&format!(
            "SELECT {COLS} FROM tasks WHERE status = 'pending' AND scraper_type = ?1 AND is_all_task = 0 ORDER BY sort_id DESC, is_sync DESC LIMIT ?2"
        ))?;
        let r = st.query_map(params![scraper_type, limit], row)?.collect();
        r
    }

    /// Startup repair: drop sync tasks that were pending/in progress, requeue the rest.
    pub fn fix_in_progress(&self) -> rusqlite::Result<()> {
        let c = self.c();
        c.execute(
            "DELETE FROM tasks WHERE is_sync = 1 AND status IN ('pending', 'in_progress')",
            [],
        )?;
        c.execute("UPDATE tasks SET status = 'pending', started_at = NULL, finished_at = NULL, updated_at = CURRENT_TIMESTAMP WHERE status = 'in_progress'", []).map(|_| ())
    }

    pub fn any_finished(
        &self,
        pending: &[i64],
        progress: &[i64],
        all_tasks: &[(i64, i64)],
    ) -> rusqlite::Result<bool> {
        let c = self.c();
        let mut conds: Vec<String> = Vec::new();
        let mut vals: Vec<Sql> = Vec::new();
        let list = |ids: &[i64], vals: &mut Vec<Sql>| {
            ids.iter()
                .map(|i| {
                    vals.push(Sql::Integer(*i));
                    format!("?{}", vals.len())
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        if !pending.is_empty() {
            let l = list(pending, &mut vals);
            conds.push(format!("(id IN ({l}) AND status != 'pending')"));
        }
        if !progress.is_empty() {
            let l = list(progress, &mut vals);
            conds.push(format!("(id IN ({l}) AND status != 'in_progress')"));
        }
        for (id, rc) in all_tasks {
            vals.push(Sql::Integer(*id));
            let a = vals.len();
            vals.push(Sql::Integer(*rc));
            conds.push(format!("(id = ?{a} AND result_count > ?{})", vals.len()));
        }
        if conds.is_empty() {
            return Ok(false);
        }
        let sql = format!("SELECT 1 FROM tasks WHERE {} LIMIT 1", conds.join(" OR "));
        Ok(c.query_row(&sql, params_from_iter(vals), |_| Ok(()))
            .optional()?
            .is_some())
    }

    pub fn is_completed_or_failed(&self, id: i64) -> rusqlite::Result<bool> {
        Ok(self
            .c()
            .query_row(
                "SELECT 1 FROM tasks WHERE id = ?1 AND status IN ('completed', 'failed')",
                [id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    pub fn updated(&self, id: i64) -> rusqlite::Result<Option<(String, String)>> {
        self.c()
            .query_row(
                "SELECT updated_at, status FROM tasks WHERE id = ?1",
                [id],
                |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    ))
                },
            )
            .optional()
    }
}

/// `{"result": ...}` placeholder keys etc. live in `model.rs`; this keeps the JSON helpers together.
pub fn obj(pairs: Vec<(&str, Value)>) -> Value {
    let mut m = Map::new();
    for (k, v) in pairs {
        m.insert(k.to_string(), v);
    }
    json!(m)
}
