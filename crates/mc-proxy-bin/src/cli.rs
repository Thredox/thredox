use clap::{Parser, ValueEnum};
use mc_config::{
    BootstrapResult, ConfigManager, ConfigOverrides, ConsoleColorMode, I18nConfig, LoggingConfig,
};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum LogFormat {
    Text,
    Pretty,
    Json,
}

#[derive(Parser, Debug)]
#[command(
    name = "thredox",
    author = "Thredox Contributors",
    version,
    about = "Thredox: Ultra high-concurrency, zero-GC Minecraft Reverse Proxy in Rust"
)]
pub struct Cli {
    /// Path to proxy.toml configuration file
    #[arg(short, long, default_value = "proxy.toml", env = "THREDOX_CONFIG")]
    pub config: PathBuf,

    /// Log output formatting style (text, pretty, json)
    #[arg(long, default_value = "text", value_enum, env = "THREDOX_LOG_FORMAT")]
    pub log_format: LogFormat,

    /// Logging verbosity level filter (overrides [logging].level)
    #[arg(long, env = "THREDOX_LOG_LEVEL")]
    pub log_level: Option<String>,

    /// Generate default proxy.toml, forwarding.secret, plugins/, and logs/ then exit cleanly
    #[arg(long)]
    pub init_only: bool,

    /// Override bind port (takes precedence over SERVER_PORT and THREDOX_PORT)
    #[arg(long)]
    pub port: Option<u16>,

    /// Override bind address <ip:port> (takes precedence over all host/port overrides)
    #[arg(long)]
    pub bind: Option<String>,

    /// Disable interactive rustyline prompt and ANSI control sequences (auto-detected under Pterodactyl)
    #[arg(long)]
    pub plain_console: bool,
}

pub fn is_truthy_env(name: &str) -> bool {
    std::env::var(name)
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes"))
        .unwrap_or(false)
}

pub fn resolve_console_ansi(mode: ConsoleColorMode, plain_console: bool) -> bool {
    match mode {
        ConsoleColorMode::Always => true,
        ConsoleColorMode::Never => false,
        ConsoleColorMode::Auto => {
            !plain_console
                && std::io::stdout().is_terminal()
                && std::env::var_os("NO_COLOR").is_none()
        }
    }
}

pub fn peek_early_settings(
    config_path: &Path,
    overrides: &ConfigOverrides,
) -> (I18nConfig, ConsoleColorMode, LoggingConfig) {
    let mut i18n_cfg = I18nConfig::default();
    let mut color_mode = ConsoleColorMode::Auto;
    let mut logging_cfg = LoggingConfig::default();
    if let Ok(raw) = std::fs::read_to_string(config_path) {
        if let Ok(parsed) = ConfigManager::parse_str(&raw) {
            i18n_cfg = parsed.i18n;
            color_mode = parsed.console_color;
            logging_cfg = parsed.logging;
        }
    }
    if let Some(ref loc) = overrides.locale {
        i18n_cfg.default_locale = loc.clone();
    }
    if let Some(use_client) = overrides.use_client_locale {
        i18n_cfg.use_client_locale = use_client;
    }
    if let Some(mode) = overrides.console_color {
        color_mode = mode;
    }
    (i18n_cfg, color_mode, logging_cfg)
}

pub fn report_init_only(bootstrap: &BootstrapResult) {
    println!(
        "Initialized Thredox workspace in {} (config_created={}, secret_created={})",
        bootstrap.base_dir.display(),
        bootstrap.created_config,
        bootstrap.created_secret
    );
    let _ = std::io::stdout().flush();
}
