//! Where a selector runs: the page document, an element's subtree, an **iframe's content document** or a
//! **shadow root** (open *or closed*). Python: `tab.select(..., _node=...)`, `IframeElement`, `get_shadow_root`.
//!
//! Everything goes through the DOM domain, which sees through iframes and shadow roots at protocol level
//! (same-origin policy does not apply to it). That is why one mechanism covers nested cross-origin iframes
//! and closed shadow DOM, with no `Runtime` involvement for plain selection (stealth, CLAUDE.md §4.5).

use crate::element::Element;
use crate::tab::Tab;
use gc_utils::{Error, Result};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Python: `wait_for_result` polls every 0.5 s; 0.1 s finds elements sooner (see PARITY.md).
pub(crate) const POLL: Duration = Duration::from_millis(100);

pub(crate) fn is_missing_node(e: &Error) -> bool {
    matches!(e, Error::Chrome { message, .. }
        if message.contains("Could not find node") || message.contains("No node") || message.contains("Cannot find context")
            || message.contains("Document needs to be requested") || message.contains("not attached"))
}

/// A selection root.
#[derive(Clone)]
pub struct Scope {
    pub(crate) tab: Tab,
    pub(crate) root: Option<ScopeRoot>,
    /// Set when `tab` is the target of an out-of-process iframe: the `<iframe>` element hosting it.
    pub(crate) host: Option<Arc<Element>>,
}

#[derive(Clone)]
pub(crate) struct ScopeRoot {
    pub backend_id: i64,
    pub node_name: String,
    /// Enclosing iframe elements (backend node ids), outermost first — used for coordinate offsets.
    pub frames: Arc<Vec<i64>>,
}

impl ScopeRoot {
    fn is_frame(&self) -> bool {
        matches!(self.node_name.as_str(), "IFRAME" | "FRAME")
    }
    /// Frames enclosing nodes found *inside* this root.
    pub(crate) fn inner_frames(&self) -> Arc<Vec<i64>> {
        if self.is_frame() {
            let mut v = (*self.frames).clone();
            v.push(self.backend_id);
            Arc::new(v)
        } else {
            self.frames.clone()
        }
    }
}

impl Scope {
    pub(crate) fn page(tab: Tab) -> Scope {
        Scope {
            tab,
            root: None,
            host: None,
        }
    }

