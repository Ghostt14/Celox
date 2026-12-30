//! DuckDuckGo bang shortcuts (`!yt cats`) and the local cache of the full
//! bang list.
//!
//! DuckDuckGo publishes its bang list as JSON (`https://duckduckgo.com/bang.js`).
//! The full list is downloaded in the background, stored as a compact TSV in
//! `%LOCALAPPDATA%\Celox\bangs.tsv`, and searched locally, so typing
//! `!yt cats` opens YouTube for "cats" at once and works offline. A small
//! built-in list of common bangs is always available as a fallback.
//!
//! Pure logic (parsing, lookup, URL building, bang parsing), unit tested.

use crate::format;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bang {
    /// The trigger without `!` (for example `yt`), lower case.
    pub trigger: String,
    /// Site name shown in the result row (for example `YouTube`).
    pub name: String,
    /// Search URL template with `{{{s}}}` (may be empty: DuckDuckGo then
    /// resolves the bang itself).
    pub url: String,
}

/// What a query that starts with a trigger character (`!` for a DuckDuckGo
/// bang, `/` for an app command) means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slash<'a> {
    /// The query does not start with the trigger character.
    None,
    /// The query starts with the trigger character. `token` is the text after
    /// it up to the first space (may be empty). `args` is `Some(rest)` when a
    /// space follows the token, so `"!yt cats"` gives token `"yt"` and args
    /// `"cats"`.
    Command { token: &'a str, args: Option<&'a str> },
}

fn parse_trigger(query: &str, lead: char) -> Slash<'_> {
    let Some(rest) = query.trim_start().strip_prefix(lead) else {
        return Slash::None;
    };
    match rest.find(char::is_whitespace) {
        Some(i) => Slash::Command {
            token: &rest[..i],
            args: Some(rest[i..].trim_start()),
        },
        None => Slash::Command { token: rest, args: None },
    }
}

/// Parses a leading DuckDuckGo bang: `!yt cats` -> token `yt`, args `cats`.
pub fn parse_bang(query: &str) -> Slash<'_> {
    parse_trigger(query, '!')
}

/// Byte length of the leading `!trigger` command in `query`, including any
/// whitespace after the trigger (`"  !yt  cats"` -> 7). The search bar hides
/// this prefix behind the command box while the caret stays after it. `None`
/// when the query has no trigger (a lone `!` gives `None` too).
pub fn bang_prefix_len(query: &str) -> Option<usize> {
    let Slash::Command { token, args } = parse_bang(query) else {
        return None;
    };
    if token.is_empty() {
        return None;
    }
    let lead = query.len() - query.trim_start().len();
    let mut end = lead + 1 + token.len();
    if args.is_some() {
        let bytes = query.as_bytes();
        while end < bytes.len() && bytes[end].is_ascii_whitespace() {
            end += 1;
        }
    }
    Some(end)
}

/// The active quick-search command of `query`: the exact typed
/// `!trigger` text (for example `!yt`) and the byte length of the prefix it
/// hides (the command and the spaces after it). `None` when no known bang is
/// used or no space has been typed yet: `!yt cats` gives `("!yt", 4)` and
/// `!yt ` gives `("!yt", 4)`, while `!yt` gives `None`. The search bar shows
/// the command in a plain box only after the space activates it.
pub fn active_bang_command(query: &str) -> Option<(String, usize)> {
    let Slash::Command { token, args } = parse_bang(query) else {
        return None;
    };
    if token.is_empty() || args.is_none() {
        return None;
    }
    let prefix_len = bang_prefix_len(query)?;
    let lead = query.len() - query.trim_start().len();
    let end = lead + 1 + token.len();
    if !query.is_char_boundary(end) {
        return None;
    }
    Some((query[lead..end].to_string(), prefix_len))
}

/// Parses a leading `/` app command (`/settings`).
pub fn parse_slash(query: &str) -> Slash<'_> {
    parse_trigger(query, '/')
}

fn valid_trigger(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= 64
        && !t.chars().any(|c| c.is_whitespace() || c == '!' || c == '/' || c == '\t' || c == '\n' || c == '\r')
}

