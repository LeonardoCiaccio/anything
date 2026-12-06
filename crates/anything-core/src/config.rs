//! User configuration and on-disk locations.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf, MAIN_SEPARATOR};

use serde::{Deserialize, Serialize};

use crate::matcher::glob_to_regex;
use crate::text::fold;

/// What to index and how. Stored as `config.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Folders to index (absolute paths).
    pub roots: Vec<String>,
    /// Files and folders to skip. An entry without a path separator is
    /// compared with file/folder *names* (`node_modules`, `*.bak`); an entry
    /// with a separator is compared with full paths (`/home/me/tmp`,
    /// `C:\Users\me\Videos\*.mkv`). `*` and `?` are wildcards.
    pub exclude: Vec<String>,
    /// Index hidden files and folders (dot-files; hidden/system on Windows;
    /// hidden from the Finder on macOS).
    pub index_hidden: bool,
    /// Index file contents (otherwise only names).
    pub index_contents: bool,
    /// Try to read files with unrecognised extensions as plain text.
    pub index_unknown_as_text: bool,
    /// Files larger than this are found by name only.
    pub max_file_size_mb: u64,
    /// Number of parallel text extraction workers; 0 picks automatically.
    pub content_threads: usize,
    /// Watch the file system and update the index as files change.
    pub watch: bool,
    /// Minutes between full rescans; 0 picks automatically.
    pub rescan_interval_minutes: u64,
    /// Read the text of scanned documents with text recognition (OCR).
    pub ocr: bool,
    /// Also read the text in pictures: photos, screenshots, faxes.
    pub ocr_images: bool,
    /// Languages to recognise, most important first (`en`, `de`, … or the
    /// names the recogniser itself uses). Empty: those of the system.
    pub ocr_languages: Vec<String>,
    /// At most this many pages of one document are recognised; 0 is no limit.
    pub ocr_max_pages: u32,
    /// Number of documents recognised at the same time; 0 picks
    /// automatically.
    pub ocr_threads: usize,
    /// Windows: list the folders on NTFS drives from the file table of the
    /// drive, which takes seconds where going through the folders takes
    /// minutes. Reading it takes the rights of an administrator.
    pub ntfs_fast_scan: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            roots: Vec::new(),
            exclude: default_excludes(),
            index_hidden: false,
            index_contents: true,
            index_unknown_as_text: true,
            max_file_size_mb: 256,
            content_threads: 0,
            watch: true,
            rescan_interval_minutes: 0,
            ocr: true,
            ocr_images: true,
            ocr_languages: Vec::new(),
            ocr_max_pages: 200,
            ocr_threads: 0,
            ntfs_fast_scan: false,
        }
    }
}

pub fn default_excludes() -> Vec<String> {
    let mut list: Vec<String> = [
        "node_modules",
        "__pycache__",
        "$RECYCLE.BIN",
        "System Volume Information",
        "lost+found",
        "~$*",
        "Thumbs.db",
        "desktop.ini",
        // What macOS leaves on every drive it has seen.
        ".DS_Store",
        ".Spotlight-V100",
        ".fseventsd",
        ".Trashes",
        ".TemporaryItems",
        ".DocumentRevisions-V100",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if cfg!(windows) {
        if let Ok(system_root) = std::env::var("SystemRoot") {
            list.push(system_root);
        }
    }
    if cfg!(target_os = "macos") {
        // The library of the Photos app: tens of thousands of files named
        // by number, and macOS asks for permission before it lets a
        // program look inside.
        list.push("*.photoslibrary".to_string());
    }
    list
}

/// Make a user-supplied folder path absolute and canonical-looking, without
/// a trailing separator.
pub fn normalize_root(path: &str) -> io::Result<String> {
    let path = path.trim();
    if path.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty path"));
    }
    let expanded = expand_home(path);
    #[cfg(not(windows))]
    let absolute = std::fs::canonicalize(&expanded)?;
    #[cfg(windows)]
    let absolute = {
        // `canonicalize` yields verbatim (`\\?\`) paths on Windows, which
        // confuse other programs; `absolute` only normalises.
        let p = std::path::absolute(&expanded)?;
        std::fs::metadata(&p)?;
        p
    };
    if !absolute.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotADirectory, "not a folder"));
    }
    let mut text = absolute
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path is not valid Unicode"))?
        .to_string();
    while text.len() > 1 && text.ends_with(MAIN_SEPARATOR) && !is_drive_root(&text) {
        text.pop();
    }
    #[cfg(windows)]
    {
        // Upper-case the drive letter so that the same folder always has the
        // same spelling.
        let bytes = text.as_bytes();
        if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_lowercase() {
            text = format!("{}{}", (bytes[0] as char).to_ascii_uppercase(), &text[1..]);
        }
    }
    Ok(text)
}

