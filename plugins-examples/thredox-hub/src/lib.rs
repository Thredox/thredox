#![forbid(unsafe_code)]

use thredox_sdk::config::KeyValueConfig;
use thredox_sdk::{event, log, player, proxy, CommandSender, Plugin, PluginMeta};

#[derive(Default)]
struct HubPlugin {
    hub_server: String,
}

impl Plugin for HubPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "thredox-hub",
            name: "Thredox Hub",
            version: env!("CARGO_PKG_VERSION"),
            author: "Thredox Contributors",
            description: "Provides /hub and /lobby teleportation commands",
        }
    }

    fn on_load(&mut self) {
        let cfg = KeyValueConfig::read_or_create("config.txt", "hub_server=lobby\n");
        let configured = cfg.get("hub_server").unwrap_or("lobby").trim();
        self.hub_server = if configured.is_empty() {
            "lobby".to_string()
        } else {
            configured.to_string()
        };
        proxy::register_command("hub");
        proxy::register_command("lobby");
        log::info(&format!("thredox-hub loaded (target: {})", self.hub_server));
    }

    fn on_command(&mut self, sender: CommandSender, cmd: &str, _args: &[&str]) {
        if cmd != "hub" && cmd != "lobby" {
            return;
        }
        let target = if self.hub_server.is_empty() {
            "lobby"
        } else {
            &self.hub_server
        };
        match sender {
            CommandSender::Console => {
                event::reply(&format!(
                    "§eKullanım: Oyuncular /hub veya /lobby ile '{}' sunucusuna bağlanabilir.",
                    target
                ));
            }
            CommandSender::Player(uuid) => {
                if let Some(current) = player::current_server(uuid) {
                    if current.eq_ignore_ascii_case(target) {
                        let msg = format!("§eZaten lobi ({}) sunucusundasın!", target);
                        player::send_actionbar(uuid, &msg);
                        event::reply(&msg);
                        return;
                    }
                }
                player::switch_server(uuid, target);
                player::send_title(
                    uuid,
                    "§bLobiye Hoş Geldin!",
                    &format!("§7{} sunucusuna bağlanılıyor...", target),
                    10,
                    40,
                    10,
                );
                let msg = format!("§a{} sunucusuna aktarılıyorsun...", target);
                player::send_actionbar(uuid, &msg);
                event::reply(&msg);
            }
        }
    }
}

thredox_sdk::export_plugin!(HubPlugin);
