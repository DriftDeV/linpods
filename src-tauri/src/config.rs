// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! Locales from ui/locales (Ui/Localization.cs), all built in.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::protocol::{Language, Locale};

/// The locale files, by code. en-US is the fallback for missing keys and unknown languages.
const LOCALES: [(&str, &str); 54] = [
    ("ar-SA", include_str!("../../ui/locales/ar-SA.json")),
    ("bg-BG", include_str!("../../ui/locales/bg-BG.json")),
    ("bn-IN", include_str!("../../ui/locales/bn-IN.json")),
    ("ca-ES", include_str!("../../ui/locales/ca-ES.json")),
    ("cs-CZ", include_str!("../../ui/locales/cs-CZ.json")),
    ("da-DK", include_str!("../../ui/locales/da-DK.json")),
    ("de-DE", include_str!("../../ui/locales/de-DE.json")),
    ("el-GR", include_str!("../../ui/locales/el-GR.json")),
    ("en-AU", include_str!("../../ui/locales/en-AU.json")),
    ("en-GB", include_str!("../../ui/locales/en-GB.json")),
    ("en-IN", include_str!("../../ui/locales/en-IN.json")),
    ("en-US", include_str!("../../ui/locales/en-US.json")),
    ("es-419", include_str!("../../ui/locales/es-419.json")),
    ("es-ES", include_str!("../../ui/locales/es-ES.json")),
    ("es-US", include_str!("../../ui/locales/es-US.json")),
    ("fi-FI", include_str!("../../ui/locales/fi-FI.json")),
    ("fr-CA", include_str!("../../ui/locales/fr-CA.json")),
    ("fr-FR", include_str!("../../ui/locales/fr-FR.json")),
    ("gu-IN", include_str!("../../ui/locales/gu-IN.json")),
    ("he-IL", include_str!("../../ui/locales/he-IL.json")),
    ("hi-IN", include_str!("../../ui/locales/hi-IN.json")),
    ("hr-HR", include_str!("../../ui/locales/hr-HR.json")),
    ("hu-HU", include_str!("../../ui/locales/hu-HU.json")),
    ("id-ID", include_str!("../../ui/locales/id-ID.json")),
    ("it-IT", include_str!("../../ui/locales/it-IT.json")),
    ("ja-JP", include_str!("../../ui/locales/ja-JP.json")),
    ("kk-KZ", include_str!("../../ui/locales/kk-KZ.json")),
    ("kn-IN", include_str!("../../ui/locales/kn-IN.json")),
    ("ko-KR", include_str!("../../ui/locales/ko-KR.json")),
    ("lt-LT", include_str!("../../ui/locales/lt-LT.json")),
    ("ml-IN", include_str!("../../ui/locales/ml-IN.json")),
    ("mr-IN", include_str!("../../ui/locales/mr-IN.json")),
    ("ms-MY", include_str!("../../ui/locales/ms-MY.json")),
    ("nb-NO", include_str!("../../ui/locales/nb-NO.json")),
    ("nl-NL", include_str!("../../ui/locales/nl-NL.json")),
    ("or-IN", include_str!("../../ui/locales/or-IN.json")),
    ("pa-IN", include_str!("../../ui/locales/pa-IN.json")),
    ("pl-PL", include_str!("../../ui/locales/pl-PL.json")),
    ("pt-BR", include_str!("../../ui/locales/pt-BR.json")),
    ("pt-PT", include_str!("../../ui/locales/pt-PT.json")),
    ("ro-RO", include_str!("../../ui/locales/ro-RO.json")),
    ("sk-SK", include_str!("../../ui/locales/sk-SK.json")),
    ("sl-SI", include_str!("../../ui/locales/sl-SI.json")),
    ("sv-SE", include_str!("../../ui/locales/sv-SE.json")),
    ("ta-IN", include_str!("../../ui/locales/ta-IN.json")),
    ("te-IN", include_str!("../../ui/locales/te-IN.json")),
    ("th-TH", include_str!("../../ui/locales/th-TH.json")),
    ("tr-TR", include_str!("../../ui/locales/tr-TR.json")),
    ("uk-UA", include_str!("../../ui/locales/uk-UA.json")),
    ("ur-PK", include_str!("../../ui/locales/ur-PK.json")),
    ("vi-VN", include_str!("../../ui/locales/vi-VN.json")),
    ("zh-CN", include_str!("../../ui/locales/zh-CN.json")),
    ("zh-HK", include_str!("../../ui/locales/zh-HK.json")),
    ("zh-TW", include_str!("../../ui/locales/zh-TW.json")),
];
const FALLBACK: &str = "en-US";
/// Languages written right to left (Localization.cs RtlLanguages).
const RTL: [&str; 4] = ["ar", "he", "fa", "ur"];

