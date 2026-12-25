use crate::session::state_tracker::SessionStateTracker;
use mc_protocol::{PacketRegistry, RawPacket};

/// Tracks BossBars, Scoreboards, and TabList entries from clientbound backend packets.
pub fn track_clientbound_play_packet(
    tracker: &SessionStateTracker,
    pkt: &RawPacket,
    protocol_version: i32,
) {
    // 1. BossBar tracking
    if let Some(bb_id) = PacketRegistry::clientbound_bossbar(protocol_version) {
        if pkt.id() == bb_id && pkt.payload().len() >= 17 {
            let mut s = &pkt.payload()[..];
            if let Ok(bb_uuid) = mc_protocol::read_uuid(&mut s) {
                let action = mc_protocol::read_varint(&mut s).unwrap_or(-1);
                if action == 0 {
                    tracker
                        .bossbars
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(bb_uuid);
                } else if action == 1 {
                    tracker
                        .bossbars
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .retain(|u| u != &bb_uuid);
                }
            }
        }
    }

    // 2. Scoreboard Objective & Teams tracking (pre-1.20.2)
    // Track scoreboard objectives and teams across all versions so InPlay mode (>= 764) can also clean them up.
    track_scoreboard(tracker, pkt, protocol_version);

    // 3. TabList PlayerInfo tracking
    let player_remove_id = PacketRegistry::clientbound_player_remove(protocol_version);
    if protocol_version >= 761 {
        track_modern_player_info(tracker, pkt, protocol_version, player_remove_id);
    } else if protocol_version >= 47 {
        track_legacy_player_info(tracker, pkt, protocol_version, player_remove_id);
    } else {
        track_1_7_player_info(tracker, pkt, player_remove_id);
    }
}

fn track_1_7_player_info(tracker: &SessionStateTracker, pkt: &RawPacket, player_info_id: i32) {
    if pkt.id() != player_info_id {
        return;
    }
    let mut s = &pkt.payload()[..];
    if let Ok(name) = mc_protocol::read_string(&mut s, 16) {
        if let Some(&online_byte) = s.first() {
            if online_byte != 0 {
                tracker.track_legacy_player(name);
            } else {
                tracker.untrack_legacy_player(&name);
            }
        }
    }
}

fn track_scoreboard(tracker: &SessionStateTracker, pkt: &RawPacket, protocol_version: i32) {
    if let Some(obj_id) = PacketRegistry::clientbound_scoreboard_objective(protocol_version) {
        if pkt.id() == obj_id && !pkt.payload().is_empty() {
            let mut s = &pkt.payload()[..];
            if let Ok(name) = mc_protocol::read_string(&mut s, 32767) {
                if protocol_version < 47 && mc_protocol::read_string(&mut s, 32767).is_err() {
                    return;
                }
                if !s.is_empty() {
                    let mode = s[0];
                    if mode == 0 {
                        tracker.track_scoreboard_objective(name);
                    } else if mode == 1 {
                        tracker.untrack_scoreboard_objective(&name);
                    }
                }
            }
        }
    }

    if let Some(team_id) = PacketRegistry::clientbound_scoreboard_teams(protocol_version) {
        if pkt.id() == team_id && !pkt.payload().is_empty() {
            let mut s = &pkt.payload()[..];
            if let Ok(name) = mc_protocol::read_string(&mut s, 32767) {
                if !s.is_empty() {
                    let mode = s[0];
                    if mode == 0 {
                        tracker.track_scoreboard_team(name);
                    } else if mode == 1 {
                        tracker.untrack_scoreboard_team(&name);
                    }
                }
            }
        }
    }
}

fn skip_len_prefixed_bytes(slice: &mut &[u8], max_bytes: usize) -> bool {
    let Ok(len) = mc_protocol::read_varint(slice) else {
        return false;
    };
    if len < 0 {
        return false;
    }
    let len_usize = len as usize;
    if len_usize > max_bytes || slice.len() < len_usize {
        return false;
    }
    *slice = &slice[len_usize..];
    true
}

fn skip_mc_string(slice: &mut &[u8], max_chars: usize) -> bool {
    skip_len_prefixed_bytes(slice, max_chars.saturating_mul(4))
}

fn skip_player_properties(slice: &mut &[u8]) -> bool {
    let Ok(prop_count) = mc_protocol::read_varint(slice) else {
        return false;
    };
    if prop_count < 0 || (prop_count as usize) > slice.len() / 3 {
        return false;
    }
    for _ in 0..prop_count {
        if !skip_mc_string(slice, 32767) || !skip_mc_string(slice, 32767) || slice.is_empty() {
            return false;
        }
        let is_signed = slice[0] != 0;
        *slice = &slice[1..];
        if is_signed && !skip_mc_string(slice, 32767) {
            return false;
        }
    }
    true
}

