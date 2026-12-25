use crate::cli::resolve_console_ansi;
use crate::logging::{ExternalLogPrinter, RustylineExternalPrinter, SharedExternalPrinter};
use mc_config::{ConfigManager, ConsoleColorMode};
use mc_proxy_core::{
    CommandAction, CommandEngine, CommandSource, I18nCatalog, IpRateLimiter, PlayerSessionEvent,
    PluginManager, Router, SessionRegistry, TextComponent,
};
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::watch;

pub struct ConsoleContext {
    pub engine: Arc<CommandEngine>,
    pub registry: Arc<SessionRegistry>,
    pub config_manager: Arc<ConfigManager>,
    pub router: Arc<Router>,
    pub plugin_manager: Arc<PluginManager>,
    pub rate_limiter: Arc<IpRateLimiter>,
    pub i18n: Arc<I18nCatalog>,
    pub ansi: Arc<AtomicBool>,
    pub plain_console: bool,
    pub color_override: Option<ConsoleColorMode>,
    pub shutdown_tx: watch::Sender<bool>,
    pub external_printer: Option<SharedExternalPrinter>,
}

pub fn spawn_console_reader(
    ctx: ConsoleContext,
    stdin_is_tty: bool,
    editor: Option<rustyline::DefaultEditor>,
) {
    if !ctx.plain_console && stdin_is_tty {
        let rt_handle = tokio::runtime::Handle::current();
        std::thread::spawn(move || {
            let mut rl = match editor {
                Some(existing) => existing,
                None => match rustyline::DefaultEditor::new() {
                    Ok(r) => r,
                    Err(_) => return,
                },
            };
            if let Some(ref shared_ext) = ctx.external_printer {
                let needs_init = shared_ext
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_none();
                if needs_init {
                    if let Ok(printer) = rl.create_external_printer() {
                        let boxed: Box<dyn ExternalLogPrinter> =
                            Box::new(RustylineExternalPrinter(printer));
                        *shared_ext.lock().unwrap_or_else(|e| e.into_inner()) = Some(boxed);
                    }
                }
            }
            while let Ok(line) = rl.readline("thredox> ") {
                let _ = rl.add_history_entry(line.as_str());
                if rt_handle.block_on(handle_console_command(&line, &ctx)) {
                    break;
                }
            }
            if let Some(ref shared_ext) = ctx.external_printer {
                *shared_ext.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
        });
    } else {
        // Use a dedicated OS thread instead of tokio::io::stdin() so an open non-closing pipe
        // does not keep Tokio's internal blocking reader alive across runtime shutdown.
        let rt_handle = tokio::runtime::Handle::current();
        let _ = std::thread::Builder::new()
            .name("thredox-console".to_string())
            .spawn(move || {
                use std::io::BufRead;
                let stdin = std::io::stdin();
                let mut lock = stdin.lock();
                let mut line = String::new();
                loop {
                    line.clear();
                    match lock.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            if rt_handle.block_on(handle_console_command(&line, &ctx)) {
                                break;
                            }
                        }
                    }
                }
            });
    }
}

