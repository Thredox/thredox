use std::io::Write;

use flate2::write::ZlibEncoder;
use flate2::Compression;
use mc_protocol::nbt::{encode_nbt_compound, NbtTag};
use mc_protocol::{write_varint, PacketRegistry, RawPacket};

use crate::error::LimboResult;
use crate::storage::BlockStoragePaletted;
use crate::types::{ChunkPos, WorldVersion};
use crate::world::{ChunkSnapshot, VirtualWorld};

/// Encodes a `ChunkData` (`1.7`–`1.17`) or `ChunkDataWithLight` (`1.18`–`26.3`) `RawPacket`.
pub fn encode_chunk_data(
    snapshot: &ChunkSnapshot,
    world: &VirtualWorld,
    version: WorldVersion,
) -> LimboResult<RawPacket> {
    let has_skylight = world.dimension().has_skylight();
    let p = version.protocol();
    let mut payload = Vec::with_capacity(4096);

    payload.extend_from_slice(&snapshot.pos().x.to_be_bytes());
    payload.extend_from_slice(&snapshot.pos().z.to_be_bytes());

    let legacy_mask = snapshot.legacy_section_mask();

    if !version.uses_chunk_with_light() {
        // Non-zero wire_mask avoids client-side void chunk unloading edge cases on 1.7 - 1.17.1.
        let wire_mask = if legacy_mask == 0 { 1 } else { legacy_mask };
        if p >= 755 {
            // 1.17 - 1.17.1 bitset mask
            write_varint(&mut payload, 1);
            payload.extend_from_slice(&(u64::from(wire_mask) as i64).to_be_bytes());
        } else {
            payload.push(1); // fullChunk = true
            if (735..751).contains(&p) {
                payload.push(1); // ignore old data (1.16 - 1.16.1)
            }
            if version.is_1_7() || p == 47 {
                payload.extend_from_slice(&(wire_mask as u16).to_be_bytes());
            } else {
                write_varint(&mut payload, wire_mask as i32);
            }
        }
    }

    if p >= 477 {
        write_heightmaps(&mut payload, snapshot, version)?;
    }

    if (573..757).contains(&p) {
        let col_biomes = snapshot.column_biomes_1024(version);
        col_biomes.write_column_wire(&mut payload, version)?;
    }

    let section_data = build_chunk_data_bytes(snapshot, has_skylight, version)?;
    if version.is_1_7() {
        payload.extend_from_slice(&0u16.to_be_bytes()); // extended bitmask
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(&section_data)?;
        let compressed = encoder.finish()?;
        payload.extend_from_slice(&(compressed.len() as i32).to_be_bytes());
        payload.extend_from_slice(&compressed);
    } else {
        write_varint(&mut payload, section_data.len() as i32);
        payload.extend_from_slice(&section_data);

        if p >= 110 {
            let block_entities = snapshot.block_entities();
            write_varint(&mut payload, block_entities.len() as i32);
            for be in block_entities {
                be.encode_chunk_entry(&mut payload, version)?;
            }
        }

        if version.uses_chunk_with_light() {
            encode_chunk_light_section(&mut payload, snapshot, version);
        }
    }

    Ok(RawPacket::new(
        PacketRegistry::clientbound_chunk_data(p),
        payload,
    ))
}

/// Encodes `ForgetLevelChunk` (`ChunkUnload`) across `1.7.2`–`26.3`.
pub fn encode_chunk_unload(pos: ChunkPos, version: WorldVersion) -> RawPacket {
    let p = version.protocol();
    let mut payload = Vec::with_capacity(16);
    if p <= 47 {
        payload.extend_from_slice(&pos.x.to_be_bytes());
        payload.extend_from_slice(&pos.z.to_be_bytes());
        payload.push(1);
        payload.extend_from_slice(&0u16.to_be_bytes());
        if p == 47 {
            write_varint(&mut payload, 0);
        } else {
            payload.extend_from_slice(&0u16.to_be_bytes());
            payload.extend_from_slice(&0i32.to_be_bytes());
        }
    } else if !version.has_configuration_state() {
        payload.extend_from_slice(&pos.x.to_be_bytes());
        payload.extend_from_slice(&pos.z.to_be_bytes());
    } else {
        payload.extend_from_slice(&pos.packed_i64().to_be_bytes());
    }
    RawPacket::new(PacketRegistry::clientbound_chunk_unload(p), payload)
}

