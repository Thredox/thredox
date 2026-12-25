mod blocking_gate;
pub(crate) mod exports;
pub mod hooks;
pub mod host_api;
mod instance_pool;
pub mod memory;
pub mod runtime;
mod runtime_lock;
pub mod sandbox;

pub(crate) use blocking_gate::spawn_wasm_blocking_bounded;
pub use blocking_gate::{
    inflight_wasm_blocking_count, wasm_blocking_offload_count, MAX_INFLIGHT_WASM_BLOCKING,
};
pub use instance_pool::MAX_WASM_PARALLEL_INSTANCES;
pub use runtime::{
    LoadedWasmPlugin, WasmCallbackInvoker, WasmHostState, WasmPluginRuntime, WASM_MAX_MEMORY_BYTES,
    WASM_MAX_MEMORY_PAGES, WASM_MAX_TABLE_ELEMENTS,
};

use crate::command::CommandRegistry;
use crate::event::EventBus;
use crate::permissions::PermissionManager;
use crate::plugin::LoadedPluginInfo;
use crate::registry::SessionRegistry;
use crate::router::Router;
use crate::scheduler::Scheduler;
use arc_swap::ArcSwap;
use runtime::HostServices;
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, RwLock};
use tracing::{error, info, warn};

pub const WASM_ABI_VERSION: u32 = 1;

/// Metadata exported by an ABI v1 WASM plugin via `thredox_plugin_meta()`.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct WasmPluginMeta {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    pub abi_version: u32,
}

/// Manages discovery, loading, reloading, and event dispatch for external WASM plugins.
pub struct WasmPluginManager {
    plugins_dir: PathBuf,
    pub(crate) plugins: Arc<ArcSwap<Vec<Arc<LoadedWasmPlugin>>>>,
    reload_lock: tokio::sync::Mutex<()>,
    pub(crate) registry: Arc<SessionRegistry>,
    pub(crate) router: Arc<Router>,
    pub(crate) event_bus: Arc<EventBus>,
    pub(crate) scheduler: Arc<Scheduler>,
    pub(crate) command_registry: Arc<RwLock<Arc<CommandRegistry>>>,
    pub(crate) permission_manager: Arc<RwLock<Option<Arc<PermissionManager>>>>,
    pub(crate) limbo_manager: Arc<RwLock<Arc<crate::limbo::LimboManager>>>,
    pub(crate) event_bus_hooked: AtomicBool,
    pub(crate) limbo_hooked: AtomicBool,
}

impl WasmPluginManager {
    pub fn new(
        plugins_dir: PathBuf,
        registry: Arc<SessionRegistry>,
        router: Arc<Router>,
        event_bus: Arc<EventBus>,
        scheduler: Arc<Scheduler>,
    ) -> Self {
        Self {
            plugins_dir,
            plugins: Arc::new(ArcSwap::from_pointee(Vec::new())),
            reload_lock: tokio::sync::Mutex::new(()),
            registry,
            router,
            event_bus,
            scheduler,
            command_registry: Arc::new(RwLock::new(Arc::new(CommandRegistry::new()))),
            permission_manager: Arc::new(RwLock::new(None)),
            limbo_manager: Arc::new(RwLock::new(Arc::new(crate::limbo::LimboManager::new()))),
            event_bus_hooked: AtomicBool::new(false),
            limbo_hooked: AtomicBool::new(false),
        }
    }

    pub fn set_limbo_manager(&self, mgr: Arc<crate::limbo::LimboManager>) {
        let mut guard = self
            .limbo_manager
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *guard = mgr;
    }

