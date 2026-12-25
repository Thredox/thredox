#![no_main]

use libfuzzer_sys::fuzz_target;
use mc_protocol::decompress;

fuzz_target!(|data: &[u8]| {
    if data.len() < 4 {
        return;
    }

    // Read first 4 bytes as declared uncompressed size
    let uncompressed_len = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    let payload = &data[4..];

    // Restrict max size to prevent OOM in fuzzing while ensuring decompression bomb logic triggers
    let max_allowed = 1024 * 1024; // 1 MB
    let _ = decompress(payload, uncompressed_len, max_allowed);
});
