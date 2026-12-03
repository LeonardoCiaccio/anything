//! The file table of a real volume, on Windows.
//!
//! Only an administrator may read a volume. A program that is one reads it
//! itself ([`read_volume`]). A program that is none can start itself a
//! second time with the rights of one — Windows asks the person at the
//! computer for that — as a helper that does nothing but read the table and
//! hand over the list of names ([`read_volume_through_helper`]).
//!
//! # What the helper may and may not do
//!
//! The helper is the one piece of this program that ever runs with more
//! rights than the person who started it, so it is kept as small as it can
//! be made:
//!
//! * It takes two arguments, a drive letter and thirty-two hexadecimal
//!   digits that name a pipe, and refuses anything else. It reads no
//!   settings and no files, writes no logs, and loads nothing.
//! * It opens the volume for reading, and once more only to ask Windows to
//!   write out what it still holds in memory. It never writes to a volume.
//! * It sends names, sizes, dates and attributes, in a form made of nothing
//!   else ([`Snapshot::write_to`]). The table itself, which holds the
//!   contents of small files, never leaves it.
//! * It connects to the pipe in a way that does not let the other side act
//!   in its name.
//!
//! The program that started the helper takes the list only from the very
//! process it started, and reads it as it would read something from a
//! stranger ([`Snapshot::read_from`]).
//!
//! What this cannot prevent: whoever may start the helper — which takes an
//! administrator saying yes — learns the names of all files of the volume,
//! those of other people on the computer included. That is what agreeing to
//! the question means, and why the setting is off unless switched on.

use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_CANCELLED, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    GetDriveTypeW, GetVolumeInformationW, FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_INBOUND,
};
use windows_sys::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    GetProcessId, OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::System::IO::CancelIoEx;
use windows_sys::Win32::UI::Shell::{
    ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
    SHELLEXECUTEINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

use super::{read_snapshot, NtfsError, Place, Snapshot, Volumes, WIRE_MAGIC};

/// The first argument of the program when it is started as the helper.
pub const HELPER_ARG: &str = "--anything-file-table-helper";

const PIPE_PREFIX: &str = r"\\.\pipe\anything-mft-";
const ID_DIGITS: usize = 32;
/// What the helper sends in place of a list when it has none. As long as
/// the beginning of a list.
const REFUSAL_MAGIC: &[u8; 16] = b"anything-mft no\n";
const REFUSAL_MAX_BYTES: u32 = 1024;

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
/// The other side may not learn who connects, nor act in their name.
const SECURITY_ANONYMOUS: u32 = 0;

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(Some(0)).collect()
}

/// The volumes of this computer.
#[derive(Debug, Clone, Default)]
pub struct SystemVolumes {
    /// The program to start as an administrator when this one may not read
    /// a volume: one that calls [`run_if_helper`] first thing. `None`:
    /// nobody is ever asked.
    pub helper: Option<std::path::PathBuf>,
}

impl Volumes for SystemVolumes {
    fn place_of(&self, folder: &str) -> Option<Place> {
        place_of(folder)
    }

    fn read(&self, drive: char, ask: bool, cancel: &AtomicBool) -> Result<Snapshot, NtfsError> {
        match (read_volume(drive, cancel), &self.helper) {
            (Err(NtfsError::Denied), Some(helper)) if ask => {
                read_volume_through_helper(helper, drive, true, cancel)
            }
            (read, _) => read,
        }
    }
}

/// Where `folder` is, when that is on an NTFS volume of this computer that
/// has a drive letter. Whatever leads there — a link, a drive that stands
/// for a folder, a name written the old short way — is seen through.
pub fn place_of(folder: &str) -> Option<Place> {
    let real = std::fs::canonicalize(folder).ok()?;
    let place = parse_place(real.to_str()?)?;
    is_ntfs_drive(place.drive).then_some(place)
}

/// `\\?\C:\Users\me` is the folders `Users`, `me` of drive C.
fn parse_place(real: &str) -> Option<Place> {
    let rest = real.strip_prefix(r"\\?\")?;
    let mut chars = rest.chars();
    let drive = drive_letter(chars.next()?)?;
    if chars.next() != Some(':') {
        return None;
    }
    let rest = chars.as_str();
    if !rest.is_empty() && !rest.starts_with('\\') {
        return None;
    }
    let below: Vec<String> = rest
        .split('\\')
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect();
    if below.iter().any(|part| part == "." || part == "..") {
        return None;
    }
    Some(Place { drive, below })
}

fn drive_letter(letter: char) -> Option<char> {
    letter
        .is_ascii_alphabetic()
        .then(|| letter.to_ascii_uppercase())
}

fn is_ntfs_drive(drive: char) -> bool {
    let root = wide(OsStr::new(&format!("{drive}:\\")));
    // SAFETY: `root` ends with a zero.
    let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
    if kind != DRIVE_FIXED && kind != DRIVE_REMOVABLE {
        return false;
    }
    let mut name = [0u16; 32];
    // SAFETY: the buffer for the name of the file system is as long as is
    // said; nothing else is asked for.
    let known = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };
    let length = name.iter().position(|&unit| unit == 0).unwrap_or(0);
    known != 0 && String::from_utf16_lossy(&name[..length]) == "NTFS"
}

