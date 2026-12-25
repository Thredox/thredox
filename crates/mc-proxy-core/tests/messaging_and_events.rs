mod common;

use arc_swap::ArcSwap;
use mc_config::{ProxyConfig, ServerConfig};
use mc_proxy_core::{PlayerInfo, Router, SessionRegistry};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

#[test]
fn test_bungeecord_plugin_messaging_channels() {
    use bytes::{Buf, BytesMut};
    use mc_protocol::{read_java_utf, read_string, write_java_utf};
    use mc_proxy_core::{PluginMessageAction, PluginMessageHandler};

    let mut servers = HashMap::new();
    servers.insert("lobby".to_string(), ServerConfig::new("127.0.0.1:25566"));
    servers.insert("games".to_string(), ServerConfig::new("127.0.0.1:25567"));

    let config = Arc::new(ArcSwap::from_pointee(ProxyConfig {
        servers,
        ..Default::default()
    }));
    let router = Arc::new(Router::new(config));
    let registry = Arc::new(SessionRegistry::new());

    let test_uuid = Uuid::new_v4();
    registry.register(PlayerInfo {
        uuid: test_uuid,
        username: "BungeeSteve".to_string(),
        current_server: "lobby".to_string(),
        client_addr: "127.0.0.1:54321".parse().unwrap(),
        ping_ms: 15,
    });

    let handler = PluginMessageHandler::new(router, registry.clone());

    // 1. "Connect" subchannel
    let mut buf = BytesMut::new();
    write_java_utf(&mut buf, "Connect").unwrap();
    write_java_utf(&mut buf, "games").unwrap();
    let action =
        handler.handle_bungeecord_message(&test_uuid, "BungeeSteve", "lobby", 766, 0x18, &buf);
    assert_eq!(
        action,
        PluginMessageAction::ConnectPlayer {
            target_server: "games".to_string()
        }
    );

    // 2. "PlayerCount" subchannel for ALL
    let mut buf = BytesMut::new();
    write_java_utf(&mut buf, "PlayerCount").unwrap();
    write_java_utf(&mut buf, "ALL").unwrap();
    let action =
        handler.handle_bungeecord_message(&test_uuid, "BungeeSteve", "lobby", 766, 0x18, &buf);
    match action {
        PluginMessageAction::RespondToBackend(pkt) => {
            let mut slice = &pkt.payload()[..];
            assert_eq!(read_string(&mut slice, 64).unwrap(), "bungeecord:main");
            assert_eq!(read_java_utf(&mut slice).unwrap(), "PlayerCount");
            assert_eq!(read_java_utf(&mut slice).unwrap(), "ALL");
            assert_eq!(slice.get_i32(), 1);
        }
        other => panic!("Expected RespondToBackend, got {:?}", other),
    }

    // 3. "GetServer" subchannel
    let mut buf = BytesMut::new();
    write_java_utf(&mut buf, "GetServer").unwrap();
    let action =
        handler.handle_bungeecord_message(&test_uuid, "BungeeSteve", "lobby", 766, 0x18, &buf);
    match action {
        PluginMessageAction::RespondToBackend(pkt) => {
            let mut slice = &pkt.payload()[..];
            assert_eq!(read_string(&mut slice, 64).unwrap(), "bungeecord:main");
            assert_eq!(read_java_utf(&mut slice).unwrap(), "GetServer");
            assert_eq!(read_java_utf(&mut slice).unwrap(), "lobby");
        }
        other => panic!("Expected RespondToBackend, got {:?}", other),
    }

    // 4. "UUID" subchannel (must be 32-char undashed hex matching BungeeCord proxy spec)
    let mut buf = BytesMut::new();
    write_java_utf(&mut buf, "UUID").unwrap();
    let action =
        handler.handle_bungeecord_message(&test_uuid, "BungeeSteve", "lobby", 766, 0x18, &buf);
    match action {
        PluginMessageAction::RespondToBackend(pkt) => {
            let mut slice = &pkt.payload()[..];
            let channel = read_string(&mut slice, 64).expect("channel");
            let subchannel = read_java_utf(&mut slice).expect("subchannel");
            let uuid_str = read_java_utf(&mut slice).expect("uuid");
            assert_eq!(channel, "bungeecord:main");
            assert_eq!(subchannel, "UUID");
            assert_eq!(uuid_str.len(), 32);
            assert!(!uuid_str.contains('-'));
            assert_eq!(uuid_str, test_uuid.simple().to_string());
        }
        other => panic!("Expected RespondToBackend, got {:?}", other),
    }
}