fn write_heightmaps(
    buf: &mut Vec<u8>,
    snapshot: &ChunkSnapshot,
    version: WorldVersion,
) -> LimboResult<()> {
    let (ws, mb) = snapshot.encode_heightmap_longs(version)?;
    let ws_i64: Vec<i64> = ws.into_iter().map(|w| w as i64).collect();
    let mb_i64: Vec<i64> = mb.into_iter().map(|w| w as i64).collect();

    if version.omits_long_array_length_prefix() {
        write_varint(buf, 2);
        write_varint(buf, 1); // WORLD_SURFACE
        write_varint(buf, ws_i64.len() as i32);
        for w in &ws_i64 {
            buf.extend_from_slice(&w.to_be_bytes());
        }
        write_varint(buf, 4); // MOTION_BLOCKING
        write_varint(buf, mb_i64.len() as i32);
        for w in &mb_i64 {
            buf.extend_from_slice(&w.to_be_bytes());
        }
    } else {
        let compound = vec![
            ("MOTION_BLOCKING".to_string(), NbtTag::LongArray(mb_i64)),
            ("WORLD_SURFACE".to_string(), NbtTag::LongArray(ws_i64)),
        ];
        let is_named = !version.has_configuration_state();
        buf.extend_from_slice(&encode_nbt_compound(&compound, is_named));
    }
    Ok(())
}

fn build_chunk_data_bytes(
    snapshot: &ChunkSnapshot,
    has_skylight: bool,
    version: WorldVersion,
) -> LimboResult<Vec<u8>> {
    let mut data = Vec::with_capacity(4096);
    let p = version.protocol();

    if version.uses_chunk_with_light() {
        let sections = snapshot.sections();
        let air_storage = BlockStoragePaletted::new(version, 0);
        for (sec_idx, maybe_sec) in sections.iter().enumerate() {
            match maybe_sec {
                Some(sec) => {
                    data.extend_from_slice(&(sec.non_air_count() as i16).to_be_bytes());
                    if version.uses_fluid_count_in_section() {
                        data.extend_from_slice(&(sec.fluid_count() as i16).to_be_bytes());
                    }
                    sec.to_storage_paletted(version)?.write_wire(&mut data)?;
                }
                None => {
                    data.extend_from_slice(&0i16.to_be_bytes());
                    if version.uses_fluid_count_in_section() {
                        data.extend_from_slice(&0i16.to_be_bytes());
                    }
                    air_storage.write_wire(&mut data)?;
                }
            }
            snapshot
                .section_biome_storage(sec_idx, version)?
                .write_wire(&mut data);
        }
        return Ok(data);
    }

    let legacy_mask = snapshot.legacy_section_mask();

    let mut active_indices: Vec<Option<usize>> = Vec::new();
    for bit in 0..16 {
        if (legacy_mask & (1 << bit)) != 0 || (legacy_mask == 0 && bit == 0) {
            // Match non-zero wire_mask fallback section 0 on pre-1.18 void chunks.
            active_indices.push(snapshot.legacy_section_source_index(bit));
        }
    }

    let sections = snapshot.sections();
    let lights = snapshot.lights();
    let mut fallback_block_light = [0u8; 2048];
    let fallback_sky_light = [0xFFu8; 2048];
    let sky_bytes_default: &[u8] = if has_skylight {
        &fallback_sky_light
    } else {
        fallback_block_light.fill(0);
        &fallback_block_light
    };

    if version.is_1_7() {
        let mut storages17 = Vec::with_capacity(active_indices.len());
        for &idx_opt in &active_indices {
            let st = match idx_opt
                .and_then(|idx| sections.get(idx))
                .and_then(|s| s.as_ref())
            {
                Some(sec) => sec.to_storage_17(version)?,
                None => crate::storage::BlockStorage17::new(),
            };
            storages17.push((idx_opt, st));
        }
        for (_, st) in &storages17 {
            st.write_pass_1_7(&mut data, 0)?;
        }
        for (_, st) in &storages17 {
            st.write_pass_1_7(&mut data, 1)?;
        }
        for (idx_opt, _) in &storages17 {
            let bytes = idx_opt
                .and_then(|idx| lights.get(idx + 1))
                .map_or(&fallback_block_light[..], |l| l.block_light.as_bytes());
            data.extend_from_slice(bytes);
        }
        if has_skylight {
            for (idx_opt, _) in &storages17 {
                let bytes = idx_opt
                    .and_then(|idx| lights.get(idx + 1))
                    .map_or(sky_bytes_default, |l| l.sky_light.as_bytes());
                data.extend_from_slice(bytes);
            }
        }
    } else if p == 47 {
        for &idx_opt in &active_indices {
            let st = match idx_opt
                .and_then(|idx| sections.get(idx))
                .and_then(|s| s.as_ref())
            {
                Some(sec) => sec.to_storage_17(version)?,
                None => crate::storage::BlockStorage17::new(),
            };
            st.write_1_8(&mut data);
        }
        for &idx_opt in &active_indices {
            let bytes = idx_opt
                .and_then(|idx| lights.get(idx + 1))
                .map_or(&fallback_block_light[..], |l| l.block_light.as_bytes());
            data.extend_from_slice(bytes);
        }
        if has_skylight {
            for &idx_opt in &active_indices {
                let bytes = idx_opt
                    .and_then(|idx| lights.get(idx + 1))
                    .map_or(sky_bytes_default, |l| l.sky_light.as_bytes());
                data.extend_from_slice(bytes);
            }
        }
    } else {
        for &idx_opt in &active_indices {
            match idx_opt
                .and_then(|idx| sections.get(idx))
                .and_then(|s| s.as_ref())
            {
                Some(sec) => {
                    if p >= 477 {
                        data.extend_from_slice(&(sec.non_air_count() as i16).to_be_bytes());
                    }
                    sec.to_storage_paletted(version)?.write_wire(&mut data)?;
                }
                None => {
                    if p >= 477 {
                        data.extend_from_slice(&0i16.to_be_bytes());
                    }
                    BlockStoragePaletted::new(version, 0).write_wire(&mut data)?;
                }
            }
            if p < 477 {
                let block_bytes = idx_opt
                    .and_then(|idx| lights.get(idx + 1))
                    .map_or(&fallback_block_light[..], |l| l.block_light.as_bytes());
                data.extend_from_slice(block_bytes);
                if has_skylight {
                    let sky_bytes = idx_opt
                        .and_then(|idx| lights.get(idx + 1))
                        .map_or(sky_bytes_default, |l| l.sky_light.as_bytes());
                    data.extend_from_slice(sky_bytes);
                }
            }
        }
    }

    if p < 573 {
        let col_biomes = snapshot.column_biomes_legacy(version);
        col_biomes.write_column_wire(&mut data, version)?;
    }

    Ok(data)
}

