pub mod logging;
pub mod security;

pub use logging::{LoggingConfig, PluginsConfig, SignedChatPolicyMode};
pub use security::{PacketLimiterConfig, SecurityConfig};

use super::default_true;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashMap;

/// Mode of player identity forwarding to backend Minecraft servers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ForwardingMode {
    None,
    #[serde(rename = "legacy")]
    LegacyBungee,
    #[serde(rename = "bungeeguard")]
    BungeeGuard,
    Modern,
}

impl<'de> Deserialize<'de> for ForwardingMode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        match raw.trim().to_ascii_lowercase().as_str() {
            "none" => Ok(Self::None),
            "legacy" => Ok(Self::LegacyBungee),
            "bungeeguard" => Ok(Self::BungeeGuard),
            "modern" => Ok(Self::Modern),
            other => Err(serde::de::Error::custom(format!(
                "invalid forwarding mode '{other}' (expected none, legacy, bungeeguard, or modern)"
            ))),
        }
    }
}

/// Load balancing algorithm for multiple servers in fallback/try lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LoadBalancingMode {
    RoundRobin,
    LeastConnections,
}

/// Compression configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompressionConfig {
    /// Compression threshold in bytes. -1 disables compression.
    #[serde(alias = "compression_threshold", alias = "compression-threshold")]
    pub threshold: i32,
    /// Zlib compression level (0-9).
    #[serde(alias = "compression_level", alias = "compression-level")]
    pub level: u32,
}

impl Default for CompressionConfig {
    fn default() -> Self {
        Self {
            threshold: 256,
            level: 6,
        }
    }
}

/// Player information forwarding configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardingConfig {
    pub mode: ForwardingMode,
    #[serde(default)]
    pub secret: String,
    #[serde(default)]
    pub secret_file: Option<String>,
}

impl Default for ForwardingConfig {
    fn default() -> Self {
        Self {
            mode: ForwardingMode::Modern,
            secret: "change-me-to-a-secure-random-forwarding-secret".to_string(),
            secret_file: None,
        }
    }
}

/// Individual backend server configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    pub address: String,
    #[serde(default)]
    pub restricted: bool,
    #[serde(default, alias = "forwarding-mode")]
    pub forwarding_mode: Option<ForwardingMode>,
}

impl ServerConfig {
    pub fn new(address: impl Into<String>) -> Self {
        Self {
            address: address.into(),
            restricted: false,
            forwarding_mode: None,
        }
    }
}

/// Permission settings for proxy commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionsConfig {
    #[serde(default, alias = "admin-users")]
    pub admin_users: Vec<String>,
    #[serde(default = "default_permissions", alias = "default-permissions")]
    pub default_permissions: Vec<String>,
}

fn default_permissions() -> Vec<String> {
    vec![
        "thredox.command.server".to_string(),
        "thredox.command.glist".to_string(),
        "thredox.command.info".to_string(),
    ]
}

impl Default for PermissionsConfig {
    fn default() -> Self {
        Self {
            admin_users: Vec::new(),
            default_permissions: default_permissions(),
        }
    }
}

/// Target server(s) for a forced host. Accepts either a single server string or a list of servers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ForcedHostTarget {
    Single(String),
    Multiple(Vec<String>),
}

impl ForcedHostTarget {
    pub fn to_targets(&self) -> Vec<String> {
        match self {
            Self::Single(s) => vec![s.clone()],
            Self::Multiple(v) => v.clone(),
        }
    }
}

impl From<String> for ForcedHostTarget {
    fn from(s: String) -> Self {
        Self::Single(s)
    }
}

impl From<&str> for ForcedHostTarget {
    fn from(s: &str) -> Self {
        Self::Single(s.to_string())
    }
}

impl From<Vec<String>> for ForcedHostTarget {
    fn from(v: Vec<String>) -> Self {
        Self::Multiple(v)
    }
}

/// 1.20.2+ Reconfiguration behavior during server switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ConfigurationSwitchMode {
    /// Strict (default — Vanilla standard): Switches client to Configuration state via StartConfiguration,
    /// bridges registries, known packs, and tags, then switches back to Play via FinishConfiguration.
    #[default]
    Strict,
    /// InPlay: In-play fast switch (JoinGame + Respawn) for clients lacking 1.20.2+ reconfiguration support.
    #[serde(alias = "in-play")]
    InPlay,
}

