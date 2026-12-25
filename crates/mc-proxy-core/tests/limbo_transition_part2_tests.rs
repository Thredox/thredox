#[path = "common/limbo_helpers.rs"]
#[allow(dead_code)]
mod limbo_helpers;

use futures_util::{SinkExt, StreamExt};
use limbo_helpers::{
    await_reconfig_and_enter_play, build_proxy_harness, connect_mock_client, finish_mock_config,
    read_play_spawn_summary, spawn_mock_backend, start_proxy_listener, PlaySpawnSummary,
};
use mc_config::ServerConfig;
use mc_limbo::{Dimension, GameMode, Location, WorldVersion};
use mc_protocol::{read_varint, write_varint, PacketRegistry, RawPacket};
use mc_proxy_core::limbo::{LimboHookHandler, LoginLimboEntry};
use mc_proxy_core::registry::PlayerSessionEvent;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_util::codec::Framed;
use uuid::Uuid;

struct LoginWorldHook {
    entries: Vec<(i32, &'static str)>,
}

impl LimboHookHandler for LoginWorldHook {
    fn collect_login_limbo_entries(&self, _uuid: Uuid, _username: &str) -> Vec<LoginLimboEntry> {
        self.entries
            .iter()
            .map(|(world_id, plugin_id)| LoginLimboEntry {
                world_id: *world_id,
                plugin_id: Some((*plugin_id).to_string()),
            })
            .collect()
    }
}

async fn read_until_open_screen(
    framed: &mut Framed<TcpStream, mc_protocol::MinecraftCodec>,
    proto: i32,
) {
    let open_screen_id = PacketRegistry::clientbound_open_screen(proto);
    let mut saw_open = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(200), framed.next()).await {
            if pkt.id() == open_screen_id {
                saw_open = true;
                break;
            }
        }
    }
    assert!(saw_open, "expected OpenScreen packet on proto {proto}");
}

async fn ack_sync_position(
    framed: &mut Framed<TcpStream, mc_protocol::MinecraftCodec>,
    proto: i32,
    payload: &[u8],
) {
    let mut slice = payload;
    let tp_id = read_varint(&mut slice).unwrap_or(1).max(1);
    if let Some(acc_id) = PacketRegistry::serverbound_accept_teleportation(proto) {
        let mut buf = Vec::new();
        write_varint(&mut buf, tp_id);
        if proto >= 777 {
            buf.extend_from_slice(&0.5f64.to_be_bytes());
            buf.extend_from_slice(&70.0f64.to_be_bytes());
            buf.extend_from_slice(&0.5f64.to_be_bytes());
            buf.extend_from_slice(&0.0f32.to_be_bytes());
            buf.extend_from_slice(&0.0f32.to_be_bytes());
        }
        let _ = framed
            .send(RawPacket::new(acc_id, bytes::Bytes::from(buf)))
            .await;
    }
}

