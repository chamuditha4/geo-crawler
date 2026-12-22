//! Python: `core/config.py` (`Config`), `window_size.py`, `user_agent.py`.

use gc_proxy::ProxySession;
use gc_stealth::WebRtcPolicy;
use gc_utils::env::{is_docker, is_vmish};
use gc_utils::{Error, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

/// Python: `WindowSize` presets. `Fixed` = an explicit `[w, h]`.
#[derive(Debug, Clone, PartialEq)]
pub enum WindowSize {
    /// `"REAL"` — leave Chrome's own size.
    Real,
    /// `WindowSize.RANDOM` (not allowed with a profile).
    Random,
    /// `WindowSize.HASHED` — stable pick derived from the profile name.
    Hashed,
    Fixed(u32, u32),
}

/// Python: `UserAgent` presets. Only `Real` and explicit strings are implemented; `Random` / `Hashed`
/// return `Error::Unimplemented` (see PROGRESS.md: Python's list is Chrome 115-120 strings, which would
/// contradict the real browser version — CLAUDE.md §5.3 requires UA, client hints and TLS to agree).
#[derive(Debug, Clone, PartialEq)]
pub enum UserAgent {
    Real,
    Random,
    Hashed,
    Custom(String),
}

/// Python: `Config(...)` / the `Driver(...)` constructor arguments.
#[derive(Debug, Clone)]
pub struct DriverConfig {
    pub headless: bool,
    pub enable_xvfb_virtual_display: bool,
    /// Plain `http(s)://host:port` / `socks5://host:port`. Credentialed proxies need the Phase 4 forwarder.
    pub proxy: Option<String>,
    pub profile: Option<String>,
    pub tiny_profile: bool,
    pub block_images: bool,
    pub block_images_and_css: bool,
    /// `Driver` default is `true`.
    pub wait_for_complete_page_load: bool,
    pub chrome_executable_path: Option<String>,
    pub extensions: Vec<String>,
    pub arguments: Vec<String>,
    pub remove_default_browser_check_argument: bool,
    pub user_agent: Option<UserAgent>,
    pub window_size: Option<WindowSize>,
    pub lang: Option<String>,
    pub beep: bool,
    pub host: Option<String>,
    pub port: Option<u16>,
    /// WebRTC leak policy (default `ProxyOnly`; `Default` is upgraded when a proxy is used).
    pub webrtc: WebRtcPolicy,
    /// Match timezone / locale / geolocation to the proxy's exit IP. `None` = on when a proxy is set.
    pub geo_sync: Option<bool>,
    /// A Proxy Timeline lease; takes precedence over `proxy`. The browser is routed through the local
    /// forwarder so the timeline can rotate the upstream mid-session.
    pub proxy_session: Option<Arc<ProxySession>>,
    /// Our human-behaviour extensions (typing, wheel scrolling, idle jitter, ...). Default: Python parity.
    pub human: crate::human::HumanProfile,
    /// Start with human mode on (Python: `driver.enable_human_mode()` right after launch).
    pub human_mode: bool,
    /// Draw the red cursor dot while the human mouse moves. `None` = on when not headless.
    pub show_cursor: Option<bool>,
    /// Applied to every navigation unless the call passes its own `bypass_cloudflare` (default `Off`).
    pub cloudflare: crate::cloudflare::CloudflareMode,
    /// Every wait of the Cloudflare solver; defaults are Python's values.
    pub cloudflare_timings: crate::cloudflare::CloudflareTimings,
}

impl Default for DriverConfig {
    fn default() -> Self {
        Self {
            headless: false,
            enable_xvfb_virtual_display: false,
            proxy: None,
            profile: None,
            tiny_profile: false,
            block_images: false,
            block_images_and_css: false,
            wait_for_complete_page_load: true,
            chrome_executable_path: None,
            extensions: vec![],
            arguments: vec![],
            remove_default_browser_check_argument: false,
            user_agent: None,
            window_size: None,
            lang: None,
            beep: false,
            host: None,
            port: None,
            webrtc: WebRtcPolicy::default(),
            geo_sync: None,
            proxy_session: None,
            human: crate::human::HumanProfile::parity(),
            human_mode: false,
            show_cursor: None,
            cloudflare: crate::cloudflare::CloudflareMode::Off,
            cloudflare_timings: crate::cloudflare::CloudflareTimings::default(),
        }
    }
}

/// Python: `window_size.py` data (weights as repeat counts).
const WINDOW_SIZES: [((u32, u32), usize); 6] = [
    ((1920, 1080), 35),
    ((1366, 768), 26),
    ((1536, 864), 16),
    ((1280, 720), 9),
    ((1440, 900), 9),
    ((1600, 900), 5),
];
const WINDOW_SIZE_TOTAL: usize = 35 + 26 + 16 + 9 + 9 + 5;

/// Python: `base_data.myHash` (stable across runs).
pub fn my_hash(text: &str) -> u32 {
    let mut h: u32 = 0;
    for ch in text.chars() {
        h = h.wrapping_mul(281) ^ (ch as u32).wrapping_mul(997);
    }
    h
}

fn window_size_pick(index: usize) -> (u32, u32) {
    let mut i = index;
    for (size, n) in WINDOW_SIZES {
        if i < n {
            return size;
        }
        i -= n;
    }
    (1920, 1080)
}

static RESERVED_PORTS: std::sync::Mutex<Option<std::collections::HashSet<u16>>> =
    std::sync::Mutex::new(None);

/// Python: `free_port()` — random port in 50000..=55000 (these avoid DataDome's bot detection).
/// Ports handed out by this process are reserved until [`release_port`], so parallel launches
/// cannot pick the same one before Chrome binds it (Python has this race).
pub fn free_port() -> u16 {
    use rand::Rng;
    let mut rng = rand::rng();
    loop {
        let p: u16 = rng.random_range(50000..=55000);
        let mut g = RESERVED_PORTS.lock().unwrap();
        let set = g.get_or_insert_with(Default::default);
        if !set.contains(&p) && std::net::TcpListener::bind(("127.0.0.1", p)).is_ok() {
            set.insert(p);
            return p;
        }
    }
}

/// Give a port back (called when its Chrome is gone).
pub fn release_port(port: u16) {
    if let Some(set) = RESERVED_PORTS.lock().unwrap().as_mut() {
        set.remove(&port);
    }
}

/// Python: `find_chrome_executable()`.
pub fn find_chrome_executable() -> Result<PathBuf> {
    let missing = |m: &str| {
        Error::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            m.to_string(),
        ))
    };
    #[cfg(target_os = "linux")]
    {
        let path = std::env::var_os("PATH").unwrap_or_default();
        for exe in [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
            "google-chrome-beta",
            "google-chrome-dev",
            "chrome",
        ] {
            for dir in std::env::split_paths(&path) {
                let p = dir.join(exe);
                if p.is_file() {
                    return Ok(p);
                }
            }
        }
        Err(missing("You don't have Google Chrome installed on your Linux system. Please install it by visiting https://www.google.com/chrome/."))
    }
    #[cfg(target_os = "macos")]
    {
        for p in [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
        ] {
            if Path::new(p).is_file() {
                return Ok(p.into());
            }
        }
        Err(missing("You don't have Google Chrome installed on your MacOS. Please install it by visiting https://www.google.com/chrome/."))
    }
    #[cfg(windows)]
    {
        let rel = "Google\\Chrome\\Application\\chrome.exe";
        for var in [
            "PROGRAMW6432",
            "PROGRAMFILES",
            "PROGRAMFILES(X86)",
            "LOCALAPPDATA",
        ] {
            if let Some(base) = std::env::var_os(var) {
                let p = Path::new(&base).join(rel);
                if p.exists() {
                    return Ok(p);
                }
            }
        }
        Err(missing("You don't have Google Chrome installed on your Windows system. Please install it by visiting https://www.google.com/chrome/."))
    }
}

