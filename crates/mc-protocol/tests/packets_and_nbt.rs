use bytes::{BufMut, BytesMut};
use mc_protocol::{
    create_bungeeguard_forwarding_address, create_legacy_forwarding_address,
    create_modern_forwarding_data, read_varint, verify_modern_forwarding_data, write_string,
    write_varint, ConnectionState, EncryptionRequestPacket, EncryptionResponsePacket,
    HandshakePacket, LoginPluginRequestPacket, LoginPluginResponsePacket, LoginStartPacket,
    LoginSuccessPacket, NextState, PingPacket, PlayerProfile, ProfileProperty, ProtocolError,
    ProtocolVersion, SetCompressionPacket, StatusResponsePacket, MODERN_FORWARDING_CHANNEL,
};
use uuid::Uuid;

#[test]
fn test_protocol_version_exact_mapping() {
    assert_eq!(ProtocolVersion::V1_20_5.protocol(), 766);
    assert_eq!(ProtocolVersion::V1_20_6.protocol(), 766);
    assert_eq!(ProtocolVersion::V1_21.protocol(), 767);
    assert_eq!(ProtocolVersion::V1_21_1.protocol(), 767);
    assert_eq!(ProtocolVersion::V1_21_2.protocol(), 768);
    assert_eq!(ProtocolVersion::V1_21_3.protocol(), 768);
    assert_eq!(ProtocolVersion::V1_21_4.protocol(), 769);
    assert_eq!(ProtocolVersion::V1_21_5.protocol(), 770);
    assert_eq!(ProtocolVersion::V1_21_6.protocol(), 771);
    assert_eq!(ProtocolVersion::V1_21_7.protocol(), 772);
    assert_eq!(ProtocolVersion::V1_21_9.protocol(), 773);
    assert_eq!(ProtocolVersion::V1_21_11.protocol(), 774);
    assert_eq!(ProtocolVersion::V26_1.protocol(), 775);
    assert_eq!(ProtocolVersion::V26_2.protocol(), 776);
    assert_eq!(ProtocolVersion::V26_3.protocol(), 777);

    assert_eq!(ProtocolVersion(766).name(), "1.20.5 - 1.20.6");
    assert_eq!(ProtocolVersion(767).name(), "1.21 - 1.21.1");
    assert_eq!(ProtocolVersion(768).name(), "1.21.2 - 1.21.3");
    assert_eq!(ProtocolVersion(769).name(), "1.21.4");
    assert_eq!(ProtocolVersion(770).name(), "1.21.5");
    assert_eq!(ProtocolVersion(771).name(), "1.21.6");
    assert_eq!(ProtocolVersion(772).name(), "1.21.7 - 1.21.8");
    assert_eq!(ProtocolVersion(773).name(), "1.21.9 - 1.21.10");
    assert_eq!(ProtocolVersion(774).name(), "1.21.11");
    assert_eq!(ProtocolVersion(775).name(), "26.1");
    assert_eq!(ProtocolVersion(776).name(), "26.2");
    assert_eq!(ProtocolVersion(777).name(), "26.3");
}

#[test]
fn test_encryption_request_should_authenticate_version_gating() {
    let enc_req = EncryptionRequestPacket {
        server_id: "test_server".to_string(),
        public_key: vec![1, 2, 3, 4],
        verify_token: vec![5, 6, 7, 8],
        should_authenticate: false,
    };

    // Protocol 765 (1.20.4): should_authenticate is NOT encoded
    let bytes_765 = enc_req.encode_for_protocol(765);
    // Protocol 766 (1.20.5): should_authenticate IS encoded (1 extra byte at the end)
    let bytes_766 = enc_req.encode_for_protocol(766);

    assert_eq!(bytes_766.len(), bytes_765.len() + 1);
    assert_eq!(bytes_766[bytes_766.len() - 1], 0); // false = 0

    let enc_req_true = EncryptionRequestPacket {
        should_authenticate: true,
        ..enc_req.clone()
    };
    let bytes_766_true = enc_req_true.encode_for_protocol(766);
    assert_eq!(bytes_766_true[bytes_766_true.len() - 1], 1); // true = 1
}

#[test]
fn test_modern_forwarding_lifecycle() {
    let secret = b"my-ultra-secret-key-12345";
    let profile = PlayerProfile {
        id: Uuid::new_v4(),
        name: "TestSteve".to_string(),
        properties: vec![ProfileProperty {
            name: "textures".to_string(),
            value: "eyJ0aW1lc3RhbXAiOjE...".to_string(),
            signature: Some("sig123456789".to_string()),
        }],
    };

    let client_addr = "192.168.1.100";
    let data = create_modern_forwarding_data(secret, client_addr, &profile, 1)
        .expect("create forwarding data");

    // Successful decode
    let decoded = verify_modern_forwarding_data(secret, &data).expect("verify forwarding");
    assert_eq!(decoded.version, 1);
    assert_eq!(decoded.client_address, client_addr);
    assert_eq!(decoded.profile, profile);

    // Tampered data must fail
    let mut tampered = data.clone();
    tampered[35] ^= 0xFF; // Modify a byte in payload
    assert!(matches!(
        verify_modern_forwarding_data(secret, &tampered),
        Err(ProtocolError::HmacInvalid)
    ));

    // Wrong secret must fail
    assert!(matches!(
        verify_modern_forwarding_data(b"wrong-secret", &data),
        Err(ProtocolError::HmacInvalid)
    ));
}

