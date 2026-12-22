//! Proxy Timeline (CLAUDE.md §6.2): decides **which proxy serves which item at which time**, tracks
//! health, rotates, and records every decision in a replayable JSONL log.
//!
//! ```toml
//! [timeline]
//! strategy = "round_robin"      # round_robin | random | least_used | weighted | sticky_per_item
//! rotate_every = "5m"
//! rotate_every_n_requests = 50
//! cooldown_on_ban = "10m"
//! max_failures = 3
//! health_check = { url = "https://api.ipify.org", interval = "2m" }
//! log = "output/proxy_timeline.jsonl"
//!
//! [[proxy]]
//! url = "http://user:pass@1.2.3.4:8000"
//! weight = 2
//! country = "US"
//! windows = ["09:00-18:00"]
//! ```

use crate::fetch::fetch_via;
use crate::forward::LocalProxy;
use crate::geo::GeoInfo;
use crate::upstream::Upstream;
use chrono::{Local, Timelike, Utc};
use gc_utils::{Error, Result};
use md5::{Digest, Md5};
use rand::Rng;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    RoundRobin,
    Random,
    LeastUsed,
    Weighted,
    StickyPerItem,
}

#[derive(Debug, Clone)]
pub struct HealthCheck {
    pub url: String,
    pub interval: Duration,
}

/// `[timeline]` table.
#[derive(Debug, Clone)]
pub struct TimelineConfig {
    pub strategy: Strategy,
    pub rotate_every: Option<Duration>,
    pub rotate_every_n_requests: Option<u64>,
    pub cooldown_on_ban: Duration,
    pub max_failures: u32,
    pub health_check: Option<HealthCheck>,
    pub log: Option<PathBuf>,
}

impl Default for TimelineConfig {
    fn default() -> Self {
        Self {
            strategy: Strategy::RoundRobin,
            rotate_every: None,
            rotate_every_n_requests: None,
            cooldown_on_ban: Duration::from_secs(600),
            max_failures: 3,
            health_check: None,
            log: None,
        }
    }
}

/// One `[[proxy]]` entry.
#[derive(Debug, Clone)]
pub struct ProxySpec {
    pub url: String,
    pub weight: u32,
    pub country: Option<String>,
    pub tags: Vec<String>,
    /// `"HH:MM-HH:MM"` local-time windows; empty = always active.
    pub windows: Vec<String>,
}

impl ProxySpec {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            weight: 1,
            country: None,
            tags: vec![],
            windows: vec![],
        }
    }
    pub fn weight(mut self, w: u32) -> Self {
        self.weight = w;
        self
    }
    pub fn country(mut self, c: impl Into<String>) -> Self {
        self.country = Some(c.into());
        self
    }
    pub fn window(mut self, w: impl Into<String>) -> Self {
        self.windows.push(w.into());
        self
    }
}

#[derive(Deserialize, Default)]
struct RawFile {
    #[serde(default)]
    timeline: RawTimeline,
    #[serde(default)]
    proxy: Vec<RawProxy>,
}
#[derive(Deserialize, Default)]
struct RawTimeline {
    strategy: Option<Strategy>,
    rotate_every: Option<String>,
    rotate_every_n_requests: Option<u64>,
    cooldown_on_ban: Option<String>,
    max_failures: Option<u32>,
    health_check: Option<RawHealth>,
    log: Option<String>,
}
#[derive(Deserialize)]
struct RawHealth {
    url: String,
    interval: String,
}
#[derive(Deserialize)]
struct RawProxy {
    url: String,
    weight: Option<u32>,
    country: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    windows: Vec<String>,
}

/// Parse `"90s"`, `"5m"`, `"2h"`, `"1d"`, `"250ms"` or a bare number of seconds.
pub fn parse_duration(s: &str) -> Result<Duration> {
    let s = s.trim();
    let (num, unit) = match s.find(|c: char| !(c.is_ascii_digit() || c == '.')) {
        Some(i) => (&s[..i], s[i..].trim()),
        None => (s, "s"),
    };
    let n: f64 = num
        .parse()
        .map_err(|_| Error::Value(format!("invalid duration: {s:?}")))?;
    let secs = match unit {
        "ms" => n / 1000.0,
        "s" | "sec" | "secs" => n,
        "m" | "min" | "mins" => n * 60.0,
        "h" | "hr" | "hrs" => n * 3600.0,
        "d" => n * 86400.0,
        _ => return Err(Error::Value(format!("invalid duration unit in {s:?}"))),
    };
    Ok(Duration::from_secs_f64(secs))
}

/// `"09:00-18:00"` -> minutes since midnight.
fn parse_window(w: &str) -> Result<(u32, u32)> {
    let bad = || Error::Value(format!("invalid time window {w:?} (want \"HH:MM-HH:MM\")"));
    let (a, b) = w.split_once('-').ok_or_else(bad)?;
    let hm = |t: &str| -> Option<u32> {
        let (h, m) = t.trim().split_once(':')?;
        let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
        (h < 24 && m < 60).then_some(h * 60 + m)
    };
    Ok((hm(a).ok_or_else(bad)?, hm(b).ok_or_else(bad)?))
}

fn in_window(w: (u32, u32), minute: u32) -> bool {
    if w.0 <= w.1 {
        (w.0..w.1).contains(&minute)
    } else {
        minute >= w.0 || minute < w.1
    }
}

// ---------- JSONL log ----------

