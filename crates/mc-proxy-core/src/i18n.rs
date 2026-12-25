use arc_swap::ArcSwap;
use mc_config::{I18nConfig, ProxyConfig};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::warn;

const EMBEDDED_LANG_FILES: [(&str, &str); 34] = [
    ("en_us", include_str!("../lang/en_us.toml")),
    ("ar_sa", include_str!("../lang/ar_sa.toml")),
    ("bg_bg", include_str!("../lang/bg_bg.toml")),
    ("cs_cz", include_str!("../lang/cs_cz.toml")),
    ("da_dk", include_str!("../lang/da_dk.toml")),
    ("de_de", include_str!("../lang/de_de.toml")),
    ("es_es", include_str!("../lang/es_es.toml")),
    ("et_ee", include_str!("../lang/et_ee.toml")),
    ("fi_fi", include_str!("../lang/fi_fi.toml")),
    ("fr_fr", include_str!("../lang/fr_fr.toml")),
    ("he_il", include_str!("../lang/he_il.toml")),
    ("hu_hu", include_str!("../lang/hu_hu.toml")),
    ("it_it", include_str!("../lang/it_it.toml")),
    ("ja_jp", include_str!("../lang/ja_jp.toml")),
    ("ko_kr", include_str!("../lang/ko_kr.toml")),
    ("nb_no", include_str!("../lang/nb_no.toml")),
    ("nl_nl", include_str!("../lang/nl_nl.toml")),
    ("nn_no", include_str!("../lang/nn_no.toml")),
    ("pl_pl", include_str!("../lang/pl_pl.toml")),
    ("pt_br", include_str!("../lang/pt_br.toml")),
    ("ro_ro", include_str!("../lang/ro_ro.toml")),
    ("ru_ru", include_str!("../lang/ru_ru.toml")),
    ("sk_sk", include_str!("../lang/sk_sk.toml")),
    ("sq_al", include_str!("../lang/sq_al.toml")),
    ("sr_cs", include_str!("../lang/sr_cs.toml")),
    ("sr_latn", include_str!("../lang/sr_latn.toml")),
    ("sv_se", include_str!("../lang/sv_se.toml")),
    ("tl_ph", include_str!("../lang/tl_ph.toml")),
    ("tr_tr", include_str!("../lang/tr_tr.toml")),
    ("uk_ua", include_str!("../lang/uk_ua.toml")),
    ("vi_vn", include_str!("../lang/vi_vn.toml")),
    ("zh_cn", include_str!("../lang/zh_cn.toml")),
    ("zh_hk", include_str!("../lang/zh_hk.toml")),
    ("zh_tw", include_str!("../lang/zh_tw.toml")),
];

const EMBEDDED_LOCALE_IDS: [&str; 34] = [
    "en_us", "ar_sa", "bg_bg", "cs_cz", "da_dk", "de_de", "es_es", "et_ee", "fi_fi", "fr_fr",
    "he_il", "hu_hu", "it_it", "ja_jp", "ko_kr", "nb_no", "nl_nl", "nn_no", "pl_pl", "pt_br",
    "ro_ro", "ru_ru", "sk_sk", "sq_al", "sr_cs", "sr_latn", "sv_se", "tl_ph", "tr_tr", "uk_ua",
    "vi_vn", "zh_cn", "zh_hk", "zh_tw",
];

/// Normalizes a Minecraft or configured locale code (e.g. `"tr-TR"` / `"zh_CN"` -> `"tr_tr"` / `"zh_cn"`).
pub fn normalize_locale(raw: &str) -> String {
    raw.trim().replace('-', "_").to_ascii_lowercase()
}

/// Extracts the base language root from a normalized locale (e.g. `"tr_tr"` -> `"tr"`).
pub fn locale_root(normalized: &str) -> &str {
    normalized.split('_').next().unwrap_or(normalized)
}

