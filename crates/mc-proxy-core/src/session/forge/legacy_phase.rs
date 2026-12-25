use bytes::BytesMut;
use mc_protocol::{
    ConnectionType, ModEntry, ModInfo, PacketRegistry, ProtocolError, RawPacket,
    FML_LEGACY_HANDSHAKE_CHANNEL,
};
use std::collections::VecDeque;

/// Maximum total payload bytes held in the Legacy Forge pre-completion plugin message queue (4 MiB).
pub const MAX_QUEUED_LOGIN_PLUGIN_MESSAGE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum number of messages held in the Legacy Forge pre-completion plugin message queue.
pub const MAX_QUEUED_LOGIN_PLUGIN_MESSAGES: usize = 1024;
/// Maximum mod count accepted in a Legacy Forge `FML|HS` `ModList` packet.
pub const MAX_LEGACY_MOD_LIST_SIZE: usize = 1024;

pub const FML_HANDSHAKE_RESET_DISC: u8 = 0xFE;
pub const FML_HANDSHAKE_ACK_DISC: u8 = 0xFF;
pub const FML_SERVER_HELLO_DISC: u8 = 0x00;
pub const FML_CLIENT_HELLO_DISC: u8 = 0x01;
pub const FML_MOD_LIST_DISC: u8 = 0x02;
pub const FML_REGISTRY_DATA_DISC: u8 = 0x03;

pub const FML_RESET_PAYLOAD: [u8; 2] = [FML_HANDSHAKE_RESET_DISC, 0x00];

/// Client-side state machine for the Legacy 1.7.10 - 1.12.2 Forge (`FML|HS`) handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LegacyForgeHandshakeClientPhase {
    #[default]
    NotStarted,
    Hello,
    ModList,
    WaitingServerData,
    WaitingServerComplete,
    PendingComplete,
    Complete,
}

impl LegacyForgeHandshakeClientPhase {
    /// Returns true once the handshake is complete or bypassed on a vanilla first join.
    pub fn considered_complete(self) -> bool {
        matches!(self, Self::Complete)
    }

    /// Returns the expected next client phase for a serverbound `FML|HS` discriminator.
    pub fn next_phase_for_discriminator(self, discriminator: u8) -> Option<Self> {
        match (self, discriminator) {
            (Self::NotStarted, FML_CLIENT_HELLO_DISC) => Some(Self::Hello),
            (Self::Hello, FML_MOD_LIST_DISC) => Some(Self::ModList),
            (Self::ModList, FML_HANDSHAKE_ACK_DISC) => Some(Self::WaitingServerData),
            (Self::WaitingServerData, FML_HANDSHAKE_ACK_DISC) => Some(Self::WaitingServerComplete),
            (Self::WaitingServerComplete, FML_HANDSHAKE_ACK_DISC) => Some(Self::PendingComplete),
            (Self::PendingComplete, FML_HANDSHAKE_ACK_DISC) => Some(Self::Complete),
            _ => None,
        }
    }
}

/// Backend-side state machine for the Legacy 1.7.10 - 1.12.2 Forge (`FML|HS`) handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LegacyForgeHandshakeBackendPhase {
    #[default]
    NotStarted,
    Hello,
    SentModList,
    SentServerData,
    WaitingAck,
    Complete,
    Vanilla,
}

impl LegacyForgeHandshakeBackendPhase {
    /// Returns true when the backend handshake has completed or the backend is vanilla.
    pub fn considered_complete(self) -> bool {
        matches!(self, Self::Complete | Self::Vanilla)
    }

    /// Returns the expected next backend phase for a clientbound `FML|HS` discriminator.
    pub fn next_phase_for_discriminator(self, discriminator: u8) -> Option<Self> {
        match (self, discriminator) {
            (Self::NotStarted, FML_SERVER_HELLO_DISC) => Some(Self::Hello),
            (Self::Hello, FML_MOD_LIST_DISC) => Some(Self::SentModList),
            (Self::SentModList, FML_REGISTRY_DATA_DISC) => Some(Self::SentServerData),
            (Self::SentModList, FML_HANDSHAKE_ACK_DISC) => Some(Self::WaitingAck),
            (Self::SentServerData, FML_HANDSHAKE_ACK_DISC) => Some(Self::WaitingAck),
            (Self::WaitingAck, FML_HANDSHAKE_ACK_DISC) => Some(Self::Complete),
            _ => None,
        }
    }
}

