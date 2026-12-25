use std::borrow::Cow;

use mc_protocol::ProtocolVersion;

use crate::error::{LimboError, LimboResult};

/// Protocol milestone wrapper aligned with `mc_protocol::ProtocolVersion` (`1.7.2`–`26.3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorldVersion(pub ProtocolVersion);

impl WorldVersion {
    pub const V1_7_2: Self = Self(ProtocolVersion::V1_7_2);
    pub const V1_7_6: Self = Self(ProtocolVersion::V1_7_6);
    pub const V1_8: Self = Self(ProtocolVersion::V1_8);
    pub const V1_9: Self = Self(ProtocolVersion::V1_9);
    pub const V1_10: Self = Self(ProtocolVersion::V1_10);
    pub const V1_11: Self = Self(ProtocolVersion::V1_11);
    pub const V1_12: Self = Self(ProtocolVersion::V1_12);
    pub const V1_12_1: Self = Self(ProtocolVersion::V1_12_1);
    pub const V1_12_2: Self = Self(ProtocolVersion::V1_12_2);
    pub const V1_13: Self = Self(ProtocolVersion::V1_13);
    pub const V1_13_2: Self = Self(ProtocolVersion::V1_13_2);
    pub const V1_14: Self = Self(ProtocolVersion::V1_14);
    pub const V1_15: Self = Self(ProtocolVersion::V1_15);
    pub const V1_15_2: Self = Self(ProtocolVersion::V1_15_2);
    pub const V1_16: Self = Self(ProtocolVersion::V1_16);
    pub const V1_16_2: Self = Self(ProtocolVersion::V1_16_2);
    pub const V1_16_5: Self = Self(ProtocolVersion::V1_16_5);
    pub const V1_17: Self = Self(ProtocolVersion::V1_17);
    pub const V1_18: Self = Self(ProtocolVersion::V1_18);
    pub const V1_18_2: Self = Self(ProtocolVersion::V1_18_2);
    pub const V1_19: Self = Self(ProtocolVersion::V1_19);
    pub const V1_19_1: Self = Self(ProtocolVersion::V1_19_1);
    pub const V1_19_3: Self = Self(ProtocolVersion::V1_19_3);
    pub const V1_19_4: Self = Self(ProtocolVersion::V1_19_4);
    pub const V1_20: Self = Self(ProtocolVersion::V1_20);
    pub const V1_20_2: Self = Self(ProtocolVersion::V1_20_2);
    pub const V1_20_3: Self = Self(ProtocolVersion::V1_20_3);
    pub const V1_20_5: Self = Self(ProtocolVersion::V1_20_5);
    pub const V1_21: Self = Self(ProtocolVersion::V1_21);
    pub const V1_21_2: Self = Self(ProtocolVersion::V1_21_2);
    pub const V1_21_4: Self = Self(ProtocolVersion::V1_21_4);
    pub const V1_21_5: Self = Self(ProtocolVersion::V1_21_5);
    pub const V1_21_6: Self = Self(ProtocolVersion::V1_21_6);
    pub const V1_21_9: Self = Self(ProtocolVersion::V1_21_9);
    pub const V1_21_11: Self = Self(ProtocolVersion::V1_21_11);
    pub const V26_1: Self = Self(ProtocolVersion::V26_1);
    pub const V26_2: Self = Self(ProtocolVersion::V26_2);
    pub const V26_3: Self = Self(ProtocolVersion::V26_3);

    /// Constructs a validated `WorldVersion` from a numeric protocol ID (`4..=777`).
    pub fn from_protocol(protocol: i32) -> LimboResult<Self> {
        if !(ProtocolVersion::MINIMUM..=ProtocolVersion::MAXIMUM).contains(&protocol) {
            return Err(LimboError::UnsupportedVersion(protocol));
        }
        Ok(Self(ProtocolVersion(protocol)))
    }

    /// Returns the numeric protocol ID.
    #[inline]
    pub const fn protocol(self) -> i32 {
        self.0 .0
    }

    /// Returns the inner `ProtocolVersion`.
    #[inline]
    pub const fn as_protocol(self) -> ProtocolVersion {
        self.0
    }

    /// Returns true if the version uses legacy pre-1.8 wire encodings (`1.7.2`–`1.7.10`).
    #[inline]
    pub const fn is_1_7(self) -> bool {
        self.0 .0 < 47
    }

    /// Returns true if the version uses pre-flattening block/item IDs (`< 1.13`).
    #[inline]
    pub const fn is_legacy_flattening(self) -> bool {
        self.0 .0 < 393
    }

