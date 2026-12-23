//! Task executor and parent ("All Task") bookkeeping. Python: `task_executor.py` and `task_helper.py`.

use crate::db::{now_string, status, Set, TaskRow};
use crate::model::{clean_data, normalize_dicts_by_fieldnames, remove_duplicates_by_key};
use crate::scraper::ScraperType;
use crate::server::{scraper_error_message, type_index, Shared};
use serde_json::Value;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

/// Start the polling loop (once per second, like the Python thread).
pub(crate) fn spawn(sh: Arc<Shared>) {
    tokio::spawn(async move {
        let kinds = [
            ScraperType::Browser,
            ScraperType::Request,
            ScraperType::Task,
        ];
        loop {
            for k in kinds {
                if sh.scrapers.iter().any(|s| s.scraper_type == k) {
                    if let Err(e) = process_tasks(&sh, k) {
                        eprintln!("{e}");
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
}

fn process_tasks(sh: &Arc<Shared>, kind: ScraperType) -> Result<(), String> {
    let i = type_index(kind);
    let limit = sh.rate_limit[i];
    let current = sh.capacity[i].load(Ordering::SeqCst);
    if current >= limit {
        return Ok(());
    }
    let tasks = sh
        .db
        .pending(kind.as_str(), (limit - current) as i64)
        .map_err(|e| e.to_string())?;
    if tasks.is_empty() {
        return Ok(());
    }
    let names = sh.names();
    for t in &tasks {
        if sh.scraper(&t.scraper_name).is_none() {
            return Err(scraper_error_message(&names, &t.scraper_name));
        }
    }
    let now = now_string();
    let mut parents = std::collections::BTreeSet::new();
    for t in &tasks {
        sh.db
            .update(
                t.id,
                &[
                    Set::Status(status::IN_PROGRESS),
                    Set::StartedAt(Some(now.clone())),
                ],
                None,
            )
            .map_err(|e| e.to_string())?;
        if let Some(p) = t.parent_task_id {
            parents.insert(p);
        }
    }
    for p in parents {
        sh.db.start_parent(p, &now).map_err(|e| e.to_string())?;
    }
    for t in tasks {
        sh.capacity[i].fetch_add(1, Ordering::SeqCst);
        let sh = sh.clone();
        tokio::spawn(async move { run_task(sh, kind, t).await });
    }
    Ok(())
}

async fn run_task(sh: Arc<Shared>, kind: ScraperType, task: TaskRow) {
    let i = type_index(kind);
    let Some(def) = sh.scraper(&task.scraper_name) else {
        sh.capacity[i].fetch_sub(1, Ordering::SeqCst);
        return;
    };
    let fut = (def.run)(task.data.clone(), task.meta_data.clone());
    // A panic inside the scraper is a failed task, not a dead worker.
    let outcome = match tokio::spawn(fut).await {
        Ok(r) => r,
        Err(e) => Err(format!(
            "Traceback (most recent call last):\n  scraper panicked: {e}"
        )),
    };
    let rdb = sh.remove_duplicates_by(&task.scraper_name);
    let result: Vec<Value> = match outcome {
        Ok(out) => {
            let mut rs = clean_data(&out.value);
            if let Some(k) = &rdb {
                rs = remove_duplicates_by_key(rs, k);
            }
            let cache_it = sh.cache && !out.dont_cache;
            if let Err(e) =
                mark_success(&sh, task.id, &rs, cache_it, &task.scraper_name, &task.data)
            {
                eprintln!("Error in run_task {e}");
            }
            sh.capacity[i].fetch_sub(1, Ordering::SeqCst);
            rs
        }
        Err(log) => {
            sh.capacity[i].fetch_sub(1, Ordering::SeqCst);
            eprintln!("{log}");
            if let Err(e) = mark_failure(&sh, task.id, &log) {
                eprintln!("Error in run_task {e}");
            }
            vec![]
        }
    };
    if task.parent_task_id.is_some() {
        if let Err(e) = update_parent_task(&sh, task.id, result) {
            eprintln!("Error in run_task {e}");
        }
    }
}

fn mark_failure(sh: &Shared, id: i64, log: &str) -> Result<(), String> {
    sh.results
        .save_task(id, &Value::String(log.to_string()))
        .map_err(|e| e.to_string())?;
    sh.db
        .update(
            id,
            &[
                Set::Status(status::FAILED),
                Set::FinishedAt(Some(now_string())),
            ],
            Some(&[status::IN_PROGRESS]),
        )
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn mark_success(
    sh: &Shared,
    id: i64,
    result: &[Value],
    cache: bool,
    scraper: &str,
    data: &Value,
) -> Result<(), String> {
    let value = Value::Array(result.to_vec());
    sh.results
        .save_task(id, &value)
        .map_err(|e| e.to_string())?;
    if cache {
        sh.results
            .save_cached_task(scraper, data, &value)
            .map_err(|e| e.to_string())?;
    }
    let n = sh
        .db
        .update(
            id,
            &[
                Set::ResultCount(result.len() as i64),
                Set::Status(status::COMPLETED),
                Set::FinishedAt(Some(now_string())),
            ],
            Some(&[status::IN_PROGRESS]),
        )
        .map_err(|e| e.to_string())?;
    if n == 0 {
        // aborted while running: no results are kept
        sh.results.delete_task(id);
    }
    Ok(())
}

fn update_parent_task(sh: &Shared, task_id: i64, result: Vec<Value>) -> Result<(), String> {
    let Some(t) = sh.db.get(task_id).map_err(|e| e.to_string())? else {
        return Ok(());
    };
    if let Some(parent) = t.parent_task_id {
        complete_parent_task_if_possible(
            sh,
            parent,
            sh.remove_duplicates_by(&t.scraper_name).as_deref(),
            &result,
        )?;
    }
    Ok(())
}

const DONE: [&str; 3] = [status::COMPLETED, status::FAILED, status::ABORTED];

fn all_children_done(sh: &Shared, parent: i64) -> Result<bool, String> {
    let done = sh
        .db
        .count_children(parent, None, Some(&DONE))
        .map_err(|e| e.to_string())?;
    let all = sh
        .db
        .count_children(parent, None, None)
        .map_err(|e| e.to_string())?;
    Ok(done == all)
}

fn failed_children(sh: &Shared, parent: i64, except: Option<i64>) -> Result<i64, String> {
    sh.db
        .count_children(parent, except, Some(&[status::FAILED]))
        .map_err(|e| e.to_string())
}

fn complete_parent_task_if_possible(
    sh: &Shared,
    parent: i64,
    rdb: Option<&str>,
    result: &[Value],
) -> Result<(), String> {
    let parent_task = sh.db.get(parent).map_err(|e| e.to_string())?;
    // may have been deleted or aborted meanwhile
    let Some(p) =
        parent_task.filter(|p| p.status == status::PENDING || p.status == status::IN_PROGRESS)
    else {
        return Ok(());
    };
    if !result.is_empty() {
        sh.results
            .append_all_task(p.id, result)
            .map_err(|e| e.to_string())?;
        sh.db
            .add_result_count(p.id, result.len() as i64)
            .map_err(|e| e.to_string())?;
    }
    if all_children_done(sh, parent)? {
        let st = if failed_children(sh, parent, None)? > 0 {
            status::FAILED
        } else {
            status::COMPLETED
        };
        read_clean_save_task(sh, parent, rdb, st)?;
    }
    Ok(())
}

/// Python: `TaskHelper.read_clean_save_task`.
pub(crate) fn read_clean_save_task(
    sh: &Shared,
    parent: i64,
    rdb: Option<&str>,
    st: &str,
) -> Result<(), String> {
    let mut rs =
        normalize_dicts_by_fieldnames(sh.results.get_all_task(parent, None).unwrap_or_default());
    if let Some(k) = rdb {
        rs = remove_duplicates_by_key(rs, k);
    }
    sh.results
        .save_all_task(parent, &rs)
        .map_err(|e| e.to_string())?;
    sh.db
        .update(
            parent,
            &[
                Set::ResultCount(rs.len() as i64),
                Set::Status(st),
                Set::FinishedAt(Some(now_string())),
            ],
            None,
        )
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Python: `TaskHelper.collect_and_save_all_task`.
pub(crate) fn collect_and_save_all_task(
    sh: &Shared,
    parent: i64,
    except: Option<i64>,
    rdb: Option<&str>,
    st: &str,
) -> Result<(), String> {
    let ids = sh
        .db
        .completed_child_ids(parent, except)
        .map_err(|e| e.to_string())?;
    let mut all: Vec<Value> = Vec::new();
    for r in sh.results.get_tasks(&ids) {
        if let Value::Array(a) = r {
            all.extend(a);
        }
    }
    let mut rs = normalize_dicts_by_fieldnames(all);
    if let Some(k) = rdb {
        rs = remove_duplicates_by_key(rs, k);
    }
    sh.results
        .save_all_task(parent, &rs)
        .map_err(|e| e.to_string())?;
    sh.db
        .update(
            parent,
            &[
                Set::ResultCount(rs.len() as i64),
                Set::Status(st),
                Set::FinishedAt(Some(now_string())),
            ],
            None,
        )
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Python: `TaskExecutor.complete_as_much_all_task_as_possible`.
pub(crate) fn complete_as_much_all_task_as_possible(
    sh: &Shared,
    parent: i64,
    rdb: Option<&str>,
) -> Result<(), String> {
    let st = if all_children_done(sh, parent)? {
        if failed_children(sh, parent, None)? > 0 {
            status::FAILED
        } else {
            status::COMPLETED
        }
    } else {
        status::IN_PROGRESS
    };
    collect_and_save_all_task(sh, parent, None, rdb, st)
}

fn abort_one(sh: &Shared, id: i64) -> Result<usize, String> {
    sh.db
        .set_finished_if_unset("id = ?2", id, &now_string())
        .map_err(|e| e.to_string())?;
    sh.db
        .update(id, &[Set::Status(status::ABORTED)], None)
        .map_err(|e| e.to_string())
}

/// What a deleted/aborted child means for its parent (shared by `delete_task` and `abort_task`).
fn settle_parent(
    sh: &Shared,
    task_id: i64,
    parent: i64,
    rdb: Option<&str>,
    parent_without_siblings: impl Fn() -> Result<(), String>,
) -> Result<(), String> {
    let all = sh
        .db
        .count_children(parent, Some(task_id), None)
        .map_err(|e| e.to_string())?;
    if all == 0 {
        return parent_without_siblings();
    }
    let executing = sh
        .db
        .count_children(
            parent,
            Some(task_id),
            Some(&[status::PENDING, status::IN_PROGRESS]),
        )
        .map_err(|e| e.to_string())?;
    if executing > 0 {
        return Ok(());
    }
    let aborted = sh
        .db
        .count_children(parent, Some(task_id), Some(&[status::ABORTED]))
        .map_err(|e| e.to_string())?;
    if aborted == all {
        abort_one(sh, parent)?;
        return Ok(());
    }
    let st = if failed_children(sh, parent, Some(task_id))? > 0 {
        status::FAILED
    } else {
        status::COMPLETED
    };
    collect_and_save_all_task(sh, parent, Some(task_id), rdb, st)
}

fn delete_row(sh: &Shared, id: i64, is_all: bool) -> Result<(), String> {
    sh.db.delete(id).map_err(|e| e.to_string())?;
    if is_all {
        sh.results.delete_all_task(id);
    } else {
        sh.results.delete_task(id);
    }
    Ok(())
}

/// Python: `routes_db_logic.delete_task`.
pub(crate) fn delete_task(
    sh: &Shared,
    id: i64,
    is_all: bool,
    parent: Option<i64>,
    rdb: Option<&str>,
) -> Result<(), String> {
    if is_all {
        let ids = sh.db.child_ids(id).map_err(|e| e.to_string())?;
        sh.db.delete_children(id).map_err(|e| e.to_string())?;
        sh.results.delete_tasks(&ids);
    } else if let Some(p) = parent {
        settle_parent(sh, id, p, rdb, || delete_row(sh, p, true))?;
    }
    delete_row(sh, id, is_all)
}

/// Python: `routes_db_logic.abort_task`.
pub(crate) fn abort_task(
    sh: &Shared,
    id: i64,
    is_all: bool,
    parent: Option<i64>,
    rdb: Option<&str>,
) -> Result<(), String> {
    if is_all {
        sh.db
            .abort_children(id, &now_string())
            .map_err(|e| e.to_string())?;
    } else if let Some(p) = parent {
        settle_parent(sh, id, p, rdb, || abort_one(sh, p).map(|_| ()))?;
    }
    abort_one(sh, id).map(|_| ())
}
