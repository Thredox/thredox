use crate::command::CommandRegistry;
use crate::event::EventBus;
use crate::permissions::{PermissionManager, PermissionProvider, PermissionTristate};
use crate::scheduler::Scheduler;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use uuid::Uuid;

/// Rich descriptor for a loaded native or WASM plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedPluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    pub is_wasm: bool,
}

/// Trait defining a Thredox extension plugin.
pub trait ThredoxPlugin: Send + Sync {
    fn id(&self) -> &str {
        self.name()
    }
    fn name(&self) -> &str;
    fn version(&self) -> &str;
    fn author(&self) -> &str {
        "Thredox Contributors"
    }
    fn description(&self) -> &str {
        ""
    }
    fn on_load(&self, _event_bus: &Arc<EventBus>) {}
}

/// Built-in core plugin for Thredox proxy lifecycle management.
pub struct ThredoxCorePlugin;

impl ThredoxPlugin for ThredoxCorePlugin {
    fn name(&self) -> &str {
        "thredox-core"
    }

    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }

    fn author(&self) -> &str {
        "Thredox Contributors"
    }

    fn description(&self) -> &str {
        "Built-in core proxy lifecycle plugin"
    }

    fn on_load(&self, _event_bus: &Arc<EventBus>) {}
}

struct WasmPermissionBridge {
    wasm_manager: Arc<RwLock<Option<Arc<crate::wasm_plugin::WasmPluginManager>>>>,
}

impl PermissionProvider for WasmPermissionBridge {
    fn check(&self, uuid: Uuid, username: &str, node: &str) -> PermissionTristate {
        let mgr = {
            let guard = self.wasm_manager.read().unwrap_or_else(|e| e.into_inner());
            guard.clone()
        };
        if let Some(wasm) = mgr {
            wasm.check(uuid, username, node)
        } else {
            PermissionTristate::Undefined
        }
    }

    fn is_active(&self) -> bool {
        let mgr = {
            let guard = self.wasm_manager.read().unwrap_or_else(|e| e.into_inner());
            guard.clone()
        };
        mgr.is_some_and(|wasm| wasm.has_permission_plugins())
    }
}

/// Manages registered proxy plugins and their lifecycle.
pub struct PluginManager {
    plugins: Arc<RwLock<Vec<Box<dyn ThredoxPlugin>>>>,
    event_bus: Arc<EventBus>,
    scheduler: Arc<Scheduler>,
    permission_manager: Arc<PermissionManager>,
    command_registry: Arc<CommandRegistry>,
    wasm_manager: Arc<RwLock<Option<Arc<crate::wasm_plugin::WasmPluginManager>>>>,
    wasm_provider_registered: AtomicBool,
}

impl PluginManager {
    pub fn new(event_bus: Arc<EventBus>, scheduler: Arc<Scheduler>) -> Self {
        let core_plugin: Box<dyn ThredoxPlugin> = Box::new(ThredoxCorePlugin);
        core_plugin.on_load(&event_bus);
        Self {
            plugins: Arc::new(RwLock::new(vec![core_plugin])),
            event_bus,
            scheduler,
            permission_manager: Arc::new(PermissionManager::new()),
            command_registry: Arc::new(CommandRegistry::new()),
            wasm_manager: Arc::new(RwLock::new(None)),
            wasm_provider_registered: AtomicBool::new(false),
        }
    }

    pub fn scheduler(&self) -> &Arc<Scheduler> {
        &self.scheduler
    }

    pub fn permission_manager(&self) -> &Arc<PermissionManager> {
        &self.permission_manager
    }

    pub fn command_registry(&self) -> &Arc<CommandRegistry> {
        &self.command_registry
    }

    pub fn register_permission_provider(&self, provider: Arc<dyn PermissionProvider>) {
        self.permission_manager.register_provider(provider);
    }

    pub fn set_wasm_manager(&self, wasm_mgr: Arc<crate::wasm_plugin::WasmPluginManager>) {
        wasm_mgr.attach_host_services(
            self.command_registry.clone(),
            self.permission_manager.clone(),
        );
        {
            let mut guard = self.wasm_manager.write().unwrap_or_else(|e| e.into_inner());
            *guard = Some(wasm_mgr);
        }
        if !self.wasm_provider_registered.swap(true, Ordering::SeqCst) {
            self.permission_manager
                .register_provider(Arc::new(WasmPermissionBridge {
                    wasm_manager: self.wasm_manager.clone(),
                }));
        }
    }

    pub fn wasm_manager(&self) -> Option<Arc<crate::wasm_plugin::WasmPluginManager>> {
        let guard = self.wasm_manager.read().unwrap_or_else(|e| e.into_inner());
        guard.clone()
    }

    pub fn wasm_manager_sync(&self) -> Option<Arc<crate::wasm_plugin::WasmPluginManager>> {
        self.wasm_manager()
    }

    pub fn register_plugin(&self, plugin: Box<dyn ThredoxPlugin>) {
        plugin.on_load(&self.event_bus);
        let mut list = self.plugins.write().unwrap_or_else(|e| e.into_inner());
        list.push(plugin);
    }

    pub fn loaded_plugins(&self) -> Vec<(String, String)> {
        self.loaded_plugins_sync()
    }

    pub fn loaded_plugins_sync(&self) -> Vec<(String, String)> {
        let mut result = {
            let list = self.plugins.read().unwrap_or_else(|e| e.into_inner());
            list.iter()
                .map(|p| (p.name().to_string(), p.version().to_string()))
                .collect::<Vec<_>>()
        };
        let wasm_mgr = self.wasm_manager();
        if let Some(wasm) = wasm_mgr {
            result.extend(wasm.loaded_plugins());
        }
        result
    }

    pub fn loaded_plugins_detailed(&self) -> Vec<LoadedPluginInfo> {
        let mut result = {
            let list = self.plugins.read().unwrap_or_else(|e| e.into_inner());
            list.iter()
                .map(|p| LoadedPluginInfo {
                    id: p.id().to_string(),
                    name: p.name().to_string(),
                    version: p.version().to_string(),
                    author: p.author().to_string(),
                    description: p.description().to_string(),
                    is_wasm: false,
                })
                .collect::<Vec<_>>()
        };
        if let Some(wasm) = self.wasm_manager() {
            result.extend(wasm.loaded_plugins_detailed());
        }
        result
    }

    pub fn event_bus(&self) -> &Arc<EventBus> {
        &self.event_bus
    }

    /// Gracefully unloads all managed plugins (including WASM `on_unload` hooks).
    pub async fn shutdown_plugins(&self) {
        if let Some(wasm) = self.wasm_manager() {
            wasm.shutdown_plugins().await;
        }
    }
}
