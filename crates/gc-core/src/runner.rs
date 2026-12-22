//! Pieces shared by the `@task`, `@browser` and (later) `@request` runners:
//! the order-preserving batch runner, `run_async` and `async_queue` handles.

use crate::dyn_opt::Dyn;
use crate::par::bounded_map;
use gc_utils::{py_json_dumps, Error, Result};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

static PRINTED_RUNNING: AtomicBool = AtomicBool::new(false);

/// Python: `print_running()` — "Running" once per process.
pub fn print_running() {
    if !PRINTED_RUNNING.swap(true, Ordering::SeqCst) {
        println!("Running");
    }
}

/// Python wrapper semantics: a JSON array is processed item by item (sequentially, or up to
/// `parallel` at once keeping input order); anything else is wrapped, run, and unwrapped.
/// `noun` is `"Requests"` or `"Browsers"` in the `Running {n} {noun} in Parallel` message that
/// Python prints when `parallel` is a function.
pub(crate) async fn run_items<F, Fut>(
    data: &Value,
    parallel: Option<&Dyn<usize>>,
    noun: &str,
    f: F,
) -> Result<Value>
where
    F: Fn(Value) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Value>> + Send + 'static,
{
    let (items, return_first) = match data {
        Value::Array(a) => (a.clone(), false),
        other => (vec![other.clone()], true),
    };
    let workers = parallel.map(|p| p.resolve(data)).unwrap_or(0);
    let n = if workers <= 1 {
        1
    } else {
        items.len().min(workers)
    };
    let results: Vec<Value> = if n <= 1 {
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            out.push(f(item).await?);
        }
        out
    } else {
        if parallel.is_some_and(Dyn::is_fn) {
            println!("Running {n} {noun} in Parallel");
        }
        bounded_map(items, n, f).await?
    };
    Ok(if return_first {
        results.into_iter().next().unwrap_or(Value::Null)
    } else {
        Value::Array(results)
    })
}

/// Python: `AsyncResult` (`.get()` and `.is_completed()`).
pub struct AsyncResult {
    handle: JoinHandle<Result<Value>>,
    completed: Arc<AtomicBool>,
}

impl AsyncResult {
    pub(crate) fn spawn(fut: impl Future<Output = Result<Value>> + Send + 'static) -> Self {
        let completed = Arc::new(AtomicBool::new(false));
        let flag = completed.clone();
        let handle = tokio::spawn(async move {
            let r = fut.await;
            flag.store(true, Ordering::SeqCst);
            r
        });
        AsyncResult { handle, completed }
    }
}

impl AsyncResult {
    /// Python: `.is_completed()`
    pub fn is_completed(&self) -> bool {
        self.completed.load(Ordering::SeqCst)
    }
    /// Python: `.get()` — wait for the result.
    pub async fn get(self) -> Result<Value> {
        self.handle
            .await
            .map_err(|e| Error::Runtime(e.to_string()))?
    }
}

/// Python: `AsyncQueueResult` (`.put(items)` deduplicated by value, `.get()`).
pub struct AsyncQueue {
    tx: Option<mpsc::UnboundedSender<Value>>,
    seen: Mutex<HashSet<String>>,
    worker: Option<JoinHandle<Result<Vec<Value>>>>,
}

/// Runs one queued item: `Value` (item or list) in, result (value or list) out.
pub(crate) type QueueRun = Arc<dyn Fn(Value) -> BoxFuture<Result<Value>> + Send + Sync>;
/// Called once at `get()` with (all original items, flattened results) — writes the output files.
pub(crate) type QueueFinish = Arc<dyn Fn(Value, Value) -> BoxFuture<Result<()>> + Send + Sync>;

impl AsyncQueue {
    /// The worker loop of Python's `async_wrapper`: items are processed one `put` at a time, in order.
    pub(crate) fn spawn(
        run: impl Fn(Value) -> BoxFuture<Result<Value>> + Send + Sync + 'static,
        finish: impl Fn(Value, Value) -> BoxFuture<Result<()>> + Send + Sync + 'static,
    ) -> AsyncQueue {
        let (run, finish): (QueueRun, QueueFinish) = (Arc::new(run), Arc::new(finish));
        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        let worker = tokio::spawn(async move {
            let mut original: Vec<Value> = Vec::new();
            let mut results: Vec<Value> = Vec::new();
            while let Some(item) = rx.recv().await {
                let is_list = item.is_array();
                match &item {
                    Value::Array(a) => original.extend(a.iter().cloned()),
                    other => original.push(other.clone()),
                }
                match run(item).await? {
                    Value::Array(a) if is_list => results.extend(a),
                    other => results.push(other),
                }
            }
            // Python `flatten`: one level.
            let flat: Vec<Value> = results
                .into_iter()
                .flat_map(|v| match v {
                    Value::Array(a) => a,
                    other => vec![other],
                })
                .collect();
            finish(Value::Array(original), Value::Array(flat.clone())).await?;
            Ok(flat)
        });
        AsyncQueue {
            tx: Some(tx),
            seen: Mutex::new(HashSet::new()),
            worker: Some(worker),
        }
    }

    /// Python: `.put(items)`. Items already seen (by value) are dropped.
    /// Errors after [`AsyncQueue::get`] was called.
    pub fn put(&self, items: impl Serialize) -> Result<()> {
        let tx = self
            .tx
            .as_ref()
            .ok_or_else(|| Error::Runtime("Cannot put items after get() was called".into()))?;
        let items = serde_json::to_value(items)?;
        let mut seen = self.seen.lock().unwrap();
        let mut keep = |v: &Value| seen.insert(py_json_dumps(v));
        let to_send = match items {
            Value::Array(a) => Value::Array(a.into_iter().filter(|v| keep(v)).collect()),
            single => {
                if keep(&single) {
                    single
                } else {
                    return Ok(());
                }
            }
        };
        if matches!(&to_send, Value::Array(a) if a.is_empty()) {
            return Ok(());
        }
        tx.send(to_send)
            .map_err(|_| Error::Runtime("queue worker has stopped".into()))
    }

    /// Python: `.get()` — finish, join, and return the flattened results.
    pub async fn get(&mut self) -> Result<Vec<Value>> {
        self.tx.take();
        match self.worker.take() {
            Some(w) => w.await.map_err(|e| Error::Runtime(e.to_string()))?,
            None => Err(Error::Runtime("get() was already called".into())),
        }
    }
}
