use flate2::write::GzEncoder;
use flate2::Compression;
use mc_config::LoggingConfig;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

const BYTES_PER_MIB: u64 = 1024 * 1024;
const ACTIVE_LOG_FILE: &str = "latest.log";

/// Calendar date (UTC) used for log archive naming and daily rollover detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct CalendarDate {
    pub year: i32,
    pub month: u8,
    pub day: u8,
}

impl CalendarDate {
    /// Returns the current UTC calendar date.
    pub fn today() -> Self {
        Self::from_system_time(SystemTime::now())
    }

    /// Converts a `SystemTime` into a UTC calendar date using proleptic Gregorian math.
    pub fn from_system_time(time: SystemTime) -> Self {
        let secs = match time.duration_since(UNIX_EPOCH) {
            Ok(dur) => i64::try_from(dur.as_secs()).unwrap_or(i64::MAX),
            Err(err) => -i64::try_from(err.duration().as_secs()).unwrap_or(0),
        };
        Self::from_unix_days(secs.div_euclid(86_400))
    }

    /// Converts whole days since `1970-01-01` into `(year, month, day)`.
    pub fn from_unix_days(days: i64) -> Self {
        let z = days + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = (z - era * 146_097) as u64;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = (yoe as i64) + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = (y + if m <= 2 { 1 } else { 0 }) as i32;
        Self {
            year,
            month: m as u8,
            day: d as u8,
        }
    }

    pub fn format_iso(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

pub type DateProvider = Arc<dyn Fn() -> CalendarDate + Send + Sync>;

/// Thread-confined rolling log writer keeping `logs/latest.log` active while archiving
/// previous startup, daily, and oversized logs to `YYYY-MM-DD-N.log.gz` (or `.log`).
pub struct RollingFileWriter {
    logs_dir: PathBuf,
    active_path: PathBuf,
    file: Option<File>,
    current_size: u64,
    max_file_bytes: u64,
    max_archived_files: usize,
    compress_archives: bool,
    active_date: CalendarDate,
    date_provider: DateProvider,
}

impl RollingFileWriter {
    /// Opens `logs/latest.log` under `logs_dir`, rotating any non-empty leftover log first.
    pub fn new(logs_dir: impl Into<PathBuf>, cfg: &LoggingConfig) -> io::Result<Self> {
        let max_bytes = cfg.max_file_size_mb.saturating_mul(BYTES_PER_MIB);
        Self::with_options(
            logs_dir,
            max_bytes,
            cfg.max_archived_files,
            cfg.compress_archives,
            Arc::new(CalendarDate::today),
        )
    }

    /// Creates a `RollingFileWriter` with explicit byte threshold and clock provider.
    pub fn with_options(
        logs_dir: impl Into<PathBuf>,
        max_file_bytes: u64,
        max_archived_files: usize,
        compress_archives: bool,
        date_provider: DateProvider,
    ) -> io::Result<Self> {
        let logs_dir = logs_dir.into();
        fs::create_dir_all(&logs_dir)?;
        let active_path = logs_dir.join(ACTIVE_LOG_FILE);
        let today = (date_provider)();

        let mut writer = Self {
            logs_dir,
            active_path: active_path.clone(),
            file: None,
            current_size: 0,
            max_file_bytes,
            max_archived_files,
            compress_archives,
            active_date: today,
            date_provider,
        };

        // OnStartup trigger: archive existing non-empty latest.log before opening clean active file.
        if let Ok(meta) = fs::metadata(&active_path) {
            if meta.len() > 0 {
                let startup_date = meta
                    .modified()
                    .map(CalendarDate::from_system_time)
                    .unwrap_or(today);
                writer.archive_existing_file(startup_date)?;
            }
        }

        let file = File::create(&active_path)?;
        writer.file = Some(file);
        Ok(writer)
    }

    fn archive_existing_file(&self, archive_date: CalendarDate) -> io::Result<()> {
        let target_path = next_archive_path(&self.logs_dir, archive_date, self.compress_archives)?;
        if self.compress_archives {
            compress_to_gzip(&self.active_path, &target_path)?;
            fs::remove_file(&self.active_path)?;
        } else {
            fs::rename(&self.active_path, &target_path)?;
        }
        enforce_retention(&self.logs_dir, self.max_archived_files);
        Ok(())
    }

    fn rotate_for_date(
        &mut self,
        archive_date: CalendarDate,
        new_active_date: CalendarDate,
    ) -> io::Result<()> {
        if let Some(mut f) = self.file.take() {
            let _ = f.flush();
        }
        if let Ok(meta) = fs::metadata(&self.active_path) {
            if meta.len() > 0 {
                self.archive_existing_file(archive_date)?;
            }
        }
        self.file = Some(File::create(&self.active_path)?);
        self.current_size = 0;
        self.active_date = new_active_date;
        Ok(())
    }
}

impl Write for RollingFileWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }

