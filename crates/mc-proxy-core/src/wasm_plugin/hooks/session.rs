use super::super::exports::ExportedWasmHooks;
use super::super::runtime::{
    alloc_and_write_bytes, free_guest_buffers, GuestBuffer, HostServices, LoadedWasmPlugin,
    WasmPluginRuntime, LEGACY_SCRATCH_BASE,
};
use super::{invoke_zero_arg_hook, HookOutcome};
use uuid::Uuid;

/// Dispatches a hook exported as `(P) -> ()` or `(P) -> i32`, falling back to `() -> ()`/`i32`.
/// Returns `Ok(false)` if guest buffer allocation failed and the call was skipped.
pub(super) fn call_typed_or_zero_hook<P: wasmi::WasmParams>(
    rt: &mut WasmPluginRuntime,
    hook_name: &str,
    build_args: impl FnOnce(&mut WasmPluginRuntime, &mut usize, &mut Vec<GuestBuffer>) -> Option<P>,
) -> Result<bool, wasmi::Error> {
    let func_unit = rt
        .instance
        .get_typed_func::<P, ()>(&rt.store, hook_name)
        .ok();
    let func_i32 = rt
        .instance
        .get_typed_func::<P, i32>(&rt.store, hook_name)
        .ok();
    if func_unit.is_none() && func_i32.is_none() {
        invoke_zero_arg_hook(rt, hook_name)?;
        return Ok(true);
    }

    let mut fallback = LEGACY_SCRATCH_BASE;
    let mut bufs = Vec::new();
    let Some(args) = build_args(rt, &mut fallback, &mut bufs) else {
        free_guest_buffers(rt, &bufs);
        return Ok(false);
    };

    let call_res = if let Some(func) = func_unit {
        func.call(&mut rt.store, args)
    } else if let Some(func) = func_i32 {
        func.call(&mut rt.store, args).map(|_| ())
    } else {
        Ok(())
    };
    free_guest_buffers(rt, &bufs);
    call_res?;
    Ok(true)
}

pub(super) fn push_buf(
    rt: &mut WasmPluginRuntime,
    bytes: &[u8],
    fallback: &mut usize,
    bufs: &mut Vec<GuestBuffer>,
) -> Option<(i32, i32)> {
    let buf = alloc_and_write_bytes(rt, bytes, fallback)?;
    let pair = (buf.ptr, buf.len as i32);
    bufs.push(buf);
    Some(pair)
}

