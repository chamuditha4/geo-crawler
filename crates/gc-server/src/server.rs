//! The server: scraper registry, configuration, rate limits and the task executor. Python: `botasaurus_server.server.Server`
//! plus `botasaurus_server.run`.

use crate::controls::{Controls, NodeControls, Passthrough};
use crate::db::Db;
use crate::results::TaskResults;
use crate::scraper::{ScraperDef, ScraperSpec, ScraperType};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;

pub(crate) fn type_index(t: ScraperType) -> usize {
    match t {
        ScraperType::Browser => 0,
        ScraperType::Request => 1,
        ScraperType::Task => 2,
    }
}

/// Python: `get_scraper_error_message`.
pub(crate) fn scraper_error_message(names: &[String], name: &str) -> String {
    let joined = names.join(", ");
    if names.is_empty() {
        format!("The scraper named '{name}' does not exist. No scrapers are currently available. Please add a scraper using the Server.add_scraper method.")
    } else if names.len() == 1 {
        format!(
            "A scraper with the name '{name}' does not exist. The scraper_name must be {joined}."
        )
    } else {
        format!("A scraper with the name '{name}' does not exist. The scraper_name must be one of {joined}.")
    }
}

/// State shared by the HTTP handlers and the executor.
pub struct Shared {
    pub(crate) db: Db,
    pub(crate) results: TaskResults,
    pub(crate) scrapers: Vec<ScraperDef>,
    pub(crate) config: Value,
    pub(crate) rate_limit: [usize; 3],
    pub(crate) cache: bool,
    pub(crate) controls: Arc<dyn Controls>,
    pub(crate) capacity: [AtomicUsize; 3],
}

impl Shared {
    pub(crate) fn scraper(&self, name: &str) -> Option<&ScraperDef> {
        self.scrapers.iter().find(|s| s.scraper_name == name)
    }
    pub(crate) fn names(&self) -> Vec<String> {
        self.scrapers
            .iter()
            .map(|s| s.scraper_name.clone())
            .collect()
    }
    pub(crate) fn remove_duplicates_by(&self, scraper: &str) -> Option<String> {
        self.scraper(scraper)
            .and_then(|s| s.remove_duplicates_by.clone())
    }
}

/// Builder. Python: the `Server` singleton (`Server.add_scraper`, `Server.configure`, `Server.set_rate_limit`,
/// `Server.enable_cache`, `Server.set_database_url`).
pub struct Server {
    scrapers: Vec<ScraperDef>,
    rate_limit: [usize; 3],
    cache: bool,
    config: Option<Value>,
    data_dir: PathBuf,
    db_file: Option<PathBuf>,
    controls: Option<Arc<dyn Controls>>,
}

impl Default for Server {
    fn default() -> Self {
        Self::new()
    }
}

impl Server {
    pub fn new() -> Self {
        Server {
            scrapers: vec![],
            rate_limit: [1, 30, 30],
            cache: false,
            config: None,
            data_dir: PathBuf::from("."),
            db_file: None,
            controls: None,
        }
    }

    /// Where `db.sqlite3` and `task_results/` live (default: the current directory, as in Python).
    pub fn data_dir(mut self, dir: impl AsRef<Path>) -> Self {
        self.data_dir = dir.as_ref().to_path_buf();
        self
    }

    /// Python: `Server.set_database_url("sqlite:///x.db")` — SQLite only; other databases are listed in PARITY.md.
    pub fn database_file(mut self, file: impl AsRef<Path>) -> Self {
        self.db_file = Some(file.as_ref().to_path_buf());
        self
    }

    /// Python: `Server.add_scraper(...)`.
    pub fn add_scraper(mut self, spec: ScraperSpec) -> Result<Self, String> {
        let def = ScraperDef::from_spec(spec)?;
        self.scrapers.retain(|s| s.scraper_name != def.scraper_name);
        self.scrapers.push(def);
        Ok(self)
    }

