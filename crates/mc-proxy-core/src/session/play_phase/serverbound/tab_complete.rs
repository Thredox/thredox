use super::super::{BridgeContext, BridgeLoopState, BridgeStep};
use crate::command::CommandRegistry;
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::permissions::{CommandSource, PermissionManager};
use crate::registry::SessionRegistry;
use crate::router::Router;
use crate::session::{create_disconnect_packet, SessionHandler};
use mc_config::ProxyConfig;
use mc_protocol::brigadier::{
    CommandSuggestion, CommandSuggestionsRequest, CommandSuggestionsResponse,
};
use mc_protocol::{ConnectionState, MinecraftCodec, PacketRegistry, RawPacket};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio_util::codec::Framed;
use tracing::info;

pub(super) async fn handle_tab_complete_request(
    pkt: &RawPacket,
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    state: &mut BridgeLoopState,
) -> Result<Option<BridgeStep>, ProxyError> {
    let protocol_version = ctx.protocol_version;
    let tab_cfg = session_handler.config.load();
    let tab_rate_limit = Duration::from_millis(tab_cfg.commands.tab_complete_rate_limit_ms);
    if tab_rate_limit > Duration::ZERO && state.last_tab_complete_time.elapsed() < tab_rate_limit {
        state.failed_tab_attempts = state.failed_tab_attempts.saturating_add(1);
        let kick_limit = tab_cfg.commands.kick_after_rate_limited_tab_completes;
        if kick_limit > 0 && state.failed_tab_attempts >= kick_limit {
            let kick_msg = session_handler.i18n.tr(
                ctx.tracker.locale().as_deref(),
                "kick.tab-complete-rate-limit",
                &[],
            );
            let kick_pkt =
                create_disconnect_packet(ConnectionState::Play, protocol_version, &kick_msg);
            let _ = futures_util::SinkExt::send(client_framed, kick_pkt).await;
            return Err(ProxyError::Disconnected(
                "Exceeded tab complete rate limit".into(),
            ));
        }
        return Ok(Some(BridgeStep::Continue));
    }
    state.failed_tab_attempts = 0;
    state.last_tab_complete_time = Instant::now();

    if let Ok(req) =
        CommandSuggestionsRequest::decode_for_protocol(pkt.payload().clone(), protocol_version)
    {
        if req.text.starts_with('/') {
            let trimmed = req.text.trim_start_matches('/');
            let first_word = trimmed
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_lowercase();

            if trimmed.is_empty() || session_handler.command_engine.has_root(&first_word) {
                let player_source = CommandSource::Player {
                    uuid: ctx.profile.id,
                    username: ctx.profile.name.clone(),
                    current_server: ctx.current_server.name.clone(),
                    protocol_version,
                };
                let mut suggestions = generate_tab_completions_for_source_async(
                    &session_handler.router,
                    &session_handler.registry,
                    session_handler.command_engine.command_registry(),
                    session_handler.plugin_manager.permission_manager(),
                    &tab_cfg,
                    &player_source,
                    &req.text,
                )
                .await;
                if session_handler.event_bus.has_listeners() {
                    let mut tab_ev = crate::event::ProxyEvent::TabComplete {
                        player_uuid: ctx.profile.id,
                        partial_message: req.text.clone(),
                        suggestions: suggestions.iter().map(|s| s.text.clone()).collect(),
                        cancelled: false,
                    };
                    session_handler.event_bus.post(&mut tab_ev).await;
                    if let crate::event::ProxyEvent::TabComplete {
                        suggestions: ev_sugs,
                        cancelled,
                        ..
                    } = tab_ev
                    {
                        if cancelled {
                            return Ok(Some(BridgeStep::Continue));
                        }
                        let mut existing: std::collections::HashMap<String, CommandSuggestion> =
                            suggestions
                                .into_iter()
                                .map(|s| (s.text.clone(), s))
                                .collect();
                        let mut updated = Vec::with_capacity(ev_sugs.len());
                        for text in ev_sugs {
                            if let Some(s) = existing.remove(&text) {
                                updated.push(s);
                            } else if !updated.iter().any(|s| s.text == text) {
                                updated.push(CommandSuggestion {
                                    text,
                                    tooltip: None,
                                });
                            }
                        }
                        suggestions = updated;
                    }
                }
                let (start, length) = compute_tab_complete_range(&req.text);
                let resp = CommandSuggestionsResponse {
                    transaction_id: req.transaction_id,
                    start,
                    length,
                    suggestions,
                };
                let tab_resp_id =
                    PacketRegistry::clientbound_tab_complete_response(protocol_version);
                let resp_bytes = if protocol_version < 393 {
                    resp.encode_legacy()
                } else {
                    resp.encode()
                };
                info!(player = %ctx.profile.name, text = %req.text, suggestions = resp.suggestions.len(), "Tab complete response sent");
                futures_util::SinkExt::send(client_framed, RawPacket::new(tab_resp_id, resp_bytes))
                    .await
                    .map_err(ProxyError::Protocol)?;
                return Ok(Some(BridgeStep::Continue));
            }
        }
    }

    Ok(None)
}

