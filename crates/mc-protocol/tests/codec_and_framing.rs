use bytes::{Bytes, BytesMut};
use mc_protocol::{
    compress, decompress, minecraft_sha1_digest, offline_player_uuid, peek_varint, peek_varlong,
    read_string, read_varint, read_varlong, write_string, write_varint, write_varlong,
    Aes128Cfb8Decryptor, Aes128Cfb8Encryptor, MinecraftCodec, ProtocolError, RawPacket,
    RsaKeyManager,
};
use proptest::prelude::*;
use rsa::pkcs8::DecodePublicKey;
use tokio_util::codec::{Decoder, Encoder};

#[test]
fn test_varint_canonical_values() {
    let test_cases: &[(i32, &[u8])] = &[
        (0, &[0x00]),
        (1, &[0x01]),
        (2, &[0x02]),
        (127, &[0x7F]),
        (128, &[0x80, 0x01]),
        (255, &[0xFF, 0x01]),
        (2147483647, &[0xFF, 0xFF, 0xFF, 0xFF, 0x07]), // i32::MAX
        (-1, &[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]),
        (-2147483648, &[0x80, 0x80, 0x80, 0x80, 0x08]), // i32::MIN
    ];

    for &(val, expected_bytes) in test_cases {
        let mut buf = BytesMut::new();
        let written = write_varint(&mut buf, val);
        assert_eq!(written, expected_bytes.len());
        assert_eq!(&buf[..], expected_bytes);

        // Peek test
        let (peeked_val, peeked_len) = peek_varint(&buf[..]).expect("peek failed");
        assert_eq!(peeked_val, val);
        assert_eq!(peeked_len, expected_bytes.len());

        // Read test
        let mut reader = buf.freeze();
        let read_val = read_varint(&mut reader).expect("read failed");
        assert_eq!(read_val, val);
        assert_eq!(reader.len(), 0);
    }
}

#[test]
fn test_varint_errors() {
    // Incomplete buffer
    let incomplete = [0x80, 0x80];
    assert!(matches!(
        peek_varint(&incomplete),
        Err(ProtocolError::Incomplete)
    ));

    // VarInt too big (more than 5 bytes)
    let too_big = [0x80, 0x80, 0x80, 0x80, 0x80, 0x01];
    assert!(matches!(
        peek_varint(&too_big),
        Err(ProtocolError::VarIntTooBig)
    ));

    // 5 bytes with continuation bit set
    let five_bytes_overflow = [0x80, 0x80, 0x80, 0x80, 0x80];
    assert!(matches!(
        peek_varint(&five_bytes_overflow),
        Err(ProtocolError::VarIntTooBig)
    ));
}

#[test]
fn test_varlong_canonical_values() {
    let test_cases: &[(i64, &[u8])] = &[
        (0, &[0x00]),
        (1, &[0x01]),
        (127, &[0x7F]),
        (128, &[0x80, 0x01]),
        (255, &[0xFF, 0x01]),
        (2147483647, &[0xFF, 0xFF, 0xFF, 0xFF, 0x07]),
        (
            -1,
            &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x01],
        ),
        (
            i64::MAX,
            &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F],
        ),
        (
            i64::MIN,
            &[0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01],
        ),
    ];

    for &(val, expected_bytes) in test_cases {
        let mut buf = BytesMut::new();
        let written = write_varlong(&mut buf, val);
        assert_eq!(written, expected_bytes.len());
        assert_eq!(&buf[..], expected_bytes);

        let (peeked_val, peeked_len) = peek_varlong(&buf[..]).expect("peek varlong failed");
        assert_eq!(peeked_val, val);
        assert_eq!(peeked_len, expected_bytes.len());

        let mut reader = buf.freeze();
        let read_val = read_varlong(&mut reader).expect("read varlong failed");
        assert_eq!(read_val, val);
        assert_eq!(reader.len(), 0);
    }
}

#[test]
fn test_string_codec_and_limits() {
    let mut buf = BytesMut::new();
    let text = "Hello Minecraft!";
    write_string(&mut buf, text);

    let mut reader = buf.freeze();
    let read_text = read_string(&mut reader, 32767).expect("read_string failed");
    assert_eq!(read_text, text);

    // Limit exceeded check
    let mut buf = BytesMut::new();
    write_string(&mut buf, "LongText");
    let mut reader = buf.freeze();
    assert!(matches!(
        read_string(&mut reader, 4),
        Err(ProtocolError::StringTooLong { max: 4, actual: 8 })
    ));
}

#[test]
fn test_minecraft_offline_player_uuid() {
    // Official Minecraft offline player UUIDs generated via Java UUID.nameUUIDFromBytes:
    assert_eq!(
        offline_player_uuid("Player").to_string(),
        "a01e3843-e521-3998-958a-f459800e4d11"
    );
    assert_eq!(
        offline_player_uuid("Notch").to_string(),
        "b50ad385-829d-3141-a216-7e7d7539ba7f"
    );
}

#[test]
fn test_framing_partial_reads() {
    let mut codec = MinecraftCodec::new();
    let packet = RawPacket::new(0x00, Bytes::from_static(b"ping-pong"));

    let mut encoded = BytesMut::new();
    codec.encode(packet.clone(), &mut encoded).expect("encode");

    // Feed 1 byte at a time (simulating fragmented TCP stream)
    let mut stream_buf = BytesMut::new();
    let mut decoded = None;

    for &byte in &encoded {
        stream_buf.extend_from_slice(&[byte]);
        if let Some(pkt) = codec.decode(&mut stream_buf).expect("decode step") {
            decoded = Some(pkt);
            break;
        }
    }

    let decoded_packet = decoded.expect("packet should be fully decoded");
    assert_eq!(decoded_packet, packet);
    assert_eq!(stream_buf.len(), 0);
}

