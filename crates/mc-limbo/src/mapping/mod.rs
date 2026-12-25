pub mod biomes;
pub mod blocks;
pub mod items;
pub mod map_palette;

pub use biomes::{
    all_biomes, biome_by_modern_id, biome_id_for_version, default_biome_for_dimension,
    lookup_biome, BiomeEntry, BIOMES,
};
pub use blocks::{
    all_blocks, block_entity_protocol_id, block_entity_protocol_id_for_version,
    block_registry_id_for_version, find_block, BlockEntry, VirtualBlock,
};
pub use items::{all_items, entity_protocol_id, ItemComponentType, ItemEntry, VirtualItem};
pub use map_palette::{
    color_index_to_rgb, match_argb, match_rgb, remap_buffer, remap_color, MapVersion,
    MAP_COLOR_COUNT,
};