/// Computes the `(start, length)` replacement range for the active command/argument token.
pub fn compute_tab_complete_range(text: &str) -> (i32, i32) {
    if let Some(last_space) = text.rfind(' ') {
        (
            (last_space + 1) as i32,
            (text.len() - last_space - 1) as i32,
        )
    } else if text.starts_with('/') {
        (1, (text.len().saturating_sub(1)) as i32)
    } else {
        (0, text.len() as i32)
    }
}

/// Non-blocking async variant of [`generate_tab_completions_for_source`] that offloads active
/// permission provider checks (e.g. WASM `on_permission_check`) onto Tokio's blocking pool.
pub async fn generate_tab_completions_for_source_async(
    router: &Arc<Router>,
    registry: &Arc<SessionRegistry>,
    command_registry: &Arc<CommandRegistry>,
    perm_mgr: &Arc<PermissionManager>,
    cfg: &Arc<ProxyConfig>,
    source: &CommandSource,
    text: &str,
) -> Vec<CommandSuggestion> {
    if matches!(source, CommandSource::Console) || !perm_mgr.has_active_providers() {
        return generate_tab_completions_for_source(
            router,
            registry,
            command_registry,
            perm_mgr,
            cfg,
            source,
            text,
        );
    }
    let router = Arc::clone(router);
    let registry = Arc::clone(registry);
    let command_registry = Arc::clone(command_registry);
    let perm_mgr = Arc::clone(perm_mgr);
    let cfg = Arc::clone(cfg);
    let source = source.clone();
    let text_owned = text.to_string();
    let span = tracing::Span::current();
    tokio::task::spawn_blocking(move || {
        let _entered = span.enter();
        generate_tab_completions_for_source(
            &router,
            &registry,
            &command_registry,
            &perm_mgr,
            &cfg,
            &source,
            &text_owned,
        )
    })
    .await
    .unwrap_or_default()
}

