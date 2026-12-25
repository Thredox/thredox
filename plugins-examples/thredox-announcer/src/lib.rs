#![forbid(unsafe_code)]

use thredox_sdk::config::KeyValueConfig;
use thredox_sdk::{event, log, proxy, scheduler, CommandSender, Plugin, PluginMeta};

const DEFAULT_CONFIG: &str = "interval_ms=30000\n\
message=§b[Duyuru] §fThredox Proxy üzerinde şu an §e{online} §foyuncu çevrimiçi!\n\
message=§a[İpucu] §fLobiye dönmek için §e/hub §fkomutunu kullanabilirsiniz.\n";

#[derive(Default)]
struct AnnouncerPlugin {
    interval_ms: u32,
    messages: Vec<String>,
    next_index: usize,
    task_id: Option<i32>,
}

impl Plugin for AnnouncerPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "thredox-announcer",
            name: "Thredox Announcer",
            version: env!("CARGO_PKG_VERSION"),
            author: "Thredox Contributors",
            description: "Scheduled periodic network broadcasts with {online} placeholder",
        }
    }

    fn on_load(&mut self) {
        let cfg = KeyValueConfig::read_or_create("config.txt", DEFAULT_CONFIG);
        self.interval_ms = cfg
            .get("interval_ms")
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(30_000)
            .max(10);
        self.messages = cfg
            .get_all("message")
            .into_iter()
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty())
            .collect();
        self.next_index = 0;

        if let Some(old_id) = self.task_id.take() {
            scheduler::cancel_task(old_id);
        }
        let id = scheduler::schedule_repeating(self.interval_ms, self.interval_ms, 1);
        self.task_id = Some(id);
        proxy::register_command("announce");

        log::info(&format!(
            "thredox-announcer loaded (interval={}ms, messages={})",
            self.interval_ms,
            self.messages.len()
        ));
    }

    fn on_unload(&mut self) {
        if let Some(id) = self.task_id.take() {
            scheduler::cancel_task(id);
        }
    }

    fn on_scheduled_task(&mut self, callback_id: i32) {
        if callback_id != 1 || self.messages.is_empty() {
            return;
        }
        let msg_template = &self.messages[self.next_index % self.messages.len()];
        self.next_index = self.next_index.wrapping_add(1);
        let online = proxy::online_count().to_string();
        let rendered = msg_template.replace("{online}", &online);
        proxy::broadcast(&rendered);
    }

    fn on_command(&mut self, sender: CommandSender, cmd: &str, args: &[&str]) {
        if cmd != "announce" {
            return;
        }
        if !sender.has_permission("thredox.announcer.admin") {
            event::reply("§cBu komutu kullanmak için 'thredox.announcer.admin' yetkisi gerekli!");
            return;
        }
        if args.is_empty() {
            event::reply("§eKullanım: /announce <mesaj>");
            return;
        }
        let online = proxy::online_count().to_string();
        let msg = args.join(" ").replace("{online}", &online);
        proxy::broadcast(&format!("§b[Duyuru] §f{}", msg));
        event::reply("§aDuyuru tüm ağa yayınlandı.");
    }
}

thredox_sdk::export_plugin!(AnnouncerPlugin);