/// Server routing and fallback configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutingConfig {
    /// Priority ordered list of servers to try when a player connects.
    pub try_servers: Vec<String>,
    /// Domain name to backend server mapping (e.g., "pvp.example.com" -> "pvp" or ["lobby1", "lobby2"]).
    #[serde(default)]
    pub forced_hosts: HashMap<String, ForcedHostTarget>,
    /// Load balancing algorithm.
    #[serde(default = "default_load_balancing")]
    pub load_balancing: LoadBalancingMode,
    /// Whether to automatically fallback to the next server if connection fails.
    #[serde(default = "default_true")]
    pub fallback_enabled: bool,
    /// 1.20.2+ Reconfiguration mode during server switch. Defaults to Strict.
    #[serde(default)]
    pub configuration_switch_mode: ConfigurationSwitchMode,
}

fn default_load_balancing() -> LoadBalancingMode {
    LoadBalancingMode::RoundRobin
}

impl Default for RoutingConfig {
    fn default() -> Self {
        let mut forced_hosts = HashMap::new();
        forced_hosts.insert(
            "lobby.example.com".to_string(),
            ForcedHostTarget::from("lobby"),
        );
        Self {
            try_servers: vec!["lobby".to_string()],
            forced_hosts,
            load_balancing: LoadBalancingMode::RoundRobin,
            fallback_enabled: true,
            configuration_switch_mode: ConfigurationSwitchMode::Strict,
        }
    }
}

/// Prometheus metrics server configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetricsConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(
        default = "default_metrics_bind",
        alias = "bind",
        alias = "bind-address"
    )]
    pub bind_address: String,
}

fn default_metrics_bind() -> String {
    "0.0.0.0:9090".to_string()
}

impl Default for MetricsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            bind_address: default_metrics_bind(),
        }
    }
}

/// Server List Ping (Status) response configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusConfig {
    pub motd: String,
    pub max_players: i32,
    pub version_name: String,
    pub protocol_version: i32,
    #[serde(default)]
    pub favicon: Option<String>,
}

impl Default for StatusConfig {
    fn default() -> Self {
        Self {
            motd: "§bThredox §7- §fUltra High-Concurrency Proxy (1.7.x - 26.x)".to_string(),
            max_players: 10000,
            version_name: "1.7.x - 26.x".to_string(),
            protocol_version: 777,
            favicon: None,
        }
    }
}

/// Granular Server List Ping passthrough settings (`[ping_passthrough]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PingPassthroughDetailed {
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub version: bool,
    #[serde(default)]
    pub players: bool,
    #[serde(default)]
    pub description: bool,
    #[serde(default)]
    pub favicon: bool,
    #[serde(default)]
    pub modinfo: bool,
}

/// Ping passthrough configuration supporting simple string ("disabled", "all") or granular table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PingPassthroughConfig {
    Simple(String),
    Detailed(PingPassthroughDetailed),
}

impl Default for PingPassthroughConfig {
    fn default() -> Self {
        Self::Simple("disabled".to_string())
    }
}

impl PingPassthroughConfig {
    pub fn is_disabled(&self) -> bool {
        match self {
            Self::Simple(s) => s.eq_ignore_ascii_case("disabled"),
            Self::Detailed(d) => {
                if let Some(ref m) = d.mode {
                    m.eq_ignore_ascii_case("disabled")
                } else {
                    !d.version && !d.players && !d.description && !d.favicon && !d.modinfo
                }
            }
        }
    }

    pub fn pass_version(&self) -> bool {
        match self {
            Self::Simple(s) => s.eq_ignore_ascii_case("all") || s.eq_ignore_ascii_case("version"),
            Self::Detailed(d) => {
                d.version || d.mode.as_deref().unwrap_or("").eq_ignore_ascii_case("all")
            }
        }
    }

    pub fn pass_players(&self) -> bool {
        match self {
            Self::Simple(s) => s.eq_ignore_ascii_case("all") || s.eq_ignore_ascii_case("players"),
            Self::Detailed(d) => {
                d.players || d.mode.as_deref().unwrap_or("").eq_ignore_ascii_case("all")
            }
        }
    }