    /// Returns true if palette/bit storage aligns entries without crossing 64-bit word boundaries (`1.16+`).
    #[inline]
    pub const fn uses_aligned_bit_storage(self) -> bool {
        self.0 .0 >= 735
    }

    /// Returns true if `ChunkDataWithLight` replaced legacy `ChunkData` (`1.18+`).
    #[inline]
    pub const fn uses_chunk_with_light(self) -> bool {
        self.0 .0 >= 757
    }

    /// Returns true if length prefixes on long arrays in chunk/palette containers were removed (`1.21.5+`).
    #[inline]
    pub const fn omits_long_array_length_prefix(self) -> bool {
        self.0 .0 >= 770
    }

    /// Returns true if Configuration state is active between Login and Play (`1.20.2+`).
    #[inline]
    pub const fn has_configuration_state(self) -> bool {
        self.0 .0 >= 764
    }

    /// Returns true if registries are sent individually via `RegistryData` (`1.20.5+`).
    #[inline]
    pub const fn uses_per_registry_data(self) -> bool {
        self.0 .0 >= 766
    }

    /// Returns true if items encode structured data components (`1.20.5+`).
    #[inline]
    pub const fn uses_item_components(self) -> bool {
        self.0 .0 >= 766
    }

    /// Returns true if player teleports and movement flags follow the `1.21.2+` layout.
    #[inline]
    pub const fn uses_1_21_2_movement(self) -> bool {
        self.0 .0 >= 768
    }

    /// Returns true if chunk sections write an explicit fluid count (`26.1+`).
    #[inline]
    pub const fn uses_fluid_count_in_section(self) -> bool {
        self.0 .0 >= 775
    }

    /// Returns true if `JoinGame` carries `online_mode` (`26.2+`).
    #[inline]
    pub const fn uses_26_2_join_fields(self) -> bool {
        self.0 .0 >= 776
    }

    /// Returns true if `ChunkData` bitsets use byte arrays and `AcceptTeleportation` carries coordinates (`26.3+`).
    #[inline]
    pub const fn uses_26_3_layout(self) -> bool {
        self.0 .0 >= 777
    }
}

impl From<ProtocolVersion> for WorldVersion {
    fn from(value: ProtocolVersion) -> Self {
        Self(value)
    }
}

impl TryFrom<i32> for WorldVersion {
    type Error = LimboError;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        Self::from_protocol(value)
    }
}

/// Dimension metadata for virtual worlds and Join/Respawn/Registry packets.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Dimension {
    Overworld,
    Nether,
    TheEnd,
    Custom {
        id: i32,
        key: Cow<'static, str>,
        min_y: i32,
        height: i32,
        has_skylight: bool,
        fixed_time: Option<i64>,
    },
}

impl Dimension {
    /// Constructs a validated custom dimension descriptor.
    pub fn custom(
        id: i32,
        key: impl Into<Cow<'static, str>>,
        min_y: i32,
        height: i32,
        has_skylight: bool,
        fixed_time: Option<i64>,
    ) -> LimboResult<Self> {
        if min_y % 16 != 0 || height <= 0 || height % 16 != 0 {
            return Err(LimboError::InvalidBounds(format!(
                "dimension min_y ({min_y}) and height ({height}) must align to 16-block sections"
            )));
        }
        Ok(Self::Custom {
            id,
            key: key.into(),
            min_y,
            height,
            has_skylight,
            fixed_time,
        })
    }

    /// Namespaced dimension identifier (`minecraft:overworld`, etc.).
    pub fn key(&self) -> &str {
        match self {
            Self::Overworld => "minecraft:overworld",
            Self::Nether => "minecraft:the_nether",
            Self::TheEnd => "minecraft:the_end",
            Self::Custom { key, .. } => key.as_ref(),
        }
    }

    /// Legacy numeric dimension ID (`-1`, `0`, `1`).
    pub const fn legacy_id(&self) -> i32 {
        match self {
            Self::Overworld => 0,
            Self::Nether => -1,
            Self::TheEnd => 1,
            Self::Custom { id, .. } => *id,
        }
    }

    /// Registry index within `minecraft:dimension_type` (`0`, `1`, `2`, or custom ID).
    pub const fn registry_id(&self) -> i32 {
        match self {
            Self::Overworld => 0,
            Self::Nether => 1,
            Self::TheEnd => 2,
            Self::Custom { id, .. } => *id,
        }
    }

