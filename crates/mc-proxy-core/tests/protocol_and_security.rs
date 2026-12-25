mod common;

use mc_proxy_core::{create_player_remove_packet, DynamicStream, Router, SessionRegistry};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

#[tokio::test]
async fn test_dynamic_stream_duplex_encryption_transition() {
    let (client_io, server_io) = tokio::io::duplex(1024);

    let mut client_stream = DynamicStream::new(client_io);
    let mut server_stream = DynamicStream::new(server_io);

    // 1. Plaintext exchange before encryption
    client_stream
        .write_all(b"Plaintext Hello")
        .await
        .expect("write plain");
    client_stream.flush().await.expect("flush plain");

    let mut buf = [0u8; 15];
    server_stream
        .read_exact(&mut buf)
        .await
        .expect("read plain");
    assert_eq!(&buf, b"Plaintext Hello");

    // 2. Enable AES-128/CFB8 runtime encryption on both ends
    let key = [0x55u8; 16];
    client_stream.enable_encryption(&key);
    server_stream.enable_encryption(&key);

    assert!(client_stream.is_encrypted());
    assert!(server_stream.is_encrypted());

    // 3. Encrypted exchange
    client_stream
        .write_all(b"Encrypted Secret Payload!")
        .await
        .expect("write enc");
    client_stream.flush().await.expect("flush enc");

    let mut enc_buf = [0u8; 25];
    server_stream
        .read_exact(&mut enc_buf)
        .await
        .expect("read enc");
    assert_eq!(&enc_buf, b"Encrypted Secret Payload!");
}

#[test]
fn test_create_player_remove_packet_all_protocol_versions() {
    let test_uuid = Uuid::new_v4();

    // 1. 1.20.4 (protocol 765) -> ID 0x3B
    let pkt_1204 =
        create_player_remove_packet(&test_uuid, 765).expect("1.20.4 should produce packet");
    assert_eq!(
        pkt_1204.id(),
        0x3B,
        "1.20.4 PlayerInfoRemove packet ID must be 0x3B"
    );
    assert_eq!(
        pkt_1204.payload().len(),
        17,
        "Payload must be 1 byte count (1) + 16 bytes UUID"
    );
    assert_eq!(pkt_1204.payload()[0], 0x01, "VarInt count must be 1");
    let mut slice = &pkt_1204.payload()[1..];
    let decoded_uuid = mc_protocol::read_uuid(&mut slice).expect("valid uuid");
    assert_eq!(decoded_uuid, test_uuid);

    // 2. 26.1 (protocol 775) -> ID 0x45, 26.3 (protocol 777) -> ID 0x46
    let pkt_26_1 =
        create_player_remove_packet(&test_uuid, 775).expect("26.1 should produce packet");
    assert_eq!(
        pkt_26_1.id(),
        0x45,
        "26.1 PlayerInfoRemove packet ID must be 0x45"
    );
    assert_eq!(pkt_26_1.payload().len(), 17);
    assert_eq!(pkt_26_1.payload()[0], 0x01);
    let mut slice26 = &pkt_26_1.payload()[1..];
    let decoded_uuid26 = mc_protocol::read_uuid(&mut slice26).expect("valid uuid");
    assert_eq!(decoded_uuid26, test_uuid);

    let pkt_26_3_proto777 = create_player_remove_packet(&test_uuid, 777).expect("26.3 proto 777");
    assert_eq!(pkt_26_3_proto777.id(), 0x46);

    // 3. 1.21.2 - 1.21.4 (protocol 768) -> ID 0x3F
    let pkt_1212 = create_player_remove_packet(&test_uuid, 768).expect("1.21.2");
    assert_eq!(pkt_1212.id(), 0x3F);

    // 4. 1.20.5 - 1.21.1 (protocol 766) -> ID 0x3D
    let pkt_1205 = create_player_remove_packet(&test_uuid, 766).expect("1.20.5");
    assert_eq!(pkt_1205.id(), 0x3D);

    // 5. Pre-1.19.3 (protocol < 761) produces legacy PlayerListItem remove packet
    let pkt_119 = create_player_remove_packet(&test_uuid, 760).expect("1.19.1 legacy remove");
    assert_eq!(pkt_119.id(), 0x37);
    let pkt_18 = create_player_remove_packet(&test_uuid, 47).expect("1.8.9 legacy remove");
    assert_eq!(pkt_18.id(), 0x38);
}

#[test]
fn test_haproxy_v1_and_v2_header_parsing() {
    use mc_proxy_core::haproxy::{parse_haproxy_v1, parse_haproxy_v2};
    use std::net::SocketAddr;

    // 1. PROXY v1 IPv4 text header
    let v1_line = "PROXY TCP4 198.51.100.1 192.0.2.1 56324 25565\r\n";
    let addr = parse_haproxy_v1(v1_line).expect("parse v1");
    assert_eq!(addr, "198.51.100.1:56324".parse::<SocketAddr>().unwrap());

    // 2. PROXY v2 binary header
    let v2_bytes = vec![
        0x0D,
        0x0A,
        0x0D,
        0x0A,
        0x00,
        0x0D,
        0x0A,
        0x51,
        0x55,
        0x49,
        0x54,
        0x0A, // signature
        0x21, // v2, PROXY command
        0x11, // AF_INET (IPv4), STREAM (TCP)
        0x00,
        0x0C, // 12 bytes address payload
        198,
        51,
        100,
        1, // src IP
        192,
        0,
        2,
        1, // dst IP
        (56324u16 >> 8) as u8,
        (56324u16 & 0xFF) as u8, // src port
        (25565u16 >> 8) as u8,
        (25565u16 & 0xFF) as u8, // dst port
    ];
    let (addr_v2, total_len) = parse_haproxy_v2(&v2_bytes).expect("parse v2");
    assert_eq!(addr_v2, "198.51.100.1:56324".parse::<SocketAddr>().unwrap());
    assert_eq!(total_len, 28);
}

#[tokio::test]
async fn test_haproxy_v2_fragmented_13_byte_initial_read() {
    use mc_proxy_core::haproxy::read_haproxy_header;
    use std::net::SocketAddr;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use tokio::io::{AsyncRead, ReadBuf};

    // A mock stream that strictly yields only 13 bytes on the first read,
    // and remaining bytes on the second read, simulating TCP packet fragmentation.
    struct FragmentedStream {
        bytes: Vec<u8>,
        pos: usize,
        first_read_done: bool,
    }

    impl AsyncRead for FragmentedStream {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            if self.pos >= self.bytes.len() {
                return Poll::Ready(Ok(()));
            }
            if !self.first_read_done {
                self.first_read_done = true;
                let chunk_size = 13.min(buf.remaining());
                buf.put_slice(&self.bytes[self.pos..self.pos + chunk_size]);
                self.pos += chunk_size;
            } else {
                let to_read = (self.bytes.len() - self.pos).min(buf.remaining());
                buf.put_slice(&self.bytes[self.pos..self.pos + to_read]);
                self.pos += to_read;
            }
            Poll::Ready(Ok(()))
        }
    }

    let v2_bytes = vec![
        0x0D,
        0x0A,
        0x0D,
        0x0A,
        0x00,
        0x0D,
        0x0A,
        0x51,
        0x55,
        0x49,
        0x54,
        0x0A, // signature (12 bytes)
        0x21, // v2, PROXY command (byte 13)
        0x11, // AF_INET (IPv4), STREAM (TCP) (byte 14)
        0x00,
        0x0C, // 12 bytes address payload (bytes 15, 16)
        198,
        51,
        100,
        1, // src IP
        192,
        0,
        2,
        1, // dst IP
        (56324u16 >> 8) as u8,
        (56324u16 & 0xFF) as u8, // src port
        (25565u16 >> 8) as u8,
        (25565u16 & 0xFF) as u8, // dst port
    ];

    let mut stream = FragmentedStream {
        bytes: v2_bytes,
        pos: 0,
        first_read_done: false,
    };

    let addr = read_haproxy_header(&mut stream)
        .await
        .expect("read header")
        .expect("must decode address despite 13-byte fragment");
    assert_eq!(addr, "198.51.100.1:56324".parse::<SocketAddr>().unwrap());
}

#[tokio::test]
async fn test_dynamic_stream_backpressure_no_deadlock() {
    use mc_proxy_core::DynamicStream;
    use std::io::Cursor;
    use tokio::io::AsyncWriteExt;

    // Buffer stream that accepts writes
    let stream = Cursor::new(Vec::new());
    let mut dyn_stream = DynamicStream::new(stream);
    dyn_stream.enable_encryption(&[0x42; 16]);

    // Write a 9MB chunk (exceeding the 8MB Slowloris threshold)
    let large_payload = vec![0xAA; 9 * 1024 * 1024];
    dyn_stream
        .write_all(&large_payload)
        .await
        .expect("write 9MB without deadlock");
    dyn_stream.flush().await.expect("flush");

    assert!(dyn_stream.get_ref().get_ref().len() >= 9 * 1024 * 1024);
}

#[tokio::test]
async fn test_gs4_udp_query_live_response() {
    use arc_swap::ArcSwap;
    use mc_config::ProxyConfig;
    use mc_proxy_core::query::run_query_server;
    use tokio::net::UdpSocket;

    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig::default()));
    let server_sock = UdpSocket::bind("127.0.0.1:0").await.expect("bind server");
    let server_addr = server_sock.local_addr().expect("local addr");
    drop(server_sock); // free port for run_query_server

    let q_cfg = cfg.clone();
    let server_handle = tokio::spawn(async move {
        run_query_server(server_addr, q_cfg, || 42).await;
    });

    tokio::time::sleep(Duration::from_millis(50)).await;

    let client_sock = UdpSocket::bind("127.0.0.1:0").await.expect("bind client");
    client_sock.connect(server_addr).await.expect("connect");

    // 1. Send Handshake request [0xFE, 0xFD, 0x09, session_id (4 bytes)]
    let session_id: i32 = 0x12345678;
    let mut hs_req = vec![0xFE, 0xFD, 0x09];
    hs_req.extend_from_slice(&session_id.to_be_bytes());
    client_sock.send(&hs_req).await.expect("send hs");

    let mut buf = [0u8; 1024];
    let n = client_sock.recv(&mut buf).await.expect("recv hs");
    assert_eq!(buf[0], 0x09);
    assert_eq!(&buf[1..5], &session_id.to_be_bytes());

    // Extract challenge token string (null-terminated)
    let token_str = String::from_utf8_lossy(&buf[5..n])
        .trim_matches('\0')
        .to_string();
    let token: i32 = token_str.parse().expect("parse token");

    // 2. Send Full Stat request [0xFE, 0xFD, 0x00, session_id (4 bytes), token (4 bytes), padding (4 bytes)]
    let mut full_req = vec![0xFE, 0xFD, 0x00];
    full_req.extend_from_slice(&session_id.to_be_bytes());
    full_req.extend_from_slice(&token.to_be_bytes());
    full_req.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);
    client_sock.send(&full_req).await.expect("send full query");

    let n = client_sock.recv(&mut buf).await.expect("recv full stat");
    assert_eq!(buf[0], 0x00);
    assert_eq!(&buf[1..5], &session_id.to_be_bytes());
    let response_str = String::from_utf8_lossy(&buf[5..n]);
    assert!(response_str.contains("hostname"));
    assert!(response_str.contains("numplayers"));
    assert!(response_str.contains("42"));

    server_handle.abort();
}

#[test]
fn test_ping_passthrough_modes() {
    use mc_config::schema::PingPassthroughConfig;
    use mc_config::ProxyConfig;

    let mut cfg = ProxyConfig::default();
    assert!(cfg.ping_passthrough.is_disabled());

    cfg.ping_passthrough = PingPassthroughConfig::Simple("all".to_string());
    assert!(cfg.ping_passthrough.pass_description());
    assert!(cfg.ping_passthrough.pass_version());
    assert!(cfg.ping_passthrough.pass_players());

    cfg.ping_passthrough = PingPassthroughConfig::Simple("description".to_string());
    assert!(cfg.ping_passthrough.pass_description());
    assert!(!cfg.ping_passthrough.pass_players());

    cfg.ping_passthrough = PingPassthroughConfig::Simple("mods".to_string());
    assert!(cfg.ping_passthrough.pass_modinfo());
}

#[test]
fn test_kick_reason_json_and_nbt_extraction() {
    use mc_protocol::{extract_text_from_json, extract_text_from_nbt, json_to_anonymous_nbt};
    use serde_json::json;

    // 1. JSON disconnect component
    let json_str = json!({
        "text": "Maintenance: Server is down for 10 minutes"
    })
    .to_string();
    let extracted_json = extract_text_from_json(&json_str);
    assert!(
        extracted_json.contains("Maintenance"),
        "Must extract Maintenance from JSON"
    );

    // 2. Anonymous NBT disconnect component (1.20.5+ / 765+)
    let nbt_comp = json!({
        "text": "Maintenance in progress"
    });
    let nbt_bytes = json_to_anonymous_nbt(&nbt_comp, 765);
    let extracted_nbt = extract_text_from_nbt(&nbt_bytes).expect("extract from nbt");
    assert!(
        extracted_nbt.contains("Maintenance"),
        "Must extract Maintenance from Anonymous NBT component"
    );
}

#[test]
fn test_respawn_wire_format_1_14_1_20_5_1_21_2_and_26_3() {
    use mc_proxy_core::session::create_respawn_packet;

    // 1. Minecraft 1.14 (proto 477): No difficulty byte, dimension i32 (4) + gamemode u8 (1) + levelType (1 + 7) = 13 bytes
    let respawn_114 = create_respawn_packet("default", 477);
    assert_eq!(respawn_114.payload().len(), 4 + 1 + 1 + 7);
    assert_eq!(&respawn_114.payload()[0..4], &[0x00, 0x00, 0x00, 0x00]); // dimension = 0

    // 2. Minecraft 1.20.5 (proto 766): dimension is VarInt 0 (1 byte), not string!
    let respawn_1205 = create_respawn_packet("minecraft:overworld", 766);
    let mut s1205 = &respawn_1205.payload()[..];
    let dim_id = mc_protocol::read_varint(&mut s1205).expect("dim_id");
    assert_eq!(dim_id, 0, "1.20.5 dimension must be VarInt 0");
    let level_name = mc_protocol::read_string(&mut s1205, 32767).expect("level_name");
    assert_eq!(level_name, "minecraft:overworld");

    // 3. Minecraft 1.21.2 (proto 768): includes seaLevel VarInt (63)
    let respawn_1212 = create_respawn_packet("minecraft:overworld", 768);
    let mut s1212 = &respawn_1212.payload()[..];
    let _dim = mc_protocol::read_varint(&mut s1212).expect("dim");
    let _name = mc_protocol::read_string(&mut s1212, 32767).expect("name");
    assert!(s1212.len() >= 8); // hashed seed
    s1212 = &s1212[8..];
    assert!(s1212.len() >= 4); // gm, prev_gm, is_debug, is_flat
    s1212 = &s1212[4..];
    assert_eq!(s1212[0], 0); // has_death = false
    s1212 = &s1212[1..];
    let portal_cd = mc_protocol::read_varint(&mut s1212).expect("portal_cd");
    assert_eq!(portal_cd, 0);
    let sea_level = mc_protocol::read_varint(&mut s1212).expect("sea_level");
    assert_eq!(sea_level, 63, "1.21.2 seaLevel must be 63");

    // 4. Minecraft 26.3 (proto 777): gamemode & prev_gamemode are VarInt
    let respawn_263 = create_respawn_packet("minecraft:overworld", 777);
    let mut s263 = &respawn_263.payload()[..];
    let _dim = mc_protocol::read_varint(&mut s263).expect("dim");
    let _name = mc_protocol::read_string(&mut s263, 32767).expect("name");
    s263 = &s263[8..]; // hashed seed
    let gm = mc_protocol::read_varint(&mut s263).expect("gm VarInt");
    assert_eq!(gm, 0);
    let prev_gm = mc_protocol::read_varint(&mut s263).expect("prev_gm VarInt");
    assert_eq!(prev_gm, 0);
}

#[test]
fn test_packet_limiter_and_accepts_transfers_config() {
    use mc_config::ConfigManager;

    let toml_str = r#"
        bind_address = "0.0.0.0:25565"
        online_mode = false
        accepts_transfers = true

        [packet_limiter]
        interval_secs = 5
        max_pps = 100
        max_bps = 1048576
        max_decompressed_bps = 5242880

        [compression]
        threshold = 256
        level = 6

        [forwarding]
        mode = "none"
        secret = "none"

        [servers]
        lobby = { address = "127.0.0.1:25566" }

        [routing]
        try_servers = ["lobby"]

        [security]
        max_connections_per_ip = 50
        rate_limit_per_second = 15
        rate_limit_burst = 30
        handshake_timeout_secs = 5
        login_timeout_secs = 10
        read_timeout_secs = 30
        max_packet_size = 2097152
        max_decompressed_size = 8388608

        [metrics]
        enabled = false
        bind_address = "0.0.0.0:9090"

        [status]
        motd = "Test"
        max_players = 100
        version_name = "1.20.4"
        protocol_version = 765
    "#;

    let cfg = ConfigManager::parse_str(toml_str).expect("parse toml");
    assert!(cfg.accepts_transfers, "accepts_transfers must be true");
    assert_eq!(cfg.packet_limiter.interval_secs, 5);
    assert_eq!(cfg.packet_limiter.max_pps, 100);
    assert_eq!(cfg.packet_limiter.max_bps, 1048576);
    assert_eq!(cfg.packet_limiter.max_decompressed_bps, 5242880);
}

#[test]
fn test_force_key_authentication_rejects_missing_and_invalid_key_1_19() {
    use mc_security::verify_player_key;
    use uuid::Uuid;

    let player_uuid = Uuid::new_v4();
    let dummy_key_der = vec![0x30, 0x82, 0x01, 0x22]; // dummy bytes
    let dummy_sig = vec![0xAA; 512];

    // 1. Expired key check (expiry in the past)
    let past_expiry = 1000000i64; // Jan 1970
    let res = verify_player_key(
        Some(&player_uuid),
        &dummy_key_der,
        past_expiry,
        &dummy_sig,
        false,
    );
    assert!(res.is_err());
    assert!(res
        .unwrap_err()
        .to_string()
        .contains("multiplayer.disconnect.invalid_public_key_signature"));

    // 2. Future expiry but invalid signature against Mojang root
    let future_expiry = 4102444800000i64; // Year 2100
    let res_invalid = verify_player_key(
        Some(&player_uuid),
        &dummy_key_der,
        future_expiry,
        &dummy_sig,
        false,
    );
    assert!(res_invalid.is_err());
    assert!(res_invalid
        .unwrap_err()
        .to_string()
        .contains("multiplayer.disconnect.invalid_public_key"));
}

#[test]
fn test_packet_limiter_uses_real_disconnect_id_not_0x00_and_counts_wire_bytes() {
    use mc_protocol::{ConnectionState, PacketRegistry};

    // 1. Play state disconnect packet ID check across versions (MUST NOT be 0x00!)
    let disc_play_1204 =
        PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Play, 765);
    assert_ne!(
        disc_play_1204, 0x00,
        "1.20.4 Play disconnect ID must NOT be 0x00!"
    );
    assert_eq!(disc_play_1204, 0x1B);

    let disc_play_263 =
        PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Play, 777);
    assert_ne!(
        disc_play_263, 0x00,
        "26.3 Play disconnect ID must NOT be 0x00!"
    );
    assert_eq!(disc_play_263, 0x20);

    // 2. Config state disconnect packet ID check
    let disc_cfg_1204 =
        PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Configuration, 765);
    assert_eq!(disc_cfg_1204, 0x01);

    let disc_cfg_263 =
        PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Configuration, 777);
    assert_eq!(disc_cfg_263, 0x02);
}

#[test]
fn test_respawn_from_join_game_1_8_9_1_16_1_and_26_3() {
    use bytes::{BufMut, BytesMut};
    use mc_proxy_core::session::create_respawn_from_join_game;

    // 1. 1.8.9 (proto 47): entity_id (4) + gamemode (1) + dim (1) + diff (1) + max_players (1) + level_type (string)
    let mut join_189 = BytesMut::new();
    join_189.put_i32(100);
    join_189.put_u8(1); // gamemode = Creative
    join_189.put_i8(-1); // Nether
    join_189.put_u8(2); // Normal difficulty
    join_189.put_u8(50); // maxPlayers = 50 (MUST BE SKIPPED!)
    mc_protocol::write_string(&mut join_189, "flat");

    let respawn_189 = create_respawn_from_join_game(&join_189, 47);
    assert_eq!(respawn_189.id(), 0x07);
    let s189 = &respawn_189.payload()[..];
    let dim = i32::from_be_bytes([s189[0], s189[1], s189[2], s189[3]]);
    assert_eq!(dim, -1);
    assert_eq!(s189[4], 2); // difficulty = 2
    assert_eq!(s189[5], 1); // gamemode = 1
    let lt = mc_protocol::read_string(&mut &s189[6..], 16).expect("level_type");
    assert_eq!(
        lt, "flat",
        "1.8.9 level_type must not be corrupted by max_players byte!"
    );

    // 2. 1.16.1 (proto 736): entity_id (4) + gamemode (1) + prev_gm (1) + worlds + registry + dim_key + level_name + seed (8)
    let mut join_1161 = BytesMut::new();
    join_1161.put_i32(101);
    join_1161.put_u8(0x00); // Survival, not hardcore
    join_1161.put_u8(255); // No prev gm
    mc_protocol::write_varint(&mut join_1161, 1);
    mc_protocol::write_string(&mut join_1161, "minecraft:overworld");
    // Empty NBT compound for registry: TAG_Compound (0x0A) + length 0 + TAG_End (0x00)
    join_1161.put_u8(0x0A);
    join_1161.put_u16(0);
    join_1161.put_u8(0x00);
    mc_protocol::write_string(&mut join_1161, "minecraft:the_nether");
    mc_protocol::write_string(&mut join_1161, "world_nether");
    join_1161.put_i64(987654321);

    let respawn_1161 = create_respawn_from_join_game(&join_1161, 736);
    assert_eq!(respawn_1161.id(), 0x3A);
    let mut s1161 = &respawn_1161.payload()[..];
    let d_key = mc_protocol::read_string(&mut s1161, 32767).expect("dim_key");
    assert_eq!(d_key, "minecraft:the_nether");
    let l_name = mc_protocol::read_string(&mut s1161, 32767).expect("level_name");
    assert_eq!(l_name, "world_nether");
}

#[test]
fn test_passthrough_zero_double_alloc_and_threshold_mismatch_safety() {
    use bytes::{Bytes, BytesMut};
    use mc_protocol::{MinecraftCodec, RawPacket};
    use tokio_util::codec::{Decoder, Encoder};

    // 1. Setup backend codec with compression threshold 256
    let mut server_codec = MinecraftCodec::new();
    server_codec.set_compression(Some(256));

    let mut proxy_codec_in = MinecraftCodec::new();
    proxy_codec_in.set_compression(Some(256));
    proxy_codec_in.set_passthrough(true); // Enable true zero-copy passthrough!

    // Create 10 KB chunk packet (Packet ID 0x28, not in intercepted list)
    let chunk_payload = vec![0xFE; 10240];
    let chunk_packet = RawPacket::new(0x28, Bytes::from(chunk_payload));

    let mut backend_wire = BytesMut::new();
    server_codec
        .encode(chunk_packet, &mut backend_wire)
        .expect("server encode");
    let original_bytes = backend_wire.clone().freeze();

    // 2. Decode in proxy: must produce RawPacket::Passthrough with ZERO double allocation!
    let decoded = proxy_codec_in
        .decode(&mut backend_wire)
        .expect("decode")
        .expect("packet");

    assert!(
        decoded.is_passthrough(),
        "Must be decoded as RawPacket::Passthrough"
    );
    // Verify that payload Bytes is empty (NO 10 KB allocation on heap!)
    assert_eq!(
        decoded.payload().len(),
        0,
        "Passthrough packet MUST have empty payload to prevent double allocation!"
    );
    assert_eq!(decoded.id(), 0x28);

    // 3. Encode to client with MATCHING threshold (256): Zero recompression!
    let mut client_codec_matching = MinecraftCodec::new();
    client_codec_matching.set_compression(Some(256));
    let mut out_matching = BytesMut::new();
    client_codec_matching
        .encode(decoded.clone(), &mut out_matching)
        .expect("encode matching");
    assert_eq!(
        out_matching.freeze(),
        original_bytes,
        "Must be bit-for-bit identical wire frame"
    );

    // 4. Encode to client with MISMATCHED threshold (e.g. client threshold = 65536, above chunk size)
    // Codec must safely decompress and emit uncompressed packet with Data Length = 0 without desyncing!
    let mut client_codec_mismatch = MinecraftCodec::new();
    client_codec_mismatch.set_compression(Some(65536));
    let mut out_mismatch = BytesMut::new();
    client_codec_mismatch
        .encode(decoded, &mut out_mismatch)
        .expect("encode mismatch");

    // Verify wire format: [Packet Length: VarInt][Data Length = 0: VarInt][Packet ID: VarInt][Payload]
    let mut s = &out_mismatch[..];
    let _pkt_len = mc_protocol::read_varint(&mut s).expect("pkt len");
    let data_len = mc_protocol::read_varint(&mut s).expect("data len");
    assert_eq!(
        data_len, 0,
        "Under threshold must encode with Data Length = 0!"
    );
    let id = mc_protocol::read_varint(&mut s).expect("id");
    assert_eq!(id, 0x28);
    assert_eq!(s.len(), 10240);
}

#[test]
fn test_forge_vhost_tokens_preserved_to_backend_handshake() {
    use mc_security::{clean_vhost, extract_forge_token};

    let raw_addr = "hub.hypixel.net\0FML\0";
    let cleaned = clean_vhost(raw_addr);
    assert_eq!(cleaned, "hub.hypixel.net");

    let token = extract_forge_token(raw_addr);
    assert_eq!(token, Some("FML\0"));

    // Modern Forge token
    let modern_raw = "survival.mc.org\0FORGE";
    assert_eq!(clean_vhost(modern_raw), "survival.mc.org");
    assert_eq!(extract_forge_token(modern_raw), Some("FORGE"));
}

