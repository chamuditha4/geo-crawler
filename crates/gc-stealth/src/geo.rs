//! Locale data for geo-sync (CLAUDE.md §5.2): given the proxy's exit country, which browser locale and
//! `Accept-Language` does a real user there have?

/// Primary browser locale for an ISO-3166 alpha-2 country (`None` for unknown codes).
pub fn locale_for_country(cc: &str) -> Option<&'static str> {
    Some(match cc.to_ascii_uppercase().as_str() {
        "US" => "en-US",
        "GB" => "en-GB",
        "CA" => "en-CA",
        "AU" => "en-AU",
        "NZ" => "en-NZ",
        "IE" => "en-IE",
        "IN" => "en-IN",
        "SG" => "en-SG",
        "ZA" => "en-ZA",
        "PH" => "en-PH",
        "DE" => "de-DE",
        "AT" => "de-AT",
        "CH" => "de-CH",
        "FR" => "fr-FR",
        "BE" => "nl-BE",
        "NL" => "nl-NL",
        "ES" => "es-ES",
        "MX" => "es-MX",
        "AR" => "es-AR",
        "CL" => "es-CL",
        "CO" => "es-CO",
        "PE" => "es-PE",
        "VE" => "es-VE",
        "PT" => "pt-PT",
        "BR" => "pt-BR",
        "IT" => "it-IT",
        "PL" => "pl-PL",
        "CZ" => "cs-CZ",
        "SK" => "sk-SK",
        "HU" => "hu-HU",
        "RO" => "ro-RO",
        "BG" => "bg-BG",
        "GR" => "el-GR",
        "TR" => "tr-TR",
        "UA" => "uk-UA",
        "RU" => "ru-RU",
        "BY" => "ru-BY",
        "KZ" => "ru-KZ",
        "SE" => "sv-SE",
        "NO" => "nb-NO",
        "DK" => "da-DK",
        "FI" => "fi-FI",
        "IS" => "is-IS",
        "EE" => "et-EE",
        "LV" => "lv-LV",
        "LT" => "lt-LT",
        "HR" => "hr-HR",
        "RS" => "sr-RS",
        "SI" => "sl-SI",
        "IL" => "he-IL",
        "SA" => "ar-SA",
        "AE" => "ar-AE",
        "EG" => "ar-EG",
        "MA" => "ar-MA",
        "JP" => "ja-JP",
        "KR" => "ko-KR",
        "CN" => "zh-CN",
        "TW" => "zh-TW",
        "HK" => "zh-HK",
        "TH" => "th-TH",
        "VN" => "vi-VN",
        "ID" => "id-ID",
        "MY" => "ms-MY",
        "PK" => "ur-PK",
        "BD" => "bn-BD",
        "LK" => "si-LK",
        "IR" => "fa-IR",
        _ => return None,
    })
}

/// Language list for `Network.setUserAgentOverride{acceptLanguage}`: `de-DE` -> `de-DE,de,en`.
///
/// Chrome adds the `;q=` weights itself (`de-DE,de;q=0.9,en;q=0.8`); passing them pre-formatted yields a
/// malformed header with doubled weights, which is a bot signal. English is appended as a plausible
/// secondary language, as most real browsers have it.
pub fn accept_language(locale: &str) -> String {
    let base = locale.split('-').next().unwrap_or(locale);
    if base == "en" {
        format!("{locale},en")
    } else {
        format!("{locale},{base},en")
    }
}

/// What Chrome puts on the wire for [`accept_language`]: `q` weights 0.9, 0.8, ... per entry.
pub fn accept_language_header(locale: &str) -> String {
    accept_language(locale)
        .split(',')
        .enumerate()
        .map(|(i, l)| {
            if i == 0 {
                l.to_string()
            } else {
                format!("{l};q=0.{}", 10 - i)
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_countries() {
        assert_eq!(locale_for_country("us"), Some("en-US"));
        assert_eq!(locale_for_country("DE"), Some("de-DE"));
        assert_eq!(locale_for_country("ZZ"), None);
    }

    #[test]
    fn accept_language_shapes() {
        assert_eq!(accept_language("en-US"), "en-US,en");
        assert_eq!(accept_language("de-DE"), "de-DE,de,en");
        assert_eq!(accept_language_header("en-US"), "en-US,en;q=0.9");
        assert_eq!(accept_language_header("de-DE"), "de-DE,de;q=0.9,en;q=0.8");
        assert!(!accept_language("fr-FR").contains("q="));
    }
}
