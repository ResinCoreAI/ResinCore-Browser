//! The search engine that address-bar text which is not a web address goes to (design §15,
//! ADR 0037).
//!
//! The user picks one on `resincore://settings`: a built-in engine ([`BUILT_IN_ENGINES`]), their
//! own (a name and an `https` URL template with a `%s` placeholder), or none. With none (the
//! default, design §23 item 9) such text asks whether to open `https://<text>`, as in phase 3.
//! The choice is kept in the profile's settings ([`SearchChoice::load`],
//! [`SearchChoice::save`]).

use resincore_url::Url;

use crate::profile::Profile;

/// Profile setting: id of the chosen engine (`none`, a built-in id, or `custom`).
pub const SEARCH_ENGINE_SETTING: &str = "search.engine";
/// Profile setting: name of the custom engine.
pub const SEARCH_CUSTOM_NAME_SETTING: &str = "search.custom.name";
/// Profile setting: URL template of the custom engine.
pub const SEARCH_CUSTOM_TEMPLATE_SETTING: &str = "search.custom.template";
/// Most characters of a custom engine's name.
pub const MAX_ENGINE_NAME_CHARS: usize = 64;
/// Most bytes of a custom engine's URL template.
pub const MAX_TEMPLATE_BYTES: usize = 2048;
/// The query placeholder of a URL template.
pub const PLACEHOLDER: &str = "%s";

/// A search engine the browser knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuiltInEngine {
    /// Id kept in the profile.
    pub id: &'static str,
    /// Name shown to the user.
    pub name: &'static str,
    /// URL template; `%s` is the query.
    pub template: &'static str,
}

/// The built-in engines, in the order the settings page lists them.
pub const BUILT_IN_ENGINES: [BuiltInEngine; 6] = [
    BuiltInEngine {
        id: "duckduckgo",
        name: "DuckDuckGo",
        template: "https://duckduckgo.com/?q=%s",
    },
    BuiltInEngine {
        id: "google",
        name: "Google",
        template: "https://www.google.com/search?q=%s",
    },
    BuiltInEngine {
        id: "bing",
        name: "Bing",
        template: "https://www.bing.com/search?q=%s",
    },
    BuiltInEngine {
        id: "brave",
        name: "Brave Search",
        template: "https://search.brave.com/search?q=%s",
    },
    BuiltInEngine {
        id: "startpage",
        name: "Startpage",
        template: "https://www.startpage.com/sp/search?query=%s",
    },
    BuiltInEngine {
        id: "ecosia",
        name: "Ecosia",
        template: "https://www.ecosia.org/search?q=%s",
    },
];

/// Id of "no search engine".
pub const NONE_ID: &str = "none";
/// Id of the user's own engine.
pub const CUSTOM_ID: &str = "custom";

/// A search engine: a name and a URL template with a `%s` query placeholder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchEngine {
    /// Name shown to the user.
    pub name: String,
    /// URL template.
    pub template: String,
}

impl SearchEngine {
    /// The search URL for `query`.
    pub fn url(&self, query: &str) -> String {
        expand(&self.template, query)
    }
}

/// Which engine the user chose.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SearchChoice {
    /// No engine: text that is not a web address asks whether to open `https://<text>`.
    #[default]
    None,
    /// A built-in engine.
    BuiltIn(BuiltInEngine),
    /// The user's own engine (already checked by [`custom_engine`]).
    Custom(SearchEngine),
}

impl SearchChoice {
    /// The built-in engine with this id, `none`, or `None` for an unknown id.
    pub fn by_id(id: &str) -> Option<SearchChoice> {
        if id == NONE_ID {
            return Some(SearchChoice::None);
        }
        BUILT_IN_ENGINES
            .iter()
            .find(|e| e.id == id)
            .map(|e| SearchChoice::BuiltIn(*e))
    }

    /// Id kept in the profile.
    pub fn id(&self) -> &'static str {
        match self {
            SearchChoice::None => NONE_ID,
            SearchChoice::BuiltIn(e) => e.id,
            SearchChoice::Custom(_) => CUSTOM_ID,
        }
    }

    /// The engine, if there is one.
    pub fn engine(&self) -> Option<SearchEngine> {
        match self {
            SearchChoice::None => None,
            SearchChoice::BuiltIn(e) => Some(SearchEngine {
                name: e.name.to_owned(),
                template: e.template.to_owned(),
            }),
            SearchChoice::Custom(e) => Some(e.clone()),
        }
    }

    /// The choice kept in `profile`. A missing, unknown or broken setting is
    /// [`SearchChoice::None`].
    pub fn load(profile: &Profile) -> SearchChoice {
        match profile.setting_str(SEARCH_ENGINE_SETTING) {
            Some(CUSTOM_ID) => {
                let name = profile
                    .setting_str(SEARCH_CUSTOM_NAME_SETTING)
                    .unwrap_or("");
                let template = profile
                    .setting_str(SEARCH_CUSTOM_TEMPLATE_SETTING)
                    .unwrap_or("");
                custom_engine(name, template).map_or(SearchChoice::None, SearchChoice::Custom)
            }
            Some(id) => SearchChoice::by_id(id).unwrap_or_default(),
            None => SearchChoice::None,
        }
    }

    /// Keep the choice in `profile`. A custom engine also keeps its name and template; the
    /// last custom engine stays stored when another choice is made.
    pub fn save(&self, profile: &mut Profile) {
        if let SearchChoice::Custom(e) = self {
            profile.set_setting_str(SEARCH_CUSTOM_NAME_SETTING, &e.name);
            profile.set_setting_str(SEARCH_CUSTOM_TEMPLATE_SETTING, &e.template);
        }
        profile.set_setting_str(SEARCH_ENGINE_SETTING, self.id());
    }
}

