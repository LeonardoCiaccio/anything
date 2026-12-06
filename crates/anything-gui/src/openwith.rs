//! "Open with": the programs a file can be opened with, besides the one
//! that opens it anyway.
//!
//! Every system keeps this knowledge somewhere else.
//!
//! * **Linux.** The shared MIME database says what kind of file a name
//!   stands for (`mime/globs2`) and which kinds are special cases of which
//!   (`mime/subclasses`: a Python script is also plain text). Which
//!   programs open a kind is in the `mimeinfo.cache` next to the desktop
//!   entries, and what the user prefers, added or took away in the
//!   `mimeapps.list` files. All of it is read here, as the desktop's own
//!   "Open with" does, and the programs are offered in a menu.
//! * **macOS.** The system is asked (`NSWorkspace`), and the applications
//!   are offered in a menu.
//! * **Windows.** There the system has a dialog for exactly this, with a
//!   list that it keeps itself: the menu has one entry that brings it up.
//!
//! Like everything that may wait for a disk or another program, these
//! functions are called from a background thread.

/// A program that a file can be opened with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    /// What the user knows it by.
    pub name: String,
    /// What it is started by: the file of its desktop entry on Linux, the
    /// application itself on a Mac.
    pub start: String,
}

/// Does this system give a list of programs ([`programs_for`])? Where it
/// does not, it has a dialog of its own ([`choose_program`]).
pub const LISTS_PROGRAMS: bool = cfg!(not(windows));

/// At most this many programs are offered for a file.
#[cfg_attr(windows, allow(dead_code))]
const MAX_PROGRAMS: usize = 16;

/// What can be worked out from the files of the MIME database and of the
/// desktop entries without reading them: testable anywhere.
#[cfg_attr(
    not(all(unix, not(target_os = "macos"))),
    allow(dead_code, unused_imports)
)]
mod kinds {
    use std::collections::HashMap;

    /// What file names say about the kind of a file (`mime/globs2`).
    #[derive(Debug, Default)]
    pub struct Globs {
        /// Endings in small letters, without the `*`: `.tar.gz`.
        endings: Vec<Rule>,
        /// Whole names, in small letters: `makefile`.
        names: HashMap<String, Rule>,
    }

    #[derive(Debug, Clone)]
    struct Rule {
        pattern: String,
        kind: String,
        weight: u32,
        /// Upper and lower case matter (`*.C` is C++, `*.c` is C).
        exact: Option<String>,
    }

    impl Globs {
        /// Add the rules of one `globs2` file. Rules of files read before
        /// stay in force: the user's own database is read first.
        pub fn add(&mut self, text: &str) {
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                // weight:kind:pattern[:flags]
                let mut fields = line.splitn(4, ':');
                let (Some(weight), Some(kind), Some(pattern)) =
                    (fields.next(), fields.next(), fields.next())
                else {
                    continue;
                };
                let Ok(weight) = weight.parse::<u32>() else {
                    continue;
                };
                let case_matters = fields
                    .next()
                    .is_some_and(|flags| flags.split(',').any(|flag| flag == "cs"));
                let (pattern, is_ending) = match pattern.strip_prefix('*') {
                    Some(ending) => (ending, true),
                    None => (pattern, false),
                };
                // Anything more than an ending or a whole name (`*.so.[0-9]*`)
                // is rare and is left to the program that opens the file.
                if pattern.is_empty() || pattern.contains(['*', '?', '[']) {
                    continue;
                }
                let rule = Rule {
                    pattern: pattern.to_lowercase(),
                    kind: kind.to_string(),
                    weight,
                    exact: case_matters.then(|| pattern.to_string()),
                };
                if is_ending {
                    self.endings.push(rule);
                } else {
                    self.names.entry(rule.pattern.clone()).or_insert(rule);
                }
            }
        }