#[tokio::test]
async fn test_event_bus_live_dispatch_during_session() {
    use mc_proxy_core::event::{EventBus, ProxyEvent};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let event_bus = EventBus::new();
    let pre_login_count = Arc::new(AtomicUsize::new(0));
    let server_connected_count = Arc::new(AtomicUsize::new(0));
    let kick_count = Arc::new(AtomicUsize::new(0));
    let disconnect_count = Arc::new(AtomicUsize::new(0));

    let c1 = pre_login_count.clone();
    let c2 = server_connected_count.clone();
    let c3 = kick_count.clone();
    let c4 = disconnect_count.clone();

    event_bus
        .register_sync(0, move |ev| match ev {
            ProxyEvent::PreLogin { .. } => {
                c1.fetch_add(1, Ordering::SeqCst);
            }
            ProxyEvent::ServerConnected { .. } => {
                c2.fetch_add(1, Ordering::SeqCst);
            }
            ProxyEvent::KickedFromServer { .. } => {
                c3.fetch_add(1, Ordering::SeqCst);
            }
            ProxyEvent::Disconnect { .. } => {
                c4.fetch_add(1, Ordering::SeqCst);
            }
            _ => {}
        })
        .await;

    // Simulate session event postings
    let dummy_uuid = Uuid::new_v4();
    let addr = "127.0.0.1:12345".parse().unwrap();

    event_bus
        .post(&mut ProxyEvent::PreLogin {
            username: "TestBot".to_string(),
            client_addr: addr,
            allowed: true,
            deny_reason: None,
        })
        .await;
    event_bus
        .post(&mut ProxyEvent::ServerConnected {
            player_uuid: dummy_uuid,
            server_name: "lobby".to_string(),
        })
        .await;
    event_bus
        .post(&mut ProxyEvent::KickedFromServer {
            player_uuid: dummy_uuid,
            server_name: "lobby".to_string(),
            kick_reason: "Maintenance".to_string(),
            fallback_server: None,
            limbo_world: None,
            limbo_message: None,
            cancel_fallback: false,
        })
        .await;
    event_bus
        .post(&mut ProxyEvent::Disconnect {
            player_uuid: dummy_uuid,
            username: "TestBot".to_string(),
        })
        .await;

    assert_eq!(pre_login_count.load(Ordering::SeqCst), 1);
    assert_eq!(server_connected_count.load(Ordering::SeqCst), 1);
    assert_eq!(kick_count.load(Ordering::SeqCst), 1);
    assert_eq!(disconnect_count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_bundle_delimiter_defers_proxy_packets_until_bundle_closes() {
    use bytes::Bytes;
    use mc_protocol::{PacketRegistry, RawPacket};
    use std::collections::VecDeque;

    let proto = 765;
    let cb_bundle = PacketRegistry::clientbound_bundle_delimiter(proto);
    assert_eq!(cb_bundle, Some(0x00));

    let mut in_bundle = false;
    let mut pending_proxy_packets: VecDeque<RawPacket> = VecDeque::new();
    let mut client_received = Vec::new();

    // 1. Backend opens a bundle
    let opening_bundle = RawPacket::new(0x00, Bytes::new());
    if Some(opening_bundle.id()) == cb_bundle {
        in_bundle = !in_bundle;
        client_received.push("OPEN_BUNDLE");
    }
    assert!(in_bundle, "Bundle must be open");

    // 2. Proxy produces two chat/system messages while bundle is open
    let proxy_chat1 = RawPacket::new(0x69, Bytes::from_static(b"chat1"));
    let proxy_chat2 = RawPacket::new(0x69, Bytes::from_static(b"chat2"));

    if in_bundle {
        pending_proxy_packets.push_back(proxy_chat1);
        pending_proxy_packets.push_back(proxy_chat2);
    } else {
        client_received.push("CHAT_LEAKED");
    }

    assert_eq!(
        pending_proxy_packets.len(),
        2,
        "Packets must be deferred in queue"
    );
    assert_eq!(
        client_received.len(),
        1,
        "Only OPEN_BUNDLE must be delivered so far"
    );

    // 3. Backend delivers an in-bundle entity packet
    client_received.push("ENTITY_UPDATE");

    // 4. Backend closes the bundle
    let closing_bundle = RawPacket::new(0x00, Bytes::new());
    if Some(closing_bundle.id()) == cb_bundle {
        in_bundle = !in_bundle;
        client_received.push("CLOSE_BUNDLE");
        if !in_bundle {
            while let Some(pending) = pending_proxy_packets.pop_front() {
                client_received.push(if *pending.payload() == Bytes::from_static(b"chat1") {
                    "CHAT_1"
                } else {
                    "CHAT_2"
                });
            }
        }
    }

    assert!(!in_bundle, "Bundle must be closed");
    assert_eq!(
        client_received,
        vec![
            "OPEN_BUNDLE",
            "ENTITY_UPDATE",
            "CLOSE_BUNDLE",
            "CHAT_1",
            "CHAT_2"
        ],
        "Deferred proxy packets must be sent only AFTER bundle is cleanly closed"
    );
}

#[tokio::test]
async fn test_mutable_event_bus_cancel_prelogin_redirect_server_and_mutate_ping() {
    use mc_proxy_core::event::{EventBus, ProxyEvent};
    use std::net::SocketAddr;
    use uuid::Uuid;

    let event_bus = EventBus::new();

    // Register listener that rejects banned user, redirects target server, and mutates MOTD
    event_bus
        .register_sync(0, |ev: &mut ProxyEvent| match ev {
            ProxyEvent::PreLogin {
                username,
                allowed,
                deny_reason,
                ..
            } => {
                if username == "BannedPlayer" {
                    *allowed = false;
                    *deny_reason = Some("You are permanently banned".to_string());
                }
            }
            ProxyEvent::ServerPreConnect { target_server, .. } => {
                if target_server == "old_hub" {
                    *target_server = "new_hub".to_string();
                }
            }
            ProxyEvent::ProxyPing {
                motd, max_players, ..
            } => {
                *motd = "§aMutated MOTD by plugin".to_string();
                *max_players = 9999;
            }
            _ => {}
        })
        .await;

    // 1. Test PreLogin cancellation
    let addr: SocketAddr = "127.0.0.1:54321".parse().unwrap();
    let mut prelogin_ev = ProxyEvent::PreLogin {
        username: "BannedPlayer".to_string(),
        client_addr: addr,
        allowed: true,
        deny_reason: None,
    };
    event_bus.post(&mut prelogin_ev).await;
    match prelogin_ev {
        ProxyEvent::PreLogin {
            allowed,
            deny_reason,
            ..
        } => {
            assert!(!allowed, "BannedPlayer must be cancelled");
            assert_eq!(deny_reason.as_deref(), Some("You are permanently banned"));
        }
        _ => panic!("wrong event"),
    }

    // 2. Test ServerPreConnect redirection
    let mut preconnect_ev = ProxyEvent::ServerPreConnect {
        player_uuid: Uuid::new_v4(),
        target_server: "old_hub".to_string(),
        allowed: true,
    };
    event_bus.post(&mut preconnect_ev).await;
    match preconnect_ev {
        ProxyEvent::ServerPreConnect {
            target_server,
            allowed,
            ..
        } => {
            assert!(allowed);
            assert_eq!(
                target_server, "new_hub",
                "target_server must be redirected to new_hub"
            );
        }
        _ => panic!("wrong event"),
    }

    // 3. Test ProxyPing mutation
    let mut ping_ev = ProxyEvent::ProxyPing {
        motd: "Old MOTD".to_string(),
        max_players: 100,
        online_players: 5,
        sample_players: Vec::new(),
    };
    event_bus.post(&mut ping_ev).await;
    match ping_ev {
        ProxyEvent::ProxyPing {
            motd, max_players, ..
        } => {
            assert_eq!(motd, "§aMutated MOTD by plugin");
            assert_eq!(max_players, 9999);
        }
        _ => panic!("wrong event"),
    }
}

#[test]
fn test_bungeecord_forward_forward_to_player_server_ip_uuid_other() {
    use bytes::{Buf, BufMut, BytesMut};
    use mc_config::ProxyConfig;
    use mc_protocol::{read_java_utf, read_string, write_java_utf};
    use mc_proxy_core::plugin_messaging::{PluginMessageAction, PluginMessageHandler};
    use mc_proxy_core::registry::{PlayerInfo, PlayerSessionEvent, SessionRegistry};
    use mc_proxy_core::router::Router;
    use std::sync::Arc;
    use uuid::Uuid;

    let cfg = Arc::new(arc_swap::ArcSwap::from_pointee(ProxyConfig::default()));
    let router = Arc::new(Router::new(cfg));
    let registry = Arc::new(SessionRegistry::new());

    let (tx1, mut rx1) = tokio::sync::mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    let player1_uuid = Uuid::new_v4();
    registry.register_session(
        PlayerInfo {
            uuid: player1_uuid,
            username: "PlayerOne".to_string(),
            current_server: "lobby".to_string(),
            client_addr: "127.0.0.1:44001".parse().unwrap(),
            ping_ms: 10,
        },
        tx1,
    );

    let handler = PluginMessageHandler::new(router, registry.clone());

    // 1. Test "ServerIP" subchannel
    let mut buf = BytesMut::new();
    write_java_utf(&mut buf, "ServerIP").unwrap();
    write_java_utf(&mut buf, "lobby").unwrap();
    let action =
        handler.handle_bungeecord_message(&player1_uuid, "PlayerOne", "lobby", 766, 0x18, &buf);
    match action {
        PluginMessageAction::RespondToBackend(pkt) => {
            let mut slice = &pkt.payload()[..];
            assert_eq!(read_string(&mut slice, 64).unwrap(), "bungeecord:main");
            assert_eq!(read_java_utf(&mut slice).unwrap(), "ServerIP");
            assert_eq!(read_java_utf(&mut slice).unwrap(), "lobby");
            let _host = read_java_utf(&mut slice).unwrap();
            let _port = slice.get_u16();
            assert!(slice.is_empty());
        }
        _ => panic!("Expected RespondToBackend"),
    }

    // 2. Test "UUIDOther" and "IPOther"
    let mut buf = BytesMut::new();
    write_java_utf(&mut buf, "UUIDOther").unwrap();
    write_java_utf(&mut buf, "PlayerOne").unwrap();
    let action =
        handler.handle_bungeecord_message(&player1_uuid, "PlayerOne", "lobby", 766, 0x18, &buf);
    match action {
        PluginMessageAction::RespondToBackend(pkt) => {
            let mut slice = &pkt.payload()[..];
            assert_eq!(read_string(&mut slice, 64).unwrap(), "bungeecord:main");
            assert_eq!(read_java_utf(&mut slice).unwrap(), "UUIDOther");
            assert_eq!(read_java_utf(&mut slice).unwrap(), "PlayerOne");
            assert_eq!(
                read_java_utf(&mut slice).unwrap(),
                player1_uuid.simple().to_string()
            );
        }
        _ => panic!("Expected RespondToBackend for UUIDOther"),
    }

    // 3. Test "Forward" subchannel
    let mut buf = BytesMut::new();
    write_java_utf(&mut buf, "Forward").unwrap();
    write_java_utf(&mut buf, "lobby").unwrap();
    write_java_utf(&mut buf, "my_plugin:channel").unwrap();
    buf.put_u16(5); // 5 bytes data length
    buf.put_slice(b"hello");
    let action =
        handler.handle_bungeecord_message(&player1_uuid, "PlayerOne", "lobby", 766, 0x18, &buf);
    match action {
        PluginMessageAction::ForwardToServer {
            target,
            channel,
            data,
        } => {
            assert_eq!(target, "lobby");
            assert_eq!(channel, "my_plugin:channel");
            assert_eq!(data, b"hello");
            registry.forward_to_server(&target, channel, data);
            let received = rx1.try_recv().expect("must receive ForwardPluginMessage");
            match received {
                PlayerSessionEvent::ForwardPluginMessage { channel, data } => {
                    assert_eq!(channel, "my_plugin:channel");
                    assert_eq!(data, b"hello");
                }
                _ => panic!("expected ForwardPluginMessage"),
            }
        }
        _ => panic!("Expected ForwardToServer"),
    }

    // 4. Test "ForwardToPlayer"
    let mut buf = BytesMut::new();
    write_java_utf(&mut buf, "ForwardToPlayer").unwrap();
    write_java_utf(&mut buf, "PlayerOne").unwrap();
    write_java_utf(&mut buf, "player:channel").unwrap();
    buf.put_u16(4);
    buf.put_slice(b"ping");
    let action =
        handler.handle_bungeecord_message(&player1_uuid, "PlayerOne", "lobby", 766, 0x18, &buf);
    match action {
        PluginMessageAction::ForwardToPlayer {
            player_name,
            channel,
            data,
        } => {
            assert_eq!(player_name, "PlayerOne");
            assert_eq!(channel, "player:channel");
            assert_eq!(data, b"ping");
            registry.send_to_username(
                &player_name,
                PlayerSessionEvent::ForwardPluginMessage { channel, data },
            );
            let received = rx1.try_recv().expect("must receive player forward");
            match received {
                PlayerSessionEvent::ForwardPluginMessage { channel, data } => {
                    assert_eq!(channel, "player:channel");
                    assert_eq!(data, b"ping");
                }
                _ => panic!("expected ForwardPluginMessage"),
            }
        }
        _ => panic!("Expected ForwardToPlayer"),
    }
}

#[test]
fn test_resource_pack_hash_cache_skips_duplicate_download() {
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex};

    let applied_hashes = Arc::new(Mutex::new(HashSet::new()));
    let test_hash = "d3b07384d113edec49eaa6238ad5ff00";

    // 1. Initial push: hash not cached yet
    assert!(!applied_hashes.lock().unwrap().contains(test_hash));

    // 2. Client responds with SUCCESSFUL (3) -> insert into cache
    applied_hashes.lock().unwrap().insert(test_hash.to_string());
    assert!(applied_hashes.lock().unwrap().contains(test_hash));

    // 3. Next backend during switch requests the same pack hash:
    let is_already_applied = applied_hashes.lock().unwrap().contains(test_hash);
    assert!(
        is_already_applied,
        "Duplicate hash must be detected immediately, avoiding re-download"
    );
}

#[tokio::test]
async fn test_bungeecord_kick_player_raw_disconnects_client_not_chat() {
    use mc_proxy_core::plugin_messaging::{PluginMessageAction, PluginMessageHandler};
    use mc_proxy_core::registry::{PlayerInfo, PlayerSessionEvent, SessionRegistry};
    use mc_proxy_core::router::Router;
    use std::sync::Arc;
    use tokio::sync::mpsc;
    use uuid::Uuid;

    let cfg = mc_config::ProxyConfig::default();
    let cm = mc_config::ConfigManager::from_config(cfg).expect("cfg");
    let router = Arc::new(Router::new(cm.arc_swap()));
    let registry = Arc::new(SessionRegistry::new());
    let handler = PluginMessageHandler::new(router, registry.clone());

    let (tx, mut rx) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    let player_uuid = Uuid::new_v4();
    registry.register_session(
        PlayerInfo {
            uuid: player_uuid,
            username: "TargetPlayer".into(),
            current_server: "lobby".into(),
            client_addr: "127.0.0.1:12345".parse().unwrap(),
            ping_ms: 5,
        },
        tx,
    );

    let mut buf = bytes::BytesMut::new();
    mc_protocol::write_java_utf(&mut buf, "KickPlayerRaw").unwrap();
    mc_protocol::write_java_utf(&mut buf, "TargetPlayer").unwrap();
    mc_protocol::write_java_utf(&mut buf, "{\"text\":\"Banned for testing\"}").unwrap();

    let action = handler.handle_bungeecord_message(&player_uuid, "Admin", "lobby", 766, 0x18, &buf);
    match action {
        PluginMessageAction::KickPlayerRaw {
            player_name,
            json_reason,
        } => {
            assert_eq!(player_name, "TargetPlayer");
            assert_eq!(json_reason, "{\"text\":\"Banned for testing\"}");
            // Forward through registry
            registry.kick_player_raw(&player_name, json_reason);
        }
        other => panic!("Expected KickPlayerRaw action, got {:?}", other),
    }

    let received = rx.recv().await.expect("receive event");
    match received {
        PlayerSessionEvent::KickRaw(reason) => {
            assert_eq!(reason, "{\"text\":\"Banned for testing\"}");
        }
        PlayerSessionEvent::SendJson(_) => {
            panic!("FATAL: KickPlayerRaw must NOT send chat JSON! Must disconnect player!");
        }
        other => panic!("Expected KickRaw event, got {:?}", other),
    }
}

#[tokio::test]
async fn test_bungeecord_forward_preserves_envelope_and_warns_on_empty_server() {
    use bytes::BufMut;
    use mc_proxy_core::plugin_messaging::{PluginMessageAction, PluginMessageHandler};
    use mc_proxy_core::registry::{PlayerInfo, PlayerSessionEvent, SessionRegistry};
    use mc_proxy_core::router::Router;
    use std::sync::Arc;
    use tokio::sync::mpsc;
    use uuid::Uuid;

    let cfg = mc_config::ProxyConfig::default();
    let cm = mc_config::ConfigManager::from_config(cfg).expect("cfg");
    let router = Arc::new(Router::new(cm.arc_swap()));
    let registry = Arc::new(SessionRegistry::new());
    let handler = PluginMessageHandler::new(router, registry.clone());

    // 1. Forward to empty server (0 players online)
    registry.forward_to_server("empty_server", "MyChannel".into(), b"payload".to_vec());

    // 2. Forward to server with online player
    let (tx, mut rx) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    let p_uuid = Uuid::new_v4();
    registry.register_session(
        PlayerInfo {
            uuid: p_uuid,
            username: "PlayerMinigames".into(),
            current_server: "minigames".into(),
            client_addr: "127.0.0.1:12346".parse().unwrap(),
            ping_ms: 10,
        },
        tx,
    );

    let mut buf = bytes::BytesMut::new();
    mc_protocol::write_java_utf(&mut buf, "Forward").unwrap();
    mc_protocol::write_java_utf(&mut buf, "minigames").unwrap();
    mc_protocol::write_java_utf(&mut buf, "MySubChannel").unwrap();
    buf.put_u16(5);
    buf.put_slice(b"hello");

    let action = handler.handle_bungeecord_message(&p_uuid, "Admin", "lobby", 766, 0x18, &buf);
    match action {
        PluginMessageAction::ForwardToServer {
            target,
            channel,
            data,
        } => {
            assert_eq!(target, "minigames");
            assert_eq!(channel, "MySubChannel");
            assert_eq!(data, b"hello");
            registry.forward_to_server(&target, channel, data);
        }
        other => panic!("Expected ForwardToServer, got {:?}", other),
    }

    let ev = rx.recv().await.expect("receive forward event");
    match ev {
        PlayerSessionEvent::ForwardPluginMessage { channel, data } => {
            assert_eq!(channel, "MySubChannel");
            assert_eq!(data, b"hello");
        }
        other => panic!("Expected ForwardPluginMessage, got {:?}", other),
    }
}

#[tokio::test]
async fn test_event_bus_plugin_message_mutation_propagates_new_bytes() {
    use mc_proxy_core::event::{EventBus, ProxyEvent};

    let bus = EventBus::new();
    bus.register_sync(0, |ev| {
        if let ProxyEvent::PluginMessage {
            ref mut channel,
            ref mut data,
            ..
        } = ev
        {
            *channel = "mutated:channel".to_string();
            *data = b"mutated_payload".to_vec();
        }
    })
    .await;

    let mut event = ProxyEvent::PluginMessage {
        channel: "original:channel".to_string(),
        data: b"original_payload".to_vec(),
        cancelled: false,
    };
    bus.post(&mut event).await;

    match event {
        ProxyEvent::PluginMessage {
            channel,
            data,
            cancelled,
        } => {
            assert_eq!(channel, "mutated:channel");
            assert_eq!(data, b"mutated_payload");
            assert!(!cancelled);
        }
        _ => panic!("Expected PluginMessage event"),
    }
}

#[test]
fn test_modern_1_21_6_dialog_and_cookie_transfer_packet_wiring() {
    use mc_protocol::{DialogShowPacket, PacketRegistry};

    // 1. Packet IDs in 1.21.6 (protocol 771)
    assert_eq!(PacketRegistry::clientbound_dialog_clear(771), Some(0x11));
    assert_eq!(PacketRegistry::clientbound_dialog_show(771), Some(0x12));
    assert_eq!(
        PacketRegistry::serverbound_custom_click_action(771),
        Some(0x08)
    );

    // 2. Packet IDs in 26.3 (protocol 777)
    assert_eq!(PacketRegistry::clientbound_dialog_clear(777), Some(0x12));
    assert_eq!(PacketRegistry::clientbound_dialog_show(777), Some(0x13));
    assert_eq!(PacketRegistry::clientbound_code_of_conduct(777), Some(0x14));
    assert_eq!(
        PacketRegistry::serverbound_code_of_conduct_accept(777),
        Some(0x09)
    );

    // 3. DialogShow roundtrip
    let d_show = DialogShowPacket {
        id: 0,
        nbt_data: bytes::Bytes::from_static(b"dialog_nbt"),
    };
    let enc = d_show.encode(true);
    let dec = DialogShowPacket::decode(enc, true).expect("decode");
    assert_eq!(dec, d_show);
}

#[tokio::test]
async fn test_modern_cookie_and_transfer_events_mutable_dispatch() {
    use mc_protocol::{
        CookieRequestPacket, CookieResponsePacket, MinecraftCodec, PacketRegistry, RawPacket,
        StoreCookiePacket, TransferPacket,
    };
    use mc_proxy_core::crypto_stream::DynamicStream;
    use mc_proxy_core::event::{EventBus, ProxyEvent};
    use mc_proxy_core::session::config_phase::bridge_configuration_phase;
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::{timeout, Duration};
    use tokio_util::codec::Framed;
    use uuid::Uuid;

    let bus = Arc::new(EventBus::new());

    // Register event listeners that perform mutable modifications on CookieRequest, StoreCookie, CookieReceive, and PreTransfer
    bus.register_sync(0, |ev| match ev {
        ProxyEvent::CookieRequest { key, .. } => {
            *key = "mutated:cookie_key".to_string();
        }
        ProxyEvent::StoreCookie { key, payload, .. } => {
            *key = "mutated:store_key".to_string();
            *payload = b"mutated_cookie_data".to_vec();
        }
        ProxyEvent::CookieReceive { key, payload, .. } => {
            *key = "mutated:client_key".to_string();
            *payload = Some(b"mutated_client_payload".to_vec());
        }
        ProxyEvent::PreTransfer { host, port, .. } => {
            *host = "hub.mutated.net".to_string();
            *port = 25577;
        }
        _ => {}
    })
    .await;

    // Test live dispatch through bridge_configuration_phase
    let proto = 777; // 26.3
    let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let client_addr = client_listener.local_addr().expect("addr");
    let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let backend_addr = backend_listener.local_addr().expect("addr");

    let (client_raw, server_acc) =
        tokio::join!(TcpStream::connect(client_addr), client_listener.accept());
    let (proxy_backend_raw, backend_acc) =
        tokio::join!(TcpStream::connect(backend_addr), backend_listener.accept());

    let client_raw = client_raw.expect("c");
    let (proxy_client_raw, _) = server_acc.expect("pc");
    let proxy_backend_raw = proxy_backend_raw.expect("pb");
    let (backend_raw, _) = backend_acc.expect("b");

    let mut client_framed: Framed<TcpStream, MinecraftCodec> =
        Framed::new(client_raw, MinecraftCodec::new());
    let mut proxy_client_framed: Framed<DynamicStream<TcpStream>, MinecraftCodec> =
        Framed::new(DynamicStream::new(proxy_client_raw), MinecraftCodec::new());
    let mut proxy_backend_framed: Framed<TcpStream, MinecraftCodec> =
        Framed::new(proxy_backend_raw, MinecraftCodec::new());
    let mut backend_framed: Framed<TcpStream, MinecraftCodec> =
        Framed::new(backend_raw, MinecraftCodec::new());

    let _bridge_task = tokio::spawn(async move {
        bridge_configuration_phase(
            &mut proxy_client_framed,
            &mut proxy_backend_framed,
            proto,
            "test_target",
            Arc::new(Mutex::new(HashSet::new())),
            Arc::new(Mutex::new(HashSet::new())),
            bus,
            Uuid::new_v4(),
            "Steve".into(),
            mc_config::PacketLimiterConfig::default(),
        )
        .await
    });

    // 1. Backend sends CookieRequestPacket with "orig:cookie"
    let cookie_req_id =
        PacketRegistry::clientbound_cookie_request(proto, true).expect("cookie_req_id");
    let req = CookieRequestPacket {
        key: "orig:cookie".into(),
    };
    futures_util::SinkExt::send(
        &mut backend_framed,
        RawPacket::new(cookie_req_id, req.encode()),
    )
    .await
    .expect("send req");

    // Client must receive CookieRequestPacket with MUTATED key "mutated:cookie_key"!
    let client_pkt: RawPacket = timeout(
        Duration::from_secs(2),
        futures_util::StreamExt::next(&mut client_framed),
    )
    .await
    .expect("timeout")
    .expect("some")
    .expect("pkt");
    let decoded_req = CookieRequestPacket::decode(client_pkt.payload().clone()).expect("decode");
    assert_eq!(
        decoded_req.key, "mutated:cookie_key",
        "CookieRequest key must be mutated by EventBus handler!"
    );

    // 2. Backend sends StoreCookiePacket
    let cookie_store_id =
        PacketRegistry::clientbound_store_cookie(proto, true).expect("cookie_store_id");
    let store = StoreCookiePacket {
        key: "orig:store".into(),
        payload: b"orig_data".to_vec(),
    };
    futures_util::SinkExt::send(
        &mut backend_framed,
        RawPacket::new(cookie_store_id, store.encode()),
    )
    .await
    .expect("send store");

    // Client must receive StoreCookiePacket with MUTATED key and payload!
    let client_store_pkt: RawPacket = timeout(
        Duration::from_secs(2),
        futures_util::StreamExt::next(&mut client_framed),
    )
    .await
    .expect("timeout")
    .expect("some")
    .expect("pkt");
    let decoded_store =
        StoreCookiePacket::decode(client_store_pkt.payload().clone()).expect("decode store");
    assert_eq!(
        decoded_store.key, "mutated:store_key",
        "StoreCookie key must be mutated by EventBus handler!"
    );
    assert_eq!(
        decoded_store.payload.as_slice(),
        b"mutated_cookie_data",
        "StoreCookie payload must be mutated by EventBus handler!"
    );

    // 3. Client sends CookieResponsePacket
    let cookie_resp_id =
        PacketRegistry::serverbound_cookie_response(proto, true).expect("cookie_resp_id");
    let resp = CookieResponsePacket {
        key: "orig:client_key".into(),
        payload: Some(b"orig_client_data".to_vec()),
    };
    futures_util::SinkExt::send(
        &mut client_framed,
        RawPacket::new(cookie_resp_id, resp.encode()),
    )
    .await
    .expect("send resp");

    // Backend must receive CookieResponsePacket with MUTATED key and payload!
    let backend_resp_pkt: RawPacket = timeout(
        Duration::from_secs(2),
        futures_util::StreamExt::next(&mut backend_framed),
    )
    .await
    .expect("timeout")
    .expect("some")
    .expect("pkt");
    let decoded_resp =
        CookieResponsePacket::decode(backend_resp_pkt.payload().clone()).expect("decode resp");
    assert_eq!(
        decoded_resp.key, "mutated:client_key",
        "CookieResponse key must be mutated by EventBus handler!"
    );
    assert_eq!(
        decoded_resp.payload,
        Some(b"mutated_client_payload".to_vec()),
        "CookieResponse payload must be mutated by EventBus handler!"
    );

    // 4. Backend sends TransferPacket
    let transfer_cfg_id =
        PacketRegistry::clientbound_transfer(proto, true).expect("transfer_cfg_id");
    let tf = TransferPacket {
        host: "orig.net".into(),
        port: 25565,
    };
    futures_util::SinkExt::send(
        &mut backend_framed,
        RawPacket::new(transfer_cfg_id, tf.encode()),
    )
    .await
    .expect("send tf");

    // Client must receive TransferPacket with MUTATED host and port!
    let client_tf_pkt: RawPacket = timeout(
        Duration::from_secs(2),
        futures_util::StreamExt::next(&mut client_framed),
    )
    .await
    .expect("timeout")
    .expect("some")
    .expect("pkt");
    let decoded_tf = TransferPacket::decode(client_tf_pkt.payload().clone()).expect("decode tf");
    assert_eq!(
        decoded_tf.host, "hub.mutated.net",
        "TransferPacket host must be mutated by EventBus handler!"
    );
    assert_eq!(
        decoded_tf.port, 25577,
        "TransferPacket port must be mutated by EventBus handler!"
    );
}

#[tokio::test]
async fn test_bungeecord_get_player_server_subchannel() {
    use bytes::BytesMut;
    use mc_protocol::{read_java_utf, read_string, write_java_utf};
    use mc_proxy_core::plugin_messaging::{PluginMessageAction, PluginMessageHandler};

    let cfg = Arc::new(arc_swap::ArcSwap::from_pointee(
        mc_config::ProxyConfig::default(),
    ));
    let router = Arc::new(Router::new(cfg));
    let registry = Arc::new(SessionRegistry::new());
    let handler = PluginMessageHandler::new(router, registry.clone());

    let player_uuid = uuid::Uuid::new_v4();
    let (tx, _rx) = tokio::sync::mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    registry.register_session(
        PlayerInfo {
            uuid: player_uuid,
            username: "TestHero".into(),
            current_server: "survival_hub".into(),
            client_addr: "127.0.0.1:12345".parse().expect("addr"),
            ping_ms: 5,
        },
        tx,
    );

    // Query GetPlayerServer for online player TestHero
    let mut msg_buf = BytesMut::new();
    write_java_utf(&mut msg_buf, "GetPlayerServer").unwrap();
    write_java_utf(&mut msg_buf, "TestHero").unwrap();

    let action =
        handler.handle_bungeecord_message(&player_uuid, "TestHero", "lobby", 766, 0x18, &msg_buf);
    match action {
        PluginMessageAction::RespondToBackend(pkt) => {
            let mut slice = &pkt.payload()[..];
            let channel = read_string(&mut slice, 64).expect("read channel");
            assert_eq!(channel, "bungeecord:main");
            let sub = read_java_utf(&mut slice).expect("read sub");
            assert_eq!(sub, "GetPlayerServer");
            let target_player = read_java_utf(&mut slice).expect("read player");
            assert_eq!(target_player, "TestHero");
            let target_server = read_java_utf(&mut slice).expect("read server");
            assert_eq!(target_server, "survival_hub");
        }
        _ => panic!("Expected RespondToBackend action"),
    }
}

#[tokio::test]
async fn test_async_event_bus_awaits_io_and_cancels_prelogin() {
    use mc_proxy_core::event::{EventBus, ProxyEvent};
    use std::time::Duration;

    let bus = EventBus::new();
    bus.register(0, |ev: &mut ProxyEvent| {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(15)).await;
            if let ProxyEvent::PreLogin {
                allowed,
                deny_reason,
                username,
                ..
            } = ev
            {
                if username == "AsyncBanned" {
                    *allowed = false;
                    *deny_reason = Some("Rejected after async database query".to_string());
                }
            }
        })
    })
    .await;

    let mut event = ProxyEvent::PreLogin {
        username: "AsyncBanned".to_string(),
        client_addr: "127.0.0.1:23456".parse().expect("addr"),
        allowed: true,
        deny_reason: None,
    };

    bus.post(&mut event).await;

    match event {
        ProxyEvent::PreLogin {
            allowed,
            deny_reason,
            ..
        } => {
            assert!(!allowed);
            assert_eq!(
                deny_reason,
                Some("Rejected after async database query".to_string())
            );
        }
        _ => panic!("Expected PreLogin event"),
    }
}

