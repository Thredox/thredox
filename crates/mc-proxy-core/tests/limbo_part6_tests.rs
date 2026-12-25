#[path = "common/limbo_helpers.rs"]
mod limbo_helpers;

use futures_util::{SinkExt, StreamExt};
use limbo_helpers::{
    await_reconfig_and_enter_play, build_proxy_harness, connect_mock_client, finish_mock_config,
    read_play_spawn_summary, send_chat_or_command, send_keepalive_ack, send_move_pos_rot,
    spawn_mock_backend, start_proxy_listener,
};
use mc_config::ServerConfig;
use mc_limbo::Dimension;
use mc_protocol::{parse_command_graph, read_uuid, read_varint, PacketRegistry, RawPacket};
use mc_proxy_core::limbo::{LimboHookHandler, LimboManager};
use std::collections::HashMap;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;
use uuid::Uuid;

struct Part6Hook {
    limbo: Arc<LimboManager>,
    world_id: AtomicI32,
    moves: AtomicUsize,
    disconnects: AtomicUsize,
}

impl LimboHookHandler for Part6Hook {
    fn on_login_limbo_register(&self, _uuid: Uuid, _username: &str) -> i32 {
        self.world_id.load(Ordering::SeqCst)
    }

    fn on_limbo_spawn(&self, _uuid: Uuid, _world_id: i32) {}

    fn on_limbo_chat(&self, uuid: Uuid, message: &str) {
        if message.trim() == "release" {
            if let Some(h) = self.limbo.session(&uuid) {
                let _ = h.release_to_server(Some("lobby".to_string()));
            }
        }
    }

    fn on_limbo_move(&self, _u: Uuid, _x: f64, _y: f64, _z: f64, _yw: f32, _p: f32, _g: bool) {
        self.moves.fetch_add(1, Ordering::SeqCst);
    }

    fn on_limbo_disconnect(&self, _uuid: Uuid) {
        self.disconnects.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn test_dynamic_chunk_streaming_center_unload_and_shared_cache() {
    let proto = 777;
    let (backend_addr, _b) = spawn_mock_backend(proto, 5001).await;
    let mut servers = HashMap::new();
    servers.insert("lobby".into(), ServerConfig::new(backend_addr.to_string()));
    let harness = build_proxy_harness(servers, vec!["lobby".into()], 10);

    let worlds = harness.limbo_manager.worlds();
    let world_id = worlds
        .create_world(Dimension::Overworld, -64, 384, None)
        .expect("world");
    worlds.set_view_distance(world_id, 4).expect("vd");
    worlds
        .set_block(world_id, 0, 63, 0, "minecraft:stone")
        .expect("b0");
    worlds
        .set_block(world_id, 96, 63, 0, "minecraft:glass")
        .expect("b6");

    let hook = Arc::new(Part6Hook {
        limbo: harness.limbo_manager.clone(),
        world_id: AtomicI32::new(world_id),
        moves: AtomicUsize::new(0),
        disconnects: AtomicUsize::new(0),
    });
    harness.limbo_manager.add_hook(hook);

    let proxy_addr = start_proxy_listener(harness.handler.clone()).await;
    let (mut c1, _u1) = connect_mock_client(proxy_addr, proto, "Streamer1").await;
    finish_mock_config(&mut c1, proto).await;
    let spawn1 = read_play_spawn_summary(&mut c1, proto).await;
    assert_eq!(
        spawn1.chunk_packets, 25,
        "immediate spawn ring must be 5x5=25"
    );

    // Allow outer view_distance=4 ring (remaining 56 chunks) to trickle asynchronously via CHUNKS_PER_TICK.
    let chunk_id = PacketRegistry::clientbound_chunk_data(proto);
    let view_pos_id = PacketRegistry::clientbound_update_view_position(proto).expect("view pos id");
    let unload_id = PacketRegistry::clientbound_chunk_unload(proto);

    let mut streamed_outer = 0usize;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < deadline && streamed_outer < 56 {
        if let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(250), c1.next()).await {
            if pkt.id() == chunk_id {
                streamed_outer += 1;
            }
        }
    }
    assert!(
        streamed_outer >= 56,
        "expected outer ring chunks via tick streaming, got {streamed_outer}"
    );

    // Move player to chunk (6, 0) -> SetCenterChunk + ChunkUnload + new distant chunks.
    send_move_pos_rot(&mut c1, proto, 96.5, 65.0, 0.5).await;
    let mut saw_center_6_0 = false;
    let mut unloads = Vec::new();
    let mut moved_chunks = 0usize;
    let move_deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < move_deadline
        && (!saw_center_6_0 || unloads.is_empty() || moved_chunks == 0)
    {
        if let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(250), c1.next()).await {
            if pkt.id() == view_pos_id {
                let mut s = &pkt.payload()[..];
                let cx = read_varint(&mut s).expect("cx");
                let cz = read_varint(&mut s).expect("cz");
                if cx == 6 && cz == 0 {
                    saw_center_6_0 = true;
                }
            } else if pkt.id() == unload_id && pkt.payload().len() == 8 {
                // ChunkUnload on 1.20.2+ is packed ChunkPos i64 ((z << 32) | x).
                let packed = i64::from_be_bytes(pkt.payload()[..8].try_into().expect("8 bytes"));
                let cx = packed as i32;
                let cz = (packed >> 32) as i32;
                unloads.push((cx, cz));
            } else if pkt.id() == chunk_id {
                moved_chunks += 1;
            }
        }
    }
    assert!(
        saw_center_6_0,
        "must emit SetCenterChunk(6, 0) on border cross"
    );
    assert!(!unloads.is_empty(), "must unload out-of-range chunks");
    assert!(
        unloads.contains(&(-4, 0)),
        "chunk (-4, 0) must unload when moving to (6, 0)"
    );
    assert!(moved_chunks > 0, "must load newly entered chunks");