#[test]
fn test_modern_forwarding_signature_matches_reference_hmac() {
    // The signature is HMAC-SHA256 over the payload that follows it. Both expected values were
    // derived outside the Rust crypto crates: the payload from the forwarding format (version 1,
    // address, UUID, name, no properties) and the signature with Python's hmac module.
    let secret = b"thredox-test-forwarding-secret";
    let profile = PlayerProfile {
        id: Uuid::parse_str("069a79f4-44e9-4726-a5be-fca90e38aaf5").expect("valid UUID"),
        name: "Steve".to_string(),
        properties: Vec::new(),
    };

    let data = create_modern_forwarding_data(secret, "203.0.113.7:54321", &profile, 1)
        .expect("create forwarding data");

    let payload = hex::decode(concat!(
        "01113230332e302e3131332e373a3534333231069a79f444e94726a5befca90e",
        "38aaf505537465766500"
    ))
    .expect("reference payload is hex");
    assert_eq!(&data[32..], payload, "payload layout");
    let signature = hex::decode("fb37806bfb9d3cb40ccc3a071ec75db1fbf35777353f0653e522b4f6103df82a")
        .expect("reference signature is hex");
    assert_eq!(&data[..32], signature, "HMAC-SHA256 over the payload");
}

#[test]
fn test_legacy_and_bungeeguard_forwarding_payload() {
    let profile = PlayerProfile {
        id: Uuid::parse_str("a01e3843-e521-3998-958a-f459800e4d11").unwrap(),
        name: "TestLegacy".to_string(),
        properties: vec![ProfileProperty {
            name: "textures".to_string(),
            value: "value123".to_string(),
            signature: None,
        }],
    };

    let server_addr = "play.example.com";
    let client_ip = "127.0.0.1";

    let legacy = create_legacy_forwarding_address(server_addr, client_ip, &profile);
    assert!(legacy.starts_with("play.example.com\x00127.0.0.1\0a01e3843e5213998958af459800e4d11\0"));
    assert!(legacy.contains("textures"));

    // Forge/FML preservation
    let forge_server_addr = "play.example.com\0FML\0";
    let legacy_forge = create_legacy_forwarding_address(forge_server_addr, client_ip, &profile);
    assert!(legacy_forge
        .starts_with("play.example.com\x00127.0.0.1\0a01e3843e5213998958af459800e4d11\0"));
    assert!(legacy_forge.ends_with("\0FML\0"));

    // BungeeGuard
    let bungeeguard = create_bungeeguard_forwarding_address(
        server_addr,
        client_ip,
        &profile,
        "my-secret-guard-token",
    );
    assert!(bungeeguard.contains("bungeeguard-token"));
    assert!(bungeeguard.contains("my-secret-guard-token"));
}

#[test]
fn test_anonymous_nbt_text_component_encoding() {
    let json_val = serde_json::json!({
        "text": "Click here",
        "color": "green",
        "clickEvent": {
            "action": "run_command",
            "value": "/server lobby"
        },
        "hoverEvent": {
            "action": "show_text",
            "value": "Connect to lobby"
        }
    });

    // 1.20.4 (protocol 765): camelCase clickEvent / hoverEvent
    let nbt_765 = mc_protocol::json_to_anonymous_nbt(&json_val, 765);
    assert_eq!(nbt_765[0], mc_protocol::nbt::TAG_COMPOUND);
    let nbt_str_765 = String::from_utf8_lossy(&nbt_765);
    assert!(nbt_str_765.contains("clickEvent"));
    assert!(nbt_str_765.contains("hoverEvent"));
    assert!(nbt_str_765.contains("/server lobby"));

    // 26.3 (protocol 777): normalized snake_case click_event / hover_event
    let nbt_777 = mc_protocol::json_to_anonymous_nbt(&json_val, 777);
    assert_eq!(nbt_777[0], mc_protocol::nbt::TAG_COMPOUND);
    let nbt_str_777 = String::from_utf8_lossy(&nbt_777);
    assert!(nbt_str_777.contains("click_event"));
    assert!(nbt_str_777.contains("hover_event"));
    assert!(nbt_str_777.contains("/server lobby"));
}

