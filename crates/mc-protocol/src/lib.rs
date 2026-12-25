#![forbid(unsafe_code)]

pub mod bitset;
pub mod brigadier;
pub mod compression;
pub mod encryption;
pub mod error;
pub mod forwarding;
pub mod framing;
pub mod modded;
pub mod nbt;
pub mod packet_registry;
pub mod protocol_version;
pub mod state;
pub mod string;
pub mod uuid_helper;
pub mod varint;

pub use bitset::BitSet;
pub use brigadier::{
    inject_proxy_commands_into_declare_commands,
    inject_proxy_commands_into_declare_commands_versioned, parse_command_graph,
    serialize_command_graph, CommandSuggestion, CommandSuggestionsRequest,
    CommandSuggestionsResponse, ProxyCommandTree, WireCommandNode,
};
pub use compression::{compress, decompress};
pub use encryption::{
    minecraft_sha1_digest, Aes128Cfb8Decryptor, Aes128Cfb8Encryptor, RsaKeyManager,
};
pub use error::ProtocolError;
pub use forwarding::{
    create_bungeeguard_forwarding_address, create_legacy_forwarding_address,
    create_modern_forwarding_data, create_modern_forwarding_data_ext,
    verify_modern_forwarding_data, ForwardedPlayerData, ForwardedPlayerKey, PlayerProfile,
    ProfileProperty, MODERN_FORWARDING_CHANNEL, MODERN_FORWARDING_VERSION_DEFAULT,
    MODERN_FORWARDING_VERSION_MAX,
};
pub use framing::{MinecraftCodec, PacketDirection, RawPacket};
pub use modded::{
    decode_plugin_message_payload, decode_plugin_message_view, encode_plugin_message_payload,
    read_extended_forge_short, write_extended_forge_short, ClientModList, ConnectionType, ModEntry,
    ModInfo, ModdedClientKind, FML_HANDSHAKE_CHANNEL, FML_LEGACY_HANDSHAKE_CHANNEL,
    FML_LOGIN_WRAPPER_CHANNEL, LEGACY_FML_HANDSHAKE_TOKEN, MODERN_FML2_HANDSHAKE_TOKEN,
    MODERN_FML3_HANDSHAKE_TOKEN, MODERN_FORGE_HANDSHAKE_TOKEN, MODERN_FORGE_TOKEN,
};
pub use nbt::{
    encode_nbt_compound, extract_text_from_json, extract_text_from_nbt, json_to_anonymous_nbt,
    parse_nbt_compound, read_nbt_compound_bytes, skip_anonymous_nbt, skip_nbt_payload, NbtTag,
};
pub use packet_registry::PacketRegistry;
pub use protocol_version::ProtocolVersion;
pub use state::{
    ChatCompletionAction, ClientboundPostEffectsPacket, ClientboundSoundEntityPacket,
    ClientboundStopSoundPacket, CodeOfConductAcceptPacket, CodeOfConductPacket, ConnectionState,
    CookieRequestPacket, CookieResponsePacket, CustomClickActionPacket, DialogClearPacket,
    DialogShowPacket, DisconnectPacket, EncryptionRequestPacket, EncryptionResponsePacket,
    EncryptionVerifyData, HandshakePacket, KnownPackEntry, LoginPluginRequestPacket,
    LoginPluginResponsePacket, LoginStartPacket, LoginSuccessPacket, NextState, PingIdentifyPacket,
    PingPacket, PlayerChatCompletionPacket, PlayerKey, SelectKnownPacksPacket,
    ServerDataDescription, ServerDataIcon, ServerDataPacket, ServerLinkEntry, ServerLinksPacket,
    ServerboundPlayerLoadedPacket, SetCompressionPacket, SoundReference, StatusResponsePacket,
    StoreCookiePacket, TransferPacket,
};
pub use string::{read_byte_array, read_java_utf, read_string, write_java_utf, write_string};
pub use uuid_helper::{offline_player_uuid, read_uuid, write_uuid};
pub use varint::{
    peek_varint, peek_varlong, read_varint, read_varlong, varint_size, varlong_size, write_varint,
    write_varlong,
};