    // Second player entering same world hits PreparedChunkCache directly without rebuilding world entries.
    let cache_before = worlds.get_world(world_id).expect("w").cache_len();
    let (mut c2, _u2) = connect_mock_client(proxy_addr, proto, "Streamer2").await;
    finish_mock_config(&mut c2, proto).await;
    let spawn2 = read_play_spawn_summary(&mut c2, proto).await;
    assert!(spawn2.chunk_packets >= 25);
    assert!(worlds.get_world(world_id).expect("w").cache_len() >= cache_before);

    drop(c1);
    drop(c2);
    for _ in 0..40 {
        if harness.limbo_manager.active_session_count() == 0 && harness.registry.online_count() == 0
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(harness.limbo_manager.active_session_count(), 0);
    assert_eq!(harness.registry.online_count(), 0);
}

#[tokio::test]
async fn test_limbo_upsert_self_player_info_disable_falling_and_cleanup() {
    for proto in [754, 765, 777] {
        let (backend_addr, _b) = spawn_mock_backend(proto, 6001).await;
        let mut servers = HashMap::new();
        servers.insert("lobby".into(), ServerConfig::new(backend_addr.to_string()));
        let harness = build_proxy_harness(servers, vec!["lobby".into()], 10);

        let worlds = harness.limbo_manager.worlds();
        let world_id = worlds
            .create_world(Dimension::Overworld, -64, 384, None)
            .expect("world");
        worlds
            .set_disable_falling(world_id, true)
            .expect("disable falling");

        let hook = Arc::new(Part6Hook {
            limbo: harness.limbo_manager.clone(),
            world_id: AtomicI32::new(world_id),
            moves: AtomicUsize::new(0),
            disconnects: AtomicUsize::new(0),
        });
        harness.limbo_manager.add_hook(hook);

        let proxy_addr = start_proxy_listener(harness.handler.clone()).await;
        let (mut client, uuid) = connect_mock_client(proxy_addr, proto, "SelfTabPlayer").await;
        if proto >= 764 {
            finish_mock_config(&mut client, proto).await;
        }

        let abilities_id = PacketRegistry::clientbound_player_abilities(proto);
        let sync_id = PacketRegistry::clientbound_synchronize_player_position(proto);
        let info_id = if proto >= 761 {
            PacketRegistry::clientbound_player_info_update(proto)
        } else {
            PacketRegistry::clientbound_player_remove(proto)
        };

        let mut saw_self_info = false;
        let mut saw_fly_lock = false;
        let mut saw_sync = false;
        for _ in 0..80 {
            let pkt = timeout(Duration::from_secs(2), client.next())
                .await
                .expect("timeout")
                .expect("open")
                .expect("pkt");
            if pkt.id() == info_id {
                if proto >= 761 {
                    let mut s = &pkt.payload()[1..];
                    if read_varint(&mut s).ok() == Some(1) && read_uuid(&mut s).ok() == Some(uuid) {
                        saw_self_info = true;
                    }
                } else {
                    let mut s = &pkt.payload()[..];
                    if read_varint(&mut s).ok() == Some(0)
                        && read_varint(&mut s).ok() == Some(1)
                        && read_uuid(&mut s).ok() == Some(uuid)
                    {
                        saw_self_info = true;
                    }
                }
            } else if pkt.id() == abilities_id && pkt.payload().len() >= 9 {
                let flags = pkt.payload()[0];
                let fly_speed = f32::from_be_bytes(pkt.payload()[1..5].try_into().expect("f32"));
                if (flags & 0x06) == 0x06 && fly_speed == 0.0 {
                    saw_fly_lock = true;
                }
            } else if pkt.id() == sync_id {
                saw_sync = true;
                break;
            }
        }
        assert!(
            saw_self_info,
            "proto {proto} must receive own UpsertPlayerInfo"
        );
        assert!(
            saw_fly_lock,
            "proto {proto} must lock flight abilities with fly_speed=0"
        );
        assert!(saw_sync);

        // Dropping far below anchor while disable_falling is enabled must bounce client back.
        send_move_pos_rot(&mut client, proto, 0.5, -20.0, 0.5).await;
        let mut saw_bounce = false;
        for _ in 0..24 {
            if let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(120), client.next()).await {
                if pkt.id() == sync_id {
                    saw_bounce = true;
                    break;
                }
            }
        }
        assert!(
            saw_bounce,
            "proto {proto} must bounce player back when disable_falling=true"
        );

        // Enable falling live and verify PlayerAbilities restores gravity (fly_speed=0.05).
        let handle = harness
            .limbo_manager
            .session(&uuid)
            .expect("session handle");
        assert!(handle.set_falling(true));
        let mut saw_gravity_restored = false;
        for _ in 0..24 {
            if let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(120), client.next()).await {
                if pkt.id() == abilities_id && pkt.payload().len() >= 5 {
                    let flags = pkt.payload()[0];
                    let fly_speed =
                        f32::from_be_bytes(pkt.payload()[1..5].try_into().expect("f32"));
                    if (flags & 0x06) == 0 && (fly_speed - 0.05).abs() < 0.001 {
                        saw_gravity_restored = true;
                        break;
                    }
                }
            }
        }
        assert!(
            saw_gravity_restored,
            "proto {proto} must restore gravity on enable_falling"
        );

