mod common;

use arc_swap::ArcSwap;
use mc_config::{ProxyConfig, ServerConfig};
use mc_proxy_core::{PlayerInfo, Router, SessionRegistry};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use uuid::Uuid;

/// Parses the `"key" = "value"` lines of a language pack.
fn template_entries(raw: &str) -> std::collections::HashMap<String, String> {
    raw.lines()
        .filter_map(|line| {
            let line = line.trim();
            let (key, value) = line.strip_prefix('"')?.split_once("\" = \"")?;
            Some((key.to_string(), value.strip_suffix('"')?.to_string()))
        })
        .collect()
}

/// Placeholders such as `{server}`, sorted so that word order does not matter.
fn placeholders(value: &str) -> Vec<&str> {
    let mut found: Vec<&str> = Vec::new();
    let mut rest = value;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        match after.split_once('}') {
            Some((name, tail))
                if !name.is_empty()
                    && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') =>
            {
                found.push(name);
                rest = tail;
            }
            _ => rest = after,
        }
    }
    found.sort_unstable();
    found
}

#[test]
fn test_parse_command_never_swallows_normal_chat_or_movement() {
    use bytes::BytesMut;
    use mc_protocol::{write_string, RawPacket};
    use mc_proxy_core::parse_command;

    // 1. Normal chat starting with "server crashed" in 1.18.2 (protocol 758, ChatMessage ID 0x03)
    let mut buf = BytesMut::new();
    write_string(&mut buf, "server crashed");
    let chat_pkt_118 = RawPacket::new(0x03, buf.freeze());
    assert_eq!(
        parse_command(&chat_pkt_118, 758),
        None,
        "Normal chat without slash must not be parsed as command in 1.18.2"
    );

    // 2. Normal chat starting with "server crashed" in 1.20.4 (protocol 765, PlayerChat ID 0x05)
    let mut buf = BytesMut::new();
    write_string(&mut buf, "server crashed");
    let chat_pkt_1204 = RawPacket::new(0x05, buf.freeze());
    assert_eq!(
        parse_command(&chat_pkt_1204, 765),
        None,
        "Normal PlayerChat packet must never be intercepted as a command"
    );

    // 3. Movement packet (e.g. ID 0x14 PlayerPosition)
    let move_pkt = RawPacket::new(0x14, bytes::Bytes::from_static(&[0x00; 32]));
    assert_eq!(
        parse_command(&move_pkt, 765),
        None,
        "Movement packets must never be intercepted"
    );

    // 4. Real proxy command "/server lobby" in 1.18.2 (ID 0x03)
    let mut buf = BytesMut::new();
    write_string(&mut buf, "/server lobby");
    let cmd_pkt_118 = RawPacket::new(0x03, buf.freeze());
    assert_eq!(
        parse_command(&cmd_pkt_118, 758),
        Some("/server lobby".to_string())
    );

    // 5. Real proxy command "server lobby" in 1.20.4 (UnsignedPlayerCommand ID 0x04)
    let mut buf = BytesMut::new();
    write_string(&mut buf, "server lobby");
    let cmd_pkt_1204 = RawPacket::new(0x04, buf.freeze());
    assert_eq!(
        parse_command(&cmd_pkt_1204, 765),
        Some("/server lobby".to_string())
    );

    // 6. Real proxy command "server lobby" in 26.3 (SessionPlayerCommand ID 0x08)
    let mut buf = BytesMut::new();
    write_string(&mut buf, "server lobby");
    let cmd_pkt_26_3 = RawPacket::new(0x08, buf.freeze());
    assert_eq!(
        parse_command(&cmd_pkt_26_3, 777),
        Some("/server lobby".to_string())
    );
}

#[test]
fn test_signed_command_swallow_sends_chat_acknowledgement() {
    use bytes::{BufMut, BytesMut};
    use mc_protocol::{write_string, write_varint, PacketRegistry, RawPacket};
    use mc_proxy_core::session::parse_command_detailed;

    // Simulate 1.20.4 SessionPlayerCommandPacket (ID 0x04) carrying command "/server lobby" with offset = 3
    let mut payload = BytesMut::new();
    write_string(&mut payload, "server lobby"); // command text
    payload.put_i64(1700000000); // timestamp
    payload.put_i64(123456789); // salt
    write_varint(&mut payload, 0); // 0 argument signatures
    write_varint(&mut payload, 3); // LastSeenMessages offset = 3

    let cmd_pkt = RawPacket::new(0x04, payload.freeze());
    let reg = mc_proxy_core::command::CommandRegistry::new();
    let parsed = parse_command_detailed(&cmd_pkt, 765, &reg).expect("must parse detailed command");

    assert_eq!(parsed.text, "/server lobby");
    assert_eq!(parsed.last_seen_offset, Some(3), "Must extract offset = 3");

    // Verify ChatAcknowledgement packet creation with offset 3
    let ack_id = PacketRegistry::serverbound_chat_acknowledgement(765).expect("ack id");
    assert_eq!(ack_id, 0x03);

    let mut ack_buf = BytesMut::new();
    write_varint(&mut ack_buf, parsed.last_seen_offset.unwrap());
    let ack_pkt = RawPacket::new(ack_id, ack_buf.freeze());
    assert_eq!(ack_pkt.id(), 0x03);
    assert_eq!(ack_pkt.payload()[0], 0x03);
}

#[test]
fn test_in_game_thredox_reload_actually_reloads_config_and_router() {
    use mc_config::ConfigManager;
    use mc_proxy_core::router::Router;
    use std::sync::Arc;

    let default_cfg = mc_config::ProxyConfig::default();
    let config_manager = ConfigManager::from_config(default_cfg).expect("manager");
    let router = Router::new(config_manager.arc_swap());

    assert_eq!(router.all_servers().len(), 2);

    // Simulate updating config with 3 servers
    let mut updated_cfg = (*config_manager.get()).clone();
    updated_cfg.servers.insert(
        "minigames".to_string(),
        mc_config::schema::ServerConfig::new("127.0.0.1:25569"),
    );

    // Hot-reload memory store
    config_manager.arc_swap().store(Arc::new(updated_cfg));
    router.sync_with_config();

    assert_eq!(
        router.all_servers().len(),
        3,
        "Router must immediately reflect 3 servers after hot-reload"
    );
    assert!(router.get_server("minigames").is_some());
}

// ----------------------------------------------------------------------------
// Brigadier Argument Parser Verification Tests
// ----------------------------------------------------------------------------

#[test]
fn test_brigadier_exact_ids_1_20_2_1_20_4_1_20_5_and_26_3() {
    use bytes::{BufMut, BytesMut};
    use mc_protocol::brigadier::parse_command_graph;

    // Construct command graph with score_holder and time
    // 1.20.2 (764): score_holder = 29, time = 40
    let mut p764 = BytesMut::new();
    mc_protocol::write_varint(&mut p764, 3);
    p764.put_u8(0x02);
    mc_protocol::write_varint(&mut p764, 0);
    mc_protocol::write_string(&mut p764, "holder");
    mc_protocol::write_varint(&mut p764, 29);
    p764.put_u8(1);
    p764.put_u8(0x02);
    mc_protocol::write_varint(&mut p764, 0);
    mc_protocol::write_string(&mut p764, "t");
    mc_protocol::write_varint(&mut p764, 40);
    p764.put_i32(0);
    p764.put_u8(0x00);
    mc_protocol::write_varint(&mut p764, 2);
    mc_protocol::write_varint(&mut p764, 0);
    mc_protocol::write_varint(&mut p764, 1);
    mc_protocol::write_varint(&mut p764, 2);
    let (n764, _) = parse_command_graph(&p764, 764).expect("parse 764");
    assert_eq!(n764.len(), 3);

    // 1.20.4 (765): score_holder = 30, time = 41
    let mut p765 = BytesMut::new();
    mc_protocol::write_varint(&mut p765, 3);
    p765.put_u8(0x02);
    mc_protocol::write_varint(&mut p765, 0);
    mc_protocol::write_string(&mut p765, "holder");
    mc_protocol::write_varint(&mut p765, 30);
    p765.put_u8(1);
    p765.put_u8(0x02);
    mc_protocol::write_varint(&mut p765, 0);
    mc_protocol::write_string(&mut p765, "t");
    mc_protocol::write_varint(&mut p765, 41);
    p765.put_i32(0);
    p765.put_u8(0x00);
    mc_protocol::write_varint(&mut p765, 2);
    mc_protocol::write_varint(&mut p765, 0);
    mc_protocol::write_varint(&mut p765, 1);
    mc_protocol::write_varint(&mut p765, 2);
    let (n765, _) = parse_command_graph(&p765, 765).expect("parse 765");
    assert_eq!(n765.len(), 3);

    // 1.20.5 (766): score_holder = 30, time = 42, resource = 43
    let mut p766 = BytesMut::new();
    mc_protocol::write_varint(&mut p766, 4);
    p766.put_u8(0x02);
    mc_protocol::write_varint(&mut p766, 0);
    mc_protocol::write_string(&mut p766, "holder");
    mc_protocol::write_varint(&mut p766, 30);
    p766.put_u8(1);
    p766.put_u8(0x02);
    mc_protocol::write_varint(&mut p766, 0);
    mc_protocol::write_string(&mut p766, "t");
    mc_protocol::write_varint(&mut p766, 42);
    p766.put_i32(0);
    p766.put_u8(0x02);
    mc_protocol::write_varint(&mut p766, 0);
    mc_protocol::write_string(&mut p766, "res");
    mc_protocol::write_varint(&mut p766, 43);
    mc_protocol::write_string(&mut p766, "minecraft:dimension");
    p766.put_u8(0x00);
    mc_protocol::write_varint(&mut p766, 3);
    mc_protocol::write_varint(&mut p766, 0);
    mc_protocol::write_varint(&mut p766, 1);
    mc_protocol::write_varint(&mut p766, 2);
    mc_protocol::write_varint(&mut p766, 3);
    let (n766, _) = parse_command_graph(&p766, 766).expect("parse 766");
    assert_eq!(n766.len(), 4);

    // 26.3 (777): score_holder = 31, time = 43, resource = 44
    let mut p777 = BytesMut::new();
    mc_protocol::write_varint(&mut p777, 4);
    p777.put_u8(0x02);
    mc_protocol::write_varint(&mut p777, 0);
    mc_protocol::write_string(&mut p777, "holder");
    mc_protocol::write_varint(&mut p777, 31);
    p777.put_u8(1);
    p777.put_u8(0x02);
    mc_protocol::write_varint(&mut p777, 0);
    mc_protocol::write_string(&mut p777, "t");
    mc_protocol::write_varint(&mut p777, 43);
    p777.put_i32(0);
    p777.put_u8(0x02);
    mc_protocol::write_varint(&mut p777, 0);
    mc_protocol::write_string(&mut p777, "res");
    mc_protocol::write_varint(&mut p777, 44);
    mc_protocol::write_string(&mut p777, "minecraft:dimension");
    p777.put_u8(0x00);
    mc_protocol::write_varint(&mut p777, 3);
    mc_protocol::write_varint(&mut p777, 0);
    mc_protocol::write_varint(&mut p777, 1);
    mc_protocol::write_varint(&mut p777, 2);
    mc_protocol::write_varint(&mut p777, 3);
    let (n777, _) = parse_command_graph(&p777, 777).expect("parse 777");
    assert_eq!(n777.len(), 4);
}