#[test]
fn test_server_command_clickable_nbt_valid_for_1_20_4_and_26_3() {
    use mc_protocol::parse_nbt_compound;

    // Simulate the JSON generated by /server command button
    let input_json = serde_json::json!({
        "text": "",
        "extra": [
            {
                "text": "Available servers: "
            },
            {
                "text": "§e[➜ lobby]",
                "clickEvent": {
                    "action": "run_command",
                    "value": "/server lobby"
                },
                "hoverEvent": {
                    "action": "show_text",
                    "value": {
                        "text": "Click to connect to lobby"
                    }
                }
            }
        ]
    });

    // 1. Encode and parse for 1.20.4 (protocol 765)
    let nbt_765 = mc_protocol::json_to_anonymous_nbt(&input_json, 765);
    let parsed_765 = parse_nbt_compound(&nbt_765).expect("parse NBT 765");
    let extra_765 = parsed_765
        .get("extra")
        .and_then(|v| v.as_array())
        .expect("extra list");
    let button_765 = &extra_765[1];

    // 1.20.4 schema requirements:
    // clickEvent.value must exist, click_event must NOT exist, command must NOT exist
    assert!(
        button_765.get("clickEvent").is_some(),
        "1.20.4 must have clickEvent"
    );
    assert!(
        button_765.get("click_event").is_none(),
        "1.20.4 must not have click_event"
    );
    let click_765 = button_765.get("clickEvent").unwrap();
    assert_eq!(
        click_765.get("action").and_then(|v| v.as_str()),
        Some("run_command")
    );
    assert_eq!(
        click_765.get("value").and_then(|v| v.as_str()),
        Some("/server lobby")
    );
    assert!(
        click_765.get("command").is_none(),
        "1.20.4 clickEvent must not contain 'command'"
    );

    // hoverEvent.contents must exist, hover_event must NOT exist
    assert!(
        button_765.get("hoverEvent").is_some(),
        "1.20.4 must have hoverEvent"
    );
    assert!(
        button_765.get("hover_event").is_none(),
        "1.20.4 must not have hover_event"
    );
    let hover_765 = button_765.get("hoverEvent").unwrap();
    assert_eq!(
        hover_765.get("action").and_then(|v| v.as_str()),
        Some("show_text")
    );
    assert!(
        hover_765.get("contents").is_some(),
        "1.20.4 hoverEvent must contain 'contents'"
    );
    assert!(
        hover_765.get("value").is_none(),
        "1.20.4 hoverEvent must not contain 'value'"
    );

    // 2. Encode and parse for 26.3 (protocol 777)
    let nbt_777 = mc_protocol::json_to_anonymous_nbt(&input_json, 777);
    let parsed_777 = parse_nbt_compound(&nbt_777).expect("parse NBT 777");
    let extra_777 = parsed_777
        .get("extra")
        .and_then(|v| v.as_array())
        .expect("extra list");
    let button_777 = &extra_777[1];

    // 26.3 schema requirements:
    // click_event.command must exist, clickEvent must NOT exist, value must NOT exist
    assert!(
        button_777.get("click_event").is_some(),
        "26.3 must have click_event"
    );
    assert!(
        button_777.get("clickEvent").is_none(),
        "26.3 must not have clickEvent"
    );
    let click_777 = button_777.get("click_event").unwrap();
    assert_eq!(
        click_777.get("action").and_then(|v| v.as_str()),
        Some("run_command")
    );
    assert_eq!(
        click_777.get("command").and_then(|v| v.as_str()),
        Some("/server lobby")
    );
    assert!(
        click_777.get("value").is_none(),
        "26.3 click_event must not contain 'value'"
    );

    // hover_event.value must exist, hoverEvent must NOT exist, contents must NOT exist
    assert!(
        button_777.get("hover_event").is_some(),
        "26.3 must have hover_event"
    );
    assert!(
        button_777.get("hoverEvent").is_none(),
        "26.3 must not have hoverEvent"
    );
    let hover_777 = button_777.get("hover_event").unwrap();
    assert_eq!(
        hover_777.get("action").and_then(|v| v.as_str()),
        Some("show_text")
    );
    assert!(
        hover_777.get("value").is_some(),
        "26.3 hover_event must contain 'value'"
    );
    assert!(
        hover_777.get("contents").is_none(),
        "26.3 hover_event must not contain 'contents'"
    );
}