fn valid_url(u: &str) -> bool {
    let u = u.trim();
    (u.starts_with("https://") || u.starts_with("http://")) && (u.contains("{{{s}}}") || u.contains("{s}"))
}

/// Sorts by trigger and removes duplicates (first one wins), so lookups can
/// use binary search.
fn normalize(mut list: Vec<Bang>) -> Vec<Bang> {
    list.retain(|b| valid_trigger(&b.trigger) && !b.name.trim().is_empty());
    list.sort_by(|a, b| a.trigger.to_lowercase().cmp(&b.trigger.to_lowercase()));
    let mut out: Vec<Bang> = Vec::with_capacity(list.len());
    for mut b in list {
        b.trigger = b.trigger.to_lowercase();
        b.name = b.name.trim().to_string();
        b.url = b.url.trim().to_string();
        if out.last().map(|p| p.trigger == b.trigger).unwrap_or(false) {
            continue;
        }
        out.push(b);
    }
    out
}

/// Parses the JSON array from `https://duckduckgo.com/bang.js`
/// (`[{"t":"yt","s":"YouTube","u":"https://...{{{s}}}"}, ...]`).
pub fn parse_bang_json(json: &str) -> Vec<Bang> {
    let text = json.trim().trim_start_matches('\u{feff}');
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    let mut out: Vec<Bang> = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else { continue };
        let Some(t) = obj.get("t").and_then(|v| v.as_str()) else { continue };
        let Some(s) = obj.get("s").and_then(|v| v.as_str()) else { continue };
        let u = obj.get("u").and_then(|v| v.as_str()).unwrap_or("");
        let u = if valid_url(u) { u } else { "" };
        out.push(Bang {
            trigger: t.trim().to_string(),
            name: s.trim().to_string(),
            url: u.trim().to_string(),
        });
    }
    normalize(out)
}

/// Turns a bang list into compact text: one `trigger<TAB>name<TAB>url` per
/// line.
pub fn to_tsv(list: &[Bang]) -> String {
    let mut out = String::with_capacity(list.len() * 48);
    for b in list {
        let name: String = b.name.chars().filter(|c| *c != '\t' && *c != '\n' && *c != '\r').collect();
        let url: String = b.url.chars().filter(|c| *c != '\t' && *c != '\n' && *c != '\r').collect();
        out.push_str(&b.trigger);
        out.push('\t');
        out.push_str(&name);
        out.push('\t');
        out.push_str(&url);
        out.push('\n');
    }
    out
}

/// Parses the compact TSV written by `to_tsv`. The URL column is optional.
pub fn parse_tsv(text: &str) -> Vec<Bang> {
    let mut out: Vec<Bang> = Vec::new();
    for line in text.lines() {
        let mut parts = line.splitn(3, '\t');
        let Some(t) = parts.next() else { continue };
        let Some(s) = parts.next() else { continue };
        let u = parts.next().unwrap_or("");
        let t = t.trim();
        let s = s.trim();
        if !valid_trigger(t) || s.is_empty() {
            continue;
        }
        out.push(Bang {
            trigger: t.to_string(),
            name: s.to_string(),
            url: if valid_url(u) { u.trim().to_string() } else { String::new() },
        });
    }
    normalize(out)
}

