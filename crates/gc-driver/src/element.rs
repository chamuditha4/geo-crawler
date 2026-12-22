//! A DOM element handle. Python: `core/element.py` + the `Element` wrapper (and `IframeElement`) in `driver.py`.
//!
//! An element is a `backendNodeId` plus a snapshot of its attributes; nothing is kept alive in the page (remote
//! objects are released after each call), so thousands of elements cost almost no RAM. Iframe elements are
//! ordinary elements: selecting *on* an iframe element searches its content document (as in Python).

use crate::human::{ClickOpts, MoveOpts, ReleaseCondition, ScrollStyle, Target};
use crate::scope::{Scope, ScopeRoot};
use crate::tab::{js_error, Tab};
use base64::Engine;
use gc_utils::{Error, Result};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

#[derive(Clone)]
pub struct Element {
    tab: Tab,
    backend_node_id: i64,
    node_name: String,
    node_type: i64,
    attributes: Vec<(String, String)>,
    /// Enclosing iframe elements (backend node ids, outermost first).
    frames: Arc<Vec<i64>>,
    /// For elements inside an out-of-process iframe: the `<iframe>` element (in the parent tab) hosting it.
    /// Coordinates inside such a frame are relative to its own viewport, so the host's rect is added.
    host: Option<Arc<Element>>,
}

/// Python: `_Position` / `DictPosition` — an element's box. Coordinates are relative to the viewport of the frame
/// that contains the element; see [`Element::get_bounding_rect_with_iframe_offset`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Page-absolute centre (`get_bounding_rect(absolute=True)` only).
    pub abs_center: Option<(f64, f64)>,
}

impl Rect {
    pub fn left(&self) -> f64 {
        self.x
    }
    pub fn top(&self) -> f64 {
        self.y
    }
    pub fn right(&self) -> f64 {
        self.x + self.width
    }
    pub fn bottom(&self) -> f64 {
        self.y + self.height
    }
    /// Python: `calc_center`.
    pub fn center(&self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
}

/// Python: `select_option(value=..., index=..., label=...)` — checked in this order, one is required.
#[derive(Debug, Clone, Default)]
pub struct SelectBy {
    pub value: Option<Vec<String>>,
    pub index: Option<Vec<usize>>,
    pub label: Option<Vec<String>>,
}

impl SelectBy {
    pub fn value(v: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            value: Some(v.into_iter().map(Into::into).collect()),
            ..Default::default()
        }
    }
    pub fn index(i: impl IntoIterator<Item = usize>) -> Self {
        Self {
            index: Some(i.into_iter().collect()),
            ..Default::default()
        }
    }
    pub fn label(v: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            label: Some(v.into_iter().map(Into::into).collect()),
            ..Default::default()
        }
    }
}