        /// The kind of the file called `name`: by the rule of the greatest
        /// weight, and among those by the longest pattern, as the
        /// specification of the database says.
        pub fn kind_of(&self, name: &str) -> Option<&str> {
            let lower = name.to_lowercase();
            let fits = |rule: &Rule, text: &str, lower: &str, ending: bool| match &rule.exact {
                Some(exact) if ending => text.ends_with(exact.as_str()),
                Some(exact) => text == exact,
                None if ending => lower.ends_with(&rule.pattern),
                None => lower == rule.pattern,
            };
            let mut best: Option<&Rule> = None;
            let candidates = self
                .names
                .get(&lower)
                .filter(|rule| fits(rule, name, &lower, false))
                .into_iter()
                .chain(
                    self.endings
                        .iter()
                        // A name that is nothing but the ending (`.bashrc`
                        // for `*.bashrc`) counts, as it does for the
                        // desktops.
                        .filter(|rule| fits(rule, name, &lower, true)),
                );
            for rule in candidates {
                let better = best.is_none_or(|best| {
                    (rule.weight, rule.pattern.len()) > (best.weight, best.pattern.len())
                });
                if better {
                    best = Some(rule);
                }
            }
            best.map(|rule| rule.kind.as_str())
        }
    }

    /// Which kinds are special cases of which (`mime/subclasses`).
    #[derive(Debug, Default)]
    pub struct Parents(HashMap<String, Vec<String>>);

    impl Parents {
        pub fn add(&mut self, text: &str) {
            for line in text.lines() {
                let mut words = line.split_whitespace();
                if let (Some(kind), Some(parent)) = (words.next(), words.next()) {
                    let parents = self.0.entry(kind.to_string()).or_default();
                    if !parents.iter().any(|known| known == parent) {
                        parents.push(parent.to_string());
                    }
                }
            }
        }

        /// `kind` and what it is a special case of, the nearest first.
        pub fn line_of(&self, kind: &str) -> Vec<String> {
            let mut line = vec![kind.to_string()];
            let mut at = 0;
            // A database that goes in circles is not followed for ever.
            while at < line.len() && line.len() < 16 {
                for parent in self.0.get(&line[at]).into_iter().flatten() {
                    if !line.contains(parent) {
                        line.push(parent.clone());
                    }
                }
                at += 1;
            }
            // Every text is plain text, whether the database says so or not.
            if kind.starts_with("text/") && !line.iter().any(|kind| kind == "text/plain") {
                line.push("text/plain".to_string());
            }
            line
        }
    }

    /// The programs for kinds of files, as one file lists them.
    #[derive(Debug, Default, PartialEq)]
    pub struct Lists {
        /// What the user chose to open a kind with.
        pub chosen: HashMap<String, Vec<String>>,
        /// What opens a kind besides: added by the user (`mimeapps.list`),
        /// or said by the programs themselves (`mimeinfo.cache`).
        pub able: HashMap<String, Vec<String>>,
        /// What the user does not want offered for a kind.
        pub removed: HashMap<String, Vec<String>>,
    }

    impl Lists {
        /// Read a `mimeapps.list` or a `mimeinfo.cache`: groups of
        /// `kind=first.desktop;second.desktop;`.
        pub fn parse(text: &str) -> Lists {
            let mut lists = Lists::default();
            let mut group: Option<&mut HashMap<String, Vec<String>>> = None;
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                if line.starts_with('[') {
                    group = match line {
                        "[Default Applications]" => Some(&mut lists.chosen),
                        "[Added Associations]" | "[MIME Cache]" => Some(&mut lists.able),
                        "[Removed Associations]" => Some(&mut lists.removed),
                        _ => None,
                    };
                    continue;
                }
                let (Some(group), Some((kind, programs))) = (group.as_mut(), line.split_once('='))
                else {
                    continue;
                };
                let known = group.entry(kind.trim().to_string()).or_default();
                for id in programs.split(';').map(str::trim) {
                    if !id.is_empty() && !known.iter().any(|have| have == id) {
                        known.push(id.to_string());
                    }
                }
            }
            lists
        }
    }

    /// The identifiers of the desktop entries that open a file of `kind`,
    /// the most fitting first: for the kind itself and then for what it is
    /// a special case of, each time what the user chose, then what else is
    /// able. `lists` are in the order in which they count: the user's
    /// before the system's. A program that a list takes away is not offered
    /// from that list or a later one.
    pub fn programs(kind: &str, parents: &Parents, lists: &[Lists]) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        for kind in parents.line_of(kind) {
            let mut removed: Vec<&String> = Vec::new();
            let mut able: Vec<&String> = Vec::new();
            let mut chosen: Vec<&String> = Vec::new();
            for list in lists {
                removed.extend(list.removed.get(&kind).into_iter().flatten());
                let allowed = |id: &&String| !removed.contains(id);
                chosen.extend(list.chosen.get(&kind).into_iter().flatten().filter(allowed));
                able.extend(list.able.get(&kind).into_iter().flatten().filter(allowed));
            }
            for id in chosen.into_iter().chain(able) {
                if !found.contains(id) {
                    found.push(id.clone());
                }
            }
        }
        found
    }

    /// Is `key` set to `true` in the `[Desktop Entry]` group?
    pub fn is_set(entry: &str, key: &str) -> bool {
        let mut inside = false;
        for line in entry.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                if inside {
                    break;
                }
                inside = line == "[Desktop Entry]";
            } else if inside {
                if let Some((name, value)) = line.split_once('=') {
                    if name.trim_end() == key {
                        return value.trim() == "true";
                    }
                }
            }
        }
        false
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const GLOBS: &str = "\
# This file was automatically generated
50:application/pdf:*.pdf
50:text/x-python:*.py
50:text/x-csrc:*.c:cs
50:text/x-c++src:*.C:cs
50:application/gzip:*.gz
50:application/x-compressed-tar:*.tar.gz
50:text/x-makefile:makefile
50:text/x-makefile:Makefile
60:text/x-readme:README*
50:application/x-sharedlib:*.so.[0-9]*
10:text/plain:*.doc
50:application/msword:*.doc
40:application/x-shellscript:*.bashrc
nonsense
x:text/plain:*.txt
50:text/plain:*.txt
";

        fn globs() -> Globs {
            let mut globs = Globs::default();
            globs.add(GLOBS);
            globs
        }

        #[test]
        fn names_tell_the_kind() {
            let globs = globs();
            assert_eq!(globs.kind_of("Report.PDF"), Some("application/pdf"));
            assert_eq!(globs.kind_of("a.b.py"), Some("text/x-python"));
            // The longest ending counts.
            assert_eq!(
                globs.kind_of("backup.tar.gz"),
                Some("application/x-compressed-tar")
            );
            assert_eq!(globs.kind_of("notes.gz"), Some("application/gzip"));
            // The greater weight counts.
            assert_eq!(globs.kind_of("letter.doc"), Some("application/msword"));
            // Whole names.
            assert_eq!(globs.kind_of("Makefile"), Some("text/x-makefile"));
            assert_eq!(globs.kind_of("MAKEFILE"), Some("text/x-makefile"));
            assert_eq!(globs.kind_of("makefile.txt"), Some("text/plain"));
            // Where upper and lower case matter.
            assert_eq!(globs.kind_of("main.c"), Some("text/x-csrc"));
            assert_eq!(globs.kind_of("main.C"), Some("text/x-c++src"));
            assert_eq!(globs.kind_of(".bashrc"), Some("application/x-shellscript"));
            // What is not known, and what is not understood.
            assert_eq!(globs.kind_of("photo.xyz"), None);
            assert_eq!(globs.kind_of("README.first"), None);
            assert_eq!(globs.kind_of("libz.so.1"), None);
            assert_eq!(globs.kind_of(""), None);
        }

        #[test]
        fn the_database_read_first_wins_for_a_whole_name() {
            let mut globs = Globs::default();
            globs.add("50:text/x-mine:notes\n50:text/x-mine:*.mine\n");
            globs.add("50:text/x-theirs:notes\n80:text/x-theirs:*.mine\n");
            assert_eq!(globs.kind_of("notes"), Some("text/x-mine"));
            // Among endings the weight decides, wherever the rule is from.
            assert_eq!(globs.kind_of("a.mine"), Some("text/x-theirs"));
        }

        #[test]
        fn kinds_have_parents() {
            let mut parents = Parents::default();
            parents.add(
                "text/x-python application/x-executable\n\
                 text/x-python text/plain\n\
                 application/x-executable application/octet-stream\n\
                 application/a application/b\n\
                 application/b application/a\n\
                 odd\n",
            );
            assert_eq!(
                parents.line_of("text/x-python"),
                [
                    "text/x-python",
                    "application/x-executable",
                    "text/plain",
                    "application/octet-stream"
                ]
            );
            assert_eq!(
                parents.line_of("text/x-rust"),
                ["text/x-rust", "text/plain"]
            );
            assert_eq!(parents.line_of("text/plain"), ["text/plain"]);
            assert_eq!(parents.line_of("image/png"), ["image/png"]);
            // In circles.
            assert_eq!(
                parents.line_of("application/a"),
                ["application/a", "application/b"]
            );
        }

        const MINE: &str = "\
[Default Applications]
application/pdf=okular.desktop;
text/plain=kate.desktop

