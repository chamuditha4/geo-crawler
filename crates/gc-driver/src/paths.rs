//! Python: `driver_utils.py` path helpers.

use gc_utils::Result;
use std::path::PathBuf;

pub fn is_slash_not_in_filename(f: &str) -> bool {
    !f.contains('/') && !f.contains('\\')
}

/// Python: `create_screenshot_filename(filename)` -> (absolute path, display path).
/// A bare name goes to `./output/screenshots/` (created on demand).
pub fn create_screenshot_filename(filename: &str) -> Result<(PathBuf, String)> {
    let mut f = filename.trim().to_string();
    if !f.ends_with(".png") {
        f.push_str(".png");
    }
    if is_slash_not_in_filename(&f) {
        let dir = std::env::current_dir()?.join("output").join("screenshots");
        std::fs::create_dir_all(&dir)?;
        Ok((dir.join(&f), format!("./output/screenshots/{f}")))
    } else {
        let abs = std::path::absolute(&f)?;
        Ok((abs.clone(), abs.display().to_string()))
    }
}

/// Python default: `datetime.now().strftime("%Y-%m-%d_%H-%M-%S") + ".png"` (evaluated per call here;
/// Python evaluates it once at import time, which is a bug).
pub fn default_screenshot_name() -> String {
    chrono::Local::now().format("%Y-%m-%d_%H-%M-%S").to_string() + ".png"
}

/// Python: `get_download_filename(filename)` -> (absolute path, display path) under `./output/downloads/`.
pub fn get_download_filename(filename: &str) -> Result<(PathBuf, String)> {
    let f = filename.trim();
    Ok((
        std::path::absolute(std::path::Path::new("./output/downloads/").join(f))?,
        format!("./output/downloads/{filename}"),
    ))
}

/// Python: `get_download_path()` — creates `output/downloads/` and returns its absolute path.
pub fn download_dir() -> Result<PathBuf> {
    let dir = std::path::absolute("./output/downloads/")?;
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Python: `tab.set_download_path(get_download_path())` — allow downloads into `output/downloads/`.
pub(crate) async fn allow_downloads(tab: &crate::tab::Tab) -> Result<()> {
    let dir = download_dir()?;
    tab.send(
        "Browser.setDownloadBehavior",
        serde_json::json!({"behavior": "allow", "downloadPath": dir.display().to_string()}),
    )
    .await?;
    Ok(())
}
