use super::super::{BridgeContext, BridgeStep};
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::session::{
    create_disconnect_packet, extract_session_command_last_seen_offset, SessionHandler,
};
use bytes::BytesMut;
use mc_protocol::{ConnectionState, MinecraftCodec, PacketRegistry, RawPacket};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use tokio::net::TcpStream;
use tokio_util::codec::Framed;

/// Policy enforced when a proxy plugin or security rule cancels a 1.19.3+ signed chat packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SignedChatPolicy {
    /// Emit `ChatAcknowledgement(offset)` to backend so `LastSeenMessages` stays in sync.
    #[default]
    AcknowledgeChain,
    /// Strictly disconnect the client when a signed chat message is cancelled.
    DisconnectClient,
}

impl SignedChatPolicy {
    fn to_u8(self) -> u8 {
        match self {
            Self::AcknowledgeChain => 0,
            Self::DisconnectClient => 1,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::DisconnectClient,
            _ => Self::AcknowledgeChain,
        }
    }
}

/// Per-session tracker for 1.19.3+ signed chat policy and `ChatAcknowledgement` emissions.
#[derive(Clone, Default)]
pub struct ChatSessionTracker {
    policy: Arc<AtomicU8>,
    acks_emitted: Arc<AtomicU64>,
    total_ack_offset: Arc<AtomicU64>,
}

impl ChatSessionTracker {
    pub fn set_policy(&self, policy: SignedChatPolicy) {
        self.policy.store(policy.to_u8(), Ordering::Relaxed);
    }

    pub fn policy(&self) -> SignedChatPolicy {
        SignedChatPolicy::from_u8(self.policy.load(Ordering::Relaxed))
    }

    pub fn record_ack(&self, offset: i32) {
        self.acks_emitted.fetch_add(1, Ordering::Relaxed);
        if offset > 0 {
            self.total_ack_offset
                .fetch_add(offset as u64, Ordering::Relaxed);
        }
    }

    pub fn acks_emitted(&self) -> u64 {
        self.acks_emitted.load(Ordering::Relaxed)
    }

    pub fn total_ack_offset(&self) -> u64 {
        self.total_ack_offset.load(Ordering::Relaxed)
    }
}

/// Parsed metadata for a serverbound `PlayerChat` packet across versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPlayerChat {
    pub message: String,
    pub is_signed: bool,
    pub last_seen_offset: Option<i32>,
}

/// Decision produced by `SignedChatGuard` when a serverbound chat packet is cancelled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignedChatDecision {
    /// Drop without sending extra packets (pre-1.19.3 or offset == 0).
    DropSilent,
    /// Send `ChatAcknowledgement` to backend before dropping to preserve `LastSeenMessages` sync.
    DropWithAck { ack_packet: RawPacket, offset: i32 },
    /// Disconnect client cleanly using `error.signed-chat-cancelled`.
    DisconnectSignedCancel,
}

/// Guards 1.19.3+ signed chat synchronization (`LastSeenMessages` / `ChatAcknowledgement`).
#[derive(Debug, Clone)]
pub struct SignedChatGuard {
    policy: SignedChatPolicy,
}

impl SignedChatGuard {
    pub fn new(policy: SignedChatPolicy) -> Self {
        Self { policy }
    }

    pub fn policy(&self) -> SignedChatPolicy {
        self.policy
    }

    /// Evaluates how to safely cancel a `PlayerChat` packet without causing backend validation kicks.
    pub fn evaluate_cancelled_chat(
        &self,
        protocol_version: i32,
        parsed: &ParsedPlayerChat,
    ) -> SignedChatDecision {
        if protocol_version < 761 {
            return SignedChatDecision::DropSilent;
        }

        if parsed.is_signed && self.policy == SignedChatPolicy::DisconnectClient {
            return SignedChatDecision::DisconnectSignedCancel;
        }

        if let Some(offset) = parsed.last_seen_offset {
            if offset > 0 {
                if let Some(ack_packet) = build_chat_acknowledgement(protocol_version, offset) {
                    return SignedChatDecision::DropWithAck { ack_packet, offset };
                }
            }
        }

        SignedChatDecision::DropSilent
    }
}

impl Default for SignedChatGuard {
    fn default() -> Self {
        Self::new(SignedChatPolicy::AcknowledgeChain)
    }
}

/// Builds a serverbound `ChatAcknowledgementPacket` payload (`offset: VarInt`) when `offset > 0`.
pub fn build_chat_acknowledgement(protocol_version: i32, offset: i32) -> Option<RawPacket> {
    if offset <= 0 {
        return None;
    }
    let ack_id = PacketRegistry::serverbound_chat_acknowledgement(protocol_version)?;
    let mut ack_buf = BytesMut::new();
    mc_protocol::write_varint(&mut ack_buf, offset);
    Some(RawPacket::new(ack_id, ack_buf.freeze()))
}

