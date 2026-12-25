use super::CommandAction;
use crate::permissions::CommandSource;
use mc_config::ProxyConfig;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};

pub type CustomCommandHandler = Arc<dyn Fn(&CommandSource, &[&str]) -> CommandAction + Send + Sync>;

/// Dynamic, thread-safe registry of proxy commands, aliases, and custom plugin handlers.
pub struct CommandRegistry {
    builtin_roots: HashSet<String>,
    roots: RwLock<HashSet<String>>,
    aliases: RwLock<HashMap<String, String>>,
    config_aliases: RwLock<HashSet<String>>,
    custom_handlers: RwLock<HashMap<String, CustomCommandHandler>>,
}

impl Default for CommandRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandRegistry {
    pub fn new() -> Self {
        let mut default_roots = HashSet::new();
        for r in &[
            "help", "?", "server", "servers", "glist", "list", "thredox", "tdx", "send", "find",
            "alert", "alertraw", "shutdown", "stop", "end", "reload", "transfer",
        ] {
            default_roots.insert(r.to_string());
        }

        Self {
            builtin_roots: default_roots.clone(),
            roots: RwLock::new(default_roots),
            aliases: RwLock::new(HashMap::new()),
            config_aliases: RwLock::new(HashSet::new()),
            custom_handlers: RwLock::new(HashMap::new()),
        }
    }

    pub fn is_builtin(&self, name: &str) -> bool {
        let key = name.trim().trim_start_matches('/').to_lowercase();
        self.builtin_roots.contains(&key)
    }

    /// Registers a new root command, optionally with a custom handler.
    pub fn register_command(&self, name: &str, handler: Option<CustomCommandHandler>) {
        let key = name.trim().trim_start_matches('/').to_lowercase();
        if key.is_empty() {
            return;
        }
        if let Ok(mut r) = self.roots.write() {
            r.insert(key.clone());
        }
        if let Some(h) = handler {
            if let Ok(mut c) = self.custom_handlers.write() {
                c.insert(key, h);
            }
        }
    }

    /// Unregisters a dynamically registered command and its custom handler (preserving built-in/alias roots).
    pub fn unregister_command(&self, name: &str) {
        let key = name.trim().trim_start_matches('/').to_lowercase();
        if key.is_empty() {
            return;
        }
        if let Ok(mut c) = self.custom_handlers.write() {
            c.remove(&key);
        }
        let has_alias = self
            .aliases
            .read()
            .map(|a| a.contains_key(&key))
            .unwrap_or(false);
        if !self.builtin_roots.contains(&key) && !has_alias {
            if let Ok(mut r) = self.roots.write() {
                r.remove(&key);
            }
        }
    }

    /// Unregisters multiple dynamic plugin commands.
    pub fn unregister_commands(&self, names: &[String]) {
        for name in names {
            self.unregister_command(name);
        }
    }

    /// Copies dynamic roots and custom handlers from another `CommandRegistry` into `self`.
    pub fn merge_from(&self, other: &CommandRegistry) {
        if let Ok(other_handlers) = other.custom_handlers.read() {
            for (k, h) in other_handlers.iter() {
                self.register_command(k, Some(h.clone()));
            }
        }
        if let Ok(other_roots) = other.roots.read() {
            if let Ok(mut self_roots) = self.roots.write() {
                for r in other_roots.iter() {
                    self_roots.insert(r.clone());
                }
            }
        }
    }

    /// Registers an alias that maps an input root command to a replacement target command string.
    pub fn register_alias(&self, alias: &str, target: &str) {
        let alias_key = alias.trim().trim_start_matches('/').to_lowercase();
        let target_str = target.trim().to_string();
        if alias_key.is_empty() || target_str.is_empty() {
            return;
        }
        if let Ok(mut r) = self.roots.write() {
            r.insert(alias_key.clone());
        }
        if let Ok(mut a) = self.aliases.write() {
            a.insert(alias_key, target_str);
        }
    }

    /// Checks if a root command name is registered.
    pub fn has_root(&self, name: &str) -> bool {
        let key = name.trim().trim_start_matches('/').to_lowercase();
        if let Ok(r) = self.roots.read() {
            r.contains(&key)
        } else {
            false
        }
    }

    /// Looks up an alias mapping for a command root.
    pub fn get_alias(&self, name: &str) -> Option<String> {
        let key = name.trim().trim_start_matches('/').to_lowercase();
        let a = self.aliases.read().ok()?;
        a.get(&key).cloned()
    }

    /// Looks up a custom handler for a command root.
    pub fn get_handler(&self, name: &str) -> Option<CustomCommandHandler> {
        let key = name.trim().trim_start_matches('/').to_lowercase();
        let c = self.custom_handlers.read().ok()?;
        c.get(&key).cloned()
    }

    /// Returns `true` if at least one custom command handler is currently registered.
    pub fn has_custom_handlers(&self) -> bool {
        self.custom_handlers
            .read()
            .map(|c| !c.is_empty())
            .unwrap_or(false)
    }

    /// Returns all registered root command names.
    pub fn all_roots(&self) -> Vec<String> {
        if let Ok(r) = self.roots.read() {
            let mut list: Vec<String> = r.iter().cloned().collect();
            list.sort();
            list
        } else {
            Vec::new()
        }
    }

    /// Returns only dynamically registered roots (custom plugin commands and aliases), excluding built-ins.
    pub fn dynamic_roots(&self) -> Vec<String> {
        if let Ok(r) = self.roots.read() {
            let mut list: Vec<String> = r
                .iter()
                .filter(|k| !self.builtin_roots.contains(*k))
                .cloned()
                .collect();
            list.sort();
            list
        } else {
            Vec::new()
        }
    }

    /// Synchronizes aliases configured in ProxyConfig (`[commands.aliases]`).
    pub fn sync_with_config(&self, cfg: &ProxyConfig) {
        let mut new_cfg_keys = HashSet::new();
        for (alias, target) in &cfg.commands.aliases {
            let alias_key = alias.trim().trim_start_matches('/').to_lowercase();
            let target_str = target.trim();
            if !alias_key.is_empty() && !target_str.is_empty() {
                new_cfg_keys.insert(alias_key);
                self.register_alias(alias, target);
            }
        }

        let stale_keys: Vec<String> = if let Ok(mut tracked) = self.config_aliases.write() {
            let stale: Vec<String> = tracked
                .iter()
                .filter(|k| !new_cfg_keys.contains(*k))
                .cloned()
                .collect();
            *tracked = new_cfg_keys;
            stale
        } else {
            Vec::new()
        };

        for old_key in stale_keys {
            if let Ok(mut a) = self.aliases.write() {
                a.remove(&old_key);
            }
            let has_custom = self
                .custom_handlers
                .read()
                .map(|c| c.contains_key(&old_key))
                .unwrap_or(false);
            if !self.builtin_roots.contains(&old_key) && !has_custom {
                if let Ok(mut r) = self.roots.write() {
                    r.remove(&old_key);
                }
            }
        }
    }
}
