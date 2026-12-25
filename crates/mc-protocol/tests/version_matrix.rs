use bytes::{BufMut, BytesMut};
use mc_protocol::{
    create_bungeeguard_forwarding_address, create_legacy_forwarding_address,
    create_modern_forwarding_data_ext, inject_proxy_commands_into_declare_commands_versioned,
    json_to_anonymous_nbt, read_varint, serialize_command_graph, verify_modern_forwarding_data,
    write_string, write_varint, ChatCompletionAction, ClientboundPostEffectsPacket,
    ClientboundSoundEntityPacket, ClientboundStopSoundPacket, CommandSuggestion,
    CommandSuggestionsRequest, CommandSuggestionsResponse, DialogClearPacket, DialogShowPacket,
    EncryptionRequestPacket, ForwardedPlayerKey, LoginStartPacket, LoginSuccessPacket,
    PacketRegistry, PingIdentifyPacket, PlayerChatCompletionPacket, PlayerKey, PlayerProfile,
    ProfileProperty, ProtocolVersion, ProxyCommandTree, ServerDataDescription, ServerDataIcon,
    ServerDataPacket, ServerboundPlayerLoadedPacket, SoundReference, WireCommandNode,
    MODERN_FORWARDING_CHANNEL,
};
use serde_json::json;
use uuid::Uuid;

const ALL_MILESTONES: [i32; 34] = [
    4, 5, 47, 107, 110, 210, 316, 340, 404, 498, 578, 736, 754, 756, 758, 759, 760, 761, 762, 763,
    764, 765, 766, 767, 768, 769, 770, 771, 772, 773, 774, 775, 776, 777,
];

