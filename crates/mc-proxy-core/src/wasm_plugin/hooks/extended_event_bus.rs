use super::super::runtime::{HostServices, LoadedWasmPlugin};
use crate::event::ProxyEvent;
use std::sync::Arc;
use tracing::{debug, error};

pub(super) fn dispatch_extended_proxy_event(
    plugins_guard: &[Arc<LoadedWasmPlugin>],
    services: &HostServices,
    event: &mut ProxyEvent,
) {
    match event {
        ProxyEvent::ProxyInitialize => {
            for p in plugins_guard {
                if let Err(e) = p.dispatch_proxy_initialize(services) {
                    error!(plugin = %p.name, error = %e, "Error calling on_proxy_initialize hook");
                }
            }
        }
        ProxyEvent::ProxyShutdown => {
            for p in plugins_guard {
                if let Err(e) = p.dispatch_proxy_shutdown(services) {
                    error!(plugin = %p.name, error = %e, "Error calling on_proxy_shutdown hook");
                }
            }
        }
        ProxyEvent::ConnectionHandshake {
            client_addr,
            protocol_version,
        } => {
            let ip_str = client_addr.ip().to_string();
            for p in plugins_guard {
                if let Err(e) =
                    p.dispatch_connection_handshake(&ip_str, *protocol_version, services)
                {
                    error!(plugin = %p.name, error = %e, "Error calling on_connection_handshake hook");
                }
            }
        }
        ProxyEvent::Login {
            player_uuid,
            username,
            client_addr,
            is_transferred,
            allowed,
            deny_reason,
        } => {
            let ip_str = client_addr.ip().to_string();
            for p in plugins_guard {
                match p.dispatch_login(*player_uuid, username, &ip_str, *is_transferred, services) {
                    Ok((cancelled, reason)) => {
                        if let Some(r) = reason {
                            *deny_reason = Some(r);
                        }
                        if cancelled {
                            debug!(plugin = %p.name, user = %username, "Login cancelled by WASM plugin");
                            *allowed = false;
                            break;
                        }
                    }
                    Err(e) => {
                        error!(plugin = %p.name, error = %e, "Error calling on_login hook");
                    }
                }
            }
        }
        ProxyEvent::PostLogin {
            player_uuid,
            username,
            client_addr,
            is_transferred,
        } => {
            let ip_str = client_addr.ip().to_string();
            for p in plugins_guard {
                if let Err(e) = p.dispatch_post_login(
                    *player_uuid,
                    username,
                    &ip_str,
                    *is_transferred,
                    services,
                ) {
                    error!(plugin = %p.name, error = %e, "Error calling on_post_login hook");
                }
            }
        }
        ProxyEvent::PlayerConfiguration {
            player_uuid,
            username,
        } => {
            for p in plugins_guard {
                if let Err(e) = p.dispatch_player_configuration(*player_uuid, username, services) {
                    error!(plugin = %p.name, error = %e, "Error calling on_player_configuration hook");
                }
            }
        }
        ProxyEvent::CommandExecute {
            player_uuid,
            command,
            cancelled,
            modified_command,
        } => {
            for p in plugins_guard {
                let effective = modified_command.as_deref().unwrap_or(command.as_str());
                match p.dispatch_command_execute(*player_uuid, effective, services) {
                    Ok(outcome) => {
                        if let Some(new_cmd) = outcome.modified_command {
                            *modified_command = Some(new_cmd);
                        }
                        if outcome.cancelled {
                            debug!(plugin = %p.name, uuid = %player_uuid, "CommandExecute cancelled by WASM plugin");
                            *cancelled = true;
                            break;
                        }
                    }
                    Err(e) => {
                        error!(plugin = %p.name, error = %e, "Error calling on_command_execute hook");
                    }
                }
            }
        }
        ProxyEvent::TabComplete {
            player_uuid,
            partial_message,
            suggestions,
            cancelled,
        } => {
            for p in plugins_guard {
                match p.dispatch_tab_complete(*player_uuid, partial_message, suggestions, services)
                {
                    Ok((canc, updated)) => {
                        if let Some(new_list) = updated {
                            *suggestions = new_list;
                        }
                        if canc {
                            *cancelled = true;
                            break;
                        }
                    }
                    Err(e) => {
                        error!(plugin = %p.name, error = %e, "Error calling on_tab_complete hook");
                    }
                }
            }
        }
        ProxyEvent::ResourcePackResponse {
            player_uuid,
            pack_id,
            status,
        } => {
            for p in plugins_guard {
                if let Err(e) =
                    p.dispatch_resource_pack_response(*player_uuid, *pack_id, *status, services)
                {
                    error!(plugin = %p.name, error = %e, "Error calling on_resource_pack_response hook");
                }
            }
        }
        ProxyEvent::CookieRequest {
            player_uuid,
            key,
            allowed,
        } => {
            for p in plugins_guard {
                match p.dispatch_cookie_request(*player_uuid, key, services) {
                    Ok((canc, new_key)) => {
                        if let Some(k) = new_key {
                            *key = k;
                        }
                        if canc {
                            *allowed = false;
                            break;
                        }
                    }
                    Err(e) => {
                        error!(plugin = %p.name, error = %e, "Error calling on_cookie_request hook");
                    }
                }
            }
        }
        ProxyEvent::CookieReceive {
            player_uuid,
            key,
            payload,
            allowed,
        } => {
            for p in plugins_guard {
                match p.dispatch_cookie_response(*player_uuid, key, payload.as_deref(), services) {
                    Ok(out) => {
                        if let Some(k) = out.key {
                            *key = k;
                        }
                        if let Some(pl) = out.payload {
                            *payload = pl;
                        }
                        if out.cancelled {
                            *allowed = false;
                            break;
                        }
                    }
                    Err(e) => {
                        error!(plugin = %p.name, error = %e, "Error calling on_cookie_response hook");
                    }
                }
            }
        }
        ProxyEvent::StoreCookie {
            player_uuid,
            key,
            payload,
            allowed,
        } => {
            for p in plugins_guard {
                match p.dispatch_store_cookie(*player_uuid, key, payload, services) {
                    Ok(out) => {
                        if let Some(k) = out.key {
                            *key = k;
                        }
                        if let Some(pl) = out.payload {
                            *payload = pl;
                        }
                        if out.cancelled {
                            *allowed = false;
                            break;
                        }
                    }
                    Err(e) => {
                        error!(plugin = %p.name, error = %e, "Error calling on_store_cookie hook");
                    }
                }
            }
        }
        ProxyEvent::ServerLinks {
            player_uuid,
            allowed,
        } => {
            for p in plugins_guard {
                match p.dispatch_server_links(*player_uuid, services) {
                    Ok(true) => {
                        *allowed = false;
                        break;
                    }
                    Ok(false) => {}
                    Err(e) => {
                        error!(plugin = %p.name, error = %e, "Error calling on_server_links hook");
                    }
                }
            }
        }
        ProxyEvent::PlayerSettingsChanged {
            player_uuid,
            locale,
            view_distance,
            chat_mode,
            chat_colors,
            skin_parts,
            main_hand,
        } => {
            for p in plugins_guard {
                if let Err(e) = p.dispatch_player_settings_changed(
                    *player_uuid,
                    locale,
                    *view_distance,
                    *chat_mode,
                    *chat_colors,
                    *skin_parts,
                    *main_hand,
                    services,
                ) {
                    error!(plugin = %p.name, error = %e, "Error calling on_player_settings_changed hook");
                }
            }
        }
        ProxyEvent::PlayerLoaded {
            player_uuid,
            server_name,
        } => {
            for p in plugins_guard {
                if let Err(e) = p.dispatch_player_loaded(*player_uuid, server_name, services) {
                    error!(plugin = %p.name, error = %e, "Error calling on_player_loaded hook");
                }
            }
        }
        _ => {}
    }
}
