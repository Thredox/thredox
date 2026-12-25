use std::cell::RefCell;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::RwLock;
use uuid::Uuid;

tokio::task_local! {
    static ACTIVE_EVENT_PLAYER_UUID: Uuid;
    static ACTIVE_DISCONNECT_REASON: String;
}

thread_local! {
    static SYNC_EVENT_PLAYER_UUID: RefCell<Option<Uuid>> = const { RefCell::new(None) };
    static SYNC_EVENT_DISCONNECT_REASON: RefCell<Option<String>> = const { RefCell::new(None) };
}

struct SyncEventContextGuard {
    prev_uuid: Option<Uuid>,
    prev_reason: Option<String>,
}

impl Drop for SyncEventContextGuard {
    fn drop(&mut self) {
        SYNC_EVENT_PLAYER_UUID.with(|cell| *cell.borrow_mut() = self.prev_uuid);
        SYNC_EVENT_DISCONNECT_REASON.with(|cell| *cell.borrow_mut() = self.prev_reason.take());
    }
}

/// Temporarily binds `EventBus` task-local metadata on a blocking worker thread.
pub(crate) fn with_sync_event_context<R>(
    player_uuid: Option<Uuid>,
    disconnect_reason: Option<String>,
    f: impl FnOnce() -> R,
) -> R {
    let prev_uuid =
        SYNC_EVENT_PLAYER_UUID.with(|cell| std::mem::replace(&mut *cell.borrow_mut(), player_uuid));
    let prev_reason = SYNC_EVENT_DISCONNECT_REASON
        .with(|cell| std::mem::replace(&mut *cell.borrow_mut(), disconnect_reason));
    let _guard = SyncEventContextGuard {
        prev_uuid,
        prev_reason,
    };
    f()
}

/// Executes an async block with a player UUID attached to the EventBus dispatch context.
pub async fn with_event_player_uuid<F: Future>(uuid: Uuid, fut: F) -> F::Output {
    ACTIVE_EVENT_PLAYER_UUID.scope(uuid, fut).await
}

/// Returns the player UUID associated with the current EventBus dispatch, if bound.
pub fn current_event_player_uuid() -> Option<Uuid> {
    ACTIVE_EVENT_PLAYER_UUID
        .try_with(|id| *id)
        .ok()
        .or_else(|| SYNC_EVENT_PLAYER_UUID.with(|cell| *cell.borrow()))
}

/// Executes an async block with a disconnect reason attached to the EventBus dispatch context.
pub async fn with_event_disconnect_reason<F: Future>(reason: Option<&str>, fut: F) -> F::Output {
    if let Some(trimmed) = reason.map(str::trim).filter(|s| !s.is_empty()) {
        ACTIVE_DISCONNECT_REASON
            .scope(trimmed.to_string(), fut)
            .await
    } else {
        fut.await
    }
}

/// Returns the disconnect reason associated with the current EventBus `Disconnect` dispatch, if bound.
pub fn current_event_disconnect_reason() -> Option<String> {
    ACTIVE_DISCONNECT_REASON
        .try_with(|reason| reason.clone())
        .ok()
        .or_else(|| SYNC_EVENT_DISCONNECT_REASON.with(|cell| cell.borrow().clone()))
}

