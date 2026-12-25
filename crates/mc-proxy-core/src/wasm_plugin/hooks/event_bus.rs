use super::super::blocking_gate::{spawn_wasm_task, WasmBlockingLane};
use super::super::exports::ExportedWasmHooks;
use super::super::runtime::{HostServices, LoadedWasmPlugin};
use super::super::WasmPluginManager;
use crate::event::ProxyEvent;
use crate::permissions::{PermissionProvider, PermissionTristate};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tracing::{debug, error};
use uuid::Uuid;

pub(crate) fn plugin_handles_proxy_event(plugin: &LoadedWasmPlugin, event: &ProxyEvent) -> bool {
    ExportedWasmHooks::from_proxy_event_kind(event.kind())
        .is_some_and(|flag| plugin.exports_hook(flag))
}

fn check_permission_across_plugins(
    plugins: &[Arc<LoadedWasmPlugin>],
    uuid: Uuid,
    node: &str,
    services: &HostServices,
) -> PermissionTristate {
    for p in plugins {
        match p.check_permission_with_services(uuid, node, services) {
            Ok(PermissionTristate::Undefined) => continue,
            Ok(decided) => return decided,
            Err(e) => {
                error!(
                    plugin = %p.name,
                    node = %node,
                    error = %e,
                    "Error calling on_permission_check hook in WASM plugin"
                );
            }
        }
    }
    PermissionTristate::Undefined
}

