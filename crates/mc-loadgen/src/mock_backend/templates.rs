use anyhow::{Context, Result};
use bytes::{BufMut, Bytes, BytesMut};
use mc_protocol::{
    encode_nbt_compound, write_string, write_varint, MinecraftCodec, NbtTag, RawPacket,
};
use tokio_util::codec::Encoder;

pub const CB_FINISH_CONFIG_765: i32 = 0x02;
pub const SB_FINISH_CONFIG_ACK_765: i32 = 0x02;
pub const CB_REGISTRY_DATA_765: i32 = 0x05;
pub const CB_JOIN_GAME_765: i32 = 0x29;
pub const CB_KEEPALIVE_765: i32 = 0x24;
pub const SB_KEEPALIVE_765: i32 = 0x15;
pub const CB_CHUNK_DATA_765: i32 = 0x25;
pub const SB_MOVE_POS_765: i32 = 0x17;

pub(super) struct MockTemplates {
    pub(super) registry_data_payload: Bytes,
    pub(super) join_game_payload: Bytes,
    pub(super) chunk_payloads: Vec<Bytes>,
    pub(super) chunk_wire_frames: Vec<Bytes>,
    pub(super) chunk_uncompressed_len: usize,
}

impl MockTemplates {
    pub(super) fn build(compression_threshold: i32) -> Result<Self> {
        let registry_data_payload = Bytes::from(build_minimal_registry_codec_765());
        let join_game_payload = build_join_game_765();

        let mut chunk_payloads = Vec::with_capacity(16);
        let mut chunk_wire_frames = Vec::with_capacity(16);
        let mut codec = MinecraftCodec::new();
        if compression_threshold >= 0 {
            codec.set_compression(Some(compression_threshold));
        }

        for idx in 0..16u32 {
            let payload = build_compressible_chunk_payload_16kib(idx);
            chunk_payloads.push(payload.clone());
            let mut wire = BytesMut::with_capacity(8192);
            codec
                .encode(RawPacket::new(CB_CHUNK_DATA_765, payload), &mut wire)
                .context("failed encoding pre-built 16 KiB chunk template")?;
            chunk_wire_frames.push(wire.freeze());
        }

        Ok(Self {
            registry_data_payload,
            join_game_payload,
            chunk_payloads,
            chunk_wire_frames,
            chunk_uncompressed_len: 1 + 16384,
        })
    }
}

fn build_join_game_765() -> Bytes {
    let mut buf = BytesMut::with_capacity(128);
    buf.put_i32(100);
    buf.put_u8(0);
    write_varint(&mut buf, 1);
    write_string(&mut buf, "minecraft:overworld");
    write_varint(&mut buf, 1000);
    write_varint(&mut buf, 10);
    write_varint(&mut buf, 10);
    buf.put_u8(0);
    buf.put_u8(1);
    buf.put_u8(0);
    write_string(&mut buf, "minecraft:overworld");
    write_string(&mut buf, "minecraft:overworld");
    buf.put_i64(0);
    buf.put_u8(0);
    buf.put_i8(-1);
    buf.put_u8(0);
    buf.put_u8(1);
    buf.put_u8(0);
    write_varint(&mut buf, 0);
    buf.freeze()
}