#[test]
fn matrix_packet_registry_all_34_checkpoints() {
    for p in ALL_MILESTONES {
        assert!(
            PacketRegistry::clientbound_keepalive(p) >= 0,
            "keepalive cb missing for {p}"
        );
        assert!(
            PacketRegistry::serverbound_keepalive(p) >= 0,
            "keepalive sb missing for {p}"
        );
        assert!(
            PacketRegistry::clientbound_game_join(p) >= 0,
            "game_join missing for {p}"
        );
        assert!(
            PacketRegistry::clientbound_respawn(p) >= 0,
            "respawn missing for {p}"
        );
        assert!(
            PacketRegistry::clientbound_chunk_data(p) >= 0,
            "chunk_data missing for {p}"
        );
        assert!(
            PacketRegistry::clientbound_set_slot(p) >= 0,
            "set_slot missing for {p}"
        );
        assert!(
            PacketRegistry::serverbound_client_settings(p) >= 0,
            "client_settings missing for {p}"
        );
        assert!(
            PacketRegistry::serverbound_player_chat(p).is_some(),
            "player_chat missing for {p}"
        );

        let expected_sys_chat = match p {
            4 | 5 | 47 => 0x02,
            107..=340 => 0x0F,
            404..=498 => 0x0E,
            578 => 0x0F,
            736..=754 => 0x0E,
            756..=758 => 0x0F,
            759 => 0x5F,
            760 => 0x62,
            761 => 0x60,
            762..=763 => 0x64,
            764 => 0x67,
            765 => 0x69,
            766..=767 => 0x6C,
            768..=769 => 0x73,
            770..=772 => 0x72,
            773..=774 => 0x77,
            775..=776 => 0x79,
            _ => 0x7C,
        };
        assert_eq!(
            PacketRegistry::clientbound_system_chat(p),
            expected_sys_chat,
            "system_chat mismatch for {p}"
        );

        let expected_bossbar = match p {
            4 | 5 | 47 => None,
            107..=498 => Some(0x0C),
            578 => Some(0x0D),
            736..=754 => Some(0x0C),
            756..=758 => Some(0x0D),
            759..=761 => Some(0x0A),
            762..=763 => Some(0x0B),
            764..=769 => Some(0x0A),
            770..=777 => Some(0x09),
            _ => None,
        };
        assert_eq!(
            PacketRegistry::clientbound_bossbar(p),
            expected_bossbar,
            "bossbar mismatch for {p}"
        );
        let expected_block_update = match p {
            4..=47 => 0x23,
            48..=498 => 0x0B,
            499..=578 => 0x0C,
            579..=754 => 0x0B,
            755..=758 => 0x0C,
            759..=761 => 0x09,
            762..=763 => 0x0A,
            764..=769 => 0x09,
            770..=777 => 0x08,
            _ => unreachable!("unexpected checkpoint protocol {p}"),
        };
        assert_eq!(
            PacketRegistry::clientbound_block_update(p),
            expected_block_update,
            "block_update mismatch for {p}"
        );
        let rew_cmd = PacketRegistry::encode_serverbound_rewritten_command(p, "/say hello")
            .unwrap_or_else(|| panic!("missing rewritten command encoding for {p}"));
        let mut rew_cur = rew_cmd.payload().clone();
        let rew_text = mc_protocol::read_string(&mut rew_cur, 256)
            .unwrap_or_else(|e| panic!("rewritten command string decode failed for {p}: {e}"));
        if p < 759 {
            assert_eq!(rew_text, "/say hello", "legacy rewritten cmd for {p}");
            assert_eq!(
                rew_cmd.id(),
                PacketRegistry::serverbound_player_chat(p).expect("legacy chat id"),
                "legacy rewritten cmd packet id for {p}"
            );
        } else {
            assert_eq!(rew_text, "say hello", "modern rewritten cmd for {p}");
            let expected_cmd_id = match p {
                759 => 0x03,
                760..=765 => 0x04,
                _ => PacketRegistry::serverbound_unsigned_player_command(p)
                    .expect("unsigned player command id"),
            };
            assert_eq!(
                rew_cmd.id(),
                expected_cmd_id,
                "modern rewritten cmd id for {p}"
            );
        }

        let expected_ack = match p {
            4..=759 => None,
            760..=767 => Some(0x03),
            768..=770 => Some(0x04),
            771..=774 => Some(0x05),
            775..=777 => Some(0x06),
            _ => None,
        };
        assert_eq!(
            PacketRegistry::serverbound_chat_acknowledgement(p),
            expected_ack,
            "chat_ack mismatch for {p}"
        );

        if p >= 47 {
            assert!(
                PacketRegistry::clientbound_resource_pack_push(p, false).is_some(),
                "play resource pack push missing for {p}"
            );
        } else {
            assert_eq!(
                PacketRegistry::clientbound_resource_pack_push(p, false),
                None
            );
        }
        if p >= 764 {
            assert!(
                PacketRegistry::clientbound_resource_pack_push(p, true).is_some(),
                "config resource pack push missing for {p}"
            );
        }
        if p >= 765 {
            assert!(PacketRegistry::clientbound_resource_pack_pop(p, false).is_some());
            assert!(PacketRegistry::clientbound_resource_pack_pop(p, true).is_some());
        } else {
            assert_eq!(
                PacketRegistry::clientbound_resource_pack_pop(p, false),
                None
            );
            assert_eq!(PacketRegistry::clientbound_resource_pack_pop(p, true), None);
        }
        if p >= 393 {
            assert!(
                PacketRegistry::clientbound_declare_commands(p).is_some(),
                "declare_commands missing for {p}"
            );
        } else {
            assert_eq!(PacketRegistry::clientbound_declare_commands(p), None);
        }
    }
}