async fn assert_1_20_2_plus_transition_sequence(
    framed: &mut Framed<TcpStream, mc_protocol::MinecraftCodec>,
    proto: i32,
    expect_container_close: bool,
) -> PlaySpawnSummary {
    let close_id = PacketRegistry::clientbound_container_close(proto);
    let start_cfg_id = PacketRegistry::clientbound_start_configuration(proto).expect("start cfg");
    let ack_cfg_id =
        PacketRegistry::serverbound_configuration_acknowledged(proto).expect("ack cfg");
    let reg_data_id = PacketRegistry::clientbound_registry_data(proto);
    let finish_cfg_id = PacketRegistry::clientbound_finish_configuration(proto);
    let finish_ack_id = PacketRegistry::serverbound_finish_configuration_ack(proto);
    let join_id = PacketRegistry::clientbound_game_join(proto);
    let chunk_id = PacketRegistry::clientbound_chunk_data(proto);
    let sync_id = PacketRegistry::clientbound_synchronize_player_position(proto);

    let mut saw_close_before_start = false;
    let mut join_before_start = 0usize;
    let mut saw_start = false;
    let deadline_start = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline_start {
        if let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(250), framed.next()).await {
            if pkt.id() == close_id {
                saw_close_before_start = true;
            } else if pkt.id() == join_id {
                join_before_start += 1;
            } else if pkt.id() == start_cfg_id {
                saw_start = true;
                break;
            }
        }
    }
    assert!(saw_start, "proto {proto}: expected StartConfiguration");
    assert_eq!(
        join_before_start, 0,
        "proto {proto}: must never emit JoinGame while still in Play before StartConfiguration"
    );
    if expect_container_close {
        assert!(
            saw_close_before_start,
            "proto {proto}: expected ContainerClose before StartConfiguration"
        );
    }

    framed
        .send(RawPacket::new(ack_cfg_id, bytes::Bytes::new()))
        .await
        .expect("send ConfigurationAcknowledged");

    let mut saw_registry_data = false;
    let mut saw_finish_cfg = false;
    let deadline_cfg = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline_cfg {
        if let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(250), framed.next()).await {
            if pkt.id() == reg_data_id {
                saw_registry_data = true;
            } else if pkt.id() == finish_cfg_id {
                saw_finish_cfg = true;
                break;
            }
        }
    }
    assert!(
        saw_registry_data,
        "proto {proto}: expected RegistryData in Configuration"
    );
    assert!(
        saw_finish_cfg,
        "proto {proto}: expected FinishConfiguration"
    );

    framed
        .send(RawPacket::new(finish_ack_id, bytes::Bytes::new()))
        .await
        .expect("send FinishConfigurationAck");

    let mut summary = PlaySpawnSummary::default();
    let mut join_count = 0usize;
    for _ in 0..160 {
        let pkt = timeout(Duration::from_secs(3), framed.next())
            .await
            .expect("play transition timeout")
            .expect("stream open")
            .expect("decode pkt");
        if pkt.id() == join_id {
            join_count += 1;
            if pkt.payload().len() >= 4 {
                let p = pkt.payload();
                summary.join_entity_id = Some(i32::from_be_bytes([p[0], p[1], p[2], p[3]]));
            }
        } else if pkt.id() == chunk_id {
            summary.chunk_packets += 1;
        } else if pkt.id() == sync_id {
            summary.saw_sync_pos = true;
            ack_sync_position(framed, proto, pkt.payload()).await;
            break;
        }
    }
    while let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(60), framed.next()).await {
        if pkt.id() == join_id {
            join_count += 1;
        }
    }
    assert_eq!(
        join_count, 1,
        "proto {proto}: expected exactly 1 JoinGame after FinishConfigurationAck"
    );
    assert!(
        summary.chunk_packets >= 1 && summary.saw_sync_pos,
        "proto {proto}: expected new world chunks and SyncPos"
    );
    summary
}

#[tokio::test]
async fn test_1_20_4_and_26_3_in_limbo_world_transitions_close_window_and_use_config() {
    for proto in [765, 777] {
        let harness = build_proxy_harness(HashMap::new(), Vec::new(), 10);
        let spawn_b = Location::new(10.5, 80.0, -4.5, 45.0, 0.0);
        let spawn_c = Location::new(-2.5, 70.0, 3.5, 90.0, 0.0);
        let w1 = harness
            .limbo_manager
            .worlds()
            .create_world(Dimension::Overworld, -64, 384, None)
            .expect("w1");
        let w2 = harness
            .limbo_manager
            .worlds()
            .create_world(Dimension::TheEnd, 0, 256, None)
            .expect("w2");
        let w3 = harness
            .limbo_manager
            .worlds()
            .create_world(Dimension::Overworld, -64, 384, None)
            .expect("w3");

        harness.limbo_manager.add_hook(Arc::new(LoginWorldHook {
            entries: vec![(w1, "test-login")],
        }));

        let proxy_addr = start_proxy_listener(Arc::clone(&harness.handler)).await;
        let (mut client, uuid) = connect_mock_client(proxy_addr, proto, "WinTransUsr").await;
        finish_mock_config(&mut client, proto).await;
        let init_spawn = read_play_spawn_summary(&mut client, proto).await;
        assert!(init_spawn.join_entity_id.is_some() && init_spawn.saw_sync_pos);

        let handle = harness.limbo_manager.session(&uuid).expect("limbo handle");
        assert!(handle.open_inventory(9, "Menu A", 3, vec![None; 27]));
        read_until_open_screen(&mut client, proto).await;

        assert!(handle.switch_world(w2, spawn_b, GameMode::Spectator));
        assert_1_20_2_plus_transition_sequence(&mut client, proto, true).await;
        assert_eq!(handle.world_id(), w2);

        assert!(handle.open_inventory(11, "Menu B", 2, vec![None; 18]));
        read_until_open_screen(&mut client, proto).await;

        assert!(harness.registry.send_to_player(
            &uuid,
            PlayerSessionEvent::EnterLimbo {
                world_id: w3,
                spawn: spawn_c,
                gamemode: GameMode::Adventure,
            },
        ));
        assert_1_20_2_plus_transition_sequence(&mut client, proto, true).await;
        assert_eq!(handle.world_id(), w3);

        drop(client);
    }
}