fn build_minimal_registry_codec_765() -> Vec<u8> {
    let dim_elem = NbtTag::Compound(vec![
        ("piglin_safe".to_string(), NbtTag::Byte(0)),
        ("natural".to_string(), NbtTag::Byte(1)),
        ("ambient_light".to_string(), NbtTag::Float(0.0)),
        (
            "infiniburn".to_string(),
            NbtTag::String("#minecraft:infiniburn_overworld".to_string()),
        ),
        ("respawn_anchor_works".to_string(), NbtTag::Byte(0)),
        ("has_skylight".to_string(), NbtTag::Byte(1)),
        ("bed_works".to_string(), NbtTag::Byte(1)),
        (
            "effects".to_string(),
            NbtTag::String("minecraft:overworld".to_string()),
        ),
        ("has_raids".to_string(), NbtTag::Byte(1)),
        ("logical_height".to_string(), NbtTag::Int(384)),
        ("coordinate_scale".to_string(), NbtTag::Double(1.0)),
        ("min_y".to_string(), NbtTag::Int(-64)),
        ("height".to_string(), NbtTag::Int(384)),
        ("ultrawarm".to_string(), NbtTag::Byte(0)),
        ("has_ceiling".to_string(), NbtTag::Byte(0)),
        (
            "monster_spawn_block_light_limit".to_string(),
            NbtTag::Int(0),
        ),
        ("monster_spawn_light_level".to_string(), NbtTag::Int(0)),
    ]);

    let dim_registry = NbtTag::Compound(vec![
        (
            "type".to_string(),
            NbtTag::String("minecraft:dimension_type".to_string()),
        ),
        (
            "value".to_string(),
            NbtTag::List(
                mc_protocol::nbt::TAG_COMPOUND,
                vec![NbtTag::Compound(vec![
                    (
                        "name".to_string(),
                        NbtTag::String("minecraft:overworld".to_string()),
                    ),
                    ("id".to_string(), NbtTag::Int(0)),
                    ("element".to_string(), dim_elem),
                ])],
            ),
        ),
    ]);

    let biome_elem = NbtTag::Compound(vec![
        ("temperature".to_string(), NbtTag::Float(0.8)),
        ("downfall".to_string(), NbtTag::Float(0.4)),
        ("has_precipitation".to_string(), NbtTag::Byte(1)),
        (
            "effects".to_string(),
            NbtTag::Compound(vec![
                ("sky_color".to_string(), NbtTag::Int(7907327)),
                ("water_fog_color".to_string(), NbtTag::Int(329011)),
                ("fog_color".to_string(), NbtTag::Int(12638463)),
                ("water_color".to_string(), NbtTag::Int(4159204)),
            ]),
        ),
    ]);

    let biome_registry = NbtTag::Compound(vec![
        (
            "type".to_string(),
            NbtTag::String("minecraft:worldgen/biome".to_string()),
        ),
        (
            "value".to_string(),
            NbtTag::List(
                mc_protocol::nbt::TAG_COMPOUND,
                vec![NbtTag::Compound(vec![
                    (
                        "name".to_string(),
                        NbtTag::String("minecraft:plains".to_string()),
                    ),
                    ("id".to_string(), NbtTag::Int(0)),
                    ("element".to_string(), biome_elem),
                ])],
            ),
        ),
    ]);

    encode_nbt_compound(
        &[
            ("minecraft:dimension_type".to_string(), dim_registry),
            ("minecraft:worldgen/biome".to_string(), biome_registry),
        ],
        false,
    )
}

fn build_compressible_chunk_payload_16kib(seed: u32) -> Bytes {
    // Structured 16 KiB chunk payload with realistic ~3:1-4:1 zlib compressibility.
    let mut buf = BytesMut::with_capacity(16384);
    buf.put_i32((seed % 8) as i32);
    buf.put_i32((seed / 8) as i32);
    buf.put_slice(&encode_nbt_compound(&[], false));

    let mut state = seed.wrapping_mul(0x9E37_79B9).wrapping_add(17);
    let target_len = 16384usize;
    while buf.len() < target_len {
        let rem = target_len - buf.len();
        let run = rem.min(32);
        let pattern_byte = ((state >> 24) & 0x0F) as u8;
        for j in 0..run {
            let v = if j % 8 == 0 {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 16) as u8
            } else {
                pattern_byte
            };
            buf.put_u8(v);
        }
        state = state.wrapping_add(1);
    }
    buf.truncate(16384);
    buf.freeze()
}

pub fn build_move_pos_payload_765(x: f64, y: f64, z: f64, on_ground: bool) -> Bytes {
    let mut buf = BytesMut::with_capacity(25);
    buf.put_f64(x);
    buf.put_f64(y);
    buf.put_f64(z);
    buf.put_u8(u8::from(on_ground));
    buf.freeze()
}

#[cfg(test)]
mod tests {
    use super::super::{fetch_mock_stats, start_mock_backend, MockBackendConfig};
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use mc_protocol::forwarding::{create_modern_forwarding_data, PlayerProfile};
    use mc_protocol::{
        offline_player_uuid, HandshakePacket, LoginPluginRequestPacket, LoginPluginResponsePacket,
        LoginStartPacket, LoginSuccessPacket, NextState, SetCompressionPacket,
        MODERN_FORWARDING_CHANNEL,
    };
    use tokio::net::TcpStream;
    use tokio_util::codec::{Decoder, Framed};

