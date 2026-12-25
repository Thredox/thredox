mod broadcast;

use super::{CommandAction, CommandEngine};
use crate::permissions::CommandSource;
use crate::text_component::TextComponent;
use mc_config::ProxyConfig;
use serde_json::json;
use std::sync::atomic::Ordering;

impl CommandEngine {
    pub(super) fn cmd_help(&self, loc: Option<&str>) -> CommandAction {
        let header =
            TextComponent::styled("yellow", &self.i18n.tr(loc, "command.help.header", &[]));
        let entry_keys = [
            "command.help.server",
            "command.help.glist",
            "command.help.find",
            "command.help.send",
            "command.help.alert",
            "command.help.transfer",
            "command.help.thredox",
            "command.help.shutdown",
        ];
        let mut lines = Vec::with_capacity(entry_keys.len() + 1);
        lines.push(header);
        for key in entry_keys {
            let line = self.i18n.tr(loc, key, &[]);
            if let Some((cmd_part, desc_part)) = line.split_once(" - ") {
                lines.push(format!(
                    "<yellow>{cmd_part}</yellow> <gray>- {desc_part}</gray>"
                ));
            } else {
                lines.push(TextComponent::styled("yellow", &line));
            }
        }
        CommandAction::Reply(lines.join("\n"))
    }

    pub(super) fn cmd_servers(
        &self,
        source: &CommandSource,
        loc: Option<&str>,
        cfg: &ProxyConfig,
    ) -> CommandAction {
        if let Some(deny) = self.deny_if_missing_perm(
            source,
            loc,
            cfg,
            &["thredox.command.servers"],
            "command.no-permission-servers",
        ) {
            return deny;
        }
        let mut servers = self.router.all_servers();
        servers.sort_by(|a, b| a.name.cmp(&b.name));
        let count_str = servers.len().to_string();
        let mut lines = Vec::with_capacity(servers.len() + 1);
        lines.push(TextComponent::styled(
            "yellow",
            &self
                .i18n
                .tr(loc, "command.servers.header", &[("count", &count_str)]),
        ));
        for s in servers {
            let (status_key, status_color) = if s.is_healthy.load(Ordering::Relaxed) {
                ("command.servers.healthy", "green")
            } else {
                ("command.servers.unhealthy", "red")
            };
            let status = TextComponent::styled(status_color, &self.i18n.tr(loc, status_key, &[]));
            let count = s.active_connections.load(Ordering::Relaxed).to_string();
            let entry = self.i18n.tr(
                loc,
                "command.servers.entry",
                &[
                    ("server", &s.name),
                    ("address", &s.address),
                    ("status", &status),
                    ("count", &count),
                ],
            );
            lines.push(TextComponent::styled("gray", &entry));
        }
        CommandAction::Reply(lines.join("\n"))
    }

    pub(super) fn cmd_server(
        &self,
        source: &CommandSource,
        loc: Option<&str>,
        args: &[&str],
        cfg: &ProxyConfig,
    ) -> CommandAction {
        if let Some(deny) = self.deny_if_missing_perm(
            source,
            loc,
            cfg,
            &["thredox.command.server"],
            "command.no-permission-server",
        ) {
            return deny;
        }

        if args.is_empty() {
            return self.cmd_server_list(source, loc, cfg);
        }

        let target = args[0];
        if !source.is_console() && source.current_server() == Some(target) {
            return CommandAction::Reply(TextComponent::styled(
                "red",
                &self
                    .i18n
                    .tr(loc, "error.already-connected", &[("server", target)]),
            ));
        }

        let Some(target_srv) = self.router.get_server(target) else {
            return CommandAction::Reply(TextComponent::styled(
                "red",
                &self
                    .i18n
                    .tr(loc, "command.server-does-not-exist", &[("server", target)]),
            ));
        };

        if source.is_console() {
            return CommandAction::Reply(TextComponent::styled(
                "red",
                &self.i18n.tr(loc, "command.console-cannot-connect", &[]),
            ));
        }

        if !self.plugin_manager.permission_manager().can_access_server(
            source,
            &target_srv.name,
            target_srv.restricted,
            cfg,
        ) {
            return CommandAction::Reply(TextComponent::styled(
                "red",
                &self.i18n.tr(loc, "command.no-permission-server", &[]),
            ));
        }

        CommandAction::SwitchServer {
            target: target_srv.name,
        }
    }