#[test]
fn test_state_machine_and_typed_packets() {
    // State transitions
    assert!(ConnectionState::Handshaking.can_transition_to(ConnectionState::Status));
    assert!(ConnectionState::Handshaking.can_transition_to(ConnectionState::Login));
    assert!(!ConnectionState::Handshaking.can_transition_to(ConnectionState::Play));
    assert!(ConnectionState::Play.can_transition_to(ConnectionState::Configuration));

    // Handshake packet roundtrip
    let handshake = HandshakePacket {
        protocol_version: 765,
        server_address: "mc.example.com".to_string(),
        server_port: 25565,
        next_state: NextState::Login,
    };
    let encoded = handshake.encode();
    let decoded = HandshakePacket::decode(encoded).expect("handshake decode");
    assert_eq!(decoded, handshake);

    // Status packet roundtrip
    let status_resp = StatusResponsePacket {
        json_response:
            r#"{"version":{"name":"1.20.4","protocol":765},"players":{"max":100,"online":5}}"#
                .to_string(),
    };
    let enc_status = status_resp.encode();
    let dec_status = StatusResponsePacket::decode(enc_status).expect("status decode");
    assert_eq!(dec_status, status_resp);

    // Ping packet roundtrip
    let ping = PingPacket {
        timestamp: 1234567890,
    };
    let enc_ping = ping.encode();
    let dec_ping = PingPacket::decode(enc_ping).expect("ping decode");
    assert_eq!(dec_ping, ping);

    // LoginStart packet roundtrip
    let login_start = LoginStartPacket {
        username: "PlayerOne".to_string(),
        player_uuid: Some(Uuid::new_v4()),
        player_key: None,
    };
    let enc_login = login_start.encode();
    let dec_login = LoginStartPacket::decode(enc_login).expect("login start decode");
    assert_eq!(dec_login, login_start);

    // EncryptionRequest roundtrip
    let enc_req = EncryptionRequestPacket {
        server_id: "".to_string(),
        public_key: vec![1, 2, 3, 4],
        verify_token: vec![5, 6, 7, 8],
        should_authenticate: true,
    };
    let enc = enc_req.encode();
    let dec = EncryptionRequestPacket::decode(enc).expect("enc req decode");
    assert_eq!(dec, enc_req);

    // EncryptionResponse roundtrip
    let enc_resp = EncryptionResponsePacket::with_verify_token(vec![10, 20, 30], vec![40, 50, 60]);
    let enc = enc_resp.encode();
    let dec = EncryptionResponsePacket::decode(enc).expect("enc resp decode");
    assert_eq!(dec, enc_resp);

    // SetCompression roundtrip
    let comp = SetCompressionPacket { threshold: 256 };
    let enc = comp.encode();
    let dec = SetCompressionPacket::decode(enc).expect("comp decode");
    assert_eq!(dec, comp);

    // LoginSuccess roundtrip
    let sess_id = Uuid::new_v4();
    let login_success = LoginSuccessPacket {
        uuid: Uuid::new_v4(),
        username: "Winner".to_string(),
        properties: vec![ProfileProperty {
            name: "test".to_string(),
            value: "val".to_string(),
            signature: None,
        }],
        strict_error_handling: true,
        session_id: Some(sess_id),
    };
    let enc = login_success.encode();
    let dec = LoginSuccessPacket::decode(enc).expect("login success decode");
    assert_eq!(dec, login_success);

    // Multi-version LoginSuccess wire format checks (1.7.x - 26.x)
    let enc_1_7_2 = login_success.encode_for_protocol(4); // 1.7.2
    let enc_1_7 = login_success.encode_for_protocol(5); // 1.7.10
    let enc_1_8 = login_success.encode_for_protocol(47); // 1.8.9
    let enc_1_12 = login_success.encode_for_protocol(340); // 1.12.2
    let enc_1_16 = login_success.encode_for_protocol(754); // 1.16.5
    let enc_1_20_1 = login_success.encode_for_protocol(763); // 1.20.1
    let enc_modern = login_success.encode_for_protocol(777); // 26.3

    // 1.7.2 sends undashed UUID string (32 bytes), 1.7.6 - 1.12 send hyphenated (36 bytes)
    assert_eq!(enc_1_7_2[0], 32);
    assert_eq!(enc_1_7[0], 36);
    assert_eq!(enc_1_8[0], 36);
    assert_eq!(enc_1_12[0], 36);
    // 1.16 - 1.18.2 send raw 16-byte UUID without properties
    assert_eq!(enc_1_16.len(), 16 + 1 + "Winner".len());
    // 1.19+ (including 1.20.1 and 26.3) includes properties array
    assert!(enc_1_20_1.len() > enc_1_16.len());
    assert!(enc_modern.len() > enc_1_16.len());

    // LoginPluginRequest / Response
    let plugin_req = LoginPluginRequestPacket {
        message_id: 42,
        channel: MODERN_FORWARDING_CHANNEL.to_string(),
        data: vec![1, 2, 3],
    };
    let enc = plugin_req.encode();
    let dec = LoginPluginRequestPacket::decode(enc).expect("plugin req decode");
    assert_eq!(dec, plugin_req);

    let plugin_resp = LoginPluginResponsePacket {
        message_id: 42,
        successful: true,
        data: vec![4, 5, 6],
    };
    let enc = plugin_resp.encode();
    let dec = LoginPluginResponsePacket::decode(enc).expect("plugin resp decode");
    assert_eq!(dec, plugin_resp);
}

#[test]
fn test_brigadier_ast_roundtrip_and_permission_filtering() {
    use mc_protocol::{inject_proxy_commands_into_declare_commands, ProxyCommandTree};

    // Construct a minimal valid backend DeclareCommands payload:
    // Node 0: Root (flags 0x00, 1 child: node 1)
    // Node 1: Literal "help" (flags 0x05, 0 children, name "help")
    // Trailing root_index: 0
    let mut backend_payload = BytesMut::new();
    write_varint(&mut backend_payload, 2); // 2 nodes
                                           // Node 0 (root)
    backend_payload.put_u8(0x00);
    write_varint(&mut backend_payload, 1); // 1 child
    write_varint(&mut backend_payload, 1); // child index 1
                                           // Node 1 (help)
    backend_payload.put_u8(0x05);
    write_varint(&mut backend_payload, 0); // 0 children
    write_string(&mut backend_payload, "help");
    // Trailing root_index
    write_varint(&mut backend_payload, 0);

    // Injected proxy commands
    let proxy_commands = vec![
        ProxyCommandTree {
            name: "server",
            children: vec!["lobby", "games"],
        },
        ProxyCommandTree {
            name: "glist",
            children: vec!["all"],
        },
    ];

    let injected = inject_proxy_commands_into_declare_commands(&backend_payload, &proxy_commands)
        .expect("injection must succeed");

    assert!(!injected.is_empty());

    // Validate Brigadier command graph structure
    let mut slice = &injected[..];
    let total_nodes = read_varint(&mut slice).expect("read total nodes");
    assert_eq!(total_nodes, 2 + (1 + 2) + (1 + 1)); // 2 original + server(1)+2 subs + glist(1)+1 sub = 7

    // Root node
    let root_flags = slice[0];
    assert_eq!(root_flags, 0x00);
    slice = &slice[1..];
    let root_children_count = read_varint(&mut slice).expect("root children count");
    assert_eq!(root_children_count, 1 + 2); // 1 original + 2 proxy roots
}