/// One locales/<code>.json.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocaleFile {
    original_name: String,
    eng_name: String,
    labels: BTreeMap<String, String>,
}

fn file(code: &str) -> Option<LocaleFile> {
    let (_, text) = LOCALES.iter().find(|(c, _)| *c == code)?;
    match serde_json::from_str(text) {
        Ok(file) => Some(file),
        Err(e) => {
            eprintln!("linpods: locale {code} unreadable: {e}");
            None
        }
    }
}

/// Every locale, for the language picker.
pub fn languages() -> Vec<Language> {
    LOCALES
        .iter()
        .filter_map(|(code, _)| {
            file(code).map(|f| Language {
                code: code.to_string(),
                original_name: f.original_name,
                eng_name: f.eng_name,
            })
        })
        .collect()
}

pub fn is_known(code: &str) -> bool {
    LOCALES.iter().any(|(c, _)| *c == code)
}

/// The desktop language as a BCP 47 tag: LC_ALL, LC_MESSAGES, LANG ("it_IT.UTF-8" -> "it-IT"); "" for C/POSIX.
pub fn system_language() -> String {
    let value = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|v| !v.is_empty())
        .unwrap_or_default();
    tag(&value)
}

fn tag(posix: &str) -> String {
    let base = posix.split(['.', '@']).next().unwrap_or_default();
    if base == "C" || base == "POSIX" {
        String::new()
    } else {
        base.replace('_', "-")
    }
}

/// The locale file for `wanted`: same code, else the same language subtag, else en-US (Localization.cs Pick).
fn pick(wanted: &str) -> &'static str {
    let language = wanted.split('-').next().unwrap_or_default();
    LOCALES
        .iter()
        .map(|(code, _)| *code)
        .find(|code| code.eq_ignore_ascii_case(wanted))
        .or_else(|| {
            LOCALES
                .iter()
                .map(|(code, _)| *code)
                .find(|code| code.split('-').next() == Some(language))
        })
        .unwrap_or(FALLBACK)
}

/// Labels for `choice` ("" = the desktop language) over en-US, "WPods" renamed.
pub fn resolve(choice: &str) -> Locale {
    let system = if choice.is_empty() {
        system_language()
    } else {
        String::new()
    };
    let code = pick(if choice.is_empty() { &system } else { choice });
    let mut labels = file(FALLBACK).map(|f| f.labels).unwrap_or_default();
    if code != FALLBACK
        && let Some(f) = file(code)
    {
        labels.extend(f.labels);
    }
    for text in labels.values_mut() {
        if text.contains("WPods") {
            *text = text.replace("WPods", "linpods");
        }
    }
    Locale {
        labels,
        lang: code.to_string(),
        rtl: RTL.contains(&code.split('-').next().unwrap_or_default()),
    }
}

/// The desktop language's own name for "Same as system", e.g. "Italiano".
pub fn system_language_name() -> String {
    file(pick(&system_language()))
        .map(|f| f.original_name)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_locales_with_fallback_and_rename() {
        let it = resolve("it-IT");
        assert_eq!(it.lang, "it-IT");
        assert!(!it.rtl);
        assert_eq!(it.labels["common.back"], "Indietro");
        assert_eq!(it.labels["app.name"], "linpods");
        // Every en-US key is there, Italian or not.
        assert!(
            resolve("en-US")
                .labels
                .keys()
                .all(|k| it.labels.contains_key(k))
        );
        assert!(it.labels.values().all(|t| !t.contains("WPods")));
        let en = resolve("en-US");
        assert_eq!(en.labels["firstRun.title"], "Welcome to linpods");
        assert_eq!(pick("it-CH"), "it-IT");
        assert_eq!(pick("de-DE"), "de-DE");
        assert_eq!(pick("de-AT"), "de-DE");
        assert_eq!(pick("xx-YY"), "en-US");
        assert_eq!(pick(""), "en-US");
        assert_eq!(tag("it_IT.UTF-8"), "it-IT");
        assert_eq!(tag("C.UTF-8"), "");
        assert_eq!(tag("en_US@euro"), "en-US");
        assert_eq!(languages().len(), 54);
        // Every locale parses and has every en-US key; right to left only for Arabic, Hebrew, Persian and Urdu.
        for (code, _) in LOCALES {
            let l = resolve(code);
            assert_eq!(l.lang, code);
            assert_eq!(l.labels.len(), en.labels.len(), "{code}");
            assert_eq!(
                l.rtl,
                code.starts_with("ar") || code.starts_with("he") || code.starts_with("ur"),
                "{code}"
            );
        }
    }
}