/// Python: `validate_and_get_file`
fn validate_chrome_path(p: &str) -> Result<PathBuf> {
    let path = Path::new(p);
    if cfg!(windows) && !path.is_file() {
        let exe = path.join("chrome.exe");
        if exe.is_file() {
            return Ok(exe);
        }
    }
    if !path.exists() {
        return Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("Provided path does not exist: {p}"),
        )));
    }
    Ok(path.to_path_buf())
}

/// Python: `convert_to_absolute_profile_path`: a bare name lives in `./profiles/<name>`.
pub fn absolute_profile_path(profile: &str) -> Result<PathBuf> {
    if !profile.contains('/') && !profile.contains('\\') {
        let root = std::env::current_dir()?.join("profiles");
        std::fs::create_dir_all(&root)?;
        Ok(root.join(profile))
    } else {
        Ok(std::path::absolute(profile)?)
    }
}

/// Temp-profile folders that belong to a live `ResolvedConfig` of this process. The dead-profile sweep must never
/// touch them: between `resolve()` and Chrome appearing in `/proc` a profile looks abandoned but is not.
static CLAIMED_PROFILES: std::sync::Mutex<Option<std::collections::HashSet<String>>> =
    std::sync::Mutex::new(None);

pub(crate) fn claimed_profiles() -> std::collections::HashSet<String> {
    CLAIMED_PROFILES.lock().unwrap().clone().unwrap_or_default()
}

