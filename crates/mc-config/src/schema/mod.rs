pub mod sections;

pub use sections::*;

use crate::error::ConfigError;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::IpAddr;

/// Parsed IPv4 or IPv6 CIDR range for trusted HAProxy peer validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpCidr {
    V4 { network: u32, mask: u32 },
    V6 { network: u128, mask: u128 },
}

impl IpCidr {
    /// Parses an IPv4/IPv6 CIDR string (or bare IP treated as `/32` or `/128`).
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("CIDR entry cannot be empty".to_string());
        }
        let (ip_str, prefix_opt) = match trimmed.split_once('/') {
            Some((ip, prefix)) => (ip.trim(), Some(prefix.trim())),
            None => (trimmed, None),
        };
        let ip: IpAddr = ip_str
            .parse()
            .map_err(|e| format!("invalid IP address '{ip_str}': {e}"))?;
        match ip {
            IpAddr::V4(v4) => {
                let prefix = match prefix_opt {
                    Some(p) => p
                        .parse::<u32>()
                        .map_err(|_| format!("invalid IPv4 prefix length '{p}'"))?,
                    None => 32,
                };
                if prefix > 32 {
                    return Err(format!("IPv4 prefix length {prefix} out of range 0..=32"));
                }
                let mask = if prefix == 0 {
                    0u32
                } else {
                    !0u32 << (32 - prefix)
                };
                Ok(Self::V4 {
                    network: u32::from(v4) & mask,
                    mask,
                })
            }
            IpAddr::V6(v6) => {
                let prefix = match prefix_opt {
                    Some(p) => p
                        .parse::<u32>()
                        .map_err(|_| format!("invalid IPv6 prefix length '{p}'"))?,
                    None => 128,
                };
                if prefix > 128 {
                    return Err(format!("IPv6 prefix length {prefix} out of range 0..=128"));
                }
                let mask = if prefix == 0 {
                    0u128
                } else {
                    !0u128 << (128 - prefix)
                };
                Ok(Self::V6 {
                    network: u128::from(v6) & mask,
                    mask,
                })
            }
        }
    }

    /// Returns `true` if `ip` belongs to this CIDR range (including IPv4-mapped IPv6 peers).
    pub fn contains(&self, ip: IpAddr) -> bool {
        match (*self, ip) {
            (Self::V4 { network, mask }, IpAddr::V4(v4)) => (u32::from(v4) & mask) == network,
            (Self::V6 { network, mask }, IpAddr::V6(v6)) => (u128::from(v6) & mask) == network,
            (Self::V4 { network, mask }, IpAddr::V6(v6)) => v6
                .to_ipv4_mapped()
                .is_some_and(|v4| (u32::from(v4) & mask) == network),
            _ => false,
        }
    }
}

pub(crate) fn default_true() -> bool {
    true
}