fn track_modern_player_info(
    tracker: &SessionStateTracker,
    pkt: &RawPacket,
    protocol_version: i32,
    player_remove_id: i32,
) {
    if pkt.id() == player_remove_id {
        let mut s = &pkt.payload()[..];
        if let Ok(count) = mc_protocol::read_varint(&mut s) {
            if count > 0 {
                let capped = (count as usize).min(s.len() / 16);
                for _ in 0..capped {
                    let Ok(u) = mc_protocol::read_uuid(&mut s) else {
                        break;
                    };
                    tracker.untrack_player(&u);
                }
            }
        }
    }

    let player_info_update_id = PacketRegistry::clientbound_player_info_update(protocol_version);
    if pkt.id() != player_info_update_id {
        return;
    }

    let s = &pkt.payload()[..];
    if s.is_empty() {
        return;
    }
    let actions = s[0];
    let mut cur_slice = &s[1..];
    let Ok(count) = mc_protocol::read_varint(&mut cur_slice) else {
        return;
    };
    if count <= 0 {
        return;
    }

    let max_entries = cur_slice.len() / 16;
    for _ in 0..(count as usize).min(max_entries) {
        let Ok(u) = mc_protocol::read_uuid(&mut cur_slice) else {
            break;
        };
        if (actions & 0x01) != 0 {
            tracker.track_player(u);
            if !skip_mc_string(&mut cur_slice, 16) || !skip_player_properties(&mut cur_slice) {
                break;
            }
        }
        if (actions & 0x02) != 0 {
            if cur_slice.is_empty() {
                break;
            }
            let has_sig = cur_slice[0] != 0;
            cur_slice = &cur_slice[1..];
            if has_sig {
                if mc_protocol::read_uuid(&mut cur_slice).is_err() || cur_slice.len() < 8 {
                    break;
                }
                cur_slice = &cur_slice[8..];
                if !skip_len_prefixed_bytes(&mut cur_slice, 4096)
                    || !skip_len_prefixed_bytes(&mut cur_slice, 4096)
                {
                    break;
                }
            }
        }
        if (actions & 0x04) != 0 && mc_protocol::read_varint(&mut cur_slice).is_err() {
            break;
        }
        if (actions & 0x08) != 0 {
            if cur_slice.is_empty() {
                break;
            }
            cur_slice = &cur_slice[1..];
        }
        if (actions & 0x10) != 0 && mc_protocol::read_varint(&mut cur_slice).is_err() {
            break;
        }
        if (actions & 0x20) != 0 {
            if cur_slice.is_empty() {
                break;
            }
            let has_display_name = cur_slice[0] != 0;
            cur_slice = &cur_slice[1..];
            if has_display_name {
                if protocol_version >= 765 {
                    if mc_protocol::skip_anonymous_nbt(&mut cur_slice).is_err() {
                        break;
                    }
                } else if !skip_mc_string(&mut cur_slice, 262_144) {
                    break;
                }
            }
        }
        if protocol_version >= 768
            && (actions & 0x40) != 0
            && mc_protocol::read_varint(&mut cur_slice).is_err()
        {
            break;
        }
        if protocol_version >= 769 && (actions & 0x80) != 0 {
            if cur_slice.is_empty() {
                break;
            }
            cur_slice = &cur_slice[1..];
        }
    }
}

fn track_legacy_player_info(
    tracker: &SessionStateTracker,
    pkt: &RawPacket,
    protocol_version: i32,
    player_remove_id: i32,
) {
    if pkt.id() != player_remove_id {
        return;
    }
    let mut s = &pkt.payload()[..];
    let (Ok(action), Ok(count)) = (
        mc_protocol::read_varint(&mut s),
        mc_protocol::read_varint(&mut s),
    ) else {
        return;
    };
    if count <= 0 {
        return;
    }
    for _ in 0..(count as usize).min(s.len() / 16) {
        let Ok(u) = mc_protocol::read_uuid(&mut s) else {
            break;
        };
        match action {
            0 => {
                tracker.track_player(u);
                if !skip_mc_string(&mut s, 16) || !skip_player_properties(&mut s) {
                    break;
                }
                if mc_protocol::read_varint(&mut s).is_err()
                    || mc_protocol::read_varint(&mut s).is_err()
                {
                    break;
                }
                if s.is_empty() {
                    break;
                }
                let has_display_name = s[0] != 0;
                s = &s[1..];
                if has_display_name && !skip_mc_string(&mut s, 262_144) {
                    break;
                }
                if protocol_version >= 759 {
                    if s.is_empty() {
                        break;
                    }
                    let has_sig = s[0] != 0;
                    s = &s[1..];
                    if has_sig {
                        if s.len() < 8 {
                            break;
                        }
                        s = &s[8..];
                        if !skip_len_prefixed_bytes(&mut s, 4096)
                            || !skip_len_prefixed_bytes(&mut s, 4096)
                        {
                            break;
                        }
                    }
                }
            }
            1 | 2 => {
                if mc_protocol::read_varint(&mut s).is_err() {
                    break;
                }
            }
            3 => {
                if s.is_empty() {
                    break;
                }
                let has_display_name = s[0] != 0;
                s = &s[1..];
                if has_display_name && !skip_mc_string(&mut s, 262_144) {
                    break;
                }
            }
            4 => {
                tracker.untrack_player(&u);
            }
            _ => break,
        }
    }
}