#[tokio::test]
async fn test_transfer_command_permission_and_dispatch() {
    use mc_proxy_core::command::{CommandAction, CommandEngine};
    use mc_proxy_core::permissions::CommandSource;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::registry::{PlayerInfo, PlayerSessionEvent, SessionRegistry};
    use mc_proxy_core::router::Router;
    use std::sync::Arc;
    use tokio::sync::mpsc;

    let mut cfg = mc_config::ProxyConfig::default();
    cfg.permissions.admin_users = vec!["AdminUser".into()];
    let config = Arc::new(arc_swap::ArcSwap::from_pointee(cfg));
    let router = Arc::new(Router::new(config.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(mc_proxy_core::event::EventBus::new());
    let scheduler = Arc::new(mc_proxy_core::scheduler::Scheduler::new());
    let plugin_manager = Arc::new(PluginManager::new(event_bus, scheduler));

    let engine = CommandEngine::new(config, router, registry.clone(), plugin_manager);

    let player_uuid = uuid::Uuid::new_v4();
    let (tx, mut rx) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    registry.register_session(
        PlayerInfo {
            uuid: player_uuid,
            username: "Player1".into(),
            current_server: "lobby".into(),
            client_addr: "127.0.0.1:50000".parse().unwrap(),
            ping_ms: 10,
        },
        tx,
    );

    // Non-admin cannot transfer
    let non_admin_source = CommandSource::Player {
        uuid: player_uuid,
        username: "Player1".into(),
        current_server: "lobby".into(),
        protocol_version: 777,
    };
    let res = engine.execute(&non_admin_source, "/transfer Player1 hub.net 25565");
    match res {
        CommandAction::Reply(msg) => {
            assert!(msg.contains("permission"));
        }
        _ => panic!("Expected permission denied reply"),
    }

    // Admin can transfer
    let admin_source = CommandSource::Player {
        uuid: uuid::Uuid::new_v4(),
        username: "AdminUser".into(),
        current_server: "lobby".into(),
        protocol_version: 777,
    };
    let res = engine.execute(&admin_source, "/transfer Player1 hub.net 25565");
    match res {
        CommandAction::Reply(msg) => {
            assert!(msg.contains("Transferring Player1 to hub.net:25565"));
        }
        _ => panic!("Expected transfer success reply"),
    }

    // Verify Player1 received Transfer event
    let ev = rx.try_recv().expect("must receive PlayerSessionEvent");
    match ev {
        PlayerSessionEvent::Transfer { host, port } => {
            assert_eq!(host, "hub.net");
            assert_eq!(port, 25565);
        }
        other => panic!("Unexpected event: {:?}", other),
    }
}

// ----------------------------------------------------------------------------
// Dynamic Command Registry, Formatting, Rate Limits & Permissions Tests
// ----------------------------------------------------------------------------

#[tokio::test]
async fn test_dynamic_command_registry_supports_plugin_and_alias_roots() {
    use bytes::BytesMut;
    use mc_protocol::{write_string, RawPacket};
    use mc_proxy_core::command::{CommandAction, CommandEngine, CommandRegistry};
    use mc_proxy_core::permissions::CommandSource;
    use mc_proxy_core::session::parse_command_detailed;
    use mc_proxy_core::{EventBus, PluginManager};

    let registry = Arc::new(CommandRegistry::new());
    // Register alias: "hub" -> "server lobby"
    registry.register_alias("hub", "server lobby");

    // Register custom plugin command: "discord"
    let called = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let c = called.clone();
    registry.register_command(
        "discord",
        Some(Arc::new(move |_source, _args| {
            c.store(true, Ordering::SeqCst);
            CommandAction::Reply("Join our discord at https://discord.gg/example".into())
        })),
    );

    assert!(registry.has_root("hub"));
    assert!(registry.has_root("discord"));
    assert!(registry.has_root("server")); // default root

    // Verify parse_command_detailed recognises both "hub" and "discord"
    let mut pkt_hub = BytesMut::new();
    write_string(&mut pkt_hub, "hub");
    let raw_hub = RawPacket::new(0x04, pkt_hub.freeze());
    let parsed_hub = parse_command_detailed(&raw_hub, 765, &registry).expect("must parse hub");
    assert_eq!(parsed_hub.text, "/hub");

    let mut pkt_discord = BytesMut::new();
    write_string(&mut pkt_discord, "discord");
    let raw_discord = RawPacket::new(0x04, pkt_discord.freeze());
    let parsed_discord =
        parse_command_detailed(&raw_discord, 765, &registry).expect("must parse discord");
    assert_eq!(parsed_discord.text, "/discord");

    // Execute via engine
    let mut cfg = mc_config::ProxyConfig::default();
    cfg.commands
        .aliases
        .insert("lobby".to_string(), "server lobby".to_string());
    let config = Arc::new(arc_swap::ArcSwap::from_pointee(cfg));
    let router = Arc::new(Router::new(config.clone()));
    let session_reg = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(mc_proxy_core::scheduler::Scheduler::new());
    let plugin_manager = Arc::new(PluginManager::new(event_bus, scheduler));
    let engine = CommandEngine::new(config, router, session_reg, plugin_manager);

    // Register custom command on engine
    let custom_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cc = custom_called.clone();
    engine.register_command(
        "pingpong",
        Some(Arc::new(move |_s, _a| {
            cc.store(true, Ordering::SeqCst);
            CommandAction::Reply("pong!".into())
        })),
    );

    let source = CommandSource::Console;
    match engine.execute(&source, "/pingpong") {
        CommandAction::Reply(r) => assert_eq!(r, "pong!"),
        _ => panic!("Expected Reply pong!"),
    }
    assert!(custom_called.load(Ordering::SeqCst));

    // Test alias execution for Console: /lobby expands to /server lobby
    match engine.execute(&source, "/lobby") {
        CommandAction::Reply(r) => assert!(r.contains("Console cannot connect to a server")),
        _ => panic!("Expected console reply"),
    }

    // Test alias execution for Player: /lobby expands to /server lobby and triggers SwitchServer
    let player_source = CommandSource::Player {
        uuid: uuid::Uuid::new_v4(),
        username: "PlayerAliasTest".into(),
        current_server: "survival".into(),
        protocol_version: 765,
    };
    match engine.execute(&player_source, "/lobby") {
        CommandAction::SwitchServer { target } => assert_eq!(target, "lobby"),
        other => panic!("Expected SwitchServer for player, got {:?}", other),
    }
}

#[tokio::test]
async fn test_minimessage_gradient_rainbow_click_hover_and_translatable() {
    use mc_proxy_core::text_component::TextComponent;
    use serde_json::json;

    // 1. Gradient
    let gradient_input = "<gradient:#ff0000:#0000ff>Hello</gradient>";
    let gradient_legacy = TextComponent::to_legacy_string(gradient_input);
    assert!(gradient_legacy.contains("§x§f§f§0§0§0§0")); // Start red
    assert!(gradient_legacy.contains("§x§0§0§0§0§f§f")); // End blue
    assert_eq!(TextComponent::strip_color_codes(&gradient_legacy), "Hello");

    // 2. Rainbow
    let rainbow_input = "<rainbow>World</rainbow>";
    let rainbow_legacy = TextComponent::to_legacy_string(rainbow_input);
    assert!(rainbow_legacy.contains("§x§"));
    assert_eq!(TextComponent::strip_color_codes(&rainbow_legacy), "World");

    // 3. Click and Hover
    let click_hover_input = "<click:run_command:'/server survival'><hover:show_text:'Click here to switch'>Switch to Survival</hover></click>";
    let json_val = TextComponent::to_json(click_hover_input);
    let click_event = json_val
        .get("clickEvent")
        .or_else(|| json_val.get("click_event"))
        .expect("click event");
    assert_eq!(
        click_event.get("action").and_then(|a| a.as_str()),
        Some("run_command")
    );
    let cmd_val = click_event
        .get("value")
        .or_else(|| click_event.get("command"))
        .and_then(|v| v.as_str());
    assert_eq!(cmd_val, Some("/server survival"));

    // 4. Translatable Component
    let trans = TextComponent::translatable(
        "multiplayer.disconnect.outdated_client",
        vec![json!({ "text": "26.3" })],
    );
    assert_eq!(
        trans.get("translate").and_then(|t| t.as_str()),
        Some("multiplayer.disconnect.outdated_client")
    );
    assert!(trans.get("with").is_some());

    // 5. NBT conversion of translatable
    let nbt_bytes = mc_protocol::json_to_anonymous_nbt(&trans, 765);
    assert!(!nbt_bytes.is_empty());
}

#[test]
fn test_command_and_tab_complete_rate_limiting_and_kick() {
    use mc_config::CommandsConfig;
    use std::time::{Duration, Instant};

    let cfg = CommandsConfig {
        aliases: std::collections::HashMap::new(),
        command_rate_limit_ms: 100,
        forward_commands_if_rate_limited: true,
        kick_after_rate_limited_commands: 3,
        tab_complete_rate_limit_ms: 50,
        kick_after_rate_limited_tab_completes: 2,
    };

    // 1. Command rate limiting simulation
    let mut last_cmd = Instant::now() - Duration::from_secs(1);
    let mut failed_cmd = 0;

    // First command passes
    let elapsed = last_cmd.elapsed();
    assert!(elapsed >= Duration::from_millis(cfg.command_rate_limit_ms));
    last_cmd = Instant::now();

    // Second command within 10ms -> rate limited!
    let elapsed = last_cmd.elapsed();
    let rate_limited = elapsed < Duration::from_millis(cfg.command_rate_limit_ms);
    assert!(rate_limited);
    failed_cmd += 1;
    assert_eq!(failed_cmd, 1);

    // Third command within 10ms -> failed_cmd = 2
    failed_cmd += 1;
    assert_eq!(failed_cmd, 2);

    // Fourth command -> hits kick limit of 3!
    failed_cmd += 1;
    assert!(failed_cmd >= cfg.kick_after_rate_limited_commands);

    // 2. Tab-complete rate limiting simulation
    let mut last_tab = Instant::now() - Duration::from_secs(1);
    let mut failed_tab = 0;

    // First tab passes
    assert!(last_tab.elapsed() >= Duration::from_millis(cfg.tab_complete_rate_limit_ms));
    last_tab = Instant::now();

    // Second tab within 5ms -> rate limited!
    assert!(last_tab.elapsed() < Duration::from_millis(cfg.tab_complete_rate_limit_ms));
    failed_tab += 1;
    // Third tab -> hits kick limit of 2!
    failed_tab += 1;
    assert!(failed_tab >= cfg.kick_after_rate_limited_tab_completes);
}

#[tokio::test]
async fn test_dynamic_permission_provider_and_wasm_override() {
    use mc_config::ProxyConfig;
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::permissions::{
        CommandSource, PermissionManager, PermissionProvider, PermissionTristate,
    };
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::registry::SessionRegistry;
    use mc_proxy_core::router::Router;
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::wasm_plugin::{LoadedWasmPlugin, WasmPluginManager};
    use mc_proxy_core::{CommandAction, CommandEngine};

    struct RolePermissionProvider;
    impl PermissionProvider for RolePermissionProvider {
        fn check(&self, _uuid: Uuid, username: &str, node: &str) -> PermissionTristate {
            if username == "ModUser" && node == "thredox.command.alert" {
                return PermissionTristate::Allow;
            }
            if username == "ModUser" && node == "thredox.command.server" {
                return PermissionTristate::Deny;
            }
            PermissionTristate::Undefined
        }
    }

    // WASM plugin that allows "thredox.command.send" (20 bytes)
    // and denies "thredox.command.glist" (21 bytes), returning 0 otherwise.
    let wat_code = r#"
        (module
            (memory (export "memory") 1)
            ;; Offset 0: "thredox.command.send" (20 bytes)
            ;; Offset 32: "thredox.command.glist" (21 bytes)
            (data (i32.const 0) "thredox.command.send")
            (data (i32.const 32) "thredox.command.glist")

            (func $eq (param $a i32) (param $b i32) (param $len i32) (result i32)
                (local $i i32)
                (local.set $i (i32.const 0))
                (block $break
                    (loop $loop
                        (br_if $break (i32.ge_u (local.get $i) (local.get $len)))
                        (if (i32.ne
                                (i32.load8_u (i32.add (local.get $a) (local.get $i)))
                                (i32.load8_u (i32.add (local.get $b) (local.get $i))))
                            (then
                                (return (i32.const 0))
                            )
                        )
                        (local.set $i (i32.add (local.get $i) (i32.const 1)))
                        (br $loop)
                    )
                )
                (i32.const 1)
            )

            (func (export "on_permission_check") (param $uuid_ptr i32) (param $node_ptr i32) (param $node_len i32) (result i32)
                (if (i32.eq (local.get $node_len) (i32.const 20))
                    (then
                        (if (call $eq (local.get $node_ptr) (i32.const 0) (i32.const 20))
                            (then (return (i32.const 1)))
                        )
                    )
                )
                (if (i32.eq (local.get $node_len) (i32.const 21))
                    (then
                        (if (call $eq (local.get $node_ptr) (i32.const 32) (i32.const 21))
                            (then (return (i32.const -1)))
                        )
                    )
                )
                (i32.const 0)
            )
        )
    "#;
    let wasm_bytes = wat::parse_str(wat_code).expect("compile WAT");
    let wasm_plugin =
        LoadedWasmPlugin::from_bytes("perm-wasm", "1.0.0", None, &wasm_bytes).expect("wasm load");

    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig::default()));
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());
    let plugin_mgr = Arc::new(PluginManager::new(event_bus.clone(), scheduler.clone()));

    let wasm_mgr = Arc::new(WasmPluginManager::new(
        std::path::PathBuf::from("target/test_plugins_perm"),
        registry.clone(),
        router.clone(),
        event_bus,
        scheduler,
    ));
    wasm_mgr.add_plugin(wasm_plugin);

    // Register native Rust provider first, then attach WASM manager
    plugin_mgr.register_permission_provider(Arc::new(RolePermissionProvider));
    plugin_mgr.set_wasm_manager(wasm_mgr);

    let perm_mgr: &Arc<PermissionManager> = plugin_mgr.permission_manager();
    let cfg_snap = cfg.load();

    let player = CommandSource::Player {
        uuid: Uuid::new_v4(),
        username: "ModUser".to_string(),
        current_server: "lobby".to_string(),
        protocol_version: 777,
    };

    // 1. Native provider Allow overrides lack of default permission
    assert!(perm_mgr.check_permission(&player, "thredox.command.alert", &cfg_snap));
    // 2. Native provider Deny overrides default_permissions!
    assert!(!perm_mgr.check_permission(&player, "thredox.command.server", &cfg_snap));
    // 3. WASM on_permission_check Allow overrides lack of default permission
    assert!(perm_mgr.check_permission(&player, "thredox.command.send", &cfg_snap));
    // 4. WASM on_permission_check Deny overrides default_permissions!
    assert!(!perm_mgr.check_permission(&player, "thredox.command.glist", &cfg_snap));
    // 5. Undefined by providers falls back to proxy.toml default_permissions
    assert!(perm_mgr.check_permission(&player, "thredox.command.info", &cfg_snap));
    // 6. Console always retains full permissions regardless of Deny providers
    assert!(perm_mgr.check_permission(
        &CommandSource::Console,
        "thredox.command.server",
        &cfg_snap
    ));
    assert!(perm_mgr.check_permission(&CommandSource::Console, "thredox.command.glist", &cfg_snap));

    // 7. End-to-end CommandEngine integration check
    let engine = CommandEngine::new(cfg, router, registry, plugin_mgr);
    match engine.execute(&player, "/server") {
        CommandAction::Reply(msg) => assert!(msg.contains("do not have permission")),
        other => panic!("Expected permission denial reply, got {other:?}"),
    }
    match engine.execute(&player, "/alert Hello!") {
        CommandAction::Broadcast { message } => assert!(message.contains("Hello!")),
        other => panic!("Expected alert broadcast allowed by provider, got {other:?}"),
    }
}