/// Generates tab completions for in-game command suggestions (filtered by player permissions).
pub fn generate_tab_completions_for_source(
    router: &Router,
    registry: &SessionRegistry,
    command_registry: &CommandRegistry,
    perm_mgr: &PermissionManager,
    cfg: &ProxyConfig,
    source: &CommandSource,
    text: &str,
) -> Vec<CommandSuggestion> {
    let mut suggestions = Vec::new();
    let trimmed = text.trim_start_matches('/');

    let allowed_root = |cmd: &str| -> bool {
        match cmd {
            "server" => perm_mgr.check_permission(source, "thredox.command.server", cfg),
            "servers" => perm_mgr.check_permission(source, "thredox.command.servers", cfg),
            "glist" | "list" => perm_mgr.check_permission(source, "thredox.command.glist", cfg),
            "thredox" | "tdx" => {
                perm_mgr.check_permission(source, "thredox.command.info", cfg)
                    || perm_mgr.check_permission(source, "thredox.command.uptime", cfg)
                    || perm_mgr.check_permission(source, "thredox.command.heap", cfg)
                    || perm_mgr.check_permission(source, "thredox.command.reload", cfg)
                    || perm_mgr.check_permission(source, "thredox.command.dump", cfg)
                    || perm_mgr.check_permission(source, "thredox.command.plugins", cfg)
            }
            "alert" | "alertraw" => perm_mgr.check_permission(source, "thredox.command.alert", cfg),
            "send" => perm_mgr.check_permission(source, "thredox.command.send", cfg),
            "find" => perm_mgr.check_permission(source, "thredox.command.find", cfg),
            "transfer" => perm_mgr.check_permission(source, "thredox.command.transfer", cfg),
            "reload" => perm_mgr.check_permission(source, "thredox.command.reload", cfg),
            "shutdown" | "stop" | "end" => {
                perm_mgr.check_permission(source, "thredox.command.shutdown", cfg)
            }
            _ => true,
        }
    };

    if !trimmed.contains(' ') {
        for cmd in command_registry.all_roots() {
            if cmd.starts_with(trimmed) && allowed_root(&cmd) {
                suggestions.push(CommandSuggestion {
                    text: cmd,
                    tooltip: None,
                });
            }
        }
        return suggestions;
    }

    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    let base = parts[0].to_lowercase();
    if !allowed_root(&base) {
        return suggestions;
    }
    let last_arg = if text.ends_with(' ') {
        ""
    } else {
        parts.last().copied().unwrap_or("")
    };

    if matches!(base.as_str(), "thredox" | "tdx") {
        let subs: &[(&str, &[&str], &str)] = &[
            (
                "info",
                &["thredox.command.info"],
                "View proxy version, uptime, and server counts",
            ),
            (
                "uptime",
                &["thredox.command.uptime", "thredox.command.info"],
                "Display proxy running time",
            ),
            (
                "plugins",
                &["thredox.command.plugins"],
                "View loaded internal modules",
            ),
            (
                "heap",
                &["thredox.command.heap"],
                "View RSS, virtual memory, and session counts",
            ),
            (
                "memory",
                &["thredox.command.heap"],
                "Alias for /thredox heap",
            ),
            (
                "dump",
                &["thredox.command.dump"],
                "Generate diagnostic JSON dump in dumps/",
            ),
            (
                "reload",
                &["thredox.command.reload"],
                "Hot-reload proxy.toml configuration",
            ),
        ];
        for &(s, perms, tip) in subs {
            if s.starts_with(last_arg)
                && perms
                    .iter()
                    .any(|perm| perm_mgr.check_permission(source, perm, cfg))
            {
                suggestions.push(CommandSuggestion {
                    text: s.into(),
                    tooltip: Some(tip.into()),
                });
            }
        }
        return suggestions;
    }

    if base == "server" {
        for s in router.all_servers() {
            if s.name.starts_with(last_arg)
                && perm_mgr.can_access_server(source, &s.name, s.restricted, cfg)
            {
                let status = if s.is_healthy.load(Ordering::Relaxed) {
                    "Online"
                } else {
                    "Offline"
                };
                let count = s.active_connections.load(Ordering::Relaxed);
                suggestions.push(CommandSuggestion {
                    text: s.name.clone(),
                    tooltip: Some(format!("{} ({} players, {})", s.address, count, status)),
                });
            }
        }
        return suggestions;
    }

    generate_tab_completions(router, registry, command_registry, text)
}