#[derive(Debug, Clone)]
pub enum ProxyEvent {
    ConnectionHandshake {
        client_addr: SocketAddr,
        protocol_version: i32,
    },
    PreLogin {
        username: String,
        client_addr: SocketAddr,
        allowed: bool,
        deny_reason: Option<String>,
    },
    PlayerConfiguration {
        player_uuid: Uuid,
        username: String,
    },
    ServerPreConnect {
        player_uuid: Uuid,
        target_server: String,
        allowed: bool,
    },
    ServerConnected {
        player_uuid: Uuid,
        server_name: String,
    },
    KickedFromServer {
        player_uuid: Uuid,
        server_name: String,
        kick_reason: String,
        fallback_server: Option<String>,
        cancel_fallback: bool,
        limbo_world: Option<i32>,
        limbo_message: Option<String>,
    },
    Disconnect {
        player_uuid: Uuid,
        username: String,
    },
    ProxyPing {
        motd: String,
        max_players: i32,
        online_players: usize,
        sample_players: Vec<(String, Uuid)>,
    },
    PluginMessage {
        channel: String,
        data: Vec<u8>,
        cancelled: bool,
    },
    CookieRequest {
        player_uuid: Uuid,
        key: String,
        allowed: bool,
    },
    CookieReceive {
        player_uuid: Uuid,
        key: String,
        payload: Option<Vec<u8>>,
        allowed: bool,
    },
    StoreCookie {
        player_uuid: Uuid,
        key: String,
        payload: Vec<u8>,
        allowed: bool,
    },
    ServerLinks {
        player_uuid: Uuid,
        allowed: bool,
    },
    PreTransfer {
        player_uuid: Uuid,
        host: String,
        port: u16,
        allowed: bool,
    },
    /// Fired when client authentication / offline UUID resolution finishes and before initial routing.
    Login {
        player_uuid: Uuid,
        username: String,
        client_addr: SocketAddr,
        is_transferred: bool,
        allowed: bool,
        deny_reason: Option<String>,
    },
    /// Fired after the player completes initial backend login and joins the proxy session registry.
    PostLogin {
        player_uuid: Uuid,
        username: String,
        client_addr: SocketAddr,
        is_transferred: bool,
    },
    /// Fired when a player sends a Play chat message (unsigned messages may be rewritten; signed messages trigger SignedChatGuard on modification).
    PlayerChat {
        player_uuid: Uuid,
        message: String,
        is_signed: bool,
        cancelled: bool,
        modified_message: Option<String>,
    },
    /// Fired when a player issues a command before proxy/backend execution.
    CommandExecute {
        player_uuid: Uuid,
        command: String,
        cancelled: bool,
        modified_command: Option<String>,
    },
    /// Fired when a player requests tab completions; listeners can cancel or append suggestions.
    TabComplete {
        player_uuid: Uuid,
        partial_message: String,
        suggestions: Vec<String>,
        cancelled: bool,
    },
    /// Fired when a client reports a resource pack status (Configuration or Play state).
    ResourcePackResponse {
        player_uuid: Uuid,
        pack_id: Option<Uuid>,
        status: i32,
    },
    /// Fired when a client sends ClientSettings / ClientInformation in Configuration or Play state.
    PlayerSettingsChanged {
        player_uuid: Uuid,
        locale: String,
        view_distance: i8,
        chat_mode: i32,
        chat_colors: bool,
        skin_parts: u8,
        main_hand: i32,
    },
    /// Fired once per server session when a 1.21.4+ client sends `ServerboundPlayerLoaded`.
    PlayerLoaded {
        player_uuid: Uuid,
        server_name: String,
    },
    /// Fired when a backend sends a Login Plugin Request (`0x04`) during InitialLogin.
    LoginPluginMessage {
        player_uuid: Uuid,
        username: String,
        server_name: String,
        channel: String,
        data: Vec<u8>,
        sequence_id: i32,
        response: Option<Vec<u8>>,
    },
    /// Fired when a Legacy Forge client reports its installed mod list (`FML|HS` `ModList`).
    PlayerModInfo {
        player_uuid: Uuid,
        mod_info: mc_protocol::ModInfo,
    },
    /// Fired during proxy startup after plugins and listeners are initialized.
    ProxyInitialize,
    /// Fired during graceful proxy shutdown.
    ProxyShutdown,
}