        // Release to backend and verify tablist cleanup removes self UUID before backend JoinGame.
        send_chat_or_command(&mut client, proto, "release").await;
        let remove_id = PacketRegistry::clientbound_player_remove(proto);
        let join_id = PacketRegistry::clientbound_game_join(proto);
        let mut saw_remove_self = false;
        let mut saw_backend_join = false;
        if proto >= 764 {
            let start_cfg_id =
                PacketRegistry::clientbound_start_configuration(proto).expect("start cfg");
            let ack_cfg_id =
                PacketRegistry::serverbound_configuration_acknowledged(proto).expect("ack cfg");
            for _ in 0..32 {
                if let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(200), client.next()).await
                {
                    if pkt.id() == remove_id {
                        saw_remove_self = true;
                    } else if pkt.id() == start_cfg_id {
                        client
                            .send(RawPacket::new(ack_cfg_id, bytes::Bytes::new()))
                            .await
                            .expect("ack");
                        break;
                    }
                }
            }
            finish_mock_config(&mut client, proto).await;
            let back = read_play_spawn_summary(&mut client, proto).await;
            saw_backend_join = back.join_entity_id == Some(6001);
        } else {
            for _ in 0..48 {
                if let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(200), client.next()).await
                {
                    if pkt.id() == remove_id {
                        saw_remove_self = true;
                    } else if pkt.id() == join_id {
                        saw_backend_join = true;
                        break;
                    }
                }
            }
        }
        assert!(
            saw_remove_self,
            "proto {proto} must clean self tablist entry before backend"
        );
        assert!(saw_backend_join, "proto {proto} must reach backend 6001");
        drop(client);
    }
}