impl LoadedWasmPlugin {
    pub(crate) fn dispatch_pre_login(
        &self,
        username: &str,
        ip: &str,
        services: &HostServices,
    ) -> Result<HookOutcome, wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::PRE_LOGIN) {
            return Ok(HookOutcome::default());
        }

        let mut rt = self.lock_and_prepare_hook(services);
        let ran = call_typed_or_zero_hook(&mut rt, "on_pre_login", |rt, fb, bufs| {
            let (u_ptr, u_len) = push_buf(rt, username.as_bytes(), fb, bufs)?;
            let (i_ptr, i_len) = push_buf(rt, ip.as_bytes(), fb, bufs)?;
            Some((u_ptr, u_len, i_ptr, i_len))
        })?;
        if !ran {
            return Ok(HookOutcome::default());
        }

        let data = rt.store.data_mut();
        Ok(HookOutcome {
            cancelled: data.event_cancelled || data.deny_reason.is_some(),
            deny_reason: data.deny_reason.take(),
            ..HookOutcome::default()
        })
    }

    pub(crate) fn dispatch_proxy_ping(
        &self,
        motd: &str,
        online: i32,
        max: i32,
        samples: &[(String, Uuid)],
        services: &HostServices,
    ) -> Result<HookOutcome, wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::PROXY_PING) {
            return Ok(HookOutcome::default());
        }

        let mut rt = self.lock_and_prepare_hook(services);
        rt.store.data_mut().sample_players = Some(samples.to_vec());
        let ran = call_typed_or_zero_hook(&mut rt, "on_proxy_ping", |rt, fb, bufs| {
            let (m_ptr, m_len) = push_buf(rt, motd.as_bytes(), fb, bufs)?;
            Some((m_ptr, m_len, online, max))
        })?;
        if !ran {
            return Ok(HookOutcome::default());
        }

        let data = rt.store.data_mut();
        Ok(HookOutcome {
            cancelled: data.event_cancelled,
            mutated_motd: data.mutated_motd.take(),
            max_players: data.max_players_override.take(),
            online_players: data.online_players_override.take(),
            sample_players: if data.sample_players_modified {
                data.sample_players.take()
            } else {
                None
            },
            ..HookOutcome::default()
        })
    }

    pub(super) fn dispatch_uuid_str_hook(
        &self,
        hook_name: &str,
        enabled: bool,
        uuid: Uuid,
        text: &str,
        services: &HostServices,
    ) -> Result<HookOutcome, wasmi::Error> {
        if !enabled {
            return Ok(HookOutcome::default());
        }

        let mut rt = self.lock_and_prepare_hook(services);
        let ran = call_typed_or_zero_hook(&mut rt, hook_name, |rt, fb, bufs| {
            let (u_ptr, _) = push_buf(rt, uuid.as_bytes(), fb, bufs)?;
            let (t_ptr, t_len) = push_buf(rt, text.as_bytes(), fb, bufs)?;
            Some((u_ptr, t_ptr, t_len))
        })?;
        if !ran {
            return Ok(HookOutcome::default());
        }

        let data = rt.store.data_mut();
        Ok(HookOutcome {
            cancelled: data.event_cancelled,
            deny_reason: data.deny_reason.take(),
            redirected_server: data.redirected_server.take(),
            ..HookOutcome::default()
        })
    }

    pub(crate) fn dispatch_server_pre_connect(
        &self,
        uuid: Uuid,
        target_server: &str,
        services: &HostServices,
    ) -> Result<HookOutcome, wasmi::Error> {
        self.dispatch_uuid_str_hook(
            "on_server_pre_connect",
            self.exports_hook(ExportedWasmHooks::SERVER_PRE_CONNECT),
            uuid,
            target_server,
            services,
        )
    }

    pub(crate) fn dispatch_server_connected(
        &self,
        uuid: Uuid,
        server: &str,
        services: &HostServices,
    ) -> Result<(), wasmi::Error> {
        self.dispatch_uuid_str_hook(
            "on_server_connected",
            self.exports_hook(ExportedWasmHooks::SERVER_CONNECTED),
            uuid,
            server,
            services,
        )
        .map(|_| ())
    }

    pub(crate) fn dispatch_player_chat(
        &self,
        uuid: Uuid,
        message: &str,
        is_signed: bool,
        services: &HostServices,
    ) -> Result<HookOutcome, wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::PLAYER_CHAT) {
            return Ok(HookOutcome::default());
        }
        let mut rt = self.lock_and_prepare_hook(services);
        rt.store.data_mut().chat_is_signed = is_signed;
        let ran = call_typed_or_zero_hook(&mut rt, "on_player_chat", |rt, fb, bufs| {
            let (u_ptr, _) = push_buf(rt, uuid.as_bytes(), fb, bufs)?;
            let (m_ptr, m_len) = push_buf(rt, message.as_bytes(), fb, bufs)?;
            Some((u_ptr, m_ptr, m_len))
        })?;
        if !ran {
            return Ok(HookOutcome::default());
        }
        let data = rt.store.data_mut();
        Ok(HookOutcome {
            cancelled: data.event_cancelled,
            modified_message: data.modified_chat_message.take(),
            ..HookOutcome::default()
        })
    }

    pub(crate) fn dispatch_kicked_from_server(
        &self,
        uuid: Uuid,
        server: &str,
        reason: &str,
        services: &HostServices,
    ) -> Result<HookOutcome, wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::KICKED_FROM_SERVER) {
            return Ok(HookOutcome::default());
        }

        let mut rt = self.lock_and_prepare_hook(services);
        let ran = call_typed_or_zero_hook(&mut rt, "on_kicked_from_server", |rt, fb, bufs| {
            let (u_ptr, _) = push_buf(rt, uuid.as_bytes(), fb, bufs)?;
            let (s_ptr, s_len) = push_buf(rt, server.as_bytes(), fb, bufs)?;
            let (r_ptr, r_len) = push_buf(rt, reason.as_bytes(), fb, bufs)?;
            Some((u_ptr, s_ptr, s_len, r_ptr, r_len))
        })?;
        if !ran {
            return Ok(HookOutcome::default());
        }

        let data = rt.store.data_mut();
        Ok(HookOutcome {
            cancelled: data.event_cancelled,
            redirected_server: data.redirected_server.take(),
            limbo_world: data.limbo_world.take(),
            limbo_message: data.limbo_message.take(),
            ..HookOutcome::default()
        })
    }

    pub(crate) fn dispatch_plugin_message(
        &self,
        uuid: Uuid,
        channel: &str,
        payload: &[u8],
        services: &HostServices,
    ) -> Result<bool, wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::PLUGIN_MESSAGE) {
            return Ok(false);
        }

        let mut rt = self.lock_and_prepare_hook(services);
        let ran = call_typed_or_zero_hook(&mut rt, "on_plugin_message", |rt, fb, bufs| {
            let (u_ptr, _) = push_buf(rt, uuid.as_bytes(), fb, bufs)?;
            let (c_ptr, c_len) = push_buf(rt, channel.as_bytes(), fb, bufs)?;
            let (d_ptr, d_len) = push_buf(rt, payload, fb, bufs)?;
            Some((u_ptr, c_ptr, c_len, d_ptr, d_len))
        })?;
        if !ran {
            return Ok(false);
        }

        Ok(rt.store.data().event_cancelled)
    }

    pub(crate) fn dispatch_pre_transfer(
        &self,
        uuid: Uuid,
        host: &str,
        port: u16,
        services: &HostServices,
    ) -> Result<HookOutcome, wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::PRE_TRANSFER) {
            return Ok(HookOutcome::default());
        }

        let mut rt = self.lock_and_prepare_hook(services);
        let ran = call_typed_or_zero_hook(&mut rt, "on_pre_transfer", |rt, fb, bufs| {
            let (u_ptr, _) = push_buf(rt, uuid.as_bytes(), fb, bufs)?;
            let (h_ptr, h_len) = push_buf(rt, host.as_bytes(), fb, bufs)?;
            Some((u_ptr, h_ptr, h_len, port as i32))
        })?;
        if !ran {
            return Ok(HookOutcome::default());
        }

        let data = rt.store.data_mut();
        Ok(HookOutcome {
            cancelled: data.event_cancelled,
            ..HookOutcome::default()
        })
    }

    pub(crate) fn dispatch_disconnect(
        &self,
        uuid: Uuid,
        username: &str,
        disconnect_reason: Option<String>,
        services: &HostServices,
    ) -> Result<(), wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::DISCONNECT) {
            return Ok(());
        }
        let mut rt = self.lock_and_prepare_hook(services);
        rt.store.data_mut().disconnect_reason = disconnect_reason;
        let _ = call_typed_or_zero_hook(&mut rt, "on_disconnect", |rt, fb, bufs| {
            let (u_ptr, _) = push_buf(rt, uuid.as_bytes(), fb, bufs)?;
            let (n_ptr, n_len) = push_buf(rt, username.as_bytes(), fb, bufs)?;
            Some((u_ptr, n_ptr, n_len))
        })?;
        Ok(())
    }
}
