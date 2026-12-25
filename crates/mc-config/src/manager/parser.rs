#[path = "parser_legacy.rs"]
mod legacy;
#[path = "parser_sections.rs"]
mod sections;

use crate::error::ConfigError;
use crate::schema::{ForwardingMode, ProxyConfig};
use serde::de::DeserializeOwned;
use toml::map::Map;
use toml::Value;

pub(super) struct ParsedConfigOutcome {
    pub(super) config: ProxyConfig,
    pub(super) legacy_schema: bool,
}

pub(super) type TomlMap = Map<String, Value>;

pub(super) fn first_val<'a>(table: &'a TomlMap, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|k| table.get(*k))
}

pub(super) fn parse_as<T: DeserializeOwned>(val: &Value, field: &str) -> Result<T, ConfigError> {
    val.clone()
        .try_into::<T>()
        .map_err(|e| ConfigError::ValidationError(format!("Invalid value for '{field}': {e}")))
}

pub(super) fn apply_field<T: DeserializeOwned>(
    table: &TomlMap,
    keys: &[&str],
    field: &str,
    target: &mut T,
) -> Result<bool, ConfigError> {
    if let Some(val) = first_val(table, keys) {
        *target = parse_as(val, field)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

pub(super) fn parse_ms_to_secs(ms: u64, field: &str, allow_zero: bool) -> Result<u64, ConfigError> {
    if ms == 0 {
        if allow_zero {
            return Ok(0);
        }
        return Err(ConfigError::ValidationError(format!(
            "{field} must be greater than 0"
        )));
    }
    Ok(ms.saturating_add(999) / 1000)
}

pub(super) fn parse_compression_level(val: &Value, field: &str) -> Result<u32, ConfigError> {
    let raw = parse_as::<i64>(val, field)?;
    if raw == -1 {
        Ok(6)
    } else if (0..=9).contains(&raw) {
        Ok(raw as u32)
    } else {
        Err(ConfigError::ValidationError(format!(
            "{field} must be -1 (default) or between 0 and 9"
        )))
    }
}

fn detect_legacy_schema(root: &TomlMap) -> bool {
    const LEGACY_KEYS: &[&str] = &[
        "bind_address",
        "online_mode",
        "compression",
        "forwarding",
        "routing",
        "status",
        "i18n",
        "network",
        "packet_limiter",
    ];
    if LEGACY_KEYS.iter().any(|k| root.contains_key(*k)) {
        return true;
    }
    matches!(root.get("servers"), Some(Value::Array(_)))
}

fn normalize_new_schema_defaults(cfg: &mut ProxyConfig, root: &TomlMap, is_legacy: bool) {
    if is_legacy {
        return;
    }
    if !root.contains_key("online-mode") {
        cfg.online_mode = true;
    }
    if !root.contains_key("force-key-authentication") {
        cfg.force_key_authentication = true;
    }
    if first_val(
        root,
        &["player-info-forwarding-mode", "player_info_forwarding_mode"],
    )
    .is_none()
    {
        cfg.forwarding.mode = ForwardingMode::None;
    }
    if first_val(root, &["forwarding-secret", "forwarding_secret"]).is_none()
        && first_val(root, &["forwarding-secret-file", "forwarding_secret_file"]).is_none()
    {
        cfg.forwarding.secret.clear();
        cfg.forwarding.secret_file = Some("forwarding.secret".to_string());
    }
    if !root.contains_key("motd") {
        cfg.status.motd = "<#09add3>A Thredox Server".to_string();
    }
    if !root.contains_key("show-max-players") && !root.contains_key("max-players") {
        cfg.status.max_players = 500;
    }
    if first_val(root, &["forced-hosts", "forced_hosts"]).is_none() {
        cfg.routing.forced_hosts.clear();
    }
    cfg.security.login_ratelimit_ms = 3000;
}

fn merge_network_fallback(root: &mut TomlMap) {
    let Some(Value::Table(net_tbl)) = root.get("network").cloned() else {
        return;
    };
    for (k, v) in net_tbl {
        root.entry(k).or_insert(v);
    }
}

/// Parses both the streamlined `proxy.toml` schema and legacy Thredox TOML layouts.
pub(super) fn parse_proxy_toml(raw: &str) -> Result<ParsedConfigOutcome, ConfigError> {
    let clean = raw.trim_start_matches('\u{FEFF}');
    let mut root: TomlMap = toml::from_str(clean)?;
    let legacy_schema = detect_legacy_schema(&root);
    merge_network_fallback(&mut root);

    let mut cfg = ProxyConfig::default();
    normalize_new_schema_defaults(&mut cfg, &root, legacy_schema);

    parse_root_fields(&root, &mut cfg)?;
    legacy::parse_legacy_subtables(&root, &mut cfg)?;
    legacy::parse_servers_section(&root, &mut cfg)?;
    legacy::parse_forced_hosts_section(&root, &mut cfg)?;
    sections::parse_runtime_sections(&root, &mut cfg)?;
    sections::parse_advanced_section(&root, &mut cfg)?;

    Ok(ParsedConfigOutcome {
        config: cfg,
        legacy_schema,
    })
}

fn parse_root_fields(root: &TomlMap, cfg: &mut ProxyConfig) -> Result<(), ConfigError> {
    apply_field(
        root,
        &["config-version", "config_version"],
        "config-version",
        &mut cfg.config_version,
    )?;
    apply_field(
        root,
        &["bind", "bind_address", "bind-address"],
        "bind",
        &mut cfg.bind_address,
    )?;
    apply_field(root, &["motd"], "motd", &mut cfg.status.motd)?;
    apply_field(
        root,
        &[
            "show-max-players",
            "show_max_players",
            "max-players",
            "max_players",
        ],
        "show-max-players",
        &mut cfg.status.max_players,
    )?;
    apply_field(
        root,
        &["version-name", "version_name"],
        "version-name",
        &mut cfg.status.version_name,
    )?;
    apply_field(
        root,
        &["protocol-version", "protocol_version"],
        "protocol-version",
        &mut cfg.status.protocol_version,
    )?;
    if let Some(val) = root.get("favicon") {
        cfg.status.favicon = Some(parse_as::<String>(val, "favicon")?);
    }
    apply_field(
        root,
        &["online-mode", "online_mode"],
        "online-mode",
        &mut cfg.online_mode,
    )?;
    apply_field(
        root,
        &["force-key-authentication", "force_key_authentication"],
        "force-key-authentication",
        &mut cfg.force_key_authentication,
    )?;
    apply_field(
        root,
        &[
            "prevent-client-proxy-connections",
            "prevent_client_proxy_connections",
        ],
        "prevent-client-proxy-connections",
        &mut cfg.prevent_client_proxy_connections,
    )?;

    let has_mode_key = apply_field(
        root,
        &["player-info-forwarding-mode", "player_info_forwarding_mode"],
        "player-info-forwarding-mode",
        &mut cfg.forwarding.mode,
    )?;
    let has_secret_file_key =
        if let Some(val) = first_val(root, &["forwarding-secret-file", "forwarding_secret_file"]) {
            let sf = parse_as::<String>(val, "forwarding-secret-file")?;
            cfg.forwarding.secret_file = if sf.trim().is_empty() { None } else { Some(sf) };
            if first_val(root, &["forwarding-secret", "forwarding_secret"]).is_none() {
                cfg.forwarding.secret.clear();
            }
            true
        } else {
            false
        };
    let has_inline_secret_key = apply_field(
        root,
        &["forwarding-secret", "forwarding_secret"],
        "forwarding-secret",
        &mut cfg.forwarding.secret,
    )?;
    let has_non_empty_inline = has_inline_secret_key && !cfg.forwarding.secret.trim().is_empty();
    if !has_secret_file_key
        && !has_non_empty_inline
        && cfg.forwarding.secret_file.is_none()
        && (has_inline_secret_key || (has_mode_key && root.get("forwarding").is_none()))
    {
        cfg.forwarding.secret.clear();
        cfg.forwarding.secret_file = Some("forwarding.secret".to_string());
    }

    apply_field(
        root,
        &["announce-forge", "announce_forge"],
        "announce-forge",
        &mut cfg.announce_forge,
    )?;
    apply_field(
        root,
        &["kick-existing-players", "kick_existing_players"],
        "kick-existing-players",
        &mut cfg.kick_existing_players,
    )?;
    apply_field(
        root,
        &["ping-passthrough", "ping_passthrough"],
        "ping-passthrough",
        &mut cfg.ping_passthrough,
    )?;
    apply_field(
        root,
        &["sample-players-in-ping", "sample_players_in_ping"],
        "sample-players-in-ping",
        &mut cfg.sample_players_in_ping,
    )?;
    apply_field(
        root,
        &[
            "enable-player-address-logging",
            "enable_player_address_logging",
        ],
        "enable-player-address-logging",
        &mut cfg.enable_player_address_logging,
    )?;
    apply_field(
        root,
        &[
            "default-language",
            "default_language",
            "default-locale",
            "default_locale",
        ],
        "default-language",
        &mut cfg.i18n.default_locale,
    )?;
    if let Some(val) = first_val(root, &["force-default-language", "force_default_language"]) {
        cfg.i18n.use_client_locale = !parse_as::<bool>(val, "force-default-language")?;
    }
    apply_field(
        root,
        &["use-client-locale", "use_client_locale"],
        "use-client-locale",
        &mut cfg.i18n.use_client_locale,
    )?;
    apply_field(
        root,
        &["lang-dir", "lang_dir"],
        "lang-dir",
        &mut cfg.i18n.lang_dir,
    )?;
    apply_field(
        root,
        &["console-color", "console_color"],
        "console-color",
        &mut cfg.console_color,
    )?;
    if let Some(val) = first_val(root, &["sessionserver-url", "sessionserver_url"]) {
        cfg.sessionserver_url = Some(parse_as::<String>(val, "sessionserver-url")?);
    }
    apply_field(
        root,
        &["signed-chat-policy", "signed_chat_policy"],
        "signed-chat-policy",
        &mut cfg.signed_chat_policy,
    )?;

    sections::apply_advanced_entries(root, cfg)
}
