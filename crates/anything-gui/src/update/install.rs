//! Putting a downloaded version in place.
//!
//! How that is done depends on how the program came to be where it is:
//!
//! * **The Windows setup program.** The new setup program is run without
//!   its windows (`/S /UPDATE`). It waits for this program to end, replaces
//!   the files and starts the program again.
//! * **`install.sh` from the Linux archive, under a prefix that can be
//!   written** (such as `~/.local`). The new archive is unpacked, the
//!   program in it is asked for its version, and its `install.sh` is run
//!   for the same prefix by a small script that then waits for this
//!   program to end and starts the new one.
//! * **Anything else** — a package of the distribution, an unpacked
//!   archive, a build from the source — is not touched: whoever put the
//!   program there knows how to replace it. The new version is announced,
//!   with a link to the downloads.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::feed::{Kind, Version};

/// How this copy of the program came to be where it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Installation {
    /// Installed by the Windows setup program.
    #[cfg_attr(not(windows), allow(dead_code))]
    WindowsSetup,
    /// Installed by `install.sh` under this prefix, which can be written.
    #[cfg_attr(windows, allow(dead_code))]
    LinuxPrefix(PathBuf),
    /// Something this program does not replace by itself.
    Other,
}

impl Installation {
    /// Look at where the running program is.
    pub fn detect() -> Installation {
        let Ok(exe) = std::env::current_exe() else {
            return Installation::Other;
        };
        #[cfg(windows)]
        if is_windows_setup(&exe, registered_folder().as_deref()) {
            return Installation::WindowsSetup;
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        if let Some(prefix) = linux_prefix(&exe) {
            return Installation::LinuxPrefix(prefix);
        }
        let _ = exe;
        Installation::Other
    }

    /// The kind of download that replaces this installation.
    pub fn kind(&self) -> Option<Kind> {
        match self {
            Installation::WindowsSetup => Some(Kind::Installer),
            Installation::LinuxPrefix(_) => Some(Kind::Archive),
            Installation::Other => None,
        }
    }
}

/// The system this program was built for, as releases name it.
pub fn platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// The name under which a download is kept. Made from the version alone:
/// nothing of the address it came from gets to name a file.
pub fn file_name(version: Version, kind: Kind) -> String {
    match kind {
        Kind::Installer => format!("anything-{version}-setup.exe"),
        Kind::Archive => format!("anything-{version}.tar.gz"),
    }
}

/// Was the program at `exe` installed by the setup program, which keeps
/// the folder it installed to in the registry?
#[cfg_attr(not(windows), allow(dead_code))]
pub fn is_windows_setup(exe: &Path, registered: Option<&Path>) -> bool {
    let (Some(folder), Some(registered)) = (exe.parent(), registered) else {
        return false;
    };
    let same = match (folder.canonicalize(), registered.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    same && exe
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("anything.exe"))
        && folder.join("uninstall.exe").is_file()
}

#[cfg(windows)]
fn registered_folder() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};

    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain(Some(0)).collect() };
    let (key, value) = (wide("Software\\Anything"), wide("InstallDir"));
    let mut buffer = [0u16; 1024];
    let mut size = std::mem::size_of_val(&buffer) as u32;
    // SAFETY: the names are NUL-terminated and the buffer is as large as
    // `size` says.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != 0 {
        return None;
    }
    // The size counts bytes and includes the NUL at the end.
    let length = (size as usize / 2).saturating_sub(1).min(buffer.len());
    let folder = std::ffi::OsString::from_wide(&buffer[..length]);
    (!folder.is_empty()).then(|| PathBuf::from(folder))
}

/// The prefix under which `install.sh` put the program at `exe`, if it
/// did and if the prefix can be written by this user.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
pub fn linux_prefix(exe: &Path) -> Option<PathBuf> {
    let bin = exe.parent()?;
    let prefix = bin.parent()?;
    let layout = exe.file_name()? == "anything"
        && bin.file_name()? == "bin"
        && bin.join("anything-cli").is_file()
        && prefix.join("share/applications/anything.desktop").is_file();
    // What a package of the distribution installed is the package
    // manager's to replace, even for somebody who may write there.
    let packaged = prefix == Path::new("/usr");
    (layout && !packaged && can_write(bin) && can_write(exe)).then(|| prefix.to_path_buf())
}

