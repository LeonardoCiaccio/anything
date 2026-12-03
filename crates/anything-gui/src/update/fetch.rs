//! Fetching what a release publishes.
//!
//! Only `https` addresses are fetched, also after a redirection, with the
//! certificates that the system trusts and through the proxy that the
//! system or the environment names. Nothing is sent but the request itself:
//! no cookies, no identifier, and as `User-Agent` the name and version of
//! this program.

use std::fmt;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::feed::is_https;

/// Why something could not be fetched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchError {
    /// The address is not one that is fetched.
    Refused,
    /// There is no such file (HTTP 404).
    NotFound,
    /// The server answered with another error.
    Status(u16),
    /// The file is not of the size it was said to be, or larger than it
    /// may be.
    Size,
    /// The server did not show a certificate that this computer trusts.
    Untrusted(String),
    /// The server could not be reached, or the connection broke.
    Network(String),
    /// What arrived could not be kept.
    Disk(String),
    Cancelled,
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FetchError::Refused => write!(f, "the address is not an https address"),
            FetchError::NotFound => write!(f, "the server has no such file"),
            FetchError::Status(code) => write!(f, "the server answered with error {code}"),
            FetchError::Size => write!(f, "the file does not have the size it should have"),
            FetchError::Untrusted(why) => {
                write!(
                    f,
                    "the server did not prove that it is the right one ({why})"
                )
            }
            FetchError::Network(why) => write!(f, "the server could not be reached ({why})"),
            FetchError::Disk(why) => write!(f, "the download could not be written ({why})"),
            FetchError::Cancelled => write!(f, "cancelled"),
        }
    }
}

/// Where releases are fetched from.
pub trait Source: Send + Sync {
    /// A small file, whole. It is an error for it to be longer than `limit`.
    fn get(&self, url: &str, limit: u64) -> Result<Vec<u8>, FetchError>;

    /// A file of exactly `size` bytes, handed over piece by piece. Stops
    /// with [`FetchError::Cancelled`] soon after `cancel` is set.
    fn download(
        &self,
        url: &str,
        size: u64,
        cancel: &AtomicBool,
        piece: &mut dyn FnMut(&[u8]) -> std::io::Result<()>,
    ) -> Result<(), FetchError>;
}

/// The network.
pub struct Https {
    agent: ureq::Agent,
    /// For the tests, which have no certificate to show: also plain
    /// `http` from this computer itself.
    #[cfg(test)]
    this_computer: bool,
}

/// How long a server may take to answer, and to send the next piece.
const PATIENCE: Duration = Duration::from_secs(30);
/// How long a small file may take altogether.
const SMALL_FILE: Duration = Duration::from_secs(60);

impl Https {
    pub fn new() -> Https {
        Https {
            agent: Self::agent(true),
            #[cfg(test)]
            this_computer: false,
        }
    }

    #[cfg(test)]
    pub fn also_this_computer() -> Https {
        Https {
            agent: Self::agent(false),
            this_computer: true,
        }
    }

    fn agent(https_only: bool) -> ureq::Agent {
        use ureq::tls::{RootCerts, TlsConfig};
        let config = ureq::Agent::config_builder()
            // Also for where a redirection leads.
            .https_only(https_only)
            .max_redirects(5)
            .user_agent(concat!("anything/", env!("CARGO_PKG_VERSION")))
            .timeout_resolve(Some(PATIENCE))
            .timeout_connect(Some(PATIENCE))
            .timeout_recv_response(Some(PATIENCE))
            .timeout_per_read(Some(PATIENCE))
            .tls_config(
                TlsConfig::builder()
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .build();
        ureq::Agent::new_with_config(config)
    }

    fn allowed(&self, url: &str) -> bool {
        #[cfg(test)]
        if self.this_computer && url.starts_with("http://127.0.0.1:") {
            return true;
        }
        is_https(url)
    }
}

fn failure(error: ureq::Error) -> FetchError {
    match error {
        ureq::Error::StatusCode(404) => FetchError::NotFound,
        ureq::Error::StatusCode(code) => FetchError::Status(code),
        ureq::Error::BodyExceedsLimit(_) => FetchError::Size,
        ureq::Error::RequireHttpsOnly(_) => FetchError::Refused,
        other => {
            // A certificate that is not accepted arrives as one of several
            // kinds of error, depending on where in the connection it is
            // noticed; what they have in common is that they say so.
            let why = other.to_string();
            if why.to_ascii_lowercase().contains("certificate") {
                FetchError::Untrusted(why)
            } else {
                FetchError::Network(why)
            }
        }
    }
}

impl Source for Https {
    fn get(&self, url: &str, limit: u64) -> Result<Vec<u8>, FetchError> {
        if !self.allowed(url) {
            return Err(FetchError::Refused);
        }
        let response = self
            .agent
            .get(url)
            .config()
            .timeout_global(Some(SMALL_FILE))
            .build()
            .call()
            .map_err(failure)?;
        response
            .into_body()
            .into_with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(failure)
    }

