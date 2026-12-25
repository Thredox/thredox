#![forbid(unsafe_code)]

mod cli;
mod console;
mod logging;

use anyhow::{Context, Result};
use clap::Parser;
use cli::{is_truthy_env, peek_early_settings, report_init_only, resolve_console_ansi, Cli};
use console::{spawn_console_reader, ConsoleContext};
use logging::{
    init_tracing_subscriber, ExternalLogPrinter, RustylineExternalPrinter, SharedExternalPrinter,
};
use mc_config::{bootstrap_workspace, ConfigManager, ConfigOverrides, ProxyConfig};
use mc_proxy_core::{
    bootstrap_lang_files, record_memory_metrics, spawn_health_checker, CommandEngine, MojangClient,
    PlayerSessionEvent, ProxyServer, Router, SessionRegistry, TextComponent,
};
use metrics_exporter_prometheus::PrometheusBuilder;
use std::io::{IsTerminal, Write};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tracing::info;

#[tokio::main]
async fn main() -> Result<()> {
    let boot_start = Instant::now();
    let cli = Cli::parse();

    let bootstrap = bootstrap_workspace(&cli.config)
        .with_context(|| format!("Failed bootstrapping workspace for {:?}", cli.config))?;

    let early_overrides = ConfigOverrides::from_env(cli.bind.clone(), cli.port)
        .context("Failed parsing environment/CLI configuration overrides")?;
    let (early_i18n, early_color_mode, early_logging) =
        peek_early_settings(&cli.config, &early_overrides);
    let _ = bootstrap_lang_files(&bootstrap.base_dir, &early_i18n);

    if cli.init_only {
        report_init_only(&bootstrap);
        return Ok(());
    }

    let is_pterodactyl = std::env::var("P_SERVER_UUID")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false);
    let plain_console =
        cli.plain_console || is_truthy_env("THREDOX_PLAIN_CONSOLE") || is_pterodactyl;
    let stdin_is_tty = std::io::stdin().is_terminal();
    let stdout_is_tty = std::io::stdout().is_terminal();
    let use_ansi = resolve_console_ansi(early_color_mode, plain_console);
    let console_ansi = Arc::new(AtomicBool::new(use_ansi));

    let (interactive_editor, external_printer) = if !plain_console && stdin_is_tty && stdout_is_tty
    {
        match rustyline::DefaultEditor::new() {
            Ok(mut rl) => {
                let shared_printer: Option<SharedExternalPrinter> =
                    rl.create_external_printer().ok().map(|printer| {
                        let boxed: Box<dyn ExternalLogPrinter> =
                            Box::new(RustylineExternalPrinter(printer));
                        Arc::new(Mutex::new(Some(boxed)))
                    });
                (Some(rl), shared_printer)
            }
            Err(_) => (None, None),
        }
    } else {
        (None, None)
    };

    let effective_log_level = cli
        .log_level
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(early_logging.level.as_str());

    let _log_guard = init_tracing_subscriber(
        &bootstrap.base_dir,
        cli.log_format,
        effective_log_level,
        use_ansi,
        &early_logging,
        external_printer.clone(),
    );

    info!(
        version = env!("CARGO_PKG_VERSION"),
        pterodactyl = is_pterodactyl,
        plain_console = plain_console || !stdin_is_tty,
        "Starting Thredox Proxy Server"
    );

    if bootstrap.created_config || bootstrap.created_secret {
        info!(
            config = %bootstrap.config_path.display(),
            secret = %bootstrap.secret_path.display(),
            "Generated initial configuration and forwarding secret"
        );
    }

    let config_manager =
        ConfigManager::load_from_file_with_overrides(&cli.config, early_overrides.clone())
            .with_context(|| format!("Failed loading config from {:?}", cli.config))?;
    let config_manager = Arc::new(config_manager);
    let initial_config = config_manager.get();
    console_ansi.store(
        resolve_console_ansi(initial_config.console_color, plain_console),
        Ordering::Relaxed,
    );

    let metrics_task = spawn_metrics_exporter(&initial_config)?;

    let current_arc_swap = config_manager.arc_swap();
    let router = Arc::new(Router::new(current_arc_swap.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let mojang = match initial_config
        .sessionserver_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
    {
        Some(url) => Arc::new(MojangClient::new(url.to_string())),
        None => Arc::new(MojangClient::default()),
    };
    let health_check_handle = spawn_health_checker(
        router.clone(),
        Duration::from_secs(10),
        Duration::from_secs(2),
    );

    let bind_addr: SocketAddr = initial_config
        .bind_address
        .parse()
        .with_context(|| format!("Invalid bind_address: {}", initial_config.bind_address))?;
    let listener = ProxyServer::create_listener(bind_addr, &initial_config)?;
    let bound_addr = listener.local_addr().unwrap_or(bind_addr);

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let proxy_server = ProxyServer::new_in_dir(
        current_arc_swap,
        router.clone(),
        registry.clone(),
        mojang,
        bootstrap.base_dir.clone(),
    )?
    .with_config_manager(config_manager.clone())
    .with_shutdown_sender(shutdown_tx.clone());

    let i18n = proxy_server.i18n().clone();

    #[cfg(unix)]
    spawn_sighup_reloader(
        config_manager.clone(),
        router.clone(),
        registry.clone(),
        proxy_server.plugin_manager().clone(),
        proxy_server.rate_limiter().clone(),
        i18n.clone(),
        console_ansi.clone(),
        early_overrides.console_color,
        plain_console,
    );

    let query_task = spawn_query_service(
        &initial_config,
        &config_manager,
        &registry,
        proxy_server.plugin_manager(),
    );

    proxy_server.wait_plugins_ready().await;
    let shutdown_task = start_console_and_signals(
        &proxy_server,
        &config_manager,
        &router,
        &registry,
        &i18n,
        &bootstrap.base_dir,
        console_ansi,
        plain_console,
        stdin_is_tty,
        early_overrides.console_color,
        shutdown_tx,
        interactive_editor,
        external_printer,
    );

    run_and_drain_server(
        proxy_server,
        listener,
        bound_addr,
        boot_start,
        &i18n,
        &registry,
        shutdown_rx,
        health_check_handle,
        metrics_task,
        query_task,
        shutdown_task,
    )
    .await?;

    info!("Thredox stopped cleanly");
    drop(_log_guard);
    let _ = std::io::stdout().flush();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn start_console_and_signals(
    proxy_server: &ProxyServer,
    config_manager: &Arc<ConfigManager>,
    router: &Arc<Router>,
    registry: &Arc<SessionRegistry>,
    i18n: &Arc<mc_proxy_core::I18nCatalog>,
    base_dir: &std::path::Path,
    console_ansi: Arc<AtomicBool>,
    plain_console: bool,
    stdin_is_tty: bool,
    color_override: Option<mc_config::ConsoleColorMode>,
    shutdown_tx: watch::Sender<bool>,
    interactive_editor: Option<rustyline::DefaultEditor>,
    external_printer: Option<SharedExternalPrinter>,
) -> tokio::task::JoinHandle<()> {
    let plugin_manager = proxy_server.plugin_manager().clone();
    let command_engine = Arc::new(
        CommandEngine::new(
            config_manager.arc_swap(),
            router.clone(),
            registry.clone(),
            plugin_manager.clone(),
        )
        .with_base_dir(base_dir.to_path_buf())
        .with_i18n(i18n.clone())
        .with_limbo_manager(proxy_server.limbo_manager().clone()),
    );

    spawn_console_reader(
        ConsoleContext {
            engine: command_engine,
            registry: registry.clone(),
            config_manager: config_manager.clone(),
            router: router.clone(),
            plugin_manager,
            rate_limiter: proxy_server.rate_limiter().clone(),
            i18n: i18n.clone(),
            ansi: console_ansi,
            plain_console,
            color_override,
            shutdown_tx: shutdown_tx.clone(),
            external_printer,
        },
        stdin_is_tty,
        interactive_editor,
    );

    spawn_shutdown_signal_handler(registry.clone(), i18n.clone(), shutdown_tx)
}

#[allow(clippy::too_many_arguments)]
async fn run_and_drain_server(
    proxy_server: ProxyServer,
    listener: tokio::net::TcpListener,
    bound_addr: SocketAddr,
    boot_start: Instant,
    i18n: &mc_proxy_core::I18nCatalog,
    registry: &SessionRegistry,
    shutdown_rx: watch::Receiver<bool>,
    health_check_handle: tokio::task::JoinHandle<()>,
    metrics_task: Option<tokio::task::JoinHandle<()>>,
    query_task: Option<tokio::task::JoinHandle<()>>,
    shutdown_task: tokio::task::JoinHandle<()>,
) -> Result<()> {
    let elapsed_str = boot_start.elapsed().as_millis().to_string();
    let bound_str = bound_addr.to_string();
    let startup_msg = i18n.tr(
        None,
        "proxy.startup.listening",
        &[("elapsed_ms", &elapsed_str), ("addr", &bound_str)],
    );
    info!("{}", TextComponent::to_ansi_string(&startup_msg, false));
    let _ = std::io::stdout().flush();

    proxy_server.run(listener, shutdown_rx).await?;

    // Drain active player sessions briefly so DisconnectPacket flushes cleanly
    if registry.online_count() > 0 {
        let drain_deadline = Instant::now() + Duration::from_millis(500);
        while registry.online_count() > 0 && Instant::now() < drain_deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    // Cleanup background tasks
    info!("Waiting for active tasks to complete...");
    health_check_handle.abort();
    if let Some(mt) = metrics_task {
        mt.abort();
    }
    if let Some(qh) = query_task {
        qh.abort();
    }
    shutdown_task.abort();
    Ok(())
}

fn spawn_metrics_exporter(
    initial_config: &ProxyConfig,
) -> Result<Option<tokio::task::JoinHandle<()>>> {
    if !initial_config.metrics.enabled {
        return Ok(None);
    }
    let metrics_addr: SocketAddr =
        initial_config
            .metrics
            .bind_address
            .parse()
            .with_context(|| {
                format!(
                    "Invalid metrics.bind_address: {}",
                    initial_config.metrics.bind_address
                )
            })?;

    PrometheusBuilder::new()
        .with_http_listener(metrics_addr)
        .install()
        .context("Failed to install Prometheus metrics exporter")?;

    record_memory_metrics();
    info!(metrics_addr = %metrics_addr, "Prometheus metrics server active at /metrics");
    Ok(Some(tokio::spawn(async {
        let mut ticker = tokio::time::interval(Duration::from_secs(15));
        ticker.tick().await;
        loop {
            ticker.tick().await;
            record_memory_metrics();
        }
    })))
}

fn spawn_query_service(
    initial_config: &ProxyConfig,
    config_manager: &ConfigManager,
    registry: &Arc<SessionRegistry>,
    plugin_manager: &Arc<mc_proxy_core::PluginManager>,
) -> Option<tokio::task::JoinHandle<()>> {
    if !initial_config.query.enabled {
        return None;
    }
    let q_addr: SocketAddr = format!("0.0.0.0:{}", initial_config.query.port)
        .parse()
        .unwrap_or_else(|_| SocketAddr::from(([0, 0, 0, 0], initial_config.query.port)));
    let q_cfg = config_manager.arc_swap();
    let q_ctx = mc_proxy_core::QueryRuntimeContext::new(registry.clone(), plugin_manager.clone());
    info!(
        port = initial_config.query.port,
        "Starting GS4 UDP Query service"
    );
    Some(tokio::spawn(async move {
        mc_proxy_core::run_query_server_with_context(q_addr, q_cfg, q_ctx).await;
    }))
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
fn spawn_sighup_reloader(
    mgr: Arc<ConfigManager>,
    rtr: Arc<Router>,
    reg: Arc<SessionRegistry>,
    p_mgr_hup: Arc<mc_proxy_core::PluginManager>,
    rate_limiter_hup: Arc<mc_proxy_core::IpRateLimiter>,
    i18n_hup: Arc<mc_proxy_core::I18nCatalog>,
    ansi_hup: Arc<AtomicBool>,
    color_override_hup: Option<mc_config::ConsoleColorMode>,
    plain_console: bool,
) {
    tokio::spawn(async move {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut hup_stream) = signal(SignalKind::hangup()) {
            while hup_stream.recv().await.is_some() {
                info!("SIGHUP received, initiating configuration hot-reload");
                if let Some(wasm_mgr) = p_mgr_hup.wasm_manager() {
                    wasm_mgr.reload_plugins().await;
                }
                let base_dir = mgr.base_dir();
                match mc_proxy_core::reload_and_sync_proxy_state(
                    &mgr,
                    &base_dir,
                    &rtr,
                    &reg,
                    p_mgr_hup.command_registry(),
                    &rate_limiter_hup,
                    &i18n_hup,
                ) {
                    Ok(new_cfg) => {
                        let effective_mode = color_override_hup.unwrap_or(new_cfg.console_color);
                        ansi_hup.store(
                            resolve_console_ansi(effective_mode, plain_console),
                            Ordering::Relaxed,
                        );
                        info!(
                            servers_count = new_cfg.servers.len(),
                            "Configuration hot-reloaded successfully"
                        );
                    }
                    Err(e) => {
                        tracing::error!(error = %e, "Failed to hot-reload configuration; keeping previous valid state");
                    }
                }
            }
        }
    });
}

fn spawn_shutdown_signal_handler(
    signal_registry: Arc<SessionRegistry>,
    signal_i18n: Arc<mc_proxy_core::I18nCatalog>,
    signal_shutdown_tx: watch::Sender<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            if let Ok(mut sigterm) = signal(SignalKind::terminate()) {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {
                        info!("SIGINT (Ctrl+C) received; initiating graceful shutdown");
                    }
                    _ = sigterm.recv() => {
                        info!("SIGTERM received; initiating graceful shutdown");
                    }
                }
            } else {
                let _ = tokio::signal::ctrl_c().await;
                info!("Ctrl+C received; initiating graceful shutdown");
            }
        }

        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
            info!("Ctrl+C received; initiating graceful shutdown");
        }

        for p in signal_registry.all_players() {
            let p_loc = signal_registry.get_locale(&p.uuid);
            let msg = signal_i18n.tr(p_loc.as_deref(), "kick.shutdown", &[]);
            signal_registry.send_to_player(&p.uuid, PlayerSessionEvent::Kick(msg));
        }
        let _ = signal_shutdown_tx.send(true);
    })
}
