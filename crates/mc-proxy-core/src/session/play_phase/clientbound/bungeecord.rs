use super::super::{BridgeContext, BridgeStep};
use crate::error::ProxyError;
use crate::plugin_messaging::PluginMessageAction;
use crate::registry::PlayerSessionEvent;
use crate::session::SessionHandler;
use mc_protocol::{MinecraftCodec, PacketRegistry, RawPacket};
use tokio::net::TcpStream;
use tokio_util::codec::Framed;

pub(super) async fn handle_bungeecord_message(
    pkt: &RawPacket,
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
) -> Result<Option<BridgeStep>, ProxyError> {
    let protocol_version = ctx.protocol_version;
    if pkt.id() != PacketRegistry::clientbound_plugin_message(protocol_version) {
        return Ok(None);
    }
    let Ok((channel, payload_slice)) =
        mc_protocol::decode_plugin_message_view(pkt.payload(), protocol_version)
    else {
        return Ok(None);
    };

    let mut owned_event_payload: Option<(String, Vec<u8>)> = None;
    if session_handler.event_bus.has_plugin_message_listeners() {
        let mut pm_ev = crate::event::ProxyEvent::PluginMessage {
            channel: channel.clone(),
            data: payload_slice.to_vec(),
            cancelled: false,
        };
        crate::event::with_event_player_uuid(
            ctx.profile.id,
            session_handler.event_bus.post(&mut pm_ev),
        )
        .await;
        if let crate::event::ProxyEvent::PluginMessage {
            cancelled: true, ..
        } = pm_ev
        {
            return Ok(Some(BridgeStep::Continue));
        }
        if let crate::event::ProxyEvent::PluginMessage {
            channel: ch,
            data: d,
            ..
        } = pm_ev
        {
            owned_event_payload = Some((ch, d));
        }
    }
    let (effective_channel, effective_data): (&str, &[u8]) = match &owned_event_payload {
        Some((ch, d)) => (ch.as_str(), d.as_slice()),
        None => (channel.as_str(), payload_slice),
    };

    let cfg = session_handler.config.load();
    if cfg.bungee_plugin_message_channel
        && (effective_channel == "bungeecord:main" || effective_channel == "BungeeCord")
    {
        let action = session_handler
            .plugin_message_handler
            .handle_bungeecord_message(
                &ctx.profile.id,
                &ctx.profile.name,
                &ctx.current_server.name,
                protocol_version,
                PacketRegistry::serverbound_plugin_message(protocol_version),
                effective_data,
            );
        let registry = &session_handler.registry;
        match action {
            PluginMessageAction::RespondToBackend(resp_pkt) => {
                if let Some(step) =
                    super::super::send_backend_or_disconnect(backend_framed, resp_pkt, ctx).await
                {
                    return Ok(Some(step));
                }
            }
            PluginMessageAction::ForwardToServer {
                target,
                channel,
                data,
            } => {
                registry.forward_to_server(&target, channel, data);
            }
            PluginMessageAction::ForwardToPlayer {
                player_name,
                channel,
                data,
            } => {
                registry.send_to_username(
                    &player_name,
                    PlayerSessionEvent::ForwardPluginMessage { channel, data },
                );
            }
            PluginMessageAction::ConnectPlayer { target_server } => {
                return Ok(Some(BridgeStep::SwitchServer(target_server)));
            }
            PluginMessageAction::ConnectOtherPlayer {
                player_name,
                target_server,
            } => {
                registry.send_to_username(
                    &player_name,
                    PlayerSessionEvent::SwitchServer(target_server),
                );
            }
            PluginMessageAction::KickPlayer {
                player_name,
                reason,
            } => {
                registry.send_to_username(&player_name, PlayerSessionEvent::Kick(reason));
            }
            PluginMessageAction::KickPlayerRaw {
                player_name,
                json_reason,
            } => {
                registry.kick_player_raw(&player_name, json_reason);
            }
            PluginMessageAction::SendMessage {
                player_name,
                message,
            } => {
                if player_name == "ALL" {
                    registry.broadcast(PlayerSessionEvent::SendMessage(message));
                } else {
                    registry
                        .send_to_username(&player_name, PlayerSessionEvent::SendMessage(message));
                }
            }
            PluginMessageAction::SendMessageRaw { player_name, json } => {
                let val = serde_json::from_str(&json)
                    .unwrap_or_else(|_| serde_json::json!({ "text": json }));
                if player_name == "ALL" {
                    registry.broadcast(PlayerSessionEvent::SendJson(val));
                } else {
                    registry.send_to_username(&player_name, PlayerSessionEvent::SendJson(val));
                }
            }
            PluginMessageAction::None => {}
        }
        return Ok(Some(BridgeStep::Continue));
    }

    Ok(None)
}