/// CSS attribute-selector string literal.
fn css_str(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// Python: `is_function` — does the script already look like a function expression?
fn is_function(s: &str) -> bool {
    let s = s.trim();
    if s.starts_with("function") || s.starts_with("async") || s.starts_with('(') {
        return true;
    }
    let ident_end = s
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .unwrap_or(s.len());
    ident_end > 0 && s[ident_end..].trim_start().starts_with("=>")
}

/// The first shadow root in `node`'s subtree, the node's own first (depth-first, document order).
fn first_shadow_root(node: &Value) -> Option<&Value> {
    if let Some(r) = node["shadowRoots"].as_array().and_then(|a| a.first()) {
        return Some(r);
    }
    node["children"]
        .as_array()?
        .iter()
        .find_map(first_shadow_root)
}

const DETACHED_MARK: &str = "__gc_element_detached__";

fn detached_or_js(core: &str, details: &Value) -> Error {
    if details["exception"]["description"]
        .as_str()
        .is_some_and(|d| d.contains(DETACHED_MARK))
    {
        return Error::DetachedElement;
    }
    js_error(core, details)
}

fn is_detached(e: &Error) -> bool {
    matches!(e, Error::Chrome { message, .. }
        if message.contains("Could not find node") || message.contains("No node") || message.contains("Cannot find context")
            || message.contains("not attached") || message.contains("Cannot find object with certain object id"))
}

fn map_detached(e: Error) -> Error {
    if is_detached(&e) {
        Error::DetachedElement
    } else {
        e
    }
}

impl Element {
    pub(crate) fn from_node(
        tab: Tab,
        node: &Value,
        frames: Arc<Vec<i64>>,
        host: Option<Arc<Element>>,
    ) -> Self {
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
            node_type: node["nodeType"].as_i64().unwrap_or(1),
            attributes: attrs,
            frames,
            host,
        }
    }

    /// A node found in the same scope as `self` (same tab, same hosting frame).
    fn derive(&self, node: &Value) -> Element {
        Element::from_node(
            self.tab.clone(),
            node,
            self.frames.clone(),
            self.host.clone(),
        )
    }

    /// An element known only by id (no attribute snapshot).
    pub(crate) fn bare(
        tab: Tab,
        backend_node_id: i64,
        node_name: &str,
        frames: Arc<Vec<i64>>,
        host: Option<Arc<Element>>,
    ) -> Self {
        Element {
            tab,
            backend_node_id,
            node_name: node_name.to_string(),
            node_type: 1,
            attributes: vec![],
            frames,
            host,
        }
    }

    pub fn backend_node_id(&self) -> i64 {
        self.backend_node_id
    }
    pub(crate) fn node_type(&self) -> i64 {
        self.node_type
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

    /// Python: `Driver.get_all_attributes(selector)` as a map.
    pub fn attributes_map(&self) -> serde_json::Map<String, Value> {
        self.attributes
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect()
    }

    /// Python: `Element.src` (the attribute as written, not resolved).
    pub fn src(&self) -> Option<String> {
        self.attr("src")
    }

    /// Python: `Element.href` (the attribute as written, not resolved).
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
            .map_err(map_detached)?;
        Ok(r["outerHTML"].as_str().unwrap_or_default().to_string())
    }

    /// The first text node's value inside this element (what Python's `core.Element.text` returns).
    pub async fn first_text(&self) -> Result<Option<String>> {
        let v = self
            .call("function(){ const n = this.ownerDocument.createTreeWalker(this, NodeFilter.SHOW_TEXT).nextNode(); return n ? n.nodeValue : null; }", &[])
            .await?;
        Ok(v.as_str().map(String::from))
    }

    // ------------------------------------------------------------------ remote calls

    async fn resolve(&self) -> Result<String> {
        let r = self
            .tab
            .send(
                "DOM.resolveNode",
                json!({"backendNodeId": self.backend_node_id}),
            )
            .await
            .map_err(map_detached)?;
        r["object"]["objectId"]
            .as_str()
            .map(String::from)
            .ok_or(Error::DetachedElement)
    }

    fn release(&self, object_id: &str) {
        let _ = self
            .tab
            .connection()
            .send_nowait("Runtime.releaseObject", json!({"objectId": object_id}));
    }

    async fn call_raw(&self, function: &str, args: &[Value], by_value: bool) -> Result<Value> {
        let id = self.resolve().await?;
        let arguments: Vec<Value> = args.iter().map(|a| json!({"value": a})).collect();
        // Python `raise_if_disconnected`: a removed node still resolves, so check `isConnected` in the same call.
        let wrapped = format!("function(...a) {{ if (!this.isConnected) throw new Error('{DETACHED_MARK}'); return ({function}).apply(this, a); }}");
        let r = self
            .tab
            .send(
                "Runtime.callFunctionOn",
                json!({
                    "functionDeclaration": wrapped, "objectId": id, "arguments": arguments,
                    "awaitPromise": true, "userGesture": true, "returnByValue": by_value,
                }),
            )
            .await;
        self.release(&id);
        let r = r.map_err(map_detached)?;
        if let Some(d) = r.get("exceptionDetails") {
            return Err(detached_or_js(function, d));
        }
        Ok(r["result"].clone())
    }

    /// `function(args...) { ... }` with `this` = this element; result by value.
    pub(crate) async fn call(&self, function: &str, args: &[Value]) -> Result<Value> {
        Ok(self.call_raw(function, args, true).await?["value"].clone())
    }

    /// Run a function returning an array of DOM nodes and wrap each as an [`Element`].
    pub(crate) async fn call_for_elements(
        &self,
        function: &str,
        args: &[Value],
        frames: Arc<Vec<i64>>,
    ) -> Result<Vec<Element>> {
        let r = self.call_raw(function, args, false).await?;
        let Some(arr) = r["objectId"].as_str().map(String::from) else {
            return Ok(vec![]);
        };
        let props = self
            .tab
            .send(
                "Runtime.getProperties",
                json!({"objectId": arr, "ownProperties": true}),
            )
            .await;
        self.release(&arr);
        let props = props?;
        let mut out = Vec::new();
        for p in props["result"].as_array().cloned().unwrap_or_default() {
            if !p["name"]
                .as_str()
                .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
            {
                continue;
            }
            let Some(oid) = p["value"]["objectId"].as_str() else {
                continue;
            };
            let d = self
                .tab
                .send("DOM.describeNode", json!({"objectId": oid}))
                .await;
            self.release(oid);
            if let Ok(d) = d {
                out.push(Element::from_node(
                    self.tab.clone(),
                    &d["node"],
                    frames.clone(),
                    self.host.clone(),
                ));
            }
        }
        Ok(out)
    }

    /// Python: `Element.run_js(script, args)` — `script` is a function (`(el) => ...`) or a body that may use
    /// `el` and `args`.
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
            "function (element) {{ if (!element.isConnected) throw new Error('{DETACHED_MARK}'); {prelude}const resp = ({func})(element); return Promise.resolve(resp).then(x => JSON.stringify({{ \"x\": x }})); }}"
        );
        let id = self.resolve().await?;
        let r = self
            .tab
            .send(
                "Runtime.callFunctionOn",
                json!({"functionDeclaration": wrapper, "objectId": id, "arguments": [{"objectId": id}],
                       "awaitPromise": true, "userGesture": true, "returnByValue": true}),
            )
            .await;
        self.release(&id);
        let r = r.map_err(map_detached)?;
        if let Some(d) = r.get("exceptionDetails") {
            return Err(detached_or_js(&wrapper, d));
        }
        match r["result"]["value"].as_str() {
            Some(s) => Ok(serde_json::from_str::<Value>(s)?
                .get("x")
                .cloned()
                .unwrap_or(Value::Null)),
            None => Ok(Value::Null),
        }
    }

    // ------------------------------------------------------------------ scope / selection

    /// The scope selectors run in when called on this element.
    pub fn scope(&self) -> Scope {
        Scope {
            tab: self.tab.clone(),
            root: Some(ScopeRoot {
                backend_id: self.backend_node_id,
                node_name: self.node_name.clone(),
                frames: self.frames.clone(),
            }),
            host: self.host.clone(),
        }
    }

    /// Python: `Element.select(selector, wait)` — descendants (an iframe element searches its document).
    pub async fn select(&self, selector: &str, wait: Option<f64>) -> Result<Option<Element>> {
        self.scope().select(selector, wait).await
    }
    /// Python: `Element.select_all`.
    pub async fn select_all(&self, selector: &str, wait: Option<f64>) -> Result<Vec<Element>> {
        self.scope().select_all(selector, wait).await
    }
    /// Python: `IframeElement.count`.
    pub async fn count(&self, selector: &str, wait: Option<f64>) -> Result<usize> {
        self.scope().count(selector, wait).await
    }
    /// Python: `Element.wait_for_element`.
    pub async fn wait_for_element(&self, selector: &str, wait: Option<f64>) -> Result<Element> {
        self.scope().wait_for_element(selector, wait).await
    }
    /// Python: `Element.is_element_present`.
    pub async fn is_element_present(&self, selector: &str, wait: Option<f64>) -> Result<bool> {
        self.scope().is_element_present(selector, wait).await
    }
    /// Python: `Element.select_iframe` (same as `select`; the result is an iframe element).
    pub async fn select_iframe(
        &self,
        selector: &str,
        wait: Option<f64>,
    ) -> Result<Option<Element>> {
        self.select(selector, wait).await
    }

    /// Is this an `<iframe>`/`<frame>`?
    pub fn is_iframe(&self) -> bool {
        matches!(self.node_name.as_str(), "IFRAME" | "FRAME")
    }

    /// Python: `IframeElement.iframe_url` — the URL of the iframe's document (in-process or out-of-process frame).
    pub async fn iframe_url(&self) -> Result<String> {
        let d = self
            .tab
            .send(
                "DOM.describeNode",
                json!({"backendNodeId": self.backend_node_id, "depth": 1, "pierce": true}),
            )
            .await
            .map_err(map_detached)?;
        if let Some(u) = d["node"]["contentDocument"]["documentURL"].as_str() {
            return Ok(u.to_string());
        }
        // Cross-site frame: its document lives in its own target.
        if let Some(fid) = d["node"]["frameId"].as_str() {
            let t = self.tab.send("Target.getTargets", json!({})).await?;
            if let Some(u) = t["targetInfos"]
                .as_array()
                .and_then(|a| a.iter().find(|t| t["targetId"] == fid))
                .and_then(|t| t["url"].as_str())
            {
                return Ok(u.to_string());
            }
        }
        Err(Error::Driver(
            "this element is not an iframe with a loaded document".into(),
        ))
    }

    /// Python: `get_iframe_by_link(link_regex, wait)` — the first iframe *inside this scope* whose document URL
    /// matches the regex (`None` regex = any iframe).
    pub async fn get_iframe_by_link(
        &self,
        link_regex: Option<&str>,
        wait: Option<f64>,
    ) -> Result<Option<Element>> {
        crate::scope::iframe_by_link(&self.scope(), link_regex, wait).await
    }

    /// Python: `get_shadow_root(wait)` — the element's shadow root (open **or closed**) as a scope to select in.
    ///
    /// Python hit-tests the element's top-left corner, so it also "finds" the root of a *descendant* host that is
    /// rendered there. That is how Cloudflare's widget is reached (the response `<input>`'s parent holds a `<div>` whose
    /// closed root contains the iframe). We reproduce it structurally: the element's own root first, otherwise the first
    /// root among its descendants (up to three levels, document order).
    pub async fn get_shadow_root(&self, wait: Option<f64>) -> Result<Option<Element>> {
        Scope::poll(&self.tab, wait, || async {
            let d = self
                .tab
                .send(
                    "DOM.describeNode",
                    json!({"backendNodeId": self.backend_node_id, "depth": 3, "pierce": true}),
                )
                .await
                .map_err(map_detached)?;
            Ok(first_shadow_root(&d["node"]).map(|n| self.derive(n)))
        })
        .await
    }

    // ------------------------------------------------------------------ tree

    /// Python: `Element.parent`.
    pub async fn parent(&self) -> Result<Option<Element>> {
        self.parent_element().await
    }

    pub(crate) async fn parent_element(&self) -> Result<Option<Element>> {
        let r = self
            .call_raw(
                "function(){ return this.parentElement || this.parentNode; }",
                &[],
                false,
            )
            .await?;
        let Some(oid) = r["objectId"].as_str() else {
            return Ok(None);
        };
        let d = self
            .tab
            .send("DOM.describeNode", json!({"objectId": oid}))
            .await;
        self.release(oid);
        match d {
            Ok(d) if d["node"]["nodeType"].as_i64() == Some(9) => Ok(None), // the Document is not an element
            Ok(d) => Ok(Some(self.derive(&d["node"]))),
            Err(e) if is_detached(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Python: `Element.children` — the child nodes (text nodes included, like nodriver).
    pub async fn children(&self) -> Result<Vec<Element>> {
        let d = self
            .tab
            .send(
                "DOM.describeNode",
                json!({"backendNodeId": self.backend_node_id, "depth": 1}),
            )
            .await
            .map_err(map_detached)?;
        Ok(d["node"]["children"]
            .as_array()
            .map(|a| a.iter().map(|n| self.derive(n)).collect())
            .unwrap_or_default())
    }

    /// Python: `Element.all_parents` — nearest first.
    pub async fn all_parents(&self) -> Result<Vec<Element>> {
        let mut out = Vec::new();
        let mut cur = self.parent_element().await?;
        while let Some(p) = cur {
            cur = p.parent_element().await?;
            out.push(p);
        }
        Ok(out)
    }

    /// Python: `get_parent_which_satisfies(predicate)`.
    pub async fn get_parent_which_satisfies(
        &self,
        predicate: impl Fn(&Element) -> bool,
    ) -> Result<Option<Element>> {
        let mut cur = self.parent_element().await?;
        while let Some(p) = cur {
            if predicate(&p) {
                return Ok(Some(p));
            }
            cur = p.parent_element().await?;
        }
        Ok(None)
    }

    /// Python: `get_parent_which_is(tag_name)`.
    pub async fn get_parent_which_is(&self, tag_name: &str) -> Result<Option<Element>> {
        self.get_parent_which_satisfies(|e| e.tag_name() == tag_name)
            .await
    }

    // ------------------------------------------------------------------ links

    async fn link_elems(
        &self,
        selector: &str,
        tag: &str,
        wait: Option<f64>,
    ) -> Result<Vec<Element>> {
        self.scope()
            .select_all_named(selector, Some(tag), wait)
            .await
    }

    /// Python: `Element.get_link(selector, url_contains_text, element_contains_text, wait)`.
    pub async fn get_link(
        &self,
        selector: &str,
        url_contains: Option<&str>,
        text_contains: Option<&str>,
        wait: Option<f64>,
    ) -> Result<Option<String>> {
        let els = self.link_elems(selector, "a", wait).await?;
        crate::scope::first_link(els, url_contains, text_contains, Element::href).await
    }
    /// Python: `Element.get_all_links`.
    pub async fn get_all_links(
        &self,
        selector: &str,
        url_contains: Option<&str>,
        text_contains: Option<&str>,
        wait: Option<f64>,
    ) -> Result<Vec<String>> {
        let els = self.link_elems(selector, "a", wait).await?;
        crate::scope::all_links(els, url_contains, text_contains, Element::href).await
    }
    /// Python: `Element.get_image_link`.
    pub async fn get_image_link(
        &self,
        selector: &str,
        url_contains: Option<&str>,
        text_contains: Option<&str>,
        wait: Option<f64>,
    ) -> Result<Option<String>> {
        let els = self.link_elems(selector, "img", wait).await?;
        crate::scope::first_link(els, url_contains, text_contains, Element::src).await
    }
    /// Python: `Element.get_all_image_links`.
    pub async fn get_all_image_links(
        &self,
        selector: &str,
        url_contains: Option<&str>,
        text_contains: Option<&str>,
        wait: Option<f64>,
    ) -> Result<Vec<String>> {
        let els = self.link_elems(selector, "img", wait).await?;
        crate::scope::all_links(els, url_contains, text_contains, Element::src).await
    }

    // ------------------------------------------------------------------ actions

    /// Python: `Element.click()` — a real mouse click with a human curve when human mode is on, otherwise
    /// `el.click()` with a user gesture (Python also draws a red "flash" dot into the page; we do not — it is a
    /// detectable DOM mutation).
    pub async fn click(&self) -> Result<()> {
        self.click_with(false).await
    }

    /// Python: `Element.click(skip_move=...)` — `skip_move` only matters in human mode (click where the mouse is).
    pub async fn click_with(&self, skip_move: bool) -> Result<()> {
        if let Some(h) = self.tab.active_human() {
            return h
                .click(
                    Target::Element(self),
                    ClickOpts {
                        skip_move,
                        ..Default::default()
                    },
                )
                .await;
        }
        self.call("function(){ this.click(); }", &[])
            .await
            .map(|_| ())
    }

    /// Python: `Element.focus()`.
    pub async fn focus(&self) -> Result<()> {
        self.call("function(){ this.focus(); }", &[])
            .await
            .map(|_| ())
    }

    /// Python: `Element.send_keys(text)` / `Driver.type`. In human mode with `TypingStyle::Human` this is real
    /// keyboard typing (see `human::typing`); otherwise focus + one instant `char` event per character.
    pub async fn type_text(&self, text: &str) -> Result<()> {
        if let Some(h) = self.tab.active_human() {
            return h.type_human(self, text).await;
        }
        self.type_text_instant(text).await
    }

    /// The Python behaviour of `send_keys`.
    pub(crate) async fn type_text_instant(&self, text: &str) -> Result<()> {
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

    /// Python: `Element.clear()` / `clear_input` — `el.value = ""` (no events, like Python).
    pub async fn clear(&self) -> Result<()> {
        self.call("function(){ this.value = ''; }", &[])
            .await
            .map(|_| ())
    }

    /// Python: `Element.set_value(value)` — `el.value = value` (no events, like Python).
    pub async fn set_value(&self, value: &str) -> Result<()> {
        self.call("function(v){ this.value = v; }", &[json!(value)])
            .await
            .map(|_| ())
    }

    /// Python: `Element.set_text(text)` — only for an element whose single child is a text node (or a text node).
    pub async fn set_text(&self, text: &str) -> Result<()> {
        let ok = self
            .call(
                "function(v){ if (this.nodeType === 3) { this.nodeValue = v; return true; } \
                 if (this.childNodes.length === 1 && this.firstChild.nodeType === 3) { this.firstChild.nodeValue = v; return true; } return false; }",
                &[json!(text)],
            )
            .await?;
        if ok == Value::Bool(true) {
            Ok(())
        } else {
            Err(Error::Runtime("Can only set value of text nodes".into()))
        }
    }

    /// Python: `Element.check_element()` — click it unless it is already checked.
    pub async fn check_element(&self) -> Result<()> {
        if self
            .call("function(){ return !!this.checked; }", &[])
            .await?
            != Value::Bool(true)
        {
            self.click().await?;
        }
        Ok(())
    }

    /// Python: `Element.uncheck_element()`.
    pub async fn uncheck_element(&self) -> Result<()> {
        if self
            .call("function(){ return !!this.checked; }", &[])
            .await?
            == Value::Bool(true)
        {
            self.click().await?;
        }
        Ok(())
    }

    /// Python: `Element.select_option(selector, value=, index=, label=)` on a `<select>`: pick options by
    /// `value`, 0-based `index` or `label`, firing `change` like a user (Python `perform_select_option`).
    pub async fn select_option(&self, by: &SelectBy, wait: Option<f64>) -> Result<()> {
        let selectors: Vec<String> = if let Some(v) = &by.value {
            v.iter()
                .map(|x| format!("option[value={}]", css_str(x)))
                .collect()
        } else if let Some(i) = &by.index {
            i.iter()
                .map(|x| format!("option:nth-child({})", x + 1))
                .collect()
        } else if let Some(l) = &by.label {
            l.iter()
                .map(|x| format!("option[label={}]", css_str(x)))
                .collect()
        } else {
            return Err(Error::Value(
                "One of 'value', 'index', or 'label' must be provided.".into(),
            ));
        };
        for s in selectors {
            let opt = self.wait_for_element(&s, wait).await?;
            if opt.node_name == "OPTION" {
                opt.call("function(){ this.selected = true; this.dispatchEvent(new Event('change', {view: window, bubbles: true})); }", &[]).await?;
            }
        }
        Ok(())
    }

    /// Python: `Element.remove()`.
    pub async fn remove(&self) -> Result<()> {
        self.call("function(){ this.remove(); }", &[])
            .await
            .map(|_| ())
    }

    // ------------------------------------------------------------------ scrolling

    /// Python: `Element.scroll_to_bottom(smooth_scroll=True)`.
    pub async fn scroll_to_bottom(&self, smooth: bool) -> Result<()> {
        let b = if smooth { "smooth" } else { "auto" };
        self.call(
            "function(b){ this.scrollTo({top: this.scrollHeight, behavior: b}); }",
            &[json!(b)],
        )
        .await
        .map(|_| ())
    }

    /// Python: `Element.can_scroll_further()`.
    pub async fn can_scroll_further(&self) -> Result<bool> {
        Ok(self
            .call("function(){ return !(Math.abs(this.scrollTop - (this.scrollHeight - this.offsetHeight)) <= 3); }", &[])
            .await?
            == Value::Bool(true))
    }

    /// Python: `Element.scroll(by=1000, smooth_scroll=True)`.
    pub async fn scroll(&self, by: i64, smooth: bool) -> Result<()> {
        if let Some(h) = self
            .tab
            .active_human()
            .filter(|h| h.profile().scrolling == ScrollStyle::Wheel)
        {
            return h.wheel_scroll_element(self, by).await;
        }
        let b = if smooth { "smooth" } else { "auto" };
        self.call(
            "function(by, b){ this.scrollBy({top: by, behavior: b}); }",
            &[json!(by), json!(b)],
        )
        .await
        .map(|_| ())
    }

    /// Python: `Element.scroll_into_view()` — `DOM.scrollIntoViewIfNeeded`; failures are ignored (like Python).
    pub async fn scroll_into_view(&self) -> Result<()> {
        let _ = self
            .tab
            .send(
                "DOM.scrollIntoViewIfNeeded",
                json!({"backendNodeId": self.backend_node_id}),
            )
            .await;
        Ok(())
    }

    // ------------------------------------------------------------------ files

    fn ensure_supports_file_upload(&self) -> Result<()> {
        if self.node_name.to_lowercase() != "input" || self.attr("type").as_deref() != Some("file")
        {
            return Err(Error::Driver(format!(
                "Element <{}> does not support file uploads.",
                self.tag_name()
            )));
        }
        Ok(())
    }

    /// Python: `upload_file(file_path)`.
    pub async fn upload_file(&self, file_path: &str) -> Result<()> {
        self.ensure_supports_file_upload()?;
        let abs = std::path::absolute(file_path)?;
        if !abs.exists() {
            return Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("File not found: {}", abs.display()),
            )));
        }
        if !abs.is_file() {
            return Err(Error::Value(format!(
                "Path is not a file: {}",
                abs.display()
            )));
        }
        self.send_files(&[abs.display().to_string()]).await
    }

    /// Python: `upload_multiple_files(file_paths)`.
    pub async fn upload_multiple_files(&self, file_paths: &[&str]) -> Result<()> {
        let abs: Vec<String> = file_paths
            .iter()
            .map(|p| std::path::absolute(p).map(|a| a.display().to_string()))
            .collect::<std::io::Result<_>>()?;
        self.ensure_supports_file_upload()?;
        let multiple = match self.attr("multiple") {
            None => false,
            Some(v) => !matches!(v.as_str(), "f" | "false"),
        };
        if !multiple {
            return Err(Error::Driver(format!(
                "Element <{}> does not support multiple file uploads.",
                self.tag_name()
            )));
        }
        self.send_files(&abs).await
    }

    async fn send_files(&self, files: &[String]) -> Result<()> {
        self.tab
            .send(
                "DOM.setFileInputFiles",
                json!({"files": files, "backendNodeId": self.backend_node_id}),
            )
            .await
            .map_err(map_detached)?;
        Ok(())
    }

    // ------------------------------------------------------------------ mouse (human)

    /// Python: `Element._get_x_y_with_iframe_offset(x, y)` — a point relative to this element (for an `<iframe>`,
    /// relative to its content box) in top-level viewport coordinates.
    pub async fn xy_with_iframe_offset(&self, x: f64, y: f64) -> Result<(f64, f64)> {
        if self.is_iframe() {
            let (ox, oy) = self.frame_content_origin().await?;
            return Ok((x + ox, y + oy));
        }
        let r = self.get_bounding_rect_with_iframe_offset().await?;
        Ok((x + r.x, y + r.y))
    }

    fn human_or_create(&self) -> Result<std::sync::Arc<crate::human::HumanShared>> {
        self.tab.human.clone().ok_or_else(|| {
            Error::Driver("this element does not belong to a Driver (no mouse available)".into())
        })
    }

    /// Python: `Element.click_at_point(x, y, skip_move=False)` (coordinates relative to the element). Plain CDP
    /// click when human mode is off, a human click when on.
    pub async fn click_at_point(&self, x: f64, y: f64, skip_move: bool) -> Result<()> {
        let (x, y) = self.xy_with_iframe_offset(x, y).await?;
        let h = self.human_or_create()?;
        h.click_point(x, y, skip_move).await
    }

    /// Python: `Element.move_mouse_here(is_jump=False)`.
    pub async fn move_mouse_here(&self, is_jump: bool) -> Result<()> {
        let h = self.human_or_create()?;
        h.move_to(
            Target::Element(self),
            MoveOpts {
                is_jump,
                ..Default::default()
            },
        )
        .await
    }

    /// Python: `Element.move_mouse_to_point(x, y, is_jump=False)`.
    pub async fn move_mouse_to_point(&self, x: f64, y: f64, is_jump: bool) -> Result<()> {
        let (x, y) = self.xy_with_iframe_offset(x, y).await?;
        self.human_or_create()?
            .move_mouse_to_point(x, y, is_jump, false)
            .await
    }

    /// Python: `Element.mouse_press(x, y)`.
    pub async fn mouse_press(&self, x: f64, y: f64) -> Result<()> {
        let (x, y) = self.xy_with_iframe_offset(x, y).await?;
        self.human_or_create()?.mouse_press(x, y).await
    }

    /// Python: `Element.mouse_release(x, y)`.
    pub async fn mouse_release(&self, x: f64, y: f64) -> Result<()> {
        let (x, y) = self.xy_with_iframe_offset(x, y).await?;
        self.human_or_create()?.mouse_release(x, y).await
    }

    /// Python: `Element.mouse_press_and_hold(x, y, release_condition, release_condition_check_interval, click_duration)`.
    pub async fn mouse_press_and_hold(
        &self,
        x: f64,
        y: f64,
        release_condition: Option<ReleaseCondition>,
        check_interval: f64,
        click_duration: Option<f64>,
    ) -> Result<()> {
        let (x, y) = self.xy_with_iframe_offset(x, y).await?;
        self.human_or_create()?
            .mouse_press_and_hold(x, y, release_condition, check_interval, click_duration)
            .await
    }

    /// Python: `Element.drag_and_drop_to(to_point)` with another element as the destination.
    pub async fn drag_and_drop_to(&self, to: &Element) -> Result<()> {
        self.human_or_create()?
            .drag_and_drop(
                Target::Element(self),
                Some(Target::Element(to)),
                None,
                None,
                false,
            )
            .await
    }

    /// Python: `Element.drag_and_drop_to((x, y))` — the point is relative to this element, like Python.
    pub async fn drag_and_drop_to_point(&self, x: f64, y: f64) -> Result<()> {
        let (x, y) = self.xy_with_iframe_offset(x, y).await?;
        self.human_or_create()?
            .drag_and_drop(
                Target::Element(self),
                Some(Target::Point(x, y)),
                None,
                None,
                false,
            )
            .await
    }

    /// Python: `control_scroll_bar(scroll_bar_element, amount_by_percentage, orientation, steady)`.
    pub async fn control_scroll_bar(
        &self,
        amount: f64,
        horizontal: bool,
        steady: bool,
    ) -> Result<()> {
        self.human_or_create()?
            .control_scroll_bar(self, amount, horizontal, steady)
            .await
    }

    // ------------------------------------------------------------------ geometry & screenshots

    /// Python: `Element.get_bounding_rect(absolute=False)` — the element's box (content quad) in the viewport of
    /// the frame that contains it; `absolute` also fills the page-absolute centre.
    pub async fn get_bounding_rect(&self, absolute: bool) -> Result<Rect> {
        let q = self
            .tab
            .send(
                "DOM.getContentQuads",
                json!({"backendNodeId": self.backend_node_id}),
            )
            .await
            .map_err(map_detached)?;
        let pts: Vec<f64> = match q["quads"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(Value::as_array)
        {
            Some(p) if p.len() >= 8 => p.iter().filter_map(Value::as_f64).collect(),
            _ => {
                let c = self
                    .call("function(){ const r = this.getBoundingClientRect(); return [r.left, r.top, r.right, r.top, r.right, r.bottom, r.left, r.bottom]; }", &[])
                    .await?;
                let v: Vec<f64> = c
                    .as_array()
                    .map(|a| a.iter().filter_map(Value::as_f64).collect())
                    .unwrap_or_default();
                if v.len() < 8 {
                    return Err(Error::ElementPositionNotFound(self.tag_name()));
                }
                v
            }
        };
        let xs = [pts[0], pts[2], pts[4], pts[6]];
        let ys = [pts[1], pts[3], pts[5], pts[7]];
        let (x, y) = (
            xs.iter().cloned().fold(f64::MAX, f64::min),
            ys.iter().cloned().fold(f64::MAX, f64::min),
        );
        let mut r = Rect {
            x,
            y,
            width: xs.iter().cloned().fold(f64::MIN, f64::max) - x,
            height: ys.iter().cloned().fold(f64::MIN, f64::max) - y,
            abs_center: None,
        };
        if absolute {
            let s = self
                .tab
                .evaluate("return [window.scrollX, window.scrollY]", None)
                .await?;
            let (sx, sy) = (s[0].as_f64().unwrap_or(0.0), s[1].as_f64().unwrap_or(0.0));
            r.abs_center = Some((r.x + sx + r.width / 2.0, r.y + sy + r.height / 2.0));
        }
        Ok(r)
    }

    /// Python: `_get_bounding_rect_with_iframe_offset()` — the box in **top-level viewport coordinates**, ready
    /// for `Input.dispatchMouseEvent`.
    ///
    /// Measured, not assumed (see the `iframes_nested_cross_origin_and_offsets_with_real_clicks` e2e test, which
    /// clicks with real mouse events): for **same-process iframes** `DOM.getContentQuads` already returns
    /// main-frame viewport coordinates, borders/padding/margins of every enclosing iframe included, so nothing is
    /// added. For **out-of-process (cross-site) iframes** the quads are relative to the frame's own viewport, so
    /// the rect of the hosting `<iframe>` (itself offset-corrected, recursively) is added — like Python's
    /// `IframeTab._get_bounding_rect_with_iframe_offset`.
    pub async fn get_bounding_rect_with_iframe_offset(&self) -> Result<Rect> {
        let mut r = self.get_bounding_rect(false).await?;
        if let Some(h) = &self.host {
            // Out-of-process iframe: our quads are relative to that frame's own viewport (= the host's content box).
            let (ox, oy) = Box::pin(h.frame_content_origin()).await?;
            r.x += ox;
            r.y += oy;
        }
        Ok(r)
    }

    /// Top-left of this `<iframe>`'s **content box** (where the framed document's viewport starts), in top-level
    /// viewport coordinates. `DOM.getContentQuads` reports the iframe's *border box*; border and padding are
    /// added back, unless the quad turns out to be the content box already (checked against `offsetWidth`).
    pub(crate) async fn frame_content_origin(&self) -> Result<(f64, f64)> {
        let q = self.get_bounding_rect_with_iframe_offset().await?;
        let m = self
            .call(
                "function(){ const cs = getComputedStyle(this); return [this.offsetWidth, this.clientLeft, this.clientTop, parseFloat(cs.paddingLeft) || 0, parseFloat(cs.paddingTop) || 0]; }",
                &[],
            )
            .await?;
        let n: Vec<f64> = m
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_f64).collect())
            .unwrap_or_default();
        if n.len() < 5 || (q.width - n[0]).abs() >= 1.0 {
            return Ok((q.x, q.y)); // content box already
        }
        Ok((q.x + n[1] + n[3], q.y + n[2] + n[4]))
    }

    /// The box as the element's *own document* sees it (`getBoundingClientRect`): relative to the iframe's
    /// content box, not to the top-level viewport.
    pub async fn get_frame_local_rect(&self) -> Result<Rect> {
        let v = self.call("function(){ const r = this.getBoundingClientRect(); return [r.x, r.y, r.width, r.height]; }", &[]).await?;
        let n: Vec<f64> = v
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_f64).collect())
            .unwrap_or_default();
        if n.len() < 4 {
            return Err(Error::ElementPositionNotFound(self.tag_name()));
        }
        Ok(Rect {
            x: n[0],
            y: n[1],
            width: n[2],
            height: n[3],
            abs_center: None,
        })
    }

    /// Python: `Element.save_screenshot(filename)` — screenshot of this element only.
    pub async fn save_screenshot(&self, filename: &str) -> Result<String> {
        if filename.trim().is_empty() {
            return Err(Error::InvalidFilename(filename.to_string()));
        }
        let (path, shown) = crate::paths::create_screenshot_filename(filename)?;
        let r = self.get_bounding_rect_with_iframe_offset().await?;
        // `clip` is in page coordinates: add the scroll offset of the top-level page.
        let s = self
            .tab
            .evaluate("return [window.scrollX, window.scrollY]", None)
            .await?;
        let (sx, sy) = (s[0].as_f64().unwrap_or(0.0), s[1].as_f64().unwrap_or(0.0));
        if r.width <= 0.0 || r.height <= 0.0 {
            return Err(Error::ElementPosition);
        }
        let data = self
            .tab
            .send(
                "Page.captureScreenshot",
                json!({"format": "png", "captureBeyondViewport": true,
                       "clip": {"x": r.x + sx, "y": r.y + sy, "width": r.width, "height": r.height, "scale": 1}}),
            )
            .await?;
        let data = data["data"]
            .as_str()
            .filter(|d| !d.is_empty())
            .ok_or(Error::ElementScreenshot)?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|_| Error::ElementScreenshot)?;
        tokio::fs::write(&path, bytes).await?;
        println!("View screenshot at {shown}");
        Ok(path.display().to_string())
    }

    // ------------------------------------------------------------------ video

    /// Python: `Element.download_video(filename, wait_for_download_completion=True, duration=None)` for `<video>`.
    /// Records the playing video with `MediaRecorder` and downloads the result into `output/downloads/`.
    pub async fn download_video(
        &self,
        filename: &str,
        wait_for_completion: bool,
        duration: Option<f64>,
    ) -> Result<()> {
        if self.node_name != "VIDEO" {
            return Err(Error::Driver(format!("Element '<{}>' is not a video element. Recording is only supported on video elements.", self.tag_name())));
        }
        let name = {
            let f = filename.trim();
            if f.ends_with(".mp4") {
                f.to_string()
            } else {
                format!("{f}.mp4")
            }
        };
        crate::paths::allow_downloads(&self.tab).await?;
        let (_, shown) = crate::paths::get_download_filename(&name)?;
        self.call("function(){ this.pause(); }", &[]).await?;
        self.call(
            r#"function(name, duration) {
                var vid = this;
                var stream = vid.captureStream();
                var mr = new MediaRecorder(stream, {audio: true, video: true});
                mr.ondataavailable = function(e) {
                    var f = new File([e.data], name, {type: 'octet/stream'});
                    var link = document.createElement('a');
                    link.setAttribute('href', URL.createObjectURL(f));
                    link.setAttribute('download', name);
                    link.style.display = 'none';
                    document.body.appendChild(link);
                    link.click();
                    vid['_recording'] = false;
                    document.body.removeChild(link);
                };
                mr.start();
                vid.addEventListener('ended', () => mr.stop());
                vid.addEventListener('pause', () => mr.stop());
                vid.addEventListener('abort', () => mr.stop());
                if (duration) { setTimeout(() => { vid.pause(); vid.play(); }, duration); }
                vid['_recording'] = true;
            }"#,
            &[
                json!(name),
                json!(duration.map_or(0, |d| (d * 1000.0) as i64)),
            ],
        )
        .await?;
        self.call("function(){ this.play(); }", &[]).await?;
        if wait_for_completion {
            while !self.is_video_downloaded(&name).await? {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
            println!("View downloaded video at {shown}");
        }
        Ok(())
    }

    /// Python: `Element.is_video_downloaded()`.
    pub async fn is_video_downloaded(&self, filename: &str) -> Result<bool> {
        let rec = self
            .call("function(){ return this['_recording']; }", &[])
            .await?;
        if rec.is_null() {
            return Ok(false);
        }
        let (abs, _) = crate::paths::get_download_filename(filename)?;
        Ok(rec == Value::Bool(false) && Path::new(&abs).exists())
    }
}

impl std::fmt::Debug for Element {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "<{}", self.tag_name())?;
        for (k, v) in &self.attributes {
            write!(f, " {k}=\"{v}\"")?;
        }
        write!(f, ">")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn function_detection() {
        assert!(is_function("(el) => el.value"));
        assert!(is_function("el => el.value"));
        assert!(is_function("function (e) { return 1 }"));
        assert!(is_function("async (el) => 1"));
        assert!(!is_function("return el.value"));
        assert!(!is_function("el.focus(); return 1"));
    }

    #[test]
    fn css_string_escaping() {
        assert_eq!(css_str("a'b"), "'a\\'b'");
        assert_eq!(css_str("back\\slash"), "'back\\\\slash'");
        assert_eq!(css_str("plain"), "'plain'");
    }

    #[test]
    fn rect_helpers() {
        let r = Rect {
            x: 10.0,
            y: 20.0,
            width: 30.0,
            height: 40.0,
            abs_center: None,
        };
        assert_eq!(
            (r.left(), r.top(), r.right(), r.bottom()),
            (10.0, 20.0, 40.0, 60.0)
        );
        assert_eq!(r.center(), (25.0, 40.0));
    }
}
