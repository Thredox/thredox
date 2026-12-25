use super::runtime::{
    allocate_guest_slot, free_guest_buffers, LEGACY_SCRATCH_BASE, WASM_FUEL_BUDGET,
};
use super::runtime_lock::ManagedWasmRuntime;
use super::{WasmPluginMeta, WASM_ABI_VERSION};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use tracing::warn;

const MAX_PLUGIN_META_BYTES: usize = 16 * 1024;
pub(crate) const MAX_PLUGIN_CONFIG_BYTES: usize = 256 * 1024;

pub(crate) fn is_valid_plugin_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(crate) fn sanitize_fallback_id(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "plugin".to_string()
    } else {
        cleaned
    }
}

pub(crate) fn validate_sandbox_key(key: &str) -> Result<&str, &'static str> {
    if key.is_empty() || key.len() > 128 {
        return Err("Key must be between 1 and 128 bytes");
    }
    if key.contains('\0') {
        return Err("Key contains NUL byte");
    }
    if key.contains("..") {
        return Err("Key contains parent traversal '..'");
    }
    if key.contains('/') || key.contains('\\') || key.contains(':') {
        return Err("Key contains forbidden path separator or drive delimiter");
    }
    if key.starts_with('.') {
        return Err("Key must not start with '.'");
    }
    let path = Path::new(key);
    if path.is_absolute() {
        return Err("Absolute path is forbidden");
    }
    let mut comps = path.components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(key),
        _ => Err("Key must be a single relative filename"),
    }
}

pub(crate) fn resolve_sandboxed_path(
    plugins_root: &Path,
    plugin_id: &str,
    key: &str,
) -> Result<PathBuf, &'static str> {
    if !is_valid_plugin_id(plugin_id) {
        return Err("Invalid plugin id for sandbox directory");
    }
    let safe_key = validate_sandbox_key(key)?;
    Ok(plugins_root.join(plugin_id).join(safe_key))
}

pub(crate) fn read_sandboxed_config(
    plugins_root: &Path,
    plugin_id: &str,
    key: &str,
) -> Option<Vec<u8>> {
    let target_path = match resolve_sandboxed_path(plugins_root, plugin_id, key) {
        Ok(p) => p,
        Err(reason) => {
            warn!(
                target: "wasm_plugin",
                plugin = %plugin_id,
                key = %key,
                reason = %reason,
                "SECURITY VIOLATION: Blocked sandboxed config read"
            );
            return None;
        }
    };

    let meta = std::fs::symlink_metadata(&target_path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        warn!(
            target: "wasm_plugin",
            plugin = %plugin_id,
            key = %key,
            "SECURITY VIOLATION: Blocked non-regular/symlink file read"
        );
        return None;
    }
    if meta.len() > MAX_PLUGIN_CONFIG_BYTES as u64 {
        warn!(
            target: "wasm_plugin",
            plugin = %plugin_id,
            key = %key,
            size = meta.len(),
            "Blocked config read exceeding 256 KiB limit"
        );
        return None;
    }

    let bytes = std::fs::read(&target_path).ok()?;
    if bytes.len() > MAX_PLUGIN_CONFIG_BYTES {
        return None;
    }
    Some(bytes)
}

pub(crate) fn write_sandboxed_config(
    plugins_root: &Path,
    plugin_id: &str,
    key: &str,
    bytes: &[u8],
) -> i32 {
    let target_path = match resolve_sandboxed_path(plugins_root, plugin_id, key) {
        Ok(p) => p,
        Err(reason) => {
            warn!(
                target: "wasm_plugin",
                plugin = %plugin_id,
                key = %key,
                reason = %reason,
                "SECURITY VIOLATION: Blocked sandboxed config write"
            );
            return -1;
        }
    };

    let Some(parent_dir) = target_path.parent() else {
        return -1;
    };
    if std::fs::create_dir_all(parent_dir).is_err() {
        return -1;
    }

    if let Ok(meta) = std::fs::symlink_metadata(&target_path) {
        if meta.file_type().is_symlink() {
            warn!(
                target: "wasm_plugin",
                plugin = %plugin_id,
                key = %key,
                "SECURITY VIOLATION: Blocked config write to symlink"
            );
            return -1;
        }
    }

    if std::fs::write(&target_path, bytes).is_err() {
        return -1;
    }
    bytes.len() as i32
}

