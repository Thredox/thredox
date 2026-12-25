use crate::error::ProtocolError;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use std::io::{Read, Write};

/// Compresses a buffer using Zlib.
pub fn compress(input: &[u8], level: u32) -> Result<Vec<u8>, ProtocolError> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::new(level));
    encoder
        .write_all(input)
        .map_err(|e| ProtocolError::CompressionError(e.to_string()))?;
    encoder
        .finish()
        .map_err(|e| ProtocolError::CompressionError(e.to_string()))
}

/// Decompresses a buffer using Zlib into an existing Vec with decompression bomb protection.
pub fn decompress_into(
    input: &[u8],
    uncompressed_len: usize,
    max_decompressed_size: usize,
    output: &mut Vec<u8>,
) -> Result<(), ProtocolError> {
    if uncompressed_len > max_decompressed_size {
        return Err(ProtocolError::DecompressionBomb {
            max: max_decompressed_size,
            actual: uncompressed_len,
        });
    }

    output.clear();
    if output.capacity() < uncompressed_len {
        output.reserve(uncompressed_len);
    }

    let limit = (uncompressed_len.saturating_add(1)) as u64;
    let mut decoder = ZlibDecoder::new(input).take(limit);

    decoder
        .read_to_end(output)
        .map_err(|e| ProtocolError::DecompressionError(e.to_string()))?;

    if output.len() > max_decompressed_size {
        return Err(ProtocolError::DecompressionBomb {
            max: max_decompressed_size,
            actual: output.len(),
        });
    }

    if output.len() != uncompressed_len {
        return Err(ProtocolError::DecompressionError(format!(
            "Decompressed length mismatch: expected {uncompressed_len}, got {}",
            output.len()
        )));
    }

    Ok(())
}

/// Decompresses a Zlib payload (`input`) verifying declared `uncompressed_len` against `max_decompressed_size`.
pub fn decompress(
    input: &[u8],
    uncompressed_len: usize,
    max_decompressed_size: usize,
) -> Result<Vec<u8>, ProtocolError> {
    if uncompressed_len > max_decompressed_size {
        return Err(ProtocolError::DecompressionBomb {
            max: max_decompressed_size,
            actual: uncompressed_len,
        });
    }

    let mut output = Vec::with_capacity(uncompressed_len);
    // Use .take() to protect against rogue streams attempting to output more than expected
    let limit = (uncompressed_len.saturating_add(1)) as u64;
    let mut decoder = ZlibDecoder::new(input).take(limit);

    decoder
        .read_to_end(&mut output)
        .map_err(|e| ProtocolError::DecompressionError(e.to_string()))?;

    if output.len() > max_decompressed_size {
        return Err(ProtocolError::DecompressionBomb {
            max: max_decompressed_size,
            actual: output.len(),
        });
    }

    if output.len() != uncompressed_len {
        return Err(ProtocolError::DecompressionError(format!(
            "Decompressed length mismatch: expected {uncompressed_len}, got {}",
            output.len()
        )));
    }

    Ok(output)
}