enum LogMsg {
    Line(String),
    Flush(mpsc::Sender<()>),
}

/// Bounded channel + background thread: logging never blocks scraping (a full channel drops the line
/// and counts it).
struct LogWriter {
    tx: mpsc::SyncSender<LogMsg>,
    dropped: AtomicU64,
}

impl LogWriter {
    fn open(path: &Path) -> Result<LogWriter> {
        if let Some(p) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(p)?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        let (tx, rx) = mpsc::sync_channel::<LogMsg>(4096);
        std::thread::Builder::new()
            .name("gc-proxy-log".into())
            .spawn(move || {
                let mut w = std::io::BufWriter::new(file);
                while let Ok(first) = rx.recv() {
                    let mut ack = Vec::new();
                    let mut handle = |m: LogMsg, w: &mut std::io::BufWriter<std::fs::File>| match m
                    {
                        LogMsg::Line(l) => {
                            let _ = writeln!(w, "{l}");
                        }
                        LogMsg::Flush(a) => ack.push(a),
                    };
                    handle(first, &mut w);
                    while let Ok(m) = rx.try_recv() {
                        handle(m, &mut w);
                    }
                    let _ = w.flush();
                    for a in ack {
                        let _ = a.send(());
                    }
                }
            })
            .map_err(Error::Io)?;
        Ok(LogWriter {
            tx,
            dropped: AtomicU64::new(0),
        })
    }

