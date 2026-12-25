#![no_main]

use bytes::BytesMut;
use libfuzzer_sys::fuzz_target;
use mc_protocol::{peek_varint, peek_varlong, read_varint, read_varlong, MinecraftCodec};
use tokio_util::codec::Decoder;

fuzz_target!(|data: &[u8]| {
    // 1. Fuzz VarInt
    let _ = peek_varint(data);
    let mut buf = data;
    let _ = read_varint(&mut buf);

    // 2. Fuzz VarLong
    let _ = peek_varlong(data);
    let mut buf = data;
    let _ = read_varlong(&mut buf);

    // 3. Fuzz MinecraftCodec uncompressed framing
    let mut codec = MinecraftCodec::new();
    let mut stream_buf = BytesMut::from(data);
    while let Ok(Some(_)) = codec.decode(&mut stream_buf) {}

    // 4. Fuzz MinecraftCodec compressed framing
    let mut comp_codec = MinecraftCodec::new();
    comp_codec.set_compression(Some(256));
    let mut comp_buf = BytesMut::from(data);
    while let Ok(Some(_)) = comp_codec.decode(&mut comp_buf) {}
});
