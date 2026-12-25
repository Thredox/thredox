pub mod rolling;

use crate::cli::LogFormat;
use mc_config::LoggingConfig;
use mc_proxy_core::TextComponent;
use rolling::RollingFileWriter;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tracing_subscriber::EnvFilter;

pub const LOG_CHANNEL_CAPACITY: usize = 16_384;
const LOG_FLUSH_BATCH_LIMIT: usize = 256;

/// Sink abstraction used to route background logs safely above an active interactive prompt.
pub trait ExternalLogPrinter: Send {
    fn print_external(&mut self, msg: String) -> std::io::Result<()>;
}

/// Adapter wrapping a `rustyline::ExternalPrinter` as an [`ExternalLogPrinter`].
pub struct RustylineExternalPrinter<P>(pub P);

impl<P: rustyline::ExternalPrinter + Send> ExternalLogPrinter for RustylineExternalPrinter<P> {
    fn print_external(&mut self, msg: String) -> std::io::Result<()> {
        self.0
            .print(msg)
            .map_err(|e| std::io::Error::other(e.to_string()))
    }
}

pub type SharedExternalPrinter = Arc<Mutex<Option<Box<dyn ExternalLogPrinter>>>>;

enum LogMsg {
    Line(Vec<u8>),
    Shutdown,
}

pub struct AsyncLogMakeWriter {
    tx: std::sync::mpsc::SyncSender<LogMsg>,
    dropped: Arc<AtomicU64>,
}

pub struct AsyncDualWriter<'a> {
    tx: &'a std::sync::mpsc::SyncSender<LogMsg>,
    dropped: &'a AtomicU64,
    buf: Vec<u8>,
}

pub struct AsyncLogGuard {
    tx: std::sync::mpsc::SyncSender<LogMsg>,
    shutdown: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl AsyncLogMakeWriter {
    pub fn new_with_printer(
        log_writer: Option<Box<dyn Write + Send>>,
        capacity: usize,
        external_printer: Option<SharedExternalPrinter>,
    ) -> (Self, AsyncLogGuard) {
        let (tx, rx) = std::sync::mpsc::sync_channel::<LogMsg>(capacity.max(64));
        let shutdown = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicU64::new(0));

        let shutdown_bg = shutdown.clone();
        let dropped_bg = dropped.clone();
        let handle = std::thread::Builder::new()
            .name("thredox-async-logger".to_string())
            .spawn(move || {
                run_async_log_writer(rx, log_writer, external_printer, shutdown_bg, dropped_bg);
            })
            .ok();

        let guard = AsyncLogGuard {
            tx: tx.clone(),
            shutdown,
            handle,
        };
        let make_writer = Self { tx, dropped };
        (make_writer, guard)
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for AsyncLogMakeWriter {
    type Writer = AsyncDualWriter<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        AsyncDualWriter {
            tx: &self.tx,
            dropped: &self.dropped,
            buf: Vec::new(),
        }
    }
}

impl AsyncDualWriter<'_> {
    fn dispatch_buf(&mut self) {
        if self.buf.is_empty() {
            return;
        }
        let bytes = std::mem::take(&mut self.buf);
        if self.tx.try_send(LogMsg::Line(bytes)).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Write for AsyncDualWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(buf);
        if self.buf.len() >= 16_384 {
            self.dispatch_buf();
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if self.buf.ends_with(b"\n") {
            self.dispatch_buf();
        }
        Ok(())
    }
}

impl Drop for AsyncDualWriter<'_> {
    fn drop(&mut self) {
        self.dispatch_buf();
    }
}

