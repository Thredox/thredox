use mc_config::{ConfigError, ConfigManager, ForwardingMode, ProxyConfig, ServerConfig};
use std::fs;
use tempfile::NamedTempFile;

#[test]
fn test_default_config_validity_and_roundtrip() {
    let config = ProxyConfig::default();
    config.validate().expect("default config should be valid");

    let toml_str = ConfigManager::to_toml_string(&config).expect("serialize to toml");
    let parsed = ConfigManager::parse_str(&toml_str).expect("deserialize from toml");
    assert_eq!(config, parsed);
}

#[test]
fn test_validation_empty_bind_address() {
    let config = ProxyConfig {
        bind_address: "".to_string(),
        ..Default::default()
    };
    assert!(matches!(
        config.validate(),
        Err(ConfigError::ValidationError(msg)) if msg.contains("bind_address")
    ));
}

#[test]
fn test_validation_modern_secret_required() {
    let config = ProxyConfig {
        forwarding: mc_config::ForwardingConfig {
            mode: ForwardingMode::Modern,
            secret: "   ".to_string(),
            secret_file: None,
        },
        ..Default::default()
    };
    assert!(matches!(
        config.validate(),
        Err(ConfigError::ValidationError(msg)) if msg.contains("forwarding.secret")
    ));
}