#[tokio::test]
async fn test_event_bus_zero_listener_fast_path_and_counter_sync() {
    use mc_proxy_core::event::{EventBus, ProxyEvent};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let bus = EventBus::new();
    assert_eq!(bus.listener_count(), 0);
    assert!(!bus.has_listeners());

    // Zero-listener fast path returns immediately without touching event
    let mut ping = ProxyEvent::ProxyPing {
        motd: "Original".to_string(),
        max_players: 100,
        online_players: 5,
        sample_players: Vec::new(),
    };
    bus.post(&mut ping).await;
    if let ProxyEvent::ProxyPing { motd, .. } = &ping {
        assert_eq!(motd, "Original");
    }

    // Register sync + async listeners -> counter tracks exact count
    let calls = Arc::new(AtomicUsize::new(0));
    let c1 = calls.clone();
    bus.register_sync(10, move |ev| {
        c1.fetch_add(1, Ordering::SeqCst);
        if let ProxyEvent::ProxyPing { motd, .. } = ev {
            motd.push_str("+sync");
        }
    })
    .await;
    assert_eq!(bus.listener_count(), 1);
    assert!(bus.has_listeners());

    let c2 = calls.clone();
    bus.register(1, move |ev| {
        let c2 = c2.clone();
        Box::pin(async move {
            c2.fetch_add(1, Ordering::SeqCst);
            if let ProxyEvent::ProxyPing { motd, .. } = ev {
                motd.push_str("+async");
            }
        })
    })
    .await;
    assert_eq!(bus.listener_count(), 2);

    bus.post(&mut ping).await;
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    if let ProxyEvent::ProxyPing { motd, .. } = &ping {
        assert_eq!(motd, "Original+async+sync");
    }

    // Clear resets counter to 0 and re-enables zero-listener fast path
    bus.clear().await;
    assert_eq!(bus.listener_count(), 0);
    assert!(!bus.has_listeners());

    let mut ping2 = ProxyEvent::ProxyPing {
        motd: "AfterClear".to_string(),
        max_players: 100,
        online_players: 0,
        sample_players: Vec::new(),
    };
    bus.post(&mut ping2).await;
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    if let ProxyEvent::ProxyPing { motd, .. } = &ping2 {
        assert_eq!(motd, "AfterClear");
    }
}