#[test]
fn test_framing_coalesced_packets() {
    let mut codec = MinecraftCodec::new();
    let pkt1 = RawPacket::new(0x01, Bytes::from_static(b"first"));
    let pkt2 = RawPacket::new(0x02, Bytes::from_static(b"second"));

    let mut stream_buf = BytesMut::new();
    codec
        .encode(pkt1.clone(), &mut stream_buf)
        .expect("encode 1");
    codec
        .encode(pkt2.clone(), &mut stream_buf)
        .expect("encode 2");

    let dec1 = codec
        .decode(&mut stream_buf)
        .expect("decode 1")
        .expect("pkt1");
    let dec2 = codec
        .decode(&mut stream_buf)
        .expect("decode 2")
        .expect("pkt2");
    let dec3 = codec.decode(&mut stream_buf).expect("decode 3");

    assert_eq!(dec1, pkt1);
    assert_eq!(dec2, pkt2);
    assert!(dec3.is_none());
    assert_eq!(stream_buf.len(), 0);
}

#[test]
fn test_compression_codec_and_zip_bomb() {
    let mut codec = MinecraftCodec::new();
    codec.set_compression(Some(64)); // Threshold 64 bytes

    // 1. Below threshold (uncompressed format)
    let small_pkt = RawPacket::new(0x05, Bytes::from_static(b"small"));
    let mut buf = BytesMut::new();
    codec
        .encode(small_pkt.clone(), &mut buf)
        .expect("encode small");
    let dec_small = codec.decode(&mut buf).expect("decode").expect("dec small");
    assert_eq!(dec_small, small_pkt);

    // 2. Above threshold (compressed format)
    let large_data = vec![0x42u8; 1024];
    let large_pkt = RawPacket::new(0x0A, Bytes::from(large_data));
    let mut buf = BytesMut::new();
    codec
        .encode(large_pkt.clone(), &mut buf)
        .expect("encode large");
    let dec_large = codec.decode(&mut buf).expect("decode").expect("dec large");
    assert_eq!(dec_large, large_pkt);

    // 3. Zip bomb / decompression bomb protection
    // Highly compressible payload (10 MB of zeros compressed into very few bytes)
    let bomb_data = vec![0u8; 5 * 1024 * 1024];
    let compressed_bomb = compress(&bomb_data, 6).expect("compress bomb");

    // Craft a packet with small max_decompressed_size (e.g., 64 KB)
    let max_allowed = 64 * 1024;
    let result = decompress(&compressed_bomb, bomb_data.len(), max_allowed);
    assert!(matches!(
        result,
        Err(ProtocolError::DecompressionBomb { max, actual }) if max == max_allowed && actual == bomb_data.len()
    ));
}

#[test]
fn test_aes128_cfb8_stream_encryption() {
    let key = [0x42u8; 16];
    let iv = [0x24u8; 16];

    let mut encryptor = Aes128Cfb8Encryptor::new(&key, &iv);
    let mut decryptor = Aes128Cfb8Decryptor::new(&key, &iv);

    let original = b"Minecraft Protocol Encryption Roundtrip across packets!";
    let mut buffer = original.to_vec();

    // Encrypt in chunks (verifying state persistence across packet boundaries)
    encryptor.encrypt(&mut buffer[..10]);
    encryptor.encrypt(&mut buffer[10..]);

    assert_ne!(&buffer[..], original);

    // Decrypt in different chunks
    decryptor.decrypt(&mut buffer[..25]);
    decryptor.decrypt(&mut buffer[25..]);

    assert_eq!(&buffer[..], original);
}

#[test]
fn test_aes128_cfb8_known_answer() {
    // Reference ciphertexts come from OpenSSL, an independent implementation:
    // printf '<plaintext>' | openssl enc -aes-128-cfb8 -K <key> -iv <iv> -nopad
    struct Case {
        key: [u8; 16],
        iv: [u8; 16],
        plaintext: &'static [u8],
        ciphertext: &'static str,
    }
    let cases = [
        Case {
            key: [0x42; 16],
            iv: [0x24; 16],
            plaintext: b"hello world! this is my plaintext.",
            ciphertext: "33b356ce9184290c4c8facc1c0b1f918d5475aeb75b88c161ca65bdf05c7137ff4b0",
        },
        Case {
            key: [0x5A; 16],
            iv: [0xA5; 16],
            plaintext: b"Minecraft Protocol Encryption Roundtrip across packets!",
            ciphertext: concat!(
                "037eb280a35af05608ad8ead60134fbff8bc28109b88a583f78bdda1344f5270",
                "7e2a23aa447c18e0d9e90c390ac6636dad91f5eb17273f"
            ),
        },
    ];

    for case in cases {
        let ciphertext = hex::decode(case.ciphertext).expect("reference ciphertext is hex");
        let mut buffer = case.plaintext.to_vec();
        Aes128Cfb8Encryptor::new(&case.key, &case.iv).encrypt(&mut buffer);
        assert_eq!(buffer, ciphertext, "encrypting with key {:?}", case.key);
        Aes128Cfb8Decryptor::new(&case.key, &case.iv).decrypt(&mut buffer);
        assert_eq!(buffer, case.plaintext, "decrypting with key {:?}", case.key);
    }
}

