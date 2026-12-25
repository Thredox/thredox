use thiserror::Error;

/// Error type returned across storage, mapping, schematic, and packet codecs in `mc-limbo`.
#[derive(Debug, Error)]
pub enum LimboError {
    /// Underlying protocol wire or NBT codec failure.
    #[error("protocol codec error: {0}")]
    Protocol(#[from] mc_protocol::ProtocolError),

    /// Protocol version outside the supported range (`1.7.2` to `26.3`).
    #[error("unsupported protocol version: {0}")]
    UnsupportedVersion(i32),

    /// Coordinate, Y-range, or dimension bounds violation.
    #[error("invalid world bounds: {0}")]
    InvalidBounds(String),

    /// Bit-packed storage or palette indexing failure.
    #[error("storage invariant violated: {0}")]
    Storage(String),

    /// Security cap exceeded (e.g. schematic decompressed size or block volume).
    #[error("safety limit exceeded: {0}")]
    LimitExceeded(String),

    /// Malformed or unsupported world/schematic file structure.
    #[error("invalid world or schematic format: {0}")]
    InvalidSchematic(String),

    /// Invalid blockstate string, item identifier, or biome identifier.
    #[error("invalid identifier: {0}")]
    InvalidIdentifier(String),

    /// Required field absent in NBT or packet data.
    #[error("missing required field: {0}")]
    MissingField(&'static str),

    /// Malformed clientbound or serverbound packet payload.
    #[error("invalid packet payload: {0}")]
    InvalidPacket(String),

    /// Compression or stream I/O failure.
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),

    /// JSON component serialization failure.
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Convenience result alias for `mc-limbo` operations.
pub type LimboResult<T> = Result<T, LimboError>;