/// Read the file table of the volume with this drive letter.
/// [`NtfsError::Denied`] when the program is not run by an administrator.
pub fn read_volume(drive: char, cancel: &AtomicBool) -> Result<Snapshot, NtfsError> {
    let Some(drive) = drive_letter(drive) else {
        return Err(NtfsError::Unavailable("no such drive".into()));
    };
    let name = format!(r"\\.\{drive}:");
    let mut volume = File::open(&name).map_err(|e| match e.kind() {
        io::ErrorKind::PermissionDenied => NtfsError::Denied,
        io::ErrorKind::NotFound => NtfsError::Unavailable(format!("there is no drive {drive}:")),
        _ => NtfsError::Io(e),
    })?;
    // What Windows has not written to the disk yet is not in the table
    // there: the changes of the last seconds. Asking for it to be written
    // takes a second handle, since the first is for reading only. Should
    // that not be granted, the table is read as it is.
    if let Ok(writable) = OpenOptions::new().write(true).open(&name) {
        let _ = writable.sync_all();
    }
    read_snapshot(&mut volume, cancel)
}

// -- the helper ---------------------------------------------------------------

/// If the process was started as the helper that reads a file table for a
/// program without the rights to, do that and exit; otherwise return at
/// once.
///
/// Call this first thing in `main`, before anything is read or set up.
pub fn run_if_helper() {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(OsStr::new(HELPER_ARG)) {
        return;
    }
    let asked = (args.next(), args.next(), args.next());
    let code = match asked {
        (Some(drive), Some(id), None) => match helper_arguments(&drive, &id) {
            Some((drive, id)) => help(drive, id),
            None => 2,
        },
        _ => 2,
    };
    std::process::exit(code);
}

/// A drive letter and the name of a pipe, and nothing that only looks
/// like them.
fn helper_arguments<'a>(drive: &OsStr, id: &'a OsStr) -> Option<(char, &'a str)> {
    let mut letters = drive.to_str()?.chars();
    let drive = drive_letter(letters.next()?)?;
    if letters.next().is_some() {
        return None;
    }
    let id = id.to_str()?;
    let valid = id.len() == ID_DIGITS
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    valid.then_some((drive, id))
}

fn help(drive: char, id: &str) -> i32 {
    let pipe = OpenOptions::new()
        .write(true)
        .security_qos_flags(SECURITY_ANONYMOUS)
        .open(format!("{PIPE_PREFIX}{id}"));
    let Ok(pipe) = pipe else {
        return 3;
    };
    let mut out = BufWriter::with_capacity(1 << 16, pipe);
    let sent = match read_volume(drive, &AtomicBool::new(false)) {
        Ok(snapshot) => snapshot.write_to(&mut out),
        Err(e) => write_refusal(&mut out, &e.to_string()),
    };
    let delivered = sent.and_then(|()| out.into_inner().map_err(|e| e.into_error()));
    match delivered {
        // Not gone before the other side has read it all.
        Ok(pipe) => match pipe.sync_all() {
            Ok(()) => 0,
            Err(_) => 4,
        },
        Err(_) => 4,
    }
}

fn write_refusal(out: &mut impl Write, reason: &str) -> io::Result<()> {
    let mut end = reason.len().min(REFUSAL_MAX_BYTES as usize);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    out.write_all(REFUSAL_MAGIC)?;
    out.write_all(&(end as u32).to_le_bytes())?;
    out.write_all(&reason.as_bytes()[..end])
}

// -- the program that asks ----------------------------------------------------

/// A process that was started, to wait for.
struct Started {
    process: HANDLE,
    /// The number of the process, when Windows tells.
    pid: Option<u32>,
    /// Kept so that the handle stays valid.
    _child: Option<std::process::Child>,
}

// SAFETY: a handle of a process may be used from any thread.
unsafe impl Send for Started {}
unsafe impl Sync for Started {}