#[tokio::test]
async fn test_limbo_switch_server_event_closes_open_window_before_handoff() {
    for proto in [754, 765, 777] {
        let (backend_addr, _backend_task) = spawn_mock_backend(proto, 7777).await;
        let mut servers = HashMap::new();
        servers.insert(
            "lobby".to_string(),
            ServerConfig::new(backend_addr.to_string()),
        );
        let harness = build_proxy_harness(servers, vec!["lobby".to_string()], 10);
        let w1 = harness
            .limbo_manager
            .worlds()
            .create_world(Dimension::Overworld, -64, 384, None)
            .expect("w1");
        harness.limbo_manager.add_hook(Arc::new(LoginWorldHook {
            entries: vec![(w1, "gate-a")],
        }));

        let proxy_addr = start_proxy_listener(Arc::clone(&harness.handler)).await;
        let (mut client, uuid) = connect_mock_client(proxy_addr, proto, "SwWinUser").await;
        if proto >= 764 {
            finish_mock_config(&mut client, proto).await;
        }
        let init_spawn = read_play_spawn_summary(&mut client, proto).await;
        assert!(init_spawn.saw_sync_pos);

        let handle = harness.limbo_manager.session(&uuid).expect("limbo handle");
        assert!(handle.open_inventory(7, "Transfer Menu", 1, vec![None; 9]));
        read_until_open_screen(&mut client, proto).await;

        assert!(harness
            .registry
            .send_to_player(&uuid, PlayerSessionEvent::SwitchServer("lobby".to_string())));

        let close_id = PacketRegistry::clientbound_container_close(proto);
        if proto >= 764 {
            let start_cfg_id =
                PacketRegistry::clientbound_start_configuration(proto).expect("start cfg");
            let ack_cfg_id =
                PacketRegistry::serverbound_configuration_acknowledged(proto).expect("ack cfg");
            let mut saw_close_before_start = false;
            let mut saw_start = false;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
            while tokio::time::Instant::now() < deadline {
                if let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(200), client.next()).await
                {
                    if pkt.id() == close_id {
                        saw_close_before_start = true;
                    } else if pkt.id() == start_cfg_id {
                        saw_start = true;
                        break;
                    }
                }
            }
            assert!(
                saw_close_before_start && saw_start,
                "proto {proto}: ContainerClose must precede StartConfiguration on SwitchServer"
            );
            client
                .send(RawPacket::new(ack_cfg_id, bytes::Bytes::new()))
                .await
                .expect("send config ack");
            finish_mock_config(&mut client, proto).await;
            let backend_spawn = read_play_spawn_summary(&mut client, proto).await;
            assert_eq!(backend_spawn.join_entity_id, Some(7777));
        } else {
            let join_id = PacketRegistry::clientbound_game_join(proto);
            let respawn_id = PacketRegistry::clientbound_respawn(proto);
            let mut saw_close_before_handoff = false;
            let mut saw_backend_join = false;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
            while tokio::time::Instant::now() < deadline {
                if let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(200), client.next()).await
                {
                    if pkt.id() == close_id {
                        saw_close_before_handoff = true;
                    } else if pkt.id() == respawn_id || pkt.id() == join_id {
                        if pkt.id() == join_id && pkt.payload().len() >= 4 {
                            let p = pkt.payload();
                            if i32::from_be_bytes([p[0], p[1], p[2], p[3]]) == 7777 {
                                saw_backend_join = true;
                                break;
                            }
                        }
                        if pkt.id() == respawn_id {
                            assert!(
                                saw_close_before_handoff,
                                "proto {proto}: ContainerClose must precede handoff Respawn"
                            );
                        }
                    }
                }
            }
            assert!(
                saw_close_before_handoff && saw_backend_join,
                "proto {proto}: expected ContainerClose before backend JoinGame"
            );
        }

        drop(client);
    }
}