#[test]
fn matrix_login_and_encryption_all_34_checkpoints() {
    let player_uuid = Uuid::new_v4();
    let sess_id = Uuid::new_v4();
    let key = PlayerKey {
        expiry_epoch_ms: 1_700_000_000_000,
        public_key: vec![1, 2, 3, 4, 5],
        signature: vec![6, 7, 8, 9],
    };

    for p in ALL_MILESTONES {
        assert!(!ProtocolVersion(p).name().is_empty());

        let ls = LoginStartPacket {
            username: "MatrixUser".to_string(),
            player_uuid: Some(player_uuid),
            player_key: if (759..=760).contains(&p) {
                Some(key.clone())
            } else {
                None
            },
        };
        let encoded_ls = ls.encode_for_protocol(p);
        let decoded_ls = LoginStartPacket::decode_versioned(encoded_ls, p)
            .unwrap_or_else(|e| panic!("LoginStart decode failed for {p}: {e}"));
        assert_eq!(decoded_ls.username, "MatrixUser", "p={p}");
        if p >= 760 {
            assert_eq!(decoded_ls.player_uuid, Some(player_uuid), "p={p}");
        }

        // Verify optional fields false path on 1.19.1 - 1.20.1
        if (759..=763).contains(&p) {
            let ls_empty = LoginStartPacket {
                username: "NoOptUser".to_string(),
                player_uuid: None,
                player_key: None,
            };
            let enc = ls_empty.encode_for_protocol(p);
            let dec = LoginStartPacket::decode_versioned(enc, p)
                .unwrap_or_else(|e| panic!("LoginStart empty opt failed for {p}: {e}"));
            assert_eq!(dec.username, "NoOptUser", "p={p}");
            assert_eq!(dec.player_uuid, None, "p={p}");
            assert_eq!(dec.player_key, None, "p={p}");
        }

        let succ = LoginSuccessPacket {
            uuid: player_uuid,
            username: "MatrixUser".to_string(),
            properties: vec![ProfileProperty {
                name: "textures".to_string(),
                value: "base64val".to_string(),
                signature: Some("sig".to_string()),
            }],
            strict_error_handling: true,
            session_id: Some(sess_id),
        };
        let enc_succ = succ.encode_for_protocol(p);
        let dec_succ = LoginSuccessPacket::decode_versioned(enc_succ.clone(), p)
            .unwrap_or_else(|e| panic!("LoginSuccess decode failed for {p}: {e}"));
        assert_eq!(dec_succ.uuid, player_uuid, "p={p}");
        assert_eq!(dec_succ.username, "MatrixUser", "p={p}");
        if p < 5 {
            assert_eq!(enc_succ[0], 32, "1.7.2 must encode undashed UUID");
        } else if p < 707 {
            assert_eq!(enc_succ[0], 36, "1.7.6-1.15.2 must encode dashed UUID");
        }
        if p >= 759 {
            assert_eq!(
                dec_succ.properties.len(),
                1,
                "1.19+ carries properties p={p}"
            );
        } else {
            assert!(
                dec_succ.properties.is_empty(),
                "pre-1.19 omits properties p={p}"
            );
        }
        if p >= 776 {
            assert_eq!(
                dec_succ.session_id,
                Some(sess_id),
                "26.2+ carries session_id p={p}"
            );
        }

        let enc_req = EncryptionRequestPacket {
            server_id: String::new(),
            public_key: vec![1, 2, 3],
            verify_token: vec![4, 5, 6],
            should_authenticate: false,
        };
        let enc_bytes = enc_req.encode_for_protocol(p);
        let dec_req = EncryptionRequestPacket::decode_versioned(enc_bytes, p).expect("enc req");
        assert_eq!(dec_req.public_key, vec![1, 2, 3]);
        assert_eq!(dec_req.verify_token, vec![4, 5, 6]);
        assert_eq!(dec_req.should_authenticate, p < 766);

        let enc_resp = mc_protocol::EncryptionResponsePacket::with_verify_token(
            vec![7, 8, 9, 10],
            vec![11, 12, 13, 14],
        );
        let enc_resp_bytes = enc_resp.encode_for_protocol(p);
        let dec_resp = mc_protocol::EncryptionResponsePacket::decode_versioned(enc_resp_bytes, p)
            .expect("enc resp");
        assert_eq!(dec_resp, enc_resp);
    }
}