fn is_drive_root(path: &str) -> bool {
    // `C:\`
    path.len() == 3 && path.as_bytes()[1] == b':'
}

fn expand_home(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix('~') {
        if rest.is_empty() || rest.starts_with(['/', '\\']) {
            if let Some(dirs) = directories::BaseDirs::new() {
                return dirs.home_dir().join(rest.trim_start_matches(['/', '\\']));
            }
        }
    }
    PathBuf::from(path)
}

/// Is `path` equal to `ancestor` or located below it?
pub fn path_is_within(path: &str, ancestor: &str) -> bool {
    if path == ancestor {
        return true;
    }
    match path.strip_prefix(ancestor) {
        Some(rest) => ancestor.ends_with(MAIN_SEPARATOR) || rest.starts_with(MAIN_SEPARATOR),
        None => false,
    }
}

impl Config {
    /// Remove duplicate roots and roots nested inside other roots.
    pub fn normalize(&mut self) {
        let mut roots = std::mem::take(&mut self.roots);
        roots.sort();
        roots.dedup();
        let all = roots.clone();
        roots.retain(|r| {
            !all.iter()
                .any(|other| other != r && path_is_within(r, other))
        });
        self.roots = roots;
        self.exclude.retain(|e| !e.trim().is_empty());
        for e in &mut self.exclude {
            *e = e.trim().to_string();
        }
        self.exclude.dedup();
        for language in &mut self.ocr_languages {
            *language = language.trim().to_string();
        }
        self.ocr_languages.retain(|l| !l.is_empty());
        self.ocr_languages.dedup();
    }

    pub fn load(path: &Path) -> Config {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    log::warn!("cannot read {}: {e}", path.display());
                }
                return Config::default();
            }
        };
        match serde_json::from_str::<Config>(&text) {
            Ok(mut config) => {
                config.normalize();
                config
            }
            Err(e) => {
                log::warn!(
                    "invalid configuration {}: {e}; using defaults",
                    path.display()
                );
                // Keep the broken file for the user to inspect.
                let _ = std::fs::rename(path, path.with_extension("json.bad"));
                Config::default()
            }
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, path)
    }

    /// Number of extraction workers to run.
    pub fn effective_content_threads(&self) -> usize {
        if self.content_threads > 0 {
            return self.content_threads.min(64);
        }
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        // Leave a core for the user interface and searches.
        cores.saturating_sub(1).clamp(1, 12)
    }

    /// Number of documents to recognise at the same time. Recognition is
    /// the most expensive thing Anything does, and it is never urgent.
    pub fn effective_ocr_threads(&self) -> usize {
        if self.ocr_threads > 0 {
            return self.ocr_threads.min(16);
        }
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        (cores / 4).clamp(1, 4)
    }

    /// Are pictures given to text recognition?
    pub fn reads_pictures(&self) -> bool {
        self.index_contents && self.ocr && self.ocr_images
    }
}

/// Where configuration and index data live.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataPaths {
    pub config_file: PathBuf,
    pub data_dir: PathBuf,
}

impl DataPaths {
    /// Platform default locations, overridable with the environment
    /// variables `ANYTHING_CONFIG_DIR` and `ANYTHING_DATA_DIR`.
    pub fn default_locations() -> DataPaths {
        let dirs = directories::ProjectDirs::from("", "", "Anything");
        let config_dir = std::env::var_os("ANYTHING_CONFIG_DIR")
            .map(PathBuf::from)
            .or_else(|| dirs.as_ref().map(|d| d.config_dir().to_path_buf()))
            .unwrap_or_else(|| PathBuf::from(".anything"));
        let data_dir = std::env::var_os("ANYTHING_DATA_DIR")
            .map(PathBuf::from)
            .or_else(|| dirs.as_ref().map(default_data_dir))
            .unwrap_or_else(|| PathBuf::from(".anything").join("data"));
        DataPaths {
            config_file: config_dir.join("config.json"),
            data_dir,
        }
    }