    pub fn pass_description(&self) -> bool {
        match self {
            Self::Simple(s) => {
                s.eq_ignore_ascii_case("all") || s.eq_ignore_ascii_case("description")
            }
            Self::Detailed(d) => {
                d.description || d.mode.as_deref().unwrap_or("").eq_ignore_ascii_case("all")
            }
        }
    }

    pub fn pass_favicon(&self) -> bool {
        match self {
            Self::Simple(s) => s.eq_ignore_ascii_case("all") || s.eq_ignore_ascii_case("favicon"),
            Self::Detailed(d) => {
                d.favicon || d.mode.as_deref().unwrap_or("").eq_ignore_ascii_case("all")
            }
        }
    }

    pub fn pass_modinfo(&self) -> bool {
        match self {
            Self::Simple(s) => {
                s.eq_ignore_ascii_case("all")
                    || s.eq_ignore_ascii_case("modinfo")
                    || s.eq_ignore_ascii_case("mods")
            }
            Self::Detailed(d) => {
                d.modinfo || d.mode.as_deref().unwrap_or("").eq_ignore_ascii_case("all")
            }
        }
    }
}

fn default_query_port() -> u16 {
    25577
}

fn default_query_map() -> String {
    "Thredox".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_query_port")]
    pub port: u16,
    #[serde(default = "default_query_map")]
    pub map: String,
    #[serde(default, alias = "show-plugins", alias = "show_plugins")]
    pub show_plugins: bool,
}

impl Default for QueryConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 25577,
            map: default_query_map(),
            show_plugins: false,
        }
    }
}

fn default_command_rate_limit() -> u64 {
    50
}

fn default_tab_complete_rate_limit() -> u64 {
    10
}

/// Command configuration including rate limits and alias definitions (e.g. hub = "server lobby").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandsConfig {
    #[serde(default)]
    pub aliases: HashMap<String, String>,
    #[serde(
        default = "default_command_rate_limit",
        alias = "command-rate-limit",
        alias = "command_rate_limit"
    )]
    pub command_rate_limit_ms: u64,
    #[serde(
        default = "default_true",
        alias = "forward-commands-if-rate-limited",
        alias = "forward_commands_if_rate_limited"
    )]
    pub forward_commands_if_rate_limited: bool,
    #[serde(
        default,
        alias = "kick-after-rate-limited-commands",
        alias = "kick_after_rate_limited_commands"
    )]
    pub kick_after_rate_limited_commands: u32,
    #[serde(
        default = "default_tab_complete_rate_limit",
        alias = "tab-complete-rate-limit",
        alias = "tab_complete_rate_limit"
    )]
    pub tab_complete_rate_limit_ms: u64,
    #[serde(
        default,
        alias = "kick-after-rate-limited-tab-completes",
        alias = "kick_after_rate_limited_tab_completes"
    )]
    pub kick_after_rate_limited_tab_completes: u32,
}

impl Default for CommandsConfig {
    fn default() -> Self {
        Self {
            aliases: HashMap::new(),
            command_rate_limit_ms: 50,
            forward_commands_if_rate_limited: true,
            kick_after_rate_limited_commands: 0,
            tab_complete_rate_limit_ms: 10,
            kick_after_rate_limited_tab_completes: 0,
        }
    }
}

/// Console ANSI color output policy (`THREDOX_CONSOLE_COLOR`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ConsoleColorMode {
    #[default]
    Auto,
    Always,
    Never,
}

fn default_i18n_locale() -> String {
    "en_us".to_string()
}

fn default_i18n_lang_dir() -> String {
    "lang".to_string()
}

/// Multi-language localization configuration (`[i18n]` / top-level `default-language`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct I18nConfig {
    #[serde(
        default = "default_i18n_locale",
        alias = "default-language",
        alias = "default_language",
        alias = "default-locale"
    )]
    pub default_locale: String,
    #[serde(default = "default_true", alias = "use-client-locale")]
    pub use_client_locale: bool,
    #[serde(default = "default_i18n_lang_dir", alias = "lang-dir")]
    pub lang_dir: String,
}

impl Default for I18nConfig {
    fn default() -> Self {
        Self {
            default_locale: default_i18n_locale(),
            use_client_locale: true,
            lang_dir: default_i18n_lang_dir(),
        }
    }
}
