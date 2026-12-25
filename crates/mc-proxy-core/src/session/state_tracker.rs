use bytes::{BufMut, Bytes, BytesMut};
use mc_protocol::{PacketRegistry, RawPacket};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use uuid::Uuid;

/// Verified 1.19.3+ chat session public key metadata sent via `ChatSessionUpdate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSessionState {
    pub session_id: Uuid,
    pub expires_at: i64,
    pub public_key: Vec<u8>,
    pub key_signature: Vec<u8>,
}

/// State tracker maintaining per-session client and server synchronized states.
/// Tracks BossBars, TabList entries, Scoreboard objectives/teams, registered channels,
/// resource pack applications, transfer status, chat session, and pre-1.20.2 ClientSettings.
#[derive(Clone, Default)]
pub struct SessionStateTracker {
    pub bossbars: Arc<Mutex<Vec<Uuid>>>,
    pub clientside_channels: Arc<Mutex<HashSet<String>>>,
    pub pending_pings: Arc<Mutex<HashMap<i64, Instant>>>,
    pub tracked_players: Arc<Mutex<HashSet<Uuid>>>,
    pub tracked_legacy_names: Arc<Mutex<HashSet<String>>>,
    pub tracked_resource_packs: Arc<Mutex<HashSet<Uuid>>>,
    pub applied_pack_hashes: Arc<Mutex<HashSet<String>>>,
    pub resource_pack_hashes: Arc<Mutex<HashMap<Uuid, String>>>,
    pub scoreboard_objectives: Arc<Mutex<HashSet<String>>>,
    pub scoreboard_teams: Arc<Mutex<HashSet<String>>>,
    pub last_client_settings: Arc<Mutex<Option<Bytes>>>,
    pub locale: Arc<Mutex<Option<String>>>,
    pub already_in_play: Arc<AtomicBool>,
    pub backend_connected: Arc<AtomicBool>,
    pub is_transferred: Arc<AtomicBool>,
    pub chat_session: Arc<Mutex<Option<ChatSessionState>>>,
    pub chat_tracker: crate::session::play_phase::serverbound::signed_chat::ChatSessionTracker,
    pub player_key: Arc<Mutex<Option<mc_protocol::forwarding::ForwardedPlayerKey>>>,
    pub requested_host: Arc<Mutex<String>>,
    pub client_brand: Arc<Mutex<Option<(String, String)>>>,
    pub player_loaded: Arc<AtomicBool>,
    pub connection_type: Arc<Mutex<mc_protocol::ConnectionType>>,
    pub legacy_forge: Arc<Mutex<crate::session::forge::LegacyForgeSessionState>>,
}

impl SessionStateTracker {
    pub fn new() -> Self {
        Self {
            backend_connected: Arc::new(AtomicBool::new(true)),
            ..Self::default()
        }
    }

    pub fn set_player_key(&self, key: Option<mc_protocol::forwarding::ForwardedPlayerKey>) {
        *self.player_key.lock().unwrap_or_else(|e| e.into_inner()) = key;
    }

    pub fn set_connection_type(
        &self,
        connection_type: mc_protocol::ConnectionType,
        protocol_version: i32,
    ) {
        self.legacy_forge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .configure_from_connection_type(&connection_type, protocol_version);
        *self
            .connection_type
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = connection_type;
    }