const COMMON_BANGS: &[(&str, &str, &str)] = &[
    ("yt", "YouTube", "https://www.youtube.com/results?search_query={{{s}}}"),
    ("ytm", "YouTube Music", "https://music.youtube.com/search?q={{{s}}}"),
    ("w", "Wikipedia", "https://en.wikipedia.org/wiki/Special:Search?search={{{s}}}"),
    ("wikt", "Wiktionary", "https://en.wiktionary.org/wiki/Special:Search?search={{{s}}}&go=Define"),
    ("gh", "GitHub", "https://github.com/search?utf8=%E2%9C%93&q={{{s}}}"),
    ("g", "Google", "https://www.google.com/search?q={{{s}}}"),
    ("ddg", "DuckDuckGo", "https://duckduckgo.com/?q={{{s}}}"),
    ("so", "Stack Overflow", "http://stackoverflow.com/search?q={{{s}}}"),
    ("su", "SuperUser", "http://superuser.com/search?q={{{s}}}"),
    ("sf", "ServerFault", "http://serverfault.com/search?q={{{s}}}"),
    ("imdb", "IMDb", "http://www.imdb.com/find?s=all&q={{{s}}}"),
    ("a", "Amazon.com", "https://www.amazon.com/s?k={{{s}}}"),
    ("maps", "Google Maps", "https://www.google.com/maps?q={{{s}}}"),
    ("m", "Google Maps", "https://www.google.com/maps?q={{{s}}}"),
    ("npm", "npm", "https://www.npmjs.com/search?q={{{s}}}"),
    ("crates", "crates.io", "https://crates.io/search?q={{{s}}}"),
    ("mdn", "Mozilla Developer Network", "https://developer.mozilla.org/search?q={{{s}}}"),
    ("r", "Reddit", "https://www.reddit.com/search?q={{{s}}}"),
    ("wp", "WordPress.org", "http://wordpress.org/search/{{{s}}}"),
    ("x", "X", "https://x.com/search?q={{{s}}}"),
    ("ig", "Instagram", "https://www.instagram.com/explore/tags/{{{s}}}/"),
    ("n", "DuckDuckGo News", "https://duckduckgo.com/?q={{{s}}}&iar=news&ia=news"),
    ("e", "eBay", "https://www.ebay.com/sch/i.html?_nkw={{{s}}}"),
    ("eb", "eBay", "https://www.ebay.com/sch/i.html?_nkw={{{s}}}"),
    ("f", "Flickr", "https://www.flickr.com/search/?q={{{s}}}"),
    ("d", "The Free Dictionary", "https://www.thefreedictionary.com/{{{s}}}"),
    ("t", "Thesaurus.com", "https://www.thesaurus.com/browse/{{{s}}}"),
    ("u", "Urban Dictionary", "https://www.urbandictionary.com/define.php?term={{{s}}}"),
    ("i", "DuckDuckGo Images", "https://duckduckgo.com/?q={{{s}}}&ia=images&iax=images"),
    ("s", "Startpage", "http://startpage.com/do/metasearch.pl?query={{{s}}}"),
    ("p", "Pinterest", "https://www.pinterest.com/search/pins/?q={{{s}}}"),
    ("tr", "Google Translate", "http://translate.google.com/#auto/en/{{{s}}}"),
    ("translate", "Google Translate", "https://translate.google.com/#auto/en/{{{s}}}"),
    ("b", "Bing", "https://www.bing.com/search?q={{{s}}}"),
    ("gi", "Google Images", "https://www.google.com/search?q={{{s}}}&tbs=imgo:1&udm=2"),
    ("gif", "Giphy", "https://giphy.com/search/{{{s}}}"),
    ("deepl", "DeepL Translator", "https://www.deepl.com/translator#xx/en/{{{s}}}"),
    ("weather", "Weather.com", "http://www.weather.com/search/enhancedlocalsearch?where={{{s}}}&loctypes=1/5/9/11/13/19/&from=hdr"),
    ("wttr", "wttr.in", "http://wttr.in/{{{s}}}"),
    ("btc", "Blockchain.com", "https://www.blockchain.com/search?search={{{s}}}"),
    ("eth", "Etherscan", "http://etherscan.io/search?q={{{s}}}"),
    ("ud", "Urban Dictionary", "https://www.urbandictionary.com/define.php?term={{{s}}}"),
    ("spotify", "Spotify", "https://open.spotify.com/search/{{{s}}}"),
    ("sc", "SoundCloud", "https://soundcloud.com/search?q={{{s}}}"),
    ("vimeo", "Vimeo", "https://vimeo.com/search?q={{{s}}}"),
    ("dm", "Dailymotion", "https://www.dailymotion.com/search/{{{s}}}"),
    ("gl", "OpenGL", "https://www.opengl.org/search/?cx=017055583490642512057%3Ahwpumfa180i&cof=FORID%3A9&q={{{s}}}"),
    ("bb", "Bitbucket", "https://bitbucket.org/repo/all/?name={{{s}}}"),
    ("pypi", "PyPI", "https://pypi.org/search/?q={{{s}}}"),
    ("nuget", "nuget gallery", "http://nuget.org/packages?q={{{s}}}&sortOrder=package-download-count"),
    ("mvn", "The Maven Repository", "https://mvnrepository.com/search?q={{{s}}}"),
    ("go", "Gmail", "https://mail.google.com/mail/u/0/#search/{{{s}}}"),
    ("rubygems", "RubyGems", "http://rubygems.org/search?query={{{s}}}"),
    ("cpan", "MetaCPAN", "http://metacpan.org/search?q={{{s}}}"),
    ("php", "PHP.net", "https://secure.php.net/manual-lookup.php?pattern={{{s}}}"),
    ("java", "Oracle Java Docs", "https://docs.oracle.com/apps/search/search.jsp?q={{{s}}}&category=java"),
    ("rust", "Rust Standard Library", "https://doc.rust-lang.org/std/?search={{{s}}}"),
    ("py", "Python 3 Documentation", "https://docs.python.org/3/search.html?q={{{s}}}"),
    ("rb", "RubyDocs", "https://rubydocs.org/d/ruby-latest/?q={{{s}}}"),
    ("arch", "Arch Linux Wiki", "https://wiki.archlinux.org/index.php?title=Special%3ASearch&search={{{s}}}&go=Go"),
    ("aur", "Arch User Repository", "https://aur.archlinux.org/packages?K={{{s}}}"),
    ("deb", "Debian Packages", "https://packages.debian.org/search?keywords={{{s}}}"),
    ("rpm", "RPMfind.net", "http://rpmfind.net/linux/rpm2html/search.php?query={{{s}}}&submit=Search+..."),
    ("brew", "Homebrew", "https://duckduckgo.com/?q={{{s}}}+site%3Aformulae.brew.sh"),
    ("choco", "Chocolatey", "https://chocolatey.org/packages?q={{{s}}}"),
    ("docker", "Docker Hub", "https://hub.docker.com/search?q={{{s}}}"),
    ("k8s", "Kubernetes", "https://kubernetes.io/search/?q={{{s}}}"),
    ("aws", "Amazon Web Services", "https://docs.aws.amazon.com/search/doc-search.html?searchPath=documentation&searchQuery={{{s}}} "),
    ("azure", "Azure Documentation", "https://azure.microsoft.com/en-us/search/?q={{{s}}}"),
    ("gcp", "Google Cloud Platform", "https://cloud.google.com/s/results/?q={{{s}}}"),
    ("msdn", "MSDN", "http://social.msdn.microsoft.com/Search/en-US?query={{{s}}}&ac=8"),
    ("stack", "Stack Overflow", "http://stackoverflow.com/search?q={{{s}}}"),
    ("quora", "Quora", "http://www.quora.com/search?q={{{s}}}&context_type=&context_id="),
    ("hn", "Hacker News", "https://hn.algolia.com/?q={{{s}}}"),
    ("medium", "Medium", "https://medium.com/search?q={{{s}}}"),
    ("news", "DuckDuckGo News", "https://duckduckgo.com/?q={{{s}}}&iar=news&ia=news"),
    ("nyt", "New York Times", "http://query.nytimes.com/search/sitesearch?query={{{s}}}&srchst=cse"),
    ("bbc", "BBC.co.uk", "http://www.bbc.co.uk/search/?q={{{s}}}"),
    ("cnn", "CNN", "http://www.cnn.com/search/?q={{{s}}}"),
    ("reuters", "Reuters", "https://www.reuters.com/search/news?blob={{{s}}}"),
    ("steam", "Steam", "https://store.steampowered.com/search/?term={{{s}}}"),
    ("gog", "GOG.com", "https://www.gog.com/games?search={{{s}}}"),
    ("twitch", "Twitch Channel", "https://www.twitch.tv/{{{s}}}"),
    ("fb", "Facebook", "https://www.facebook.com/search.php/?q={{{s}}}"),
    ("li", "LinkedIn", "https://www.linkedin.com/search/results/all/?keywords={{{s}}}"),
    ("discord", "Discord Invite", "https://discord.com/invite/{{{s}}}"),
    ("zoom", "Zoom", "http://www.zoom.com.br/search?q={{{s}}}"),
    ("mal", "MyAnimeList", "https://myanimelist.net/anime.php?q={{{s}}}"),
    ("genius", "Genius", "https://genius.com/search?q={{{s}}}"),
    ("wolframalpha", "Wolfram|Alpha", "https://www.wolframalpha.com/input/?i={{{s}}}"),
    ("ya", "Yandex", "https://yandex.ru/search/?text={{{s}}}"),
    ("qwant", "Qwant", "https://www.qwant.com/?q={{{s}}}"),
    ("ecosia", "Ecosia", "https://www.ecosia.org/search?q={{{s}}}"),
    ("brave", "Brave Search", "https://search.brave.com/search?q={{{s}}}"),
    ("goodreads", "Goodreads", "https://www.goodreads.com/search?q={{{s}}}"),
    ("metacritic", "Metacritic", "https://www.metacritic.com/search/all/{{{s}}}/results"),
    ("soundcloud", "SoundCloud", "http://soundcloud.com/search?q={{{s}}}"),
    ("bandcamp", "Bandcamp", "https://bandcamp.com/search?q={{{s}}}"),
    ("apple", "Apple", "http://www.apple.com/search/?q={{{s}}}"),
    ("etsy", "Etsy", "https://www.etsy.com/search?q={{{s}}}"),
    ("newegg", "Newegg", "http://www.newegg.com/Product/ProductList.aspx?Submit=ENE&DEPA=0&Description={{{s}}}"),
    ("walmart", "Walmart", "https://www.walmart.com/search/?query={{{s}}}"),
    ("yandex", "Yandex.Ru", "https://yandex.ru/yandsearch?text={{{s}}}"),
    ("caniuse", "Can I use...", "http://caniuse.com/#search={{{s}}}"),
    ("godoc", "GoDoc", "https://godoc.org/?q={{{s}}}"),
    ("arxiv", "arXiv", "http://arxiv.org/search?query={{{s}}}&searchtype=all"),
    ("scholar", "Google Scholar", "http://scholar.google.com/scholar?q={{{s}}}&btnG=Search&as_sdt=800000000001&as_sdtp=on"),
    ("pubmed", "PubMed", "https://www.ncbi.nlm.nih.gov/pubmed/?term={{{s}}}"),
    ("wayback", "Wayback Machine", "https://web.archive.org/web/*/{{{s}}}"),
    ("whois", "Domaintools Whois", "https://whois.domaintools.com/{{{s}}}"),
    ("ip", "WhatIsMyIPAddress.com", "http://whatismyipaddress.com/ip/{{{s}}}"),
    ("pocket", "Pocket", "https://app.getpocket.com/search/{{{s}}}"),
    ("trakt", "Trakt", "http://trakt.tv/search?utf8=%E2%9C%93&query={{{s}}}"),
    ("tmdb", "TheMovieDB.org", "https://www.themoviedb.org/search?query={{{s}}}"),
    ("letterboxd", "Letterboxd", "http://letterboxd.com/search/films/{{{s}}}/"),
    ("lastfm", "Last.fm", "http://www.last.fm/search?q={{{s}}}"),
    ("discogs", "Discogs", "http://www.discogs.com/search?q={{{s}}}&btn=&type=all"),
    ("unsplash", "Unsplash", "https://unsplash.com/search?utf8=&keyword={{{s}}}"),
    ("pexels", "Pexels", "http://www.pexels.com/search/{{{s}}}/"),
    ("pixabay", "Pixabay", "http://pixabay.com/en/photos/?q={{{s}}}"),
    ("codepen", "Codepen", "https://codepen.io/search/pens?q={{{s}}}&limit=all&type=type-pens"),
    ("huggingface", "Hugging Face", "https://huggingface.co/search/full-text?q={{{s}}}"),
    ("doi", "Digital Object Identifier", "https://doi.org/{{{s}}}"),
    ("gutenberg", "Project Gutenberg", "http://www.gutenberg.org/ebooks/search/?query={{{s}}}"),
];

