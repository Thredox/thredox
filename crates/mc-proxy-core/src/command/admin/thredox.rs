use super::{format_heap_status_line, format_memory_summary_line};
use crate::command::{CommandAction, CommandEngine};
use crate::permissions::CommandSource;
use crate::text_component::TextComponent;
use mc_config::{ForwardingMode, ProxyConfig};
use serde_json::json;
use std::sync::atomic::Ordering;

fn forwarding_mode_label(mode: ForwardingMode) -> &'static str {
    match mode {
        ForwardingMode::None => "none",
        ForwardingMode::LegacyBungee => "legacy",
        ForwardingMode::BungeeGuard => "bungeeguard",
        ForwardingMode::Modern => "modern",
    }
}

impl CommandEngine {
    pub(crate) fn cmd_thredox(
        &self,
        source: &CommandSource,
        loc: Option<&str>,
        args: &[&str],
        cfg: &ProxyConfig,
    ) -> CommandAction {
        if args.is_empty() || args[0].eq_ignore_ascii_case("info") {
            return self.cmd_thredox_info(source, loc, cfg);
        }

        let sub = args[0].to_lowercase();
        match sub.as_str() {
            "uptime" => self.cmd_thredox_uptime(source, loc, cfg),
            "reload" => self.cmd_reload(source, loc, cfg),
            "plugins" => self.cmd_thredox_plugins(source, loc, cfg),
            "heap" | "memory" => self.cmd_thredox_heap(source, loc, cfg),
            "dump" => self.cmd_thredox_dump(source, loc, cfg),
            _ => CommandAction::Reply(TextComponent::styled(
                "red",
                &self.i18n.tr(loc, "command.thredox.usage", &[]),
            )),
        }
    }

    fn cmd_thredox_info(
        &self,
        source: &CommandSource,
        loc: Option<&str>,
        cfg: &ProxyConfig,
    ) -> CommandAction {
        if let Some(deny) = self.deny_if_missing_perm(
            source,
            loc,
            cfg,
            &["thredox.command.info"],
            "command.no-permission-info",
        ) {
            return deny;
        }

        let uptime = self.start_time.elapsed();
        let hours = (uptime.as_secs() / 3600).to_string();
        let mins = ((uptime.as_secs() % 3600) / 60).to_string();
        let secs = (uptime.as_secs() % 60).to_string();
        let players = self.registry.online_count().to_string();
        let max_players = cfg.status.max_players.to_string();
        let servers = self.router.all_servers().len().to_string();
        let forwarding = forwarding_mode_label(cfg.forwarding.mode);

        let ver = env!("CARGO_PKG_VERSION");
        let raw_header = self
            .i18n
            .tr(loc, "command.thredox.info.header", &[("version", ver)]);
        let brand_styled = format!("<#09add3><bold>Thredox </bold>{ver}</#09add3>");
        let header = if raw_header.contains(&format!("Thredox {ver}")) {
            raw_header.replacen(&format!("Thredox {ver}"), &brand_styled, 1)
        } else {
            TextComponent::styled("#09add3", &raw_header)
        };
        let copyright = self.i18n.tr(
            loc,
            "command.version.copyright",
            &[
                ("vendor", "Thredox Contributors"),
                ("name", "Thredox"),
                ("year", "2026"),
            ],
        );
        let stats = TextComponent::styled(
            "gray",
            &self.i18n.tr(
                loc,
                "command.thredox.info.stats",
                &[
                    ("hours", &hours),
                    ("mins", &mins),
                    ("secs", &secs),
                    ("players", &players),
                    ("max_players", &max_players),
                    ("servers", &servers),
                    ("forwarding", forwarding),
                ],
            ),
        );
        let mem_line = TextComponent::styled("gray", &format_memory_summary_line(&self.i18n, loc));

        CommandAction::Reply(format!("{header}\n{copyright}\n{stats}\n{mem_line}"))
    }

    fn cmd_thredox_uptime(
        &self,
        source: &CommandSource,
        loc: Option<&str>,
        cfg: &ProxyConfig,
    ) -> CommandAction {
        if let Some(deny) = self.deny_if_missing_perm(
            source,
            loc,
            cfg,
            &["thredox.command.info", "thredox.command.uptime"],
            "command.no-permission-uptime",
        ) {
            return deny;
        }
        let secs_total = self.start_time.elapsed().as_secs();
        let hours = (secs_total / 3600).to_string();
        let mins = ((secs_total % 3600) / 60).to_string();
        let secs = (secs_total % 60).to_string();
        CommandAction::Reply(TextComponent::styled(
            "yellow",
            &self.i18n.tr(
                loc,
                "command.thredox.uptime",
                &[("hours", &hours), ("mins", &mins), ("secs", &secs)],
            ),
        ))
    }