/// Maps a normalized root or legacy tag to its canonical embedded locale ID.
pub fn embedded_id_for_root(root: &str) -> Option<&'static str> {
    match root {
        "en" => Some("en_us"),
        "ar" => Some("ar_sa"),
        "bg" => Some("bg_bg"),
        "cs" => Some("cs_cz"),
        "da" => Some("da_dk"),
        "de" => Some("de_de"),
        "es" => Some("es_es"),
        "et" => Some("et_ee"),
        "fi" => Some("fi_fi"),
        "fr" => Some("fr_fr"),
        "he" | "iw" => Some("he_il"),
        "hu" => Some("hu_hu"),
        "it" => Some("it_it"),
        "ja" => Some("ja_jp"),
        "ko" => Some("ko_kr"),
        "nb" | "no" => Some("nb_no"),
        "nl" => Some("nl_nl"),
        "nn" => Some("nn_no"),
        "pl" => Some("pl_pl"),
        "pt" => Some("pt_br"),
        "ro" => Some("ro_ro"),
        "ru" => Some("ru_ru"),
        "sk" => Some("sk_sk"),
        "sq" => Some("sq_al"),
        "sr" => Some("sr_latn"),
        "sv" => Some("sv_se"),
        "tl" | "fil" => Some("tl_ph"),
        "tr" => Some("tr_tr"),
        "uk" => Some("uk_ua"),
        "vi" => Some("vi_vn"),
        "zh" => Some("zh_cn"),
        _ => None,
    }
}

/// Resolves any raw locale (e.g. `"tr"`, `"tr_TR"`, `"zh_TW"`) to an embedded locale ID if available.
pub fn resolve_embedded_locale(raw: &str) -> Option<&'static str> {
    let norm = normalize_locale(raw);
    if norm.is_empty() {
        return None;
    }
    if let Some(exact) = EMBEDDED_LOCALE_IDS.iter().copied().find(|&id| id == norm) {
        return Some(exact);
    }
    let root = locale_root(&norm);
    embedded_id_for_root(root)
}

/// Returns all embedded locale identifiers.
pub fn embedded_locales() -> &'static [&'static str] {
    &EMBEDDED_LOCALE_IDS
}

/// Returns the embedded raw TOML source for a locale (exact or root match).
pub fn embedded_raw_toml(locale: &str) -> Option<&'static str> {
    let resolved = resolve_embedded_locale(locale)?;
    EMBEDDED_LANG_FILES
        .iter()
        .find(|(id, _)| *id == resolved)
        .map(|(_, content)| *content)
}

/// Returns all parsed translation keys for a given embedded locale.
pub fn embedded_keys(locale: &str) -> Option<Vec<String>> {
    let raw = embedded_raw_toml(locale)?;
    let parsed = parse_toml_catalog(raw).ok()?;
    let mut keys: Vec<String> = parsed.into_keys().collect();
    keys.sort();
    Some(keys)
}

/// Ensures `lang/` exists and writes all 34 built-in `<locale>.toml` files when absent on disk,
/// without ever overwriting user-edited files.
pub fn bootstrap_lang_files(base_dir: &Path, cfg: &I18nConfig) -> std::io::Result<()> {
    let lang_path = resolve_lang_dir(base_dir, &cfg.lang_dir);
    std::fs::create_dir_all(&lang_path)?;

    for (locale_id, raw_toml) in EMBEDDED_LANG_FILES {
        let target_path = lang_path.join(format!("{locale_id}.toml"));
        if !target_path.exists() {
            std::fs::write(&target_path, raw_toml)?;
        }
    }

    Ok(())
}

fn resolve_lang_dir(base_dir: &Path, lang_dir: &str) -> PathBuf {
    let trimmed = lang_dir.trim();
    let p = if trimmed.is_empty() {
        Path::new("lang")
    } else {
        Path::new(trimmed)
    };
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base_dir.join(p)
    }
}

fn flatten_toml_value(prefix: &str, value: &toml::Value, out: &mut HashMap<String, String>) {
    match value {
        toml::Value::String(s) => {
            if !prefix.is_empty() {
                out.insert(prefix.to_string(), s.clone());
            }
        }
        toml::Value::Table(table) => {
            for (k, v) in table {
                let next_key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten_toml_value(&next_key, v, out);
            }
        }
        _ => {}
    }
}