#[test]
fn matrix_brigadier_tab_complete_and_components() {
    for p in ALL_MILESTONES {
        if p < 393 {
            let mut legacy = BytesMut::new();
            write_string(&mut legacy, "/ser");
            let req = CommandSuggestionsRequest::decode_for_protocol(legacy.freeze(), p)
                .expect("legacy tab");
            assert_eq!(req.text, "/ser");
            let resp = CommandSuggestionsResponse {
                transaction_id: 0,
                start: 1,
                length: 3,
                suggestions: vec![CommandSuggestion {
                    text: "server".to_string(),
                    tooltip: None,
                }],
            };
            let mut slice = resp.encode_legacy();
            assert_eq!(read_varint(&mut slice).expect("count"), 1);
        } else {
            let req = CommandSuggestionsRequest {
                transaction_id: 7,
                text: "/server ".to_string(),
            };
            let dec = CommandSuggestionsRequest::decode_for_protocol(req.encode(), p)
                .expect("modern tab");
            assert_eq!(dec.transaction_id, 7);
            assert_eq!(dec.text, "/server ");
        }

        if p >= 393 {
            let arg_type_bytes = if p < 759 {
                let mut b = BytesMut::new();
                write_string(&mut b, "minecraft:angle");
                b.freeze()
            } else {
                let mut b = BytesMut::new();
                let res_id = if p >= 771 {
                    44
                } else if p >= 766 {
                    43
                } else if p == 765 {
                    42
                } else {
                    // 759..=760 has 43 (resource_or_tag), 761..=764 has 41..=44
                    if p >= 761 {
                        41
                    } else {
                        43
                    }
                };
                write_varint(&mut b, res_id);
                write_string(&mut b, "minecraft:item");
                b.freeze()
            };
            let root = WireCommandNode {
                flags: 0x00,
                children: vec![1],
                redirect: None,
                name: None,
                raw_argument_data: bytes::Bytes::new(),
            };
            let lit = WireCommandNode {
                flags: 0x01,
                children: vec![2],
                redirect: None,
                name: Some("testcmd".to_string()),
                raw_argument_data: bytes::Bytes::new(),
            };
            let arg = WireCommandNode {
                flags: 0x06,
                children: Vec::new(),
                redirect: None,
                name: Some("arg".to_string()),
                raw_argument_data: arg_type_bytes,
            };
            let graph = serialize_command_graph(&[root, lit, arg], 0);
            let trees = vec![ProxyCommandTree {
                name: "server",
                children: vec!["lobby"],
            }];
            let injected = inject_proxy_commands_into_declare_commands_versioned(&graph, &trees, p)
                .unwrap_or_else(|e| panic!("DeclareCommands failed for {p}: {e}"));
            let (nodes, _) = mc_protocol::parse_command_graph(&injected, p)
                .unwrap_or_else(|e| panic!("reparse failed for {p}: {e}"));
            assert!(
                nodes.iter().any(|n| n.name.as_deref() == Some("server")),
                "missing injected command for {p}"
            );
        }

        if p >= 765 {
            let nbt_bytes = json_to_anonymous_nbt(
                &json!({
                    "text": "Join",
                    "clickEvent": { "action": "run_command", "value": "/server lobby" },
                    "hoverEvent": { "action": "show_text", "contents": { "text": "Switch" } }
                }),
                p,
            );
            let s = String::from_utf8_lossy(&nbt_bytes);
            if p >= 770 {
                assert!(s.contains("click_event"));
                assert!(s.contains("hover_event"));
            } else {
                assert!(s.contains("clickEvent"));
                assert!(s.contains("hoverEvent"));
            }
        }
    }

    // Extra 1.19.4 time i32 parser property verification
    let mut b = BytesMut::new();
    write_varint(&mut b, 40); // 1.19.4 minecraft:time
    b.put_i32(0);
    let root = WireCommandNode {
        flags: 0x00,
        children: vec![1],
        redirect: None,
        name: None,
        raw_argument_data: bytes::Bytes::new(),
    };
    let time_arg = WireCommandNode {
        flags: 0x06,
        children: Vec::new(),
        redirect: None,
        name: Some("duration".to_string()),
        raw_argument_data: b.freeze(),
    };
    let graph = serialize_command_graph(&[root, time_arg], 0);
    assert!(mc_protocol::parse_command_graph(&graph, 762).is_ok());
}