    /// Everything inside one directory (portable installs, tests).
    pub fn in_dir(dir: &Path) -> DataPaths {
        DataPaths {
            config_file: dir.join("config.json"),
            data_dir: dir.join("data"),
        }
    }

    pub fn table_file(&self) -> PathBuf {
        self.data_dir.join("files.bin")
    }

    /// Where recognised pages are remembered (see `ocr::cache`).
    pub fn reading_cache_dir(&self) -> PathBuf {
        self.data_dir.join("ocr")
    }

    pub fn content_dir(&self) -> PathBuf {
        self.data_dir.join("content")
    }

    pub fn log_file(&self) -> PathBuf {
        self.data_dir.join("anything.log")
    }

    /// The record of what was opened (see [`crate::usage`]). It is kept
    /// with the settings and not with the index: the index can be deleted
    /// and made again, this cannot.
    pub fn usage_file(&self) -> PathBuf {
        self.config_file.with_file_name("opened.json")
    }
}

/// Where the index is kept unless the user says otherwise.
fn default_data_dir(dirs: &directories::ProjectDirs) -> PathBuf {
    if cfg!(target_os = "macos") {
        // macOS has one folder for settings and data alike
        // (`~/Library/Application Support/Anything`). The index gets a
        // folder of its own in it, so that it can be told from the settings
        // and deleted.
        dirs.data_local_dir().join("data")
    } else {
        dirs.data_local_dir().to_path_buf()
    }
}

/// Compiled exclusion rules.
pub struct Excluder {
    /// Folded names excluded outright.
    names: HashSet<String>,
    name_globs: Vec<regex::Regex>,
    /// Folded path prefixes.
    paths: Vec<String>,
    path_globs: Vec<regex::Regex>,
    /// Folders of the system that are not gone into from above. A folder
    /// chosen for indexing that lies inside one of them is indexed all the
    /// same (a memory stick under `/run/media`, say).
    system: Vec<&'static str>,
}

/// Folders that hold no files of anybody's: views of the kernel and of
/// devices, and on macOS the volumes that the system shows a second time
/// (everything under `/Users` is under `/System/Volumes/Data/Users` as
/// well).
const SYSTEM_FOLDERS: &[&str] = if cfg!(target_os = "linux") {
    &["/proc", "/sys", "/dev", "/run"]
} else if cfg!(target_os = "macos") {
    &["/dev", "/System/Volumes", "/.vol"]
} else {
    &[]
};

impl Excluder {
    /// Build from the configured patterns plus paths that are always skipped
    /// (`always`, e.g. the index's own data directory).
    pub fn new(patterns: &[String], always: &[&Path]) -> Excluder {
        let mut ex = Excluder {
            names: HashSet::new(),
            name_globs: Vec::new(),
            paths: Vec::new(),
            path_globs: Vec::new(),
            system: SYSTEM_FOLDERS.to_vec(),
        };
        for pattern in patterns {
            let pattern = pattern.trim();
            if pattern.is_empty() {
                continue;
            }
            let has_wildcard = pattern.contains(['*', '?']);
            let is_path = pattern.contains(['/', '\\']);
            let folded = fold(pattern);
            match (is_path, has_wildcard) {
                (false, false) => {
                    ex.names.insert(folded);
                }
                (false, true) => ex
                    .name_globs
                    .extend(regex::Regex::new(&glob_to_regex(&folded))),
                (true, false) => ex
                    .paths
                    .push(strip_trailing_separator(&native_separators(&folded))),
                (true, true) => {
                    ex.path_globs
                        .extend(regex::Regex::new(&glob_to_regex(&native_separators(
                            &folded,
                        ))))
                }
            }
        }
        for path in always {
            if let Some(text) = path.to_str() {
                ex.paths.push(strip_trailing_separator(&fold(text)));
            }
        }
        ex
    }