[Added Associations]
application/pdf=gimp.desktop;okular.desktop;
text/x-python=pycharm.desktop;

[Removed Associations]
application/pdf=firefox.desktop;
text/plain=emacs.desktop;

[Something Else]
application/pdf=other.desktop;
";

        const SYSTEM: &str = "\
[MIME Cache]
application/pdf=evince.desktop;firefox.desktop;okular.desktop;
text/plain=gedit.desktop;emacs.desktop;kate.desktop;
text/x-python=idle.desktop;
";

        #[test]
        fn lists_are_read() {
            let mine = Lists::parse(MINE);
            assert_eq!(mine.chosen["application/pdf"], ["okular.desktop"]);
            assert_eq!(mine.chosen["text/plain"], ["kate.desktop"]);
            assert_eq!(
                mine.able["application/pdf"],
                ["gimp.desktop", "okular.desktop"]
            );
            assert_eq!(mine.removed["application/pdf"], ["firefox.desktop"]);
            assert_eq!(mine.chosen.len(), 2);
            let system = Lists::parse(SYSTEM);
            assert!(system.chosen.is_empty() && system.removed.is_empty());
            assert_eq!(system.able["text/x-python"], ["idle.desktop"]);
            assert_eq!(
                Lists::parse("application/pdf=a.desktop\n"),
                Lists::default()
            );
        }

        #[test]
        fn programs_are_offered_in_the_order_of_their_fit() {
            let lists = [Lists::parse(MINE), Lists::parse(SYSTEM)];
            let mut parents = Parents::default();
            parents.add("text/x-python text/plain\n");
            // What was chosen, what was added, what is able; what was taken
            // away is not offered.
            assert_eq!(
                programs("application/pdf", &parents, &lists),
                ["okular.desktop", "gimp.desktop", "evince.desktop"]
            );
            // The programs for the kind before those for what it is a
            // special case of.
            assert_eq!(
                programs("text/x-python", &parents, &lists),
                [
                    "pycharm.desktop",
                    "idle.desktop",
                    "kate.desktop",
                    "gedit.desktop"
                ]
            );
            assert_eq!(
                programs("image/png", &parents, &lists),
                Vec::<String>::new()
            );
            // The system's list alone: nothing is taken away.
            assert_eq!(
                programs("text/plain", &parents, &lists[1..]),
                ["gedit.desktop", "emacs.desktop", "kate.desktop"]
            );
            // What a later list takes away does not undo an earlier one.
            let reversed = [Lists::parse(SYSTEM), Lists::parse(MINE)];
            assert!(programs("application/pdf", &parents, &reversed)
                .contains(&"firefox.desktop".to_string()));
        }

        #[test]
        fn settings_of_a_desktop_entry() {
            let entry = "\
[Desktop Entry]
Name=Vim
Terminal=true
NoDisplay = true
Hidden=false

[Desktop Action new]
Hidden=true
";
            assert!(is_set(entry, "Terminal"));
            assert!(is_set(entry, "NoDisplay"));
            assert!(!is_set(entry, "Hidden"));
            assert!(!is_set(entry, "DBusActivatable"));
            assert!(!is_set("Terminal=true\n", "Terminal"));
        }
    }
}

