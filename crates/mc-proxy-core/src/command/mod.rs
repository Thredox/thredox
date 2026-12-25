pub mod admin;
pub mod network;
pub mod registry;

pub use crate::permissions::CommandSource;
pub use admin::{
    current_process_memory_stats, current_process_rss_bytes, detect_container_memory_limit_bytes,
    detect_container_memory_limit_bytes_from, detect_container_memory_limit_bytes_in,
    parse_cgroup_v1_memory_limit, parse_cgroup_v2_memory_max, parse_proc_cgroup_paths,
    parse_server_memory_env, record_memory_metrics, ProcessMemoryStats,
};
pub use registry::{CommandRegistry, CustomCommandHandler};

use crate::i18n::I18nCatalog;
use crate::plugin::PluginManager;
use crate::registry::SessionRegistry;
use crate::router::Router;
use crate::text_component::TextComponent;
use arc_swap::ArcSwap;
use mc_config::ProxyConfig;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

/// Maximum depth allowed when expanding chained `[commands.aliases]` entries.
pub const MAX_ALIAS_DEPTH: usize = 8;

#[derive(Debug)]
pub enum CommandAction {
    Reply(String),
    ReplyJson(serde_json::Value),
    SwitchServer {
        target: String,
    },
    SendPlayer {
        target_player: String,
        destination_server: String,
    },
    SendAll {
        from_server: Option<String>,
        destination_server: String,
    },
    Broadcast {
        message: String,
    },
    BroadcastRaw {
        json: String,
    },
    ReloadConfig,
    Shutdown {
        reason: Option<String>,
    },
    Handled,
    PassThrough,
}

pub struct CommandEngine {
    pub(super) config: Arc<ArcSwap<ProxyConfig>>,
    pub(super) router: Arc<Router>,
    pub(super) registry: Arc<SessionRegistry>,
    pub(super) plugin_manager: Arc<PluginManager>,
    pub(super) command_registry: Arc<CommandRegistry>,
    pub(super) i18n: Arc<I18nCatalog>,
    pub(super) limbo_manager: Option<Arc<crate::limbo::LimboManager>>,
    pub(super) start_time: Instant,
    pub(super) base_dir: PathBuf,
}

impl CommandEngine {
    pub fn new(
        config: Arc<ArcSwap<ProxyConfig>>,
        router: Arc<Router>,
        registry: Arc<SessionRegistry>,
        plugin_manager: Arc<PluginManager>,
    ) -> Self {
        let command_registry = plugin_manager.command_registry().clone();
        command_registry.sync_with_config(&config.load());
        let i18n = Arc::new(I18nCatalog::from_config(config.clone()));

        Self {
            config,
            router,
            registry,
            plugin_manager,
            command_registry,
            i18n,
            limbo_manager: None,
            start_time: Instant::now(),
            base_dir: PathBuf::from("."),
        }
    }

    pub fn with_base_dir(mut self, base_dir: impl Into<PathBuf>) -> Self {
        let dir = base_dir.into();
        self.i18n = Arc::new(I18nCatalog::new(self.config.clone(), dir.clone()));
        self.base_dir = dir;
        self
    }

    pub fn with_i18n(mut self, i18n: Arc<I18nCatalog>) -> Self {
        self.i18n = i18n;
        self
    }

    pub fn with_limbo_manager(mut self, limbo_manager: Arc<crate::limbo::LimboManager>) -> Self {
        self.limbo_manager = Some(limbo_manager);
        self
    }

    pub fn i18n(&self) -> &Arc<I18nCatalog> {
        &self.i18n
    }

    fn source_locale(&self, source: &CommandSource) -> Option<String> {
        match source {
            CommandSource::Console => None,
            CommandSource::Player { uuid, .. } => self.registry.get_locale(uuid),
        }
    }

    pub fn command_registry(&self) -> &Arc<CommandRegistry> {
        &self.command_registry
    }

    pub fn has_root(&self, name: &str) -> bool {
        self.command_registry.has_root(name)
    }

    pub fn register_command(&self, name: &str, handler: Option<CustomCommandHandler>) {
        self.command_registry.register_command(name, handler);
    }

    pub fn register_alias(&self, alias: &str, target: &str) {
        self.command_registry.register_alias(alias, target);
    }

    pub(super) fn deny_if_missing_perm(
        &self,
        source: &CommandSource,
        loc: Option<&str>,
        cfg: &ProxyConfig,
        perms: &[&str],
        err_key: &str,
    ) -> Option<CommandAction> {
        let pm = self.plugin_manager.permission_manager();
        let has_any = perms.iter().any(|p| pm.check_permission(source, p, cfg));
        if has_any {
            None
        } else {
            Some(CommandAction::Reply(TextComponent::styled(
                "red",
                &self.i18n.tr(loc, err_key, &[]),
            )))
        }
    }

