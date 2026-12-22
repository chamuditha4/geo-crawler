//! Python: `botasaurus/soupify.py` (BeautifulSoup). Backed by `scraper` (html5ever), the same
//! spec-compliant parser browsers use.

use crate::{Error, Result};
use scraper::{ElementRef, Html, Selector};

/// A parsed HTML document.
pub struct Soup {
    html: Html,
}

// SAFETY: `scraper::Html` is `!Send` only because html5ever stores text in non-atomic tendrils. A `Soup`
// owns its whole tree (it is built from a borrowed `&str`, so no tendril is shared with anything else) and
// every accessor returns owned `String`s, never a tendril or a reference that outlives `&Soup`. Moving the
// sole owner between threads is therefore sound; it is deliberately not `Sync`. This lets scrapers hold a
// `Soup` across `.await` points inside tokio tasks.
unsafe impl Send for Soup {}

fn selector(css: &str) -> Result<Selector> {
    Selector::parse(css).map_err(|e| Error::Value(format!("invalid CSS selector {css:?}: {e}")))
}

/// Python: `soupify(html)` — parse HTML.
pub fn soupify(html: impl AsRef<str>) -> Soup {
    Soup::parse(html)
}

impl Soup {
    pub fn parse(html: impl AsRef<str>) -> Soup {
        Soup {
            html: Html::parse_document(html.as_ref()),
        }
    }

    /// Parse a fragment (no implied `<html><body>`), e.g. an element's `outerHTML`.
    pub fn parse_fragment(html: impl AsRef<str>) -> Soup {
        Soup {
            html: Html::parse_fragment(html.as_ref()),
        }
    }

    /// Python: `soup.select(css)`.
    pub fn select(&self, css: &str) -> Result<Vec<Node<'_>>> {
        let sel = selector(css)?;
        Ok(self.html.select(&sel).map(|el| Node { el }).collect())
    }

    /// Python: `soup.select_one(css)`.
    pub fn select_one(&self, css: &str) -> Result<Option<Node<'_>>> {
        let sel = selector(css)?;
        Ok(self.html.select(&sel).next().map(|el| Node { el }))
    }

    /// Python: `soup.get_text()`.
    pub fn text(&self) -> String {
        self.html.root_element().text().collect()
    }

    /// Serialized document.
    pub fn html(&self) -> String {
        self.html.html()
    }
}

/// One element of a [`Soup`].
#[derive(Clone, Copy)]
pub struct Node<'a> {
    el: ElementRef<'a>,
}

impl<'a> Node<'a> {
    /// Python: `el.get_text()` — all descendant text, concatenated.
    pub fn text(&self) -> String {
        self.el.text().collect()
    }
    /// Python: `el.get_text(strip=True)`.
    pub fn text_trimmed(&self) -> String {
        self.text().trim().to_string()
    }
    /// Python: `el.get(name)` / `el[name]`.
    pub fn attr(&self, name: &str) -> Option<String> {
        self.el.value().attr(name).map(String::from)
    }
    /// Python: `el.name`.
    pub fn tag_name(&self) -> String {
        self.el.value().name().to_string()
    }
    /// Python: `str(el)` — outer HTML.
    pub fn html(&self) -> String {
        self.el.html()
    }
    /// Python: `el.decode_contents()` — inner HTML.
    pub fn inner_html(&self) -> String {
        self.el.inner_html()
    }
    /// Python: `el.select(css)` (descendants).
    pub fn select(&self, css: &str) -> Result<Vec<Node<'a>>> {
        let sel = selector(css)?;
        Ok(self.el.select(&sel).map(|el| Node { el }).collect())
    }
    /// Python: `el.select_one(css)`.
    pub fn select_one(&self, css: &str) -> Result<Option<Node<'a>>> {
        let sel = selector(css)?;
        Ok(self.el.select(&sel).next().map(|el| Node { el }))
    }
    /// Python: `el.parent`.
    pub fn parent(&self) -> Option<Node<'a>> {
        self.el
            .parent()
            .and_then(ElementRef::wrap)
            .map(|el| Node { el })
    }
    /// Python: `el.find_all(recursive=False)`.
    pub fn children(&self) -> Vec<Node<'a>> {
        self.el
            .children()
            .filter_map(ElementRef::wrap)
            .map(|el| Node { el })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HTML: &str = r#"<html><head><title>T</title></head><body>
        <div class="a"><p id="x">Hello <b>big</b> world</p><a href="/l1">one</a><a href="/l2">two</a></div>
        <ul><li>1</li><li>2</li></ul></body></html>"#;

    #[test]
    fn select_text_attr() {
        let s = soupify(HTML);
        assert_eq!(
            s.select("a")
                .unwrap()
                .iter()
                .map(|n| n.attr("href").unwrap())
                .collect::<Vec<_>>(),
            ["/l1", "/l2"]
        );
        let p = s.select_one("#x").unwrap().unwrap();
        assert_eq!(p.text(), "Hello big world");
        assert_eq!(p.tag_name(), "p");
        assert_eq!(p.inner_html(), "Hello <b>big</b> world");
        assert!(s.select_one("#nope").unwrap().is_none());
        assert_eq!(s.select("li").unwrap().len(), 2);
        assert_eq!(
            s.select_one("div.a")
                .unwrap()
                .unwrap()
                .select("a")
                .unwrap()
                .len(),
            2
        );
        assert_eq!(p.parent().unwrap().attr("class").as_deref(), Some("a"));
        assert!(s.select("[[bad").is_err());
        assert!(s.text().contains("Hello big world"));
    }

    #[test]
    fn soup_can_cross_threads() {
        let s = soupify(HTML);
        let n = std::thread::spawn(move || s.select("li").unwrap().len())
            .join()
            .unwrap();
        assert_eq!(n, 2);
    }
}
