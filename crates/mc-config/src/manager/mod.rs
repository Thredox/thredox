mod overrides;
mod parser;
mod template;

pub use overrides::ConfigOverrides;
pub use template::default_proxy_toml_template;

use crate::error::ConfigError;
use crate::schema::{ForwardingMode, ProxyConfig};
use arc_swap::ArcSwap;
use rand::distributions::{Alphanumeric, DistString};
use rand::rngs::OsRng;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::{info, warn};

const DEFAULT_SECRET_FILE_NAME: &str = "forwarding.secret";

/// Result metadata returned by [`bootstrap_workspace`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootstrapResult {
    pub base_dir: PathBuf,
    pub config_path: PathBuf,
    pub secret_path: PathBuf,
    pub created_config: bool,
    pub created_secret: bool,
}

/// Generates a cryptographically secure 32-character (32-byte) alphanumeric forwarding secret.
pub fn generate_forwarding_secret() -> String {
    Alphanumeric.sample_string(&mut OsRng, 32)
}

fn resolve_workspace_dir(base_dir: &Path, configured: &str, fallback: &str) -> PathBuf {
    let trimmed = configured.trim();
    let p = if trimmed.is_empty() {
        Path::new(fallback)
    } else {
        Path::new(trimmed)
    };
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base_dir.join(p)
    }
}

/// Ensures `proxy.toml`, `forwarding.secret`, `plugins/`, `logs/`, and `lang/` exist in the target config directory
/// without ever overwriting existing `proxy.toml` or `forwarding.secret` files.
pub fn bootstrap_workspace(config_path: impl AsRef<Path>) -> Result<BootstrapResult, ConfigError> {
    let config_path = config_path.as_ref().to_path_buf();
    let base_dir = base_dir_for_config(&config_path);

    fs::create_dir_all(&base_dir)?;
    fs::create_dir_all(base_dir.join("plugins"))?;
    fs::create_dir_all(base_dir.join("logs"))?;
    fs::create_dir_all(base_dir.join("lang"))?;

    let secret_path = base_dir.join(DEFAULT_SECRET_FILE_NAME);
    let mut created_config = false;
    let mut created_secret = false;

    if !config_path.exists() {
        if !secret_path.exists() {
            let secret = generate_forwarding_secret();
            fs::write(&secret_path, secret)?;
            created_secret = true;
        }
        fs::write(&config_path, default_proxy_toml_template())?;
        created_config = true;
    } else if let Ok(content) = fs::read_to_string(&config_path) {
        if let Ok(outcome) = parser::parse_proxy_toml(&content) {
            let parsed = outcome.config;
            fs::create_dir_all(resolve_workspace_dir(
                &base_dir,
                &parsed.plugins.directory,
                "plugins",
            ))?;
            fs::create_dir_all(resolve_workspace_dir(
                &base_dir,
                &parsed.logging.directory,
                "logs",
            ))?;
            fs::create_dir_all(resolve_workspace_dir(
                &base_dir,
                &parsed.i18n.lang_dir,
                "lang",
            ))?;

            if parsed.forwarding.secret.trim().is_empty() {
                if let Some(ref sf) = parsed.forwarding.secret_file {
                    let trimmed_sf = sf.trim();
                    if !trimmed_sf.is_empty() {
                        let sf_path = Path::new(trimmed_sf);
                        let target = if sf_path.is_absolute() {
                            sf_path.to_path_buf()
                        } else {
                            base_dir.join(sf_path)
                        };
                        if !target.exists() {
                            if let Some(parent) = target.parent() {
                                if !parent.as_os_str().is_empty() {
                                    fs::create_dir_all(parent)?;
                                }
                            }
                            let secret = generate_forwarding_secret();
                            fs::write(&target, secret)?;
                            created_secret = true;
                        }
                    }
                }
            }
        }
    }

    Ok(BootstrapResult {
        base_dir,
        config_path,
        secret_path,
        created_config,
        created_secret,
    })
}

/// Hot-reloadable configuration manager.
/// Uses `ArcSwap` for zero-cost, wait-free concurrent reads without lock contention.
pub struct ConfigManager {
    path: PathBuf,
    overrides: ConfigOverrides,
    current: Arc<ArcSwap<ProxyConfig>>,
}

impl ConfigManager {
    /// Loads configuration from a TOML file path, resolves any `secret_file`, and validates it.
    pub fn load_from_file(path: impl AsRef<Path>) -> Result<Self, ConfigError> {
        Self::load_from_file_with_overrides(path, ConfigOverrides::default())
    }