impl Started {
    fn has_ended(&self, wait: Duration) -> bool {
        // SAFETY: the handle is open as long as `self` lives.
        unsafe { WaitForSingleObject(self.process, wait.as_millis() as u32) == WAIT_OBJECT_0 }
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        if self._child.is_none() {
            // SAFETY: the handle came from ShellExecuteExW and is ours.
            unsafe { CloseHandle(self.process) };
        }
    }
}

/// Thirty-two digits that nobody can guess.
fn random_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    // Each of these is keyed with random numbers of the system.
    let half = || {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u32(std::process::id());
        hasher.finish()
    };
    format!("{:016x}{:016x}", half(), half())
}

/// A pipe that takes one local connection and can be read from.
fn create_pipe(name: &str) -> Result<File, NtfsError> {
    let wide_name = wide(OsStr::new(name));
    // SAFETY: the name ends with a zero; no security attributes are given,
    // so the pipe is for this user and for administrators.
    let handle = unsafe {
        CreateNamedPipeW(
            wide_name.as_ptr(),
            PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            0,
            1 << 20,
            0,
            std::ptr::null(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(NtfsError::Io(io::Error::last_os_error()));
    }
    // SAFETY: the handle is valid and nobody else owns it.
    Ok(unsafe { File::from_raw_handle(handle as _) })
}

fn start_plain(program: &Path, drive: char, id: &str) -> Result<Started, NtfsError> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let child = std::process::Command::new(program)
        .arg(HELPER_ARG)
        .arg(drive.to_string())
        .arg(id)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    Ok(Started {
        process: child.as_raw_handle() as HANDLE,
        pid: Some(child.id()),
        _child: Some(child),
    })
}

/// Start the helper with the rights of an administrator: Windows asks the
/// person at the computer whether that may be.
fn start_elevated(program: &Path, drive: char, id: &str) -> Result<Started, NtfsError> {
    let verb = wide(OsStr::new("runas"));
    let file = wide(program.as_os_str());
    let parameters = wide(OsStr::new(&format!("{HELPER_ARG} {drive} {id}")));
    // SAFETY: all zeros is a valid value of the structure.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = parameters.as_ptr();
    info.nShow = SW_HIDE;
    // The shell wants its thread prepared so; that it has been prepared
    // otherwise before does no harm.
    // SAFETY: balanced below when it succeeded.
    let prepared = unsafe {
        CoInitializeEx(
            std::ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    // SAFETY: the strings outlive the call and end with zeros.
    let started = unsafe { ShellExecuteExW(&mut info) };
    // SAFETY: read at once, before anything else can change it.
    let error = unsafe { GetLastError() };
    if prepared >= 0 {
        // SAFETY: balances the successful call above.
        unsafe { CoUninitialize() };
    }
    if started == 0 {
        return Err(if error == ERROR_CANCELLED {
            NtfsError::Unavailable("the permission Windows asked for was not given".into())
        } else {
            NtfsError::Io(io::Error::from_raw_os_error(error as i32))
        });
    }
    if info.hProcess.is_null() {
        return Err(NtfsError::Unavailable(
            "the helper could not be started".into(),
        ));
    }
    // SAFETY: the handle was just given to us.
    let pid = unsafe { GetProcessId(info.hProcess) };
    Ok(Started {
        process: info.hProcess,
        pid: (pid != 0).then_some(pid),
        _child: None,
    })
}

/// The file the process with this number runs.
fn image_of(pid: u32) -> Option<String> {
    // SAFETY: plain calls; the handle is closed again.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut name = vec![0u16; 1 << 15];
        let mut length = name.len() as u32;
        let known = QueryFullProcessImageNameW(process, 0, name.as_mut_ptr(), &mut length);
        CloseHandle(process);
        (known != 0).then(|| String::from_utf16_lossy(&name[..length as usize]))
    }
}

/// Is whoever connected to the pipe the helper that was started?
fn is_the_helper(pipe: &File, helper: &Started, program: &Path) -> bool {
    let mut client = 0u32;
    // SAFETY: the pipe is open, the number has room.
    if unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle() as HANDLE, &mut client) } == 0 {
        return false;
    }
    match helper.pid {
        Some(pid) => client == pid,
        // Windows did not say which process it started: then it must at
        // least be this very program that connected.
        None => image_of(client).is_some_and(|image| {
            program
                .to_str()
                .is_some_and(|program| image.to_lowercase() == program.to_lowercase())
        }),
    }
}

