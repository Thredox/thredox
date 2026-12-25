use crate::wasm_plugin::runtime::{read_wasm_bytes, read_wasm_string, WasmHostState};
use mc_limbo::{BlockPos, Dimension, WorldFileFormat};

pub(super) fn register(linker: &mut wasmi::Linker<WasmHostState>) -> Result<(), wasmi::Error> {
    linker.func_wrap(
        "env",
        "thredox_limbo_create_world",
        |caller: wasmi::Caller<'_, WasmHostState>, dim: i32, min_y: i32, height: i32| -> i32 {
            let dimension = match dim {
                0 => Dimension::Overworld,
                -1 => Dimension::Nether,
                1 => Dimension::TheEnd,
                _ => return -1,
            };
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            let owner = caller.data().plugin_id.as_str();
            match limbo
                .worlds()
                .create_world(dimension, min_y, height, Some(owner))
            {
                Ok(world_id) => world_id,
                Err(e) => {
                    tracing::warn!(
                        target: "wasm_plugin",
                        plugin = %caller.data().plugin_name,
                        error = %e,
                        "thredox_limbo_create_world failed"
                    );
                    -1
                }
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_load_schematic",
        |caller: wasmi::Caller<'_, WasmHostState>,
         world_id: i32,
         format: i32,
         ptr: i32,
         len: i32,
         ox: i32,
         oy: i32,
         oz: i32|
         -> i32 {
            let fmt = match format {
                0 => WorldFileFormat::SpongeSchem,
                1 => WorldFileFormat::McEditSchematic,
                2 => WorldFileFormat::VanillaStructure,
                _ => return -1,
            };
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            if len <= 0 || (len as usize) > limbo.worlds().max_schematic_bytes() {
                return -1;
            }
            let Some(bytes) = read_wasm_bytes(&caller, ptr, len) else {
                return -1;
            };
            match limbo
                .worlds()
                .load_schematic(world_id, fmt, &bytes, BlockPos::new(ox, oy, oz))
            {
                Ok(()) => 1,
                Err(e) => {
                    tracing::warn!(
                        target: "wasm_plugin",
                        plugin = %caller.data().plugin_name,
                        world_id,
                        error = %e,
                        "thredox_limbo_load_schematic failed"
                    );
                    -1
                }
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_set_block",
        |caller: wasmi::Caller<'_, WasmHostState>,
         world_id: i32,
         x: i32,
         y: i32,
         z: i32,
         block_ptr: i32,
         block_len: i32|
         -> i32 {
            let Some(block_spec) = read_wasm_string(&caller, block_ptr, block_len) else {
                return -1;
            };
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            match limbo
                .worlds()
                .set_block_and_resolve(world_id, x, y, z, &block_spec)
            {
                Ok(block) => {
                    limbo.broadcast_world_block_update(world_id, x, y, z, block);
                    1
                }
                Err(e) => {
                    tracing::warn!(
                        target: "wasm_plugin",
                        plugin = %caller.data().plugin_name,
                        world_id,
                        error = %e,
                        "thredox_limbo_set_block failed"
                    );
                    -1
                }
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_set_block_entity",
        |caller: wasmi::Caller<'_, WasmHostState>,
         world_id: i32,
         x: i32,
         y: i32,
         z: i32,
         id_ptr: i32,
         id_len: i32,
         nbt_ptr: i32,
         nbt_len: i32|
         -> i32 {
            if nbt_len < 0 || (nbt_len as usize) > 256 * 1024 {
                return -1;
            }
            let Some(entity_id) = read_wasm_string(&caller, id_ptr, id_len) else {
                return -1;
            };
            let nbt_bytes = if nbt_len > 0 {
                let Some(b) = read_wasm_bytes(&caller, nbt_ptr, nbt_len) else {
                    return -1;
                };
                b
            } else {
                Vec::new()
            };
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            match limbo
                .worlds()
                .set_block_entity(world_id, x, y, z, &entity_id, &nbt_bytes)
            {
                Ok(()) => {
                    limbo.broadcast_world_chunk_refresh(
                        world_id,
                        x.div_euclid(16),
                        z.div_euclid(16),
                    );
                    1
                }
                Err(_) => -1,
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_set_biome",
        |caller: wasmi::Caller<'_, WasmHostState>,
         world_id: i32,
         x: i32,
         y: i32,
         z: i32,
         biome_ptr: i32,
         biome_len: i32|
         -> i32 {
            let Some(biome) = read_wasm_string(&caller, biome_ptr, biome_len) else {
                return -1;
            };
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            match limbo.worlds().set_biome(world_id, x, y, z, &biome) {
                Ok(()) => {
                    limbo.broadcast_world_chunk_refresh(
                        world_id,
                        x.div_euclid(16),
                        z.div_euclid(16),
                    );
                    1
                }
                Err(_) => -1,
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_set_light",
        |caller: wasmi::Caller<'_, WasmHostState>,
         world_id: i32,
         x: i32,
         y: i32,
         z: i32,
         sky_light: i32,
         block_light: i32|
         -> i32 {
            let sky = match sky_light {
                -1 => None,
                0..=15 => Some(sky_light as u8),
                _ => return -1,
            };
            let block = match block_light {
                -1 => None,
                0..=15 => Some(block_light as u8),
                _ => return -1,
            };
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            match limbo.worlds().set_light(world_id, x, y, z, sky, block) {
                Ok(()) => {
                    if sky.is_some() || block.is_some() {
                        limbo.broadcast_world_chunk_refresh(
                            world_id,
                            x.div_euclid(16),
                            z.div_euclid(16),
                        );
                    }
                    1
                }
                Err(_) => -1,
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_fill_sky_light",
        |caller: wasmi::Caller<'_, WasmHostState>, world_id: i32, level: i32| -> i32 {
            if !(0..=15).contains(&level) {
                return -1;
            }
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            match limbo.worlds().fill_sky_light(world_id, level as u8) {
                Ok(()) => 1,
                Err(_) => -1,
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_set_world_time",
        |caller: wasmi::Caller<'_, WasmHostState>,
         world_id: i32,
         world_age: i64,
         time_of_day: i64|
         -> i32 {
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            match limbo
                .worlds()
                .set_world_time(world_id, world_age, time_of_day, false)
            {
                Ok(()) => 1,
                Err(_) => -1,
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_set_view_distance",
        |caller: wasmi::Caller<'_, WasmHostState>, world_id: i32, chunks: i32| -> i32 {
            if chunks <= 0 {
                return -1;
            }
            let clamped_arg = chunks.clamp(1, 32) as u8;
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            match limbo.worlds().set_view_distance(world_id, clamped_arg) {
                Ok(actual) => i32::from(actual),
                Err(_) => -1,
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_set_world_falling",
        |caller: wasmi::Caller<'_, WasmHostState>, world_id: i32, allow_falling: i32| -> i32 {
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            match limbo
                .worlds()
                .set_disable_falling(world_id, allow_falling == 0)
            {
                Ok(()) => 1,
                Err(_) => -1,
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_register_command",
        |caller: wasmi::Caller<'_, WasmHostState>,
         world_id: i32,
         name_ptr: i32,
         name_len: i32|
         -> i32 {
            let Some(name) = read_wasm_string(&caller, name_ptr, name_len) else {
                return -1;
            };
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            match limbo.worlds().register_world_command(world_id, &name) {
                Ok(true) => {
                    limbo.broadcast_world_commands_refresh(world_id);
                    1
                }
                Ok(false) | Err(_) => -1,
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_destroy_world",
        |caller: wasmi::Caller<'_, WasmHostState>, world_id: i32| -> i32 {
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            let owner = caller.data().plugin_id.as_str();
            if limbo.worlds().destroy_world(world_id, Some(owner)) {
                1
            } else {
                -1
            }
        },
    )?;

    Ok(())
}
