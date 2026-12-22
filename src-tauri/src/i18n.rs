//! Lightweight backend localization loader supporting 10 languages plus system fallback.
//!
//! All locale JSON catalogs are embedded at compile time and parsed once via `serde_json`.

use crate::state::AppInner;
use std::collections::HashMap;
use std::sync::OnceLock;

pub const ALLOWED_LANGUAGE_VALUES: &[&str] = &[
    "system", "zh-CN", "zh-TW", "en-US", "ja-JP", "ko-KR", "fr-FR", "pt-BR", "es-ES", "de-DE",
    "ru-RU",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Locale {
    ZhCn,
    ZhTw,
    EnUs,
    JaJp,
    KoKr,
    FrFr,
    PtBr,
    EsEs,
    DeDe,
    RuRu,
}

impl Locale {
    pub fn from_tag(tag: &str) -> Option<Self> {
        let normalized = tag.trim().to_ascii_lowercase().replace('_', "-");
        let clean = normalized.split(['.', '@']).next().unwrap_or("");
        if clean.is_empty() || clean == "system" {
            return None;
        }
        let parts: Vec<&str> = clean.split('-').collect();
        let primary = parts[0];
        match primary {
            "zh" => {
                if parts[1..]
                    .iter()
                    .any(|s| matches!(*s, "hant" | "tw" | "hk" | "mo"))
                {
                    Some(Self::ZhTw)
                } else {
                    Some(Self::ZhCn)
                }
            }
            "en" => Some(Self::EnUs),
            "ja" => Some(Self::JaJp),
            "ko" => Some(Self::KoKr),
            "fr" => Some(Self::FrFr),
            "pt" => Some(Self::PtBr),
            "es" => Some(Self::EsEs),
            "de" => Some(Self::DeDe),
            "ru" => Some(Self::RuRu),
            _ => None,
        }
    }

    pub fn detect_system() -> Self {
        #[cfg(test)]
        {
            Self::ZhCn
        }
        #[cfg(not(test))]
        {
            for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
                if let Ok(val) = std::env::var(var) {
                    if let Some(loc) = Self::from_tag(&val) {
                        return loc;
                    }
                }
            }
            Self::EnUs
        }
    }

    fn catalog(self) -> &'static HashMap<String, String> {
        match self {
            Self::ZhCn => {
                static MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
                MAP.get_or_init(|| load_catalog(include_str!("../locales/zh-CN.json")))
            }
            Self::ZhTw => {
                static MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
                MAP.get_or_init(|| load_catalog(include_str!("../locales/zh-TW.json")))
            }
            Self::EnUs => {
                static MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
                MAP.get_or_init(|| load_catalog(include_str!("../locales/en-US.json")))
            }
            Self::JaJp => {
                static MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
                MAP.get_or_init(|| load_catalog(include_str!("../locales/ja-JP.json")))
            }
            Self::KoKr => {
                static MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
                MAP.get_or_init(|| load_catalog(include_str!("../locales/ko-KR.json")))
            }
            Self::FrFr => {
                static MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
                MAP.get_or_init(|| load_catalog(include_str!("../locales/fr-FR.json")))
            }
            Self::PtBr => {
                static MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
                MAP.get_or_init(|| load_catalog(include_str!("../locales/pt-BR.json")))
            }
            Self::EsEs => {
                static MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
                MAP.get_or_init(|| load_catalog(include_str!("../locales/es-ES.json")))
            }
            Self::DeDe => {
                static MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
                MAP.get_or_init(|| load_catalog(include_str!("../locales/de-DE.json")))
            }
            Self::RuRu => {
                static MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
                MAP.get_or_init(|| load_catalog(include_str!("../locales/ru-RU.json")))
            }
        }
    }
}

fn load_catalog(raw: &str) -> HashMap<String, String> {
    serde_json::from_str::<HashMap<String, String>>(raw).unwrap_or_default()
}

pub fn resolve_locale(app: &AppInner) -> Locale {
    if let Some(saved) = crate::settings::get_setting(app, "language") {
        if let Some(explicit) = Locale::from_tag(&saved) {
            return explicit;
        }
    }
    app.runtime_system_locale()
        .unwrap_or_else(Locale::detect_system)
}

pub fn t(locale: Locale, key: &str) -> String {
    locale
        .catalog()
        .get(key)
        .or_else(|| Locale::EnUs.catalog().get(key))
        .or_else(|| Locale::ZhCn.catalog().get(key))
        .cloned()
        .unwrap_or_else(|| key.to_string())
}

pub fn tf(locale: Locale, key: &str, args: &[(&str, &str)]) -> String {
    let mut out = t(locale, key);
    for (name, val) in args {
        let token = format!("{{{{{name}}}}}");
        out = out.replace(&token, val);
    }
    out
}