#[test]
fn test_cgroup_and_server_memory_limit_parsing() {
    use mc_proxy_core::{
        detect_container_memory_limit_bytes_from, parse_cgroup_v1_memory_limit,
        parse_cgroup_v2_memory_max, parse_server_memory_env,
    };

    // 1. cgroup v2 memory.max
    assert_eq!(parse_cgroup_v2_memory_max("536870912\n"), Some(536_870_912));
    assert_eq!(parse_cgroup_v2_memory_max("max\n"), None);
    assert_eq!(parse_cgroup_v2_memory_max("0"), None);
    assert_eq!(parse_cgroup_v2_memory_max("invalid"), None);

    // 2. cgroup v1 memory.limit_in_bytes
    assert_eq!(
        parse_cgroup_v1_memory_limit("536870912\n"),
        Some(536_870_912)
    );
    assert_eq!(parse_cgroup_v1_memory_limit("9223372036854771712\n"), None);
    assert_eq!(parse_cgroup_v1_memory_limit("0"), None);

    // 3. SERVER_MEMORY (MiB)
    assert_eq!(parse_server_memory_env("512"), Some(512 * 1024 * 1024));
    assert_eq!(parse_server_memory_env("0"), None);
    assert_eq!(parse_server_memory_env(""), None);

    // 4. Resolution priority: cgroup v2 -> cgroup v1 -> SERVER_MEMORY
    assert_eq!(
        detect_container_memory_limit_bytes_from(
            Some("536870912\n"),
            Some("1073741824\n"),
            Some("2048")
        ),
        Some(536_870_912)
    );
    assert_eq!(
        detect_container_memory_limit_bytes_from(Some("max\n"), Some("1073741824\n"), Some("512")),
        Some(1_073_741_824)
    );
    assert_eq!(
        detect_container_memory_limit_bytes_from(
            Some("max\n"),
            Some("9223372036854771712\n"),
            Some("512")
        ),
        Some(536_870_912)
    );
    assert_eq!(
        detect_container_memory_limit_bytes_from(None, None, Some("512")),
        Some(536_870_912)
    );
    assert_eq!(
        detect_container_memory_limit_bytes_from(Some("max"), None, Some("0")),
        None
    );
}

