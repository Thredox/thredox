#![forbid(unsafe_code)]

pub mod error;
pub mod item;
pub mod map;
pub mod mapping;
pub mod packets;
pub mod schematic;
pub mod storage;
pub mod types;
pub mod world;

pub use error::{LimboError, LimboResult};
pub use item::{
    encode_set_slot_packet, write_empty_slot, BannerPatternLayer, FilterableText, ItemComponent,
    ItemComponentMap, ItemStack, PotionEffectEntry, ProfileProperty,
};
pub use map::{MapCanvas, MAP_DIM, MAP_PIXELS};
pub use mapping::{
    color_index_to_rgb, lookup_biome, match_argb, match_rgb, remap_buffer, remap_color, BiomeEntry,
    ItemComponentType, VirtualBlock, VirtualItem,
};
pub use packets::{
    ability_flags_for_gamemode, decode_inbound_packet, encode_block_update, encode_boss_bar_packet,
    encode_change_game_state, encode_chunk_data, encode_chunk_unload, encode_container_close,
    encode_container_set_content, encode_default_spawn_position, encode_display_objective,
    encode_finish_configuration, encode_join_game, encode_known_packs, encode_open_screen,
    encode_play_keep_alive, encode_player_abilities, encode_player_info_update_gamemode,
    encode_registry_data_packets, encode_reset_score, encode_resource_pack_pop,
    encode_resource_pack_push, encode_respawn, encode_scoreboard_objective, encode_set_experience,
    encode_set_health, encode_start_waiting_for_chunks, encode_synchronize_player_position,
    encode_time_update, encode_update_score, encode_update_tags, encode_update_view_position,
    encode_upsert_self_player_info, encode_virtual_block_update, BossBarAction, BossBarColor,
    BossBarDivision, JoinGameConfig, LimboInboundPacket, ObjectiveMode, DISPLAY_SLOT_SIDEBAR,
};
pub use schematic::{load_world_file, LoadedSchematic, WorldFileFormat, MAX_SCHEMATIC_VOLUME};
pub use storage::{
    BiomeStorage, BiomeStoragePaletted, BitStorage, BitStorageAligned, BitStorageSpanning,
    BlockStorage17, BlockStoragePaletted, NibbleArray3D, PalettedContainer,
};
pub use types::{BlockPos, ChunkPos, Dimension, GameMode, Location, WorldVersion};
pub use world::{
    BlockSection, ChunkSnapshot, LightSection, PartialChunkSnapshot, PreparedChunk,
    PreparedChunkCache, PreparedChunkKey, VirtualBlockEntity, VirtualChunk, VirtualWorld,
};