/// Built-in bangs that work before the full list is downloaded.
pub fn common_bangs() -> Vec<Bang> {
    let mut list: Vec<Bang> = COMMON_BANGS
        .iter()
        .map(|(t, s, u)| Bang { trigger: (*t).to_string(), name: (*s).to_string(), url: (*u).to_string() })
        .collect();
    list.sort_by(|a, b| a.trigger.cmp(&b.trigger));
    list
}

/// Loads the cached full bang list from `path` and adds the built-in bangs
/// that are missing. Falls back to the built-in list when the cache is
/// empty or unreadable.
pub fn load(path: &std::path::Path) -> Vec<Bang> {
    let cached = std::fs::read_to_string(path)
        .map(|text| parse_tsv(&text))
        .unwrap_or_default();
    let mut list = cached;
    for c in common_bangs() {
        if list.binary_search_by(|b| b.trigger.as_str().cmp(c.trigger.as_str())).is_err() {
            list.push(c);
        }
    }
    list.sort_by(|a, b| a.trigger.cmp(&b.trigger));
    list
}

/// Finds a bang by its trigger (case-insensitive, exact).
pub fn lookup<'a>(list: &'a [Bang], token: &str) -> Option<&'a Bang> {
    let key = token.trim().to_lowercase();
    if key.is_empty() {
        return None;
    }
    list.binary_search_by(|b| b.trigger.as_str().cmp(key.as_str()))
        .ok()
        .map(|i| &list[i])
}