#[tokio::test]
async fn test_limbo_flood_limiter_disconnects_storm_and_preserves_20tps() {
    let proto = 765;
    let servers = HashMap::new();
    let harness = build_proxy_harness(servers, vec![], 10);
    let worlds = harness.limbo_manager.worlds();
    let world_id = worlds
        .create_world(Dimension::Overworld, -64, 384, None)
        .expect("world");

    let hook = Arc::new(Part6Hook {
        limbo: harness.limbo_manager.clone(),
        world_id: AtomicI32::new(world_id),
        moves: AtomicUsize::new(0),
        disconnects: AtomicUsize::new(0),
    });
    harness.limbo_manager.add_hook(hook.clone());

    let proxy_addr = start_proxy_listener(harness.handler.clone()).await;

    // 1) Normal 20 TPS client stays connected cleanly.
    let (mut legit, _u_ok) = connect_mock_client(proxy_addr, proto, "Legit20Tps").await;
    finish_mock_config(&mut legit, proto).await;
    let _ = read_play_spawn_summary(&mut legit, proto).await;
    for step in 0..10 {
        send_move_pos_rot(&mut legit, proto, 0.5 + f64::from(step) * 0.1, 64.0, 0.5).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(hook.moves.load(Ordering::SeqCst) >= 10);
    assert_eq!(harness.limbo_manager.active_session_count(), 1);
    assert_eq!(harness.registry.online_count(), 1);
    let ka_pkt = PacketRegistry::clientbound_keepalive(proto);
    if let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(350), legit.next()).await {
        if pkt.id() == ka_pkt {
            send_keepalive_ack(&mut legit, proto, pkt.payload()).await;
        }
    }
    drop(legit);

    // 2) Flood client blasts >200 packets inside <200ms -> disconnected by LimboPacketLimiter.
    let (mut flooder, _u_bad) = connect_mock_client(proxy_addr, proto, "FloodBot").await;
    finish_mock_config(&mut flooder, proto).await;
    let _ = read_play_spawn_summary(&mut flooder, proto).await;

    let disc_id =
        PacketRegistry::clientbound_disconnect_for_state(mc_protocol::ConnectionState::Play, proto);
    for _ in 0..220 {
        let on_ground_id = PacketRegistry::serverbound_set_player_on_ground(proto);
        if flooder
            .send(RawPacket::new(
                on_ground_id,
                bytes::Bytes::from_static(&[1]),
            ))
            .await
            .is_err()
        {
            break;
        }
    }

    let mut kicked = false;
    for _ in 0..64 {
        match timeout(Duration::from_millis(200), flooder.next()).await {
            Ok(Some(Ok(pkt))) if pkt.id() == disc_id => {
                kicked = true;
                break;
            }
            Ok(Some(Ok(_))) => {}
            Ok(None) | Ok(Some(Err(_))) => {
                kicked = true;
                break;
            }
            Err(_) => break,
        }
    }
    assert!(kicked, "Limbo flooder must be disconnected cleanly");
    drop(flooder);
    for _ in 0..40 {
        if harness.limbo_manager.active_session_count() == 0 && harness.registry.online_count() == 0
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(harness.limbo_manager.active_session_count(), 0);
    assert_eq!(harness.registry.online_count(), 0);
}

#[tokio::test]
async fn test_wasm_rich_limbo_apis_generic_packets_commands_and_multi_plugin_pass_login() {
    let proto = 777;
    let (backend_addr, _b) = spawn_mock_backend(proto, 8888).await;
    let mut servers = HashMap::new();
    servers.insert("lobby".into(), ServerConfig::new(backend_addr.to_string()));
    let harness = build_proxy_harness(servers, vec!["lobby".into()], 10);

    // Plugin 01: creates world A, enriches biome/light/block_entity/time/view_distance/falling,
    // registers custom Limbo command "verify", sets PlayerHead item with profile, writes raw packet,
    // handles generic ContainerClick, teleport/ground callbacks, and calls pass_login on command!
    let item_json = r#"{"item":"minecraft:player_head","count":1,"custom_name":"Gate","profile":{"name":"Steve","texture":"ZGVtbw=="}}"#;
    let sign_nbt = r#"{"Text1":"{\"text\":\"Line1\"}"}"#;
    let plugins_dir = harness._temp_dir.path().join("plugins");

    let wat_a = format!(
        r#"
        (module
            (import "env" "thredox_limbo_create_world" (func $mk_w (param i32 i32 i32) (result i32)))
            (import "env" "thredox_limbo_set_biome" (func $set_biome (param i32 i32 i32 i32 i32 i32) (result i32)))
            (import "env" "thredox_limbo_set_light" (func $set_light (param i32 i32 i32 i32 i32 i32) (result i32)))
            (import "env" "thredox_limbo_fill_sky_light" (func $fill_sky (param i32 i32) (result i32)))
            (import "env" "thredox_limbo_set_world_time" (func $set_wtime (param i32 i64 i64) (result i32)))
            (import "env" "thredox_limbo_set_view_distance" (func $set_vd (param i32 i32) (result i32)))
            (import "env" "thredox_limbo_set_block_entity" (func $set_be (param i32 i32 i32 i32 i32 i32 i32 i32) (result i32)))
            (import "env" "thredox_limbo_register_command" (func $reg_cmd (param i32 i32 i32) (result i32)))
            (import "env" "thredox_limbo_set_game_mode" (func $set_gm (param i32 i32) (result i32)))
            (import "env" "thredox_limbo_set_falling" (func $set_fall (param i32 i32) (result i32)))
            (import "env" "thredox_limbo_send_abilities" (func $send_ab (param i32 i32 f32 f32) (result i32)))
            (import "env" "thredox_limbo_send_world_time" (func $send_time (param i32 i64 i64 i32) (result i32)))
            (import "env" "thredox_limbo_set_slot_item" (func $set_slot (param i32 i32 i32 i32) (result i32)))
            (import "env" "thredox_limbo_send_map_with_item" (func $send_map_id (param i32 i32 i32 i32 i32) (result i32)))
            (import "env" "thredox_limbo_write_packet" (func $write_pkt (param i32 i32 i32 i32) (result i32)))
            (import "env" "thredox_limbo_pass_login" (func $pass_login (param i32) (result i32)))
            (memory (export "memory") 2)
            (global $wid (mut i32) (i32.const 0))
            (data (i32.const 0) "minecraft:plains")
            (data (i32.const 32) "minecraft:sign")
            (data (i32.const 64) {sign_nbt:?})
            (data (i32.const 128) "verify")
            (data (i32.const 256) {item_json:?})
            (data (i32.const 512) "\01\02\03\04")

            (func (export "on_load")
                (local $w i32)
                (local.set $w (call $mk_w (i32.const 0) (i32.const -64) (i32.const 384)))
                (global.set $wid (local.get $w))
                (drop (call $set_biome (local.get $w) (i32.const 0) (i32.const 64) (i32.const 0) (i32.const 0) (i32.const 16)))
                (drop (call $fill_sky (local.get $w) (i32.const 15)))
                (drop (call $set_light (local.get $w) (i32.const 0) (i32.const 64) (i32.const 0) (i32.const 15) (i32.const 12)))
                (drop (call $set_wtime (local.get $w) (i64.const 100) (i64.const 18000)))
                (drop (call $set_vd (local.get $w) (i32.const 5)))
                (drop (call $set_be (local.get $w) (i32.const 0) (i32.const 64) (i32.const 0) (i32.const 32) (i32.const 14) (i32.const 64) (i32.const {sign_len})))
                (drop (call $reg_cmd (local.get $w) (i32.const 128) (i32.const 6)))
            )

            (func (export "on_login_limbo_register") (param i32 i32 i32) (result i32)
                (global.get $wid)
            )

            (func (export "on_limbo_spawn") (param $u i32) (param $w i32)
                (if (i32.eq (local.get $w) (global.get $wid))
                    (then
                        (drop (call $set_gm (local.get $u) (i32.const 1)))
                        (drop (call $set_fall (local.get $u) (i32.const 0)))
                        (drop (call $send_ab (local.get $u) (i32.const 7) (f32.const 0.0) (f32.const 0.1)))
                        (drop (call $send_time (local.get $u) (i64.const 200) (i64.const 12000) (i32.const 1)))
                        (drop (call $set_slot (local.get $u) (i32.const 36) (i32.const 256) (i32.const {item_len})))
                        (drop (call $send_map_id (local.get $u) (i32.const 77) (i32.const 37) (i32.const 1024) (i32.const 16384)))
                        (drop (call $write_pkt (local.get $u) (i32.const 120) (i32.const 512) (i32.const 4)))
                    )
                )
            )

            (func (export "on_limbo_teleport") (param $u i32) (param $tp i32)
                (i32.store (i32.const 700) (local.get $tp))
            )

            (func (export "on_limbo_ground") (param $u i32) (param $g i32)
                (i32.store (i32.const 704) (local.get $g))
            )

            (func (export "on_limbo_generic_packet") (param $u i32) (param $pid i32) (param $ptr i32) (param $len i32)
                (if (i32.eq (local.get $pid) (i32.const 16))
                    (then
                        (i32.store (i32.const 708) (i32.const 42))
                    )
                )
            )

            (func (export "on_limbo_command") (param $u i32) (param $w i32) (param $cp i32) (param $cl i32) (param $ap i32) (param $al i32) (result i32)
                ;; Advance login ONLY if teleport ack, ground flag==1, and generic ContainerClick(16) all fired!
                (if
                    (i32.and
                        (i32.ge_s (i32.load (i32.const 700)) (i32.const 1))
                        (i32.and
                            (i32.eq (i32.load (i32.const 704)) (i32.const 1))
                            (i32.eq (i32.load (i32.const 708)) (i32.const 42))
                        )
                    )
                    (then
                        (drop (call $pass_login (local.get $u)))
                    )
                )
                (i32.const 1)
            )
        )
        "#,
        sign_nbt = sign_nbt,
        sign_len = sign_nbt.len(),
        item_json = item_json,
        item_len = item_json.len(),
    );

    // Plugin 02: second stage Limbo world B -> also tests subscribe_generic(0) prevents generic callbacks,
    // and passes onto lobby when chat "done" arrives.
    let wat_b = r#"
        (module
            (import "env" "thredox_limbo_create_world" (func $mk_w (param i32 i32 i32) (result i32)))
            (import "env" "thredox_limbo_pass_login" (func $pass_login (param i32) (result i32)))
            (import "env" "thredox_limbo_subscribe_generic" (func $sub_gen (param i32) (result i32)))
            (memory (export "memory") 1)
            (global $wid (mut i32) (i32.const 0))

            (func (export "on_load")
                (drop (call $sub_gen (i32.const 0)))
                (global.set $wid (call $mk_w (i32.const 1) (i32.const 0) (i32.const 256)))
            )

            (func (export "on_login_limbo_register") (param i32 i32 i32) (result i32)
                (global.get $wid)
            )

            (func (export "on_limbo_generic_packet") (param i32 i32 i32 i32)
                ;; Unsubscribed in on_load; must never run even when packet 16 arrives!
                (i32.store (i32.const 500) (i32.const 99))
            )

            (func (export "on_limbo_chat") (param $u i32) (param $mp i32) (param $ml i32)
                (if (i32.eq (i32.load (i32.const 500)) (i32.const 0))
                    (then
                        (drop (call $pass_login (local.get $u)))
                    )
                )
            )
        )
    "#;

    std::fs::write(
        plugins_dir.join("01_alpha_gate.wasm"),
        wat::parse_str(&wat_a).expect("wat_a"),
    )
    .expect("write 01");
    std::fs::write(
        plugins_dir.join("02_beta_lobby.wasm"),
        wat::parse_str(wat_b).expect("wat_b"),
    )
    .expect("write 02");
    assert_eq!(harness.wasm_manager.load_plugins().await, 2);

    let proxy_addr = start_proxy_listener(harness.handler.clone()).await;
    let (mut client, uuid) = connect_mock_client(proxy_addr, proto, "ChainUser").await;
    finish_mock_config(&mut client, proto).await;

    let cmd_pkt_id = PacketRegistry::clientbound_declare_commands(proto).expect("cmd id");
    let set_slot_id = PacketRegistry::clientbound_set_slot(proto);
    let abilities_id = PacketRegistry::clientbound_player_abilities(proto);
    let time_id = PacketRegistry::clientbound_time_update(proto);
    let sync_id = PacketRegistry::clientbound_synchronize_player_position(proto);

    let mut saw_verify_in_declare = false;
    let mut saw_slot_head = false;
    let mut saw_slot_map = false;
    let mut saw_raw_pkt_120 = false;
    let mut saw_time = false;
    let mut saw_abilities = false;
    let mut saw_sync = false;

    for _ in 0..96 {
        let pkt = timeout(Duration::from_secs(2), client.next())
            .await
            .expect("spawn timeout")
            .expect("open")
            .expect("pkt");
        if pkt.id() == cmd_pkt_id {
            if let Ok((nodes, _)) = parse_command_graph(pkt.payload(), proto) {
                if nodes.iter().any(|n| n.name.as_deref() == Some("verify")) {
                    saw_verify_in_declare = true;
                }
            }
        } else if pkt.id() == sync_id {
            saw_sync = true;
            if let Some(acc_id) = PacketRegistry::serverbound_accept_teleportation(proto) {
                let mut buf = bytes::BytesMut::new();
                mc_protocol::write_varint(&mut buf, 1);
                buf.extend_from_slice(&0.5f64.to_be_bytes());
                buf.extend_from_slice(&64.0f64.to_be_bytes());
                buf.extend_from_slice(&0.5f64.to_be_bytes());
                buf.extend_from_slice(&0.0f32.to_be_bytes());
                buf.extend_from_slice(&0.0f32.to_be_bytes());
                let _ = client.send(RawPacket::new(acc_id, buf.freeze())).await;
            }
            break;
        }
    }
    assert!(saw_sync, "must reach SyncPos");
    assert!(
        saw_verify_in_declare,
        "DeclareCommands wire packet must include world command 'verify'"
    );

    // Read post-spawn packets sent by on_limbo_spawn (slots, abilities, time, custom packet 120).
    let deadline = tokio::time::Instant::now() + Duration::from_millis(800);
    while tokio::time::Instant::now() < deadline
        && !(saw_slot_head && saw_slot_map && saw_raw_pkt_120 && saw_time && saw_abilities)
    {
        if let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(120), client.next()).await {
            if pkt.id() == set_slot_id && pkt.payload().len() >= 10 {
                let mut s = &pkt.payload()[..];
                let _win = read_varint(&mut s);
                let _state = read_varint(&mut s);
                if s.len() >= 2 {
                    let slot = i16::from_be_bytes([s[0], s[1]]);
                    if slot == 36 {
                        saw_slot_head = true;
                    } else if slot == 37 {
                        saw_slot_map = true;
                    }
                }
            } else if pkt.id() == 120 && pkt.payload()[..] == [1, 2, 3, 4] {
                saw_raw_pkt_120 = true;
            } else if pkt.id() == time_id {
                saw_time = true;
            } else if pkt.id() == abilities_id {
                saw_abilities = true;
            }
        }
    }
    assert!(saw_slot_head, "must receive set_slot_item(36, player_head)");
    assert!(saw_slot_map, "must receive send_map_with_item(77, 37)");
    assert!(saw_raw_pkt_120, "must receive write_packet(120, [1,2,3,4])");
    assert!(saw_time, "must receive send_world_time");
    assert!(saw_abilities, "must receive send_abilities");

    let w1_id = harness.limbo_manager.session(&uuid).expect("h1").world_id();

    // Send OnGround + ContainerClick (packet 16) before invoking /verify to pass_login to Plugin B!
    let ground_id = PacketRegistry::serverbound_set_player_on_ground(proto);
    client
        .send(RawPacket::new(ground_id, bytes::Bytes::from_static(&[1])))
        .await
        .expect("send ground");
    client
        .send(RawPacket::new(16, bytes::Bytes::from_static(&[9, 8, 7])))
        .await
        .expect("send generic container click");

    // Wait briefly so packets are processed in A, then run /verify -> passes to Plugin B (The End, world B != A).
    tokio::time::sleep(Duration::from_millis(80)).await;
    send_chat_or_command(&mut client, proto, "/verify").await;

    let stage_b_spawn = await_reconfig_and_enter_play(&mut client, proto).await;
    assert!(
        stage_b_spawn.join_entity_id.is_some()
            && stage_b_spawn.chunk_packets >= 1
            && stage_b_spawn.saw_sync_pos,
        "pass_login from Plugin A must cleanly re-configure into Plugin B's Limbo world"
    );
    let w2_id = harness.limbo_manager.session(&uuid).expect("h2").world_id();
    assert_ne!(
        w2_id, w1_id,
        "Plugin B world_id must differ from Plugin A world_id"
    );

    // Send packet 16 in Stage B -> must be ignored because Plugin B unsubscribed generic packets!
    client
        .send(RawPacket::new(16, bytes::Bytes::from_static(&[1, 2])))
        .await
        .expect("send generic pkt in stage B");
    tokio::time::sleep(Duration::from_millis(40)).await;

    // Complete Stage B via chat -> passes ONLY if generic packet stayed ignored -> backend server 8888!
    send_chat_or_command(&mut client, proto, "done").await;
    let backend_spawn = await_reconfig_and_enter_play(&mut client, proto).await;
    assert_eq!(backend_spawn.join_entity_id, Some(8888));
    assert_eq!(harness.limbo_manager.active_session_count(), 0);

    drop(client);
}