/// Have the file table of a volume read by a helper: `program`, which must
/// call [`run_if_helper`] first thing, started as an administrator
/// (`elevated`; Windows asks whether that may be) or just as it is.
pub fn read_volume_through_helper(
    program: &Path,
    drive: char,
    elevated: bool,
    cancel: &AtomicBool,
) -> Result<Snapshot, NtfsError> {
    let Some(drive) = drive_letter(drive) else {
        return Err(NtfsError::Unavailable("no such drive".into()));
    };
    let id = random_id();
    let name = format!("{PIPE_PREFIX}{id}");
    let pipe = create_pipe(&name)?;
    let helper = if elevated {
        start_elevated(program, drive, &id)?
    } else {
        start_plain(program, drive, &id)?
    };
    let connected = AtomicBool::new(false);
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| watch(&pipe, &name, &helper, cancel, &connected, &done));
        let received = receive(&pipe, &helper, program, &connected);
        done.store(true, Ordering::Relaxed);
        match received {
            Err(_) if cancel.load(Ordering::Relaxed) => Err(NtfsError::Cancelled),
            other => other,
        }
    })
}

/// While the list is awaited: see to it that the wait ends when the helper
/// has ended without a word, or when the list is no longer wanted.
fn watch(
    pipe: &File,
    name: &str,
    helper: &Started,
    cancel: &AtomicBool,
    connected: &AtomicBool,
    done: &AtomicBool,
) {
    const STEP: Duration = Duration::from_millis(100);
    let mut ended = false;
    while !done.load(Ordering::Relaxed) {
        if cancel.load(Ordering::Relaxed) {
            // SAFETY: the pipe is open; what is waited for on it in the
            // other thread is given up.
            unsafe { CancelIoEx(pipe.as_raw_handle() as HANDLE, std::ptr::null()) };
        }
        if ended {
            std::thread::sleep(STEP);
        } else if helper.has_ended(STEP) {
            ended = true;
            if !connected.load(Ordering::Relaxed) {
                // Nobody will connect any more. Do it in its place, so
                // that the wait comes to an end (and finds the wrong
                // process). When the helper did connect, this fails.
                let _ = OpenOptions::new().write(true).open(name);
            }
        }
    }
}