    pub fn connection_type(&self) -> mc_protocol::ConnectionType {
        self.connection_type
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn client_mod_info(&self) -> Option<mc_protocol::ModInfo> {
        self.legacy_forge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .captured_mod_info()
    }

    pub fn player_key(&self) -> Option<mc_protocol::forwarding::ForwardedPlayerKey> {
        self.player_key
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_transferred(&self, val: bool) {
        self.is_transferred.store(val, Ordering::Relaxed);
    }

    pub fn is_transferred(&self) -> bool {
        self.is_transferred.load(Ordering::Relaxed)
    }

    pub fn set_chat_session(&self, session: Option<ChatSessionState>) {
        *self.chat_session.lock().unwrap_or_else(|e| e.into_inner()) = session;
    }

    pub fn chat_session(&self) -> Option<ChatSessionState> {
        self.chat_session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_already_in_play(&self, val: bool) {
        self.already_in_play.store(val, Ordering::Relaxed);
    }

    pub fn is_already_in_play(&self) -> bool {
        self.already_in_play.load(Ordering::Relaxed)
    }

    pub fn set_backend_connected(&self, val: bool) {
        self.backend_connected.store(val, Ordering::Relaxed);
    }

    pub fn is_backend_connected(&self) -> bool {
        self.backend_connected.load(Ordering::Relaxed)
    }

    pub fn set_requested_host(&self, host: String) {
        let mut guard = self
            .requested_host
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *guard = host;
    }

    pub fn requested_host(&self) -> String {
        self.requested_host
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_client_brand(&self, channel: String, brand: String) {
        let trimmed = brand.trim();
        if trimmed.is_empty() {
            return;
        }
        *self.client_brand.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((channel, trimmed.to_string()));
    }

    pub fn client_brand(&self) -> Option<(String, String)> {
        self.client_brand
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_player_loaded(&self, val: bool) {
        self.player_loaded.store(val, Ordering::Relaxed);
    }

    pub fn is_player_loaded(&self) -> bool {
        self.player_loaded.load(Ordering::Relaxed)
    }

    pub fn registered_channels_snapshot(&self) -> Vec<String> {
        let mut channels: Vec<String> = self
            .clientside_channels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect();
        channels.sort();
        channels
    }

    pub fn set_client_settings(&self, payload: Bytes) {
        let mut guard = self
            .last_client_settings
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *guard = Some(payload);
    }

    pub fn client_settings(&self) -> Option<Bytes> {
        self.last_client_settings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_locale(&self, locale: String) {
        let trimmed = locale.trim();
        if trimmed.is_empty() {
            return;
        }
        let mut guard = self.locale.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(trimmed.to_string());
    }

    pub fn locale(&self) -> Option<String> {
        self.locale
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn track_bossbar(&self, id: Uuid) {
        let mut guard = self.bossbars.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.contains(&id) {
            guard.push(id);
        }
    }

    pub fn untrack_bossbar(&self, id: &Uuid) {
        let mut guard = self.bossbars.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|entry| entry != id);
    }

    pub fn track_scoreboard_objective(&self, name: String) {
        self.scoreboard_objectives
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name);
    }

    pub fn untrack_scoreboard_objective(&self, name: &str) {
        self.scoreboard_objectives
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
    }

    pub fn track_scoreboard_team(&self, name: String) {
        self.scoreboard_teams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name);
    }

    pub fn untrack_scoreboard_team(&self, name: &str) {
        self.scoreboard_teams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
    }

    pub fn track_player(&self, uuid: Uuid) {
        self.tracked_players
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(uuid);
    }

    pub fn untrack_player(&self, uuid: &Uuid) {
        self.tracked_players
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(uuid);
    }

    pub fn track_legacy_player(&self, name: String) {
        self.tracked_legacy_names
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name);
    }

    pub fn untrack_legacy_player(&self, name: &str) {
        self.tracked_legacy_names
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
    }

    /// Cleans up all tracked BossBars on client when switching servers.
    pub async fn cleanup_bossbars<S>(
        &self,
        sink: &mut S,
        protocol_version: i32,
    ) -> Result<(), crate::error::ProxyError>
    where
        S: futures_util::Sink<RawPacket, Error = mc_protocol::ProtocolError> + Unpin,
    {
        let bossbar_uuids: Vec<Uuid> = {
            let mut guard = self.bossbars.lock().unwrap_or_else(|e| e.into_inner());
            guard.drain(..).collect()
        };

        if let Some(bb_id) = PacketRegistry::clientbound_bossbar(protocol_version) {
            for bb_uuid in bossbar_uuids {
                let mut buf = BytesMut::new();
                mc_protocol::write_uuid(&mut buf, bb_uuid);
                mc_protocol::write_varint(&mut buf, 1); // Action 1 = REMOVE
                let raw = RawPacket::new(bb_id, buf.freeze());
                if let Err(e) = futures_util::SinkExt::send(sink, raw).await {
                    tracing::debug!(error = %e, "Failed to send bossbar cleanup packet");
                    return Err(crate::error::ProxyError::Protocol(e));
                }
            }
        }
        Ok(())
    }

    /// Clears any active Title/Subtitle AND resets ActionBar text to prevent HUD leakage across transitions.
    pub async fn cleanup_hud<S>(
        &self,
        sink: &mut S,
        protocol_version: i32,
    ) -> Result<(), crate::error::ProxyError>
    where
        S: futures_util::Sink<RawPacket, Error = mc_protocol::ProtocolError> + Unpin,
    {
        self.cleanup_bossbars(sink, protocol_version).await?;
        if let Some(clr_pkt) = crate::session::create_clear_titles_packet(true, protocol_version) {
            let _ = futures_util::SinkExt::send(sink, clr_pkt).await;
        }
        if let Some(ab_pkt) = crate::session::create_actionbar_packet("", protocol_version) {
            let _ = futures_util::SinkExt::send(sink, ab_pkt).await;
        }
        Ok(())
    }

    /// Cleans up all tracked backend players from the client's tablist, plus the player themselves.
    pub async fn cleanup_tablist<S>(
        &self,
        sink: &mut S,
        protocol_version: i32,
        self_uuid: Uuid,
    ) -> Result<(), crate::error::ProxyError>
    where
        S: futures_util::Sink<RawPacket, Error = mc_protocol::ProtocolError> + Unpin,
    {
        if protocol_version < 47 {
            let legacy_names: Vec<String> = {
                let mut guard = self
                    .tracked_legacy_names
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                guard.drain().collect()
            };
            for name in legacy_names {
                if let Some(pkt) =
                    crate::session::create_legacy_player_remove_packet(&name, protocol_version)
                {
                    if let Err(e) = futures_util::SinkExt::send(sink, pkt).await {
                        tracing::debug!(error = %e, "Failed to send legacy player remove packet");
                        return Err(crate::error::ProxyError::Protocol(e));
                    }
                }
            }
            return Ok(());
        }

        let mut to_remove: Vec<Uuid> = {
            let mut guard = self
                .tracked_players
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.drain().collect()
        };
        if !to_remove.contains(&self_uuid) {
            to_remove.push(self_uuid);
        }

        if let Some(remove_pkt) =
            crate::session::create_players_remove_packet(&to_remove, protocol_version)
        {
            if let Err(e) = futures_util::SinkExt::send(sink, remove_pkt).await {
                tracing::debug!(error = %e, "Failed to send player remove packet during tablist cleanup");
                return Err(crate::error::ProxyError::Protocol(e));
            }
        }
        Ok(())
    }

    /// Cleans up Scoreboard objectives and teams on Pre-1.20.2 clients to prevent ghost entries.
    pub fn clear_tracked_scoreboard(&self) {
        self.scoreboard_objectives
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.scoreboard_teams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    pub async fn cleanup_scoreboard<S>(
        &self,
        sink: &mut S,
        protocol_version: i32,
    ) -> Result<(), crate::error::ProxyError>
    where
        S: futures_util::Sink<RawPacket, Error = mc_protocol::ProtocolError> + Unpin,
    {
        // Clean up tracked scoreboard objectives and teams across all protocols (including >= 764 InPlay mode).

        // 1. Remove Objectives
        let objectives: Vec<String> = {
            let mut obj_guard = self
                .scoreboard_objectives
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            obj_guard.drain().collect()
        };

        if let Some(pkt_id) = PacketRegistry::clientbound_scoreboard_objective(protocol_version) {
            for obj_name in objectives {
                let mut buf = BytesMut::new();
                mc_protocol::write_string(&mut buf, &obj_name);
                if protocol_version < 47 {
                    mc_protocol::write_string(&mut buf, "");
                }
                buf.put_u8(1); // Action 1 = REMOVE
                let raw = RawPacket::new(pkt_id, buf.freeze());
                futures_util::SinkExt::send(sink, raw)
                    .await
                    .map_err(crate::error::ProxyError::Protocol)?;
            }
        }

        // 2. Remove Teams
        let teams: Vec<String> = {
            let mut team_guard = self
                .scoreboard_teams
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            team_guard.drain().collect()
        };

        if let Some(pkt_id) = PacketRegistry::clientbound_scoreboard_teams(protocol_version) {
            for team_name in teams {
                let mut buf = BytesMut::new();
                mc_protocol::write_string(&mut buf, &team_name);
                buf.put_u8(1); // Action 1 = REMOVE
                let raw = RawPacket::new(pkt_id, buf.freeze());
                futures_util::SinkExt::send(sink, raw)
                    .await
                    .map_err(crate::error::ProxyError::Protocol)?;
            }
        }

        Ok(())
    }

    /// Resets tablist header and footer to empty strings on server switch.
    pub async fn reset_header_footer<S>(
        &self,
        sink: &mut S,
        protocol_version: i32,
    ) -> Result<(), crate::error::ProxyError>
    where
        S: futures_util::Sink<RawPacket, Error = mc_protocol::ProtocolError> + Unpin,
    {
        if let Some(hf_id) = PacketRegistry::clientbound_header_and_footer(protocol_version) {
            let mut buf = BytesMut::new();
            if protocol_version >= 765 {
                let empty_nbt = mc_protocol::json_to_anonymous_nbt(
                    &serde_json::json!({ "text": "" }),
                    protocol_version,
                );
                buf.put_slice(&empty_nbt);
                buf.put_slice(&empty_nbt);
            } else {
                mc_protocol::write_string(&mut buf, "{\"text\":\"\"}");
                mc_protocol::write_string(&mut buf, "{\"text\":\"\"}");
            }
            let raw = RawPacket::new(hf_id, buf.freeze());
            futures_util::SinkExt::send(sink, raw)
                .await
                .map_err(crate::error::ProxyError::Protocol)?;
        }
        Ok(())
    }

    /// Cleans up scoreboard objectives/teams and tablist header/footer across server switches.
    pub async fn cleanup_scoreboard_and_header<S>(
        &self,
        sink: &mut S,
        protocol_version: i32,
    ) -> Result<(), crate::error::ProxyError>
    where
        S: futures_util::Sink<RawPacket, Error = mc_protocol::ProtocolError> + Unpin,
    {
        self.cleanup_scoreboard(sink, protocol_version).await?;
        self.reset_header_footer(sink, protocol_version).await
    }
}
