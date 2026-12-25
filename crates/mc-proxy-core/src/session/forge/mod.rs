pub mod config_bridge;
pub mod legacy_phase;
pub mod login_bridge;
pub mod switch_bridge;

pub use legacy_phase::{
    build_fml_reset_packet, build_post_fml_keepalive, read_keepalive_id, read_legacy_mod_list,
    LegacyForgeHandshakeBackendPhase, LegacyForgeHandshakeClientPhase, LegacyForgeMessageQueue,
    LegacyForgeSessionState, ServerboundFmlAction, MAX_LEGACY_MOD_LIST_SIZE,
    MAX_QUEUED_LOGIN_PLUGIN_MESSAGES, MAX_QUEUED_LOGIN_PLUGIN_MESSAGE_BYTES,
};
pub use login_bridge::{
    build_backend_handshake_address, run_backend_login_loop, LoginPluginBridgeTable,
};
pub use switch_bridge::do_safe_legacy_forge_switch;

use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::session::play_phase::BridgeContext;
use crate::session::{create_disconnect_packet, SessionHandler};
use mc_protocol::{
    ConnectionState, MinecraftCodec, ModInfo, PacketRegistry, RawPacket,
    FML_LEGACY_HANDSHAKE_CHANNEL,
};
use tokio::net::TcpStream;
use tokio_util::codec::Framed;

/// Handles backend `JoinGame` arrival on Play (`protocol_version < 764`) to mark first-join state
/// and flush any messages held when the initial backend is Vanilla rather than Forge.
pub async fn handle_play_initial_join_game(
    ctx: &BridgeContext<'_>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
) -> Result<(), ProxyError> {
    if ctx.protocol_version >= 764 {
        return Ok(());
    }
    let to_flush = {
        let mut forge = ctx
            .tracker
            .legacy_forge
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        forge.on_initial_join_game()
    };
    for pkt in to_flush {
        futures_util::SinkExt::send(&mut *backend_framed, pkt)
            .await
            .map_err(ProxyError::Protocol)?;
    }
    Ok(())
}

/// Processes a clientbound `FML|HS` plugin message during the active Play bridge.
/// Returns `Ok(true)` if the packet was handled and written directly to `client_framed`.
pub async fn handle_clientbound_plugin_message(
    pkt: &RawPacket,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
) -> Result<bool, ProxyError> {
    let proto = ctx.protocol_version;
    if proto >= 764 || pkt.id() != PacketRegistry::clientbound_plugin_message(proto) {
        return Ok(false);
    }
    let Ok((ch, data)) = mc_protocol::decode_plugin_message_payload(pkt.payload(), proto) else {
        return Ok(false);
    };
    if ch != FML_LEGACY_HANDSHAKE_CHANNEL {
        return Ok(false);
    }

    let need_reset = {
        let mut forge = ctx
            .tracker
            .legacy_forge
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        forge.on_clientbound_fml_hs(&data, proto).unwrap_or(false)
    };
    if need_reset {
        let reset_pkt = build_fml_reset_packet(proto)?;
        futures_util::SinkExt::send(&mut *client_framed, reset_pkt)
            .await
            .map_err(ProxyError::Protocol)?;
    }
    futures_util::SinkExt::send(&mut *client_framed, pkt.clone())
        .await
        .map_err(ProxyError::Protocol)?;
    Ok(true)
}

