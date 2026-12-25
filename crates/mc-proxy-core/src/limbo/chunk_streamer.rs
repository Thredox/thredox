use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use futures_util::SinkExt;
use mc_limbo::{
    encode_chunk_unload, encode_update_view_position, ChunkPos, VirtualWorld, WorldVersion,
};
use mc_protocol::MinecraftCodec;
use std::collections::{HashSet, VecDeque};
use tokio::net::TcpStream;
use tokio_util::codec::Framed;

/// Default chunks streamed per 50ms tick after immediate spawn chunks are sent.
pub const DEFAULT_CHUNKS_PER_TICK: usize = 12;
/// Core radius transmitted synchronously prior to `SynchronizePlayerPosition` (`-2..=2` = 25 chunks).
pub const IMMEDIATE_SPAWN_RADIUS: i32 = 2;

/// Tracks per-session loaded chunks, view distance clamping, distance sorting, and throttled streaming.
pub struct ChunkStreamer {
    center: ChunkPos,
    effective_vd: i32,
    client_vd: Option<u8>,
    chunks_per_tick: usize,
    loaded: HashSet<(i32, i32)>,
    pending: VecDeque<ChunkPos>,
    compression_threshold: Option<i32>,
}

impl ChunkStreamer {
    /// Creates a new streamer anchored at `center` with view distance clamped to client settings.
    pub fn new(
        center: ChunkPos,
        world: &VirtualWorld,
        client_vd: Option<u8>,
        chunks_per_tick: usize,
        compression_threshold: Option<i32>,
    ) -> Self {
        let effective_vd = compute_effective_vd(world, client_vd);
        Self {
            center,
            effective_vd,
            client_vd,
            chunks_per_tick: chunks_per_tick.max(1),
            loaded: HashSet::new(),
            pending: VecDeque::new(),
            compression_threshold,
        }
    }

    #[inline]
    pub const fn center(&self) -> ChunkPos {
        self.center
    }

    #[inline]
    pub const fn effective_view_distance(&self) -> i32 {
        self.effective_vd
    }

    #[inline]
    pub fn loaded_count(&self) -> usize {
        self.loaded.len()
    }

    #[inline]
    pub fn is_loaded(&self, pos: ChunkPos) -> bool {
        self.loaded.contains(&(pos.x, pos.z))
    }

    #[inline]
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    #[inline]
    pub fn set_compression_threshold(&mut self, threshold: Option<i32>) {
        self.compression_threshold = threshold;
    }

    /// Reinitializes chunk tracking for a new `VirtualWorld` while preserving client view-distance settings.
    pub fn reset_for_world(&mut self, center: ChunkPos, world: &VirtualWorld) {
        self.center = center;
        self.effective_vd = compute_effective_vd(world, self.client_vd);
        self.loaded.clear();
        self.pending.clear();
    }

    /// Updates client-requested view distance without emitting chunk packets yet.
    pub fn set_client_view_distance(&mut self, world: &VirtualWorld, client_vd: u8) {
        let clamped = client_vd.clamp(
            VirtualWorld::MIN_VIEW_DISTANCE,
            VirtualWorld::MAX_VIEW_DISTANCE,
        );
        self.client_vd = Some(clamped);
        self.effective_vd = compute_effective_vd(world, self.client_vd);
    }

    /// Unloads all tracked chunks cleanly for in-Play pre-1.20.2 world switches.
    pub async fn unload_all(
        &mut self,
        framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
        version: WorldVersion,
    ) -> Result<(), ProxyError> {
        self.pending.clear();
        if self.loaded.is_empty() {
            return Ok(());
        }
        let mut coords: Vec<(i32, i32)> = self.loaded.drain().collect();
        coords.sort_unstable();
        for (cx, cz) in coords {
            let pkt = encode_chunk_unload(ChunkPos::new(cx, cz), version);
            framed.feed(pkt).await.map_err(ProxyError::Protocol)?;
        }
        Ok(())
    }