/// Generates tab completions for in-game command suggestions.
pub fn generate_tab_completions(
    router: &Router,
    registry: &SessionRegistry,
    command_registry: &CommandRegistry,
    text: &str,
) -> Vec<CommandSuggestion> {
    let mut suggestions = Vec::new();
    let trimmed = text.trim_start_matches('/');

    if !trimmed.contains(' ') {
        for cmd in command_registry.all_roots() {
            if cmd.starts_with(trimmed) {
                suggestions.push(CommandSuggestion {
                    text: cmd,
                    tooltip: None,
                });
            }
        }
    } else {
        complete_subcommand_args(router, registry, text, trimmed, &mut suggestions);
    }

    suggestions
}

fn complete_subcommand_args(
    router: &Router,
    registry: &SessionRegistry,
    text: &str,
    trimmed: &str,
    suggestions: &mut Vec<CommandSuggestion>,
) {
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    let base = parts[0].to_lowercase();
    let last_arg = if text.ends_with(' ') {
        ""
    } else {
        parts.last().copied().unwrap_or("")
    };

    match base.as_str() {
        "server" => {
            for s in router.all_servers() {
                if s.name.starts_with(last_arg) {
                    let status = if s.is_healthy.load(Ordering::Relaxed) {
                        "Online"
                    } else {
                        "Offline"
                    };
                    let count = s.active_connections.load(Ordering::Relaxed);
                    suggestions.push(CommandSuggestion {
                        text: s.name.clone(),
                        tooltip: Some(format!("{} ({} players, {})", s.address, count, status)),
                    });
                }
            }
        }
        "glist" => {
            if "all".starts_with(last_arg) {
                suggestions.push(CommandSuggestion {
                    text: "all".into(),
                    tooltip: Some("List all servers and players".into()),
                });
            }
            for s in router.all_servers() {
                if s.name.starts_with(last_arg) {
                    suggestions.push(CommandSuggestion {
                        text: s.name.clone(),
                        tooltip: Some(format!("List players on {}", s.name)),
                    });
                }
            }
        }
        "send" => {
            if parts.len() <= 2 && !text.ends_with(' ') || parts.len() == 1 && text.ends_with(' ') {
                if "all".starts_with(last_arg) {
                    suggestions.push(CommandSuggestion {
                        text: "all".into(),
                        tooltip: Some("All online players".into()),
                    });
                }
                if "current".starts_with(last_arg) {
                    suggestions.push(CommandSuggestion {
                        text: "current".into(),
                        tooltip: Some("All players on current server".into()),
                    });
                }
                for p in registry.all_players() {
                    if p.username
                        .to_lowercase()
                        .starts_with(&last_arg.to_lowercase())
                    {
                        suggestions.push(CommandSuggestion {
                            text: p.username.clone(),
                            tooltip: Some(format!("Online on [{}]", p.current_server)),
                        });
                    }
                }
            } else {
                for s in router.all_servers() {
                    if s.name.starts_with(last_arg) {
                        suggestions.push(CommandSuggestion {
                            text: s.name.clone(),
                            tooltip: Some(format!("Destination: {}", s.address)),
                        });
                    }
                }
            }
        }
        "find" => {
            for p in registry.all_players() {
                if p.username
                    .to_lowercase()
                    .starts_with(&last_arg.to_lowercase())
                {
                    suggestions.push(CommandSuggestion {
                        text: p.username.clone(),
                        tooltip: Some(format!("Current server: {}", p.current_server)),
                    });
                }
            }
        }
        "thredox" | "tdx" => {
            let subs = [
                ("info", "View proxy version, uptime, and server counts"),
                ("uptime", "Display proxy running time"),
                ("plugins", "View loaded internal modules"),
                ("heap", "View RSS, virtual memory, and session counts"),
                ("memory", "Alias for /thredox heap"),
                ("dump", "Generate diagnostic JSON dump in dumps/"),
                ("reload", "Hot-reload proxy.toml configuration"),
            ];
            for &(s, tip) in &subs {
                if s.starts_with(last_arg) {
                    suggestions.push(CommandSuggestion {
                        text: s.into(),
                        tooltip: Some(tip.into()),
                    });
                }
            }
        }
        _ => {}
    }
}
