use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::Path,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

use crate::storage::Worker;

const MAX_LOG_BYTES: u64 = 256 * 1024;
static LOG_WRITE: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy)]
pub(crate) enum Event {
    Started,
    RendererReady,
    DraftStoreFailed,
    PrintQueued,
    PrintCancelled,
    PrintUnavailable,
    PrintAccessDenied,
    PrintPreviewChanged,
    PrintSpoolFailed,
}

impl Event {
    fn code(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::RendererReady => "renderer_ready",
            Self::DraftStoreFailed => "draft_store_failed",
            Self::PrintQueued => "print_queued",
            Self::PrintCancelled => "print_cancelled",
            Self::PrintUnavailable => "print_unavailable",
            Self::PrintAccessDenied => "print_access_denied",
            Self::PrintPreviewChanged => "print_preview_changed",
            Self::PrintSpoolFailed => "print_spool_failed",
        }
    }
}

/// Only fixed event codes may reach disk. Callers cannot attach request
/// data, printer or document names, URLs, users, tokens or error payloads.
pub(crate) fn record(event: Event) {
    if let Ok(directory) = Worker::data_directory() {
        record_in(&directory, event);
    }
}

pub(crate) fn record_in(directory: &Path, event: Event) {
    let _lock = LOG_WRITE
        .lock()
        .unwrap_or_else(|failed| failed.into_inner());
    let _ = append(&directory.join("logs"), event);
}

fn append(directory: &Path, event: Event) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    let file = directory.join("desktop.log");
    if fs::metadata(&file).is_ok_and(|meta| meta.len() >= MAX_LOG_BYTES) {
        let previous = directory.join("desktop.log.1");
        match fs::remove_file(&previous) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        fs::rename(&file, previous)?;
    }
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let message = format!(
        "{timestamp} {} {}\n",
        env!("CARGO_PKG_VERSION"),
        event.code()
    );
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)?
        .write_all(message.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_keeps_one_previous_log_and_records_only_fixed_fields() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("logs");
        append(&path, Event::Started).unwrap();
        let file = path.join("desktop.log");
        let before = fs::read_to_string(&file).unwrap();
        let fields: Vec<_> = before.split_ascii_whitespace().collect();
        assert_eq!(fields.len(), 3);
        assert!(fields[0].parse::<u64>().is_ok());
        assert_eq!(fields[1], env!("CARGO_PKG_VERSION"));
        assert_eq!(fields[2], "started");

        let bytes = vec![b'x'; MAX_LOG_BYTES as usize];
        fs::write(&file, &bytes).unwrap();
        append(&path, Event::PrintQueued).unwrap();
        assert!(
            fs::read_to_string(&file)
                .unwrap()
                .ends_with(" print_queued\n")
        );
        assert_eq!(fs::read(path.join("desktop.log.1")).unwrap(), bytes);
        assert_eq!(fs::read_dir(path).unwrap().count(), 2);
    }
}