    fn cmd_server_list(
        &self,
        source: &CommandSource,
        loc: Option<&str>,
        cfg: &ProxyConfig,
    ) -> CommandAction {
        let current = source.current_server().unwrap_or("none");
        let perm_mgr = self.plugin_manager.permission_manager();
        let mut servers: Vec<_> = self
            .router
            .all_servers()
            .into_iter()
            .filter(|s| perm_mgr.can_access_server(source, &s.name, s.restricted, cfg))
            .collect();
        servers.sort_by(|a, b| a.name.cmp(&b.name));

        if source.is_console() {
            let mut lines = Vec::with_capacity(servers.len() + 1);
            lines.push(TextComponent::styled(
                "yellow",
                &self
                    .i18n
                    .tr(loc, "command.server.console-header", &[("server", current)]),
            ));
            for s in servers {
                let count = s.active_connections.load(Ordering::Relaxed).to_string();
                let entry = self.i18n.tr(
                    loc,
                    "command.server.console-entry",
                    &[("server", &s.name), ("count", &count)],
                );
                lines.push(TextComponent::styled("gray", &entry));
            }
            return CommandAction::Reply(lines.join("\n"));
        }

        let current_raw = self
            .i18n
            .tr(loc, "command.server.current", &[("server", current)]);
        let current_styled = TextComponent::styled("yellow", &current_raw);
        if servers.len() > 50 {
            let too_many =
                TextComponent::styled("red", &self.i18n.tr(loc, "command.server.too-many", &[]));
            return CommandAction::Reply(format!("{current_styled}\n{too_many}"));
        }

        let available_raw = self.i18n.tr(loc, "command.server.available", &[]);
        let prefix_styled = format!("{current_styled}\n<yellow>{available_raw} </yellow>");
        let proto = source.protocol_version();
        let mut extra = TextComponent::parse(&prefix_styled).to_json_extra_values(proto);

        for (i, s) in servers.into_iter().enumerate() {
            if i > 0 {
                extra.push(json!({ "text": ", ", "color": "gray" }));
            }
            let count = s.active_connections.load(Ordering::Relaxed);
            let is_curr = s.name == current;
            let count_str = count.to_string();
            let online_key = if count == 1 {
                "command.server.tooltip-player-online"
            } else {
                "command.server.tooltip-players-online"
            };
            let online_text = self.i18n.tr(loc, online_key, &[("count", &count_str)]);
            let action_key = if is_curr {
                "command.server.tooltip-current-server"
            } else {
                "command.server.tooltip-offer-connect"
            };
            let action_text = self.i18n.tr(loc, action_key, &[]);
            let hover_text = format!("{action_text}\n{online_text}");
            extra.push(TextComponent::clickable_server_button_localized(
                &s.name,
                is_curr,
                &hover_text,
                proto,
            ));
        }

        CommandAction::ReplyJson(json!({
            "text": "",
            "extra": extra
        }))
    }

    fn format_glist_total(&self, loc: Option<&str>, total_online: usize) -> String {
        let key = if total_online == 1 {
            "command.glist.player-singular"
        } else {
            "command.glist.player-plural"
        };
        let count_str = total_online.to_string();
        let count_green = TextComponent::styled("green", &count_str);
        let raw = self.i18n.tr(loc, key, &[("count", &count_green)]);
        TextComponent::styled("yellow", &raw)
    }

    pub(super) fn cmd_glist(
        &self,
        source: &CommandSource,
        loc: Option<&str>,
        args: &[&str],
        cfg: &ProxyConfig,
    ) -> CommandAction {
        if let Some(deny) = self.deny_if_missing_perm(
            source,
            loc,
            cfg,
            &["thredox.command.glist"],
            "command.no-permission-glist",
        ) {
            return deny;
        }

        let total_online = self.registry.online_count();
        let mut servers = self.router.all_servers();
        servers.sort_by(|a, b| a.name.cmp(&b.name));

        if args.is_empty() {
            let total_line = self.format_glist_total(loc, total_online);
            let view_all =
                TextComponent::styled("yellow", &self.i18n.tr(loc, "command.glist.view-all", &[]));
            return CommandAction::Reply(format!("{total_line}\n{view_all}"));
        }

        if args[0].eq_ignore_ascii_case("all") {
            let mut lines = Vec::with_capacity(servers.len() + 1);
            for s in servers {
                let on_srv = self.registry.players_on_server(&s.name);
                if on_srv.is_empty() {
                    continue;
                }
                let names: Vec<String> = on_srv.iter().map(|p| p.username.clone()).collect();
                let count_str = on_srv.len().to_string();
                let players_str = names.join(", ");
                lines.push(format!(
                    "<dark_aqua>[{}] </dark_aqua><gray>({})</gray>: {}",
                    s.name, count_str, players_str
                ));
            }
            lines.push(self.format_glist_total(loc, total_online));
            return CommandAction::Reply(lines.join("\n"));
        }

        let target_srv = args[0];
        if self.router.get_server(target_srv).is_none() {
            return CommandAction::Reply(TextComponent::styled(
                "red",
                &self.i18n.tr(
                    loc,
                    "command.server-does-not-exist",
                    &[("server", target_srv)],
                ),
            ));
        }
        let on_srv = self.registry.players_on_server(target_srv);
        let names: Vec<String> = on_srv.iter().map(|p| p.username.clone()).collect();
        let count_str = on_srv.len().to_string();
        let players_str = names.join(", ");
        CommandAction::Reply(format!(
            "<dark_aqua>[{}] </dark_aqua><gray>({})</gray>: {}",
            target_srv, count_str, players_str
        ))
    }

    pub(super) fn cmd_find(
        &self,
        source: &CommandSource,
        loc: Option<&str>,
        args: &[&str],
        cfg: &ProxyConfig,
    ) -> CommandAction {
        if let Some(deny) = self.deny_if_missing_perm(
            source,
            loc,
            cfg,
            &["thredox.command.find"],
            "command.no-permission-find",
        ) {
            return deny;
        }

        if args.is_empty() {
            return CommandAction::Reply(TextComponent::styled(
                "red",
                &self.i18n.tr(loc, "command.find.usage", &[]),
            ));
        }

        let target_name = args[0];
        if let Some(player) = self.registry.get_by_username(target_name) {
            let ping_str = player.ping_ms.to_string();
            let uuid_str = player.uuid.to_string();
            let raw = self.i18n.tr(
                loc,
                "command.find.online",
                &[
                    ("player", &player.username),
                    ("server", &player.current_server),
                    ("ping", &ping_str),
                    ("uuid", &uuid_str),
                ],
            );
            CommandAction::Reply(TextComponent::styled("yellow", &raw))
        } else {
            CommandAction::Reply(TextComponent::styled(
                "red",
                &self
                    .i18n
                    .tr(loc, "command.player-not-found", &[("player", target_name)]),
            ))
        }
    }
}
