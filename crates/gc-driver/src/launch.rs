//! Chrome process management. Python: `core/browser.py`, `core/profiles.py`, `core/util.py`.
//!
//! Guarantees (CLAUDE.md §4.1): the whole process tree is killed on close, on drop as a fallback,
//! and on Ctrl-C / SIGTERM for every registered browser.

use crate::config::ResolvedConfig;
use crate::http;
use gc_cdp::Connection;
use gc_utils::{Error, Result};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;
use tokio::process::{Child, Command};

#[derive(Debug)]
struct Entry {
    port: u16,
    profile: Option<PathBuf>,
    xvfb_pid: Option<u32>,
}

static REGISTRY: Mutex<Option<HashMap<u32, Entry>>> = Mutex::new(None);
static SIGNAL_HANDLER: Once = Once::new();
static NO_SIGNAL_HANDLER: AtomicBool = AtomicBool::new(false);

/// Opt out of the built-in Ctrl-C / SIGTERM handler (call before the first launch). By default
/// Ctrl-C closes every Chrome and exits with code 130, like Python's `atexit` + KeyboardInterrupt.
pub fn disable_signal_handler() {
    NO_SIGNAL_HANDLER.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
fn signal_group(pid: u32, sig: i32) {
    // SAFETY: kill(2) with a negative pid targets the process group we created with `process_group(0)`.
    unsafe {
        libc::kill(-(pid as i32), sig);
    }
}

fn kill_tree(pid: u32, force: bool) {
    #[cfg(unix)]
    signal_group(pid, if force { libc::SIGKILL } else { libc::SIGTERM });
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .output();
        let _ = force;
    }
}

fn kill_single(pid: u32) {
    #[cfg(unix)]
    // SAFETY: plain kill on a pid we spawned (Xvfb).
    unsafe {
        libc::kill(pid as i32, libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .output();
    }
}

/// Delete a profile dir with Python's `delete_profile` retry loop (5 attempts, 0.15 s apart).
fn delete_profile(dir: &std::path::Path) {
    for attempt in 0..5 {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) if attempt == 4 => return,
            Err(_) => std::thread::sleep(Duration::from_millis(150)),
        }
    }
}

fn register(pid: u32, e: Entry) {
    REGISTRY
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert(pid, e);
}

fn unregister(pid: u32) -> Option<Entry> {
    REGISTRY
        .lock()
        .unwrap()
        .as_mut()
        .and_then(|m| m.remove(&pid))
}

/// Kill every Chrome we launched (synchronous; used from signal handlers and `Drop`).
pub fn kill_all_browsers() {
    let all: Vec<(u32, Entry)> = REGISTRY
        .lock()
        .unwrap()
        .as_mut()
        .map(|m| m.drain().collect())
        .unwrap_or_default();
    for (pid, e) in all {
        crate::config::release_port(e.port);
        kill_tree(pid, true);
        if let Some(x) = e.xvfb_pid {
            kill_single(x);
        }
        if let Some(p) = e.profile {
            delete_profile(&p);
        }
    }
}

/// Number of Chrome processes this process currently owns (for tests / diagnostics).
pub fn live_browser_count() -> usize {
    REGISTRY.lock().unwrap().as_ref().map_or(0, |m| m.len())
}

fn install_signal_handler() {
    if NO_SIGNAL_HANDLER.load(Ordering::SeqCst) {
        return;
    }
    SIGNAL_HANDLER.call_once(|| {
        tokio::spawn(async {
            #[cfg(unix)]
            {
                use tokio::signal::unix::{signal, SignalKind};
                let (Ok(mut term), Ok(mut int)) = (
                    signal(SignalKind::terminate()),
                    signal(SignalKind::interrupt()),
                ) else {
                    return;
                };
                tokio::select! { _ = term.recv() => {}, _ = int.recv() => {} }
            }
            #[cfg(not(unix))]
            {
                let _ = tokio::signal::ctrl_c().await;
            }
            kill_all_browsers();
            std::process::exit(130);
        });
    });
}

/// A running Chrome plus its browser-level CDP connection.
pub struct Browser {
    pub config: Arc<ResolvedConfig>,
    pub info: Value,
    pub connection: Arc<Connection>,
    pid: u32,
    child: Mutex<Option<Child>>,
    closed: AtomicBool,
}

