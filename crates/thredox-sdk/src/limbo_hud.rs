use crate::limbo_item::LimboItem;
use crate::{ffi, Uuid};

/// Minecraft BossBar color variant (`0..=6`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum BossBarColor {
    Pink = 0,
    Blue = 1,
    Red = 2,
    Green = 3,
    Yellow = 4,
    Purple = 5,
    White = 6,
}

/// Minecraft BossBar notched divider style (`0..=4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum BossBarDivision {
    NoDivision = 0,
    SixNotches = 1,
    TenNotches = 2,
    TwelveNotches = 3,
    TwentyNotches = 4,
}

pub(crate) fn pack_strings(
    items: &[&str],
    max_items: usize,
    max_item_bytes: usize,
) -> Option<Vec<u8>> {
    if items.len() > max_items {
        return None;
    }
    let mut out = Vec::with_capacity(2 + items.len() * 16);
    out.extend_from_slice(&(items.len() as u16).to_le_bytes());
    for item in items {
        let bytes = item.as_bytes();
        if bytes.len() > max_item_bytes || bytes.len() > u16::MAX as usize {
            return None;
        }
        out.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(bytes);
    }
    Some(out)
}

/// Sends or replaces a BossBar on `player`'s HUD while inside Limbo (`1.9+`; safe no-op `< 107`).
pub fn send_boss_bar(
    player: Uuid,
    bar_id: Uuid,
    title: &str,
    progress: f32,
    color: BossBarColor,
    division: BossBarDivision,
) -> bool {
    if !progress.is_finite() || title.len() > 8192 {
        return false;
    }
    ffi::host_limbo_send_boss_bar(
        player.as_bytes(),
        bar_id.as_bytes(),
        title,
        progress.clamp(0.0, 1.0),
        color as i32,
        division as i32,
    )
}

/// Updates selected properties of an active BossBar (`None` preserves the existing value).
pub fn update_boss_bar(
    player: Uuid,
    bar_id: Uuid,
    title: Option<&str>,
    progress: Option<f32>,
    color: Option<BossBarColor>,
    division: Option<BossBarDivision>,
) -> bool {
    if progress.is_some_and(|p| !p.is_finite()) || title.is_some_and(|t| t.len() > 8192) {
        return false;
    }
    ffi::host_limbo_update_boss_bar(
        player.as_bytes(),
        bar_id.as_bytes(),
        title,
        progress.map(|p| p.clamp(0.0, 1.0)),
        color.map(|c| c as i32),
        division.map(|d| d as i32),
    )
}

/// Removes a BossBar previously sent to `player` inside Limbo.
pub fn remove_boss_bar(player: Uuid, bar_id: Uuid) -> bool {
    ffi::host_limbo_remove_boss_bar(player.as_bytes(), bar_id.as_bytes())
}

/// Sets or updates the sidebar scoreboard for `player` in Limbo (up to 15 lines) across `1.7.2..=26.3`.
pub fn set_scoreboard(player: Uuid, title: &str, lines: &[&str]) -> bool {
    if title.len() > 2048 {
        return false;
    }
    let Some(packed) = pack_strings(lines, 15, 512) else {
        return false;
    };
    ffi::host_limbo_set_scoreboard(player.as_bytes(), title, &packed)
}

/// Removes the Limbo sidebar scoreboard from `player`.
pub fn remove_scoreboard(player: Uuid) -> bool {
    ffi::host_limbo_remove_scoreboard(player.as_bytes())
}

/// Pushes a resource pack to `player` in Limbo (`1.8+`; safe no-op `< 47`).
pub fn send_resource_pack(
    player: Uuid,
    pack_id: Uuid,
    url: &str,
    hash: &str,
    forced: bool,
    prompt: Option<&str>,
) -> bool {
    if url.trim().is_empty()
        || url.len() > 32_767
        || hash.len() > 40
        || prompt.is_some_and(|p| p.len() > 8192)
    {
        return false;
    }
    ffi::host_limbo_send_resource_pack(
        player.as_bytes(),
        pack_id.as_bytes(),
        url,
        hash,
        forced,
        prompt,
    )
}

/// Removes a resource pack (or all packs if `pack_id` is `None`) from `player` (`1.20.3+`).
pub fn remove_resource_pack(player: Uuid, pack_id: Option<Uuid>) -> bool {
    ffi::host_limbo_remove_resource_pack(
        player.as_bytes(),
        pack_id.as_ref().map(|id| id.as_bytes()),
    )
}

/// Opens a chest GUI menu (`1..=6` rows) with fluent [`LimboItem`] slots for `player` in Limbo.
pub fn open_inventory(
    player: Uuid,
    window_id: i32,
    title: &str,
    rows: u8,
    slots: &[Option<&LimboItem>],
) -> bool {
    if window_id <= 0 || !(1..=6).contains(&rows) || title.len() > 4096 || slots.len() > 54 {
        return false;
    }
    let specs_owned: Vec<Option<String>> = slots
        .iter()
        .map(|slot| slot.map(|item| item.to_spec_json()))
        .collect();
    let specs_ref: Vec<&str> = specs_owned
        .iter()
        .map(|s| s.as_deref().unwrap_or(""))
        .collect();
    let Some(packed) = pack_strings(&specs_ref, 54, 16_384) else {
        return false;
    };
    ffi::host_limbo_open_inventory(player.as_bytes(), window_id, title, rows, &packed)
}

/// Opens a chest GUI menu (`1..=6` rows) using raw item ID/JSON strings for `slots`.
pub fn open_inventory_specs(
    player: Uuid,
    window_id: i32,
    title: &str,
    rows: u8,
    slots: &[Option<&str>],
) -> bool {
    if window_id <= 0 || !(1..=6).contains(&rows) || title.len() > 4096 || slots.len() > 54 {
        return false;
    }
    let specs_ref: Vec<&str> = slots.iter().map(|s| s.unwrap_or("")).collect();
    let Some(packed) = pack_strings(&specs_ref, 54, 16_384) else {
        return false;
    };
    ffi::host_limbo_open_inventory(player.as_bytes(), window_id, title, rows, &packed)
}

/// Closes an open container GUI (`window_id`) for `player`.
pub fn close_inventory(player: Uuid, window_id: i32) -> bool {
    if window_id < 0 {
        return false;
    }
    ffi::host_limbo_close_inventory(player.as_bytes(), window_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_limbo_hud_validation_guards() {
        let p = Uuid::from_bytes([3u8; 16]);
        let id = Uuid::from_bytes([9u8; 16]);
        assert!(!send_boss_bar(
            p,
            id,
            "Bar",
            f32::NAN,
            BossBarColor::Blue,
            BossBarDivision::NoDivision
        ));
        assert!(!update_boss_bar(
            p,
            id,
            None,
            Some(f32::INFINITY),
            None,
            None
        ));
        assert!(!set_scoreboard(p, "Board", &["line"; 16]));
        assert!(!send_resource_pack(p, id, "   ", "", false, None));
        assert!(!send_resource_pack(
            p,
            id,
            "https://example.invalid/a.zip",
            &"a".repeat(41),
            false,
            None
        ));
        assert!(!open_inventory(p, 0, "Invalid", 3, &[]));
        assert!(!open_inventory(p, 1, "Invalid", 0, &[]));
        assert!(!open_inventory(p, 1, "Invalid", 7, &[]));
        assert!(!close_inventory(p, -1));

        let packed = pack_strings(&["one", "", "two"], 15, 512);
        assert!(matches!(packed, Some(ref buf) if buf[..2] == 3u16.to_le_bytes()));
    }
}
