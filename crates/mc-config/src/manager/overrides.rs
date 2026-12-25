use super::resolve_forwarding_secret;
use crate::error::ConfigError;
use crate::schema::{ConfigurationSwitchMode, ConsoleColorMode, ForwardingMode, ProxyConfig};
use std::net::SocketAddr;
use std::path::Path;

/// Environment and CLI overrides applied on top of `proxy.toml` on boot and hot-reload.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigOverrides {
    pub cli_bind_address: Option<String>,
    pub cli_port: Option<u16>,
    pub env_bind_address: Option<String>,
    pub env_thredox_port: Option<u16>,
    pub env_thredox_bind_host: Option<String>,
    pub env_server_port: Option<u16>,
    pub env_server_ip: Option<String>,
    pub ignore_server_port: bool,
    pub online_mode: Option<bool>,
    pub forwarding_mode: Option<ForwardingMode>,
    pub forwarding_secret: Option<String>,
    pub forwarding_secret_file: Option<String>,
    pub haproxy_protocol: Option<bool>,
    pub metrics_enabled: Option<bool>,
    pub metrics_port: Option<u16>,
    pub query_enabled: Option<bool>,
    pub query_port: Option<u16>,
    pub config_switch_mode: Option<ConfigurationSwitchMode>,
    pub motd: Option<String>,
    pub max_players: Option<u32>,
    pub locale: Option<String>,
    pub use_client_locale: Option<bool>,
    pub console_color: Option<ConsoleColorMode>,
    pub sessionserver_url: Option<String>,
}

impl ConfigOverrides {
    /// Reads Pterodactyl Wings and `THREDOX_*` environment overrides from process env.
    pub fn from_env(cli_bind: Option<String>, cli_port: Option<u16>) -> Result<Self, ConfigError> {
        Self::from_env_lookup(cli_bind, cli_port, |k| std::env::var(k).ok())
    }

