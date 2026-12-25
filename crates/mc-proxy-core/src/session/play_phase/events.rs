use super::{BridgeContext, BridgeLoopState, BridgeStep, BundleState};
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::registry::PlayerSessionEvent;
use crate::session::switch::{
    handle_backend_disconnect_with_state, resolve_backend_disconnect, try_switch_server_tracked,
    BackendDisconnectResolution, SwitchExecutionState, SwitchParams,
};
use crate::session::{
    create_actionbar_packet, create_clear_titles_packet, create_disconnect_packet,
    create_disconnect_packet_raw_json, create_system_chat_packet, create_system_chat_packet_json,
    create_title_subtitle_packet, create_title_text_packet, create_title_times_packet,
    SessionHandler,
};
use bytes::{BufMut, BytesMut};
use mc_protocol::{ConnectionState, MinecraftCodec, PacketRegistry, RawPacket, TransferPacket};
use tokio::net::TcpStream;
use tokio_util::codec::Framed;

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_session_event(
    event: Option<PlayerSessionEvent>,
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    bundle: &mut BundleState,
) -> Result<BridgeStep, ProxyError> {
    let protocol_version = ctx.protocol_version;
    match event {
        Some(PlayerSessionEvent::SendMessage(msg)) => {
            let chat_pkt = create_system_chat_packet(&msg, protocol_version);
            bundle.send_or_queue(client_framed, chat_pkt).await?;
        }
        Some(PlayerSessionEvent::SendJson(json)) => {
            let chat_pkt = create_system_chat_packet_json(&json, protocol_version);
            bundle.send_or_queue(client_framed, chat_pkt).await?;
        }
        Some(PlayerSessionEvent::ForwardPluginMessage { channel, data }) => {
            let pkt_id = PacketRegistry::serverbound_plugin_message(protocol_version);
            let bungee_channel =
                crate::plugin_messaging::bungeecord_channel_for_protocol(protocol_version);
            if let Ok(len_u16) = u16::try_from(data.len()) {
                let mut inner = BytesMut::with_capacity(2 + channel.len() + 2 + data.len());
                if mc_protocol::write_java_utf(&mut inner, &channel).is_ok() {
                    inner.put_u16(len_u16);
                    inner.put_slice(&data);
                    if let Ok(encoded) = mc_protocol::encode_plugin_message_payload(
                        bungee_channel,
                        &inner,
                        protocol_version,
                    ) {
                        let raw = RawPacket::new(pkt_id, encoded);
                        if let Some(step) =
                            super::send_backend_or_disconnect(backend_framed, raw, ctx).await
                        {
                            return Ok(step);
                        }
                    }
                }
            } else {
                tracing::warn!(
                    channel = %channel,
                    len = data.len(),
                    "Dropping oversized ForwardPluginMessage payload (> 65535 bytes)"
                );
            }
        }
        Some(PlayerSessionEvent::Transfer { host, port }) => {
            if let Some(transfer_id) = PacketRegistry::clientbound_transfer(protocol_version, false)
            {
                let mut ev = crate::event::ProxyEvent::PreTransfer {
                    player_uuid: ctx.profile.id,
                    host: host.clone(),
                    port,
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
                    if allowed {
                        let transfer_pkt = TransferPacket { host, port };
                        let raw = RawPacket::new(transfer_id, transfer_pkt.encode());
                        bundle.send_or_queue(client_framed, raw).await?;
                    }
                }
            }
        }
        Some(PlayerSessionEvent::SendTitle {
            title,
            subtitle,
            fade_in,
            stay,
            fade_out,
        }) => {
            if let (Some(fi), Some(st), Some(fo)) = (fade_in, stay, fade_out) {
                if let Some(times_pkt) = create_title_times_packet(fi, st, fo, protocol_version) {
                    bundle.send_or_queue(client_framed, times_pkt).await?;
                }
            }
            if let Some(sub) = subtitle {
                if let Some(sub_pkt) = create_title_subtitle_packet(&sub, protocol_version) {
                    bundle.send_or_queue(client_framed, sub_pkt).await?;
                }
            }
            if let Some(title_pkt) = create_title_text_packet(&title, protocol_version) {
                bundle.send_or_queue(client_framed, title_pkt).await?;
            }
        }
        Some(PlayerSessionEvent::SendActionBar(text)) => {
            if let Some(act_pkt) = create_actionbar_packet(&text, protocol_version) {
                bundle.send_or_queue(client_framed, act_pkt).await?;
            }
        }
        Some(PlayerSessionEvent::ClearTitles { reset_times }) => {
            if let Some(clr_pkt) = create_clear_titles_packet(reset_times, protocol_version) {
                bundle.send_or_queue(client_framed, clr_pkt).await?;
            }
        }
        Some(PlayerSessionEvent::SwitchServer(target)) => {
            return Ok(BridgeStep::SwitchServer(target));
        }
        Some(PlayerSessionEvent::EnterLimbo {
            world_id,
            spawn,
            gamemode,
        }) => {
            return Ok(BridgeStep::EnterLimbo {
                world_id,
                spawn,
                gamemode,
                entry_message: None,
            });
        }
        Some(PlayerSessionEvent::Kick(reason)) => {
            let disc_state = if bundle.in_config {
                ConnectionState::Configuration
            } else {
                bundle.flush_and_close_bundle(client_framed).await?;
                ConnectionState::Play
            };
            let kick_pkt = create_disconnect_packet(disc_state, protocol_version, &reason);
            futures_util::SinkExt::send(&mut *client_framed, kick_pkt)
                .await
                .map_err(ProxyError::Protocol)?;
            let _ = futures_util::SinkExt::flush(client_framed).await;
            return Err(ProxyError::Disconnected(format!("Kicked: {}", reason)));
        }
        Some(PlayerSessionEvent::KickRaw(json_reason)) => {
            let disc_state = if bundle.in_config {
                ConnectionState::Configuration
            } else {
                bundle.flush_and_close_bundle(client_framed).await?;
                ConnectionState::Play
            };
            let kick_pkt =
                create_disconnect_packet_raw_json(disc_state, protocol_version, &json_reason);
            futures_util::SinkExt::send(&mut *client_framed, kick_pkt)
                .await
                .map_err(ProxyError::Protocol)?;
            let _ = futures_util::SinkExt::flush(client_framed).await;
            return Err(ProxyError::Disconnected("Kicked by proxy".into()));
        }
        None => {
            return Err(ProxyError::Disconnected("Session channel closed".into()));
        }
    }
    Ok(BridgeStep::Continue)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_bridge_step(
    step: BridgeStep,
    session_handler: &SessionHandler,
    ctx: &mut BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    state: &mut BridgeLoopState,
    bundle: &mut BundleState,
    session_rx: &mut tokio::sync::mpsc::Receiver<PlayerSessionEvent>,
) -> Result<(), ProxyError> {
    let protocol_version = ctx.protocol_version;
    let client_addr = ctx.client_addr;

    match step {
        BridgeStep::Continue => Ok(()),
        BridgeStep::SwitchServer(target) => {
            bundle.flush_and_close_bundle(client_framed).await?;
            let params = SwitchParams {
                current_server: ctx.current_server,
                profile: ctx.profile,
                client_addr,
                protocol_version,
                target_name: &target,
                is_switching: ctx.is_switching.clone(),
                tracker: ctx.tracker,
                forge_token: ctx.forge_token.clone(),
            };
            let mut switch_state = SwitchExecutionState {
                client_in_config: state.in_initial_config,
                disconnect_on_error: true,
                client_failed: false,
            };
            try_switch_server_tracked(
                session_handler,
                client_framed,
                backend_framed,
                params,
                &mut switch_state,
            )
            .await?;
            state.in_initial_config = false;
            bundle.in_config = false;
            bundle.flush_pending(client_framed).await?;
            backend_framed
                .codec_mut()
                .set_intercept_ids(Some(state.play_intercept_arc.clone()));
            backend_framed.codec_mut().set_passthrough(true);
            Ok(())
        }
        BridgeStep::ReloadConfig => {
            execute_reload_config(session_handler, ctx, client_framed, bundle).await
        }
        BridgeStep::EnterMidPlayConfig => {
            Box::pin(super::midplay_config::execute_midplay_config_step(
                session_handler,
                ctx,
                client_framed,
                backend_framed,
                state,
                bundle,
                session_rx,
            ))
            .await
        }
        BridgeStep::EnterLimbo {
            world_id,
            spawn,
            gamemode,
            entry_message,
        } => {
            bundle.flush_and_close_bundle(client_framed).await?;
            crate::limbo::run_play_limbo_with_options(
                session_handler,
                client_framed,
                backend_framed,
                ctx.current_server,
                ctx.profile,
                client_addr,
                protocol_version,
                ctx.tracker,
                ctx.forge_token.clone(),
                session_rx,
                crate::limbo::PlayLimboOptions {
                    world_id,
                    spawn,
                    gamemode,
                    from_play: !state.in_initial_config,
                    from_kick: false,
                    entry_message,
                },
            )
            .await?;
            state.in_initial_config = false;
            bundle.in_config = false;
            bundle.flush_pending(client_framed).await?;
            let intercept_sets = super::get_cached_play_intercept_sets(protocol_version);
            client_framed
                .codec_mut()
                .set_intercept_ids(intercept_sets.legacy_client_intercept);
            client_framed.codec_mut().set_passthrough(false);
            backend_framed
                .codec_mut()
                .set_intercept_ids(Some(state.play_intercept_arc.clone()));
            backend_framed.codec_mut().set_passthrough(true);
            Ok(())
        }
        BridgeStep::BackendDisconnect {
            custom_fallback,
            kick_reason,
            fallback_pkt,
            err_msg,
            limbo_world,
            limbo_message,
            cancel_fallback,
            kicked_event_posted,
            client_in_config,
        } => {
            bundle.flush_and_close_bundle(client_framed).await?;
            let started_in_config = client_in_config || state.in_initial_config;
            let mut curr_in_config = started_in_config;
            match resolve_backend_disconnect(
                session_handler,
                ctx.profile.id,
                &ctx.current_server.name,
                kick_reason,
                err_msg,
                custom_fallback,
                limbo_world,
                limbo_message,
                cancel_fallback,
                kicked_event_posted,
            )
            .await
            {
                BackendDisconnectResolution::RedirectToLimbo {
                    world_id,
                    spawn,
                    message,
                } => {
                    crate::limbo::run_play_limbo_with_options(
                        session_handler,
                        client_framed,
                        backend_framed,
                        ctx.current_server,
                        ctx.profile,
                        client_addr,
                        protocol_version,
                        ctx.tracker,
                        ctx.forge_token.clone(),
                        session_rx,
                        crate::limbo::PlayLimboOptions {
                            world_id,
                            spawn,
                            gamemode: mc_limbo::GameMode::Adventure,
                            from_play: !curr_in_config,
                            from_kick: true,
                            entry_message: message,
                        },
                    )
                    .await?;
                    state.in_initial_config = false;
                    bundle.in_config = false;
                    bundle.flush_pending(client_framed).await?;
                    let intercept_sets = super::get_cached_play_intercept_sets(protocol_version);
                    client_framed
                        .codec_mut()
                        .set_intercept_ids(intercept_sets.legacy_client_intercept);
                    client_framed.codec_mut().set_passthrough(false);
                    backend_framed
                        .codec_mut()
                        .set_intercept_ids(Some(state.play_intercept_arc.clone()));
                    backend_framed.codec_mut().set_passthrough(true);
                    Ok(())
                }
                BackendDisconnectResolution::Fallback {
                    custom_fallback,
                    kick_reason,
                } => {
                    if handle_backend_disconnect_with_state(
                        session_handler,
                        client_framed,
                        backend_framed,
                        ctx.current_server,
                        ctx.profile,
                        client_addr,
                        protocol_version,
                        ctx.is_switching.clone(),
                        ctx.tracker,
                        custom_fallback,
                        kick_reason,
                        ctx.forge_token.clone(),
                        &mut curr_in_config,
                    )
                    .await?
                    {
                        state.in_initial_config = false;
                        bundle.in_config = false;
                        bundle.flush_pending(client_framed).await?;
                        backend_framed
                            .codec_mut()
                            .set_intercept_ids(Some(state.play_intercept_arc.clone()));
                        backend_framed.codec_mut().set_passthrough(true);
                        Ok(())
                    } else {
                        send_backend_disconnect_error(
                            session_handler,
                            ctx,
                            client_framed,
                            started_in_config,
                            curr_in_config,
                            protocol_version,
                            fallback_pkt,
                            err_msg,
                        )
                        .await
                    }
                }
                BackendDisconnectResolution::CancelDisconnect => {
                    send_backend_disconnect_error(
                        session_handler,
                        ctx,
                        client_framed,
                        started_in_config,
                        curr_in_config,
                        protocol_version,
                        fallback_pkt,
                        err_msg,
                    )
                    .await
                }
            }
        }
    }
}

async fn execute_reload_config(
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    bundle: &mut BundleState,
) -> Result<(), ProxyError> {
    let router = &session_handler.router;
    let registry = &session_handler.registry;
    let command_engine = &session_handler.command_engine;
    let plugin_manager = &session_handler.plugin_manager;
    let config_manager = &session_handler.config_manager;
    let i18n = &session_handler.i18n;
    let protocol_version = ctx.protocol_version;

    let wasm_count = if let Some(wasm_mgr) = plugin_manager.wasm_manager() {
        Some(wasm_mgr.reload_plugins().await)
    } else {
        None
    };
    let loc_opt = ctx
        .tracker
        .locale()
        .or_else(|| registry.get_locale(&ctx.profile.id));
    let loc = loc_opt.as_deref();
    if let Some(ref cm) = config_manager {
        let base_dir = cm.base_dir();
        match crate::reload_and_sync_proxy_state(
            cm,
            &base_dir,
            router,
            registry,
            command_engine.command_registry(),
            &session_handler.rate_limiter,
            i18n,
        ) {
            Ok(new_cfg) => {
                let srv_str = new_cfg.servers.len().to_string();
                let raw_msg = match wasm_count {
                    Some(wc) => {
                        let wc_str = wc.to_string();
                        i18n.tr(
                            loc,
                            "command.reload.success-wasm",
                            &[("servers", &srv_str), ("plugins", &wc_str)],
                        )
                    }
                    None => i18n.tr(loc, "command.reload.success", &[("servers", &srv_str)]),
                };
                let msg = crate::text_component::TextComponent::styled("green", &raw_msg);
                let chat_pkt = create_system_chat_packet(&msg, protocol_version);
                bundle.send_or_queue(client_framed, chat_pkt).await?;
            }
            Err(e) => {
                tracing::error!(error = %e, "Unable to reload configuration");
                let msg = crate::text_component::TextComponent::styled(
                    "red",
                    &i18n.tr(loc, "command.reload.failure", &[]),
                );
                let chat_pkt = create_system_chat_packet(&msg, protocol_version);
                bundle.send_or_queue(client_framed, chat_pkt).await?;
            }
        }
    } else {
        let cur_cfg = session_handler.config.load();
        crate::apply_reloaded_config_to_runtime(
            &cur_cfg,
            router,
            registry,
            command_engine.command_registry(),
            &session_handler.rate_limiter,
            i18n,
        );
        let raw_msg = match wasm_count {
            Some(wc) => {
                let wc_str = wc.to_string();
                i18n.tr(
                    loc,
                    "command.reload.memory-refreshed-wasm",
                    &[("plugins", &wc_str)],
                )
            }
            None => i18n.tr(loc, "command.reload.memory-refreshed", &[]),
        };
        let msg = crate::text_component::TextComponent::styled("green", &raw_msg);
        let chat_pkt = create_system_chat_packet(&msg, protocol_version);
        bundle.send_or_queue(client_framed, chat_pkt).await?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn send_backend_disconnect_error(
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    started_in_config: bool,
    curr_in_config: bool,
    protocol_version: i32,
    fallback_pkt: Option<RawPacket>,
    err_msg: &'static str,
) -> Result<(), ProxyError> {
    let state_entered_config = !started_in_config && curr_in_config;
    if let Some(pkt) = fallback_pkt.filter(|_| !state_entered_config) {
        futures_util::SinkExt::send(client_framed, pkt)
            .await
            .map_err(ProxyError::Protocol)?;
        futures_util::SinkExt::flush(client_framed)
            .await
            .map_err(ProxyError::Protocol)?;
    } else {
        let disc_state = if curr_in_config {
            ConnectionState::Configuration
        } else {
            ConnectionState::Play
        };
        let loc_opt = ctx
            .tracker
            .locale()
            .or_else(|| session_handler.registry.get_locale(&ctx.profile.id));
        let disc_msg =
            session_handler
                .i18n
                .tr(loc_opt.as_deref(), "error.no-available-servers", &[]);
        let disc_pkt =
            create_disconnect_packet(disc_state, protocol_version, &format!("§c{disc_msg}"));
        let _ = futures_util::SinkExt::send(client_framed, disc_pkt).await;
        let _ = futures_util::SinkExt::flush(client_framed).await;
    }
    Err(ProxyError::Disconnected(err_msg.into()))
}