    fn write(&self, line: String) {
        if self.tx.try_send(LogMsg::Line(line)).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn flush(&self) {
        let (a, b) = mpsc::channel();
        if self.tx.send(LogMsg::Flush(a)).is_ok() {
            let _ = b.recv_timeout(Duration::from_secs(5));
        }
    }
}

// ---------- state ----------

struct PState {
    spec: ProxySpec,
    upstream: Arc<Upstream>,
    id: String,
    windows: Vec<(u32, u32)>,
    uses: u64,
    successes: u64,
    failures: u64,
    bans: u64,
    consecutive_failures: u32,
    latency_total_ms: u64,
    latency_n: u64,
    cooldown_until: Option<Instant>,
    cooldown_started: Option<Instant>,
    cooldown_total: Duration,
    exit_ip: Option<String>,
    country: Option<String>,
}

struct State {
    proxies: Vec<PState>,
    rr: usize,
    /// item hash -> proxies that banned it (a retry after a ban must get a different proxy).
    item_banned: HashMap<String, HashSet<usize>>,
}

/// The shared scheduler. Cheap to clone via `Arc`.
pub struct ProxyTimeline {
    cfg: TimelineConfig,
    state: Mutex<State>,
    log: Option<LogWriter>,
}

fn event_line(
    proxy_id: &str,
    item_hash: &str,
    scraper: &str,
    event: &str,
    extra: &[(&str, Value)],
) -> String {
    let mut m = Map::new();
    m.insert(
        "ts".into(),
        json!(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
    );
    m.insert("proxy_id".into(), json!(proxy_id));
    m.insert("item_hash".into(), json!(item_hash));
    m.insert("scraper".into(), json!(scraper));
    m.insert("event".into(), json!(event));
    for (k, v) in extra {
        m.insert((*k).into(), v.clone());
    }
    Value::Object(m).to_string()
}

impl ProxyTimeline {
    /// Build from code.
    pub fn new(cfg: TimelineConfig, proxies: Vec<ProxySpec>) -> Result<Arc<ProxyTimeline>> {
        if proxies.is_empty() {
            return Err(Error::Value(
                "a ProxyTimeline needs at least one proxy".into(),
            ));
        }
        let mut ps = Vec::new();
        for (i, spec) in proxies.into_iter().enumerate() {
            let upstream = Arc::new(Upstream::parse(&spec.url)?);
            let windows = spec
                .windows
                .iter()
                .map(|w| parse_window(w))
                .collect::<Result<Vec<_>>>()?;
            ps.push(PState {
                id: format!("{}:{}#{i}", upstream.host, upstream.port),
                country: spec.country.clone(),
                spec,
                upstream,
                windows,
                uses: 0,
                successes: 0,
                failures: 0,
                bans: 0,
                consecutive_failures: 0,
                latency_total_ms: 0,
                latency_n: 0,
                cooldown_until: None,
                cooldown_started: None,
                cooldown_total: Duration::ZERO,
                exit_ip: None,
            });
        }
        let log = cfg.log.as_deref().map(LogWriter::open).transpose()?;
        let tl = Arc::new(ProxyTimeline {
            cfg,
            state: Mutex::new(State {
                proxies: ps,
                rr: 0,
                item_banned: HashMap::new(),
            }),
            log,
        });
        tl.start_health_checks();
        Ok(tl)
    }

    /// Build from a `proxies.toml` file.
    pub fn from_toml_file(path: impl AsRef<Path>) -> Result<Arc<ProxyTimeline>> {
        Self::from_toml_str(&std::fs::read_to_string(path)?)
    }

    /// Build from TOML text (see the module docs).
    pub fn from_toml_str(text: &str) -> Result<Arc<ProxyTimeline>> {
        let raw: RawFile =
            toml::from_str(text).map_err(|e| Error::Value(format!("invalid proxies.toml: {e}")))?;
        let t = raw.timeline;
        let d = TimelineConfig::default();
        let cfg = TimelineConfig {
            strategy: t.strategy.unwrap_or(d.strategy),
            rotate_every: t.rotate_every.as_deref().map(parse_duration).transpose()?,
            rotate_every_n_requests: t.rotate_every_n_requests,
            cooldown_on_ban: t
                .cooldown_on_ban
                .as_deref()
                .map(parse_duration)
                .transpose()?
                .unwrap_or(d.cooldown_on_ban),
            max_failures: t.max_failures.unwrap_or(d.max_failures),
            health_check: t
                .health_check
                .map(|h| {
                    Ok::<_, Error>(HealthCheck {
                        url: h.url,
                        interval: parse_duration(&h.interval)?,
                    })
                })
                .transpose()?,
            log: t.log.map(PathBuf::from),
        };
        let proxies = raw
            .proxy
            .into_iter()
            .map(|p| ProxySpec {
                url: p.url,
                weight: p.weight.unwrap_or(1),
                country: p.country,
                tags: p.tags,
                windows: p.windows,
            })
            .collect();
        Self::new(cfg, proxies)
    }

    pub fn config(&self) -> &TimelineConfig {
        &self.cfg
    }

    fn emit(
        &self,
        proxy_id: &str,
        item_hash: &str,
        scraper: &str,
        event: &str,
        extra: &[(&str, Value)],
    ) {
        if let Some(l) = &self.log {
            l.write(event_line(proxy_id, item_hash, scraper, event, extra));
        }
    }

    /// Lines dropped because the log channel was full (should stay 0).
    pub fn dropped_log_lines(&self) -> u64 {
        self.log
            .as_ref()
            .map_or(0, |l| l.dropped.load(Ordering::Relaxed))
    }

    /// Block until everything logged so far is on disk.
    pub fn flush_log(&self) {
        if let Some(l) = &self.log {
            l.flush();
        }
    }

    fn end_expired_cooldowns(&self, st: &mut State) {
        let now = Instant::now();
        for p in st.proxies.iter_mut() {
            if p.cooldown_until.is_some_and(|u| u <= now) {
                if let Some(s) = p.cooldown_started.take() {
                    p.cooldown_total += s.elapsed();
                }
                p.cooldown_until = None;
                p.consecutive_failures = 0;
                self.emit(&p.id, "", "", "cooldown_end", &[]);
            }
        }
    }

    fn start_cooldown(&self, p: &mut PState, why: &str, scraper: &str, item_hash: &str) {
        if p.cooldown_until.is_none() {
            p.cooldown_started = Some(Instant::now());
            p.cooldown_until = Some(Instant::now() + self.cfg.cooldown_on_ban);
            self.emit(
                &p.id,
                item_hash,
                scraper,
                "cooldown_start",
                &[
                    ("error", json!(why)),
                    (
                        "cooldown_secs",
                        json!(self.cfg.cooldown_on_ban.as_secs_f64()),
                    ),
                ],
            );
        }
    }

    /// Pick a proxy for `item_hash` (e.g. `Cache::hash(&item)`) and return a [`Lease`].
    pub fn next(self: &Arc<Self>, scraper: &str, item_hash: &str) -> Result<Lease> {
        self.next_avoiding(scraper, item_hash, &[])
    }

    fn next_avoiding(
        self: &Arc<Self>,
        scraper: &str,
        item_hash: &str,
        avoid: &[usize],
    ) -> Result<Lease> {
        let mut st = self.state.lock().unwrap();
        self.end_expired_cooldowns(&mut st);
        let minute = {
            let n = Local::now();
            n.hour() * 60 + n.minute()
        };
        let banned_for_item = st.item_banned.get(item_hash).cloned().unwrap_or_default();
        let available: Vec<usize> = st
            .proxies
            .iter()
            .enumerate()
            .filter(|(i, p)| {
                p.cooldown_until.is_none()
                    && (p.windows.is_empty() || p.windows.iter().any(|w| in_window(*w, minute)))
                    && !banned_for_item.contains(i)
                    && !avoid.contains(i)
            })
            .map(|(i, _)| i)
            .collect();
        if available.is_empty() {
            return Err(Error::Runtime(
                "no healthy proxy available (all are cooling down, outside their time windows or already banned for this item)".into(),
            ));
        }
        let n = st.proxies.len();
        let idx = match self.cfg.strategy {
            Strategy::RoundRobin => {
                let start = st.rr;
                let pick = (0..n)
                    .map(|k| (start + k) % n)
                    .find(|i| available.contains(i))
                    .expect("available is non-empty");
                st.rr = (pick + 1) % n;
                pick
            }
            Strategy::Random => available[rand::rng().random_range(0..available.len())],
            Strategy::LeastUsed => *available
                .iter()
                .min_by_key(|i| st.proxies[**i].uses)
                .expect("non-empty"),
            Strategy::Weighted => {
                let total: u64 = available
                    .iter()
                    .map(|i| u64::from(st.proxies[*i].spec.weight.max(1)))
                    .sum();
                let mut r = rand::rng().random_range(0..total);
                *available
                    .iter()
                    .find(|i| {
                        let w = u64::from(st.proxies[**i].spec.weight.max(1));
                        if r < w {
                            true
                        } else {
                            r -= w;
                            false
                        }
                    })
                    .expect("weights cover the range")
            }
            Strategy::StickyPerItem => {
                let d = Md5::digest(item_hash.as_bytes());
                let h = u64::from_be_bytes(d[..8].try_into().expect("md5 has 16 bytes"));
                let start = (h % n as u64) as usize;
                (0..n)
                    .map(|k| (start + k) % n)
                    .find(|i| available.contains(i))
                    .expect("available is non-empty")
            }
        };
        let p = &mut st.proxies[idx];
        p.uses += 1;
        let lease = Lease {
            timeline: self.clone(),
            idx,
            proxy_id: p.id.clone(),
            upstream: p.upstream.clone(),
            country: p.country.clone(),
            scraper: scraper.to_string(),
            item_hash: item_hash.to_string(),
            started: Instant::now(),
            done: AtomicBool::new(false),
        };
        let (id, ip, country) = (p.id.clone(), p.exit_ip.clone(), p.country.clone());
        drop(st);
        self.emit(
            &id,
            item_hash,
            scraper,
            "lease",
            &[("exit_ip", json!(ip)), ("country", json!(country))],
        );
        Ok(lease)
    }

    /// Record where a proxy exits (filled by geo-sync). Python: cached per proxy in the timeline.
    pub fn set_geo(&self, proxy_id: &str, geo: &GeoInfo) {
        let mut st = self.state.lock().unwrap();
        if let Some(p) = st.proxies.iter_mut().find(|p| p.id == proxy_id) {
            p.exit_ip = Some(geo.ip.clone());
            p.country.get_or_insert_with(|| geo.country_code.clone());
        }
    }

    /// Start the background health checks (called automatically when a tokio runtime is active).
    pub fn start_health_checks(self: &Arc<Self>) {
        let Some(h) = self.cfg.health_check.clone() else {
            return;
        };
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let weak = Arc::downgrade(self);
        handle.spawn(async move {
            loop {
                let Some(tl) = weak.upgrade() else { return };
                tl.run_health_check_once(&h.url).await;
                drop(tl);
                tokio::time::sleep(h.interval).await;
            }
        });
    }

    /// Check every proxy once now (`health_ok` / `health_fail` events). Failures count toward `max_failures`.
    pub async fn run_health_check_once(self: &Arc<Self>, url: &str) {
        let targets: Vec<(usize, String, Arc<Upstream>)> = {
            let st = self.state.lock().unwrap();
            st.proxies
                .iter()
                .enumerate()
                .map(|(i, p)| (i, p.id.clone(), p.upstream.clone()))
                .collect()
        };
        for (idx, id, up) in targets {
            let t0 = Instant::now();
            let res = fetch_via(Some(&up), url, Duration::from_secs(20)).await;
            let ms = t0.elapsed().as_millis() as u64;
            match res {
                Ok(r) if r.status == 200 => {
                    let body = r.text();
                    let ip = body.trim().to_string();
                    let ip_ok = ip.len() < 46
                        && ip
                            .chars()
                            .all(|c| c.is_ascii_hexdigit() || c == '.' || c == ':');
                    {
                        let mut st = self.state.lock().unwrap();
                        if ip_ok {
                            st.proxies[idx].exit_ip = Some(ip.clone());
                        }
                    }
                    self.emit(
                        &id,
                        "",
                        "",
                        "health_ok",
                        &[
                            ("latency_ms", json!(ms)),
                            ("exit_ip", json!(ip_ok.then_some(ip))),
                        ],
                    );
                }
                other => {
                    let why = match other {
                        Ok(r) => format!("HTTP {}", r.status),
                        Err(e) => e.to_string(),
                    };
                    self.emit(
                        &id,
                        "",
                        "",
                        "health_fail",
                        &[("latency_ms", json!(ms)), ("error", json!(why.clone()))],
                    );
                    let mut st = self.state.lock().unwrap();
                    let p = &mut st.proxies[idx];
                    p.failures += 1;
                    p.consecutive_failures += 1;
                    if p.consecutive_failures >= self.cfg.max_failures {
                        self.start_cooldown(p, &why, "", "");
                    }
                }
            }
        }
    }

    /// Per-proxy summary: uses, success rate, bans, average latency and time in cooldown.
    pub fn report(&self) -> String {
        let st = self.state.lock().unwrap();
        let mut out = String::from(
            "proxy                          uses  success%  bans  avg_ms  cooldown_s\n",
        );
        for p in &st.proxies {
            let done = p.successes + p.failures + p.bans;
            let rate = if done == 0 {
                0.0
            } else {
                100.0 * p.successes as f64 / done as f64
            };
            let avg = p.latency_total_ms.checked_div(p.latency_n).unwrap_or(0);
            let cool =
                p.cooldown_total + p.cooldown_started.map_or(Duration::ZERO, |s| s.elapsed());
            out.push_str(&format!(
                "{:<30} {:>4}  {:>7.1}  {:>4}  {:>6}  {:>10.1}\n",
                p.id,
                p.uses,
                rate,
                p.bans,
                avg,
                cool.as_secs_f64()
            ));
        }
        out
    }

    /// Structured counters for one proxy id (tests / dashboards).
    pub fn stats(&self, proxy_id: &str) -> Option<ProxyStats> {
        let st = self.state.lock().unwrap();
        st.proxies
            .iter()
            .find(|p| p.id == proxy_id)
            .map(|p| ProxyStats {
                uses: p.uses,
                successes: p.successes,
                failures: p.failures,
                bans: p.bans,
                in_cooldown: p.cooldown_until.is_some(),
                exit_ip: p.exit_ip.clone(),
            })
    }

    /// Ids of all proxies in configuration order.
    pub fn proxy_ids(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .proxies
            .iter()
            .map(|p| p.id.clone())
            .collect()
    }

    /// Rebuild counters and cooldowns from a JSONL log so a long job can resume. Returns events applied.
    pub fn replay(&self, path: impl AsRef<Path>) -> Result<usize> {
        let text = std::fs::read_to_string(path)?;
        let mut st = self.state.lock().unwrap();
        let mut applied = 0;
        let now = Utc::now();
        let mut open_cooldown: HashMap<String, chrono::DateTime<Utc>> = HashMap::new();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let (Some(id), Some(ev)) = (v["proxy_id"].as_str(), v["event"].as_str()) else {
                continue;
            };
            let Some(p) = st.proxies.iter_mut().find(|p| p.id == id) else {
                continue;
            };
            let ts = v["ts"]
                .as_str()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.with_timezone(&Utc));
            match ev {
                "lease" => p.uses += 1,
                "success" => {
                    p.successes += 1;
                    p.consecutive_failures = 0;
                    if let Some(ms) = v["latency_ms"].as_u64() {
                        p.latency_total_ms += ms;
                        p.latency_n += 1;
                    }
                }
                "failure" => {
                    p.failures += 1;
                    p.consecutive_failures += 1;
                }
                "ban" => p.bans += 1,
                "cooldown_start" => {
                    if let Some(t) = ts {
                        open_cooldown.insert(id.to_string(), t);
                    }
                }
                "cooldown_end" => {
                    open_cooldown.remove(id);
                }
                "health_ok" | "health_fail" | "rotate" => {}
                _ => continue,
            }
            if let Some(ip) = v["exit_ip"].as_str() {
                p.exit_ip = Some(ip.to_string());
            }
            applied += 1;
        }
        for (id, start) in open_cooldown {
            let elapsed = (now - start).to_std().unwrap_or(Duration::ZERO);
            if elapsed < self.cfg.cooldown_on_ban {
                if let Some(p) = st.proxies.iter_mut().find(|p| p.id == id) {
                    p.cooldown_started = Some(Instant::now() - elapsed);
                    p.cooldown_until = Some(Instant::now() + (self.cfg.cooldown_on_ban - elapsed));
                }
            }
        }
        Ok(applied)
    }