#[cfg(unix)]
fn can_write(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: the path is NUL-terminated.
    unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
}

#[cfg(not(unix))]
fn can_write(_path: &Path) -> bool {
    false
}

/// `argument` as one argument of a Windows command line, for the setup
/// program to start the new version with.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn windows_argument(argument: &str) -> String {
    let plain = !argument.is_empty()
        && argument
            .chars()
            .all(|c| c.is_alphanumeric() || "-_./:\\=+@,".contains(c));
    if plain {
        return argument.to_string();
    }
    let mut quoted = String::from("\"");
    let mut backslashes = 0;
    for c in argument.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                // Backslashes before a quote count double, and the quote
                // itself needs one.
                quoted.push_str(&"\\".repeat(backslashes + 1));
                backslashes = 0;
            }
            _ => backslashes = 0,
        }
        quoted.push(c);
    }
    // So do backslashes before the closing quote.
    quoted.push_str(&"\\".repeat(backslashes));
    quoted.push('"');
    quoted
}

/// The environment variable in which the setup program finds the
/// arguments to start the new version with.
#[cfg_attr(not(windows), allow(dead_code))]
pub const RESTART_ARGUMENTS: &str = "ANYTHING_UPDATE_RESTART";

/// Run the setup program of the new version. It does its work once this
/// program has ended.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn run_setup(setup: &Path, restart_args: &[String]) -> Result<(), String> {
    let arguments: Vec<String> = restart_args
        .iter()
        .map(|argument| windows_argument(argument))
        .collect();
    Command::new(setup)
        .args(["/S", "/UPDATE"])
        .env(RESTART_ARGUMENTS, arguments.join(" "))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
        .map_err(|e| format!("the setup program could not be started ({e})"))
}

/// Unpack the archive of a release into an empty folder, without the one
/// folder that everything in it is in.
pub fn unpack(archive: &Path, into: &Path) -> Result<(), String> {
    let _ = std::fs::remove_dir_all(into);
    std::fs::create_dir_all(into)
        .map_err(|e| format!("{} could not be made ({e})", into.display()))?;
    let output = Command::new("tar")
        .arg("-xzf")
        .arg(archive)
        .arg("-C")
        .arg(into)
        .args(["--strip-components=1", "--no-same-owner"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("tar could not be run ({e})"))?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "the download could not be unpacked ({})",
            said.lines().next().unwrap_or("tar failed")
        ));
    }
    Ok(())
}

/// Is what was unpacked the program in this version, and does it run on
/// this computer? Asked before anything of the old version is replaced.
pub fn check_unpacked(folder: &Path, version: Version) -> Result<(), String> {
    for name in ["anything", "anything-cli", "install.sh"] {
        if !folder.join(name).is_file() {
            return Err(format!("the download has no {name}"));
        }
    }
    let output = Command::new(folder.join("anything"))
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("the new version does not start ({e})"))?;
    let said = String::from_utf8_lossy(&output.stdout);
    let said = said.trim();
    if !output.status.success() || said != format!("anything {version}") {
        return Err(format!(
            "the new version does not say that it is version {version}"
        ));
    }
    Ok(())
}

/// Runs `install.sh` of the new version, waits for the old program to
/// end, and starts the new one. Its arguments: the folder of the new
/// version, the prefix, the process to wait for, where to write what
/// `install.sh` says; and after those, the arguments for the new program.
///
/// The new program is started whether or not `install.sh` succeeded:
/// better the old version again than none.
#[cfg_attr(not(unix), allow(dead_code))]
const REPLACE_SCRIPT: &str = r#"
new=$1; prefix=$2; old=$3; log=$4
shift 4
sh "$new/install.sh" "--prefix=$prefix" >"$log" 2>&1
running() {
    kill -0 "$old" 2>/dev/null || return 1
    # Ended, though whoever started it has not taken note of that yet?
    case $(sed -n 's/^State:[[:space:]]*\(.\).*/\1/p' "/proc/$old/status" 2>/dev/null) in
        Z) return 1 ;;
    esac
    return 0
}
n=0
while running && [ "$n" -lt 150 ]; do
    sleep 0.2 2>/dev/null || sleep 1
    n=$((n + 1))
done
exec "$prefix/bin/anything" "$@"
"#;