/// The programs that open the file at `path`, the most fitting first.
/// Empty when none is known.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn programs_for(path: &str) -> Vec<Program> {
    linux::programs_for(
        std::path::Path::new(path),
        &linux::Folders::of_this_session(),
    )
}

/// Open `path` with `program`.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn open_with(program: &Program, path: &str) -> Result<(), String> {
    if !std::path::Path::new(path).exists() {
        return Err(format!("{path} no longer exists"));
    }
    linux::open_with(program, path).map_err(|reason| {
        log::warn!("cannot open {path} with {}: {reason}", program.start);
        format!("Cannot open {path} with {}", program.name)
    })
}

#[cfg(all(unix, not(target_os = "macos")))]
mod linux {
    use std::io::Read;
    use std::path::{Path, PathBuf};

    use super::kinds::{self, Globs, Lists, Parents};
    use super::{Program, MAX_PROGRAMS};
    use crate::openpage::{entry, linux as desktop};

    /// None of these files is anywhere near this long.
    const MAX_BYTES: u64 = 8 << 20;

    fn read(file: &Path) -> Option<String> {
        let mut text = String::new();
        std::fs::File::open(file)
            .ok()?
            .take(MAX_BYTES)
            .read_to_string(&mut text)
            .ok()?;
        Some(text)
    }

