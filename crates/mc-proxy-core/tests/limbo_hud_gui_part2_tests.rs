#[path = "common/limbo_helpers.rs"]
#[allow(dead_code)]
mod limbo_helpers;

use futures_util::{SinkExt, StreamExt};
use limbo_helpers::{
    build_proxy_harness, connect_mock_client, finish_mock_config, spawn_mock_backend,
    start_proxy_listener,
};
use mc_config::ServerConfig;
use mc_protocol::{read_string, read_uuid, read_varint, write_varint, PacketRegistry, RawPacket};
use mc_proxy_core::event::ProxyEvent;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::timeout;
use uuid::Uuid;

fn pack_strings(items: &[&str]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + items.len() * 12);
    out.extend_from_slice(&(items.len() as u16).to_le_bytes());
    for s in items {
        let b = s.as_bytes();
        out.extend_from_slice(&(b.len() as u16).to_le_bytes());
        out.extend_from_slice(b);
    }
    out
}

fn encode_wat_bytes(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 3);
    for &b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "\\{b:02x}");
    }
    s
}

#[derive(Default)]
struct MemoryBuilder {
    buf: Vec<u8>,
}

impl MemoryBuilder {
    fn push(&mut self, data: &[u8]) -> (usize, usize) {
        let offset = self.buf.len();
        self.buf.extend_from_slice(data);
        (offset, data.len())
    }
}

fn read_u8(c: &mut &[u8]) -> Option<u8> {
    let (first, rest) = c.split_first()?;
    *c = rest;
    Some(*first)
}

type RecordedRpEvents = Arc<Mutex<Vec<(Uuid, Option<Uuid>, i32)>>>;

