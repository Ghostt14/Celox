//! Wikipedia summary lookup: builds the API request and reads the answer.
//!
//! The lookup uses the public MediaWiki action API with `generator=search`:
//! the typed word or phrase is searched on English Wikipedia and the first
//! page comes back with its short description, the start of its article and
//! its URL. The network request itself runs in `net.rs` (WinHTTP, background
//! thread); this module is pure logic and unit tested.

use serde_json::Value;

/// The facts fetched for a typed word or phrase.
#[derive(Clone, Debug, PartialEq)]
pub struct WikiSummary {
    pub title: String,
    /// Short description, e.g. "largest living cat species" (may be empty).
    pub description: String,
    /// The first sentences of the article, as plain text.
    pub extract: String,
    pub url: String,
}

/// API path (on `en.wikipedia.org`) for a query.
pub fn api_path(query: &str) -> String {
    format!(
        "/w/api.php?action=query&format=json&formatversion=2&generator=search&gsrsearch={}&gsrlimit=1&prop=extracts%7Cdescription%7Cinfo&exintro=1&explaintext=1&exsentences=3&inprop=url&redirects=1",
        crate::format::url_encode(query.trim())
    )
}

/// Reads the API answer. Returns `None` for no match, an error answer or a
/// page without text.
pub fn parse_summary(json: &str) -> Option<WikiSummary> {
    let v: Value = serde_json::from_str(json).ok()?;
    let page = v.get("query")?.get("pages")?.as_array()?.first()?;
    let title = page.get("title")?.as_str()?.trim().to_string();
    let extract = page
        .get("extract")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if title.is_empty() || extract.is_empty() {
        return None;
    }
    let description = page
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let url = page
        .get("fullurl")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| {
            format!(
                "https://en.wikipedia.org/wiki/{}",
                crate::format::url_encode(&title.replace(' ', "_"))
            )
        });
    Some(WikiSummary { title, description, extract, url })
}

/// True when the text is a plain word or phrase worth asking Wikipedia for:
/// 3 to 80 characters, at most 8 words, mostly letters (also digits, spaces,
/// hyphens, apostrophes and dots). Commands (`!yt`, `/settings`), maths,
/// colours (`#ff0000`, `rgb(...)`) and paths never match.
pub fn is_wiki_query(q: &str) -> bool {
    let t = q.trim();
    let n = t.chars().count();
    if !(3..=80).contains(&n) {
        return false;
    }
    if t.split_whitespace().count() > 8 {
        return false;
    }
    let mut letters = 0usize;
    for ch in t.chars() {
        if ch.is_alphabetic() {
            letters += 1;
        } else if ch.is_numeric() || ch.is_whitespace() || matches!(ch, '-' | '\'' | '’' | '.') {
            // allowed inside a phrase
        } else {
            return false;
        }
    }
    letters >= 3
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_path_encodes_the_query() {
        let p = api_path("new york");
        assert!(p.starts_with("/w/api.php?"));
        assert!(p.contains("gsrsearch=new+york"));
        assert!(p.contains("generator=search"));
        assert!(p.contains("exintro=1"));
        let p = api_path("C++ & more");
        assert!(p.contains("C%2B%2B+%26+more"));
    }

    #[test]
    fn parses_a_summary_answer() {
        let json = r#"{
            "query": {
                "pages": [{
                    "pageid": 23944,
                    "title": "Tiger",
                    "description": "largest living cat species",
                    "extract": "The tiger (Panthera tigris) is the largest living cat species and a member of the genus Panthera.",
                    "fullurl": "https://en.wikipedia.org/wiki/Tiger"
                }]
            }
        }"#;
        let s = parse_summary(json).unwrap();
        assert_eq!(s.title, "Tiger");
        assert_eq!(s.description, "largest living cat species");
        assert!(s.extract.starts_with("The tiger"));
        assert_eq!(s.url, "https://en.wikipedia.org/wiki/Tiger");
    }

    #[test]
    fn missing_or_empty_answers_give_none() {
        assert_eq!(parse_summary("not json"), None);
        assert_eq!(parse_summary("{}"), None);
        assert_eq!(parse_summary(r#"{"query":{"pages":[]}}"#), None);
        let no_text = r#"{"query":{"pages":[{"title":"Nothing","extract":""}]}}"#;
        assert_eq!(parse_summary(no_text), None);
        // A page without a full URL gets one built from its title.
        let built = r#"{"query":{"pages":[{"title":"New York City","extract":"New York, often called New York City, is the most populous city in the United States."}]}}"#;
        let s = parse_summary(built).unwrap();
        assert_eq!(s.description, "");
        assert_eq!(s.url, "https://en.wikipedia.org/wiki/New_York_City");
    }

    #[test]
    fn wiki_queries_are_plain_words() {
        assert!(is_wiki_query("tiger"));
        assert!(is_wiki_query("new york"));
        assert!(is_wiki_query("World War 2"));
        assert!(is_wiki_query("O'Brien"));
        assert!(!is_wiki_query("hi"));
        assert!(!is_wiki_query(""));
        assert!(!is_wiki_query("#ff0000"));
        assert!(!is_wiki_query("rgb(1, 2, 3)"));
        assert!(!is_wiki_query("2+2"));
        assert!(!is_wiki_query("!yt cats"));
        assert!(!is_wiki_query("/settings"));
        assert!(!is_wiki_query("12345"));
        assert!(!is_wiki_query("this is a much longer phrase than eight words would ever need to be for a lookup"));
    }
}