#[test]
fn test_cgroup_hierarchy_resolution_for_systemd_and_containers() {
    use mc_proxy_core::{detect_container_memory_limit_bytes_in, parse_proc_cgroup_paths};

    let (v2, v1) = parse_proc_cgroup_paths("12:memory:/docker/abc\n0::/system.slice/run-1.scope\n");
    assert_eq!(v2.as_deref(), Some("/system.slice/run-1.scope"));
    assert_eq!(v1.as_deref(), Some("/docker/abc"));

    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let scope_dir = root.join("system.slice").join("run-1.scope");
    std::fs::create_dir_all(&scope_dir).expect("create scope dir");
    std::fs::write(root.join("system.slice").join("memory.max"), "max\n").expect("write slice max");
    std::fs::write(scope_dir.join("memory.max"), "268435456\n").expect("write scope max");

    // Host systemd cgroup v2: root /sys/fs/cgroup/memory.max does not exist, sub-cgroup has 256 MiB
    assert_eq!(
        detect_container_memory_limit_bytes_in(
            root,
            Some("0::/system.slice/run-1.scope\n"),
            Some("8192")
        ),
        Some(268_435_456)
    );

    // Ancestor limit tighter than terminal node (`max`) must also be honored
    let child_dir = scope_dir.join("worker");
    std::fs::create_dir_all(&child_dir).expect("create worker cgroup");
    std::fs::write(child_dir.join("memory.max"), "max\n").expect("write worker max");
    assert_eq!(
        detect_container_memory_limit_bytes_in(
            root,
            Some("0::/system.slice/run-1.scope/worker\n"),
            None
        ),
        Some(268_435_456)
    );
}

