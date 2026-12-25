#[doc(hidden)]
pub mod __internal {
    pub use crate::macros_events::{
        apply_chat_result, apply_command_result, apply_kick_result,
        auto_unsubscribe_generic_packets, mark_limbo_command_unhandled, meta_to_json,
        pack_meta_json, read_opt_uuid, reset_limbo_command_unhandled, take_limbo_command_unhandled,
        with_opt_bytes,
    };
    use crate::{ffi, CommandSender, PermissionResult, Uuid};

    pub fn alloc(len: i32) -> i32 {
        ffi::guest_alloc(len)
    }

    pub fn dealloc(ptr: i32, len: i32) {
        ffi::guest_dealloc(ptr, len);
    }

    pub fn with_str<R>(ptr: i32, len: i32, f: impl FnOnce(&str) -> R) -> R {
        let s = ffi::read_guest_str(ptr, len);
        f(&s)
    }

    pub fn with_two_strs<R>(
        p1: i32,
        l1: i32,
        p2: i32,
        l2: i32,
        f: impl FnOnce(&str, &str) -> R,
    ) -> R {
        let s1 = ffi::read_guest_str(p1, l1);
        let s2 = ffi::read_guest_str(p2, l2);
        f(&s1, &s2)
    }

    pub fn with_bytes<R>(ptr: i32, len: i32, f: impl FnOnce(&[u8]) -> R) -> R {
        let bytes = ffi::read_guest_bytes(ptr, len);
        f(&bytes)
    }

    pub fn read_uuid(ptr: i32) -> Uuid {
        Uuid::from_bytes(ffi::read_guest_uuid(ptr))
    }

    pub fn build_command_sender(uuid_ptr: i32, is_console: i32) -> CommandSender {
        if is_console != 0 {
            CommandSender::Console
        } else {
            CommandSender::Player(read_uuid(uuid_ptr))
        }
    }

    pub fn dispatch_command<F>(
        uuid_ptr: i32,
        is_console: i32,
        cmd_ptr: i32,
        cmd_len: i32,
        args_ptr: i32,
        args_len: i32,
        f: F,
    ) where
        F: FnOnce(CommandSender, &str, &[&str]),
    {
        let sender = build_command_sender(uuid_ptr, is_console);
        let cmd = ffi::read_guest_str(cmd_ptr, cmd_len);
        let args_str = ffi::read_guest_str(args_ptr, args_len);
        let args: Vec<&str> = args_str.split_whitespace().collect();
        f(sender, &cmd, &args);
    }

    pub fn permission_to_i32(res: PermissionResult) -> i32 {
        match res {
            PermissionResult::Allow => 1,
            PermissionResult::Deny => -1,
            PermissionResult::Undefined => 0,
        }
    }
}