/// Parses serverbound `PlayerChat` message text, signature flag, and 1.19.3+ `LastSeenMessages` offset.
pub fn parse_serverbound_player_chat(
    pkt: &RawPacket,
    protocol_version: i32,
) -> Option<ParsedPlayerChat> {
    if Some(pkt.id()) != PacketRegistry::serverbound_player_chat(protocol_version) {
        return None;
    }

    let mut s = &pkt.payload()[..];
    let message = mc_protocol::read_string(&mut s, 256).ok()?;

    if protocol_version >= 761 {
        if s.len() < 17 {
            return Some(ParsedPlayerChat {
                message,
                is_signed: false,
                last_seen_offset: None,
            });
        }
        let _ts = bytes::Buf::get_i64(&mut s);
        let _salt = bytes::Buf::get_i64(&mut s);
        let is_signed = bytes::Buf::get_u8(&mut s) != 0;
        if is_signed {
            if s.len() < 256 {
                return Some(ParsedPlayerChat {
                    message,
                    is_signed: true,
                    last_seen_offset: None,
                });
            }
            s = &s[256..];
        }
        let last_seen_offset = mc_protocol::read_varint(&mut s).ok();
        Some(ParsedPlayerChat {
            message,
            is_signed,
            last_seen_offset,
        })
    } else if protocol_version >= 759 {
        let is_signed = if s.len() >= 16 {
            let _exp = bytes::Buf::get_i64(&mut s);
            let salt = bytes::Buf::get_i64(&mut s);
            let sig = mc_protocol::read_byte_array(&mut s, 4096).unwrap_or_default();
            salt != 0 && !sig.is_empty()
        } else {
            false
        };
        Some(ParsedPlayerChat {
            message,
            is_signed,
            last_seen_offset: None,
        })
    } else {
        Some(ParsedPlayerChat {
            message,
            is_signed: false,
            last_seen_offset: None,
        })
    }
}

/// Executes the chosen cancellation decision for a 1.19.3+ `PlayerChat` packet.
pub(super) async fn apply_cancelled_chat_decision(
    parsed: &ParsedPlayerChat,
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
) -> Result<BridgeStep, ProxyError> {
    let guard = SignedChatGuard::new(ctx.tracker.chat_tracker.policy());
    let has_session = ctx.tracker.chat_session().is_some();

    match guard.evaluate_cancelled_chat(ctx.protocol_version, parsed) {
        SignedChatDecision::DropSilent => Ok(BridgeStep::Continue),
        SignedChatDecision::DropWithAck { ack_packet, offset } => {
            if parsed.is_signed || has_session {
                tracing::warn!(
                    player = %ctx.profile.name,
                    signed = parsed.is_signed,
                    offset,
                    "Cancelled 1.19.3+ chat message; emitting ChatAcknowledgement to preserve LastSeenMessages sync"
                );
            }
            ctx.tracker.chat_tracker.record_ack(offset);
            if let Some(step) =
                super::super::send_backend_or_disconnect(backend_framed, ack_packet, ctx).await
            {
                return Ok(step);
            }
            Ok(BridgeStep::Continue)
        }
        SignedChatDecision::DisconnectSignedCancel => {
            tracing::warn!(
                player = %ctx.profile.name,
                "Disconnecting player because a proxy rule cancelled a signed 1.19.3+ chat packet"
            );
            let loc = ctx.tracker.locale();
            let reason = crate::text_component::TextComponent::styled(
                "red",
                &session_handler
                    .i18n
                    .tr(loc.as_deref(), "error.signed-chat-cancelled", &[]),
            );
            let kick_pkt =
                create_disconnect_packet(ConnectionState::Play, ctx.protocol_version, &reason);
            let _ = futures_util::SinkExt::send(client_framed, kick_pkt).await;
            let _ = futures_util::SinkExt::flush(client_framed).await;
            Err(ProxyError::Disconnected(
                "Signed chat cancellation policy disconnect".into(),
            ))
        }
    }
}

/// Emits `ChatAcknowledgement` if a cancelled 1.19.3+ signed backend command carried an offset.
pub(super) async fn sync_cancelled_backend_command(
    pkt: &RawPacket,
    ctx: &BridgeContext<'_>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
) -> Result<BridgeStep, ProxyError> {
    if let Some(offset) = extract_session_command_last_seen_offset(pkt, ctx.protocol_version) {
        if let Some(ack_pkt) = build_chat_acknowledgement(ctx.protocol_version, offset) {
            tracing::warn!(
                player = %ctx.profile.name,
                offset,
                "Cancelled signed 1.19.3+ backend command; emitting ChatAcknowledgement"
            );
            ctx.tracker.chat_tracker.record_ack(offset);
            if let Some(step) =
                super::super::send_backend_or_disconnect(backend_framed, ack_pkt, ctx).await
            {
                return Ok(step);
            }
        }
    }
    Ok(BridgeStep::Continue)
}

/// Rebuilds an unsigned `PlayerChat` packet with a plugin-modified message string.
pub fn rewrite_unsigned_player_chat_message(
    pkt: &RawPacket,
    protocol_version: i32,
    new_message: &str,
) -> Option<RawPacket> {
    if protocol_version < 759 {
        let mut out = BytesMut::with_capacity(new_message.len() + 8);
        mc_protocol::write_string(&mut out, new_message);
        return Some(RawPacket::new(pkt.id(), out.freeze()));
    }
    let mut rest = &pkt.payload()[..];
    mc_protocol::read_string(&mut rest, 256).ok()?;
    let mut out = BytesMut::with_capacity(new_message.len() + 8 + rest.len());
    mc_protocol::write_string(&mut out, new_message);
    out.extend_from_slice(rest);
    Some(RawPacket::new(pkt.id(), out.freeze()))
}