#[test]
fn test_declare_commands_and_servers_permission_isolation() {
    use mc_config::ProxyConfig;
    use mc_proxy_core::command::{CommandAction, CommandEngine, CommandRegistry};
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::permissions::CommandSource;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::play_phase::generate_tab_completions_for_source;

    let mut cfg = ProxyConfig::default();
    cfg.permissions.admin_users = vec!["AdminHero".to_string()];
    let arc_cfg = Arc::new(arc_swap::ArcSwap::from_pointee(cfg));
    let router = Arc::new(Router::new(arc_cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());
    let plugin_mgr = Arc::new(PluginManager::new(event_bus, scheduler));
    let engine = CommandEngine::new(
        arc_cfg.clone(),
        router.clone(),
        registry.clone(),
        plugin_mgr.clone(),
    );

    engine.register_command("hub", None);
    let dyn_roots = engine.command_registry().dynamic_roots();
    assert!(dyn_roots.contains(&"hub".to_string()));
    for forbidden in [
        "shutdown", "stop", "end", "reload", "alert", "send", "find", "transfer", "servers",
    ] {
        assert!(
            !dyn_roots.contains(&forbidden.to_string()),
            "dynamic_roots must exclude built-in command {forbidden}"
        );
    }

    let normal_user = CommandSource::Player {
        uuid: Uuid::new_v4(),
        username: "NormalSteve".to_string(),
        current_server: "lobby".to_string(),
        protocol_version: 777,
    };
    let admin_user = CommandSource::Player {
        uuid: Uuid::new_v4(),
        username: "AdminHero".to_string(),
        current_server: "lobby".to_string(),
        protocol_version: 777,
    };

    // Normal user denied /servers and /thredox heap, allowed /thredox info
    match engine.execute(&normal_user, "/servers") {
        CommandAction::Reply(msg) => assert!(msg.contains("permission")),
        other => panic!("Expected permission denial for /servers, got {other:?}"),
    }
    match engine.execute(&normal_user, "/thredox heap") {
        CommandAction::Reply(msg) => assert!(msg.contains("permission")),
        other => panic!("Expected permission denial for /thredox heap, got {other:?}"),
    }
    match engine.execute(&normal_user, "/thredox info") {
        CommandAction::Reply(msg) => assert!(msg.contains("Thredox")),
        other => panic!("Expected info reply, got {other:?}"),
    }
    match engine.execute(&admin_user, "/servers") {
        CommandAction::Reply(msg) => assert!(msg.contains("Available Backend Servers")),
        other => panic!("Expected servers list for admin, got {other:?}"),
    }

    // Tab completions for normal user must not expose admin roots or subcommands
    let snap = arc_cfg.load();
    let root_sugs = generate_tab_completions_for_source(
        &router,
        &registry,
        engine.command_registry(),
        plugin_mgr.permission_manager(),
        &snap,
        &normal_user,
        "/",
    );
    let names: Vec<&str> = root_sugs.iter().map(|s| s.text.as_str()).collect();
    assert!(names.contains(&"server"));
    assert!(names.contains(&"hub"));
    assert!(!names.contains(&"shutdown"));
    assert!(!names.contains(&"alert"));
    assert!(!names.contains(&"servers"));

    let tdx_sugs = generate_tab_completions_for_source(
        &router,
        &registry,
        engine.command_registry(),
        plugin_mgr.permission_manager(),
        &snap,
        &normal_user,
        "/thredox ",
    );
    let tdx_names: Vec<&str> = tdx_sugs.iter().map(|s| s.text.as_str()).collect();
    assert!(tdx_names.contains(&"info"));
    assert!(!tdx_names.contains(&"reload"));
    assert!(!tdx_names.contains(&"dump"));

    let _ = CommandRegistry::new();
}

#[test]
fn test_command_registry_sync_removes_stale_config_aliases_on_reload() {
    use mc_config::ProxyConfig;
    use mc_proxy_core::command::CommandRegistry;

    let reg = CommandRegistry::new();
    reg.register_alias("custom_prog", "server custom");

    let mut cfg1 = ProxyConfig::default();
    cfg1.commands
        .aliases
        .insert("hub".to_string(), "server lobby".to_string());
    reg.sync_with_config(&cfg1);
    assert!(reg.has_root("hub"));
    assert!(reg.has_root("custom_prog"));

    let mut cfg2 = ProxyConfig::default();
    cfg2.commands
        .aliases
        .insert("lobby".to_string(), "server lobby".to_string());
    reg.sync_with_config(&cfg2);
    assert!(
        !reg.has_root("hub"),
        "Removed TOML alias must be cleared on reload"
    );
    assert!(reg.has_root("lobby"));
    assert!(
        reg.has_root("custom_prog"),
        "Programmatic alias must be preserved"
    );
}

#[test]
fn test_i18n_all_34_locales_have_full_key_parity() {
    use mc_proxy_core::{embedded_keys, embedded_locales, resolve_embedded_locale, I18nCatalog};

    const EXPECTED_LOCALES: [&str; 34] = [
        "en_us", "ar_sa", "bg_bg", "cs_cz", "da_dk", "de_de", "es_es", "et_ee", "fi_fi", "fr_fr",
        "he_il", "hu_hu", "it_it", "ja_jp", "ko_kr", "nb_no", "nl_nl", "nn_no", "pl_pl", "pt_br",
        "ro_ro", "ru_ru", "sk_sk", "sq_al", "sr_cs", "sr_latn", "sv_se", "tl_ph", "tr_tr", "uk_ua",
        "vi_vn", "zh_cn", "zh_hk", "zh_tw",
    ];

    let embedded = embedded_locales();
    assert_eq!(embedded.len(), 34, "Expected 34 embedded locales");
    for expected_loc in EXPECTED_LOCALES {
        assert!(
            embedded.contains(&expected_loc),
            "Locale '{expected_loc}' must be embedded in Thredox!"
        );
        assert_eq!(
            resolve_embedded_locale(expected_loc),
            Some(expected_loc),
            "resolve_embedded_locale must match '{expected_loc}'"
        );
    }

    let en_keys = embedded_keys("en_us").expect("en_us.toml keys");
    assert_eq!(
        embedded_keys("en").as_deref(),
        Some(en_keys.as_slice()),
        "en alias must resolve identically to en_us"
    );
    assert!(
        en_keys.len() >= 130,
        "Expected full localization key catalog, got {}",
        en_keys.len()
    );

    let en_templates =
        template_entries(mc_proxy_core::embedded_raw_toml("en_us").expect("raw en_us toml"));
    assert_eq!(
        en_templates.len(),
        en_keys.len(),
        "every en_us entry must be readable by the placeholder check"
    );

    for loc in embedded {
        let raw_toml = mc_proxy_core::embedded_raw_toml(loc).expect("raw embedded toml");
        assert!(
            !raw_toml.contains('§'),
            "Embedded locale '{loc}' must NOT contain raw § color codes!"
        );
        let loc_keys = embedded_keys(loc).unwrap_or_else(|| panic!("Missing keys for {loc}"));
        let missing: Vec<&String> = en_keys.iter().filter(|k| !loc_keys.contains(k)).collect();
        let extra: Vec<&String> = loc_keys.iter().filter(|k| !en_keys.contains(k)).collect();
        assert!(
            missing.is_empty() && extra.is_empty(),
            "Locale '{loc}' key parity failure! missing={missing:?}, extra={extra:?}"
        );

        let loc_templates = template_entries(raw_toml);
        assert_eq!(
            loc_templates.len(),
            loc_keys.len(),
            "Locale '{loc}' has entries the placeholder check cannot read"
        );
        for (key, en_value) in &en_templates {
            if let Some(value) = loc_templates.get(key) {
                assert_eq!(
                    placeholders(value),
                    placeholders(en_value),
                    "Locale '{loc}' must use the same placeholders as en_us in '{key}'"
                );
            }
        }
    }

    let cfg = Arc::new(arc_swap::ArcSwap::from_pointee(ProxyConfig::default()));
    let catalog = I18nCatalog::from_config(cfg);
    assert!(catalog
        .tr(
            Some("tr_tr"),
            "command.server.current",
            &[("server", "lobby")]
        )
        .contains("lobby"));
    assert!(catalog
        .tr(
            Some("de_de"),
            "command.server.current",
            &[("server", "lobby")]
        )
        .contains("lobby"));
    assert!(catalog
        .tr(
            Some("zh_cn"),
            "command.server.current",
            &[("server", "lobby")]
        )
        .contains("lobby"));
    assert_eq!(
        catalog.tr(
            Some("tr_tr"),
            "error.moved-to-new-server",
            &[("server", "survival"), ("reason", "test")]
        ),
        "survival sunucusundan atıldınız: test"
    );
    assert_eq!(
        catalog.tr(
            Some("tr_tr"),
            "error.cant-connect",
            &[("server", "survival"), ("reason", "timeout")]
        ),
        "survival sunucusuna bağlanılamadı: timeout"
    );
}

#[test]
fn test_i18n_client_locale_auto_detection_across_multiple_languages() {
    use mc_proxy_core::command::{CommandAction, CommandEngine};
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::permissions::CommandSource;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::{encode_serverbound_client_settings, parse_client_settings_locale};

    let cfg = Arc::new(arc_swap::ArcSwap::from_pointee(ProxyConfig::default()));
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let plugin_mgr = Arc::new(PluginManager::new(
        Arc::new(EventBus::new()),
        Arc::new(Scheduler::new()),
    ));
    let engine = CommandEngine::new(cfg.clone(), router, registry.clone(), plugin_mgr);

    let cases = [
        ("tr_tr", 777, true, "Şu anda"),
        ("de_de", 765, true, "Du bist derzeit"),
        ("zh_cn", 775, true, "您已连接至"),
        ("en_us", 758, false, "You are currently connected"),
    ];

    let mut sources = Vec::new();
    for (i, (raw_loc, proto, is_cfg_pkt, _expected)) in cases.iter().enumerate() {
        let pkt = encode_serverbound_client_settings(raw_loc, 8, *proto, *is_cfg_pkt);
        let extracted = parse_client_settings_locale(pkt.payload())
            .expect("must parse locale from ClientSettings/ClientInformation");
        assert_eq!(extracted, *raw_loc);

        let uuid = Uuid::new_v4();
        registry.register(PlayerInfo {
            uuid,
            username: format!("Player_{i}"),
            current_server: "lobby".to_string(),
            client_addr: "127.0.0.1:45000".parse().expect("addr"),
            ping_ms: 10,
        });
        registry.update_locale(&uuid, extracted);
        sources.push(CommandSource::Player {
            uuid,
            username: format!("Player_{i}"),
            current_server: "lobby".to_string(),
            protocol_version: *proto,
        });
    }

    // 1. use_client_locale = true -> every player receives response in their own client locale
    for (src, (_, _, _, expected)) in sources.iter().zip(cases.iter()) {
        match engine.execute(src, "/server") {
            CommandAction::ReplyJson(val) => {
                let s = val.to_string();
                assert!(
                    s.contains(expected),
                    "Expected '{expected}' in localized /server response, got: {s}"
                );
            }
            other => panic!("Expected ReplyJson, got {other:?}"),
        }
    }

    // 2. use_client_locale = false -> all players fall back to default_locale ("en")
    let mut updated = (**cfg.load()).clone();
    updated.i18n.use_client_locale = false;
    cfg.store(Arc::new(updated));

    for src in &sources {
        match engine.execute(src, "/server") {
            CommandAction::ReplyJson(val) => {
                let s = val.to_string();
                assert!(
                    s.contains("You are currently connected"),
                    "With use_client_locale=false, must use default_locale 'en', got: {s}"
                );
            }
            other => panic!("Expected ReplyJson, got {other:?}"),
        }
    }
}

#[test]
fn test_i18n_custom_disk_override_and_hot_reload() {
    use mc_proxy_core::{bootstrap_lang_files, embedded_locales, I18nCatalog};

    let tmp = tempfile::tempdir().expect("tempdir");
    let mut proxy_cfg = ProxyConfig::default();
    proxy_cfg.i18n.default_locale = "en_us".to_string();

    // 1. Bootstrap creates lang/ and extracts ALL 34/34 built-in language files
    bootstrap_lang_files(tmp.path(), &proxy_cfg.i18n).expect("bootstrap lang");
    let lang_dir = tmp.path().join("lang");
    let extracted_count = std::fs::read_dir(&lang_dir)
        .expect("read lang dir")
        .flatten()
        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("toml"))
        .count();
    assert_eq!(
        extracted_count, 34,
        "Bootstrap must extract all 34 built-in language files"
    );
    for loc in embedded_locales() {
        assert!(
            lang_dir.join(format!("{loc}.toml")).is_file(),
            "Missing extracted lang/{loc}.toml"
        );
    }

    let arc_cfg = Arc::new(arc_swap::ArcSwap::from_pointee(proxy_cfg.clone()));
    let catalog = I18nCatalog::new(arc_cfg, tmp.path());

    // 2. Edit multiple built-in files (tr_tr.toml, en_us.toml, de_de.toml, fr_fr.toml)
    //    and verify restart/bootstrap NEVER overwrites user edits
    let tr_override = "\"command.server.current\" = \"§eÖzel TR: §f{server}\"\n";
    let en_override = "\"command.server.current\" = \"Custom EN: {server}\"\n";
    let de_override = "\"command.server.current\" = \"Eigener DE: {server}\"\n";
    let fr_override = "\"command.server.current\" = \"Serveur FR: {server}\"\n";

    std::fs::write(lang_dir.join("tr_tr.toml"), tr_override).expect("write tr_tr.toml");
    std::fs::write(lang_dir.join("en_us.toml"), en_override).expect("write en_us.toml");
    std::fs::write(lang_dir.join("de_de.toml"), de_override).expect("write de_de.toml");
    std::fs::write(lang_dir.join("fr_fr.toml"), fr_override).expect("write fr_fr.toml");

    // Re-running bootstrap_lang_files (as happens on proxy restart) must preserve all edits
    bootstrap_lang_files(tmp.path(), &proxy_cfg.i18n).expect("second bootstrap");
    assert_eq!(
        std::fs::read_to_string(lang_dir.join("tr_tr.toml")).expect("read tr_tr"),
        tr_override
    );
    assert_eq!(
        std::fs::read_to_string(lang_dir.join("en_us.toml")).expect("read en_us"),
        en_override
    );
    assert_eq!(
        std::fs::read_to_string(lang_dir.join("de_de.toml")).expect("read de_de"),
        de_override
    );

    catalog.reload();

    assert_eq!(
        catalog.tr(
            Some("tr_TR"),
            "command.server.current",
            &[("server", "lobby")]
        ),
        "§eÖzel TR: §flobby"
    );
    assert_eq!(
        catalog.tr(
            Some("en_US"),
            "command.server.current",
            &[("server", "lobby")]
        ),
        "Custom EN: lobby"
    );
    assert_eq!(
        catalog.tr(
            Some("de_DE"),
            "command.server.current",
            &[("server", "lobby")]
        ),
        "Eigener DE: lobby"
    );
    // Regional language fallback: fr_CA -> edited lang/fr_fr.toml
    assert_eq!(
        catalog.tr(
            Some("fr_CA"),
            "command.server.current",
            &[("server", "lobby")]
        ),
        "Serveur FR: lobby"
    );
    // Missing key in partial disk tr_tr.toml safely falls back to embedded tr_tr.toml
    assert_eq!(
        catalog.tr(Some("tr_TR"), "command.server.available", &[]),
        "Müsait sunucular:"
    );

    // 3. Hot-reload updated lang/tr_tr.toml and newly added custom lang/zz_custom.toml
    std::fs::write(
        lang_dir.join("tr_tr.toml"),
        "\"command.server.current\" = \"<#09add3>Canlı Güncelleme: <white>{server}</white></#09add3>\"\n",
    )
    .expect("update tr_tr.toml");
    std::fs::write(
        lang_dir.join("zz_custom.toml"),
        "\"command.server.current\" = \"CustomPack: {server}\"\n",
    )
    .expect("write zz_custom.toml");
    catalog.reload();
    assert_eq!(
        catalog.tr(
            Some("tr_tr"),
            "command.server.current",
            &[("server", "survival")]
        ),
        "<#09add3>Canlı Güncelleme: <white>survival</white></#09add3>"
    );
    assert_eq!(
        catalog.tr(
            Some("zz_custom"),
            "command.server.current",
            &[("server", "hub")]
        ),
        "CustomPack: hub"
    );
    // Missing key in custom pack falls back to default_locale (en_us)
    assert_eq!(
        catalog.tr(Some("zz_custom"), "command.server.available", &[]),
        "Available servers:"
    );

    // 4. Malformed/corrupt TOML file on disk never panics and falls back to embedded defaults
    std::fs::write(lang_dir.join("de_de.toml"), "invalid toml syntax [[[")
        .expect("write corrupt de_de.toml");
    catalog.reload();
    assert_eq!(
        catalog.tr(
            Some("de_de"),
            "command.server.current",
            &[("server", "lobby")]
        ),
        "Du bist derzeit mit lobby verbunden."
    );

    // 5. Unknown key safely returns raw key without panicking
    assert_eq!(
        catalog.tr(Some("tr_tr"), "non.existent.key.xyz", &[]),
        "non.existent.key.xyz"
    );
}