    /// Legacy string ID used in `JoinGame` on `1.16`–`1.18.2`.
    pub fn modern_codec_id(&self) -> &str {
        match self {
            Self::Overworld => "minecraft:overworld",
            Self::Nether => "minecraft:the_nether",
            Self::TheEnd => "minecraft:the_end",
            Self::Custom { key, .. } => key.as_ref(),
        }
    }

    /// Default minimum Y block coordinate (`-64` for Overworld, `0` for Nether/End).
    pub const fn default_min_y(&self) -> i32 {
        match self {
            Self::Overworld => -64,
            Self::Nether | Self::TheEnd => 0,
            Self::Custom { min_y, .. } => *min_y,
        }
    }

    /// Default vertical height (`384` for Overworld, `256` for Nether/End).
    pub const fn default_height(&self) -> i32 {
        match self {
            Self::Overworld => 384,
            Self::Nether | Self::TheEnd => 256,
            Self::Custom { height, .. } => *height,
        }
    }

    /// Returns whether the dimension provides skylight data in chunk packets.
    pub const fn has_skylight(&self) -> bool {
        match self {
            Self::Overworld => true,
            Self::Nether | Self::TheEnd => false,
            Self::Custom { has_skylight, .. } => *has_skylight,
        }
    }

    /// Fixed world time in ticks, if locked (e.g., `Some(18000)` in the Nether, `Some(6000)` in the End).
    pub const fn fixed_time(&self) -> Option<i64> {
        match self {
            Self::Overworld => None,
            Self::Nether => Some(18_000),
            Self::TheEnd => Some(6_000),
            Self::Custom { fixed_time, .. } => *fixed_time,
        }
    }
}

/// Player game mode for Join/Respawn/GameState packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum GameMode {
    Survival = 0,
    Creative = 1,
    Adventure = 2,
    Spectator = 3,
}

impl GameMode {
    /// Wire ID adjusted for pre-1.8 clients that lack Spectator mode.
    pub const fn wire_id(self, version: WorldVersion) -> i32 {
        if version.is_1_7() && matches!(self, Self::Spectator) {
            Self::Adventure as i32
        } else {
            self as i32
        }
    }
}

/// Integer block coordinate in world space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct BlockPos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl BlockPos {
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    pub const fn chunk_pos(self) -> ChunkPos {
        ChunkPos {
            x: self.x.div_euclid(16),
            z: self.z.div_euclid(16),
        }
    }

    pub const fn section_y(self) -> i32 {
        self.y.div_euclid(16)
    }

    pub const fn local_x(self) -> usize {
        self.x.rem_euclid(16) as usize
    }

    pub const fn local_y(self) -> usize {
        self.y.rem_euclid(16) as usize
    }

    pub const fn local_z(self) -> usize {
        self.z.rem_euclid(16) as usize
    }

    /// Packed 64-bit position wire format adjusted for `1.8–1.13.2` vs `1.14+`.
    pub const fn pack_i64(self, version: WorldVersion) -> i64 {
        let x = (self.x as i64) & 0x3FF_FFFF;
        let z = (self.z as i64) & 0x3FF_FFFF;
        let y = (self.y as i64) & 0xFFF;
        if version.protocol() < 477 {
            (x << 38) | (y << 26) | z
        } else {
            (x << 38) | (z << 12) | y
        }
    }
}

/// 2D chunk grid coordinate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ChunkPos {
    pub x: i32,
    pub z: i32,
}

impl ChunkPos {
    pub const fn new(x: i32, z: i32) -> Self {
        Self { x, z }
    }

    /// Packed `i64` chunk key used by `ForgetLevelChunk` (`1.20.2+`).
    pub const fn packed_i64(self) -> i64 {
        (((self.z as u64) & 0xFFFF_FFFF) << 32 | ((self.x as u64) & 0xFFFF_FFFF)) as i64
    }
}

/// Floating-point entity position and orientation.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Location {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
}

impl Location {
    pub const fn new(x: f64, y: f64, z: f64, yaw: f32, pitch: f32) -> Self {
        Self {
            x,
            y,
            z,
            yaw,
            pitch,
        }
    }

    pub fn block_pos(self) -> BlockPos {
        BlockPos::new(
            self.x.floor() as i32,
            self.y.floor() as i32,
            self.z.floor() as i32,
        )
    }

    pub fn chunk_pos(self) -> ChunkPos {
        self.block_pos().chunk_pos()
    }
}