#[test]
fn test_cfb8_stream_arbitrary_chunk_lengths() {
    let key = [0x5Au8; 16];
    let iv = [0xA5u8; 16];

    let mut encryptor = Aes128Cfb8Encryptor::new(&key, &iv);
    let mut decryptor = Aes128Cfb8Decryptor::new(&key, &iv);

    // Test across various arbitrary chunk lengths: 1, 3, 7, 15, 16, 17, 19, 33, 1024 bytes
    let chunk_sizes = [1, 3, 7, 15, 16, 17, 19, 33, 1024];
    let total_len: usize = chunk_sizes.iter().sum();

    let mut original_data = vec![0u8; total_len];
    for (i, b) in original_data.iter_mut().enumerate() {
        *b = (i % 251) as u8;
    }

    let mut encrypted_data = original_data.clone();

    // Encrypt in chunks of exact specified sizes
    let mut offset = 0;
    for &chunk_len in &chunk_sizes {
        encryptor.encrypt(&mut encrypted_data[offset..offset + chunk_len]);
        offset += chunk_len;
    }

    assert_ne!(&encrypted_data[..], &original_data[..]);

    // Decrypt in completely different arbitrary chunk patterns (e.g., 2, 5, 11, ...)
    let mut decrypted_data = encrypted_data.clone();
    let decrypt_chunks = [
        2,
        5,
        11,
        23,
        16,
        1,
        100,
        500,
        total_len - (2 + 5 + 11 + 23 + 16 + 1 + 100 + 500),
    ];
    let mut dec_offset = 0;
    for &d_len in &decrypt_chunks {
        decryptor.decrypt(&mut decrypted_data[dec_offset..dec_offset + d_len]);
        dec_offset += d_len;
    }

    assert_eq!(
        &decrypted_data[..],
        &original_data[..],
        "Arbitrary chunk decryption must match original data perfectly"
    );
}

#[test]
fn test_minecraft_sha1_official_vectors() {
    // Official test vectors verified against Mojang reference server and Java BigInteger:
    // 1. "Notch" -> "4ed1f46bbe04bc756bcb17c0c7ce3e4632f06a48"
    assert_eq!(
        minecraft_sha1_digest("Notch", b"", b""),
        "4ed1f46bbe04bc756bcb17c0c7ce3e4632f06a48"
    );

    // 2. "jeb_" -> "-7c9d5b0044c130109a5d7b5fb5c317c02b4e28c1" (negative hash)
    assert_eq!(
        minecraft_sha1_digest("jeb_", b"", b""),
        "-7c9d5b0044c130109a5d7b5fb5c317c02b4e28c1"
    );

    // 3. "simon" -> "88e16a1019277b15d58faf0541e11910eb756f6"
    assert_eq!(
        minecraft_sha1_digest("simon", b"", b""),
        "88e16a1019277b15d58faf0541e11910eb756f6"
    );
}

#[test]
fn test_rsa_key_generation_and_decryption() {
    let rsa_mgr = RsaKeyManager::generate().expect("RSA generate");
    assert!(!rsa_mgr.public_key_der().is_empty());

    let secret = b"16byte-secret-ok";
    let public_key =
        rsa::PublicKey::from_public_key_der(rsa_mgr.public_key_der()).expect("parse public key");

    let encrypted = public_key.pkcs1v15_encrypt(secret).expect("RSA encrypt");

    let decrypted = rsa_mgr.decrypt(&encrypted).expect("RSA decrypt");
    assert_eq!(&decrypted[..], secret);
}

#[test]
fn test_raw_frame_passthrough_skips_recompression_on_play_chunks() {
    // Verifies that a compressed chunk packet decoded from backend retains its raw_wire_frame,
    // and when passed to an encoder with compression, writes the exact wire frame directly!
    let mut server_codec = MinecraftCodec::new();
    server_codec.set_compression(Some(256));

    let mut proxy_client_codec = MinecraftCodec::new();
    proxy_client_codec.set_compression(Some(256));

    // Create a large 10 KB payload (simulating a chunk data packet)
    let chunk_payload = vec![0xAB; 10240];
    let chunk_packet = RawPacket::new(0x28, Bytes::from(chunk_payload.clone()));

    // 1. Backend encodes and compresses the chunk packet
    let mut wire_buffer = BytesMut::new();
    server_codec
        .encode(chunk_packet.clone(), &mut wire_buffer)
        .expect("encode backend");
    let original_wire_bytes = wire_buffer.clone().freeze();

    // 2. Proxy decodes packet from backend
    let mut proxy_codec_in = MinecraftCodec::new();
    proxy_codec_in.set_compression(Some(256));
    let decoded_packet = proxy_codec_in
        .decode(&mut wire_buffer)
        .expect("decode")
        .expect("packet");

    assert_eq!(decoded_packet.id(), 0x28);
    assert_eq!(decoded_packet.payload().len(), 10240);
    assert!(
        decoded_packet.raw_wire_frame().is_some(),
        "decoded compressed packet must retain raw_wire_frame"
    );

    // 3. Proxy encodes packet to client
    let mut client_wire_buffer = BytesMut::new();
    proxy_client_codec
        .encode(decoded_packet, &mut client_wire_buffer)
        .expect("encode to client");

    // Verify: The wire buffer sent to client is BIT-FOR-BIT IDENTICAL to the backend's original wire frame!
    // No CPU cycles were wasted re-compressing the 10 KB payload!
    assert_eq!(client_wire_buffer.freeze(), original_wire_bytes);
}