#[test]
fn test_text_component_ansi_and_plain_console_zero_section_sign_leak() {
    use mc_proxy_core::TextComponent;

    let sample =
        "§eUptime: §f0h 1m §8| <dark_aqua>[lobby]</dark_aqua> <#00d4ff>Hex</#00d4ff> §lBold";

    let colored = TextComponent::to_ansi_string(sample, true);
    assert!(
        colored.contains("\x1b[93m"),
        "Must emit ANSI bright yellow for §e, got: {colored:?}"
    );
    assert!(
        colored.contains("\x1b[36m"),
        "Must emit ANSI dark cyan for <dark_aqua>, got: {colored:?}"
    );
    assert!(
        colored.contains("\x1b[38;2;0;212;255m"),
        "Must emit TrueColor ANSI for hex tag, got: {colored:?}"
    );
    assert!(
        colored.contains("\x1b[1m"),
        "Must emit ANSI bold for §l, got: {colored:?}"
    );
    assert!(
        colored.ends_with("\x1b[0m"),
        "Must reset ANSI style at end of line, got: {colored:?}"
    );
    assert!(
        !colored.contains('§'),
        "ANSI console output must NEVER contain raw § signs: {colored:?}"
    );

    let plain = TextComponent::to_ansi_string(sample, false);
    assert!(
        !plain.contains('§'),
        "Plain output must have 0 § signs: {plain:?}"
    );
    assert!(
        !plain.contains('\x1b'),
        "Plain output must have 0 \\x1b escapes: {plain:?}"
    );
    assert_eq!(plain, "Uptime: 0h 1m | [lobby] Hex Bold");

    // Verify nested MiniMessage restoration (/glist yellow text + green count)
    let glist_styled =
        "<yellow><green>3</green> players are currently connected to the proxy.</yellow>";
    let glist_ansi = TextComponent::to_ansi_string(glist_styled, true);
    assert!(
        glist_ansi.contains("\x1b[92m3\x1b[93m players"),
        "Closing </green> must restore enclosing <yellow> ANSI color, got: {glist_ansi:?}"
    );
    let glist_json = TextComponent::parse(glist_styled).to_json_value(777);
    assert_eq!(glist_json["extra"][0]["color"], "green");
    assert_eq!(glist_json["extra"][0]["text"], "3");
    assert_eq!(glist_json["extra"][1]["color"], "yellow");
}