#[tokio::test]
async fn test_packet_limiter_enforced_in_login_and_config_phases() {
    use bytes::Bytes;
    use mc_protocol::{MinecraftCodec, PacketRegistry, RawPacket};
    use mc_proxy_core::crypto_stream::DynamicStream;
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::session::config_phase::bridge_configuration_phase;
    use mc_proxy_core::session::ConnectionPacketLimiter;
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::{timeout, Duration};
    use tokio_util::codec::Framed;
    use uuid::Uuid;

    // 1. Direct unit test of ConnectionPacketLimiter
    let cfg = mc_config::PacketLimiterConfig {
        max_pps: 2,
        max_bps: 0,
        max_decompressed_bps: 0,
        interval_secs: 1,
    };
    let mut limiter = ConnectionPacketLimiter::new(cfg.clone());
    let dummy_pkt = RawPacket::new(0x00, Bytes::new());
    assert!(
        limiter.check_packet(&dummy_pkt),
        "1st packet within max_pps: 2 must pass"
    );
    assert!(
        limiter.check_packet(&dummy_pkt),
        "2nd packet within max_pps: 2 must pass"
    );
    assert!(
        !limiter.check_packet(&dummy_pkt),
        "3rd packet must be rejected by packet limiter!"
    );

    // 2. Integration test in Configuration Phase bridge:
    let proto = 777;
    let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let client_addr = client_listener.local_addr().expect("addr");
    let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let backend_addr = backend_listener.local_addr().expect("addr");

    let (client_raw, server_acc) =
        tokio::join!(TcpStream::connect(client_addr), client_listener.accept());
    let (proxy_backend_raw, _backend_acc) =
        tokio::join!(TcpStream::connect(backend_addr), backend_listener.accept());

    let client_raw = client_raw.expect("c");
    let (proxy_client_raw, _) = server_acc.expect("pc");
    let proxy_backend_raw = proxy_backend_raw.expect("pb");

    let mut client_framed: Framed<TcpStream, MinecraftCodec> =
        Framed::new(client_raw, MinecraftCodec::new());
    let mut proxy_client_framed: Framed<DynamicStream<TcpStream>, MinecraftCodec> =
        Framed::new(DynamicStream::new(proxy_client_raw), MinecraftCodec::new());
    let mut proxy_backend_framed: Framed<TcpStream, MinecraftCodec> =
        Framed::new(proxy_backend_raw, MinecraftCodec::new());

    let bridge_limiter_cfg = mc_config::PacketLimiterConfig {
        max_pps: 1,
        max_bps: 0,
        max_decompressed_bps: 0,
        interval_secs: 1,
    };

    let bridge_handle = tokio::spawn(async move {
        bridge_configuration_phase(
            &mut proxy_client_framed,
            &mut proxy_backend_framed,
            proto,
            "test_target",
            Arc::new(Mutex::new(HashSet::new())),
            Arc::new(Mutex::new(HashSet::new())),
            Arc::new(EventBus::new()),
            Uuid::new_v4(),
            "Steve".into(),
            bridge_limiter_cfg,
        )
        .await
    });

    // Client floods 2 packets in configuration state (exceeding max_pps: 1)
    futures_util::SinkExt::send(
        &mut client_framed,
        RawPacket::new(0x07, Bytes::from_static(&[0x00])),
    )
    .await
    .expect("send 1");
    futures_util::SinkExt::send(
        &mut client_framed,
        RawPacket::new(0x07, Bytes::from_static(&[0x00])),
    )
    .await
    .expect("send 2");

    // Client must receive Configuration Disconnect packet (0x02 in 26.3)
    let disc_pkt: RawPacket = timeout(
        Duration::from_secs(2),
        futures_util::StreamExt::next(&mut client_framed),
    )
    .await
    .expect("timeout")
    .expect("some")
    .expect("pkt");
    let cfg_disc_id = PacketRegistry::clientbound_disconnect_for_state(
        mc_protocol::ConnectionState::Configuration,
        proto,
    );
    assert_eq!(
        disc_pkt.id(),
        cfg_disc_id,
        "Must receive clientbound Disconnect packet for Configuration state"
    );

    // Bridge task must terminate with Disconnected error
    let res = timeout(Duration::from_secs(2), bridge_handle)
        .await
        .expect("timeout")
        .expect("join");
    assert!(res.is_err(), "Bridge must error on packet limit exceeded");
}

#[tokio::test]
async fn test_forge_login_plugin_wrapper_bridging() {
    use mc_protocol::{
        forwarding::PlayerProfile, HandshakePacket, LoginPluginRequestPacket,
        LoginPluginResponsePacket, LoginSuccessPacket, NextState, RawPacket,
    };
    use mc_proxy_core::crypto_stream::DynamicStream;
    use mc_proxy_core::router::BackendServer;
    use mc_proxy_core::session::login::{
        login_to_backend_stream, BackendLoginParams, BackendLoginPhase,
    };
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    // 1. Setup mock backend TCP listener
    let backend_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind backend");
    let backend_addr = backend_listener.local_addr().expect("addr");

    // 2. Setup mock client TCP listener
    let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind client");
    let client_addr = client_listener.local_addr().expect("addr");

    // Connect mock client
    let client_stream = TcpStream::connect(client_addr).await.expect("client conn");
    let (client_proxy_conn, _) = client_listener.accept().await.expect("client accept");
    let mut client_framed = Framed::new(client_stream, mc_protocol::MinecraftCodec::new());
    let mut proxy_client_framed = Framed::new(
        DynamicStream::new(client_proxy_conn),
        mc_protocol::MinecraftCodec::new(),
    );

    // Connect mock backend
    let backend_proxy_conn = TcpStream::connect(backend_addr)
        .await
        .expect("backend conn");
    let (backend_server_conn, _) = backend_listener.accept().await.expect("backend accept");
    let mut backend_server_framed =
        Framed::new(backend_server_conn, mc_protocol::MinecraftCodec::new());
    let mut backend_proxy_framed =
        Framed::new(backend_proxy_conn, mc_protocol::MinecraftCodec::new());

    // Spawn mock backend handling Forge handshake
    let backend_task = tokio::spawn(async move {
        // Read Handshake
        let hs_raw = timeout(
            Duration::from_secs(2),
            futures_util::StreamExt::next(&mut backend_server_framed),
        )
        .await
        .expect("timeout")
        .expect("some")
        .expect("pkt");
        assert_eq!(hs_raw.id(), HandshakePacket::PACKET_ID);

        // Read LoginStart
        let ls_raw = timeout(
            Duration::from_secs(2),
            futures_util::StreamExt::next(&mut backend_server_framed),
        )
        .await
        .expect("timeout")
        .expect("some")
        .expect("pkt");
        assert_eq!(ls_raw.id(), 0x00);

        // Send Forge LoginPluginRequest (fml:loginwrapper)
        let req = LoginPluginRequestPacket {
            message_id: 42,
            channel: "fml:loginwrapper".to_string(),
            data: b"forge_handshake_query".to_vec(),
        };
        futures_util::SinkExt::send(
            &mut backend_server_framed,
            RawPacket::new(LoginPluginRequestPacket::PACKET_ID, req.encode()),
        )
        .await
        .expect("send forge req");

        // Receive Forge LoginPluginResponse from Proxy
        let resp_raw = timeout(
            Duration::from_secs(2),
            futures_util::StreamExt::next(&mut backend_server_framed),
        )
        .await
        .expect("timeout")
        .expect("some")
        .expect("pkt");
        assert_eq!(resp_raw.id(), LoginPluginResponsePacket::PACKET_ID);
        let resp =
            LoginPluginResponsePacket::decode(resp_raw.payload().clone()).expect("decode resp");
        assert_eq!(resp.message_id, 42);
        assert!(resp.successful);
        assert_eq!(resp.data, b"forge_handshake_reply");

        // Send LoginSuccess
        let success = LoginSuccessPacket {
            uuid: uuid::Uuid::new_v4(),
            username: "ForgePlayer".into(),
            properties: Vec::new(),
            strict_error_handling: true,
            session_id: None,
        };
        futures_util::SinkExt::send(
            &mut backend_server_framed,
            RawPacket::new(
                LoginSuccessPacket::PACKET_ID,
                success.encode_for_protocol(765),
            ),
        )
        .await
        .expect("send success");
    });

    // Spawn mock client answering Forge plugin request
    let client_task = tokio::spawn(async move {
        // Client receives bridged LoginPluginRequest from Proxy
        let bridged_req_raw = timeout(
            Duration::from_secs(2),
            futures_util::StreamExt::next(&mut client_framed),
        )
        .await
        .expect("timeout")
        .expect("some")
        .expect("pkt");
        assert_eq!(bridged_req_raw.id(), LoginPluginRequestPacket::PACKET_ID);
        let req = LoginPluginRequestPacket::decode(bridged_req_raw.payload().clone())
            .expect("decode req");
        assert_eq!(req.channel, "fml:loginwrapper");
        assert_eq!(req.message_id, 42);
        assert_eq!(req.data, b"forge_handshake_query");

        // Client replies with LoginPluginResponse
        let resp = LoginPluginResponsePacket {
            message_id: 42,
            successful: true,
            data: b"forge_handshake_reply".to_vec(),
        };
        futures_util::SinkExt::send(
            &mut client_framed,
            RawPacket::new(LoginPluginResponsePacket::PACKET_ID, resp.encode()),
        )
        .await
        .expect("send resp");
    });

    // Main proxy execution
    let mut cfg = mc_config::ProxyConfig::default();
    cfg.forwarding.mode = mc_config::ForwardingMode::None;
    let config = Arc::new(arc_swap::ArcSwap::from_pointee(cfg));

    let handshake = HandshakePacket {
        protocol_version: 765,
        server_address: format!("{}\\0FML\\0", backend_addr.ip()),
        server_port: backend_addr.port(),
        next_state: NextState::Login,
    };
    let profile = PlayerProfile {
        id: uuid::Uuid::new_v4(),
        name: "ForgePlayer".into(),
        properties: Vec::new(),
    };
    let server = BackendServer::new(
        "forge_backend".to_string(),
        backend_addr.to_string(),
        false,
        None,
    );

    let login_params = BackendLoginParams {
        handshake: &handshake,
        profile: &profile,
        server: &server,
        client_addr,
        timeout_dur: Duration::from_secs(3),
        client_phase: BackendLoginPhase::InitialLogin,
        is_switch: false,
        forge_token: Some("FML\\0".into()),
        client_framed: Some(&mut proxy_client_framed),
    };

    login_to_backend_stream(&config, &mut backend_proxy_framed, login_params)
        .await
        .expect("login_to_backend_stream must bridge forge wrapper successfully");

    backend_task.await.expect("backend task ok");
    client_task.await.expect("client task ok");
}

#[tokio::test]
async fn test_backend_login_disconnect_reads_varint_string_cleanly() {
    use bytes::BytesMut;
    use mc_protocol::{extract_text_from_json, read_string, write_string};

    let json_payload =
        "{\"translate\":\"multiplayer.disconnect.outdated_client\",\"with\":[{\"text\":\"26.3\"}]}";
    let mut wire_buf = BytesMut::new();
    write_string(&mut wire_buf, json_payload);

    let mut slice = &wire_buf[..];
    let decoded_str = read_string(&mut slice, 32767)
        .expect("must decode VarInt string cleanly without leading ASCII byte");
    assert_eq!(decoded_str, json_payload);

    let human_text = extract_text_from_json(&decoded_str);
    assert_eq!(human_text, "Outdated client! Please use 26.3");
}

#[tokio::test]
async fn test_status_ping_passthrough_respects_forced_hosts() {
    use mc_config::schema::PingPassthroughConfig;
    use mc_proxy_core::session::status::fetch_backend_ping;
    use tokio::net::TcpListener;

    let pvp_backend = TcpListener::bind("127.0.0.1:0").await.expect("bind pvp");
    let pvp_addr = pvp_backend.local_addr().expect("local addr");
    let lobby_backend = TcpListener::bind("127.0.0.1:0").await.expect("bind lobby");
    let lobby_addr = lobby_backend.local_addr().expect("local addr");

    let mut cfg = mc_config::ProxyConfig {
        ping_passthrough: PingPassthroughConfig::Simple("all".to_string()),
        ..Default::default()
    };
    cfg.servers.insert(
        "lobby".to_string(),
        mc_config::ServerConfig::new(lobby_addr.to_string()),
    );
    cfg.servers.insert(
        "pvp".to_string(),
        mc_config::ServerConfig::new(pvp_addr.to_string()),
    );
    cfg.routing.try_servers = vec!["lobby".to_string()];
    cfg.routing
        .forced_hosts
        .insert("pvp.example.com".to_string(), "pvp".into());

    let config = Arc::new(arc_swap::ArcSwap::from_pointee(cfg));
    let router = Router::new(config.clone());
    let registry = SessionRegistry::new();

    // Spawn mock backend responding to status on pvp server
    tokio::spawn(async move {
        if let Ok((stream, _)) = pvp_backend.accept().await {
            let codec = mc_protocol::MinecraftCodec::new();
            let mut framed = tokio_util::codec::Framed::new(stream, codec);
            // Receive Handshake and StatusRequest
            let _ = futures_util::StreamExt::next(&mut framed).await;
            let _ = futures_util::StreamExt::next(&mut framed).await;
            let resp = mc_protocol::StatusResponsePacket {
                json_response: "{\"description\":\"PVP Server MOTD\"}".to_string(),
            };
            let _ = futures_util::SinkExt::send(
                &mut framed,
                mc_protocol::RawPacket::new(0x00, resp.encode()),
            )
            .await;
        }
    });

    let current_cfg = config.load();
    let res = fetch_backend_ping(
        &current_cfg,
        &router,
        &registry,
        765,
        "default motd",
        100,
        &[],
        "pvp.example.com",
    )
    .await
    .expect("must get pvp ping passthrough");

    assert!(res.contains("PVP Server MOTD"));
}

#[test]
fn test_system_chat_packet_includes_position_byte_for_1_8_not_1_7() {
    use mc_proxy_core::session::create_system_chat_packet;

    // 1. Minecraft 1.8.9 (protocol 47)
    let pkt_1_8 = create_system_chat_packet("Hello 1.8", 47);
    assert_eq!(
        pkt_1_8.id(),
        0x02,
        "1.8 clientbound chat packet ID must be 0x02"
    );
    let mut s_1_8 = &pkt_1_8.payload()[..];
    let json_str_1_8 = mc_protocol::read_string(&mut s_1_8, 32767).expect("read json string");
    assert_eq!(json_str_1_8, "{\"text\":\"Hello 1.8\"}");
    assert_eq!(
        s_1_8.len(),
        1,
        "1.8 Chat packet must include exactly 1 position byte!"
    );
    assert_eq!(
        s_1_8[0], 1,
        "Position byte for 1.8 system chat must be 1 (SYSTEM)"
    );

    // 2. Minecraft 1.7.2 (protocol 4)
    let pkt_1_7 = create_system_chat_packet("Hello 1.7", 4);
    assert_eq!(
        pkt_1_7.id(),
        0x02,
        "1.7 clientbound chat packet ID must be 0x02"
    );
    let mut s_1_7 = &pkt_1_7.payload()[..];
    let json_str_1_7 = mc_protocol::read_string(&mut s_1_7, 32767).expect("read json string");
    assert_eq!(json_str_1_7, "{\"text\":\"Hello 1.7\"}");
    assert_eq!(
        s_1_7.len(),
        0,
        "1.7 Chat packet must NOT include a position byte!"
    );
}

#[tokio::test]
async fn test_socket_listener_configuration_reuse_port_and_fast_open() {
    use mc_config::ProxyConfig;
    use mc_proxy_core::ProxyServer;

    let cfg = ProxyConfig {
        enable_reuse_port: true,
        tcp_fast_open: true,
        ..Default::default()
    };

    let listener_res = ProxyServer::create_listener("127.0.0.1:0".parse().unwrap(), &cfg);
    assert!(
        listener_res.is_ok(),
        "create_listener with reuse_port and tcp_fast_open must succeed"
    );
    let listener = listener_res.unwrap();
    assert!(listener.local_addr().is_ok());
}

#[tokio::test]
async fn test_legacy_0xfe_ping_returns_utf16be_motd_response() {
    use mc_config::ProxyConfig;
    use mc_proxy_core::registry::SessionRegistry;
    use mc_proxy_core::session::handshake::handle_legacy_ping;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let cfg = ProxyConfig::default();
    let registry = SessionRegistry::new();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind listener");
    let local_addr = listener.local_addr().expect("local addr");

    let server_task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        handle_legacy_ping(&mut stream, &cfg, &registry)
            .await
            .expect("handle legacy ping");
    });

    let mut client = tokio::net::TcpStream::connect(local_addr)
        .await
        .expect("connect");
    // Send 0xFE 0x01 legacy ping
    client
        .write_all(&[0xFE, 0x01])
        .await
        .expect("write 0xFE 0x01");

    let mut resp = Vec::new();
    client.read_to_end(&mut resp).await.expect("read to end");
    server_task.await.expect("server task finish");

    assert!(!resp.is_empty(), "Response must not be empty");
    assert_eq!(
        resp[0], 0xFF,
        "Legacy ping response must start with 0xFF header"
    );

    let char_count = u16::from_be_bytes([resp[1], resp[2]]) as usize;
    let utf16_bytes = &resp[3..3 + char_count * 2];
    let u16_chars: Vec<u16> = utf16_bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|chunk| u16::from_be_bytes(*chunk))
        .collect();
    let decoded_str = String::from_utf16(&u16_chars).expect("decode utf16");

    assert!(
        decoded_str.starts_with("§1\0"),
        "Legacy response must start with §1\\0 magic header"
    );
    let parts: Vec<&str> = decoded_str.split('\0').collect();
    assert!(
        parts.len() >= 6,
        "Must contain §1, protocol, version, motd, online, max players"
    );
    assert_eq!(parts[0], "§1");
    assert_eq!(parts[4], "0"); // online players
}

#[tokio::test]
async fn test_handshake_first_byte_detection_without_peek_handles_legacy_and_modern() {
    use bytes::Bytes;
    use futures_util::StreamExt;
    use mc_protocol::{HandshakePacket, MinecraftCodec, NextState, RawPacket};
    use mc_proxy_core::session::handshake::{
        detect_initial_handshake_stream, InitialHandshakeStream,
    };
    use tokio::io::AsyncWriteExt;
    use tokio_util::codec::Encoder;

    // 1. Legacy 0xFE ping detection over tokio::io::duplex (which has NO .peek() method)
    {
        let (mut client_io, server_io) = tokio::io::duplex(512);
        client_io
            .write_all(&[0xFE, 0x01, 0xFA])
            .await
            .expect("write legacy 0xFE");
        let detected = detect_initial_handshake_stream(
            server_io,
            Duration::from_secs(2),
            2_097_152,
            8_388_608,
        )
        .await
        .expect("detect legacy ping");
        assert!(
            matches!(detected, InitialHandshakeStream::LegacyPing(_)),
            "0xFE first byte must route to LegacyPing without peek()"
        );
    }

    // 2. Modern coalesced Handshake + StatusRequest decoded directly via Framed::from_parts
    {
        let (mut client_io, server_io) = tokio::io::duplex(512);
        let mut encoder = MinecraftCodec::new();
        let mut wire = bytes::BytesMut::new();
        let hs = HandshakePacket {
            protocol_version: 765,
            server_address: "play.example.com".to_string(),
            server_port: 25565,
            next_state: NextState::Status,
        };
        encoder
            .encode(
                RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()),
                &mut wire,
            )
            .expect("encode handshake");
        encoder
            .encode(RawPacket::new(0x00, Bytes::new()), &mut wire)
            .expect("encode status request");
        client_io.write_all(&wire).await.expect("write coalesced");
        client_io.shutdown().await.expect("close write half");

        let detected = detect_initial_handshake_stream(
            server_io,
            Duration::from_secs(2),
            2_097_152,
            8_388_608,
        )
        .await
        .expect("detect modern handshake");
        let mut framed = match detected {
            InitialHandshakeStream::Modern(f) => *f,
            InitialHandshakeStream::LegacyPing(_) => panic!("Expected Modern framed stream"),
        };

        let pkt1 = framed
            .next()
            .await
            .expect("handshake frame")
            .expect("valid handshake");
        assert_eq!(pkt1.id(), HandshakePacket::PACKET_ID);
        let decoded_hs = HandshakePacket::decode(pkt1.payload().clone()).expect("decode hs");
        assert_eq!(decoded_hs, hs);

        let pkt2 = framed
            .next()
            .await
            .expect("coalesced status frame")
            .expect("valid status request");
        assert_eq!(pkt2.id(), 0x00);
        assert!(pkt2.payload().is_empty());
    }
}

#[test]
fn test_status_json_cache_matches_local_json_and_refreshes_on_reload() {
    use mc_config::ProxyConfig;
    use mc_proxy_core::session::status::{format_local_status_json, StatusJsonCache};
    use mc_proxy_core::SessionRegistry;

    let cache = StatusJsonCache::new();
    let registry = SessionRegistry::new();

    let mut cfg1 = ProxyConfig::default();
    cfg1.status.motd = "<gradient:#00d4ff:#00ff88>Thredox Cache</gradient>".to_string();
    cfg1.status.max_players = 500;
    cfg1.announce_forge = true;
    let arc1 = Arc::new(cfg1);

    // Compare modern (>= 735) and legacy (< 735) JSON outputs against format_local_status_json
    for proto in [765, 777, 47] {
        let cached_str = cache.render_cached_json(&arc1, proto, 42);
        let expected_str =
            format_local_status_json(&arc1, &registry, proto, &arc1.status.motd, 500, &[]);
        let mut expected_val: serde_json::Value =
            serde_json::from_str(&expected_str).expect("parse expected");
        expected_val["players"]["online"] = serde_json::json!(42);
        let cached_val: serde_json::Value =
            serde_json::from_str(&cached_str).expect("parse cached");
        assert_eq!(cached_val, expected_val, "Mismatch for protocol {proto}");
    }

    // Simulate config hot-reload with a new Arc<ProxyConfig>
    let mut cfg2 = (*arc1).clone();
    cfg2.status.motd = "Reloaded MOTD!".to_string();
    cfg2.status.max_players = 999;
    let arc2 = Arc::new(cfg2);

    let reloaded_json = cache.render_cached_json(&arc2, 765, 7);
    let reloaded_val: serde_json::Value =
        serde_json::from_str(&reloaded_json).expect("parse reloaded");
    assert_eq!(reloaded_val["description"]["text"], "Reloaded MOTD!");
    assert_eq!(reloaded_val["players"]["max"], 999);
    assert_eq!(reloaded_val["players"]["online"], 7);
}

