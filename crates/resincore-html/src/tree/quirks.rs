//! Quirks mode from a DOCTYPE token (HTML Standard §13.2.6.4.1 "The initial insertion mode").

use resincore_dom::QuirksMode;

use crate::tokenizer::Doctype;

/// Public identifiers that select quirks mode when they are a prefix (ASCII case-insensitive).
const QUIRKS_PUBLIC_PREFIXES: &[&str] = &[
    "+//silmaril//dtd html pro v0r11 19970101//",
    "-//as//dtd html 3.0 aswedit + extensions//",
    "-//advasoft ltd//dtd html 3.0 aswedit + extensions//",
    "-//ietf//dtd html 2.0 level 1//",
    "-//ietf//dtd html 2.0 level 2//",
    "-//ietf//dtd html 2.0 strict level 1//",
    "-//ietf//dtd html 2.0 strict level 2//",
    "-//ietf//dtd html 2.0 strict//",
    "-//ietf//dtd html 2.0//",
    "-//ietf//dtd html 2.1e//",
    "-//ietf//dtd html 3.0//",
    "-//ietf//dtd html 3.2 final//",
    "-//ietf//dtd html 3.2//",
    "-//ietf//dtd html 3//",
    "-//ietf//dtd html level 0//",
    "-//ietf//dtd html level 1//",
    "-//ietf//dtd html level 2//",
    "-//ietf//dtd html level 3//",
    "-//ietf//dtd html strict level 0//",
    "-//ietf//dtd html strict level 1//",
    "-//ietf//dtd html strict level 2//",
    "-//ietf//dtd html strict level 3//",
    "-//ietf//dtd html strict//",
    "-//ietf//dtd html//",
    "-//metrius//dtd metrius presentational//",
    "-//microsoft//dtd internet explorer 2.0 html strict//",
    "-//microsoft//dtd internet explorer 2.0 html//",
    "-//microsoft//dtd internet explorer 2.0 tables//",
    "-//microsoft//dtd internet explorer 3.0 html strict//",
    "-//microsoft//dtd internet explorer 3.0 html//",
    "-//microsoft//dtd internet explorer 3.0 tables//",
    "-//netscape comm. corp.//dtd html//",
    "-//netscape comm. corp.//dtd strict html//",
    "-//o'reilly and associates//dtd html 2.0//",
    "-//o'reilly and associates//dtd html extended 1.0//",
    "-//o'reilly and associates//dtd html extended relaxed 1.0//",
    "-//sq//dtd html 2.0 hotmetal + extensions//",
    "-//softquad software//dtd hotmetal pro 6.0::19990601::extensions to html 4.0//",
    "-//softquad//dtd hotmetal pro 4.0::19971010::extensions to html 4.0//",
    "-//spyglass//dtd html 2.0 extended//",
    "-//sun microsystems corp.//dtd hotjava html//",
    "-//sun microsystems corp.//dtd hotjava strict html//",
    "-//w3c//dtd html 3 1995-03-24//",
    "-//w3c//dtd html 3.2 draft//",
    "-//w3c//dtd html 3.2 final//",
    "-//w3c//dtd html 3.2//",
    "-//w3c//dtd html 3.2s draft//",
    "-//w3c//dtd html 4.0 frameset//",
    "-//w3c//dtd html 4.0 transitional//",
    "-//w3c//dtd html experimental 19960712//",
    "-//w3c//dtd html experimental 970421//",
    "-//w3c//dtd w3 html//",
    "-//w3o//dtd w3 html 3.0//",
    "-//webtechs//dtd mozilla html 2.0//",
    "-//webtechs//dtd mozilla html//",
];

/// Public identifiers that select quirks mode when they match exactly (case-insensitive).
const QUIRKS_PUBLIC_EXACT: &[&str] = &[
    "-//w3o//dtd w3 html strict 3.0//en//",
    "-/w3c/dtd html 4.0 transitional/en",
    "html",
];

const QUIRKS_SYSTEM_EXACT: &str = "http://www.ibm.com/data/dtd/v11/ibmxhtml1-transitional.dtd";

const HTML401_PREFIXES: &[&str] = &[
    "-//w3c//dtd html 4.01 frameset//",
    "-//w3c//dtd html 4.01 transitional//",
];

const XHTML10_PREFIXES: &[&str] = &[
    "-//w3c//dtd xhtml 1.0 frameset//",
    "-//w3c//dtd xhtml 1.0 transitional//",
];

fn starts_with_ci(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len()
        && s.as_bytes()
            .get(..prefix.len())
            .is_some_and(|h| h.eq_ignore_ascii_case(prefix.as_bytes()))
}

/// Is the DOCTYPE token one that is not a parse error (`<!DOCTYPE html>` or the legacy-compat
/// form)?
pub(crate) fn doctype_is_conforming(d: &Doctype<'_>) -> bool {
    d.name == Some("html")
        && d.public_id.is_none()
        && d.system_id.is_none_or(|s| s == "about:legacy-compat")
}

/// The document mode that a DOCTYPE token selects (the document is never an iframe srcdoc
/// document in this phase).
pub(crate) fn quirks_mode_for(d: &Doctype<'_>) -> QuirksMode {
    if d.force_quirks || d.name != Some("html") {
        return QuirksMode::Quirks;
    }
    if let Some(p) = d.public_id {
        if QUIRKS_PUBLIC_EXACT
            .iter()
            .any(|q| p.eq_ignore_ascii_case(q))
            || QUIRKS_PUBLIC_PREFIXES.iter().any(|q| starts_with_ci(p, q))
        {
            return QuirksMode::Quirks;
        }
    }
    if d.system_id
        .is_some_and(|s| s.eq_ignore_ascii_case(QUIRKS_SYSTEM_EXACT))
    {
        return QuirksMode::Quirks;
    }
    if let Some(p) = d.public_id {
        let html401 = HTML401_PREFIXES.iter().any(|q| starts_with_ci(p, q));
        if html401 && d.system_id.is_none() {
            return QuirksMode::Quirks;
        }
        if XHTML10_PREFIXES.iter().any(|q| starts_with_ci(p, q)) || html401 {
            return QuirksMode::LimitedQuirks;
        }
    }
    QuirksMode::NoQuirks
}