#[tokio::test]
async fn test_wat_limbo_hud_resource_pack_and_chest_gui_click_e2e() {
    let bar_id = Uuid::from_bytes([0xA1; 16]);
    let pack_id = Uuid::from_bytes([0xB2; 16]);

    for proto in [765, 777] {
        let (backend_addr, _backend_task) = spawn_mock_backend(proto, 7100 + proto).await;
        let mut servers = HashMap::new();
        servers.insert("lobby".into(), ServerConfig::new(backend_addr.to_string()));
        let harness = build_proxy_harness(servers, vec!["lobby".into()], 10);

        let recorded_rp_events: RecordedRpEvents = Arc::new(Mutex::new(Vec::new()));
        let recorded_rp_clone = Arc::clone(&recorded_rp_events);
        harness
            .handler
            .event_bus
            .register_sync(0, move |ev: &mut ProxyEvent| {
                if let &mut ProxyEvent::ResourcePackResponse {
                    player_uuid,
                    pack_id,
                    status,
                } = ev
                {
                    recorded_rp_clone
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push((player_uuid, pack_id, status));
                }
            })
            .await;

        let mut mem = MemoryBuilder::default();
        let (biome_ptr, _) = mem.push(b"minecraft:plains\0");
        let (bar_id_ptr, _) = mem.push(bar_id.as_bytes());
        let (bar_title_ptr, bar_title_len) = mem.push(b"Limbo HUD");
        let (bar_upd_ptr, bar_upd_len) = mem.push(b"Clicked HUD");
        let (sb_title_ptr, sb_title_len) = mem.push(b"Hub Stats");
        let sb_lines_bytes = pack_strings(&["Rank: VIP", "Online: 1"]);
        let (sb_lines_ptr, sb_lines_len) = mem.push(&sb_lines_bytes);
        let (pack_id_ptr, _) = mem.push(pack_id.as_bytes());
        let (pack_url_ptr, pack_url_len) = mem.push(b"https://example.invalid/pack.zip");
        let (pack_hash_ptr, pack_hash_len) = mem.push(b"0123456789abcdef0123456789abcdef01234567");
        let (pack_prompt_ptr, pack_prompt_len) = mem.push(b"Accept pack");
        let (inv_title_ptr, inv_title_len) = mem.push(b"Server Menu");

        let mut slots_vec: Vec<&str> = vec![""; 27];
        slots_vec[0] = "minecraft:compass";
        let slot13_json = r#"{"item":"minecraft:diamond","count":2,"custom_name":"Selector"}"#;
        slots_vec[13] = slot13_json;
        let slots_packed = pack_strings(&slots_vec);
        let (inv_slots_ptr, inv_slots_len) = mem.push(&slots_packed);

        let (msg_click_ptr, msg_click_len) = mem.push(b"click_handled");
        let (msg_gen_ptr, msg_gen_len) = mem.push(b"generic_ok");

        let expected_click_pid = PacketRegistry::serverbound_container_click(proto);
        let expected_button = if proto == 765 { 1i32 } else { 0i32 };
        let expected_mode = if proto == 765 { 1i32 } else { 0i32 };

        let wat = format!(
            r#"
            (module
                (import "env" "thredox_limbo_create_world" (func $mk_w (param i32 i32 i32) (result i32)))
                (import "env" "thredox_limbo_subscribe_generic" (func $sub_gen (param i32) (result i32)))
                (import "env" "thredox_limbo_open_inventory" (func $open_inv (param i32 i32 i32 i32 i32 i32 i32) (result i32)))
                (import "env" "thredox_limbo_close_inventory" (func $close_inv (param i32 i32) (result i32)))
                (import "env" "thredox_limbo_send_boss_bar" (func $send_bb (param i32 i32 i32 i32 f32 i32 i32) (result i32)))
                (import "env" "thredox_limbo_update_boss_bar" (func $upd_bb (param i32 i32 i32 i32 f32 i32 i32) (result i32)))
                (import "env" "thredox_limbo_remove_boss_bar" (func $rem_bb (param i32 i32) (result i32)))
                (import "env" "thredox_limbo_set_scoreboard" (func $set_sb (param i32 i32 i32 i32 i32) (result i32)))
                (import "env" "thredox_limbo_remove_scoreboard" (func $rem_sb (param i32) (result i32)))
                (import "env" "thredox_limbo_send_resource_pack" (func $send_rp (param i32 i32 i32 i32 i32 i32 i32 i32 i32) (result i32)))
                (import "env" "thredox_limbo_remove_resource_pack" (func $rem_rp (param i32 i32) (result i32)))
                (import "env" "thredox_send_player_message" (func $send_msg (param i32 i32 i32)))
                (memory (export "memory") 1)
                (global $wid (mut i32) (i32.const 0))
                (data (i32.const 0) "{data_lit}")

                (func (export "on_load")
                    (global.set $wid (call $mk_w (i32.const {biome_ptr}) (i32.const -64) (i32.const 384)))
                    (drop (call $sub_gen (i32.const 1)))
                )

                (func (export "on_login_limbo_register") (param i32 i32 i32) (result i32)
                    (global.get $wid)
                )

                (func (export "on_limbo_spawn") (param $u i32) (param $w i32)
                    (if (i32.eq (local.get $w) (global.get $wid))
                        (then
                            (drop (call $open_inv
                                (local.get $u) (i32.const 5)
                                (i32.const {inv_title_ptr}) (i32.const {inv_title_len})
                                (i32.const 3)
                                (i32.const {inv_slots_ptr}) (i32.const {inv_slots_len})))
                            (drop (call $send_bb
                                (local.get $u) (i32.const {bar_id_ptr})
                                (i32.const {bar_title_ptr}) (i32.const {bar_title_len})
                                (f32.const 0.5) (i32.const 1) (i32.const 2)))
                            (drop (call $set_sb
                                (local.get $u)
                                (i32.const {sb_title_ptr}) (i32.const {sb_title_len})
                                (i32.const {sb_lines_ptr}) (i32.const {sb_lines_len})))
                            (drop (call $send_rp
                                (local.get $u) (i32.const {pack_id_ptr})
                                (i32.const {pack_url_ptr}) (i32.const {pack_url_len})
                                (i32.const {pack_hash_ptr}) (i32.const {pack_hash_len})
                                (i32.const 1)
                                (i32.const {pack_prompt_ptr}) (i32.const {pack_prompt_len})))
                        )
                    )
                )

                (func (export "on_limbo_generic_packet") (param $u i32) (param $pid i32) (param i32) (param i32)
                    (if (i32.eq (local.get $pid) (i32.const {expected_click_pid}))
                        (then
                            (call $send_msg (local.get $u) (i32.const {msg_gen_ptr}) (i32.const {msg_gen_len}))
                        )
                    )
                )

                (func (export "on_limbo_inventory_click")
                    (param $u i32) (param $win i32) (param $slot i32) (param $btn i32) (param $mode i32)
                    (if
                        (i32.and
                            (i32.and (i32.eq (local.get $win) (i32.const 5)) (i32.eq (local.get $slot) (i32.const 13)))
                            (i32.and (i32.eq (local.get $btn) (i32.const {expected_button})) (i32.eq (local.get $mode) (i32.const {expected_mode})))
                        )
                        (then
                            (drop (call $upd_bb
                                (local.get $u) (i32.const {bar_id_ptr})
                                (i32.const {bar_upd_ptr}) (i32.const {bar_upd_len})
                                (f32.const 1.0) (i32.const 3) (i32.const 0)))
                            (drop (call $rem_bb (local.get $u) (i32.const {bar_id_ptr})))
                            (drop (call $rem_sb (local.get $u)))
                            (drop (call $rem_rp (local.get $u) (i32.const {pack_id_ptr})))
                            (drop (call $close_inv (local.get $u) (i32.const 5)))
                            (call $send_msg (local.get $u) (i32.const {msg_click_ptr}) (i32.const {msg_click_len}))
                        )
                    )
                )
            )
            "#,
            data_lit = encode_wat_bytes(&mem.buf),
        );

        let wasm = wat::parse_str(&wat).expect("parse wat");
        let plugins_dir = harness._temp_dir.path().join("plugins");
        std::fs::write(plugins_dir.join("hud_gui.wasm"), wasm).expect("write wasm");
        assert_eq!(harness.wasm_manager.load_plugins().await, 1);

        let proxy_addr = start_proxy_listener(harness.handler.clone()).await;
        let (mut client, player_uuid) = connect_mock_client(proxy_addr, proto, "HudGuiUser").await;
        finish_mock_config(&mut client, proto).await;

        let open_id = PacketRegistry::clientbound_open_screen(proto);
        let content_id = PacketRegistry::clientbound_container_set_content(proto);
        let close_id = PacketRegistry::clientbound_container_close(proto);
        let bossbar_id = PacketRegistry::clientbound_bossbar(proto).expect("bossbar id");
        let obj_id = PacketRegistry::clientbound_scoreboard_objective(proto).expect("obj id");
        let disp_id = PacketRegistry::clientbound_display_objective(proto);
        let score_id = PacketRegistry::clientbound_update_score(proto);
        let reset_score_id = PacketRegistry::clientbound_reset_score(proto);
        let rp_push_id =
            PacketRegistry::clientbound_resource_pack_push(proto, false).expect("push");
        let rp_pop_id = PacketRegistry::clientbound_resource_pack_pop(proto, false).expect("pop");
        let chat_id = PacketRegistry::clientbound_system_chat(proto);

        let mut saw_open = false;
        let mut container_state_id = None;
        let mut saw_bossbar_add = false;
        let mut saw_obj_create = false;
        let mut saw_disp_sidebar = false;
        let mut score_lines_seen = 0usize;
        let mut saw_rp_push = false;

        let spawn_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < spawn_deadline
            && !(saw_open
                && container_state_id.is_some()
                && saw_bossbar_add
                && saw_obj_create
                && saw_disp_sidebar
                && score_lines_seen >= 2
                && saw_rp_push)
        {
            if let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(400), client.next()).await {
                if pkt.id() == open_id {
                    let mut c = pkt.payload().as_ref();
                    let wid = read_varint(&mut c).expect("open wid");
                    let menu = read_varint(&mut c).expect("open menu");
                    if wid == 5 && menu == 2 {
                        saw_open = true;
                    }
                } else if pkt.id() == content_id {
                    let mut c = pkt.payload().as_ref();
                    let wid = if proto >= 768 {
                        read_varint(&mut c).expect("wid varint")
                    } else {
                        i32::from(read_u8(&mut c).expect("wid u8"))
                    };
                    let state = read_varint(&mut c).expect("state id");
                    let count = read_varint(&mut c).expect("slot count");
                    if wid == 5 && count == 27 {
                        container_state_id = Some(state);
                    }
                } else if pkt.id() == bossbar_id {
                    let mut c = pkt.payload().as_ref();
                    let got_bar = read_uuid(&mut c).expect("bar uuid");
                    let action = read_varint(&mut c).expect("bar action");
                    if got_bar == bar_id && action == 0 {
                        saw_bossbar_add = true;
                    }
                } else if pkt.id() == obj_id {
                    let mut c = pkt.payload().as_ref();
                    let _name = read_string(&mut c, 64).expect("obj name");
                    if read_u8(&mut c) == Some(0) {
                        saw_obj_create = true;
                    }
                } else if pkt.id() == disp_id {
                    let mut c = pkt.payload().as_ref();
                    let slot = read_varint(&mut c).expect("display slot");
                    if slot == 1 {
                        saw_disp_sidebar = true;
                    }
                } else if pkt.id() == score_id {
                    let mut c = pkt.payload().as_ref();
                    let entry = read_string(&mut c, 128).expect("score entry");
                    if entry == "Rank: VIP" || entry == "Online: 1" {
                        score_lines_seen += 1;
                    }
                } else if pkt.id() == rp_push_id {
                    let mut c = pkt.payload().as_ref();
                    let got_pack = read_uuid(&mut c).expect("pack uuid");
                    let url = read_string(&mut c, 256).expect("pack url");
                    if got_pack == pack_id && url == "https://example.invalid/pack.zip" {
                        saw_rp_push = true;
                    }
                }
            }
        }

        assert!(saw_open, "missing OpenScreen on proto {proto}");
        let state_id = container_state_id.expect("missing ContainerSetContent");
        assert!(saw_bossbar_add, "missing BossEvent Add on proto {proto}");
        assert!(
            saw_obj_create,
            "missing SetObjective Create on proto {proto}"
        );
        assert!(
            saw_disp_sidebar,
            "missing SetDisplayObjective Sidebar on proto {proto}"
        );
        assert_eq!(
            score_lines_seen, 2,
            "missing Scoreboard lines on proto {proto}"
        );
        assert!(saw_rp_push, "missing ResourcePackPush on proto {proto}");

        // Send ResourcePackResponse (0 = SuccessfullyLoaded) -> verify ProxyEvent fires.
        let rp_resp_id =
            PacketRegistry::serverbound_resource_pack_response(proto, false).expect("rp resp id");
        let mut rp_payload = Vec::new();
        rp_payload.extend_from_slice(pack_id.as_bytes());
        write_varint(&mut rp_payload, 0);
        client
            .send(RawPacket::new(rp_resp_id, rp_payload))
            .await
            .expect("send rp response");

        // Send version-specific ContainerClick packet (slot=13, wid=5).
        let click_id = PacketRegistry::serverbound_container_click(proto);
        let mut click = Vec::new();
        if proto >= 768 {
            write_varint(&mut click, 5);
        } else {
            click.push(5u8);
        }
        write_varint(&mut click, state_id);
        click.extend_from_slice(&13i16.to_be_bytes());
        click.push(expected_button as u8);
        write_varint(&mut click, expected_mode);
        if proto >= 770 {
            write_varint(&mut click, 1); // 1 changed slot (HashedStack)
            click.extend_from_slice(&13i16.to_be_bytes());
            click.push(1u8); // present
            write_varint(&mut click, 840); // hashed item id
            write_varint(&mut click, 2); // count
            write_varint(&mut click, 1); // 1 added component
            write_varint(&mut click, 5);
            click.extend_from_slice(&0x12345678i32.to_be_bytes());
            write_varint(&mut click, 0); // 0 removed components
            click.push(0u8); // empty carried HashedStack
        } else {
            write_varint(&mut click, 1); // 1 changed slot (legacy/1.20.4 Slot)
            click.extend_from_slice(&13i16.to_be_bytes());
            click.push(1u8); // present
            write_varint(&mut click, 720); // diamond item id
            click.push(2u8); // count
            click.push(0u8); // empty NBT
            click.push(0u8); // empty carried Slot
        }
        client
            .send(RawPacket::new(click_id, click))
            .await
            .expect("send container click");

        let mut saw_bossbar_update = false;
        let mut saw_bossbar_remove = false;
        let mut saw_obj_remove = false;
        let mut saw_score_reset = false;
        let mut saw_rp_pop = false;
        let mut saw_close = false;
        let mut saw_click_chat = false;
        let mut saw_generic_chat = false;

        let click_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < click_deadline
            && !(saw_bossbar_update
                && saw_bossbar_remove
                && saw_obj_remove
                && saw_score_reset
                && saw_rp_pop
                && saw_close
                && saw_click_chat
                && saw_generic_chat)
        {
            if let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(400), client.next()).await {
                if pkt.id() == bossbar_id {
                    let mut c = pkt.payload().as_ref();
                    let got_bar = read_uuid(&mut c).expect("bar uuid");
                    let action = read_varint(&mut c).expect("bar action");
                    if got_bar == bar_id {
                        match action {
                            2..=4 => saw_bossbar_update = true,
                            1 => saw_bossbar_remove = true,
                            _ => {}
                        }
                    }
                } else if pkt.id() == obj_id {
                    let mut c = pkt.payload().as_ref();
                    let _name = read_string(&mut c, 64).expect("obj name");
                    if read_u8(&mut c) == Some(1) {
                        saw_obj_remove = true;
                    }
                } else if Some(pkt.id()) == reset_score_id {
                    saw_score_reset = true;
                } else if pkt.id() == rp_pop_id {
                    let mut c = pkt.payload().as_ref();
                    if read_u8(&mut c) == Some(1) && read_uuid(&mut c).ok() == Some(pack_id) {
                        saw_rp_pop = true;
                    }
                } else if pkt.id() == close_id {
                    let mut c = pkt.payload().as_ref();
                    let wid = if proto >= 768 {
                        read_varint(&mut c).expect("close wid varint")
                    } else {
                        i32::from(read_u8(&mut c).expect("close wid u8"))
                    };
                    if wid == 5 {
                        saw_close = true;
                    }
                } else if pkt.id() == chat_id {
                    let raw = pkt.payload();
                    if raw
                        .windows(b"click_handled".len())
                        .any(|w| w == b"click_handled")
                    {
                        saw_click_chat = true;
                    }
                    if raw.windows(b"generic_ok".len()).any(|w| w == b"generic_ok") {
                        saw_generic_chat = true;
                    }
                }
            }
        }

        assert!(
            saw_bossbar_update,
            "missing BossBar update on proto {proto}"
        );
        assert!(
            saw_bossbar_remove,
            "missing BossBar remove on proto {proto}"
        );
        assert!(
            saw_obj_remove,
            "missing Scoreboard objective remove on proto {proto}"
        );
        assert!(saw_score_reset, "missing ResetScore on proto {proto}");
        assert!(saw_rp_pop, "missing ResourcePackPop on proto {proto}");
        assert!(saw_close, "missing ContainerClose(5) on proto {proto}");
        assert!(
            saw_click_chat,
            "missing on_limbo_inventory_click callback execution on proto {proto}"
        );
        assert!(
            saw_generic_chat,
            "missing subscribed on_limbo_generic_packet callback on proto {proto}"
        );

        {
            let rp_events = recorded_rp_events.lock().unwrap_or_else(|e| e.into_inner());
            assert!(
                rp_events
                    .iter()
                    .any(|(u, pid, st)| *u == player_uuid && *pid == Some(pack_id) && *st == 0),
                "expected ProxyEvent::ResourcePackResponse on proto {proto}, got {rp_events:?}"
            );
        }

        drop(client);
        for _ in 0..40 {
            if harness.limbo_manager.active_session_count() == 0
                && harness.registry.online_count() == 0
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(harness.limbo_manager.active_session_count(), 0);
        assert_eq!(harness.registry.online_count(), 0);
    }
}