fn parse_toml_catalog(raw: &str) -> Result<HashMap<String, String>, toml::de::Error> {
    let clean = raw.trim_start_matches('\u{FEFF}');
    let val: toml::Value = toml::from_str(clean)?;
    let mut out = HashMap::new();
    flatten_toml_value("", &val, &mut out);
    Ok(out)
}

fn load_disk_overrides(lang_dir: &Path) -> HashMap<String, HashMap<String, String>> {
    let mut map = HashMap::new();
    let Ok(entries) = std::fs::read_dir(lang_dir) else {
        return map;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let norm = normalize_locale(stem);
        if norm.is_empty() {
            continue;
        }
        match std::fs::read_to_string(&path) {
            Ok(content) => match parse_toml_catalog(&content) {
                Ok(catalog) => {
                    map.insert(norm, catalog);
                }
                Err(e) => {
                    warn!(path = %path.display(), error = %e, "Failed parsing custom locale TOML file; ignoring");
                }
            },
            Err(e) => {
                warn!(path = %path.display(), error = %e, "Failed reading custom locale TOML file; ignoring");
            }
        }
    }
    map
}

fn substitute_placeholders(template: &str, args: &[(&str, &str)]) -> String {
    if args.is_empty() || !template.contains('{') {
        return template.to_string();
    }
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(open_idx) = rest.find('{') {
        out.push_str(&rest[..open_idx]);
        let after_open = &rest[open_idx + 1..];
        if let Some(close_idx) = after_open.find('}') {
            let name = &after_open[..close_idx];
            if let Some((_, val)) = args.iter().find(|(k, _)| *k == name) {
                out.push_str(val);
            } else {
                out.push('{');
                out.push_str(name);
                out.push('}');
            }
            rest = &after_open[close_idx + 1..];
        } else {
            out.push('{');
            rest = after_open;
        }
    }
    out.push_str(rest);
    out
}

/// Lock-free, hot-reloadable multi-language localization engine.
pub struct I18nCatalog {
    config: Arc<ArcSwap<ProxyConfig>>,
    base_dir: PathBuf,
    embedded: HashMap<&'static str, HashMap<String, String>>,
    disk_overrides: Arc<ArcSwap<HashMap<String, HashMap<String, String>>>>,
}

impl I18nCatalog {
    /// Creates a new `I18nCatalog` with all 34 built-in locales embedded and loads any existing disk overrides.
    pub fn new(config: Arc<ArcSwap<ProxyConfig>>, base_dir: impl Into<PathBuf>) -> Self {
        let base_dir = base_dir.into();
        let mut embedded = HashMap::with_capacity(EMBEDDED_LANG_FILES.len());
        for (locale_id, raw_toml) in EMBEDDED_LANG_FILES {
            match parse_toml_catalog(raw_toml) {
                Ok(parsed) => {
                    embedded.insert(locale_id, parsed);
                }
                Err(e) => {
                    warn!(locale = locale_id, error = %e, "Failed parsing embedded locale TOML");
                }
            }
        }

        let cfg = config.load();
        let lang_path = resolve_lang_dir(&base_dir, &cfg.i18n.lang_dir);
        let initial_disk = if lang_path.is_dir() {
            load_disk_overrides(&lang_path)
        } else {
            HashMap::new()
        };

        Self {
            config,
            base_dir,
            embedded,
            disk_overrides: Arc::new(ArcSwap::from_pointee(initial_disk)),
        }
    }

    /// Creates a catalog using a standalone `ProxyConfig` snapshot (convenient for tests).
    pub fn from_config(config: Arc<ArcSwap<ProxyConfig>>) -> Self {
        Self::new(config, PathBuf::from("."))
    }

    /// Ensures all 34 built-in `lang/<locale>.toml` files exist on disk, then reloads overrides.
    pub fn bootstrap_and_reload(&self) -> std::io::Result<()> {
        let cfg = self.config.load();
        bootstrap_lang_files(&self.base_dir, &cfg.i18n)?;
        self.reload();
        Ok(())
    }

    /// Hot-reloads all `lang/*.toml` disk overrides atomically using `ArcSwap`.
    pub fn reload(&self) {
        let cfg = self.config.load();
        let lang_path = resolve_lang_dir(&self.base_dir, &cfg.i18n.lang_dir);
        let new_disk = if lang_path.is_dir() {
            load_disk_overrides(&lang_path)
        } else {
            HashMap::new()
        };
        self.disk_overrides.store(Arc::new(new_disk));
    }

