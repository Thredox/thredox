#![no_main]

use bytes::Bytes;
use libfuzzer_sys::fuzz_target;
use mc_protocol::{
    EncryptionRequestPacket, EncryptionResponsePacket, HandshakePacket, LoginStartPacket,
};
use mc_security::{validate_handshake, validate_username};

fuzz_target!(|data: &[u8]| {
    let bytes = Bytes::copy_from_slice(data);

    // 1. Fuzz HandshakePacket decoding
    if let Ok(handshake) = HandshakePacket::decode(bytes.clone()) {
        let _ = validate_handshake(
            &handshake.server_address,
            handshake.server_port,
            handshake.protocol_version,
        );
    }

    // 2. Fuzz LoginStartPacket decoding
    if let Ok(login_start) = LoginStartPacket::decode(bytes.clone()) {
        let _ = validate_username(&login_start.username);
    }

    // 3. Fuzz Encryption packets
    let _ = EncryptionRequestPacket::decode(bytes.clone());
    let _ = EncryptionResponsePacket::decode(bytes);

    // 4. Raw string validation fuzzing
    if let Ok(s) = std::str::from_utf8(data) {
        let _ = validate_username(s);
        let _ = validate_handshake(s, 25565, 765);
    }
});
