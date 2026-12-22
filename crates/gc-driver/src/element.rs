//! A DOM element handle. Python: `core/element.py` + the `Element` wrapper in `driver.py`.
//!
//! An element is just a `backendNodeId` plus a snapshot of its attributes; nothing is kept alive in
//! the page (remote objects are released after each call), so thousands of elements cost almost no RAM.

use crate::tab::{js_error, Tab};
use gc_utils::{Error, Result};
use serde_json::{json, Value};

#[derive(Clone)]
pub struct Element {
    tab: Tab,
    backend_node_id: i64,
    node_name: String,
    attributes: Vec<(String, String)>,
}

/// Python: `is_function` — does the script already look like a function expression?
fn is_function(s: &str) -> bool {
    let s = s.trim();
    if s.starts_with("function") || s.starts_with("async") || s.starts_with('(') {
        return true;
    }
    // `el => ...`
    let ident_end = s
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .unwrap_or(s.len());
    ident_end > 0 && s[ident_end..].trim_start().starts_with("=>")
}

fn is_detached(e: &Error) -> bool {
    matches!(e, Error::Chrome { message, .. }
        if message.contains("Could not find node") || message.contains("No node") || message.contains("Cannot find context")
            || message.contains("not attached") || message.contains("Cannot find object with certain object id"))
}

