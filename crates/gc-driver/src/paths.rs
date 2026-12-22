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