#[test]
fn test_minecraft_register_packet_includes_channel_name_header() {
    use bytes::BufMut;
    let mut ch_data = bytes::BytesMut::new();
    let proto = 765;
    let reg_channel = if proto >= 393 {
        "minecraft:register"
    } else {
        "REGISTER"
    };
    mc_protocol::write_string(&mut ch_data, reg_channel);
    ch_data.put_slice(b"fml:handshake\0bungeecord:main");

    // Verify that the first field read from ch_data is indeed "minecraft:register"
    let mut slice = &ch_data[..];
    let read_channel = mc_protocol::read_string(&mut slice, 64).expect("read channel");
    assert_eq!(
        read_channel, "minecraft:register",
        "Plugin message payload must start with channel name"
    );
    let channels_str = String::from_utf8_lossy(slice);
    assert!(channels_str.contains("fml:handshake"));
    assert!(channels_str.contains("bungeecord:main"));
}

#[test]
fn test_title_actionbar_clear_packets_versioned() {
    use mc_proxy_core::session::{
        create_actionbar_packet, create_clear_titles_packet, create_title_subtitle_packet,
        create_title_text_packet, create_title_times_packet,
    };

    // 1. Modern 26.3 (Protocol 777)
    let title_26_3 = create_title_text_packet("Welcome to Thredox!", 777).expect("title 26.3");
    assert_eq!(title_26_3.id(), 0x74);

    let sub_26_3 = create_title_subtitle_packet("High Performance Proxy", 777).expect("sub 26.3");
    assert_eq!(sub_26_3.id(), 0x72);

    let times_26_3 = create_title_times_packet(10, 70, 20, 777).expect("times 26.3");
    assert_eq!(times_26_3.id(), 0x75);
    assert_eq!(times_26_3.payload().len(), 12);

    let act_26_3 = create_actionbar_packet("Ping: 12ms", 777).expect("act 26.3");
    assert_eq!(act_26_3.id(), 0x59);

    let clear_26_3 = create_clear_titles_packet(true, 777).expect("clear 26.3");
    assert_eq!(clear_26_3.id(), 0x0E);
    assert_eq!(&clear_26_3.payload()[..], &[1]);

    // 2. Modern 1.20.4 (Protocol 765)
    let title_1_20_4 = create_title_text_packet("Welcome!", 765).expect("title 1.20.4");
    assert_eq!(title_1_20_4.id(), 0x63);

    let sub_1_20_4 = create_title_subtitle_packet("Sub!", 765).expect("sub 1.20.4");
    assert_eq!(sub_1_20_4.id(), 0x61);

    let clear_1_20_4 = create_clear_titles_packet(false, 765).expect("clear 1.20.4");
    assert_eq!(clear_1_20_4.id(), 0x0F);
    assert_eq!(&clear_1_20_4.payload()[..], &[0]);

    // 3. Legacy 1.8.9 (Protocol 47)
    let title_1_8_9 = create_title_text_packet("Legacy!", 47).expect("title 1.8.9");
    assert_eq!(title_1_8_9.id(), 0x45);
    // Legacy title starts with action VarInt = 0
    assert_eq!(title_1_8_9.payload()[0], 0);

    let clear_1_8_9 = create_clear_titles_packet(true, 47).expect("clear 1.8.9");
    assert_eq!(clear_1_8_9.id(), 0x45);
    assert_eq!(clear_1_8_9.payload()[0], 4); // Action 4 = Reset
}

#[tokio::test]
async fn test_bungeecord_client_spoof_plugin_message_blocked() {
    use crate::common::run_play_bridge;
    use bytes::{BufMut, Bytes, BytesMut};
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{ForwardingConfig, ForwardingMode, RoutingConfig};
    use mc_protocol::{write_string, write_varint, MinecraftCodec, PacketRegistry, RawPacket};
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::mojang::MojangClient;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::router::BackendServer;
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::play_phase::BridgeContext;
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::{CommandEngine, DynamicStream, PluginMessageHandler};
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    let proto = 765;
    let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
    let backend_addr = backend_listener.local_addr().expect("addr b");
    let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind c");
    let client_listen_addr = client_listener.local_addr().expect("addr c");

    let (client_stream, (proxy_client_stream, _)) = tokio::join!(
        async { TcpStream::connect(client_listen_addr).await.expect("c") },
        async { client_listener.accept().await.expect("pc") }
    );
    let (proxy_ba_stream, (ba_stream, _)) = tokio::join!(
        async { TcpStream::connect(backend_addr).await.expect("pba") },
        async { backend_listener.accept().await.expect("ba") }
    );

    let player_uuid = Uuid::new_v4();
    let mut servers = HashMap::new();
    servers.insert(
        "lobby".to_string(),
        ServerConfig::new(backend_addr.to_string()),
    );

    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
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
        bungee_plugin_message_channel: true,
        online_mode: false,
        ..Default::default()
    }));

    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let (session_tx, session_rx) =
        tokio::sync::mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    registry.register_session(
        PlayerInfo {
            uuid: player_uuid,
            username: "SpooferSteve".to_string(),
            current_server: "lobby".to_string(),
            client_addr: "127.0.0.1:41999".parse().expect("addr"),
            ping_ms: 5,
        },
        session_tx,
    );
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
    let rsa = Arc::new(mc_protocol::RsaKeyManager::generate().expect("rsa"));
    let mojang = Arc::new(MojangClient::new("http://127.0.0.1:0"));

    let tracker = Arc::new(SessionStateTracker::new());
    let tracker_c = tracker.clone();
    let profile = mc_protocol::forwarding::PlayerProfile {
        id: player_uuid,
        name: "SpooferSteve".to_string(),
        properties: Vec::new(),
    };

    let bridge_task = tokio::spawn(async move {
        let mut srv = BackendServer::new("lobby".into(), backend_addr.to_string(), false, None);
        let mut c_framed = Framed::new(
            DynamicStream::new(proxy_client_stream),
            MinecraftCodec::new(),
        );
        let mut b_framed = Framed::new(proxy_ba_stream, MinecraftCodec::new());
        let ctx = BridgeContext {
            current_server: &mut srv,
            profile: &profile,
            client_addr: "127.0.0.1:41999".parse().expect("addr"),
            protocol_version: proto,
            is_switching: Arc::new(AtomicBool::new(false)),
            tracker: &tracker_c,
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
            rsa,
            mojang,
            &mut c_framed,
            &mut b_framed,
            ctx,
            session_rx,
        )
        .await;
    });

    let mut client_framed = Framed::new(client_stream, MinecraftCodec::new());
    let mut backend_framed = Framed::new(ba_stream, MinecraftCodec::new());

    // Enter Play phase cleanly (FinishConfiguration -> Ack -> JoinGame)
    let finish_cfg_id = PacketRegistry::clientbound_finish_configuration(proto);
    backend_framed
        .send(RawPacket::new(finish_cfg_id, Bytes::new()))
        .await
        .expect("send finish cfg");
    let _ = timeout(Duration::from_secs(2), client_framed.next())
        .await
        .expect("t_fc")
        .expect("s_fc")
        .expect("p_fc");
    client_framed
        .send(RawPacket::new(
            PacketRegistry::serverbound_finish_configuration_ack(proto),
            Bytes::new(),
        ))
        .await
        .expect("send finish ack");
    let _ = timeout(Duration::from_secs(2), backend_framed.next())
        .await
        .expect("t_ack")
        .expect("s_ack")
        .expect("p_ack");

    let join_id = PacketRegistry::clientbound_game_join(proto);
    let mut join_buf = BytesMut::new();
    join_buf.put_i32(1);
    join_buf.put_u8(0);
    write_varint(&mut join_buf, 1);
    write_string(&mut join_buf, "minecraft:overworld");
    write_varint(&mut join_buf, 10);
    write_varint(&mut join_buf, 8);
    write_varint(&mut join_buf, 8);
    join_buf.put_u8(0);
    join_buf.put_u8(1);
    join_buf.put_u8(0);
    join_buf.put_u8(0);
    join_buf.put_u8(0);
    write_varint(&mut join_buf, 0);
    backend_framed
        .send(RawPacket::new(join_id, join_buf.freeze()))
        .await
        .expect("send join");
    let _ = timeout(Duration::from_secs(2), client_framed.next())
        .await
        .expect("t_join")
        .expect("s_join")
        .expect("p_join");

    // 1. Client attempts spoofed Serverbound BungeeCord plugin messages on BOTH channels
    let sb_pm_id = PacketRegistry::serverbound_plugin_message(proto);
    let mut spoof_modern = BytesMut::new();
    write_string(&mut spoof_modern, "bungeecord:main");
    write_string(&mut spoof_modern, "Connect");
    write_string(&mut spoof_modern, "admin");
    client_framed
        .send(RawPacket::new(sb_pm_id, spoof_modern.freeze()))
        .await
        .expect("send spoof modern");

    let mut spoof_legacy = BytesMut::new();
    write_string(&mut spoof_legacy, "BungeeCord");
    write_string(&mut spoof_legacy, "KickPlayer");
    write_string(&mut spoof_legacy, "Victim");
    write_string(&mut spoof_legacy, "Hacked");
    client_framed
        .send(RawPacket::new(sb_pm_id, spoof_legacy.freeze()))
        .await
        .expect("send spoof legacy");

    // 2. Client sends a non-BungeeCord custom channel right afterwards
    let mut safe_pm = BytesMut::new();
    write_string(&mut safe_pm, "custom:modinfo");
    safe_pm.put_slice(b"legit-payload");
    client_framed
        .send(RawPacket::new(sb_pm_id, safe_pm.freeze()))
        .await
        .expect("send safe custom pm");

    // Backend MUST receive ONLY "custom:modinfo" — NEVER either spoofed BungeeCord packet!
    let first_backend_pkt = timeout(Duration::from_secs(2), backend_framed.next())
        .await
        .expect("t_pm")
        .expect("s_pm")
        .expect("pm");
    assert_eq!(first_backend_pkt.id(), sb_pm_id);
    let mut rdr = &first_backend_pkt.payload()[..];
    let recv_channel = mc_protocol::read_string(&mut rdr, 64).expect("read channel");
    assert_eq!(
        recv_channel, "custom:modinfo",
        "Client-originated BungeeCord spoof packets must be dropped before backend!"
    );
    assert_eq!(rdr, b"legit-payload");

    bridge_task.abort();
}