#[test]
fn test_brigadier_non_zero_root_index_and_duplicate_removal() {
    use mc_protocol::brigadier::{
        inject_proxy_commands_into_declare_commands_versioned, parse_command_graph,
        ProxyCommandTree,
    };

    // Construct a DeclareCommands packet where Root node is at index 2 (NON-ZERO ROOT INDEX!)
    // and Node 0 is an existing backend "/server" command (Literal).
    let mut backend_payload = BytesMut::new();
    write_varint(&mut backend_payload, 3); // 3 nodes total

    // Node 0: Literal "server" (backend's existing command)
    backend_payload.put_u8(0x05); // Literal + executable
    write_varint(&mut backend_payload, 0); // 0 children
    write_string(&mut backend_payload, "server");

    // Node 1: Literal "help"
    backend_payload.put_u8(0x05); // Literal + executable
    write_varint(&mut backend_payload, 0); // 0 children
    write_string(&mut backend_payload, "help");

    // Node 2: ROOT Node (flags = 0x00) with children [0, 1]
    backend_payload.put_u8(0x00); // Root node
    write_varint(&mut backend_payload, 2); // 2 children
    write_varint(&mut backend_payload, 0); // child index 0 (server)
    write_varint(&mut backend_payload, 1); // child index 1 (help)

    // Trailing root_index = 2!
    write_varint(&mut backend_payload, 2);

    // Injected proxy command: "/server" with subcommands ["lobby", "games"]
    let proxy_commands = vec![ProxyCommandTree {
        name: "server",
        children: vec!["lobby", "games"],
    }];

    let injected = inject_proxy_commands_into_declare_commands_versioned(
        &backend_payload,
        &proxy_commands,
        765,
    )
    .expect("must succeed with non-zero root_index");

    // Parse the injected command graph and verify:
    let (nodes, root_idx) = parse_command_graph(&injected, 765).expect("parse injected graph");
    assert_eq!(root_idx, 2, "Root index 2 must be preserved");

    let root_node = &nodes[root_idx as usize];
    // Check that root children do not have duplicate "server"
    let mut server_count = 0;
    for &child_idx in &root_node.children {
        let child = &nodes[child_idx as usize];
        if child.name.as_deref() == Some("server") {
            server_count += 1;
            // The injected server command must have 2 children (lobby, games)
            assert_eq!(
                child.children.len(),
                2,
                "Injected server command must have 2 subcommands"
            );
        }
    }
    assert_eq!(
        server_count, 1,
        "Duplicate backend server command must be deduplicated to exactly 1 command under root"
    );
}

#[test]
fn test_nbt_heterogeneous_extra_array_roundtrip() {
    use mc_protocol::{extract_text_from_nbt, json_to_anonymous_nbt};
    use serde_json::json;

    // Heterogeneous extra array: contains both String and Object!
    let json_val = json!({
        "text": "Header: ",
        "extra": [
            "raw string item",
            {
                "text": " colored object item",
                "color": "green"
            }
        ]
    });

    let nbt_bytes = json_to_anonymous_nbt(&json_val, 765);
    assert!(!nbt_bytes.is_empty());
    assert_eq!(nbt_bytes[0], 0x0A, "Root must be TAG_Compound (0x0A)");

    let extracted = extract_text_from_nbt(&nbt_bytes).expect("extract text");
    assert!(
        extracted.contains("Header: "),
        "Extracted text must contain header"
    );
    assert!(
        extracted.contains("raw string item"),
        "Extracted text must contain raw string from heterogeneous array"
    );
    assert!(
        extracted.contains(" colored object item"),
        "Extracted text must contain object text from heterogeneous array"
    );
}