    /// Where the desktop keeps what is read here; in each list the user's
    /// own folders come first.
    pub struct Folders {
        /// With the MIME database in `mime`.
        pub data: Vec<PathBuf>,
        /// With desktop entries and the lists of what they open.
        pub applications: Vec<PathBuf>,
        /// With settings: `mimeapps.list`.
        pub config: Vec<PathBuf>,
    }

    impl Folders {
        pub fn of_this_session() -> Folders {
            Folders {
                data: desktop::data_folders(),
                applications: desktop::application_folders(),
                config: config_folders(),
            }
        }
    }

    /// The folders with settings, the user's own first.
    fn config_folders() -> Vec<PathBuf> {
        let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        let mut folders: Vec<PathBuf> = Vec::new();
        match (set("XDG_CONFIG_HOME"), set("HOME")) {
            (Some(own), _) => folders.push(own.into()),
            (None, Some(home)) => folders.push(PathBuf::from(home).join(".config")),
            (None, None) => {}
        }
        match set("XDG_CONFIG_DIRS") {
            Some(shared) => folders.extend(std::env::split_paths(&shared)),
            None => folders.push("/etc/xdg".into()),
        }
        folders.retain(|folder| folder.is_absolute());
        folders
    }

    /// The kind of the file at `path`, as its name tells it.
    fn kind_of(path: &Path, data: &[PathBuf]) -> Option<String> {
        if path.is_dir() {
            return Some("inode/directory".to_string());
        }
        let name = path.file_name()?.to_str()?;
        let mut globs = Globs::default();
        for folder in data {
            if let Some(text) = read(&folder.join("mime/globs2")) {
                globs.add(&text);
            }
        }
        globs.kind_of(name).map(str::to_string)
    }

    pub fn programs_for(path: &Path, folders: &Folders) -> Vec<Program> {
        let Some(kind) = kind_of(path, &folders.data) else {
            return Vec::new();
        };
        let mut parents = Parents::default();
        for folder in &folders.data {
            if let Some(text) = read(&folder.join("mime/subclasses")) {
                parents.add(&text);
            }
        }
        let applications = &folders.applications;
        // In the order in which they count: settings before applications,
        // the user's before the system's.
        let lists: Vec<Lists> =
            folders
                .config
                .iter()
                .map(|folder| folder.join("mimeapps.list"))
                .chain(applications.iter().flat_map(|folder| {
                    [folder.join("mimeapps.list"), folder.join("mimeinfo.cache")]
                }))
                .filter_map(|file| read(&file))
                .map(|text| Lists::parse(&text))
                .collect();
        let mut programs: Vec<Program> = Vec::new();
        for id in kinds::programs(&kind, &parents, &lists) {
            if programs.len() >= MAX_PROGRAMS {
                break;
            }
            let Some((file, text)) = find_entry(&id, applications) else {
                continue;
            };
            // Deleted by the user, or in need of a terminal to run in.
            if kinds::is_set(&text, "Hidden") || kinds::is_set(&text, "Terminal") {
                continue;
            }
            let Some(entry) = entry::parse(&text, &file.to_string_lossy()) else {
                continue;
            };
            let name = if entry.name.is_empty() {
                id.trim_end_matches(".desktop").to_string()
            } else {
                entry.name
            };
            // The same program under two identifiers is offered once.
            if !programs.iter().any(|known| known.name == name) {
                programs.push(Program {
                    name,
                    start: entry.file,
                });
            }
        }
        programs
    }

    /// The desktop entry with this identifier: where it is, and what it says.
    fn find_entry(id: &str, applications: &[PathBuf]) -> Option<(PathBuf, String)> {
        if !id.ends_with(".desktop") || id.contains('/') {
            return None;
        }
        applications
            .iter()
            .flat_map(|folder| {
                entry::places(id)
                    .into_iter()
                    .map(|place| folder.join(place))
            })
            .find_map(|file| read(&file).map(|text| (file, text)))
    }