    fn finish(&self, lease: &Lease, outcome: Outcome) {
        if lease.done.swap(true, Ordering::SeqCst) {
            return;
        }
        let ms = lease.started.elapsed().as_millis() as u64;
        let mut st = self.state.lock().unwrap();
        let idx = lease.idx;
        let max_failures = self.cfg.max_failures;
        match &outcome {
            Outcome::Success => {
                let p = &mut st.proxies[idx];
                p.successes += 1;
                p.consecutive_failures = 0;
                p.latency_total_ms += ms;
                p.latency_n += 1;
                drop(st);
                self.emit(
                    &lease.proxy_id,
                    &lease.item_hash,
                    &lease.scraper,
                    "success",
                    &[("latency_ms", json!(ms)), ("country", json!(lease.country))],
                );
            }
            Outcome::Failure(err) => {
                let p = &mut st.proxies[idx];
                p.failures += 1;
                p.consecutive_failures += 1;
                // cause first, then effect: the `failure` line precedes `cooldown_start`
                self.emit(
                    &lease.proxy_id,
                    &lease.item_hash,
                    &lease.scraper,
                    "failure",
                    &[("latency_ms", json!(ms)), ("error", json!(err))],
                );
                if p.consecutive_failures >= max_failures {
                    self.start_cooldown(p, err, &lease.scraper, &lease.item_hash);
                }
            }
            Outcome::Banned(err) => {
                self.emit(
                    &lease.proxy_id,
                    &lease.item_hash,
                    &lease.scraper,
                    "ban",
                    &[("latency_ms", json!(ms)), ("error", json!(err))],
                );
                let p = &mut st.proxies[idx];
                p.bans += 1;
                self.start_cooldown(p, err, &lease.scraper, &lease.item_hash);
                st.item_banned
                    .entry(lease.item_hash.clone())
                    .or_default()
                    .insert(idx);
            }
        }
    }
}