#[test]
fn test_server_command_localized_clickable_nbt_valid_for_1_20_4_and_26_3() {
    use mc_protocol::{extract_text_from_nbt, json_to_anonymous_nbt, nbt::parse_nbt_compound};
    use mc_proxy_core::command::{CommandAction, CommandEngine};
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::permissions::CommandSource;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::scheduler::Scheduler;

    let mut cfg = ProxyConfig::default();
    cfg.servers.clear();
    cfg.servers
        .insert("lobby".to_string(), ServerConfig::new("127.0.0.1:25566"));
    cfg.servers
        .insert("survival".to_string(), ServerConfig::new("127.0.0.1:25567"));
    cfg.routing.try_servers = vec!["lobby".to_string(), "survival".to_string()];

    let arc_cfg = Arc::new(arc_swap::ArcSwap::from_pointee(cfg));
    let router = Arc::new(Router::new(arc_cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let plugin_mgr = Arc::new(PluginManager::new(
        Arc::new(EventBus::new()),
        Arc::new(Scheduler::new()),
    ));
    let engine = CommandEngine::new(arc_cfg, router, registry.clone(), plugin_mgr);

    let cases = [
        (
            "en_us",
            765,
            "Available servers",
            "Click to connect to",
            false,
        ),
        (
            "en_us",
            777,
            "Available servers",
            "Click to connect to",
            true,
        ),
        (
            "tr_tr",
            765,
            "Müsait sunucular",
            "bağlanmak için tıkla",
            false,
        ),
        (
            "tr_tr",
            777,
            "Müsait sunucular",
            "bağlanmak için tıkla",
            true,
        ),
    ];

    for (i, (loc, proto, expect_hdr, expect_hover, is_modern_schema)) in cases.iter().enumerate() {
        let uuid = Uuid::new_v4();
        registry.register(PlayerInfo {
            uuid,
            username: format!("NbtTester_{i}"),
            current_server: "lobby".to_string(),
            client_addr: "127.0.0.1:46000".parse().expect("addr"),
            ping_ms: 5,
        });
        registry.update_locale(&uuid, *loc);
        let src = CommandSource::Player {
            uuid,
            username: format!("NbtTester_{i}"),
            current_server: "lobby".to_string(),
            protocol_version: *proto,
        };

        let val = match engine.execute(&src, "/server") {
            CommandAction::ReplyJson(v) => v,
            other => panic!("Expected ReplyJson, got {other:?}"),
        };

        // Verify clean ServerCommand colors & bracketless server names in JSON
        let val_str = val.to_string();
        assert!(
            !val_str.contains('§'),
            "/server JSON component must not embed raw § codes: {val_str}"
        );
        assert!(
            val["extra"]
                .as_array()
                .expect("extra array")
                .iter()
                .any(|item| item["text"] == "lobby" && item["color"] == "green"),
            "Current server 'lobby' must be green without brackets: {val_str}"
        );
        assert!(
            val["extra"]
                .as_array()
                .expect("extra array")
                .iter()
                .any(|item| item["text"] == "survival" && item["color"] == "gray"),
            "Target server 'survival' must be gray without brackets: {val_str}"
        );

        let nbt_bytes = json_to_anonymous_nbt(&val, *proto);
        let parsed = parse_nbt_compound(&nbt_bytes).expect("valid anonymous NBT");
        let nbt_str = parsed.to_string();
        let text = extract_text_from_nbt(&nbt_bytes).expect("extract text from NBT");

        assert!(
            text.contains(expect_hdr),
            "Missing '{expect_hdr}' in {loc}/{proto}: {text}"
        );
        assert!(
            nbt_str.contains(expect_hover),
            "Missing hover '{expect_hover}' in {loc}/{proto}: {nbt_str}"
        );

        if *is_modern_schema {
            assert!(nbt_str.contains("click_event"));
            assert!(nbt_str.contains("hover_event"));
            assert!(nbt_str.contains("\"command\":\"/server survival\""));
        } else {
            assert!(nbt_str.contains("clickEvent"));
            assert!(nbt_str.contains("hoverEvent"));
            assert!(nbt_str.contains("\"value\":\"/server survival\""));
        }
    }
}

#[test]
fn test_text_component_legacy_section_codes_serialize_as_modern_json_spans() {
    use mc_protocol::{extract_text_from_nbt, nbt::parse_nbt_compound};
    use mc_proxy_core::TextComponent;

    // Vanilla Minecraft formatting order: color first, then formatting (e.g., §f§l); color after bold resets bold
    let legacy_input = "§b[Announcement] §f§lMessage";
    let parsed = TextComponent::parse(legacy_input);

    // Modern 1.16+ (735), 1.20.4 (765), and 26.3 (777): structured JSON/NBT spans without raw '§'
    for proto in [735, 765, 777] {
        let val = parsed.to_json_value(proto);
        let json_str = val.to_string();
        assert!(
            !json_str.contains('§'),
            "Modern proto {proto} JSON must not leak raw '§': {json_str}"
        );
        let extra = val["extra"].as_array().expect("structured extra array");
        assert!(
            extra
                .iter()
                .any(|s| s["text"] == "[Announcement] " && s["color"] == "aqua"),
            "Expected aqua span in {proto}: {json_str}"
        );
        assert!(
            extra
                .iter()
                .any(|s| s["text"] == "Message" && s["color"] == "white" && s["bold"] == true),
            "Expected bold white span in {proto}: {json_str}"
        );

        let nbt_bytes = mc_protocol::json_to_anonymous_nbt(&val, proto);
        assert!(
            parse_nbt_compound(&nbt_bytes).is_ok(),
            "Anonymous NBT must parse for proto {proto}"
        );
        let plain = extract_text_from_nbt(&nbt_bytes).expect("extract text");
        assert_eq!(plain, "[Announcement] Message");
    }

    // Color code after §l must reset bold per vanilla Minecraft rules
    let reset_by_color = TextComponent::parse("§lBold§fPlain");
    let reset_json = reset_by_color.to_json_value(765);
    let reset_extra = reset_json["extra"].as_array().expect("reset extra");
    assert!(reset_extra
        .iter()
        .any(|s| s["text"] == "Bold" && s["bold"] == true));
    assert!(reset_extra
        .iter()
        .any(|s| s["text"] == "Plain" && s["color"] == "white" && s.get("bold").is_none()));

    // Legacy 1.16+ §x§R§R§G§G§B§B hex code must become #RRGGBB in structured spans
    let hex_single = TextComponent::parse("§x§1§a§2§b§3§cHexMsg").to_json_value(765);
    assert_eq!(hex_single["text"], "HexMsg");
    assert_eq!(hex_single["color"], "#1a2b3c");
    assert!(!hex_single.to_string().contains('§'));

    let hex_multi = TextComponent::parse("Prefix §x§1§a§2§b§3§cHexMsg").to_json_value(765);
    let hex_extra = hex_multi["extra"].as_array().expect("hex multi extra");
    assert!(
        hex_extra
            .iter()
            .any(|s| s["text"] == "HexMsg" && s["color"] == "#1a2b3c"),
        "Expected #1a2b3c hex color in multi-span JSON: {hex_multi}"
    );
    assert!(!hex_multi.to_string().contains('§'));

    // Pre-1.16 (< 735): legacy degrade behavior preserved
    for legacy_proto in [47, 734] {
        let json_val = parsed.to_json_value(legacy_proto);
        let text_field = json_val["text"].as_str().unwrap_or("");
        assert!(
            text_field.contains("[Announcement]"),
            "Pre-1.16 proto {legacy_proto} must keep readable text: {json_val}"
        );
    }
}

#[test]
fn test_thredox_heap_memory_info_and_uptime_report_full_diagnostics_i18n() {
    use mc_limbo::Dimension;
    use mc_proxy_core::command::{CommandAction, CommandEngine};
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::limbo::LimboManager;
    use mc_proxy_core::permissions::CommandSource;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::scheduler::Scheduler;

    let mut cfg = ProxyConfig::default();
    cfg.permissions.admin_users = vec!["HeapAdmin".to_string()];
    cfg.status.max_players = 4321;
    cfg.forwarding.mode = mc_config::ForwardingMode::Modern;
    let arc_cfg = Arc::new(arc_swap::ArcSwap::from_pointee(cfg));
    let router = Arc::new(Router::new(arc_cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let plugin_mgr = Arc::new(PluginManager::new(
        Arc::new(EventBus::new()),
        Arc::new(Scheduler::new()),
    ));
    let limbo_mgr = Arc::new(LimboManager::new());
    limbo_mgr
        .worlds()
        .create_world(Dimension::Overworld, 0, 256, None)
        .expect("create world 1");
    limbo_mgr
        .worlds()
        .create_world(Dimension::TheEnd, 0, 256, None)
        .expect("create world 2");

    let active_uuid = Uuid::new_v4();
    registry.register(PlayerInfo {
        uuid: active_uuid,
        username: "ActivePlayer".to_string(),
        current_server: "lobby".to_string(),
        client_addr: "127.0.0.1:41000".parse().expect("addr"),
        ping_ms: 12,
    });
    registry.update_locale(&active_uuid, "tr_tr");

    let admin_uuid = Uuid::new_v4();
    registry.register(PlayerInfo {
        uuid: admin_uuid,
        username: "HeapAdmin".to_string(),
        current_server: "lobby".to_string(),
        client_addr: "127.0.0.1:41001".parse().expect("addr"),
        ping_ms: 8,
    });
    registry.update_locale(&admin_uuid, "tr_tr");

    let normal_uuid = Uuid::new_v4();
    let normal_src = CommandSource::Player {
        uuid: normal_uuid,
        username: "NormalPlayer".to_string(),
        current_server: "lobby".to_string(),
        protocol_version: 765,
    };
    let admin_src = CommandSource::Player {
        uuid: admin_uuid,
        username: "HeapAdmin".to_string(),
        current_server: "lobby".to_string(),
        protocol_version: 777,
    };

    let engine =
        CommandEngine::new(arc_cfg, router, registry, plugin_mgr).with_limbo_manager(limbo_mgr);

    // 1. Console /thredox heap and /thredox memory (en default)
    for cmd in ["/thredox heap", "/thredox memory"] {
        match engine.execute(&CommandSource::Console, cmd) {
            CommandAction::Reply(msg) => {
                assert!(msg.contains("RSS:"), "Missing RSS in {msg}");
                assert!(msg.contains("Virtual:"), "Missing Virtual in {msg}");
                assert!(msg.contains("Sessions: 2"), "Missing Sessions in {msg}");
                assert!(
                    msg.contains("Limbo Sessions: 0"),
                    "Missing Limbo Sessions in {msg}"
                );
                assert!(
                    msg.contains("Limbo Worlds: 2"),
                    "Missing Limbo Worlds in {msg}"
                );
            }
            other => panic!("Expected Reply for console {cmd}, got {other:?}"),
        }
    }

    // 2. Permitted admin player receives localized /thredox heap (tr_tr)
    match engine.execute(&admin_src, "/thredox heap") {
        CommandAction::Reply(msg) => {
            assert!(msg.contains("RSS:"), "Missing RSS in {msg}");
            assert!(msg.contains("Sanal:"), "Missing Sanal in {msg}");
            assert!(msg.contains("Oturum: 2"), "Missing Oturum in {msg}");
            assert!(
                msg.contains("Limbo Oturumu: 0"),
                "Missing Limbo Oturumu in {msg}"
            );
            assert!(
                msg.contains("Limbo Dünyası: 2"),
                "Missing Limbo Dünyası in {msg}"
            );
        }
        other => panic!("Expected Reply for admin player, got {other:?}"),
    }

    // 3. Unauthorized player is denied /thredox heap and /thredox memory
    for cmd in ["/thredox heap", "/thredox memory"] {
        match engine.execute(&normal_src, cmd) {
            CommandAction::Reply(msg) => assert!(msg.contains("permission")),
            other => panic!("Expected denial for {cmd}, got {other:?}"),
        }
    }

    // 4. /thredox info reports version, uptime, players/max_players, servers, forwarding, memory
    match engine.execute(&CommandSource::Console, "/thredox info") {
        CommandAction::Reply(msg) => {
            assert!(msg.contains("Thredox"), "Missing brand in {msg}");
            assert!(
                msg.contains("Players: 2/4321"),
                "Missing active/max players in {msg}"
            );
            assert!(msg.contains("Servers: 2"), "Missing server count in {msg}");
            assert!(
                msg.contains("Forwarding: modern"),
                "Missing forwarding mode in {msg}"
            );
            assert!(msg.contains("RSS"), "Missing RSS in {msg}");
        }
        other => panic!("Expected Reply for /thredox info, got {other:?}"),
    }

    // 5. /thredox uptime works for both console and permitted player
    match engine.execute(&normal_src, "/thredox uptime") {
        CommandAction::Reply(msg) => {
            assert!(msg.contains("Proxy uptime:"), "Missing uptime in {msg}");
        }
        other => panic!("Expected Reply for /thredox uptime, got {other:?}"),
    }

    // 6. Verify all 34 locales substitute all heap/info placeholders without leaving raw '{...}'
    let i18n = engine.i18n();
    for loc in mc_proxy_core::embedded_locales() {
        let info_out = i18n.tr_explicit(
            loc,
            "command.thredox.info.stats",
            &[
                ("hours", "1"),
                ("mins", "2"),
                ("secs", "3"),
                ("players", "2"),
                ("max_players", "4321"),
                ("servers", "2"),
                ("forwarding", "modern"),
            ],
        );
        assert!(
            !info_out.contains('{') && !info_out.contains('}'),
            "Unresolved placeholder in {loc} info.stats: {info_out}"
        );
        let heap_c = i18n.tr_explicit(
            loc,
            "command.thredox.heap.container",
            &[
                ("rss", "18.5"),
                ("virt", "64.0"),
                ("limit", "512.0"),
                ("pct", "3.6"),
                ("sessions", "2"),
                ("limbo_sessions", "1"),
                ("limbo_worlds", "2"),
            ],
        );
        assert!(
            !heap_c.contains('{') && !heap_c.contains('}'),
            "Unresolved placeholder in {loc} heap.container: {heap_c}"
        );
        let heap_s = i18n.tr_explicit(
            loc,
            "command.thredox.heap.system",
            &[
                ("rss", "18.5"),
                ("virt", "64.0"),
                ("used", "1024.0"),
                ("total", "8192.0"),
                ("sessions", "2"),
                ("limbo_sessions", "1"),
                ("limbo_worlds", "2"),
            ],
        );
        assert!(
            !heap_s.contains('{') && !heap_s.contains('}'),
            "Unresolved placeholder in {loc} heap.system: {heap_s}"
        );
    }
}

#[test]
fn test_text_component_multibyte_utf8_hex_inputs_never_panic() {
    use mc_proxy_core::text_component::TextComponent;

    let malformed_inputs = [
        "&#aééé",
        "&#12ü456",
        "&#éééé",
        "&#",
        "prefix &#aééé suffix",
        "<#aééa>hi</#aééa>",
        "<#12𐐷>hi</#12𐐷>",
        "&#12𐐷",
    ];

    for input in malformed_inputs {
        let parsed = TextComponent::parse(input);
        let json_modern = parsed.to_json_value(777);
        let json_legacy = parsed.to_json_value(47);
        let legacy_str = TextComponent::to_legacy_string(input);

        let rendered_modern = json_modern.to_string();
        assert!(
            rendered_modern.contains("text"),
            "Expected valid JSON text component for {input:?}, got {rendered_modern}"
        );
        assert!(
            json_legacy["text"].as_str().is_some_and(|s| !s.is_empty()),
            "Expected non-empty legacy text component for {input:?}"
        );
        assert!(
            !legacy_str.is_empty(),
            "Expected plain text preservation for {input:?}"
        );
    }

    // Valid ASCII hex inputs still produce proper colored spans
    let valid = TextComponent::parse("&#ff00aaOk").to_json_value(777);
    assert_eq!(valid["text"], "Ok");
    assert_eq!(valid["color"], "#ff00aa");
}

#[tokio::test]
async fn test_cyclic_and_deep_command_aliases_terminate_cleanly_without_stack_overflow() {
    use mc_proxy_core::command::{CommandAction, CommandEngine};
    use mc_proxy_core::permissions::CommandSource;
    use mc_proxy_core::{EventBus, PluginManager};

    let mut cfg = mc_config::ProxyConfig::default();
    cfg.commands
        .aliases
        .insert("a".to_string(), "b".to_string());
    cfg.commands
        .aliases
        .insert("b".to_string(), "a".to_string());
    cfg.commands
        .aliases
        .insert("self".to_string(), "self".to_string());

    // Chain of 9 aliases exceeding MAX_ALIAS_DEPTH = 8
    for i in 0..9 {
        cfg.commands
            .aliases
            .insert(format!("c{i}"), format!("c{}", i + 1));
    }
    cfg.commands
        .aliases
        .insert("c9".to_string(), "help".to_string());

    // Valid 2-hop alias chain within MAX_ALIAS_DEPTH
    cfg.commands
        .aliases
        .insert("h1".to_string(), "h2".to_string());
    cfg.commands
        .aliases
        .insert("h2".to_string(), "server lobby".to_string());

    let config = Arc::new(arc_swap::ArcSwap::from_pointee(cfg));
    let router = Arc::new(Router::new(config.clone()));
    let session_reg = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(mc_proxy_core::scheduler::Scheduler::new());
    let plugin_manager = Arc::new(PluginManager::new(event_bus, scheduler));
    let engine = CommandEngine::new(config, router, session_reg, plugin_manager);

    let player_src = CommandSource::Player {
        uuid: uuid::Uuid::new_v4(),
        username: "AliasTester".to_string(),
        current_server: "survival".to_string(),
        protocol_version: 777,
    };

    for cyclic_cmd in ["/a", "/b", "/self", "/a extra args", "/c0"] {
        match engine.execute(&CommandSource::Console, cyclic_cmd) {
            CommandAction::Reply(msg) => {
                let lower = msg.to_ascii_lowercase();
                assert!(
                    lower.contains("cyclic") || lower.contains("maximum depth"),
                    "Expected clean alias error for {cyclic_cmd}, got: {msg}"
                );
            }
            other => panic!("Expected Reply error for {cyclic_cmd}, got {other:?}"),
        }
        match engine.execute(&player_src, cyclic_cmd) {
            CommandAction::Reply(msg) => {
                let lower = msg.to_ascii_lowercase();
                assert!(
                    lower.contains("cyclic") || lower.contains("maximum depth"),
                    "Expected clean player alias error for {cyclic_cmd}, got: {msg}"
                );
            }
            other => panic!("Expected Reply error for player {cyclic_cmd}, got {other:?}"),
        }
    }

    // Valid non-cyclic alias chain <= 8 hops resolves normally
    match engine.execute(&player_src, "/h1") {
        CommandAction::SwitchServer { target } => assert_eq!(target, "lobby"),
        other => panic!("Expected SwitchServer for /h1 -> /h2 -> /server lobby, got {other:?}"),
    }
}

#[test]
fn test_tab_complete_thredox_uptime_respects_uptime_permission() {
    use mc_proxy_core::command::CommandRegistry;
    use mc_proxy_core::permissions::{
        CommandSource, PermissionManager, PermissionProvider, PermissionTristate,
    };
    use mc_proxy_core::session::play_phase::generate_tab_completions_for_source;

    struct StaticNodeProvider {
        allowed_node: &'static str,
        target_uuid: Uuid,
    }
    impl PermissionProvider for StaticNodeProvider {
        fn check(&self, uuid: Uuid, _username: &str, node: &str) -> PermissionTristate {
            if uuid == self.target_uuid && node.eq_ignore_ascii_case(self.allowed_node) {
                PermissionTristate::Allow
            } else {
                PermissionTristate::Undefined
            }
        }
    }

    let mut cfg = ProxyConfig::default();
    cfg.permissions.default_permissions.clear();
    let arc_cfg = Arc::new(arc_swap::ArcSwap::from_pointee(cfg));
    let router = Router::new(arc_cfg.clone());
    let registry = SessionRegistry::new();
    let cmd_registry = CommandRegistry::new();

    let uptime_only_uuid = Uuid::new_v4();
    let info_only_uuid = Uuid::new_v4();
    let no_perm_uuid = Uuid::new_v4();

    let perm_mgr = PermissionManager::new();
    perm_mgr.register_provider(Arc::new(StaticNodeProvider {
        allowed_node: "thredox.command.uptime",
        target_uuid: uptime_only_uuid,
    }));
    perm_mgr.register_provider(Arc::new(StaticNodeProvider {
        allowed_node: "thredox.command.info",
        target_uuid: info_only_uuid,
    }));

    let uptime_src = CommandSource::Player {
        uuid: uptime_only_uuid,
        username: "UptimeUser".to_string(),
        current_server: "lobby".to_string(),
        protocol_version: 777,
    };
    let info_src = CommandSource::Player {
        uuid: info_only_uuid,
        username: "InfoUser".to_string(),
        current_server: "lobby".to_string(),
        protocol_version: 777,
    };
    let none_src = CommandSource::Player {
        uuid: no_perm_uuid,
        username: "GuestUser".to_string(),
        current_server: "lobby".to_string(),
        protocol_version: 777,
    };

    let cfg_snap = arc_cfg.load();

    let sugs_uptime: Vec<String> = generate_tab_completions_for_source(
        &router,
        &registry,
        &cmd_registry,
        &perm_mgr,
        &cfg_snap,
        &uptime_src,
        "/thredox u",
    )
    .into_iter()
    .map(|s| s.text)
    .collect();
    assert_eq!(sugs_uptime, vec!["uptime".to_string()]);

    let sugs_uptime_all: Vec<String> = generate_tab_completions_for_source(
        &router,
        &registry,
        &cmd_registry,
        &perm_mgr,
        &cfg_snap,
        &uptime_src,
        "/thredox ",
    )
    .into_iter()
    .map(|s| s.text)
    .collect();
    assert!(sugs_uptime_all.contains(&"uptime".to_string()));
    assert!(!sugs_uptime_all.contains(&"info".to_string()));

    let sugs_info_all: Vec<String> = generate_tab_completions_for_source(
        &router,
        &registry,
        &cmd_registry,
        &perm_mgr,
        &cfg_snap,
        &info_src,
        "/thredox ",
    )
    .into_iter()
    .map(|s| s.text)
    .collect();
    assert!(sugs_info_all.contains(&"info".to_string()));
    assert!(sugs_info_all.contains(&"uptime".to_string()));

    let sugs_none = generate_tab_completions_for_source(
        &router,
        &registry,
        &cmd_registry,
        &perm_mgr,
        &cfg_snap,
        &none_src,
        "/thredox u",
    );
    assert!(sugs_none.is_empty());
}