#[test]
fn test_strict_compression_rejects_under_threshold_client_packets() {
    // 1. Produce a compressed wire packet whose uncompressed length is 11 bytes (< 256 threshold)
    let mut low_threshold_encoder = MinecraftCodec::new();
    low_threshold_encoder.set_compression(Some(1));
    let small_pkt = RawPacket::new(0x05, Bytes::from_static(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]));
    let mut forged_wire = BytesMut::new();
    low_threshold_encoder
        .encode(small_pkt.clone(), &mut forged_wire)
        .expect("encode small compressed packet");

    // 2. Non-strict (opt-out) accepts under-threshold compressed packets
    let mut non_strict_decoder = MinecraftCodec::new();
    non_strict_decoder.set_compression(Some(256));
    non_strict_decoder.set_strict_compression_threshold(false);
    let mut buf_non_strict = forged_wire.clone();
    let decoded = non_strict_decoder
        .decode(&mut buf_non_strict)
        .expect("non-strict must tolerate backend packet under threshold")
        .expect("packet");
    assert_eq!(decoded, small_pkt);

    // 3. Strict client-facing decoder rejects data_len > 0 && data_len < 256 with InvalidCompression
    let mut strict_decoder = MinecraftCodec::new();
    strict_decoder.set_compression(Some(256));
    strict_decoder.set_strict_compression_threshold(true);
    let mut buf_strict = forged_wire;
    let err = strict_decoder
        .decode(&mut buf_strict)
        .expect_err("strict compression decoder must reject under-threshold compressed packet");
    assert!(
        matches!(err, ProtocolError::InvalidCompression(_)),
        "expected InvalidCompression, got {err:?}"
    );

    // 4. Valid uncompressed (data_len == 0) small packet and valid compressed (>= 256) packet still pass strict mode
    let mut standard_encoder = MinecraftCodec::new();
    standard_encoder.set_compression(Some(256));

    let mut small_valid_wire = BytesMut::new();
    standard_encoder
        .encode(small_pkt.clone(), &mut small_valid_wire)
        .expect("encode uncompressed small");
    assert_eq!(
        strict_decoder
            .decode(&mut small_valid_wire)
            .expect("decode valid uncompressed")
            .expect("pkt"),
        small_pkt
    );

    let large_pkt = RawPacket::new(0x05, Bytes::from(vec![0x42; 512]));
    let mut large_valid_wire = BytesMut::new();
    standard_encoder
        .encode(large_pkt.clone(), &mut large_valid_wire)
        .expect("encode valid compressed");
    assert_eq!(
        strict_decoder
            .decode(&mut large_valid_wire)
            .expect("decode valid compressed")
            .expect("pkt"),
        large_pkt
    );
}

#[test]
fn test_minecraft_codec_scratch_buffer_is_lazy_zero_capacity_until_compressed() {
    let codec_default = MinecraftCodec::new();
    assert_eq!(
        codec_default.scratch_buffer_capacity(),
        0,
        "MinecraftCodec::new() must start with 0 capacity scratch_buffer"
    );

    let mut codec = MinecraftCodec::with_limits(2 * 1024 * 1024, 8 * 1024 * 1024);
    assert_eq!(
        codec.scratch_buffer_capacity(),
        0,
        "MinecraftCodec::with_limits() must start with 0 capacity scratch_buffer"
    );

    // 1. Uncompressed packet decode must keep scratch_buffer at 0 capacity
    let mut encoder = MinecraftCodec::new();
    let ping_pkt = RawPacket::new(0x00, Bytes::from_static(b"slp-hello"));
    let mut wire_uncompressed = BytesMut::new();
    encoder
        .encode(ping_pkt.clone(), &mut wire_uncompressed)
        .expect("encode uncompressed");
    let dec1 = codec
        .decode(&mut wire_uncompressed)
        .expect("decode uncompressed")
        .expect("pkt1");
    assert_eq!(dec1, ping_pkt);
    assert_eq!(
        codec.scratch_buffer_capacity(),
        0,
        "Uncompressed traffic must not allocate scratch_buffer"
    );

    // 2. Compression enabled but packet below threshold (data_len == 0) must still keep scratch_buffer at 0
    codec.set_compression(Some(256));
    encoder.set_compression(Some(256));
    let mut wire_below_thresh = BytesMut::new();
    encoder
        .encode(ping_pkt.clone(), &mut wire_below_thresh)
        .expect("encode below threshold");
    let dec2 = codec
        .decode(&mut wire_below_thresh)
        .expect("decode below threshold")
        .expect("pkt2");
    assert_eq!(dec2, ping_pkt);
    assert_eq!(
        codec.scratch_buffer_capacity(),
        0,
        "Below-threshold (data_len=0) packet must not allocate scratch_buffer"
    );

    // 3. Compressed packet (data_len > 0) lazily allocates scratch_buffer
    let large_payload = vec![0x5Au8; 1024];
    let large_pkt = RawPacket::new(0x28, Bytes::from(large_payload));
    let mut wire_compressed = BytesMut::new();
    encoder
        .encode(large_pkt.clone(), &mut wire_compressed)
        .expect("encode compressed");
    let dec3 = codec
        .decode(&mut wire_compressed)
        .expect("decode compressed")
        .expect("pkt3");
    assert_eq!(dec3, large_pkt);
    assert!(
        codec.scratch_buffer_capacity() >= 1024,
        "First compressed packet must lazily allocate scratch_buffer >= uncompressed length"
    );
}

