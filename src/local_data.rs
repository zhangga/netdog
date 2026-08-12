use std::{fs, io, path::Path};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CleanupSummary {
    pub files_removed: usize,
    pub bytes_removed: u64,
}

pub fn monitoring_data_exists(sessions_dir: impl AsRef<Path>) -> io::Result<bool> {
    let sessions_dir = sessions_dir.as_ref();
    if !sessions_dir.try_exists()? {
        return Ok(false);
    }
    for entry in fs::read_dir(sessions_dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file() && is_monitoring_data_file(&entry.file_name()) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Deletes only files created by NetDog's automatic launcher inside the sessions directory.
/// Unrelated files, subdirectories, and symbolic links are deliberately left untouched.
pub fn delete_monitoring_data(sessions_dir: impl AsRef<Path>) -> io::Result<CleanupSummary> {
    let sessions_dir = sessions_dir.as_ref();
    if !sessions_dir.try_exists()? {
        return Ok(CleanupSummary::default());
    }

    let mut summary = CleanupSummary::default();
    for entry in fs::read_dir(sessions_dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() || !is_monitoring_data_file(&entry.file_name()) {
            continue;
        }

        let bytes = entry.metadata()?.len();
        fs::remove_file(entry.path())?;
        summary.files_removed += 1;
        summary.bytes_removed = summary.bytes_removed.saturating_add(bytes);
    }
    Ok(summary)
}

fn is_monitoring_data_file(file_name: &std::ffi::OsStr) -> bool {
    let Some(file_name) = file_name.to_str() else {
        return false;
    };
    let file_name = file_name.to_ascii_lowercase();
    file_name.starts_with("netdog-")
        && [".ndog", ".html", ".ndog-wal", ".ndog-shm", ".ndog-journal"]
            .iter()
            .any(|suffix| file_name.ends_with(suffix))
}
