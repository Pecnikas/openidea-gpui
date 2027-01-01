//! The app's log file, `<data folder>/logs/openidea.log`, which a bug report asks for (Help › Show Log).
//!
//! Records go into a buffer that a thread of its own writes, so the thread that logs never waits for the disk. Each
//! write opens the file by its name and appends in one call: several processes share the file, and none goes on writing
//! into one that another has moved aside.

use gpui_kit::{App, actions};
use ide_core::redact;
use parking_lot::{Condvar, Mutex};
use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;
use tracing_subscriber::{EnvFilter, Layer as _, fmt, layer::SubscriberExt as _, util::SubscriberInitExt as _};

actions!(help, [ShowLog]);

/// What the action is called in the menu.
pub const SHOW_LOG: &str = if cfg!(target_os = "macos") {
    "Show Log in Finder"
} else if cfg!(windows) {
    "Show Log in Explorer"
} else {
    "Show Log in Files"
};

const FILE_NAME: &str = "openidea.log";
/// The one older file that is kept.
const OLD_FILE_NAME: &str = "openidea.log.old";
/// Held by the process that moves the file aside. Not the log itself: on Windows a locked file takes no writes.
const LOCK_FILE_NAME: &str = "openidea.log.lock";
/// The size at which the file becomes the older one.
const MAX_FILE_BYTES: u64 = 5 << 20;
/// A longer record is cut: one answer of a server must not push everything else out of the file.
const MAX_RECORD_BYTES: usize = 64 << 10;
/// What may wait for a disk that does not answer; records beyond it are counted and left out.
const MAX_WAITING_BYTES: usize = 1 << 20;
/// How long a panic, a quit or Show Log waits for the writer.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(1);

/// What the file holds when `RUST_LOG` is not set: the app's own records. Dependencies log statements and payloads at
/// level info, and sqlx a slow query with its text as a warning.
fn default_filter() -> String {
    format!("warn,ide=info,openidea=info,sqlx=error,{}=off", redact::PROGRAM_OUTPUT)
}

#[derive(Default)]
struct Waiting {
    text: String,
    lost: usize,
}

struct Log {
    waiting: Mutex<Waiting>,
    added: Condvar,
    /// Held from taking what waits until it is written, so that a flush ends after all of it is in the file.
    writing: Mutex<()>,
    /// The folder of the file, once known.
    dir: OnceLock<PathBuf>,
}

static LOG: Log = Log {
    waiting: Mutex::new(Waiting { text: String::new(), lost: 0 }),
    added: Condvar::new(),
    writing: Mutex::new(()),
    dir: OnceLock::new(),
};

/// Starts logging, to standard output as `RUST_LOG` says and to a buffer until [`open`] and [`start_writer`], and
/// records panics.
pub fn init() {
    let filter = match std::env::var(EnvFilter::DEFAULT_ENV) {
        Ok(asked) if !asked.trim().is_empty() => EnvFilter::new(asked),
        _ => EnvFilter::new(default_filter()),
    };
    tracing_subscriber::registry()
        .with(fmt::layer().with_filter(EnvFilter::from_default_env()))
        .with(fmt::layer().with_ansi(false).with_writer(|| Record).with_filter(filter))
        .init();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        LOG.record_panic(info);
        previous(info);
    }));
}

/// The log is in `data`, the data folder.
pub fn open(data: &Path) {
    LOG.dir.set(data.join("logs")).ok();
    let (version, build) = (env!("CARGO_PKG_VERSION"), option_env!("OPENIDEA_BUILD").unwrap_or("dev"));
    tracing::info!("OpenIDEA {version} (build {build}) on {} {}", std::env::consts::OS, std::env::consts::ARCH);
}

/// Starts the thread that writes the file. Apart from [`open`], because the app changes its environment in between,
/// which it may do only while it has one thread.
pub fn start_writer() {
    if LOG.dir.get().is_none() {
        return;
    }
    let writer = || {
        loop {
            {
                let mut waiting = LOG.waiting.lock();
                while waiting.text.is_empty() {
                    LOG.added.wait(&mut waiting);
                }
            }
            LOG.write_waiting();
        }
    };
    if let Err(e) = std::thread::Builder::new().name("openidea-log".into()).spawn(writer) {
        tracing::warn!("no thread for the log file: {e}");
    }
}

/// Writes what was logged so far.
pub fn flush() {
    LOG.flush();
}

/// Flushes the log when `main` returns.
pub struct FlushAtEnd;

impl Drop for FlushAtEnd {
    fn drop(&mut self) {
        flush();
    }
}

/// Help › Show Log: selects the file in the system's file manager.
pub fn show(cx: &mut App) {
    flush();
    let Some(dir) = LOG.dir.get() else { return };
    let file = dir.join(FILE_NAME);
    let shown = if file.exists() {
        file
    } else {
        // `RUST_LOG` can leave nothing to write.
        std::fs::create_dir_all(dir).ok();
        dir.clone()
    };
    cx.reveal_path(&shown);
}

/// One record of the subscriber, which writes it in one call.
struct Record;