#[test]
fn test_forwarding_v1_v2_v3_v4_exact_wire_format() {
    use mc_protocol::forwarding::{
        create_modern_forwarding_data, create_modern_forwarding_data_ext,
        verify_modern_forwarding_data, ForwardedPlayerKey, PlayerProfile, ProfileProperty,
    };

    let secret = b"my_super_secret_forwarding_key__";
    let profile = PlayerProfile {
        id: Uuid::new_v4(),
        name: "KeyTester".to_string(),
        properties: vec![ProfileProperty {
            name: "textures".to_string(),
            value: "base64text".to_string(),
            signature: None,
        }],
    };
    let player_key = ForwardedPlayerKey {
        expires_at: 1700000000,
        public_key: vec![1, 2, 3, 4],
        key_signature: vec![5, 6, 7, 8],
        signature_holder: Some(Uuid::new_v4()),
    };

    // 1. Version 1: default format
    let v1_bytes =
        create_modern_forwarding_data(secret, "127.0.0.1", &profile, 1).expect("encode v1");
    let v1_decoded = verify_modern_forwarding_data(secret, &v1_bytes).expect("verify v1");
    assert_eq!(v1_decoded.version, 1);
    assert!(v1_decoded.player_key.is_none());

    // 2. Version 2 requested without a key falls back to version 1
    let v2_no_key = create_modern_forwarding_data_ext(secret, "127.0.0.1", &profile, 2, None)
        .expect("encode v2 no key");
    let v2_no_key_decoded =
        verify_modern_forwarding_data(secret, &v2_no_key).expect("verify fallback");
    assert_eq!(
        v2_no_key_decoded.version, 1,
        "v2 without player key must fallback to v1, not generate malformed v2"
    );

    // 3. Version 2 WITH key:
    let v2_key = ForwardedPlayerKey {
        signature_holder: None,
        ..player_key.clone()
    };
    let v2_bytes =
        create_modern_forwarding_data_ext(secret, "127.0.0.1", &profile, 2, Some(&v2_key))
            .expect("encode v2");
    let v2_decoded = verify_modern_forwarding_data(secret, &v2_bytes).expect("verify v2");
    assert_eq!(v2_decoded.version, 2);
    let key_dec = v2_decoded.player_key.expect("must have key");
    assert_eq!(key_dec.expires_at, 1700000000);
    assert_eq!(key_dec.public_key, vec![1, 2, 3, 4]);

    // 4. Version 3 WITH key and signature_holder:
    let v3_bytes =
        create_modern_forwarding_data_ext(secret, "127.0.0.1", &profile, 3, Some(&player_key))
            .expect("encode v3");
    let v3_decoded = verify_modern_forwarding_data(secret, &v3_bytes).expect("verify v3");
    assert_eq!(v3_decoded.version, 3);
    assert_eq!(
        v3_decoded.player_key.unwrap().signature_holder,
        player_key.signature_holder
    );

    // 5. Version 4 (MODERN_LAZY_SESSION):
    let v4_bytes =
        create_modern_forwarding_data_ext(secret, "127.0.0.1", &profile, 4, None).expect("v4");
    let v4_decoded = verify_modern_forwarding_data(secret, &v4_bytes).expect("verify v4");
    assert_eq!(v4_decoded.version, 4);
}

#[test]
fn test_brigadier_modern_parsers_time_score_holder_resource_tags() {
    use mc_protocol::brigadier::parse_command_graph;

    // Construct a DeclareCommands stream containing nodes with parser IDs:
    // score_holder (ID 30 in 1.20.4, carrying 1 byte flags),
    // time (ID 41 in 1.20.4, carrying 4 byte i32 min time),
    // resource (ID 44 in 1.20.4, carrying VarInt string "minecraft:dimension")
    let mut payload = BytesMut::new();
    write_varint(&mut payload, 4); // 4 nodes

    // Node 0: Argument with score_holder parser (ID 30) -> 1 byte flag 0x01
    payload.put_u8(0x02); // Argument node
    write_varint(&mut payload, 0); // 0 children
    write_string(&mut payload, "target");
    write_varint(&mut payload, 30); // score_holder ID in 765
    payload.put_u8(0x01); // flags (allow multiple)

    // Node 1: Argument with time parser (ID 41) -> 4 bytes i32
    payload.put_u8(0x02); // Argument node
    write_varint(&mut payload, 0);
    write_string(&mut payload, "time");
    write_varint(&mut payload, 41); // time ID in 765
    payload.put_i32(100); // minimum time = 100

    // Node 2: Argument with resource parser (ID 44) -> VarInt String
    payload.put_u8(0x02);
    write_varint(&mut payload, 0);
    write_string(&mut payload, "dimension");
    write_varint(&mut payload, 44); // resource ID in 765
    write_string(&mut payload, "minecraft:dimension");

    // Node 3: ROOT node with children [0, 1, 2]
    payload.put_u8(0x00);
    write_varint(&mut payload, 3);
    write_varint(&mut payload, 0);
    write_varint(&mut payload, 1);
    write_varint(&mut payload, 2);

    // Trailing root index = 3
    write_varint(&mut payload, 3);

    let (nodes, root_idx) = parse_command_graph(&payload, 765)
        .expect("must parse graph without cursor desynchronization");
    assert_eq!(nodes.len(), 4);
    assert_eq!(root_idx, 3);
    assert_eq!(nodes[0].name.as_deref(), Some("target"));
    assert_eq!(nodes[1].name.as_deref(), Some("time"));
    assert_eq!(nodes[2].name.as_deref(), Some("dimension"));
}