#[tokio::test]
async fn test_multi_plugin_pass_login_chain_across_1_16_5_1_20_4_and_26_3() {
    for proto in [754, 765, 777] {
        let (backend_addr, _backend_task) = spawn_mock_backend(proto, 8888).await;
        let mut servers = HashMap::new();
        servers.insert(
            "lobby".to_string(),
            ServerConfig::new(backend_addr.to_string()),
        );
        let harness = build_proxy_harness(servers, vec!["lobby".to_string()], 10);
        let spawn_a = Location::new(0.5, 64.0, 0.5, 0.0, 0.0);
        let spawn_b = Location::new(4.5, 72.0, -3.5, 180.0, 0.0);
        let w1 = harness
            .limbo_manager
            .worlds()
            .create_world(Dimension::Overworld, 0, 256, None)
            .expect("w1");
        let w2 = harness
            .limbo_manager
            .worlds()
            .create_world(Dimension::TheEnd, 0, 256, None)
            .expect("w2");
        let w3 = harness
            .limbo_manager
            .worlds()
            .create_world(Dimension::Overworld, 0, 256, None)
            .expect("w3-same-dim");

        let entries = if WorldVersion::from_protocol(proto)
            .expect("ver")
            .has_configuration_state()
        {
            vec![(w1, "plugin-alpha"), (w2, "plugin-beta")]
        } else {
            vec![
                (w1, "plugin-alpha"),
                (w2, "plugin-beta"),
                (w3, "plugin-gamma"),
            ]
        };
        harness
            .limbo_manager
            .add_hook(Arc::new(LoginWorldHook { entries }));

        let proxy_addr = start_proxy_listener(Arc::clone(&harness.handler)).await;
        let (mut client, uuid) = connect_mock_client(proxy_addr, proto, "ChainUser").await;
        if proto >= 764 {
            finish_mock_config(&mut client, proto).await;
        }
        let spawn1 = read_play_spawn_summary(&mut client, proto).await;
        assert!(spawn1.chunk_packets >= 1 && spawn1.saw_sync_pos);

        let handle = harness.limbo_manager.session(&uuid).expect("handle");
        assert_eq!(handle.world_id(), w1);
        assert!(handle.open_inventory(12, "Chain Menu", 1, vec![None; 9]));
        read_until_open_screen(&mut client, proto).await;

        assert!(handle.pass_login());
        if proto >= 764 {
            assert_1_20_2_plus_transition_sequence(&mut client, proto, true).await;
            assert_eq!(handle.world_id(), w2);

            assert!(handle.pass_login());
            let backend_spawn = await_reconfig_and_enter_play(&mut client, proto).await;
            assert_eq!(backend_spawn.join_entity_id, Some(8888));
        } else {
            // 1.16.5 Limbo A (Overworld) -> Limbo B (TheEnd): ContainerClose -> ChunkUnload -> Respawn -> Chunks -> SyncPos, 0 JoinGame
            assert_legacy_in_limbo_switch(&mut client, proto, true, 1).await;
            assert_eq!(handle.world_id(), w2);

            // 1.16.5 Limbo B (TheEnd) -> Limbo C (Overworld, then Overworld->Overworld swap via pass_login check)
            assert!(handle.switch_world(w3, spawn_b, GameMode::Adventure));
            assert_legacy_in_limbo_switch(&mut client, proto, false, 1).await;
            assert_eq!(handle.world_id(), w3);

            let w4 = harness
                .limbo_manager
                .worlds()
                .create_world(Dimension::Overworld, 0, 256, None)
                .expect("w4-same-dim");
            assert!(handle.open_inventory(14, "SameDim Menu", 1, vec![None; 9]));
            read_until_open_screen(&mut client, proto).await;
            assert!(handle.switch_world(w4, spawn_a, GameMode::Adventure));
            // Overworld -> Overworld forces alt-Nether Respawn + Overworld Respawn (2 Respawns, 0 JoinGame)
            assert_legacy_in_limbo_switch(&mut client, proto, true, 2).await;
            assert_eq!(handle.world_id(), w4);

            assert!(handle.pass_login());
            assert_legacy_in_limbo_switch(&mut client, proto, false, 2).await;
            assert!(handle.pass_login());
            let backend_spawn = read_play_spawn_summary(&mut client, proto).await;
            assert_eq!(backend_spawn.join_entity_id, Some(8888));
        }

        for _ in 0..40 {
            if harness.limbo_manager.active_session_count() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(harness.limbo_manager.active_session_count(), 0);
        drop(client);
    }
}

async fn assert_legacy_in_limbo_switch(
    framed: &mut Framed<TcpStream, mc_protocol::MinecraftCodec>,
    proto: i32,
    expect_close: bool,
    expected_respawns: usize,
) {
    let close_id = PacketRegistry::clientbound_container_close(proto);
    let unload_id = PacketRegistry::clientbound_chunk_unload(proto);
    let respawn_id = PacketRegistry::clientbound_respawn(proto);
    let join_id = PacketRegistry::clientbound_game_join(proto);
    let chunk_id = PacketRegistry::clientbound_chunk_data(proto);
    let sync_id = PacketRegistry::clientbound_synchronize_player_position(proto);

    let mut close_idx = None;
    let mut first_respawn_idx = None;
    let mut respawn_count = 0usize;
    let mut unload_count = 0usize;
    let mut join_count = 0usize;
    let mut chunk_count = 0usize;
    let mut saw_sync_pos = false;

    for idx in 0..192usize {
        let pkt = timeout(Duration::from_secs(3), framed.next())
            .await
            .expect("legacy limbo transition timeout")
            .expect("stream open")
            .expect("decode");
        if pkt.id() == close_id {
            close_idx.get_or_insert(idx);
        } else if pkt.id() == unload_id {
            unload_count += 1;
        } else if pkt.id() == respawn_id {
            first_respawn_idx.get_or_insert(idx);
            respawn_count += 1;
        } else if pkt.id() == join_id {
            join_count += 1;
        } else if pkt.id() == chunk_id {
            chunk_count += 1;
        } else if pkt.id() == sync_id {
            saw_sync_pos = true;
            ack_sync_position(framed, proto, pkt.payload()).await;
            break;
        }
    }
    while let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(60), framed.next()).await {
        if pkt.id() == join_id {
            join_count += 1;
        }
    }

    assert_eq!(
        join_count, 0,
        "proto {proto}: <1.20.2 in-Limbo world transition must NOT re-emit JoinGame"
    );
    assert!(
        unload_count >= 1,
        "proto {proto}: expected ChunkUnload packets"
    );
    assert_eq!(
        respawn_count, expected_respawns,
        "proto {proto}: unexpected Respawn count"
    );
    if expect_close {
        let c_idx = close_idx.expect("expected ContainerClose before Respawn");
        let r_idx = first_respawn_idx.expect("expected Respawn");
        assert!(c_idx < r_idx, "ContainerClose must arrive before Respawn");
    }
    assert!(
        chunk_count >= 1 && saw_sync_pos,
        "proto {proto}: expected new chunks and SyncPos after Respawn"
    );
}