        let today = (self.date_provider)();
        if today != self.active_date {
            if self.current_size > 0 {
                self.rotate_for_date(self.active_date, today)?;
            } else {
                self.active_date = today;
            }
        }

        if self.max_file_bytes > 0
            && self.current_size > 0
            && self.current_size.saturating_add(buf.len() as u64) > self.max_file_bytes
        {
            self.rotate_for_date(self.active_date, today)?;
        }

        if let Some(ref mut f) = self.file {
            f.write_all(buf)?;
            self.current_size = self.current_size.saturating_add(buf.len() as u64);
        } else {
            let mut f = File::create(&self.active_path)?;
            f.write_all(buf)?;
            self.current_size = buf.len() as u64;
            self.file = Some(f);
        }

        if self.max_file_bytes > 0 && self.current_size >= self.max_file_bytes {
            self.rotate_for_date(self.active_date, today)?;
        }

        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(ref mut f) = self.file {
            f.flush()?;
        }
        Ok(())
    }
}

fn next_archive_path(logs_dir: &Path, date: CalendarDate, compress: bool) -> io::Result<PathBuf> {
    let date_prefix = date.format_iso();
    let ext = if compress { "log.gz" } else { "log" };
    let mut index: u32 = 1;
    loop {
        let gz_candidate = logs_dir.join(format!("{date_prefix}-{index}.log.gz"));
        let raw_candidate = logs_dir.join(format!("{date_prefix}-{index}.log"));
        if !gz_candidate.exists() && !raw_candidate.exists() {
            return Ok(logs_dir.join(format!("{date_prefix}-{index}.{ext}")));
        }
        index = index
            .checked_add(1)
            .ok_or_else(|| io::Error::other("exceeded maximum daily log archive index"))?;
    }
}

fn compress_to_gzip(source: &Path, dest: &Path) -> io::Result<()> {
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let file_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("archive.log.gz");
    let tmp_path = parent.join(format!(".{file_name}.tmp"));

    let res = (|| -> io::Result<()> {
        let in_file = File::open(source)?;
        let mut reader = BufReader::new(in_file);
        let tmp_file = File::create(&tmp_path)?;
        let mut encoder = GzEncoder::new(BufWriter::new(tmp_file), Compression::default());
        io::copy(&mut reader, &mut encoder)?;
        let mut buffered = encoder.finish()?;
        buffered.flush()?;
        drop(buffered);
        fs::rename(&tmp_path, dest)?;
        Ok(())
    })();

    if res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    res
}

fn parse_archive_sort_key(file_name: &str) -> Option<(CalendarDate, u32)> {
    let stem = file_name
        .strip_suffix(".log.gz")
        .or_else(|| file_name.strip_suffix(".log"))?;
    let mut parts = stem.split('-');
    let year_str = parts.next()?;
    let month_str = parts.next()?;
    let day_str = parts.next()?;
    let idx_str = parts.next()?;
    if parts.next().is_some()
        || year_str.len() != 4
        || month_str.len() != 2
        || day_str.len() != 2
        || idx_str.is_empty()
    {
        return None;
    }
    let year = year_str.parse::<i32>().ok()?;
    let month = month_str.parse::<u8>().ok()?;
    let day = day_str.parse::<u8>().ok()?;
    let index = idx_str.parse::<u32>().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || index == 0 {
        return None;
    }
    Some((CalendarDate { year, month, day }, index))
}

