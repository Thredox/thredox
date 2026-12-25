use super::legacy_phase::{build_fml_reset_packet, build_post_fml_keepalive, ServerboundFmlAction};
use super::send_play_overflow_disconnect;
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::event::{EventBus, ProxyEvent};
use crate::session::switch::strict_config::replay_play_client_state;
use crate::session::switch::SwitchParams;
use crate::session::{
    create_respawn_from_join_game, flip_legacy_joingame_dimension, flip_legacy_respawn_dimension,
    track_serverbound_brand_and_channels,
};
use mc_protocol::{
    ConnectionState, MinecraftCodec, ModInfo, PacketRegistry, RawPacket,
    FML_LEGACY_HANDSHAKE_CHANNEL,
};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_util::codec::Framed;
use tracing::warn;

/// Executes a pre-1.20.2 server switch while preserving Legacy Forge `FML|HS` resets,
/// full 6-step switch handshaking, bounded message queuing, and 3-packet dimension reloads.
pub async fn do_safe_legacy_forge_switch(
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    old_backend_framed: Option<&mut Framed<TcpStream, MinecraftCodec>>,
    new_backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    params: &SwitchParams<'_>,
    event_bus: Option<&EventBus>,
) -> Result<(), ProxyError> {
    let proto = params.protocol_version;
    let target_name = params.target_name;
    params.tracker.set_player_loaded(false);

    let has_fml_token = params
        .forge_token
        .as_ref()
        .is_some_and(|t| t.contains("FML"));
    let should_send_reset = {
        let mut forge = params
            .tracker
            .legacy_forge
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if has_fml_token && proto <= 340 {
            forge.is_legacy_forge_client = true;
        }
        forge.on_depart_for_new_server(proto)
    };

    if should_send_reset {
        let reset_pkt = build_fml_reset_packet(proto)?;
        let _ = futures_util::SinkExt::send(&mut *client_framed, reset_pkt).await;
    }

    if proto < 47 {
        params
            .tracker
            .track_legacy_player(params.profile.name.clone());
    }
    params
        .tracker
        .cleanup_tablist(client_framed, proto, params.profile.id)
        .await?;
    params.tracker.cleanup_hud(client_framed, proto).await?;
    params
        .tracker
        .cleanup_scoreboard(client_framed, proto)
        .await?;
    params
        .tracker
        .reset_header_footer(client_framed, proto)
        .await?;

    let join_pkt =
        wait_for_join_game_with_fml_bridge(client_framed, new_backend_framed, params, event_bus)
            .await?;

    let queued_after_join = {
        let mut forge = params
            .tracker
            .legacy_forge
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        forge.on_initial_join_game()
    };

    let use_safe_three_packet = proto <= 340
        && (has_fml_token
            || params.tracker.connection_type().is_legacy_forge()
            || params
                .tracker
                .legacy_forge
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .uses_safe_three_packet_switch(proto));

    if use_safe_three_packet {
        let real_respawn = create_respawn_from_join_game(join_pkt.payload(), proto);
        let fake_respawn = flip_legacy_respawn_dimension(&real_respawn);
        for p in [join_pkt, fake_respawn, real_respawn] {
            futures_util::SinkExt::send(&mut *client_framed, p)
                .await
                .map_err(ProxyError::Protocol)?;
        }
    } else {
        let respawn = create_respawn_from_join_game(join_pkt.payload(), proto);
        let client_join = if proto < 735 {
            flip_legacy_joingame_dimension(join_pkt.payload(), proto).map_or(join_pkt, |flipped| {
                RawPacket::new(PacketRegistry::clientbound_game_join(proto), flipped)
            })
        } else {
            join_pkt
        };
        futures_util::SinkExt::send(&mut *client_framed, client_join)
            .await
            .map_err(ProxyError::Protocol)?;
        futures_util::SinkExt::send(&mut *client_framed, respawn)
            .await
            .map_err(ProxyError::Protocol)?;
    }

    if let Some(old_backend) = old_backend_framed {
        let _ = tokio::io::AsyncWriteExt::shutdown(old_backend.get_mut()).await;
    }

    replay_play_client_state(params.tracker, new_backend_framed, proto).await?;

    for queued_pkt in queued_after_join {
        futures_util::SinkExt::send(new_backend_framed, queued_pkt)
            .await
            .map_err(ProxyError::Protocol)?;
    }

    let _ = target_name;
    Ok(())
}