    /// Translates `key` for an optional player client locale, honoring `i18n.use_client_locale`.
    /// Passing `None` uses `i18n.default_locale` (console / pre-settings).
    pub fn tr(&self, client_locale: Option<&str>, key: &str, args: &[(&str, &str)]) -> String {
        let cfg = self.config.load();
        let target = if cfg.i18n.use_client_locale {
            client_locale
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&cfg.i18n.default_locale)
        } else {
            &cfg.i18n.default_locale
        };
        self.lookup_and_format(target, &cfg.i18n.default_locale, key, args)
    }

    /// Translates `key` for an explicit locale tag (ignoring `use_client_locale`), following the full fallback chain.
    pub fn tr_explicit(&self, locale: &str, key: &str, args: &[(&str, &str)]) -> String {
        let cfg = self.config.load();
        self.lookup_and_format(locale, &cfg.i18n.default_locale, key, args)
    }

    /// Returns the effective normalized locale that will be used for a given optional client locale.
    pub fn effective_locale(&self, client_locale: Option<&str>) -> String {
        let cfg = self.config.load();
        let raw = if cfg.i18n.use_client_locale {
            client_locale
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&cfg.i18n.default_locale)
        } else {
            &cfg.i18n.default_locale
        };
        normalize_locale(raw)
    }

    fn lookup_and_format(
        &self,
        requested: &str,
        default_locale: &str,
        key: &str,
        args: &[(&str, &str)],
    ) -> String {
        let disk = self.disk_overrides.load();
        let req = normalize_locale(requested);
        let def = normalize_locale(default_locale);

        if let Some(val) = lookup_locale_chain(&req, &disk, &self.embedded, key) {
            return substitute_placeholders(val, args);
        }

        if def != req && !def.is_empty() {
            if let Some(val) = lookup_locale_chain(&def, &disk, &self.embedded, key) {
                return substitute_placeholders(val, args);
            }
        }

        if let Some(val) = disk.get("en_us").and_then(|m| m.get(key)) {
            return substitute_placeholders(val, args);
        }
        if let Some(val) = disk.get("en").and_then(|m| m.get(key)) {
            return substitute_placeholders(val, args);
        }
        if let Some(val) = self.embedded.get("en_us").and_then(|m| m.get(key)) {
            return substitute_placeholders(val, args);
        }

        key.to_string()
    }
}

fn lookup_locale_chain<'a>(
    norm_loc: &str,
    disk: &'a HashMap<String, HashMap<String, String>>,
    embedded: &'a HashMap<&'static str, HashMap<String, String>>,
    key: &str,
) -> Option<&'a str> {
    if norm_loc.is_empty() {
        return None;
    }
    let root = locale_root(norm_loc);

    // 1. Exact locale on disk (e.g. fr_ca, zz_custom, tr_tr, en_us)
    if let Some(val) = disk.get(norm_loc).and_then(|m| m.get(key)) {
        return Some(val.as_str());
    }
    // 2. Language root on disk (e.g. fr.toml, tr.toml, en.toml)
    if root != norm_loc {
        if let Some(val) = disk.get(root).and_then(|m| m.get(key)) {
            return Some(val.as_str());
        }
    }
    // 3. Canonical regional file on disk (e.g. fr_CA -> lang/fr_fr.toml, en -> lang/en_us.toml)
    if let Some(emb_id) = embedded_id_for_root(root) {
        if emb_id != norm_loc && emb_id != root {
            if let Some(val) = disk.get(emb_id).and_then(|m| m.get(key)) {
                return Some(val.as_str());
            }
        }
    }
    // 4. Exact embedded locale
    if let Some(val) = embedded.get(norm_loc).and_then(|m| m.get(key)) {
        return Some(val.as_str());
    }
    // 5. Canonical regional embedded locale
    if let Some(emb_id) = embedded_id_for_root(root) {
        if let Some(val) = embedded.get(emb_id).and_then(|m| m.get(key)) {
            return Some(val.as_str());
        }
    }
    None
}
