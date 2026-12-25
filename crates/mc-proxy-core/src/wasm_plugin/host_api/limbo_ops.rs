use super::super::runtime::WasmHostState;

#[path = "limbo_ops_hud.rs"]
mod hud;
#[path = "limbo_ops_session.rs"]
mod session;
#[path = "limbo_ops_world.rs"]
mod world;

pub(super) fn register(linker: &mut wasmi::Linker<WasmHostState>) -> Result<(), wasmi::Error> {
    world::register(linker)?;
    session::register(linker)?;
    hud::register(linker)?;
    Ok(())
}
