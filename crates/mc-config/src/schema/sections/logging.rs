use super::default_true;
use serde::{Deserialize, Serialize};

fn default_log_level() -> String {
    "info".to_string()
}

fn default_log_directory() -> String {
    "logs".to_string()
}

fn default_log_max_file_size_mb() -> u64 {
    20
}

fn default_log_max_archived_files() -> usize {
    30
}

/// File logging and rolling archive configuration (`[logging]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoggingConfig {
    #[serde(default = "default_log_level")]
    pub level: String,
    #[serde(default = "default_log_directory")]
    pub directory: String,
    #[serde(
        default = "default_log_max_file_size_mb",
        alias = "max-file-size-mb",
        alias = "max_file_size_mb"
    )]
    pub max_file_size_mb: u64,
    #[serde(
        default = "default_log_max_archived_files",
        alias = "max-archived-files",
        alias = "max_archived_files"
    )]
    pub max_archived_files: usize,
    #[serde(
        default = "default_true",
        alias = "compress-archives",
        alias = "compress_archives"
    )]
    pub compress_archives: bool,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: default_log_level(),
            directory: default_log_directory(),
            max_file_size_mb: default_log_max_file_size_mb(),
            max_archived_files: default_log_max_archived_files(),
            compress_archives: true,
        }
    }
}

fn default_plugins_directory() -> String {
    "plugins".to_string()
}

/// Plugin directory and runtime settings (`[plugins]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginsConfig {
    #[serde(default = "default_plugins_directory")]
    pub directory: String,
}

impl Default for PluginsConfig {
    fn default() -> Self {
        Self {
            directory: default_plugins_directory(),
        }
    }
}

/// Proxy policy when a 1.19.3+ signed chat message is cancelled by a rule or plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SignedChatPolicyMode {
    #[default]
    #[serde(
        alias = "acknowledge_chain",
        alias = "acknowledge-chain",
        alias = "ack"
    )]
    Acknowledge,
    #[serde(alias = "disconnect_client", alias = "disconnect-client")]
    Disconnect,
}
