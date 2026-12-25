#![forbid(unsafe_code)]

use thredox_sdk::config::{self, KeyValueConfig};
use thredox_sdk::{event, log, player, proxy, CommandSender, Plugin, PluginMeta};

#[derive(Default)]
struct MaintenancePlugin {
    enabled: bool,
    whitelist: Vec<String>,
}

impl MaintenancePlugin {
    fn is_whitelisted(&self, username: &str) -> bool {
        self.whitelist
            .iter()
            .any(|u| u.eq_ignore_ascii_case(username))
    }

    fn save_state(&self) {
        let content = format!(
            "enabled={}\nwhitelist={}\n",
            self.enabled,
            self.whitelist.join(",")
        );
        let _ = config::write_file("state.txt", &content);
    }
}

impl Plugin for MaintenancePlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "thredox-maintenance",
            name: "Thredox Maintenance",
            version: env!("CARGO_PKG_VERSION"),
            author: "Thredox Contributors",
            description: "Maintenance mode, gradient MOTD banner, and player whitelist",
        }
    }

    fn on_load(&mut self) {
        let cfg = KeyValueConfig::read_or_create("state.txt", "enabled=false\nwhitelist=\n");
        self.enabled = matches!(
            cfg.get("enabled"),
            Some(v) if v.eq_ignore_ascii_case("true") || v == "1"
        );
        self.whitelist = cfg
            .get("whitelist")
            .unwrap_or("")
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        proxy::register_command("maintenance");
        proxy::register_command("bakim");
        log::info(&format!(
            "thredox-maintenance loaded (enabled={}, whitelist_count={})",
            self.enabled,
            self.whitelist.len()
        ));
    }

    fn on_proxy_ping(&mut self, _motd: &str, _online: i32, _max: i32) {
        if self.enabled {
            event::set_ping_motd("<gradient:#ff5555:#ffaa00>Thredox Bakım Modu Aktif</gradient>");
        }
    }

    fn on_pre_login(&mut self, username: &str, _ip: &str) {
        if self.enabled && !self.is_whitelisted(username) {
            event::deny_login("§cSunucu şu anda bakımdadır. Lütfen daha sonra tekrar deneyin.");
        }
    }

    fn on_command(&mut self, sender: CommandSender, cmd: &str, args: &[&str]) {
        if cmd != "maintenance" && cmd != "bakim" {
            return;
        }
        if !sender.has_permission("thredox.maintenance.admin") {
            event::reply("§cBu komutu kullanmak için 'thredox.maintenance.admin' yetkisi gerekli!");
            return;
        }

        match args {
            ["on"] => {
                self.enabled = true;
                self.save_state();
                for online in proxy::online_players() {
                    if !self.is_whitelisted(&online.username) {
                        player::kick(online.uuid, "§cSunucu bakım moduna alındı!");
                    }
                }
                event::reply("§aBakım modu AÇILDI! Whitelist dışındaki oyuncular çıkarıldı.");
            }
            ["off"] => {
                self.enabled = false;
                self.save_state();
                event::reply("§eBakım modu KAPATILDI! Sunucu artık herkese açık.");
            }
            ["add", name] => {
                if !self.is_whitelisted(name) {
                    self.whitelist.push((*name).to_string());
                    self.save_state();
                }
                event::reply(&format!("§a'{}' bakım whitelist'ine eklendi.", name));
            }
            ["remove", name] => {
                self.whitelist.retain(|u| !u.eq_ignore_ascii_case(name));
                self.save_state();
                event::reply(&format!("§e'{}' bakım whitelist'inden çıkarıldı.", name));
            }
            ["status"] | [] => {
                let status = if self.enabled {
                    "§cAÇIK"
                } else {
                    "§aKAPALI"
                };
                let wl = if self.whitelist.is_empty() {
                    "(boş)".to_string()
                } else {
                    self.whitelist.join(", ")
                };
                event::reply(&format!("§bBakım Modu: {} §7| Whitelist: §f{}", status, wl));
            }
            _ => {
                event::reply("§eKullanım: /maintenance <on|off|add <isim>|remove <isim>|status>");
            }
        }
    }
}

thredox_sdk::export_plugin!(MaintenancePlugin);