/// Counters for one proxy.
#[derive(Debug, Clone, PartialEq)]
pub struct ProxyStats {
    pub uses: u64,
    pub successes: u64,
    pub failures: u64,
    pub bans: u64,
    pub in_cooldown: bool,
    pub exit_ip: Option<String>,
}

enum Outcome {
    Success,
    Failure(String),
    Banned(String),
}

/// One proxy handed to one item. Report `success()`, `failure(err)` or `banned()`; a lease dropped
/// without an outcome counts as a failure.
pub struct Lease {
    timeline: Arc<ProxyTimeline>,
    idx: usize,
    proxy_id: String,
    upstream: Arc<Upstream>,
    country: Option<String>,
    scraper: String,
    item_hash: String,
    started: Instant,
    done: AtomicBool,
}

impl std::fmt::Debug for Lease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Lease({})", self.proxy_id)
    }
}

impl Lease {
    pub fn proxy_id(&self) -> &str {
        &self.proxy_id
    }
    pub fn upstream(&self) -> &Arc<Upstream> {
        &self.upstream
    }
    pub fn item_hash(&self) -> &str {
        &self.item_hash
    }
    pub fn country(&self) -> Option<&str> {
        self.country.as_deref()
    }
    pub fn success(&self) {
        self.timeline.finish(self, Outcome::Success);
    }
    pub fn failure(&self, err: impl std::fmt::Display) {
        self.timeline
            .finish(self, Outcome::Failure(err.to_string()));
    }
    /// HTTP 403/429, Cloudflare detection, ...: bench this proxy and never give it to this item again.
    pub fn banned(&self) {
        self.timeline
            .finish(self, Outcome::Banned("ban signal".into()));
    }
    pub fn banned_because(&self, why: impl std::fmt::Display) {
        self.timeline.finish(self, Outcome::Banned(why.to_string()));
    }
    pub fn is_done(&self) -> bool {
        self.done.load(Ordering::SeqCst)
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.timeline.finish(
            self,
            Outcome::Failure("lease dropped without an outcome".into()),
        );
    }
}

