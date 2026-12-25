mod packets;

use super::events::{execute_bridge_step, handle_session_event};
use super::{BridgeContext, BridgeLoopState, BridgeStep, BundleState};
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::registry::PlayerSessionEvent;
use crate::session::config_phase::decode_config_disconnect_reason;
use crate::session::{create_disconnect_packet, SessionHandler};
use mc_protocol::{ConnectionState, MinecraftCodec, PacketRegistry, RawPacket};
use packets::{handle_midplay_backend_packet, handle_midplay_client_packet, MidPlayConfigIds};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_util::codec::Framed;
use tracing::warn;

pub(super) enum MidPlayConfigOutcome {
    Completed,
    SwitchServer(String),
    EnterLimbo {
        world_id: i32,
        spawn: mc_limbo::Location,
        gamemode: mc_limbo::GameMode,
        entry_message: Option<String>,
    },
    BackendDisconnect {
        kick_reason: Option<String>,
        disconnect_pkt: Option<RawPacket>,
        err_msg: &'static str,
    },
}

/// Runs the mid-play `StartConfiguration` -> `ConfigurationAcknowledged` -> `Configuration` -> `FinishConfigurationAck` sub-loop.
#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_midplay_config_step(
    session_handler: &SessionHandler,
    ctx: &mut BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    state: &mut BridgeLoopState,
    bundle: &mut BundleState,
    session_rx: &mut mpsc::Receiver<PlayerSessionEvent>,
) -> Result<(), ProxyError> {
    let outcome = run_midplay_configuration(
        session_handler,
        ctx,
        client_framed,
        backend_framed,
        state,
        bundle,
        session_rx,
    )
    .await?;

    match outcome {
        MidPlayConfigOutcome::Completed => Ok(()),
        MidPlayConfigOutcome::SwitchServer(target) => {
            let mut switch_state = crate::session::switch::SwitchExecutionState {
                client_in_config: true,
                disconnect_on_error: true,
                client_failed: false,
            };
            let params = crate::session::SwitchParams {
                current_server: ctx.current_server,
                profile: ctx.profile,
                client_addr: ctx.client_addr,
                protocol_version: ctx.protocol_version,
                target_name: &target,
                is_switching: ctx.is_switching.clone(),
                tracker: ctx.tracker,
                forge_token: ctx.forge_token.clone(),
            };
            crate::session::switch::try_switch_server_tracked(
                session_handler,
                client_framed,
                backend_framed,
                params,
                &mut switch_state,
            )
            .await?;
            bundle.in_config = false;
            bundle.flush_pending(client_framed).await?;
            backend_framed
                .codec_mut()
                .set_intercept_ids(Some(state.play_intercept_arc.clone()));
            backend_framed.codec_mut().set_passthrough(true);
            Ok(())
        }
        MidPlayConfigOutcome::EnterLimbo {
            world_id,
            spawn,
            gamemode,
            entry_message,
        } => {
            state.in_initial_config = true;
            let step = BridgeStep::EnterLimbo {
                world_id,
                spawn,
                gamemode,
                entry_message,
            };
            Box::pin(execute_bridge_step(
                step,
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
        MidPlayConfigOutcome::BackendDisconnect {
            kick_reason,
            disconnect_pkt,
            err_msg,
        } => {
            let step = BridgeStep::BackendDisconnect {
                custom_fallback: None,
                kick_reason,
                fallback_pkt: disconnect_pkt,
                err_msg,
                limbo_world: None,
                limbo_message: None,
                cancel_fallback: false,
                kicked_event_posted: false,
                client_in_config: true,
            };
            Box::pin(execute_bridge_step(
                step,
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
    }
}

async fn run_midplay_configuration(
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    state: &mut BridgeLoopState,
    bundle: &mut BundleState,
    session_rx: &mut mpsc::Receiver<PlayerSessionEvent>,
) -> Result<MidPlayConfigOutcome, ProxyError> {
    let mut deferred_step: Option<MidPlayConfigOutcome> = None;

    if let Some(early_exit) = await_configuration_acknowledged(
        session_handler,
        ctx,
        client_framed,
        backend_framed,
        state,
        bundle,
        session_rx,
        &mut deferred_step,
    )
    .await?
    {
        return Ok(early_exit);
    }

    if let Some(step) = deferred_step {
        return Ok(step);
    }

    backend_framed.codec_mut().set_passthrough(false);
    backend_framed.codec_mut().set_intercept_ids(None);

    bridge_midplay_config_loop(
        session_handler,
        ctx,
        client_framed,
        backend_framed,
        state,
        bundle,
        session_rx,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn await_configuration_acknowledged(
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    state: &mut BridgeLoopState,
    bundle: &mut BundleState,
    session_rx: &mut mpsc::Receiver<PlayerSessionEvent>,
    deferred_step: &mut Option<MidPlayConfigOutcome>,
) -> Result<Option<MidPlayConfigOutcome>, ProxyError> {
    let proto = ctx.protocol_version;
    let ack_cfg_id =
        PacketRegistry::serverbound_configuration_acknowledged(proto).ok_or_else(|| {
            ProxyError::Protocol(mc_protocol::ProtocolError::Custom(
                "Unsupported ConfigurationAcknowledged protocol".into(),
            ))
        })?;
    let ack_deadline = tokio::time::Instant::now() + Duration::from_secs(10);

    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(ack_deadline) => {
                return Err(ProxyError::Disconnected(
                    "Client failed to acknowledge configuration in time".into(),
                ));
            }
            event = session_rx.recv() => {
                let step = handle_session_event(
                    event, session_handler, ctx, client_framed, backend_framed, bundle,
                ).await?;
                if let Some(outcome) = map_event_step(step) {
                    if matches!(outcome, MidPlayConfigOutcome::BackendDisconnect { .. }) {
                        return Ok(Some(outcome));
                    }
                    *deferred_step = Some(outcome);
                }
            }
            client_res = futures_util::StreamExt::next(&mut *client_framed) => {
                match client_res {
                    Some(Ok(pkt)) => {
                        check_rate_limit(session_handler, ctx, client_framed, state, &pkt).await?;
                        let is_ack = pkt.id() == ack_cfg_id;
                        if let Err(err) = futures_util::SinkExt::send(&mut *backend_framed, pkt).await {
                            warn!(server = %ctx.current_server.name, error = %err, "Backend write failed during reconfigure");
                            return Ok(Some(MidPlayConfigOutcome::BackendDisconnect {
                                kick_reason: None,
                                disconnect_pkt: None,
                                err_msg: "Backend write failed during reconfigure",
                            }));
                        }
                        if is_ack {
                            let _ = futures_util::SinkExt::flush(&mut *backend_framed).await;
                            return Ok(None);
                        }
                    }
                    Some(Err(e)) => return Err(ProxyError::Protocol(e)),
                    None => {
                        return Err(ProxyError::Disconnected(
                            "Client disconnected waiting for configuration acknowledgement".into(),
                        ));
                    }
                }
            }
        }
    }
}

async fn bridge_midplay_config_loop(
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    state: &mut BridgeLoopState,
    bundle: &mut BundleState,
    session_rx: &mut mpsc::Receiver<PlayerSessionEvent>,
) -> Result<MidPlayConfigOutcome, ProxyError> {
    let proto = ctx.protocol_version;
    let ids = MidPlayConfigIds::new(proto);
    let read_timeout = match session_handler.config.load().security.read_timeout_secs {
        0 => None,
        secs => Some(Duration::from_secs(secs.max(20))),
    };
    let mut idle_deadline = read_timeout.map(|dur| tokio::time::Instant::now() + dur);
    let mut finish_ack_deadline: Option<tokio::time::Instant> = None;
    let mut backend_sent_known_packs = false;
    let mut finish_sent = false;

    loop {
        tokio::select! {
            _ = async {
                match idle_deadline {
                    Some(dl) => tokio::time::sleep_until(dl).await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                return Err(ProxyError::Disconnected("Mid-play configuration timed out".into()));
            }
            _ = async {
                match finish_ack_deadline {
                    Some(dl) => tokio::time::sleep_until(dl).await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                return Err(ProxyError::Disconnected(
                    "Client failed to acknowledge finish configuration in time".into(),
                ));
            }
            event = session_rx.recv() => {
                let step = handle_session_event(
                    event, session_handler, ctx, client_framed, backend_framed, bundle,
                ).await?;
                if let Some(outcome) = map_event_step(step) {
                    return Ok(outcome);
                }
            }
            backend_res = futures_util::StreamExt::next(&mut *backend_framed) => {
                idle_deadline = read_timeout.map(|dur| tokio::time::Instant::now() + dur);
                match backend_res {
                    Some(Ok(pkt)) => {
                        if pkt.id() == ids.cfg_disconnect_id {
                            let clean_reason = decode_config_disconnect_reason(pkt.payload(), proto);
                            warn!(server = %ctx.current_server.name, reason = %clean_reason, "Backend kicked player during mid-play configuration");
                            return Ok(MidPlayConfigOutcome::BackendDisconnect {
                                kick_reason: Some(clean_reason),
                                disconnect_pkt: Some(pkt),
                                err_msg: "Player kicked during mid-play configuration",
                            });
                        }
                        handle_midplay_backend_packet(
                            pkt, &ids, session_handler, ctx, client_framed, backend_framed,
                            &mut backend_sent_known_packs, &mut finish_sent, &mut finish_ack_deadline,
                        ).await?;
                    }
                    Some(Err(_)) | None => {
                        warn!(server = %ctx.current_server.name, "Backend disconnected during mid-play configuration");
                        return Ok(MidPlayConfigOutcome::BackendDisconnect {
                            kick_reason: None,
                            disconnect_pkt: None,
                            err_msg: "Backend disconnected during mid-play configuration",
                        });
                    }
                }
            }
            client_res = futures_util::StreamExt::next(&mut *client_framed) => {
                idle_deadline = read_timeout.map(|dur| tokio::time::Instant::now() + dur);
                match client_res {
                    Some(Ok(pkt)) => {
                        check_rate_limit(session_handler, ctx, client_framed, state, &pkt).await?;
                        if let Some(outcome) = handle_midplay_client_packet(
                            pkt, &ids, session_handler, ctx, client_framed, backend_framed,
                            state, bundle, backend_sent_known_packs, finish_sent,
                        ).await? {
                            return Ok(outcome);
                        }
                    }
                    Some(Err(e)) => return Err(ProxyError::Protocol(e)),
                    None => {
                        return Err(ProxyError::Disconnected(
                            "Client disconnected during mid-play configuration".into(),
                        ));
                    }
                }
            }
        }
    }
}

fn map_event_step(step: BridgeStep) -> Option<MidPlayConfigOutcome> {
    match step {
        BridgeStep::SwitchServer(t) => Some(MidPlayConfigOutcome::SwitchServer(t)),
        BridgeStep::EnterLimbo {
            world_id,
            spawn,
            gamemode,
            entry_message,
        } => Some(MidPlayConfigOutcome::EnterLimbo {
            world_id,
            spawn,
            gamemode,
            entry_message,
        }),
        BridgeStep::BackendDisconnect {
            kick_reason,
            fallback_pkt,
            err_msg,
            ..
        } => Some(MidPlayConfigOutcome::BackendDisconnect {
            kick_reason,
            disconnect_pkt: fallback_pkt,
            err_msg,
        }),
        _ => None,
    }
}

async fn check_rate_limit(
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    state: &mut BridgeLoopState,
    pkt: &RawPacket,
) -> Result<(), ProxyError> {
    if state.limiter.check_packet(pkt) {
        return Ok(());
    }
    let msg = session_handler.i18n.tr(
        ctx.tracker.locale().as_deref(),
        "kick.packet-rate-limit",
        &[],
    );
    let kick = create_disconnect_packet(ConnectionState::Configuration, ctx.protocol_version, &msg);
    let _ = futures_util::SinkExt::send(&mut *client_framed, kick).await;
    Err(ProxyError::Disconnected(
        "Exceeded packet rate limit".into(),
    ))
}
