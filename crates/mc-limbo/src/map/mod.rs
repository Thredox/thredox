use mc_protocol::{write_varint, PacketRegistry, RawPacket};

use crate::error::{LimboError, LimboResult};
use crate::mapping::map_palette::{match_rgb, remap_buffer, remap_color};
use crate::types::WorldVersion;

/// Width and height of a standard Minecraft map surface (`128 x 128`).
pub const MAP_DIM: usize = 128;
/// Total pixel count of a map buffer (`16384`).
pub const MAP_PIXELS: usize = MAP_DIM * MAP_DIM;

/// 128x128 raster canvas storing canonical (`1.17+`) Minecraft map palette bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapCanvas {
    pixels: Vec<u8>,
}

impl Default for MapCanvas {
    fn default() -> Self {
        Self::new()
    }
}

impl MapCanvas {
    /// Creates a transparent `128x128` canvas.
    pub fn new() -> Self {
        Self {
            pixels: vec![0; MAP_PIXELS],
        }
    }

    /// Creates a `128x128` canvas filled with a solid quantized RGB color.
    pub fn filled_rgb(r: u8, g: u8, b: u8) -> Self {
        let color = match_rgb(r, g, b, WorldVersion::V26_3);
        Self {
            pixels: vec![color; MAP_PIXELS],
        }
    }

    /// Returns the raw canonical (`1.17+`) `128x128` row-major pixel slice (`y * 128 + x`).
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Reads the canonical palette color byte at `(x, y)` in `0..128`.
    pub fn get_pixel(&self, x: usize, y: usize) -> LimboResult<u8> {
        if x >= MAP_DIM || y >= MAP_DIM {
            return Err(LimboError::InvalidBounds(format!(
                "map pixel ({x}, {y}) outside 128x128"
            )));
        }
        Ok(self.pixels[y * MAP_DIM + x])
    }

    /// Sets a single pixel using an already-encoded canonical (`1.17+`) palette byte.
    pub fn set_pixel_raw(&mut self, x: usize, y: usize, color_idx: u8) -> LimboResult<()> {
        if x >= MAP_DIM || y >= MAP_DIM {
            return Err(LimboError::InvalidBounds(format!(
                "map pixel ({x}, {y}) outside 128x128"
            )));
        }
        self.pixels[y * MAP_DIM + x] = color_idx;
        Ok(())
    }

    /// Sets a single pixel at `(x, y)` by quantizing `(r, g, b)` into the map palette.
    pub fn set_pixel_rgb(&mut self, x: usize, y: usize, r: u8, g: u8, b: u8) -> LimboResult<()> {
        if x >= MAP_DIM || y >= MAP_DIM {
            return Err(LimboError::InvalidBounds(format!(
                "map pixel ({x}, {y}) outside 128x128"
            )));
        }
        self.pixels[y * MAP_DIM + x] = match_rgb(r, g, b, WorldVersion::V26_3);
        Ok(())
    }

    /// Fills a solid rectangle starting at `(x, y)` with dimensions `w x h` using a raw palette index.
    pub fn fill_rect(
        &mut self,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        color: u8,
    ) -> LimboResult<()> {
        if x >= MAP_DIM || y >= MAP_DIM {
            return Err(LimboError::InvalidBounds(format!(
                "fill_rect origin ({x}, {y}) outside 128x128"
            )));
        }
        let end_x = x.saturating_add(w).min(MAP_DIM);
        let end_y = y.saturating_add(h).min(MAP_DIM);
        for py in y..end_y {
            let row = py * MAP_DIM;
            for px in x..end_x {
                self.pixels[row + px] = color;
            }
        }
        Ok(())
    }

    /// Fills a solid rectangle starting at `(x, y)` with dimensions `w x h` and quantized RGB color.
    pub fn fill_rect_rgb(
        &mut self,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        rgb: [u8; 3],
    ) -> LimboResult<()> {
        let color = match_rgb(rgb[0], rgb[1], rgb[2], WorldVersion::V26_3);
        self.fill_rect(x, y, w, h, color)
    }

    /// Draws an opaque RGBA bitmap slice (`4` bytes/pixel, row-major) onto the canvas.
    /// Pixels with alpha `< 128` are skipped as transparent.
    pub fn draw_bitmap_rgba(
        &mut self,
        dst_x: usize,
        dst_y: usize,
        width: usize,
        height: usize,
        rgba: &[u8],
    ) -> LimboResult<()> {
        let expected = width
            .checked_mul(height)
            .and_then(|v| v.checked_mul(4))
            .ok_or_else(|| LimboError::LimitExceeded("bitmap dimensions overflow".to_string()))?;
        if rgba.len() < expected {
            return Err(LimboError::InvalidBounds(format!(
                "RGBA bitmap buffer len {} smaller than expected {expected}",
                rgba.len()
            )));
        }
        for sy in 0..height {
            let ty = dst_y + sy;
            if ty >= MAP_DIM {
                break;
            }
            for sx in 0..width {
                let tx = dst_x + sx;
                if tx >= MAP_DIM {
                    break;
                }
                let off = (sy * width + sx) * 4;
                let a = rgba[off + 3];
                if a >= 128 {
                    self.pixels[ty * MAP_DIM + tx] =
                        match_rgb(rgba[off], rgba[off + 1], rgba[off + 2], WorldVersion::V26_3);
                }
            }
        }
        Ok(())
    }