#[tokio::test]
async fn test_status_protocol_fallback_defaults_to_777_for_zero_and_unsupported() {
    use arc_swap::ArcSwap;
    use bytes::Bytes;
    use futures_util::{SinkExt, StreamExt};
    use mc_config::ProxyConfig;
    use mc_protocol::{
        HandshakePacket, MinecraftCodec, NextState, ProtocolVersion, RawPacket,
        StatusResponsePacket,
    };
    use mc_proxy_core::session::status::resolve_status_response_protocol;
    use mc_proxy_core::{MojangClient, ProxyServer};
    use tokio::net::TcpStream;
    use tokio::sync::watch;
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    let default_cfg = ProxyConfig::default();
    assert_eq!(default_cfg.status.protocol_version, 777);
    assert_eq!(ProtocolVersion::MAXIMUM, 777);

    // Direct helper verification: 0, <4, and >MAXIMUM fall back to 777; supported versions echo.
    assert_eq!(
        resolve_status_response_protocol(0, default_cfg.status.protocol_version),
        777
    );
    assert_eq!(
        resolve_status_response_protocol(3, default_cfg.status.protocol_version),
        777
    );
    assert_eq!(
        resolve_status_response_protocol(999, default_cfg.status.protocol_version),
        777
    );
    assert_eq!(resolve_status_response_protocol(0, 0), 777);
    for supported in [4, 5, 47, 340, 754, 762, 765, 769, 775, 776, 777] {
        assert_eq!(
            resolve_status_response_protocol(supported, default_cfg.status.protocol_version),
            supported
        );
    }

    // Live ProxyServer SLP verification for 0, unsupported (999), legacy (47), and 26.3 (777).
    let cfg = ProxyConfig {
        bind_address: "127.0.0.1:0".to_string(),
        online_mode: false,
        metrics: mc_config::MetricsConfig {
            enabled: false,
            ..mc_config::MetricsConfig::default()
        },
        ..ProxyConfig::default()
    };
    let cfg_swap = Arc::new(ArcSwap::from_pointee(cfg));
    let router = Arc::new(Router::new(cfg_swap.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let mojang = Arc::new(MojangClient::default());
    let listener =
        ProxyServer::create_listener("127.0.0.1:0".parse().expect("addr"), &cfg_swap.load())
            .expect("listener");
    let proxy_addr = listener.local_addr().expect("local addr");
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let proxy = ProxyServer::new_in_dir(
        cfg_swap,
        router,
        registry,
        mojang,
        temp_dir.path().to_path_buf(),
    )
    .expect("proxy");

    let (sd_tx, sd_rx) = watch::channel(false);
    tokio::spawn(async move {
        let _ = proxy.run(listener, sd_rx).await;
    });

    for (client_proto, expected_proto) in [(0, 777), (999, 777), (47, 47), (765, 765), (777, 777)] {
        let stream = TcpStream::connect(proxy_addr).await.expect("connect");
        let mut cf = Framed::new(stream, MinecraftCodec::new());
        cf.send(RawPacket::new(
            HandshakePacket::PACKET_ID,
            HandshakePacket {
                protocol_version: client_proto,
                server_address: "127.0.0.1".to_string(),
                server_port: proxy_addr.port(),
                next_state: NextState::Status,
            }
            .encode(),
        ))
        .await
        .expect("send handshake");
        cf.send(RawPacket::new(0x00, Bytes::new()))
            .await
            .expect("send status request");
        let resp = timeout(Duration::from_secs(2), cf.next())
            .await
            .expect("status timeout")
            .expect("status frame")
            .expect("status ok");
        let decoded = StatusResponsePacket::decode(resp.payload().clone()).expect("decode status");
        let val: serde_json::Value =
            serde_json::from_str(&decoded.json_response).expect("parse status json");
        assert_eq!(
            val["version"]["protocol"].as_i64(),
            Some(i64::from(expected_proto)),
            "Unexpected SLP protocol for client_proto={client_proto}"
        );
    }

    let _ = sd_tx.send(true);
}

#[test]
fn test_play_and_config_disconnect_nbt_vs_legacy_json() {
    use mc_protocol::{extract_text_from_nbt, read_string, ConnectionState};
    use mc_proxy_core::{create_disconnect_packet, create_disconnect_packet_raw_json};

    // 1. Play state on 1.20.4 (765) and 26.3 (777) must encode Anonymous NBT (starts with TAG_Compound = 0x0A)
    for proto in [765, 777] {
        let pkt = create_disconnect_packet(ConnectionState::Play, proto, "Maintenance mode active");
        assert_eq!(
            pkt.payload()[0],
            0x0A,
            "Play disconnect must be NBT for proto {proto}"
        );
        let text = extract_text_from_nbt(pkt.payload()).expect("extract nbt");
        assert_eq!(text, "Maintenance mode active");

        let raw_pkt = create_disconnect_packet_raw_json(
            ConnectionState::Configuration,
            proto,
            r#"{"text":"Config kick","color":"red"}"#,
        );
        assert_eq!(raw_pkt.payload()[0], 0x0A);
        assert_eq!(
            extract_text_from_nbt(raw_pkt.payload()).as_deref(),
            Some("Config kick")
        );
    }

    // 2. Login state on 26.3 (777) and Play state on 1.16.5 (754) must encode JSON string
    let login_pkt = create_disconnect_packet(ConnectionState::Login, 777, "Login denied");
    let mut s = &login_pkt.payload()[..];
    let login_json = read_string(&mut s, 32767).expect("read login string");
    assert!(login_json.contains("Login denied"));

    let legacy_play = create_disconnect_packet(ConnectionState::Play, 754, "Legacy kick");
    let mut s2 = &legacy_play.payload()[..];
    let legacy_json = read_string(&mut s2, 32767).expect("read legacy play string");
    assert!(legacy_json.contains("Legacy kick"));
}

#[tokio::test]
async fn test_haproxy_v1_short_coalesced_and_v2_small_fragments() {
    use mc_proxy_core::haproxy::read_haproxy_header;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use tokio::io::{AsyncRead, AsyncReadExt, ReadBuf};

    struct ChunkedStream {
        chunks: Vec<Vec<u8>>,
        idx: usize,
        offset: usize,
    }

    impl AsyncRead for ChunkedStream {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            while self.idx < self.chunks.len() {
                let c_idx = self.idx;
                let off = self.offset;
                if off < self.chunks[c_idx].len() {
                    let take = (self.chunks[c_idx].len() - off).min(buf.remaining());
                    buf.put_slice(&self.chunks[c_idx][off..off + take]);
                    self.offset += take;
                    if self.offset >= self.chunks[c_idx].len() {
                        self.idx += 1;
                        self.offset = 0;
                    }
                    return Poll::Ready(Ok(()));
                }
                self.idx += 1;
                self.offset = 0;
            }
            Poll::Ready(Ok(()))
        }
    }

    // 1. HAProxy v2 split at 3 bytes + 9 bytes + 16 bytes + trailing Minecraft handshake bytes
    let mut v2 = vec![
        0x0D, 0x0A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A, 0x51, 0x55, 0x49, 0x54, 0x0A, 0x21, 0x11, 0x00,
        0x0C, 203, 0, 113, 44, 127, 0, 0, 1, 0xD4, 0x31, 0x63, 0xDD,
    ];
    let trailing_mc = b"MC_HANDSHAKE_BYTES";
    v2.extend_from_slice(trailing_mc);
    let mut s2 = ChunkedStream {
        chunks: vec![v2[..3].to_vec(), v2[3..12].to_vec(), v2[12..].to_vec()],
        idx: 0,
        offset: 0,
    };
    let addr = read_haproxy_header(&mut s2)
        .await
        .expect("read v2")
        .expect("decoded v2");
    assert_eq!(addr.to_string(), "203.0.113.44:54321");
    let mut rest = Vec::new();
    s2.read_to_end(&mut rest).await.expect("read rest");
    assert_eq!(rest.as_slice(), trailing_mc);

    // 2. Short v1 "PROXY UNKNOWN\r\n" (15 bytes) coalesced with trailing Minecraft bytes
    let mut v1_short = b"PROXY UNKNOWN\r\n".to_vec();
    v1_short.extend_from_slice(trailing_mc);
    let mut s1 = ChunkedStream {
        chunks: vec![v1_short],
        idx: 0,
        offset: 0,
    };
    let res1 = read_haproxy_header(&mut s1).await.expect("read v1 short");
    assert!(res1.is_none());
    let mut rest1 = Vec::new();
    s1.read_to_end(&mut rest1).await.expect("read rest1");
    assert_eq!(
        rest1.as_slice(),
        trailing_mc,
        "Short PROXY v1 header must not consume trailing Minecraft handshake bytes!"
    );
}

#[tokio::test]
async fn test_gs4_query_respects_map_and_show_plugins_config() {
    use arc_swap::ArcSwap;
    use mc_config::ProxyConfig;
    use mc_proxy_core::query::run_query_server;
    use tokio::net::UdpSocket;

    let mut cfg = ProxyConfig::default();
    cfg.query.map = "lobby_world_custom".to_string();
    cfg.query.show_plugins = false;
    cfg.status.motd = "<gradient:#00d4ff:#00ff88>QueryMotd</gradient>".to_string();

    let arc_cfg = Arc::new(ArcSwap::from_pointee(cfg));
    let sock = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
    let addr = sock.local_addr().expect("addr");
    drop(sock);

    let handle = tokio::spawn(run_query_server(addr, arc_cfg, || 7));
    tokio::time::sleep(Duration::from_millis(50)).await;

    let client = UdpSocket::bind("127.0.0.1:0").await.expect("bind client");
    client.connect(addr).await.expect("connect");

    let sid: i32 = 0x01020304;
    let mut hs = vec![0xFE, 0xFD, 0x09];
    hs.extend_from_slice(&sid.to_be_bytes());
    client.send(&hs).await.expect("send hs");
    let mut buf = [0u8; 1024];
    let n = client.recv(&mut buf).await.expect("recv hs");
    let tok: i32 = String::from_utf8_lossy(&buf[5..n])
        .trim_matches('\0')
        .parse()
        .expect("token");

    let mut req = vec![0xFE, 0xFD, 0x00];
    req.extend_from_slice(&sid.to_be_bytes());
    req.extend_from_slice(&tok.to_be_bytes());
    req.extend_from_slice(&[0, 0, 0, 0]);
    client.send(&req).await.expect("send full");
    let n = client.recv(&mut buf).await.expect("recv full");
    let body = String::from_utf8_lossy(&buf[5..n]);
    assert!(
        body.contains("lobby_world_custom"),
        "Expected custom query map: {body}"
    );
    assert!(
        !body.contains("Thredox"),
        "show_plugins=false must omit Thredox plugin name: {body}"
    );
    assert!(
        !body.contains("<gradient"),
        "MOTD should convert MiniMessage tags cleanly: {body}"
    );

    handle.abort();
}

#[test]
fn test_legacy_title_times_and_clear_actions_1_8_to_1_16_5() {
    use mc_proxy_core::{create_clear_titles_packet, create_title_times_packet};

    // 1.8.9 (proto 47): packet 0x45; SetTimes=2, Hide=3, Reset=4
    let t_47 = create_title_times_packet(10, 40, 10, 47).expect("1.8.9 times");
    assert_eq!(t_47.id(), 0x45);
    assert_eq!(t_47.payload()[0], 2);
    assert_eq!(t_47.payload().len(), 13);

    let c_47_reset = create_clear_titles_packet(true, 47).expect("1.8.9 reset");
    assert_eq!(c_47_reset.id(), 0x45);
    assert_eq!(&c_47_reset.payload()[..], &[4]);

    let c_47_hide = create_clear_titles_packet(false, 47).expect("1.8.9 hide");
    assert_eq!(c_47_hide.id(), 0x45);
    assert_eq!(&c_47_hide.payload()[..], &[3]);

    // 1.12.2 (proto 340): packet 0x48; SetTimes=3, Hide=4, Reset=5
    let t_340 = create_title_times_packet(5, 20, 5, 340).expect("1.12.2 times");
    assert_eq!(t_340.id(), 0x48);
    assert_eq!(t_340.payload()[0], 3);
    assert_eq!(t_340.payload().len(), 13);

    // 1.16.5 (proto 754): packet 0x4F (NOT 0x45 attach_entity); SetTimes=3, Hide=4, Reset=5
    let t_754 = create_title_times_packet(10, 40, 10, 754).expect("1.16.5 times");
    assert_eq!(t_754.id(), 0x4F);
    assert_eq!(t_754.payload()[0], 3);
    assert_eq!(t_754.payload().len(), 13);

    let c_754_reset = create_clear_titles_packet(true, 754).expect("1.16.5 reset");
    assert_eq!(c_754_reset.id(), 0x4F);
    assert_eq!(&c_754_reset.payload()[..], &[5]);

    let c_754_hide = create_clear_titles_packet(false, 754).expect("1.16.5 hide");
    assert_eq!(c_754_hide.id(), 0x4F);
    assert_eq!(&c_754_hide.payload()[..], &[4]);
}

fn build_test_png_rgba(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    use flate2::{write::ZlibEncoder, Compression};
    use std::io::Write;

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    fn push_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], payload: &[u8]) {
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        let mut body = Vec::with_capacity(4 + payload.len());
        body.extend_from_slice(chunk_type);
        body.extend_from_slice(payload);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    }

    let mut png = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
    push_chunk(&mut png, b"IHDR", &ihdr);

    let row_bytes = 1 + (width as usize) * 4;
    let mut row = Vec::with_capacity(row_bytes);
    row.push(0); // filter type 0
    for _ in 0..width {
        row.extend_from_slice(&rgba);
    }
    let mut raw_scanlines = Vec::with_capacity((height as usize) * row_bytes);
    for _ in 0..height {
        raw_scanlines.extend_from_slice(&row);
    }
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(&raw_scanlines).expect("zlib write");
    let compressed = enc.finish().expect("zlib finish");
    push_chunk(&mut png, b"IDAT", &compressed);
    push_chunk(&mut png, b"IEND", &[]);
    png
}

#[tokio::test]
async fn test_offline_mode_generates_deterministic_v3_uuid_ignoring_client_uuid() {
    use arc_swap::ArcSwap;
    use bytes::{BufMut, BytesMut};
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig, ServerConfig};
    use mc_protocol::forwarding::{
        verify_modern_forwarding_data, ForwardedPlayerData, MODERN_FORWARDING_CHANNEL,
    };
    use mc_protocol::{
        offline_player_uuid, write_string, HandshakePacket, LoginPluginRequestPacket,
        LoginPluginResponsePacket, LoginStartPacket, LoginSuccessPacket, MinecraftCodec, NextState,
        RawPacket,
    };
    use mc_proxy_core::{MojangClient, ProxyServer};
    use std::collections::HashMap;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::{oneshot, watch};
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    let proto = 765;
    let secret = b"offline-uuid-test-secret-key";
    let username = "OfflineHero12";
    let expected_uuid = offline_player_uuid(username);
    let spoofed_uuid = Uuid::new_v4();
    assert_ne!(expected_uuid, spoofed_uuid);

    let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
    let backend_addr = backend_listener.local_addr().expect("addr b");
    let (fwd_tx, fwd_rx) = oneshot::channel::<ForwardedPlayerData>();

    tokio::spawn(async move {
        let (sock, _) = backend_listener.accept().await.expect("accept b");
        let mut bf = Framed::new(sock, MinecraftCodec::new());
        let _hs = bf.next().await.expect("hs").expect("pkt");
        let _ls = bf.next().await.expect("ls").expect("pkt");

        // Send Modern Forwarding request to inspect forwarded UUID
        let req = LoginPluginRequestPacket {
            message_id: 7,
            channel: MODERN_FORWARDING_CHANNEL.to_string(),
            data: vec![1],
        };
        bf.send(RawPacket::new(
            LoginPluginRequestPacket::PACKET_ID,
            req.encode(),
        ))
        .await
        .expect("send req");

        let resp_raw = bf.next().await.expect("resp").expect("pkt");
        let resp = LoginPluginResponsePacket::decode(resp_raw.payload().clone()).expect("decode");
        let verified = verify_modern_forwarding_data(secret, &resp.data).expect("verify hmac");
        let _ = fwd_tx.send(verified);

        let ls_resp = LoginSuccessPacket::new(expected_uuid, username.to_string(), vec![]);
        bf.send(RawPacket::new(
            LoginSuccessPacket::PACKET_ID,
            ls_resp.encode_for_protocol(proto),
        ))
        .await
        .expect("send login success");
        let _ack = bf.next().await;
    });

    let mut servers = HashMap::new();
    servers.insert(
        "lobby".to_string(),
        ServerConfig::new(backend_addr.to_string()),
    );
    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
        bind_address: "127.0.0.1:0".to_string(),
        online_mode: false,
        servers,
        routing: RoutingConfig {
            try_servers: vec!["lobby".to_string()],
            ..Default::default()
        },
        forwarding: ForwardingConfig {
            mode: ForwardingMode::Modern,
            secret: String::from_utf8_lossy(secret).to_string(),
            secret_file: None,
        },
        ..Default::default()
    }));

    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let mojang = Arc::new(MojangClient::default());
    let listener = ProxyServer::create_listener("127.0.0.1:0".parse().expect("addr"), &cfg.load())
        .expect("listener");
    let proxy_addr = listener.local_addr().expect("proxy addr");
    let proxy = ProxyServer::new_in_dir(
        cfg,
        router,
        registry,
        mojang,
        std::env::temp_dir().join("thredox-test-sandbox"),
    )
    .expect("proxy");
    let (sd_tx, sd_rx) = watch::channel(false);
    tokio::spawn(async move {
        let _ = proxy.run(listener, sd_rx).await;
    });

    let c_stream = TcpStream::connect(proxy_addr).await.expect("connect");
    let mut cf = Framed::new(c_stream, MinecraftCodec::new());
    cf.send(RawPacket::new(
        HandshakePacket::PACKET_ID,
        HandshakePacket {
            protocol_version: proto,
            server_address: "127.0.0.1".to_string(),
            server_port: proxy_addr.port(),
            next_state: NextState::Login,
        }
        .encode(),
    ))
    .await
    .expect("hs");

    // Client sends explicit spoofed UUID on >= 1.19.3 LoginStart
    let mut ls_buf = BytesMut::new();
    write_string(&mut ls_buf, username);
    ls_buf.put_slice(spoofed_uuid.as_bytes());
    cf.send(RawPacket::new(LoginStartPacket::PACKET_ID, ls_buf.freeze()))
        .await
        .expect("ls");

    let pkt1 = timeout(Duration::from_secs(3), cf.next())
        .await
        .expect("t_ls")
        .expect("s_ls")
        .expect("pkt");
    let login_pkt = if pkt1.id() == 0x03 {
        let comp = mc_protocol::SetCompressionPacket::decode(pkt1.payload().clone()).expect("comp");
        cf.codec_mut().set_compression(Some(comp.threshold));
        timeout(Duration::from_secs(3), cf.next())
            .await
            .expect("t_ls2")
            .expect("s_ls2")
            .expect("pkt2")
    } else {
        pkt1
    };
    assert_eq!(login_pkt.id(), LoginSuccessPacket::PACKET_ID);
    let success = LoginSuccessPacket::decode(login_pkt.payload().clone()).expect("decode success");
    assert_eq!(
        success.uuid, expected_uuid,
        "Client LoginSuccess UUID must be deterministic MD5-v3 UUID, ignoring spoofed client UUID!"
    );

    let forwarded = timeout(Duration::from_secs(2), fwd_rx)
        .await
        .expect("t_fwd")
        .expect("recv fwd");
    assert_eq!(
        forwarded.profile.id, expected_uuid,
        "Backend forwarded UUID must also be deterministic MD5-v3 UUID!"
    );

    let _ = sd_tx.send(true);
}

#[tokio::test]
async fn test_online_mode_encryption_request_wire_format_1_20_4_vs_1_20_5() {
    use arc_swap::ArcSwap;
    use futures_util::{SinkExt, StreamExt};
    use mc_config::ProxyConfig;
    use mc_protocol::{
        EncryptionRequestPacket, HandshakePacket, LoginStartPacket, MinecraftCodec, NextState,
        RawPacket,
    };
    use mc_proxy_core::{MojangClient, ProxyServer};
    use tokio::net::TcpStream;
    use tokio::sync::watch;
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    // 1. Direct codec check: 1.20.4 (765) omits trailing should_authenticate; 1.20.5 (766) includes it
    let sample_req = EncryptionRequestPacket {
        server_id: String::new(),
        public_key: vec![1, 2, 3, 4],
        verify_token: vec![5, 6, 7, 8],
        should_authenticate: true,
    };
    let wire_765 = sample_req.encode_for_protocol(765);
    let wire_766 = sample_req.encode_for_protocol(766);
    assert_eq!(wire_766.len(), wire_765.len() + 1);
    assert_eq!(wire_766.last(), Some(&1));

    // 2. Live online-mode ProxyServer check across 765 (1.20.4) vs 766 (1.20.5)
    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
        bind_address: "127.0.0.1:0".to_string(),
        online_mode: true,
        ..Default::default()
    }));
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let mojang = Arc::new(MojangClient::default());
    let listener = ProxyServer::create_listener("127.0.0.1:0".parse().expect("addr"), &cfg.load())
        .expect("listener");
    let proxy_addr = listener.local_addr().expect("proxy addr");
    let proxy = ProxyServer::new_in_dir(
        cfg,
        router,
        registry,
        mojang,
        std::env::temp_dir().join("thredox-test-sandbox"),
    )
    .expect("proxy");
    let (sd_tx, sd_rx) = watch::channel(false);
    tokio::spawn(async move {
        let _ = proxy.run(listener, sd_rx).await;
    });

    for (proto, expect_auth_byte) in [(765_i32, false), (766_i32, true)] {
        let stream = TcpStream::connect(proxy_addr).await.expect("connect");
        let mut cf = Framed::new(stream, MinecraftCodec::new());
        cf.send(RawPacket::new(
            HandshakePacket::PACKET_ID,
            HandshakePacket {
                protocol_version: proto,
                server_address: "127.0.0.1".to_string(),
                server_port: proxy_addr.port(),
                next_state: NextState::Login,
            }
            .encode(),
        ))
        .await
        .expect("hs");
        cf.send(RawPacket::new(
            LoginStartPacket::PACKET_ID,
            LoginStartPacket {
                username: format!("OnlineUser_{proto}"),
                player_uuid: Some(Uuid::new_v4()),
                player_key: None,
            }
            .encode(),
        ))
        .await
        .expect("ls");

        let enc_pkt = timeout(Duration::from_secs(2), cf.next())
            .await
            .expect("t_enc")
            .expect("s_enc")
            .expect("enc");
        assert_eq!(enc_pkt.id(), EncryptionRequestPacket::PACKET_ID);
        let payload = enc_pkt.payload().clone();
        let decoded = EncryptionRequestPacket::decode(payload.clone()).expect("decode enc req");
        assert_eq!(
            payload,
            decoded.encode_for_protocol(proto),
            "Raw wire EncryptionRequest for proto {proto} must match exact protocol encoding"
        );
        if expect_auth_byte {
            assert!(decoded.should_authenticate);
            assert_eq!(payload.last(), Some(&1));
            assert_eq!(payload.len(), decoded.encode_for_protocol(765).len() + 1);
        } else {
            assert_eq!(payload.len() + 1, decoded.encode_for_protocol(766).len());
        }
    }

    let _ = sd_tx.send(true);
}

#[tokio::test]
async fn test_accepts_transfers_blocks_or_allows_next_state_3() {
    use arc_swap::ArcSwap;
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig, ServerConfig};
    use mc_protocol::{
        extract_text_from_json, offline_player_uuid, ConnectionState, HandshakePacket,
        LoginStartPacket, LoginSuccessPacket, MinecraftCodec, NextState, PacketRegistry, RawPacket,
    };
    use mc_proxy_core::{MojangClient, ProxyEvent, ProxyServer};
    use std::collections::HashMap;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::{oneshot, watch};
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    let proto = 766; // 1.20.5+ Transfer protocol

    // Part A: accepts_transfers = false MUST reject NextState::Transfer (3)
    {
        let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
            bind_address: "127.0.0.1:0".to_string(),
            online_mode: false,
            accepts_transfers: false,
            ..Default::default()
        }));
        let router = Arc::new(Router::new(cfg.clone()));
        let registry = Arc::new(SessionRegistry::new());
        let mojang = Arc::new(MojangClient::default());
        let listener = ProxyServer::create_listener("127.0.0.1:0".parse().expect("a"), &cfg.load())
            .expect("listener");
        let proxy_addr = listener.local_addr().expect("addr");
        let proxy = ProxyServer::new_in_dir(
            cfg,
            router,
            registry,
            mojang,
            std::env::temp_dir().join("thredox-test-sandbox"),
        )
        .expect("proxy");
        let expected_kick = proxy.i18n().tr(None, "error.transfers-disabled", &[]);
        let (sd_tx, sd_rx) = watch::channel(false);
        tokio::spawn(async move {
            let _ = proxy.run(listener, sd_rx).await;
        });

        let stream = TcpStream::connect(proxy_addr).await.expect("connect");
        let mut cf = Framed::new(stream, MinecraftCodec::new());
        cf.send(RawPacket::new(
            HandshakePacket::PACKET_ID,
            HandshakePacket {
                protocol_version: proto,
                server_address: "127.0.0.1".to_string(),
                server_port: proxy_addr.port(),
                next_state: NextState::Transfer,
            }
            .encode(),
        ))
        .await
        .expect("send transfer hs");

        let disc = timeout(Duration::from_secs(2), cf.next())
            .await
            .expect("t_disc")
            .expect("s_disc")
            .expect("disc");
        assert_eq!(
            disc.id(),
            PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Login, proto)
        );
        let mut s = &disc.payload()[..];
        let json_str = mc_protocol::read_string(&mut s, 32767).expect("read reason");
        assert_eq!(extract_text_from_json(&json_str), expected_kick);
        let _ = sd_tx.send(true);
    }

    // Part B: accepts_transfers = true MUST allow NextState::Transfer and mark is_transferred = true
    {
        let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
        let backend_addr = backend_listener.local_addr().expect("addr b");
        let expected_uuid = offline_player_uuid("TransferPlayer");

        tokio::spawn(async move {
            let (sock, _) = backend_listener.accept().await.expect("accept b");
            let mut bf = Framed::new(sock, MinecraftCodec::new());
            let _hs = bf.next().await;
            let _ls = bf.next().await;
            let ls_resp =
                LoginSuccessPacket::new(expected_uuid, "TransferPlayer".to_string(), vec![]);
            bf.send(RawPacket::new(
                LoginSuccessPacket::PACKET_ID,
                ls_resp.encode_for_protocol(proto),
            ))
            .await
            .expect("send ls");
            let _ack = bf.next().await;
        });

        let mut servers = HashMap::new();
        servers.insert(
            "lobby".to_string(),
            ServerConfig::new(backend_addr.to_string()),
        );
        let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
            bind_address: "127.0.0.1:0".to_string(),
            online_mode: false,
            accepts_transfers: true,
            servers,
            routing: RoutingConfig {
                try_servers: vec!["lobby".to_string()],
                ..Default::default()
            },
            forwarding: ForwardingConfig {
                mode: ForwardingMode::None,
                secret: "sec".to_string(),
                secret_file: None,
            },
            ..Default::default()
        }));
        let router = Arc::new(Router::new(cfg.clone()));
        let registry = Arc::new(SessionRegistry::new());
        let mojang = Arc::new(MojangClient::default());
        let listener = ProxyServer::create_listener("127.0.0.1:0".parse().expect("a"), &cfg.load())
            .expect("listener");
        let proxy_addr = listener.local_addr().expect("addr");
        let proxy = ProxyServer::new_in_dir(
            cfg,
            router,
            registry,
            mojang,
            std::env::temp_dir().join("thredox-test-sandbox"),
        )
        .expect("proxy");

        let (tr_tx, tr_rx) = oneshot::channel::<bool>();
        let tr_tx = Arc::new(std::sync::Mutex::new(Some(tr_tx)));
        proxy
            .event_bus()
            .register(0, move |ev| {
                let tx_slot = tr_tx.clone();
                Box::pin(async move {
                    if let ProxyEvent::Login { is_transferred, .. } = ev {
                        if let Some(tx) = tx_slot.lock().expect("lock").take() {
                            let _ = tx.send(*is_transferred);
                        }
                    }
                })
            })
            .await;

        let (sd_tx, sd_rx) = watch::channel(false);
        tokio::spawn(async move {
            let _ = proxy.run(listener, sd_rx).await;
        });

        let stream = TcpStream::connect(proxy_addr).await.expect("connect");
        let mut cf = Framed::new(stream, MinecraftCodec::new());
        cf.send(RawPacket::new(
            HandshakePacket::PACKET_ID,
            HandshakePacket {
                protocol_version: proto,
                server_address: "127.0.0.1".to_string(),
                server_port: proxy_addr.port(),
                next_state: NextState::Transfer,
            }
            .encode(),
        ))
        .await
        .expect("send hs");
        cf.send(RawPacket::new(
            LoginStartPacket::PACKET_ID,
            LoginStartPacket {
                username: "TransferPlayer".to_string(),
                player_uuid: None,
                player_key: None,
            }
            .encode(),
        ))
        .await
        .expect("send ls");

        let pkt = timeout(Duration::from_secs(3), cf.next())
            .await
            .expect("t_ls")
            .expect("s_ls")
            .expect("pkt");
        let ls_pkt = if pkt.id() == 0x03 {
            let comp = mc_protocol::SetCompressionPacket::decode(pkt.payload().clone()).expect("c");
            cf.codec_mut().set_compression(Some(comp.threshold));
            timeout(Duration::from_secs(3), cf.next())
                .await
                .expect("t_ls2")
                .expect("s_ls2")
                .expect("pkt2")
        } else {
            pkt
        };
        assert_eq!(ls_pkt.id(), LoginSuccessPacket::PACKET_ID);
        assert!(
            timeout(Duration::from_secs(2), tr_rx)
                .await
                .expect("t_tr")
                .expect("recv"),
            "NextState::Transfer accepted login must propagate is_transferred = true"
        );
        let _ = sd_tx.send(true);
    }
}

#[tokio::test]
async fn test_server_icon_validates_64x64_png_and_refreshes_on_reload() {
    use base64::Engine;
    use bytes::Bytes;
    use futures_util::{SinkExt, StreamExt};
    use mc_config::ConfigManager;
    use mc_protocol::{
        HandshakePacket, MinecraftCodec, NextState, RawPacket, StatusResponsePacket,
    };
    use mc_proxy_core::{
        reload_config_with_icon, validate_server_icon_png, MojangClient, ProxyServer,
    };
    use tokio::net::TcpStream;
    use tokio::sync::watch;
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    let png_64_a = build_test_png_rgba(64, 64, [0x10, 0x80, 0xF0, 0xFF]);
    let png_64_b = build_test_png_rgba(64, 64, [0xF0, 0x20, 0x40, 0xFF]);
    let png_32 = build_test_png_rgba(32, 32, [0xFF, 0xFF, 0xFF, 0xFF]);

    assert_eq!(validate_server_icon_png(&png_64_a), Ok((64, 64)));
    assert!(validate_server_icon_png(&png_32).is_err());
    assert!(validate_server_icon_png(b"not-a-png").is_err());

    let temp_dir = tempfile::tempdir().expect("tempdir");
    let toml_path = temp_dir.path().join("proxy.toml");
    std::fs::write(
        &toml_path,
        mc_config::default_proxy_toml_template()
            .replace("bind = \"0.0.0.0:25565\"", "bind = \"127.0.0.1:0\""),
    )
    .expect("write proxy.toml");
    std::fs::write(temp_dir.path().join("forwarding.secret"), "test-secret")
        .expect("write forwarding.secret");
    std::fs::write(temp_dir.path().join("server-icon.png"), &png_64_a).expect("write icon A");

    let cm = Arc::new(ConfigManager::load_from_file(&toml_path).expect("load cm"));
    let cfg = cm.arc_swap();
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let mojang = Arc::new(MojangClient::default());
    let listener = ProxyServer::create_listener("127.0.0.1:0".parse().expect("a"), &cfg.load())
        .expect("listener");
    let proxy_addr = listener.local_addr().expect("addr");
    let proxy =
        ProxyServer::new_in_dir(cfg, router, registry, mojang, temp_dir.path().to_path_buf())
            .expect("proxy")
            .with_config_manager(cm.clone());

    let (sd_tx, sd_rx) = watch::channel(false);
    tokio::spawn(async move {
        let _ = proxy.run(listener, sd_rx).await;
    });

    async fn fetch_favicon(addr: std::net::SocketAddr) -> serde_json::Value {
        let stream = TcpStream::connect(addr).await.expect("connect");
        let mut cf = Framed::new(stream, MinecraftCodec::new());
        cf.send(RawPacket::new(
            HandshakePacket::PACKET_ID,
            HandshakePacket {
                protocol_version: 765,
                server_address: "127.0.0.1".to_string(),
                server_port: addr.port(),
                next_state: NextState::Status,
            }
            .encode(),
        ))
        .await
        .expect("hs");
        cf.send(RawPacket::new(0x00, Bytes::new()))
            .await
            .expect("status req");
        let resp = timeout(Duration::from_secs(2), cf.next())
            .await
            .expect("t_st")
            .expect("s_st")
            .expect("st");
        let decoded = StatusResponsePacket::decode(resp.payload().clone()).expect("decode status");
        let val: serde_json::Value =
            serde_json::from_str(&decoded.json_response).expect("parse json");
        val["favicon"].clone()
    }

    let expected_a = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&png_64_a)
    );
    let expected_b = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&png_64_b)
    );

    // 1. Initial boot loads validated 64x64 PNG A into live StatusJsonCache
    assert_eq!(
        fetch_favicon(proxy_addr).await,
        serde_json::json!(expected_a)
    );

    // 2. Replacing server-icon.png with 32x32 + hot-reloading rejects invalid icon (favicon becomes null)
    std::fs::write(temp_dir.path().join("server-icon.png"), &png_32).expect("write 32x32");
    reload_config_with_icon(&cm, temp_dir.path()).expect("reload invalid");
    assert_eq!(fetch_favicon(proxy_addr).await, serde_json::Value::Null);

    // 3. Replacing server-icon.png with valid 64x64 PNG B + hot-reloading refreshes live StatusJsonCache
    std::fs::write(temp_dir.path().join("server-icon.png"), &png_64_b).expect("write icon B");
    reload_config_with_icon(&cm, temp_dir.path()).expect("reload valid B");
    assert_eq!(
        fetch_favicon(proxy_addr).await,
        serde_json::json!(expected_b)
    );

    let _ = sd_tx.send(true);
}

