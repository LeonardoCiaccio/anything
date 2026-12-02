//! Out-of-process text extraction.
//!
//! Document parsers process untrusted, frequently malformed input. A parser
//! bug must never take the application down or hang indexing, so documents
//! are parsed in a *worker process*: the application's own executable started
//! with [`WORKER_ARG`]. The parent talks to it over stdin/stdout with a tiny
//! length-prefixed protocol, enforces a per-document time limit, and simply
//! starts a new worker when one crashes, runs out of memory or is killed for
//! taking too long.
//!
//! Plain-text formats are read in-process — there is nothing to isolate and
//! the round-trip would only cost time.

use std::ffi::OsString;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::Duration;

use crossbeam_channel::{bounded, Receiver, RecvTimeoutError};

use crate::extract::{extract, ExtractError, ExtractOptions};
use crate::filetypes::ContentKind;

/// First command-line argument that turns the executable into a worker.
pub const WORKER_ARG: &str = "--anything-worker";

/// Marks the start of a response, so that stray output written to stdout by
/// a parser library cannot be mistaken for protocol data.
const RESPONSE_MAGIC: [u8; 4] = [0xA7, b'A', b'N', b'Y'];

/// A worker is replaced after this many documents to bound the effect of
/// memory fragmentation and leaks in parser libraries.
const RECYCLE_AFTER: usize = 400;

/// Upper bound for a request (kind + limit + path).
const MAX_REQUEST: usize = 1 << 20;

// ---------------------------------------------------------------------------
// Worker side
// ---------------------------------------------------------------------------

/// If the process was started as an extraction worker, serve requests until
/// the parent goes away and exit; otherwise return immediately.
///
/// Call this first thing in `main`.
pub fn run_if_worker() {
    let mut args = std::env::args_os();
    if args.nth(1).as_deref() != Some(std::ffi::OsStr::new(WORKER_ARG)) {
        return;
    }
    lower_priority();
    limit_memory();
    // Deeply nested documents recurse deeply; give the parsers room.
    let served = std::thread::Builder::new()
        .name("extract".into())
        .stack_size(128 << 20)
        .spawn(|| {
            let stdin = io::stdin();
            let stdout = io::stdout();
            serve(
                &mut BufReader::new(stdin.lock()),
                &mut BufWriter::new(stdout.lock()),
            )
        })
        .map(|handle| handle.join());
    let code = match served {
        Ok(Ok(Ok(()))) => 0,
        _ => 1,
    };
    std::process::exit(code);
}

fn lower_priority() {
    #[cfg(unix)]
    // SAFETY: plain syscall without pointer arguments.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS as _, 0, 10);
    }
}

fn limit_memory() {
    #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
    {
        const LIMIT: u64 = 6 << 30;
        let limit = libc::rlimit {
            rlim_cur: LIMIT,
            rlim_max: LIMIT,
        };
        // SAFETY: `limit` is a valid rlimit structure.
        unsafe {
            libc::setrlimit(libc::RLIMIT_AS, &limit);
        }
    }
}