fn enforce_retention(logs_dir: &Path, max_archived_files: usize) {
    if max_archived_files == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(logs_dir) else {
        return;
    };
    let mut archives: Vec<((CalendarDate, u32), PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if let Some(key) = parse_archive_sort_key(name) {
            archives.push((key, path));
        }
    }
    if archives.len() <= max_archived_files {
        return;
    }
    archives.sort_by_key(|a| a.0);
    let to_remove = archives.len() - max_archived_files;
    for (_, path) in archives.into_iter().take(to_remove) {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::GzDecoder;
    use std::io::Read;
    use std::sync::Mutex;

    fn gunzip_to_string(path: &Path) -> Option<String> {
        let file = File::open(path).ok()?;
        let mut decoder = GzDecoder::new(file);
        let mut out = String::new();
        decoder.read_to_string(&mut out).ok()?;
        Some(out)
    }

    #[test]
    fn test_calendar_date_conversion_known_dates() {
        assert_eq!(
            CalendarDate::from_unix_days(0),
            CalendarDate {
                year: 1970,
                month: 1,
                day: 1
            }
        );
        assert_eq!(
            CalendarDate::from_unix_days(19_782),
            CalendarDate {
                year: 2024,
                month: 2,
                day: 29
            }
        );
        assert_eq!(
            CalendarDate::from_unix_days(20_789),
            CalendarDate {
                year: 2026,
                month: 12,
                day: 2
            }
        );
    }

    #[test]
    fn test_startup_rotation_creates_incrementing_valid_gzip_archives() {
        let dir = tempfile::tempdir();
        assert!(dir.is_ok(), "failed to create tempdir: {dir:?}");
        let Ok(tmp) = dir else { return };
        let logs_dir = tmp.path().join("logs");
        let fixed_date = CalendarDate {
            year: 2026,
            month: 12,
            day: 2,
        };
        let clock: DateProvider = Arc::new(move || fixed_date);

        // First boot: write sample lines into latest.log
        let w1_res =
            RollingFileWriter::with_options(&logs_dir, 20 * BYTES_PER_MIB, 30, true, clock.clone());
        assert!(w1_res.is_ok(), "first writer open must succeed");
        if let Ok(mut w1) = w1_res {
            let _ = w1.write_all(b"boot 1 line A\nboot 1 line B\n");
            let _ = w1.flush();
        }

        // Second boot: existing latest.log must be archived as <date>-1.log.gz
        let w2_res =
            RollingFileWriter::with_options(&logs_dir, 20 * BYTES_PER_MIB, 30, true, clock.clone());
        assert!(w2_res.is_ok(), "second writer open must succeed");
        if let Ok(mut w2) = w2_res {
            let _ = w2.write_all(b"boot 2 line A\n");
            let _ = w2.flush();
        }

        let mtime_date = fs::metadata(logs_dir.join("latest.log"))
            .and_then(|m| m.modified())
            .map(CalendarDate::from_system_time)
            .unwrap_or(fixed_date)
            .format_iso();

        // Third boot: second latest.log must be archived as <date>-2.log.gz
        let w3_res =
            RollingFileWriter::with_options(&logs_dir, 20 * BYTES_PER_MIB, 30, true, clock);
        assert!(w3_res.is_ok(), "third writer open must succeed");
        if let Ok(mut w3) = w3_res {
            let _ = w3.write_all(b"boot 3 line A\n");
            let _ = w3.flush();
        }

        let gz1 = logs_dir.join(format!("{mtime_date}-1.log.gz"));
        let gz2 = logs_dir.join(format!("{mtime_date}-2.log.gz"));
        assert!(gz1.is_file(), "expected {gz1:?} to exist");
        assert!(gz2.is_file(), "expected {gz2:?} to exist");
        assert_eq!(
            gunzip_to_string(&gz1).as_deref(),
            Some("boot 1 line A\nboot 1 line B\n")
        );
        assert_eq!(gunzip_to_string(&gz2).as_deref(), Some("boot 2 line A\n"));
        assert_eq!(
            fs::read_to_string(logs_dir.join("latest.log"))
                .ok()
                .as_deref(),
            Some("boot 3 line A\n")
        );
    }

    #[test]
    fn test_size_rollover_daily_rollover_and_retention_cleanup() {
        let dir = tempfile::tempdir();
        assert!(dir.is_ok(), "failed to create tempdir: {dir:?}");
        let Ok(tmp) = dir else { return };
        let logs_dir = tmp.path().join("logs");
        let current_date = Arc::new(Mutex::new(CalendarDate {
            year: 2026,
            month: 12,
            day: 1,
        }));
        let clock_ref = current_date.clone();
        let clock: DateProvider = Arc::new(move || {
            clock_ref.lock().map(|g| *g).unwrap_or(CalendarDate {
                year: 2026,
                month: 12,
                day: 1,
            })
        });

        // 64-byte size threshold, retention max 2 archived files, gzip enabled
        let writer_res = RollingFileWriter::with_options(&logs_dir, 64, 2, true, clock);
        assert!(writer_res.is_ok(), "writer creation failed");
        let Ok(mut writer) = writer_res else { return };

        // Write lines triggering size-based rollovers on 2026-12-01
        for i in 0..6 {
            let line = format!("2026-12-01 size rollover line number {i:02} padding bytes\n");
            let _ = writer.write_all(line.as_bytes());
        }

        // Advance date to 2026-12-02 and write -> triggers daily rollover of remaining 2026-12-01 data
        if let Ok(mut guard) = current_date.lock() {
            *guard = CalendarDate {
                year: 2026,
                month: 12,
                day: 2,
            };
        }
        let _ = writer.write_all(b"first line of new day\n");
        let _ = writer.flush();
        drop(writer);

        let entries_res = fs::read_dir(&logs_dir);
        assert!(entries_res.is_ok(), "failed reading logs dir");
        let Ok(entries) = entries_res else { return };
        let mut gz_names: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .filter(|n| n.ends_with(".log.gz"))
            .collect();
        gz_names.sort();

        assert_eq!(
            gz_names.len(),
            2,
            "retention must keep at most 2 archives, got {gz_names:?}"
        );
        assert!(logs_dir.join("latest.log").is_file());
        let active = fs::read_to_string(logs_dir.join("latest.log")).unwrap_or_default();
        assert_eq!(active, "first line of new day\n");
    }

    #[test]
    fn test_uncompressed_archive_rotation_when_compress_disabled() {
        let dir = tempfile::tempdir();
        assert!(dir.is_ok(), "failed to create tempdir: {dir:?}");
        let Ok(tmp) = dir else { return };
        let logs_dir = tmp.path().join("logs");
        let fixed = CalendarDate {
            year: 2026,
            month: 12,
            day: 2,
        };
        let clock: DateProvider = Arc::new(move || fixed);
        let writer_res = RollingFileWriter::with_options(&logs_dir, 40, 10, false, clock);
        assert!(writer_res.is_ok(), "writer failed");
        let Ok(mut writer) = writer_res else { return };
        let _ = writer.write_all(b"uncompressed rotation payload 001\n");
        let _ = writer.write_all(b"uncompressed rotation payload 002\n");
        let _ = writer.flush();

        let raw_archive = logs_dir.join("2026-12-02-1.log");
        assert!(raw_archive.is_file(), "expected plain .log archive");
        assert!(!logs_dir.join("2026-12-02-1.log.gz").exists());
        assert_eq!(
            fs::read_to_string(&raw_archive).ok().as_deref(),
            Some("uncompressed rotation payload 001\n")
        );
    }
}