    /// Loads configuration from a TOML file path, applies environment/CLI overrides, and validates it.
    pub fn load_from_file_with_overrides(
        path: impl AsRef<Path>,
        overrides: ConfigOverrides,
    ) -> Result<Self, ConfigError> {
        let path_buf = path.as_ref().to_path_buf();
        let base_dir = base_dir_for_config(&path_buf);
        let content = fs::read_to_string(&path_buf)?;
        let outcome = parser::parse_proxy_toml(&content)?;
        let mut config = outcome.config;
        if outcome.legacy_schema {
            warn!(
                path = ?path_buf,
                "Legacy proxy.toml schema detected; please migrate to the simplified flat proxy.toml format"
            );
        }
        overrides.apply_to(&mut config, &base_dir)?;
        config.validate()?;

        info!(path = ?path_buf, "Proxy configuration loaded successfully");

        Ok(Self {
            path: path_buf,
            overrides,
            current: Arc::new(ArcSwap::from_pointee(config)),
        })
    }

    /// Creates a manager with an in-memory configuration instance.
    pub fn from_config(config: ProxyConfig) -> Result<Self, ConfigError> {
        config.validate()?;
        Ok(Self {
            path: PathBuf::from("proxy.toml"),
            overrides: ConfigOverrides::default(),
            current: Arc::new(ArcSwap::from_pointee(config)),
        })
    }

    /// Parses configuration from a TOML string.
    pub fn parse_str(content: &str) -> Result<ProxyConfig, ConfigError> {
        let outcome = parser::parse_proxy_toml(content)?;
        outcome.config.validate()?;
        Ok(outcome.config)
    }

    /// Serializes configuration to a TOML string.
    pub fn to_toml_string(config: &ProxyConfig) -> Result<String, ConfigError> {
        toml::to_string_pretty(config).map_err(ConfigError::from)
    }

    /// Returns a snapshot of the current configuration.
    pub fn get(&self) -> Arc<ProxyConfig> {
        self.current.load_full()
    }

    /// Returns the underlying `Arc<ArcSwap<ProxyConfig>>` handle for reactive components.
    pub fn arc_swap(&self) -> Arc<ArcSwap<ProxyConfig>> {
        self.current.clone()
    }

    /// Returns the base directory containing this configuration file.
    pub fn base_dir(&self) -> PathBuf {
        base_dir_for_config(&self.path)
    }

    /// Reloads configuration from disk, re-applies overrides/secret_file, and atomically swaps if valid.
    pub fn reload(&self) -> Result<Arc<ProxyConfig>, ConfigError> {
        let base_dir = base_dir_for_config(&self.path);
        let content = fs::read_to_string(&self.path)?;
        let outcome = parser::parse_proxy_toml(&content)?;
        let mut new_config = outcome.config;
        if outcome.legacy_schema {
            warn!(
                path = ?self.path,
                "Legacy proxy.toml schema detected during reload; please migrate to the simplified flat proxy.toml format"
            );
        }
        self.overrides.apply_to(&mut new_config, &base_dir)?;
        new_config.validate()?;

        let new_arc = Arc::new(new_config);
        self.current.store(new_arc.clone());

        info!(path = ?self.path, "Proxy configuration hot-reloaded successfully");
        Ok(new_arc)
    }
}

fn base_dir_for_config(config_path: &Path) -> PathBuf {
    match config_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

pub(super) fn resolve_forwarding_secret(
    config: &mut ProxyConfig,
    base_dir: &Path,
    explicit_override: bool,
) -> Result<(), ConfigError> {
    if let Some(ref raw_sf) = config.forwarding.secret_file {
        let trimmed_sf = raw_sf.trim();
        if !trimmed_sf.is_empty() {
            let candidate = find_secret_file(trimmed_sf, base_dir);
            match fs::read_to_string(&candidate) {
                Ok(contents) => {
                    config.forwarding.secret = contents.trim().to_string();
                    return Ok(());
                }
                Err(e) => {
                    if explicit_override
                        || matches!(
                            config.forwarding.mode,
                            ForwardingMode::Modern | ForwardingMode::BungeeGuard
                        )
                    {
                        return Err(ConfigError::ValidationError(format!(
                            "Failed to read forwarding.secret_file '{}': {e}",
                            candidate.display()
                        )));
                    }
                    return Ok(());
                }
            }
        }
    }

    if config.forwarding.secret.trim().is_empty() {
        let candidate = find_secret_file(DEFAULT_SECRET_FILE_NAME, base_dir);
        if candidate.is_file() {
            let contents = fs::read_to_string(&candidate)?;
            config.forwarding.secret = contents.trim().to_string();
        }
    }

    Ok(())
}

fn find_secret_file(path_str: &str, base_dir: &Path) -> PathBuf {
    let p = Path::new(path_str);
    if p.is_absolute() {
        return p.to_path_buf();
    }
    let in_base = base_dir.join(p);
    if in_base.exists() {
        return in_base;
    }
    if p.exists() {
        return p.to_path_buf();
    }
    in_base
}
