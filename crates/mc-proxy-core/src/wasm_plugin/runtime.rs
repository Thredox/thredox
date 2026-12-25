use super::exports::ExportedWasmHooks;
use super::hooks::invoke_zero_arg_hook;
use super::host_api::build_host_linker;
use super::instance_pool::{read_parallel_instance_count, WasmInstancePool};
pub(crate) use super::memory::{
    alloc_and_write_bytes, allocate_guest_slot, free_guest_buffers, read_wasm_bytes,
    read_wasm_string, read_wasm_uuid, write_wasm_bytes, write_wasm_bytes_or_needed,
};
use super::runtime_lock::{ManagedRuntimeGuard, ManagedWasmRuntime};
use super::sandbox::{read_plugin_metadata, sanitize_fallback_id, validate_plugin_metadata};
use super::WASM_ABI_VERSION;
use crate::command::CommandRegistry;
use crate::permissions::PermissionManager;
use crate::registry::SessionRegistry;
use crate::router::Router;
use crate::scheduler::{Scheduler, TaskHandle};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex, Weak};
use tracing::warn;
use uuid::Uuid;

/// Fuel one plugin call may spend. wasmi 2 charges one unit per executed wasm instruction,
/// including the local access and constants its predecessor folded away, so the same plugin
/// code needs almost twice the units it needed before. The limbo example spends about
/// 2.6 million while loading; this budget keeps the head room the earlier 2 million gave it.
pub(crate) const WASM_FUEL_BUDGET: u64 = 4_000_000;
pub(crate) const WASM_PAGE_BYTES: usize = 65_536;
pub const WASM_MAX_MEMORY_PAGES: u32 = 256;
pub const WASM_MAX_MEMORY_BYTES: usize = (WASM_MAX_MEMORY_PAGES as usize) * WASM_PAGE_BYTES;
pub const WASM_MAX_TABLE_ELEMENTS: u32 = 10_000;
pub(crate) const LEGACY_SCRATCH_BASE: usize = 32_768;

/// Builds default `wasmi::StoreLimits` bounding linear memory (16 MiB / 256 pages) and tables.
pub(crate) fn default_wasm_store_limits() -> wasmi::StoreLimits {
    wasmi::StoreLimitsBuilder::new()
        .memory_size(WASM_MAX_MEMORY_BYTES)
        .table_elements(WASM_MAX_TABLE_ELEMENTS as usize)
        .instances(16)
        .tables(16)
        .memories(4)
        .build()
}

pub type WasmCallbackInvoker = Arc<dyn Fn(i32) + Send + Sync>;

/// Persistent WASM store + instance for a loaded plugin.
pub struct WasmPluginRuntime {
    pub(crate) store: wasmi::Store<WasmHostState>,
    pub(crate) instance: wasmi::Instance,
}

/// Host state passed to WASM plugin execution.
pub struct WasmHostState {
    pub plugin_id: String,
    pub plugin_name: String,
    pub plugins_root: PathBuf,
    pub event_cancelled: bool,
    pub deny_reason: Option<String>,
    pub mutated_motd: Option<String>,
    pub max_players_override: Option<i32>,
    pub online_players_override: Option<usize>,
    pub sample_players: Option<Vec<(String, Uuid)>>,
    pub sample_players_modified: bool,
    pub redirected_server: Option<String>,
    pub limbo_world: Option<i32>,
    pub limbo_message: Option<String>,
    pub disconnect_reason: Option<String>,
    pub chat_is_signed: bool,
    pub modified_chat_message: Option<String>,
    pub modified_command: Option<String>,
    pub tab_suggestions: Vec<String>,
    pub tab_modified: bool,
    pub cookie_key: Option<String>,
    pub cookie_key_modified: bool,
    pub cookie_payload: Option<Option<Vec<u8>>>,
    pub cookie_payload_modified: bool,
    pub command_replies: Vec<String>,
    pub current_command_source: Option<(Uuid, String, String, i32)>,
    pub registry: Option<Arc<SessionRegistry>>,
    pub router: Option<Arc<Router>>,
    pub scheduler: Option<Arc<Scheduler>>,
    pub command_registry: Option<Arc<CommandRegistry>>,
    pub permission_manager: Option<Arc<PermissionManager>>,
    pub limbo_manager: Option<Arc<crate::limbo::LimboManager>>,
    pub task_handles: Arc<Mutex<HashMap<i32, TaskHandle>>>,
    pub next_task_id: Arc<AtomicI32>,
    pub registered_commands: Arc<Mutex<Vec<String>>>,
    pub plugin_invoker: Option<WasmCallbackInvoker>,
    pub(crate) pool_weak: Option<Weak<WasmInstancePool>>,
    pub active: Arc<AtomicBool>,
    pub limbo_generic_subscribed: Arc<AtomicBool>,
    pub(crate) limits: wasmi::StoreLimits,
}