/// Processes a serverbound Play plugin message for Legacy Forge `FML|HS` phase tracking and
/// DoS-bounded queuing (`4 MiB` / `1024` messages).
/// Returns `Ok(true)` if the packet has been completely handled/queued/forwarded.
pub async fn handle_serverbound_plugin_message(
    pkt: &RawPacket,
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
) -> Result<bool, ProxyError> {
    let proto = ctx.protocol_version;
    if proto >= 764 || pkt.id() != PacketRegistry::serverbound_plugin_message(proto) {
        return Ok(false);
    }
    let Ok((ch, data)) = mc_protocol::decode_plugin_message_payload(pkt.payload(), proto) else {
        return Ok(false);
    };

    if ch == FML_LEGACY_HANDSHAKE_CHANNEL {
        let action = {
            let mut forge = ctx
                .tracker
                .legacy_forge
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            forge.on_serverbound_fml_hs(pkt.clone(), &data)
        };
        dispatch_fml_action(
            action,
            session_handler,
            ctx,
            client_framed,
            backend_framed,
            pkt,
        )
        .await?;
        return Ok(true);
    }

    // Channel registration, brand, and BungeeCord spoof prevention remain in serverbound handler.
    if ch == "REGISTER"
        || ch == "UNREGISTER"
        || ch == "minecraft:register"
        || ch == "minecraft:unregister"
        || ch == "MC|Brand"
        || ch == "minecraft:brand"
        || ch.eq_ignore_ascii_case("bungeecord:main")
        || ch.eq_ignore_ascii_case("bungeecord")
    {
        return Ok(false);
    }

    let action = {
        let mut forge = ctx
            .tracker
            .legacy_forge
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        forge.on_serverbound_other_plugin_message(pkt.clone(), proto)
    };
    match action {
        ServerboundFmlAction::Queued => Ok(true),
        ServerboundFmlAction::OverflowDisconnect(reason) => {
            disconnect_plugin_overflow(session_handler, ctx, client_framed, reason).await?;
            Err(ProxyError::Disconnected(reason.into()))
        }
        ServerboundFmlAction::Forward { .. } => Ok(false),
    }
}

async fn dispatch_fml_action(
    action: ServerboundFmlAction,
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    pkt: &RawPacket,
) -> Result<(), ProxyError> {
    let proto = ctx.protocol_version;
    match action {
        ServerboundFmlAction::Forward {
            parsed_mods,
            just_completed,
        } => {
            if let Some(mods) = parsed_mods {
                if !mods.is_empty() && session_handler.event_bus.has_listeners() {
                    let mut ev = crate::event::ProxyEvent::PlayerModInfo {
                        player_uuid: ctx.profile.id,
                        mod_info: ModInfo::new_fml(mods),
                    };
                    session_handler.event_bus.post(&mut ev).await;
                }
            }
            futures_util::SinkExt::send(&mut *backend_framed, pkt.clone())
                .await
                .map_err(ProxyError::Protocol)?;
            if just_completed {
                let ka = build_post_fml_keepalive(proto, 0);
                let _ = futures_util::SinkExt::send(&mut *client_framed, ka).await;
                let flushed = {
                    let mut forge = ctx
                        .tracker
                        .legacy_forge
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    forge.queue.drain_all()
                };
                for q in flushed {
                    futures_util::SinkExt::send(&mut *backend_framed, q)
                        .await
                        .map_err(ProxyError::Protocol)?;
                }
            }
            Ok(())
        }
        ServerboundFmlAction::Queued => Ok(()),
        ServerboundFmlAction::OverflowDisconnect(reason) => {
            disconnect_plugin_overflow(session_handler, ctx, client_framed, reason).await?;
            Err(ProxyError::Disconnected(reason.into()))
        }
    }
}

pub(crate) async fn send_play_overflow_disconnect(
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    protocol_version: i32,
    message: &str,
) {
    let kick = create_disconnect_packet(ConnectionState::Play, protocol_version, message);
    let _ = futures_util::SinkExt::send(&mut *client_framed, kick).await;
    let _ = futures_util::SinkExt::flush(&mut *client_framed).await;
    let stream = client_framed.get_mut();
    let _ = tokio::io::AsyncWriteExt::shutdown(stream).await;
    let mut discard = [0u8; 256];
    let _ = tokio::time::timeout(std::time::Duration::from_millis(50), async {
        while let Ok(n) = tokio::io::AsyncReadExt::read(stream, &mut discard).await {
            if n == 0 {
                break;
            }
        }
    })
    .await;
}

async fn disconnect_plugin_overflow(
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    fallback: &str,
) -> Result<(), ProxyError> {
    let loc = ctx
        .tracker
        .locale()
        .or_else(|| session_handler.registry.get_locale(&ctx.profile.id));
    let translated = session_handler
        .i18n
        .tr(loc.as_deref(), "error.plugin-message-overflow", &[]);
    let msg = if translated.is_empty() {
        fallback.to_string()
    } else {
        translated
    };
    send_play_overflow_disconnect(client_framed, ctx.protocol_version, &msg).await;
    Ok(())
}
