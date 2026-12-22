//! Bounded, order-preserving parallel map (tokio `Semaphore` + `JoinSet`).
//! At most `limit` tasks exist at once, so memory stays flat for huge inputs.

use gc_utils::{Error, Result};
use std::future::Future;
use std::sync::Arc;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

/// Run `f` over `items` with at most `limit` in flight; results keep input order.
/// The first `Err` aborts the remaining work and is returned (like joblib re-raising).
pub async fn bounded_map<T, R, F, Fut>(items: Vec<T>, limit: usize, f: F) -> Result<Vec<R>>
where
    T: Send + 'static,
    R: Send + 'static,
    F: Fn(T) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<R>> + Send + 'static,
{
    let n = items.len();
    let f = Arc::new(f);
    let sem = Arc::new(Semaphore::new(limit.max(1)));
    let mut set: JoinSet<(usize, Result<R>)> = JoinSet::new();
    let mut out: Vec<Option<R>> = (0..n).map(|_| None).collect();

    fn absorb<R>(
        out: &mut [Option<R>],
        joined: std::result::Result<(usize, Result<R>), tokio::task::JoinError>,
    ) -> Result<()> {
        let (i, r) = joined.map_err(|e| Error::Runtime(format!("task panicked: {e}")))?;
        out[i] = Some(r?);
        Ok(())
    }

    for (i, item) in items.into_iter().enumerate() {
        let permit = sem.clone().acquire_owned().await.expect("semaphore open");
        while let Some(done) = set.try_join_next() {
            if let Err(e) = absorb(&mut out, done) {
                set.abort_all();
                return Err(e);
            }
        }
        let f = f.clone();
        set.spawn(async move {
            let r = f(item).await;
            drop(permit);
            (i, r)
        });
    }
    while let Some(done) = set.join_next().await {
        if let Err(e) = absorb(&mut out, done) {
            set.abort_all();
            return Err(e);
        }
    }
    Ok(out
        .into_iter()
        .map(|o| o.expect("every slot filled"))
        .collect())
}