#[test]
fn test_validation_unknown_try_server() {
    let config = ProxyConfig {
        routing: mc_config::RoutingConfig {
            try_servers: vec!["non_existent_server".to_string()],
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(matches!(
        config.validate(),
        Err(ConfigError::ValidationError(msg)) if msg.contains("references unknown server 'non_existent_server'")
    ));
}

#[test]
fn test_validation_unknown_forced_host_target() {
    let mut forced_hosts = std::collections::HashMap::new();
    forced_hosts.insert("pvp.net".to_string(), "pvp_ghost".to_string().into());
    let config = ProxyConfig {
        routing: mc_config::RoutingConfig {
            forced_hosts,
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(matches!(
        config.validate(),
        Err(ConfigError::ValidationError(msg)) if msg.contains("references unknown server 'pvp_ghost'")
    ));
}

#[test]
fn test_validation_compression_and_security_limits() {
    let config = ProxyConfig {
        compression: mc_config::CompressionConfig {
            threshold: -5,
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(matches!(
        config.validate(),
        Err(ConfigError::ValidationError(msg)) if msg.contains("compression.threshold")
    ));

    let config = ProxyConfig {
        compression: mc_config::CompressionConfig {
            level: 10,
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(matches!(
        config.validate(),
        Err(ConfigError::ValidationError(msg)) if msg.contains("compression.level")
    ));

    let default_sec = mc_config::SecurityConfig::default();
    let config = ProxyConfig {
        security: mc_config::SecurityConfig {
            max_decompressed_size: default_sec.max_packet_size - 1,
            ..default_sec
        },
        ..Default::default()
    };
    assert!(matches!(
        config.validate(),
        Err(ConfigError::ValidationError(msg)) if msg.contains("security.max_decompressed_size")
    ));
}

#[test]
fn test_config_hot_reload_lifecycle() {
    let status = mc_config::StatusConfig {
        motd: "Original MOTD".to_string(),
        ..Default::default()
    };
    let initial_config = ProxyConfig {
        status,
        ..Default::default()
    };

    let temp_file = NamedTempFile::new().expect("create temp file");
    let temp_path = temp_file.path();
    let initial_toml = ConfigManager::to_toml_string(&initial_config).expect("serialize");
    fs::write(temp_path, initial_toml).expect("write initial config");

    let manager = ConfigManager::load_from_file(temp_path).expect("load manager");
    assert_eq!(manager.get().status.motd, "Original MOTD");

    // 1. Hot reload valid config
    let mut updated_config = initial_config.clone();
    updated_config.status.motd = "Reloaded MOTD".to_string();
    updated_config.servers.insert(
        "minigames".to_string(),
        ServerConfig::new("127.0.0.1:25568"),
    );
    let updated_toml = ConfigManager::to_toml_string(&updated_config).expect("serialize updated");
    fs::write(temp_path, updated_toml).expect("write updated config");

    let reloaded = manager.reload().expect("reload config");
    assert_eq!(reloaded.status.motd, "Reloaded MOTD");
    assert_eq!(manager.get().status.motd, "Reloaded MOTD");
    assert!(manager.get().servers.contains_key("minigames"));

    // 2. Hot reload invalid config: must fail and retain previous valid state!
    fs::write(temp_path, "invalid toml syntax [[[").expect("write broken config");
    assert!(manager.reload().is_err());
    assert_eq!(manager.get().status.motd, "Reloaded MOTD");
}

#[test]
fn test_first_boot_generates_default_config_and_crypto_forwarding_secret_file() {
    use mc_config::bootstrap_workspace;

    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let config_path = temp_dir.path().join("proxy.toml");
    let secret_path = temp_dir.path().join("forwarding.secret");
    let plugins_dir = temp_dir.path().join("plugins");
    let logs_dir = temp_dir.path().join("logs");

    // 1. First boot in empty directory
    let res1 = bootstrap_workspace(&config_path).expect("first bootstrap");
    assert!(res1.created_config);
    assert!(res1.created_secret);
    assert!(config_path.is_file(), "proxy.toml must be generated");
    assert!(secret_path.is_file(), "forwarding.secret must be generated");
    assert!(plugins_dir.is_dir(), "plugins/ must be generated");
    assert!(logs_dir.is_dir(), "logs/ must be generated");

    let generated_secret = fs::read_to_string(&secret_path).expect("read generated secret");
    let trimmed_secret = generated_secret.trim();
    assert_eq!(
        trimmed_secret.len(),
        32,
        "generated forwarding.secret must be 32 bytes, got {}",
        trimmed_secret.len()
    );
    assert!(trimmed_secret.chars().all(|c| c.is_ascii_alphanumeric()));

    // Verify generated proxy.toml loads cleanly and preserves forwarding_secret_file
    let mgr = ConfigManager::load_from_file(&config_path).expect("load generated config");
    assert!(mgr.get().online_mode);
    assert_eq!(mgr.get().forwarding.mode, ForwardingMode::None);
    assert_eq!(mgr.get().forwarding.secret, trimmed_secret);
    assert_eq!(
        mgr.get().forwarding.secret_file.as_deref(),
        Some("forwarding.secret")
    );

    // 2. Second boot: existing forwarding.secret and proxy.toml must NEVER be overwritten!
    let custom_secret = "custom-existing-forwarding-secret-preserve-me\n";
    fs::write(&secret_path, custom_secret).expect("write custom secret");

    let res2 = bootstrap_workspace(&config_path).expect("second bootstrap");
    assert!(!res2.created_config);
    assert!(!res2.created_secret);
    assert_eq!(
        fs::read_to_string(&secret_path).expect("read preserved secret"),
        custom_secret
    );

    // Even if proxy.toml is deleted, existing forwarding.secret must NOT be overwritten
    fs::remove_file(&config_path).expect("remove proxy.toml");
    let res3 = bootstrap_workspace(&config_path).expect("third bootstrap");
    assert!(res3.created_config);
    assert!(!res3.created_secret);
    assert_eq!(
        fs::read_to_string(&secret_path).expect("read still preserved secret"),
        custom_secret
    );

    // Verify whitespace trimming when resolving forwarding.secret
    let mgr_trimmed =
        ConfigManager::load_from_file(&config_path).expect("load with trimmed secret");
    assert_eq!(
        mgr_trimmed.get().forwarding.secret,
        "custom-existing-forwarding-secret-preserve-me"
    );
}

#[test]
fn test_env_var_overrides_server_port_and_thredox_vars() {
    use mc_config::{bootstrap_workspace, ConfigOverrides, ConfigurationSwitchMode};
    use std::collections::HashMap;

    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let config_path = temp_dir.path().join("proxy.toml");
    bootstrap_workspace(&config_path).expect("bootstrap");

    let mut env_map: HashMap<&str, &str> = HashMap::new();
    env_map.insert("SERVER_PORT", "25599");
    env_map.insert("THREDOX_ONLINE_MODE", "true");
    env_map.insert("THREDOX_HAPROXY_PROTOCOL", "true");
    env_map.insert("THREDOX_METRICS_PORT", "9191");
    env_map.insert("THREDOX_CONFIG_SWITCH_MODE", "in_play");
    env_map.insert("THREDOX_FORWARDING_MODE", "modern");
    env_map.insert("THREDOX_MOTD", "Custom Container MOTD");
    env_map.insert("THREDOX_MAX_PLAYERS", "2500");

    let overrides =
        ConfigOverrides::from_env_lookup(None, None, |k| env_map.get(k).map(|v| (*v).to_string()))
            .expect("parse env overrides");

    let mgr = ConfigManager::load_from_file_with_overrides(&config_path, overrides)
        .expect("load with overrides");
    let cfg = mgr.get();

    assert_eq!(cfg.bind_address, "0.0.0.0:25599");
    assert!(cfg.online_mode);
    assert!(cfg.haproxy_protocol);
    assert_eq!(cfg.metrics.bind_address, "0.0.0.0:9191");
    assert_eq!(
        cfg.routing.configuration_switch_mode,
        ConfigurationSwitchMode::InPlay
    );
    assert_eq!(cfg.forwarding.mode, ForwardingMode::Modern);
    assert_eq!(cfg.status.motd, "Custom Container MOTD");
    assert_eq!(cfg.status.max_players, 2500);

    // Hot-reload must re-apply env overrides so Wings port allocation is preserved
    let reloaded = mgr.reload().expect("reload preserves overrides");
    assert_eq!(reloaded.bind_address, "0.0.0.0:25599");
    assert!(reloaded.online_mode);
    assert_eq!(reloaded.metrics.bind_address, "0.0.0.0:9191");

    // Verify THREDOX_IGNORE_SERVER_PORT=true preserves proxy.toml bind_address
    let mut env_ignore: HashMap<&str, &str> = HashMap::new();
    env_ignore.insert("SERVER_PORT", "25599");
    env_ignore.insert("THREDOX_IGNORE_SERVER_PORT", "true");
    let overrides_ignored = ConfigOverrides::from_env_lookup(None, None, |k| {
        env_ignore.get(k).map(|v| (*v).to_string())
    })
    .expect("parse ignore overrides");

    let mgr_ignored = ConfigManager::load_from_file_with_overrides(&config_path, overrides_ignored)
        .expect("load with ignored SERVER_PORT");
    assert_eq!(mgr_ignored.get().bind_address, "0.0.0.0:25565");
}

#[test]
fn test_env_overrides_i18n_and_console_color() {
    use mc_config::{bootstrap_workspace, ConfigOverrides, ConsoleColorMode};
    use std::collections::HashMap;

    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let config_path = temp_dir.path().join("proxy.toml");
    bootstrap_workspace(&config_path).expect("bootstrap");
    assert!(temp_dir.path().join("lang").is_dir());

    let mut env_map: HashMap<&str, &str> = HashMap::new();
    env_map.insert("THREDOX_LOCALE", "tr");
    env_map.insert("THREDOX_USE_CLIENT_LOCALE", "false");
    env_map.insert("THREDOX_CONSOLE_COLOR", "always");

    let overrides =
        ConfigOverrides::from_env_lookup(None, None, |k| env_map.get(k).map(|v| (*v).to_string()))
            .expect("parse i18n env overrides");

    let mgr = ConfigManager::load_from_file_with_overrides(&config_path, overrides)
        .expect("load with i18n overrides");
    let cfg = mgr.get();

    assert_eq!(cfg.i18n.default_locale, "tr");
    assert!(!cfg.i18n.use_client_locale);
    assert_eq!(cfg.i18n.lang_dir, "lang");
    assert_eq!(cfg.console_color, ConsoleColorMode::Always);
}

#[test]
fn test_env_override_sessionserver_url() {
    use mc_config::{bootstrap_workspace, ConfigOverrides};
    use std::collections::HashMap;

    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let config_path = temp_dir.path().join("proxy.toml");
    bootstrap_workspace(&config_path).expect("bootstrap");

    let mut env_map: HashMap<&str, &str> = HashMap::new();
    env_map.insert(
        "THREDOX_SESSIONSERVER_URL",
        "  http://127.0.0.1:18080/session/minecraft/hasJoined  ",
    );

    let overrides =
        ConfigOverrides::from_env_lookup(None, None, |k| env_map.get(k).map(|v| (*v).to_string()))
            .expect("parse sessionserver env override");
    let mgr = ConfigManager::load_from_file_with_overrides(&config_path, overrides)
        .expect("load with sessionserver override");

    assert_eq!(
        mgr.get().sessionserver_url.as_deref(),
        Some("http://127.0.0.1:18080/session/minecraft/hasJoined")
    );
}

#[test]
fn test_root_proxy_toml_and_default_template_parse_and_validate() {
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    let root_toml = fs::read_to_string(repo_root.join("proxy.toml")).expect("read root proxy.toml");

    let tmp_dir = tempfile::tempdir().expect("tempdir");
    let root_copy = tmp_dir.path().join("proxy.toml");
    fs::write(&root_copy, &root_toml).expect("write root proxy.toml copy");
    let boot = mc_config::bootstrap_workspace(&root_copy).expect("bootstrap root copy");
    assert!(boot.created_secret);

    let root_mgr = ConfigManager::load_from_file(&root_copy).expect("load root proxy.toml");
    let root_cfg = root_mgr.get();
    assert_eq!(root_cfg.config_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(root_cfg.bind_address, "0.0.0.0:25565");
    assert_eq!(root_cfg.status.motd, "<#09add3>A Thredox Server");
    assert_eq!(root_cfg.status.max_players, 500);
    assert!(root_cfg.online_mode);
    assert!(root_cfg.force_key_authentication);
    assert_eq!(root_cfg.forwarding.mode, ForwardingMode::None);
    assert_eq!(root_cfg.i18n.default_locale, "en_us");
    assert!(root_cfg.i18n.use_client_locale);
    assert_eq!(root_cfg.compression.threshold, 256);
    assert_eq!(root_cfg.compression.level, 6);
    assert_eq!(root_cfg.security.connection_timeout_secs, 5);
    assert_eq!(root_cfg.security.read_timeout_secs, 30);
    assert_eq!(root_cfg.security.login_ratelimit_ms, 3000);
    assert_eq!(root_cfg.commands.command_rate_limit_ms, 50);
    assert_eq!(root_cfg.commands.tab_complete_rate_limit_ms, 10);
    assert!(root_cfg.commands.forward_commands_if_rate_limited);
    assert_eq!(root_cfg.commands.kick_after_rate_limited_commands, 0);
    assert_eq!(root_cfg.commands.kick_after_rate_limited_tab_completes, 0);
    assert!(root_cfg.bungee_plugin_message_channel);
    assert!(!root_cfg.announce_forge);
    assert!(!root_cfg.sample_players_in_ping);
    assert!(!root_cfg.accepts_transfers);
    assert!(root_cfg.failover_on_unexpected_server_disconnect);
    assert!(!root_cfg.tcp_fast_open);
    assert_eq!(root_cfg.query.map, "Thredox");
    assert!(!root_cfg.query.show_plugins);
    assert_eq!(root_cfg.logging.level, "info");
    assert_eq!(root_cfg.logging.directory, "logs");
    assert_eq!(root_cfg.logging.max_file_size_mb, 20);
    assert_eq!(root_cfg.logging.max_archived_files, 30);
    assert!(root_cfg.logging.compress_archives);
    assert_eq!(root_cfg.plugins.directory, "plugins");

    // Also verify default_proxy_toml_template() covers all documented top-level & section keys
    let template_dir = tempfile::tempdir().expect("template tempdir");
    let template_path = template_dir.path().join("proxy.toml");
    mc_config::bootstrap_workspace(&template_path).expect("bootstrap template");
    let tmpl_mgr = ConfigManager::load_from_file(&template_path).expect("load template");
    assert_eq!(tmpl_mgr.get().compression.threshold, 256);
    assert_eq!(tmpl_mgr.get().compression.level, 6);
    assert_eq!(tmpl_mgr.get().commands.command_rate_limit_ms, 50);
    assert_eq!(tmpl_mgr.get().logging.max_file_size_mb, 20);
    assert_eq!(tmpl_mgr.get().i18n.default_locale, "en_us");
}

#[test]
fn test_config_version_tracks_the_crate_version() {
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    let expected = format!("config-version = \"{}\"", env!("CARGO_PKG_VERSION"));

    // The generated template reports the version of the running Thredox.
    assert_eq!(
        ProxyConfig::default().config_version,
        env!("CARGO_PKG_VERSION")
    );

    // The shipped example configs are kept on the same version.
    for rel in ["proxy.toml", "deploy/proxy.production.toml"] {
        let text =
            fs::read_to_string(repo_root.join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"));
        assert!(text.contains(&expected), "{rel} should contain {expected}");
    }

    // A file written by another build still loads; the value is informational only.
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let config_path = temp_dir.path().join("proxy.toml");
    mc_config::bootstrap_workspace(&config_path).expect("bootstrap");
    let older =
        mc_config::default_proxy_toml_template().replace(&expected, "config-version = \"2.0\"");
    fs::write(&config_path, older).expect("write older config");
    let mgr = ConfigManager::load_from_file(&config_path).expect("load older config");
    assert_eq!(mgr.get().config_version, "2.0");
}

#[test]
fn test_streamlined_servers_forced_hosts_advanced_query_logging_and_secret() {
    use mc_config::{ConfigurationSwitchMode, LoadBalancingMode, SignedChatPolicyMode};

    let tmp_dir = tempfile::tempdir().expect("tempdir");
    let secret_path = tmp_dir.path().join("custom.secret");
    fs::write(&secret_path, "super-secret-32-byte-value-here!\n").expect("write secret");

    let cfg_path = tmp_dir.path().join("proxy.toml");
    let toml_content = r#"
config-version = "0.1.0"
bind = "127.0.0.1:25599"
motd = "<green>Custom MOTD</green>"
show-max-players = 250
online-mode = false
force-key-authentication = false
prevent-client-proxy-connections = true
player-info-forwarding-mode = "modern"
forwarding-secret-file = "custom.secret"
announce-forge = true
kick-existing-players = true
ping-passthrough = "ALL"
sample-players-in-ping = true
enable-player-address-logging = false
default-language = "tr_tr"
use-client-locale = false

[servers]
lobby = "127.0.0.1:25569"
survival = "127.0.0.1:25567"
staff = { address = "127.0.0.1:25570", restricted = true }
vip = "127.0.0.1:25571"
try = ["lobby", "survival"]
restricted = ["vip"]

[forced-hosts]
"play.example.com" = ["lobby", "survival"]
"vip.example.com" = "vip"

[advanced]
compression-threshold = 512
compression-level = -1
login-ratelimit = 1500
connection-timeout = 8000
read-timeout = 45000
haproxy-protocol = true
tcp-fast-open = true
bungee-plugin-message-channel = false
show-ping-requests = true
failover-on-unexpected-server-disconnect = false
announce-proxy-commands = false
log-command-executions = true
log-player-connections = false
accepts-transfers = true
enable-reuse-port = true
command-rate-limit = 120
forward-commands-if-rate-limited = false
kick-after-rate-limited-commands = 5
tab-complete-rate-limit = 25
kick-after-rate-limited-tab-completes = 8
configuration-switch-mode = "in_play"
load-balancing = "least-connections"
fallback-enabled = false
signed-chat-policy = "disconnect"

[query]
enabled = true
port = 25588
map = "CustomMap"
show-plugins = true

[logging]
level = "debug"
directory = "custom_logs"
max-file-size-mb = 50
max-archived-files = 14
compress-archives = false

[metrics]
enabled = false
bind = "127.0.0.1:9191"

[permissions]
admin-users = ["OperatorOne"]
default-permissions = ["thredox.command.server"]

[plugins]
directory = "custom_plugins"
"#;
    fs::write(&cfg_path, toml_content).expect("write proxy.toml");

    let mgr = ConfigManager::load_from_file(&cfg_path).expect("load streamlined config");
    let cfg = mgr.get();

    assert_eq!(cfg.bind_address, "127.0.0.1:25599");
    assert_eq!(cfg.status.motd, "<green>Custom MOTD</green>");
    assert_eq!(cfg.status.max_players, 250);
    assert!(!cfg.online_mode);
    assert!(!cfg.force_key_authentication);
    assert!(cfg.prevent_client_proxy_connections);
    assert_eq!(cfg.forwarding.mode, ForwardingMode::Modern);
    assert_eq!(cfg.forwarding.secret, "super-secret-32-byte-value-here!");
    assert!(cfg.announce_forge);
    assert!(cfg.kick_existing_players);
    assert!(cfg.ping_passthrough.pass_description());
    assert!(cfg.ping_passthrough.pass_modinfo());
    assert!(cfg.sample_players_in_ping);
    assert!(!cfg.enable_player_address_logging);
    assert_eq!(cfg.i18n.default_locale, "tr_tr");
    assert!(!cfg.i18n.use_client_locale);

    assert_eq!(cfg.servers.len(), 4);
    assert!(!cfg.servers["lobby"].restricted);
    assert!(cfg.servers["staff"].restricted);
    assert!(cfg.servers["vip"].restricted);
    assert_eq!(cfg.routing.try_servers, vec!["lobby", "survival"]);
    assert_eq!(
        cfg.routing.forced_hosts["play.example.com"].to_targets(),
        vec!["lobby", "survival"]
    );
    assert_eq!(
        cfg.routing.forced_hosts["vip.example.com"].to_targets(),
        vec!["vip"]
    );

    assert_eq!(cfg.compression.threshold, 512);
    assert_eq!(cfg.compression.level, 6);
    assert_eq!(cfg.security.login_ratelimit_ms, 1500);
    assert_eq!(cfg.security.connection_timeout_secs, 8);
    assert_eq!(cfg.security.read_timeout_secs, 45);
    assert!(cfg.haproxy_protocol);
    assert!(cfg.tcp_fast_open);
    assert!(!cfg.bungee_plugin_message_channel);
    assert!(cfg.show_ping_requests);
    assert!(!cfg.failover_on_unexpected_server_disconnect);
    assert!(!cfg.announce_proxy_commands);
    assert!(cfg.log_command_executions);
    assert!(!cfg.log_player_connections);
    assert!(cfg.accepts_transfers);
    assert!(cfg.enable_reuse_port);
    assert_eq!(cfg.commands.command_rate_limit_ms, 120);
    assert!(!cfg.commands.forward_commands_if_rate_limited);
    assert_eq!(cfg.commands.kick_after_rate_limited_commands, 5);
    assert_eq!(cfg.commands.tab_complete_rate_limit_ms, 25);
    assert_eq!(cfg.commands.kick_after_rate_limited_tab_completes, 8);
    assert_eq!(
        cfg.routing.configuration_switch_mode,
        ConfigurationSwitchMode::InPlay
    );
    assert_eq!(
        cfg.routing.load_balancing,
        LoadBalancingMode::LeastConnections
    );
    assert!(!cfg.routing.fallback_enabled);
    assert_eq!(cfg.signed_chat_policy, SignedChatPolicyMode::Disconnect);

    assert!(cfg.query.enabled);
    assert_eq!(cfg.query.port, 25588);
    assert_eq!(cfg.query.map, "CustomMap");
    assert!(cfg.query.show_plugins);

    assert_eq!(cfg.logging.level, "debug");
    assert_eq!(cfg.logging.directory, "custom_logs");
    assert_eq!(cfg.logging.max_file_size_mb, 50);
    assert_eq!(cfg.logging.max_archived_files, 14);
    assert!(!cfg.logging.compress_archives);

    assert!(!cfg.metrics.enabled);
    assert_eq!(cfg.metrics.bind_address, "127.0.0.1:9191");
    assert_eq!(cfg.permissions.admin_users, vec!["OperatorOne"]);
    assert_eq!(cfg.plugins.directory, "custom_plugins");
}

#[test]
fn test_legacy_proxy_toml_compatibility_and_new_env_overrides() {
    use mc_config::ConfigOverrides;
    use std::collections::HashMap;

    let legacy_toml = r#"
bind_address = "0.0.0.0:25565"
online_mode = false
haproxy_protocol = true

[compression]
threshold = 128
level = 4

[forwarding]
mode = "modern"
secret = "legacy-inline-secret"

[servers.lobby]
address = "127.0.0.1:25566"
restricted = false

[servers.survival]
address = "127.0.0.1:25567"
restricted = true

[routing]
try_servers = ["lobby", "survival"]
load_balancing = "least-connections"

[routing.forced_hosts]
"legacy.example.com" = "survival"

[status]
motd = "Legacy MOTD"
max_players = 777
version_name = "1.20.4"
protocol_version = 765

[i18n]
default_locale = "de_de"
use_client_locale = true
lang_dir = "lang"
"#;

    let legacy_cfg = ConfigManager::parse_str(legacy_toml).expect("legacy schema must parse");
    assert_eq!(legacy_cfg.bind_address, "0.0.0.0:25565");
    assert!(!legacy_cfg.online_mode);
    assert!(legacy_cfg.haproxy_protocol);
    assert_eq!(legacy_cfg.compression.threshold, 128);
    assert_eq!(legacy_cfg.compression.level, 4);
    assert_eq!(legacy_cfg.forwarding.mode, ForwardingMode::Modern);
    assert_eq!(legacy_cfg.forwarding.secret, "legacy-inline-secret");
    assert!(legacy_cfg.servers["survival"].restricted);
    assert_eq!(legacy_cfg.status.motd, "Legacy MOTD");
    assert_eq!(legacy_cfg.status.max_players, 777);
    assert_eq!(legacy_cfg.i18n.default_locale, "de_de");

    // Verify new schema + THREDOX_DEFAULT_LANGUAGE / THREDOX_FORCE_DEFAULT_LANGUAGE overrides
    let tmp_dir = tempfile::tempdir().expect("tempdir");
    let cfg_path = tmp_dir.path().join("proxy.toml");
    mc_config::bootstrap_workspace(&cfg_path).expect("bootstrap");

    let mut env_map: HashMap<&str, &str> = HashMap::new();
    env_map.insert("THREDOX_DEFAULT_LANGUAGE", "de_de");
    env_map.insert("THREDOX_FORCE_DEFAULT_LANGUAGE", "true");
    let overrides =
        ConfigOverrides::from_env_lookup(None, None, |k| env_map.get(k).map(|v| (*v).to_string()))
            .expect("parse overrides");

    let mgr = ConfigManager::load_from_file_with_overrides(&cfg_path, overrides)
        .expect("load with overrides");
    assert_eq!(mgr.get().i18n.default_locale, "de_de");
    assert!(!mgr.get().i18n.use_client_locale);
}

#[test]
fn test_haproxy_trusted_proxies_cidr_parsing_and_validation() {
    use mc_config::IpCidr;

    let toml_valid = r#"
bind = "0.0.0.0:25565"
online-mode = false

[servers]
lobby = "127.0.0.1:25566"
try = ["lobby"]

[advanced]
haproxy-protocol = true
haproxy-trusted-proxies = ["127.0.0.1/32", "10.0.0.0/8", "172.16.0.0/12", "::1/128", "192.168.1.50"]
"#;
    let cfg = ConfigManager::parse_str(toml_valid).expect("valid CIDR list must parse");
    cfg.validate().expect("valid CIDR list must validate");
    assert_eq!(cfg.haproxy_trusted_proxies.len(), 5);

    let cidr_v4 = IpCidr::parse("10.0.0.0/8").expect("v4 cidr");
    assert!(cidr_v4.contains("10.12.34.56".parse().expect("ip")));
    assert!(!cidr_v4.contains("11.0.0.1".parse().expect("ip")));
    assert!(cidr_v4.contains("::ffff:10.0.0.5".parse().expect("mapped v6")));

    let cidr_v6 = IpCidr::parse("::1/128").expect("v6 cidr");
    assert!(cidr_v6.contains("::1".parse().expect("ip")));
    assert!(!cidr_v6.contains("::2".parse().expect("ip")));

    for bad_cidr in ["not-an-ip", "10.0.0.0/33", "2001:db8::/129", ""] {
        let bad_cfg = ProxyConfig {
            haproxy_trusted_proxies: vec![bad_cidr.to_string()],
            ..Default::default()
        };
        assert!(
            bad_cfg.validate().is_err(),
            "invalid CIDR '{bad_cidr}' must fail validation"
        );
    }
}

#[test]
fn test_inline_forwarding_secret_not_overwritten_by_default_secret_file() {
    let tmp_dir = tempfile::tempdir().expect("tempdir");
    let disk_secret_path = tmp_dir.path().join("forwarding.secret");
    fs::write(&disk_secret_path, "disk-secret-should-not-win\n").expect("write disk secret");

    // 1. Modern proxy.toml with explicit inline forwarding-secret and no forwarding-secret-file
    let cfg_path = tmp_dir.path().join("proxy.toml");
    let toml_with_mode = r#"
config-version = "0.1.0"
bind = "127.0.0.1:25565"
online-mode = false
player-info-forwarding-mode = "modern"
forwarding-secret = "inline-modern-secret-keep-me"

[servers]
lobby = "127.0.0.1:25566"
try = ["lobby"]
"#;
    fs::write(&cfg_path, toml_with_mode).expect("write proxy.toml");
    let mgr = ConfigManager::load_from_file(&cfg_path).expect("load inline secret config");
    assert_eq!(mgr.get().forwarding.mode, ForwardingMode::Modern);
    assert_eq!(mgr.get().forwarding.secret, "inline-modern-secret-keep-me");
    assert_eq!(mgr.get().forwarding.secret_file, None);

    // 2. Modern proxy.toml omitting player-info-forwarding-mode while providing inline forwarding-secret
    let toml_without_mode = r#"
config-version = "0.1.0"
bind = "127.0.0.1:25565"
online-mode = false
forwarding-secret = "inline-secret-no-mode"

[servers]
lobby = "127.0.0.1:25566"
try = ["lobby"]
"#;
    fs::write(&cfg_path, toml_without_mode).expect("write proxy.toml without mode");
    let mgr_no_mode = ConfigManager::load_from_file(&cfg_path).expect("load without mode");
    assert_eq!(mgr_no_mode.get().forwarding.mode, ForwardingMode::None);
    assert_eq!(mgr_no_mode.get().forwarding.secret, "inline-secret-no-mode");
    assert_eq!(mgr_no_mode.get().forwarding.secret_file, None);

    // 3. Empty inline forwarding-secret and no forwarding-secret-file falls back to forwarding.secret
    let toml_empty_inline = r#"
config-version = "0.1.0"
bind = "127.0.0.1:25565"
online-mode = false
player-info-forwarding-mode = "modern"
forwarding-secret = ""

[servers]
lobby = "127.0.0.1:25566"
try = ["lobby"]
"#;
    fs::write(&cfg_path, toml_empty_inline).expect("write empty inline");
    let mgr_fallback = ConfigManager::load_from_file(&cfg_path).expect("load fallback");
    assert_eq!(
        mgr_fallback.get().forwarding.secret,
        "disk-secret-should-not-win"
    );
    assert_eq!(
        mgr_fallback.get().forwarding.secret_file.as_deref(),
        Some("forwarding.secret")
    );
}

#[test]
fn test_read_timeout_zero_parses_as_zero_disabled() {
    let toml_raw = r#"
config-version = "0.1.0"
bind = "127.0.0.1:25565"
online-mode = false

[servers]
lobby = "127.0.0.1:25566"
try = ["lobby"]

[advanced]
read-timeout = 0
"#;
    let cfg = ConfigManager::parse_str(toml_raw).expect("parse read-timeout=0");
    assert_eq!(cfg.security.read_timeout_secs, 0);
}
