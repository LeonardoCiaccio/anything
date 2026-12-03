//! Starting Anything when the user signs in.
//!
//! The system's own list of start-up programs is the only record: the Run
//! key of the registry on Windows, an autostart entry on Linux. Whatever the
//! user changes there (in Task Manager, in their desktop's settings) is what
//! the settings window shows.

use std::path::{Path, PathBuf};

/// The argument that starts the program without showing its window.
pub const BACKGROUND_FLAG: &str = "--background";

/// This program, as the system is to start it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    exe: PathBuf,
    /// Arguments that select this program's index, if it is not the
    /// default one (`--data-dir …`).
    args: Vec<String>,
}

impl Program {
    /// The running program. `args` are the arguments it needs to find its
    /// index again.
    pub fn current(args: Vec<String>) -> Option<Program> {
        // Inside an AppImage the executable is in a mount that is gone
        // after the program ends; the image itself is what to start.
        let exe = std::env::var_os("APPIMAGE")
            .map(PathBuf::from)
            .filter(|image| image.is_absolute() && image.is_file())
            .or_else(|| std::env::current_exe().ok())?;
        Some(Program { exe, args })
    }

    /// The arguments with which this program finds its index again.
    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// Is the program started when the user signs in?
    pub fn starts_at_login(&self) -> bool {
        platform::command()
            .map(|command| names_program(&command, &self.exe))
            .unwrap_or(false)
    }

    /// Start (or stop starting) the program when the user signs in.
    pub fn start_at_login(&self, enabled: bool) -> Result<(), String> {
        if enabled {
            let mut args = self.args.clone();
            args.push(BACKGROUND_FLAG.to_string());
            platform::enable(&self.exe, &args)
        } else {
            platform::disable()
        }
    }