#[test]
fn matrix_forwarding_modes() {
    let profile = PlayerProfile {
        id: Uuid::new_v4(),
        name: "Forwarder".to_string(),
        properties: vec![ProfileProperty {
            name: "textures".to_string(),
            value: "v".to_string(),
            signature: None,
        }],
    };
    let key = ForwardedPlayerKey {
        expires_at: 1_800_000_000_000,
        public_key: vec![1, 2, 3],
        key_signature: vec![4, 5, 6],
        signature_holder: Some(Uuid::new_v4()),
    };
    let secret = b"matrix-secret-key";

    for ver in 1..=4 {
        let data = create_modern_forwarding_data_ext(secret, "10.0.0.5", &profile, ver, Some(&key))
            .expect("encode fwd");
        let parsed = verify_modern_forwarding_data(secret, &data).expect("verify fwd");
        assert_eq!(parsed.version, ver);
        assert_eq!(parsed.profile.id, profile.id);
    }

    assert_eq!(
        MODERN_FORWARDING_CHANNEL,
        concat!("vel", "ocity:player_info")
    );
    let legacy = create_legacy_forwarding_address("mc.example.com\0FML\0", "10.0.0.5", &profile);
    assert!(legacy.ends_with("\0FML\0"));
    let bg = create_bungeeguard_forwarding_address("mc.example.com", "10.0.0.5", &profile, "tok");
    assert!(bg.contains("bungeeguard-token"));
}