async fn handle_console_command(line: &str, ctx: &ConsoleContext) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }

    let ansi = ctx.ansi.load(Ordering::Relaxed);
    let mut should_exit = false;
    match ctx
        .engine
        .execute_async(&CommandSource::Console, trimmed)
        .await
    {
        CommandAction::Reply(msg) => {
            println!("{}", TextComponent::to_ansi_string(&msg, ansi));
        }
        CommandAction::ReplyJson(val) => {
            println!("{}", TextComponent::json_to_console_string(&val, ansi));
        }
        CommandAction::SwitchServer { target } => {
            let msg = TextComponent::styled(
                "red",
                &ctx.i18n.tr(None, "command.console-cannot-connect", &[]),
            );
            let _ = target;
            println!("{}", TextComponent::to_ansi_string(&msg, ansi));
        }
        CommandAction::SendPlayer {
            target_player,
            destination_server,
        } => {
            if ctx.registry.send_to_username(
                &target_player,
                PlayerSessionEvent::SwitchServer(destination_server.clone()),
            ) {
                let msg = TextComponent::styled(
                    "green",
                    &ctx.i18n.tr(
                        None,
                        "command.send.sent-player",
                        &[("player", &target_player), ("server", &destination_server)],
                    ),
                );
                println!("{}", TextComponent::to_ansi_string(&msg, ansi));
            } else {
                let msg = TextComponent::styled(
                    "red",
                    &ctx.i18n.tr(
                        None,
                        "command.player-not-found",
                        &[("player", &target_player)],
                    ),
                );
                println!("{}", TextComponent::to_ansi_string(&msg, ansi));
            }
        }
        CommandAction::SendAll {
            from_server,
            destination_server,
        } => {
            if let Some(ref from) = from_server {
                ctx.registry.broadcast_to_server(
                    from,
                    PlayerSessionEvent::SwitchServer(destination_server.clone()),
                );
                let msg = TextComponent::styled(
                    "green",
                    &ctx.i18n.tr(
                        None,
                        "command.send.sent-server",
                        &[("from", from), ("server", &destination_server)],
                    ),
                );
                println!("{}", TextComponent::to_ansi_string(&msg, ansi));
            } else {
                ctx.registry
                    .broadcast(PlayerSessionEvent::SwitchServer(destination_server.clone()));
                let msg = TextComponent::styled(
                    "green",
                    &ctx.i18n.tr(
                        None,
                        "command.send.sent-all",
                        &[("server", &destination_server)],
                    ),
                );
                println!("{}", TextComponent::to_ansi_string(&msg, ansi));
            }
        }
        CommandAction::Broadcast { message } => {
            let stripped = TextComponent::to_ansi_string(&message, false);
            let line_out = TextComponent::styled(
                "red",
                &ctx.i18n.tr(
                    None,
                    "command.alert.console-prefix",
                    &[("message", &format!("</red>{stripped}"))],
                ),
            );
            println!("{}", TextComponent::to_ansi_string(&line_out, ansi));
            ctx.registry
                .broadcast(PlayerSessionEvent::SendMessage(message));
        }
        CommandAction::BroadcastRaw { json: raw_json } => {
            let val = serde_json::from_str(&raw_json)
                .unwrap_or_else(|_| serde_json::json!({ "text": raw_json }));
            ctx.registry.broadcast(PlayerSessionEvent::SendJson(val));
        }
        CommandAction::ReloadConfig => {
            handle_console_reload(ctx, ansi).await;
        }
        CommandAction::Shutdown { reason } => {
            let display_reason = reason
                .clone()
                .unwrap_or_else(|| ctx.i18n.tr(None, "kick.shutdown", &[]));
            let msg = TextComponent::styled(
                "yellow",
                &ctx.i18n.tr(
                    None,
                    "kick.console-shutdown",
                    &[("reason", &display_reason)],
                ),
            );
            println!("{}", TextComponent::to_ansi_string(&msg, ansi));
            if let Some(r) = reason {
                ctx.registry.broadcast(PlayerSessionEvent::Kick(r));
            } else {
                for p in ctx.registry.all_players() {
                    let p_loc = ctx.registry.get_locale(&p.uuid);
                    let kick_msg = ctx.i18n.tr(p_loc.as_deref(), "kick.shutdown", &[]);
                    ctx.registry
                        .send_to_player(&p.uuid, PlayerSessionEvent::Kick(kick_msg));
                }
            }
            let _ = ctx.shutdown_tx.send(true);
            should_exit = true;
        }
        CommandAction::Handled | CommandAction::PassThrough => {}
    }

    let _ = std::io::stdout().flush();
    should_exit
}

async fn handle_console_reload(ctx: &ConsoleContext, ansi: bool) {
    let wasm_count = if let Some(wasm_mgr) = ctx.plugin_manager.wasm_manager() {
        Some(wasm_mgr.reload_plugins().await)
    } else {
        None
    };
    let base_dir = ctx.config_manager.base_dir();
    match mc_proxy_core::reload_and_sync_proxy_state(
        &ctx.config_manager,
        &base_dir,
        &ctx.router,
        &ctx.registry,
        ctx.engine.command_registry(),
        &ctx.rate_limiter,
        &ctx.i18n,
    ) {
        Ok(new_cfg) => {
            let effective_mode = ctx.color_override.unwrap_or(new_cfg.console_color);
            let new_ansi = resolve_console_ansi(effective_mode, ctx.plain_console);
            ctx.ansi.store(new_ansi, Ordering::Relaxed);
            let srv_str = new_cfg.servers.len().to_string();
            let raw_msg = match wasm_count {
                Some(wc) => {
                    let wc_str = wc.to_string();
                    ctx.i18n.tr(
                        None,
                        "command.reload.console-success-wasm",
                        &[("servers", &srv_str), ("plugins", &wc_str)],
                    )
                }
                None => ctx.i18n.tr(
                    None,
                    "command.reload.console-success",
                    &[("servers", &srv_str)],
                ),
            };
            let msg = TextComponent::styled("green", &raw_msg);
            println!("{}", TextComponent::to_ansi_string(&msg, new_ansi));
        }
        Err(e) => {
            let err_str = e.to_string();
            let msg = TextComponent::styled(
                "red",
                &ctx.i18n.tr(
                    None,
                    "command.reload.console-failure",
                    &[("error", &err_str)],
                ),
            );
            println!("{}", TextComponent::to_ansi_string(&msg, ansi));
        }
    }
}