pub(crate) struct GuestBuffer {
    pub(crate) ptr: i32,
    pub(crate) len: usize,
    pub(crate) allocated: bool,
}

#[derive(Clone, Default)]
pub(crate) struct HostServices {
    pub(crate) registry: Option<Arc<SessionRegistry>>,
    pub(crate) router: Option<Arc<Router>>,
    pub(crate) scheduler: Option<Arc<Scheduler>>,
    pub(crate) command_registry: Option<Arc<CommandRegistry>>,
    pub(crate) permission_manager: Option<Arc<PermissionManager>>,
    pub(crate) limbo_manager: Option<Arc<crate::limbo::LimboManager>>,
}

pub(crate) struct CommandDispatchServices {
    pub(crate) plugin_name: String,
    pub(crate) pool_weak: Weak<WasmInstancePool>,
    pub(crate) active: Arc<AtomicBool>,
    pub(crate) host: HostServices,
    pub(crate) plugin_invoker: Option<WasmCallbackInvoker>,
}

struct SharedPluginHandles {
    active: Arc<AtomicBool>,
    limbo_generic_subscribed: Arc<AtomicBool>,
    task_handles: Arc<Mutex<HashMap<i32, TaskHandle>>>,
    next_task_id: Arc<AtomicI32>,
    registered_commands: Arc<Mutex<Vec<String>>>,
}

fn instantiate_wasm_runtime(
    engine: &wasmi::Engine,
    module: &wasmi::Module,
    linker: &wasmi::Linker<WasmHostState>,
    plugin_id: &str,
    plugin_name: &str,
    plugins_root: &std::path::Path,
    shared: &SharedPluginHandles,
) -> Result<(Arc<ManagedWasmRuntime>, ExportedWasmHooks), wasmi::Error> {
    let host_state = WasmHostState {
        plugin_id: plugin_id.to_string(),
        plugin_name: plugin_name.to_string(),
        plugins_root: plugins_root.to_path_buf(),
        event_cancelled: false,
        deny_reason: None,
        mutated_motd: None,
        max_players_override: None,
        online_players_override: None,
        sample_players: None,
        sample_players_modified: false,
        redirected_server: None,
        limbo_world: None,
        limbo_message: None,
        disconnect_reason: None,
        chat_is_signed: false,
        modified_chat_message: None,
        modified_command: None,
        tab_suggestions: Vec::new(),
        tab_modified: false,
        cookie_key: None,
        cookie_key_modified: false,
        cookie_payload: None,
        cookie_payload_modified: false,
        command_replies: Vec::new(),
        current_command_source: None,
        registry: None,
        router: None,
        scheduler: None,
        command_registry: None,
        permission_manager: None,
        limbo_manager: None,
        task_handles: shared.task_handles.clone(),
        next_task_id: shared.next_task_id.clone(),
        registered_commands: shared.registered_commands.clone(),
        plugin_invoker: None,
        pool_weak: None,
        active: shared.active.clone(),
        limbo_generic_subscribed: shared.limbo_generic_subscribed.clone(),
        limits: default_wasm_store_limits(),
    };

    let mut store = wasmi::Store::new(engine, host_state);
    store.limiter(|state| &mut state.limits);
    let _ = store.set_fuel(WASM_FUEL_BUDGET);

    let instance = linker.instantiate_and_start(&mut store, module)?;
    let exports = ExportedWasmHooks::detect(&instance, &store);
    let runtime = Arc::new(ManagedWasmRuntime::new(WasmPluginRuntime {
        store,
        instance,
    }));
    Ok((runtime, exports))
}

/// A loaded WebAssembly plugin instance pool with persistent linear memory and sandboxed linker.
pub struct LoadedWasmPlugin {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    pub abi_version: u32,
    pub file_path: Option<PathBuf>,
    pub(crate) pool: Arc<WasmInstancePool>,
    pub(crate) active: Arc<AtomicBool>,
    pub(crate) task_handles: Arc<Mutex<HashMap<i32, TaskHandle>>>,
    pub(crate) registered_commands: Arc<Mutex<Vec<String>>>,
    pub(crate) exported_hooks: ExportedWasmHooks,
    pub(crate) limbo_generic_subscribed: Arc<AtomicBool>,
}