/// Discriminant tag for [`ProxyEvent`] variants used for zero-allocation listener fast-paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProxyEventKind {
    ConnectionHandshake,
    PreLogin,
    PlayerConfiguration,
    ServerPreConnect,
    ServerConnected,
    KickedFromServer,
    Disconnect,
    ProxyPing,
    PluginMessage,
    CookieRequest,
    CookieReceive,
    StoreCookie,
    ServerLinks,
    PreTransfer,
    Login,
    PostLogin,
    PlayerChat,
    CommandExecute,
    TabComplete,
    ResourcePackResponse,
    PlayerSettingsChanged,
    PlayerLoaded,
    LoginPluginMessage,
    PlayerModInfo,
    ProxyInitialize,
    ProxyShutdown,
}

impl ProxyEvent {
    /// Returns the lightweight [`ProxyEventKind`] tag for this event instance.
    #[inline]
    pub const fn kind(&self) -> ProxyEventKind {
        match self {
            Self::ConnectionHandshake { .. } => ProxyEventKind::ConnectionHandshake,
            Self::PreLogin { .. } => ProxyEventKind::PreLogin,
            Self::PlayerConfiguration { .. } => ProxyEventKind::PlayerConfiguration,
            Self::ServerPreConnect { .. } => ProxyEventKind::ServerPreConnect,
            Self::ServerConnected { .. } => ProxyEventKind::ServerConnected,
            Self::KickedFromServer { .. } => ProxyEventKind::KickedFromServer,
            Self::Disconnect { .. } => ProxyEventKind::Disconnect,
            Self::ProxyPing { .. } => ProxyEventKind::ProxyPing,
            Self::PluginMessage { .. } => ProxyEventKind::PluginMessage,
            Self::CookieRequest { .. } => ProxyEventKind::CookieRequest,
            Self::CookieReceive { .. } => ProxyEventKind::CookieReceive,
            Self::StoreCookie { .. } => ProxyEventKind::StoreCookie,
            Self::ServerLinks { .. } => ProxyEventKind::ServerLinks,
            Self::PreTransfer { .. } => ProxyEventKind::PreTransfer,
            Self::Login { .. } => ProxyEventKind::Login,
            Self::PostLogin { .. } => ProxyEventKind::PostLogin,
            Self::PlayerChat { .. } => ProxyEventKind::PlayerChat,
            Self::CommandExecute { .. } => ProxyEventKind::CommandExecute,
            Self::TabComplete { .. } => ProxyEventKind::TabComplete,
            Self::ResourcePackResponse { .. } => ProxyEventKind::ResourcePackResponse,
            Self::PlayerSettingsChanged { .. } => ProxyEventKind::PlayerSettingsChanged,
            Self::PlayerLoaded { .. } => ProxyEventKind::PlayerLoaded,
            Self::LoginPluginMessage { .. } => ProxyEventKind::LoginPluginMessage,
            Self::PlayerModInfo { .. } => ProxyEventKind::PlayerModInfo,
            Self::ProxyInitialize => ProxyEventKind::ProxyInitialize,
            Self::ProxyShutdown => ProxyEventKind::ProxyShutdown,
        }
    }
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type AsyncEventHandler =
    Arc<dyn for<'a> Fn(&'a mut ProxyEvent) -> BoxFuture<'a, ()> + Send + Sync>;

struct PrioritizedHandler {
    priority: i16,
    handler: AsyncEventHandler,
}

/// Asynchronous EventBus supporting integer priority ordering (priority: i16, lower numbers execute first)
/// and mutable events supporting async await, cancellation, and payload transformation.
#[derive(Default)]
pub struct EventBus {
    handlers: Arc<RwLock<Vec<PrioritizedHandler>>>,
    listener_count: AtomicUsize,
    native_listener_count: AtomicUsize,
    wasm_bridge_hooked: AtomicBool,
    wasm_hook_mask: AtomicU64,
}

impl EventBus {
    pub fn new() -> Self {
        Self {
            handlers: Arc::new(RwLock::new(Vec::new())),
            listener_count: AtomicUsize::new(0),
            native_listener_count: AtomicUsize::new(0),
            wasm_bridge_hooked: AtomicBool::new(false),
            wasm_hook_mask: AtomicU64::new(0),
        }
    }