#[tokio::test]
async fn test_wasm_set_block_emits_delta_block_update_without_chunk_resend() {
    for proto in [47, 765, 777] {
        let ver = mc_limbo::WorldVersion::from_protocol(proto).expect("world version");
        let gold = mc_limbo::VirtualBlock::from_blockstate_str("minecraft:gold_block");
        let diamond = mc_limbo::VirtualBlock::from_blockstate_str("minecraft:diamond_block");
        let emerald = mc_limbo::VirtualBlock::from_blockstate_str("minecraft:emerald_block");

        let harness = build_proxy_harness(HashMap::new(), Vec::new(), 10);
        let wat = r#"
            (module
                (import "env" "thredox_limbo_create_world" (func $mk_w (param i32 i32 i32) (result i32)))
                (import "env" "thredox_limbo_set_block" (func $set_blk (param i32 i32 i32 i32 i32 i32) (result i32)))
                (memory (export "memory") 1)
                (global $wid (mut i32) (i32.const 0))
                (data (i32.const 0) "minecraft:gold_block")
                (data (i32.const 32) "minecraft:diamond_block")
                (data (i32.const 64) "minecraft:emerald_block")

                (func (export "on_load")
                    (global.set $wid (call $mk_w (i32.const 0) (i32.const 0) (i32.const 256)))
                )

                (func (export "on_login_limbo_register") (param i32 i32 i32) (result i32)
                    (global.get $wid)
                )

                (func (export "on_limbo_chat") (param $u i32) (param $mp i32) (param $ml i32)
                    (if (i32.eq (local.get $ml) (i32.const 6))
                        (then
                            (drop (call $set_blk
                                (global.get $wid) (i32.const 2) (i32.const 65) (i32.const 3)
                                (i32.const 0) (i32.const 20)
                            ))
                        )
                    )
                    (if (i32.eq (local.get $ml) (i32.const 8))
                        (then
                            (if (i32.eq
                                (call $set_blk
                                    (global.get $wid) (i32.const 325) (i32.const 65) (i32.const 325)
                                    (i32.const 32) (i32.const 23)
                                )
                                (i32.const 1)
                            )
                                (then
                                    (drop (call $set_blk
                                        (global.get $wid) (i32.const 2) (i32.const 66) (i32.const 3)
                                        (i32.const 64) (i32.const 23)
                                    ))
                                )
                            )
                        )
                    )
                )
            )
        "#;
        let plugins_dir = harness._temp_dir.path().join("plugins");
        std::fs::write(
            plugins_dir.join("limbo_block_delta.wasm"),
            wat::parse_str(wat).expect("compile wat"),
        )
        .expect("write wasm");
        assert_eq!(harness.wasm_manager.load_plugins().await, 1);

        let proxy_addr = start_proxy_listener(harness.handler.clone()).await;
        let (mut client1, _u1) = connect_mock_client(proxy_addr, proto, "DeltaView1").await;
        if proto >= 764 {
            finish_mock_config(&mut client1, proto).await;
        }
        let spawn1 = read_play_spawn_summary(&mut client1, proto).await;
        assert!(spawn1.chunk_packets >= 1 && spawn1.saw_sync_pos);

        // Drain initial post-spawn stream bursts before asserting zero chunk resends on set_block.
        while let Ok(Some(Ok(_))) = timeout(Duration::from_millis(120), client1.next()).await {}

        let world_before = harness
            .limbo_manager
            .worlds()
            .get_world(1)
            .expect("registered world 1");
        let rev_0_0_before = world_before.chunk_revision(0, 0);
        let rev_1_0_before = world_before.chunk_revision(1, 0);

        let block_update_id = PacketRegistry::clientbound_block_update(proto);
        let chunk_id = PacketRegistry::clientbound_chunk_data(proto);

        // Loaded chunk (0, 0): must emit BlockUpdate(2, 65, 3 -> gold_block) and ZERO ChunkData resends.
        send_chat_or_command(&mut client1, proto, "loaded").await;
        let mut saw_gold_delta = false;
        for _ in 0..32 {
            let pkt = timeout(Duration::from_secs(2), client1.next())
                .await
                .expect("loaded block update timeout")
                .expect("stream open")
                .expect("valid packet");
            assert_ne!(
                pkt.id(),
                chunk_id,
                "set_block on loaded chunk must not resend ChunkData on proto {proto}"
            );
            if pkt.id() == block_update_id {
                let payload = pkt.payload().as_ref();
                let packed = i64::from_be_bytes(payload[0..8].try_into().expect("pos bytes"));
                assert_eq!(packed, mc_limbo::BlockPos::new(2, 65, 3).pack_i64(ver));
                let mut tail = &payload[8..];
                let state = mc_protocol::read_varint(&mut tail).expect("block state varint");
                assert_eq!(state, gold.protocol_state_id(ver) as i32);
                assert!(tail.is_empty());
                saw_gold_delta = true;
                break;
            }
        }
        assert!(
            saw_gold_delta,
            "viewer did not receive gold_block delta on proto {proto}"
        );

        let world_mid = harness
            .limbo_manager
            .worlds()
            .get_world(1)
            .expect("world snapshot after loaded set_block");
        assert!(world_mid.chunk_revision(0, 0) > rev_0_0_before);
        assert_eq!(world_mid.chunk_revision(1, 0), rev_1_0_before);
        assert_eq!(world_mid.get_block(2, 65, 3).expect("get gold"), gold);

        // Unloaded chunk (20, 20) set_block -> no BlockUpdate emitted for (325, 65, 325),
        // followed by loaded (2, 66, 3 -> emerald_block) confirming the unloaded call succeeded.
        let unloaded_packed = mc_limbo::BlockPos::new(325, 65, 325).pack_i64(ver);
        send_chat_or_command(&mut client1, proto, "unloaded").await;
        let mut saw_emerald_delta = false;
        for _ in 0..32 {
            let pkt = timeout(Duration::from_secs(2), client1.next())
                .await
                .expect("emerald follow-up delta timeout")
                .expect("stream open")
                .expect("valid packet");
            assert_ne!(
                pkt.id(),
                chunk_id,
                "unloaded/loaded set_block must not resend ChunkData on proto {proto}"
            );
            if pkt.id() == block_update_id {
                let payload = pkt.payload().as_ref();
                let packed = i64::from_be_bytes(payload[0..8].try_into().expect("pos bytes"));
                assert_ne!(
                    packed, unloaded_packed,
                    "viewer must not receive BlockUpdate for unloaded chunk (20, 20) on proto {proto}"
                );
                if packed == mc_limbo::BlockPos::new(2, 66, 3).pack_i64(ver) {
                    let mut tail = &payload[8..];
                    let state = mc_protocol::read_varint(&mut tail).expect("block state varint");
                    assert_eq!(state, emerald.protocol_state_id(ver) as i32);
                    assert!(tail.is_empty());
                    saw_emerald_delta = true;
                    break;
                }
            }
        }
        assert!(
            saw_emerald_delta,
            "follow-up loaded emerald_block delta did not arrive after unloaded set_block on proto {proto}"
        );

        let world_after = harness
            .limbo_manager
            .worlds()
            .get_world(1)
            .expect("world snapshot after unloaded set_block");
        assert_eq!(
            world_after.get_block(325, 65, 325).expect("get diamond"),
            diamond
        );
        assert_eq!(
            world_after.get_block(2, 66, 3).expect("get emerald"),
            emerald
        );
        assert_eq!(world_after.chunk_revision(1, 0), rev_1_0_before);

        // Newly connecting Viewer 2 receives updated chunk data cleanly.
        let (mut client2, _u2) = connect_mock_client(proxy_addr, proto, "DeltaView2").await;
        if proto >= 764 {
            finish_mock_config(&mut client2, proto).await;
        }
        let spawn2 = read_play_spawn_summary(&mut client2, proto).await;
        assert!(spawn2.chunk_packets >= 1 && spawn2.saw_sync_pos);

        drop(client1);
        drop(client2);
        for _ in 0..40 {
            if harness.limbo_manager.active_session_count() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}