/// The search URL for a bang and a query. Uses the bang's own URL template
/// when there is one; otherwise DuckDuckGo resolves the `!bang` itself.
pub fn search_url(b: &Bang, query: &str) -> String {
    let q = query.trim();
    let enc = format::url_encode(q);
    let tpl = b.url.trim();
    if valid_url(tpl) {
        return tpl.replace("{{{s}}}", &enc).replace("{s}", &enc);
    }
    let ddg_q = if q.is_empty() {
        format!("!{}", b.trigger)
    } else {
        format!("!{} {}", b.trigger, q)
    };
    format!("https://duckduckgo.com/?q={}", format::url_encode(&ddg_q))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_len_covers_trigger_and_space() {
        assert_eq!(bang_prefix_len("!yt cats"), Some(4));
        assert_eq!(bang_prefix_len("!yt"), Some(3));
        assert_eq!(bang_prefix_len("  !yt   cats"), Some(8));
        assert_eq!(bang_prefix_len("!YT cats"), Some(4));
        assert_eq!(bang_prefix_len("!"), None);
        assert_eq!(bang_prefix_len("cats"), None);
        assert_eq!(bang_prefix_len(""), None);
    }

    #[test]
    fn active_command_needs_the_space() {
        assert_eq!(active_bang_command("!yt cats"), Some(("!yt".to_string(), 4)));
        assert_eq!(active_bang_command("!yt "), Some(("!yt".to_string(), 4)));
        assert_eq!(active_bang_command("  !YT   cats"), Some(("!YT".to_string(), 8)));
        assert_eq!(active_bang_command("!yt"), None);
        assert_eq!(active_bang_command("!"), None);
        assert_eq!(active_bang_command("cats"), None);
        assert_eq!(active_bang_command("!ytcats"), None);
    }

    #[test]
    fn slash_parsing() {
        assert_eq!(parse_slash("cats"), Slash::None);
        assert_eq!(parse_slash("history"), Slash::None);
        assert_eq!(parse_slash("/"), Slash::Command { token: "", args: None });
        assert_eq!(parse_slash("/history"), Slash::Command { token: "history", args: None });
        assert_eq!(
            parse_slash("/history  cats "),
            Slash::Command { token: "history", args: Some("cats ") }
        );
        assert_eq!(parse_slash("/yt cats"), Slash::Command { token: "yt", args: Some("cats") });
        assert_eq!(parse_slash("/yt "), Slash::Command { token: "yt", args: Some("") });
        assert_eq!(parse_slash("/settings"), Slash::Command { token: "settings", args: None });
        assert_eq!(parse_slash(" /yt x"), Slash::Command { token: "yt", args: Some("x") });
        // DuckDuckGo bangs use the normal `!` trigger.
        assert_eq!(parse_bang("cats"), Slash::None);
        assert_eq!(parse_bang("!"), Slash::Command { token: "", args: None });
        assert_eq!(parse_bang("!yt cats"), Slash::Command { token: "yt", args: Some("cats") });
        assert_eq!(parse_bang("!yt "), Slash::Command { token: "yt", args: Some("") });
        assert_eq!(parse_bang("  !g rust lang"), Slash::Command { token: "g", args: Some("rust lang") });
    }

    #[test]
    fn bang_json_and_tsv_round_trip() {
        let json = r#"[
            {"c":"Tech","d":"youtube.com","r":1,"s":"YouTube","sc":"Multimedia","t":"yt","u":"https://www.youtube.com/results?search_query={{{s}}}"},
            {"t":"YT","s":"Duplicate ignored","u":"https://dup.example/?q={{{s}}}"},
            {"t":"broken","s":"Bad URL","u":"javascript:alert(1)"},
            {"t":"wiki","s":"Wikipedia","u":"https://en.wikipedia.org/w/index.php?search={{{s}}}"},
            {"t":"bad trigger","s":"Nope","u":"https://x.example/?q={{{s}}}"}
        ]"#;
        let list = parse_bang_json(json);
        // "YT" is a duplicate of "yt" and "bad trigger" has a space.
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].trigger, "broken");
        assert_eq!(list[0].url, "");
        assert_eq!(list[1].trigger, "wiki");
        assert_eq!(list[2].trigger, "yt");
        assert_eq!(list[2].name, "YouTube");
        assert!(list[2].url.contains("{{{s}}}"));
        // The bad URL is dropped, the bang itself stays usable through DDG.
        let b = Bang { trigger: "x".into(), name: "X".into(), url: String::new() };
        assert_eq!(search_url(&b, "rust lang"), "https://duckduckgo.com/?q=%21x+rust+lang");

        let tsv = to_tsv(&list);
        let back = parse_tsv(&tsv);
        assert_eq!(back, list);
        assert!(parse_bang_json("not json").is_empty());
        assert!(parse_bang_json("{}").is_empty());
        assert!(parse_tsv("").is_empty());
    }

    #[test]
    fn lookup_and_urls() {
        let list = parse_tsv("yt\tYouTube\thttps://www.youtube.com/results?search_query={{{s}}}\nw\tWikipedia\t\n");
        let yt = lookup(&list, "YT").expect("yt");
        assert_eq!(yt.name, "YouTube");
        assert_eq!(
            search_url(yt, "rust lang"),
            "https://www.youtube.com/results?search_query=rust+lang"
        );
        let w = lookup(&list, "w").expect("w");
        // No template: DuckDuckGo resolves the bang.
        assert_eq!(search_url(w, "cats"), "https://duckduckgo.com/?q=%21w+cats");
        assert_eq!(search_url(w, ""), "https://duckduckgo.com/?q=%21w");
        assert!(lookup(&list, "nope").is_none());
        assert!(lookup(&list, "").is_none());
    }

    #[test]
    fn common_bangs_are_valid_and_complete() {
        let common = common_bangs();
        assert!(common.len() >= 80);
        for b in &common {
            assert!(valid_trigger(&b.trigger), "bad trigger {}", b.trigger);
            assert!(!b.name.is_empty());
            assert!(valid_url(&b.url), "bad url for {}", b.trigger);
        }
        let yt = lookup(&common, "yt").expect("yt in common bangs");
        assert_eq!(yt.name, "YouTube");
        // The cache adds built-in bangs that are missing.
        let dir = std::env::temp_dir().join(format!("omni_bangs_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bangs.tsv");
        std::fs::write(&path, "custom\tCustom Site\thttps://custom.example/?q={{{s}}}\n").unwrap();
        let loaded = load(&path);
        assert!(lookup(&loaded, "custom").is_some());
        assert!(lookup(&loaded, "yt").is_some());
        // No cache file: the built-in list is used.
        let loaded = load(&dir.join("missing.tsv"));
        assert!(lookup(&loaded, "gh").is_some());
        // Sorted, so lookups work.
        assert!(loaded.windows(2).all(|w| w[0].trigger < w[1].trigger));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