    fn download(
        &self,
        url: &str,
        size: u64,
        cancel: &AtomicBool,
        piece: &mut dyn FnMut(&[u8]) -> std::io::Result<()>,
    ) -> Result<(), FetchError> {
        if !self.allowed(url) {
            return Err(FetchError::Refused);
        }
        let response = self.agent.get(url).call().map_err(failure)?;
        if response
            .body()
            .content_length()
            .is_some_and(|length| length != size)
        {
            return Err(FetchError::Size);
        }
        let mut reader = response.into_body().into_reader();
        let mut buffer = vec![0u8; 64 * 1024];
        let mut received = 0u64;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(FetchError::Cancelled);
            }
            let read = match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => read,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(FetchError::Network(e.to_string())),
            };
            received += read as u64;
            if received > size {
                return Err(FetchError::Size);
            }
            piece(&buffer[..read]).map_err(|e| FetchError::Disk(e.to_string()))?;
        }
        if received != size {
            return Err(FetchError::Size);
        }
        Ok(())
    }
}

#[cfg(test)]
pub mod testing {
    //! A web server for the tests, and a source without any network.

    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::{FetchError, Source};

    /// What the server answers for a path.
    #[derive(Clone)]
    pub enum Answer {
        /// The file.
        File(Vec<u8>),
        /// The file, without saying how long it is.
        Unsized(Vec<u8>),
        /// A header that promises `0` bytes and then these.
        Lie(u64, Vec<u8>),
        /// Go and look there.
        Redirect(String),
        Status(u16),
        /// The file, with a pause after every piece of this many bytes.
        Slowly(Vec<u8>, usize),
    }

    pub struct Server {
        pub base: String,
        answers: Arc<Mutex<HashMap<String, Answer>>>,
        pub requests: Arc<Mutex<Vec<String>>>,
        /// The headers of the latest request, in lower case.
        pub headers: Arc<Mutex<Vec<String>>>,
        stop: Arc<AtomicBool>,
        port: u16,
    }