    /// The command line that runs this program with `flag`, for the user
    /// to paste into their desktop's settings.
    pub fn command_line(&self, flag: &str) -> String {
        let mut words = vec![self.exe.to_string_lossy().into_owned()];
        words.extend(self.args.iter().cloned());
        words.push(flag.to_string());
        words
            .iter()
            .map(|word| shell_word(word))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// `word` as one word of a command line.
fn shell_word(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_alphanumeric() || "-_./:\\=+@,".contains(c));
    if plain {
        word.to_string()
    } else if cfg!(windows) {
        // A backslash before the closing quote would hide the quote.
        let tail = word.len() - word.trim_end_matches('\\').len();
        format!("\"{word}{}\"", "\\".repeat(tail))
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

/// Does a start-up command line run the program at `exe`?
fn names_program(command: &str, exe: &Path) -> bool {
    let exe = exe.to_string_lossy();
    if cfg!(windows) {
        command.to_lowercase().contains(&exe.to_lowercase())
    } else {
        command.contains(exe.as_ref())
    }
}

#[cfg(windows)]
mod platform {
    use std::path::Path;

    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
    };

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    /// Where Task Manager and the Settings app note that the user switched
    /// a start-up program off.
    const APPROVED_KEY: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
    const VALUE: &str = "Anything";

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn failed(what: &str, code: u32) -> String {
        format!(
            "Cannot {what}: {}",
            std::io::Error::from_raw_os_error(code as i32)
        )
    }

    /// Has the user switched the entry off in Task Manager or Settings?
    fn switched_off() -> bool {
        let (key, value) = (wide(APPROVED_KEY), wide(VALUE));
        let mut state = [0u8; 16];
        let mut bytes = state.len() as u32;
        // SAFETY: the strings are NUL-terminated and `state` holds `bytes`
        // bytes.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_BINARY,
                std::ptr::null_mut(),
                state.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        // The first byte is even for "on" (2, 6) and odd for "off" (3, 7).
        status == ERROR_SUCCESS && bytes > 0 && state[0] & 1 == 1
    }

    pub fn command() -> Option<String> {
        if switched_off() {
            return None;
        }
        let (key, value) = (wide(RUN_KEY), wide(VALUE));
        let mut buffer = vec![0u16; 2048];
        let mut bytes = (buffer.len() * 2) as u32;
        // SAFETY: the strings are NUL-terminated and `buffer` holds `bytes`
        // bytes.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if status != ERROR_SUCCESS {
            return None;
        }
        let len = (bytes as usize / 2).min(buffer.len());
        let text = String::from_utf16_lossy(&buffer[..len]);
        Some(text.trim_end_matches('\0').to_string())
    }

    fn open_key(name: &str) -> Result<HKEY, String> {
        let key = wide(name);
        let mut handle: HKEY = std::ptr::null_mut();
        // SAFETY: the string is NUL-terminated; `handle` receives the key.
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                0,
                std::ptr::null(),
                0,
                KEY_SET_VALUE,
                std::ptr::null(),
                &mut handle,
                std::ptr::null_mut(),
            )
        };
        if status == ERROR_SUCCESS {
            Ok(handle)
        } else {
            Err(failed("open the list of start-up programs", status))
        }
    }

    fn delete_value(key: &str) -> Result<(), u32> {
        let value = wide(VALUE);
        let handle = open_key(key).map_err(|_| 0u32)?;
        // SAFETY: the string is NUL-terminated.
        let status = unsafe { RegDeleteValueW(handle, value.as_ptr()) };
        unsafe { RegCloseKey(handle) };
        if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(status)
        }
    }

    pub fn enable(exe: &Path, args: &[String]) -> Result<(), String> {
        let mut line = format!("\"{}\"", exe.display());
        for arg in args {
            line.push(' ');
            line.push_str(&super::shell_word(arg));
        }
        let command = wide(&line);
        let value = wide(VALUE);
        // Asking for it here overrules having switched it off elsewhere.
        let _ = delete_value(APPROVED_KEY);
        let handle = open_key(RUN_KEY)?;
        // SAFETY: `command` is valid for the given number of bytes.
        let status = unsafe {
            RegSetValueExW(
                handle,
                value.as_ptr(),
                0,
                REG_SZ,
                command.as_ptr().cast(),
                (command.len() * 2) as u32,
            )
        };
        unsafe { RegCloseKey(handle) };
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(failed("add Anything to the start-up programs", status))
        }
    }

    pub fn disable() -> Result<(), String> {
        let _ = delete_value(APPROVED_KEY);
        delete_value(RUN_KEY)
            .map_err(|status| failed("remove Anything from the start-up programs", status))
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use std::path::{Path, PathBuf};

    /// `~/.config/autostart/anything.desktop`, per the XDG autostart
    /// specification.
    fn entry_path() -> Option<PathBuf> {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .or_else(|| directories::BaseDirs::new().map(|dirs| dirs.home_dir().join(".config")))?;
        Some(config.join("autostart").join("anything.desktop"))
    }

    /// The `Exec` line of the entry, unless the entry is switched off.
    pub fn command() -> Option<String> {
        let text = std::fs::read_to_string(entry_path()?).ok()?;
        let value = |key: &str| {
            text.lines()
                .filter_map(|line| line.split_once('='))
                .find(|(name, _)| name.trim() == key)
                .map(|(_, value)| value.trim().to_string())
        };
        let off = |key: &str, off: &str| value(key).is_some_and(|v| v.eq_ignore_ascii_case(off));
        if off("Hidden", "true") || off("X-GNOME-Autostart-enabled", "false") {
            return None;
        }
        value("Exec")
    }

    /// Quote an argument for an `Exec` line.
    pub(super) fn quote(arg: &str) -> String {
        let mut quoted = String::from("\"");
        for c in arg.chars() {
            if matches!(c, '"' | '`' | '$' | '\\') {
                quoted.push('\\');
            }
            quoted.push(c);
        }
        quoted.push('"');
        // `%` introduces field codes in desktop entries.
        quoted.replace('%', "%%")
    }

    pub fn enable(exe: &Path, args: &[String]) -> Result<(), String> {
        let path = entry_path().ok_or("Cannot find your configuration folder")?;
        let exe = exe.to_str().ok_or("The program's path is not valid text")?;
        let mut exec = quote(exe);
        for arg in args {
            exec.push(' ');
            exec.push_str(&quote(arg));
        }
        let entry = format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=Anything\n\
             Comment=Keep the search index up to date\n\
             Exec={exec}\n\
             TryExec={exe}\n\
             Icon=anything\n\
             Terminal=false\n\
             X-GNOME-Autostart-enabled=true\n"
        );
        let write = || -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&path, entry)
        };
        write().map_err(|e| format!("Cannot write {}: {e}", path.display()))
    }

    pub fn disable() -> Result<(), String> {
        let Some(path) = entry_path() else {
            return Ok(());
        };
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("Cannot remove {}: {e}", path.display())),
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::path::Path;

    pub fn command() -> Option<String> {
        None
    }

    pub fn enable(_exe: &Path, _args: &[String]) -> Result<(), String> {
        Err("Starting at login is not available on this system".into())
    }

    pub fn disable() -> Result<(), String> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_up_commands_are_recognised() {
        let exe = Path::new(if cfg!(windows) {
            r"C:\Program Files\Anything\anything.exe"
        } else {
            "/opt/anything/anything"
        });
        let command = format!("\"{}\" {BACKGROUND_FLAG}", exe.display());
        assert!(names_program(&command, exe));
        assert!(!names_program(
            "\"/usr/bin/something-else\" --background",
            exe
        ));
        if cfg!(windows) {
            assert!(names_program(&command.to_uppercase(), exe));
        }
    }

    #[test]
    fn command_lines_for_the_user() {
        let program = Program {
            exe: PathBuf::from(if cfg!(windows) {
                r"C:\Program Files\Anything\anything.exe"
            } else {
                "/opt/my apps/anything"
            }),
            args: vec!["--data-dir".into(), "/data/idx".into()],
        };
        let line = program.command_line("--toggle");
        if cfg!(windows) {
            assert_eq!(
                line,
                r#""C:\Program Files\Anything\anything.exe" --data-dir /data/idx --toggle"#
            );
        } else {
            assert_eq!(
                line,
                "'/opt/my apps/anything' --data-dir /data/idx --toggle"
            );
        }
        assert_eq!(shell_word(""), if cfg!(windows) { "\"\"" } else { "''" });
        if cfg!(windows) {
            assert_eq!(shell_word(r"D:\my index\"), r#""D:\my index\\""#);
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn exec_arguments_are_quoted() {
        assert_eq!(
            platform::quote("/opt/my apps/anything"),
            "\"/opt/my apps/anything\""
        );
        assert_eq!(platform::quote("/a\"b$c`d\\e"), "\"/a\\\"b\\$c\\`d\\\\e\"");
        assert_eq!(platform::quote("/100%/x"), "\"/100%%/x\"");
    }
}