pub(crate) fn validate_plugin_metadata(meta: &WasmPluginMeta) -> Result<(), wasmi::Error> {
    if meta.abi_version != WASM_ABI_VERSION {
        warn!(
            plugin = %meta.name,
            id = %meta.id,
            plugin_abi = meta.abi_version,
            host_abi = WASM_ABI_VERSION,
            "Rejecting WASM plugin due to incompatible ABI version"
        );
        return Err(wasmi::Error::new(format!(
            "Incompatible WASM plugin ABI version: expected {}, got {}",
            WASM_ABI_VERSION, meta.abi_version
        )));
    }
    if !is_valid_plugin_id(&meta.id) {
        warn!(
            plugin = %meta.name,
            id = %meta.id,
            "Rejecting WASM plugin due to invalid plugin id"
        );
        return Err(wasmi::Error::new(format!(
            "Invalid WASM plugin id '{}': only [a-zA-Z0-9_-] allowed",
            meta.id
        )));
    }
    Ok(())
}

pub(crate) fn read_plugin_metadata(
    runtime: &Arc<ManagedWasmRuntime>,
) -> Result<Option<WasmPluginMeta>, wasmi::Error> {
    let mut rt = runtime.lock_blocking();
    let _ = rt.store.set_fuel(WASM_FUEL_BUDGET);

    let json_bytes = if let Ok(func) = rt
        .instance
        .get_typed_func::<(), i64>(&rt.store, "thredox_plugin_meta")
    {
        let packed = func.call(&mut rt.store, ())? as u64;
        let ptr = (packed >> 32) as u32 as usize;
        let len = (packed & 0xFFFF_FFFF) as u32 as usize;
        if len == 0 || len > MAX_PLUGIN_META_BYTES {
            return Err(wasmi::Error::new(
                "thredox_plugin_meta returned empty or oversized metadata",
            ));
        }
        let Some(mem) = rt.instance.get_memory(&rt.store, "memory") else {
            return Err(wasmi::Error::new(
                "WASM module missing exported memory for thredox_plugin_meta",
            ));
        };
        let data = mem.data(&rt.store);
        let end = ptr
            .checked_add(len)
            .ok_or_else(|| wasmi::Error::new("thredox_plugin_meta pointer overflow"))?;
        if end > data.len() {
            return Err(wasmi::Error::new(
                "thredox_plugin_meta slice out of WASM memory bounds",
            ));
        }
        data[ptr..end].to_vec()
    } else if let Ok(func) = rt
        .instance
        .get_typed_func::<(i32, i32), i32>(&rt.store, "thredox_plugin_meta")
    {
        let mut fallback = LEGACY_SCRATCH_BASE;
        let Some(mem) = rt.instance.get_memory(&rt.store, "memory") else {
            return Err(wasmi::Error::new(
                "WASM module missing exported memory for thredox_plugin_meta",
            ));
        };
        let out_ptr = allocate_guest_slot(&mut rt, &mem, MAX_PLUGIN_META_BYTES, &mut fallback)
            .ok_or_else(|| wasmi::Error::new("Failed allocating metadata buffer"))?;
        let written = func.call(&mut rt.store, (out_ptr.ptr, MAX_PLUGIN_META_BYTES as i32))?;
        let bytes = if written > 0 && (written as usize) <= MAX_PLUGIN_META_BYTES {
            let start = out_ptr.ptr as usize;
            let end = start + (written as usize);
            let data = mem.data(&rt.store);
            if end <= data.len() {
                Some(data[start..end].to_vec())
            } else {
                None
            }
        } else {
            None
        };
        free_guest_buffers(&mut rt, &[out_ptr]);
        bytes.ok_or_else(|| wasmi::Error::new("thredox_plugin_meta returned invalid length"))?
    } else {
        return Ok(None);
    };

    let meta: WasmPluginMeta = serde_json::from_slice(&json_bytes).map_err(|e| {
        wasmi::Error::new(format!("Invalid thredox_plugin_meta JSON payload: {}", e))
    })?;

    Ok(Some(meta))
}
