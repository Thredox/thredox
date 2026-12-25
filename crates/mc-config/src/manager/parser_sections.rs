use super::{apply_field, first_val, parse_as, parse_compression_level, parse_ms_to_secs, TomlMap};
use crate::error::ConfigError;
use crate::schema::ProxyConfig;
use toml::Value;

pub(super) fn parse_advanced_section(
    root: &TomlMap,
    cfg: &mut ProxyConfig,
) -> Result<(), ConfigError> {
    let Some(Value::Table(adv)) = root.get("advanced") else {
        return Ok(());
    };
    apply_advanced_entries(adv, cfg)
}

pub(super) fn apply_advanced_entries(
    tbl: &TomlMap,
    cfg: &mut ProxyConfig,
) -> Result<(), ConfigError> {
    apply_field(
        tbl,
        &["compression-threshold", "compression_threshold"],
        "advanced.compression-threshold",
        &mut cfg.compression.threshold,
    )?;
    if let Some(val) = first_val(tbl, &["compression-level", "compression_level"]) {
        cfg.compression.level = parse_compression_level(val, "advanced.compression-level")?;
    }
    apply_field(
        tbl,
        &[
            "login-ratelimit",
            "login_ratelimit",
            "login-ratelimit-ms",
            "login_ratelimit_ms",
        ],
        "advanced.login-ratelimit",
        &mut cfg.security.login_ratelimit_ms,
    )?;
    if let Some(val) = first_val(tbl, &["connection-timeout", "connection_timeout"]) {
        let ms = parse_as::<u64>(val, "advanced.connection-timeout")?;
        cfg.security.connection_timeout_secs =
            parse_ms_to_secs(ms, "advanced.connection-timeout", false)?;
    }
    apply_field(
        tbl,
        &["connection-timeout-secs", "connection_timeout_secs"],
        "advanced.connection-timeout-secs",
        &mut cfg.security.connection_timeout_secs,
    )?;
    if let Some(val) = first_val(tbl, &["read-timeout", "read_timeout"]) {
        let ms = parse_as::<u64>(val, "advanced.read-timeout")?;
        cfg.security.read_timeout_secs = parse_ms_to_secs(ms, "advanced.read-timeout", true)?;
    }
    apply_field(
        tbl,
        &["read-timeout-secs", "read_timeout_secs"],
        "advanced.read-timeout-secs",
        &mut cfg.security.read_timeout_secs,
    )?;
    apply_field(
        tbl,
        &["haproxy-protocol", "haproxy_protocol"],
        "haproxy-protocol",
        &mut cfg.haproxy_protocol,
    )?;
    apply_field(
        tbl,
        &[
            "haproxy-trusted-proxies",
            "haproxy_trusted_proxies",
            "trusted-proxies",
            "trusted_proxies",
        ],
        "advanced.haproxy-trusted-proxies",
        &mut cfg.haproxy_trusted_proxies,
    )?;
    apply_field(
        tbl,
        &["tcp-fast-open", "tcp_fast_open"],
        "tcp-fast-open",
        &mut cfg.tcp_fast_open,
    )?;
    apply_field(
        tbl,
        &[
            "bungee-plugin-message-channel",
            "bungee_plugin_message_channel",
        ],
        "bungee-plugin-message-channel",
        &mut cfg.bungee_plugin_message_channel,
    )?;
    apply_field(
        tbl,
        &["show-ping-requests", "show_ping_requests"],
        "show-ping-requests",
        &mut cfg.show_ping_requests,
    )?;
    apply_field(
        tbl,
        &[
            "failover-on-unexpected-server-disconnect",
            "failover_on_unexpected_server_disconnect",
        ],
        "failover-on-unexpected-server-disconnect",
        &mut cfg.failover_on_unexpected_server_disconnect,
    )?;
    apply_field(
        tbl,
        &["announce-proxy-commands", "announce_proxy_commands"],
        "announce-proxy-commands",
        &mut cfg.announce_proxy_commands,
    )?;
    apply_field(
        tbl,
        &["log-command-executions", "log_command_executions"],
        "log-command-executions",
        &mut cfg.log_command_executions,
    )?;
    apply_field(
        tbl,
        &["log-player-connections", "log_player_connections"],
        "log-player-connections",
        &mut cfg.log_player_connections,
    )?;
    apply_field(
        tbl,
        &["accepts-transfers", "accepts_transfers"],
        "accepts-transfers",
        &mut cfg.accepts_transfers,
    )?;
    apply_field(
        tbl,
        &["enable-reuse-port", "enable_reuse_port"],
        "enable-reuse-port",
        &mut cfg.enable_reuse_port,
    )?;
    apply_field(
        tbl,
        &[
            "command-rate-limit",
            "command_rate_limit",
            "command-rate-limit-ms",
            "command_rate_limit_ms",
        ],
        "command-rate-limit",
        &mut cfg.commands.command_rate_limit_ms,
    )?;
    apply_field(
        tbl,
        &[
            "forward-commands-if-rate-limited",
            "forward_commands_if_rate_limited",
        ],
        "forward-commands-if-rate-limited",
        &mut cfg.commands.forward_commands_if_rate_limited,
    )?;
    apply_field(
        tbl,
        &[
            "kick-after-rate-limited-commands",
            "kick_after_rate_limited_commands",
        ],
        "kick-after-rate-limited-commands",
        &mut cfg.commands.kick_after_rate_limited_commands,
    )?;
    apply_field(
        tbl,
        &[
            "tab-complete-rate-limit",
            "tab_complete_rate_limit",
            "tab-complete-rate-limit-ms",
            "tab_complete_rate_limit_ms",
        ],
        "tab-complete-rate-limit",
        &mut cfg.commands.tab_complete_rate_limit_ms,
    )?;
    apply_field(
        tbl,
        &[
            "kick-after-rate-limited-tab-completes",
            "kick_after_rate_limited_tab_completes",
        ],
        "kick-after-rate-limited-tab-completes",
        &mut cfg.commands.kick_after_rate_limited_tab_completes,
    )?;
    apply_field(
        tbl,
        &["configuration-switch-mode", "configuration_switch_mode"],
        "configuration-switch-mode",
        &mut cfg.routing.configuration_switch_mode,
    )?;
    apply_field(
        tbl,
        &["load-balancing", "load_balancing"],
        "load-balancing",
        &mut cfg.routing.load_balancing,
    )?;
    apply_field(
        tbl,
        &["fallback-enabled", "fallback_enabled"],
        "fallback-enabled",
        &mut cfg.routing.fallback_enabled,
    )?;
    apply_field(
        tbl,
        &["signed-chat-policy", "signed_chat_policy"],
        "signed-chat-policy",
        &mut cfg.signed_chat_policy,
    )?;
    Ok(())
}