    /// A cross-site iframe has no `contentDocument` here; its document is the root of its own target. Selection
    /// inside it runs on that target (Python: `IframeTab`).
    async fn oopif_scope(&self) -> Result<Option<Scope>> {
        let Some(root) = self.root.as_ref().filter(|r| r.is_frame()) else {
            return Ok(None);
        };
        let d = match self
            .tab
            .send(
                "DOM.describeNode",
                json!({"backendNodeId": root.backend_id, "depth": 1, "pierce": true}),
            )
            .await
        {
            Ok(d) => d,
            Err(e) if is_missing_node(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        if d["node"]["contentDocument"].is_object() {
            return Ok(None);
        }
        let Some(fid) = d["node"]["frameId"].as_str() else {
            return Ok(None);
        };
        let Some(ftab) = self.tab.frame_tab(fid).await? else {
            return Ok(None);
        };
        let host = Element::bare(
            self.tab.clone(),
            root.backend_id,
            &root.node_name,
            root.frames.clone(),
            self.host.clone(),
        );
        Ok(Some(Scope {
            tab: ftab,
            root: None,
            host: Some(Arc::new(host)),
        }))
    }

    fn frames(&self) -> Arc<Vec<i64>> {
        self.root
            .as_ref()
            .map_or_else(|| Arc::new(Vec::new()), ScopeRoot::inner_frames)
    }

    /// The `nodeId` queries run against, or `None` when the scope is gone / an unloaded iframe.
    async fn node_id(&self) -> Result<Option<i64>> {
        // The DOM agent needs the document requested once; depth 0 keeps it tiny.
        let doc = self.tab.send("DOM.getDocument", json!({"depth": 0})).await;
        let doc = match doc {
            Ok(d) => d,
            Err(e) if is_missing_node(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        let Some(root) = &self.root else {
            return Ok(doc["root"]["nodeId"].as_i64());
        };
        let mut backend = root.backend_id;
        if root.is_frame() {
            let d = self
                .tab
                .send(
                    "DOM.describeNode",
                    json!({"backendNodeId": backend, "depth": 1, "pierce": true}),
                )
                .await;
            let d = match d {
                Ok(d) => d,
                Err(e) if is_missing_node(&e) => return Ok(None),
                Err(e) => return Err(e),
            };
            match d["node"]["contentDocument"]["backendNodeId"].as_i64() {
                Some(b) => backend = b,
                None => return Ok(None), // iframe has no document (yet)
            }
        }
        let r = match self
            .tab
            .send(
                "DOM.pushNodesByBackendIdsToFrontend",
                json!({"backendNodeIds": [backend]}),
            )
            .await
        {
            Ok(r) => r,
            Err(e) if is_missing_node(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        Ok(r["nodeIds"][0].as_i64().filter(|n| *n != 0))
    }

    async fn describe(&self, node_id: i64) -> Result<Option<Element>> {
        match self
            .tab
            .send("DOM.describeNode", json!({"nodeId": node_id}))
            .await
        {
            Ok(d) => Ok(Some(Element::from_node(
                self.tab.clone(),
                &d["node"],
                self.frames(),
                self.host.clone(),
            ))),
            Err(e) if is_missing_node(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Python: `Tab.query_selector(selector, _node)` — one attempt.
    pub async fn query_selector(&self, selector: &str) -> Result<Option<Element>> {
        if let Some(s) = self.oopif_scope().await? {
            return Box::pin(s.query_selector(selector)).await;
        }
        let Some(nid) = self.node_id().await? else {
            return Ok(None);
        };
        match self
            .tab
            .send(
                "DOM.querySelector",
                json!({"nodeId": nid, "selector": selector.trim()}),
            )
            .await
        {
            Ok(r) => match r["nodeId"].as_i64().filter(|n| *n != 0) {
                Some(id) => self.describe(id).await,
                None => Ok(None),
            },
            Err(e) if is_missing_node(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn query_ids(&self, selector: &str) -> Result<Vec<i64>> {
        let Some(nid) = self.node_id().await? else {
            return Ok(vec![]);
        };
        match self
            .tab
            .send(
                "DOM.querySelectorAll",
                json!({"nodeId": nid, "selector": selector.trim()}),
            )
            .await
        {
            Ok(r) => Ok(r["nodeIds"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_i64).collect())
                .unwrap_or_default()),
            Err(e) if is_missing_node(&e) => Ok(vec![]),
            Err(e) => Err(e),
        }
    }

    /// Python: `Tab.query_selector_all(selector, _node)`; `node_name` keeps only that tag (`select_all(.., node_name="a")`).
    pub async fn query_selector_all(
        &self,
        selector: &str,
        node_name: Option<&str>,
    ) -> Result<Vec<Element>> {
        if let Some(s) = self.oopif_scope().await? {
            return Box::pin(s.query_selector_all(selector, node_name)).await;
        }
        let mut out = Vec::new();
        for id in self.query_ids(selector).await? {
            if let Some(el) = self.describe(id).await? {
                if node_name.is_none_or(|n| el.tag_name() == n) {
                    out.push(el);
                }
            }
        }
        Ok(out)
    }

    /// Python: `Tab.query_selector_count`.
    pub async fn query_selector_count(&self, selector: &str) -> Result<usize> {
        if let Some(s) = self.oopif_scope().await? {
            return Box::pin(s.query_selector_count(selector)).await;
        }
        Ok(self.query_ids(selector).await?.len())
    }

    /// Python: `wait_for_result(find, timeout)` — try once; with a timeout keep polling until found.
    pub(crate) async fn poll<T, F, Fut>(tab: &Tab, wait: Option<f64>, mut f: F) -> Result<Option<T>>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<Option<T>>>,
    {
        let start = Instant::now();
        let mut r = f().await?;
        if let Some(t) = wait.filter(|t| *t > 0.0) {
            while r.is_none() {
                if start.elapsed().as_secs_f64() > t {
                    return Ok(None);
                }
                if let Some(h) = tab.active_human() {
                    h.idle_tick().await; // our idle-jitter extension; a no-op unless enabled
                }
                tokio::time::sleep(POLL).await;
                r = f().await?;
            }
        }
        Ok(r)
    }

    /// Python: `select(selector, wait)`.
    pub async fn select(&self, selector: &str, wait: Option<f64>) -> Result<Option<Element>> {
        Self::poll(&self.tab, wait, || self.query_selector(selector)).await
    }

    /// Python: `select_all(selector, wait)`.
    pub async fn select_all(&self, selector: &str, wait: Option<f64>) -> Result<Vec<Element>> {
        self.select_all_named(selector, None, wait).await
    }

    /// `select_all` restricted to one tag name (`a`, `img`, ...).
    pub async fn select_all_named(
        &self,
        selector: &str,
        node_name: Option<&str>,
        wait: Option<f64>,
    ) -> Result<Vec<Element>> {
        Ok(Self::poll(&self.tab, wait, || async {
            Ok(Some(self.query_selector_all(selector, node_name).await?).filter(|v| !v.is_empty()))
        })
        .await?
        .unwrap_or_default())
    }

    /// Python: `count(selector, wait)`.
    pub async fn count(&self, selector: &str, wait: Option<f64>) -> Result<usize> {
        Ok(Self::poll(&self.tab, wait, || async {
            Ok(Some(self.query_selector_count(selector).await?).filter(|n| *n > 0))
        })
        .await?
        .unwrap_or(0))
    }

    /// Python: `wait_for_element(selector, wait)` — `ElementWithSelectorNotFoundException` on timeout.
    pub async fn wait_for_element(&self, selector: &str, wait: Option<f64>) -> Result<Element> {
        self.select(selector, wait)
            .await?
            .ok_or_else(|| Error::ElementWithSelectorNotFound(selector.to_string()))
    }

    /// Python: `is_element_present(selector, wait)`.
    pub async fn is_element_present(&self, selector: &str, wait: Option<f64>) -> Result<bool> {
        Ok(self.select(selector, wait).await?.is_some())
    }

    // ---------------- text search ----------------

    /// One attempt of Python's `find_elements_by_text`. At page level this is DevTools' own search (matches
    /// text, attribute values and tag names, across iframes and shadow DOM — exactly like Python); inside an
    /// iframe / element it walks the text nodes of that subtree.
    pub async fn find_by_text_once(
        &self,
        text: &str,
        exact: bool,
        type_: Option<&str>,
    ) -> Result<Vec<Element>> {
        if let Some(s) = self.oopif_scope().await? {
            return Box::pin(s.find_by_text_once(text, exact, type_)).await;
        }
        let banned = ["title", "meta", "script", "link", "style", "head"];
        let candidates = match &self.root {
            None => self.search_page(text).await?,
            Some(_) => self.search_subtree(text).await?,
        };
        let mut out: Vec<Element> = Vec::new();
        for el in candidates {
            let el = if el.node_type() == 3 {
                match el.parent_element().await? {
                    Some(p) => p,
                    None => el,
                }
            } else {
                el
            };
            let name = el.tag_name();
            let ok_type = match type_ {
                Some(t) => name == t,
                None => !banned.contains(&name.as_str()),
            };
            if !ok_type
                || out
                    .iter()
                    .any(|o| o.backend_node_id() == el.backend_node_id())
            {
                continue;
            }
            if exact && el.first_text().await?.as_deref() != Some(text) {
                continue;
            }
            out.push(el);
        }
        Ok(out)
    }

    async fn search_page(&self, text: &str) -> Result<Vec<Element>> {
        let _ = self
            .tab
            .send("DOM.getDocument", json!({"depth": 0}))
            .await?;
        let r = self
            .tab
            .send(
                "DOM.performSearch",
                json!({"query": text, "includeUserAgentShadowDOM": true}),
            )
            .await?;
        let (sid, n) = (
            r["searchId"].as_str().unwrap_or("").to_string(),
            r["resultCount"].as_i64().unwrap_or(0),
        );
        let ids: Vec<i64> = if n > 0 {
            self.tab
                .send(
                    "DOM.getSearchResults",
                    json!({"searchId": sid, "fromIndex": 0, "toIndex": n}),
                )
                .await?["nodeIds"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_i64).collect())
                .unwrap_or_default()
        } else {
            vec![]
        };
        let _ = self
            .tab
            .send("DOM.discardSearchResults", json!({"searchId": sid}))
            .await;
        let mut out = Vec::new();
        let frames = Arc::new(Vec::new());
        for id in ids {
            match self
                .tab
                .send("DOM.describeNode", json!({"nodeId": id}))
                .await
            {
                Ok(d) => out.push(Element::from_node(
                    self.tab.clone(),
                    &d["node"],
                    frames.clone(),
                    self.host.clone(),
                )),
                Err(e) if is_missing_node(&e) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    async fn search_subtree(&self, text: &str) -> Result<Vec<Element>> {
        let root = self.root.as_ref().expect("subtree scope");
        // `this` = the iframe's Document, or the element/shadow root itself.
        let holder = Element::bare(
            self.tab.clone(),
            root.backend_id,
            &root.node_name,
            root.frames.clone(),
            self.host.clone(),
        );
        let js = r#"function (text) {
            const root = (this.contentDocument) ? this.contentDocument : this;
            const doc = root.ownerDocument || root;
            const needle = text.toLowerCase();
            const out = []; const seen = new Set();
            const walk = (r) => {
              const w = doc.createTreeWalker(r, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT);
              let n;
              while ((n = w.nextNode())) {
                if (n.nodeType === 3) {
                  if (n.nodeValue.toLowerCase().includes(needle) && !seen.has(n)) { seen.add(n); out.push(n); }
                } else if (n.shadowRoot) { walk(n.shadowRoot); }
              }
            };
            walk(root);
            return out;
        }"#;
        holder
            .call_for_elements(js, &[json!(text)], self.frames())
            .await
    }

    /// Python: `find` — poll for the first match.
    pub async fn get_element_containing_text(
        &self,
        text: &str,
        wait: Option<f64>,
        type_: Option<&str>,
        exact: bool,
    ) -> Result<Option<Element>> {
        Self::poll(&self.tab, wait, || async {
            Ok(self
                .find_by_text_once(text, exact, type_)
                .await?
                .into_iter()
                .next())
        })
        .await
    }

    /// Python: `find_all` — poll until at least one match.
    pub async fn get_all_elements_containing_text(
        &self,
        text: &str,
        wait: Option<f64>,
        type_: Option<&str>,
        exact: bool,
    ) -> Result<Vec<Element>> {
        Ok(Self::poll(&self.tab, wait, || async {
            Ok(Some(self.find_by_text_once(text, exact, type_).await?).filter(|v| !v.is_empty()))
        })
        .await?
        .unwrap_or_default())
    }
}

/// Python: `get_iframe_elem_by_link` — the first `iframe` in `scope` whose document URL matches `link_regex`
/// (`None` = the first iframe with a loaded document). Polls for `wait` seconds.
pub(crate) async fn iframe_by_link(
    scope: &Scope,
    link_regex: Option<&str>,
    wait: Option<f64>,
) -> Result<Option<Element>> {
    let re = link_regex
        .map(regex::Regex::new)
        .transpose()
        .map_err(|e| Error::Value(format!("invalid iframe regex: {e}")))?;
    Scope::poll(&scope.tab, wait, || async {
        for el in scope.query_selector_all("iframe", None).await? {
            let Ok(url) = el.iframe_url().await else {
                continue;
            };
            if re.as_ref().is_none_or(|r| r.is_match(&url)) {
                return Ok(Some(el));
            }
        }
        Ok(None)
    })
    .await
}

fn passes(url: &str, text: &str, url_contains: Option<&str>, text_contains: Option<&str>) -> bool {
    url_contains
        .filter(|s| !s.is_empty())
        .is_none_or(|s| url.contains(s))
        && text_contains
            .filter(|s| !s.is_empty())
            .is_none_or(|s| text.contains(s))
}

/// Python `get_link` core: first element passing the url/text filters, returning its attribute.
pub(crate) async fn first_link(
    els: Vec<Element>,
    url_contains: Option<&str>,
    text_contains: Option<&str>,
    attr: fn(&Element) -> Option<String>,
) -> Result<Option<String>> {
    for el in els {
        let url = attr(&el).unwrap_or_default();
        let text = if text_contains.is_some() {
            el.text().await?
        } else {
            String::new()
        };
        if passes(&url, &text, url_contains, text_contains) {
            return Ok(attr(&el));
        }
    }
    Ok(None)
}

/// Python `get_all_links` core.
pub(crate) async fn all_links(
    els: Vec<Element>,
    url_contains: Option<&str>,
    text_contains: Option<&str>,
    attr: fn(&Element) -> Option<String>,
) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for el in els {
        let url = attr(&el).unwrap_or_default();
        let text = if text_contains.is_some() {
            el.text().await?
        } else {
            String::new()
        };
        if passes(&url, &text, url_contains, text_contains) {
            if let Some(u) = attr(&el) {
                out.push(u);
            }
        }
    }
    Ok(out)
}