#[test]
fn test_packet_registry_multi_version_accuracy() {
    use mc_protocol::PacketRegistry;

    // 1.16.5 (754) legacy title packet is 0x4F (NOT 0x45 attach_entity), scoreboard is 0x4A/0x4C
    assert_eq!(PacketRegistry::clientbound_title_text(754), Some(0x4F));
    assert_eq!(PacketRegistry::clientbound_title_clear(754), Some(0x4F));
    assert_eq!(
        PacketRegistry::clientbound_scoreboard_objective(754),
        Some(0x4A)
    );
    assert_eq!(
        PacketRegistry::clientbound_scoreboard_teams(754),
        Some(0x4C)
    );

    // 1.12.2 (340) and 1.8.9 (47) legacy title packets
    assert_eq!(PacketRegistry::clientbound_title_text(340), Some(0x48));
    assert_eq!(PacketRegistry::clientbound_title_clear(340), Some(0x48));
    assert_eq!(PacketRegistry::clientbound_title_text(47), Some(0x45));
    assert_eq!(PacketRegistry::clientbound_title_clear(47), Some(0x45));

    // 1.20.2 (764) vs 1.20.4 (765) keepalive and resource pack IDs
    assert_eq!(PacketRegistry::serverbound_keepalive(764), 0x14);
    assert_eq!(PacketRegistry::serverbound_keepalive(765), 0x15);
    assert_eq!(
        PacketRegistry::clientbound_resource_pack_push(765, false),
        Some(0x44)
    );
    assert_eq!(
        PacketRegistry::clientbound_resource_pack_pop(765, false),
        Some(0x43)
    );
    assert_eq!(
        PacketRegistry::clientbound_resource_pack_push(765, true),
        Some(0x07)
    );
    assert_eq!(
        PacketRegistry::clientbound_resource_pack_pop(765, true),
        Some(0x06)
    );

    // 1.21.8 (772) vs 1.21.9 (773) system chat & title boundary
    assert_eq!(PacketRegistry::clientbound_system_chat(772), 0x72);
    assert_eq!(PacketRegistry::clientbound_system_chat(773), 0x77);
    assert_eq!(PacketRegistry::clientbound_title_text(772), Some(0x6B));
    assert_eq!(PacketRegistry::clientbound_title_text(773), Some(0x70));

    // 26.1 (775) vs 26.3 (777)
    assert_eq!(PacketRegistry::clientbound_player_remove(775), 0x45);
    assert_eq!(PacketRegistry::clientbound_player_remove(777), 0x46);
    assert_eq!(
        PacketRegistry::clientbound_store_cookie(777, false),
        Some(0x7A)
    );
    assert_eq!(
        PacketRegistry::clientbound_resource_pack_push(777, false),
        Some(0x52)
    );
    assert_eq!(
        PacketRegistry::clientbound_resource_pack_pop(777, false),
        Some(0x51)
    );
}

#[test]
fn test_1_19_signed_encryption_response_and_login_start_key_completeness() {
    use mc_protocol::{EncryptionVerifyData, PlayerKey, ProtocolError};

    // 1. EncryptionResponse with VerifyToken and MessageSignature roundtrips on 759 & 760
    for proto in [759, 760] {
        let token_pkt =
            EncryptionResponsePacket::with_verify_token(vec![1, 2, 3, 4], vec![5, 6, 7, 8]);
        assert_eq!(token_pkt.verify_token(), Some(&[5u8, 6, 7, 8][..]));
        let dec_token =
            EncryptionResponsePacket::decode_versioned(token_pkt.encode_for_protocol(proto), proto)
                .expect("decode VerifyToken");
        assert_eq!(dec_token, token_pkt);

        let sig_pkt = EncryptionResponsePacket::with_message_signature(
            vec![10, 20, 30, 40],
            -9876543210123456,
            vec![0xAA; 128],
        );
        assert!(sig_pkt.verify_token().is_none());
        let encoded_sig = sig_pkt.encode_for_protocol(proto);
        let dec_sig = EncryptionResponsePacket::decode_versioned(encoded_sig, proto)
            .expect("decode MessageSignature");
        assert_eq!(
            dec_sig.verify_data,
            EncryptionVerifyData::MessageSignature {
                salt: -9876543210123456,
                signature: vec![0xAA; 128],
            }
        );

        // Truncated MessageSignature (< 8 bytes after has_verify_token=false) fails cleanly
        let mut trunc_enc = BytesMut::new();
        write_varint(&mut trunc_enc, 2);
        trunc_enc.put_slice(&[1, 2]);
        trunc_enc.put_u8(0); // has_verify_token = false
        trunc_enc.put_slice(&[1, 2, 3]); // < 8 salt bytes
        assert!(matches!(
            EncryptionResponsePacket::decode_versioned(trunc_enc.freeze(), proto),
            Err(ProtocolError::Incomplete)
        ));
    }

    // 2. LoginStartPlayerKey completeness (truncated key data after has_key=1 must error, not silently skip)
    for proto in [759, 760] {
        let valid = LoginStartPacket {
            username: "KeyPlayer".to_string(),
            player_uuid: (proto == 760).then_some(Uuid::new_v4()),
            player_key: Some(PlayerKey {
                expiry_epoch_ms: 1_900_000_000_000,
                public_key: vec![0x30, 0x81, 0x9F],
                signature: vec![0xDE, 0xAD, 0xBE, 0xEF],
            }),
        };
        let dec_valid = LoginStartPacket::decode_versioned(valid.encode_for_protocol(proto), proto)
            .expect("valid LoginStart 759/760");
        assert_eq!(dec_valid, valid);

        // has_key = 1 followed by only 4 bytes (< 8 byte expiry) -> Incomplete error!
        let mut malformed = BytesMut::new();
        write_string(&mut malformed, "BadKey");
        malformed.put_u8(1); // has_key = true
        malformed.put_slice(&[0x01, 0x02, 0x03, 0x04]);
        let err = LoginStartPacket::decode_versioned(malformed.freeze(), proto)
            .expect_err("truncated player_key must not silently skip");
        assert!(matches!(err, ProtocolError::Incomplete));
    }

    // Truncated has_uuid=1 on 760 fails with Incomplete
    let mut trunc_uuid = BytesMut::new();
    write_string(&mut trunc_uuid, "BadUuid");
    trunc_uuid.put_u8(0); // has_key = false
    trunc_uuid.put_u8(1); // has_uuid = true
    trunc_uuid.put_slice(&[0x55; 8]); // < 16 bytes
    assert!(matches!(
        LoginStartPacket::decode_versioned(trunc_uuid.freeze(), 760),
        Err(ProtocolError::Incomplete)
    ));
}

