use mc_config::ProxyConfig;
use std::sync::{Arc, RwLock};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub enum CommandSource {
    Console,
    Player {
        uuid: Uuid,
        username: String,
        current_server: String,
        protocol_version: i32,
    },
}

impl CommandSource {
    pub fn is_console(&self) -> bool {
        matches!(self, CommandSource::Console)
    }

    pub fn username(&self) -> &str {
        match self {
            CommandSource::Console => "CONSOLE",
            CommandSource::Player { username, .. } => username,
        }
    }

    pub fn current_server(&self) -> Option<&str> {
        match self {
            CommandSource::Console => None,
            CommandSource::Player { current_server, .. } => Some(current_server),
        }
    }

    pub fn protocol_version(&self) -> i32 {
        match self {
            CommandSource::Console => 777,
            CommandSource::Player {
                protocol_version, ..
            } => *protocol_version,
        }
    }
}

/// Three-state permission evaluation result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionTristate {
    Allow,
    Deny,
    Undefined,
}

/// Extensible permission provider SPI.
pub trait PermissionProvider: Send + Sync {
    fn check(&self, uuid: Uuid, username: &str, node: &str) -> PermissionTristate;

    /// Returns `true` when this provider has active plugins/rules to evaluate.
    fn is_active(&self) -> bool {
        true
    }
}

/// Manages permission resolution across console, dynamic plugin providers, and static `proxy.toml` fallback.
#[derive(Clone, Default)]
pub struct PermissionManager {
    providers: Arc<RwLock<Vec<Arc<dyn PermissionProvider>>>>,
}

impl PermissionManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a dynamic permission provider (e.g. WASM hook or native plugin provider).
    pub fn register_provider(&self, provider: Arc<dyn PermissionProvider>) {
        let mut guard = self.providers.write().unwrap_or_else(|e| e.into_inner());
        guard.push(provider);
    }

    /// Returns `true` if any registered permission provider is currently active.
    pub fn has_active_providers(&self) -> bool {
        let guard = self.providers.read().unwrap_or_else(|e| e.into_inner());
        guard.iter().any(|provider| provider.is_active())
    }

    /// Non-blocking async variant of [`Self::check_permission`] that offloads active provider
    /// evaluation (e.g. WASM `on_permission_check`) onto Tokio's blocking pool.
    pub async fn check_permission_async(
        self: &Arc<Self>,
        source: &CommandSource,
        node: &str,
        config: &Arc<ProxyConfig>,
    ) -> bool {
        if matches!(source, CommandSource::Console) || !self.has_active_providers() {
            return self.check_permission(source, node, config);
        }
        let pm = Arc::clone(self);
        let src = source.clone();
        let node_owned = node.to_string();
        let cfg = Arc::clone(config);
        let span = tracing::Span::current();
        tokio::task::spawn_blocking(move || {
            let _entered = span.enter();
            pm.check_permission(&src, &node_owned, &cfg)
        })
        .await
        .unwrap_or(false)
    }

    /// Non-blocking async variant of [`Self::can_access_server`] that offloads active provider
    /// evaluation onto Tokio's blocking pool.
    pub async fn can_access_server_async(
        self: &Arc<Self>,
        source: &CommandSource,
        server_name: &str,
        restricted: bool,
        config: &Arc<ProxyConfig>,
    ) -> bool {
        if !restricted || matches!(source, CommandSource::Console) || !self.has_active_providers() {
            return self.can_access_server(source, server_name, restricted, config);
        }
        let pm = Arc::clone(self);
        let src = source.clone();
        let srv_owned = server_name.to_string();
        let cfg = Arc::clone(config);
        let span = tracing::Span::current();
        tokio::task::spawn_blocking(move || {
            let _entered = span.enter();
            pm.can_access_server(&src, &srv_owned, restricted, &cfg)
        })
        .await
        .unwrap_or(false)
    }

    /// Evaluates whether a command source has the specified permission node:
    /// 1. Console always returns `true`.
    /// 2. Registered `PermissionProvider`s are queried in registration order (`Allow` / `Deny` short-circuit; `Undefined` falls through).
    /// 3. Fallback to `proxy.toml` (`admin_users` / `default_permissions`).
    pub fn check_permission(
        &self,
        source: &CommandSource,
        node: &str,
        config: &ProxyConfig,
    ) -> bool {
        match source {
            CommandSource::Console => true,
            CommandSource::Player { uuid, username, .. } => {
                let providers = {
                    let guard = self.providers.read().unwrap_or_else(|e| e.into_inner());
                    guard.clone()
                };

                for provider in &providers {
                    match provider.check(*uuid, username, node) {
                        PermissionTristate::Allow => return true,
                        PermissionTristate::Deny => return false,
                        PermissionTristate::Undefined => {}
                    }
                }

                Self::check_static_config(username, node, config)
            }
        }
    }

    /// Static convenience check without dynamic providers (Console -> `proxy.toml` fallback).
    pub fn has_permission(source: &CommandSource, node: &str, config: &ProxyConfig) -> bool {
        match source {
            CommandSource::Console => true,
            CommandSource::Player { username, .. } => {
                Self::check_static_config(username, node, config)
            }
        }
    }

    /// Returns the canonical lowercase permission node guarding access to a restricted server.
    pub fn server_permission_node(server_name: &str) -> String {
        format!("thredox.server.{}", server_name.to_ascii_lowercase())
    }

    /// Checks whether `source` is permitted to connect to a backend server.
    /// Unrestricted servers always allow access; restricted servers require `thredox.server.<name>`
    /// (supporting `admin_users`, `*`, `thredox.*`, `thredox.server.*`, and dynamic providers).
    pub fn can_access_server(
        &self,
        source: &CommandSource,
        server_name: &str,
        restricted: bool,
        config: &ProxyConfig,
    ) -> bool {
        if !restricted {
            return true;
        }
        let node = Self::server_permission_node(server_name);
        match source {
            CommandSource::Console => true,
            CommandSource::Player { uuid, username, .. } => {
                let providers = {
                    let guard = self.providers.read().unwrap_or_else(|e| e.into_inner());
                    guard.clone()
                };

                for provider in &providers {
                    match provider.check(*uuid, username, &node) {
                        PermissionTristate::Allow => return true,
                        PermissionTristate::Deny => return false,
                        PermissionTristate::Undefined => {}
                    }
                }
                for provider in &providers {
                    match provider.check(*uuid, username, "thredox.server.*") {
                        PermissionTristate::Allow => return true,
                        PermissionTristate::Deny => return false,
                        PermissionTristate::Undefined => {}
                    }
                }

                Self::check_static_config(username, &node, config)
            }
        }
    }

    fn matches_permission_pattern(pattern: &str, node: &str) -> bool {
        if pattern == "*" || pattern.eq_ignore_ascii_case(node) {
            return true;
        }
        if let Some(prefix) = pattern.strip_suffix(".*") {
            let prefix_lower = prefix.to_ascii_lowercase();
            let node_lower = node.to_ascii_lowercase();
            return node_lower == prefix_lower
                || (node_lower.starts_with(&prefix_lower)
                    && node_lower.as_bytes().get(prefix_lower.len()) == Some(&b'.'));
        }
        false
    }

    fn check_static_config(username: &str, node: &str, config: &ProxyConfig) -> bool {
        if config
            .permissions
            .admin_users
            .iter()
            .any(|admin| admin.eq_ignore_ascii_case(username))
        {
            return true;
        }

        config
            .permissions
            .default_permissions
            .iter()
            .any(|perm| Self::matches_permission_pattern(perm, node))
    }
}
