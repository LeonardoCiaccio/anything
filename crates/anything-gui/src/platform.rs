//! Desktop integration: opening files, revealing them in the file manager.
//!
//! These functions may block for a moment while the other program starts;
//! the window calls them from a background thread.

use std::path::Path;
use std::process::Command;

/// The key that makes a shortcut inside the window, as it is called here.
pub const CMD: &str = if cfg!(target_os = "macos") {
    "Cmd"
} else {
    "Ctrl"
};

/// What showing a file where it is kept is called here.
pub const SHOW_IN_FOLDER: &str = if cfg!(target_os = "macos") {
    "Show in Finder"
} else {
    "Show in folder"
};

/// Open a file or folder with the application registered for it.
pub fn open_path(path: &str) -> Result<(), String> {
    if !Path::new(path).exists() {
        return Err(format!("{path} no longer exists"));
    }
    open::that_detached(path).map_err(|e| {
        log::warn!("cannot open {path}: {e}");
        format!("Cannot open {path}. Is a program installed for this kind of file?")
    })
}

/// Open a web page in the browser.
pub fn open_link(url: &str) -> Result<(), String> {
    open::that_detached(url).map_err(|e| {
        log::warn!("cannot open {url}: {e}");
        format!("Cannot open {url}. Is a web browser installed?")
    })
}

/// Open a PDF at a page (counted from 1), when its viewer can be told the
/// page; otherwise as [`open_path`] does.
pub fn open_at_page(path: &str, page: u32) -> Result<(), String> {
    if !Path::new(path).exists() {
        return Err(format!("{path} no longer exists"));
    }
    if page > 1 && crate::openpage::start_at_page(path, page) {
        return Ok(());
    }
    open_path(path)
}

/// Show a file in the system file manager, selected where possible.
pub fn reveal_path(path: &str) -> Result<(), String> {
    if !Path::new(path).exists() {
        // Fall back to the nearest folder that still exists.
        let mut parent = Path::new(path).parent();
        while let Some(dir) = parent {
            if dir.is_dir() {
                return open_folder(dir);
            }
            parent = dir.parent();
        }
        return Err(format!("{path} no longer exists"));
    }
    reveal_existing(path)
}

fn open_folder(dir: &Path) -> Result<(), String> {
    open::that_detached(dir).map_err(|e| {
        log::warn!("cannot open {}: {e}", dir.display());
        format!("Cannot open the folder {}", dir.display())
    })
}

#[cfg(windows)]
fn reveal_existing(path: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    // Explorer parses its own command line: the path must be quoted as a
    // whole after `/select,`.
    Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{path}\""))
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Cannot start Explorer: {e}"))
}

#[cfg(target_os = "macos")]
fn reveal_existing(path: &str) -> Result<(), String> {
    Command::new("open")
        .arg("-R")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn reveal_existing(path: &str) -> Result<(), String> {
    use std::process::Stdio;
    // The freedesktop file manager interface selects the file in Nautilus,
    // Dolphin, Nemo, Thunar, … Fall back to opening the folder.
    let uri = file_uri(path);
    let shown = Command::new("dbus-send")
        .args([
            "--session",
            "--print-reply",
            "--reply-timeout=2000",
            "--dest=org.freedesktop.FileManager1",
            "--type=method_call",
            "/org/freedesktop/FileManager1",
            "org.freedesktop.FileManager1.ShowItems",
        ])
        .arg(format!("array:string:{uri}"))
        .arg("string:")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if shown {
        return Ok(());
    }
    let target = if Path::new(path).is_dir() {
        Path::new(path)
    } else {
        Path::new(path).parent().unwrap_or(Path::new("/"))
    };
    open_folder(target)
}

/// `file://` URI for an absolute path (percent-encoded).
pub fn file_uri(path: &str) -> String {
    let mut uri = String::from("file://");
    for &byte in path.as_bytes() {
        let keep = byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~');
        if keep {
            uri.push(byte as char);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

/// Ask the user for a folder with the native dialog. Blocks; call it from a
/// background thread.
pub fn pick_folder(start: Option<&str>) -> Option<String> {
    let mut dialog = rfd::FileDialog::new().set_title("Choose a folder to index");
    if let Some(start) = start {
        dialog = dialog.set_directory(start);
    }
    dialog
        .pick_folder()
        .and_then(|path| path.to_str().map(str::to_string))
}

/// Folders worth offering on first start: (label, path).
pub fn suggested_folders() -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = Vec::new();
    let Some(dirs) = directories::UserDirs::new() else {
        return out;
    };
    let mut add = |label: &'static str, path: Option<&Path>| {
        if let Some(path) = path {
            if path.is_dir() {
                if let Some(text) = path.to_str() {
                    if !out.iter().any(|(_, existing)| existing == text) {
                        out.push((label, text.to_string()));
                    }
                }
            }
        }
    };
    add("Home folder", Some(dirs.home_dir()));
    add("Documents", dirs.document_dir());
    add("Desktop", dirs.desktop_dir());
    add("Downloads", dirs.download_dir());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_are_percent_encoded() {
        assert_eq!(file_uri("/home/me/a b.txt"), "file:///home/me/a%20b.txt");
        assert_eq!(file_uri("/tmp/é#1.pdf"), "file:///tmp/%C3%A9%231.pdf");
    }
}