#[tokio::test]
async fn test_login_ratelimit_ms_enforces_cooldown() {
    use arc_swap::ArcSwap;
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{ProxyConfig, SecurityConfig};
    use mc_protocol::{
        extract_text_from_json, ConnectionState, HandshakePacket, LoginStartPacket, MinecraftCodec,
        NextState, PacketRegistry, RawPacket,
    };
    use mc_proxy_core::{MojangClient, ProxyServer};
    use mc_security::LoginRateLimiter;
    use tokio::net::TcpStream;
    use tokio::sync::watch;
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    // 1. Unit check on LoginRateLimiter cooldown behavior
    let limiter = LoginRateLimiter::new();
    let ip_a: std::net::IpAddr = "10.0.0.1".parse().expect("ip");
    let ip_b: std::net::IpAddr = "10.0.0.2".parse().expect("ip");
    assert!(limiter
        .check_and_record(ip_a, Duration::from_millis(80))
        .is_ok());
    assert!(limiter
        .check_and_record(ip_a, Duration::from_millis(80))
        .is_err());
    assert!(limiter
        .check_and_record(ip_b, Duration::from_millis(80))
        .is_ok());
    tokio::time::sleep(Duration::from_millis(90)).await;
    assert!(limiter
        .check_and_record(ip_a, Duration::from_millis(80))
        .is_ok());

    // 2. Live ProxyServer enforcement returning i18n error.logging-in-too-fast
    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
        bind_address: "127.0.0.1:0".to_string(),
        online_mode: false,
        security: SecurityConfig {
            login_ratelimit_ms: 5000,
            ..Default::default()
        },
        ..Default::default()
    }));
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let mojang = Arc::new(MojangClient::default());
    let listener = ProxyServer::create_listener("127.0.0.1:0".parse().expect("a"), &cfg.load())
        .expect("listener");
    let proxy_addr = listener.local_addr().expect("addr");
    let proxy = ProxyServer::new_in_dir(
        cfg,
        router,
        registry,
        mojang,
        std::env::temp_dir().join("thredox-test-sandbox"),
    )
    .expect("proxy");
    let expected_msg = proxy.i18n().tr(None, "error.logging-in-too-fast", &[]);
    let (sd_tx, sd_rx) = watch::channel(false);
    tokio::spawn(async move {
        let _ = proxy.run(listener, sd_rx).await;
    });

    // 1st Login attempt records IP cooldown timestamp (will then fail backend lookup since none configured)
    let s1 = TcpStream::connect(proxy_addr).await.expect("c1");
    let mut cf1 = Framed::new(s1, MinecraftCodec::new());
    cf1.send(RawPacket::new(
        HandshakePacket::PACKET_ID,
        HandshakePacket {
            protocol_version: 765,
            server_address: "127.0.0.1".to_string(),
            server_port: proxy_addr.port(),
            next_state: NextState::Login,
        }
        .encode(),
    ))
    .await
    .expect("hs1");
    cf1.send(RawPacket::new(
        LoginStartPacket::PACKET_ID,
        LoginStartPacket {
            username: "FirstLogin".to_string(),
            player_uuid: None,
            player_key: None,
        }
        .encode(),
    ))
    .await
    .expect("ls1");
    let _ = timeout(Duration::from_secs(2), cf1.next()).await;

    // 2nd immediate Login attempt from same IP MUST be kicked with i18n error.logging-in-too-fast
    let s2 = TcpStream::connect(proxy_addr).await.expect("c2");
    let mut cf2 = Framed::new(s2, MinecraftCodec::new());
    cf2.send(RawPacket::new(
        HandshakePacket::PACKET_ID,
        HandshakePacket {
            protocol_version: 765,
            server_address: "127.0.0.1".to_string(),
            server_port: proxy_addr.port(),
            next_state: NextState::Login,
        }
        .encode(),
    ))
    .await
    .expect("hs2");
    cf2.send(RawPacket::new(
        LoginStartPacket::PACKET_ID,
        LoginStartPacket {
            username: "SecondLogin".to_string(),
            player_uuid: None,
            player_key: None,
        }
        .encode(),
    ))
    .await
    .expect("ls2");

    let kick_pkt = timeout(Duration::from_secs(2), cf2.next())
        .await
        .expect("t_kick")
        .expect("s_kick")
        .expect("kick");
    assert_eq!(
        kick_pkt.id(),
        PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Login, 765)
    );
    let mut k_slice = &kick_pkt.payload()[..];
    let reason_json = mc_protocol::read_string(&mut k_slice, 32767).expect("read json");
    assert_eq!(extract_text_from_json(&reason_json), expected_msg);

    let _ = sd_tx.send(true);
}

#[test]
fn test_modern_forwarding_v2_v3_player_key_roundtrip() {
    use mc_protocol::forwarding::{
        create_modern_forwarding_data_ext, verify_modern_forwarding_data, PlayerProfile,
    };
    use mc_protocol::PlayerKey;

    let secret = b"forwarding-v2-v3-secret";
    let holder = Uuid::new_v4();
    let profile = PlayerProfile {
        id: holder,
        name: "SignedChatter".to_string(),
        properties: vec![],
    };
    let key = PlayerKey {
        expiry_epoch_ms: 1_900_000_000_000,
        public_key: vec![0x30, 0x82, 0x01, 0x22],
        signature: vec![0xAA, 0xBB, 0xCC, 0xDD],
    };

    // Version 2 (1.19): key + expiry + sig, no signer UUID
    let fwd_v2 = create_modern_forwarding_data_ext(
        secret,
        "127.0.0.1",
        &profile,
        2,
        Some(&key.to_forwarded_key(None)),
    )
    .expect("encode v2");
    let dec_v2 = verify_modern_forwarding_data(secret, &fwd_v2).expect("verify v2");
    let k2 = dec_v2.player_key.expect("player_key v2");
    assert_eq!(k2.expires_at, 1_900_000_000_000);
    assert_eq!(k2.public_key, vec![0x30, 0x82, 0x01, 0x22]);
    assert_eq!(k2.key_signature, vec![0xAA, 0xBB, 0xCC, 0xDD]);
    assert_eq!(k2.signature_holder, None);

    // Version 3 (1.19.1-1.19.2): includes signer holder UUID
    let fwd_v3 = create_modern_forwarding_data_ext(
        secret,
        "127.0.0.1",
        &profile,
        3,
        Some(&key.to_forwarded_key(Some(holder))),
    )
    .expect("encode v3");
    let dec_v3 = verify_modern_forwarding_data(secret, &fwd_v3).expect("verify v3");
    let k3 = dec_v3.player_key.expect("player_key v3");
    assert_eq!(k3.signature_holder, Some(holder));
    assert_eq!(k3.public_key, vec![0x30, 0x82, 0x01, 0x22]);
}

#[tokio::test]
async fn test_haproxy_slowloris_timeout_and_real_ip_rate_limit_order() {
    use arc_swap::ArcSwap;
    use bytes::Bytes;
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{ProxyConfig, SecurityConfig};
    use mc_protocol::{
        HandshakePacket, MinecraftCodec, NextState, RawPacket, StatusResponsePacket,
    };
    use mc_proxy_core::{MojangClient, ProxyServer, Router, SessionRegistry};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::sync::watch;
    use tokio::time::timeout;
    use tokio_util::codec::{Framed, FramedParts};

    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
        bind_address: "127.0.0.1:0".to_string(),
        haproxy_protocol: true,
        security: SecurityConfig {
            max_connections_per_ip: 2,
            rate_limit_per_second: 1,
            rate_limit_burst: 1,
            handshake_timeout_secs: 1,
            ..Default::default()
        },
        ..Default::default()
    }));
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let mojang = Arc::new(MojangClient::default());
    let listener = ProxyServer::create_listener("127.0.0.1:0".parse().expect("addr"), &cfg.load())
        .expect("listener");
    let proxy_addr = listener.local_addr().expect("addr");
    let proxy = ProxyServer::new_in_dir(
        cfg,
        router,
        registry,
        mojang,
        std::env::temp_dir().join("thredox-haproxy-test"),
    )
    .expect("proxy")
    .with_haproxy_handshake_limit(2);

    let (sd_tx, sd_rx) = watch::channel(false);
    tokio::spawn(async move {
        let _ = proxy.run(listener, sd_rx).await;
    });

    // (a) Slowloris 1-byte stalled HAProxy client MUST be closed on handshake_timeout_secs (1s),
    // and the global HAProxy handshake semaphore (limit=2) drops a 3rd concurrent stalled reader.
    let mut slow1 = TcpStream::connect(proxy_addr).await.expect("connect slow1");
    slow1.write_all(b"P").await.expect("write 1 byte 1");
    let mut slow2 = TcpStream::connect(proxy_addr).await.expect("connect slow2");
    slow2.write_all(b"P").await.expect("write 1 byte 2");
    tokio::time::sleep(Duration::from_millis(50)).await;

    // 3rd concurrent HAProxy reader exceeds global handshake semaphore (2) and is dropped immediately
    let mut slow3 = TcpStream::connect(proxy_addr).await.expect("connect slow3");
    let mut buf = [0u8; 16];
    let rejected_res = timeout(Duration::from_millis(400), slow3.read(&mut buf))
        .await
        .expect("3rd pre-HAProxy connection must be dropped immediately by global handshake quota");
    assert_eq!(rejected_res.unwrap_or(0), 0);

    let slow_res1 = timeout(Duration::from_secs(3), slow1.read(&mut buf))
        .await
        .expect("Slowloris socket 1 must time out and close");
    let slow_res2 = timeout(Duration::from_secs(3), slow2.read(&mut buf))
        .await
        .expect("Slowloris socket 2 must time out and close");
    assert_eq!(slow_res1.expect("eof read 1"), 0);
    assert_eq!(slow_res2.expect("eof read 2"), 0);

    // (b) Malformed non-HAProxy header MUST be closed promptly without hanging
    let mut bad = TcpStream::connect(proxy_addr).await.expect("connect bad");
    bad.write_all(b"NOT_A_PROXY_HEADER\r\n")
        .await
        .expect("write bad");
    let bad_res = timeout(Duration::from_secs(2), bad.read(&mut buf))
        .await
        .expect("malformed header must close");
    assert_eq!(bad_res.unwrap_or(0), 0);

    // (c) Valid HAProxy v1 and v2 headers preserve distinct real IPs through IpRateLimiter
    async fn send_status_with_haproxy_prefix(
        proxy_addr: std::net::SocketAddr,
        prefix: &[u8],
    ) -> Result<(), ()> {
        let mut s = TcpStream::connect(proxy_addr).await.map_err(|_| ())?;
        s.write_all(prefix).await.map_err(|_| ())?;
        let mut framed = Framed::from_parts(FramedParts::new(s, MinecraftCodec::new()));
        let hs = HandshakePacket {
            protocol_version: 765,
            server_address: "127.0.0.1".to_string(),
            server_port: proxy_addr.port(),
            next_state: NextState::Status,
        };
        framed
            .send(RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()))
            .await
            .map_err(|_| ())?;
        framed
            .send(RawPacket::new(0x00, Bytes::new()))
            .await
            .map_err(|_| ())?;
        match timeout(Duration::from_secs(2), framed.next()).await {
            Ok(Some(Ok(pkt))) if pkt.id() == StatusResponsePacket::PACKET_ID => Ok(()),
            _ => Err(()),
        }
    }

    // 1. HAProxy v1 for real IP 198.51.100.10 -> succeeds
    send_status_with_haproxy_prefix(
        proxy_addr,
        b"PROXY TCP4 198.51.100.10 127.0.0.1 40001 25565\r\n",
    )
    .await
    .expect("v1 real IP 198.51.100.10 must pass rate limiter");

    // 2. Immediate HAProxy v2 for DIFFERENT real IP 203.0.113.20 -> ALSO succeeds (burst=1 not exhausted by peer 127.0.0.1!)
    let v2_hdr = vec![
        0x0D, 0x0A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A, 0x51, 0x55, 0x49, 0x54, 0x0A, 0x21, 0x11, 0x00,
        0x0C, 203, 0, 113, 20, 127, 0, 0, 1, 0x9C, 0x42, 0x63, 0xDD,
    ];
    send_status_with_haproxy_prefix(proxy_addr, &v2_hdr)
        .await
        .expect("v2 real IP 203.0.113.20 must pass independent rate limit bucket");

    // 3. Immediate repeat for 198.51.100.10 -> MUST be rate-limited (burst=1 exhausted on real IP)
    let repeat_res = send_status_with_haproxy_prefix(
        proxy_addr,
        b"PROXY TCP4 198.51.100.10 127.0.0.1 40003 25565\r\n",
    )
    .await;
    assert!(
        repeat_res.is_err(),
        "repeated request for same real IP 198.51.100.10 must be rate-limited"
    );

    let _ = sd_tx.send(true);
}

#[test]
fn test_rsa_sha256_encryption_response_verifier_with_real_keypair() {
    use mc_protocol::RsaKeyManager;
    use mc_security::verify_encryption_response_signature;

    let rsa = RsaKeyManager::generate().expect("generate rsa");
    let verify_token = [0x11u8, 0x22, 0x33, 0x44];
    let salt: i64 = 0x0102_0304_0506_0708;

    let mut data = Vec::with_capacity(12);
    data.extend_from_slice(&verify_token);
    data.extend_from_slice(&salt.to_be_bytes());
    let sig = rsa.sign_pkcs1v15_sha256(&data).expect("sign");

    assert!(
        verify_encryption_response_signature(rsa.public_key_der(), &verify_token, salt, &sig)
            .is_ok()
    );

    assert!(verify_encryption_response_signature(
        rsa.public_key_der(),
        &verify_token,
        salt + 1,
        &sig
    )
    .is_err());

    let mut bad_sig = sig;
    bad_sig[0] ^= 0xFF;
    assert!(verify_encryption_response_signature(
        rsa.public_key_der(),
        &verify_token,
        salt,
        &bad_sig
    )
    .is_err());
}

#[tokio::test]
async fn test_gs4_udp_query_challenge_token_cross_ip_and_dynamic_data() {
    use arc_swap::ArcSwap;
    use mc_config::ProxyConfig;
    use mc_protocol::ProtocolVersion;
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::plugin::{PluginManager, ThredoxPlugin};
    use mc_proxy_core::query::{
        handle_query_datagram, run_query_server_with_context, QueryChallengeStore,
        QueryRuntimeContext,
    };
    use mc_proxy_core::registry::{PlayerInfo, SessionRegistry};
    use mc_proxy_core::scheduler::Scheduler;
    use std::net::{IpAddr, Ipv4Addr};
    use std::time::Instant;
    use tokio::net::UdpSocket;
    use tokio::time::timeout;

    struct DummyPlugin(&'static str, &'static str);
    impl ThredoxPlugin for DummyPlugin {
        fn name(&self) -> &str {
            self.0
        }
        fn version(&self) -> &str {
            self.1
        }
    }

    let registry = Arc::new(SessionRegistry::new());
    registry.register(PlayerInfo {
        uuid: Uuid::new_v4(),
        username: "Alice".to_string(),
        current_server: "lobby".to_string(),
        client_addr: "127.0.0.1:41001".parse().expect("addr"),
        ping_ms: 12,
    });
    registry.register(PlayerInfo {
        uuid: Uuid::new_v4(),
        username: "Bob".to_string(),
        current_server: "survival".to_string(),
        client_addr: "127.0.0.1:41002".parse().expect("addr"),
        ping_ms: 25,
    });

    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());
    let plugin_manager = Arc::new(PluginManager::new(event_bus, scheduler));
    plugin_manager.register_plugin(Box::new(DummyPlugin("PluginOne", "1.2.3")));
    plugin_manager.register_plugin(Box::new(DummyPlugin("PluginTwo", "0.9.0")));

    let mut cfg = ProxyConfig {
        bind_address: "127.0.0.1:25568".to_string(),
        ..Default::default()
    };
    cfg.status.motd = "<green>LiveNet</green>".to_string();
    cfg.status.max_players = 500;
    cfg.query.show_plugins = true;

    let ctx = QueryRuntimeContext::new(registry, plugin_manager);

    // 1. Cross-IP token rejection and TTL expiry checks via handle_query_datagram
    let ip_a = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 10));
    let ip_b = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 20));
    let mut store = QueryChallengeStore::default();
    let now = Instant::now();
    let hs_req = [0xFE, 0xFD, 0x09, 0, 0, 0, 1];
    let hs_resp = handle_query_datagram(
        &hs_req,
        ip_a,
        "127.0.0.1:25577".parse().expect("addr"),
        &cfg,
        &ctx,
        &mut store,
        now,
    )
    .expect("hs resp");
    let token_a: i32 = String::from_utf8_lossy(&hs_resp[5..])
        .trim_matches('\0')
        .parse()
        .expect("token");
    assert!(token_a > 0);

    let mut stat_with_a = vec![0xFE, 0xFD, 0x00, 0, 0, 0, 1];
    stat_with_a.extend_from_slice(&token_a.to_be_bytes());
    stat_with_a.extend_from_slice(&[0, 0, 0, 0]);
    assert!(
        handle_query_datagram(
            &stat_with_a,
            ip_b,
            "127.0.0.1:25577".parse().expect("addr"),
            &cfg,
            &ctx,
            &mut store,
            now
        )
        .is_none(),
        "Token from IP A must be rejected when presented by IP B"
    );
    assert!(
        handle_query_datagram(
            &stat_with_a,
            ip_a,
            "127.0.0.1:25577".parse().expect("addr"),
            &cfg,
            &ctx,
            &mut store,
            now + Duration::from_secs(31)
        )
        .is_none(),
        "Expired challenge token must be dropped"
    );

    // 2. Live UDP socket tests
    let arc_cfg = Arc::new(ArcSwap::from_pointee(cfg.clone()));
    let sock = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
    let addr = sock.local_addr().expect("addr");
    drop(sock);

    let handle = tokio::spawn(run_query_server_with_context(addr, arc_cfg.clone(), ctx));
    tokio::time::sleep(Duration::from_millis(50)).await;

    let client = UdpSocket::bind("127.0.0.1:0").await.expect("bind client");
    client.connect(addr).await.expect("connect");

    // (a) Invalid forged token returns NO reply (silent drop)
    let mut forged = vec![0xFE, 0xFD, 0x00, 0, 0, 0, 7];
    forged.extend_from_slice(&999_999i32.to_be_bytes());
    forged.extend_from_slice(&[0, 0, 0, 0]);
    client.send(&forged).await.expect("send forged");
    let mut buf = [0u8; 2048];
    assert!(
        timeout(Duration::from_millis(120), client.recv(&mut buf))
            .await
            .is_err(),
        "Forged GS4 token must be silently dropped"
    );

    // (b) Handshake -> valid token
    client
        .send(&[0xFE, 0xFD, 0x09, 0, 0, 0, 9])
        .await
        .expect("send hs");
    let n = timeout(Duration::from_secs(1), client.recv(&mut buf))
        .await
        .expect("t")
        .expect("hs");
    let tok: i32 = String::from_utf8_lossy(&buf[5..n])
        .trim_matches('\0')
        .parse()
        .expect("tok");

    // (c) Basic Stat with real hostport + live numplayers
    let mut basic_req = vec![0xFE, 0xFD, 0x00, 0, 0, 0, 9];
    basic_req.extend_from_slice(&tok.to_be_bytes());
    client.send(&basic_req).await.expect("send basic");
    let n = timeout(Duration::from_secs(1), client.recv(&mut buf))
        .await
        .expect("tb")
        .expect("basic");
    let basic_body = String::from_utf8_lossy(&buf[5..n]);
    assert!(basic_body.contains("LiveNet\0SMP\0"));
    assert!(basic_body.contains("\x002\x00500\0"));
    assert!(buf[5..n].windows(2).any(|w| w == 25568u16.to_le_bytes()));

    // (d) Full Stat with live players, version, plugins
    let mut full_req = vec![0xFE, 0xFD, 0x00, 0, 0, 0, 9];
    full_req.extend_from_slice(&tok.to_be_bytes());
    full_req.extend_from_slice(&[0, 0, 0, 0]);
    client.send(&full_req).await.expect("send full");
    let n = timeout(Duration::from_secs(1), client.recv(&mut buf))
        .await
        .expect("tf")
        .expect("full");
    let full_body = String::from_utf8_lossy(&buf[5..n]);
    assert!(full_body.contains("hostname\0LiveNet\0"));
    assert!(full_body.contains(&format!(
        "version\0{}\0",
        ProtocolVersion::SUPPORTED_VERSION_STRING
    )));
    assert!(full_body.contains("numplayers\x002\0"));
    assert!(full_body.contains("maxplayers\x00500\0"));
    assert!(full_body.contains("hostport\x0025568\0"));
    assert!(full_body.contains("PluginOne 1.2.3; PluginTwo 0.9.0"));
    assert!(full_body.contains("\x01player_\0\0"));
    assert!(full_body.contains("Alice\0"));
    assert!(full_body.contains("Bob\0"));

    // (e) Toggle show_plugins = false -> plugins suppressed
    let mut cfg_hidden = cfg;
    cfg_hidden.query.show_plugins = false;
    arc_cfg.store(Arc::new(cfg_hidden));
    client.send(&full_req).await.expect("send full hidden");
    let n = timeout(Duration::from_secs(1), client.recv(&mut buf))
        .await
        .expect("tf2")
        .expect("full2");
    let hidden_body = String::from_utf8_lossy(&buf[5..n]);
    assert!(hidden_body.contains("plugins\0\0"));
    assert!(!hidden_body.contains("PluginOne"));

    handle.abort();
}