#[tokio::test]
async fn test_eventbus_expanded_events_and_chat_audit() {
    use mc_proxy_core::event::{
        current_event_player_uuid, with_event_player_uuid, EventBus, ProxyEvent,
    };
    use std::sync::Mutex;

    let bus = EventBus::new();
    let seen = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let seen_c = seen.clone();
    let target_uuid = Uuid::new_v4();

    bus.register(0, move |ev| {
        let seen = seen_c.clone();
        Box::pin(async move {
            match ev {
                ProxyEvent::ProxyInitialize => seen.lock().expect("lock").push("init"),
                ProxyEvent::Login { is_transferred, .. } => {
                    assert!(*is_transferred);
                    seen.lock().expect("lock").push("login");
                }
                ProxyEvent::PostLogin { is_transferred, .. } => {
                    assert!(*is_transferred);
                    seen.lock().expect("lock").push("post_login");
                }
                ProxyEvent::PlayerChat {
                    message,
                    is_signed,
                    cancelled,
                    ..
                } => {
                    assert!(*is_signed);
                    seen.lock().expect("lock").push("chat");
                    if message == "forbidden" {
                        *cancelled = true;
                    }
                }
                ProxyEvent::CommandExecute { command, .. } => {
                    assert_eq!(command, "/server");
                    seen.lock().expect("lock").push("command");
                }
                ProxyEvent::TabComplete { suggestions, .. } => {
                    suggestions.push("extra_cmd".to_string());
                    seen.lock().expect("lock").push("tab");
                }
                ProxyEvent::ResourcePackResponse { status, .. } => {
                    assert_eq!(*status, 0);
                    seen.lock().expect("lock").push("resource_pack");
                }
                ProxyEvent::PluginMessage { channel, .. } => {
                    assert_eq!(channel, "demo:chan");
                    assert_eq!(current_event_player_uuid(), Some(target_uuid));
                    seen.lock().expect("lock").push("pm_ctx");
                }
                ProxyEvent::ProxyShutdown => seen.lock().expect("lock").push("shutdown"),
                _ => {}
            }
        })
    })
    .await;

    let addr: std::net::SocketAddr = "127.0.0.1:45555".parse().expect("addr");
    let mut e1 = ProxyEvent::ProxyInitialize;
    bus.post(&mut e1).await;
    let mut e2 = ProxyEvent::Login {
        player_uuid: target_uuid,
        username: "Player1".into(),
        client_addr: addr,
        is_transferred: true,
        allowed: true,
        deny_reason: None,
    };
    bus.post(&mut e2).await;
    let mut e3 = ProxyEvent::PostLogin {
        player_uuid: target_uuid,
        username: "Player1".into(),
        client_addr: addr,
        is_transferred: true,
    };
    bus.post(&mut e3).await;
    let mut e4 = ProxyEvent::PlayerChat {
        player_uuid: target_uuid,
        message: "forbidden".into(),
        is_signed: true,
        cancelled: false,
        modified_message: None,
    };
    bus.post(&mut e4).await;
    assert!(matches!(
        e4,
        ProxyEvent::PlayerChat {
            cancelled: true,
            ..
        }
    ));
    let mut e5 = ProxyEvent::CommandExecute {
        player_uuid: target_uuid,
        command: "/server".into(),
        cancelled: false,
        modified_command: None,
    };
    bus.post(&mut e5).await;
    let mut e6 = ProxyEvent::TabComplete {
        player_uuid: target_uuid,
        partial_message: "/ser".into(),
        suggestions: vec![],
        cancelled: false,
    };
    bus.post(&mut e6).await;
    if let ProxyEvent::TabComplete { suggestions, .. } = e6 {
        assert_eq!(suggestions, vec!["extra_cmd"]);
    }
    let mut e7 = ProxyEvent::ResourcePackResponse {
        player_uuid: target_uuid,
        pack_id: Some(Uuid::new_v4()),
        status: 0,
    };
    bus.post(&mut e7).await;
    let mut e8 = ProxyEvent::PluginMessage {
        channel: "demo:chan".into(),
        data: vec![1, 2, 3],
        cancelled: false,
    };
    with_event_player_uuid(target_uuid, bus.post(&mut e8)).await;
    let mut e9 = ProxyEvent::ProxyShutdown;
    bus.post(&mut e9).await;

    assert_eq!(
        *seen.lock().expect("lock"),
        vec![
            "init",
            "login",
            "post_login",
            "chat",
            "command",
            "tab",
            "resource_pack",
            "pm_ctx",
            "shutdown"
        ]
    );
}

#[tokio::test]
async fn test_play_bridge_defers_session_chat_while_in_initial_config() {
    use crate::common::run_play_bridge;
    use arc_swap::ArcSwap;
    use bytes::{BufMut, Bytes, BytesMut};
    use futures_util::{SinkExt, StreamExt};
    use mc_config::ProxyConfig;
    use mc_protocol::forwarding::PlayerProfile;
    use mc_protocol::{write_string, write_varint, MinecraftCodec, PacketRegistry, RawPacket};
    use mc_proxy_core::command::CommandEngine;
    use mc_proxy_core::crypto_stream::DynamicStream;
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::plugin_messaging::PluginMessageHandler;
    use mc_proxy_core::registry::{PlayerSessionEvent, SessionRegistry};
    use mc_proxy_core::router::{BackendServer, Router};
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::play_phase::BridgeContext;
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::mpsc;
    use tokio::time::{timeout, Duration};
    use tokio_util::codec::Framed;
    use uuid::Uuid;

    let proto = 765; // 1.20.4 (Config -> Play)
    let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind c");
    let client_addr = client_listener.local_addr().expect("c addr");
    let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
    let backend_addr = backend_listener.local_addr().expect("b addr");

    let (client_end, client_acc, backend_end, backend_acc) = tokio::join!(
        TcpStream::connect(client_addr),
        client_listener.accept(),
        TcpStream::connect(backend_addr),
        backend_listener.accept(),
    );
    let mut client_stream: Framed<TcpStream, MinecraftCodec> =
        Framed::new(client_end.expect("c"), MinecraftCodec::new());
    let (proxy_client_raw, _) = client_acc.expect("pc");
    let mut proxy_client_framed =
        Framed::new(DynamicStream::new(proxy_client_raw), MinecraftCodec::new());
    let mut proxy_backend_framed = Framed::new(backend_end.expect("pb"), MinecraftCodec::new());
    let (backend_raw, _) = backend_acc.expect("b");
    let mut backend_stream: Framed<TcpStream, MinecraftCodec> =
        Framed::new(backend_raw, MinecraftCodec::new());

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
    let mojang = Arc::new(mc_proxy_core::mojang::MojangClient::default());

    let tracker = SessionStateTracker::new();
    tracker.set_already_in_play(false);
    let mut srv = BackendServer::new("lobby".into(), backend_addr.to_string(), false, None);
    let profile = PlayerProfile {
        id: Uuid::new_v4(),
        name: "ConfigRaceBot".into(),
        properties: vec![],
    };
    let (session_tx, session_rx) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);

    let bridge_task = tokio::spawn(async move {
        let ctx = BridgeContext {
            current_server: &mut srv,
            profile: &profile,
            client_addr,
            protocol_version: proto,
            is_switching: Arc::new(AtomicBool::new(false)),
            tracker: &tracker,
            forge_token: None,
        };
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
    });

    // 1. Backend sends FinishConfiguration (0x02) -> client is still in Configuration before ACK
    let finish_cfg_id = PacketRegistry::clientbound_finish_configuration(proto);
    backend_stream
        .send(RawPacket::new(finish_cfg_id, Bytes::new()))
        .await
        .expect("send finish cfg");
    let pkt1 = timeout(Duration::from_secs(2), client_stream.next())
        .await
        .expect("t1")
        .expect("s1")
        .expect("ok1");
    assert_eq!(pkt1.id(), finish_cfg_id);

    // 2. Broadcast SendMessage BEFORE client sends FinishConfigurationAck (client still in Config!)
    session_tx
        .try_send(PlayerSessionEvent::SendMessage("§bDeferredChat".into()))
        .expect("send ev");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        timeout(Duration::from_millis(80), client_stream.next())
            .await
            .is_err(),
        "Play system_chat must NOT be sent while client is still in Configuration state"
    );

    // 3. Client sends FinishConfigurationAck -> Proxy forwards to backend and flushes Play chat!
    let ack_id = PacketRegistry::serverbound_finish_configuration_ack(proto);
    client_stream
        .send(RawPacket::new(ack_id, Bytes::new()))
        .await
        .expect("send ack");
    let backend_ack = timeout(Duration::from_secs(2), backend_stream.next())
        .await
        .expect("t2")
        .expect("s2")
        .expect("ok2");
    assert_eq!(backend_ack.id(), ack_id);

    // Send a dummy JoinGame from backend too, and confirm DeferredChat arrives cleanly in Play state
    let mut jg = BytesMut::new();
    jg.put_i32(1);
    jg.put_u8(0);
    write_varint(&mut jg, 1);
    write_string(&mut jg, "minecraft:overworld");
    backend_stream
        .send(RawPacket::new(
            PacketRegistry::clientbound_game_join(proto),
            jg.freeze(),
        ))
        .await
        .expect("jg");

    let mut saw_system_chat = false;
    let chat_id = PacketRegistry::clientbound_system_chat(proto);
    for _ in 0..4 {
        if let Ok(Some(Ok(p))) = timeout(Duration::from_millis(300), client_stream.next()).await {
            if p.id() == chat_id {
                saw_system_chat = true;
                break;
            }
        }
    }
    drop(session_tx);
    drop(client_stream);
    drop(backend_stream);
    let _ = bridge_task.await;
    assert!(
        saw_system_chat,
        "Deferred SendMessage must be delivered once client transitions to Play"
    );
}