fn receive(
    pipe: &File,
    helper: &Started,
    program: &Path,
    connected: &AtomicBool,
) -> Result<Snapshot, NtfsError> {
    // SAFETY: the pipe is open; the call waits until somebody connects.
    let waited = unsafe { ConnectNamedPipe(pipe.as_raw_handle() as HANDLE, std::ptr::null_mut()) };
    // SAFETY: read at once.
    let error = unsafe { GetLastError() };
    connected.store(true, Ordering::Relaxed);
    // Somebody who connected before the wait began, even one who is gone
    // again already, has connected all the same.
    if waited == 0 && error != ERROR_PIPE_CONNECTED && error != ERROR_NO_DATA {
        return Err(NtfsError::Io(io::Error::from_raw_os_error(error as i32)));
    }
    if !is_the_helper(pipe, helper, program) {
        return Err(NtfsError::Unavailable(
            "the helper ended without a word".into(),
        ));
    }
    let mut input = BufReader::with_capacity(1 << 16, pipe);
    let mut magic = [0u8; 16];
    input.read_exact(&mut magic)?;
    if &magic == REFUSAL_MAGIC {
        let mut length = [0u8; 4];
        input.read_exact(&mut length)?;
        let length = u32::from_le_bytes(length).min(REFUSAL_MAX_BYTES);
        let mut reason = vec![0u8; length as usize];
        input.read_exact(&mut reason)?;
        return Err(NtfsError::Unavailable(
            String::from_utf8_lossy(&reason).into_owned(),
        ));
    }
    debug_assert_eq!(magic.len(), WIRE_MAGIC.len());
    Snapshot::read_from(&mut magic.as_slice().chain(input))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_a_folder_really_is() {
        let place = |drive, below: &[&str]| {
            Some(Place {
                drive,
                below: below.iter().map(|part| part.to_string()).collect(),
            })
        };
        assert_eq!(parse_place(r"\\?\C:\"), place('C', &[]));
        assert_eq!(parse_place(r"\\?\C:"), place('C', &[]));
        assert_eq!(
            parse_place(r"\\?\d:\Users\me"),
            place('D', &["Users", "me"])
        );
        assert_eq!(
            parse_place(r"\\?\C:\Users\me\My Documents\"),
            place('C', &["Users", "me", "My Documents"])
        );
        // On another computer, on a volume without a letter, not a real
        // path at all.
        assert_eq!(parse_place(r"\\?\UNC\server\share\folder"), None);
        assert_eq!(
            parse_place(r"\\?\Volume{b75e2c83-0000-0000-0000-602f00000000}\folder"),
            None
        );
        assert_eq!(parse_place(r"C:\Users\me"), None);
        assert_eq!(parse_place(r"\\?\C:Users"), None);
        assert_eq!(parse_place(r"\\?\C:\Users\..\Windows"), None);
        assert_eq!(parse_place(r"\\?\1:\Users"), None);
        assert_eq!(parse_place(r"\\?\"), None);
        assert_eq!(parse_place(""), None);
    }

    #[test]
    fn the_helper_takes_a_drive_and_a_pipe_and_nothing_else() {
        let id = "0123456789abcdef0123456789abcdef";
        let taken = |drive: &str, id: &str| {
            helper_arguments(OsStr::new(drive), OsStr::new(id)).map(|(drive, _)| drive)
        };
        assert_eq!(taken("C", id), Some('C'));
        assert_eq!(taken("d", id), Some('D'));
        assert_eq!(taken("C:", id), None);
        assert_eq!(taken("", id), None);
        assert_eq!(taken("1", id), None);
        assert_eq!(taken(r"\\.\PhysicalDrive0", id), None);
        assert_eq!(taken("C", ""), None);
        assert_eq!(taken("C", &id[1..]), None);
        assert_eq!(taken("C", &format!("{id}0")), None);
        assert_eq!(taken("C", &id.to_uppercase()), None);
        assert_eq!(taken("C", &id.replace('0', "/")), None);
        assert_eq!(taken("C", &id.replace('0', "\\")), None);
        assert_eq!(taken("C", &id.replace("01", "..")), None);
    }

    #[test]
    fn names_of_pipes_are_not_repeated() {
        let ids: std::collections::HashSet<String> = (0..64).map(|_| random_id()).collect();
        assert_eq!(ids.len(), 64);
        for id in ids {
            assert!(helper_arguments(OsStr::new("C"), OsStr::new(&id)).is_some());
        }
    }

    #[test]
    fn a_refusal_says_why() {
        let mut sent = Vec::new();
        write_refusal(&mut sent, "there is no drive Q:").unwrap();
        assert_eq!(&sent[..16], REFUSAL_MAGIC);
        assert_eq!(sent[16..20], 20u32.to_le_bytes());
        assert_eq!(&sent[20..], b"there is no drive Q:");
        // Never longer than the other side will read, and never half a
        // character.
        let long = "\u{e9}".repeat(1000);
        let mut sent = Vec::new();
        write_refusal(&mut sent, &long).unwrap();
        assert_eq!(sent.len(), 20 + 1024);
        assert!(std::str::from_utf8(&sent[20..]).is_ok());
    }

    #[test]
    fn this_program_is_the_one_that_runs() {
        let image = image_of(std::process::id()).unwrap();
        let own = std::env::current_exe().unwrap();
        assert_eq!(
            image.to_lowercase(),
            own.to_str().unwrap().to_lowercase(),
            "the two ways to ask for the file of a process"
        );
        assert!(image_of(0).is_none());
    }

    #[test]
    fn a_wait_for_a_helper_that_never_comes_has_an_end() {
        // A program that ends at once without connecting.
        let program = std::env::current_exe().unwrap();
        let name = format!("{PIPE_PREFIX}{}", random_id());
        let pipe = create_pipe(&name).unwrap();
        let child = std::process::Command::new(&program)
            .arg("--list")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let helper = Started {
            process: child.as_raw_handle() as HANDLE,
            pid: Some(child.id()),
            _child: Some(child),
        };
        let cancel = AtomicBool::new(false);
        let connected = AtomicBool::new(false);
        let done = AtomicBool::new(false);
        let received = std::thread::scope(|scope| {
            scope.spawn(|| watch(&pipe, &name, &helper, &cancel, &connected, &done));
            let received = receive(&pipe, &helper, &program, &connected);
            done.store(true, Ordering::Relaxed);
            received
        });
        match received {
            Err(NtfsError::Unavailable(why)) => assert!(why.contains("without a word"), "{why}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_pipe_cannot_be_made_twice() {
        let name = format!("{PIPE_PREFIX}{}", random_id());
        let _pipe = create_pipe(&name).unwrap();
        assert!(create_pipe(&name).is_err());
    }

    #[test]
    fn a_drive_that_is_none() {
        assert!(matches!(
            read_volume('1', &AtomicBool::new(false)),
            Err(NtfsError::Unavailable(_))
        ));
        assert!(!is_ntfs_drive('1'));
        assert_eq!(place_of(r"\\nowhere\share"), None);
        assert_eq!(place_of(""), None);
    }
}