pub(crate) fn dispatch_proxy_event(
    plugins_guard: &[std::sync::Arc<LoadedWasmPlugin>],
    services: &HostServices,
    event: &mut ProxyEvent,
) {
    match event {
        ProxyEvent::PreLogin {
            username,
            client_addr,
            allowed,
            deny_reason,
        } => {
            let ip_str = client_addr.ip().to_string();
            for p in plugins_guard {
                match p.dispatch_pre_login(username, &ip_str, services) {
                    Ok(outcome) => {
                        if let Some(reason) = outcome.deny_reason {
                            *deny_reason = Some(reason);
                        }
                        if outcome.cancelled {
                            debug!(
                                plugin = %p.name,
                                user = %username,
                                "PreLogin cancelled by WASM plugin"
                            );
                            *allowed = false;
                            break;
                        }
                    }
                    Err(e) => {
                        error!(plugin = %p.name, error = %e, "Error calling on_pre_login hook");
                    }
                }
            }
        }
        ProxyEvent::ProxyPing {
            motd,
            max_players,
            online_players,
            sample_players,
        } => {
            let online_i32 = (*online_players).min(i32::MAX as usize) as i32;
            for p in plugins_guard {
                match p.dispatch_proxy_ping(
                    motd,
                    online_i32,
                    *max_players,
                    sample_players,
                    services,
                ) {
                    Ok(outcome) => {
                        if let Some(new_motd) = outcome.mutated_motd {
                            *motd = new_motd;
                        }
                        if let Some(new_max) = outcome.max_players {
                            *max_players = new_max;
                        }
                        if let Some(new_online) = outcome.online_players {
                            *online_players = new_online;
                        }
                        if let Some(new_samples) = outcome.sample_players {
                            *sample_players = new_samples;
                        }
                    }
                    Err(e) => {
                        error!(plugin = %p.name, error = %e, "Error calling on_proxy_ping hook");
                    }
                }
            }
        }
        ProxyEvent::ServerPreConnect {
            allowed,
            player_uuid,
            target_server,
        } => {
            for p in plugins_guard {
                match p.dispatch_server_pre_connect(*player_uuid, target_server, services) {
                    Ok(outcome) => {
                        if let Some(redirected) = outcome.redirected_server {
                            *target_server = redirected;
                        }
                        if outcome.cancelled {
                            debug!(
                                plugin = %p.name,
                                uuid = %player_uuid,
                                "ServerPreConnect cancelled by WASM plugin"
                            );
                            *allowed = false;
                            break;
                        }
                    }
                    Err(e) => {
                        error!(plugin = %p.name, error = %e, "Error calling on_server_pre_connect hook");
                    }
                }
            }
        }
        ProxyEvent::ServerConnected {
            player_uuid,
            server_name,
        } => {
            for p in plugins_guard {
                if let Err(e) = p.dispatch_server_connected(*player_uuid, server_name, services) {
                    error!(plugin = %p.name, error = %e, "Error calling on_server_connected hook");
                }
            }
        }
        ProxyEvent::KickedFromServer {
            player_uuid,
            server_name,
            kick_reason,
            fallback_server,
            limbo_world,
            limbo_message,
            cancel_fallback,
        } => {
            for p in plugins_guard {
                match p.dispatch_kicked_from_server(
                    *player_uuid,
                    server_name,
                    kick_reason,
                    services,
                ) {
                    Ok(outcome) => {
                        if let Some(wid) = outcome.limbo_world {
                            *limbo_world = Some(wid);
                            *limbo_message = outcome.limbo_message;
                            *fallback_server = None;
                            *cancel_fallback = false;
                            break;
                        }
                        if let Some(redirected) = outcome.redirected_server {
                            *fallback_server = Some(redirected);
                        }
                        if outcome.cancelled {
                            debug!(
                                plugin = %p.name,
                                uuid = %player_uuid,
                                "KickedFromServer fallback cancelled by WASM plugin"
                            );
                            *cancel_fallback = true;
                            break;
                        }
                    }
                    Err(e) => {
                        error!(plugin = %p.name, error = %e, "Error calling on_kicked_from_server hook");
                    }
                }
            }
        }
        ProxyEvent::Disconnect {
            player_uuid,
            username,
        } => {
            let reason = crate::event::current_event_disconnect_reason();
            for p in plugins_guard {
                if let Err(e) =
                    p.dispatch_disconnect(*player_uuid, username, reason.clone(), services)
                {
                    error!(plugin = %p.name, error = %e, "Error calling on_disconnect hook");
                }
            }
        }
        ProxyEvent::PlayerChat {
            player_uuid,
            message,
            is_signed,
            cancelled,
            modified_message,
        } => {
            for p in plugins_guard {
                let effective = modified_message.as_deref().unwrap_or(message.as_str());
                match p.dispatch_player_chat(*player_uuid, effective, *is_signed, services) {
                    Ok(outcome) => {
                        if let Some(new_msg) = outcome.modified_message {
                            *modified_message = Some(new_msg);
                        }
                        if outcome.cancelled {
                            debug!(
                                plugin = %p.name,
                                uuid = %player_uuid,
                                "PlayerChat cancelled by WASM plugin"
                            );
                            *cancelled = true;
                            break;
                        }
                    }
                    Err(e) => {
                        error!(plugin = %p.name, error = %e, "Error calling on_player_chat hook");
                    }
                }
            }
        }
        ProxyEvent::PluginMessage {
            channel,
            data,
            cancelled,
        } => {
            let player_uuid = crate::event::current_event_player_uuid().unwrap_or_else(Uuid::nil);
            for p in plugins_guard {
                if !p.exports_hook(ExportedWasmHooks::PLUGIN_MESSAGE) {
                    continue;
                }
                match p.dispatch_plugin_message(player_uuid, channel, data, services) {
                    Ok(canc) => {
                        if canc {
                            debug!(
                                plugin = %p.name,
                                channel = %channel,
                                "PluginMessage cancelled by WASM plugin"
                            );
                            *cancelled = true;
                            break;
                        }
                    }
                    Err(e) => {
                        error!(plugin = %p.name, error = %e, "Error calling on_plugin_message hook");
                    }
                }
            }
        }
        ProxyEvent::PreTransfer {
            player_uuid,
            host,
            port,
            allowed,
        } => {
            for p in plugins_guard {
                match p.dispatch_pre_transfer(*player_uuid, host, *port, services) {
                    Ok(outcome) => {
                        if outcome.cancelled {
                            debug!(
                                plugin = %p.name,
                                uuid = %player_uuid,
                                host = %host,
                                port = *port,
                                "PreTransfer cancelled by WASM plugin"
                            );
                            *allowed = false;
                            break;
                        }
                    }
                    Err(e) => {
                        error!(plugin = %p.name, error = %e, "Error calling on_pre_transfer hook");
                    }
                }
            }
        }
        _ => {
            super::extended_event_bus::dispatch_extended_proxy_event(
                plugins_guard,
                services,
                event,
            );
        }
    }
}