impl Write for Record {
    fn write(&mut self, record: &[u8]) -> io::Result<usize> {
        LOG.add(&String::from_utf8_lossy(record));
        Ok(record.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Log {
    fn add(&self, record: &str) {
        let mut waiting = self.waiting.lock();
        if waiting.text.len() > MAX_WAITING_BYTES {
            waiting.lost += 1;
            return;
        }
        let kept = record.floor_char_boundary(MAX_RECORD_BYTES);
        waiting.text.push_str(&record[..kept]);
        if kept < record.len() {
            waiting.text.push_str(&format!("… ({} bytes more)\n", record.len() - kept));
        }
        drop(waiting);
        self.added.notify_one();
    }

    fn write_waiting(&self) {
        let _writing = self.writing.lock();
        self.write_taken();
    }

    fn flush(&self) {
        if let Some(_writing) = self.writing.try_lock_for(FLUSH_TIMEOUT) {
            self.write_taken();
        }
    }

    /// The caller holds `writing`.
    fn write_taken(&self) {
        let Some(dir) = self.dir.get() else { return };
        let Some(mut waiting) = self.waiting.try_lock_for(FLUSH_TIMEOUT) else { return };
        let Waiting { mut text, lost } = std::mem::take(&mut *waiting);
        drop(waiting);
        if lost > 0 {
            text.push_str(&format!("{lost} records were left out here: the disk was too slow\n"));
        }
        if !text.is_empty() {
            append(dir, &text, MAX_FILE_BYTES).ok();
        }
    }

    /// Writes on the thread that panics: the process may end right after, and that thread may hold what logging needs.
    fn record_panic(&self, info: &PanicHookInfo) {
        /// The places that panicked before: a panic that is caught and comes again logs its backtrace once.
        static SEEN: Mutex<Option<HashSet<String>>> = Mutex::new(None);

        let place = info.location().map(ToString::to_string).unwrap_or_default();
        let thread = std::thread::current();
        let first =
            SEEN.try_lock_for(FLUSH_TIMEOUT).is_none_or(|mut seen| seen.get_or_insert_default().insert(place.clone()));
        let backtrace = match first {
            true => std::backtrace::Backtrace::force_capture().to_string(),
            false => "   (the backtrace is with the first panic at this place)\n".into(),
        };
        let text = format!(
            "{} ERROR panic: thread '{}' panicked at {place}:\n{}\n{backtrace}",
            jiff::Timestamp::now(),
            thread.name().unwrap_or("<unnamed>"),
            info.payload_as_str().unwrap_or("(no message)"),
        );
        self.flush();
        if let Some(dir) = self.dir.get() {
            append(dir, &text, MAX_FILE_BYTES).ok();
        }
    }
}

/// Appends `text` to the log in `dir`, each record after the process that wrote it. A file that would grow past `max`
/// becomes the older one first.
fn append(dir: &Path, text: &str, max: u64) -> io::Result<()> {
    let text = with_process(&redact::log_text(text), std::process::id());
    let file = dir.join(FILE_NAME);
    let size = || std::fs::metadata(&file).map_or(0, |m| m.len());
    let full = |size: u64| size > 0 && size + text.len() as u64 > max;
    if full(size()) {
        let lock = OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(LOCK_FILE_NAME))?;
        // Another process that holds the lock is moving the file: this write goes wherever the name leads meanwhile.
        if lock.try_lock().is_ok() && full(size()) {
            let moved = std::fs::rename(&file, dir.join(OLD_FILE_NAME));
            // On Windows a program that shows the file can forbid the move. The size stays limited all the same.
            if moved.is_err() && size() > 2 * max {
                OpenOptions::new().write(true).open(&file)?.set_len(0)?;
            }
        }
    }
    let mut out = match open_to_append(&file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            std::fs::create_dir_all(dir)?;
            open_to_append(&file)?
        }
        opened => opened?,
    };
    out.write_all(text.as_bytes())
}

fn open_to_append(file: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(file)
}

/// `text` with the process id after the time of each record; the other lines belong to the record above them.
fn with_process(text: &str, id: u32) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    for line in text.split_inclusive('\n') {
        match line.split_once(' ') {
            Some((time, rest)) if time.parse::<jiff::Timestamp>().is_ok() => {
                out.push_str(&format!("{time} [{id}] {rest}"));
            }
            _ => out.push_str(line),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_is_limited_and_one_older_file_is_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("logs");
        let record = |n: usize| format!("2026-01-02T03:04:05.000006Z  INFO ide: record {n}\n");
        for n in 0..100 {
            append(&dir, &record(n), 1000).unwrap();
        }
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
        let (new, old) = (read(FILE_NAME), read(OLD_FILE_NAME));
        assert!(new.len() <= 1000 && old.len() <= 1000, "{} {}", new.len(), old.len());
        assert!(new.ends_with("record 99\n"));
        let numbers: Vec<usize> =
            (old + &new).lines().map(|l| l.rsplit(' ').next().unwrap().parse().unwrap()).collect();
        assert_eq!(numbers, (100 - numbers.len()..100).collect::<Vec<_>>(), "nothing is missing between the two");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3, "the log, the older one and the lock");
    }

    #[test]
    fn records_name_their_process() {
        assert_eq!(
            with_process("2026-01-02T03:04:05.000006Z  WARN ide: a\nb c\n", 7),
            "2026-01-02T03:04:05.000006Z [7]  WARN ide: a\nb c\n"
        );
    }
}