    pub fn open_with(program: &Program, path: &str) -> Result<(), String> {
        let text = read(Path::new(&program.start)).ok_or("its desktop entry cannot be read")?;
        let entry =
            entry::parse(&text, &program.start).ok_or("its desktop entry names no command")?;
        let command =
            entry::open_command(&entry, path).ok_or("its command line is not understood")?;
        desktop::start(&command)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// The answers depend on what is installed; what they must be is
        /// well-formed.
        #[test]
        fn this_computer_can_be_asked() {
            let tmp = tempfile::tempdir().unwrap();
            let file = tmp.path().join("notes.txt");
            std::fs::write(&file, "text").unwrap();
            let folders = Folders::of_this_session();
            for path in [file.as_path(), tmp.path()] {
                let programs = programs_for(path, &folders);
                eprintln!("{} opens with {programs:?}", path.display());
                assert!(programs.len() <= MAX_PROGRAMS);
                for program in &programs {
                    assert!(!program.name.is_empty());
                    assert!(Path::new(&program.start).is_file());
                }
            }
            assert!(programs_for(&tmp.path().join("no such kind.zzzzz"), &folders).is_empty());
        }

        /// A desktop of its own making: one program for text, found through
        /// the same files that a real desktop has.
        #[test]
        fn programs_are_found_through_the_files_of_the_desktop() {
            let tmp = tempfile::tempdir().unwrap();
            let data = tmp.path().join("share");
            std::fs::create_dir_all(data.join("mime")).unwrap();
            std::fs::create_dir_all(data.join("applications")).unwrap();
            std::fs::write(
                data.join("mime/globs2"),
                "50:text/x-anything-test:*.anytest\n",
            )
            .unwrap();
            std::fs::write(
                data.join("mime/subclasses"),
                "text/x-anything-test text/plain\n",
            )
            .unwrap();
            std::fs::write(
                data.join("applications/mimeinfo.cache"),
                "[MIME Cache]\ntext/plain=reader.desktop;inaterminal.desktop;gone.desktop;\n\
                 text/x-anything-test=special.desktop;\n",
            )
            .unwrap();
            let seen = tmp.path().join("seen");
            let script = tmp.path().join("reader.sh");
            std::fs::write(
                &script,
                format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", seen.display()),
            )
            .unwrap();
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            std::fs::write(
                data.join("applications/reader.desktop"),
                format!(
                    "[Desktop Entry]\nType=Application\nName=Reader of Tests\nExec='{}' --read %f\n",
                    script.display()
                ),
            )
            .unwrap();
            std::fs::write(
                data.join("applications/special.desktop"),
                "[Desktop Entry]\nName=Special\nExec=special %U\n",
            )
            .unwrap();
            std::fs::write(
                data.join("applications/inaterminal.desktop"),
                "[Desktop Entry]\nName=Vi\nExec=vi %F\nTerminal=true\n",
            )
            .unwrap();
            let file = tmp.path().join("a file.anytest");
            std::fs::write(&file, "text").unwrap();

            let folders = Folders {
                data: vec![data.clone()],
                applications: vec![data.join("applications")],
                config: vec![tmp.path().join("config")],
            };
            let programs = programs_for(&file, &folders);
            let names: Vec<&str> = programs.iter().map(|p| p.name.as_str()).collect();
            assert_eq!(names, ["Special", "Reader of Tests"]);

            // What the user took away is not offered.
            std::fs::create_dir_all(tmp.path().join("config")).unwrap();
            std::fs::write(
                tmp.path().join("config/mimeapps.list"),
                "[Removed Associations]\ntext/x-anything-test=special.desktop;\n",
            )
            .unwrap();
            let programs = programs_for(&file, &folders);
            assert_eq!(programs.len(), 1);
            assert_eq!(programs[0].name, "Reader of Tests");

            // And it is started with the file.
            open_with(&programs[0], file.to_str().unwrap()).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !seen.exists() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            // Written in one go by the shell, but perhaps not yet in full.
            std::thread::sleep(std::time::Duration::from_millis(100));
            assert_eq!(
                std::fs::read_to_string(&seen).unwrap(),
                format!("--read\n{}\n", file.display())
            );
        }
    }
}