#[test]
fn test_directional_decompression_limits_threshold_and_zero_preamble() {
    use mc_protocol::{compress, write_varint, PacketDirection};

    // Helper to build a compressed wire frame claiming `claimed_uncompressed_len` with raw `compressed_bytes`.
    fn build_compressed_frame(claimed_uncompressed_len: i32, compressed_bytes: &[u8]) -> BytesMut {
        let mut inner = BytesMut::new();
        write_varint(&mut inner, claimed_uncompressed_len);
        inner.extend_from_slice(compressed_bytes);

        let mut frame = BytesMut::new();
        write_varint(&mut frame, inner.len() as i32);
        frame.extend_from_slice(&inner);
        frame
    }

    // (a) Serverbound cap (2 MiB strict) vs Clientbound cap (8 MiB, accepts 3 MiB, rejects > 8 MiB)
    let mut sb_codec = MinecraftCodec::for_direction(PacketDirection::Serverbound);
    assert_eq!(sb_codec.direction(), PacketDirection::Serverbound);
    assert_eq!(sb_codec.max_decompressed_size(), 2 * 1024 * 1024);
    sb_codec.set_compression(Some(256));

    // Even if higher limits are supplied to Serverbound, it clamps at 2 MiB.
    let sb_clamped = MinecraftCodec::with_direction_and_limits(
        PacketDirection::Serverbound,
        16 * 1024 * 1024,
        16 * 1024 * 1024,
    );
    assert_eq!(sb_clamped.max_decompressed_size(), 2 * 1024 * 1024);

    let mut cb_codec = MinecraftCodec::for_direction(PacketDirection::Clientbound);
    assert_eq!(cb_codec.direction(), PacketDirection::Clientbound);
    assert_eq!(cb_codec.max_decompressed_size(), 8 * 1024 * 1024);
    cb_codec.set_compression(Some(256));

    // Payload > 2 MiB rejected by Serverbound
    let mut over_2mib = BytesMut::new();
    write_varint(&mut over_2mib, 0x20);
    over_2mib.resize(2 * 1024 * 1024 + 128, 0x11);
    let comp_over_2mib = compress(&over_2mib, 6).expect("compress >2MiB");
    let mut sb_wire = build_compressed_frame(over_2mib.len() as i32, &comp_over_2mib);
    let sb_err = sb_codec
        .decode(&mut sb_wire)
        .expect_err("Serverbound must reject > 2 MiB decompressed payload");
    assert!(matches!(
        sb_err,
        ProtocolError::DecompressionBomb { max: 2_097_152, .. }
    ));

    // Payload = 3 MiB accepted by Clientbound
    let mut mid_3mib = BytesMut::new();
    write_varint(&mut mid_3mib, 0x20);
    mid_3mib.resize(3 * 1024 * 1024, 0x22);
    let comp_3mib = compress(&mid_3mib, 6).expect("compress 3MiB");
    let mut cb_ok_wire = build_compressed_frame(mid_3mib.len() as i32, &comp_3mib);
    let cb_ok = cb_codec
        .decode(&mut cb_ok_wire)
        .expect("Clientbound must accept 3 MiB decompressed payload")
        .expect("3 MiB packet");
    assert_eq!(cb_ok.id(), 0x20);
    assert_eq!(cb_ok.metric_byte_len(), 3 * 1024 * 1024);

    // Payload > 8 MiB rejected by Clientbound
    let mut over_8mib = BytesMut::new();
    write_varint(&mut over_8mib, 0x20);
    over_8mib.resize(8 * 1024 * 1024 + 128, 0x33);
    let comp_over_8mib = compress(&over_8mib, 6).expect("compress >8MiB");
    let mut cb_bomb_wire = build_compressed_frame(over_8mib.len() as i32, &comp_over_8mib);
    let cb_err = cb_codec
        .decode(&mut cb_bomb_wire)
        .expect_err("Clientbound must reject > 8 MiB decompressed payload");
    assert!(matches!(
        cb_err,
        ProtocolError::DecompressionBomb { max: 8_388_608, .. }
    ));

    // (b) Default strict threshold validation rejects 0 < data_len < threshold
    let under_threshold_plain = [0x05u8; 16];
    let under_comp = compress(&under_threshold_plain, 6).expect("compress under threshold");
    let mut under_wire = build_compressed_frame(under_threshold_plain.len() as i32, &under_comp);
    let thresh_err = cb_codec
        .decode(&mut under_wire)
        .expect_err("default codec must reject 0 < data_len < threshold");
    assert!(matches!(thresh_err, ProtocolError::InvalidCompression(_)));

    // (c) Claimed data_len != actual decompressed length is rejected
    let actual_300 = vec![0x44u8; 300];
    let comp_300 = compress(&actual_300, 6).expect("compress 300");
    let mut mismatch_wire = build_compressed_frame(310, &comp_300);
    let mismatch_err = cb_codec
        .decode(&mut mismatch_wire)
        .expect_err("mismatched claimed data_len must fail");
    assert!(matches!(mismatch_err, ProtocolError::DecompressionError(_)));

    // (d) <= 16 leading 0x00 bytes skipped cleanly (single & chunked), > 16 rejected
    let mut encoder = MinecraftCodec::new();
    let sample_pkt = RawPacket::new(0x01, Bytes::from_static(b"hello"));
    let mut sample_wire = BytesMut::new();
    encoder
        .encode(sample_pkt.clone(), &mut sample_wire)
        .expect("encode sample");

    let mut zero_16_codec = MinecraftCodec::for_direction(PacketDirection::Serverbound);
    let mut ok_buf = BytesMut::from(&[0u8; 16][..]);
    ok_buf.extend_from_slice(&sample_wire);
    let ok_pkt = zero_16_codec
        .decode(&mut ok_buf)
        .expect("16 leading zero bytes must be tolerated")
        .expect("sample packet");
    assert_eq!(ok_pkt, sample_pkt);

    // Fragmented 10 zeros + 6 zeros + packet -> still tolerated
    let mut frag_ok_codec = MinecraftCodec::for_direction(PacketDirection::Serverbound);
    let mut part1 = BytesMut::from(&[0u8; 10][..]);
    assert!(frag_ok_codec
        .decode(&mut part1)
        .expect("10 zeros")
        .is_none());
    let mut part2 = BytesMut::from(&[0u8; 6][..]);
    part2.extend_from_slice(&sample_wire);
    let frag_pkt = frag_ok_codec
        .decode(&mut part2)
        .expect("10 + 6 zeros must be tolerated")
        .expect("fragmented packet");
    assert_eq!(frag_pkt, sample_pkt);

    // 17 zeros in a single buffer -> rejected with InvalidPreamble(17)
    let mut zero_17_codec = MinecraftCodec::for_direction(PacketDirection::Serverbound);
    let mut bad_buf = BytesMut::from(&[0u8; 17][..]);
    bad_buf.extend_from_slice(&sample_wire);
    let bad_err = zero_17_codec
        .decode(&mut bad_buf)
        .expect_err("17 leading zero bytes must fail");
    assert!(matches!(bad_err, ProtocolError::InvalidPreamble(17)));

    // 9 zeros + 8 zeros across fragments -> rejected with InvalidPreamble(17)
    let mut frag_bad_codec = MinecraftCodec::for_direction(PacketDirection::Serverbound);
    let mut p1 = BytesMut::from(&[0u8; 9][..]);
    assert!(frag_bad_codec.decode(&mut p1).expect("9 zeros").is_none());
    let mut p2 = BytesMut::from(&[0u8; 8][..]);
    let frag_bad_err = frag_bad_codec
        .decode(&mut p2)
        .expect_err("9 + 8 zero bytes must fail");
    assert!(matches!(frag_bad_err, ProtocolError::InvalidPreamble(17)));
}

