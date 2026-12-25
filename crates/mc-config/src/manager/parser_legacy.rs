use super::{apply_field, first_val, parse_as, parse_compression_level, TomlMap};
use crate::error::ConfigError;
use crate::schema::{ForcedHostTarget, ProxyConfig, ServerConfig};
use std::collections::HashMap;
use toml::Value;

pub(super) fn parse_legacy_subtables(
    root: &TomlMap,
    cfg: &mut ProxyConfig,
) -> Result<(), ConfigError> {
    if let Some(Value::Table(comp)) = root.get("compression") {
        apply_field(
            comp,
            &[
                "threshold",
                "compression-threshold",
                "compression_threshold",
            ],
            "compression.threshold",
            &mut cfg.compression.threshold,
        )?;
        if let Some(val) = first_val(comp, &["level", "compression-level", "compression_level"]) {
            cfg.compression.level = parse_compression_level(val, "compression.level")?;
        }
    }
    if let Some(Value::Table(fwd)) = root.get("forwarding") {
        apply_field(fwd, &["mode"], "forwarding.mode", &mut cfg.forwarding.mode)?;
        if let Some(val) = first_val(fwd, &["secret-file", "secret_file"]) {
            let sf = parse_as::<String>(val, "forwarding.secret_file")?;
            cfg.forwarding.secret_file = if sf.trim().is_empty() { None } else { Some(sf) };
            if !fwd.contains_key("secret") {
                cfg.forwarding.secret.clear();
            }
        }
        apply_field(
            fwd,
            &["secret"],
            "forwarding.secret",
            &mut cfg.forwarding.secret,
        )?;
    }
    if let Some(Value::Table(status)) = root.get("status") {
        apply_field(status, &["motd"], "status.motd", &mut cfg.status.motd)?;
        apply_field(
            status,
            &["max_players", "max-players"],
            "status.max_players",
            &mut cfg.status.max_players,
        )?;
        apply_field(
            status,
            &["version_name", "version-name"],
            "status.version_name",
            &mut cfg.status.version_name,
        )?;
        apply_field(
            status,
            &["protocol_version", "protocol-version"],
            "status.protocol_version",
            &mut cfg.status.protocol_version,
        )?;
        if let Some(val) = status.get("favicon") {
            cfg.status.favicon = Some(parse_as::<String>(val, "status.favicon")?);
        }
    }
    if let Some(Value::Table(i18n)) = root.get("i18n") {
        apply_field(
            i18n,
            &[
                "default_locale",
                "default-locale",
                "default-language",
                "default_language",
            ],
            "i18n.default_locale",
            &mut cfg.i18n.default_locale,
        )?;
        if let Some(val) = first_val(i18n, &["force-default-language", "force_default_language"]) {
            cfg.i18n.use_client_locale = !parse_as::<bool>(val, "i18n.force-default-language")?;
        }
        apply_field(
            i18n,
            &["use_client_locale", "use-client-locale"],
            "i18n.use_client_locale",
            &mut cfg.i18n.use_client_locale,
        )?;
        apply_field(
            i18n,
            &["lang_dir", "lang-dir"],
            "i18n.lang_dir",
            &mut cfg.i18n.lang_dir,
        )?;
    }
    if let Some(Value::Table(routing)) = root.get("routing") {
        apply_field(
            routing,
            &["try_servers", "try-servers", "try"],
            "routing.try_servers",
            &mut cfg.routing.try_servers,
        )?;
        apply_field(
            routing,
            &["load_balancing", "load-balancing"],
            "routing.load_balancing",
            &mut cfg.routing.load_balancing,
        )?;
        apply_field(
            routing,
            &["fallback_enabled", "fallback-enabled"],
            "routing.fallback_enabled",
            &mut cfg.routing.fallback_enabled,
        )?;
        apply_field(
            routing,
            &["configuration_switch_mode", "configuration-switch-mode"],
            "routing.configuration_switch_mode",
            &mut cfg.routing.configuration_switch_mode,
        )?;
    }
    Ok(())
}

pub(super) fn parse_servers_section(
    root: &TomlMap,
    cfg: &mut ProxyConfig,
) -> Result<(), ConfigError> {
    let Some(servers_val) = root.get("servers") else {
        return Ok(());
    };
    cfg.servers.clear();

    match servers_val {
        Value::Table(tbl) => {
            if let Some(try_val) = tbl.get("try") {
                cfg.routing.try_servers = parse_as::<Vec<String>>(try_val, "servers.try")?;
            }
            let restricted_list = if let Some(res_val) = tbl.get("restricted") {
                parse_as::<Vec<String>>(res_val, "servers.restricted")?
            } else {
                Vec::new()
            };

            for (name, entry) in tbl {
                if name == "try" || name == "restricted" {
                    continue;
                }
                let server = match entry {
                    Value::String(addr) => ServerConfig::new(addr.clone()),
                    Value::Table(_) => parse_as::<ServerConfig>(entry, &format!("servers.{name}"))?,
                    _ => {
                        return Err(ConfigError::ValidationError(format!(
                            "Server '{name}' must be a \"host:port\" string or table"
                        )));
                    }
                };
                cfg.servers.insert(name.clone(), server);
            }

            for r_name in restricted_list {
                let Some(srv) = cfg.servers.get_mut(&r_name) else {
                    return Err(ConfigError::ValidationError(format!(
                        "servers.restricted references unknown server '{r_name}'"
                    )));
                };
                srv.restricted = true;
            }
        }
        Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                let Value::Table(item_tbl) = item else {
                    return Err(ConfigError::ValidationError(format!(
                        "servers[{idx}] must be a table"
                    )));
                };
                let Some(name_val) = item_tbl.get("name") else {
                    return Err(ConfigError::ValidationError(format!(
                        "servers[{idx}] is missing 'name'"
                    )));
                };
                let name = parse_as::<String>(name_val, &format!("servers[{idx}].name"))?;
                let server = parse_as::<ServerConfig>(item, &format!("servers.{name}"))?;
                cfg.servers.insert(name, server);
            }
        }
        _ => {
            return Err(ConfigError::ValidationError(
                "[servers] must be a TOML table".to_string(),
            ));
        }
    }
    Ok(())
}

pub(super) fn parse_forced_hosts_section(
    root: &TomlMap,
    cfg: &mut ProxyConfig,
) -> Result<(), ConfigError> {
    if let Some(val) = first_val(root, &["forced-hosts", "forced_hosts"]) {
        cfg.routing.forced_hosts =
            parse_as::<HashMap<String, ForcedHostTarget>>(val, "forced-hosts")?;
        return Ok(());
    }
    if let Some(Value::Table(routing)) = root.get("routing") {
        if let Some(val) = first_val(routing, &["forced_hosts", "forced-hosts"]) {
            cfg.routing.forced_hosts =
                parse_as::<HashMap<String, ForcedHostTarget>>(val, "routing.forced_hosts")?;
        }
    }
    Ok(())
}