#[test]
fn test_passthrough_frame_increments_prometheus_byte_counters() {
    use crate::common::run_play_bridge;
    use arc_swap::ArcSwap;
    use bytes::Bytes;
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{PacketLimiterConfig, ProxyConfig};
    use mc_protocol::forwarding::PlayerProfile;
    use mc_protocol::{MinecraftCodec, PacketDirection, RawPacket};
    use mc_proxy_core::command::CommandEngine;
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::mojang::MojangClient;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::plugin_messaging::PluginMessageHandler;
    use mc_proxy_core::registry::SessionRegistry;
    use mc_proxy_core::router::{BackendServer, Router};
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::play_phase::BridgeContext;
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::session::ConnectionPacketLimiter;
    use mc_proxy_core::DynamicStream;
    use metrics::{
        Counter, CounterFn, Gauge, Histogram, Key, KeyName, Metadata, Recorder, SharedString, Unit,
    };
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::mpsc;
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    struct AtomicCounter(AtomicU64);
    impl CounterFn for AtomicCounter {
        fn increment(&self, value: u64) {
            self.0.fetch_add(value, Ordering::Relaxed);
        }
        fn absolute(&self, value: u64) {
            self.0.store(value, Ordering::Relaxed);
        }
    }

    struct LocalRecorder {
        wire_in: Arc<AtomicCounter>,
        decomp_in: Arc<AtomicCounter>,
        passthrough: Arc<AtomicCounter>,
        noop: Arc<AtomicCounter>,
    }
    impl Recorder for LocalRecorder {
        fn describe_counter(&self, _: KeyName, _: Option<Unit>, _: SharedString) {}
        fn describe_gauge(&self, _: KeyName, _: Option<Unit>, _: SharedString) {}
        fn describe_histogram(&self, _: KeyName, _: Option<Unit>, _: SharedString) {}
        fn register_counter(&self, key: &Key, _: &Metadata<'_>) -> Counter {
            match key.name() {
                "thredox_bytes_wire_in_total" => Counter::from_arc(self.wire_in.clone()),
                "thredox_bytes_decompressed_in_total" => Counter::from_arc(self.decomp_in.clone()),
                "thredox_passthrough_frames_total" => Counter::from_arc(self.passthrough.clone()),
                _ => Counter::from_arc(self.noop.clone()),
            }
        }
        fn register_gauge(&self, _: &Key, _: &Metadata<'_>) -> Gauge {
            Gauge::noop()
        }
        fn register_histogram(&self, _: &Key, _: &Metadata<'_>) -> Histogram {
            Histogram::noop()
        }
    }

    // 1. Limiter accounts non-zero metric_byte_len() on RawPacket::Passthrough
    let passthrough_sample = RawPacket::passthrough(0x27, 300, 1200, Bytes::from(vec![0u8; 300]));
    let mut limiter = ConnectionPacketLimiter::new(PacketLimiterConfig {
        max_pps: 0,
        max_bps: 0,
        max_decompressed_bps: 1500,
        interval_secs: 1,
    });
    assert!(limiter.check_packet(&passthrough_sample));
    assert!(
        !limiter.check_packet(&passthrough_sample),
        "2nd 1200-byte passthrough frame (2400 total) must exceed 1500 decompressed bps"
    );

    // 2. End-to-end play bridge updates thredox_bytes_decompressed_in_total for Passthrough frames
    let wire_in = Arc::new(AtomicCounter(AtomicU64::new(0)));
    let decomp_in = Arc::new(AtomicCounter(AtomicU64::new(0)));
    let passthrough = Arc::new(AtomicCounter(AtomicU64::new(0)));
    let recorder = LocalRecorder {
        wire_in: wire_in.clone(),
        decomp_in: decomp_in.clone(),
        passthrough: passthrough.clone(),
        noop: Arc::new(AtomicCounter(AtomicU64::new(0))),
    };

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");

    metrics::with_local_recorder(&recorder, || {
        rt.block_on(async {
            let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind c");
            let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
            let client_addr = client_listener.local_addr().expect("c addr");
            let backend_addr = backend_listener.local_addr().expect("b addr");

            let (client_end, client_acc, backend_end, backend_acc) = tokio::join!(
                TcpStream::connect(client_addr),
                client_listener.accept(),
                TcpStream::connect(backend_addr),
                backend_listener.accept(),
            );
            let mut client_codec = MinecraftCodec::new();
            client_codec.set_compression(Some(64));
            let mut client_stream = Framed::new(client_end.expect("c"), client_codec);

            let (proxy_client_raw, _) = client_acc.expect("pc");
            let mut pc_codec = MinecraftCodec::for_direction(PacketDirection::Serverbound);
            pc_codec.set_compression(Some(64));
            let mut proxy_client_framed =
                Framed::new(DynamicStream::new(proxy_client_raw), pc_codec);

            let mut pb_codec = MinecraftCodec::for_direction(PacketDirection::Clientbound);
            pb_codec.set_compression(Some(64));
            pb_codec.set_passthrough(true);
            let mut proxy_backend_framed = Framed::new(backend_end.expect("pb"), pb_codec);

            let (backend_raw, _) = backend_acc.expect("b");
            let mut b_codec = MinecraftCodec::new();
            b_codec.set_compression(Some(64));
            let mut backend_stream = Framed::new(backend_raw, b_codec);

            let shared_cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig::default()));
            let router = Arc::new(Router::new(shared_cfg.clone()));
            let registry = Arc::new(SessionRegistry::new());
            let event_bus = Arc::new(EventBus::new());
            let scheduler = Arc::new(Scheduler::new());
            let plugin_mgr = Arc::new(PluginManager::new(event_bus.clone(), scheduler));
            let command_engine = Arc::new(CommandEngine::new(
                shared_cfg.clone(),
                router.clone(),
                registry.clone(),
                plugin_mgr.clone(),
            ));
            let plugin_msg = Arc::new(PluginMessageHandler::new(router.clone(), registry.clone()));
            let rsa_key = Arc::new(mc_protocol::RsaKeyManager::generate().expect("rsa"));
            let mojang = Arc::new(MojangClient::default());

            let tracker = SessionStateTracker::new();
            tracker.set_already_in_play(true);
            let mut srv = BackendServer::new("lobby".into(), backend_addr.to_string(), false, None);
            let profile = PlayerProfile {
                id: Uuid::new_v4(),
                name: "MetricsBot".into(),
                properties: vec![],
            };
            let (_session_tx, session_rx) =
                mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
            let is_switching = Arc::new(AtomicBool::new(false));
            let ctx = BridgeContext {
                current_server: &mut srv,
                profile: &profile,
                client_addr,
                protocol_version: 765,
                is_switching,
                tracker: &tracker,
                forge_token: None,
            };

            let chunk_id = 0x25; // LevelChunkWithLight (1.20.4) -> non-intercepted passthrough frame
            let chunk_payload = vec![0x42u8; 2048];
            backend_stream
                .send(RawPacket::new(chunk_id, Bytes::from(chunk_payload)))
                .await
                .expect("send chunk");
            drop(backend_stream);

            let _ = tokio::join!(
                async {
                    let _ = run_play_bridge(
                        shared_cfg,
                        router,
                        registry,
                        event_bus,
                        command_engine,
                        plugin_msg,
                        plugin_mgr,
                        None,
                        rsa_key,
                        mojang,
                        &mut proxy_client_framed,
                        &mut proxy_backend_framed,
                        ctx,
                        session_rx,
                    )
                    .await;
                },
                async {
                    let pkt = timeout(Duration::from_secs(2), client_stream.next())
                        .await
                        .expect("t")
                        .expect("s")
                        .expect("pkt");
                    assert_eq!(pkt.id(), chunk_id);
                    drop(client_stream);
                }
            );
        });
    });

    assert_eq!(passthrough.0.load(Ordering::Relaxed), 1);
    assert!(wire_in.0.load(Ordering::Relaxed) > 0);
    assert!(
        decomp_in.0.load(Ordering::Relaxed) >= 2048,
        "Expected thredox_bytes_decompressed_in_total >= 2048, got {}",
        decomp_in.0.load(Ordering::Relaxed)
    );
}

#[tokio::test]
async fn test_haproxy_80_concurrent_connections_bypass_peer_ip_limit() {
    use arc_swap::ArcSwap;
    use bytes::Bytes;
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{ProxyConfig, SecurityConfig};
    use mc_protocol::{
        HandshakePacket, MinecraftCodec, NextState, RawPacket, StatusResponsePacket,
    };
    use mc_proxy_core::{MojangClient, ProxyServer, Router, SessionRegistry};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::sync::watch;
    use tokio::time::timeout;
    use tokio_util::codec::{Framed, FramedParts};

    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
        bind_address: "127.0.0.1:0".to_string(),
        haproxy_protocol: true,
        security: SecurityConfig {
            max_connections_per_ip: 50,
            rate_limit_per_second: 5000,
            rate_limit_burst: 5000,
            handshake_timeout_secs: 5,
            ..Default::default()
        },
        ..Default::default()
    }));
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let mojang = Arc::new(MojangClient::default());
    let listener = ProxyServer::create_listener("127.0.0.1:0".parse().expect("addr"), &cfg.load())
        .expect("listener");
    let proxy_addr = listener.local_addr().expect("addr");
    let proxy = ProxyServer::new_in_dir(
        cfg,
        router,
        registry,
        mojang,
        std::env::temp_dir().join("thredox-haproxy-80-test"),
    )
    .expect("proxy");

    let (sd_tx, sd_rx) = watch::channel(false);
    tokio::spawn(async move {
        let _ = proxy.run(listener, sd_rx).await;
    });

    // 1. Open 80 concurrent connections from the same HAProxy peer (127.0.0.1) with 80 distinct
    // real client IPs and keep them all open simultaneously while exceeding max_connections_per_ip=50.
    let mut open_conns = Vec::with_capacity(80);
    for i in 1..=80u8 {
        let mut s = TcpStream::connect(proxy_addr).await.expect("connect");
        let hdr = format!(
            "PROXY TCP4 198.51.100.{i} 127.0.0.1 {} 25565\r\n",
            40000 + u16::from(i)
        );
        s.write_all(hdr.as_bytes()).await.expect("write hdr");
        let mut framed = Framed::from_parts(FramedParts::new(s, MinecraftCodec::new()));
        let hs = HandshakePacket {
            protocol_version: 777,
            server_address: "127.0.0.1".to_string(),
            server_port: proxy_addr.port(),
            next_state: NextState::Status,
        };
        framed
            .send(RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()))
            .await
            .expect("send hs");
        framed
            .send(RawPacket::new(0x00, Bytes::new()))
            .await
            .expect("send status req");
        let resp = timeout(Duration::from_secs(3), framed.next())
            .await
            .expect("timeout waiting status")
            .expect("stream open")
            .expect("status packet");
        assert_eq!(resp.id(), StatusResponsePacket::PACKET_ID);
        open_conns.push(framed);
    }
    assert_eq!(open_conns.len(), 80);
    drop(open_conns);
    tokio::time::sleep(Duration::from_millis(50)).await;

    // 2. Verify max_connections_per_ip=50 IS still enforced on the SAME resolved real client IP.
    let mut same_ip_conns = Vec::with_capacity(50);
    for i in 0..50u16 {
        let mut s = TcpStream::connect(proxy_addr).await.expect("connect same");
        let hdr = format!("PROXY TCP4 203.0.113.50 127.0.0.1 {} 25565\r\n", 50000 + i);
        s.write_all(hdr.as_bytes()).await.expect("write hdr");
        let mut framed = Framed::from_parts(FramedParts::new(s, MinecraftCodec::new()));
        framed
            .send(RawPacket::new(
                HandshakePacket::PACKET_ID,
                HandshakePacket {
                    protocol_version: 777,
                    server_address: "127.0.0.1".to_string(),
                    server_port: proxy_addr.port(),
                    next_state: NextState::Status,
                }
                .encode(),
            ))
            .await
            .expect("hs");
        framed
            .send(RawPacket::new(0x00, Bytes::new()))
            .await
            .expect("status");
        let resp = timeout(Duration::from_secs(2), framed.next())
            .await
            .expect("t")
            .expect("s")
            .expect("pkt");
        assert_eq!(resp.id(), StatusResponsePacket::PACKET_ID);
        same_ip_conns.push(framed);
    }

    let mut blocked = TcpStream::connect(proxy_addr).await.expect("connect 51st");
    blocked
        .write_all(b"PROXY TCP4 203.0.113.50 127.0.0.1 50099 25565\r\n")
        .await
        .expect("write hdr 51st");
    let mut eof_buf = [0u8; 16];
    let res_51 = timeout(Duration::from_secs(2), blocked.read(&mut eof_buf))
        .await
        .expect("51st connection from same real IP must close immediately");
    assert_eq!(res_51.unwrap_or(0), 0);

    drop(same_ip_conns);
    let _ = sd_tx.send(true);
}

#[tokio::test]
async fn test_haproxy_trusted_proxies_cidr_and_show_ping_requests_real_ip_log() {
    use arc_swap::ArcSwap;
    use bytes::Bytes;
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{ProxyConfig, SecurityConfig};
    use mc_protocol::{
        HandshakePacket, MinecraftCodec, NextState, RawPacket, StatusResponsePacket,
    };
    use mc_proxy_core::{MojangClient, ProxyServer, Router, SessionRegistry};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::sync::watch;
    use tokio::time::timeout;
    use tokio_util::codec::{Framed, FramedParts};
    use tracing::instrument::WithSubscriber;

    #[derive(Clone, Default)]
    struct LogCaptureSubscriber {
        logs: Arc<Mutex<Vec<String>>>,
    }

    struct LogVisitor(String);
    impl tracing::field::Visit for LogVisitor {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            self.0.push_str(&format!(" {}={:?}", field.name(), value));
        }
        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            self.0.push_str(&format!(" {}={}", field.name(), value));
        }
    }

    impl tracing::Subscriber for LogCaptureSubscriber {
        fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            let mut visitor = LogVisitor(String::new());
            event.record(&mut visitor);
            self.logs.lock().expect("logs lock").push(visitor.0);
        }
        fn enter(&self, _span: &tracing::span::Id) {}
        fn exit(&self, _span: &tracing::span::Id) {}
    }

    // 1. Unauthorized peer IP (127.0.0.1 not in 10.0.0.0/8) MUST be rejected before reading HAProxy frame
    {
        let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
            bind_address: "127.0.0.1:0".to_string(),
            haproxy_protocol: true,
            haproxy_trusted_proxies: vec!["10.0.0.0/8".to_string()],
            security: SecurityConfig::default(),
            ..Default::default()
        }));
        let router = Arc::new(Router::new(cfg.clone()));
        let registry = Arc::new(SessionRegistry::new());
        let mojang = Arc::new(MojangClient::default());
        let listener =
            ProxyServer::create_listener("127.0.0.1:0".parse().expect("addr"), &cfg.load())
                .expect("listener");
        let proxy_addr = listener.local_addr().expect("addr");
        let proxy = ProxyServer::new_in_dir(
            cfg,
            router,
            registry,
            mojang,
            std::env::temp_dir().join("thredox-haproxy-untrusted-test"),
        )
        .expect("proxy");
        let (sd_tx, sd_rx) = watch::channel(false);
        tokio::spawn(async move {
            let _ = proxy.run(listener, sd_rx).await;
        });

        let mut s = TcpStream::connect(proxy_addr).await.expect("connect");
        let _ = s
            .write_all(b"PROXY TCP4 198.51.100.77 127.0.0.1 45678 25565\r\n")
            .await;
        let mut buf = [0u8; 16];
        let res = timeout(Duration::from_secs(2), s.read(&mut buf))
            .await
            .expect("untrusted peer must close immediately");
        assert_eq!(res.unwrap_or(0), 0);
        let _ = sd_tx.send(true);
    }

    // 2. Authorized peer CIDR (127.0.0.0/8) is accepted, and show_ping_requests=true logs real client IP
    {
        let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
            bind_address: "127.0.0.1:0".to_string(),
            haproxy_protocol: true,
            haproxy_trusted_proxies: vec!["127.0.0.0/8".to_string()],
            show_ping_requests: true,
            enable_player_address_logging: true,
            security: SecurityConfig::default(),
            ..Default::default()
        }));
        let router = Arc::new(Router::new(cfg.clone()));
        let registry = Arc::new(SessionRegistry::new());
        let mojang = Arc::new(MojangClient::default());
        let listener =
            ProxyServer::create_listener("127.0.0.1:0".parse().expect("addr"), &cfg.load())
                .expect("listener");
        let proxy_addr = listener.local_addr().expect("addr");
        let proxy = ProxyServer::new_in_dir(
            cfg,
            router,
            registry,
            mojang,
            std::env::temp_dir().join("thredox-haproxy-trusted-test"),
        )
        .expect("proxy");

        let capture = LogCaptureSubscriber::default();
        let dispatch = tracing::Dispatch::new(capture.clone());
        let (sd_tx, sd_rx) = watch::channel(false);
        tokio::spawn(
            async move {
                let _ = proxy.run(listener, sd_rx).await;
            }
            .with_subscriber(dispatch),
        );

        let mut s = TcpStream::connect(proxy_addr).await.expect("connect");
        s.write_all(b"PROXY TCP4 198.51.100.77 127.0.0.1 45678 25565\r\n")
            .await
            .expect("write hdr");
        let mut framed = Framed::from_parts(FramedParts::new(s, MinecraftCodec::new()));
        framed
            .send(RawPacket::new(
                HandshakePacket::PACKET_ID,
                HandshakePacket {
                    protocol_version: 777,
                    server_address: "127.0.0.1".to_string(),
                    server_port: proxy_addr.port(),
                    next_state: NextState::Status,
                }
                .encode(),
            ))
            .await
            .expect("hs");
        framed
            .send(RawPacket::new(0x00, Bytes::new()))
            .await
            .expect("status req");
        let resp = timeout(Duration::from_secs(2), framed.next())
            .await
            .expect("t")
            .expect("s")
            .expect("pkt");
        assert_eq!(resp.id(), StatusResponsePacket::PACKET_ID);
        tokio::time::sleep(Duration::from_millis(50)).await;

        let captured = capture.logs.lock().expect("logs").clone();
        assert!(
            captured
                .iter()
                .any(|line| line.contains("Status ping request received")
                    && line.contains("198.51.100.77:45678")
                    && !line.contains("127.0.0.1")),
            "Expected Status ping request log with HAProxy real IP 198.51.100.77:45678, got: {captured:?}"
        );
        let _ = sd_tx.send(true);
    }
}

async fn spawn_dup_test_mock_backend() -> (std::net::SocketAddr, tokio::sync::watch::Sender<bool>) {
    use bytes::BytesMut;
    use futures_util::{SinkExt, StreamExt};
    use mc_protocol::{
        write_string, write_varint, HandshakePacket, LoginStartPacket, LoginSuccessPacket,
        MinecraftCodec, PacketRegistry, RawPacket,
    };
    use tokio::net::TcpListener;
    use tokio::sync::watch;
    use tokio_util::codec::Framed;

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (sd_tx, mut sd_rx) = watch::channel(false);

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = sd_rx.changed() => break,
                acc = listener.accept() => {
                    let Ok((sock, _)) = acc else { break; };
                    tokio::spawn(async move {
                        let mut bf = Framed::new(sock, MinecraftCodec::new());
                        let Some(Ok(hs_raw)) = bf.next().await else { return; };
                        let Ok(hs) = HandshakePacket::decode(hs_raw.payload().clone()) else { return; };
                        let Some(Ok(ls_raw)) = bf.next().await else { return; };
                        let Ok(ls) = LoginStartPacket::decode_versioned(ls_raw.payload().clone(), hs.protocol_version) else { return; };
                        let uuid = ls.player_uuid.unwrap_or_else(|| mc_protocol::offline_player_uuid(&ls.username));
                        let succ = LoginSuccessPacket {
                            uuid,
                            username: ls.username,
                            properties: vec![],
                            strict_error_handling: true,
                            session_id: (hs.protocol_version >= 776).then(uuid::Uuid::new_v4),
                        };
                        if bf.send(RawPacket::new(LoginSuccessPacket::PACKET_ID, succ.encode_for_protocol(hs.protocol_version))).await.is_err() {
                            return;
                        }
                        if hs.protocol_version >= 764 {
                            let _ = bf.next().await; // LoginAcknowledged
                            let finish_id = PacketRegistry::clientbound_finish_configuration(hs.protocol_version);
                            if bf.send(RawPacket::new(finish_id, bytes::Bytes::new())).await.is_err() {
                                return;
                            }
                            let _ = bf.next().await; // FinishConfigurationAck
                        }
                        let join_id = PacketRegistry::clientbound_game_join(hs.protocol_version);
                        let mut join_buf = BytesMut::new();
                        join_buf.extend_from_slice(&1i32.to_be_bytes());
                        join_buf.extend_from_slice(&[0u8]);
                        write_varint(&mut join_buf, 1);
                        write_string(&mut join_buf, "minecraft:overworld");
                        let _ = bf.send(RawPacket::new(join_id, join_buf.freeze())).await;
                        while let Some(Ok(_)) = bf.next().await {}
                    });
                }
            }
        }
    });

    (addr, sd_tx)
}

async fn login_and_enter_play_for_dup_test(
    proxy_addr: std::net::SocketAddr,
    proto: i32,
    username: &str,
) -> tokio_util::codec::Framed<tokio::net::TcpStream, mc_protocol::MinecraftCodec> {
    use bytes::Bytes;
    use futures_util::{SinkExt, StreamExt};
    use mc_protocol::{
        HandshakePacket, LoginStartPacket, LoginSuccessPacket, MinecraftCodec, NextState,
        PacketRegistry, RawPacket,
    };
    use tokio::net::TcpStream;
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    let stream = TcpStream::connect(proxy_addr).await.expect("connect");
    let mut framed = Framed::new(stream, MinecraftCodec::new());
    framed
        .send(RawPacket::new(
            HandshakePacket::PACKET_ID,
            HandshakePacket {
                protocol_version: proto,
                server_address: "127.0.0.1".to_string(),
                server_port: proxy_addr.port(),
                next_state: NextState::Login,
            }
            .encode(),
        ))
        .await
        .expect("hs");
    framed
        .send(RawPacket::new(
            LoginStartPacket::PACKET_ID,
            LoginStartPacket {
                username: username.to_string(),
                player_uuid: None,
                player_key: None,
            }
            .encode_for_protocol(proto),
        ))
        .await
        .expect("ls");

    let pkt = timeout(Duration::from_secs(3), framed.next())
        .await
        .expect("t succ")
        .expect("s succ")
        .expect("succ");
    assert_eq!(pkt.id(), LoginSuccessPacket::PACKET_ID);
    framed
        .send(RawPacket::new(0x03, Bytes::new()))
        .await
        .expect("ack");

    let finish_id = PacketRegistry::clientbound_finish_configuration(proto);
    let finish_ack_id = PacketRegistry::serverbound_finish_configuration_ack(proto);
    loop {
        let p = timeout(Duration::from_secs(3), framed.next())
            .await
            .expect("t cfg")
            .expect("s cfg")
            .expect("cfg");
        if p.id() == finish_id {
            framed
                .send(RawPacket::new(finish_ack_id, Bytes::new()))
                .await
                .expect("finish ack");
            break;
        }
    }
    let join_pkt = timeout(Duration::from_secs(3), framed.next())
        .await
        .expect("t join")
        .expect("s join")
        .expect("join");
    assert_eq!(join_pkt.id(), PacketRegistry::clientbound_game_join(proto));
    framed
}

#[tokio::test]
async fn test_duplicate_login_kick_existing_false_disconnects_in_login_phase_765_and_777() {
    use arc_swap::ArcSwap;
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{
        CompressionConfig, ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig,
        SecurityConfig, ServerConfig,
    };
    use mc_limbo::Dimension;
    use mc_protocol::{
        extract_text_from_json, ConnectionState, DisconnectPacket, HandshakePacket,
        LoginStartPacket, MinecraftCodec, NextState, PacketRegistry, RawPacket,
    };
    use mc_proxy_core::limbo::LimboHookHandler;
    use mc_proxy_core::{MojangClient, ProxyServer, Router, SessionRegistry};
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::net::TcpStream;
    use tokio::sync::watch;
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    let (backend_addr, backend_sd) = spawn_dup_test_mock_backend().await;

    for (proto, kick_existing, with_limbo) in [
        (765_i32, false, false),
        (777_i32, false, false),
        (777_i32, true, false), // offline mode must still reject duplicate in Login phase
        (777_i32, false, true), // Login-Limbo path must also reject in Login phase
    ] {
        let mut servers = HashMap::new();
        servers.insert(
            "lobby".to_string(),
            ServerConfig::new(backend_addr.to_string()),
        );
        let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
            bind_address: "127.0.0.1:0".to_string(),
            online_mode: false,
            kick_existing_players: kick_existing,
            compression: CompressionConfig {
                threshold: -1,
                level: 6,
            },
            forwarding: ForwardingConfig {
                mode: ForwardingMode::None,
                ..Default::default()
            },
            servers,
            routing: RoutingConfig {
                try_servers: vec!["lobby".to_string()],
                ..Default::default()
            },
            security: SecurityConfig {
                login_ratelimit_ms: 0,
                rate_limit_per_second: 1000,
                rate_limit_burst: 1000,
                ..Default::default()
            },
            ..Default::default()
        }));
        let router = Arc::new(Router::new(cfg.clone()));
        let registry = Arc::new(SessionRegistry::new());
        let mojang = Arc::new(MojangClient::default());
        let listener =
            ProxyServer::create_listener("127.0.0.1:0".parse().expect("addr"), &cfg.load())
                .expect("listener");
        let proxy_addr = listener.local_addr().expect("addr");
        let proxy = ProxyServer::new_in_dir(
            cfg,
            router,
            registry.clone(),
            mojang,
            std::env::temp_dir().join(format!("thredox-dup-login-{proto}-{with_limbo}")),
        )
        .expect("proxy");

        if with_limbo {
            struct StaticLimboHook(i32);
            impl LimboHookHandler for StaticLimboHook {
                fn on_login_limbo_register(&self, _uuid: uuid::Uuid, _username: &str) -> i32 {
                    self.0
                }
            }
            let wid = proxy
                .limbo_manager()
                .worlds()
                .create_world(Dimension::Overworld, -64, 384, None)
                .expect("create limbo world");
            proxy
                .limbo_manager()
                .add_hook(Arc::new(StaticLimboHook(wid)));
        }

        let expected_reason = proxy.i18n().tr(None, "error.already-connected-proxy", &[]);
        let (sd_tx, sd_rx) = watch::channel(false);
        tokio::spawn(async move {
            let _ = proxy.run(listener, sd_rx).await;
        });

        let uname = format!("Dup{proto}{}", u8::from(with_limbo));
        let first_stream = TcpStream::connect(proxy_addr).await.expect("c1");
        let first_holder = if with_limbo {
            // Put first player into Login-Limbo up to FinishConfiguration -> Play
            let mut f1 = Framed::new(first_stream, MinecraftCodec::new());
            f1.send(RawPacket::new(
                HandshakePacket::PACKET_ID,
                HandshakePacket {
                    protocol_version: proto,
                    server_address: "127.0.0.1".to_string(),
                    server_port: proxy_addr.port(),
                    next_state: NextState::Login,
                }
                .encode(),
            ))
            .await
            .expect("hs1");
            f1.send(RawPacket::new(
                LoginStartPacket::PACKET_ID,
                LoginStartPacket {
                    username: uname.clone(),
                    player_uuid: None,
                    player_key: None,
                }
                .encode_for_protocol(proto),
            ))
            .await
            .expect("ls1");
            let succ = timeout(Duration::from_secs(3), f1.next())
                .await
                .expect("t1")
                .expect("s1")
                .expect("p1");
            assert_eq!(succ.id(), mc_protocol::LoginSuccessPacket::PACKET_ID);
            f1.send(RawPacket::new(0x03, bytes::Bytes::new()))
                .await
                .expect("ack1");
            f1
        } else {
            login_and_enter_play_for_dup_test(proxy_addr, proto, &uname).await
        };

        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(registry.online_count(), 1);

        // Second client with identical username MUST get Login Disconnect (0x00) BEFORE LoginSuccess!
        let second_stream = TcpStream::connect(proxy_addr).await.expect("c2");
        let mut f2 = Framed::new(second_stream, MinecraftCodec::new());
        f2.send(RawPacket::new(
            HandshakePacket::PACKET_ID,
            HandshakePacket {
                protocol_version: proto,
                server_address: "127.0.0.1".to_string(),
                server_port: proxy_addr.port(),
                next_state: NextState::Login,
            }
            .encode(),
        ))
        .await
        .expect("hs2");
        f2.send(RawPacket::new(
            LoginStartPacket::PACKET_ID,
            LoginStartPacket {
                username: uname.clone(),
                player_uuid: None,
                player_key: None,
            }
            .encode_for_protocol(proto),
        ))
        .await
        .expect("ls2");

        let reply = timeout(Duration::from_secs(2), f2.next())
            .await
            .expect("t2")
            .expect("s2")
            .expect("pkt2");
        assert_eq!(
            reply.id(),
            PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Login, proto),
            "Second client must receive Login Disconnect (0x00), never LoginSuccess (proto={proto}, limbo={with_limbo})"
        );
        let disc = DisconnectPacket::decode(reply.payload().clone()).expect("decode login disc");
        assert_eq!(extract_text_from_json(&disc.reason_json), expected_reason);
        assert!(
            timeout(Duration::from_millis(300), f2.next())
                .await
                .map_or(true, |opt| opt.is_none()),
            "Connection must close cleanly after Login Disconnect"
        );
        assert_eq!(registry.online_count(), 1);

        drop(first_holder);
        let _ = sd_tx.send(true);
    }

    let _ = backend_sd.send(true);
}