fn default_config_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Root proxy configuration schema mapping directly to `proxy.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyConfig {
    #[serde(default = "default_config_version", alias = "config-version")]
    pub config_version: String,
    pub bind_address: String,
    pub online_mode: bool,
    #[serde(default)]
    pub prevent_client_proxy_connections: bool,
    #[serde(default)]
    pub kick_existing_players: bool,
    pub compression: CompressionConfig,
    pub forwarding: ForwardingConfig,
    pub servers: HashMap<String, ServerConfig>,
    pub routing: RoutingConfig,
    pub security: SecurityConfig,
    pub metrics: MetricsConfig,
    pub status: StatusConfig,
    #[serde(default)]
    pub permissions: PermissionsConfig,
    #[serde(default)]
    pub haproxy_protocol: bool,
    #[serde(
        default,
        alias = "haproxy-trusted-proxies",
        alias = "trusted-proxies",
        alias = "trusted_proxies"
    )]
    pub haproxy_trusted_proxies: Vec<String>,
    #[serde(default)]
    pub ping_passthrough: PingPassthroughConfig,
    #[serde(default)]
    pub query: QueryConfig,
    #[serde(default)]
    pub packet_limiter: PacketLimiterConfig,
    #[serde(default)]
    pub accepts_transfers: bool,
    #[serde(default)]
    pub sample_players_in_ping: bool,
    #[serde(default = "default_true")]
    pub announce_proxy_commands: bool,
    #[serde(default)]
    pub log_command_executions: bool,
    #[serde(default = "default_true")]
    pub log_player_connections: bool,
    #[serde(default = "default_true")]
    pub bungee_plugin_message_channel: bool,
    #[serde(default = "default_true")]
    pub failover_on_unexpected_server_disconnect: bool,
    #[serde(default)]
    pub force_key_authentication: bool,
    #[serde(default)]
    pub announce_forge: bool,
    #[serde(default = "default_true")]
    pub enable_player_address_logging: bool,
    #[serde(default)]
    pub show_ping_requests: bool,
    #[serde(default)]
    pub tcp_fast_open: bool,
    #[serde(default)]
    pub enable_reuse_port: bool,
    #[serde(default)]
    pub commands: CommandsConfig,
    #[serde(default)]
    pub i18n: I18nConfig,
    #[serde(default)]
    pub logging: LoggingConfig,
    #[serde(default)]
    pub plugins: PluginsConfig,
    #[serde(default)]
    pub signed_chat_policy: SignedChatPolicyMode,
    #[serde(default)]
    pub console_color: ConsoleColorMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sessionserver_url: Option<String>,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        let mut servers = HashMap::new();
        servers.insert(
            "lobby".to_string(),
            ServerConfig {
                address: "127.0.0.1:25566".to_string(),
                restricted: false,
                forwarding_mode: None,
            },
        );
        servers.insert(
            "fallback".to_string(),
            ServerConfig {
                address: "127.0.0.1:25567".to_string(),
                restricted: false,
                forwarding_mode: None,
            },
        );

        Self {
            config_version: default_config_version(),
            bind_address: "0.0.0.0:25565".to_string(),
            online_mode: false,
            prevent_client_proxy_connections: false,
            kick_existing_players: false,
            compression: CompressionConfig::default(),
            forwarding: ForwardingConfig::default(),
            servers,
            routing: RoutingConfig::default(),
            security: SecurityConfig::default(),
            metrics: MetricsConfig::default(),
            status: StatusConfig::default(),
            permissions: PermissionsConfig::default(),
            haproxy_protocol: false,
            haproxy_trusted_proxies: Vec::new(),
            ping_passthrough: PingPassthroughConfig::default(),
            query: QueryConfig::default(),
            packet_limiter: PacketLimiterConfig::default(),
            accepts_transfers: false,
            sample_players_in_ping: false,
            announce_proxy_commands: true,
            log_command_executions: false,
            log_player_connections: true,
            bungee_plugin_message_channel: true,
            failover_on_unexpected_server_disconnect: true,
            force_key_authentication: false,
            announce_forge: false,
            enable_player_address_logging: true,
            show_ping_requests: false,
            tcp_fast_open: false,
            enable_reuse_port: false,
            commands: CommandsConfig::default(),
            i18n: I18nConfig::default(),
            logging: LoggingConfig::default(),
            plugins: PluginsConfig::default(),
            signed_chat_policy: SignedChatPolicyMode::default(),
            console_color: ConsoleColorMode::default(),
            sessionserver_url: None,
        }
    }
}

impl ProxyConfig {
    /// Validates all configuration parameters for semantic correctness and security invariants.
    pub fn validate(&self) -> Result<(), ConfigError> {
        self.validate_network_and_routing()?;
        self.validate_compression_and_security()?;
        self.validate_i18n_and_runtime()?;
        Ok(())
    }

    fn validate_network_and_routing(&self) -> Result<(), ConfigError> {
        if self.bind_address.is_empty() {
            return Err(ConfigError::ValidationError(
                "bind_address cannot be empty".to_string(),
            ));
        }

        if self.forwarding.mode == ForwardingMode::Modern
            && self.forwarding.secret.trim().is_empty()
        {
            return Err(ConfigError::ValidationError(
                "forwarding.secret cannot be empty when forwarding mode is 'modern'".to_string(),
            ));
        }

        if self.servers.is_empty() {
            return Err(ConfigError::ValidationError(
                "servers map must define at least one backend server".to_string(),
            ));
        }

        for (name, server) in &self.servers {
            if server.address.trim().is_empty() {
                return Err(ConfigError::ValidationError(format!(
                    "Server '{name}' address cannot be empty"
                )));
            }
        }

        if self.routing.try_servers.is_empty() {
            return Err(ConfigError::ValidationError(
                "routing.try_servers list must contain at least one server".to_string(),
            ));
        }

        for try_srv in &self.routing.try_servers {
            if !self.servers.contains_key(try_srv) {
                return Err(ConfigError::ValidationError(format!(
                    "routing.try_servers references unknown server '{try_srv}'"
                )));
            }
        }

        for (host, target_entry) in &self.routing.forced_hosts {
            for target in target_entry.to_targets() {
                if !self.servers.contains_key(&target) {
                    return Err(ConfigError::ValidationError(format!(
                        "routing.forced_hosts for host '{host}' references unknown server '{target}'"
                    )));
                }
            }
        }

        for entry in &self.haproxy_trusted_proxies {
            IpCidr::parse(entry).map_err(|reason| {
                ConfigError::ValidationError(format!(
                    "Invalid CIDR '{entry}' in haproxy_trusted_proxies: {reason}"
                ))
            })?;
        }

        Ok(())
    }

    fn validate_compression_and_security(&self) -> Result<(), ConfigError> {
        if self.compression.threshold < -1 {
            return Err(ConfigError::ValidationError(
                "compression.threshold must be >= -1 (-1 disables compression)".to_string(),
            ));
        }
        if self.compression.level > 9 {
            return Err(ConfigError::ValidationError(
                "compression.level must be between 0 and 9".to_string(),
            ));
        }

        if self.security.max_packet_size == 0 {
            return Err(ConfigError::ValidationError(
                "security.max_packet_size must be greater than 0".to_string(),
            ));
        }
        if self.security.max_decompressed_size < self.security.max_packet_size {
            return Err(ConfigError::ValidationError(
                "security.max_decompressed_size must be >= max_packet_size".to_string(),
            ));
        }
        if self.security.rate_limit_per_second == 0 || self.security.rate_limit_burst == 0 {
            return Err(ConfigError::ValidationError(
                "security rate limits must be greater than 0".to_string(),
            ));
        }
        if self.security.handshake_timeout_secs == 0
            || self.security.login_timeout_secs == 0
            || self.security.connection_timeout_secs == 0
        {
            return Err(ConfigError::ValidationError(
                "security timeouts must be greater than 0".to_string(),
            ));
        }

        Ok(())
    }

    fn validate_i18n_and_runtime(&self) -> Result<(), ConfigError> {
        if self.i18n.default_locale.trim().is_empty() {
            return Err(ConfigError::ValidationError(
                "i18n.default_locale cannot be empty".to_string(),
            ));
        }
        if self.i18n.lang_dir.trim().is_empty() {
            return Err(ConfigError::ValidationError(
                "i18n.lang_dir cannot be empty".to_string(),
            ));
        }
        if self.logging.directory.trim().is_empty() {
            return Err(ConfigError::ValidationError(
                "logging.directory cannot be empty".to_string(),
            ));
        }
        if self.logging.level.trim().is_empty() {
            return Err(ConfigError::ValidationError(
                "logging.level cannot be empty".to_string(),
            ));
        }
        if self.plugins.directory.trim().is_empty() {
            return Err(ConfigError::ValidationError(
                "plugins.directory cannot be empty".to_string(),
            ));
        }

        Ok(())
    }
}