/// Decision produced when processing a serverbound plugin message under Legacy Forge tracking.
#[derive(Debug, PartialEq, Eq)]
pub enum ServerboundFmlAction {
    /// Forward packet as-is to the backend (`parsed_mods` is `Some` when `ModList` was captured).
    Forward {
        parsed_mods: Option<Vec<ModEntry>>,
        just_completed: bool,
    },
    /// Message was queued because client or backend FML handshake is not yet complete.
    Queued,
    /// Queue capacity (`4 MiB` or `1024` messages) or mod list limit was exceeded.
    OverflowDisconnect(&'static str),
}

/// Queue holding early client plugin messages until Legacy Forge FML handshake completes.
#[derive(Debug, Default)]
pub struct LegacyForgeMessageQueue {
    packets: VecDeque<RawPacket>,
    total_bytes: usize,
}

impl LegacyForgeMessageQueue {
    /// Attempts to enqueue a plugin message packet while enforcing the 4 MiB / 1024 message caps.
    pub fn enqueue(&mut self, pkt: RawPacket) -> Result<(), &'static str> {
        let next_count = self.packets.len().saturating_add(1);
        let next_bytes = self.total_bytes.saturating_add(pkt.payload().len());
        if next_count > MAX_QUEUED_LOGIN_PLUGIN_MESSAGES
            || next_bytes > MAX_QUEUED_LOGIN_PLUGIN_MESSAGE_BYTES
        {
            return Err("Too many plugin messages queued during FML login");
        }
        self.total_bytes = next_bytes;
        self.packets.push_back(pkt);
        Ok(())
    }

    /// Drains all queued packets and resets byte accounting.
    pub fn drain_all(&mut self) -> Vec<RawPacket> {
        self.total_bytes = 0;
        self.packets.drain(..).collect()
    }

    /// Clears the queue without yielding packets.
    pub fn clear(&mut self) {
        self.total_bytes = 0;
        self.packets.clear();
    }

    /// Returns the number of queued messages.
    pub fn len(&self) -> usize {
        self.packets.len()
    }

    /// Returns total queued payload bytes.
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// Returns true if no packets are queued.
    pub fn is_empty(&self) -> bool {
        self.packets.is_empty()
    }
}

/// Per-session Legacy Forge handshake state, client mod list, and bounded pre-completion queue.
#[derive(Debug, Default)]
pub struct LegacyForgeSessionState {
    pub client_phase: LegacyForgeHandshakeClientPhase,
    pub backend_phase: LegacyForgeHandshakeBackendPhase,
    pub is_legacy_forge_client: bool,
    pub undetermined_17: bool,
    pub first_join_done: bool,
    pub client_mod_list: Option<Vec<ModEntry>>,
    pub queue: LegacyForgeMessageQueue,
}

impl LegacyForgeSessionState {
    /// Configures Legacy Forge detection from parsed handshake `ConnectionType` and protocol version.
    pub fn configure_from_connection_type(
        &mut self,
        connection_type: &ConnectionType,
        protocol_version: i32,
    ) {
        self.is_legacy_forge_client = connection_type.is_legacy_forge();
        self.undetermined_17 = connection_type.is_undetermined_17(protocol_version);
    }

    /// Returns true when Legacy Forge tracking (`<= 340`) applies to this session.
    pub fn is_tracking_active(&self, protocol_version: i32) -> bool {
        protocol_version <= 340 && (self.is_legacy_forge_client || self.undetermined_17)
    }

    /// Returns true when a server switch should use the 3-packet safe respawn sequence.
    pub fn uses_safe_three_packet_switch(&self, protocol_version: i32) -> bool {
        protocol_version <= 340 && self.is_legacy_forge_client
    }

    /// Processes a clientbound `FML|HS` payload from the active or target backend.
    /// Returns `true` if a `HandshakeReset` packet must be transmitted to the client before this packet.
    pub fn on_clientbound_fml_hs(
        &mut self,
        data: &[u8],
        protocol_version: i32,
    ) -> Result<bool, ProtocolError> {
        let disc = *data.first().ok_or(ProtocolError::Incomplete)?;
        let mut need_reset = false;
        if let Some(next_backend) = self.backend_phase.next_phase_for_discriminator(disc) {
            if next_backend == LegacyForgeHandshakeBackendPhase::Hello {
                if self.undetermined_17 {
                    self.undetermined_17 = false;
                }
                if protocol_version <= 340 {
                    self.is_legacy_forge_client = true;
                }
                if self.client_phase == LegacyForgeHandshakeClientPhase::Complete {
                    self.client_phase = LegacyForgeHandshakeClientPhase::NotStarted;
                    need_reset = true;
                }
            }
            self.backend_phase = next_backend;
        }
        Ok(need_reset)
    }

