use crate::error::ProxyError;
use bytes::BytesMut;
use mc_protocol::{MinecraftCodec, RawPacket};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use tokio::net::TcpStream;
use tokio_util::codec::Framed;
use uuid::Uuid;

/// Records a pending `1.20.3+` resource pack UUID and its SHA-1 hash before client response.
pub(crate) fn record_pending_pack(
    tracked_packs: &Arc<Mutex<HashSet<Uuid>>>,
    pack_hashes: &Arc<Mutex<HashMap<Uuid, String>>>,
    pack_uuid: Uuid,
    hash: String,
) {
    tracked_packs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(pack_uuid);
    if !hash.is_empty() {
        pack_hashes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(pack_uuid, hash);
    }
}

/// Updates applied/tracked resource packs from a client `ResourcePackResponse` status.
pub(crate) fn record_pack_response_status(
    tracked_packs: &Arc<Mutex<HashSet<Uuid>>>,
    pack_hashes: &Arc<Mutex<HashMap<Uuid, String>>>,
    applied_hashes: &Arc<Mutex<HashSet<String>>>,
    pack_uuid: Option<Uuid>,
    legacy_hash: Option<&str>,
    status: i32,
) {
    // 0 = SUCCESSFULLY_LOADED; 1/2/5/6/7 = DECLINED / FAILED_DOWNLOAD / INVALID_URL / FAILED_RELOAD / DISCARDED
    if status == 0 {
        if let Some(uuid) = pack_uuid {
            tracked_packs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(uuid);
            let hash_opt = pack_hashes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&uuid)
                .cloned();
            if let Some(hash) = hash_opt {
                if !hash.is_empty() {
                    applied_hashes
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(hash);
                }
            }
        } else if let Some(hash) = legacy_hash {
            if !hash.is_empty() {
                applied_hashes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(hash.to_string());
            }
        }
    } else if matches!(status, 1 | 2 | 5 | 6 | 7) {
        if let Some(uuid) = pack_uuid {
            remove_tracked_pack(tracked_packs, pack_hashes, applied_hashes, uuid);
        }
    }
}

/// Removes one or all tracked resource packs and cleans `applied_hashes` on `ResourcePackPop`.
pub(crate) fn apply_resource_pack_pop(
    tracked_packs: &Arc<Mutex<HashSet<Uuid>>>,
    pack_hashes: &Arc<Mutex<HashMap<Uuid, String>>>,
    applied_hashes: &Arc<Mutex<HashSet<String>>>,
    payload: &[u8],
) {
    let mut s = payload;
    if !s.is_empty() && s[0] != 0 {
        s = &s[1..];
        if let Ok(pack_uuid) = mc_protocol::read_uuid(&mut s) {
            remove_tracked_pack(tracked_packs, pack_hashes, applied_hashes, pack_uuid);
        }
    } else {
        tracked_packs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        pack_hashes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        applied_hashes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

fn remove_tracked_pack(
    tracked_packs: &Arc<Mutex<HashSet<Uuid>>>,
    pack_hashes: &Arc<Mutex<HashMap<Uuid, String>>>,
    applied_hashes: &Arc<Mutex<HashSet<String>>>,
    pack_uuid: Uuid,
) {
    tracked_packs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&pack_uuid);
    let removed_hash = pack_hashes
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&pack_uuid);
    if let Some(hash) = removed_hash {
        let still_used = pack_hashes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .any(|h| h == &hash);
        if !still_used {
            applied_hashes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&hash);
        }
    }
}

/// Sends synthetic `[3 (ACCEPTED), 0 (SUCCESSFULLY_LOADED)]` responses for deduplicated packs.
pub(crate) async fn send_already_applied_pack_responses(
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    resp_id: i32,
    pack_uuid: Uuid,
) -> Result<(), ProxyError> {
    for st in [3, 0] {
        let mut b = BytesMut::new();
        mc_protocol::write_uuid(&mut b, pack_uuid);
        mc_protocol::write_varint(&mut b, st);
        futures_util::SinkExt::send(&mut *backend_framed, RawPacket::new(resp_id, b.freeze()))
            .await
            .map_err(ProxyError::Protocol)?;
    }
    Ok(())
}