#[test]
fn test_raw_packet_passthrough_reports_wire_and_metric_bytes() {
    use mc_protocol::{varint_size, PacketDirection};

    let mut enc = MinecraftCodec::new();
    enc.set_compression(Some(64));

    let mut passthrough_dec = MinecraftCodec::for_direction(PacketDirection::Clientbound);
    passthrough_dec.set_compression(Some(64));
    passthrough_dec.set_passthrough(true);

    let payload = vec![0x7Au8; 1024];
    let pkt = RawPacket::new(0x27, Bytes::from(payload));
    let mut wire = BytesMut::new();
    enc.encode(pkt, &mut wire).expect("encode");
    let wire_total = wire.len();

    let decoded = passthrough_dec
        .decode(&mut wire)
        .expect("decode")
        .expect("passthrough pkt");
    assert!(decoded.is_passthrough());
    assert_eq!(decoded.payload().len(), 0);
    assert_eq!(decoded.wire_len(), wire_total);
    assert_eq!(
        decoded.metric_byte_len(),
        varint_size(0x27) + 1024,
        "Passthrough frame must report full non-zero uncompressed length"
    );

    let std_uncomp = RawPacket::new(0x00, Bytes::from_static(b"abc"));
    assert_eq!(std_uncomp.wire_len(), 5);
    assert_eq!(std_uncomp.metric_byte_len(), 4);
}

// -------------------------------------------------------------
// Proptest Property-Based Testing
// -------------------------------------------------------------
proptest! {
    #[test]
    fn prop_varint_roundtrip(val in any::<i32>()) {
        let mut buf = BytesMut::new();
        let written = write_varint(&mut buf, val);
        prop_assert!((1..=5).contains(&written));

        let (peeked_val, peeked_len) = peek_varint(&buf[..]).expect("peek varint");
        prop_assert_eq!(peeked_val, val);
        prop_assert_eq!(peeked_len, written);

        let mut reader = buf.freeze();
        let read_val = read_varint(&mut reader).expect("read varint");
        prop_assert_eq!(read_val, val);
        prop_assert_eq!(reader.len(), 0);
    }

    #[test]
    fn prop_varlong_roundtrip(val in any::<i64>()) {
        let mut buf = BytesMut::new();
        let written = write_varlong(&mut buf, val);
        prop_assert!((1..=10).contains(&written));

        let (peeked_val, peeked_len) = peek_varlong(&buf[..]).expect("peek varlong");
        prop_assert_eq!(peeked_val, val);
        prop_assert_eq!(peeked_len, written);

        let mut reader = buf.freeze();
        let read_val = read_varlong(&mut reader).expect("read varlong");
        prop_assert_eq!(read_val, val);
        prop_assert_eq!(reader.len(), 0);
    }

    #[test]
    fn prop_string_roundtrip(s in "[a-zA-Z0-9_ -]{0,256}") {
        let mut buf = BytesMut::new();
        write_string(&mut buf, &s);

        let mut reader = buf.freeze();
        let decoded = read_string(&mut reader, 32767).expect("read string");
        prop_assert_eq!(decoded, s);
    }

    #[test]
    fn prop_framing_uncompressed_roundtrip(packet_id in any::<i32>(), payload_bytes in prop::collection::vec(any::<u8>(), 0..1024)) {
        let mut codec = MinecraftCodec::new();
        let raw_packet = RawPacket::new(packet_id, Bytes::from(payload_bytes));

        let mut encoded = BytesMut::new();
        codec.encode(raw_packet.clone(), &mut encoded).expect("encode");

        let decoded = codec.decode(&mut encoded).expect("decode").expect("decoded packet");
        prop_assert_eq!(decoded, raw_packet);
    }

    #[test]
    fn prop_framing_compressed_roundtrip(packet_id in any::<i32>(), payload_bytes in prop::collection::vec(any::<u8>(), 0..2048)) {
        let mut codec = MinecraftCodec::new();
        codec.set_compression(Some(128)); // 128 threshold
        let raw_packet = RawPacket::new(packet_id, Bytes::from(payload_bytes));

        let mut encoded = BytesMut::new();
        codec.encode(raw_packet.clone(), &mut encoded).expect("encode");

        let decoded = codec.decode(&mut encoded).expect("decode").expect("decoded packet");
        prop_assert_eq!(decoded, raw_packet);
    }

    #[test]
    fn prop_arbitrary_bytes_no_panic(bytes in prop::collection::vec(any::<u8>(), 0..2048)) {
        // Feed completely random garbage to codec, parser, and varint
        // Guaranteeing: NO PANIC EVER
        let _ = peek_varint(&bytes);
        let _ = peek_varlong(&bytes);

        let mut codec = MinecraftCodec::new();
        let mut buf = BytesMut::from(&bytes[..]);
        let _ = codec.decode(&mut buf);

        let mut comp_codec = MinecraftCodec::new();
        comp_codec.set_compression(Some(256));
        let mut buf2 = BytesMut::from(&bytes[..]);
        let _ = comp_codec.decode(&mut buf2);
    }
}

