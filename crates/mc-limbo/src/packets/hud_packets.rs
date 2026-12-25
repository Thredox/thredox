use mc_protocol::{write_string, write_varint, PacketRegistry, RawPacket};

use crate::item::write_chat_component;
use crate::types::WorldVersion;

/// Sidebar display slot ID across Minecraft `1.7.2..=26.3`.
pub const DISPLAY_SLOT_SIDEBAR: i32 = 1;

/// Minecraft BossBar color enum (`0..=6`).
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BossBarColor {
    Pink = 0,
    Blue = 1,
    Red = 2,
    Green = 3,
    Yellow = 4,
    Purple = 5,
    White = 6,
}

impl BossBarColor {
    /// Converts a raw protocol integer (`0..=6`) to a `BossBarColor`.
    pub fn from_i32(value: i32) -> Option<Self> {
        match value {
            0 => Some(Self::Pink),
            1 => Some(Self::Blue),
            2 => Some(Self::Red),
            3 => Some(Self::Green),
            4 => Some(Self::Yellow),
            5 => Some(Self::Purple),
            6 => Some(Self::White),
            _ => None,
        }
    }
}

/// Minecraft BossBar segment overlay style (`0..=4`).
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BossBarDivision {
    NoDivision = 0,
    SixNotches = 1,
    TenNotches = 2,
    TwelveNotches = 3,
    TwentyNotches = 4,
}

impl BossBarDivision {
    /// Converts a raw protocol integer (`0..=4`) to a `BossBarDivision`.
    pub fn from_i32(value: i32) -> Option<Self> {
        match value {
            0 => Some(Self::NoDivision),
            1 => Some(Self::SixNotches),
            2 => Some(Self::TenNotches),
            3 => Some(Self::TwelveNotches),
            4 => Some(Self::TwentyNotches),
            _ => None,
        }
    }
}

/// BossBar mutation action for `ClientboundBossEvent` (`1.9+` / protocol `>= 107`).
#[derive(Debug, Clone, PartialEq)]
pub enum BossBarAction<'a> {
    Add {
        title_json: &'a str,
        progress: f32,
        color: BossBarColor,
        division: BossBarDivision,
        flags: u8,
    },
    Remove,
    UpdateProgress {
        progress: f32,
    },
    UpdateName {
        title_json: &'a str,
    },
    UpdateStyle {
        color: BossBarColor,
        division: BossBarDivision,
    },
}

/// Objective operation mode for `ClientboundSetObjective`.
#[repr(i8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectiveMode {
    Create = 0,
    Remove = 1,
    Update = 2,
}

/// Encodes `ClientboundBossEvent` (`1.9+`); returns `None` for `< 107` (`1.7/1.8`).
pub fn encode_boss_bar_packet(
    version: WorldVersion,
    bar_id: [u8; 16],
    action: BossBarAction<'_>,
) -> Option<RawPacket> {
    let packet_id = PacketRegistry::clientbound_bossbar(version.protocol())?;
    let mut payload = Vec::with_capacity(96);
    payload.extend_from_slice(&bar_id);
    match action {
        BossBarAction::Add {
            title_json,
            progress,
            color,
            division,
            flags,
        } => {
            write_varint(&mut payload, 0);
            write_chat_component(&mut payload, title_json, version);
            payload.extend_from_slice(&progress.clamp(0.0, 1.0).to_be_bytes());
            write_varint(&mut payload, color as i32);
            write_varint(&mut payload, division as i32);
            payload.push(flags);
        }
        BossBarAction::Remove => {
            write_varint(&mut payload, 1);
        }
        BossBarAction::UpdateProgress { progress } => {
            write_varint(&mut payload, 2);
            payload.extend_from_slice(&progress.clamp(0.0, 1.0).to_be_bytes());
        }
        BossBarAction::UpdateName { title_json } => {
            write_varint(&mut payload, 3);
            write_chat_component(&mut payload, title_json, version);
        }
        BossBarAction::UpdateStyle { color, division } => {
            write_varint(&mut payload, 4);
            write_varint(&mut payload, color as i32);
            write_varint(&mut payload, division as i32);
        }
    }
    Some(RawPacket::new(packet_id, payload))
}

/// Encodes `ClientboundSetObjective` across `1.7.2..=26.3` (`4..=777`).
pub fn encode_scoreboard_objective(
    version: WorldVersion,
    objective_name: &str,
    mode: ObjectiveMode,
    display_legacy: &str,
    display_json: &str,
) -> RawPacket {
    let p = version.protocol();
    let packet_id = PacketRegistry::clientbound_scoreboard_objective(p).unwrap_or(0x3B);
    let obj_name = if p < 393 {
        truncate_chars(objective_name, 16)
    } else {
        objective_name
    };
    let mut payload = Vec::with_capacity(96);
    if version.is_1_7() {
        // 1.7.x wire order: objective_name -> display_name -> action
        write_string(&mut payload, obj_name);
        write_string(&mut payload, truncate_chars(display_legacy, 32));
        payload.push(mode as i8 as u8);
    } else {
        write_string(&mut payload, obj_name);
        payload.push(mode as i8 as u8);
        if mode != ObjectiveMode::Remove {
            if p < 393 {
                write_string(&mut payload, truncate_chars(display_legacy, 32));
                write_string(&mut payload, "integer");
            } else if p < 765 {
                write_string(&mut payload, display_json);
                write_varint(&mut payload, 0);
            } else {
                write_chat_component(&mut payload, display_json, version);
                write_varint(&mut payload, 0);
                // Optional<NumberFormat>::empty() introduced in 1.20.3 (765).
                payload.push(0);
            }
        }
    }
    RawPacket::new(packet_id, payload)
}