fn read_exact_or_eof(input: &mut impl Read, buf: &mut [u8]) -> io::Result<bool> {
    let mut filled = 0;
    while filled < buf.len() {
        match input.read(&mut buf[filled..]) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

/// Serve extraction requests from `input` until end of file.
fn serve(input: &mut impl Read, output: &mut impl Write) -> io::Result<()> {
    loop {
        let mut len = [0u8; 4];
        if !read_exact_or_eof(input, &mut len)? {
            return Ok(());
        }
        let len = u32::from_le_bytes(len) as usize;
        if !(9..=MAX_REQUEST).contains(&len) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut request = vec![0u8; len];
        input.read_exact(&mut request)?;
        let kind = ContentKind::from_u8(request[0]);
        let max_text_bytes = u64::from_le_bytes(request[1..9].try_into().unwrap()) as usize;
        // SAFETY: the bytes were produced by `OsStr::as_encoded_bytes` in the
        // parent process, which runs the same executable.
        let path = unsafe { OsString::from_encoded_bytes_unchecked(request[9..].to_vec()) };

        let result = match kind {
            Some(kind) => extract(Path::new(&path), kind, &ExtractOptions { max_text_bytes }),
            None => Err(ExtractError::Parse("unknown content kind".into())),
        };
        let (code, body) = match &result {
            Ok(text) => (0u8, text.as_bytes().to_vec()),
            Err(e) => (e.code(), e.to_string().into_bytes()),
        };
        output.write_all(&RESPONSE_MAGIC)?;
        output.write_all(&[code])?;
        output.write_all(&(body.len() as u32).to_le_bytes())?;
        output.write_all(&body)?;
        output.flush()?;
    }
}

// ---------------------------------------------------------------------------
// Parent side
// ---------------------------------------------------------------------------

fn encode_request(path: &Path, kind: ContentKind, options: &ExtractOptions) -> Vec<u8> {
    let path_bytes = path.as_os_str().as_encoded_bytes();
    let len = 9 + path_bytes.len();
    let mut out = Vec::with_capacity(4 + len);
    out.extend_from_slice(&(len as u32).to_le_bytes());
    out.push(kind as u8);
    out.extend_from_slice(&(options.max_text_bytes as u64).to_le_bytes());
    out.extend_from_slice(path_bytes);
    out
}

/// Read one response, skipping anything before the magic marker.
fn read_response(input: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut matched = 0;
    let mut byte = [0u8; 1];
    while matched < RESPONSE_MAGIC.len() {
        input.read_exact(&mut byte)?;
        if byte[0] == RESPONSE_MAGIC[matched] {
            matched += 1;
        } else if byte[0] == RESPONSE_MAGIC[0] {
            matched = 1;
        } else {
            matched = 0;
        }
    }
    let mut header = [0u8; 5];
    input.read_exact(&mut header)?;
    let len = u32::from_le_bytes(header[1..5].try_into().unwrap()) as usize;
    let mut body = vec![0u8; len];
    input.read_exact(&mut body)?;
    Ok((header[0], body))
}

struct Running {
    child: Child,
    stdin: ChildStdin,
    responses: Receiver<io::Result<(u8, Vec<u8>)>>,
    served: usize,
}

impl Running {
    fn spawn(exe: &Path) -> io::Result<Running> {
        let mut command = Command::new(exe);
        command
            .arg(WORKER_ARG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
            command.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
        }
        let mut child = command.spawn()?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let (tx, responses) = bounded(1);
        std::thread::Builder::new()
            .name("worker-reader".into())
            .spawn(move || {
                let mut stdout = BufReader::new(stdout);
                loop {
                    let response = read_response(&mut stdout);
                    let failed = response.is_err();
                    if tx.send(response).is_err() || failed {
                        break;
                    }
                }
            })?;
        Ok(Running {
            child,
            stdin,
            responses,
            served: 0,
        })
    }

    fn kill(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Let the worker finish by closing its input.
    fn retire(self) {
        let Running {
            mut child, stdin, ..
        } = self;
        drop(stdin);
        // Reap in the background; the worker exits as soon as it sees EOF.
        let _ = std::thread::Builder::new()
            .name("worker-reaper".into())
            .spawn(move || {
                let _ = child.wait();
            });
    }
}

/// Handle to one worker process. Not shared between threads: each extraction
/// thread owns its own client.
pub struct WorkerClient {
    exe: PathBuf,
    running: Option<Running>,
}

impl WorkerClient {
    pub fn new(exe: PathBuf) -> WorkerClient {
        WorkerClient { exe, running: None }
    }

    pub fn extract(
        &mut self,
        path: &Path,
        kind: ContentKind,
        options: &ExtractOptions,
        timeout: Duration,
    ) -> Result<String, ExtractError> {
        let request = encode_request(path, kind, options);
        // A worker that died while idle is detected when writing: retry once
        // with a fresh process.
        let mut attempts = 0;
        let mut running = loop {
            attempts += 1;
            let mut running = match self.running.take() {
                Some(running) => running,
                None => Running::spawn(&self.exe).map_err(ExtractError::Io)?,
            };
            match running
                .stdin
                .write_all(&request)
                .and_then(|_| running.stdin.flush())
            {
                Ok(()) => break running,
                Err(_) if attempts < 2 => running.kill(),
                Err(_) => {
                    running.kill();
                    return Err(ExtractError::Crashed);
                }
            }
        };
        match running.responses.recv_timeout(timeout) {
            Ok(Ok((code, body))) => {
                running.served += 1;
                if running.served >= RECYCLE_AFTER {
                    running.retire();
                } else {
                    self.running = Some(running);
                }
                let text = String::from_utf8(body)
                    .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
                if code == 0 {
                    Ok(text)
                } else {
                    Err(ExtractError::from_code(code, text))
                }
            }
            Ok(Err(_)) | Err(RecvTimeoutError::Disconnected) => {
                running.kill();
                Err(ExtractError::Crashed)
            }
            Err(RecvTimeoutError::Timeout) => {
                running.kill();
                Err(ExtractError::Timeout)
            }
        }
    }
}

impl Drop for WorkerClient {
    fn drop(&mut self) {
        if let Some(running) = self.running.take() {
            running.retire();
        }
    }
}

/// Time allowed for extracting one document of `size` bytes.
pub fn timeout_for(size: u64) -> Duration {
    let megabytes = size >> 20;
    Duration::from_secs((30 + megabytes * 2).min(300))
}

/// Extracts text either in-process or through a worker process.
pub struct Extractor {
    worker: Option<WorkerClient>,
}

impl Extractor {
    /// `worker_exe` is the executable to run as worker (normally
    /// `std::env::current_exe()`); `None` parses everything in-process.
    pub fn new(worker_exe: Option<PathBuf>) -> Extractor {
        Extractor {
            worker: worker_exe.map(WorkerClient::new),
        }
    }

    pub fn extract(
        &mut self,
        path: &Path,
        kind: ContentKind,
        options: &ExtractOptions,
        size: u64,
    ) -> Result<String, ExtractError> {
        match &mut self.worker {
            Some(worker) if kind.needs_isolation() => {
                worker.extract(path, kind, options, timeout_for(size))
            }
            _ => extract(path, kind, options),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn protocol_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let good = tmp.path().join("héllo wörld.txt");
        std::fs::write(&good, "some text").unwrap();
        let missing = tmp.path().join("missing.txt");
        let options = ExtractOptions {
            max_text_bytes: 1000,
        };

        let mut requests = Vec::new();
        requests.extend(encode_request(&good, ContentKind::Text, &options));
        requests.extend(encode_request(&missing, ContentKind::Text, &options));
        requests.extend(encode_request(&good, ContentKind::Pdf, &options));
        let mut responses = Vec::new();
        serve(&mut Cursor::new(requests), &mut responses).unwrap();

        // Stray output before a response is skipped.
        let mut stream = b"noise \xA7 more noise \xA7A".to_vec();
        stream.extend(responses);
        let mut stream = Cursor::new(stream);
        let (code, body) = read_response(&mut stream).unwrap();
        assert_eq!((code, body.as_slice()), (0, b"some text".as_slice()));
        let (code, body) = read_response(&mut stream).unwrap();
        assert!(matches!(
            ExtractError::from_code(code, String::from_utf8(body).unwrap()),
            ExtractError::Io(_)
        ));
        let (code, _) = read_response(&mut stream).unwrap();
        assert_ne!(code, 0, "a text file is not a valid PDF");
        assert!(read_response(&mut stream).is_err());
    }

    #[test]
    fn malformed_requests_end_the_session() {
        let mut out = Vec::new();
        assert!(serve(&mut Cursor::new(vec![1, 0, 0, 0, 7]), &mut out).is_err());
        assert!(serve(&mut Cursor::new(vec![0xff, 0xff, 0xff, 0xff]), &mut out).is_err());
        assert!(serve(&mut Cursor::new(vec![20, 0, 0, 0, 1, 2]), &mut out).is_err());
        assert!(serve(&mut Cursor::new(Vec::new()), &mut out).is_ok());
        assert!(out.is_empty());
    }

    #[test]
    fn in_process_extractor() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.txt");
        std::fs::write(&file, "plain").unwrap();
        let mut extractor = Extractor::new(None);
        let text = extractor
            .extract(&file, ContentKind::Text, &ExtractOptions::default(), 5)
            .unwrap();
        assert_eq!(text, "plain");
    }

    #[test]
    fn missing_worker_executable_is_an_error() {
        let mut client = WorkerClient::new(PathBuf::from("/nonexistent/anything-worker"));
        let result = client.extract(
            Path::new("x.pdf"),
            ContentKind::Pdf,
            &ExtractOptions::default(),
            Duration::from_secs(1),
        );
        assert!(matches!(result, Err(ExtractError::Io(_))));
    }

    #[test]
    fn timeouts_scale_with_size() {
        assert_eq!(timeout_for(0), Duration::from_secs(30));
        assert_eq!(timeout_for(10 << 20), Duration::from_secs(50));
        assert_eq!(timeout_for(10 << 30), Duration::from_secs(300));
    }
}