#[test]
fn test_data_len_zero_passthrough_decode_and_encode_zero_copy() {
    use std::collections::HashSet;
    use std::sync::Arc;

    let mut encoder = MinecraftCodec::new();
    encoder.set_compression(Some(256));

    let pkt = RawPacket::new(0x19, Bytes::from_static(b"uncompressed-passthrough-body"));
    let mut wire = BytesMut::new();
    encoder.encode(pkt.clone(), &mut wire).expect("encode");
    let expected_wire = wire.clone().freeze();

    // Non-intercepted packet under threshold (data_len == 0) decodes as RawPacket::Passthrough
    let mut decoder = MinecraftCodec::new();
    decoder.set_compression(Some(256));
    decoder.set_passthrough(true);
    decoder.set_strict_compression_threshold(true);
    decoder.set_intercept_ids(Some(Arc::new(HashSet::from([0x01]))));

    let decoded = decoder
        .decode(&mut wire)
        .expect("decode ok")
        .expect("some packet");
    match &decoded {
        RawPacket::Passthrough {
            id,
            wire_len,
            uncompressed_len,
            raw_wire_frame,
        } => {
            assert_eq!(*id, 0x19);
            assert_eq!(*wire_len, expected_wire.len());
            assert!(*uncompressed_len < 256);
            assert_eq!(raw_wire_frame, &expected_wire);
        }
        other => panic!("expected RawPacket::Passthrough, got {other:?}"),
    }

    // Re-encoding with matching threshold emits identical wire frame zero-copy
    let mut re_encoded = BytesMut::new();
    encoder.encode(decoded, &mut re_encoded).expect("re-encode");
    assert_eq!(&re_encoded[..], &expected_wire[..]);

    // Intercepted ID decodes as Standard with preserved raw_wire_frame & uncompressed_len
    let mut decoder2 = MinecraftCodec::new();
    decoder2.set_compression(Some(256));
    decoder2.set_passthrough(true);
    decoder2.set_intercept_ids(Some(Arc::new(HashSet::from([0x19]))));
    let mut wire2 = BytesMut::from(&expected_wire[..]);
    let intercepted = decoder2
        .decode(&mut wire2)
        .expect("decode intercepted")
        .expect("pkt");
    assert!(matches!(
        intercepted,
        RawPacket::Standard {
            id: 0x19,
            raw_wire_frame: Some(_),
            uncompressed_len: Some(_),
            ..
        }
    ));

    // Encoding an uncompressed passthrough frame onto a lower-threshold peer recompresses cleanly
    let mut low_thresh = MinecraftCodec::new();
    low_thresh.set_compression(Some(4));
    let mut low_out = BytesMut::new();
    let mut dec_pass = MinecraftCodec::new();
    dec_pass.set_compression(Some(256));
    dec_pass.set_passthrough(true);
    let mut wire3 = BytesMut::from(&expected_wire[..]);
    let pass_pkt = dec_pass.decode(&mut wire3).expect("dec").expect("pkt");
    low_thresh.encode(pass_pkt, &mut low_out).expect("enc low");
    let decoded_back = low_thresh
        .decode(&mut low_out)
        .expect("dec low")
        .expect("pkt");
    assert_eq!(decoded_back.payload(), pkt.payload());
}

#[test]
fn test_decompress_into_uses_uncompressed_len_plus_one_limit() {
    use mc_protocol::compression::decompress_into;

    let actual_payload = vec![0x5A; 512];
    let compressed = compress(&actual_payload, 6).expect("compress");

    // Declared uncompressed_len = 100 while max_decompressed_size = 1 MiB.
    // The take limit (uncompressed_len + 1 = 101) stops decompression at byte 101 immediately.
    let mut out = Vec::new();
    let err = decompress_into(&compressed, 100, 1024 * 1024, &mut out)
        .expect_err("must reject mismatching inflated stream immediately");
    assert!(
        matches!(err, ProtocolError::DecompressionError(ref msg) if msg.contains("got 101")),
        "unexpected error: {err:?}"
    );
    assert_eq!(out.len(), 101);
}

#[test]
fn test_encoder_enforces_max_packet_size_wire_limit() {
    let mut encoder = MinecraftCodec::with_limits(64, 4096);
    let oversized = RawPacket::new(0x02, Bytes::from(vec![0xAB; 80]));
    let mut dst = BytesMut::new();
    let err = encoder
        .encode(oversized, &mut dst)
        .expect_err("oversized uncompressed packet must fail encoding");
    assert!(matches!(err, ProtocolError::PacketTooLarge { max: 64, .. }));
    assert!(dst.is_empty());

    encoder.set_compression(Some(16));
    // Incompressible pseudo-random bytes exceeding 64-byte wire frame
    let pseudo_random: Vec<u8> = (0..120_u8).map(|i| i.wrapping_mul(37) ^ 0x5A).collect();
    let oversized_comp = RawPacket::new(0x03, Bytes::from(pseudo_random));
    let err2 = encoder
        .encode(oversized_comp, &mut dst)
        .expect_err("oversized compressed wire frame must fail encoding");
    assert!(matches!(
        err2,
        ProtocolError::PacketTooLarge { max: 64, .. }
    ));
    assert!(dst.is_empty());
}

