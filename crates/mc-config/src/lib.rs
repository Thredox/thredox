#![forbid(unsafe_code)]

pub mod error;
pub mod manager;
pub mod schema;

pub use error::ConfigError;
pub use manager::{
    bootstrap_workspace, default_proxy_toml_template, generate_forwarding_secret, BootstrapResult,
    ConfigManager, ConfigOverrides,
};
pub use schema::{
    CommandsConfig, CompressionConfig, ConfigurationSwitchMode, ConsoleColorMode, ForwardingConfig,
    ForwardingMode, I18nConfig, IpCidr, LoadBalancingMode, LoggingConfig, MetricsConfig,
    PacketLimiterConfig, PermissionsConfig, PingPassthroughConfig, PluginsConfig, ProxyConfig,
    QueryConfig, RoutingConfig, SecurityConfig, ServerConfig, SignedChatPolicyMode, StatusConfig,
};