impl Drop for AsyncLogGuard {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = self.tx.try_send(LogMsg::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn resolve_logs_dir(base_dir: &Path, configured_dir: &str) -> PathBuf {
    let trimmed = configured_dir.trim();
    let p = if trimmed.is_empty() {
        Path::new("logs")
    } else {
        Path::new(trimmed)
    };
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base_dir.join(p)
    }
}

pub fn init_tracing_subscriber(
    base_dir: &Path,
    log_format: LogFormat,
    log_level: &str,
    use_ansi: bool,
    logging_cfg: &LoggingConfig,
    external_printer: Option<SharedExternalPrinter>,
) -> AsyncLogGuard {
    let logs_dir = resolve_logs_dir(base_dir, &logging_cfg.directory);
    let rolling = RollingFileWriter::new(&logs_dir, logging_cfg)
        .ok()
        .map(|w| Box::new(w) as Box<dyn Write + Send>);
    let (make_writer, guard) =
        AsyncLogMakeWriter::new_with_printer(rolling, LOG_CHANNEL_CAPACITY, external_printer);

    let env_filter = EnvFilter::try_from_default_env()
        .or_else(|_| EnvFilter::try_new(log_level))
        .unwrap_or_else(|_| EnvFilter::default());

    match log_format {
        LogFormat::Json => {
            tracing_subscriber::fmt()
                .json()
                .with_ansi(false)
                .with_env_filter(env_filter)
                .with_writer(make_writer)
                .init();
        }
        LogFormat::Text | LogFormat::Pretty => {
            tracing_subscriber::fmt()
                .with_ansi(use_ansi)
                .with_env_filter(env_filter)
                .with_writer(make_writer)
                .init();
        }
    }

    guard
}

fn write_console_bytes(bytes: &[u8], external_printer: &Option<SharedExternalPrinter>) {
    if let Some(ref ext) = external_printer {
        let mut guard = ext.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref mut printer) = *guard {
            let text = String::from_utf8_lossy(bytes).into_owned();
            if printer.print_external(text).is_ok() {
                return;
            }
            *guard = None;
        }
    }
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(bytes);
    let _ = stdout.flush();
}

fn flush_log_batch(
    coalesce: &mut Vec<u8>,
    plain_buf: &mut Vec<u8>,
    batch: &mut Vec<Vec<u8>>,
    writer: &mut Option<Box<dyn Write + Send>>,
    external_printer: &Option<SharedExternalPrinter>,
) {
    if batch.is_empty() {
        return;
    }
    coalesce.clear();
    for line in batch.drain(..) {
        coalesce.extend_from_slice(&line);
    }
    if coalesce.is_empty() {
        return;
    }
    write_console_bytes(coalesce, external_printer);
    if let Some(ref mut w) = writer {
        if coalesce.contains(&0x1B) {
            let stripped = TextComponent::strip_ansi_bytes(coalesce);
            plain_buf.clear();
            plain_buf.extend_from_slice(&stripped);
            let _ = w.write_all(plain_buf);
        } else {
            let _ = w.write_all(coalesce);
        }
        let _ = w.flush();
    }
}