    /// Should the entry `name` inside `dir` be skipped?
    pub fn is_excluded(&self, dir: &str, name: &str) -> bool {
        let folded_name = fold(name);
        if self.names.contains(&folded_name)
            || self.name_globs.iter().any(|g| g.is_match(&folded_name))
        {
            return true;
        }
        if !self.system.is_empty() {
            let parent = dir.strip_suffix(MAIN_SEPARATOR).unwrap_or(dir);
            let is_system = self.system.iter().any(|folder| {
                folder
                    .rsplit_once(MAIN_SEPARATOR)
                    .is_some_and(|(above, last)| above == parent && last == name)
            });
            if is_system {
                return true;
            }
        }
        if self.paths.is_empty() && self.path_globs.is_empty() {
            return false;
        }
        let mut path = fold(dir);
        if !path.ends_with(MAIN_SEPARATOR) {
            path.push(MAIN_SEPARATOR);
        }
        path.push_str(&folded_name);
        self.paths.iter().any(|p| path_is_within(&path, p))
            || self.path_globs.iter().any(|g| g.is_match(&path))
    }

    /// Should a full path be skipped (checking every component)?
    pub fn is_path_excluded(&self, path: &str, root: &str) -> bool {
        if !path_is_within(path, root) {
            return true;
        }
        let mut dir = root.to_string();
        let rest = &path[root.len()..];
        for component in rest.split(MAIN_SEPARATOR).filter(|c| !c.is_empty()) {
            if self.is_excluded(&dir, component) {
                return true;
            }
            if !dir.ends_with(MAIN_SEPARATOR) {
                dir.push(MAIN_SEPARATOR);
            }
            dir.push_str(component);
        }
        false
    }
}

fn native_separators(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c == '/' || c == '\\' {
                MAIN_SEPARATOR
            } else {
                c
            }
        })
        .collect()
}

