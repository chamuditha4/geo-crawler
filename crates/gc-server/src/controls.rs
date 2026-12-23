//! Input validation. botasaurus_server runs the user's `backend/inputs/<scraper>.js` through the `botasaurus-controls` npm
//! package (`createControls(input_js).getBackendValidationResult(data)`) to validate the submitted data, apply defaults and
//! derive the task `metadata`. The same package is used here through one long-lived Node process (JSON lines over stdio).
//! Without Node/the package the server falls back to [`Passthrough`] and says so at startup (see `Server::detect_controls`).

use serde_json::{json, Map, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;

/// `{"errors": {field: [messages]}, "data": ..., "metadata": ...}`.
#[derive(Debug, Clone)]
pub struct Validation {
    pub errors: Map<String, Value>,
    pub data: Value,
    pub metadata: Value,
}

pub trait Controls: Send + Sync {
    /// Validate `data` for the scraper whose input definition is `input_js`.
    fn validate(
        &self,
        scraper_name: &str,
        input_js: &str,
        data: &Value,
    ) -> Result<Validation, String>;
    fn describe(&self) -> String;
}

/// No validation: the data is accepted as given and the metadata is empty.
pub struct Passthrough;

impl Controls for Passthrough {
    fn validate(&self, _: &str, _: &str, data: &Value) -> Result<Validation, String> {
        Ok(Validation {
            errors: Map::new(),
            data: data.clone(),
            metadata: json!({}),
        })
    }
    fn describe(&self) -> String {
        "none (input data is accepted as submitted)".into()
    }
}

const RUNNER: &str = r#"
const readline = require('readline');
const path = require('path');
let controlsPkg;
try { controlsPkg = require(require.resolve('botasaurus-controls', { paths: [process.cwd(), path.join(process.cwd(), 'frontend'), path.join(process.cwd(), 'frontend', 'node_modules')] })); }
catch (e) { process.stdout.write(JSON.stringify({ ready: false, error: String(e && e.message || e).split("\n")[0] }) + '\n'); process.exit(0); }
process.stdout.write(JSON.stringify({ ready: true }) + '\n');
const cache = new Map();
const rl = readline.createInterface({ input: process.stdin });
rl.on('line', (line) => {
  let req; try { req = JSON.parse(line); } catch (e) { return; }
  try {
    let c = cache.get(req.scraper);
    if (!c || c.js !== req.input_js) { c = { js: req.input_js, controls: controlsPkg.createControls(req.input_js) }; cache.set(req.scraper, c); }
    const r = c.controls.getBackendValidationResult(req.data);
    const v = (r && typeof r.valueOf === 'function') ? r.valueOf() : r;
    process.stdout.write(JSON.stringify({ id: req.id, result: v }) + '\n');
  } catch (e) {
    process.stdout.write(JSON.stringify({ id: req.id, error: String(e && e.stack || e) }) + '\n');
  }
});
"#;

pub struct NodeControls {
    io: Mutex<(Child, ChildStdin, BufReader<ChildStdout>, u64)>,
}

impl NodeControls {
    /// Start Node with the runner; `Err` explains why it cannot be used (no `node`, package not installed, ...).
    /// `dir` is the project directory whose `node_modules` hold `botasaurus-controls` (Python: the current directory).
    pub fn start(dir: &std::path::Path) -> Result<NodeControls, String> {
        let mut child = Command::new("node")
            .current_dir(dir)
            .arg("-e")
            .arg(RUNNER)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot run `node`: {e}"))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let mut out = BufReader::new(child.stdout.take().ok_or("no stdout")?);
        let mut line = String::new();
        out.read_line(&mut line).map_err(|e| e.to_string())?;
        let hello: Value = serde_json::from_str(line.trim())
            .map_err(|_| "node produced no handshake".to_string())?;
        if hello["ready"] != json!(true) {
            let _ = child.kill();
            return Err(format!(
                "the `botasaurus-controls` npm package is not available: {}",
                hello["error"].as_str().unwrap_or("unknown error")
            ));
        }
        Ok(NodeControls {
            io: Mutex::new((child, stdin, out, 0)),
        })
    }
}

impl Controls for NodeControls {
    fn validate(
        &self,
        scraper_name: &str,
        input_js: &str,
        data: &Value,
    ) -> Result<Validation, String> {
        let mut g = self
            .io
            .lock()
            .map_err(|_| "controls lock poisoned".to_string())?;
        g.3 += 1;
        let id = g.3;
        let req = json!({"id": id, "scraper": scraper_name, "input_js": input_js, "data": data});
        writeln!(g.1, "{req}").map_err(|e| e.to_string())?;
        g.1.flush().map_err(|e| e.to_string())?;
        let mut line = String::new();
        g.2.read_line(&mut line).map_err(|e| e.to_string())?;
        let resp: Value = serde_json::from_str(line.trim())
            .map_err(|_| "controls process closed unexpectedly".to_string())?;
        if let Some(e) = resp.get("error") {
            return Err(e.as_str().unwrap_or("controls error").to_string());
        }
        let r = &resp["result"];
        Ok(Validation {
            errors: r["errors"].as_object().cloned().unwrap_or_default(),
            data: r["data"].clone(),
            metadata: r.get("metadata").cloned().unwrap_or_else(|| json!({})),
        })
    }
    fn describe(&self) -> String {
        "node (botasaurus-controls)".into()
    }
}

impl Drop for NodeControls {
    fn drop(&mut self) {
        if let Ok(mut g) = self.io.lock() {
            let _ = g.0.kill();
        }
    }
}