fn encode_chunk_light_section(buf: &mut Vec<u8>, snapshot: &ChunkSnapshot, version: WorldVersion) {
    let lights = snapshot.lights();
    let light_mask_words = build_full_bitset_words(lights.len());
    if version.protocol() < 763 {
        buf.push(1); // trust_edges = true (pre-1.20)
    }

    write_bitset(buf, &light_mask_words, version);
    write_bitset(buf, &light_mask_words, version);
    write_bitset(buf, &[], version);
    write_bitset(buf, &[], version);

    write_varint(buf, lights.len() as i32);
    for light in lights {
        write_varint(buf, 2048);
        buf.extend_from_slice(light.sky_light.as_bytes());
    }

    write_varint(buf, lights.len() as i32);
    for light in lights {
        write_varint(buf, 2048);
        buf.extend_from_slice(light.block_light.as_bytes());
    }
}

fn build_full_bitset_words(bit_count: usize) -> Vec<u64> {
    if bit_count == 0 {
        return Vec::new();
    }
    let word_count = bit_count.div_ceil(64);
    let mut words = vec![u64::MAX; word_count];
    let rem = bit_count & 63;
    if rem != 0 {
        if let Some(last) = words.last_mut() {
            *last = (1u64 << rem) - 1;
        }
    }
    words
}

/// Encodes a `BitSet` using `VarInt(long_len) + longs` before `26.3` or Java `BitSet.toByteArray()` on `26.3+`.
pub fn write_bitset(buf: &mut Vec<u8>, words: &[u64], version: WorldVersion) {
    if version.uses_26_3_layout() {
        let mut bytes = Vec::with_capacity(words.len() * 8);
        for &w in words {
            bytes.extend_from_slice(&w.to_le_bytes());
        }
        while bytes.last() == Some(&0) {
            bytes.pop();
        }
        write_varint(buf, bytes.len() as i32);
        buf.extend_from_slice(&bytes);
    } else {
        let mut trimmed_len = words.len();
        while trimmed_len > 0 && words[trimmed_len - 1] == 0 {
            trimmed_len -= 1;
        }
        write_varint(buf, trimmed_len as i32);
        for &w in &words[..trimmed_len] {
            buf.extend_from_slice(&w.to_be_bytes());
        }
    }
}
