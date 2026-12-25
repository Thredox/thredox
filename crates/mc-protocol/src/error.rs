use thiserror::Error;

#[derive(Error, Debug)]
pub enum ProtocolError {
    #[error("VarInt is too large (exceeds 5 bytes)")]
    VarIntTooBig,

    #[error("VarLong is too large (exceeds 10 bytes)")]
    VarLongTooBig,

    #[error("Incomplete packet data (buffer underrun)")]
    Incomplete,

    #[error("Invalid UTF-8 string: {0}")]
    InvalidUtf8(#[from] std::str::Utf8Error),

    #[error("String length {actual} exceeds maximum allowed length {max}")]
    StringTooLong { max: usize, actual: usize },

    #[error("Packet length {actual} exceeds maximum allowed size {max}")]
    PacketTooLarge { max: usize, actual: usize },

    #[error("Decompression bomb detected: uncompressed length {actual} exceeds maximum allowed size {max}")]
    DecompressionBomb { max: usize, actual: usize },

    #[error("Decompression error: {0}")]
    DecompressionError(String),

    #[error("Compression error: {0}")]
    CompressionError(String),

    #[error("Invalid compression threshold violation: {0}")]
    InvalidCompression(String),

    #[error("Invalid packet preamble: {0} consecutive zero bytes exceed limit of 16")]
    InvalidPreamble(usize),

    #[error("RSA decryption error: {0}")]
    RsaError(String),

    #[error("Invalid HMAC signature")]
    HmacInvalid,

    #[error("Unsupported forwarding version: {0}")]
    UnsupportedForwardingVersion(u32),

    #[error("Custom protocol error: {0}")]
    Custom(String),

    #[error("Invalid state transition from {from:?} to {to:?}")]
    InvalidStateTransition { from: String, to: String },

    #[error("Unexpected packet id 0x{packet_id:02X} in state {state:?}")]
    UnexpectedPacketId { state: String, packet_id: i32 },

    #[error("Unknown next state: {0}")]
    UnknownNextState(i32),

    #[error("Unknown or unsupported Brigadier argument type ID: {0}")]
    UnknownArgumentType(i32),

    #[error("Unknown or unsupported Brigadier argument type identifier: {0}")]
    UnknownArgumentIdentifier(String),

    #[error("JSON serialization/deserialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