/// Exports all Thredox Host ABI v1 entry points for a `Plugin` implementation without boilerplate.
#[macro_export]
macro_rules! export_plugin {
    ($plugin_ty:ty) => {
        static __THREDOX_PLUGIN_INSTANCE: std::sync::Mutex<Option<$plugin_ty>> =
            std::sync::Mutex::new(None);
        static __THREDOX_PLUGIN_META_JSON: std::sync::OnceLock<String> = std::sync::OnceLock::new();

        fn __thredox_with_plugin<R>(f: impl FnOnce(&mut $plugin_ty) -> R) -> R {
            let mut guard = match __THREDOX_PLUGIN_INSTANCE.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            let plugin = guard.get_or_insert_with(<$plugin_ty as Default>::default);
            f(plugin)
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn thredox_alloc(len: i32) -> i32 {
            $crate::__internal::alloc(len)
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn thredox_dealloc(ptr: i32, len: i32) {
            $crate::__internal::dealloc(ptr, len)
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn thredox_plugin_meta() -> i64 {
            __thredox_with_plugin(|p| {
                let meta = $crate::Plugin::meta(p);
                $crate::__internal::pack_meta_json(&__THREDOX_PLUGIN_META_JSON, &meta)
            })
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_load() -> i32 {
            __thredox_with_plugin(|p| $crate::Plugin::on_load(p));
            0
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_unload() -> i32 {
            __thredox_with_plugin(|p| $crate::Plugin::on_unload(p));
            0
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_pre_login(
            username_ptr: i32,
            username_len: i32,
            ip_ptr: i32,
            ip_len: i32,
        ) {
            $crate::__internal::with_two_strs(
                username_ptr,
                username_len,
                ip_ptr,
                ip_len,
                |username, ip| {
                    __thredox_with_plugin(|p| $crate::Plugin::on_pre_login(p, username, ip));
                },
            );
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_proxy_ping(motd_ptr: i32, motd_len: i32, online: i32, max: i32) {
            $crate::__internal::with_str(motd_ptr, motd_len, |motd| {
                __thredox_with_plugin(|p| $crate::Plugin::on_proxy_ping(p, motd, online, max));
            });
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_server_pre_connect(uuid_ptr: i32, target_ptr: i32, target_len: i32) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            $crate::__internal::with_str(target_ptr, target_len, |target| {
                __thredox_with_plugin(|p| {
                    $crate::Plugin::on_server_pre_connect(p, uuid, target);
                });
            });
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_disconnect(uuid_ptr: i32, username_ptr: i32, username_len: i32) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            let reason = $crate::event::disconnect_reason();
            $crate::__internal::with_str(username_ptr, username_len, |username| {
                __thredox_with_plugin(|p| {
                    $crate::Plugin::on_disconnect(p, uuid, username);
                    $crate::Plugin::on_disconnect_reason(p, uuid, username, reason.as_deref());
                });
            });
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_command(
            sender_uuid_ptr: i32,
            is_console: i32,
            cmd_ptr: i32,
            cmd_len: i32,
            args_ptr: i32,
            args_len: i32,
        ) {
            $crate::__internal::dispatch_command(
                sender_uuid_ptr,
                is_console,
                cmd_ptr,
                cmd_len,
                args_ptr,
                args_len,
                |sender, cmd, args| {
                    __thredox_with_plugin(|p| $crate::Plugin::on_command(p, sender, cmd, args));
                },
            );
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_permission_check(uuid_ptr: i32, node_ptr: i32, node_len: i32) -> i32 {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            $crate::__internal::with_str(node_ptr, node_len, |node| {
                __thredox_with_plugin(|p| {
                    $crate::__internal::permission_to_i32($crate::Plugin::on_permission_check(
                        p, uuid, node,
                    ))
                })
            })
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_scheduled_task(callback_id: i32) {
            __thredox_with_plugin(|p| $crate::Plugin::on_scheduled_task(p, callback_id));
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_server_connected(uuid_ptr: i32, srv_ptr: i32, srv_len: i32) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            $crate::__internal::with_str(srv_ptr, srv_len, |server| {
                __thredox_with_plugin(|p| $crate::Plugin::on_server_connected(p, uuid, server));
            });
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_kicked_from_server(
            uuid_ptr: i32,
            srv_ptr: i32,
            srv_len: i32,
            reason_ptr: i32,
            reason_len: i32,
        ) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            $crate::__internal::with_two_strs(
                srv_ptr,
                srv_len,
                reason_ptr,
                reason_len,
                |server, reason| {
                    __thredox_with_plugin(|p| {
                        $crate::Plugin::on_kicked_from_server(p, uuid, server, reason);
                        let res =
                            $crate::Plugin::on_kicked_from_server_result(p, uuid, server, reason);
                        $crate::__internal::apply_kick_result(res);
                    });
                },
            );
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_player_chat(uuid_ptr: i32, msg_ptr: i32, msg_len: i32) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            $crate::__internal::with_str(msg_ptr, msg_len, |message| {
                __thredox_with_plugin(|p| {
                    $crate::Plugin::on_player_chat(p, uuid, message);
                    let res = $crate::Plugin::on_player_chat_result(p, uuid, message);
                    $crate::__internal::apply_chat_result(res);
                });
            });
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_plugin_message(
            uuid_ptr: i32,
            ch_ptr: i32,
            ch_len: i32,
            data_ptr: i32,
            data_len: i32,
        ) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            $crate::__internal::with_str(ch_ptr, ch_len, |channel| {
                $crate::__internal::with_bytes(data_ptr, data_len, |data| {
                    __thredox_with_plugin(|p| {
                        $crate::Plugin::on_plugin_message(p, uuid, channel, data);
                    });
                });
            });
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_pre_transfer(uuid_ptr: i32, host_ptr: i32, host_len: i32, port: i32) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            let port_u16 = (port.clamp(0, u16::MAX as i32)) as u16;
            $crate::__internal::with_str(host_ptr, host_len, |host| {
                __thredox_with_plugin(|p| $crate::Plugin::on_pre_transfer(p, uuid, host, port_u16));
            });
        }

        $crate::__export_limbo_hooks!();

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_proxy_initialize() {
            __thredox_with_plugin(|p| $crate::Plugin::on_proxy_initialize(p));
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_proxy_shutdown() {
            __thredox_with_plugin(|p| $crate::Plugin::on_proxy_shutdown(p));
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_connection_handshake(ip_ptr: i32, ip_len: i32, proto: i32) {
            $crate::__internal::with_str(ip_ptr, ip_len, |ip| {
                __thredox_with_plugin(|p| $crate::Plugin::on_connection_handshake(p, ip, proto));
            });
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_login(
            uuid_ptr: i32,
            name_ptr: i32,
            name_len: i32,
            ip_ptr: i32,
            ip_len: i32,
            transferred: i32,
        ) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            $crate::__internal::with_two_strs(name_ptr, name_len, ip_ptr, ip_len, |name, ip| {
                __thredox_with_plugin(|p| {
                    $crate::Plugin::on_login(p, uuid, name, ip, transferred != 0);
                });
            });
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_post_login(
            uuid_ptr: i32,
            name_ptr: i32,
            name_len: i32,
            ip_ptr: i32,
            ip_len: i32,
            transferred: i32,
        ) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            $crate::__internal::with_two_strs(name_ptr, name_len, ip_ptr, ip_len, |name, ip| {
                __thredox_with_plugin(|p| {
                    $crate::Plugin::on_post_login(p, uuid, name, ip, transferred != 0);
                });
            });
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_player_configuration(uuid_ptr: i32, name_ptr: i32, name_len: i32) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            $crate::__internal::with_str(name_ptr, name_len, |name| {
                __thredox_with_plugin(|p| $crate::Plugin::on_player_configuration(p, uuid, name));
            });
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_command_execute(uuid_ptr: i32, cmd_ptr: i32, cmd_len: i32) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            $crate::__internal::with_str(cmd_ptr, cmd_len, |cmd| {
                __thredox_with_plugin(|p| {
                    $crate::Plugin::on_command_execute(p, uuid, cmd);
                    let res = $crate::Plugin::on_command_execute_result(p, uuid, cmd);
                    $crate::__internal::apply_command_result(res);
                });
            });
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_tab_complete(uuid_ptr: i32, part_ptr: i32, part_len: i32) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            $crate::__internal::with_str(part_ptr, part_len, |partial| {
                __thredox_with_plugin(|p| $crate::Plugin::on_tab_complete(p, uuid, partial));
            });
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_resource_pack_response(
            uuid_ptr: i32,
            pack_uuid_ptr: i32,
            has_pack: i32,
            status: i32,
        ) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            let pack_id = $crate::__internal::read_opt_uuid(pack_uuid_ptr, has_pack);
            __thredox_with_plugin(|p| {
                $crate::Plugin::on_resource_pack_response(p, uuid, pack_id, status);
            });
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_cookie_request(uuid_ptr: i32, key_ptr: i32, key_len: i32) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            $crate::__internal::with_str(key_ptr, key_len, |key| {
                __thredox_with_plugin(|p| $crate::Plugin::on_cookie_request(p, uuid, key));
            });
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_cookie_response(
            uuid_ptr: i32,
            key_ptr: i32,
            key_len: i32,
            has_payload: i32,
            payload_ptr: i32,
            payload_len: i32,
        ) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            $crate::__internal::with_str(key_ptr, key_len, |key| {
                $crate::__internal::with_opt_bytes(
                    has_payload,
                    payload_ptr,
                    payload_len,
                    |payload| {
                        __thredox_with_plugin(|p| {
                            $crate::Plugin::on_cookie_response(p, uuid, key, payload);
                        });
                    },
                );
            });
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_store_cookie(
            uuid_ptr: i32,
            key_ptr: i32,
            key_len: i32,
            payload_ptr: i32,
            payload_len: i32,
        ) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            $crate::__internal::with_str(key_ptr, key_len, |key| {
                $crate::__internal::with_bytes(payload_ptr, payload_len, |payload| {
                    __thredox_with_plugin(|p| {
                        $crate::Plugin::on_store_cookie(p, uuid, key, payload);
                    });
                });
            });
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_server_links(uuid_ptr: i32) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            __thredox_with_plugin(|p| $crate::Plugin::on_server_links(p, uuid));
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_player_settings_changed(
            uuid_ptr: i32,
            loc_ptr: i32,
            loc_len: i32,
            view_dist: i32,
            chat_mode: i32,
            chat_colors: i32,
            skin_parts: i32,
            main_hand: i32,
        ) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            $crate::__internal::with_str(loc_ptr, loc_len, |locale| {
                __thredox_with_plugin(|p| {
                    $crate::Plugin::on_player_settings_changed(
                        p,
                        uuid,
                        locale,
                        view_dist.clamp(i8::MIN as i32, i8::MAX as i32) as i8,
                        chat_mode,
                        chat_colors != 0,
                        skin_parts.clamp(0, u8::MAX as i32) as u8,
                        main_hand,
                    );
                });
            });
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_player_loaded(uuid_ptr: i32, srv_ptr: i32, srv_len: i32) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            $crate::__internal::with_str(srv_ptr, srv_len, |server| {
                __thredox_with_plugin(|p| $crate::Plugin::on_player_loaded(p, uuid, server));
            });
        }
    };
}