/// The custom engine kept in `profile`, even when another choice is in use.
pub fn stored_custom(profile: &Profile) -> Option<SearchEngine> {
    custom_engine(
        profile.setting_str(SEARCH_CUSTOM_NAME_SETTING)?,
        profile.setting_str(SEARCH_CUSTOM_TEMPLATE_SETTING)?,
    )
    .ok()
}

/// Percent-encode `query` for a URL: every byte of its UTF-8 except `A-Z a-z 0-9 - . _ ~` is
/// `%XX` (a space is `%20`), so it is safe in a path, a query or a fragment.
pub fn encode_query(query: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(query.len());
    for b in query.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(b >> 4)]));
            out.push(char::from(HEX[usize::from(b & 15)]));
        }
    }
    out
}

/// `template` with every `%s` replaced by the encoded `query` (trimmed).
pub fn expand(template: &str, query: &str) -> String {
    template.replace(PLACEHOLDER, &encode_query(query.trim()))
}

/// Why a custom engine was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CustomError {
    /// The name is empty.
    NoName,
    /// The name is longer than [`MAX_ENGINE_NAME_CHARS`].
    NameTooLong,
    /// The template is longer than [`MAX_TEMPLATE_BYTES`].
    TooLong,
    /// The template has no `%s`.
    NoPlaceholder,
    /// The template is not an `https` address with a host (or `http` on this machine).
    NotHttps,
}

impl CustomError {
    /// What to tell the user.
    pub fn message(self) -> &'static str {
        match self {
            CustomError::NoName => "Give the search engine a name.",
            CustomError::NameTooLong => "The name is too long (at most 64 characters).",
            CustomError::TooLong => "The address is too long (at most 2048 bytes).",
            CustomError::NoPlaceholder => "The address needs %s where the search words go.",
            CustomError::NotHttps => {
                "The address must start with https:// and name a site (http:// only for                  localhost)."
            }
        }
    }
}

/// `template` (with a query in place of `%s`) is an `https` URL with a host, or an `http`
/// URL of this machine (`localhost`, `127.0.0.1`, `[::1]`: an engine run locally, such as a
/// test instance).
fn secure_or_loopback(template: &str) -> bool {
    let starts = |p: &str| {
        template
            .get(..p.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(p))
    };
    let Ok(u) = Url::parse(&expand(template, "test")) else {
        return false;
    };
    match (u.scheme(), u.host_str()) {
        ("https", Some(_)) => starts("https://"),
        ("http", Some(h)) => {
            starts("http://")
                && (h == "localhost" || h == "127.0.0.1" || h == "[::1]" || h == "::1")
        }
        _ => false,
    }
}

/// Check a custom engine: a name (no control characters, at most
/// [`MAX_ENGINE_NAME_CHARS`]) and an `https` URL template with `%s` (`http` only on this
/// machine: `localhost`, `127.0.0.1`, `[::1]`).
pub fn custom_engine(name: &str, template: &str) -> Result<SearchEngine, CustomError> {
    let name: String = name.trim().chars().filter(|c| !c.is_control()).collect();
    let template = template.trim();
    if name.is_empty() {
        return Err(CustomError::NoName);
    }
    if name.chars().count() > MAX_ENGINE_NAME_CHARS {
        return Err(CustomError::NameTooLong);
    }
    if template.len() > MAX_TEMPLATE_BYTES {
        return Err(CustomError::TooLong);
    }
    if !template.contains(PLACEHOLDER) {
        return Err(CustomError::NoPlaceholder);
    }
    if !secure_or_loopback(template) {
        return Err(CustomError::NotHttps);
    }
    Ok(SearchEngine {
        name,
        template: template.to_owned(),
    })
}