    pub fn limbo_manager(&self) -> Arc<crate::limbo::LimboManager> {
        self.limbo_manager
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn limbo_manager_slot(&self) -> Arc<RwLock<Arc<crate::limbo::LimboManager>>> {
        self.limbo_manager.clone()
    }

    pub fn attach_host_services(
        &self,
        command_registry: Arc<CommandRegistry>,
        permission_manager: Arc<PermissionManager>,
    ) {
        {
            let mut cr_guard = self
                .command_registry
                .write()
                .unwrap_or_else(|e| e.into_inner());
            command_registry.merge_from(&cr_guard);
            *cr_guard = command_registry;
        }
        {
            let mut pm_guard = self
                .permission_manager
                .write()
                .unwrap_or_else(|e| e.into_inner());
            *pm_guard = Some(permission_manager);
        }
    }

    fn current_command_registry(&self) -> Arc<CommandRegistry> {
        self.command_registry
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn current_permission_manager(&self) -> Option<Arc<PermissionManager>> {
        self.permission_manager
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn current_services(&self) -> HostServices {
        HostServices {
            registry: Some(self.registry.clone()),
            router: Some(self.router.clone()),
            scheduler: Some(self.scheduler.clone()),
            command_registry: Some(self.current_command_registry()),
            permission_manager: self.current_permission_manager(),
            limbo_manager: Some(self.limbo_manager()),
        }
    }

    /// Unloads a batch of active WASM plugins, cancelling only their owned scheduler tasks.
    async fn unload_plugin_batch(&self, batch: Vec<Arc<LoadedWasmPlugin>>) {
        if batch.is_empty() {
            return;
        }
        let cmd_reg = self.current_command_registry();
        let limbo = self.limbo_manager();
        let scheduler = self.scheduler.clone();
        let services = self.current_services();
        let span = tracing::Span::current();
        let _ = tokio::task::spawn_blocking(move || {
            let _entered = span.enter();
            for plugin in &batch {
                cleanup_single_plugin(plugin, &cmd_reg, &limbo, &scheduler, Some(&services));
            }
        })
        .await;
    }

    pub(crate) fn sync_event_bus_wasm_hooks(&self) {
        let guard = self.plugins.load();
        let combined = guard
            .iter()
            .fold(exports::ExportedWasmHooks::default(), |acc, plugin| {
                acc.union(plugin.exported_hooks)
            });
        self.event_bus.set_wasm_hook_mask(combined.bits());
    }

    /// Unloads all active WASM plugins, cancelling only plugin-owned tasks and unregistering commands.
    async fn unload_existing_plugins(&self) {
        let existing = self.plugins.swap(Arc::new(Vec::new()));
        self.sync_event_bus_wasm_hooks();
        let batch: Vec<Arc<LoadedWasmPlugin>> = existing.iter().cloned().collect();
        self.unload_plugin_batch(batch).await;
    }

    /// Unloads a single active WASM plugin matching `plugin_id`, preserving other plugins and Core tasks.
    pub async fn unload_plugin(&self, plugin_id: &str) -> bool {
        let _reload_guard = self.reload_lock.lock().await;
        let mut removed = Vec::new();
        self.plugins.rcu(|current| {
            removed.clear();
            let mut retained = Vec::with_capacity(current.len());
            for plugin in current.iter() {
                if plugin.id == plugin_id {
                    removed.push(Arc::clone(plugin));
                } else {
                    retained.push(Arc::clone(plugin));
                }
            }
            retained
        });
        self.sync_event_bus_wasm_hooks();
        if removed.is_empty() {
            return false;
        }
        self.unload_plugin_batch(removed).await;
        true
    }

    /// Reads and compiles all `*.wasm` plugins from `plugins_dir` without invoking `on_load` yet.
    fn compile_plugins_from_dir(plugins_dir: &std::path::Path) -> Option<Vec<LoadedWasmPlugin>> {
        if !plugins_dir.exists() {
            if let Err(e) = std::fs::create_dir_all(plugins_dir) {
                warn!(dir = ?plugins_dir, error = %e, "Could not create plugins directory");
                return None;
            }
        }

        let entries = match std::fs::read_dir(plugins_dir) {
            Ok(e) => e,
            Err(e) => {
                warn!(dir = ?plugins_dir, error = %e, "Failed reading plugins directory");
                return None;
            }
        };

        let mut wasm_paths: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().and_then(|s| s.to_str()) == Some("wasm"))
            .collect();
        wasm_paths.sort();

        if wasm_paths.is_empty() {
            return Some(Vec::new());
        }

        let mut compiled = Vec::with_capacity(wasm_paths.len());
        for path in wasm_paths {
            let file_stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("unknown")
                .to_string();

            match std::fs::read(&path) {
                Ok(bytes) => {
                    match LoadedWasmPlugin::from_bytes_with_plugins_dir(
                        &file_stem,
                        "1.0.0",
                        Some(path.clone()),
                        &bytes,
                        plugins_dir.to_path_buf(),
                    ) {
                        Ok(plugin) => compiled.push(plugin),
                        Err(e) => {
                            error!(plugin = %file_stem, path = ?path, error = %e, "Failed loading WASM module");
                        }
                    }
                }
                Err(e) => {
                    error!(path = ?path, error = %e, "Failed reading WASM plugin file");
                }
            }
        }
        Some(compiled)
    }

    async fn load_plugins_locked(&self) -> usize {
        let dir = self.plugins_dir.clone();
        let span = tracing::Span::current();
        let compiled_opt = tokio::task::spawn_blocking(move || {
            let _entered = span.enter();
            Self::compile_plugins_from_dir(&dir)
        })
        .await
        .ok()
        .flatten();
        self.unload_existing_plugins().await;

        let Some(compiled) = compiled_opt else {
            return 0;
        };
        if compiled.is_empty() {
            self.plugins.store(Arc::new(Vec::new()));
            self.sync_event_bus_wasm_hooks();
            return 0;
        }

        let services = HostServices {
            registry: Some(self.registry.clone()),
            router: Some(self.router.clone()),
            scheduler: Some(self.scheduler.clone()),
            command_registry: Some(self.current_command_registry()),
            permission_manager: self.current_permission_manager(),
            limbo_manager: Some(self.limbo_manager()),
        };
        let limbo = self.limbo_manager();
        let cmd_reg = self.current_command_registry();
        let scheduler = self.scheduler.clone();
        let span = tracing::Span::current();
        let loaded = tokio::task::spawn_blocking(move || {
            let _entered = span.enter();
            let mut loaded = Vec::with_capacity(compiled.len());
            for plugin in compiled {
                match plugin.call_load_with_services(&services) {
                    Ok(()) => {
                        info!(
                            id = %plugin.id,
                            plugin = %plugin.name,
                            version = %plugin.version,
                            instances = plugin.instance_count(),
                            "Loaded WASM plugin successfully"
                        );
                        loaded.push(Arc::new(plugin));
                    }
                    Err(e) => {
                        cleanup_single_plugin(&plugin, &cmd_reg, &limbo, &scheduler, None);
                        error!(
                            plugin = %plugin.name,
                            error = %e,
                            "Failed to execute on_load hook in WASM plugin"
                        );
                    }
                }
            }
            loaded
        })
        .await
        .unwrap_or_default();

        let count = loaded.len();
        self.plugins.store(Arc::new(loaded));
        self.sync_event_bus_wasm_hooks();
        if count > 0 {
            self.hook_event_bus().await;
            self.hook_limbo();
        }
        count
    }

    /// Gracefully unloads all active WASM plugins during proxy shutdown, calling `on_unload`.
    pub async fn shutdown_plugins(&self) {
        let _reload_guard = self.reload_lock.lock().await;
        self.unload_existing_plugins().await;
    }

    /// Automatically scans `plugins_dir` for `*.wasm` files and loads them.
    pub async fn load_plugins(&self) -> usize {
        let _reload_guard = self.reload_lock.lock().await;
        self.load_plugins_locked().await
    }

    /// Reloads all WASM plugins from disk, cleanly unregistering commands and cancelling tasks.
    pub async fn reload_plugins(&self) -> usize {
        let _reload_guard = self.reload_lock.lock().await;
        info!(
            "Hot-reloading WASM plugins from directory: {:?}",
            self.plugins_dir
        );
        self.load_plugins_locked().await
    }

    /// Registers a pre-compiled plugin (e.g. for testing).
    pub fn add_plugin(&self, plugin: LoadedWasmPlugin) {
        plugin.set_plugins_root(self.plugins_dir.clone());
        let services = HostServices {
            registry: Some(self.registry.clone()),
            router: Some(self.router.clone()),
            scheduler: Some(self.scheduler.clone()),
            command_registry: Some(self.current_command_registry()),
            permission_manager: self.current_permission_manager(),
            limbo_manager: Some(self.limbo_manager()),
        };
        let _ = plugin.call_load_with_services(&services);
        let plugin = Arc::new(plugin);
        self.plugins.rcu(|current| {
            let mut next = Vec::with_capacity(current.len() + 1);
            next.extend(current.iter().cloned());
            next.push(Arc::clone(&plugin));
            next
        });
        self.sync_event_bus_wasm_hooks();
    }

    /// Returns list of loaded WASM plugin names and versions.
    pub fn loaded_plugins(&self) -> Vec<(String, String)> {
        let guard = self.plugins.load();
        guard
            .iter()
            .map(|p| (p.name.clone(), p.version.clone()))
            .collect()
    }

    /// Returns rich metadata descriptors for all loaded WASM plugins.
    pub fn loaded_plugins_detailed(&self) -> Vec<LoadedPluginInfo> {
        let guard = self.plugins.load();
        guard
            .iter()
            .map(|p| LoadedPluginInfo {
                id: p.id.clone(),
                name: p.name.clone(),
                version: p.version.clone(),
                author: p.author.clone(),
                description: p.description.clone(),
                is_wasm: true,
            })
            .collect()
    }

    /// Synchronous variant for command inspect without async scheduler.
    pub fn loaded_plugins_sync(&self) -> Vec<(String, String)> {
        self.loaded_plugins()
    }
}

fn cleanup_single_plugin(
    plugin: &LoadedWasmPlugin,
    cmd_reg: &CommandRegistry,
    limbo: &crate::limbo::LimboManager,
    scheduler: &Scheduler,
    services: Option<&HostServices>,
) {
    let cmds = plugin.registered_commands();
    cmd_reg.unregister_commands(&cmds);
    if let Some(svc) = services {
        plugin.call_unload_with_services(svc);
    } else {
        plugin.cancel_tasks();
    }
    scheduler.cancel_by_owner_sync(&plugin.id);
    limbo.clear_kick_rules_by_owner(&plugin.id);
    limbo.worlds().destroy_worlds_by_owner(&plugin.id);
}