fn strip_trailing_separator(s: &str) -> String {
    let mut s = s.to_string();
    while s.len() > 1 && s.ends_with(MAIN_SEPARATOR) {
        s.pop();
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sep(s: &str) -> String {
        s.replace('/', std::path::MAIN_SEPARATOR_STR)
    }

    #[test]
    fn round_trip_and_defaults() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("sub").join("config.json");
        assert_eq!(Config::load(&path), Config::default());
        let config = Config {
            roots: vec![sep("/a/b"), sep("/c")],
            index_hidden: true,
            content_threads: 3,
            ..Default::default()
        };
        config.save(&path).unwrap();
        assert_eq!(Config::load(&path), config);

        // Unknown and missing fields are tolerated.
        std::fs::write(&path, r#"{"roots": [], "future_option": 1}"#).unwrap();
        assert_eq!(Config::load(&path), Config::default());

        // A broken file falls back to defaults and is kept aside.
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(Config::load(&path), Config::default());
        assert!(path.with_extension("json.bad").exists());
    }

    #[test]
    fn normalize_drops_nested_and_duplicate_roots() {
        let mut config = Config {
            roots: vec![
                sep("/data/docs"),
                sep("/data"),
                sep("/data"),
                sep("/database"),
                sep("/other"),
            ],
            exclude: vec!["  x  ".into(), "".into()],
            ..Default::default()
        };
        config.normalize();
        assert_eq!(
            config.roots,
            [sep("/data"), sep("/database"), sep("/other")]
        );
        assert_eq!(config.exclude, ["x"]);
    }

    #[test]
    fn within() {
        assert!(path_is_within(&sep("/a/b"), &sep("/a")));
        assert!(path_is_within(&sep("/a"), &sep("/a")));
        assert!(!path_is_within(&sep("/ab"), &sep("/a")));
        assert!(!path_is_within(&sep("/a"), &sep("/a/b")));
        assert!(path_is_within(&sep("/a"), std::path::MAIN_SEPARATOR_STR));
    }

    #[test]
    fn normalize_root_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("Some Folder");
        std::fs::create_dir(&dir).unwrap();
        let with_slash = format!("{}{}", dir.display(), MAIN_SEPARATOR);
        let normalized = normalize_root(&with_slash).unwrap();
        assert!(normalized.ends_with("Some Folder"));
        assert!(Path::new(&normalized).is_absolute());
        assert!(normalize_root(&dir.join("missing").to_string_lossy()).is_err());
        let file = dir.join("f.txt");
        std::fs::write(&file, "x").unwrap();
        assert!(normalize_root(&file.to_string_lossy()).is_err());
        assert!(normalize_root("  ").is_err());
    }

    #[test]
    fn exclusion_rules() {
        let data = PathBuf::from(sep("/home/me/.local/share/anything"));
        let ex = Excluder::new(
            &[
                "node_modules".into(),
                "*.bak".into(),
                "~$*".into(),
                sep("/home/me/tmp"),
                sep("/home/me/Videos/*.mkv"),
            ],
            &[&data],
        );
        let home = sep("/home/me");
        assert!(ex.is_excluded(&home, "node_modules"));
        assert!(ex.is_excluded(&home, "Node_Modules"));
        assert!(!ex.is_excluded(&home, "node_modules2"));
        assert!(ex.is_excluded(&home, "old.BAK"));
        assert!(ex.is_excluded(&home, "~$report.docx"));
        assert!(ex.is_excluded(&home, "tmp"));
        assert!(!ex.is_excluded(&home, "tmp2"));
        assert!(!ex.is_excluded(&sep("/home/other"), "tmp"));
        assert!(ex.is_excluded(&sep("/home/me/tmp"), "anything-inside"));
        assert!(ex.is_excluded(&sep("/home/me/Videos"), "film.mkv"));
        assert!(!ex.is_excluded(&sep("/home/me/Videos"), "film.mp4"));
        assert!(ex.is_excluded(&sep("/home/me/.local/share"), "anything"));

        assert!(ex.is_path_excluded(&sep("/home/me/src/node_modules/x/y.js"), &home));
        assert!(!ex.is_path_excluded(&sep("/home/me/src/x/y.js"), &home));
        assert!(ex.is_path_excluded(&sep("/elsewhere/file"), &home));
    }

    #[test]
    fn system_folders_are_not_gone_into_from_above() {
        let ex = Excluder::new(&[], &[]);
        if cfg!(target_os = "linux") {
            assert!(ex.is_excluded("/", "proc"));
            assert!(ex.is_excluded("/", "run"));
            assert!(!ex.is_excluded("/", "home"));
            assert!(!ex.is_excluded("/home", "run"));
            // A drive that is mounted inside one of them can be indexed.
            assert!(!ex.is_excluded("/run/media/me", "USB"));
            assert!(!ex.is_excluded("/run/media/me/USB", "notes.txt"));
            assert!(!ex.is_path_excluded("/run/media/me/USB/a/notes.txt", "/run/media/me/USB"));
            assert!(ex.is_path_excluded("/proc/1/status", "/"));
        }
        if cfg!(target_os = "macos") {
            assert!(ex.is_excluded("/", "dev"));
            assert!(ex.is_excluded("/System", "Volumes"));
            assert!(!ex.is_excluded("/", "System"));
            assert!(!ex.is_excluded("/", "Volumes"));
            assert!(!ex.is_excluded("/Users/me", "Volumes"));
            assert!(ex.is_path_excluded("/System/Volumes/Data/Users/me/a.txt", "/"));
            assert!(!ex.is_path_excluded("/Users/me/a.txt", "/"));
            assert!(!ex.is_path_excluded("/Volumes/Backup/a.txt", "/"));
        }
        if cfg!(windows) {
            assert!(!ex.is_excluded(r"C:\", "dev"));
        }
    }

    #[test]
    fn the_index_has_a_folder_of_its_own() {
        // Settings and index must never share a folder: "the index can
        // always be deleted".
        if let Some(dirs) = directories::ProjectDirs::from("", "", "Anything") {
            let data = default_data_dir(&dirs);
            assert_ne!(data, dirs.config_dir());
            if cfg!(target_os = "macos") {
                assert!(data.ends_with("Library/Application Support/Anything/data"));
                assert!(dirs
                    .config_dir()
                    .ends_with("Library/Application Support/Anything"));
            }
        }
    }

    #[test]
    fn default_paths_are_overridable() {
        let paths = DataPaths::in_dir(Path::new("portable"));
        assert_eq!(
            paths.table_file(),
            Path::new("portable").join("data").join("files.bin")
        );
        assert_eq!(
            paths.content_dir(),
            Path::new("portable").join("data").join("content")
        );
    }
}
