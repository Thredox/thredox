/// Exports extended Limbo lifecycle and packet callbacks inside `export_plugin!`.
#[doc(hidden)]
#[macro_export]
macro_rules! __export_limbo_hooks {
    () => {
        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_login_limbo_register(
            uuid_ptr: i32,
            name_ptr: i32,
            name_len: i32,
        ) -> i32 {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            let mut world_id = 0;
            $crate::__internal::with_str(name_ptr, name_len, |username| {
                world_id = __thredox_with_plugin(|p| {
                    $crate::Plugin::on_login_limbo_register(p, uuid, username)
                });
            });
            world_id
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_limbo_spawn(uuid_ptr: i32, world_id: i32) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            __thredox_with_plugin(|p| $crate::Plugin::on_limbo_spawn(p, uuid, world_id));
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_limbo_chat(uuid_ptr: i32, msg_ptr: i32, msg_len: i32) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            $crate::__internal::with_str(msg_ptr, msg_len, |message| {
                __thredox_with_plugin(|p| $crate::Plugin::on_limbo_chat(p, uuid, message));
            });
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_limbo_command(
            uuid_ptr: i32,
            world_id: i32,
            cmd_ptr: i32,
            cmd_len: i32,
            args_ptr: i32,
            args_len: i32,
        ) -> i32 {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            $crate::__internal::reset_limbo_command_unhandled();
            $crate::__internal::with_two_strs(
                cmd_ptr,
                cmd_len,
                args_ptr,
                args_len,
                |command, args| {
                    __thredox_with_plugin(|p| {
                        $crate::Plugin::on_limbo_command(p, uuid, world_id, command, args);
                    });
                },
            );
            if $crate::__internal::take_limbo_command_unhandled() {
                0
            } else {
                1
            }
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_limbo_move(
            uuid_ptr: i32,
            x: f64,
            y: f64,
            z: f64,
            yaw: f32,
            pitch: f32,
            on_ground: i32,
        ) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            let grounded = on_ground != 0;
            __thredox_with_plugin(|p| {
                $crate::Plugin::on_limbo_move(p, uuid, x, y, z, yaw, pitch, grounded);
            });
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_limbo_teleport(uuid_ptr: i32, tp_id: i32) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            __thredox_with_plugin(|p| $crate::Plugin::on_limbo_teleport(p, uuid, tp_id));
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_limbo_ground(uuid_ptr: i32, on_ground: i32) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            __thredox_with_plugin(|p| $crate::Plugin::on_limbo_ground(p, uuid, on_ground != 0));
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_limbo_generic_packet(
            uuid_ptr: i32,
            packet_id: i32,
            payload_ptr: i32,
            payload_len: i32,
        ) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            $crate::__internal::with_bytes(payload_ptr, payload_len, |payload| {
                __thredox_with_plugin(|p| {
                    $crate::Plugin::on_limbo_generic_packet(p, uuid, packet_id, payload);
                });
            });
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_limbo_inventory_click(
            uuid_ptr: i32,
            window_id: i32,
            slot: i32,
            button: i32,
            mode: i32,
        ) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            __thredox_with_plugin(|p| {
                $crate::Plugin::on_limbo_inventory_click(
                    p,
                    uuid,
                    window_id,
                    slot as i16,
                    button as i8,
                    mode,
                );
            });
        }

        #[cfg_attr(target_arch = "wasm32", no_mangle)]
        pub extern "C" fn on_limbo_disconnect(uuid_ptr: i32) {
            let uuid = $crate::__internal::read_uuid(uuid_ptr);
            __thredox_with_plugin(|p| $crate::Plugin::on_limbo_disconnect(p, uuid));
        }
    };
}