/// The applications that open the file at `path`, the one that opens it
/// anyway first. Empty when none is known.
#[cfg(target_os = "macos")]
pub fn programs_for(path: &str) -> Vec<Program> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSString, NSURL};

    let file = NSURL::fileURLWithPath(&NSString::from_str(path));
    let workspace = NSWorkspace::sharedWorkspace();
    let mut places: Vec<String> = Vec::new();
    let mut add = |application: &NSURL| {
        if let Some(place) = application.path() {
            let place = place.to_string();
            if !places.contains(&place) {
                places.push(place);
            }
        }
    };
    if let Some(usual) = workspace.URLForApplicationToOpenURL(&file) {
        add(&usual);
    }
    // The list of all of them can be asked for from macOS 12 on. Before
    // that, the one that opens the file anyway is all that is offered.
    if objc2::available!(macos = 12.0) {
        for application in workspace.URLsForApplicationsToOpenURL(&file).iter() {
            add(&application);
        }
    }
    places
        .into_iter()
        .take(MAX_PROGRAMS)
        .map(|place| Program {
            name: application_name(&place),
            start: place,
        })
        .collect()
}

/// `Preview` for `/System/Applications/Preview.app`.
#[cfg(any(target_os = "macos", test))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn application_name(place: &str) -> String {
    let last = place
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(place);
    last.strip_suffix(".app").unwrap_or(last).to_string()
}

/// Open `path` with `program`.
#[cfg(target_os = "macos")]
pub fn open_with(program: &Program, path: &str) -> Result<(), String> {
    if !std::path::Path::new(path).exists() {
        return Err(format!("{path} no longer exists"));
    }
    let status = std::process::Command::new("open")
        .arg("-a")
        .arg(&program.start)
        .arg(path)
        .stdin(std::process::Stdio::null())
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        log::warn!("open -a {} {path}: {status}", program.start);
        Err(format!("Cannot open {path} with {}", program.name))
    }
}

/// Windows has no list to offer here: see [`choose_program`].
#[cfg(windows)]
pub fn programs_for(_path: &str) -> Vec<Program> {
    Vec::new()
}

#[cfg(windows)]
pub fn open_with(program: &Program, path: &str) -> Result<(), String> {
    Err(format!("Cannot open {path} with {}", program.name))
}

/// Bring up the dialog of Windows that asks which program to open `path`
/// with.
#[cfg(windows)]
pub fn choose_program(path: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;

    if !std::path::Path::new(path).exists() {
        return Err(format!("{path} no longer exists"));
    }
    // The dialog is a function of the shell that takes the rest of the
    // command line as the path, spaces and all: it must not be quoted.
    std::process::Command::new("rundll32.exe")
        .raw_arg(format!("shell32.dll,OpenAs_RunDLL {path}"))
        .spawn()
        .map(|_| ())
        .map_err(|e| {
            log::warn!("cannot ask which program to open {path} with: {e}");
            format!("Cannot ask Windows which program to open {path} with")
        })
}

/// Only Windows has a dialog for this.
#[cfg(not(windows))]
pub fn choose_program(path: &str) -> Result<(), String> {
    Err(format!("Cannot ask which program to open {path} with"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applications_are_called_by_their_names() {
        assert_eq!(
            application_name("/System/Applications/Preview.app"),
            "Preview"
        );
        assert_eq!(
            application_name("/Applications/Adobe Acrobat.app/"),
            "Adobe Acrobat"
        );
        assert_eq!(application_name("/usr/bin/vim"), "vim");
        assert_eq!(application_name(""), "");
    }

    /// The system can be asked, whatever it answers.
    #[cfg(target_os = "macos")]
    #[test]
    fn this_mac_can_be_asked() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("notes.txt");
        std::fs::write(&file, "text").unwrap();
        let programs = programs_for(file.to_str().unwrap());
        eprintln!("a text file opens with {programs:?}");
        // Every Mac has TextEdit.
        assert!(programs.iter().any(|program| program.name == "TextEdit"));
        for program in &programs {
            assert!(std::path::Path::new(&program.start).exists());
        }
        assert!(programs.len() <= MAX_PROGRAMS);
    }
}
