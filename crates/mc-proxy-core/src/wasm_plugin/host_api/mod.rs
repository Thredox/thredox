mod event_mutations;
mod events_and_config;
mod limbo_ops;
mod player_ops;

pub(crate) use event_mutations::MAX_WASM_COOKIE_BYTES;

use super::runtime::WasmHostState;

pub(crate) fn build_host_linker(
    engine: &wasmi::Engine,
) -> Result<wasmi::Linker<WasmHostState>, wasmi::Error> {
    let mut linker = wasmi::Linker::<WasmHostState>::new(engine);
    player_ops::register(&mut linker)?;
    events_and_config::register(&mut linker)?;
    event_mutations::register(&mut linker)?;
    limbo_ops::register(&mut linker)?;
    Ok(linker)
}