fn claim_profile(dir: &Path) {
    if let Some(n) = dir.file_name() {
        CLAIMED_PROFILES
            .lock()
            .unwrap()
            .get_or_insert_with(Default::default)
            .insert(n.to_string_lossy().into_owned());
    }
}

fn release_profile(dir: &Path) {
    if let Some(n) = dir.file_name() {
        if let Some(set) = CLAIMED_PROFILES.lock().unwrap().as_mut() {
            set.remove(n.to_string_lossy().as_ref());
        }
    }
}

/// Which `<tmp>/bota/<port>_*` folders are safe to delete? A folder qualifies only if it is not claimed by a live
/// config of this process, is at least `min_age` old (another process may be starting its browser right now) and
/// no Chrome is listening on its port. Pure, so the race it prevents is unit-tested.
pub fn select_dead_profiles(
    entries: &[(String, std::time::Duration)],
    live_ports: &std::collections::HashSet<u16>,
    claimed: &std::collections::HashSet<String>,
    min_age: std::time::Duration,
) -> Vec<String> {
    entries
        .iter()
        .filter(|(name, age)| {
            !claimed.contains(name)
                && *age >= min_age
                && name
                    .split('_')
                    .next()
                    .and_then(|p| p.parse::<u16>().ok())
                    .is_some_and(|port| !live_ports.contains(&port))
        })
        .map(|(n, _)| n.clone())
        .collect()
}

/// Python: `temp_profile_dir(port)` — `<tmp>/bota/<port>_<random>`.
fn temp_profile_dir(port: u16) -> Result<PathBuf> {
    use rand::distr::{Alphanumeric, SampleString};
    let parent = std::env::temp_dir().join("bota");
    std::fs::create_dir_all(&parent)?;
    let dir = parent.join(format!(
        "{port}_{}",
        Alphanumeric.sample_string(&mut rand::rng(), 8)
    ));
    std::fs::create_dir(&dir)?;
    claim_profile(&dir);
    Ok(dir)
}

/// Runtime retry flags (Python `driver.config.is_retry`, `retry_attempt`, `is_last_retry`).
#[derive(Debug, Default)]
pub struct RetryState {
    is_old: AtomicBool,
    is_retry: AtomicBool,
    is_last_retry: AtomicBool,
    attempt: AtomicUsize,
}
impl RetryState {
    /// Python: `driver.config.is_new` — `true` until a pooled (`reuse_driver`) driver is handed out again.
    pub fn is_new(&self) -> bool {
        !self.is_old.load(Ordering::SeqCst)
    }
    pub fn set_is_new(&self, v: bool) {
        self.is_old.store(!v, Ordering::SeqCst);
    }
    pub fn is_retry(&self) -> bool {
        self.is_retry.load(Ordering::SeqCst)
    }
    pub fn is_last_retry(&self) -> bool {
        self.is_last_retry.load(Ordering::SeqCst)
    }
    pub fn retry_attempt(&self) -> usize {
        self.attempt.load(Ordering::SeqCst)
    }
    pub fn set(&self, attempt: usize, is_last: bool) {
        self.attempt.store(attempt, Ordering::SeqCst);
        self.is_retry.store(attempt > 0, Ordering::SeqCst);
        self.is_last_retry.store(is_last, Ordering::SeqCst);
    }
}