    #[tokio::test]
    async fn test_mock_backend_forwarding_and_play_handshake() -> Result<()> {
        let secret = b"UnitTestForwardSecret2026";
        let backend = start_mock_backend(MockBackendConfig {
            bind_addr: "127.0.0.1:0".parse()?,
            control_addr: "127.0.0.1:0".parse()?,
            forwarding_secret: secret.to_vec(),
            compression_threshold: 256,
            chunk_interval_ms: 50,
            keepalive_interval_ms: 100,
        })
        .await?;

        let stream = TcpStream::connect(backend.bind_addr).await?;
        let mut framed = Framed::new(stream, MinecraftCodec::new());

        let hs = HandshakePacket {
            protocol_version: 765,
            server_address: "127.0.0.1".to_string(),
            server_port: backend.bind_addr.port(),
            next_state: NextState::Login,
        };
        framed
            .send(RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()))
            .await?;

        let uuid = offline_player_uuid("Legit_Tester");
        let ls = LoginStartPacket {
            username: "Legit_Tester".to_string(),
            player_uuid: Some(uuid),
            player_key: None,
        };
        framed
            .send(RawPacket::new(LoginStartPacket::PACKET_ID, ls.encode()))
            .await?;

        let req_raw = framed
            .next()
            .await
            .ok_or_else(|| anyhow::anyhow!("missing plugin request"))??;
        assert_eq!(req_raw.id(), LoginPluginRequestPacket::PACKET_ID);
        let req = LoginPluginRequestPacket::decode(req_raw.payload().clone())?;
        assert_eq!(req.channel, MODERN_FORWARDING_CHANNEL);

        let fwd_data = create_modern_forwarding_data(
            secret,
            "127.0.0.1",
            &PlayerProfile {
                id: uuid,
                name: "Legit_Tester".to_string(),
                properties: Vec::new(),
            },
            1,
        )?;
        let resp = LoginPluginResponsePacket {
            message_id: req.message_id,
            successful: true,
            data: fwd_data,
        };
        framed
            .send(RawPacket::new(
                LoginPluginResponsePacket::PACKET_ID,
                resp.encode(),
            ))
            .await?;

        let comp_raw = framed
            .next()
            .await
            .ok_or_else(|| anyhow::anyhow!("missing compression packet"))??;
        assert_eq!(comp_raw.id(), SetCompressionPacket::PACKET_ID);
        let comp = SetCompressionPacket::decode(comp_raw.payload().clone())?;
        assert_eq!(comp.threshold, 256);
        framed.codec_mut().set_compression(Some(256));

        let succ_raw = framed
            .next()
            .await
            .ok_or_else(|| anyhow::anyhow!("missing login success"))??;
        assert_eq!(succ_raw.id(), LoginSuccessPacket::PACKET_ID);

        framed.send(RawPacket::new(0x03, Bytes::new())).await?;
        let reg_raw = framed
            .next()
            .await
            .ok_or_else(|| anyhow::anyhow!("missing registry data"))??;
        assert_eq!(reg_raw.id(), CB_REGISTRY_DATA_765);

        let fin_raw = framed
            .next()
            .await
            .ok_or_else(|| anyhow::anyhow!("missing finish config"))??;
        assert_eq!(fin_raw.id(), CB_FINISH_CONFIG_765);

        framed
            .send(RawPacket::new(SB_FINISH_CONFIG_ACK_765, Bytes::new()))
            .await?;

        let join_raw = framed
            .next()
            .await
            .ok_or_else(|| anyhow::anyhow!("missing join game"))??;
        assert_eq!(join_raw.id(), CB_JOIN_GAME_765);

        let stats = fetch_mock_stats(backend.control_addr).await?;
        assert_eq!(stats.forwarding_verified, 1);
        assert_eq!(stats.forwarding_failed, 0);
        assert_eq!(stats.legit_connections, 1);

        backend.stop();
        Ok(())
    }

    #[test]
    fn test_prebuilt_chunk_frame_decodes_cleanly() -> Result<()> {
        let templates = MockTemplates::build(256)?;
        assert_eq!(templates.chunk_wire_frames.len(), 16);
        let mut decoder = MinecraftCodec::new();
        decoder.set_compression(Some(256));
        let mut buf = BytesMut::from(&templates.chunk_wire_frames[0][..]);
        let decoded = decoder
            .decode(&mut buf)?
            .ok_or_else(|| anyhow::anyhow!("expected decoded chunk packet"))?;
        assert_eq!(decoded.id(), CB_CHUNK_DATA_765);
        assert_eq!(decoded.payload().len(), 16384);
        Ok(())
    }
}
