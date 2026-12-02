//! Recently opened files: the last few paths, most recent first, kept as JSON in the app's
//! configuration folder. Files that no longer exist are left out when the list is read.

use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

const MAX: usize = 8;

fn file(app: &AppHandle) -> Option<PathBuf> {
    Some(app.path().app_config_dir().ok()?.join("recent.json"))
}

fn read(path: &Path) -> Vec<String> {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok())
        .unwrap_or_default()
}

/// The list, existing files only.
pub fn list(app: &AppHandle) -> Vec<String> {
    file(app).map_or_else(Vec::new, |f| {
        read(&f)
            .into_iter()
            .filter(|p| Path::new(p).is_file())
            .collect()
    })
}

/// Puts `opened` first. A failure to save only loses the list, so it is not reported.
pub fn add(app: &AppHandle, opened: &str) {
    let Some(f) = file(app) else { return };
    let list = push(read(&f), opened);
    if let Some(dir) = f.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_vec(&list) {
        let _ = std::fs::write(&f, json);
    }
}

/// `opened` first, without duplicates (same path whatever the case on Windows), at most `MAX`.
fn push(mut list: Vec<String>, opened: &str) -> Vec<String> {
    let same = |a: &str| {
        if cfg!(windows) {
            a.eq_ignore_ascii_case(opened)
        } else {
            a == opened
        }
    };
    list.retain(|p| !same(p));
    list.insert(0, opened.to_string());
    list.truncate(MAX);
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn most_recent_first_no_duplicates_bounded() {
        let mut l = Vec::new();
        for i in 0..10 {
            l = push(l, &format!("f{i}.png"));
        }
        l = push(l, "f5.png");
        assert_eq!(l.len(), MAX);
        assert_eq!(l[0], "f5.png");
        assert_eq!(l[1], "f9.png");
        assert_eq!(l.iter().filter(|p| *p == "f5.png").count(), 1);
    }
}