/// A validated config with everything resolved (profile dir, port, executable, flags).
#[derive(Debug)]
pub struct ResolvedConfig {
    pub cfg: DriverConfig,
    pub host: String,
    pub port: u16,
    pub chrome: PathBuf,
    pub profile_directory: PathBuf,
    pub is_temporary_profile: bool,
    pub retry: RetryState,
    /// Resolved explicit user-agent string, if any.
    pub user_agent: Option<String>,
    pub window_size: Option<(u32, u32)>,
    /// The WebRTC policy actually applied (after the proxy rules) and the warning if it was changed.
    pub webrtc: WebRtcPolicy,
    pub webrtc_warning: Option<&'static str>,
}

impl Drop for ResolvedConfig {
    fn drop(&mut self) {
        if self.is_temporary_profile {
            release_profile(&self.profile_directory);
        }
    }
}

impl DriverConfig {
    /// Validate and resolve (Python `Config.__init__`).
    pub fn resolve(self) -> Result<ResolvedConfig> {
        if self.tiny_profile && self.profile.is_none() {
            return Err(Error::Value(
                "Profile must be given when using tiny profile".into(),
            ));
        }
        if self.enable_xvfb_virtual_display && self.headless {
            return Err(Error::Value(
                "Xvfb Virtual Display cannot be used while headless mode is enabled".into(),
            ));
        }
        if let Some(p) = &self.proxy {
            if p.contains('@') {
                return Err(Error::Unimplemented(
                    "credentialed proxies need the local auth-forwarding proxy (Phase 4)".into(),
                ));
            }
        }
        let profile = self
            .profile
            .as_ref()
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty());
        let host = self.host.clone().unwrap_or_else(|| "127.0.0.1".into());
        let chrome = match &self.chrome_executable_path {
            Some(p) => validate_chrome_path(p)?,
            None => find_chrome_executable()?,
        };
        let port = self.port.unwrap_or_else(free_port);

        let user_agent = match &self.user_agent {
            None | Some(UserAgent::Real) => None,
            Some(UserAgent::Custom(s)) => Some(s.clone()),
            Some(UserAgent::Random) if profile.is_some() => {
                return Err(Error::Driver("When working with profiles, the user_agent must remain consistent and be generated based on the profile's unique hash. Instead of using a Random User Agent, use user_agent=UserAgent.HASHED.".into()))
            }
            Some(UserAgent::Random | UserAgent::Hashed) => {
                return Err(Error::Unimplemented(
                    "UserAgent::Random / Hashed (Python's list is Chrome 115-120 and would not match the real browser; see PROGRESS.md)".into(),
                ))
            }
        };
        let window_size = match &self.window_size {
            None | Some(WindowSize::Real) => None,
            Some(WindowSize::Fixed(w, h)) => Some((*w, *h)),
            Some(WindowSize::Random) if profile.is_some() => {
                return Err(Error::Driver("When working with profiles, the window_size must remain consistent and be generated based on the profile's unique hash. Instead of using a Random Window Size, use window_size=WindowSize.HASHED.".into()))
            }
            Some(WindowSize::Random) => {
                use rand::Rng;
                Some(window_size_pick(rand::rng().random_range(0..WINDOW_SIZE_TOTAL)))
            }
            Some(WindowSize::Hashed) => {
                let h = my_hash(profile.as_deref().unwrap_or("_")) as usize;
                Some(window_size_pick(h % WINDOW_SIZE_TOTAL))
            }
        };

        let (profile_directory, is_temporary_profile) = match (&profile, self.tiny_profile) {
            (Some(p), false) => (absolute_profile_path(p)?, false),
            _ => (temp_profile_dir(port)?, true),
        };
        let (webrtc, webrtc_warning) = self.webrtc.effective(self.proxy.is_some());
        Ok(ResolvedConfig {
            webrtc,
            webrtc_warning,
            cfg: DriverConfig { profile, ..self },
            host,
            port,
            chrome,
            profile_directory,
            is_temporary_profile,
            retry: RetryState::default(),
            user_agent,
            window_size,
        })
    }
}