    fn resolve_alias_chain(&self, initial_trimmed: &str) -> Result<String, String> {
        let mut current = initial_trimmed.to_string();
        let mut visited = HashSet::new();

        for depth in 0..=MAX_ALIAS_DEPTH {
            let parts: Vec<&str> = current.split_whitespace().collect();
            let Some(first) = parts.first() else {
                return Ok(current);
            };
            let cmd = first.to_lowercase();
            let Some(alias_target) = self.command_registry.get_alias(&cmd) else {
                return Ok(current);
            };
            if !visited.insert(cmd.clone()) {
                return Err(format!(
                    "Cyclic command alias detected while expanding '/{cmd}'."
                ));
            }
            if depth >= MAX_ALIAS_DEPTH {
                return Err(format!(
                    "Command alias expansion exceeded maximum depth ({MAX_ALIAS_DEPTH}) at '/{cmd}'."
                ));
            }
            let target_trimmed = alias_target.trim().trim_start_matches('/');
            let args = &parts[1..];
            current = if args.is_empty() {
                target_trimmed.to_string()
            } else if target_trimmed.is_empty() {
                args.join(" ")
            } else {
                format!("{target_trimmed} {}", args.join(" "))
            };
        }

        Err(format!(
            "Command alias expansion exceeded maximum depth ({MAX_ALIAS_DEPTH})."
        ))
    }

    fn needs_blocking_execution(&self, source: &CommandSource, command_line: &str) -> bool {
        if !source.is_console()
            && self
                .plugin_manager
                .permission_manager()
                .has_active_providers()
        {
            return true;
        }
        if !self.command_registry.has_custom_handlers() {
            return false;
        }
        let trimmed = command_line.trim().trim_start_matches('/');
        if trimmed.is_empty() {
            return false;
        }
        let Ok(expanded) = self.resolve_alias_chain(trimmed) else {
            return false;
        };
        let Some(first) = expanded.split_whitespace().next() else {
            return false;
        };
        let cmd = first.to_lowercase();
        self.command_registry.get_handler(&cmd).is_some()
    }

    /// Non-blocking async command dispatcher that offloads WASM/custom command execution
    /// and active permission provider queries onto Tokio's blocking thread pool.
    pub async fn execute_async(
        self: &Arc<Self>,
        source: &CommandSource,
        command_line: &str,
    ) -> CommandAction {
        if !self.needs_blocking_execution(source, command_line) {
            return self.execute(source, command_line);
        }
        let engine = Arc::clone(self);
        let src = source.clone();
        let line = command_line.to_string();
        let span = tracing::Span::current();
        tokio::task::spawn_blocking(move || {
            let _entered = span.enter();
            engine.execute(&src, &line)
        })
        .await
        .unwrap_or_else(|err| {
            tracing::error!(error = %err, "Command execution worker task failed");
            CommandAction::Reply("<red>Command execution error.</red>".into())
        })
    }

    /// Primary execution dispatcher for both console and in-game player commands.
    pub fn execute(&self, source: &CommandSource, command_line: &str) -> CommandAction {
        let loc_opt = self.source_locale(source);
        let loc = loc_opt.as_deref();
        let trimmed = command_line.trim().trim_start_matches('/');
        if trimmed.is_empty() {
            return CommandAction::Reply(self.i18n.tr(loc, "command.empty-input", &[]));
        }

        let expanded = match self.resolve_alias_chain(trimmed) {
            Ok(resolved) => resolved,
            Err(err_msg) => {
                tracing::warn!(command = %trimmed, error = %err_msg, "Aborted command alias expansion");
                return CommandAction::Reply(TextComponent::styled("red", &err_msg));
            }
        };

        let parts: Vec<&str> = expanded.split_whitespace().collect();
        let Some(first) = parts.first() else {
            return CommandAction::Reply(self.i18n.tr(loc, "command.empty-input", &[]));
        };
        let cmd = first.to_lowercase();
        let args = &parts[1..];
        let cfg = self.config.load();

        // 1. Check if a custom plugin handler is registered for this command
        if let Some(handler) = self.command_registry.get_handler(&cmd) {
            return handler(source, args);
        }

        match cmd.as_str() {
            "help" | "?" => self.cmd_help(loc),
            "thredox" | "tdx" => self.cmd_thredox(source, loc, args, &cfg),
            "server" => self.cmd_server(source, loc, args, &cfg),
            "glist" => self.cmd_glist(source, loc, args, &cfg),
            "send" => self.cmd_send(source, loc, args, &cfg),
            "find" => self.cmd_find(source, loc, args, &cfg),
            "alert" => self.cmd_alert(source, loc, args, &cfg),
            "alertraw" => self.cmd_alertraw(source, loc, args, &cfg),
            "servers" => self.cmd_servers(source, loc, &cfg),
            "transfer" => self.cmd_transfer(source, loc, args, &cfg),
            "shutdown" | "stop" | "end" => self.cmd_shutdown(source, loc, args, &cfg),
            "reload" => self.cmd_reload(source, loc, &cfg),
            "list" => self.cmd_glist(source, loc, &[], &cfg),
            _other => {
                if source.is_console() {
                    CommandAction::Reply(TextComponent::styled(
                        "red",
                        &self.i18n.tr(loc, "command.command-does-not-exist", &[]),
                    ))
                } else {
                    CommandAction::PassThrough
                }
            }
        }
    }
}