    /// Python: `Server.set_rate_limit(browser=1, request=30, task=30)`.
    pub fn set_rate_limit(mut self, browser: usize, request: usize, task: usize) -> Self {
        self.rate_limit = [browser, request, task];
        self
    }

    /// Python: `Server.enable_cache()`.
    pub fn enable_cache(mut self) -> Self {
        self.cache = true;
        self
    }

    /// Python: `Server.configure(title, header_title, description, right_header, readme)`.
    pub fn configure(
        mut self,
        title: &str,
        header_title: &str,
        description: &str,
        right_header: Value,
        readme: &str,
    ) -> Result<Self, String> {
        let Some(rh) = right_header.as_object() else {
            return Err("right_header must be a dictionary".into());
        };
        if !rh.keys().all(|k| k == "text" || k == "link") {
            return Err("right_header can only contain 'text' and 'link' keys".into());
        }
        let readme = if readme.trim().is_empty() {
            self.read_readme()
        } else {
            readme.to_string()
        };
        self.config = Some(
            json!({"title": title, "header_title": header_title, "description": description, "right_header": right_header, "readme": readme}),
        );
        Ok(self)
    }

    /// Use another input validator than the automatic choice (Node `botasaurus-controls`, else passthrough).
    pub fn controls(mut self, c: Arc<dyn Controls>) -> Self {
        self.controls = Some(c);
        self
    }

    fn read_readme(&self) -> String {
        std::fs::read_to_string(self.data_dir.join("README.md")).unwrap_or_default()
    }

    /// Open the database, repair interrupted tasks and start the executor. The returned handle serves HTTP via
    /// [`crate::router`].
    pub async fn start(self) -> Result<Arc<Shared>, String> {
        std::fs::create_dir_all(&self.data_dir).map_err(|e| e.to_string())?;
        let db = Db::open(
            &self
                .db_file
                .clone()
                .unwrap_or_else(|| self.data_dir.join("db.sqlite3")),
        )
        .map_err(|e| e.to_string())?;
        let results = TaskResults::new(&self.data_dir).map_err(|e| e.to_string())?;
        let config = self.config.clone().unwrap_or_else(|| {
            json!({
                "title": "Botasaurus",
                "header_title": "Botasaurus",
                "description": "Build Awesome Scrapers with Botasaurus, The All in One Scraping Framework.",
                "right_header": {"text": "Love It? Star It! ★", "link": "https://github.com/omkarcloud/botasaurus"},
                "readme": self.read_readme(),
            })
        });
        let controls: Arc<dyn Controls> = match self.controls {
            Some(c) => c,
            None => tokio::task::spawn_blocking({
                let dir = self.data_dir.clone();
                move || match NodeControls::start(&dir) {
                Ok(n) => Arc::new(n) as Arc<dyn Controls>,
                Err(why) => {
                    eprintln!("WARNING: input validation through botasaurus-controls is unavailable ({why}). Task input is accepted as submitted and `metadata` stays empty. Install Node.js and `npm i botasaurus-controls` to enable it.");
                    Arc::new(Passthrough)
                }
            }})
            .await
            .map_err(|e| e.to_string())?,
        };
        let shared = Arc::new(Shared {
            db,
            results,
            scrapers: self.scrapers,
            config,
            rate_limit: self.rate_limit,
            cache: self.cache,
            controls,
            capacity: [
                AtomicUsize::new(0),
                AtomicUsize::new(0),
                AtomicUsize::new(0),
            ],
        });
        shared.db.fix_in_progress().map_err(|e| e.to_string())?;
        crate::executor::spawn(shared.clone());
        Ok(shared)
    }

    /// Start and serve on `addr` until the process ends. Python: `run_backend()`.
    pub async fn serve(self, addr: &str) -> Result<(), String> {
        let shared = self.start().await?;
        let listener = tokio::net::TcpListener::bind(addr)
            .await
            .map_err(|e| format!("cannot bind {addr}: {e}"))?;
        println!("Running on http://{addr}");
        axum::serve(listener, crate::router(shared))
            .await
            .map_err(|e| e.to_string())
    }
}
