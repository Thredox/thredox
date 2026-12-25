pub mod config_play;
pub mod handshake_login;
pub mod play_packets;
pub mod server_data;

pub use config_play::{
    CodeOfConductAcceptPacket, CodeOfConductPacket, CookieRequestPacket, CookieResponsePacket,
    CustomClickActionPacket, DialogClearPacket, DialogShowPacket, DisconnectPacket, KnownPackEntry,
    SelectKnownPacksPacket, ServerLinkEntry, ServerLinksPacket, StoreCookiePacket, TransferPacket,
};
pub use handshake_login::{
    EncryptionRequestPacket, EncryptionResponsePacket, EncryptionVerifyData, HandshakePacket,
    LoginPluginRequestPacket, LoginPluginResponsePacket, LoginStartPacket, LoginSuccessPacket,
    NextState, PingPacket, PlayerKey, SetCompressionPacket, StatusResponsePacket,
};
pub use play_packets::{
    ChatCompletionAction, ClientboundPostEffectsPacket, ClientboundSoundEntityPacket,
    ClientboundStopSoundPacket, PingIdentifyPacket, PlayerChatCompletionPacket,
    ServerboundPlayerLoadedPacket, SoundReference,
};
pub use server_data::{ServerDataDescription, ServerDataIcon, ServerDataPacket};

use serde::{Deserialize, Serialize};

/// Connection state machine stages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ConnectionState {
    Handshaking,
    Status,
    Login,
    Configuration,
    Play,
    Closed,
}

impl ConnectionState {
    /// Validates if transition from `self` to `target` is legally permitted.
    pub fn can_transition_to(&self, target: ConnectionState) -> bool {
        match (self, target) {
            (ConnectionState::Handshaking, ConnectionState::Status) => true,
            (ConnectionState::Handshaking, ConnectionState::Login) => true,
            (ConnectionState::Status, ConnectionState::Closed) => true,
            (ConnectionState::Login, ConnectionState::Configuration) => true,
            (ConnectionState::Login, ConnectionState::Play) => true, // Legacy pre-1.20.2 versions
            (ConnectionState::Login, ConnectionState::Closed) => true,
            (ConnectionState::Configuration, ConnectionState::Play) => true,
            (ConnectionState::Configuration, ConnectionState::Closed) => true,
            (ConnectionState::Play, ConnectionState::Configuration) => true, // 1.20.2+ Re-configuration for server switch
            (ConnectionState::Play, ConnectionState::Closed) => true,
            (_, ConnectionState::Closed) => true,
            _ => false,
        }
    }
}