    /// Streams core spawn chunks immediately (nearest-first), queuing remaining outer rings for tick streaming.
    pub async fn stream_initial_batch(
        &mut self,
        framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
        world: &VirtualWorld,
        version: WorldVersion,
    ) -> Result<(), ProxyError> {
        self.loaded.clear();
        self.pending.clear();
        self.effective_vd = compute_effective_vd(world, self.client_vd);

        let ordered = build_desired_chunk_list(self.center, self.effective_vd, world);
        let immediate_r = IMMEDIATE_SPAWN_RADIUS.min(self.effective_vd);
        let mut to_send = Vec::new();
        for pos in ordered {
            let cheb = (pos.x - self.center.x)
                .abs()
                .max((pos.z - self.center.z).abs());
            if cheb <= immediate_r {
                to_send.push(pos);
            } else {
                self.pending.push_back(pos);
            }
        }
        send_prepared_batch(
            framed,
            world,
            &to_send,
            &mut self.loaded,
            version,
            self.compression_threshold,
        )
        .await
    }

    /// Re-anchors the streamer to `new_center`, sending `SetCenterChunk` and unloading/queuing diffs cleanly.
    pub async fn update_center(
        &mut self,
        framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
        world: &VirtualWorld,
        new_center: ChunkPos,
        version: WorldVersion,
    ) -> Result<(), ProxyError> {
        let new_vd = compute_effective_vd(world, self.client_vd);
        if new_center == self.center && new_vd == self.effective_vd {
            return Ok(());
        }
        let center_moved = new_center != self.center;
        self.center = new_center;
        self.effective_vd = new_vd;

        if center_moved {
            if let Some(view_pkt) = encode_update_view_position(new_center, version) {
                framed.feed(view_pkt).await.map_err(ProxyError::Protocol)?;
            }
        }
        self.reconcile_and_pump(framed, world, version).await
    }

    /// Updates client-requested view distance from `ClientInformation` and adjusts loaded/pending chunks.
    pub async fn update_client_view_distance(
        &mut self,
        framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
        world: &VirtualWorld,
        client_vd: u8,
        version: WorldVersion,
    ) -> Result<(), ProxyError> {
        let prev_vd = self.effective_vd;
        self.set_client_view_distance(world, client_vd);
        if self.effective_vd == prev_vd {
            return Ok(());
        }
        self.reconcile_and_pump(framed, world, version).await
    }

    /// Streams up to `chunks_per_tick` queued chunks on each 50ms tick.
    pub async fn tick_pending(
        &mut self,
        framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
        world: &VirtualWorld,
        version: WorldVersion,
    ) -> Result<(), ProxyError> {
        let mut batch = Vec::with_capacity(self.chunks_per_tick);
        while batch.len() < self.chunks_per_tick {
            let Some(pos) = self.pending.pop_front() else {
                break;
            };
            if !self.loaded.contains(&(pos.x, pos.z)) {
                batch.push(pos);
            }
        }
        if batch.is_empty() {
            return Ok(());
        }
        send_prepared_batch(
            framed,
            world,
            &batch,
            &mut self.loaded,
            version,
            self.compression_threshold,
        )
        .await?;
        framed.flush().await.map_err(ProxyError::Protocol)?;
        Ok(())
    }

    /// Re-sends a single chunk if currently loaded in this player's view set (used after live world edits).
    pub async fn resend_if_loaded(
        &mut self,
        framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
        world: &VirtualWorld,
        pos: ChunkPos,
        version: WorldVersion,
    ) -> Result<(), ProxyError> {
        if !self.loaded.contains(&(pos.x, pos.z)) {
            return Ok(());
        }
        let prepared = world
            .prepared_chunk_packet(pos, version, self.compression_threshold, 6)
            .map_err(|e| ProxyError::Protocol(mc_protocol::ProtocolError::Custom(e.to_string())))?;
        framed
            .send(prepared.to_raw_packet())
            .await
            .map_err(ProxyError::Protocol)?;
        framed.flush().await.map_err(ProxyError::Protocol)?;
        Ok(())
    }