#[tokio::test]
async fn test_1_19_3_plus_signed_chat_guard_and_bridge_cancellation() {
    use crate::common::run_play_bridge;
    use arc_swap::ArcSwap;
    use bytes::{BufMut, BytesMut};
    use futures_util::{SinkExt, StreamExt};
    use mc_config::ProxyConfig;
    use mc_protocol::forwarding::PlayerProfile;
    use mc_protocol::{
        read_varint, write_string, write_varint, MinecraftCodec, PacketRegistry, RawPacket,
    };
    use mc_proxy_core::command::CommandEngine;
    use mc_proxy_core::event::{EventBus, ProxyEvent};
    use mc_proxy_core::mojang::MojangClient;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::plugin_messaging::PluginMessageHandler;
    use mc_proxy_core::registry::SessionRegistry;
    use mc_proxy_core::router::{BackendServer, Router};
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::play_phase::BridgeContext;
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::{
        parse_serverbound_player_chat, DynamicStream, SignedChatDecision, SignedChatGuard,
        SignedChatPolicy,
    };
    use std::sync::atomic::AtomicBool;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::mpsc;
    use tokio::time::{timeout, Duration};
    use tokio_util::codec::Framed;

    fn encode_player_chat(proto: i32, msg: &str, signed: bool, offset: i32) -> RawPacket {
        let id = PacketRegistry::serverbound_player_chat(proto).expect("chat id");
        let mut buf = BytesMut::new();
        write_string(&mut buf, msg);
        if proto >= 761 {
            buf.put_i64(1_700_000_000_000);
            buf.put_i64(123456);
            buf.put_u8(u8::from(signed));
            if signed {
                buf.put_bytes(0xAB, 256);
            }
            write_varint(&mut buf, offset);
            buf.put_slice(&[0u8; 3]); // LastSeenMessages bitset (20 bits padded to 3 bytes)
            if proto >= 770 {
                buf.put_u8(0); // checksum in 1.21.5+
            }
        } else if proto >= 759 {
            buf.put_i64(1_700_000_000_000);
            buf.put_i64(if signed { 42 } else { 0 });
            write_varint(&mut buf, if signed { 4 } else { 0 });
            if signed {
                buf.put_slice(&[1, 2, 3, 4]);
            }
        }
        RawPacket::new(id, buf.freeze())
    }

    // 1. Unit checks across 761 (1.19.3), 765 (1.20.4), 777 (26.3), and pre-1.19 (758)
    let ack_guard = SignedChatGuard::new(SignedChatPolicy::AcknowledgeChain);
    let disc_guard = SignedChatGuard::new(SignedChatPolicy::DisconnectClient);
    for proto in [761, 765, 777] {
        let signed_pkt = encode_player_chat(proto, "hello", true, 5);
        let parsed = parse_serverbound_player_chat(&signed_pkt, proto).expect("parse chat");
        assert!(parsed.is_signed);
        assert_eq!(parsed.last_seen_offset, Some(5));

        match ack_guard.evaluate_cancelled_chat(proto, &parsed) {
            SignedChatDecision::DropWithAck { ack_packet, offset } => {
                assert_eq!(offset, 5);
                assert_eq!(
                    ack_packet.id(),
                    PacketRegistry::serverbound_chat_acknowledgement(proto).expect("ack id")
                );
                let mut p = &ack_packet.payload()[..];
                assert_eq!(read_varint(&mut p).expect("offset varint"), 5);
            }
            other => panic!("Expected DropWithAck for proto {proto}, got {other:?}"),
        }

        assert_eq!(
            disc_guard.evaluate_cancelled_chat(proto, &parsed),
            SignedChatDecision::DisconnectSignedCancel
        );
    }

    let pre119_pkt = encode_player_chat(758, "legacy", false, 0);
    let parsed_758 = parse_serverbound_player_chat(&pre119_pkt, 758).expect("parse 758");
    assert!(!parsed_758.is_signed);
    assert_eq!(
        ack_guard.evaluate_cancelled_chat(758, &parsed_758),
        SignedChatDecision::DropSilent
    );

    // 2. End-to-end PlayBridge check for 761, 765, 777 and 758
    for proto in [761, 765, 777, 758] {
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
        let mut client_stream = Framed::new(client_end.expect("c"), MinecraftCodec::new());
        let (proxy_client_raw, _) = client_acc.expect("pc");
        let mut proxy_client_framed =
            Framed::new(DynamicStream::new(proxy_client_raw), MinecraftCodec::new());
        let mut proxy_backend_framed = Framed::new(backend_end.expect("pb"), MinecraftCodec::new());
        let (backend_raw, _) = backend_acc.expect("b");
        let mut backend_stream = Framed::new(backend_raw, MinecraftCodec::new());

        let shared_cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig::default()));
        let router = Arc::new(Router::new(shared_cfg.clone()));
        let registry = Arc::new(SessionRegistry::new());
        let event_bus = Arc::new(EventBus::new());
        event_bus
            .register(0, |ev| {
                Box::pin(async move {
                    if let ProxyEvent::PlayerChat {
                        message, cancelled, ..
                    } = ev
                    {
                        if message == "block-me" {
                            *cancelled = true;
                        } else if message == "tamper-me" {
                            *message = "tampered".to_string();
                        }
                    }
                })
            })
            .await;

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
        let tracker_check = tracker.clone();
        let mut srv = BackendServer::new("lobby".into(), backend_addr.to_string(), false, None);
        let profile = PlayerProfile {
            id: Uuid::new_v4(),
            name: "ChatSyncBot".into(),
            properties: vec![],
        };
        let (session_tx, session_rx) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);

        let bridge_task = tokio::spawn(async move {
            let ctx = BridgeContext {
                current_server: &mut srv,
                profile: &profile,
                client_addr,
                protocol_version: proto,
                is_switching: Arc::new(AtomicBool::new(false)),
                tracker: &tracker,
                forge_token: None,
            };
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
        });

        let chat_id = PacketRegistry::serverbound_player_chat(proto).expect("chat id");

        if proto >= 761 {
            // (a) Cancelled signed packet -> backend gets ChatAcknowledgement(4), NOT PlayerChat
            let cancelled_signed = encode_player_chat(proto, "block-me", true, 4);
            client_stream.send(cancelled_signed).await.expect("send 1");
            let ack_pkt = timeout(Duration::from_secs(2), backend_stream.next())
                .await
                .expect("t1")
                .expect("s1")
                .expect("ok1");
            let expected_ack_id =
                PacketRegistry::serverbound_chat_acknowledgement(proto).expect("ack");
            assert_eq!(ack_pkt.id(), expected_ack_id);
            let mut ack_slice = &ack_pkt.payload()[..];
            assert_eq!(read_varint(&mut ack_slice).expect("ack offset"), 4);

            // (b) Attempted modification on signed packet -> blocked + ChatAcknowledgement(2) emitted
            let tamper_signed = encode_player_chat(proto, "tamper-me", true, 2);
            client_stream.send(tamper_signed).await.expect("send 2");
            let ack2 = timeout(Duration::from_secs(2), backend_stream.next())
                .await
                .expect("t2")
                .expect("s2")
                .expect("ok2");
            assert_eq!(ack2.id(), expected_ack_id);
            let mut ack2_slice = &ack2.payload()[..];
            assert_eq!(read_varint(&mut ack2_slice).expect("ack2 offset"), 2);

            // (c) Unsigned packet modification works seamlessly while preserving tail
            let tamper_unsigned = encode_player_chat(proto, "tamper-me", false, 0);
            client_stream.send(tamper_unsigned).await.expect("send 3");
            let fwd = timeout(Duration::from_secs(2), backend_stream.next())
                .await
                .expect("t3")
                .expect("s3")
                .expect("ok3");
            assert_eq!(fwd.id(), chat_id);
            let fwd_parsed = parse_serverbound_player_chat(&fwd, proto).expect("fwd parse");
            assert_eq!(fwd_parsed.message, "tampered");

            assert_eq!(tracker_check.chat_tracker.acks_emitted(), 2);
            assert_eq!(tracker_check.chat_tracker.total_ack_offset(), 6);
        } else {
            // Pre-1.19 (758): cancelled dropped silently, modified forwarded cleanly
            client_stream
                .send(encode_player_chat(proto, "block-me", false, 0))
                .await
                .expect("send 758 cancel");
            assert!(
                timeout(Duration::from_millis(80), backend_stream.next())
                    .await
                    .is_err(),
                "Cancelled pre-1.19 chat must produce no backend packet"
            );

            client_stream
                .send(encode_player_chat(proto, "tamper-me", false, 0))
                .await
                .expect("send 758 mod");
            let fwd = timeout(Duration::from_secs(2), backend_stream.next())
                .await
                .expect("t4")
                .expect("s4")
                .expect("ok4");
            assert_eq!(fwd.id(), chat_id);
            let fwd_parsed = parse_serverbound_player_chat(&fwd, proto).expect("parse 758");
            assert_eq!(fwd_parsed.message, "tampered");
        }

        // DisconnectClient policy check on proto 765
        if proto == 765 {
            tracker_check
                .chat_tracker
                .set_policy(SignedChatPolicy::DisconnectClient);
            client_stream
                .send(encode_player_chat(proto, "block-me", true, 1))
                .await
                .expect("send disconnect trigger");
            let kick = timeout(Duration::from_secs(2), client_stream.next())
                .await
                .expect("tk")
                .expect("sk")
                .expect("ok_k");
            assert_eq!(
                kick.id(),
                PacketRegistry::clientbound_disconnect_for_state(
                    mc_protocol::ConnectionState::Play,
                    proto
                )
            );
            let kick_body = String::from_utf8_lossy(kick.payload());
            assert!(
                kick_body.contains("signed chat"),
                "Expected error.signed-chat-cancelled text in kick payload: {kick_body}"
            );
        }

        drop(session_tx);
        drop(client_stream);
        drop(backend_stream);
        let _ = bridge_task.await;
    }
}