impl Element {
    pub(crate) fn from_node(tab: Tab, node: &Value) -> Self {
        let attrs = node["attributes"]
            .as_array()
            .map(|a| {
                a.chunks(2)
                    .filter(|c| c.len() == 2)
                    .map(|c| {
                        (
                            c[0].as_str().unwrap_or("").to_string(),
                            c[1].as_str().unwrap_or("").to_string(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        Element {
            tab,
            backend_node_id: node["backendNodeId"].as_i64().unwrap_or(0),
            node_name: node["nodeName"].as_str().unwrap_or("").to_string(),
            attributes: attrs,
        }
    }

    pub fn backend_node_id(&self) -> i64 {
        self.backend_node_id
    }

    /// Python: `Element.tag_name` (lower-cased).
    pub fn tag_name(&self) -> String {
        self.node_name.to_lowercase()
    }

    /// Python: `Element.attributes` (snapshot taken when the element was found).
    pub fn attributes(&self) -> &[(String, String)] {
        &self.attributes
    }

    fn attr(&self, name: &str) -> Option<String> {
        self.attributes
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    }

    /// Python: `Element.src`
    pub fn src(&self) -> Option<String> {
        self.attr("src")
    }

    /// Python: `Element.href`
    pub fn href(&self) -> Option<String> {
        self.attr("href")
    }

    /// Python: `Element.get_attribute(attribute)` — `"value"` is read live from the page.
    pub async fn get_attribute(&self, attribute: &str) -> Result<Option<String>> {
        if attribute == "value" {
            return Ok(self.value().await?.as_str().map(String::from));
        }
        Ok(self.attr(attribute))
    }

    /// Python: `Element.value`
    pub async fn value(&self) -> Result<Value> {
        self.run_js("(el) => el.value", None).await
    }

    /// Python: `Element.text` — `innerText`, falling back to `textContent`.
    pub async fn text(&self) -> Result<String> {
        Ok(self
            .run_js("(el) => el.innerText || el.textContent", None)
            .await?
            .as_str()
            .unwrap_or("")
            .to_string())
    }

    /// Python: `Element.html` (`DOM.getOuterHTML`).
    pub async fn html(&self) -> Result<String> {
        let r = self
            .tab
            .send(
                "DOM.getOuterHTML",
                json!({"backendNodeId": self.backend_node_id}),
            )
            .await
            .map_err(|e| {
                if is_detached(&e) {
                    Error::DetachedElement
                } else {
                    e
                }
            })?;
        Ok(r["outerHTML"].as_str().unwrap_or_default().to_string())
    }

    async fn resolve(&self) -> Result<String> {
        let r = self
            .tab
            .send(
                "DOM.resolveNode",
                json!({"backendNodeId": self.backend_node_id}),
            )
            .await
            .map_err(|e| {
                if is_detached(&e) {
                    Error::DetachedElement
                } else {
                    e
                }
            })?;
        r["object"]["objectId"]
            .as_str()
            .map(String::from)
            .ok_or(Error::DetachedElement)
    }

    async fn call_on(&self, function: &str, object_id: &str) -> Result<Value> {
        let r = self
            .tab
            .send(
                "Runtime.callFunctionOn",
                json!({
                    "functionDeclaration": function,
                    "objectId": object_id,
                    "arguments": [{"objectId": object_id}],
                    "awaitPromise": true,
                    "userGesture": true,
                    "returnByValue": true,
                }),
            )
            .await;
        // Release the remote object so long scrapes do not accumulate handles in the page.
        let _ = self
            .tab
            .connection()
            .send_nowait("Runtime.releaseObject", json!({"objectId": object_id}));
        let r = r.map_err(|e| {
            if is_detached(&e) {
                Error::DetachedElement
            } else {
                e
            }
        })?;
        if let Some(d) = r.get("exceptionDetails") {
            return Err(js_error(function, d));
        }
        Ok(r["result"].clone())
    }

    /// Python: `Element.run_js(script, args)` — `script` is a function (`(el) => ...`) or a body that
    /// may use `el` and `args`.
    pub async fn run_js(&self, script: &str, args: Option<&Value>) -> Result<Value> {
        let script = script.trim();
        let func = if is_function(script) {
            script.to_string()
        } else {
            format!("(el) => {{{script}}}")
        };
        let prelude = match args {
            Some(a) => format!(
                "const args = JSON.parse({}); ",
                serde_json::to_string(&a.to_string()).expect("string")
            ),
            None => String::new(),
        };
        let wrapper = format!(
            "function (element) {{ {prelude}const resp = ({func})(element); return Promise.resolve(resp).then(x => JSON.stringify({{ \"x\": x }})); }}"
        );
        let id = self.resolve().await?;
        let res = self.call_on(&wrapper, &id).await?;
        match res["value"].as_str() {
            Some(s) => Ok(serde_json::from_str::<Value>(s)?
                .get("x")
                .cloned()
                .unwrap_or(Value::Null)),
            None => Ok(Value::Null),
        }
    }

    /// Python: `Element.click()` without human mode — `el.click()` with a user gesture.
    /// (Python also draws a red "flash" dot into the page; we do not — it is a detectable DOM mutation.)
    pub async fn click(&self) -> Result<()> {
        let id = self.resolve().await?;
        self.call_on("(el) => el.click()", &id).await?;
        Ok(())
    }

    /// Python: `Element.focus()`.
    pub async fn focus(&self) -> Result<()> {
        self.run_js("(el) => el.focus()", None).await.map(|_| ())
    }

    /// Python: `Element.send_keys(text)` / `Driver.type` — focus, then one `char` event per character.
    pub async fn type_text(&self, text: &str) -> Result<()> {
        self.focus().await?;
        for ch in text.chars() {
            self.tab
                .send(
                    "Input.dispatchKeyEvent",
                    json!({"type": "char", "text": ch.to_string()}),
                )
                .await?;
        }
        Ok(())
    }

    /// Python: `Element.remove()`.
    pub async fn remove(&self) -> Result<()> {
        self.run_js("(el) => el.remove()", None).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::is_function;

    #[test]
    fn function_detection() {
        assert!(is_function("(el) => el.value"));
        assert!(is_function("el => el.value"));
        assert!(is_function("function (e) { return 1 }"));
        assert!(is_function("async (el) => 1"));
        assert!(!is_function("return el.value"));
        assert!(!is_function("el.focus(); return 1"));
    }
}