/// Encodes `ClientboundSetDisplayObjective` (`slot = 1` selects the sidebar) across `4..=777`.
pub fn encode_display_objective(
    version: WorldVersion,
    slot: i32,
    objective_name: &str,
) -> RawPacket {
    let p = version.protocol();
    let packet_id = PacketRegistry::clientbound_display_objective(p);
    let obj_name = if p < 393 {
        truncate_chars(objective_name, 16)
    } else {
        objective_name
    };
    let mut payload = Vec::with_capacity(32);
    if p >= 764 {
        write_varint(&mut payload, slot);
    } else {
        payload.push(slot as i8 as u8);
    }
    write_string(&mut payload, obj_name);
    RawPacket::new(packet_id, payload)
}

/// Encodes `ClientboundSetScore` (create/update entry score) across `4..=777`.
pub fn encode_update_score(
    version: WorldVersion,
    entry_name: &str,
    objective_name: &str,
    score: i32,
) -> RawPacket {
    let p = version.protocol();
    let packet_id = PacketRegistry::clientbound_update_score(p);
    let mut payload = Vec::with_capacity(64);
    if version.is_1_7() {
        write_string(&mut payload, truncate_chars(entry_name, 16));
        payload.push(0);
        write_string(&mut payload, truncate_chars(objective_name, 16));
        payload.extend_from_slice(&score.to_be_bytes());
    } else if p < 765 {
        let obj = if p < 393 {
            truncate_chars(objective_name, 16)
        } else {
            objective_name
        };
        write_string(&mut payload, truncate_chars(entry_name, 40));
        payload.push(0);
        write_string(&mut payload, obj);
        write_varint(&mut payload, score);
    } else {
        write_string(&mut payload, entry_name);
        write_string(&mut payload, objective_name);
        write_varint(&mut payload, score);
        payload.push(0); // Optional<Component> display = empty
        payload.push(0); // Optional<NumberFormat> = empty
    }
    RawPacket::new(packet_id, payload)
}

/// Encodes score removal (`ClientboundResetScore` for `1.20.3+`, `UpdateScore(remove)` for `<= 1.20.2`).
pub fn encode_reset_score(
    version: WorldVersion,
    entry_name: &str,
    objective_name: &str,
) -> RawPacket {
    let p = version.protocol();
    if let Some(packet_id) = PacketRegistry::clientbound_reset_score(p) {
        let mut payload = Vec::with_capacity(48);
        write_string(&mut payload, entry_name);
        payload.push(1);
        write_string(&mut payload, objective_name);
        return RawPacket::new(packet_id, payload);
    }

    let packet_id = PacketRegistry::clientbound_update_score(p);
    let mut payload = Vec::with_capacity(48);
    if version.is_1_7() {
        write_string(&mut payload, truncate_chars(entry_name, 16));
        payload.push(1);
    } else {
        let obj = if p < 393 {
            truncate_chars(objective_name, 16)
        } else {
            objective_name
        };
        write_string(&mut payload, truncate_chars(entry_name, 40));
        payload.push(1);
        write_string(&mut payload, obj);
    }
    RawPacket::new(packet_id, payload)
}

/// Encodes `ClientboundResourcePackPush` in Play state (`1.8+`); returns `None` for `< 47` (`1.7.x`).
pub fn encode_resource_pack_push(
    version: WorldVersion,
    pack_id: [u8; 16],
    url: &str,
    hash: &str,
    forced: bool,
    prompt_json: Option<&str>,
) -> Option<RawPacket> {
    let p = version.protocol();
    let packet_id = PacketRegistry::clientbound_resource_pack_push(p, false)?;
    let mut payload = Vec::with_capacity(128);
    if p >= 765 {
        payload.extend_from_slice(&pack_id);
    }
    write_string(&mut payload, url);
    write_string(&mut payload, hash);
    if p >= 755 {
        payload.push(u8::from(forced));
        match prompt_json {
            Some(json) => {
                payload.push(1);
                write_chat_component(&mut payload, json, version);
            }
            None => payload.push(0),
        }
    }
    Some(RawPacket::new(packet_id, payload))
}

/// Encodes `ClientboundResourcePackPop` in Play state (`1.20.3+`); returns `None` for `< 765`.
pub fn encode_resource_pack_pop(
    version: WorldVersion,
    pack_id: Option<[u8; 16]>,
) -> Option<RawPacket> {
    let packet_id = PacketRegistry::clientbound_resource_pack_pop(version.protocol(), false)?;
    let mut payload = Vec::with_capacity(17);
    match pack_id {
        Some(id) => {
            payload.push(1);
            payload.extend_from_slice(&id);
        }
        None => payload.push(0),
    }
    Some(RawPacket::new(packet_id, payload))
}

pub(crate) fn truncate_chars(input: &str, max_chars: usize) -> &str {
    match input.char_indices().nth(max_chars) {
        Some((idx, _)) => &input[..idx],
        None => input,
    }
}