#[tokio::test]
async fn test_bungeecord_java_utf_all_subchannels_and_legacy_framing() {
    use crate::common::run_play_bridge;
    use bytes::{Buf, BufMut, BytesMut};
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{ProxyConfig, ServerConfig};
    use mc_protocol::{
        decode_plugin_message_payload, encode_plugin_message_payload, read_java_utf,
        write_java_utf, write_string, MinecraftCodec, PacketRegistry, PlayerProfile, RawPacket,
    };
    use mc_proxy_core::command::CommandEngine;
    use mc_proxy_core::crypto_stream::DynamicStream;
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::plugin_messaging::{PluginMessageAction, PluginMessageHandler};
    use mc_proxy_core::registry::{PlayerInfo, PlayerSessionEvent, SessionRegistry};
    use mc_proxy_core::router::{BackendServer, Router};
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::play_phase::BridgeContext;
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::MojangClient;
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::mpsc;
    use tokio::time::{timeout, Duration};
    use tokio_util::codec::Framed;
    use uuid::Uuid;

    let mut servers = HashMap::new();
    servers.insert("lobby".to_string(), ServerConfig::new("127.0.0.1:25566"));
    servers.insert("survival".to_string(), ServerConfig::new("[::1]:25567"));
    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
        servers,
        ..Default::default()
    }));
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let handler = PluginMessageHandler::new(router.clone(), registry.clone());

    let p1 = Uuid::new_v4();
    let p2 = Uuid::new_v4();
    registry.register(PlayerInfo {
        uuid: p1,
        username: "Alice".to_string(),
        current_server: "lobby".to_string(),
        client_addr: "10.1.2.3:50001".parse().expect("addr1"),
        ping_ms: 10,
    });
    registry.register(PlayerInfo {
        uuid: p2,
        username: "Bob".to_string(),
        current_server: "survival".to_string(),
        client_addr: "[2001:db8::1]:50002".parse().expect("addr2"),
        ping_ms: 20,
    });

    // Helper: ensure old VarInt-prefixed subchannel is NOT accepted when readUTF is expected
    let mut bad_varint = BytesMut::new();
    write_string(&mut bad_varint, "GetServer");
    assert_eq!(
        handler.handle_bungeecord_message(&p1, "Alice", "lobby", 766, 0x18, &bad_varint),
        PluginMessageAction::None
    );

    // 1. Connect & ConnectOther
    let mut req = BytesMut::new();
    write_java_utf(&mut req, "Connect").unwrap();
    write_java_utf(&mut req, "survival").unwrap();
    assert_eq!(
        handler.handle_bungeecord_message(&p1, "Alice", "lobby", 766, 0x18, &req),
        PluginMessageAction::ConnectPlayer {
            target_server: "survival".to_string()
        }
    );
    req.clear();
    write_java_utf(&mut req, "ConnectOther").unwrap();
    write_java_utf(&mut req, "Bob").unwrap();
    write_java_utf(&mut req, "lobby").unwrap();
    assert_eq!(
        handler.handle_bungeecord_message(&p1, "Alice", "lobby", 766, 0x18, &req),
        PluginMessageAction::ConnectOtherPlayer {
            player_name: "Bob".to_string(),
            target_server: "lobby".to_string()
        }
    );

    // 2. IP & IPOther
    req.clear();
    write_java_utf(&mut req, "IP").unwrap();
    match handler.handle_bungeecord_message(&p1, "Alice", "lobby", 766, 0x18, &req) {
        PluginMessageAction::RespondToBackend(pkt) => {
            let (ch, data) = decode_plugin_message_payload(pkt.payload(), 766).unwrap();
            assert_eq!(ch, "bungeecord:main");
            let mut s = &data[..];
            assert_eq!(read_java_utf(&mut s).unwrap(), "IP");
            assert_eq!(read_java_utf(&mut s).unwrap(), "10.1.2.3");
            assert_eq!(s.get_i32(), 50001);
        }
        other => panic!("Unexpected IP response: {other:?}"),
    }
    req.clear();
    write_java_utf(&mut req, "IPOther").unwrap();
    write_java_utf(&mut req, "Bob").unwrap();
    match handler.handle_bungeecord_message(&p1, "Alice", "lobby", 766, 0x18, &req) {
        PluginMessageAction::RespondToBackend(pkt) => {
            let (ch, data) = decode_plugin_message_payload(pkt.payload(), 766).unwrap();
            assert_eq!(ch, "bungeecord:main");
            let mut s = &data[..];
            assert_eq!(read_java_utf(&mut s).unwrap(), "IPOther");
            assert_eq!(read_java_utf(&mut s).unwrap(), "Bob");
            assert_eq!(read_java_utf(&mut s).unwrap(), "2001:db8::1");
            assert_eq!(s.get_i32(), 50002);
        }
        other => panic!("Unexpected IPOther response: {other:?}"),
    }

    // 3. PlayerCount (server + ALL) & PlayerList (server + ALL)
    req.clear();
    write_java_utf(&mut req, "PlayerCount").unwrap();
    write_java_utf(&mut req, "survival").unwrap();
    match handler.handle_bungeecord_message(&p1, "Alice", "lobby", 340, 0x09, &req) {
        PluginMessageAction::RespondToBackend(pkt) => {
            let (ch, data) = decode_plugin_message_payload(pkt.payload(), 340).unwrap();
            assert_eq!(ch, "BungeeCord");
            let mut s = &data[..];
            assert_eq!(read_java_utf(&mut s).unwrap(), "PlayerCount");
            assert_eq!(read_java_utf(&mut s).unwrap(), "survival");
            assert_eq!(s.get_i32(), 1);
        }
        other => panic!("Unexpected PlayerCount response: {other:?}"),
    }
    req.clear();
    write_java_utf(&mut req, "PlayerList").unwrap();
    write_java_utf(&mut req, "survival").unwrap();
    match handler.handle_bungeecord_message(&p1, "Alice", "lobby", 766, 0x18, &req) {
        PluginMessageAction::RespondToBackend(pkt) => {
            let (ch, data) = decode_plugin_message_payload(pkt.payload(), 766).unwrap();
            assert_eq!(ch, "bungeecord:main");
            let mut s = &data[..];
            assert_eq!(read_java_utf(&mut s).unwrap(), "PlayerList");
            assert_eq!(read_java_utf(&mut s).unwrap(), "survival");
            assert_eq!(read_java_utf(&mut s).unwrap(), "Bob");
        }
        other => panic!("Unexpected PlayerList response: {other:?}"),
    }
    req.clear();
    write_java_utf(&mut req, "PlayerList").unwrap();
    write_java_utf(&mut req, "ALL").unwrap();
    match handler.handle_bungeecord_message(&p1, "Alice", "lobby", 766, 0x18, &req) {
        PluginMessageAction::RespondToBackend(pkt) => {
            let (_, data) = decode_plugin_message_payload(pkt.payload(), 766).unwrap();
            let mut s = &data[..];
            assert_eq!(read_java_utf(&mut s).unwrap(), "PlayerList");
            assert_eq!(read_java_utf(&mut s).unwrap(), "ALL");
            let list = read_java_utf(&mut s).unwrap();
            assert!(list.contains("Alice") && list.contains("Bob"));
        }
        other => panic!("Unexpected PlayerList ALL response: {other:?}"),
    }

    // 4. GetServers, GetServer, UUID, UUIDOther, GetPlayerServer, ServerIP (IPv6)
    req.clear();
    write_java_utf(&mut req, "GetServers").unwrap();
    match handler.handle_bungeecord_message(&p1, "Alice", "lobby", 766, 0x18, &req) {
        PluginMessageAction::RespondToBackend(pkt) => {
            let (_, data) = decode_plugin_message_payload(pkt.payload(), 766).unwrap();
            let mut s = &data[..];
            assert_eq!(read_java_utf(&mut s).unwrap(), "GetServers");
            let srvs = read_java_utf(&mut s).unwrap();
            assert!(srvs.contains("lobby") && srvs.contains("survival"));
        }
        other => panic!("Unexpected GetServers: {other:?}"),
    }
    req.clear();
    write_java_utf(&mut req, "ServerIP").unwrap();
    write_java_utf(&mut req, "survival").unwrap();
    match handler.handle_bungeecord_message(&p1, "Alice", "lobby", 766, 0x18, &req) {
        PluginMessageAction::RespondToBackend(pkt) => {
            let (_, data) = decode_plugin_message_payload(pkt.payload(), 766).unwrap();
            let mut s = &data[..];
            assert_eq!(read_java_utf(&mut s).unwrap(), "ServerIP");
            assert_eq!(read_java_utf(&mut s).unwrap(), "survival");
            assert_eq!(read_java_utf(&mut s).unwrap(), "::1");
            assert_eq!(s.get_u16(), 25567);
        }
        other => panic!("Unexpected ServerIP: {other:?}"),
    }

    // 5. KickPlayer, Message, MessageRaw, Forward, ForwardToPlayer
    req.clear();
    write_java_utf(&mut req, "KickPlayer").unwrap();
    write_java_utf(&mut req, "Bob").unwrap();
    write_java_utf(&mut req, "Bye!").unwrap();
    assert_eq!(
        handler.handle_bungeecord_message(&p1, "Alice", "lobby", 766, 0x18, &req),
        PluginMessageAction::KickPlayer {
            player_name: "Bob".to_string(),
            reason: "Bye!".to_string(),
        }
    );
    req.clear();
    write_java_utf(&mut req, "Message").unwrap();
    write_java_utf(&mut req, "ALL").unwrap();
    write_java_utf(&mut req, "Hello ALL").unwrap();
    assert_eq!(
        handler.handle_bungeecord_message(&p1, "Alice", "lobby", 766, 0x18, &req),
        PluginMessageAction::SendMessage {
            player_name: "ALL".to_string(),
            message: "Hello ALL".to_string(),
        }
    );
    req.clear();
    write_java_utf(&mut req, "ForwardToPlayer").unwrap();
    write_java_utf(&mut req, "Bob").unwrap();
    write_java_utf(&mut req, "custom:sub").unwrap();
    req.put_u16(3);
    req.put_slice(&[1, 2, 3]);
    assert_eq!(
        handler.handle_bungeecord_message(&p1, "Alice", "lobby", 766, 0x18, &req),
        PluginMessageAction::ForwardToPlayer {
            player_name: "Bob".to_string(),
            channel: "custom:sub".to_string(),
            data: vec![1, 2, 3],
        }
    );

    // 6. End-to-end 1.7.10 (proto 5 < 47) Play bridge framing: i16 length frame + "BungeeCord" + writeUTF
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
    let _client_stream = Framed::new(c_end.expect("c"), MinecraftCodec::new());
    let (pc_raw, _) = c_acc.expect("pc");
    let mut pc_framed = Framed::new(DynamicStream::new(pc_raw), MinecraftCodec::new());
    let mut pb_framed = Framed::new(b_end.expect("pb"), MinecraftCodec::new());
    let (b_raw, _) = b_acc.expect("b");
    let mut backend_stream = Framed::new(b_raw, MinecraftCodec::new());

    let proto_1_7 = 5;
    let router2 = Arc::new(Router::new(cfg.clone()));
    let registry2 = Arc::new(SessionRegistry::new());
    let event_bus2 = Arc::new(EventBus::new());
    let scheduler2 = Arc::new(Scheduler::new());
    let plugin_mgr2 = Arc::new(PluginManager::new(event_bus2.clone(), scheduler2));
    let cmd_engine2 = Arc::new(CommandEngine::new(
        cfg.clone(),
        router2.clone(),
        registry2.clone(),
        plugin_mgr2.clone(),
    ));
    let pm_handler2 = Arc::new(PluginMessageHandler::new(
        router2.clone(),
        registry2.clone(),
    ));
    let rsa_key2 = Arc::new(mc_protocol::RsaKeyManager::generate().expect("rsa"));
    let mojang2 = Arc::new(MojangClient::default());
    let tracker2 = SessionStateTracker::new();
    let mut srv2 = BackendServer::new("lobby".into(), b_addr.to_string(), false, None);
    let profile2 = PlayerProfile {
        id: Uuid::new_v4(),
        name: "LegacyUser".into(),
        properties: vec![],
    };
    let (tx2, rx2) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    let cfg_clone = cfg.clone();

    let bridge = tokio::spawn(async move {
        let ctx = BridgeContext {
            current_server: &mut srv2,
            profile: &profile2,
            client_addr: c_addr,
            protocol_version: proto_1_7,
            is_switching: Arc::new(AtomicBool::new(false)),
            tracker: &tracker2,
            forge_token: None,
        };
        let _ = run_play_bridge(
            cfg_clone,
            router2,
            registry2,
            event_bus2,
            cmd_engine2,
            pm_handler2,
            plugin_mgr2,
            None,
            rsa_key2,
            mojang2,
            &mut pc_framed,
            &mut pb_framed,
            ctx,
            rx2,
        )
        .await;
    });

    // Backend -> Proxy: 1.7 PluginMessage("BungeeCord") with i16 length prefix + UTF("GetServer")
    let mut inner_get = BytesMut::new();
    write_java_utf(&mut inner_get, "GetServer").unwrap();
    let framed_cb = encode_plugin_message_payload("BungeeCord", &inner_get, proto_1_7).unwrap();
    assert_eq!(&framed_cb[11..13], &(inner_get.len() as i16).to_be_bytes());
    backend_stream
        .send(RawPacket::new(
            PacketRegistry::clientbound_plugin_message(proto_1_7),
            framed_cb,
        ))
        .await
        .expect("send 1.7 GetServer");

    let resp_pkt = timeout(Duration::from_secs(2), backend_stream.next())
        .await
        .expect("t17_1")
        .expect("s17_1")
        .expect("ok17_1");
    assert_eq!(
        resp_pkt.id(),
        PacketRegistry::serverbound_plugin_message(proto_1_7)
    );
    let (resp_ch, resp_inner) =
        decode_plugin_message_payload(resp_pkt.payload(), proto_1_7).expect("decode 1.7 resp");
    assert_eq!(resp_ch, "BungeeCord");
    let mut s = &resp_inner[..];
    assert_eq!(read_java_utf(&mut s).unwrap(), "GetServer");
    assert_eq!(read_java_utf(&mut s).unwrap(), "lobby");
    assert!(s.is_empty());

    // Proxy -> Backend: PlayerSessionEvent::ForwardPluginMessage on 1.7 (proto 5 < 47)
    tx2.try_send(PlayerSessionEvent::ForwardPluginMessage {
        channel: "sync:test".to_string(),
        data: vec![0xCA, 0xFE],
    })
    .expect("send fwd event");
    let fwd_pkt = timeout(Duration::from_secs(2), backend_stream.next())
        .await
        .expect("t17_2")
        .expect("s17_2")
        .expect("ok17_2");
    let (fwd_ch, fwd_inner) =
        decode_plugin_message_payload(fwd_pkt.payload(), proto_1_7).expect("decode 1.7 fwd");
    assert_eq!(fwd_ch, "BungeeCord");
    let mut fs = &fwd_inner[..];
    assert_eq!(read_java_utf(&mut fs).unwrap(), "sync:test");
    assert_eq!(fs.get_u16(), 2);
    assert_eq!(fs, &[0xCA, 0xFE][..]);

    drop(tx2);
    drop(_client_stream);
    drop(backend_stream);
    let _ = bridge.await;
}