// ---------- session: a lease bound to a live local forwarder, with rotation ----------

/// A lease attached to a [`LocalProxy`]. When the timeline has `rotate_every` / `rotate_every_n_requests`,
/// a background task swaps the forwarder's upstream for the next new connection (no Chrome restart).
pub struct ProxySession {
    timeline: Arc<ProxyTimeline>,
    scraper: String,
    item_hash: String,
    current: Mutex<Arc<Lease>>,
    rotations: AtomicU64,
    closed: AtomicBool,
}

impl ProxyTimeline {
    /// Lease a proxy and wrap it in a session.
    pub fn session(self: &Arc<Self>, scraper: &str, item_hash: &str) -> Result<Arc<ProxySession>> {
        let lease = Arc::new(self.next(scraper, item_hash)?);
        Ok(Arc::new(ProxySession {
            timeline: self.clone(),
            scraper: scraper.into(),
            item_hash: item_hash.into(),
            current: Mutex::new(lease),
            rotations: AtomicU64::new(0),
            closed: AtomicBool::new(false),
        }))
    }
}

impl std::fmt::Debug for ProxySession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ProxySession({})", self.lease().proxy_id)
    }
}

impl ProxySession {
    /// Remember where the leased proxy exits (geo-sync result), so it shows up in the log and report.
    pub fn record_geo(&self, geo: &GeoInfo) {
        self.timeline.set_geo(&self.lease().proxy_id, geo);
    }
    pub fn lease(&self) -> Arc<Lease> {
        self.current.lock().unwrap().clone()
    }
    pub fn upstream(&self) -> Arc<Upstream> {
        self.lease().upstream.clone()
    }
    pub fn rotations(&self) -> u64 {
        self.rotations.load(Ordering::SeqCst)
    }
    pub fn success(&self) {
        self.close_with(|l| l.success());
    }
    pub fn failure(&self, err: impl std::fmt::Display) {
        self.close_with(|l| l.failure(err));
    }
    pub fn banned(&self) {
        self.close_with(|l| l.banned());
    }
    pub fn banned_because(&self, why: impl std::fmt::Display) {
        self.close_with(|l| l.banned_because(why));
    }
    fn close_with(&self, f: impl FnOnce(&Lease)) {
        self.closed.store(true, Ordering::SeqCst);
        f(&self.lease());
    }

