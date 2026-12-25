use bytes::BytesMut;
use futures_util::sink::Sink;
use mc_protocol::{read_string, write_string, PacketRegistry, RawPacket};
use mc_proxy_core::session::play_phase::serverbound::tab_complete::compute_tab_complete_range;
use mc_proxy_core::session::state_tracker::SessionStateTracker;
use mc_proxy_core::{
    create_actionbar_packet, create_disconnect_packet, create_legacy_player_remove_packet,
    create_respawn_packet, create_system_chat_packet, PluginMessageHandler,
};
use std::pin::Pin;
use std::task::{Context, Poll};
use uuid::Uuid;

const ALL_MILESTONES: [i32; 34] = [
    4, 5, 47, 107, 110, 210, 316, 340, 404, 498, 578, 736, 754, 756, 758, 759, 760, 761, 762, 763,
    764, 765, 766, 767, 768, 769, 770, 771, 772, 773, 774, 775, 776, 777,
];

#[derive(Default)]
struct CollectSink {
    packets: Vec<RawPacket>,
}

impl Sink<RawPacket> for CollectSink {
    type Error = mc_protocol::ProtocolError;

    fn poll_ready(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn start_send(mut self: Pin<&mut Self>, item: RawPacket) -> Result<(), Self::Error> {
        self.packets.push(item);
        Ok(())
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }
}

#[test]
fn matrix_proxy_packets_brand_and_tab_complete() {
    for p in ALL_MILESTONES {
        let chat = create_system_chat_packet("<yellow>Hello</yellow>", p);
        assert_eq!(chat.id(), PacketRegistry::clientbound_system_chat(p));

        let disc = create_disconnect_packet(mc_protocol::ConnectionState::Play, p, "Bye");
        assert_eq!(
            disc.id(),
            PacketRegistry::clientbound_disconnect_for_state(mc_protocol::ConnectionState::Play, p)
        );

        let ab = create_actionbar_packet("", p);
        assert_eq!(ab.is_some(), p >= 47);

        let respawn = create_respawn_packet("minecraft:overworld", p);
        assert_eq!(respawn.id(), PacketRegistry::clientbound_respawn(p));

        // 1.13.2 (404) Respawn carries difficulty byte vs 1.14+ (498) omitting difficulty
        if p == 404 {
            // dim(4) + difficulty(1) + gamemode(1) + string("default" = 8) = 14 bytes
            assert_eq!(respawn.payload().len(), 14);
        } else if p == 498 {
            // dim(4) + gamemode(1) + string("default" = 8) = 13 bytes
            assert_eq!(respawn.payload().len(), 13);
        } else if p == 762 {
            // 1.19.4 Respawn must NOT include portalCooldown
            let r763 = create_respawn_packet("minecraft:overworld", 763);
            assert_eq!(respawn.payload().len() + 1, r763.payload().len());
        }
    }

    // 1.7 Brand packet format (< 47 uses i16 length prefix + raw UTF-8) vs 1.8+ (VarInt string)
    let pm_17_id = PacketRegistry::clientbound_plugin_message(5);
    let mut b17 = BytesMut::new();
    write_string(&mut b17, "MC|Brand");
    b17.extend_from_slice(&5i16.to_be_bytes());
    b17.extend_from_slice(b"Paper");
    let rewritten_17 =
        PluginMessageHandler::handle_clientbound_brand(&RawPacket::new(pm_17_id, b17.freeze()), 5)
            .expect("1.7 brand rewrite");
    let mut s = rewritten_17.payload().clone();
    assert_eq!(read_string(&mut s, 64).expect("ch"), "MC|Brand");
    let len = i16::from_be_bytes([s[0], s[1]]) as usize;
    assert_eq!(&s[2..2 + len], b"Thredox <- Paper");

    let mut b18 = BytesMut::new();
    write_string(&mut b18, "minecraft:brand");
    write_string(&mut b18, "ServerCore");
    let rewritten_18 = PluginMessageHandler::handle_clientbound_brand(
        &RawPacket::new(
            PacketRegistry::clientbound_plugin_message(777),
            b18.freeze(),
        ),
        777,
    )
    .expect("26.3 brand rewrite");
    let mut s18 = rewritten_18.payload().clone();
    assert_eq!(read_string(&mut s18, 64).expect("ch"), "minecraft:brand");
    assert_eq!(
        read_string(&mut s18, 256).expect("brand"),
        "Thredox <- ServerCore"
    );

    // TabComplete range replacement helper
    assert_eq!(compute_tab_complete_range("/ser"), (1, 3));
    assert_eq!(compute_tab_complete_range("/server "), (8, 0));
    assert_eq!(compute_tab_complete_range("/server le"), (8, 2));
}

#[tokio::test]
async fn matrix_hud_cleanup_clears_actionbar_and_legacy_tablist() {
    for p in [4, 5, 47, 754, 765, 777] {
        let tracker = SessionStateTracker::new();
        tracker
            .bossbars
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Uuid::new_v4());
        let mut sink = CollectSink::default();
        tracker
            .cleanup_hud(&mut sink, p)
            .await
            .expect("cleanup_hud");
        if p >= 47 {
            assert!(
                sink.packets.len() >= 2,
                "expected clear titles and actionbar clear for p={p}"
            );
            let ab_id = create_actionbar_packet("", p).expect("ab").id();
            assert!(
                sink.packets.iter().any(|pkt| pkt.id() == ab_id),
                "expected empty actionbar packet for p={p}"
            );
        }
    }

    // 1.7 TabList remove packet
    let tracker = SessionStateTracker::new();
    tracker.track_legacy_player("OldPlayer".to_string());
    let mut sink = CollectSink::default();
    tracker
        .cleanup_tablist(&mut sink, 5, Uuid::new_v4())
        .await
        .expect("1.7 cleanup_tablist");
    assert_eq!(sink.packets.len(), 1);
    assert_eq!(
        sink.packets[0],
        create_legacy_player_remove_packet("OldPlayer", 5).expect("pkt")
    );
}
