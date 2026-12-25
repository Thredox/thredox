use super::runtime::{
    GuestBuffer, WasmPluginRuntime, WASM_MAX_MEMORY_BYTES, WASM_MAX_MEMORY_PAGES, WASM_PAGE_BYTES,
};
use uuid::Uuid;

pub(crate) fn allocate_guest_slot(
    rt: &mut WasmPluginRuntime,
    mem: &wasmi::Memory,
    len: usize,
    fallback_offset: &mut usize,
) -> Option<GuestBuffer> {
    if len == 0 {
        return Some(GuestBuffer {
            ptr: 1,
            len: 0,
            allocated: false,
        });
    }

    let alloc_fn = rt
        .instance
        .get_typed_func::<i32, i32>(&rt.store, "thredox_alloc")
        .or_else(|_| rt.instance.get_typed_func::<i32, i32>(&rt.store, "alloc"))
        .ok();

    if let Some(alloc) = alloc_fn {
        let ptr = alloc.call(&mut rt.store, len as i32).ok()?;
        if ptr <= 0 {
            return None;
        }
        let end = (ptr as usize).checked_add(len)?;
        if end > mem.data_size(&rt.store) {
            return None;
        }
        return Some(GuestBuffer {
            ptr,
            len,
            allocated: true,
        });
    }

    let base = *fallback_offset;
    let end = base.checked_add(len)?;
    if end > WASM_MAX_MEMORY_BYTES {
        return None;
    }
    let current_bytes = mem.data_size(&rt.store);
    if current_bytes < end {
        let current_pages = mem.size(&rt.store);
        let deficit = end - current_bytes;
        let pages_usize = deficit.div_ceil(WASM_PAGE_BYTES);
        let pages = u32::try_from(pages_usize).ok()?;
        let target_pages = current_pages.checked_add(pages)?;
        if target_pages > WASM_MAX_MEMORY_PAGES {
            return None;
        }
        if mem.grow(&mut rt.store, pages).is_err() {
            return None;
        }
    }
    *fallback_offset = end;
    Some(GuestBuffer {
        ptr: base as i32,
        len,
        allocated: false,
    })
}

pub(crate) fn alloc_and_write_bytes(
    rt: &mut WasmPluginRuntime,
    bytes: &[u8],
    fallback_offset: &mut usize,
) -> Option<GuestBuffer> {
    let mem = rt.instance.get_memory(&rt.store, "memory")?;
    let slot = allocate_guest_slot(rt, &mem, bytes.len(), fallback_offset)?;
    if !bytes.is_empty() {
        let start = slot.ptr as usize;
        let end = start + bytes.len();
        let data = mem.data_mut(&mut rt.store);
        if end > data.len() {
            return None;
        }
        data[start..end].copy_from_slice(bytes);
    }
    Some(slot)
}

pub(crate) fn free_guest_buffers(rt: &mut WasmPluginRuntime, buffers: &[GuestBuffer]) {
    let Ok(dealloc) = rt
        .instance
        .get_typed_func::<(i32, i32), ()>(&rt.store, "thredox_dealloc")
    else {
        return;
    };
    for buf in buffers {
        if buf.allocated && buf.ptr > 0 && buf.len > 0 {
            let _ = dealloc.call(&mut rt.store, (buf.ptr, buf.len as i32));
        }
    }
}

pub(crate) fn read_wasm_string<T>(
    caller: &wasmi::Caller<'_, T>,
    ptr: i32,
    len: i32,
) -> Option<String> {
    if ptr < 0 || len < 0 {
        return None;
    }
    if len == 0 {
        return Some(String::new());
    }
    let mem = caller.get_export("memory")?.into_memory()?;
    let data = mem.data(caller);
    let start = ptr as usize;
    let end = start.checked_add(len as usize)?;
    if end <= data.len() {
        let slice = &data[start..end];
        std::str::from_utf8(slice).ok().map(|s| s.to_string())
    } else {
        None
    }
}

pub(crate) fn read_wasm_bytes<T>(
    caller: &wasmi::Caller<'_, T>,
    ptr: i32,
    len: i32,
) -> Option<Vec<u8>> {
    if ptr < 0 || len < 0 {
        return None;
    }
    if len == 0 {
        return Some(Vec::new());
    }
    let mem = caller.get_export("memory")?.into_memory()?;
    let data = mem.data(caller);
    let start = ptr as usize;
    let end = start.checked_add(len as usize)?;
    if end <= data.len() {
        Some(data[start..end].to_vec())
    } else {
        None
    }
}

pub(crate) fn read_wasm_uuid<T>(caller: &wasmi::Caller<'_, T>, ptr: i32) -> Option<Uuid> {
    let bytes = read_wasm_bytes(caller, ptr, 16)?;
    let arr: [u8; 16] = bytes.try_into().ok()?;
    Some(Uuid::from_bytes(arr))
}

pub(crate) fn write_wasm_bytes<T>(
    caller: &mut wasmi::Caller<'_, T>,
    ptr: i32,
    bytes: &[u8],
    max_len: i32,
) -> Option<i32> {
    if ptr < 0 || max_len < 0 {
        return None;
    }
    let mem = caller.get_export("memory")?.into_memory()?;
    let data = mem.data_mut(caller);
    let start = ptr as usize;
    let copy_len = bytes.len().min(max_len as usize);
    let end = start.checked_add(copy_len)?;
    if end <= data.len() {
        data[start..end].copy_from_slice(&bytes[..copy_len]);
        Some(copy_len as i32)
    } else {
        None
    }
}

pub(crate) fn write_wasm_bytes_or_needed<T>(
    caller: &mut wasmi::Caller<'_, T>,
    ptr: i32,
    bytes: &[u8],
    max_len: i32,
) -> i32 {
    if max_len < 0 {
        return -1;
    }
    if bytes.len() > max_len as usize {
        let Ok(needed_i32) = i32::try_from(bytes.len()) else {
            return -1;
        };
        return needed_i32
            .checked_neg()
            .and_then(|v| v.checked_sub(1))
            .unwrap_or(-1);
    }
    write_wasm_bytes(caller, ptr, bytes, max_len).unwrap_or(-1)
}
