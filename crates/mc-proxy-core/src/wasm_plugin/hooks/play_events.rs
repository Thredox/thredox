use super::super::exports::ExportedWasmHooks;
use super::super::host_api::MAX_WASM_COOKIE_BYTES;
use super::super::runtime::{HostServices, LoadedWasmPlugin};
use super::session::{call_typed_or_zero_hook, push_buf};
use uuid::Uuid;

const MAX_TAB_SUGGESTIONS: usize = 512;
const MAX_TAB_ENTRY_BYTES: usize = 256;

#[derive(Default)]
pub(crate) struct CommandExecuteOutcome {
    pub(crate) cancelled: bool,
    pub(crate) modified_command: Option<String>,
}

#[derive(Default)]
pub(crate) struct CookieResponseOutcome {
    pub(crate) cancelled: bool,
    pub(crate) key: Option<String>,
    pub(crate) payload: Option<Option<Vec<u8>>>,
}

#[derive(Default)]
pub(crate) struct StoreCookieOutcome {
    pub(crate) cancelled: bool,
    pub(crate) key: Option<String>,
    pub(crate) payload: Option<Vec<u8>>,
}

impl LoadedWasmPlugin {
    pub(crate) fn dispatch_proxy_initialize(
        &self,
        services: &HostServices,
    ) -> Result<(), wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::PROXY_INITIALIZE) {
            return Ok(());
        }
        self.call_hook_with_all_services("on_proxy_initialize", services)
            .map(|_| ())
    }

    pub(crate) fn dispatch_proxy_shutdown(
        &self,
        services: &HostServices,
    ) -> Result<(), wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::PROXY_SHUTDOWN) {
            return Ok(());
        }
        self.call_hook_with_all_services("on_proxy_shutdown", services)
            .map(|_| ())
    }

    pub(crate) fn dispatch_connection_handshake(
        &self,
        ip: &str,
        protocol_version: i32,
        services: &HostServices,
    ) -> Result<(), wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::CONNECTION_HANDSHAKE) {
            return Ok(());
        }
        let mut rt = self.lock_and_prepare_hook(services);
        let _ = call_typed_or_zero_hook(&mut rt, "on_connection_handshake", |rt, fb, bufs| {
            let (ip_ptr, ip_len) = push_buf(rt, ip.as_bytes(), fb, bufs)?;
            Some((ip_ptr, ip_len, protocol_version))
        })?;
        Ok(())
    }

    pub(crate) fn dispatch_login(
        &self,
        uuid: Uuid,
        username: &str,
        ip: &str,
        is_transferred: bool,
        services: &HostServices,
    ) -> Result<(bool, Option<String>), wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::LOGIN) {
            return Ok((false, None));
        }
        let mut rt = self.lock_and_prepare_hook(services);
        let ran = call_typed_or_zero_hook(&mut rt, "on_login", |rt, fb, bufs| {
            let (u_ptr, _) = push_buf(rt, uuid.as_bytes(), fb, bufs)?;
            let (n_ptr, n_len) = push_buf(rt, username.as_bytes(), fb, bufs)?;
            let (i_ptr, i_len) = push_buf(rt, ip.as_bytes(), fb, bufs)?;
            Some((u_ptr, n_ptr, n_len, i_ptr, i_len, i32::from(is_transferred)))
        })?;
        if !ran {
            return Ok((false, None));
        }
        let data = rt.store.data_mut();
        Ok((
            data.event_cancelled || data.deny_reason.is_some(),
            data.deny_reason.take(),
        ))
    }

    pub(crate) fn dispatch_post_login(
        &self,
        uuid: Uuid,
        username: &str,
        ip: &str,
        is_transferred: bool,
        services: &HostServices,
    ) -> Result<(), wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::POST_LOGIN) {
            return Ok(());
        }
        let mut rt = self.lock_and_prepare_hook(services);
        let _ = call_typed_or_zero_hook(&mut rt, "on_post_login", |rt, fb, bufs| {
            let (u_ptr, _) = push_buf(rt, uuid.as_bytes(), fb, bufs)?;
            let (n_ptr, n_len) = push_buf(rt, username.as_bytes(), fb, bufs)?;
            let (i_ptr, i_len) = push_buf(rt, ip.as_bytes(), fb, bufs)?;
            Some((u_ptr, n_ptr, n_len, i_ptr, i_len, i32::from(is_transferred)))
        })?;
        Ok(())
    }

    pub(crate) fn dispatch_player_configuration(
        &self,
        uuid: Uuid,
        username: &str,
        services: &HostServices,
    ) -> Result<(), wasmi::Error> {
        self.dispatch_uuid_str_hook(
            "on_player_configuration",
            self.exports_hook(ExportedWasmHooks::PLAYER_CONFIGURATION),
            uuid,
            username,
            services,
        )
        .map(|_| ())
    }

    pub(crate) fn dispatch_command_execute(
        &self,
        uuid: Uuid,
        command: &str,
        services: &HostServices,
    ) -> Result<CommandExecuteOutcome, wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::COMMAND_EXECUTE) {
            return Ok(CommandExecuteOutcome::default());
        }
        let mut rt = self.lock_and_prepare_hook(services);
        let ran = call_typed_or_zero_hook(&mut rt, "on_command_execute", |rt, fb, bufs| {
            let (u_ptr, _) = push_buf(rt, uuid.as_bytes(), fb, bufs)?;
            let (c_ptr, c_len) = push_buf(rt, command.as_bytes(), fb, bufs)?;
            Some((u_ptr, c_ptr, c_len))
        })?;
        if !ran {
            return Ok(CommandExecuteOutcome::default());
        }
        let data = rt.store.data_mut();
        Ok(CommandExecuteOutcome {
            cancelled: data.event_cancelled,
            modified_command: data.modified_command.take(),
        })
    }

    pub(crate) fn dispatch_tab_complete(
        &self,
        uuid: Uuid,
        partial: &str,
        suggestions: &[String],
        services: &HostServices,
    ) -> Result<(bool, Option<Vec<String>>), wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::TAB_COMPLETE) {
            return Ok((false, None));
        }
        let mut rt = self.lock_and_prepare_hook(services);
        rt.store.data_mut().tab_suggestions = suggestions
            .iter()
            .take(MAX_TAB_SUGGESTIONS)
            .filter(|s| s.len() <= MAX_TAB_ENTRY_BYTES)
            .cloned()
            .collect();
        let ran = call_typed_or_zero_hook(&mut rt, "on_tab_complete", |rt, fb, bufs| {
            let (u_ptr, _) = push_buf(rt, uuid.as_bytes(), fb, bufs)?;
            let (p_ptr, p_len) = push_buf(rt, partial.as_bytes(), fb, bufs)?;
            Some((u_ptr, p_ptr, p_len))
        })?;
        if !ran {
            return Ok((false, None));
        }
        let data = rt.store.data_mut();
        let updated = if data.tab_modified {
            Some(std::mem::take(&mut data.tab_suggestions))
        } else {
            None
        };
        Ok((data.event_cancelled, updated))
    }

    pub(crate) fn dispatch_resource_pack_response(
        &self,
        uuid: Uuid,
        pack_id: Option<Uuid>,
        status: i32,
        services: &HostServices,
    ) -> Result<(), wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::RESOURCE_PACK_RESPONSE) {
            return Ok(());
        }
        let mut rt = self.lock_and_prepare_hook(services);
        let pack_uuid = pack_id.unwrap_or_else(Uuid::nil);
        let has_pack = i32::from(pack_id.is_some());
        let _ = call_typed_or_zero_hook(&mut rt, "on_resource_pack_response", |rt, fb, bufs| {
            let (u_ptr, _) = push_buf(rt, uuid.as_bytes(), fb, bufs)?;
            let (p_ptr, _) = push_buf(rt, pack_uuid.as_bytes(), fb, bufs)?;
            Some((u_ptr, p_ptr, has_pack, status))
        })?;
        Ok(())
    }

    pub(crate) fn dispatch_cookie_request(
        &self,
        uuid: Uuid,
        key: &str,
        services: &HostServices,
    ) -> Result<(bool, Option<String>), wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::COOKIE_REQUEST) {
            return Ok((false, None));
        }
        let mut rt = self.lock_and_prepare_hook(services);
        let ran = call_typed_or_zero_hook(&mut rt, "on_cookie_request", |rt, fb, bufs| {
            let (u_ptr, _) = push_buf(rt, uuid.as_bytes(), fb, bufs)?;
            let (k_ptr, k_len) = push_buf(rt, key.as_bytes(), fb, bufs)?;
            Some((u_ptr, k_ptr, k_len))
        })?;
        if !ran {
            return Ok((false, None));
        }
        let data = rt.store.data_mut();
        let key_out = if data.cookie_key_modified {
            data.cookie_key.take()
        } else {
            None
        };
        Ok((data.event_cancelled, key_out))
    }

    pub(crate) fn dispatch_cookie_response(
        &self,
        uuid: Uuid,
        key: &str,
        payload: Option<&[u8]>,
        services: &HostServices,
    ) -> Result<CookieResponseOutcome, wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::COOKIE_RESPONSE) {
            return Ok(CookieResponseOutcome::default());
        }
        let mut rt = self.lock_and_prepare_hook(services);
        let ran = call_typed_or_zero_hook(&mut rt, "on_cookie_response", |rt, fb, bufs| {
            let (u_ptr, _) = push_buf(rt, uuid.as_bytes(), fb, bufs)?;
            let (k_ptr, k_len) = push_buf(rt, key.as_bytes(), fb, bufs)?;
            let (has_payload, p_ptr, p_len) = match payload {
                Some(bytes) => {
                    let capped = &bytes[..bytes.len().min(MAX_WASM_COOKIE_BYTES)];
                    let (ptr, len) = push_buf(rt, capped, fb, bufs)?;
                    (1, ptr, len)
                }
                None => (0, 0, 0),
            };
            Some((u_ptr, k_ptr, k_len, has_payload, p_ptr, p_len))
        })?;
        if !ran {
            return Ok(CookieResponseOutcome::default());
        }
        let data = rt.store.data_mut();
        Ok(CookieResponseOutcome {
            cancelled: data.event_cancelled,
            key: if data.cookie_key_modified {
                data.cookie_key.take()
            } else {
                None
            },
            payload: if data.cookie_payload_modified {
                data.cookie_payload.take()
            } else {
                None
            },
        })
    }

    pub(crate) fn dispatch_store_cookie(
        &self,
        uuid: Uuid,
        key: &str,
        payload: &[u8],
        services: &HostServices,
    ) -> Result<StoreCookieOutcome, wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::STORE_COOKIE) {
            return Ok(StoreCookieOutcome::default());
        }
        let mut rt = self.lock_and_prepare_hook(services);
        let capped = &payload[..payload.len().min(MAX_WASM_COOKIE_BYTES)];
        let ran = call_typed_or_zero_hook(&mut rt, "on_store_cookie", |rt, fb, bufs| {
            let (u_ptr, _) = push_buf(rt, uuid.as_bytes(), fb, bufs)?;
            let (k_ptr, k_len) = push_buf(rt, key.as_bytes(), fb, bufs)?;
            let (p_ptr, p_len) = push_buf(rt, capped, fb, bufs)?;
            Some((u_ptr, k_ptr, k_len, p_ptr, p_len))
        })?;
        if !ran {
            return Ok(StoreCookieOutcome::default());
        }
        let data = rt.store.data_mut();
        Ok(StoreCookieOutcome {
            cancelled: data.event_cancelled,
            key: if data.cookie_key_modified {
                data.cookie_key.take()
            } else {
                None
            },
            payload: if data.cookie_payload_modified {
                data.cookie_payload.take().flatten()
            } else {
                None
            },
        })
    }

    pub(crate) fn dispatch_server_links(
        &self,
        uuid: Uuid,
        services: &HostServices,
    ) -> Result<bool, wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::SERVER_LINKS) {
            return Ok(false);
        }
        let mut rt = self.lock_and_prepare_hook(services);
        let ran = call_typed_or_zero_hook(&mut rt, "on_server_links", |rt, fb, bufs| {
            let (u_ptr, _) = push_buf(rt, uuid.as_bytes(), fb, bufs)?;
            Some(u_ptr)
        })?;
        if !ran {
            return Ok(false);
        }
        Ok(rt.store.data().event_cancelled)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dispatch_player_settings_changed(
        &self,
        uuid: Uuid,
        locale: &str,
        view_distance: i8,
        chat_mode: i32,
        chat_colors: bool,
        skin_parts: u8,
        main_hand: i32,
        services: &HostServices,
    ) -> Result<(), wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::PLAYER_SETTINGS_CHANGED) {
            return Ok(());
        }
        let mut rt = self.lock_and_prepare_hook(services);
        let _ = call_typed_or_zero_hook(&mut rt, "on_player_settings_changed", |rt, fb, bufs| {
            let (u_ptr, _) = push_buf(rt, uuid.as_bytes(), fb, bufs)?;
            let (l_ptr, l_len) = push_buf(rt, locale.as_bytes(), fb, bufs)?;
            Some((
                u_ptr,
                l_ptr,
                l_len,
                i32::from(view_distance),
                chat_mode,
                i32::from(chat_colors),
                i32::from(skin_parts),
                main_hand,
            ))
        })?;
        Ok(())
    }

    pub(crate) fn dispatch_player_loaded(
        &self,
        uuid: Uuid,
        server_name: &str,
        services: &HostServices,
    ) -> Result<(), wasmi::Error> {
        self.dispatch_uuid_str_hook(
            "on_player_loaded",
            self.exports_hook(ExportedWasmHooks::PLAYER_LOADED),
            uuid,
            server_name,
            services,
        )
        .map(|_| ())
    }
}