impl LoadedWasmPlugin {
    /// Compiles and initializes a WASM plugin from binary bytecode using a default sandbox dir.
    pub fn from_bytes(
        name: &str,
        version: &str,
        file_path: Option<PathBuf>,
        wasm_bytes: &[u8],
    ) -> Result<Self, wasmi::Error> {
        let plugins_root = file_path
            .as_ref()
            .and_then(|p| p.parent())
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("thredox-wasm-sandbox"));
        Self::from_bytes_with_plugins_dir(name, version, file_path, wasm_bytes, plugins_root)
    }

    /// Compiles and initializes a WASM plugin from binary bytecode with an explicit plugins root directory.
    pub fn from_bytes_with_plugins_dir(
        name: &str,
        version: &str,
        file_path: Option<PathBuf>,
        wasm_bytes: &[u8],
        plugins_root: PathBuf,
    ) -> Result<Self, wasmi::Error> {
        let mut config = wasmi::Config::default();
        config.consume_fuel(true);
        let engine = wasmi::Engine::new(&config);
        let module = wasmi::Module::new(&engine, wasm_bytes)?;
        let linker = build_host_linker(&engine)?;

        let fallback_id = sanitize_fallback_id(name);
        let shared = SharedPluginHandles {
            active: Arc::new(AtomicBool::new(true)),
            limbo_generic_subscribed: Arc::new(AtomicBool::new(false)),
            task_handles: Arc::new(Mutex::new(HashMap::new())),
            next_task_id: Arc::new(AtomicI32::new(1)),
            registered_commands: Arc::new(Mutex::new(Vec::new())),
        };

        let (primary, exported_hooks) = instantiate_wasm_runtime(
            &engine,
            &module,
            &linker,
            &fallback_id,
            name,
            &plugins_root,
            &shared,
        )?;
        shared.limbo_generic_subscribed.store(
            exported_hooks.contains(ExportedWasmHooks::LIMBO_GENERIC_PACKET),
            Ordering::Relaxed,
        );

        let mut resolved_id = fallback_id;
        let mut resolved_name = name.to_string();
        let mut resolved_version = version.to_string();
        let mut resolved_author = String::new();
        let mut resolved_description = String::new();
        let mut resolved_abi = WASM_ABI_VERSION;

        if let Some(meta) = read_plugin_metadata(&primary)? {
            validate_plugin_metadata(&meta)?;
            resolved_id = meta.id;
            resolved_name = meta.name;
            resolved_version = meta.version;
            resolved_author = meta.author;
            resolved_description = meta.description;
            resolved_abi = meta.abi_version;

            let mut rt = primary.lock_blocking();
            rt.store.data_mut().plugin_id = resolved_id.clone();
            rt.store.data_mut().plugin_name = resolved_name.clone();
        }

        let desired_instances = if exported_hooks.contains(ExportedWasmHooks::PARALLEL_INSTANCES) {
            read_parallel_instance_count(&primary)?
        } else {
            1
        };
        let mut extras = Vec::with_capacity(desired_instances.saturating_sub(1));
        for _ in 1..desired_instances {
            let (rt, _) = instantiate_wasm_runtime(
                &engine,
                &module,
                &linker,
                &resolved_id,
                &resolved_name,
                &plugins_root,
                &shared,
            )?;
            extras.push(rt);
        }

        let pool = WasmInstancePool::new(primary, extras, exported_hooks);
        let pool_weak = Arc::downgrade(&pool);
        for rt_arc in pool.instances() {
            let mut rt = rt_arc.lock_blocking();
            rt.store.data_mut().pool_weak = Some(pool_weak.clone());
        }

        Ok(Self {
            id: resolved_id,
            name: resolved_name,
            version: resolved_version,
            author: resolved_author,
            description: resolved_description,
            abi_version: resolved_abi,
            file_path,
            pool,
            active: shared.active,
            task_handles: shared.task_handles,
            registered_commands: shared.registered_commands,
            exported_hooks,
            limbo_generic_subscribed: shared.limbo_generic_subscribed,
        })
    }

    /// Number of parallel execution instances backing this loaded plugin (`1` when sequential).
    pub fn instance_count(&self) -> usize {
        self.pool.len()
    }

    #[inline]
    pub(crate) fn exports_hook(&self, flag: ExportedWasmHooks) -> bool {
        self.exported_hooks.contains(flag)
    }

    pub fn set_plugins_root(&self, root: PathBuf) {
        for rt_arc in self.pool.instances() {
            let mut rt = rt_arc.lock_blocking();
            rt.store.data_mut().plugins_root = root.clone();
        }
    }

    pub fn registered_commands(&self) -> Vec<String> {
        self.registered_commands
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn cancel_tasks(&self) {
        self.active.store(false, Ordering::SeqCst);
        let mut handles = self.task_handles.lock().unwrap_or_else(|e| e.into_inner());
        for (_, handle) in handles.drain() {
            handle.cancel();
        }
    }

    pub(crate) fn call_load_with_services(
        &self,
        services: &HostServices,
    ) -> Result<(), wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::LOAD) {
            return Ok(());
        }
        let invoker = Self::create_invoker(&self.pool, &self.active, &self.name, services.clone());
        for (idx, rt_arc) in self.pool.instances().iter().enumerate() {
            let instance_services = if idx == 0 {
                services.clone()
            } else {
                HostServices {
                    scheduler: None,
                    command_registry: None,
                    ..services.clone()
                }
            };
            let instance_invoker = if idx == 0 {
                Some(invoker.clone())
            } else {
                None
            };
            let mut rt = rt_arc.lock_blocking();
            prepare_host_state(rt.store.data_mut(), &instance_services, instance_invoker);
            let _ = rt.store.set_fuel(WASM_FUEL_BUDGET);
            invoke_zero_arg_hook(&mut rt, "on_load")?;
        }
        Ok(())
    }

    pub fn call_unload(&self) {
        let services = HostServices::default();
        self.call_unload_with_services(&services);
    }

    pub(crate) fn call_unload_with_services(&self, services: &HostServices) {
        if self.exports_hook(ExportedWasmHooks::UNLOAD) {
            for rt_arc in self.pool.instances() {
                let mut rt = rt_arc.lock_blocking();
                prepare_host_state(rt.store.data_mut(), services, None);
                rt.store.data_mut().plugin_invoker = None;
                let _ = rt.store.set_fuel(WASM_FUEL_BUDGET);
                if let Err(err) = invoke_zero_arg_hook(&mut rt, "on_unload") {
                    warn!(
                        plugin = %self.name,
                        id = %self.id,
                        error = %err,
                        "Error executing on_unload hook in WASM plugin"
                    );
                }
            }
        }
        self.cancel_tasks();
    }

    pub(crate) fn prepare_runtime_guard<'a>(
        &'a self,
        services: &HostServices,
    ) -> ManagedRuntimeGuard<'a> {
        let invoker = Self::create_invoker(&self.pool, &self.active, &self.name, services.clone());
        let mut rt = self.pool.acquire();
        prepare_host_state(rt.store.data_mut(), services, Some(invoker));
        let _ = rt.store.set_fuel(WASM_FUEL_BUDGET);
        rt
    }
}