#[test]
fn matrix_missing_packet_groups_ids_and_roundtrips() {
    // Verify exact boundary availability and IDs across ALL 34 protocol checkpoints
    for p in ALL_MILESTONES {
        assert_eq!(
            PacketRegistry::clientbound_server_data(p).is_some(),
            p >= 759
        );
        assert_eq!(
            PacketRegistry::serverbound_player_loaded(p).is_some(),
            p >= 769
        );
        assert_eq!(
            PacketRegistry::clientbound_post_effects(p, false).is_some(),
            p >= 777
        );
        assert_eq!(
            PacketRegistry::clientbound_post_effects(p, true).is_some(),
            p >= 777
        );
        assert_eq!(
            PacketRegistry::clientbound_sound_entity(p).is_some(),
            p >= 477
        );
        assert_eq!(
            PacketRegistry::clientbound_stop_sound(p).is_some(),
            p >= 393
        );
        assert_eq!(
            PacketRegistry::clientbound_player_chat_completion(p).is_some(),
            p >= 760
        );
        assert_eq!(
            PacketRegistry::clientbound_dialog_clear_for_state(p, true).is_some(),
            p >= 771
        );
        assert_eq!(
            PacketRegistry::clientbound_dialog_clear_for_state(p, false).is_some(),
            p >= 771
        );
        assert_eq!(
            PacketRegistry::clientbound_dialog_show_for_state(p, true).is_some(),
            p >= 771
        );
        assert_eq!(
            PacketRegistry::clientbound_dialog_show_for_state(p, false).is_some(),
            p >= 771
        );
        assert_eq!(
            PacketRegistry::clientbound_ping(p, true).is_some(),
            p >= 764
        );
        assert_eq!(
            PacketRegistry::serverbound_pong(p, true).is_some(),
            p >= 764
        );
        assert_eq!(
            PacketRegistry::clientbound_ping(p, false).is_some(),
            p >= 755
        );
        assert_eq!(
            PacketRegistry::serverbound_pong(p, false).is_some(),
            p >= 755
        );

        if p >= 759 {
            let desc = if p >= 765 {
                Some(ServerDataDescription::AnonymousNbt(bytes::Bytes::from(
                    json_to_anonymous_nbt(&json!({ "text": "Proxy" }), p),
                )))
            } else {
                Some(ServerDataDescription::Json(
                    "{\"text\":\"Proxy\"}".to_string(),
                ))
            };
            let icon = if p >= 762 {
                Some(ServerDataIcon::RawBytes(vec![0x89, 0x50, 0x4E, 0x47]))
            } else {
                Some(ServerDataIcon::DataUrl(
                    "data:image/png;base64,iVBORw==".to_string(),
                ))
            };
            let pkt = ServerDataPacket {
                description: desc,
                icon,
                previews_chat: p < 761,
                enforce_secure_chat: (760..=765).contains(&p),
            };
            let decoded = ServerDataPacket::decode(pkt.encode(p), p).expect("decode server data");
            assert_eq!(decoded, pkt, "ServerData roundtrip failed for {p}");
        }

        if p >= 477 {
            let snd = if p >= 761 {
                ClientboundSoundEntityPacket {
                    sound: SoundReference::Direct {
                        name: "minecraft:entity.experience_orb.pickup".to_string(),
                        fixed_range: Some(16.0),
                    },
                    source: 1,
                    emitter_entity_id: 99,
                    volume: 0.75,
                    pitch: 1.25,
                    seed: Some(123_456_789),
                }
            } else {
                ClientboundSoundEntityPacket {
                    sound: SoundReference::RegistryId(12),
                    source: 2,
                    emitter_entity_id: 42,
                    volume: 1.0,
                    pitch: 0.9,
                    seed: if p >= 759 { Some(98765) } else { None },
                }
            };
            let decoded = ClientboundSoundEntityPacket::decode(snd.encode(p), p)
                .expect("decode sound entity");
            assert_eq!(decoded, snd, "SoundEntity roundtrip failed for {p}");
        }

        if p >= 393 {
            let stop = ClientboundStopSoundPacket {
                source: Some(3),
                sound_name: Some("minecraft:music.menu".to_string()),
            };
            assert_eq!(
                ClientboundStopSoundPacket::decode(stop.encode()).expect("stop sound"),
                stop
            );
        }

        if p >= 760 {
            let comp = PlayerChatCompletionPacket {
                action: ChatCompletionAction::Set,
                completions: vec!["Alice".to_string(), "Bob".to_string()],
            };
            assert_eq!(
                PlayerChatCompletionPacket::decode(comp.encode()).expect("chat comp"),
                comp
            );
        }

        if p >= 771 {
            let play_id_only = DialogShowPacket {
                id: 7,
                nbt_data: bytes::Bytes::new(),
            };
            assert_eq!(
                DialogShowPacket::decode(play_id_only.encode(false), false).expect("dialog play"),
                play_id_only
            );
            let play_inline = DialogShowPacket {
                id: 0,
                nbt_data: bytes::Bytes::from_static(b"\x0A\x00"),
            };
            assert_eq!(
                DialogShowPacket::decode(play_inline.encode(false), false).expect("dialog inline"),
                play_inline
            );
            assert_eq!(
                DialogClearPacket::decode(DialogClearPacket.encode()).expect("dialog clear"),
                DialogClearPacket
            );
        }

        if p >= 755 {
            let ping = PingIdentifyPacket { id: -424242 };
            assert_eq!(
                PingIdentifyPacket::decode(ping.encode()).expect("ping"),
                ping
            );
        }
    }

    // Spot-check exact IDs against reference checkpoints
    assert_eq!(PacketRegistry::clientbound_server_data(759), Some(0x3F));
    assert_eq!(PacketRegistry::clientbound_server_data(765), Some(0x49));
    assert_eq!(PacketRegistry::clientbound_server_data(777), Some(0x58));
    assert_eq!(PacketRegistry::serverbound_player_loaded(769), Some(0x2A));
    assert_eq!(PacketRegistry::serverbound_player_loaded(771), Some(0x2B));
    assert_eq!(PacketRegistry::serverbound_player_loaded(775), Some(0x2C));
    assert_eq!(PacketRegistry::serverbound_player_loaded(777), Some(0x2C));
    assert_eq!(
        PacketRegistry::clientbound_post_effects(777, true),
        Some(0x0A)
    );
    assert_eq!(
        PacketRegistry::clientbound_post_effects(777, false),
        Some(0x53)
    );
    assert_eq!(PacketRegistry::clientbound_sound_entity(477), Some(0x50));
    assert_eq!(PacketRegistry::clientbound_sound_entity(765), Some(0x65));
    assert_eq!(PacketRegistry::clientbound_sound_entity(777), Some(0x76));
    assert_eq!(PacketRegistry::clientbound_stop_sound(393), Some(0x4C));
    assert_eq!(PacketRegistry::clientbound_stop_sound(765), Some(0x68));
    assert_eq!(PacketRegistry::clientbound_stop_sound(777), Some(0x79));
    assert_eq!(
        PacketRegistry::clientbound_player_chat_completion(760),
        Some(0x15)
    );
    assert_eq!(
        PacketRegistry::clientbound_player_chat_completion(777),
        Some(0x17)
    );
    assert_eq!(
        PacketRegistry::clientbound_dialog_clear_for_state(771, false),
        Some(0x84)
    );
    assert_eq!(
        PacketRegistry::clientbound_dialog_show_for_state(771, false),
        Some(0x85)
    );
    assert_eq!(
        PacketRegistry::clientbound_dialog_clear_for_state(777, false),
        Some(0x8E)
    );
    assert_eq!(
        PacketRegistry::clientbound_dialog_show_for_state(777, false),
        Some(0x8F)
    );
    assert_eq!(PacketRegistry::clientbound_ping(764, true), Some(0x04));
    assert_eq!(PacketRegistry::serverbound_pong(777, true), Some(0x05));
    assert_eq!(PacketRegistry::clientbound_ping(777, false), Some(0x3E));
    assert_eq!(PacketRegistry::serverbound_pong(777, false), Some(0x2D));

    let post = ClientboundPostEffectsPacket {
        post_effects: vec![
            "minecraft:blobs".to_string(),
            "minecraft:creeper".to_string(),
        ],
    };
    assert_eq!(
        ClientboundPostEffectsPacket::decode(post.encode()).expect("post effects"),
        post
    );
    assert_eq!(
        ServerboundPlayerLoadedPacket::decode(ServerboundPlayerLoadedPacket.encode())
            .expect("player loaded"),
        ServerboundPlayerLoadedPacket
    );
}