async fn wait_for_join_game_with_fml_bridge(
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    new_backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    params: &SwitchParams<'_>,
    event_bus: Option<&EventBus>,
) -> Result<RawPacket, ProxyError> {
    let proto = params.protocol_version;
    let target_name = params.target_name;
    let join_id = PacketRegistry::clientbound_game_join(proto);
    let play_disc_id =
        PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Play, proto);
    let play_push_id = PacketRegistry::clientbound_resource_pack_push(proto, false);
    let play_rp_resp_id = PacketRegistry::serverbound_resource_pack_response(proto, false);
    let ka_cb_id = PacketRegistry::clientbound_keepalive(proto);
    let ka_sb_id = PacketRegistry::serverbound_keepalive(proto);
    let pm_cb_id = PacketRegistry::clientbound_plugin_message(proto);
    let pm_sb_id = PacketRegistry::serverbound_plugin_message(proto);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);

    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            break;
        }
        let slice = (deadline - now).min(Duration::from_millis(500));
        tokio::select! {
            res = timeout(slice, futures_util::StreamExt::next(new_backend_framed)) => {
                match res {
                    Ok(Some(Ok(pkt))) => {
                        let pkt_id = pkt.id();
                        if pkt_id == play_disc_id {
                            let clean = decode_play_disconnect_reason(pkt.payload(), proto);
                            warn!(target = target_name, reason = %clean, "Backend disconnected player during pre-1.20.2 switch");
                            return Err(ProxyError::BackendHandshakeFailed(clean));
                        }
                        if pkt_id == join_id {
                            return Ok(pkt);
                        }
                        if pkt_id == pm_cb_id {
                            handle_switch_clientbound_pm(pkt, client_framed, params).await?;
                        } else if Some(pkt_id) == play_push_id || pkt_id == ka_cb_id {
                            futures_util::SinkExt::send(&mut *client_framed, pkt)
                                .await
                                .map_err(ProxyError::Protocol)?;
                        }
                    }
                    Ok(Some(Err(e))) => return Err(ProxyError::Protocol(e)),
                    Ok(None) => return Err(ProxyError::Disconnected("Backend disconnected during pre-1.20.2 switch".into())),
                    Err(_) => {}
                }
            }
            c_res = futures_util::StreamExt::next(&mut *client_framed) => {
                match c_res {
                    Some(Ok(pkt)) => {
                        let pkt_id = pkt.id();
                        if Some(pkt_id) == play_rp_resp_id || pkt_id == ka_sb_id {
                            futures_util::SinkExt::send(new_backend_framed, pkt)
                                .await
                                .map_err(ProxyError::Protocol)?;
                        } else if pkt_id == pm_sb_id {
                            handle_switch_serverbound_pm(
                                pkt,
                                client_framed,
                                new_backend_framed,
                                params,
                                event_bus,
                            )
                            .await?;
                        }
                    }
                    Some(Err(e)) => return Err(ProxyError::Protocol(e)),
                    None => return Err(ProxyError::Disconnected("Client disconnected during pre-1.20.2 switch".into())),
                }
            }
        }
    }

    warn!(
        target = target_name,
        "Did not receive JoinGame packet from new backend in time"
    );
    Err(ProxyError::Disconnected(
        "Backend did not send JoinGame".into(),
    ))
}