/// A custom engine as typed in the address bar: the name, a space, then the URL template
/// (`My engine https://example.com/?q=%s`). Without a name the template's host is the name.
pub fn parse_custom_entry(text: &str) -> Result<SearchEngine, CustomError> {
    let text = text.trim();
    let (name, template) = match text.rsplit_once(char::is_whitespace) {
        Some((n, t)) => (n.trim().to_owned(), t),
        None => {
            let host = Url::parse(&expand(text, "test"))
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or_default();
            (host, text)
        }
    };
    custom_engine(&name, template)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoding_and_expansion() {
        assert_eq!(encode_query("rust lang"), "rust%20lang");
        assert_eq!(
            encode_query("a+b&c=d#e?f/g%h"),
            "a%2Bb%26c%3Dd%23e%3Ff%2Fg%25h"
        );
        assert_eq!(encode_query("-._~AZaz09"), "-._~AZaz09");
        assert_eq!(encode_query("ไทย"), "%E0%B9%84%E0%B8%97%E0%B8%A2");
        assert_eq!(encode_query("\"<>'"), "%22%3C%3E%27");
        assert_eq!(
            expand("https://x.test/?q=%s&again=%s", " a b "),
            "https://x.test/?q=a%20b&again=a%20b"
        );
        let ddg = SearchChoice::by_id("duckduckgo")
            .and_then(|c| c.engine())
            .expect("ddg");
        assert_eq!(
            ddg.url("100% rust"),
            "https://duckduckgo.com/?q=100%25%20rust"
        );
        for e in BUILT_IN_ENGINES {
            assert!(custom_engine(e.name, e.template).is_ok(), "{}", e.id);
            assert_eq!(SearchChoice::by_id(e.id).map(|c| c.id()), Some(e.id));
        }
    }

    #[test]
    fn custom_engines_are_checked() {
        let ok = custom_engine(" Mine ", " https://s.test/find?q=%s ").expect("ok");
        assert_eq!(
            (ok.name.as_str(), ok.template.as_str()),
            ("Mine", "https://s.test/find?q=%s")
        );
        assert_eq!(
            custom_engine("", "https://s.test/?q=%s"),
            Err(CustomError::NoName)
        );
        assert_eq!(
            custom_engine(&"n".repeat(65), "https://s.test/?q=%s"),
            Err(CustomError::NameTooLong)
        );
        assert_eq!(
            custom_engine("x", "https://s.test/"),
            Err(CustomError::NoPlaceholder)
        );
        assert_eq!(
            custom_engine("x", "http://s.test/?q=%s"),
            Err(CustomError::NotHttps)
        );
        // A local engine may use http (ResinSearch's test instance).
        assert!(custom_engine("Local", "http://127.0.0.1:8080/search?q=%s").is_ok());
        assert!(custom_engine("Local", "http://localhost:8080/search?q=%s").is_ok());
        assert!(custom_engine("Local", "http://[::1]:8080/search?q=%s").is_ok());
        assert_eq!(
            custom_engine("x", "http://127.0.0.2/?q=%s"),
            Err(CustomError::NotHttps)
        );
        assert_eq!(
            custom_engine("x", "http://localhost.evil.test/?q=%s"),
            Err(CustomError::NotHttps)
        );
        assert_eq!(
            custom_engine("x", "javascript:%s"),
            Err(CustomError::NotHttps)
        );
        assert_eq!(
            custom_engine("x", "https://%s"),
            Ok(SearchEngine {
                name: "x".into(),
                template: "https://%s".into()
            })
        );
        assert_eq!(
            custom_engine("x", "https:///?q=%s"),
            Err(CustomError::NotHttps)
        );
        let long = format!("https://s.test/?q=%s&p={}", "a".repeat(MAX_TEMPLATE_BYTES));
        assert_eq!(custom_engine("x", &long), Err(CustomError::TooLong));
        // Typed in the address bar: the name, then the template.
        let e = parse_custom_entry("My search https://s.test/?q=%s").expect("entry");
        assert_eq!(e.name, "My search");
        let e = parse_custom_entry("https://s.test/?q=%s").expect("entry");
        assert_eq!(e.name, "s.test");
        assert_eq!(
            parse_custom_entry("name only"),
            Err(CustomError::NoPlaceholder)
        );
    }

    #[test]
    fn choice_round_trips_through_the_profile() {
        let mut p = Profile::ephemeral();
        assert_eq!(SearchChoice::load(&p), SearchChoice::None);
        let brave = SearchChoice::by_id("brave").expect("brave");
        brave.save(&mut p);
        assert_eq!(SearchChoice::load(&p), brave);
        let mine = SearchChoice::Custom(custom_engine("Mine", "https://s.test/?q=%s").expect("ok"));
        mine.save(&mut p);
        assert_eq!(SearchChoice::load(&p), mine);
        SearchChoice::None.save(&mut p);
        assert_eq!(SearchChoice::load(&p), SearchChoice::None);
        // The custom engine stays stored for the settings page.
        assert_eq!(stored_custom(&p).map(|e| e.name), Some("Mine".into()));
        // Unknown or broken settings fall back to none.
        p.set_setting_str(SEARCH_ENGINE_SETTING, "altavista");
        assert_eq!(SearchChoice::load(&p), SearchChoice::None);
        p.set_setting_str(SEARCH_ENGINE_SETTING, CUSTOM_ID);
        p.set_setting_str(SEARCH_CUSTOM_TEMPLATE_SETTING, "http://s.test/?q=%s");
        assert_eq!(SearchChoice::load(&p), SearchChoice::None);
    }
}