#[tokio::test]
async fn test_duplicate_login_concurrent_race_no_toctou_single_active_session() {
    use arc_swap::ArcSwap;
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{
        CompressionConfig, ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig,
        SecurityConfig, ServerConfig,
    };
    use mc_protocol::{
        ConnectionState, DisconnectPacket, HandshakePacket, LoginStartPacket, LoginSuccessPacket,
        MinecraftCodec, NextState, PacketRegistry, RawPacket,
    };
    use mc_proxy_core::{MojangClient, ProxyServer, Router, SessionRegistry};
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::net::TcpStream;
    use tokio::sync::{watch, Barrier};
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    let (backend_addr, backend_sd) = spawn_dup_test_mock_backend().await;
    let mut servers = HashMap::new();
    servers.insert(
        "lobby".to_string(),
        ServerConfig::new(backend_addr.to_string()),
    );

    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
        bind_address: "127.0.0.1:0".to_string(),
        online_mode: false,
        kick_existing_players: false,
        compression: CompressionConfig {
            threshold: -1,
            level: 6,
        },
        forwarding: ForwardingConfig {
            mode: ForwardingMode::None,
            ..Default::default()
        },
        servers,
        routing: RoutingConfig {
            try_servers: vec!["lobby".to_string()],
            ..Default::default()
        },
        security: SecurityConfig {
            max_connections_per_ip: 100,
            rate_limit_per_second: 5000,
            rate_limit_burst: 5000,
            login_ratelimit_ms: 0,
            ..Default::default()
        },
        ..Default::default()
    }));
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let mojang = Arc::new(MojangClient::default());
    let listener = ProxyServer::create_listener("127.0.0.1:0".parse().expect("addr"), &cfg.load())
        .expect("listener");
    let proxy_addr = listener.local_addr().expect("addr");
    let proxy = ProxyServer::new_in_dir(
        cfg,
        router,
        registry.clone(),
        mojang,
        std::env::temp_dir().join("thredox-toctou-race-test"),
    )
    .expect("proxy");
    let (sd_tx, sd_rx) = watch::channel(false);
    tokio::spawn(async move {
        let _ = proxy.run(listener, sd_rx).await;
    });

    const RACERS: usize = 16;
    let barrier = Arc::new(Barrier::new(RACERS));
    let mut tasks = tokio::task::JoinSet::new();
    let proto = 777;

    for _ in 0..RACERS {
        let b = barrier.clone();
        tasks.spawn(async move {
            let stream = TcpStream::connect(proxy_addr).await.expect("connect");
            let mut framed = Framed::new(stream, MinecraftCodec::new());
            b.wait().await;
            framed
                .send(RawPacket::new(
                    HandshakePacket::PACKET_ID,
                    HandshakePacket {
                        protocol_version: proto,
                        server_address: "127.0.0.1".to_string(),
                        server_port: proxy_addr.port(),
                        next_state: NextState::Login,
                    }
                    .encode(),
                ))
                .await
                .expect("hs");
            framed
                .send(RawPacket::new(
                    LoginStartPacket::PACKET_ID,
                    LoginStartPacket {
                        username: "RacePlayer".to_string(),
                        player_uuid: None,
                        player_key: None,
                    }
                    .encode_for_protocol(proto),
                ))
                .await
                .expect("ls");

            let pkt = timeout(Duration::from_secs(5), framed.next())
                .await
                .expect("t")
                .expect("s")
                .expect("pkt");
            if pkt.id() == LoginSuccessPacket::PACKET_ID {
                framed
                    .send(RawPacket::new(0x03, bytes::Bytes::new()))
                    .await
                    .expect("ack");
                Some(framed)
            } else {
                assert_eq!(
                    pkt.id(),
                    PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Login, proto)
                );
                let _ = DisconnectPacket::decode(pkt.payload().clone()).expect("valid disconnect");
                None
            }
        });
    }

    let mut winners = Vec::new();
    while let Some(res) = tasks.join_next().await {
        if let Some(winner_framed) = res.expect("task ok") {
            winners.push(winner_framed);
        }
    }

    assert_eq!(
        winners.len(),
        1,
        "Exactly 1 concurrent racer must win LoginSuccess without TOCTOU race"
    );
    assert_eq!(registry.online_count(), 1);

    drop(winners);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while registry.online_count() > 0 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(registry.online_count(), 0);

    let _ = sd_tx.send(true);
    let _ = backend_sd.send(true);
}

#[tokio::test]
async fn test_1_19_v1_pem_76_char_wrapped_rsa_verification_and_login_flow() {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use mc_protocol::{
        HandshakePacket, LoginStartPacket, MinecraftCodec, NextState, PlayerKey, RsaKeyManager,
    };
    use mc_proxy_core::session::login::key_auth::resolve_and_verify_player_key_with_root;
    use mc_proxy_core::DynamicStream;
    use mc_security::{format_v1_rsa_public_key_pem, verify_player_key_with_root};
    use std::time::{SystemTime, UNIX_EPOCH};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_util::codec::Framed;
    use uuid::Uuid;

    let root_rsa = RsaKeyManager::generate().expect("root rsa");
    let player_rsa = RsaKeyManager::generate().expect("player rsa");
    let player_der = player_rsa.public_key_der();

    let pem_wrapped = format_v1_rsa_public_key_pem(player_der);
    let body_lines: Vec<&str> = pem_wrapped
        .lines()
        .skip(1)
        .take_while(|l| !l.starts_with("-----END"))
        .collect();
    assert!(
        body_lines.len() >= 2 && body_lines[0].len() == 76,
        "V1 RSA PEM must wrap Base64 lines at 76 characters"
    );

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64;
    let expiry_ms = now_ms + 3_600_000;

    // Sign exact Mojang V1 payload: "{expiry_epoch_ms}{76_char_wrapped_pem}"
    let wrapped_payload = format!("{expiry_ms}{pem_wrapped}").into_bytes();
    let v1_sig = root_rsa
        .sign_pkcs1v15_sha1(&wrapped_payload)
        .expect("sign v1 wrapped");
    assert!(verify_player_key_with_root(
        root_rsa.public_key_der(),
        None,
        player_der,
        expiry_ms,
        &v1_sig,
        true
    )
    .is_ok());

    // Signature computed over single-line unwrapped PEM MUST fail verification
    let unwrapped_b64 = STANDARD.encode(player_der);
    let unwrapped_pem =
        format!("-----BEGIN RSA PUBLIC KEY-----\n{unwrapped_b64}\n-----END RSA PUBLIC KEY-----\n");
    let unwrapped_sig = root_rsa
        .sign_pkcs1v15_sha1(format!("{expiry_ms}{unwrapped_pem}").as_bytes())
        .expect("sign unwrapped");
    assert!(verify_player_key_with_root(
        root_rsa.public_key_der(),
        None,
        player_der,
        expiry_ms,
        &unwrapped_sig,
        true
    )
    .is_err());

    // Verify 1.19 (759) key resolution accepts V1 76-char PEM signature and produces ForwardedPlayerKey
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (client_sock, server_accept) = tokio::join!(TcpStream::connect(addr), listener.accept());
    let _client_sock = client_sock.expect("client connect");
    let (server_sock, _) = server_accept.expect("accept");
    let mut framed = Framed::new(DynamicStream::new(server_sock), MinecraftCodec::new());

    let hs = HandshakePacket {
        protocol_version: 759,
        server_address: "127.0.0.1".to_string(),
        server_port: addr.port(),
        next_state: NextState::Login,
    };
    let ls = LoginStartPacket {
        username: "Pem119Player".to_string(),
        player_uuid: None,
        player_key: Some(PlayerKey {
            expiry_epoch_ms: expiry_ms,
            public_key: player_der.to_vec(),
            signature: v1_sig.clone(),
        }),
    };
    let profile_id = Uuid::new_v4();
    let forwarded = resolve_and_verify_player_key_with_root(
        root_rsa.public_key_der(),
        &mut framed,
        &hs,
        &ls,
        Some(profile_id),
        profile_id,
        true,
    )
    .await
    .expect("1.19 V1 76-char PEM key auth must succeed")
    .expect("Verified V1 player key must be forwarded");

    assert_eq!(forwarded.expires_at, expiry_ms);
    assert_eq!(forwarded.public_key, player_der);
    assert_eq!(forwarded.key_signature, v1_sig);
    assert_eq!(forwarded.signature_holder, None);
}

#[tokio::test]
async fn test_offline_1_19_3_plus_chat_allowed_even_with_force_key_authentication() {
    use crate::common::run_play_bridge;
    use arc_swap::ArcSwap;
    use bytes::{BufMut, BytesMut};
    use futures_util::{SinkExt, StreamExt};
    use mc_config::ProxyConfig;
    use mc_protocol::{
        write_string, write_varint, MinecraftCodec, PacketRegistry, PlayerProfile, RawPacket,
    };
    use mc_proxy_core::command::CommandEngine;
    use mc_proxy_core::crypto_stream::DynamicStream;
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::plugin_messaging::PluginMessageHandler;
    use mc_proxy_core::registry::SessionRegistry;
    use mc_proxy_core::router::{BackendServer, Router};
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::play_phase::BridgeContext;
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::MojangClient;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::mpsc;
    use tokio::time::{timeout, Duration};
    use tokio_util::codec::Framed;
    use uuid::Uuid;

    fn encode_unsigned_chat(proto: i32, msg: &str) -> RawPacket {
        let id = PacketRegistry::serverbound_player_chat(proto).expect("chat id");
        let mut buf = BytesMut::new();
        write_string(&mut buf, msg);
        buf.put_i64(1_700_000_000_000);
        buf.put_i64(0);
        buf.put_u8(0); // is_signed = false
        write_varint(&mut buf, 0);
        buf.put_slice(&[0u8; 3]);
        if proto >= 770 {
            buf.put_u8(0);
        }
        RawPacket::new(id, buf.freeze())
    }

    for (online_mode, proto, expect_forwarded) in
        [(false, 761, true), (false, 777, true), (true, 761, false)]
    {
        let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind c");
        let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
        let c_addr = client_listener.local_addr().expect("c addr");
        let b_addr = backend_listener.local_addr().expect("b addr");
        let (c_end, c_acc, b_end, b_acc) = tokio::join!(
            TcpStream::connect(c_addr),
            client_listener.accept(),
            TcpStream::connect(b_addr),
            backend_listener.accept(),
        );
        let mut client_stream = Framed::new(c_end.expect("c"), MinecraftCodec::new());
        let (pc_raw, _) = c_acc.expect("pc");
        let mut pc_framed = Framed::new(DynamicStream::new(pc_raw), MinecraftCodec::new());
        let mut pb_framed = Framed::new(b_end.expect("pb"), MinecraftCodec::new());
        let (b_raw, _) = b_acc.expect("b");
        let mut backend_stream = Framed::new(b_raw, MinecraftCodec::new());

        let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
            online_mode,
            force_key_authentication: true,
            ..Default::default()
        }));
        let router = Arc::new(Router::new(cfg.clone()));
        let registry = Arc::new(SessionRegistry::new());
        let event_bus = Arc::new(EventBus::new());
        let scheduler = Arc::new(Scheduler::new());
        let plugin_mgr = Arc::new(PluginManager::new(event_bus.clone(), scheduler));
        let cmd_engine = Arc::new(CommandEngine::new(
            cfg.clone(),
            router.clone(),
            registry.clone(),
            plugin_mgr.clone(),
        ));
        let pm_handler = Arc::new(PluginMessageHandler::new(router.clone(), registry.clone()));
        let rsa_key = Arc::new(mc_protocol::RsaKeyManager::generate().expect("rsa"));
        let mojang = Arc::new(MojangClient::default());
        let tracker = SessionStateTracker::new();
        tracker.set_already_in_play(true);
        assert!(tracker.chat_session().is_none());

        let mut srv = BackendServer::new("lobby".into(), b_addr.to_string(), false, None);
        let profile = PlayerProfile {
            id: Uuid::new_v4(),
            name: "OfflineChatter".into(),
            properties: vec![],
        };
        let (tx, rx) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);

        let bridge = tokio::spawn(async move {
            let ctx = BridgeContext {
                current_server: &mut srv,
                profile: &profile,
                client_addr: c_addr,
                protocol_version: proto,
                is_switching: Arc::new(AtomicBool::new(false)),
                tracker: &tracker,
                forge_token: None,
            };
            let _ = run_play_bridge(
                cfg,
                router,
                registry,
                event_bus,
                cmd_engine,
                pm_handler,
                plugin_mgr,
                None,
                rsa_key,
                mojang,
                &mut pc_framed,
                &mut pb_framed,
                ctx,
                rx,
            )
            .await;
        });

        let expected_id = PacketRegistry::serverbound_player_chat(proto).expect("chat id");
        client_stream
            .send(encode_unsigned_chat(proto, "hello offline"))
            .await
            .expect("send unsigned chat");

        if expect_forwarded {
            let fwd = timeout(Duration::from_secs(2), backend_stream.next())
                .await
                .expect("offline chat must be forwarded promptly")
                .expect("stream item")
                .expect("valid packet");
            assert_eq!(fwd.id(), expected_id);
        } else {
            assert!(
                timeout(Duration::from_millis(100), backend_stream.next())
                    .await
                    .is_err(),
                "Online-mode unsigned 1.19.3+ chat without ChatSession must still be blocked under force_key_authentication"
            );
        }

        drop(tx);
        drop(client_stream);
        drop(backend_stream);
        let _ = bridge.await;
    }
}

#[tokio::test]
async fn test_force_key_auth_disabled_strips_invalid_or_expired_player_key_from_modern_forwarding()
{
    use arc_swap::ArcSwap;
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig, ServerConfig};
    use mc_protocol::forwarding::{verify_modern_forwarding_data, MODERN_FORWARDING_CHANNEL};
    use mc_protocol::{
        offline_player_uuid, HandshakePacket, LoginPluginRequestPacket, LoginPluginResponsePacket,
        LoginStartPacket, LoginSuccessPacket, MinecraftCodec, NextState, PlayerKey, RawPacket,
        SetCompressionPacket,
    };
    use mc_proxy_core::{MojangClient, ProxyServer, Router, SessionRegistry};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::{oneshot, watch};
    use tokio::time::{timeout, Duration};
    use tokio_util::codec::Framed;

    let secret = "modern-key-strip-secret-32-chars!!";
    for proto in [759, 760] {
        let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
        let backend_addr = backend_listener.local_addr().expect("b addr");
        let (fwd_tx, fwd_rx) = oneshot::channel::<(u32, bool)>();
        let fwd_tx = Arc::new(Mutex::new(Some(fwd_tx)));
        let expected_uuid = offline_player_uuid("SpoofKeyUser");
        let secret_copy = secret.to_string();

        tokio::spawn(async move {
            let (sock, _) = backend_listener.accept().await.expect("accept b");
            let mut bf = Framed::new(sock, MinecraftCodec::new());
            let _hs = bf.next().await;
            let _ls = bf.next().await;

            // Request Modern Forwarding v3 max supported
            let req = LoginPluginRequestPacket {
                message_id: 77,
                channel: MODERN_FORWARDING_CHANNEL.to_string(),
                data: vec![3],
            };
            bf.send(RawPacket::new(
                LoginPluginRequestPacket::PACKET_ID,
                req.encode(),
            ))
            .await
            .expect("send fwd req");

            let resp_raw = bf
                .next()
                .await
                .expect("fwd resp item")
                .expect("fwd resp pkt");
            assert_eq!(resp_raw.id(), LoginPluginResponsePacket::PACKET_ID);
            let resp = LoginPluginResponsePacket::decode(resp_raw.payload().clone())
                .expect("decode fwd resp");
            assert!(resp.successful);

            let parsed = verify_modern_forwarding_data(secret_copy.as_bytes(), &resp.data)
                .expect("verify modern forwarding");
            if let Some(tx) = fwd_tx.lock().expect("lock").take() {
                let _ = tx.send((parsed.version, parsed.player_key.is_some()));
            }

            let ls_ok =
                LoginSuccessPacket::new(expected_uuid, "SpoofKeyUser".to_string(), Vec::new());
            bf.send(RawPacket::new(
                LoginSuccessPacket::PACKET_ID,
                ls_ok.encode_for_protocol(proto),
            ))
            .await
            .expect("send login success");
        });

        let mut servers = HashMap::new();
        servers.insert(
            "lobby".to_string(),
            ServerConfig::new(backend_addr.to_string()),
        );
        let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
            bind_address: "127.0.0.1:0".to_string(),
            online_mode: false,
            force_key_authentication: false,
            servers,
            routing: RoutingConfig {
                try_servers: vec!["lobby".to_string()],
                ..Default::default()
            },
            forwarding: ForwardingConfig {
                mode: ForwardingMode::Modern,
                secret: secret.to_string(),
                secret_file: None,
            },
            ..Default::default()
        }));
        let router = Arc::new(Router::new(cfg.clone()));
        let registry = Arc::new(SessionRegistry::new());
        let mojang = Arc::new(MojangClient::default());
        let listener = ProxyServer::create_listener("127.0.0.1:0".parse().expect("a"), &cfg.load())
            .expect("listener");
        let proxy_addr = listener.local_addr().expect("p addr");
        let proxy = ProxyServer::new_in_dir(
            cfg,
            router,
            registry,
            mojang,
            std::env::temp_dir().join("thredox-test-sandbox"),
        )
        .expect("proxy");
        let (sd_tx, sd_rx) = watch::channel(false);
        tokio::spawn(async move {
            let _ = proxy.run(listener, sd_rx).await;
        });

        let stream = TcpStream::connect(proxy_addr).await.expect("connect");
        let mut cf = Framed::new(stream, MinecraftCodec::new());
        cf.send(RawPacket::new(
            HandshakePacket::PACKET_ID,
            HandshakePacket {
                protocol_version: proto,
                server_address: "127.0.0.1".to_string(),
                server_port: proxy_addr.port(),
                next_state: NextState::Login,
            }
            .encode(),
        ))
        .await
        .expect("send hs");
        cf.send(RawPacket::new(
            LoginStartPacket::PACKET_ID,
            LoginStartPacket {
                username: "SpoofKeyUser".to_string(),
                player_uuid: (proto == 760).then_some(expected_uuid),
                player_key: Some(PlayerKey {
                    expiry_epoch_ms: 4_102_444_800_000,
                    public_key: vec![0x30, 0x82, 0x01, 0x22],
                    signature: vec![0xDE; 128],
                }),
            }
            .encode_for_protocol(proto),
        ))
        .await
        .expect("send ls");

        let client_ls = loop {
            let pkt = timeout(Duration::from_secs(3), cf.next())
                .await
                .expect("client login timeout")
                .expect("client stream")
                .expect("client pkt");
            if pkt.id() == SetCompressionPacket::PACKET_ID {
                let comp = SetCompressionPacket::decode(pkt.payload().clone())
                    .expect("decode compression");
                cf.codec_mut().set_compression(Some(comp.threshold));
                continue;
            }
            break pkt;
        };
        assert_eq!(client_ls.id(), LoginSuccessPacket::PACKET_ID);

        let (fwd_ver, has_key) = timeout(Duration::from_secs(2), fwd_rx)
            .await
            .expect("fwd timeout")
            .expect("fwd rx");
        assert_eq!(
            fwd_ver, 1,
            "Invalid player_key must downgrade forwarding cleanly to v1"
        );
        assert!(
            !has_key,
            "Forged or unverified player_key MUST NOT leak into Modern Forwarding when force_key_authentication = false"
        );

        let _ = sd_tx.send(true);
    }
}

#[tokio::test]
async fn test_unsupported_protocol_versions_rejected_cleanly_on_login_and_transfer() {
    use arc_swap::ArcSwap;
    use futures_util::{SinkExt, StreamExt};
    use mc_config::ProxyConfig;
    use mc_protocol::{
        extract_text_from_json, ConnectionState, HandshakePacket, MinecraftCodec, NextState,
        PacketRegistry, RawPacket, StatusResponsePacket,
    };
    use mc_proxy_core::{MojangClient, ProxyServer, Router, SessionRegistry};
    use std::sync::Arc;
    use tokio::net::TcpStream;
    use tokio::sync::watch;
    use tokio::time::{timeout, Duration};
    use tokio_util::codec::Framed;

    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
        bind_address: "127.0.0.1:0".to_string(),
        online_mode: false,
        accepts_transfers: true,
        ..Default::default()
    }));
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let mojang = Arc::new(MojangClient::default());
    let listener = ProxyServer::create_listener("127.0.0.1:0".parse().expect("a"), &cfg.load())
        .expect("listener");
    let proxy_addr = listener.local_addr().expect("addr");
    let proxy = ProxyServer::new_in_dir(
        cfg,
        router,
        registry,
        mojang,
        std::env::temp_dir().join("thredox-test-sandbox"),
    )
    .expect("proxy");
    let expected_msg = proxy.i18n().tr(None, "error.outdated-client", &[]);
    let (sd_tx, sd_rx) = watch::channel(false);
    tokio::spawn(async move {
        let _ = proxy.run(listener, sd_rx).await;
    });

    for (proto, state) in [
        (778, NextState::Login),
        (9999, NextState::Login),
        (3, NextState::Login),
        (778, NextState::Transfer),
    ] {
        let stream = TcpStream::connect(proxy_addr).await.expect("connect");
        let mut cf = Framed::new(stream, MinecraftCodec::new());
        cf.send(RawPacket::new(
            HandshakePacket::PACKET_ID,
            HandshakePacket {
                protocol_version: proto,
                server_address: "127.0.0.1".to_string(),
                server_port: proxy_addr.port(),
                next_state: state,
            }
            .encode(),
        ))
        .await
        .expect("send hs");

        let disc = timeout(Duration::from_secs(2), cf.next())
            .await
            .expect("disconnect timeout")
            .expect("disconnect item")
            .expect("disconnect pkt");
        assert_eq!(
            disc.id(),
            PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Login, proto)
        );
        let mut s = &disc.payload()[..];
        let json_str = mc_protocol::read_string(&mut s, 32767).expect("read reason");
        assert!(extract_text_from_json(&json_str).contains(&expected_msg));
    }

    // Status (SLP) for protocol 778 must still succeed cleanly
    let slp_stream = TcpStream::connect(proxy_addr).await.expect("connect slp");
    let mut slp = Framed::new(slp_stream, MinecraftCodec::new());
    slp.send(RawPacket::new(
        HandshakePacket::PACKET_ID,
        HandshakePacket {
            protocol_version: 778,
            server_address: "127.0.0.1".to_string(),
            server_port: proxy_addr.port(),
            next_state: NextState::Status,
        }
        .encode(),
    ))
    .await
    .expect("send slp hs");
    slp.send(RawPacket::new(0x00, bytes::Bytes::new()))
        .await
        .expect("send status req");
    let resp_pkt = timeout(Duration::from_secs(2), slp.next())
        .await
        .expect("slp timeout")
        .expect("slp item")
        .expect("slp pkt");
    let status = StatusResponsePacket::decode(resp_pkt.payload().clone()).expect("decode slp");
    assert!(status.json_response.contains("777"));

    let _ = sd_tx.send(true);
}

#[tokio::test]
async fn test_allow_server_listings_privacy_filter_in_slp_sample() {
    use bytes::{BufMut, BytesMut};
    use futures_util::{SinkExt, StreamExt};
    use mc_config::ProxyConfig;
    use mc_protocol::{
        HandshakePacket, MinecraftCodec, NextState, RawPacket, StatusResponsePacket,
    };
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::mojang::MojangClient;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::registry::{AcquireSessionOutcome, PlayerInfo};
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::session::{track_client_settings_packet, SessionHandler};
    use mc_proxy_core::ProxyServer;
    use std::net::SocketAddr;
    use tokio::net::TcpStream;
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    fn build_client_info_payload(locale: &str, proto: i32, allow_listings: bool) -> bytes::Bytes {
        let mut buf = BytesMut::with_capacity(32);
        mc_protocol::write_string(&mut buf, locale);
        buf.put_i8(8);
        mc_protocol::write_varint(&mut buf, 0);
        buf.put_u8(1);
        buf.put_u8(0x7F);
        if proto >= 107 {
            mc_protocol::write_varint(&mut buf, 1);
        }
        if proto >= 755 {
            buf.put_u8(0);
        }
        if proto >= 757 {
            buf.put_u8(u8::from(allow_listings));
        }
        if proto >= 768 {
            mc_protocol::write_varint(&mut buf, 0);
        }
        buf.freeze()
    }

    let cfg = Arc::new(arc_swap::ArcSwap::from_pointee(ProxyConfig {
        online_mode: false,
        sample_players_in_ping: true,
        ..Default::default()
    }));
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let addr: SocketAddr = "127.0.0.1:41001".parse().expect("addr");

    let hidden_id = Uuid::new_v4();
    let visible_id = Uuid::new_v4();
    let legacy_id = Uuid::new_v4();

    assert!(matches!(
        registry.try_acquire_session(
            PlayerInfo {
                uuid: hidden_id,
                username: "PrivatePlayer".to_string(),
                current_server: "lobby".to_string(),
                client_addr: addr,
                ping_ms: 10,
            },
            765,
            false,
        ),
        AcquireSessionOutcome::Acquired { .. }
    ));
    assert!(matches!(
        registry.try_acquire_session(
            PlayerInfo {
                uuid: visible_id,
                username: "PublicPlayer".to_string(),
                current_server: "lobby".to_string(),
                client_addr: addr,
                ping_ms: 10,
            },
            777,
            false,
        ),
        AcquireSessionOutcome::Acquired { .. }
    ));
    assert!(matches!(
        registry.try_acquire_session(
            PlayerInfo {
                uuid: legacy_id,
                username: "Legacy116Player".to_string(),
                current_server: "lobby".to_string(),
                client_addr: addr,
                ping_ms: 10,
            },
            754,
            false,
        ),
        AcquireSessionOutcome::Acquired { .. }
    ));

    let tracker = SessionStateTracker::new();
    track_client_settings_packet(
        &tracker,
        Some(&registry),
        hidden_id,
        &build_client_info_payload("en_us", 765, false),
    );
    track_client_settings_packet(
        &tracker,
        Some(&registry),
        visible_id,
        &build_client_info_payload("tr_tr", 777, true),
    );
    track_client_settings_packet(
        &tracker,
        Some(&registry),
        legacy_id,
        &build_client_info_payload("en_us", 754, false),
    );

    assert!(!registry.allows_server_listings(&hidden_id));
    assert!(registry.allows_server_listings(&visible_id));
    assert!(
        registry.allows_server_listings(&legacy_id),
        "protocols < 757 must default allow_server_listings to true"
    );

    let event_bus = Arc::new(EventBus::new());
    let plugin_mgr = Arc::new(PluginManager::new(
        event_bus.clone(),
        Arc::new(Scheduler::new()),
    ));
    let session_handler = Arc::new(SessionHandler::new(
        cfg.clone(),
        router,
        registry.clone(),
        Arc::new(mc_protocol::RsaKeyManager::generate().expect("rsa")),
        Arc::new(MojangClient::default()),
        event_bus,
        plugin_mgr,
        None,
    ));

    let listener = ProxyServer::create_listener("127.0.0.1:0".parse().expect("a"), &cfg.load())
        .expect("listener");
    let proxy_addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        if let Ok((stream, c_addr)) = listener.accept().await {
            let _ = session_handler.handle_connection(stream, c_addr).await;
        }
    });

    let slp_stream = TcpStream::connect(proxy_addr).await.expect("connect");
    let mut slp = Framed::new(slp_stream, MinecraftCodec::new());
    slp.send(RawPacket::new(
        HandshakePacket::PACKET_ID,
        HandshakePacket {
            protocol_version: 777,
            server_address: "127.0.0.1".to_string(),
            server_port: proxy_addr.port(),
            next_state: NextState::Status,
        }
        .encode(),
    ))
    .await
    .expect("hs");
    slp.send(RawPacket::new(0x00, bytes::Bytes::new()))
        .await
        .expect("status");

    let resp_pkt = timeout(Duration::from_secs(2), slp.next())
        .await
        .expect("slp timeout")
        .expect("slp item")
        .expect("slp pkt");
    let status = StatusResponsePacket::decode(resp_pkt.payload().clone()).expect("decode slp");
    let parsed: serde_json::Value = serde_json::from_str(&status.json_response).expect("json");
    assert_eq!(parsed["players"]["online"], 3);
    let sample_names: Vec<&str> = parsed["players"]["sample"]
        .as_array()
        .expect("sample array")
        .iter()
        .filter_map(|v| v["name"].as_str())
        .collect();
    assert!(!sample_names.contains(&"PrivatePlayer"));
    assert!(sample_names.contains(&"PublicPlayer"));
    assert!(sample_names.contains(&"Legacy116Player"));
}

