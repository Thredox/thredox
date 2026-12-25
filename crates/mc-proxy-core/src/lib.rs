#![forbid(unsafe_code)]

pub mod command;
pub mod crypto_stream;
pub mod error;
pub mod event;
pub mod haproxy;
pub mod health_check;
pub mod i18n;
pub mod limbo;
pub mod mojang;
pub mod permissions;
pub mod plugin;
pub mod plugin_messaging;
pub mod query;
pub mod registry;
pub mod reload;
pub mod router;
pub mod scheduler;
pub mod server;
pub mod session;
pub mod text_component;
pub mod wasm_plugin;

pub use command::{
    current_process_memory_stats, current_process_rss_bytes, detect_container_memory_limit_bytes,
    detect_container_memory_limit_bytes_from, detect_container_memory_limit_bytes_in,
    parse_cgroup_v1_memory_limit, parse_cgroup_v2_memory_max, parse_proc_cgroup_paths,
    parse_server_memory_env, record_memory_metrics, CommandAction, CommandEngine, CommandRegistry,
    ProcessMemoryStats,
};
pub use crypto_stream::{DynamicStream, MAX_ENCRYPTED_WRITE_BUFFER};
pub use error::ProxyError;
pub use event::{EventBus, ProxyEvent, ProxyEventKind};
pub use haproxy::{
    is_trusted_haproxy_peer, parse_haproxy_v1, parse_haproxy_v2, read_haproxy_header,
    read_haproxy_header_for_peer,
};
pub use health_check::{check_backend_tcp, run_health_check_pass, spawn_health_checker};
pub use i18n::{
    bootstrap_lang_files, embedded_id_for_root, embedded_keys, embedded_locales, embedded_raw_toml,
    locale_root, normalize_locale, resolve_embedded_locale, I18nCatalog,
};
pub use limbo::{
    LimboExitReason, LimboHookHandler, LimboHookKind, LimboManager, LimboSessionConfig,
    LimboSessionHandle, LimboWorldRegistry, MAX_LIMBO_COMMAND_QUEUE_CAPACITY,
};
pub use mc_security::IpRateLimiter;
pub use mojang::MojangClient;
pub use permissions::{CommandSource, PermissionManager, PermissionProvider, PermissionTristate};
pub use plugin::{LoadedPluginInfo, PluginManager, ThredoxPlugin};
pub use plugin_messaging::{PluginMessageAction, PluginMessageHandler};
pub use query::{run_query_server, run_query_server_with_context, QueryRuntimeContext};
pub use registry::{
    AcquireSessionOutcome, PlayerInfo, PlayerSessionEvent, RegisteredSessionGuard, SessionRegistry,
    MAX_INTERNAL_QUEUE_CAPACITY,
};
pub use reload::{apply_reloaded_config_to_runtime, reload_and_sync_proxy_state};
pub use router::{evacuate_removed_servers, evacuate_removed_servers_i18n, BackendServer, Router};
pub use scheduler::{Scheduler, TaskBuilder, TaskHandle, TaskOwner};
pub use server::{
    apply_server_icon_to_config, load_validated_server_icon, reload_config_with_icon,
    validate_server_icon_png, ProxyServer,
};
pub use session::play_phase::MAX_PENDING_PROXY_PACKETS;
pub use session::{
    create_actionbar_packet, create_clear_titles_packet, create_disconnect_packet,
    create_disconnect_packet_json, create_disconnect_packet_raw_json,
    create_legacy_player_remove_packet, create_player_remove_packet, create_players_remove_packet,
    create_respawn_from_join_game, create_respawn_packet, create_system_chat_packet,
    create_system_chat_packet_json, create_title_subtitle_packet, create_title_text_packet,
    create_title_times_packet, encode_serverbound_client_settings, flip_legacy_joingame_dimension,
    flip_legacy_respawn_dimension, parse_client_settings_locale, parse_command,
    parse_command_detailed, parse_serverbound_player_chat, track_clientbound_play_packet,
    ChatSessionTracker, ParsedPlayerChat, SessionHandler, SignedChatDecision, SignedChatGuard,
    SignedChatPolicy,
};
pub use text_component::{ParsedTextComponent, TextComponent};
pub use wasm_plugin::{
    LoadedWasmPlugin, WasmPluginManager, WasmPluginMeta, WASM_ABI_VERSION, WASM_MAX_MEMORY_BYTES,
    WASM_MAX_MEMORY_PAGES, WASM_MAX_TABLE_ELEMENTS,
};