#[test]
fn test_codec_pre_auth_phase_limits_reject_without_buffering_body() {
    use mc_protocol::{write_varint, PacketDirection};

    assert_eq!(MinecraftCodec::MAX_HANDSHAKE_PACKET_SIZE, 32 * 1024);
    assert_eq!(MinecraftCodec::MAX_STATUS_PACKET_SIZE, 4 * 1024);
    assert_eq!(MinecraftCodec::MAX_LOGIN_PACKET_SIZE, 64 * 1024);
    assert_eq!(MinecraftCodec::MAX_LOGIN_PLUGIN_PACKET_SIZE, 1024 * 1024);

    let mut codec = MinecraftCodec::with_direction_and_limits(
        PacketDirection::Serverbound,
        MinecraftCodec::MAX_HANDSHAKE_PACKET_SIZE,
        MinecraftCodec::SERVERBOUND_MAX_DECOMPRESSED_SIZE,
    );

    // 1. Handshake (> 32 KiB) declared by 3-byte VarInt only (body NOT sent yet) -> immediate PacketTooLarge
    let mut hs_header_only = BytesMut::new();
    write_varint(
        &mut hs_header_only,
        (MinecraftCodec::MAX_HANDSHAKE_PACKET_SIZE + 1) as i32,
    );
    hs_header_only.extend_from_slice(&[0x00]); // packet ID byte only
    let err_hs = codec
        .decode(&mut hs_header_only)
        .expect_err("Handshake > 32 KiB must reject immediately from VarInt header");
    assert!(matches!(
        err_hs,
        ProtocolError::PacketTooLarge {
            max: MinecraftCodec::MAX_HANDSHAKE_PACKET_SIZE,
            actual,
        } if actual == MinecraftCodec::MAX_HANDSHAKE_PACKET_SIZE + 1
    ));

    // 2. Status (> 4 KiB) declared by VarInt only -> immediate PacketTooLarge
    codec.set_max_packet_size(MinecraftCodec::MAX_STATUS_PACKET_SIZE);
    assert_eq!(
        codec.max_packet_size(),
        MinecraftCodec::MAX_STATUS_PACKET_SIZE
    );
    let mut status_header_only = BytesMut::new();
    write_varint(
        &mut status_header_only,
        (MinecraftCodec::MAX_STATUS_PACKET_SIZE + 1) as i32,
    );
    status_header_only.extend_from_slice(&[0x00]);
    let err_status = codec
        .decode(&mut status_header_only)
        .expect_err("Status > 4 KiB must reject immediately from VarInt header");
    assert!(matches!(
        err_status,
        ProtocolError::PacketTooLarge {
            max: MinecraftCodec::MAX_STATUS_PACKET_SIZE,
            actual,
        } if actual == MinecraftCodec::MAX_STATUS_PACKET_SIZE + 1
    ));

    // 3. Standard Login (> 64 KiB) declared by VarInt only -> immediate PacketTooLarge
    codec.set_max_packet_size(MinecraftCodec::MAX_LOGIN_PACKET_SIZE);
    let mut login_header_only = BytesMut::new();
    write_varint(
        &mut login_header_only,
        (MinecraftCodec::MAX_LOGIN_PACKET_SIZE + 1) as i32,
    );
    login_header_only.extend_from_slice(&[0x00]);
    let err_login = codec
        .decode(&mut login_header_only)
        .expect_err("Standard Login > 64 KiB must reject immediately from VarInt header");
    assert!(matches!(
        err_login,
        ProtocolError::PacketTooLarge {
            max: MinecraftCodec::MAX_LOGIN_PACKET_SIZE,
            actual,
        } if actual == MinecraftCodec::MAX_LOGIN_PACKET_SIZE + 1
    ));

    // 4. Widening to LoginPlugin (1 MiB) permits 128 KiB LoginPluginResponse; restoring 2 MiB permits 1.5 MiB Play frames
    codec.set_max_packet_size(MinecraftCodec::MAX_LOGIN_PLUGIN_PACKET_SIZE);
    let mut enc = MinecraftCodec::new();
    let plugin_resp = RawPacket::new(0x02, Bytes::from(vec![0xAB; 128 * 1024]));
    let mut plugin_wire = BytesMut::new();
    enc.encode(plugin_resp.clone(), &mut plugin_wire)
        .expect("encode 128 KiB");
    let decoded_plugin = codec
        .decode(&mut plugin_wire)
        .expect("128 KiB LoginPluginResponse must decode")
        .expect("packet");
    assert_eq!(decoded_plugin.id(), 0x02);
    assert_eq!(decoded_plugin.payload().len(), 128 * 1024);

    codec.set_max_packet_size(MinecraftCodec::DEFAULT_MAX_PACKET_SIZE);
    let big_play = RawPacket::new(0x10, Bytes::from(vec![0xCD; 1536 * 1024]));
    let mut play_wire = BytesMut::new();
    enc.encode(big_play, &mut play_wire)
        .expect("encode 1.5 MiB");
    let decoded_play = codec
        .decode(&mut play_wire)
        .expect("1.5 MiB Play packet must decode")
        .expect("packet");
    assert_eq!(decoded_play.id(), 0x10);
    assert_eq!(decoded_play.payload().len(), 1536 * 1024);
}