    #[inline]
    pub fn listener_count(&self) -> usize {
        self.listener_count.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn has_listeners(&self) -> bool {
        self.listener_count.load(Ordering::Relaxed) > 0
    }

    /// Returns `true` if any native listener or an active hooked WASM plugin handles `kind`.
    #[inline]
    pub fn has_listeners_for(&self, kind: ProxyEventKind) -> bool {
        if self.native_listener_count.load(Ordering::Acquire) > 0 {
            return true;
        }
        if !self.wasm_bridge_hooked.load(Ordering::Acquire) {
            return false;
        }
        let Some(flag) =
            crate::wasm_plugin::exports::ExportedWasmHooks::from_proxy_event_kind(kind)
        else {
            return false;
        };
        (self.wasm_hook_mask.load(Ordering::Acquire) & flag.bits()) != 0
    }

    /// Fast-path check indicating whether any native or WASM plugin listens for `ProxyEvent::PluginMessage`.
    #[inline]
    pub fn has_plugin_message_listeners(&self) -> bool {
        self.has_listeners_for(ProxyEventKind::PluginMessage)
    }

    async fn push_handler(&self, priority: i16, handler: AsyncEventHandler, is_wasm_bridge: bool) {
        let mut list = self.handlers.write().await;
        list.push(PrioritizedHandler { priority, handler });
        list.sort_by_key(|h| h.priority);
        self.listener_count.store(list.len(), Ordering::Release);
        if is_wasm_bridge {
            self.wasm_bridge_hooked.store(true, Ordering::Release);
        } else {
            self.native_listener_count.fetch_add(1, Ordering::Release);
        }
    }

    pub(crate) async fn register_wasm_bridge<F>(&self, priority: i16, handler: F)
    where
        F: for<'a> Fn(&'a mut ProxyEvent) -> BoxFuture<'a, ()> + Send + Sync + 'static,
    {
        self.push_handler(priority, Arc::new(handler), true).await;
    }

    pub(crate) fn set_wasm_hook_mask(&self, mask: u64) {
        self.wasm_hook_mask.store(mask, Ordering::Release);
    }

    /// Registers an asynchronous event listener with specified priority (lower numbers execute first).
    /// Listeners return a pinned Future and can perform async I/O before mutating event state.
    pub async fn register<F>(&self, priority: i16, handler: F)
    where
        F: for<'a> Fn(&'a mut ProxyEvent) -> BoxFuture<'a, ()> + Send + Sync + 'static,
    {
        self.push_handler(priority, Arc::new(handler), false).await;
    }

    /// Registers a synchronous event listener with specified priority for backward compatibility and WASM integration.
    pub async fn register_sync<F>(&self, priority: i16, handler: F)
    where
        F: Fn(&mut ProxyEvent) + Send + Sync + 'static,
    {
        let wrapped: AsyncEventHandler = Arc::new(move |event| {
            handler(event);
            Box::pin(std::future::ready(()))
        });
        self.push_handler(priority, wrapped, false).await;
    }

    /// Removes all registered listeners and resets listener counters to zero.
    pub async fn clear(&self) {
        let mut list = self.handlers.write().await;
        list.clear();
        self.listener_count.store(0, Ordering::Release);
        self.native_listener_count.store(0, Ordering::Release);
        self.wasm_bridge_hooked.store(false, Ordering::Release);
        self.wasm_hook_mask.store(0, Ordering::Release);
    }

    /// Dispatches an event to all registered listeners in order of priority,
    /// awaiting each listener asynchronously and allowing mutable modifications to event state.
    #[inline]
    pub async fn post(&self, event: &mut ProxyEvent) {
        if self.listener_count.load(Ordering::Relaxed) == 0 {
            return;
        }
        let handlers = {
            let list = self.handlers.read().await;
            if list.is_empty() {
                return;
            }
            list.iter().map(|h| h.handler.clone()).collect::<Vec<_>>()
        };
        for handler in handlers {
            (handler)(event).await;
        }
    }
}