impl WasmPluginManager {
    /// Returns `true` when at least one loaded WASM plugin exports `on_permission_check`.
    pub(crate) fn has_permission_plugins(&self) -> bool {
        let guard = self.plugins.load();
        guard
            .iter()
            .any(|p| p.exports_hook(ExportedWasmHooks::PERMISSION_CHECK))
    }

    /// Evaluates `on_permission_check` across loaded WASM plugins without blocking async workers.
    pub async fn check_async(&self, uuid: Uuid, _username: &str, node: &str) -> PermissionTristate {
        let plugins = self.plugins.load();
        if plugins.is_empty()
            || !plugins
                .iter()
                .any(|p| p.exports_hook(ExportedWasmHooks::PERMISSION_CHECK))
        {
            return PermissionTristate::Undefined;
        }
        let plugins_arc = Arc::clone(&plugins);
        let services = self.current_services();
        let node_owned = node.to_string();
        let span = tracing::Span::current();
        tokio::task::spawn_blocking(move || {
            let _entered = span.enter();
            check_permission_across_plugins(&plugins_arc, uuid, &node_owned, &services)
        })
        .await
        .unwrap_or(PermissionTristate::Undefined)
    }

    /// Registers EventBus hooks to route proxy events into WASM plugins (idempotent).
    pub async fn hook_event_bus(&self) {
        if self.event_bus_hooked.swap(true, Ordering::SeqCst) {
            return;
        }

        let plugins = self.plugins.clone();
        let registry = self.registry.clone();
        let router = self.router.clone();
        let scheduler = self.scheduler.clone();
        let command_registry = self.command_registry.clone();
        let permission_manager = self.permission_manager.clone();
        let limbo_manager = self.limbo_manager_slot();

        self.event_bus
            .register_wasm_bridge(0, move |event: &mut ProxyEvent| {
                let plugins = plugins.clone();
                let registry = registry.clone();
                let router = router.clone();
                let scheduler = scheduler.clone();
                let command_registry = command_registry.clone();
                let permission_manager = permission_manager.clone();
                let limbo_manager = limbo_manager.clone();
                Box::pin(async move {
                    let plugins_guard = plugins.load();
                    if plugins_guard.is_empty()
                        || !plugins_guard
                            .iter()
                            .any(|p| plugin_handles_proxy_event(p, event))
                    {
                        return;
                    }
                    let plugins_arc = Arc::clone(&plugins_guard);
                    let services = HostServices {
                        registry: Some(registry),
                        router: Some(router),
                        scheduler: Some(scheduler),
                        command_registry: Some(
                            command_registry
                                .read()
                                .unwrap_or_else(|e| e.into_inner())
                                .clone(),
                        ),
                        permission_manager: permission_manager
                            .read()
                            .unwrap_or_else(|e| e.into_inner())
                            .clone(),
                        limbo_manager: Some(
                            limbo_manager
                                .read()
                                .unwrap_or_else(|e| e.into_inner())
                                .clone(),
                        ),
                    };
                    let ctx_uuid = crate::event::current_event_player_uuid();
                    let ctx_reason = crate::event::current_event_disconnect_reason();
                    let mut owned_event = event.clone();
                    let lane = match event {
                        ProxyEvent::CommandExecute { .. } => WasmBlockingLane::Critical,
                        _ => WasmBlockingLane::Bounded,
                    };
                    let res = spawn_wasm_task(lane, move || {
                        crate::event::with_sync_event_context(ctx_uuid, ctx_reason, || {
                            dispatch_proxy_event(&plugins_arc, &services, &mut owned_event);
                            owned_event
                        })
                    })
                    .await;
                    if let Ok(updated_event) = res {
                        *event = updated_event;
                    }
                })
            })
            .await;
        self.sync_event_bus_wasm_hooks();
    }
}

impl PermissionProvider for WasmPluginManager {
    fn check(&self, uuid: Uuid, _username: &str, node: &str) -> PermissionTristate {
        let plugins = self.plugins.load();
        if plugins.is_empty()
            || !plugins
                .iter()
                .any(|p| p.exports_hook(ExportedWasmHooks::PERMISSION_CHECK))
        {
            return PermissionTristate::Undefined;
        }
        let services = self.current_services();
        check_permission_across_plugins(&plugins, uuid, node, &services)
    }

    fn is_active(&self) -> bool {
        self.has_permission_plugins()
    }
}
