use std::hint::black_box;

use bytes::{Bytes, BytesMut};
use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};
use mc_protocol::{
    compress, decompress, peek_varint, write_varint, Aes128Cfb8Decryptor, Aes128Cfb8Encryptor,
    MinecraftCodec, RawPacket,
};
use tokio_util::codec::{Decoder, Encoder};

fn bench_varint(c: &mut Criterion) {
    let mut group = c.benchmark_group("varint");

    let test_values = [0, 127, 128, 255, 2097151, -1, i32::MAX, i32::MIN];
    for &val in &test_values {
        group.bench_with_input(BenchmarkId::new("encode", val), &val, |b, &val| {
            let mut buf = BytesMut::with_capacity(5);
            b.iter(|| {
                buf.clear();
                write_varint(black_box(&mut buf), black_box(val));
            });
        });

        let mut encoded = BytesMut::with_capacity(5);
        write_varint(&mut encoded, val);
        let encoded_bytes = encoded.freeze();

        group.bench_with_input(
            BenchmarkId::new("decode", val),
            &encoded_bytes,
            |b, bytes| {
                b.iter(|| {
                    let _ = peek_varint(black_box(bytes));
                });
            },
        );
    }
    group.finish();
}

fn bench_framing(c: &mut Criterion) {
    let mut group = c.benchmark_group("framing");

    let payload_sizes = [64, 512, 4096, 65536];
    for &size in &payload_sizes {
        let payload = vec![0x42u8; size];
        let packet = RawPacket::new(0x0F, Bytes::from(payload));

        group.throughput(Throughput::Bytes(size as u64));

        // Uncompressed Encode
        group.bench_with_input(
            BenchmarkId::new("encode_uncompressed", size),
            &packet,
            |b, packet| {
                let mut codec = MinecraftCodec::new();
                let mut dst = BytesMut::with_capacity(size + 16);
                b.iter(|| {
                    dst.clear();
                    codec.encode(black_box(packet.clone()), &mut dst).unwrap();
                });
            },
        );

        // Uncompressed Decode
        let mut codec = MinecraftCodec::new();
        let mut encoded = BytesMut::new();
        codec.encode(packet.clone(), &mut encoded).unwrap();
        let frame_bytes = encoded.freeze();

        group.bench_with_input(
            BenchmarkId::new("decode_uncompressed", size),
            &frame_bytes,
            |b, frame| {
                let mut codec = MinecraftCodec::new();
                b.iter(|| {
                    let mut src = BytesMut::from(&frame[..]);
                    let _ = codec.decode(&mut src).unwrap();
                });
            },
        );
    }
    group.finish();
}

fn bench_compression(c: &mut Criterion) {
    let mut group = c.benchmark_group("compression");

    let sizes = [1024, 16384, 65536];
    for &size in &sizes {
        let payload = vec![0x33u8; size];
        group.throughput(Throughput::Bytes(size as u64));

        group.bench_with_input(
            BenchmarkId::new("zlib_compress", size),
            &payload,
            |b, data| {
                b.iter(|| {
                    let _ = compress(black_box(data), 6).unwrap();
                });
            },
        );

        let compressed = compress(&payload, 6).unwrap();
        group.bench_with_input(
            BenchmarkId::new("zlib_decompress", size),
            &compressed,
            |b, comp| {
                b.iter(|| {
                    let _ = decompress(black_box(comp), size, size * 2).unwrap();
                });
            },
        );
    }
    group.finish();
}

fn bench_aes128_cfb8(c: &mut Criterion) {
    let mut group = c.benchmark_group("encryption");

    let sizes = [1024, 16384, 65536, 1048576]; // up to 1 MB
    let key = [0x42u8; 16];
    let iv = [0x24u8; 16];

    for &size in &sizes {
        group.throughput(Throughput::Bytes(size as u64));

        group.bench_with_input(
            BenchmarkId::new("aes128_cfb8_encrypt", size),
            &size,
            |b, &s| {
                let mut encryptor = Aes128Cfb8Encryptor::new(&key, &iv);
                let mut buffer = vec![0x55u8; s];
                b.iter(|| {
                    encryptor.encrypt(black_box(&mut buffer));
                });
            },
        );

        group.bench_with_input(
            BenchmarkId::new("aes128_cfb8_decrypt", size),
            &size,
            |b, &s| {
                let mut decryptor = Aes128Cfb8Decryptor::new(&key, &iv);
                let mut buffer = vec![0x55u8; s];
                b.iter(|| {
                    decryptor.decrypt(black_box(&mut buffer));
                });
            },
        );
    }
    group.finish();
}

criterion_group!(
    benches,
    bench_varint,
    bench_framing,
    bench_compression,
    bench_aes128_cfb8
);
criterion_main!(benches);
