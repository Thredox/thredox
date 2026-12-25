use super::outbound::SessionRuntime;
use super::LimboCommand;
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::session::resource_pack::{apply_resource_pack_pop, record_pending_pack};
use crate::session::state_tracker::SessionStateTracker;
use crate::text_component::TextComponent;
use futures_util::SinkExt;
use mc_limbo::{
    encode_boss_bar_packet, encode_container_close, encode_container_set_content,
    encode_display_objective, encode_open_screen, encode_reset_score, encode_resource_pack_pop,
    encode_resource_pack_push, encode_scoreboard_objective, encode_update_score, BossBarAction,
    ObjectiveMode, WorldVersion, DISPLAY_SLOT_SIDEBAR,
};
use mc_protocol::MinecraftCodec;
use std::collections::HashSet;
use tokio::net::TcpStream;
use tokio_util::codec::Framed;

const LIMBO_SCOREBOARD_OBJECTIVE: &str = "thredox_sb";

fn text_variants(raw: &str, proto: i32) -> (String, String) {
    let legacy = TextComponent::to_legacy_string(raw);
    let json = TextComponent::parse(raw).to_json_value(proto).to_string();
    (legacy, json)
}

pub(super) async fn send_limbo_title_event(
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    proto: i32,
    title: &str,
    subtitle: Option<&str>,
    fade_in: Option<i32>,
    stay: Option<i32>,
    fade_out: Option<i32>,
) -> Result<(), ProxyError> {
    if let (Some(fi), Some(st), Some(fo)) = (fade_in, stay, fade_out) {
        if let Some(p) = crate::session::create_title_times_packet(fi, st, fo, proto) {
            client_framed.send(p).await.map_err(ProxyError::Protocol)?;
        }
    }
    if let Some(sub) = subtitle {
        if let Some(p) = crate::session::create_title_subtitle_packet(sub, proto) {
            client_framed.send(p).await.map_err(ProxyError::Protocol)?;
        }
    }
    if let Some(p) = crate::session::create_title_text_packet(title, proto) {
        client_framed.send(p).await.map_err(ProxyError::Protocol)?;
    }
    Ok(())
}

pub(super) async fn send_disconnect_and_exit(
    session: &crate::session::SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    player_id: uuid::Uuid,
    pkt: mc_protocol::RawPacket,
    reason: String,
) -> super::LimboExitReason {
    let _ = client_framed.send(pkt).await;
    let _ = client_framed.flush().await;
    session
        .limbo_manager
        .dispatch_limbo_disconnect_async(player_id)
        .await;
    super::LimboExitReason::Disconnected(reason)
}

pub(super) async fn handle_limbo_resource_pack_response(
    session: &crate::session::SessionHandler,
    tracker: &SessionStateTracker,
    player_uuid: uuid::Uuid,
    pack_id: Option<[u8; 16]>,
    status: i32,
) {
    let pack_uuid = pack_id.map(uuid::Uuid::from_bytes);
    crate::session::resource_pack::record_pack_response_status(
        &tracker.tracked_resource_packs,
        &tracker.resource_pack_hashes,
        &tracker.applied_pack_hashes,
        pack_uuid,
        None,
        status,
    );
    if session.event_bus.has_listeners() {
        let mut rp_ev = crate::event::ProxyEvent::ResourcePackResponse {
            player_uuid,
            pack_id: pack_uuid,
            status,
        };
        session.event_bus.post(&mut rp_ev).await;
    }
}

pub(super) async fn close_open_window_on_exit(
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    version: WorldVersion,
    rt: &mut SessionRuntime,
) -> Result<(), ProxyError> {
    if let Some(wid) = rt.open_window_id.take() {
        client_framed
            .send(encode_container_close(version, wid))
            .await
            .map_err(ProxyError::Protocol)?;
    }
    Ok(())
}