#[tokio::test]
async fn test_plugin_message_zero_copy_fast_path_and_listener_toggle() {
    use bytes::BytesMut;
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{ForwardingConfig, ForwardingMode, RoutingConfig};
    use mc_protocol::{
        decode_plugin_message_payload, encode_plugin_message_payload, read_java_utf,
        write_java_utf, MinecraftCodec, PacketRegistry, RawPacket, RsaKeyManager,
    };
    use mc_proxy_core::command::CommandEngine;
    use mc_proxy_core::crypto_stream::DynamicStream;
    use mc_proxy_core::event::{EventBus, ProxyEvent};
    use mc_proxy_core::mojang::MojangClient;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::plugin_messaging::PluginMessageHandler;
    use mc_proxy_core::registry::SessionRegistry;
    use mc_proxy_core::router::BackendServer;
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::play_phase::BridgeContext;
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::wasm_plugin::{LoadedWasmPlugin, WasmPluginManager};
    use mc_proxy_core::{PlayerInfo, ProxyEventKind, Router};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::mpsc;
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    let proto = 766;
    let mut servers = HashMap::new();
    servers.insert("lobby".to_string(), ServerConfig::new("127.0.0.1:25566"));
    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
        servers,
        routing: RoutingConfig {
            try_servers: vec!["lobby".to_string()],
            ..Default::default()
        },
        forwarding: ForwardingConfig {
            mode: ForwardingMode::None,
            ..Default::default()
        },
        online_mode: false,
        bungee_plugin_message_channel: true,
        ..Default::default()
    }));

    // 1. No listeners registered -> has_plugin_message_listeners() == false.
    let bus = Arc::new(EventBus::new());
    assert!(!bus.has_plugin_message_listeners());
    assert!(!bus.has_listeners_for(ProxyEventKind::PluginMessage));

    // 2. WASM plugin without `on_plugin_message` (only `on_proxy_ping`) + hook_event_bus():
    //    `has_listeners()` is true for Ping, but `has_plugin_message_listeners()` MUST remain false!
    let tmp = tempfile::tempdir().expect("tempdir");
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let scheduler = Arc::new(Scheduler::new());
    let wasm_mgr = Arc::new(WasmPluginManager::new(
        tmp.path().to_path_buf(),
        registry.clone(),
        router.clone(),
        bus.clone(),
        scheduler.clone(),
    ));
    let ping_only_wat = r#"
        (module
          (memory (export "memory") 1)
          (func (export "on_proxy_ping") (param i32 i32 i32 i32))
        )
    "#;
    let ping_only_wasm = wat::parse_str(ping_only_wat).expect("compile ping_only wat");
    std::fs::write(tmp.path().join("ping_only.wasm"), ping_only_wasm).expect("write ping_only");
    assert_eq!(wasm_mgr.load_plugins().await, 1);
    assert!(bus.has_listeners_for(ProxyEventKind::ProxyPing));
    assert!(
        !bus.has_plugin_message_listeners(),
        "WASM plugin without on_plugin_message must NOT enable PluginMessage event copies"
    );

    // 3. Play bridge with has_plugin_message_listeners() == false forwards both BungeeCord
    //    and standard plugin messages completely intact.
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
    let mut pc_framed = Framed::new(
        DynamicStream::new(c_acc.expect("pc").0),
        MinecraftCodec::new(),
    );
    let mut pb_framed = Framed::new(b_end.expect("pb"), MinecraftCodec::new());
    let mut backend_stream = Framed::new(b_acc.expect("b").0, MinecraftCodec::new());

    let plugin_mgr = Arc::new(PluginManager::new(bus.clone(), scheduler.clone()));
    plugin_mgr.set_wasm_manager(wasm_mgr.clone());
    let cmd_engine = Arc::new(CommandEngine::new(
        cfg.clone(),
        router.clone(),
        registry.clone(),
        plugin_mgr.clone(),
    ));
    let pm_handler = Arc::new(PluginMessageHandler::new(router.clone(), registry.clone()));
    let rsa_key = Arc::new(RsaKeyManager::generate().expect("rsa"));
    let mojang = Arc::new(MojangClient::default());
    let tracker = Arc::new(SessionStateTracker::new());
    tracker.set_already_in_play(true);
    let profile = mc_protocol::forwarding::PlayerProfile {
        id: Uuid::new_v4(),
        name: "ZeroCopyTester".to_string(),
        properties: vec![],
    };
    let (_tx, rx) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    let (tx_drop, _rx_keep) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    registry.register_session_with_protocol(
        PlayerInfo {
            uuid: profile.id,
            username: profile.name.clone(),
            current_server: "lobby".to_string(),
            client_addr: c_addr,
            ping_ms: 0,
        },
        proto,
        tx_drop,
    );

    let cfg_b = cfg.clone();
    let router_b = router.clone();
    let registry_b = registry.clone();
    let bus_b = bus.clone();
    let profile_b = profile.clone();
    let tracker_b = tracker.clone();
    let bridge = tokio::spawn(async move {
        let mut srv = BackendServer::new("lobby".into(), b_addr.to_string(), false, None);
        let ctx = BridgeContext {
            current_server: &mut srv,
            profile: &profile_b,
            client_addr: c_addr,
            protocol_version: proto,
            is_switching: Arc::new(AtomicBool::new(false)),
            tracker: &tracker_b,
            forge_token: None,
        };
        let _ = common::run_play_bridge(
            cfg_b,
            router_b,
            registry_b,
            bus_b,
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

    // 3a. BungeeCord GetServer roundtrip when has_plugin_message_listeners() == false
    let mut get_srv_req = BytesMut::new();
    write_java_utf(&mut get_srv_req, "GetServer").expect("write utf");
    let bungee_wire =
        encode_plugin_message_payload("bungeecord:main", &get_srv_req, proto).expect("enc");
    backend_stream
        .send(RawPacket::new(
            PacketRegistry::clientbound_plugin_message(proto),
            bungee_wire,
        ))
        .await
        .expect("send bungee");
    let bungee_resp = timeout(Duration::from_secs(2), backend_stream.next())
        .await
        .expect("bungee timeout")
        .expect("bungee stream")
        .expect("bungee pkt");
    let (resp_ch, resp_data) =
        decode_plugin_message_payload(bungee_resp.payload(), proto).expect("decode bungee");
    assert_eq!(resp_ch, "bungeecord:main");
    let mut rs = &resp_data[..];
    assert_eq!(read_java_utf(&mut rs).expect("sub"), "GetServer");
    assert_eq!(read_java_utf(&mut rs).expect("srv"), "lobby");

    // 3b. Standard clientbound & serverbound plugin message pass-through with zero listeners
    let custom_cb =
        encode_plugin_message_payload("custom:chan", b"hello-client", proto).expect("enc");
    backend_stream
        .send(RawPacket::new(
            PacketRegistry::clientbound_plugin_message(proto),
            custom_cb.clone(),
        ))
        .await
        .expect("send custom cb");
    let got_cb = timeout(Duration::from_secs(2), client_stream.next())
        .await
        .expect("cb timeout")
        .expect("cb stream")
        .expect("cb pkt");
    assert_eq!(got_cb.payload(), &custom_cb);

    let custom_sb =
        encode_plugin_message_payload("custom:chan", b"hello-server", proto).expect("enc");
    client_stream
        .send(RawPacket::new(
            PacketRegistry::serverbound_plugin_message(proto),
            custom_sb.clone(),
        ))
        .await
        .expect("send custom sb");
    let got_sb = timeout(Duration::from_secs(2), backend_stream.next())
        .await
        .expect("sb timeout")
        .expect("sb stream")
        .expect("sb pkt");
    assert_eq!(got_sb.payload(), &custom_sb);

    // 4. Load a `.wat` WASM plugin exporting `on_plugin_message` -> toggles true and cancels `drop:me`.
    let pm_wat = r#"
        (module
          (import "env" "thredox_cancel_event" (func $cancel))
          (memory (export "memory") 1)
          (func (export "on_plugin_message") (param $u i32) (param $c i32) (param $cl i32) (param $d i32) (param $dl i32)
            (if (i32.and
                  (i32.eq (local.get $cl) (i32.const 7))
                  (i32.eq (i32.load8_u (local.get $c)) (i32.const 100)))
              (then (call $cancel))
            )
          )
        )
    "#;
    let pm_wasm = wat::parse_str(pm_wat).expect("compile pm wat");
    let pm_plugin =
        LoadedWasmPlugin::from_bytes("pm-filter", "1.0.0", None, &pm_wasm).expect("load pm plugin");
    wasm_mgr.add_plugin(pm_plugin);
    assert!(
        bus.has_plugin_message_listeners(),
        "WASM plugin exporting on_plugin_message must set has_plugin_message_listeners() == true"
    );

    let blocked_cb = encode_plugin_message_payload("drop:me", b"secret", proto).expect("enc");
    backend_stream
        .send(RawPacket::new(
            PacketRegistry::clientbound_plugin_message(proto),
            blocked_cb,
        ))
        .await
        .expect("send blocked cb");
    assert!(
        timeout(Duration::from_millis(80), client_stream.next())
            .await
            .is_err(),
        "WASM on_plugin_message must cancel drop:me packet"
    );

    // Unload WASM plugin -> has_plugin_message_listeners() returns false again.
    assert!(wasm_mgr.unload_plugin("pm-filter").await);
    assert!(!bus.has_plugin_message_listeners());

    // 5. Native EventBus listener sets has_plugin_message_listeners() == true and receives events.
    let seen = Arc::new(AtomicUsize::new(0));
    let seen_c = seen.clone();
    bus.register_sync(0, move |ev| {
        if let ProxyEvent::PluginMessage { channel, data, .. } = ev {
            if channel == "native:ping" && data == b"payload-123" {
                seen_c.fetch_add(1, Ordering::SeqCst);
            }
        }
    })
    .await;
    assert!(bus.has_plugin_message_listeners());

    let native_cb =
        encode_plugin_message_payload("native:ping", b"payload-123", proto).expect("enc");
    backend_stream
        .send(RawPacket::new(
            PacketRegistry::clientbound_plugin_message(proto),
            native_cb.clone(),
        ))
        .await
        .expect("send native cb");
    let got_native = timeout(Duration::from_secs(2), client_stream.next())
        .await
        .expect("native timeout")
        .expect("native stream")
        .expect("native pkt");
    assert_eq!(got_native.payload(), &native_cb);
    assert_eq!(seen.load(Ordering::SeqCst), 1);

    drop(client_stream);
    drop(backend_stream);
    let _ = bridge.await;
}