async fn ensure_chrome_is_alive(host: &str, port: u16, child: &mut Child) -> Result<Value> {
    // Python: keep trying for 15 s, 0.1 s apart.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(Error::Driver(format!(
                "Chrome exited during startup ({status})"
            )));
        }
        if let Ok(v) = http::get_json(host, port, "/json/version").await {
            return Ok(v);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(Error::Driver(format!(
                "Failed to connect to Chrome URL: http://{host}:{port}/json/version."
            )));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Start `Xvfb` on a free display (Python uses pyvirtualdisplay, which also shells out to Xvfb).
async fn start_xvfb() -> Option<(Child, String)> {
    use rand::Rng;
    for _ in 0..20 {
        let n: u32 = rand::rng().random_range(100..900);
        if std::path::Path::new(&format!("/tmp/.X11-unix/X{n}")).exists()
            || std::path::Path::new(&format!("/tmp/.X{n}-lock")).exists()
        {
            continue;
        }
        let mut cmd = Command::new("Xvfb");
        cmd.args([
            &format!(":{n}"),
            "-screen",
            "0",
            "1920x1080x24",
            "-nolisten",
            "tcp",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn().ok()?;
        for _ in 0..50 {
            if std::path::Path::new(&format!("/tmp/.X11-unix/X{n}")).exists() {
                return Some((child, format!(":{n}")));
            }
            if let Ok(Some(_)) = child.try_wait() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let _ = child.start_kill();
    }
    None
}

impl Browser {
    /// Python: `Browser.create(config)` + `start()` with `create_chrome_with_retries` (3 tries).
    pub async fn launch(config: Arc<ResolvedConfig>) -> Result<Browser> {
        install_signal_handler();

        let mut xvfb: Option<(Child, String)> = None;
        let mut headless_fallback = false;
        if config.wants_xvfb() {
            match start_xvfb().await {
                Some(x) => xvfb = Some(x),
                None => {
                    println!("To run in headfull mode with xvfb virtual display, You need to install Xvfb. Please run \"sudo apt-get install xvfb\" in your terminal. (Note, We are currently running in headless mode)");
                    headless_fallback = true;
                }
            }
        }
        let xvfb_pid = xvfb.as_ref().and_then(|(c, _)| c.id());
        let args = config.chrome_args(headless_fallback);

        let mut last_err = None;
        for attempt in 1..=3 {
            let mut cmd = Command::new(&config.chrome);
            cmd.args(&args)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            if let Some((_, display)) = &xvfb {
                cmd.env("DISPLAY", display);
            }
            #[cfg(unix)]
            cmd.process_group(0);
            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) => {
                    last_err = Some(Error::from(e));
                    break;
                }
            };
            let pid = child.id().expect("spawned child has a pid");
            // Registered immediately so Ctrl-C during startup still cleans up.
            register(
                pid,
                Entry {
                    port: config.port,
                    profile: config
                        .is_temporary_profile
                        .then(|| config.profile_directory.clone()),
                    xvfb_pid,
                },
            );
            match ensure_chrome_is_alive(&config.host, config.port, &mut child).await {
                Ok(info) => {
                    let ws = info["webSocketDebuggerUrl"]
                        .as_str()
                        .ok_or_else(|| {
                            Error::Driver("Chrome did not report a webSocketDebuggerUrl".into())
                        })?
                        .to_string();
                    let connection = match Connection::connect(&ws).await {
                        Ok(c) => c,
                        Err(e) => {
                            kill_tree(pid, true);
                            let _ = child.wait().await;
                            unregister(pid);
                            return Err(e);
                        }
                    };
                    let b = Browser {
                        config: config.clone(),
                        info,
                        connection,
                        pid,
                        child: Mutex::new(Some(child)),
                        closed: AtomicBool::new(false),
                    };
                    if let Some((x, _)) = xvfb {
                        // Xvfb lives until the browser closes; its pid is tracked in the registry.
                        drop(x);
                    }
                    spawn_dead_profile_cleanup(&config);
                    return Ok(b);
                }
                Err(e) => {
                    eprintln!("{e:?}");
                    kill_tree(pid, true);
                    let _ = child.wait().await;
                    unregister(pid);
                    last_err = Some(e);
                    if attempt < 3 {
                        println!("Retrying");
                    }
                }
            }
        }
        if let Some(pid) = xvfb_pid {
            kill_single(pid);
        }
        if config.is_temporary_profile {
            delete_profile(&config.profile_directory);
        }
        Err(last_err.unwrap_or_else(|| Error::Driver("failed to start Chrome".into())))
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Python: `Browser.stopped`.
    pub fn is_stopped(&self) -> bool {
        match self.child.lock().unwrap().as_mut() {
            Some(c) => !matches!(c.try_wait(), Ok(None)),
            None => true,
        }
    }

    /// Python: `Browser.close()` — graceful `Browser.close`, then SIGTERM, then SIGKILL on the whole
    /// process group; temp profile deleted; Xvfb stopped.
    pub async fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = self
            .connection
            .send("Browser.close", serde_json::json!({}))
            .await;
        self.connection.close();
        let child = self.child.lock().unwrap().take();
        if let Some(mut child) = child {
            // Python waits 10 x 0.05 s for a graceful exit.
            let mut exited = false;
            for _ in 0..10 {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    exited = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            if !exited {
                kill_tree(self.pid, false);
                if tokio::time::timeout(Duration::from_secs(2), child.wait())
                    .await
                    .is_err()
                {
                    kill_tree(self.pid, true);
                    let _ = child.wait().await;
                }
            }
        }
        if let Some(e) = unregister(self.pid) {
            // Helper processes (GPU, renderers) normally die with the browser; make sure.
            kill_tree(self.pid, true);
            if let Some(x) = e.xvfb_pid {
                kill_single(x);
            }
            if let Some(p) = e.profile {
                tokio::task::spawn_blocking(move || delete_profile(&p))
                    .await
                    .ok();
            }
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        if !self.closed.load(Ordering::SeqCst) {
            if let Some(e) = unregister(self.pid) {
                kill_tree(self.pid, true);
                if let Some(x) = e.xvfb_pid {
                    kill_single(x);
                }
                if let Some(p) = e.profile {
                    delete_profile(&p);
                }
            }
        }
    }
}

/// Ports with a live `--remote-debugging-port=N` Chrome (Linux: scans /proc; others: unknown).
fn chrome_ports_in_use() -> Option<HashSet<u16>> {
    #[cfg(target_os = "linux")]
    {
        let mut ports = HashSet::new();
        for e in std::fs::read_dir("/proc").ok()?.flatten() {
            let Ok(cmd) = std::fs::read(e.path().join("cmdline")) else {
                continue;
            };
            for arg in cmd.split(|b| *b == 0) {
                if let Some(p) = arg.strip_prefix(b"--remote-debugging-port=") {
                    if let Some(p) = std::str::from_utf8(p).ok().and_then(|s| s.parse().ok()) {
                        ports.insert(p);
                    }
                }
            }
        }
        Some(ports)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Python: `run_check_and_delete_in_thread` — delete `<tmp>/bota/<port>_*` folders of dead Chromes
/// (e.g. after a hard kill). Best effort, off the async threads.
fn spawn_dead_profile_cleanup(config: &Arc<ResolvedConfig>) {
    let keep = config
        .profile_directory
        .file_name()
        .map(|s| s.to_string_lossy().into_owned());
    tokio::task::spawn_blocking(move || {
        let parent = std::env::temp_dir().join("bota");
        let Some(live) = chrome_ports_in_use() else {
            return;
        };
        let mut claimed = crate::config::claimed_profiles();
        claimed.extend(keep);
        claimed.extend(
            REGISTRY
                .lock()
                .unwrap()
                .as_ref()
                .map(|m| {
                    m.values()
                        .filter_map(|e| {
                            e.profile
                                .as_ref()?
                                .file_name()
                                .map(|s| s.to_string_lossy().into_owned())
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default(),
        );
        let Ok(rd) = std::fs::read_dir(&parent) else {
            return;
        };
        let now = std::time::SystemTime::now();
        let entries: Vec<(String, Duration)> = rd
            .flatten()
            .map(|e| {
                let age = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| now.duration_since(t).ok())
                    .unwrap_or(Duration::ZERO);
                (e.file_name().to_string_lossy().into_owned(), age)
            })
            .collect();
        // Another process may be launching its own browser right now: never touch anything younger than a minute.
        for name in
            crate::config::select_dead_profiles(&entries, &live, &claimed, Duration::from_secs(60))
        {
            delete_profile(&parent.join(name));
        }
    });
}