pub(super) async fn apply_hud_or_inventory_command(
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    tracker: &SessionStateTracker,
    version: WorldVersion,
    cmd: LimboCommand,
    rt: &mut SessionRuntime,
) -> Result<(), ProxyError> {
    let proto = version.protocol();
    let err_map = |e: mc_limbo::LimboError| {
        ProxyError::Protocol(mc_protocol::ProtocolError::Custom(e.to_string()))
    };
    match cmd {
        LimboCommand::SendBossBar {
            bar_id,
            title,
            progress,
            color,
            division,
        } => {
            tracker.track_bossbar(bar_id);
            let (_, json) = text_variants(&title, proto);
            if let Some(pkt) = encode_boss_bar_packet(
                version,
                bar_id.into_bytes(),
                BossBarAction::Add {
                    title_json: &json,
                    progress,
                    color,
                    division,
                    flags: 0,
                },
            ) {
                client_framed
                    .send(pkt)
                    .await
                    .map_err(ProxyError::Protocol)?;
            }
        }
        LimboCommand::UpdateBossBar {
            bar_id,
            title,
            progress,
            color,
            division,
        } => {
            let mut sent_any = false;
            if let Some(raw_title) = title {
                let (_, json) = text_variants(&raw_title, proto);
                if let Some(pkt) = encode_boss_bar_packet(
                    version,
                    bar_id.into_bytes(),
                    BossBarAction::UpdateName { title_json: &json },
                ) {
                    client_framed
                        .feed(pkt)
                        .await
                        .map_err(ProxyError::Protocol)?;
                    sent_any = true;
                }
            }
            if let Some(p) = progress {
                if let Some(pkt) = encode_boss_bar_packet(
                    version,
                    bar_id.into_bytes(),
                    BossBarAction::UpdateProgress { progress: p },
                ) {
                    client_framed
                        .feed(pkt)
                        .await
                        .map_err(ProxyError::Protocol)?;
                    sent_any = true;
                }
            }
            if let (Some(c), Some(d)) = (color, division) {
                if let Some(pkt) = encode_boss_bar_packet(
                    version,
                    bar_id.into_bytes(),
                    BossBarAction::UpdateStyle {
                        color: c,
                        division: d,
                    },
                ) {
                    client_framed
                        .feed(pkt)
                        .await
                        .map_err(ProxyError::Protocol)?;
                    sent_any = true;
                }
            }
            if sent_any {
                client_framed.flush().await.map_err(ProxyError::Protocol)?;
            }
        }
        LimboCommand::RemoveBossBar { bar_id } => {
            tracker.untrack_bossbar(&bar_id);
            if let Some(pkt) =
                encode_boss_bar_packet(version, bar_id.into_bytes(), BossBarAction::Remove)
            {
                client_framed
                    .send(pkt)
                    .await
                    .map_err(ProxyError::Protocol)?;
            }
        }
        LimboCommand::SetScoreboard { title, lines } => {
            let (legacy_title, json_title) = text_variants(&title, proto);
            for old in rt.active_scoreboard_entries.drain(..) {
                client_framed
                    .feed(encode_reset_score(
                        version,
                        &old,
                        LIMBO_SCOREBOARD_OBJECTIVE,
                    ))
                    .await
                    .map_err(ProxyError::Protocol)?;
            }
            if !rt.scoreboard_created {
                rt.scoreboard_created = true;
                tracker.track_scoreboard_objective(LIMBO_SCOREBOARD_OBJECTIVE.to_string());
                client_framed
                    .feed(encode_scoreboard_objective(
                        version,
                        LIMBO_SCOREBOARD_OBJECTIVE,
                        ObjectiveMode::Create,
                        &legacy_title,
                        &json_title,
                    ))
                    .await
                    .map_err(ProxyError::Protocol)?;
                client_framed
                    .feed(encode_display_objective(
                        version,
                        DISPLAY_SLOT_SIDEBAR,
                        LIMBO_SCOREBOARD_OBJECTIVE,
                    ))
                    .await
                    .map_err(ProxyError::Protocol)?;
            } else {
                client_framed
                    .feed(encode_scoreboard_objective(
                        version,
                        LIMBO_SCOREBOARD_OBJECTIVE,
                        ObjectiveMode::Update,
                        &legacy_title,
                        &json_title,
                    ))
                    .await
                    .map_err(ProxyError::Protocol)?;
            }

            let mut used = HashSet::new();
            let total = lines.len();
            for (idx, raw_line) in lines.into_iter().enumerate() {
                let mut entry = TextComponent::to_legacy_string(&raw_line);
                if entry.is_empty() || used.contains(&entry) {
                    entry.push_str(&format!("\u{00A7}{:x}\u{00A7}r", idx & 0x0F));
                }
                while !used.insert(entry.clone()) {
                    entry.push('\u{00A7}');
                }
                let score = (total - idx) as i32;
                client_framed
                    .feed(encode_update_score(
                        version,
                        &entry,
                        LIMBO_SCOREBOARD_OBJECTIVE,
                        score,
                    ))
                    .await
                    .map_err(ProxyError::Protocol)?;
                rt.active_scoreboard_entries.push(entry);
            }
            client_framed.flush().await.map_err(ProxyError::Protocol)?;
        }
        LimboCommand::RemoveScoreboard => {
            rt.scoreboard_created = false;
            tracker.untrack_scoreboard_objective(LIMBO_SCOREBOARD_OBJECTIVE);
            for old in rt.active_scoreboard_entries.drain(..) {
                client_framed
                    .feed(encode_reset_score(
                        version,
                        &old,
                        LIMBO_SCOREBOARD_OBJECTIVE,
                    ))
                    .await
                    .map_err(ProxyError::Protocol)?;
            }
            client_framed
                .send(encode_scoreboard_objective(
                    version,
                    LIMBO_SCOREBOARD_OBJECTIVE,
                    ObjectiveMode::Remove,
                    "",
                    r#"{"text":""}"#,
                ))
                .await
                .map_err(ProxyError::Protocol)?;
        }
        LimboCommand::SendResourcePack {
            pack_id,
            url,
            hash,
            forced,
            prompt,
        } => {
            record_pending_pack(
                &tracker.tracked_resource_packs,
                &tracker.resource_pack_hashes,
                pack_id,
                hash.clone(),
            );
            let prompt_json = prompt.map(|raw| text_variants(&raw, proto).1);
            if let Some(pkt) = encode_resource_pack_push(
                version,
                pack_id.into_bytes(),
                &url,
                &hash,
                forced,
                prompt_json.as_deref(),
            ) {
                client_framed
                    .send(pkt)
                    .await
                    .map_err(ProxyError::Protocol)?;
            }
        }
        LimboCommand::RemoveResourcePack { pack_id } => {
            if let Some(pkt) =
                encode_resource_pack_pop(version, pack_id.map(uuid::Uuid::into_bytes))
            {
                apply_resource_pack_pop(
                    &tracker.tracked_resource_packs,
                    &tracker.resource_pack_hashes,
                    &tracker.applied_pack_hashes,
                    pkt.payload(),
                );
                client_framed
                    .send(pkt)
                    .await
                    .map_err(ProxyError::Protocol)?;
            }
        }
        LimboCommand::OpenInventory {
            window_id,
            title,
            rows,
            slots,
        } => {
            let (legacy, json) = text_variants(&title, proto);
            let expected = (rows as usize) * 9;
            let mut normalized = Vec::with_capacity(expected);
            for idx in 0..expected {
                normalized.push(slots.get(idx).cloned().flatten());
            }
            let open_pkt =
                encode_open_screen(version, window_id, rows, &legacy, &json).map_err(err_map)?;
            rt.open_container_state_id = rt.open_container_state_id.wrapping_add(1).max(1);
            let content_pkt = encode_container_set_content(
                version,
                window_id,
                rt.open_container_state_id,
                &normalized,
            )
            .map_err(err_map)?;
            rt.open_window_id = Some(window_id);
            client_framed
                .feed(open_pkt)
                .await
                .map_err(ProxyError::Protocol)?;
            client_framed
                .send(content_pkt)
                .await
                .map_err(ProxyError::Protocol)?;
        }
        LimboCommand::CloseInventory { window_id } => {
            if rt.open_window_id == Some(window_id) || window_id == 0 {
                rt.open_window_id = None;
            }
            client_framed
                .send(encode_container_close(version, window_id))
                .await
                .map_err(ProxyError::Protocol)?;
        }
        _ => {}
    }
    Ok(())
}