    impl Server {
        pub fn start() -> Server {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = Server {
                base: format!("http://127.0.0.1:{port}"),
                answers: Arc::default(),
                requests: Arc::default(),
                headers: Arc::default(),
                stop: Arc::default(),
                port,
            };
            let (answers, requests, headers, stop) = (
                server.answers.clone(),
                server.requests.clone(),
                server.headers.clone(),
                server.stop.clone(),
            );
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let Ok(stream) = stream else { continue };
                    let (answers, requests, headers) =
                        (answers.clone(), requests.clone(), headers.clone());
                    std::thread::spawn(move || {
                        let _ = serve(stream, &answers, &requests, &headers);
                    });
                }
            });
            server
        }

        pub fn put(&self, path: &str, answer: Answer) {
            self.answers
                .lock()
                .unwrap()
                .insert(path.to_string(), answer);
        }

        pub fn url(&self, path: &str) -> String {
            format!("{}{path}", self.base)
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            let _ = TcpStream::connect(("127.0.0.1", self.port));
        }
    }

    fn serve(
        mut stream: TcpStream,
        answers: &Mutex<HashMap<String, Answer>>,
        requests: &Mutex<Vec<String>>,
        headers: &Mutex<Vec<String>>,
    ) -> std::io::Result<()> {
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut first = String::new();
        reader.read_line(&mut first)?;
        let mut seen = Vec::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 || line.trim().is_empty() {
                break;
            }
            seen.push(line.trim().to_ascii_lowercase());
        }
        let path = first.split(' ').nth(1).unwrap_or("").to_string();
        if path.is_empty() {
            return Ok(());
        }
        requests.lock().unwrap().push(path.clone());
        *headers.lock().unwrap() = seen;
        let answer = answers.lock().unwrap().get(&path).cloned();
        let head = |status: &str, more: &str| {
            format!("HTTP/1.1 {status}\r\nConnection: close\r\n{more}\r\n")
        };
        match answer {
            None => stream.write_all(head("404 Not Found", "Content-Length: 0\r\n").as_bytes()),
            Some(Answer::Status(code)) => stream
                .write_all(head(&format!("{code} Something"), "Content-Length: 0\r\n").as_bytes()),
            Some(Answer::Redirect(to)) => stream.write_all(
                head(
                    "302 Found",
                    &format!("Location: {to}\r\nContent-Length: 0\r\n"),
                )
                .as_bytes(),
            ),
            Some(Answer::File(body)) => {
                stream.write_all(
                    head("200 OK", &format!("Content-Length: {}\r\n", body.len())).as_bytes(),
                )?;
                stream.write_all(&body)
            }
            Some(Answer::Unsized(body)) => {
                stream.write_all(head("200 OK", "").as_bytes())?;
                stream.write_all(&body)
            }
            Some(Answer::Lie(length, body)) => {
                stream.write_all(
                    head("200 OK", &format!("Content-Length: {length}\r\n")).as_bytes(),
                )?;
                stream.write_all(&body)
            }
            Some(Answer::Slowly(body, piece)) => {
                stream.write_all(
                    head("200 OK", &format!("Content-Length: {}\r\n", body.len())).as_bytes(),
                )?;
                for piece in body.chunks(piece) {
                    stream.write_all(piece)?;
                    stream.flush()?;
                    std::thread::sleep(Duration::from_millis(40));
                }
                Ok(())
            }
        }
    }

    /// Files by address, with no network at all.
    #[derive(Default)]
    pub struct Shelf {
        files: Mutex<HashMap<String, Vec<u8>>>,
        /// How many times anything was asked for.
        pub asked: AtomicUsize,
        /// Fail every request this way.
        pub broken: Mutex<Option<FetchError>>,
        /// Called between the pieces of a download.
        #[allow(clippy::type_complexity)]
        pub between: Mutex<Option<Box<dyn Fn() + Send>>>,
    }

    impl Shelf {
        pub fn put(&self, url: &str, data: &[u8]) {
            self.files
                .lock()
                .unwrap()
                .insert(url.to_string(), data.to_vec());
        }

        pub fn remove(&self, url: &str) {
            self.files.lock().unwrap().remove(url);
        }

        fn find(&self, url: &str) -> Result<Vec<u8>, FetchError> {
            self.asked.fetch_add(1, Ordering::Relaxed);
            if let Some(error) = &*self.broken.lock().unwrap() {
                return Err(error.clone());
            }
            self.files
                .lock()
                .unwrap()
                .get(url)
                .cloned()
                .ok_or(FetchError::NotFound)
        }
    }

    impl Source for Shelf {
        fn get(&self, url: &str, limit: u64) -> Result<Vec<u8>, FetchError> {
            let data = self.find(url)?;
            if data.len() as u64 > limit {
                return Err(FetchError::Size);
            }
            Ok(data)
        }

        fn download(
            &self,
            url: &str,
            size: u64,
            cancel: &AtomicBool,
            piece: &mut dyn FnMut(&[u8]) -> std::io::Result<()>,
        ) -> Result<(), FetchError> {
            let data = self.find(url)?;
            if data.len() as u64 != size {
                return Err(FetchError::Size);
            }
            for part in data.chunks(data.len().div_ceil(4).max(1)) {
                if cancel.load(Ordering::Relaxed) {
                    return Err(FetchError::Cancelled);
                }
                piece(part).map_err(|e| FetchError::Disk(e.to_string()))?;
                if let Some(between) = &*self.between.lock().unwrap() {
                    between();
                }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{Answer, Server};
    use super::*;
    use crate::update::feed::MANIFEST_LIMIT;

    fn collect(source: &Https, url: &str, size: u64) -> Result<Vec<u8>, FetchError> {
        let mut data = Vec::new();
        source.download(url, size, &AtomicBool::new(false), &mut |piece| {
            data.extend_from_slice(piece);
            Ok(())
        })?;
        Ok(data)
    }

    #[test]
    fn only_https_is_fetched() {
        let server = Server::start();
        server.put("/file", Answer::File(b"content".to_vec()));
        let source = Https::new();
        for url in [
            server.url("/file"),
            "http://example.org/latest.json".to_string(),
            "ftp://example.org/latest.json".to_string(),
            "file:///etc/hostname".to_string(),
            "/etc/hostname".to_string(),
            String::new(),
        ] {
            assert_eq!(source.get(&url, 100), Err(FetchError::Refused), "{url}");
            assert_eq!(collect(&source, &url, 7), Err(FetchError::Refused), "{url}");
        }
        assert!(server.requests.lock().unwrap().is_empty());
    }

    #[test]
    fn small_files() {
        let server = Server::start();
        server.put("/file", Answer::File(b"content".to_vec()));
        server.put("/unsized", Answer::Unsized(b"content".to_vec()));
        server.put("/moved", Answer::Redirect("/file".to_string()));
        server.put("/gone", Answer::Status(410));
        server.put("/broken", Answer::Status(500));
        let source = Https::also_this_computer();
        assert_eq!(source.get(&server.url("/file"), 100).unwrap(), b"content");
        assert_eq!(source.get(&server.url("/file"), 7).unwrap(), b"content");
        assert_eq!(source.get(&server.url("/unsized"), 7).unwrap(), b"content");
        assert_eq!(source.get(&server.url("/moved"), 100).unwrap(), b"content");
        // Too long, with and without the server saying so beforehand.
        assert_eq!(source.get(&server.url("/file"), 6), Err(FetchError::Size));
        assert_eq!(
            source.get(&server.url("/unsized"), 6),
            Err(FetchError::Size)
        );
        assert_eq!(
            source.get(&server.url("/nothing"), 100),
            Err(FetchError::NotFound)
        );
        assert_eq!(
            source.get(&server.url("/gone"), 100),
            Err(FetchError::Status(410))
        );
        assert_eq!(
            source.get(&server.url("/broken"), 100),
            Err(FetchError::Status(500))
        );
    }

    #[test]
    fn nothing_is_sent_but_the_request() {
        let server = Server::start();
        server.put("/file", Answer::File(b"content".to_vec()));
        let source = Https::also_this_computer();
        source.get(&server.url("/file"), 100).unwrap();
        let headers = server.headers.lock().unwrap().clone();
        let agent = format!("user-agent: anything/{}", env!("CARGO_PKG_VERSION"));
        assert!(headers.contains(&agent), "{headers:?}");
        for header in &headers {
            let name = header.split(':').next().unwrap();
            assert!(
                [
                    "host",
                    "user-agent",
                    "accept",
                    "accept-encoding",
                    "connection"
                ]
                .contains(&name),
                "{header}"
            );
        }
    }

    #[test]
    fn what_went_wrong_is_told_apart() {
        let io = |text: &str| ureq::Error::Io(std::io::Error::other(text.to_string()));
        assert_eq!(failure(ureq::Error::StatusCode(404)), FetchError::NotFound);
        assert_eq!(
            failure(ureq::Error::StatusCode(503)),
            FetchError::Status(503)
        );
        assert!(matches!(
            failure(io("invalid peer certificate: UnknownIssuer")),
            FetchError::Untrusted(_)
        ));
        assert!(matches!(
            failure(io("connection refused")),
            FetchError::Network(_)
        ));
        let said = failure(io("invalid peer certificate: Expired")).to_string();
        assert!(
            said.starts_with("the server did not prove that it is the right one"),
            "{said}"
        );
    }

    /// The feed as it is, over the network and with the certificates that
    /// this system trusts. Only where the environment says that there is a
    /// network to use: `ANYTHING_TEST_NETWORK=1`.
    #[test]
    fn the_real_feed_can_be_asked() {
        if std::env::var_os("ANYTHING_TEST_NETWORK").is_none() {
            eprintln!("skipped: ANYTHING_TEST_NETWORK is not set");
            return;
        }
        let source = Https::new();
        // Whether there is a release to be found is not the question; that
        // the server was reached and believed is.
        match source.get(crate::update::FEED, MANIFEST_LIMIT) {
            Ok(_) | Err(FetchError::NotFound) | Err(FetchError::Status(_)) => {}
            Err(other) => panic!("{}: {other}", crate::update::FEED),
        }
        // Servers that are kept for the purpose of showing a certificate
        // that must not be accepted: nothing they say is listened to. (If
        // they cannot be reached at all, that is no answer either.)
        for url in [
            "https://self-signed.badssl.com/",
            "https://wrong.host.badssl.com/",
            "https://expired.badssl.com/",
        ] {
            match source.get(url, MANIFEST_LIMIT) {
                Err(FetchError::Untrusted(_)) | Err(FetchError::Network(_)) => {}
                other => panic!("{url}: {other:?}"),
            }
        }
    }

    #[test]
    fn a_server_that_is_not_there() {
        // A port that nothing listens on.
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let source = Https::also_this_computer();
        let url = format!("http://127.0.0.1:{port}/file");
        assert!(matches!(source.get(&url, 100), Err(FetchError::Network(_))));
        assert!(matches!(
            collect(&source, &url, 7),
            Err(FetchError::Network(_))
        ));
    }

    #[test]
    fn downloads_have_the_size_they_were_said_to_have() {
        let server = Server::start();
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        server.put("/file", Answer::File(data.clone()));
        server.put("/unsized", Answer::Unsized(data.clone()));
        server.put("/moved", Answer::Redirect("/file".to_string()));
        server.put(
            "/short",
            Answer::Lie(data.len() as u64, data[..1000].to_vec()),
        );
        let source = Https::also_this_computer();
        let size = data.len() as u64;
        assert_eq!(collect(&source, &server.url("/file"), size).unwrap(), data);
        assert_eq!(
            collect(&source, &server.url("/unsized"), size).unwrap(),
            data
        );
        assert_eq!(collect(&source, &server.url("/moved"), size).unwrap(), data);
        // Longer or shorter than announced by the release.
        for wrong in [size - 1, size + 1, 1, size * 2] {
            assert_eq!(
                collect(&source, &server.url("/file"), wrong),
                Err(FetchError::Size)
            );
            assert_eq!(
                collect(&source, &server.url("/unsized"), wrong),
                Err(FetchError::Size),
                "{wrong}"
            );
        }
        // The connection ends before the file does.
        assert!(collect(&source, &server.url("/short"), size).is_err());
        assert_eq!(
            collect(&source, &server.url("/nothing"), size),
            Err(FetchError::NotFound)
        );
    }

    #[test]
    fn a_download_can_be_called_off() {
        let server = Server::start();
        server.put("/file", Answer::Slowly(vec![7u8; 400_000], 20_000));
        let source = Https::also_this_computer();
        let cancel = AtomicBool::new(false);
        let mut received = 0usize;
        let result = source.download(&server.url("/file"), 400_000, &cancel, &mut |piece| {
            received += piece.len();
            if received >= 60_000 {
                cancel.store(true, Ordering::Relaxed);
            }
            Ok(())
        });
        assert_eq!(result, Err(FetchError::Cancelled));
        assert!(received < 400_000);
    }

    #[test]
    fn a_piece_that_cannot_be_kept_ends_the_download() {
        let server = Server::start();
        server.put("/file", Answer::File(vec![7u8; 100_000]));
        let source = Https::also_this_computer();
        let result = source.download(
            &server.url("/file"),
            100_000,
            &AtomicBool::new(false),
            &mut |_| Err(std::io::Error::other("the disk is full")),
        );
        assert!(matches!(result, Err(FetchError::Disk(why)) if why.contains("the disk is full")));
    }
}