    /// Reads Pterodactyl Wings and `THREDOX_*` overrides using a caller-supplied lookup function.
    pub fn from_env_lookup<F>(
        cli_bind: Option<String>,
        cli_port: Option<u16>,
        mut get_env: F,
    ) -> Result<Self, ConfigError>
    where
        F: FnMut(&str) -> Option<String>,
    {
        let non_empty_trimmed = |opt: Option<String>| -> Option<String> {
            opt.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
        };
        let non_empty_raw =
            |opt: Option<String>| -> Option<String> { opt.filter(|s| !s.trim().is_empty()) };

        let ignore_server_port = match non_empty_trimmed(get_env("THREDOX_IGNORE_SERVER_PORT")) {
            Some(v) => parse_env_bool("THREDOX_IGNORE_SERVER_PORT", &v)?,
            None => false,
        };

        let env_server_port = match non_empty_trimmed(get_env("SERVER_PORT")) {
            Some(v) => Some(parse_env_port("SERVER_PORT", &v)?),
            None => None,
        };
        let env_thredox_port = match non_empty_trimmed(get_env("THREDOX_PORT")) {
            Some(v) => Some(parse_env_port("THREDOX_PORT", &v)?),
            None => None,
        };
        let env_server_ip = non_empty_trimmed(get_env("SERVER_IP"));
        let env_thredox_bind_host = non_empty_trimmed(get_env("THREDOX_BIND_HOST"));
        let env_bind_address = non_empty_trimmed(get_env("THREDOX_BIND_ADDRESS"));

        let online_mode = match non_empty_trimmed(get_env("THREDOX_ONLINE_MODE")) {
            Some(v) => Some(parse_env_bool("THREDOX_ONLINE_MODE", &v)?),
            None => None,
        };
        let forwarding_mode = match non_empty_trimmed(get_env("THREDOX_FORWARDING_MODE")) {
            Some(v) => Some(parse_forwarding_mode(&v)?),
            None => None,
        };
        let forwarding_secret = non_empty_trimmed(get_env("THREDOX_FORWARDING_SECRET"));
        let forwarding_secret_file = non_empty_trimmed(get_env("THREDOX_FORWARDING_SECRET_FILE"));

        let haproxy_protocol = match non_empty_trimmed(get_env("THREDOX_HAPROXY_PROTOCOL")) {
            Some(v) => Some(parse_env_bool("THREDOX_HAPROXY_PROTOCOL", &v)?),
            None => None,
        };
        let metrics_enabled = match non_empty_trimmed(get_env("THREDOX_METRICS_ENABLED")) {
            Some(v) => Some(parse_env_bool("THREDOX_METRICS_ENABLED", &v)?),
            None => None,
        };
        let metrics_port = match non_empty_trimmed(get_env("THREDOX_METRICS_PORT")) {
            Some(v) => Some(parse_env_port("THREDOX_METRICS_PORT", &v)?),
            None => None,
        };
        let query_enabled = match non_empty_trimmed(get_env("THREDOX_QUERY_ENABLED")) {
            Some(v) => Some(parse_env_bool("THREDOX_QUERY_ENABLED", &v)?),
            None => None,
        };
        let query_port = match non_empty_trimmed(get_env("THREDOX_QUERY_PORT")) {
            Some(v) => Some(parse_env_port("THREDOX_QUERY_PORT", &v)?),
            None => None,
        };
        let config_switch_mode = match non_empty_trimmed(get_env("THREDOX_CONFIG_SWITCH_MODE")) {
            Some(v) => Some(parse_switch_mode(&v)?),
            None => None,
        };
        let motd = non_empty_raw(get_env("THREDOX_MOTD"));
        let max_players = match non_empty_trimmed(get_env("THREDOX_MAX_PLAYERS")) {
            Some(v) => {
                let parsed: u32 = v.parse().map_err(|e| {
                    ConfigError::ValidationError(format!(
                        "Invalid integer '{v}' for THREDOX_MAX_PLAYERS: {e}"
                    ))
                })?;
                Some(parsed)
            }
            None => None,
        };
        let locale = non_empty_trimmed(get_env("THREDOX_LOCALE"))
            .or_else(|| non_empty_trimmed(get_env("THREDOX_DEFAULT_LANGUAGE")));
        let use_client_locale = match non_empty_trimmed(get_env("THREDOX_USE_CLIENT_LOCALE")) {
            Some(v) => Some(parse_env_bool("THREDOX_USE_CLIENT_LOCALE", &v)?),
            None => match non_empty_trimmed(get_env("THREDOX_FORCE_DEFAULT_LANGUAGE")) {
                Some(v) => Some(!parse_env_bool("THREDOX_FORCE_DEFAULT_LANGUAGE", &v)?),
                None => None,
            },
        };
        let console_color = match non_empty_trimmed(get_env("THREDOX_CONSOLE_COLOR")) {
            Some(v) => Some(parse_console_color_mode(&v)?),
            None => None,
        };
        let sessionserver_url = non_empty_trimmed(get_env("THREDOX_SESSIONSERVER_URL"));

        Ok(Self {
            cli_bind_address: non_empty_trimmed(cli_bind),
            cli_port,
            env_bind_address,
            env_thredox_port,
            env_thredox_bind_host,
            env_server_port,
            env_server_ip,
            ignore_server_port,
            online_mode,
            forwarding_mode,
            forwarding_secret,
            forwarding_secret_file,
            haproxy_protocol,
            metrics_enabled,
            metrics_port,
            query_enabled,
            query_port,
            config_switch_mode,
            motd,
            max_players,
            locale,
            use_client_locale,
            console_color,
            sessionserver_url,
        })
    }

