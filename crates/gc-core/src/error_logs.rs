//! Python: `save_error_logs` / `clean_error_logs` in `decorators_common.py`.
//! Layout: `error_logs/<YYYY-mm-dd_HH-MM-SS>/{error.log, page.html, screenshot.png}`;
//! the newest 10 folders are kept.

use chrono::{Local, NaiveDateTime};
use gc_utils::Result;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

static DIR: RwLock<Option<PathBuf>> = RwLock::new(None);

/// Override the error-logs directory (default `error_logs`, relative to the cwd).
pub fn set_error_logs_directory(dir: impl Into<PathBuf>) {
    *DIR.write().unwrap() = Some(dir.into());
}

pub fn error_logs_directory() -> PathBuf {
    DIR.read()
        .unwrap()
        .clone()
        .unwrap_or_else(|| PathBuf::from("error_logs"))
}

const FMT: &str = "%Y-%m-%d_%H-%M-%S";

fn to_time(name: &str) -> NaiveDateTime {
    NaiveDateTime::parse_from_str(name, FMT).unwrap_or_else(|_| {
        // Python: unparsable names (e.g. .DS_Store) get an old date so they are deleted first.
        NaiveDateTime::parse_from_str("2021-01-01_10-00-00", FMT).expect("valid constant")
    })
}

/// Python: `clean_error_logs(error_logs_dir, to_time)` — keep the newest 10 folders.
pub fn clean_error_logs(dir: &Path) -> Result<()> {
    let mut names: Vec<String> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_by_key(|n| std::cmp::Reverse(to_time(n)));
    for n in names.into_iter().skip(10) {
        let _ = std::fs::remove_dir_all(dir.join(n));
    }
    Ok(())
}

/// Python: `save_error_logs(exception_log, driver=None)` (driver artefacts arrive with Phase 2).
/// Returns the folder written.
pub fn save_error_logs(exception_log: &str) -> Result<PathBuf> {
    let main = error_logs_directory();
    std::fs::create_dir_all(&main)?;
    let dir = main.join(Local::now().format(FMT).to_string());
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("error.log"), exception_log)?;
    clean_error_logs(&main)?;
    Ok(dir)
}

/// Python: `save_error_logs(exception_log, driver)` — also writes `page.html` and `screenshot.png`.
/// Failures to read the page or take the screenshot are printed, never raised (like Python).
pub async fn save_error_logs_for_driver(
    exception_log: &str,
    driver: &gc_driver::Driver,
) -> Result<PathBuf> {
    let log = exception_log.to_string();
    let dir = tokio::task::spawn_blocking(move || -> Result<PathBuf> {
        let main = error_logs_directory();
        std::fs::create_dir_all(&main)?;
        let dir = main.join(Local::now().format(FMT).to_string());
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("error.log"), log)?;
        Ok(dir)
    })
    .await
    .map_err(|e| gc_utils::Error::Runtime(e.to_string()))??;

    // Python `get_page_source_safe`
    let html = match driver.page_html().await {
        Ok(h) => h,
        Err(e) => {
            println!("Error getting page source: {e}");
            "<html><body><p>Error in getting page source.</p></body></html>".to_string()
        }
    };
    tokio::fs::write(dir.join("page.html"), html).await?;
    if let Err(e) = driver
        .save_screenshot(Some(&dir.join("screenshot.png").display().to_string()))
        .await
    {
        println!("Error saving screenshot: {e}");
    }
    let main = error_logs_directory();
    tokio::task::spawn_blocking(move || clean_error_logs(&main))
        .await
        .map_err(|e| gc_utils::Error::Runtime(e.to_string()))??;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_newest_ten() {
        let t = tempfile::tempdir().unwrap();
        for d in 1..=14 {
            std::fs::create_dir(t.path().join(format!("2024-01-{d:02}_10-00-00"))).unwrap();
        }
        std::fs::write(t.path().join(".DS_Store"), "x").unwrap();
        clean_error_logs(t.path()).unwrap();
        let mut left: Vec<_> = std::fs::read_dir(t.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        // Python parity: `rmtree(ignore_errors=True)` cannot delete a plain file, so the stray
        // `.DS_Store` survives (it always sorts oldest, so it never displaces a real log folder).
        assert_eq!(left.len(), 11);
        assert_eq!(left[0], ".DS_Store");
        assert_eq!(left[1], "2024-01-05_10-00-00");
        assert_eq!(left[10], "2024-01-14_10-00-00");
    }
}