impl Drop for LoadedWasmPlugin {
    fn drop(&mut self) {
        self.cancel_tasks();
    }
}

pub(crate) fn prepare_host_state(
    data: &mut WasmHostState,
    services: &HostServices,
    plugin_invoker: Option<WasmCallbackInvoker>,
) {
    data.event_cancelled = false;
    data.deny_reason = None;
    data.mutated_motd = None;
    data.max_players_override = None;
    data.online_players_override = None;
    data.sample_players = None;
    data.sample_players_modified = false;
    data.redirected_server = None;
    data.limbo_world = None;
    data.limbo_message = None;
    data.disconnect_reason = None;
    data.chat_is_signed = false;
    data.modified_chat_message = None;
    data.modified_command = None;
    data.tab_suggestions.clear();
    data.tab_modified = false;
    data.cookie_key = None;
    data.cookie_key_modified = false;
    data.cookie_payload = None;
    data.cookie_payload_modified = false;
    data.command_replies.clear();
    data.current_command_source = None;
    if services.registry.is_some() {
        data.registry = services.registry.clone();
    }
    if services.router.is_some() {
        data.router = services.router.clone();
    }
    if services.scheduler.is_some() {
        data.scheduler = services.scheduler.clone();
    }
    if services.command_registry.is_some() {
        data.command_registry = services.command_registry.clone();
    }
    if services.permission_manager.is_some() {
        data.permission_manager = services.permission_manager.clone();
    }
    if services.limbo_manager.is_some() {
        data.limbo_manager = services.limbo_manager.clone();
    }
    if plugin_invoker.is_some() {
        data.plugin_invoker = plugin_invoker;
    }
}
