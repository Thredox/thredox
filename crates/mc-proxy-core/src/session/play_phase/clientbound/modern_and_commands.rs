use super::super::BridgeContext;
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::permissions::{CommandSource, PermissionManager};
use crate::session::SessionHandler;
use mc_config::ProxyConfig;
use mc_protocol::{MinecraftCodec, PacketRegistry, ProxyCommandTree, RawPacket, TransferPacket};
use std::sync::Arc;
use tokio::net::TcpStream;
use tokio_util::codec::Framed;

pub(super) async fn handle_declare_commands(
    pkt: &RawPacket,
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
) -> Result<bool, ProxyError> {
    let protocol_version = ctx.protocol_version;
    let Some(declare_cmd_id) = PacketRegistry::clientbound_declare_commands(protocol_version)
    else {
        return Ok(false);
    };
    if pkt.id() != declare_cmd_id {
        return Ok(false);
    }

    let cfg = session_handler.config.load();
    if !cfg.announce_proxy_commands {
        futures_util::SinkExt::send(client_framed, pkt.clone()).await?;
        return Ok(true);
    }
    drop(cfg);

    let injected_res = inject_permitted_declare_commands(
        session_handler,
        pkt.payload(),
        ctx.profile.id,
        &ctx.profile.name,
        &ctx.current_server.name,
        protocol_version,
        true,
        &[],
    )
    .await;

    if let Ok(injected) = injected_res {
        let modified_pkt = RawPacket::new(pkt.id(), injected);
        futures_util::SinkExt::send(client_framed, modified_pkt).await?;
        return Ok(true);
    }

    Ok(false)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn inject_permitted_declare_commands(
    session_handler: &SessionHandler,
    base_payload: &bytes::Bytes,
    uuid: uuid::Uuid,
    username: &str,
    current_server: &str,
    protocol_version: i32,
    include_proxy_commands: bool,
    extra_commands: &[String],
) -> Result<bytes::Bytes, mc_protocol::ProtocolError> {
    let cfg = session_handler.config.load();
    let server_names: Vec<String> = if include_proxy_commands {
        cfg.servers.keys().cloned().collect()
    } else {
        Vec::new()
    };
    let dynamic_roots: Vec<String> = if include_proxy_commands {
        session_handler
            .command_engine
            .command_registry()
            .dynamic_roots()
    } else {
        Vec::new()
    };
    let perm_mgr = session_handler.plugin_manager.permission_manager();
    if include_proxy_commands && perm_mgr.has_active_providers() {
        let perm_mgr = Arc::clone(perm_mgr);
        let cfg_arc = Arc::clone(&cfg);
        let username = username.to_string();
        let current_server = current_server.to_string();
        let payload = base_payload.clone();
        let extras = extra_commands.to_vec();
        let span = tracing::Span::current();
        tokio::task::spawn_blocking(move || {
            let _entered = span.enter();
            inject_with_trees(
                &perm_mgr,
                uuid,
                &username,
                &current_server,
                protocol_version,
                &cfg_arc,
                &server_names,
                &dynamic_roots,
                &extras,
                include_proxy_commands,
                &payload,
            )
        })
        .await
        .unwrap_or_else(|_| {
            Err(mc_protocol::ProtocolError::Custom(
                "DeclareCommands worker task failed".into(),
            ))
        })
    } else {
        inject_with_trees(
            perm_mgr,
            uuid,
            username,
            current_server,
            protocol_version,
            &cfg,
            &server_names,
            &dynamic_roots,
            extra_commands,
            include_proxy_commands,
            base_payload,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn inject_with_trees(
    perm_mgr: &PermissionManager,
    uuid: uuid::Uuid,
    username: &str,
    current_server: &str,
    protocol_version: i32,
    cfg: &ProxyConfig,
    server_names: &[String],
    dynamic_roots: &[String],
    extra_commands: &[String],
    include_proxy_commands: bool,
    base_payload: &bytes::Bytes,
) -> Result<bytes::Bytes, mc_protocol::ProtocolError> {
    let mut cmd_trees = if include_proxy_commands {
        collect_permitted_proxy_commands(
            perm_mgr,
            uuid,
            username,
            current_server,
            protocol_version,
            cfg,
            server_names,
            dynamic_roots,
        )
    } else {
        Vec::new()
    };
    for extra in extra_commands {
        if !cmd_trees.iter().any(|t| t.name.eq_ignore_ascii_case(extra)) {
            cmd_trees.push(ProxyCommandTree {
                name: extra.as_str(),
                children: Vec::new(),
            });
        }
    }
    mc_protocol::inject_proxy_commands_into_declare_commands_versioned(
        base_payload,
        &cmd_trees,
        protocol_version,
    )
}

#[allow(clippy::too_many_arguments)]
fn collect_permitted_proxy_commands<'a>(
    perm_mgr: &PermissionManager,
    uuid: uuid::Uuid,
    username: &str,
    current_server: &str,
    protocol_version: i32,
    cfg: &ProxyConfig,
    server_names: &'a [String],
    dynamic_roots: &'a [String],
) -> Vec<ProxyCommandTree<'a>> {
    let send_subs: Vec<&str> = server_names.iter().map(|s| s.as_str()).collect();

    let player_source = CommandSource::Player {
        uuid,
        username: username.to_string(),
        current_server: current_server.to_string(),
        protocol_version,
    };

    let server_subs: Vec<&str> = server_names
        .iter()
        .filter(|name| {
            cfg.servers.get(name.as_str()).is_none_or(|srv| {
                perm_mgr.can_access_server(&player_source, name, srv.restricted, cfg)
            })
        })
        .map(|s| s.as_str())
        .collect();

    let mut thredox_subs = Vec::new();
    let has_info = perm_mgr.check_permission(&player_source, "thredox.command.info", cfg);
    if has_info {
        thredox_subs.push("info");
    }
    if has_info || perm_mgr.check_permission(&player_source, "thredox.command.uptime", cfg) {
        thredox_subs.push("uptime");
    }
    if perm_mgr.check_permission(&player_source, "thredox.command.plugins", cfg) {
        thredox_subs.push("plugins");
    }
    if perm_mgr.check_permission(&player_source, "thredox.command.heap", cfg) {
        thredox_subs.push("heap");
        thredox_subs.push("memory");
    }
    if perm_mgr.check_permission(&player_source, "thredox.command.reload", cfg) {
        thredox_subs.push("reload");
    }
    if perm_mgr.check_permission(&player_source, "thredox.command.dump", cfg) {
        thredox_subs.push("dump");
    }

    let mut cmd_trees = Vec::new();
    if perm_mgr.check_permission(&player_source, "thredox.command.server", cfg) {
        cmd_trees.push(ProxyCommandTree {
            name: "server",
            children: server_subs,
        });
    }
    if perm_mgr.check_permission(&player_source, "thredox.command.servers", cfg) {
        cmd_trees.push(ProxyCommandTree {
            name: "servers",
            children: Vec::new(),
        });
    }
    if perm_mgr.check_permission(&player_source, "thredox.command.glist", cfg) {
        cmd_trees.push(ProxyCommandTree {
            name: "glist",
            children: Vec::new(),
        });
    }
    if !thredox_subs.is_empty() {
        cmd_trees.push(ProxyCommandTree {
            name: "thredox",
            children: thredox_subs.clone(),
        });
        cmd_trees.push(ProxyCommandTree {
            name: "tdx",
            children: thredox_subs,
        });
    }
    if perm_mgr.check_permission(&player_source, "thredox.command.alert", cfg) {
        cmd_trees.push(ProxyCommandTree {
            name: "alert",
            children: Vec::new(),
        });
        cmd_trees.push(ProxyCommandTree {
            name: "alertraw",
            children: Vec::new(),
        });
    }
    if perm_mgr.check_permission(&player_source, "thredox.command.send", cfg) {
        cmd_trees.push(ProxyCommandTree {
            name: "send",
            children: send_subs,
        });
    }
    if perm_mgr.check_permission(&player_source, "thredox.command.find", cfg) {
        cmd_trees.push(ProxyCommandTree {
            name: "find",
            children: Vec::new(),
        });
    }
    if perm_mgr.check_permission(&player_source, "thredox.command.transfer", cfg) {
        cmd_trees.push(ProxyCommandTree {
            name: "transfer",
            children: Vec::new(),
        });
    }
    if perm_mgr.check_permission(&player_source, "thredox.command.reload", cfg) {
        cmd_trees.push(ProxyCommandTree {
            name: "reload",
            children: Vec::new(),
        });
    }
    if perm_mgr.check_permission(&player_source, "thredox.command.shutdown", cfg) {
        cmd_trees.push(ProxyCommandTree {
            name: "shutdown",
            children: Vec::new(),
        });
    }

    for root in dynamic_roots {
        if !cmd_trees.iter().any(|c| c.name == root.as_str()) {
            cmd_trees.push(ProxyCommandTree {
                name: root.as_str(),
                children: Vec::new(),
            });
        }
    }

    cmd_trees
}

pub(super) async fn handle_modern_clientbound_packet(
    pkt: &RawPacket,
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
) -> Result<bool, ProxyError> {
    let protocol_version = ctx.protocol_version;

    if let Some(cookie_req_id) = PacketRegistry::clientbound_cookie_request(protocol_version, false)
    {
        if pkt.id() == cookie_req_id {
            if let Ok(cookie_req) = mc_protocol::CookieRequestPacket::decode(pkt.payload().clone())
            {
                let mut ev = crate::event::ProxyEvent::CookieRequest {
                    player_uuid: ctx.profile.id,
                    key: cookie_req.key.clone(),
                    allowed: true,
                };
                session_handler.event_bus.post(&mut ev).await;
                if let crate::event::ProxyEvent::CookieRequest { allowed, key, .. } = ev {
                    if !allowed {
                        return Ok(true);
                    }
                    let out_pkt = if key != cookie_req.key {
                        let req = mc_protocol::CookieRequestPacket { key };
                        RawPacket::new(pkt.id(), req.encode())
                    } else {
                        pkt.clone()
                    };
                    futures_util::SinkExt::send(client_framed, out_pkt)
                        .await
                        .map_err(ProxyError::Protocol)?;
                    return Ok(true);
                }
            }
        }
    }

    if let Some(cookie_store_id) = PacketRegistry::clientbound_store_cookie(protocol_version, false)
    {
        if pkt.id() == cookie_store_id {
            if let Ok(cookie_store) = mc_protocol::StoreCookiePacket::decode(pkt.payload().clone())
            {
                let mut ev = crate::event::ProxyEvent::StoreCookie {
                    player_uuid: ctx.profile.id,
                    key: cookie_store.key.clone(),
                    payload: cookie_store.payload.to_vec(),
                    allowed: true,
                };
                session_handler.event_bus.post(&mut ev).await;
                if let crate::event::ProxyEvent::StoreCookie {
                    allowed,
                    key,
                    payload,
                    ..
                } = ev
                {
                    if !allowed {
                        return Ok(true);
                    }
                    let out_pkt = if key != cookie_store.key
                        || payload.as_slice() != &cookie_store.payload[..]
                    {
                        let store = mc_protocol::StoreCookiePacket { key, payload };
                        RawPacket::new(pkt.id(), store.encode())
                    } else {
                        pkt.clone()
                    };
                    futures_util::SinkExt::send(client_framed, out_pkt)
                        .await
                        .map_err(ProxyError::Protocol)?;
                    return Ok(true);
                }
            }
        }
    }

    if let Some(server_links_id) = PacketRegistry::clientbound_server_links(protocol_version, false)
    {
        if pkt.id() == server_links_id {
            let mut ev = crate::event::ProxyEvent::ServerLinks {
                player_uuid: ctx.profile.id,
                allowed: true,
            };
            session_handler.event_bus.post(&mut ev).await;
            if let crate::event::ProxyEvent::ServerLinks { allowed, .. } = ev {
                if !allowed {
                    return Ok(true);
                }
            }
        }
    }

    if let Some(transfer_id) = PacketRegistry::clientbound_transfer(protocol_version, false) {
        if pkt.id() == transfer_id {
            if let Ok(tf) = TransferPacket::decode(pkt.payload().clone()) {
                let mut ev = crate::event::ProxyEvent::PreTransfer {
                    player_uuid: ctx.profile.id,
                    host: tf.host.clone(),
                    port: tf.port,
                    allowed: true,
                };
                session_handler.event_bus.post(&mut ev).await;
                if let crate::event::ProxyEvent::PreTransfer {
                    allowed,
                    host,
                    port,
                    ..
                } = ev
                {
                    if !allowed {
                        return Ok(true);
                    }
                    let out_pkt = if host != tf.host || port != tf.port {
                        let new_tf = TransferPacket { host, port };
                        RawPacket::new(pkt.id(), new_tf.encode())
                    } else {
                        pkt.clone()
                    };
                    futures_util::SinkExt::send(client_framed, out_pkt)
                        .await
                        .map_err(ProxyError::Protocol)?;
                    return Ok(true);
                }
            }
        }
    }

    if let Some(server_data_id) = PacketRegistry::clientbound_server_data(protocol_version) {
        if pkt.id() == server_data_id {
            let cfg = session_handler.config.load();
            if let Some(bridged) =
                crate::session::bridge_server_data_packet(pkt, &cfg, protocol_version)
            {
                futures_util::SinkExt::send(client_framed, bridged)
                    .await
                    .map_err(ProxyError::Protocol)?;
                return Ok(true);
            }
        }
    }

    if let Some(post_effects_id) = PacketRegistry::clientbound_post_effects(protocol_version, false)
    {
        if pkt.id() == post_effects_id {
            if let Ok(effects) =
                mc_protocol::ClientboundPostEffectsPacket::decode(pkt.payload().clone())
            {
                tracing::debug!(
                    server = %ctx.current_server.name,
                    count = effects.post_effects.len(),
                    "Received ClientboundPostEffectsPacket in Play"
                );
            }
        }
    }

    if let Some(chat_comp_id) = PacketRegistry::clientbound_player_chat_completion(protocol_version)
    {
        if pkt.id() == chat_comp_id {
            if let Ok(comp) = mc_protocol::PlayerChatCompletionPacket::decode(pkt.payload().clone())
            {
                tracing::debug!(
                    server = %ctx.current_server.name,
                    count = comp.completions.len(),
                    "Received PlayerChatCompletionPacket in Play"
                );
            }
        }
    }

    if let Some(dialog_clear_id) =
        PacketRegistry::clientbound_dialog_clear_for_state(protocol_version, false)
    {
        if pkt.id() == dialog_clear_id
            && mc_protocol::DialogClearPacket::decode(pkt.payload().clone()).is_ok()
        {
            tracing::debug!(server = %ctx.current_server.name, "Received DialogClear in Play");
        }
    }

    if let Some(dialog_show_id) =
        PacketRegistry::clientbound_dialog_show_for_state(protocol_version, false)
    {
        if pkt.id() == dialog_show_id {
            if let Ok(dialog) = mc_protocol::DialogShowPacket::decode(pkt.payload().clone(), false)
            {
                tracing::debug!(
                    server = %ctx.current_server.name,
                    dialog_id = dialog.id,
                    "Received DialogShow in Play"
                );
            }
        }
    }

    Ok(false)
}
