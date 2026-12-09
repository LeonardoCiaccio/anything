//! Running from an AppImage.
//!
//! An AppImage is one file that holds the whole application. Started, its
//! runtime mounts what is in the file on a folder of its own — or unpacks
//! it there, where nothing can be mounted — and runs the program from that
//! folder. The folder is gone when the program ends, so the place this
//! program finds itself in is not the one to start it from again, nor the
//! one to put a new version in: for both, the image is.
//!
//! The runtime says where things are in the environment: `APPIMAGE` is the
//! image, `APPDIR` the folder. Everything a program starts inherits its
//! environment, though, and so does everything that those start, which
//! makes the two a poor witness: an Anything that came from a package and
//! is started in the terminal of an editor that is an AppImage finds them
//! naming the editor. An image is therefore taken for this program's only
//! when this program runs from the folder that goes with it. And for the
//! same reason the variables are taken out of this program's environment
//! once they are read: the programs that Anything opens files with are not
//! in the image, and must not be told that they are.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The image this program runs from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    /// The file.
    pub path: PathBuf,
    /// The image was unpacked instead of mounted, as it is where nothing
    /// can be mounted; another image has to be run the same way here.
    #[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
    pub unpacked: bool,
}

/// Has the runtime unpack an image instead of mounting it.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
pub const UNPACK: &str = "APPIMAGE_EXTRACT_AND_RUN";

/// What the runtime puts into the environment of the program for it.
const FROM_THE_RUNTIME: [&str; 4] = ["APPIMAGE", "APPDIR", "ARGV0", "OWD"];

static IMAGE: OnceLock<Option<Image>> = OnceLock::new();

/// Find out whether this program runs from an AppImage. To be called once,
/// when the program starts and before it has any threads: it changes the
/// environment.
pub fn take_note() {
    let image = if cfg!(all(unix, not(target_os = "macos"))) {
        std::env::current_exe().ok().and_then(|exe| {
            image_of(
                std::env::var_os("APPIMAGE"),
                std::env::var_os("APPDIR"),
                &exe,
            )
        })
    } else {
        None
    };
    if image.is_some() {
        for name in FROM_THE_RUNTIME {
            std::env::remove_var(name);
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        for file in handed_down() {
            keep_from_children(file);
        }
    }
    let _ = IMAGE.set(image);
}

/// The files that were open when this program was started, besides the
/// three that every program has.
///
/// The runtime leaves two open in the program it starts: the folder of the
/// image, and its end of a pipe by which the image stays mounted for as
/// long as anybody holds that end. Both go on to every program that this
/// one starts, so a viewer that Anything opened a document in would keep
/// the image mounted after Anything has ended — and a new version that
/// takes the place of this one would keep the old one's.
#[cfg(all(unix, not(target_os = "macos")))]
fn handed_down() -> Vec<libc::c_int> {
    let Ok(open) = std::fs::read_dir("/proc/self/fd") else {
        return Vec::new();
    };
    open.flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .filter(|file| *file > 2)
        .collect()
}

/// Have an open file closed in the programs that this one starts.
#[cfg(all(unix, not(target_os = "macos")))]
fn keep_from_children(file: libc::c_int) {
    // SAFETY: asks about, and changes, a mark on a number; a number that
    // is not an open file is an error that is passed over.
    unsafe {
        let marks = libc::fcntl(file, libc::F_GETFD);
        if marks >= 0 && marks & libc::FD_CLOEXEC == 0 {
            libc::fcntl(file, libc::F_SETFD, marks | libc::FD_CLOEXEC);
        }
    }
}

/// The AppImage this program runs from, if it runs from one.
pub fn image() -> Option<&'static Image> {
    IMAGE.get().and_then(|image| image.as_ref())
}