#[tokio::test]
async fn test_ping_passthrough_ttl_cache_coalesces_five_pings_to_one_backend_tcp() {
    use futures_util::{SinkExt, StreamExt};
    use mc_config::schema::PingPassthroughConfig;
    use mc_config::{ProxyConfig, ServerConfig};
    use mc_protocol::{
        HandshakePacket, MinecraftCodec, NextState, RawPacket, StatusResponsePacket,
    };
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::mojang::MojangClient;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::SessionHandler;
    use mc_proxy_core::ProxyServer;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::{timeout, Instant};
    use tokio_util::codec::Framed;

    let backend_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind backend");
    let backend_addr = backend_listener.local_addr().expect("backend addr");
    let backend_accepts = Arc::new(AtomicUsize::new(0));
    let backend_accepts_srv = Arc::clone(&backend_accepts);

    tokio::spawn(async move {
        while let Ok((stream, _)) = backend_listener.accept().await {
            backend_accepts_srv.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut framed = Framed::new(stream, MinecraftCodec::new());
                let _ = framed.next().await;
                let _ = framed.next().await;
                let resp = StatusResponsePacket {
                    json_response: "{\"description\":{\"text\":\"Cached Passthrough MOTD\"},\"players\":{\"max\":123,\"online\":7,\"sample\":[]},\"version\":{\"name\":\"26.3\",\"protocol\":777}}".to_string(),
                };
                let _ = framed.send(RawPacket::new(0x00, resp.encode())).await;
            });
        }
    });

    let mut cfg = ProxyConfig {
        online_mode: false,
        ping_passthrough: PingPassthroughConfig::Simple("ALL".to_string()),
        ..Default::default()
    };
    cfg.servers.insert(
        "lobby".to_string(),
        ServerConfig::new(backend_addr.to_string()),
    );
    cfg.routing.try_servers = vec!["lobby".to_string()];

    let cfg_arc = Arc::new(arc_swap::ArcSwap::from_pointee(cfg));
    let router = Arc::new(Router::new(cfg_arc.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let plugin_mgr = Arc::new(PluginManager::new(
        event_bus.clone(),
        Arc::new(Scheduler::new()),
    ));
    let session_handler = Arc::new(SessionHandler::new(
        cfg_arc.clone(),
        router,
        registry,
        Arc::new(mc_protocol::RsaKeyManager::generate().expect("rsa")),
        Arc::new(MojangClient::default()),
        event_bus,
        plugin_mgr,
        None,
    ));

    let proxy_listener =
        ProxyServer::create_listener("127.0.0.1:0".parse().expect("a"), &cfg_arc.load())
            .expect("proxy listener");
    let proxy_addr = proxy_listener.local_addr().expect("proxy addr");
    tokio::spawn(async move {
        while let Ok((stream, c_addr)) = proxy_listener.accept().await {
            let h = Arc::clone(&session_handler);
            tokio::spawn(async move {
                let _ = h.handle_connection(stream, c_addr).await;
            });
        }
    });

    let started = Instant::now();
    for _ in 0..5 {
        let s = TcpStream::connect(proxy_addr).await.expect("connect proxy");
        let mut framed = Framed::new(s, MinecraftCodec::new());
        framed
            .send(RawPacket::new(
                HandshakePacket::PACKET_ID,
                HandshakePacket {
                    protocol_version: 777,
                    server_address: "127.0.0.1".to_string(),
                    server_port: proxy_addr.port(),
                    next_state: NextState::Status,
                }
                .encode(),
            ))
            .await
            .expect("hs");
        framed
            .send(RawPacket::new(0x00, bytes::Bytes::new()))
            .await
            .expect("req");
        let pkt = timeout(Duration::from_secs(2), framed.next())
            .await
            .expect("timeout")
            .expect("item")
            .expect("pkt");
        let resp = StatusResponsePacket::decode(pkt.payload().clone()).expect("decode");
        assert!(resp.json_response.contains("Cached Passthrough MOTD"));
    }
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "5 cached pings should finish rapidly"
    );
    assert_eq!(
        backend_accepts.load(Ordering::SeqCst),
        1,
        "5 SLP requests within TTL must open only 1 backend TCP connection"
    );
}

#[tokio::test]
async fn test_read_timeout_zero_disables_play_bridge_timeout() {
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{ProxyConfig, ServerConfig};
    use mc_protocol::forwarding::PlayerProfile;
    use mc_protocol::{MinecraftCodec, RawPacket};
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::mojang::MojangClient;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::play_phase::{run_play_bridge_with_handler, BridgeContext};
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::session::SessionHandler;
    use std::sync::atomic::AtomicBool;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::mpsc;
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind c");
    let client_addr = client_listener.local_addr().expect("addr c");
    let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
    let backend_addr = backend_listener.local_addr().expect("addr b");

    let (c_srv_res, b_cli_res, c_peer_res, b_side_res) = tokio::join!(
        client_listener.accept(),
        backend_listener.accept(),
        TcpStream::connect(client_addr),
        TcpStream::connect(backend_addr),
    );
    let (c_proxy_side, peer_addr) = c_srv_res.expect("accept c");
    let (b_server_side, _) = b_cli_res.expect("accept b");
    let client_peer = c_peer_res.expect("connect c");
    let b_proxy_side = b_side_res.expect("connect b");

    let mut cfg = ProxyConfig {
        online_mode: false,
        ..Default::default()
    };
    cfg.security.read_timeout_secs = 0;
    cfg.servers.insert(
        "lobby".to_string(),
        ServerConfig::new(backend_addr.to_string()),
    );
    cfg.routing.try_servers = vec!["lobby".to_string()];

    let cfg_arc = Arc::new(arc_swap::ArcSwap::from_pointee(cfg));
    let router = Arc::new(Router::new(cfg_arc.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let plugin_mgr = Arc::new(PluginManager::new(
        event_bus.clone(),
        Arc::new(Scheduler::new()),
    ));
    let session_handler = Arc::new(SessionHandler::new(
        cfg_arc,
        router,
        registry,
        Arc::new(mc_protocol::RsaKeyManager::generate().expect("rsa")),
        Arc::new(MojangClient::default()),
        event_bus,
        plugin_mgr,
        None,
    ));

    let (_tx, rx) = mpsc::channel(8);
    let mut backend_srv = mc_proxy_core::router::BackendServer::new(
        "lobby".to_string(),
        backend_addr.to_string(),
        false,
        None,
    );

    let bridge_task = tokio::spawn(async move {
        let mut client_framed =
            Framed::new(DynamicStream::new(c_proxy_side), MinecraftCodec::new());
        let mut backend_framed = Framed::new(b_proxy_side, MinecraftCodec::new());
        let profile = PlayerProfile {
            id: Uuid::new_v4(),
            name: "IdlePlayer".to_string(),
            properties: Vec::new(),
        };
        let tracker = SessionStateTracker::new();
        tracker.set_already_in_play(true);
        let ctx = BridgeContext {
            current_server: &mut backend_srv,
            profile: &profile,
            client_addr: peer_addr,
            protocol_version: 765,
            is_switching: Arc::new(AtomicBool::new(false)),
            tracker: &tracker,
            forge_token: None,
        };
        run_play_bridge_with_handler(
            session_handler,
            &mut client_framed,
            &mut backend_framed,
            ctx,
            rx,
        )
        .await
    });

    // Wait 2.1 seconds with zero traffic; read_timeout = 0 must NOT disconnect
    tokio::time::sleep(Duration::from_millis(2100)).await;
    assert!(
        !bridge_task.is_finished(),
        "read_timeout=0 session must stay alive past 2 seconds of idle silence"
    );

    let mut client_framed = Framed::new(client_peer, MinecraftCodec::new());
    let mut backend_framed = Framed::new(b_server_side, MinecraftCodec::new());
    client_framed
        .send(RawPacket::new(0x16, vec![1, 2, 3, 4]))
        .await
        .expect("send test packet");
    let forwarded = timeout(Duration::from_secs(2), backend_framed.next())
        .await
        .expect("backend recv timeout")
        .expect("backend recv item")
        .expect("backend recv pkt");
    assert_eq!(forwarded.id(), 0x16);
    assert_eq!(forwarded.payload(), &[1, 2, 3, 4][..]);

    bridge_task.abort();
}

#[test]
fn test_ip_rate_limiter_updates_on_config_hot_reload() {
    use mc_config::ConfigManager;
    use mc_proxy_core::command::CommandRegistry;
    use mc_proxy_core::{reload_and_sync_proxy_state, I18nCatalog, IpRateLimiter};
    use std::net::{IpAddr, Ipv4Addr};

    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg_path = tmp.path().join("proxy.toml");
    let initial_toml = r#"
config-version = "0.1.0"
bind = "127.0.0.1:25565"
online-mode = false

[servers]
lobby = "127.0.0.1:25566"
try = ["lobby"]

[security]
rate-limit-per-second = 1
rate-limit-burst = 1
"#;
    std::fs::write(&cfg_path, initial_toml).expect("write initial");

    let cm = ConfigManager::load_from_file(&cfg_path).expect("load");
    let arc_cfg = cm.arc_swap();
    let router = Router::new(arc_cfg.clone());
    let registry = SessionRegistry::new();
    let cmd_reg = CommandRegistry::new();
    let i18n = I18nCatalog::new(arc_cfg.clone(), tmp.path().to_path_buf());
    let rate_limiter = IpRateLimiter::new(
        cm.get().security.rate_limit_per_second,
        cm.get().security.rate_limit_burst,
    );

    let ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7));
    assert!(rate_limiter.check(ip).is_ok());
    assert!(rate_limiter.check(ip).is_err());

    let updated_toml = initial_toml
        .replace("rate-limit-per-second = 1", "rate-limit-per-second = 25")
        .replace("rate-limit-burst = 1", "rate-limit-burst = 5");
    std::fs::write(&cfg_path, updated_toml).expect("write updated");

    let reloaded = reload_and_sync_proxy_state(
        &cm,
        tmp.path(),
        &router,
        &registry,
        &cmd_reg,
        &rate_limiter,
        &i18n,
    )
    .expect("reload");
    assert_eq!(reloaded.security.rate_limit_per_second, 25);
    assert_eq!(reloaded.security.rate_limit_burst, 5);
    assert_eq!(rate_limiter.current_limits(), (25, 5));
    for _ in 0..4 {
        assert!(rate_limiter.check(ip).is_ok());
    }
    assert!(rate_limiter.check(ip).is_err());
}

#[test]
fn test_mojang_has_joined_url_percent_encodes_ipv6_and_query_params() {
    use mc_proxy_core::mojang::MojangClient;

    let client = MojangClient::new("https://sessionserver.example.invalid");
    let ipv6_url = client.build_has_joined_url("Steve_01", "-1a2b3c", Some("2001:db8::1"));
    assert_eq!(
        ipv6_url,
        "https://sessionserver.example.invalid/session/minecraft/hasJoined?username=Steve_01&serverId=-1a2b3c&ip=2001%3Adb8%3A%3A1"
    );

    let zone_url = client.build_has_joined_url("a&b=c", "hash+1/2?", Some("fe80::1%eth0"));
    assert_eq!(
        zone_url,
        "https://sessionserver.example.invalid/session/minecraft/hasJoined?username=a%26b%3Dc&serverId=hash%2B1%2F2%3F&ip=fe80%3A%3A1%25eth0"
    );
}

#[tokio::test]
async fn test_legacy_0xfe_beta_vs_1_4_to_1_6_ping_wire_formats() {
    use mc_config::{ProxyConfig, StatusConfig};
    use mc_proxy_core::session::handshake::{
        detect_initial_handshake_stream, handle_legacy_ping_bytes, InitialHandshakeStream,
    };
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::timeout;

    let cfg = Arc::new(ProxyConfig {
        status: StatusConfig {
            motd: "§aWelcome Beta §bProxy\nSecond line".to_string(),
            max_players: 250,
            version_name: "1.7.2-26.3".to_string(),
            protocol_version: 777,
            ..Default::default()
        },
        ..Default::default()
    });
    let registry = Arc::new(SessionRegistry::new());

    async fn read_legacy_utf16be(client_ref: &mut TcpStream) -> String {
        let mut raw = Vec::new();
        let mut tmp = [0u8; 512];
        loop {
            let n = timeout(Duration::from_secs(2), client_ref.read(&mut tmp))
                .await
                .expect("legacy ping read timeout")
                .expect("legacy ping read");
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&tmp[..n]);
        }
        assert_eq!(raw[0], 0xFF, "Response must start with 0xFF");
        let char_len = u16::from_be_bytes([raw[1], raw[2]]) as usize;
        let units: Vec<u16> = raw[3..3 + char_len * 2]
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_be_bytes)
            .collect();
        String::from_utf16(&units).expect("valid utf16be")
    }

    // 1. Beta 1.3 single-byte [0xFE] ping -> motd§online§max
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (c_res, s_res) = tokio::join!(TcpStream::connect(addr), listener.accept());
    let mut client_beta = c_res.expect("c beta");
    let (server_beta, _) = s_res.expect("s beta");
    client_beta.write_all(&[0xFE]).await.expect("write 0xFE");
    let cfg_b = cfg.clone();
    let reg_b = registry.clone();
    let srv_b = tokio::spawn(async move {
        match detect_initial_handshake_stream(server_beta, Duration::from_secs(2), 1024, 1024)
            .await
            .expect("detect beta")
        {
            InitialHandshakeStream::LegacyPing(mut legacy) => {
                handle_legacy_ping_bytes(&mut legacy.stream, &legacy.initial_bytes, &cfg_b, &reg_b)
                    .await
                    .expect("handle beta ping");
            }
            InitialHandshakeStream::Modern(_) => panic!("Expected LegacyPing for 0xFE"),
        }
    });
    let decoded_beta = read_legacy_utf16be(&mut client_beta).await;
    srv_b.await.expect("join beta");
    assert!(
        !decoded_beta.starts_with("§1\0"),
        "Beta ping must not include §1\\0 prefix: {decoded_beta:?}"
    );
    let beta_parts: Vec<&str> = decoded_beta.split('§').collect();
    assert_eq!(
        beta_parts,
        vec!["Welcome Beta Proxy", "0", "250"],
        "Beta ping must return plain motd§online§max"
    );

    // 2. 1.4-1.5 [0xFE, 0x01] and 1.6 MC|PingHost [0xFE, 0x01, 0xFA, ...] -> §1\0127\0<ver>\0<motd>\0<online>\0<max>
    for payload in [
        vec![0xFE, 0x01],
        vec![0xFE, 0x01, 0xFA, 0x00, 0x0B, 0x00, b'M'],
    ] {
        let (c_res, s_res) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let mut client_16 = c_res.expect("c 16");
        let (server_16, _) = s_res.expect("s 16");
        client_16
            .write_all(&payload)
            .await
            .expect("write 0xFE 0x01");
        let cfg_16 = cfg.clone();
        let reg_16 = registry.clone();
        let srv_16 = tokio::spawn(async move {
            match detect_initial_handshake_stream(server_16, Duration::from_secs(2), 1024, 1024)
                .await
                .expect("detect 1.4-1.6")
            {
                InitialHandshakeStream::LegacyPing(mut legacy) => {
                    handle_legacy_ping_bytes(
                        &mut legacy.stream,
                        &legacy.initial_bytes,
                        &cfg_16,
                        &reg_16,
                    )
                    .await
                    .expect("handle 1.4-1.6 ping");
                }
                InitialHandshakeStream::Modern(_) => panic!("Expected LegacyPing"),
            }
        });
        let decoded_16 = read_legacy_utf16be(&mut client_16).await;
        srv_16.await.expect("join 1.4-1.6");
        let parts: Vec<&str> = decoded_16.split('\0').collect();
        assert_eq!(
            parts,
            vec![
                "§1",
                "127",
                "1.7.2-26.3",
                "§aWelcome Beta §bProxy",
                "0",
                "250"
            ]
        );
    }
}

#[tokio::test]
async fn test_login_success_rejects_wrong_ack_packet_and_shares_proxy_session_id() {
    use arc_swap::ArcSwap;
    use bytes::Bytes;
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{ProxyConfig, RoutingConfig, ServerConfig};
    use mc_protocol::{
        offline_player_uuid, CookieResponsePacket, HandshakePacket, LoginStartPacket,
        LoginSuccessPacket, MinecraftCodec, NextState, PacketRegistry, RawPacket,
    };
    use mc_proxy_core::event::ProxyEvent;
    use mc_proxy_core::mojang::MojangClient;
    use mc_proxy_core::server::ProxyServer;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::{watch, Mutex};
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    let backend_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind backend");
    let backend_addr = backend_listener.local_addr().expect("backend addr");
    let backend_entered_config = Arc::new(AtomicBool::new(false));
    let backend_flag = backend_entered_config.clone();

    let backend_task = tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = backend_listener.accept().await else {
                break;
            };
            let flag = backend_flag.clone();
            tokio::spawn(async move {
                let mut framed = Framed::new(sock, MinecraftCodec::new());
                let Some(Ok(hs_pkt)) = framed.next().await else {
                    return;
                };
                let Ok(hs) = HandshakePacket::decode(hs_pkt.payload().clone()) else {
                    return;
                };
                let proto = hs.protocol_version;
                let Some(Ok(ls_pkt)) = framed.next().await else {
                    return;
                };
                let Ok(ls) = LoginStartPacket::decode_versioned(ls_pkt.payload().clone(), proto)
                else {
                    return;
                };
                let uuid = ls
                    .player_uuid
                    .unwrap_or_else(|| offline_player_uuid(&ls.username));
                let succ = LoginSuccessPacket {
                    uuid,
                    username: ls.username.clone(),
                    properties: vec![],
                    strict_error_handling: true,
                    session_id: (proto >= 776).then(Uuid::new_v4),
                };
                let _ = framed
                    .send(RawPacket::new(
                        LoginSuccessPacket::PACKET_ID,
                        succ.encode_for_protocol(proto),
                    ))
                    .await;
                if let Some(Ok(ack)) = framed.next().await {
                    if ack.id() == 0x03 {
                        let finish_cfg_id = PacketRegistry::clientbound_finish_configuration(proto);
                        let _ = framed
                            .send(RawPacket::new(finish_cfg_id, Bytes::new()))
                            .await;
                        if let Ok(Some(Ok(_cfg_pkt))) =
                            timeout(Duration::from_millis(250), framed.next()).await
                        {
                            flag.store(true, Ordering::SeqCst);
                        }
                    }
                }
            });
        }
    });

    let mut servers = HashMap::new();
    servers.insert(
        "lobby".to_string(),
        ServerConfig::new(backend_addr.to_string()),
    );
    let mut proxy_cfg = ProxyConfig {
        servers,
        routing: RoutingConfig {
            try_servers: vec!["lobby".to_string()],
            ..Default::default()
        },
        ..Default::default()
    };
    proxy_cfg.compression.threshold = -1;
    let cfg = Arc::new(ArcSwap::from_pointee(proxy_cfg));
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let mojang = Arc::new(MojangClient::default());
    let tmp = tempfile::tempdir().expect("tempdir");
    let listener = ProxyServer::create_listener("127.0.0.1:0".parse().expect("addr"), &cfg.load())
        .expect("proxy listener");
    let proxy_addr = listener.local_addr().expect("proxy addr");
    let proxy = ProxyServer::new_in_dir(cfg, router, registry, mojang, tmp.path().to_path_buf())
        .expect("proxy");

    type RecordedCookieLog = Arc<Mutex<Vec<(String, Option<Vec<u8>>)>>>;
    let recorded_cookies: RecordedCookieLog = Arc::new(Mutex::new(Vec::new()));
    let cookies_ref = recorded_cookies.clone();
    proxy
        .event_bus()
        .register_sync(0, move |ev| {
            if let ProxyEvent::CookieReceive { key, payload, .. } = ev {
                if let Ok(mut guard) = cookies_ref.try_lock() {
                    guard.push((key.clone(), payload.clone()));
                }
            }
        })
        .await;

    let (sd_tx, sd_rx) = watch::channel(false);
    let proxy_handle = tokio::spawn(async move {
        let _ = proxy.run(listener, sd_rx).await;
    });
    tokio::time::sleep(Duration::from_millis(50)).await;

    async fn send_hs_and_login_start(
        framed: &mut Framed<TcpStream, MinecraftCodec>,
        proto: i32,
        name: &str,
    ) -> LoginSuccessPacket {
        let hs = HandshakePacket {
            protocol_version: proto,
            server_address: "127.0.0.1".to_string(),
            server_port: 25565,
            next_state: NextState::Login,
        };
        let ls = LoginStartPacket {
            username: name.to_string(),
            player_uuid: Some(offline_player_uuid(name)),
            player_key: None,
        };
        let hs_bytes = hs.encode();
        let ls_bytes = ls.encode_for_protocol(proto);
        framed
            .send(RawPacket::new(0x00, hs_bytes))
            .await
            .expect("send hs");
        framed
            .send(RawPacket::new(0x00, ls_bytes))
            .await
            .expect("send login start");
        let succ_pkt = timeout(Duration::from_secs(2), framed.next())
            .await
            .expect("login success timeout")
            .expect("login success eof")
            .expect("login success pkt");
        assert_eq!(succ_pkt.id(), LoginSuccessPacket::PACKET_ID);
        LoginSuccessPacket::decode_versioned(succ_pkt.payload().clone(), proto)
            .expect("decode login success")
    }

    // 1. 1.20.4 (765) sends 0x00 instead of LoginAcknowledged (0x03) -> rejected before Config
    {
        let sock = TcpStream::connect(proxy_addr).await.expect("connect 765");
        let mut c = Framed::new(sock, MinecraftCodec::new());
        let _ = send_hs_and_login_start(&mut c, 765, "BadAck765").await;
        c.send(RawPacket::new(0x00, Bytes::new()))
            .await
            .expect("send bad 0x00");
        let next = timeout(Duration::from_secs(2), c.next())
            .await
            .expect("close timeout");
        assert!(
            !matches!(next, Some(Ok(_))),
            "765 client sending 0x00 must not enter Configuration: {next:?}"
        );
    }

    // 2. 26.3 (777) sends 0x99 instead of LoginAcknowledged (0x03) -> rejected before Config
    {
        let sock = TcpStream::connect(proxy_addr)
            .await
            .expect("connect 777 bad");
        let mut c = Framed::new(sock, MinecraftCodec::new());
        let _ = send_hs_and_login_start(&mut c, 777, "BadAck777").await;
        c.send(RawPacket::new(0x99, Bytes::new()))
            .await
            .expect("send bad 0x99");
        let next = timeout(Duration::from_secs(2), c.next())
            .await
            .expect("close timeout");
        assert!(
            !matches!(next, Some(Ok(_))),
            "777 client sending 0x99 must not enter Configuration: {next:?}"
        );
    }
    assert!(
        !backend_entered_config.load(Ordering::SeqCst),
        "Rejected clients must never trigger Configuration packet forwarding"
    );

    // 3. Two distinct 26.3 (777) players receive identical proxy session_id + LoginCookieResponse (0x04) advances to Config
    let sess_a = {
        let sock = TcpStream::connect(proxy_addr).await.expect("connect 777 A");
        let mut c = Framed::new(sock, MinecraftCodec::new());
        let succ = send_hs_and_login_start(&mut c, 777, "PlayerAlpha").await;
        let cookie = CookieResponsePacket {
            key: "test:login_cookie".to_string(),
            payload: Some(b"tok-alpha".to_vec()),
        };
        c.send(RawPacket::new(0x04, cookie.encode()))
            .await
            .expect("send cookie 0x04");
        c.send(RawPacket::new(0x03, Bytes::new()))
            .await
            .expect("send LoginAcknowledged 0x03");
        let cfg_pkt = timeout(Duration::from_secs(2), c.next())
            .await
            .expect("finish cfg timeout")
            .expect("finish cfg eof")
            .expect("finish cfg pkt");
        assert_eq!(
            cfg_pkt.id(),
            PacketRegistry::clientbound_finish_configuration(777)
        );
        succ.session_id.expect("26.3 session_id must be present")
    };
    let sess_b = {
        let sock = TcpStream::connect(proxy_addr).await.expect("connect 777 B");
        let mut c = Framed::new(sock, MinecraftCodec::new());
        let succ = send_hs_and_login_start(&mut c, 777, "PlayerBeta").await;
        c.send(RawPacket::new(0x03, Bytes::new()))
            .await
            .expect("send LoginAcknowledged 0x03");
        let cfg_pkt = timeout(Duration::from_secs(2), c.next())
            .await
            .expect("finish cfg timeout B")
            .expect("finish cfg eof B")
            .expect("finish cfg pkt B");
        assert_eq!(
            cfg_pkt.id(),
            PacketRegistry::clientbound_finish_configuration(777)
        );
        succ.session_id.expect("26.3 session_id B must be present")
    };
    assert_eq!(
        sess_a, sess_b,
        "Two logins on the same ProxyServer must share the same fixed proxy_session_id"
    );
    let cookies = recorded_cookies.lock().await;
    assert_eq!(
        cookies.as_slice(),
        &[("test:login_cookie".to_string(), Some(b"tok-alpha".to_vec()))]
    );

    let _ = sd_tx.send(true);
    let _ = proxy_handle.await;
    backend_task.abort();
}

