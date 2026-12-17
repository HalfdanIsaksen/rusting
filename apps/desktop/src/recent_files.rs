//! Keeps File → Open Recent between launches, as a JSON list of paths in
//! `recent-files.json` in [`crate::layout_file::config_dir`]. Like the panel
//! layout, a missing or invalid file just means an empty list.

use std::path::PathBuf;

const FILE_NAME: &str = "recent-files.json";

fn path() -> Option<PathBuf> {
    crate::layout_file::config_dir().map(|dir| dir.join(FILE_NAME))
}

/// The saved list, newest first, at most [`ui::RECENT_FILES_LIMIT`] long.
pub fn load() -> Vec<PathBuf> {
    let Some(json) = path().and_then(|p| std::fs::read_to_string(p).ok()) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = serde_json::from_str(&json).unwrap_or_default();
    files.truncate(ui::RECENT_FILES_LIMIT);
    files
}

/// Saves `files`, replacing the file in one step.
pub fn save(files: &[PathBuf]) {
    let Some(path) = path() else { return };
    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(files)?)?;
        std::fs::rename(&tmp, &path)
    };
    if let Err(err) = write() {
        tracing::warn!(path = %path.display(), %err, "could not save recent files");
    }
}