    /// Renders ASCII text using a built-in 5x7 monospace bitmap font at `(x, y)` and integer `scale`.
    pub fn draw_text(&mut self, x: usize, y: usize, text: &str, scale: usize, rgb: [u8; 3]) {
        let scale = scale.max(1);
        let color = match_rgb(rgb[0], rgb[1], rgb[2], WorldVersion::V26_3);
        let advance = 6 * scale;

        for (char_idx, ch) in text.chars().enumerate() {
            let glyph = glyph_5x7(ch);
            let gx = x.saturating_add(char_idx.saturating_mul(advance));
            if gx >= MAP_DIM {
                break;
            }
            for (row_idx, &row_bits) in glyph.iter().enumerate() {
                for col_idx in 0..5usize {
                    if (row_bits >> (4 - col_idx)) & 1 != 0 {
                        for sy in 0..scale {
                            let py = y + row_idx * scale + sy;
                            if py >= MAP_DIM {
                                continue;
                            }
                            for sx in 0..scale {
                                let px = gx + col_idx * scale + sx;
                                if px < MAP_DIM {
                                    self.pixels[py * MAP_DIM + px] = color;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// Remaps all 16,384 pixels into the palette supported by `version`.
    pub fn to_version_pixels(&self, version: WorldVersion) -> Vec<u8> {
        remap_buffer(&self.pixels, version)
    }

    /// Encodes a single `MapItemData` packet for `1.8`–`26.3`, or column `start_x` on `1.7.x`.
    pub fn encode_map_data_packet(
        &self,
        map_id: i32,
        scale: i8,
        version: WorldVersion,
    ) -> RawPacket {
        let mut payload = Vec::with_capacity(MAP_PIXELS + 32);
        write_varint(&mut payload, map_id);

        if version.is_1_7() {
            // Legacy 1.7 single-column strip payload for column 0.
            payload.extend_from_slice(&((MAP_DIM as i16) + 3).to_be_bytes());
            payload.push(0);
            payload.push(0);
            payload.push(0);
            for row in 0..MAP_DIM {
                payload.push(remap_color(self.pixels[row * MAP_DIM], version));
            }
        } else {
            let pixels = self.to_version_pixels(version);
            payload.push(scale as u8);
            let p = version.protocol();
            if (107..755).contains(&p) {
                payload.push(0); // tracking_position = false
            }
            if p >= 477 {
                payload.push(0); // locked = false
            }
            if p >= 755 {
                payload.push(0); // tracking_position = false (no icons list)
            } else {
                write_varint(&mut payload, 0); // empty icons list
            }
            payload.push(MAP_DIM as u8);
            payload.push(MAP_DIM as u8);
            payload.push(0);
            payload.push(0);
            write_varint(&mut payload, pixels.len() as i32);
            payload.extend_from_slice(&pixels);
        }

        RawPacket::new(
            PacketRegistry::clientbound_map_data(version.protocol()),
            payload,
        )
    }

    /// Encodes the full 128x128 frame as 128 column packets on `1.7.x` or 1 packet on `1.8`–`26.3`.
    pub fn encode_map_frame(
        &self,
        map_id: i32,
        scale: i8,
        version: WorldVersion,
    ) -> Vec<RawPacket> {
        if !version.is_1_7() {
            return vec![self.encode_map_data_packet(map_id, scale, version)];
        }
        let packet_id = PacketRegistry::clientbound_map_data(version.protocol());
        let mut out = Vec::with_capacity(MAP_DIM);
        for col in 0..MAP_DIM {
            let mut payload = Vec::with_capacity(MAP_DIM + 8);
            write_varint(&mut payload, map_id);
            payload.extend_from_slice(&((MAP_DIM as i16) + 3).to_be_bytes());
            payload.push(0);
            payload.push(col as u8);
            payload.push(0);
            for row in 0..MAP_DIM {
                payload.push(remap_color(self.pixels[row * MAP_DIM + col], version));
            }
            out.push(RawPacket::new(packet_id, payload));
        }
        out
    }
}

/// Built-in compact 5x7 font covering digits, uppercase/lowercase ASCII, and common punctuation.
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        ':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x04],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '?' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x00, 0x04],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
        _ => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
    }
}