fn is_root() -> bool {
    #[cfg(unix)]
    {
        // SAFETY: geteuid has no preconditions.
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(not(unix))]
    {
        false
    }
}

impl ResolvedConfig {
    /// Python: `Config.default_arguments` — must equal Python's list exactly.
    pub fn default_arguments(&self) -> Vec<String> {
        let mut a: Vec<String> = [
            "--start-maximized",
            "--remote-allow-origins=*",
            "--no-first-run",
            "--no-service-autorun",
        ]
        .map(String::from)
        .into();
        if !self.cfg.remove_default_browser_check_argument {
            a.push("--no-default-browser-check".into());
        }
        a.extend(
            [
                "--homepage=about:blank",
                "--no-pings",
                "--password-store=basic",
                "--disable-infobars",
                "--disable-breakpad",
                "--disable-dev-shm-usage",
                "--disable-session-crashed-bubble",
                "--disable-features=IsolateOrigins,site-per-process",
                "--disable-search-engine-choice-screen",
            ]
            .map(String::from),
        );
        a
    }

    /// Python: `Config.__call__()` — the final Chrome argument list. `headless_override` is set by the
    /// launcher when a virtual display was wanted but Xvfb is missing (Python falls back to headless).
    pub fn chrome_args(&self, headless_override: bool) -> Vec<String> {
        let mut args = self.default_arguments();
        args.extend(self.cfg.arguments.iter().cloned());
        if let Some(ua) = &self.user_agent {
            args.push(format!("--user-agent={ua}"));
        }
        if let Some((w, h)) = self.window_size {
            args.push(format!("--window-size={w},{h}"));
        }
        if self.cfg.headless || headless_override {
            args.push("--headless=new".into());
        }
        if is_docker() || is_root() {
            args.push("--no-sandbox".into());
        }
        if let Some(f) = self.webrtc.chrome_flag() {
            args.push(f);
        }
        args.push(format!("--remote-debugging-host={}", self.host));
        args.push(format!("--remote-debugging-port={}", self.port));
        if let Some(l) = &self.cfg.lang {
            args.push(format!("--lang={l}"));
        }
        if !self.cfg.extensions.is_empty() {
            args.push(format!(
                "--load-extension={}",
                self.cfg.extensions.join(",")
            ));
        }
        if let Some(p) = &self.cfg.proxy {
            args.push(format!("--proxy-server={p}"));
        }
        args.push(format!(
            "--user-data-dir={}",
            self.profile_directory.display()
        ));
        // Python `unique_keys`: dedupe, keep first occurrence.
        let mut seen = std::collections::HashSet::new();
        args.retain(|a| seen.insert(a.clone()));
        args
    }