    /// Rotate to a different proxy now: the old lease is closed as a success, the forwarder switches.
    pub fn rotate(&self, local: &LocalProxy) -> Result<()> {
        let old = self.lease();
        let new = Arc::new(self.timeline.next_avoiding(
            &self.scraper,
            &self.item_hash,
            &[old.idx],
        )?);
        local.set_upstream((*new.upstream).clone());
        self.timeline.emit(
            &new.proxy_id,
            &self.item_hash,
            &self.scraper,
            "rotate",
            &[("from", json!(old.proxy_id))],
        );
        old.success();
        *self.current.lock().unwrap() = new;
        self.rotations.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    /// Bind to a running forwarder: point it at the leased upstream and, when the timeline asks for
    /// time- or count-based rotation, start the rotator task.
    pub fn attach(self: &Arc<Self>, local: Arc<LocalProxy>) {
        local.set_upstream((*self.upstream()).clone());
        let cfg = self.timeline.cfg.clone();
        if cfg.rotate_every.is_none() && cfg.rotate_every_n_requests.is_none() {
            return;
        }
        let weak = Arc::downgrade(self);
        let weak_local = Arc::downgrade(&local);
        tokio::spawn(async move {
            let (mut since, mut conns_at_rotation) = (Instant::now(), 0u64);
            loop {
                tokio::time::sleep(Duration::from_millis(250)).await;
                let (Some(s), Some(l)) = (weak.upgrade(), weak_local.upgrade()) else {
                    return;
                };
                if s.closed.load(Ordering::SeqCst) {
                    return;
                }
                let conns = l.stats().connections.load(Ordering::Relaxed);
                let due_time = cfg.rotate_every.is_some_and(|d| since.elapsed() >= d);
                let due_count = cfg
                    .rotate_every_n_requests
                    .is_some_and(|n| conns - conns_at_rotation >= n);
                if due_time || due_count {
                    match s.rotate(&l) {
                        Ok(()) => {
                            since = Instant::now();
                            conns_at_rotation = conns;
                        }
                        Err(e) => {
                            tracing::warn!("proxy rotation skipped: {e}");
                            since = Instant::now();
                        }
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tl(strategy: Strategy, n: usize) -> Arc<ProxyTimeline> {
        let cfg = TimelineConfig {
            strategy,
            cooldown_on_ban: Duration::from_millis(300),
            max_failures: 2,
            ..Default::default()
        };
        ProxyTimeline::new(
            cfg,
            (0..n)
                .map(|i| ProxySpec::new(format!("http://10.0.0.{}:80{}", i + 1, i)))
                .collect(),
        )
        .unwrap()
    }
    fn pick(t: &Arc<ProxyTimeline>, item: &str) -> String {
        let l = t.next("s", item).unwrap();
        let id = l.proxy_id().to_string();
        l.success();
        id
    }

    #[test]
    fn durations_and_windows() {
        assert_eq!(parse_duration("5m").unwrap(), Duration::from_secs(300));
        assert_eq!(parse_duration("2h").unwrap(), Duration::from_secs(7200));
        assert_eq!(parse_duration("250ms").unwrap(), Duration::from_millis(250));
        assert_eq!(parse_duration("90").unwrap(), Duration::from_secs(90));
        assert!(parse_duration("5x").is_err());
        assert!(in_window((9 * 60, 18 * 60), 12 * 60));
        assert!(!in_window((9 * 60, 18 * 60), 18 * 60));
        assert!(
            in_window((22 * 60, 6 * 60), 23 * 60)
                && in_window((22 * 60, 6 * 60), 60)
                && !in_window((22 * 60, 6 * 60), 12 * 60)
        );
        assert!(parse_window("25:00-26:00").is_err());
    }

    #[test]
    fn round_robin_cycles() {
        let t = tl(Strategy::RoundRobin, 3);
        let ids: Vec<_> = (0..6).map(|i| pick(&t, &format!("i{i}"))).collect();
        assert_eq!(ids[..3], ids[3..]);
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 3);
    }

    #[test]
    fn least_used_balances_and_weighted_prefers_heavy() {
        let t = tl(Strategy::LeastUsed, 3);
        for i in 0..9 {
            pick(&t, &format!("i{i}"));
        }
        for id in t.proxy_ids() {
            assert_eq!(t.stats(&id).unwrap().uses, 3);
        }
        let cfg = TimelineConfig {
            strategy: Strategy::Weighted,
            ..Default::default()
        };
        let w = ProxyTimeline::new(
            cfg,
            vec![
                ProxySpec::new("http://1.1.1.1:1").weight(9),
                ProxySpec::new("http://2.2.2.2:2").weight(1),
            ],
        )
        .unwrap();
        for i in 0..2000 {
            pick(&w, &format!("{i}"));
        }
        let heavy = w.stats(&w.proxy_ids()[0]).unwrap().uses;
        assert!(
            (1650..=1950).contains(&heavy),
            "weight 9:1 gave {heavy}/2000"
        );
    }

    #[test]
    fn sticky_per_item_is_stable_and_probes_past_cooldown() {
        let t = tl(Strategy::StickyPerItem, 4);
        let first = pick(&t, "same-item");
        for _ in 0..10 {
            assert_eq!(pick(&t, "same-item"), first);
        }
        let spread: HashSet<_> = (0..40).map(|i| pick(&t, &format!("item-{i}"))).collect();
        assert!(spread.len() >= 3, "items should spread over proxies");
        // ban the sticky proxy: the item moves, and a *new* lease never returns the banned one for that item
        let l = t.next("s", "same-item").unwrap();
        l.banned();
        assert_ne!(pick(&t, "same-item"), first);
    }

    #[test]
    fn ban_gives_a_different_proxy_and_cooldown_expires() {
        let t = tl(Strategy::RoundRobin, 2);
        let a = t.next("s", "item").unwrap();
        let banned_id = a.proxy_id().to_string();
        a.banned();
        assert!(t.stats(&banned_id).unwrap().in_cooldown);
        for _ in 0..5 {
            assert_ne!(
                pick(&t, "item"),
                banned_id,
                "a retry after a ban must use another proxy"
            );
        }
        // other items may still not use it during cooldown...
        for i in 0..4 {
            assert_ne!(pick(&t, &format!("other{i}")), banned_id);
        }
        std::thread::sleep(Duration::from_millis(350));
        // ...but after the cooldown it is back for other items (still barred for the banned item)
        let ids: HashSet<_> = (0..6).map(|i| pick(&t, &format!("later{i}"))).collect();
        assert!(ids.contains(&banned_id));
        assert_ne!(pick(&t, "item"), banned_id);
    }

    #[test]
    fn failures_in_a_row_trigger_cooldown_and_exhaustion_errors() {
        let t = tl(Strategy::RoundRobin, 1);
        t.next("s", "a").unwrap().failure("x");
        assert!(!t.stats(&t.proxy_ids()[0]).unwrap().in_cooldown);
        t.next("s", "b").unwrap().failure("y");
        assert!(
            t.stats(&t.proxy_ids()[0]).unwrap().in_cooldown,
            "max_failures=2 in a row"
        );
        assert!(
            matches!(t.next("s", "c"), Err(Error::Runtime(m)) if m.contains("no healthy proxy"))
        );
        // a success resets the streak
        let t = tl(Strategy::RoundRobin, 1);
        t.next("s", "a").unwrap().failure("x");
        t.next("s", "a").unwrap().success();
        t.next("s", "a").unwrap().failure("x");
        assert!(!t.stats(&t.proxy_ids()[0]).unwrap().in_cooldown);
    }

    #[test]
    fn dropped_lease_counts_as_failure() {
        let t = tl(Strategy::RoundRobin, 1);
        drop(t.next("s", "a").unwrap());
        assert_eq!(t.stats(&t.proxy_ids()[0]).unwrap().failures, 1);
    }

    #[test]
    fn windows_exclude_inactive_proxies() {
        let now = Local::now();
        let m = now.hour() * 60 + now.minute();
        let (open, closed) = (
            format!(
                "{:02}:{:02}-{:02}:{:02}",
                ((m + 1440 - 30) % 1440) / 60,
                ((m + 1440 - 30) % 1440) % 60,
                ((m + 30) % 1440) / 60,
                ((m + 30) % 1440) % 60
            ),
            format!(
                "{:02}:{:02}-{:02}:{:02}",
                ((m + 120) % 1440) / 60,
                ((m + 120) % 1440) % 60,
                ((m + 180) % 1440) / 60,
                ((m + 180) % 1440) % 60
            ),
        );
        let t = ProxyTimeline::new(
            TimelineConfig::default(),
            vec![
                ProxySpec::new("http://1.1.1.1:1").window(closed),
                ProxySpec::new("http://2.2.2.2:2").window(open),
            ],
        )
        .unwrap();
        let ids: HashSet<_> = (0..6).map(|i| pick(&t, &format!("{i}"))).collect();
        assert_eq!(ids, HashSet::from([t.proxy_ids()[1].clone()]));
    }

    #[test]
    fn toml_config_roundtrip() {
        let t = ProxyTimeline::from_toml_str(
            r#"
            [timeline]
            strategy = "weighted"
            rotate_every = "5m"
            rotate_every_n_requests = 50
            cooldown_on_ban = "10m"
            max_failures = 3
            health_check = { url = "https://api.ipify.org", interval = "2m" }

            [[proxy]]
            url = "http://user:pass@1.2.3.4:8000"
            weight = 2
            country = "US"
            tags = ["residential"]
            windows = ["09:00-18:00"]

            [[proxy]]
            url = "socks5://5.6.7.8:1080"
            "#,
        )
        .unwrap();
        let c = t.config();
        assert_eq!(c.strategy, Strategy::Weighted);
        assert_eq!(c.rotate_every, Some(Duration::from_secs(300)));
        assert_eq!(c.rotate_every_n_requests, Some(50));
        assert_eq!(
            c.health_check.as_ref().unwrap().interval,
            Duration::from_secs(120)
        );
        assert_eq!(t.proxy_ids(), ["1.2.3.4:8000#0", "5.6.7.8:1080#1"]);
        assert!(ProxyTimeline::from_toml_str(
            "[timeline]\nstrategy = \"nope\"\n[[proxy]]\nurl=\"http://h:1\""
        )
        .is_err());
        assert!(ProxyTimeline::from_toml_str("[timeline]").is_err());
    }

    #[test]
    fn jsonl_log_has_every_event_and_replay_restores_state() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("sub/timeline.jsonl");
        let cfg = TimelineConfig {
            log: Some(log.clone()),
            cooldown_on_ban: Duration::from_secs(600),
            max_failures: 5,
            ..Default::default()
        };
        let specs = || {
            vec![
                ProxySpec::new("http://1.1.1.1:1").country("US"),
                ProxySpec::new("http://2.2.2.2:2"),
            ]
        };
        let t = ProxyTimeline::new(cfg.clone(), specs()).unwrap();
        t.next("scraper_x", "h1").unwrap().success();
        t.next("scraper_x", "h2").unwrap().failure("boom");
        let l = t.next("scraper_x", "h3").unwrap();
        let banned = l.proxy_id().to_string();
        l.banned_because("HTTP 403");
        t.flush_log();
        assert_eq!(t.dropped_log_lines(), 0);

        let lines: Vec<Value> = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let events: Vec<&str> = lines.iter().map(|l| l["event"].as_str().unwrap()).collect();
        assert_eq!(
            events,
            [
                "lease",
                "success",
                "lease",
                "failure",
                "lease",
                "ban",
                "cooldown_start"
            ]
        );
        for l in &lines {
            for k in ["ts", "proxy_id", "item_hash", "scraper", "event"] {
                assert!(l.get(k).is_some(), "missing {k} in {l}");
            }
        }
        assert!(lines[1]["latency_ms"].is_u64());
        assert_eq!(lines[3]["error"], "boom");
        assert_eq!(lines[0]["country"], "US");
        assert!(chrono::DateTime::parse_from_rfc3339(lines[0]["ts"].as_str().unwrap()).is_ok());

        // a fresh timeline (new process) resumes from the log
        let t2 = ProxyTimeline::new(TimelineConfig { log: None, ..cfg }, specs()).unwrap();
        assert_eq!(t2.replay(&log).unwrap(), 7);
        let s = t2.stats(&banned).unwrap();
        assert_eq!(
            (s.uses, s.successes, s.bans, s.in_cooldown),
            (2, 1, 1, true),
            "counters and the ban cooldown survive the restart"
        );
        let other = t2.proxy_ids().into_iter().find(|i| *i != banned).unwrap();
        let o = t2.stats(&other).unwrap();
        assert_eq!((o.uses, o.failures), (1, 1));
        assert!(t2.report().contains(&banned));
    }
}