pub fn app_t(app: &AppInner, key: &str) -> String {
    t(resolve_locale(app), key)
}

pub fn app_tf(app: &AppInner, key: &str, args: &[(&str, &str)]) -> String {
    tf(resolve_locale(app), key, args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn extract_placeholders(template: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut rest = template;
        while let Some(start) = rest.find("{{") {
            let after = &rest[start + 2..];
            if let Some(end) = after.find("}}") {
                out.insert(after[..end].to_string());
                rest = &after[end + 2..];
            } else {
                break;
            }
        }
        out
    }

    #[test]
    fn all_locale_files_have_identical_keys_and_placeholders() {
        let base_raw = include_str!("../locales/zh-CN.json");
        let base: HashMap<String, String> = serde_json::from_str(base_raw).expect("zh-CN json");
        let base_keys: BTreeSet<&String> = base.keys().collect();
        let catalogs = [
            ("zh-TW", include_str!("../locales/zh-TW.json")),
            ("en-US", include_str!("../locales/en-US.json")),
            ("ja-JP", include_str!("../locales/ja-JP.json")),
            ("ko-KR", include_str!("../locales/ko-KR.json")),
            ("fr-FR", include_str!("../locales/fr-FR.json")),
            ("pt-BR", include_str!("../locales/pt-BR.json")),
            ("es-ES", include_str!("../locales/es-ES.json")),
            ("de-DE", include_str!("../locales/de-DE.json")),
            ("ru-RU", include_str!("../locales/ru-RU.json")),
        ];
        for (code, raw) in catalogs {
            let map: HashMap<String, String> =
                serde_json::from_str(raw).unwrap_or_else(|e| panic!("{code} parse error: {e}"));
            let keys: BTreeSet<&String> = map.keys().collect();
            assert_eq!(keys, base_keys, "key mismatch in {code}");
            for (k, base_val) in &base {
                let val = map.get(k).unwrap();
                assert!(!val.trim().is_empty(), "empty value for {k} in {code}");
                assert_eq!(
                    extract_placeholders(val),
                    extract_placeholders(base_val),
                    "placeholder mismatch for {k} in {code}"
                );
            }
        }
    }

    #[test]
    fn resolves_and_formats_locales() {
        assert_eq!(Locale::from_tag("pt_BR.UTF-8"), Some(Locale::PtBr));
        assert_eq!(Locale::from_tag("fr-CA"), Some(Locale::FrFr));
        assert_eq!(Locale::from_tag("zh-TW"), Some(Locale::ZhTw));
        assert_eq!(Locale::from_tag("zh_HK.UTF-8"), Some(Locale::ZhTw));
        assert_eq!(Locale::from_tag("zh-Hant"), Some(Locale::ZhTw));
        assert_eq!(Locale::from_tag("zh-CN"), Some(Locale::ZhCn));
        assert_eq!(Locale::from_tag("zh_CN.UTF-8"), Some(Locale::ZhCn));
        assert_eq!(Locale::from_tag("es-MX"), Some(Locale::EsEs));
        assert_eq!(Locale::from_tag("de_DE.UTF-8"), Some(Locale::DeDe));
        assert_eq!(Locale::from_tag("ru-RU"), Some(Locale::RuRu));
        assert_eq!(Locale::from_tag("system"), None);
        assert_eq!(t(Locale::ZhTw, "tray.quit"), "結束");
        assert_eq!(t(Locale::EnUs, "tray.quit"), "Quit");
        assert_eq!(t(Locale::JaJp, "tray.quit"), "終了");
        assert_eq!(t(Locale::KoKr, "tray.quit"), "종료");
        assert_eq!(t(Locale::FrFr, "tray.quit"), "Quitter");
        assert_eq!(t(Locale::PtBr, "tray.quit"), "Sair");
        assert_eq!(t(Locale::EsEs, "tray.quit"), "Salir");
        assert_eq!(t(Locale::DeDe, "tray.quit"), "Beenden");
        assert_eq!(t(Locale::RuRu, "tray.quit"), "Выход");
        assert_eq!(
            tf(Locale::EnUs, "settings.portSaved", &[("port", "18080")]),
            "✓ Gateway port set to 18080"
        );
        let app = AppInner::new_in_memory(vec![], vec![]);
        assert_eq!(resolve_locale(&app), Locale::ZhCn);
        app.set_runtime_system_locale(Locale::JaJp);
        assert_eq!(resolve_locale(&app), Locale::JaJp);
        crate::settings::set_setting(&app, "language", "fr-FR").unwrap();
        assert_eq!(resolve_locale(&app), Locale::FrFr);
    }
}