#[test]
fn test_1_21_5_to_1_21_8_packet_ids_and_protocol_version_bounds() {
    assert!(!ProtocolVersion(-1).is_supported());
    assert!(!ProtocolVersion(0).is_supported());
    assert!(!ProtocolVersion(3).is_supported());
    assert!(ProtocolVersion(ProtocolVersion::MINIMUM).is_supported());
    assert!(ProtocolVersion(770).is_supported());
    assert!(ProtocolVersion(771).is_supported());
    assert!(ProtocolVersion(772).is_supported());
    assert!(ProtocolVersion(ProtocolVersion::MAXIMUM).is_supported());
    assert!(!ProtocolVersion(778).is_supported());
    assert!(!ProtocolVersion(9999).is_supported());

    for (proto, transfer_id, links_id, report_id, tags_id) in [
        (770, 0x7A, 0x82, 0x81, 0x7F),
        (771, 0x7A, 0x82, 0x81, 0x7F),
        (772, 0x7A, 0x82, 0x81, 0x7F),
        (773, 0x7F, 0x87, 0x86, 0x84),
        (777, 0x84, 0x8C, 0x8B, 0x89),
    ] {
        assert_eq!(
            PacketRegistry::clientbound_transfer(proto, false),
            Some(transfer_id),
            "Transfer play ID mismatch for proto {proto}"
        );
        assert_eq!(
            PacketRegistry::clientbound_server_links(proto, false),
            Some(links_id),
            "ServerLinks play ID mismatch for proto {proto}"
        );
        assert_eq!(
            PacketRegistry::clientbound_custom_report_details(proto, false),
            Some(report_id),
            "CustomReportDetails play ID mismatch for proto {proto}"
        );
        assert_eq!(
            PacketRegistry::clientbound_update_tags_play(proto),
            Some(tags_id),
            "UpdateTags play ID mismatch for proto {proto}"
        );
    }
}