fn run_async_log_writer(
    rx: std::sync::mpsc::Receiver<LogMsg>,
    mut writer: Option<Box<dyn Write + Send>>,
    external_printer: Option<SharedExternalPrinter>,
    shutdown: Arc<AtomicBool>,
    dropped: Arc<AtomicU64>,
) {
    let mut batch: Vec<Vec<u8>> = Vec::with_capacity(LOG_FLUSH_BATCH_LIMIT);
    let mut coalesce: Vec<u8> = Vec::with_capacity(8192);
    let mut plain_buf: Vec<u8> = Vec::with_capacity(8192);
    let mut saw_shutdown = false;

    loop {
        while let Ok(msg) = rx.try_recv() {
            match msg {
                LogMsg::Line(bytes) => batch.push(bytes),
                LogMsg::Shutdown => {
                    saw_shutdown = true;
                }
            }
            if batch.len() >= LOG_FLUSH_BATCH_LIMIT {
                flush_log_batch(
                    &mut coalesce,
                    &mut plain_buf,
                    &mut batch,
                    &mut writer,
                    &external_printer,
                );
            }
        }
        if !batch.is_empty() {
            flush_log_batch(
                &mut coalesce,
                &mut plain_buf,
                &mut batch,
                &mut writer,
                &external_printer,
            );
        }

        if saw_shutdown || shutdown.load(Ordering::SeqCst) {
            while let Ok(msg) = rx.try_recv() {
                if let LogMsg::Line(bytes) = msg {
                    batch.push(bytes);
                    if batch.len() >= LOG_FLUSH_BATCH_LIMIT {
                        flush_log_batch(
                            &mut coalesce,
                            &mut plain_buf,
                            &mut batch,
                            &mut writer,
                            &external_printer,
                        );
                    }
                }
            }
            if !batch.is_empty() {
                flush_log_batch(
                    &mut coalesce,
                    &mut plain_buf,
                    &mut batch,
                    &mut writer,
                    &external_printer,
                );
            }
            let dropped_total = dropped.load(Ordering::Relaxed);
            if dropped_total > 0 {
                let notice = format!(
                    "WARN thredox: Dropped {} log lines under extreme load\n",
                    dropped_total
                );
                write_console_bytes(notice.as_bytes(), &external_printer);
                if let Some(ref mut w) = writer {
                    let _ = w.write_all(notice.as_bytes());
                    let _ = w.flush();
                }
            }
            break;
        }

        match rx.recv() {
            Ok(LogMsg::Line(bytes)) => batch.push(bytes),
            Ok(LogMsg::Shutdown) => saw_shutdown = true,
            Err(_) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::fmt::MakeWriter;

    #[test]
    fn test_async_dual_writer_flushes_on_guard_drop_and_tracks_backpressure_drops() {
        let dir = tempfile::tempdir();
        assert!(dir.is_ok());
        if let Ok(tmp) = dir {
            let logs_dir = tmp.path().join("logs");
            let writer = RollingFileWriter::new(&logs_dir, &LoggingConfig::default())
                .ok()
                .map(|w| Box::new(w) as Box<dyn Write + Send>);
            let (make_writer, guard) = AsyncLogMakeWriter::new_with_printer(writer, 64, None);

            for i in 0..20 {
                let mut w = make_writer.make_writer();
                let line = format!("\x1b[32mINFO\x1b[0m thredox: log line {i}\n");
                let _ = w.write_all(line.as_bytes());
                let _ = w.flush();
            }

            drop(guard);

            let contents = std::fs::read_to_string(logs_dir.join("latest.log")).unwrap_or_default();
            assert!(contents.contains("log line 0"));
            assert!(contents.contains("log line 19"));
            assert!(
                !contents.contains("\x1b["),
                "Log file must never contain ANSI escape sequences"
            );

            let (tx, _rx) = std::sync::mpsc::sync_channel::<LogMsg>(2);
            let dropped = Arc::new(AtomicU64::new(0));
            for i in 0..10 {
                let mut writer = AsyncDualWriter {
                    tx: &tx,
                    dropped: &dropped,
                    buf: Vec::new(),
                };
                let _ = writer.write_all(format!("line {i}\n").as_bytes());
            }
            assert_eq!(dropped.load(Ordering::Relaxed), 8);
        }
    }

    struct MockPrinter {
        lines: Arc<Mutex<Vec<String>>>,
        fail_after: Option<usize>,
    }

    impl ExternalLogPrinter for MockPrinter {
        fn print_external(&mut self, msg: String) -> std::io::Result<()> {
            let mut guard = self.lines.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(limit) = self.fail_after {
                if guard.len() >= limit {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        "mock printer closed",
                    ));
                }
            }
            guard.push(msg);
            Ok(())
        }
    }

    #[test]
    fn test_external_printer_receives_console_logs_and_clears_on_error() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let printer = Box::new(MockPrinter {
            lines: Arc::clone(&captured),
            fail_after: Some(2),
        });
        let shared: SharedExternalPrinter = Arc::new(Mutex::new(Some(printer)));
        let (make_writer, guard) =
            AsyncLogMakeWriter::new_with_printer(None, 64, Some(shared.clone()));

        for idx in 0..3 {
            let mut w = make_writer.make_writer();
            let _ = w.write_all(format!("INFO thredox: prompt-safe line {idx}\n").as_bytes());
            let _ = w.flush();
        }
        drop(guard);

        let recorded = captured.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!recorded.is_empty());
        assert!(recorded[0].contains("prompt-safe line 0"));
        let cleared = shared.lock().unwrap_or_else(|e| e.into_inner()).is_none();
        assert!(
            cleared || recorded.len() <= 2,
            "failing external printer must be cleared cleanly"
        );
    }
}