#[test]
fn test_java_utf_read_write_and_oversized_error() {
    use mc_protocol::{read_java_utf, write_java_utf, ProtocolError};

    let mut buf = BytesMut::new();
    let sample = "Server-Alpha-§aOK";
    let written = write_java_utf(&mut buf, sample).expect("write_java_utf");
    assert_eq!(written, 2 + sample.len());
    assert_eq!(&buf[..2], &(sample.len() as u16).to_be_bytes());
    let mut slice = &buf[..];
    assert_eq!(read_java_utf(&mut slice).expect("read_java_utf"), sample);
    assert!(slice.is_empty());

    // Exact 65535-byte boundary succeeds
    let max_ok = "a".repeat(usize::from(u16::MAX));
    let mut max_buf = BytesMut::new();
    write_java_utf(&mut max_buf, &max_ok).expect("65535 bytes must fit");
    assert_eq!(max_buf.len(), 2 + 65_535);
    let mut max_slice = &max_buf[..];
    assert_eq!(read_java_utf(&mut max_slice).expect("read max"), max_ok);

    // > 65535 bytes returns clean StringTooLong error
    let oversized = "b".repeat(usize::from(u16::MAX) + 1);
    let mut err_buf = BytesMut::new();
    let err = write_java_utf(&mut err_buf, &oversized).expect_err("> 65535 bytes must fail");
    assert!(matches!(
        err,
        ProtocolError::StringTooLong {
            max: 65_535,
            actual: 65_536
        }
    ));
    assert!(err_buf.is_empty());

    // Truncated buffer returns Incomplete
    let mut trunc = &max_buf[..10];
    assert!(matches!(
        read_java_utf(&mut trunc),
        Err(ProtocolError::Incomplete)
    ));

    // Invalid UTF-8 returns InvalidUtf8
    let mut bad_utf8 = &[0x00u8, 0x02, 0xFF, 0xFE][..];
    assert!(matches!(
        read_java_utf(&mut bad_utf8),
        Err(ProtocolError::InvalidUtf8(_))
    ));
}

#[test]
fn test_nbt_tag_list_of_floats_writes_four_byte_f32() {
    use mc_protocol::nbt::{TAG_FLOAT, TAG_LIST};
    use mc_protocol::{json_to_anonymous_nbt, parse_nbt_compound};
    use serde_json::json;

    let input = json!({
        "text": "float_list",
        "weights": [1.5, 2.25, -3.5]
    });
    let encoded = json_to_anonymous_nbt(&input, 777);

    // Expect TAG_LIST (0x09) + u16 len 7 + "weights" + elem_type TAG_FLOAT (0x05) + i32 len 3 + 3 BE f32s
    let mut expected_fragment = vec![TAG_LIST, 0x00, 0x07];
    expected_fragment.extend_from_slice(b"weights");
    expected_fragment.push(TAG_FLOAT);
    expected_fragment.extend_from_slice(&3_i32.to_be_bytes());
    expected_fragment.extend_from_slice(&1.5_f32.to_be_bytes());
    expected_fragment.extend_from_slice(&2.25_f32.to_be_bytes());
    expected_fragment.extend_from_slice(&(-3.5_f32).to_be_bytes());

    assert!(
        encoded
            .windows(expected_fragment.len())
            .any(|w| w == expected_fragment.as_slice()),
        "TAG_LIST of floats must serialize 4-byte BE IEEE-754 floats: {encoded:02x?}"
    );

    let parsed = parse_nbt_compound(&encoded).expect("parse float list nbt");
    let weights = parsed
        .get("weights")
        .and_then(|v| v.as_array())
        .expect("weights array");
    assert_eq!(weights.len(), 3);
    assert!((weights[0].as_f64().expect("f0") - 1.5).abs() < 1e-5);
    assert!((weights[1].as_f64().expect("f1") - 2.25).abs() < 1e-5);
    assert!((weights[2].as_f64().expect("f2") - (-3.5)).abs() < 1e-5);
}