/// The image that the program at `exe` runs from, going by what the
/// environment says: `image` is the image and `folder` where its contents
/// are.
fn image_of(image: Option<OsString>, folder: Option<OsString>, exe: &Path) -> Option<Image> {
    let image = PathBuf::from(image?);
    // By their real names: the runtime gives the folder as it made it, in
    // a folder for temporary files that may be a link to another.
    let folder = Path::new(&folder?).canonicalize().ok()?;
    let exe = exe.canonicalize().ok()?;
    if !image.is_absolute() || !image.is_file() || !exe.starts_with(&folder) {
        return None;
    }
    // The runtime names the folders it unpacks into like this, and the ones
    // it mounts on `.mount_…`.
    let unpacked = folder
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with("appimage_extracted_"));
    Some(Image {
        path: image,
        unpacked,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(path: &Path) -> Option<OsString> {
        Some(path.as_os_str().to_os_string())
    }

    #[test]
    fn an_image_is_this_programs_when_the_program_runs_from_its_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let image = tmp.path().join("Anything.AppImage");
        std::fs::write(&image, "").unwrap();
        let mounted = tmp.path().join(".mount_anythiXYZ");
        let exe = mounted.join("usr/bin/anything");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "").unwrap();
        assert_eq!(
            image_of(text(&image), text(&mounted), &exe),
            Some(Image {
                path: image.clone(),
                unpacked: false
            })
        );
        // Without the runtime having said anything.
        assert_eq!(image_of(None, None, &exe), None);
        assert_eq!(image_of(text(&image), None, &exe), None);
        assert_eq!(image_of(None, text(&mounted), &exe), None);
        // A program somewhere else that was started by one from an image,
        // and so told about that image.
        let installed = tmp.path().join("usr/bin/anything");
        std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
        std::fs::write(&installed, "").unwrap();
        assert_eq!(image_of(text(&image), text(&mounted), &installed), None);
        // An image that is no longer there, or not named in full.
        let gone = tmp.path().join("gone.AppImage");
        assert_eq!(image_of(text(&gone), text(&mounted), &exe), None);
        assert_eq!(
            image_of(Some("Anything.AppImage".into()), text(&mounted), &exe),
            None
        );
        // A folder that is no longer there.
        let nowhere = tmp.path().join(".mount_gone");
        assert_eq!(image_of(text(&image), text(&nowhere), &exe), None);
    }

    #[test]
    fn an_unpacked_image_is_told_from_a_mounted_one() {
        let tmp = tempfile::tempdir().unwrap();
        let image = tmp.path().join("Anything.AppImage");
        std::fs::write(&image, "").unwrap();
        let folder = tmp
            .path()
            .join("appimage_extracted_0123456789abcdef0123456789abcdef");
        let exe = folder.join("usr/bin/anything");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "").unwrap();
        assert_eq!(
            image_of(text(&image), text(&folder), &exe),
            Some(Image {
                path: image,
                unpacked: true
            })
        );
    }

    /// What the runtime leaves open is found, and marked so that the
    /// programs this one starts do not get it.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn what_was_handed_down_is_kept_from_children() {
        let mut ends = [0 as libc::c_int; 2];
        // SAFETY: `ends` has room for the two ends of a pipe.
        assert_eq!(unsafe { libc::pipe(ends.as_mut_ptr()) }, 0);
        let marked = |file| unsafe { libc::fcntl(file, libc::F_GETFD) } & libc::FD_CLOEXEC != 0;
        assert!(!marked(ends[0]) && !marked(ends[1]));
        let open = handed_down();
        assert!(
            open.contains(&ends[0]) && open.contains(&ends[1]),
            "{open:?}"
        );
        assert!(open.iter().all(|file| *file > 2), "{open:?}");
        keep_from_children(ends[0]);
        assert!(marked(ends[0]) && !marked(ends[1]));
        // A program started now is not handed the marked end: the pipe is
        // closed for it once this end is closed here.
        let seen = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!(
                "test -e /proc/self/fd/{} && echo open || echo closed",
                ends[0]
            ))
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&seen.stdout).trim(), "closed");
        // Not an open file: nothing happens.
        // SAFETY: the two ends are open, and nobody else has them.
        unsafe {
            libc::close(ends[0]);
            libc::close(ends[1]);
        }
        keep_from_children(ends[0]);
    }

    /// The folder for temporary files may be a link to another folder; the
    /// program then finds itself under the real name and is told the other.
    #[cfg(unix)]
    #[test]
    fn the_folder_may_be_named_through_a_link() {
        let tmp = tempfile::tempdir().unwrap();
        let image = tmp.path().join("Anything.AppImage");
        std::fs::write(&image, "").unwrap();
        let real = tmp.path().join("real");
        let exe = real.join(".mount_anythiXYZ/usr/bin/anything");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "").unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let found = image_of(
            text(&image),
            text(&link.join(".mount_anythiXYZ")),
            &exe.canonicalize().unwrap(),
        );
        assert_eq!(
            found.map(|image| image.path),
            Some(image),
            "the image is found"
        );
    }
}
