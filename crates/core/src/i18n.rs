//! English source strings are also the fallback for unknown languages and messages.
use std::{collections::BTreeMap, sync::LazyLock};

type Catalog = BTreeMap<String, String>;

fn catalog(data: &str) -> Catalog {
    serde_json::from_str(data).expect("Invalid translation catalog")
}

static GERMAN: LazyLock<Catalog> = LazyLock::new(|| catalog(include_str!("../i18n/de.json")));
static RUSSIAN: LazyLock<Catalog> = LazyLock::new(|| catalog(include_str!("../i18n/ru.json")));

pub fn language(locale: &str) -> &'static str {
    let code = locale
        .split(['-', '_', '.', '@'])
        .next()
        .unwrap_or_default();
    if code.eq_ignore_ascii_case("de") {
        "de"
    } else if code.eq_ignore_ascii_case("ru") {
        "ru"
    } else {
        "en"
    }
}

pub fn translate<'a>(locale: &str, message: &'a str) -> &'a str {
    let messages = match language(locale) {
        "de" => &GERMAN,
        "ru" => &RUSSIAN,
        _ => return message,
    };
    messages.get(message).map(String::as_str).unwrap_or(message)
}

/// Keep values reported by the audio device and HTTP server intact.
pub fn message(locale: &str, text: &str) -> String {
    if let Some(value) = text
        .strip_prefix("Server returned HTTP ")
        .and_then(|v| v.strip_suffix('.'))
    {
        translate(locale, "Server returned HTTP %1.").replace("%1", value)
    } else if let Some(value) = text.strip_prefix("Unsupported output format ") {
        translate(locale, "Unsupported output format %1").replace("%1", value)
    } else {
        translate(locale, text).to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regional_locales_and_fallbacks() {
        assert_eq!(language("de_AT.UTF-8"), "de");
        assert_eq!(language("RU-ru"), "ru");
        assert_eq!(language("fr-CA"), "en");
        assert_eq!(language(""), "en");
        assert_eq!(translate("de", "Language"), "Sprache");
        assert_eq!(translate("ru", "Language"), "Язык");
        assert_eq!(translate("ru", "Unknown message"), "Unknown message");
        assert_eq!(
            message("de", "Server returned HTTP 503."),
            "Server meldet HTTP 503."
        );
        assert_eq!(
            message("ru", "Unsupported output format F64"),
            "Неподдерживаемый формат вывода F64"
        );
    }
}