    fn cmd_thredox_plugins(
        &self,
        source: &CommandSource,
        loc: Option<&str>,
        cfg: &ProxyConfig,
    ) -> CommandAction {
        if let Some(deny) = self.deny_if_missing_perm(
            source,
            loc,
            cfg,
            &["thredox.command.plugins"],
            "command.no-permission-plugins",
        ) {
            return deny;
        }
        let plugins = self.plugin_manager.loaded_plugins_detailed();
        if plugins.is_empty() {
            return CommandAction::Reply(TextComponent::styled(
                "yellow",
                &self.i18n.tr(loc, "command.no-plugins", &[]),
            ));
        }
        let mut entries = Vec::with_capacity(plugins.len());
        for p in &plugins {
            let kind = if p.is_wasm { "WASM" } else { "Native" };
            let id_part = if p.id != p.name {
                format!(" [{}]", p.id)
            } else {
                String::new()
            };
            let author_part = if p.author.is_empty() {
                String::new()
            } else {
                self.i18n
                    .tr(loc, "command.plugin.by-author", &[("author", &p.author)])
            };
            let desc_part = if p.description.is_empty() {
                String::new()
            } else {
                format!(" - {}", p.description)
            };
            let entry = self.i18n.tr(
                loc,
                "command.plugin.entry",
                &[
                    ("name", &p.name),
                    ("id", &id_part),
                    ("version", &p.version),
                    ("kind", kind),
                    ("author", &author_part),
                    ("description", &desc_part),
                ],
            );
            entries.push(TextComponent::styled("gray", &entry));
        }
        let joined = format!("\n{}", entries.join("\n"));
        CommandAction::Reply(TextComponent::styled(
            "yellow",
            &self
                .i18n
                .tr(loc, "command.plugins-list", &[("plugins", &joined)]),
        ))
    }

    fn cmd_thredox_heap(
        &self,
        source: &CommandSource,
        loc: Option<&str>,
        cfg: &ProxyConfig,
    ) -> CommandAction {
        if let Some(deny) = self.deny_if_missing_perm(
            source,
            loc,
            cfg,
            &["thredox.command.heap"],
            "command.no-permission-heap",
        ) {
            return deny;
        }
        let active_sessions = self.registry.online_count();
        let (limbo_sessions, limbo_worlds) = match &self.limbo_manager {
            Some(mgr) => (mgr.active_session_count(), mgr.worlds().world_count()),
            None => (0, 0),
        };
        CommandAction::Reply(TextComponent::styled(
            "green",
            &format_heap_status_line(
                &self.i18n,
                loc,
                active_sessions,
                limbo_sessions,
                limbo_worlds,
            ),
        ))
    }

    fn cmd_thredox_dump(
        &self,
        source: &CommandSource,
        loc: Option<&str>,
        cfg: &ProxyConfig,
    ) -> CommandAction {
        if let Some(deny) = self.deny_if_missing_perm(
            source,
            loc,
            cfg,
            &["thredox.command.dump"],
            "command.no-permission-dump",
        ) {
            return deny;
        }
        let dumps_dir = self.base_dir.join("dumps");
        let _ = std::fs::create_dir_all(&dumps_dir);
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let file_path = dumps_dir.join(format!("dump-{}.json", timestamp));

        let servers_info: Vec<_> = self
            .router
            .all_servers()
            .into_iter()
            .map(|s| {
                json!({
                    "name": s.name,
                    "address": s.address,
                    "healthy": s.is_healthy.load(Ordering::Relaxed),
                    "active_connections": s.active_connections.load(Ordering::Relaxed)
                })
            })
            .collect();

        let players_info: Vec<_> = self
            .registry
            .all_players()
            .into_iter()
            .map(|p| {
                json!({
                    "username": p.username,
                    "uuid": p.uuid.to_string(),
                    "server": p.current_server,
                    "client_addr": p.client_addr.to_string()
                })
            })
            .collect();

        let dump_json = json!({
            "timestamp": timestamp,
            "version": env!("CARGO_PKG_VERSION"),
            "uptime_seconds": self.start_time.elapsed().as_secs(),
            "total_online": self.registry.online_count(),
            "players": players_info,
            "servers": servers_info,
            "bind_address": cfg.bind_address,
            "online_mode": cfg.online_mode,
            "compression": {
                "threshold": cfg.compression.threshold,
                "level": cfg.compression.level
            }
        });

        if let Ok(content) = serde_json::to_string_pretty(&dump_json) {
            if std::fs::write(&file_path, content).is_ok() {
                let path_str = file_path.display().to_string();
                return CommandAction::Reply(TextComponent::styled(
                    "green",
                    &self
                        .i18n
                        .tr(loc, "command.dump.success", &[("path", &path_str)]),
                ));
            }
        }
        CommandAction::Reply(TextComponent::styled(
            "red",
            &self.i18n.tr(loc, "command.dump.error", &[]),
        ))
    }
}