async fn handle_switch_clientbound_pm(
    pkt: RawPacket,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    params: &SwitchParams<'_>,
) -> Result<(), ProxyError> {
    let proto = params.protocol_version;
    let Ok((ch, data)) = mc_protocol::decode_plugin_message_payload(pkt.payload(), proto) else {
        return Ok(());
    };
    if ch == FML_LEGACY_HANDSHAKE_CHANNEL {
        let need_reset = {
            let mut forge = params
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
        futures_util::SinkExt::send(&mut *client_framed, pkt)
            .await
            .map_err(ProxyError::Protocol)?;
    } else if ch == "REGISTER"
        || ch == "UNREGISTER"
        || ch == "minecraft:register"
        || ch == "minecraft:unregister"
    {
        futures_util::SinkExt::send(&mut *client_framed, pkt)
            .await
            .map_err(ProxyError::Protocol)?;
    } else if ch == crate::plugin_messaging::CHANNEL_MINECRAFT_BRAND
        || ch == crate::plugin_messaging::CHANNEL_MC_BRAND
    {
        let out_pkt =
            crate::plugin_messaging::PluginMessageHandler::handle_clientbound_brand(&pkt, proto)
                .unwrap_or(pkt);
        futures_util::SinkExt::send(&mut *client_framed, out_pkt)
            .await
            .map_err(ProxyError::Protocol)?;
    } else if !ch.eq_ignore_ascii_case("bungeecord:main") && !ch.eq_ignore_ascii_case("bungeecord")
    {
        // Preserve custom/modded plugin messages arriving from the backend before JoinGame.
        futures_util::SinkExt::send(&mut *client_framed, pkt)
            .await
            .map_err(ProxyError::Protocol)?;
    }
    Ok(())
}

async fn handle_switch_serverbound_pm(
    pkt: RawPacket,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    new_backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    params: &SwitchParams<'_>,
    event_bus: Option<&EventBus>,
) -> Result<(), ProxyError> {
    let proto = params.protocol_version;
    let Ok((ch, data)) = mc_protocol::decode_plugin_message_payload(pkt.payload(), proto) else {
        return Ok(());
    };

    if ch == FML_LEGACY_HANDSHAKE_CHANNEL {
        let action = {
            let mut forge = params
                .tracker
                .legacy_forge
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            forge.on_serverbound_fml_hs(pkt.clone(), &data)
        };
        match action {
            ServerboundFmlAction::Forward {
                parsed_mods,
                just_completed,
            } => {
                if let Some(mods) = parsed_mods {
                    if !mods.is_empty() {
                        if let Some(bus) = event_bus {
                            if bus.has_listeners() {
                                let mut ev = ProxyEvent::PlayerModInfo {
                                    player_uuid: params.profile.id,
                                    mod_info: ModInfo::new_fml(mods),
                                };
                                bus.post(&mut ev).await;
                            }
                        }
                    }
                }
                futures_util::SinkExt::send(new_backend_framed, pkt)
                    .await
                    .map_err(ProxyError::Protocol)?;
                if just_completed {
                    let ka = build_post_fml_keepalive(proto, 0);
                    let _ = futures_util::SinkExt::send(&mut *client_framed, ka).await;
                }
            }
            ServerboundFmlAction::Queued => {}
            ServerboundFmlAction::OverflowDisconnect(reason) => {
                send_play_overflow_disconnect(client_framed, proto, reason).await;
                return Err(ProxyError::Disconnected(reason.into()));
            }
        }
        return Ok(());
    }

    if ch == "REGISTER"
        || ch == "UNREGISTER"
        || ch == "minecraft:register"
        || ch == "minecraft:unregister"
        || ch == "MC|Brand"
        || ch == "minecraft:brand"
    {
        track_serverbound_brand_and_channels(params.tracker, &ch, &data, proto);
        return Ok(());
    }

    if ch.eq_ignore_ascii_case("bungeecord:main") || ch.eq_ignore_ascii_case("bungeecord") {
        return Ok(());
    }

    let action = {
        let mut forge = params
            .tracker
            .legacy_forge
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        forge.on_serverbound_other_plugin_message(pkt.clone(), proto)
    };
    match action {
        ServerboundFmlAction::Forward { .. } => {
            futures_util::SinkExt::send(new_backend_framed, pkt)
                .await
                .map_err(ProxyError::Protocol)?;
        }
        ServerboundFmlAction::Queued => {}
        ServerboundFmlAction::OverflowDisconnect(reason) => {
            send_play_overflow_disconnect(client_framed, proto, reason).await;
            return Err(ProxyError::Disconnected(reason.into()));
        }
    }
    Ok(())
}

fn decode_play_disconnect_reason(payload: &[u8], proto: i32) -> String {
    let raw = if proto >= 765 {
        mc_protocol::extract_text_from_nbt(payload)
            .unwrap_or_else(|| String::from_utf8_lossy(payload).to_string())
    } else {
        let mut s = payload;
        if let Ok(json_str) = mc_protocol::read_string(&mut s, 32767) {
            mc_protocol::extract_text_from_json(&json_str)
        } else {
            String::from_utf8_lossy(payload).to_string()
        }
    };
    raw.trim().to_string()
}