/// Start replacing the program under `prefix` with the unpacked version in
/// `folder`. The replacing goes on after this program has ended; it must
/// end soon.
#[cfg(unix)]
pub fn run_replace(
    folder: &Path,
    prefix: &Path,
    log: &Path,
    restart_args: &[String],
) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let mut command = Command::new("sh");
    command
        .arg("-c")
        .arg(REPLACE_SCRIPT)
        .arg("anything-update")
        .arg(folder)
        .arg(prefix)
        .arg(std::process::id().to_string())
        .arg(log)
        .args(restart_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // A session of its own: the script must outlive this program, also
    // when the terminal that started this program closes.
    // SAFETY: setsid is safe to call between fork and exec.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    command
        .spawn()
        .map(drop)
        .map_err(|e| format!("the installation could not be started ({e})"))
}

#[cfg(not(unix))]
pub fn run_replace(
    _folder: &Path,
    _prefix: &Path,
    _log: &Path,
    _restart_args: &[String],
) -> Result<(), String> {
    Err("not on this system".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_downloads() {
        assert_eq!(
            file_name(Version(1, 2, 3), Kind::Installer),
            "anything-1.2.3-setup.exe"
        );
        assert_eq!(
            file_name(Version(1, 2, 3), Kind::Archive),
            "anything-1.2.3.tar.gz"
        );
        // The names that the release gives its downloads.
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(platform(), "linux-x86_64");
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        assert_eq!(platform(), "windows-x86_64");
    }

    #[test]
    fn what_the_setup_program_installed() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("Programs").join("Anything");
        let elsewhere = tmp.path().join("Downloads");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        for dir in [&folder, &elsewhere] {
            std::fs::write(dir.join("anything.exe"), "").unwrap();
        }
        let exe = folder.join("anything.exe");
        // Not without the folder in the registry, nor without an
        // uninstaller next to the program.
        assert!(!is_windows_setup(&exe, None));
        assert!(!is_windows_setup(&exe, Some(&folder)));
        std::fs::write(folder.join("uninstall.exe"), "").unwrap();
        assert!(is_windows_setup(&exe, Some(&folder)));
        // A copy somewhere else is not the installed one.
        assert!(!is_windows_setup(
            &elsewhere.join("anything.exe"),
            Some(&folder)
        ));
        assert!(!is_windows_setup(&exe, Some(&elsewhere)));
        assert!(!is_windows_setup(&exe, Some(&tmp.path().join("gone"))));
        // Nor is another program in the same folder.
        std::fs::write(folder.join("anything-cli.exe"), "").unwrap();
        assert!(!is_windows_setup(
            &folder.join("anything-cli.exe"),
            Some(&folder)
        ));
    }

    #[test]
    fn arguments_for_windows() {
        assert_eq!(windows_argument("--data-dir"), "--data-dir");
        assert_eq!(windows_argument(r"C:\Users\me\index"), r"C:\Users\me\index");
        assert_eq!(
            windows_argument(r"C:\My Files\index"),
            r#""C:\My Files\index""#
        );
        assert_eq!(windows_argument(r"C:\My Files\"), r#""C:\My Files\\""#);
        assert_eq!(windows_argument(r#"say "hello""#), r#""say \"hello\"""#);
        assert_eq!(windows_argument(r#"a\"b"#), r#""a\\\"b""#);
        assert_eq!(windows_argument(""), r#""""#);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    mod linux {
        use super::super::*;
        use std::os::unix::fs::PermissionsExt;

        fn executable(path: &Path, script: &str) {
            std::fs::write(path, script).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        /// A prefix as `install.sh` leaves it, with a "program" that is a
        /// script saying its version.
        fn installed(prefix: &Path, version: &str) {
            std::fs::create_dir_all(prefix.join("bin")).unwrap();
            std::fs::create_dir_all(prefix.join("share/applications")).unwrap();
            executable(
                &prefix.join("bin/anything"),
                &format!("#!/bin/sh\necho anything {version}\n"),
            );
            executable(&prefix.join("bin/anything-cli"), "#!/bin/sh\n");
            std::fs::write(prefix.join("share/applications/anything.desktop"), "").unwrap();
        }

        #[test]
        fn what_install_sh_installed() {
            let tmp = tempfile::tempdir().unwrap();
            let prefix = tmp.path().join("local");
            installed(&prefix, "1.0.0");
            let exe = prefix.join("bin/anything");
            assert_eq!(linux_prefix(&exe), Some(prefix.clone()));
            // Another program there, or the program somewhere else.
            assert_eq!(linux_prefix(&prefix.join("bin/anything-cli")), None);
            let unpacked = tmp.path().join("anything-1.0.0-linux-x86_64");
            std::fs::create_dir_all(&unpacked).unwrap();
            executable(&unpacked.join("anything"), "#!/bin/sh\n");
            assert_eq!(linux_prefix(&unpacked.join("anything")), None);
            // Without the menu entry it was not install.sh.
            std::fs::remove_file(prefix.join("share/applications/anything.desktop")).unwrap();
            assert_eq!(linux_prefix(&exe), None);
            // What the distribution installed is the distribution's.
            assert_eq!(linux_prefix(Path::new("/usr/bin/anything")), None);
        }

        #[test]
        fn a_prefix_that_cannot_be_written_is_left_alone() {
            let tmp = tempfile::tempdir().unwrap();
            let prefix = tmp.path().join("local");
            installed(&prefix, "1.0.0");
            let bin = prefix.join("bin");
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o555)).unwrap();
            let writable_anyway = can_write(&bin);
            let found = linux_prefix(&bin.join("anything"));
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            // The administrator may write anywhere; the tests may run as
            // one.
            if !writable_anyway {
                assert_eq!(found, None);
            }
        }

        /// The archive of a release, as `packaging/linux/package.sh` makes
        /// it, with scripts for programs. Its `install.sh` is the real one.
        fn archive(into: &Path, version: &str, says: &str) -> PathBuf {
            let name = format!("anything-{version}-linux-x86_64");
            let stage = into.join("stage").join(&name);
            std::fs::create_dir_all(stage.join("icons")).unwrap();
            executable(
                &stage.join("anything"),
                &format!(
                    "#!/bin/sh\nif [ \"$1\" = --version ]; then echo anything {says}; exit 0; fi\n\
                     echo \"started $*\" >> \"$(dirname \"$0\")/started\"\n"
                ),
            );
            executable(&stage.join("anything-cli"), "#!/bin/sh\n");
            let packaging = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/linux");
            std::fs::copy(packaging.join("install.sh"), stage.join("install.sh")).unwrap();
            std::fs::copy(
                packaging.join("anything.desktop"),
                stage.join("anything.desktop"),
            )
            .unwrap();
            for size in [16, 32, 48, 64, 128, 256, 512] {
                std::fs::write(stage.join(format!("icons/anything-{size}.png")), "").unwrap();
            }
            let file = into.join(format!("{name}.tar.gz"));
            let status = Command::new("tar")
                .arg("-C")
                .arg(into.join("stage"))
                .arg("-czf")
                .arg(&file)
                .arg(&name)
                .status()
                .unwrap();
            assert!(status.success());
            file
        }

        #[test]
        fn an_archive_is_unpacked_and_looked_at() {
            let tmp = tempfile::tempdir().unwrap();
            let file = archive(tmp.path(), "2.0.0", "2.0.0");
            let folder = tmp.path().join("new");
            unpack(&file, &folder).unwrap();
            assert!(folder.join("install.sh").is_file());
            check_unpacked(&folder, Version(2, 0, 0)).unwrap();
            // Another version than was announced.
            let error = check_unpacked(&folder, Version(2, 0, 1)).unwrap_err();
            assert!(error.contains("2.0.1"), "{error}");
            // Something missing.
            std::fs::remove_file(folder.join("anything-cli")).unwrap();
            let error = check_unpacked(&folder, Version(2, 0, 0)).unwrap_err();
            assert!(error.contains("anything-cli"), "{error}");
            // A program that does not run here.
            let file = archive(&tmp.path().join("other"), "2.0.0", "2.0.0");
            unpack(&file, &folder).unwrap();
            std::fs::write(folder.join("anything"), [0x7f, b'E', b'L', b'F', 0, 0]).unwrap();
            assert!(check_unpacked(&folder, Version(2, 0, 0)).is_err());
            // Not an archive at all.
            let junk = tmp.path().join("junk.tar.gz");
            std::fs::write(&junk, "<html>").unwrap();
            let error = unpack(&junk, &folder).unwrap_err();
            assert!(error.contains("could not be unpacked"), "{error}");
        }

        #[test]
        fn the_new_version_takes_the_place_of_the_old_and_is_started() {
            let tmp = tempfile::tempdir().unwrap();
            let prefix = tmp.path().join("local");
            installed(&prefix, "1.0.0");
            let file = archive(tmp.path(), "2.0.0", "2.0.0");
            let folder = tmp.path().join("new");
            unpack(&file, &folder).unwrap();
            check_unpacked(&folder, Version(2, 0, 0)).unwrap();

            // A process that ends after a second stands for the old
            // program. Nobody takes note of its end here, which must not
            // keep the script waiting either.
            let mut old = Command::new("sleep").arg("1").spawn().unwrap();
            let begun = std::time::Instant::now();
            let log = tmp.path().join("install.log");
            let script = REPLACE_SCRIPT;
            let status = Command::new("sh")
                .arg("-c")
                .arg(script)
                .arg("anything-update")
                .arg(&folder)
                .arg(&prefix)
                .arg(old.id().to_string())
                .arg(&log)
                .args(["--data-dir", "some where"])
                // Nothing of the test's home is touched.
                .env("HOME", tmp.path().join("home"))
                .env("XDG_CONFIG_HOME", tmp.path().join("home/.config"))
                .status()
                .unwrap();
            assert!(status.success());
            // The script came back after the old program had ended, and
            // not much later.
            let took = begun.elapsed();
            assert!(took >= std::time::Duration::from_millis(900), "{took:?}");
            assert!(took < std::time::Duration::from_secs(15), "{took:?}");
            assert!(old.try_wait().unwrap().is_some());
            let said = std::fs::read_to_string(&log).unwrap();
            assert!(said.contains("Anything is installed in"), "{said}");
            // The new version is in place, and was started with the
            // arguments of the old one.
            let output = Command::new(prefix.join("bin/anything"))
                .arg("--version")
                .output()
                .unwrap();
            assert_eq!(
                String::from_utf8_lossy(&output.stdout).trim(),
                "anything 2.0.0"
            );
            let started = std::fs::read_to_string(prefix.join("bin/started")).unwrap();
            assert_eq!(started, "started --data-dir some where\n");
            let entry = std::fs::read_to_string(prefix.join("share/applications/anything.desktop"))
                .unwrap();
            assert!(entry.contains(&format!("Exec=\"{}/bin/anything\"", prefix.display())));
        }

        #[test]
        fn when_installing_fails_the_old_version_is_started_again() {
            let tmp = tempfile::tempdir().unwrap();
            let prefix = tmp.path().join("local");
            installed(&prefix, "1.0.0");
            // The old "program" notes that it was started.
            executable(
                &prefix.join("bin/anything"),
                "#!/bin/sh\necho \"old started\" >> \"$(dirname \"$0\")/started\"\n",
            );
            let folder = tmp.path().join("new");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("install.sh"), "echo no space left; exit 1\n").unwrap();
            let log = tmp.path().join("install.log");
            let status = Command::new("sh")
                .arg("-c")
                .arg(REPLACE_SCRIPT)
                .arg("anything-update")
                .arg(&folder)
                .arg(&prefix)
                // No such process: nothing to wait for.
                .arg("999999999")
                .arg(&log)
                .status()
                .unwrap();
            assert!(status.success());
            assert_eq!(std::fs::read_to_string(&log).unwrap(), "no space left\n");
            assert_eq!(
                std::fs::read_to_string(prefix.join("bin/started")).unwrap(),
                "old started\n"
            );
        }

        #[test]
        fn replacing_goes_on_after_this_program() {
            // The real thing, as far as a test can go: started the way the
            // program starts it, waiting for a process that is this test.
            // It cannot be waited for here; its log shows that it ran.
            let tmp = tempfile::tempdir().unwrap();
            let prefix = tmp.path().join("local");
            installed(&prefix, "1.0.0");
            let file = archive(tmp.path(), "2.0.0", "2.0.0");
            let folder = tmp.path().join("new");
            unpack(&file, &folder).unwrap();
            let log = tmp.path().join("install.log");
            run_replace(&folder, &prefix, &log, &[]).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            loop {
                let output = Command::new(prefix.join("bin/anything"))
                    .arg("--version")
                    .output()
                    .unwrap();
                if String::from_utf8_lossy(&output.stdout).trim() == "anything 2.0.0" {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "the new version did not arrive"
                );
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
}