#[tokio::test]
async fn test_dynamic_stream_slowloris_buffer_cap_write_zero_and_partial_writer() {
    use mc_protocol::{Aes128Cfb8Decryptor, Aes128Cfb8Encryptor};
    use mc_proxy_core::{DynamicStream, MAX_ENCRYPTED_WRITE_BUFFER};
    use std::io;
    use std::pin::Pin;
    use std::task::{Context, Poll, Waker};
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};

    struct AlwaysPendingWriter;
    impl AsyncWrite for AlwaysPendingWriter {
        fn poll_write(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            _buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            Poll::Pending
        }
        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Pending
        }
        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Pending
        }
    }

    struct ZeroWriter {
        pending_first: bool,
    }
    impl AsyncWrite for ZeroWriter {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            _buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            if self.pending_first {
                self.pending_first = false;
                Poll::Pending
            } else {
                Poll::Ready(Ok(0))
            }
        }
        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    struct PartialWriter {
        written: Vec<u8>,
        step_idx: usize,
        interleave_pending: bool,
        pending_next: bool,
    }
    impl PartialWriter {
        fn new(interleave_pending: bool) -> Self {
            Self {
                written: Vec::new(),
                step_idx: 0,
                interleave_pending,
                pending_next: false,
            }
        }
    }
    impl AsyncWrite for PartialWriter {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            if self.interleave_pending && self.pending_next {
                self.pending_next = false;
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            let max_step = (self.step_idx % 7) + 1;
            self.step_idx = self.step_idx.wrapping_add(1);
            let n = buf.len().min(max_step);
            self.written.extend_from_slice(&buf[..n]);
            if self.interleave_pending {
                self.pending_next = true;
            }
            Poll::Ready(Ok(n))
        }
        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    struct SliceReader {
        data: Vec<u8>,
        pos: usize,
    }
    impl AsyncRead for SliceReader {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            if self.pos >= self.data.len() {
                return Poll::Ready(Ok(()));
            }
            let take = (self.data.len() - self.pos).min(buf.remaining()).min(5);
            buf.put_slice(&self.data[self.pos..self.pos + take]);
            self.pos += take;
            Poll::Ready(Ok(()))
        }
    }

    let key = [0x42u8; 16];

    // 1a. Slowloris chunked writes (> 8 MiB) while AlwaysPending -> caps at 8 MiB and returns clean io::Error
    {
        let mut stream = DynamicStream::new(AlwaysPendingWriter);
        stream.enable_encryption(&key);
        let one_mib = vec![0xA5u8; 1024 * 1024];
        for i in 0..8 {
            stream
                .write_all(&one_mib)
                .await
                .unwrap_or_else(|e| panic!("chunk {i} within 8 MiB cap should succeed: {e}"));
        }
        assert_eq!(stream.buffered_write_len(), MAX_ENCRYPTED_WRITE_BUFFER);

        let err = stream
            .write_all(&[0x5Au8])
            .await
            .expect_err("exceeding 8 MiB cap under Poll::Pending must error");
        assert_eq!(err.kind(), io::ErrorKind::WriteZero);
        assert_eq!(stream.buffered_write_len(), MAX_ENCRYPTED_WRITE_BUFFER);
    }

    // 1b. Single > 8 MiB write while AlwaysPending -> immediately rejects without overflowing buffer
    {
        let mut stream = DynamicStream::new(AlwaysPendingWriter);
        stream.enable_encryption(&key);
        let oversized = vec![0x5Au8; MAX_ENCRYPTED_WRITE_BUFFER + 1];
        let err = stream
            .write_all(&oversized)
            .await
            .expect_err("single > 8 MiB write under Poll::Pending must error");
        assert_eq!(err.kind(), io::ErrorKind::WriteZero);
        assert!(stream.buffered_write_len() <= MAX_ENCRYPTED_WRITE_BUFFER);
    }

    // 2. Poll::Ready(Ok(0)) returns io::ErrorKind::WriteZero instead of silently buffering
    {
        let mut cx = Context::from_waker(Waker::noop());

        let mut s_direct = DynamicStream::new(ZeroWriter {
            pending_first: false,
        });
        s_direct.enable_encryption(&key);
        let res = Pin::new(&mut s_direct).poll_write(&mut cx, b"must-not-buffer");
        match res {
            Poll::Ready(Err(err)) => assert_eq!(err.kind(), io::ErrorKind::WriteZero),
            other => panic!("Expected Ready(Err(WriteZero)), got {other:?}"),
        }
        assert_eq!(s_direct.buffered_write_len(), 0);

        let mut s_flush = DynamicStream::new(ZeroWriter {
            pending_first: true,
        });
        s_flush.enable_encryption(&key);
        s_flush
            .write_all(b"buffered-first")
            .await
            .expect("first write buffers while pending");
        assert_eq!(s_flush.buffered_write_len(), b"buffered-first".len());
        let err = s_flush
            .flush()
            .await
            .expect_err("Ok(0) during flush must return WriteZero");
        assert_eq!(err.kind(), io::ErrorKind::WriteZero);
    }

    // 3. Partial writer (1..=7 bytes per call, both direct and with interleaved Pending) preserves exact encrypted payload
    for interleave_pending in [false, true] {
        let mut stream = DynamicStream::new(PartialWriter::new(interleave_pending));
        stream.enable_encryption(&key);

        let payload: Vec<u8> = (0..262_144usize)
            .map(|i| ((i.wrapping_mul(31) ^ (i >> 5)) & 0xFF) as u8)
            .collect();
        let mut offset = 0usize;
        for chunk_len in [137usize, 4096, 65_537, 99_991, 92_383] {
            let end = (offset + chunk_len).min(payload.len());
            stream
                .write_all(&payload[offset..end])
                .await
                .expect("partial write_all");
            offset = end;
        }
        assert_eq!(offset, payload.len());
        stream.flush().await.expect("flush partial writer");
        assert_eq!(stream.buffered_write_len(), 0);

        let ciphertext = stream.into_inner().written;
        assert_eq!(ciphertext.len(), payload.len());

        let mut expected_ct = payload.clone();
        Aes128Cfb8Encryptor::new(&key, &key).encrypt(&mut expected_ct);
        assert_eq!(ciphertext, expected_ct);

        let mut direct_dec = ciphertext.clone();
        Aes128Cfb8Decryptor::new(&key, &key).decrypt(&mut direct_dec);
        assert_eq!(direct_dec, payload);

        let mut reader = DynamicStream::new(SliceReader {
            data: ciphertext,
            pos: 0,
        });
        reader.enable_encryption(&key);
        let mut roundtrip = Vec::with_capacity(payload.len());
        reader
            .read_to_end(&mut roundtrip)
            .await
            .expect("decrypt roundtrip");
        assert_eq!(roundtrip, payload);
    }
}

#[tokio::test]
async fn test_pre_auth_handshake_status_login_oversized_frames_rejected_immediately() {
    use arc_swap::ArcSwap;
    use bytes::{BufMut, Bytes, BytesMut};
    use futures_util::SinkExt;
    use mc_config::{ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig, ServerConfig};
    use mc_protocol::{
        write_varint, HandshakePacket, LoginStartPacket, MinecraftCodec, NextState, ProtocolError,
        RawPacket, RsaKeyManager,
    };
    use mc_proxy_core::command::CommandEngine;
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::mojang::MojangClient;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::plugin_messaging::PluginMessageHandler;
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::{ProxyError, Router, SessionHandler};
    use std::collections::HashMap;
    use tokio::io::AsyncWriteExt;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    async fn run_one_session(
        cfg: Arc<ArcSwap<ProxyConfig>>,
    ) -> (
        std::net::SocketAddr,
        tokio::task::JoinHandle<Result<(), ProxyError>>,
    ) {
        let router = Arc::new(Router::new(cfg.clone()));
        let registry = Arc::new(SessionRegistry::new());
        let event_bus = Arc::new(EventBus::new());
        let scheduler = Arc::new(Scheduler::new());
        let plugin_mgr = Arc::new(PluginManager::new(event_bus.clone(), scheduler));
        let mut handler = SessionHandler::new(
            cfg.clone(),
            router.clone(),
            registry.clone(),
            Arc::new(RsaKeyManager::generate().expect("rsa")),
            Arc::new(MojangClient::default()),
            event_bus,
            plugin_mgr.clone(),
            None,
        );
        handler.command_engine = Arc::new(CommandEngine::new(
            cfg,
            router.clone(),
            registry.clone(),
            plugin_mgr,
        ));
        handler.plugin_message_handler = Arc::new(PluginMessageHandler::new(router, registry));
        let handler = Arc::new(handler);

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let task = tokio::spawn(async move {
            let (sock, peer) = listener.accept().await.expect("accept");
            handler.handle_connection(sock, peer).await
        });
        (addr, task)
    }

    let mut cfg_val = ProxyConfig {
        servers: HashMap::from([("lobby".into(), ServerConfig::new("127.0.0.1:25599"))]),
        routing: RoutingConfig {
            try_servers: vec!["lobby".into()],
            ..Default::default()
        },
        forwarding: ForwardingConfig {
            mode: ForwardingMode::None,
            ..Default::default()
        },
        online_mode: false,
        ..Default::default()
    };
    cfg_val.security.handshake_timeout_secs = 10;
    cfg_val.security.login_timeout_secs = 10;
    // Include an >4 KiB favicon to ensure StatusResponse outbound still works under the 4 KiB inbound cap.
    cfg_val.status.favicon = Some(format!("data:image/png;base64,{}", "A".repeat(6000)));
    let cfg = Arc::new(ArcSwap::from_pointee(cfg_val));

    // 1. Handshake phase > 32 KiB rejected immediately from VarInt length prefix (without sending body)
    {
        let (addr, task) = run_one_session(cfg.clone()).await;
        let mut stream = TcpStream::connect(addr).await.expect("connect");
        let mut header = BytesMut::new();
        write_varint(
            &mut header,
            (MinecraftCodec::MAX_HANDSHAKE_PACKET_SIZE + 1) as i32,
        );
        header.put_u8(0x00);
        stream.write_all(&header).await.expect("write header");
        // Keep socket open intentionally: proxy MUST reject immediately without waiting for body or timeout.
        let res = timeout(Duration::from_secs(1), task)
            .await
            .expect("must reject immediately without timeout")
            .expect("join");
        assert!(
            matches!(
                res,
                Err(ProxyError::Protocol(ProtocolError::PacketTooLarge {
                    max: 32768,
                    actual: 32769
                }))
            ),
            "Expected immediate Handshake PacketTooLarge(32768, 32769), got {res:?}"
        );
    }

    // 2. Status phase: StatusRequest > 4 KiB rejected immediately; PingRequest > 4 KiB rejected immediately;
    //    and >4 KiB StatusResponse favicon still transmits cleanly!
    {
        let (addr, task) = run_one_session(cfg.clone()).await;
        let stream = TcpStream::connect(addr).await.expect("connect");
        let mut framed = Framed::new(stream, MinecraftCodec::new());
        framed
            .send(RawPacket::new(
                HandshakePacket::PACKET_ID,
                HandshakePacket {
                    protocol_version: 766,
                    server_address: "play.example.com".into(),
                    server_port: addr.port(),
                    next_state: NextState::Status,
                }
                .encode(),
            ))
            .await
            .expect("hs");
        let mut header = BytesMut::new();
        write_varint(
            &mut header,
            (MinecraftCodec::MAX_STATUS_PACKET_SIZE + 1) as i32,
        );
        header.put_u8(0x00);
        framed
            .get_mut()
            .write_all(&header)
            .await
            .expect("write oversized status header");
        let res = timeout(Duration::from_secs(1), task)
            .await
            .expect("must reject oversized StatusRequest immediately")
            .expect("join");
        assert!(
            matches!(
                res,
                Err(ProxyError::Protocol(ProtocolError::PacketTooLarge {
                    max: 4096,
                    actual: 4097
                }))
            ),
            "Expected Status PacketTooLarge(4096, 4097), got {res:?}"
        );
    }

    {
        use futures_util::StreamExt;
        let (addr, task) = run_one_session(cfg.clone()).await;
        let stream = TcpStream::connect(addr).await.expect("connect");
        let mut framed = Framed::new(stream, MinecraftCodec::new());
        framed
            .send(RawPacket::new(
                HandshakePacket::PACKET_ID,
                HandshakePacket {
                    protocol_version: 766,
                    server_address: "play.example.com".into(),
                    server_port: addr.port(),
                    next_state: NextState::Status,
                }
                .encode(),
            ))
            .await
            .expect("hs");
        framed
            .send(RawPacket::new(0x00, Bytes::new()))
            .await
            .expect("status req");
        let status_resp = timeout(Duration::from_secs(1), framed.next())
            .await
            .expect("status resp timeout")
            .expect("status resp stream")
            .expect("status resp pkt");
        assert!(
            status_resp.payload().len() > MinecraftCodec::MAX_STATUS_PACKET_SIZE,
            "Outbound StatusResponse carrying 6 KiB favicon must succeed"
        );

        let mut ping_header = BytesMut::new();
        write_varint(
            &mut ping_header,
            (MinecraftCodec::MAX_STATUS_PACKET_SIZE + 1) as i32,
        );
        ping_header.put_u8(0x01);
        framed
            .get_mut()
            .write_all(&ping_header)
            .await
            .expect("write oversized ping");
        let res = timeout(Duration::from_secs(1), task)
            .await
            .expect("must reject oversized PingRequest immediately")
            .expect("join");
        assert!(
            matches!(
                res,
                Err(ProxyError::Protocol(ProtocolError::PacketTooLarge {
                    max: 4096,
                    actual: 4097
                }))
            ),
            "Expected PingRequest PacketTooLarge(4096, 4097), got {res:?}"
        );
    }

    // 3. Standard Login phase (> 64 KiB) rejected immediately without full body
    {
        let (addr, task) = run_one_session(cfg.clone()).await;
        let stream = TcpStream::connect(addr).await.expect("connect");
        let mut framed = Framed::new(stream, MinecraftCodec::new());
        framed
            .send(RawPacket::new(
                HandshakePacket::PACKET_ID,
                HandshakePacket {
                    protocol_version: 766,
                    server_address: "play.example.com".into(),
                    server_port: addr.port(),
                    next_state: NextState::Login,
                }
                .encode(),
            ))
            .await
            .expect("hs");
        let mut login_header = BytesMut::new();
        write_varint(
            &mut login_header,
            (MinecraftCodec::MAX_LOGIN_PACKET_SIZE + 1) as i32,
        );
        login_header.put_u8(LoginStartPacket::PACKET_ID as u8);
        framed
            .get_mut()
            .write_all(&login_header)
            .await
            .expect("write oversized login header");
        let res = timeout(Duration::from_secs(1), task)
            .await
            .expect("must reject oversized Login frame immediately")
            .expect("join");
        assert!(
            matches!(
                res,
                Err(ProxyError::Protocol(ProtocolError::PacketTooLarge {
                    max: 65536,
                    actual: 65537
                }))
            ),
            "Expected Login PacketTooLarge(65536, 65537), got {res:?}"
        );
    }
}

#[tokio::test]
async fn test_pre_auth_login_plugin_bridge_and_post_login_large_packets_succeed() {
    use arc_swap::ArcSwap;
    use bytes::{Bytes, BytesMut};
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig, ServerConfig};
    use mc_protocol::{
        write_string, HandshakePacket, LoginPluginRequestPacket, LoginPluginResponsePacket,
        LoginStartPacket, MinecraftCodec, NextState, PacketDirection, PacketRegistry, RawPacket,
        RsaKeyManager, MODERN_FML3_HANDSHAKE_TOKEN,
    };
    use mc_proxy_core::command::CommandEngine;
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::mojang::MojangClient;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::plugin_messaging::PluginMessageHandler;
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::{Router, SessionHandler};
    use std::collections::HashMap;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    let proto = 766;
    let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
    let backend_addr = backend_listener.local_addr().expect("b addr");
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind p");
    let proxy_addr = proxy_listener.local_addr().expect("p addr");

    let mut cfg_val = ProxyConfig {
        servers: HashMap::from([("forge".into(), ServerConfig::new(backend_addr.to_string()))]),
        routing: RoutingConfig {
            try_servers: vec!["forge".into()],
            ..Default::default()
        },
        forwarding: ForwardingConfig {
            mode: ForwardingMode::None,
            ..Default::default()
        },
        online_mode: false,
        ..Default::default()
    };
    cfg_val.compression.threshold = 256;
    // Allow large Play/Config payloads in this test without packet-limiter interference
    cfg_val.packet_limiter.max_pps = 50_000;
    cfg_val.packet_limiter.max_bps = 64 * 1024 * 1024;
    cfg_val.packet_limiter.max_decompressed_bps = 64 * 1024 * 1024;
    let cfg = Arc::new(ArcSwap::from_pointee(cfg_val));

    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());
    let plugin_mgr = Arc::new(PluginManager::new(event_bus.clone(), scheduler));
    let mut handler = SessionHandler::new(
        cfg.clone(),
        router.clone(),
        registry.clone(),
        Arc::new(RsaKeyManager::generate().expect("rsa")),
        Arc::new(MojangClient::default()),
        event_bus,
        plugin_mgr.clone(),
        None,
    );
    handler.command_engine = Arc::new(CommandEngine::new(
        cfg,
        router.clone(),
        registry.clone(),
        plugin_mgr,
    ));
    handler.plugin_message_handler = Arc::new(PluginMessageHandler::new(router, registry));
    let handler = Arc::new(handler);

    let proxy_task = tokio::spawn(async move {
        let (sock, peer) = proxy_listener.accept().await.expect("p accept");
        let _ = handler.handle_connection(sock, peer).await;
    });

    let large_login_plugin_payload = vec![0x5Au8; 128 * 1024]; // 128 KiB (> 64 KiB standard Login cap)
    let large_config_sb_payload = vec![0x3Cu8; 256 * 1024]; // 256 KiB Configuration payload
    let large_play_sb_payload: Vec<u8> = (0..(1200 * 1024usize))
        .map(|i| ((i.wrapping_mul(73) ^ (i >> 7)) & 0xFF) as u8)
        .collect(); // ~1.2 MiB incompressible Play Serverbound (> 1 MiB LoginPlugin cap)
    let large_play_cb_payload = vec![0x4Du8; 2500 * 1024]; // 2.5 MiB Clientbound (> 2 MiB Serverbound cap)

    let exp_login_payload = large_login_plugin_payload.clone();
    let exp_cfg_sb = large_config_sb_payload.clone();
    let exp_play_sb = large_play_sb_payload.clone();
    let send_play_cb = large_play_cb_payload.clone();

    let backend_task = tokio::spawn(async move {
        let (sock, _) = backend_listener.accept().await.expect("b accept");
        let mut b_framed = Framed::new(
            sock,
            MinecraftCodec::for_direction(PacketDirection::Serverbound),
        );

        let _hs = b_framed.next().await.expect("b hs").expect("ok");
        let _ls = b_framed.next().await.expect("b ls").expect("ok");

        // 1. Send Modern Forge FML3 LoginPluginRequest (0x04)
        let req = LoginPluginRequestPacket {
            message_id: 42,
            channel: mc_protocol::FML_LOGIN_WRAPPER_CHANNEL.to_string(),
            data: b"fml3-modlist-req".to_vec(),
        };
        b_framed
            .send(RawPacket::new(
                LoginPluginRequestPacket::PACKET_ID,
                req.encode(),
            ))
            .await
            .expect("send login plugin req");

        // 2. Receive 128 KiB LoginPluginResponse (0x02) from client
        let resp_pkt = timeout(Duration::from_secs(3), b_framed.next())
            .await
            .expect("resp timeout")
            .expect("resp stream")
            .expect("resp pkt");
        assert_eq!(resp_pkt.id(), LoginPluginResponsePacket::PACKET_ID);
        let resp = LoginPluginResponsePacket::decode(resp_pkt.payload().clone()).expect("dec resp");
        assert_eq!(resp.message_id, 42);
        assert!(resp.successful);
        assert_eq!(resp.data, exp_login_payload);

        // 3. Enable compression on backend + complete LoginSuccess + await LoginAcknowledged
        b_framed
            .send(RawPacket::new(
                mc_protocol::SetCompressionPacket::PACKET_ID,
                mc_protocol::SetCompressionPacket { threshold: 256 }.encode(),
            ))
            .await
            .expect("send backend set compression");
        b_framed.codec_mut().set_compression(Some(256));
        let uuid = mc_protocol::offline_player_uuid("ForgeTester");
        let mut ls_ok = BytesMut::new();
        ls_ok.extend_from_slice(uuid.as_bytes());
        write_string(&mut ls_ok, "ForgeTester");
        mc_protocol::write_varint(&mut ls_ok, 0);
        ls_ok.extend_from_slice(&[1u8]); // strict_error_handling = true
        b_framed
            .send(RawPacket::new(0x02, ls_ok.freeze()))
            .await
            .expect("send login success");
        let ack = b_framed.next().await.expect("b ack").expect("ok");
        assert_eq!(ack.id(), 0x03);

        // 4. Configuration phase: send SelectKnownPacks + receive 256 KiB CustomPayload + FinishConfig -> JoinGame
        let skp_cb = PacketRegistry::clientbound_select_known_packs(proto).expect("skp");
        b_framed
            .send(RawPacket::new(skp_cb, Bytes::from_static(&[0x00])))
            .await
            .expect("send skp");

        let cfg_sb_pm_id = PacketRegistry::serverbound_config_plugin_message(proto);
        let got_cfg_pm = timeout(Duration::from_secs(3), b_framed.next())
            .await
            .expect("cfg pm timeout")
            .expect("cfg pm stream")
            .expect("cfg pm pkt");
        assert_eq!(got_cfg_pm.id(), cfg_sb_pm_id);
        let (cfg_ch, cfg_data) =
            mc_protocol::decode_plugin_message_payload(got_cfg_pm.payload(), proto)
                .expect("dec cfg pm");
        assert_eq!(cfg_ch, "neoforge:big");
        assert_eq!(cfg_data.as_ref(), exp_cfg_sb.as_slice());

        let finish_cfg_id = PacketRegistry::clientbound_finish_configuration(proto);
        b_framed
            .send(RawPacket::new(finish_cfg_id, Bytes::new()))
            .await
            .expect("send finish cfg");
        let finish_ack = b_framed.next().await.expect("finish ack").expect("ok");
        assert_eq!(
            finish_ack.id(),
            PacketRegistry::serverbound_finish_configuration_ack(proto)
        );

        let join_id = PacketRegistry::clientbound_game_join(proto);
        b_framed
            .send(RawPacket::new(join_id, Bytes::from_static(&[0x00, 0x01])))
            .await
            .expect("send join");

        // 5. Play phase: receive 1.2 MiB Serverbound packet & send 2.5 MiB Clientbound packet
        let play_sb_pm_id = PacketRegistry::serverbound_plugin_message(proto);
        let got_play_sb = timeout(Duration::from_secs(3), b_framed.next())
            .await
            .expect("play sb timeout")
            .expect("play sb stream")
            .expect("play sb pkt");
        assert_eq!(got_play_sb.id(), play_sb_pm_id);
        let (play_ch, play_data) =
            mc_protocol::decode_plugin_message_payload(got_play_sb.payload(), proto)
                .expect("dec play pm");
        assert_eq!(play_ch, "forge:playbig");
        assert_eq!(play_data.as_ref(), exp_play_sb.as_slice());

        let play_cb_custom_id = 0x55; // non-intercepted Play packet ID on 766
        b_framed
            .send(RawPacket::new(play_cb_custom_id, Bytes::from(send_play_cb)))
            .await
            .expect("send 2.5 MiB cb");
    });

    let c_sock = TcpStream::connect(proxy_addr).await.expect("c connect");
    let mut c_framed = Framed::new(
        c_sock,
        MinecraftCodec::with_direction_and_limits(
            PacketDirection::Clientbound,
            8 * 1024 * 1024,
            8 * 1024 * 1024,
        ),
    );

    c_framed
        .send(RawPacket::new(
            HandshakePacket::PACKET_ID,
            HandshakePacket {
                protocol_version: proto,
                server_address: format!("play.example.com{MODERN_FML3_HANDSHAKE_TOKEN}"),
                server_port: proxy_addr.port(),
                next_state: NextState::Login,
            }
            .encode(),
        ))
        .await
        .expect("send hs");
    c_framed
        .send(RawPacket::new(
            LoginStartPacket::PACKET_ID,
            LoginStartPacket {
                username: "ForgeTester".into(),
                player_uuid: Some(mc_protocol::offline_player_uuid("ForgeTester")),
                player_key: None,
            }
            .encode_for_protocol(proto),
        ))
        .await
        .expect("send ls");

    let plugin_req_pkt = timeout(Duration::from_secs(3), c_framed.next())
        .await
        .expect("c req timeout")
        .expect("c req stream")
        .expect("c req pkt");
    assert_eq!(plugin_req_pkt.id(), LoginPluginRequestPacket::PACKET_ID);
    let plugin_req =
        LoginPluginRequestPacket::decode(plugin_req_pkt.payload().clone()).expect("dec req");

    // Client responds with 128 KiB LoginPluginResponse (> 64 KiB standard Login limit)
    c_framed
        .send(RawPacket::new(
            LoginPluginResponsePacket::PACKET_ID,
            LoginPluginResponsePacket {
                message_id: plugin_req.message_id,
                successful: true,
                data: large_login_plugin_payload,
            }
            .encode(),
        ))
        .await
        .expect("send 128 KiB login plugin resp");

    let mut login_ok = timeout(Duration::from_secs(3), c_framed.next())
        .await
        .expect("login ok timeout")
        .expect("login ok stream")
        .expect("login ok pkt");
    if login_ok.id() == mc_protocol::SetCompressionPacket::PACKET_ID {
        let comp = mc_protocol::SetCompressionPacket::decode(login_ok.payload().clone())
            .expect("dec comp");
        c_framed.codec_mut().set_compression(Some(comp.threshold));
        login_ok = timeout(Duration::from_secs(3), c_framed.next())
            .await
            .expect("login ok timeout")
            .expect("login ok stream")
            .expect("login ok pkt");
    }
    assert_eq!(login_ok.id(), 0x02);
    c_framed
        .send(RawPacket::new(0x03, Bytes::new()))
        .await
        .expect("send login ack");

    // Configuration phase
    let _skp = timeout(Duration::from_secs(3), c_framed.next())
        .await
        .expect("skp timeout")
        .expect("skp stream")
        .expect("skp pkt");
    let cfg_pm_wire =
        mc_protocol::encode_plugin_message_payload("neoforge:big", &large_config_sb_payload, proto)
            .expect("enc cfg pm");
    c_framed
        .send(RawPacket::new(
            PacketRegistry::serverbound_config_plugin_message(proto),
            cfg_pm_wire,
        ))
        .await
        .expect("send 256 KiB config pm");

    let _finish_cfg = timeout(Duration::from_secs(3), c_framed.next())
        .await
        .expect("finish timeout")
        .expect("finish stream")
        .expect("finish pkt");
    c_framed
        .send(RawPacket::new(
            PacketRegistry::serverbound_finish_configuration_ack(proto),
            Bytes::new(),
        ))
        .await
        .expect("send finish ack");

    let _join_pkt = timeout(Duration::from_secs(3), c_framed.next())
        .await
        .expect("join timeout")
        .expect("join stream")
        .expect("join pkt");

    // Play phase: send 1.2 MiB Serverbound & receive 2.5 MiB Clientbound
    let play_pm_wire =
        mc_protocol::encode_plugin_message_payload("forge:playbig", &large_play_sb_payload, proto)
            .expect("enc play pm");
    c_framed
        .send(RawPacket::new(
            PacketRegistry::serverbound_plugin_message(proto),
            play_pm_wire,
        ))
        .await
        .expect("send 1.2 MiB play pm");

    let got_play_cb = timeout(Duration::from_secs(3), c_framed.next())
        .await
        .expect("play cb timeout")
        .expect("play cb stream")
        .expect("play cb pkt");
    assert_eq!(got_play_cb.id(), 0x55);
    assert_eq!(
        got_play_cb.payload().as_ref(),
        large_play_cb_payload.as_slice()
    );

    drop(c_framed);
    backend_task.await.expect("backend join");
    proxy_task.abort();
}