#[test]
fn matrix_hud_scoreboard_and_container_packet_ids() {
    for p in ALL_MILESTONES {
        assert!(PacketRegistry::clientbound_display_objective(p) >= 0);
        assert!(PacketRegistry::clientbound_update_score(p) >= 0);
        assert!(PacketRegistry::clientbound_open_screen(p) >= 0);
        assert!(PacketRegistry::clientbound_container_set_content(p) >= 0);
        assert!(PacketRegistry::clientbound_container_close(p) >= 0);
        assert!(PacketRegistry::serverbound_container_click(p) >= 0);
        assert!(PacketRegistry::serverbound_container_close(p) >= 0);
        if p >= 765 {
            assert!(PacketRegistry::clientbound_reset_score(p).is_some());
        } else {
            assert_eq!(PacketRegistry::clientbound_reset_score(p), None);
        }
    }

    assert_eq!(PacketRegistry::clientbound_display_objective(47), 0x3D);
    assert_eq!(PacketRegistry::clientbound_update_score(47), 0x3C);
    assert_eq!(PacketRegistry::clientbound_open_screen(47), 0x2D);
    assert_eq!(PacketRegistry::clientbound_container_set_content(47), 0x30);
    assert_eq!(PacketRegistry::clientbound_container_close(47), 0x2E);
    assert_eq!(PacketRegistry::serverbound_container_click(47), 0x0E);
    assert_eq!(PacketRegistry::serverbound_container_close(47), 0x0D);

    assert_eq!(PacketRegistry::clientbound_display_objective(765), 0x55);
    assert_eq!(PacketRegistry::clientbound_update_score(765), 0x5F);
    assert_eq!(PacketRegistry::clientbound_reset_score(765), Some(0x42));
    assert_eq!(PacketRegistry::clientbound_open_screen(765), 0x31);
    assert_eq!(PacketRegistry::clientbound_container_set_content(765), 0x13);
    assert_eq!(PacketRegistry::clientbound_container_close(765), 0x12);
    assert_eq!(PacketRegistry::serverbound_container_click(765), 0x0D);
    assert_eq!(PacketRegistry::serverbound_container_close(765), 0x0E);

    assert_eq!(PacketRegistry::clientbound_display_objective(777), 0x64);
    assert_eq!(PacketRegistry::clientbound_update_score(777), 0x70);
    assert_eq!(PacketRegistry::clientbound_reset_score(777), Some(0x50));
    assert_eq!(PacketRegistry::clientbound_open_screen(777), 0x3C);
    assert_eq!(PacketRegistry::clientbound_container_set_content(777), 0x12);
    assert_eq!(PacketRegistry::clientbound_container_close(777), 0x11);
    assert_eq!(PacketRegistry::serverbound_container_click(777), 0x12);
    assert_eq!(PacketRegistry::serverbound_container_close(777), 0x13);
}