pub(super) fn parse_runtime_sections(
    root: &TomlMap,
    cfg: &mut ProxyConfig,
) -> Result<(), ConfigError> {
    if let Some(val) = root.get("query") {
        cfg.query = parse_as(val, "query")?;
    }
    if let Some(val) = root.get("logging") {
        cfg.logging = parse_as(val, "logging")?;
    }
    if let Some(val) = root.get("metrics") {
        cfg.metrics = parse_as(val, "metrics")?;
    }
    if let Some(val) = root.get("permissions") {
        cfg.permissions = parse_as(val, "permissions")?;
    }
    if let Some(val) = root.get("plugins") {
        cfg.plugins = parse_as(val, "plugins")?;
    }
    if let Some(Value::Table(sec)) = root.get("security") {
        apply_field(
            sec,
            &["max-connections-per-ip", "max_connections_per_ip"],
            "security.max-connections-per-ip",
            &mut cfg.security.max_connections_per_ip,
        )?;
        apply_field(
            sec,
            &["rate-limit-per-second", "rate_limit_per_second"],
            "security.rate-limit-per-second",
            &mut cfg.security.rate_limit_per_second,
        )?;
        apply_field(
            sec,
            &["rate-limit-burst", "rate_limit_burst"],
            "security.rate-limit-burst",
            &mut cfg.security.rate_limit_burst,
        )?;
        apply_field(
            sec,
            &["handshake-timeout-secs", "handshake_timeout_secs"],
            "security.handshake-timeout-secs",
            &mut cfg.security.handshake_timeout_secs,
        )?;
        apply_field(
            sec,
            &["login-timeout-secs", "login_timeout_secs"],
            "security.login-timeout-secs",
            &mut cfg.security.login_timeout_secs,
        )?;
        apply_field(
            sec,
            &["connection-timeout-secs", "connection_timeout_secs"],
            "security.connection-timeout-secs",
            &mut cfg.security.connection_timeout_secs,
        )?;
        apply_field(
            sec,
            &["read-timeout-secs", "read_timeout_secs"],
            "security.read-timeout-secs",
            &mut cfg.security.read_timeout_secs,
        )?;
        apply_field(
            sec,
            &["max-packet-size", "max_packet_size"],
            "security.max-packet-size",
            &mut cfg.security.max_packet_size,
        )?;
        apply_field(
            sec,
            &["max-decompressed-size", "max_decompressed_size"],
            "security.max-decompressed-size",
            &mut cfg.security.max_decompressed_size,
        )?;
        apply_field(
            sec,
            &["login-ratelimit-ms", "login_ratelimit_ms"],
            "security.login-ratelimit-ms",
            &mut cfg.security.login_ratelimit_ms,
        )?;
    }
    if let Some(Value::Table(pl)) = first_val(root, &["packet-limiter", "packet_limiter"]) {
        apply_field(
            pl,
            &["interval", "interval-secs", "interval_secs"],
            "packet-limiter.interval",
            &mut cfg.packet_limiter.interval_secs,
        )?;
        apply_field(
            pl,
            &["packets-per-second", "max-pps", "max_pps"],
            "packet-limiter.packets-per-second",
            &mut cfg.packet_limiter.max_pps,
        )?;
        apply_field(
            pl,
            &["bytes-per-second", "max-bps", "max_bps"],
            "packet-limiter.bytes-per-second",
            &mut cfg.packet_limiter.max_bps,
        )?;
        apply_field(
            pl,
            &[
                "decompressed-bytes-per-second",
                "max-decompressed-bps",
                "max_decompressed_bps",
            ],
            "packet-limiter.decompressed-bytes-per-second",
            &mut cfg.packet_limiter.max_decompressed_bps,
        )?;
    }
    if let Some(Value::Table(cmds)) = root.get("commands") {
        apply_field(
            cmds,
            &["aliases"],
            "commands.aliases",
            &mut cfg.commands.aliases,
        )?;
        apply_field(
            cmds,
            &[
                "command_rate_limit_ms",
                "command-rate-limit",
                "command_rate_limit",
            ],
            "commands.command_rate_limit_ms",
            &mut cfg.commands.command_rate_limit_ms,
        )?;
        apply_field(
            cmds,
            &[
                "forward_commands_if_rate_limited",
                "forward-commands-if-rate-limited",
            ],
            "commands.forward_commands_if_rate_limited",
            &mut cfg.commands.forward_commands_if_rate_limited,
        )?;
        apply_field(
            cmds,
            &[
                "kick_after_rate_limited_commands",
                "kick-after-rate-limited-commands",
            ],
            "commands.kick_after_rate_limited_commands",
            &mut cfg.commands.kick_after_rate_limited_commands,
        )?;
        apply_field(
            cmds,
            &[
                "tab_complete_rate_limit_ms",
                "tab-complete-rate-limit",
                "tab_complete_rate_limit",
            ],
            "commands.tab_complete_rate_limit_ms",
            &mut cfg.commands.tab_complete_rate_limit_ms,
        )?;
        apply_field(
            cmds,
            &[
                "kick_after_rate_limited_tab_completes",
                "kick-after-rate-limited-tab-completes",
            ],
            "commands.kick_after_rate_limited_tab_completes",
            &mut cfg.commands.kick_after_rate_limited_tab_completes,
        )?;
    }
    if let Some(val) = first_val(root, &["command-aliases", "command_aliases"]) {
        cfg.commands.aliases = parse_as(val, "command-aliases")?;
    }
    Ok(())
}