    async fn reconcile_and_pump(
        &mut self,
        framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
        world: &VirtualWorld,
        version: WorldVersion,
    ) -> Result<(), ProxyError> {
        let desired = build_desired_chunk_list(self.center, self.effective_vd, world);
        let desired_set: HashSet<(i32, i32)> = desired.iter().map(|p| (p.x, p.z)).collect();

        let to_unload: Vec<(i32, i32)> = self
            .loaded
            .iter()
            .copied()
            .filter(|coord| !desired_set.contains(coord))
            .collect();
        for (ux, uz) in to_unload {
            self.loaded.remove(&(ux, uz));
            let pkt = encode_chunk_unload(ChunkPos::new(ux, uz), version);
            framed.feed(pkt).await.map_err(ProxyError::Protocol)?;
        }

        self.pending.clear();
        for pos in desired {
            if !self.loaded.contains(&(pos.x, pos.z)) {
                self.pending.push_back(pos);
            }
        }
        self.tick_pending(framed, world, version).await
    }
}

pub(crate) fn compute_effective_vd(world: &VirtualWorld, client_vd: Option<u8>) -> i32 {
    let w_vd = i32::from(world.view_distance().clamp(
        VirtualWorld::MIN_VIEW_DISTANCE,
        VirtualWorld::MAX_VIEW_DISTANCE,
    ));
    match client_vd {
        Some(c) => w_vd.min(i32::from(c.clamp(
            VirtualWorld::MIN_VIEW_DISTANCE,
            VirtualWorld::MAX_VIEW_DISTANCE,
        ))),
        None => w_vd,
    }
}

fn build_desired_chunk_list(
    center: ChunkPos,
    effective_vd: i32,
    world: &VirtualWorld,
) -> Vec<ChunkPos> {
    let mut set =
        HashSet::with_capacity(((effective_vd * 2 + 1) * (effective_vd * 2 + 1)) as usize);
    for dx in -effective_vd..=effective_vd {
        for dz in -effective_vd..=effective_vd {
            set.insert((center.x + dx, center.z + dz));
        }
    }

    // Include Sodium 3x3 neighbor halo around any populated chunk intersecting the active view window.
    let halo_limit = effective_vd + 1;
    for pop in world.populated_chunk_positions() {
        let cheb = (pop.x - center.x).abs().max((pop.z - center.z).abs());
        if cheb <= effective_vd {
            for dx in -1..=1 {
                for dz in -1..=1 {
                    let nx = pop.x + dx;
                    let nz = pop.z + dz;
                    if (nx - center.x).abs().max((nz - center.z).abs()) <= halo_limit {
                        set.insert((nx, nz));
                    }
                }
            }
        }
    }

    let mut list: Vec<ChunkPos> = set.into_iter().map(|(x, z)| ChunkPos::new(x, z)).collect();
    list.sort_by_key(|pos| {
        let dx = i64::from(pos.x - center.x);
        let dz = i64::from(pos.z - center.z);
        (dx * dx + dz * dz, dx.abs() + dz.abs(), pos.x, pos.z)
    });
    list
}

async fn send_prepared_batch(
    framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    world: &VirtualWorld,
    batch: &[ChunkPos],
    loaded: &mut HashSet<(i32, i32)>,
    version: WorldVersion,
    compression_threshold: Option<i32>,
) -> Result<(), ProxyError> {
    for &pos in batch {
        let prepared = world
            .prepared_chunk_packet(pos, version, compression_threshold, 6)
            .map_err(|e| ProxyError::Protocol(mc_protocol::ProtocolError::Custom(e.to_string())))?;
        loaded.insert((pos.x, pos.z));
        framed
            .feed(prepared.to_raw_packet())
            .await
            .map_err(ProxyError::Protocol)?;
    }
    Ok(())
}