    /// Whether a virtual display is wanted (Python: `is_vmish or enable_xvfb_virtual_display`, headful only).
    pub fn wants_xvfb(&self) -> bool {
        !self.cfg.headless && (is_vmish() || self.cfg.enable_xvfb_virtual_display)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(f: impl FnOnce(&mut DriverConfig)) -> ResolvedConfig {
        let mut c = DriverConfig {
            chrome_executable_path: Some("/bin/sh".into()),
            port: Some(51234),
            ..Default::default()
        };
        f(&mut c);
        c.resolve().unwrap()
    }

    #[test]
    fn default_args_match_python_exactly() {
        let r = cfg(|_| {});
        assert_eq!(
            r.default_arguments(),
            vec![
                "--start-maximized",
                "--remote-allow-origins=*",
                "--no-first-run",
                "--no-service-autorun",
                "--no-default-browser-check",
                "--homepage=about:blank",
                "--no-pings",
                "--password-store=basic",
                "--disable-infobars",
                "--disable-breakpad",
                "--disable-dev-shm-usage",
                "--disable-session-crashed-bubble",
                "--disable-features=IsolateOrigins,site-per-process",
                "--disable-search-engine-choice-screen",
            ]
        );
        let r = cfg(|c| c.remove_default_browser_check_argument = true);
        assert!(!r
            .default_arguments()
            .contains(&"--no-default-browser-check".to_string()));
    }

    #[test]
    fn never_leaks_automation_flags() {
        let a = cfg(|c| c.headless = true).chrome_args(false).join(" ");
        assert!(!a.contains("enable-automation"));
        assert!(!a.contains("remote-debugging-pipe"));
        assert!(a.contains("--headless=new"));
        assert!(a.contains("--remote-debugging-port=51234"));
    }

    #[test]
    fn args_are_deduped_and_ordered() {
        let r = cfg(|c| {
            c.arguments = vec!["--no-pings".into(), "--foo".into()];
            c.lang = Some("en-US".into());
            c.window_size = Some(WindowSize::Fixed(1280, 720));
            c.user_agent = Some(UserAgent::Custom("UA/1".into()));
        });
        let a = r.chrome_args(false);
        assert_eq!(a.iter().filter(|x| *x == "--no-pings").count(), 1);
        let pos = |s: &str| a.iter().position(|x| x == s).unwrap();
        assert!(pos("--foo") > pos("--disable-search-engine-choice-screen"));
        assert!(a.contains(&"--lang=en-US".to_string()));
        assert!(a.contains(&"--window-size=1280,720".to_string()));
        assert!(a.contains(&"--user-agent=UA/1".to_string()));
        assert!(a.last().unwrap().starts_with("--user-data-dir="));
    }

    #[test]
    fn the_sweep_never_selects_claimed_young_or_live_profiles() {
        use std::collections::HashSet;
        use std::time::Duration;
        let min = Duration::from_secs(60);
        let entries = vec![
            ("50001_claimed".to_string(), Duration::from_secs(3600)), // old but belongs to a live config
            ("50002_young".to_string(), Duration::from_secs(2)), // being created right now (maybe by another process)
            ("50003_live".to_string(), Duration::from_secs(3600)), // Chrome is listening on 50003
            ("50004_dead".to_string(), Duration::from_secs(3600)), // the only one that is garbage
            ("not_a_port".to_string(), Duration::from_secs(3600)), // unknown layout: leave it alone
        ];
        let claimed: HashSet<String> = ["50001_claimed".to_string()].into();
        let live: HashSet<u16> = [50003].into();
        assert_eq!(
            select_dead_profiles(&entries, &live, &claimed, min),
            ["50004_dead"]
        );
    }

    #[test]
    fn a_resolved_config_protects_its_profile_until_it_is_dropped() {
        let r = cfg(|_| {});
        let name = r
            .profile_directory
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(
            claimed_profiles().contains(&name),
            "claimed while the config lives"
        );
        let dir = r.profile_directory.clone();
        drop(r);
        assert!(!claimed_profiles().contains(&name), "released on drop");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn validation_errors_match_python() {
        let base = || DriverConfig {
            chrome_executable_path: Some("/bin/sh".into()),
            ..Default::default()
        };
        let e = DriverConfig {
            tiny_profile: true,
            ..base()
        }
        .resolve();
        assert!(
            matches!(e, Err(Error::Value(m)) if m == "Profile must be given when using tiny profile")
        );
        let e = DriverConfig {
            headless: true,
            enable_xvfb_virtual_display: true,
            ..base()
        }
        .resolve();
        assert!(matches!(e, Err(Error::Value(m)) if m.starts_with("Xvfb Virtual Display cannot")));
        let e = DriverConfig {
            chrome_executable_path: Some("/nope/chrome".into()),
            ..Default::default()
        }
        .resolve();
        assert!(matches!(e, Err(Error::Io(_))));
        let e = DriverConfig {
            proxy: Some("http://u:p@h:1".into()),
            ..base()
        }
        .resolve();
        assert!(matches!(e, Err(Error::Unimplemented(_))));
    }

    #[test]
    fn my_hash_matches_python_and_window_size_is_stable() {
        // golden values from the Python implementation of base_data.myHash
        assert_eq!(my_hash("abc"), 3362904112);
        assert_eq!(my_hash("_"), 94715);
        assert_eq!(my_hash("profile1"), 3515210346);
        assert_eq!(my_hash("é"), 232301);
        let mk = || {
            cfg(|c| {
                c.profile = Some("p1".into());
                c.window_size = Some(WindowSize::Hashed);
            })
            .window_size
        };
        assert_eq!(mk(), mk());
        assert!(mk().is_some());
    }
}