    /// Records the client's `JoinGame` on backend/limbo entry (`protocol_version <= 340`).
    /// Returns queued packets that should be flushed if the backend is vanilla.
    pub fn on_initial_join_game(&mut self) -> Vec<RawPacket> {
        let is_first_join = !self.first_join_done;
        self.first_join_done = true;
        if self.backend_phase == LegacyForgeHandshakeBackendPhase::NotStarted {
            self.backend_phase = LegacyForgeHandshakeBackendPhase::Vanilla;
            if is_first_join && self.client_phase == LegacyForgeHandshakeClientPhase::NotStarted {
                self.client_phase = LegacyForgeHandshakeClientPhase::Complete;
            }
        }
        if self.backend_phase.considered_complete() {
            self.queue.drain_all()
        } else {
            Vec::new()
        }
    }

    /// Evaluates whether a `HandshakeReset` packet is needed when departing the current backend.
    pub fn on_depart_for_new_server(&mut self, protocol_version: i32) -> bool {
        let force_legacy_test_switch =
            !self.first_join_done && self.is_legacy_forge_client && protocol_version <= 340;
        let active_modded_client = self.client_phase != LegacyForgeHandshakeClientPhase::NotStarted
            && self.backend_phase != LegacyForgeHandshakeBackendPhase::Vanilla;
        let should_reset = active_modded_client || force_legacy_test_switch;

        self.queue.clear();
        self.backend_phase = LegacyForgeHandshakeBackendPhase::NotStarted;
        if should_reset {
            self.client_phase = LegacyForgeHandshakeClientPhase::NotStarted;
        }
        should_reset
    }

    /// Processes a serverbound `FML|HS` plugin message packet from the client.
    pub fn on_serverbound_fml_hs(&mut self, pkt: RawPacket, data: &[u8]) -> ServerboundFmlAction {
        let Some(&disc) = data.first() else {
            return match self.queue.enqueue(pkt) {
                Ok(()) => ServerboundFmlAction::Queued,
                Err(msg) => ServerboundFmlAction::OverflowDisconnect(msg),
            };
        };

        // Hold early FML|HS frames until the backend initiates FML via JoinGame/ServerHello.
        if self.backend_phase == LegacyForgeHandshakeBackendPhase::NotStarted {
            return match self.queue.enqueue(pkt) {
                Ok(()) => ServerboundFmlAction::Queued,
                Err(msg) => ServerboundFmlAction::OverflowDisconnect(msg),
            };
        }
        // Once the backend is confirmed Vanilla, never hold FML|HS frames in an undrained queue.
        if self.backend_phase == LegacyForgeHandshakeBackendPhase::Vanilla {
            return ServerboundFmlAction::Forward {
                parsed_mods: None,
                just_completed: false,
            };
        }

        if let Some(next_client) = self.client_phase.next_phase_for_discriminator(disc) {
            let mut parsed_mods = None;
            if next_client == LegacyForgeHandshakeClientPhase::Hello {
                if self.undetermined_17 {
                    self.undetermined_17 = false;
                }
                self.is_legacy_forge_client = true;
            } else if next_client == LegacyForgeHandshakeClientPhase::ModList {
                match read_legacy_mod_list(data) {
                    Ok(mods) => {
                        if self.client_mod_list.is_none() {
                            self.client_mod_list = Some(mods.clone());
                        }
                        parsed_mods = Some(mods);
                    }
                    Err(_) => {
                        return ServerboundFmlAction::OverflowDisconnect(
                            "Invalid or oversized Legacy Forge mod list",
                        );
                    }
                }
            }

            self.client_phase = next_client;
            return ServerboundFmlAction::Forward {
                parsed_mods,
                just_completed: next_client == LegacyForgeHandshakeClientPhase::Complete,
            };
        }

        // If handshake is already complete, forward client FML messages directly.
        if self.client_phase.considered_complete() {
            return ServerboundFmlAction::Forward {
                parsed_mods: None,
                just_completed: false,
            };
        }

        // Unexpected or flood `FML|HS` frames before completion are bounded by the queue cap.
        match self.queue.enqueue(pkt) {
            Ok(()) => ServerboundFmlAction::Queued,
            Err(msg) => ServerboundFmlAction::OverflowDisconnect(msg),
        }
    }