    /// Applies overrides and resolves external forwarding secret files on a parsed `ProxyConfig`.
    pub fn apply_to(&self, config: &mut ProxyConfig, base_dir: &Path) -> Result<(), ConfigError> {
        if let Some(mode) = self.forwarding_mode {
            config.forwarding.mode = mode;
        }
        let explicit_secret_file_override = self.forwarding_secret_file.is_some();
        if let Some(ref secret_file) = self.forwarding_secret_file {
            config.forwarding.secret_file = Some(secret_file.clone());
        }

        if let Some(ref inline_secret) = self.forwarding_secret {
            config.forwarding.secret = inline_secret.clone();
        } else {
            resolve_forwarding_secret(config, base_dir, explicit_secret_file_override)?;
        }

        if let Some(ref bind_addr) = self.cli_bind_address {
            config.bind_address = bind_addr.clone();
        } else if let Some(ref bind_addr) = self.env_bind_address {
            config.bind_address = bind_addr.clone();
        } else {
            let server_port = if self.ignore_server_port {
                None
            } else {
                self.env_server_port
            };
            let server_ip = if self.ignore_server_port {
                None
            } else {
                self.env_server_ip.as_deref()
            };
            let port_override = self.cli_port.or(self.env_thredox_port).or(server_port);
            let host_override = self.env_thredox_bind_host.as_deref().or(server_ip);

            match (host_override, port_override) {
                (Some(host), Some(port)) => {
                    config.bind_address = format_host_port(host, port);
                }
                (None, Some(port)) => {
                    config.bind_address = format!("0.0.0.0:{port}");
                }
                (Some(host), None) => {
                    let existing_port = extract_port(&config.bind_address).unwrap_or(25565);
                    config.bind_address = format_host_port(host, existing_port);
                }
                (None, None) => {}
            }
        }

        if let Some(online_mode) = self.online_mode {
            config.online_mode = online_mode;
        }
        if let Some(haproxy) = self.haproxy_protocol {
            config.haproxy_protocol = haproxy;
        }
        if let Some(enabled) = self.metrics_enabled {
            config.metrics.enabled = enabled;
        }
        if let Some(port) = self.metrics_port {
            config.metrics.bind_address = replace_bind_port(&config.metrics.bind_address, port);
        }
        if let Some(enabled) = self.query_enabled {
            config.query.enabled = enabled;
        }
        if let Some(port) = self.query_port {
            config.query.port = port;
        }
        if let Some(switch_mode) = self.config_switch_mode {
            config.routing.configuration_switch_mode = switch_mode;
        }
        if let Some(ref motd) = self.motd {
            config.status.motd = motd.clone();
        }
        if let Some(max_players) = self.max_players {
            config.status.max_players = i32::try_from(max_players).unwrap_or(i32::MAX);
        }
        if let Some(ref locale) = self.locale {
            config.i18n.default_locale = locale.clone();
        }
        if let Some(use_client_locale) = self.use_client_locale {
            config.i18n.use_client_locale = use_client_locale;
        }
        if let Some(console_color) = self.console_color {
            config.console_color = console_color;
        }
        if let Some(ref url) = self.sessionserver_url {
            config.sessionserver_url = Some(url.clone());
        }

        Ok(())
    }
}

fn parse_env_bool(name: &str, raw: &str) -> Result<bool, ConfigError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Ok(true),
        "false" | "0" | "no" => Ok(false),
        other => Err(ConfigError::ValidationError(format!(
            "Invalid boolean '{other}' for {name} (expected 'true' or 'false')"
        ))),
    }
}

fn parse_env_port(name: &str, raw: &str) -> Result<u16, ConfigError> {
    let port: u16 = raw.trim().parse().map_err(|e| {
        ConfigError::ValidationError(format!("Invalid port '{raw}' for {name}: {e}"))
    })?;
    if port == 0 {
        return Err(ConfigError::ValidationError(format!(
            "Port for {name} cannot be 0"
        )));
    }
    Ok(port)
}

fn parse_forwarding_mode(raw: &str) -> Result<ForwardingMode, ConfigError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "none" => Ok(ForwardingMode::None),
        "legacy" => Ok(ForwardingMode::LegacyBungee),
        "bungeeguard" => Ok(ForwardingMode::BungeeGuard),
        "modern" => Ok(ForwardingMode::Modern),
        other => Err(ConfigError::ValidationError(format!(
            "Invalid THREDOX_FORWARDING_MODE '{other}' (expected none|legacy|bungeeguard|modern)"
        ))),
    }
}

fn parse_switch_mode(raw: &str) -> Result<ConfigurationSwitchMode, ConfigError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "strict" => Ok(ConfigurationSwitchMode::Strict),
        "in_play" | "in-play" => Ok(ConfigurationSwitchMode::InPlay),
        other => Err(ConfigError::ValidationError(format!(
            "Invalid THREDOX_CONFIG_SWITCH_MODE '{other}' (expected strict|in_play)"
        ))),
    }
}

fn parse_console_color_mode(raw: &str) -> Result<ConsoleColorMode, ConfigError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(ConsoleColorMode::Auto),
        "always" => Ok(ConsoleColorMode::Always),
        "never" => Ok(ConsoleColorMode::Never),
        other => Err(ConfigError::ValidationError(format!(
            "Invalid THREDOX_CONSOLE_COLOR '{other}' (expected auto|always|never)"
        ))),
    }
}

fn format_host_port(host: &str, port: u16) -> String {
    let trimmed = host.trim();
    if trimmed.contains(':') && !trimmed.starts_with('[') {
        format!("[{trimmed}]:{port}")
    } else {
        format!("{trimmed}:{port}")
    }
}

fn extract_port(addr: &str) -> Option<u16> {
    addr.rsplit_once(':').and_then(|(_, p)| p.parse().ok())
}

fn replace_bind_port(current: &str, port: u16) -> String {
    if let Ok(sa) = current.parse::<SocketAddr>() {
        return SocketAddr::new(sa.ip(), port).to_string();
    }
    if let Some((host, _)) = current.rsplit_once(':') {
        return format!("{host}:{port}");
    }
    format!("0.0.0.0:{port}")
}
