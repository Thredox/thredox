use super::super::{CommandAction, CommandEngine};
use crate::permissions::CommandSource;
use crate::registry::PlayerSessionEvent;
use crate::text_component::TextComponent;
use mc_config::ProxyConfig;

impl CommandEngine {
    pub(crate) fn cmd_send(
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
            &["thredox.command.send"],
            "command.no-permission-send",
        ) {
            return deny;
        }

        if args.len() < 2 {
            return CommandAction::Reply(TextComponent::styled(
                "yellow",
                &self.i18n.tr(loc, "command.send.usage", &[]),
            ));
        }

        let who = args[0];
        let dest = args[1];

        if self.router.get_server(dest).is_none() {
            return CommandAction::Reply(TextComponent::styled(
                "red",
                &self
                    .i18n
                    .tr(loc, "command.server-does-not-exist", &[("server", dest)]),
            ));
        }

        if who.eq_ignore_ascii_case("all") {
            return CommandAction::SendAll {
                from_server: None,
                destination_server: dest.to_string(),
            };
        }

        if who.eq_ignore_ascii_case("current") {
            let from = source.current_server().unwrap_or("").to_string();
            if from.is_empty() {
                return CommandAction::Reply(TextComponent::styled(
                    "red",
                    &self.i18n.tr(loc, "command.send.current-console", &[]),
                ));
            }
            return CommandAction::SendAll {
                from_server: Some(from),
                destination_server: dest.to_string(),
            };
        }

        if self.router.get_server(who).is_some() {
            return CommandAction::SendAll {
                from_server: Some(who.to_string()),
                destination_server: dest.to_string(),
            };
        }

        if self.registry.get_by_username(who).is_some() {
            CommandAction::SendPlayer {
                target_player: who.to_string(),
                destination_server: dest.to_string(),
            }
        } else {
            CommandAction::Reply(TextComponent::styled(
                "red",
                &self
                    .i18n
                    .tr(loc, "command.player-not-found", &[("player", who)]),
            ))
        }
    }

    pub(crate) fn cmd_transfer(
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
            &["thredox.command.transfer"],
            "command.no-permission",
        ) {
            return deny;
        }

        if args.len() < 3 {
            return CommandAction::Reply(TextComponent::styled(
                "red",
                &self.i18n.tr(loc, "command.transfer.usage", &[]),
            ));
        }

        let target = args[0];
        let host = args[1].to_string();
        let port: u16 = match args[2].parse() {
            Ok(p) => p,
            Err(_) => {
                return CommandAction::Reply(TextComponent::styled(
                    "red",
                    &self.i18n.tr(loc, "command.transfer.invalid-port", &[]),
                ));
            }
        };
        let port_str = port.to_string();

        if target.eq_ignore_ascii_case("all") {
            let players = self.registry.all_players();
            let count_str = players.len().to_string();
            for p in players {
                self.registry.send_to_player(
                    &p.uuid,
                    PlayerSessionEvent::Transfer {
                        host: host.clone(),
                        port,
                    },
                );
            }
            let raw = self.i18n.tr(
                loc,
                "command.transfer.all",
                &[("count", &count_str), ("host", &host), ("port", &port_str)],
            );
            CommandAction::Reply(TextComponent::styled("green", &raw))
        } else if let Some(player) = self.registry.get_by_username(target) {
            self.registry.send_to_player(
                &player.uuid,
                PlayerSessionEvent::Transfer {
                    host: host.clone(),
                    port,
                },
            );
            let raw = self.i18n.tr(
                loc,
                "command.transfer.player",
                &[
                    ("player", &player.username),
                    ("host", &host),
                    ("port", &port_str),
                ],
            );
            CommandAction::Reply(TextComponent::styled("green", &raw))
        } else {
            CommandAction::Reply(TextComponent::styled(
                "red",
                &self
                    .i18n
                    .tr(loc, "command.player-not-found", &[("player", target)]),
            ))
        }
    }

    pub(crate) fn cmd_alert(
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
            &["thredox.command.alert"],
            "command.no-permission-alert",
        ) {
            return deny;
        }

        if args.is_empty() {
            return CommandAction::Reply(TextComponent::styled(
                "red",
                &self.i18n.tr(loc, "command.alert.usage", &[]),
            ));
        }

        let raw_msg = args.join(" ");
        let body_marker = format!("</red>{raw_msg}");
        let formatted = format!(
            "<red>{}</red>",
            self.i18n
                .tr(loc, "command.alert.prefix", &[("message", &body_marker)])
        );
        CommandAction::Broadcast { message: formatted }
    }

    pub(crate) fn cmd_alertraw(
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
            &["thredox.command.alert"],
            "command.no-permission-alert",
        ) {
            return deny;
        }

        if args.is_empty() {
            return CommandAction::Reply(TextComponent::styled(
                "red",
                &self.i18n.tr(loc, "command.alertraw.usage", &[]),
            ));
        }

        let raw_json = args.join(" ");
        CommandAction::BroadcastRaw { json: raw_json }
    }
}
