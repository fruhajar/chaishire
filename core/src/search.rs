//! SearXNG over plain HTTP. The instance has to allow the JSON format, which
//! means `formats: [html, json]` under `search:` in its settings.yml.
//!
//! Without that line every query comes back 403, which is the one failure the
//! error text calls out by name because it costs an hour otherwise.

use crate::config::Search as SearchCfg;
use crate::http;
use serde_json::Value;
use std::time::Duration;

pub struct Search<'a> {
    cfg: &'a SearchCfg,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub engine: String,
    /// Whatever the engine reported, unparsed: formats vary per engine.
    pub published: Option<String>,
}

impl<'a> Search<'a> {
    pub fn new(cfg: &'a SearchCfg) -> Self {
        Self { cfg }
    }

    pub fn enabled(&self) -> bool {
        !self.cfg.url.trim().is_empty()
    }

    pub fn query(&self, q: &str, news: bool) -> Result<Vec<Hit>, String> {
        if !self.enabled() {
            return Err("no search backend: set search.url to a SearXNG instance".into());
        }
        let url = format!(
            "{}/search?q={}&format=json&language=en{}",
            self.cfg.url.trim_end_matches('/'),
            urlencode(q),
            if news {
                "&categories=news&time_range=week"
            } else {
                ""
            }
        );
        let body = http::get(&url, Duration::from_secs(self.cfg.timeout_secs)).map_err(|e| {
            if e.contains("403") {
                format!("{e} (SearXNG needs json in search.formats)")
            } else {
                e
            }
        })?;
        let mut hits = parse(&body)?;
        hits.truncate(self.cfg.results);
        Ok(hits)
    }
}

pub fn parse(body: &str) -> Result<Vec<Hit>, String> {
    let v: Value = serde_json::from_str(body.trim())
        .map_err(|e| format!("searxng did not return json: {e}"))?;
    let rows = v
        .get("results")
        .and_then(Value::as_array)
        .ok_or("searxng reply has no results array")?;
    Ok(rows
        .iter()
        .map(|r| {
            let s = |k: &str| {
                r.get(k)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string()
            };
            Hit {
                title: s("title"),
                url: s("url"),
                snippet: s("content"),
                engine: s("engine"),
                published: r
                    .get("publishedDate")
                    .and_then(Value::as_str)
                    .map(|d| d.trim().to_string())
                    .filter(|d| !d.is_empty()),
            }
        })
        .filter(|h| !h.title.is_empty() || !h.snippet.is_empty())
        .collect())
}

/// Percent-encodes everything outside the unreserved set, so a topic with
/// spaces, ampersands or diacritics cannot rewrite the query string.
pub fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_hostile_topics() {
        assert_eq!(urlencode("prague trams"), "prague%20trams");
        assert_eq!(urlencode("a&b=c"), "a%26b%3Dc");
        assert_eq!(urlencode("Příbram"), "P%C5%99%C3%ADbram");
        assert_eq!(urlencode("safe-_.~"), "safe-_.~");
    }

    #[test]
    fn parses_a_reply() {
        let body = r#"{"query":"x","results":[
            {"title":"T1","url":"http://a","content":"snip one","engine":"duckduckgo",
             "publishedDate":"2026-12-04T10:00:00"},
            {"title":"","url":"http://b","content":"","engine":"e"},
            {"title":"T2","url":"http://c","content":"snip two","engine":"brave"}]}"#;
        let hits = parse(body).unwrap();
        assert_eq!(
            hits.len(),
            2,
            "rows with neither title nor snippet are noise"
        );
        assert_eq!(hits[0].title, "T1");
        assert_eq!(hits[0].published.as_deref(), Some("2026-12-04T10:00:00"));
        assert_eq!(hits[1].published, None);
    }

    #[test]
    fn rejects_html() {
        assert!(parse("<!doctype html><html>").is_err());
        assert!(parse(r#"{"query":"x"}"#).is_err());
    }
}