    /// Processes a non-`FML|HS` modded plugin message during Play before handshake completion.
    pub fn on_serverbound_other_plugin_message(
        &mut self,
        pkt: RawPacket,
        protocol_version: i32,
    ) -> ServerboundFmlAction {
        if !self.is_tracking_active(protocol_version) {
            return ServerboundFmlAction::Forward {
                parsed_mods: None,
                just_completed: false,
            };
        }

        if self.backend_phase == LegacyForgeHandshakeBackendPhase::Vanilla {
            return ServerboundFmlAction::Forward {
                parsed_mods: None,
                just_completed: false,
            };
        }

        if !self.client_phase.considered_complete() || !self.backend_phase.considered_complete() {
            return match self.queue.enqueue(pkt) {
                Ok(()) => ServerboundFmlAction::Queued,
                Err(msg) => ServerboundFmlAction::OverflowDisconnect(msg),
            };
        }

        ServerboundFmlAction::Forward {
            parsed_mods: None,
            just_completed: false,
        }
    }

    /// Constructs a `ModInfo` summary if client mods have been captured.
    pub fn captured_mod_info(&self) -> Option<ModInfo> {
        self.client_mod_list
            .as_ref()
            .filter(|m| !m.is_empty())
            .map(|m| ModInfo::new_fml(m.clone()))
    }
}

/// Parses a Legacy Forge `FML|HS` `ModList` (discriminator `2`) payload into mod entries.
pub fn read_legacy_mod_list(data: &[u8]) -> Result<Vec<ModEntry>, ProtocolError> {
    let mut slice = data;
    if slice.is_empty() {
        return Err(ProtocolError::Incomplete);
    }
    let disc = slice[0];
    slice = &slice[1..];
    if disc != FML_MOD_LIST_DISC {
        return Ok(Vec::new());
    }
    let mod_count_raw = mc_protocol::read_varint(&mut slice)?;
    if mod_count_raw < 0 {
        return Err(ProtocolError::Custom(
            "Negative Legacy Forge mod count".into(),
        ));
    }
    let mod_count = mod_count_raw as usize;
    if mod_count >= MAX_LEGACY_MOD_LIST_SIZE {
        return Err(ProtocolError::PacketTooLarge {
            max: MAX_LEGACY_MOD_LIST_SIZE - 1,
            actual: mod_count,
        });
    }
    let mut mods = Vec::with_capacity(mod_count.min(64));
    for _ in 0..mod_count {
        let id = mc_protocol::read_string(&mut slice, 256)?;
        let version = mc_protocol::read_string(&mut slice, 256)?;
        mods.push(ModEntry { id, version });
    }
    Ok(mods)
}

/// Builds a clientbound Play `PluginMessage` carrying an `FML|HS` `HandshakeReset` (`[0xFE, 0x00]`).
pub fn build_fml_reset_packet(protocol_version: i32) -> Result<RawPacket, ProtocolError> {
    let payload = mc_protocol::encode_plugin_message_payload(
        FML_LEGACY_HANDSHAKE_CHANNEL,
        &FML_RESET_PAYLOAD,
        protocol_version,
    )?;
    Ok(RawPacket::new(
        PacketRegistry::clientbound_plugin_message(protocol_version),
        payload,
    ))
}

/// Builds a clientbound Play `KeepAlive` packet used right after `FML|HS` reaches `Complete`.
pub fn build_post_fml_keepalive(protocol_version: i32, keepalive_id: i64) -> RawPacket {
    let mut buf = BytesMut::with_capacity(16);
    if protocol_version >= 340 {
        buf.extend_from_slice(&keepalive_id.to_be_bytes());
    } else if protocol_version >= 47 {
        mc_protocol::write_varint(&mut buf, keepalive_id as i32);
    } else {
        buf.extend_from_slice(&(keepalive_id as i32).to_be_bytes());
    }
    RawPacket::new(
        PacketRegistry::clientbound_keepalive(protocol_version),
        buf.freeze(),
    )
}

/// Decodes a Play `KeepAlive` ID using version-accurate wire encoding (`1.7` i32, `1.8-1.12.1` VarInt, `1.12.2+` i64).
pub fn read_keepalive_id(payload: &[u8], protocol_version: i32) -> i64 {
    if protocol_version >= 340 {
        payload
            .get(..8)
            .and_then(|s| s.try_into().ok())
            .map(i64::from_be_bytes)
            .unwrap_or(0)
    } else if protocol_version >= 47 {
        let mut s = payload;
        mc_protocol::read_varint(&mut s).unwrap_or(0) as i64
    } else {
        payload
            .get(..4)
            .and_then(|s| s.try_into().ok())
            .map(|b| i32::from_be_bytes(b) as i64)
            .unwrap_or(0)
    }
}
