//! Anonymous FTP download for the sources that the DATASUS publishes only on
//! its FTP server (ADR 0010). The transport is plain text (no TLS), so the
//! callers pin the SHA-256 of what they get.

use crate::source_limits::{BoxError, LimitExceeded};
use std::{
    io::Read,
    net::{Shutdown, TcpStream},
    time::{Duration, Instant},
};
use suppaftp::{FtpError, FtpStream, Mode, types::FileType};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const IO_TIMEOUT: Duration = Duration::from_secs(180);
const DEFAULT_PORT: u16 = 21;
/// The whole download (connection, login and body), per attempt. The timeouts
/// above bound each read, so a server that sends one byte every few minutes
/// would never trip them.
pub const TOTAL_TIMEOUT: Duration = Duration::from_secs(600);

/// Downloads `url` (an `ftp://host[:port]/path` without credentials) as an
/// anonymous user, in passive mode and binary type, and returns the bytes.
///
/// `limit` bounds the file: a `SIZE` reply above it fails before the transfer,
/// and a body that grows past it (the server may lie, or have no `SIZE`) fails as
/// soon as one byte more than the limit has been read. Both fail with a
/// [`LimitExceeded`] on the top of the error, so the retry loop of the caller
/// does not try again. A timeout or a reset is an `io::Error`, which it does.
/// A download that takes more than [`TOTAL_TIMEOUT`] fails with a plain-text
/// error, which the retry loop does not try again either.
pub fn download(name: &str, url: &str, limit: u64) -> Result<Vec<u8>, BoxError> {
    download_within(name, url, limit, TOTAL_TIMEOUT)
}

/// [`download`] with an explicit total time, for the tests.
fn download_within(
    name: &str,
    url: &str,
    limit: u64,
    total: Duration,
) -> Result<Vec<u8>, BoxError> {
    let started = Instant::now();
    let too_slow = || -> BoxError {
        format!(
            "{name}: o download por FTP passou de {} s (prazo total); a fonte está lenta ou parada",
            total.as_secs()
        )
        .into()
    };
    let remaining = || {
        total
            .checked_sub(started.elapsed())
            .filter(|left| !left.is_zero())
    };
    let parsed = reqwest::Url::parse(url)?;
    if parsed.scheme() != "ftp" || !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(format!(
            "{name}: endereço FTP fora do permitido (esperado ftp://host/caminho, sem credenciais)"
        )
        .into());
    }
    let path = parsed.path();
    let addresses = parsed.socket_addrs(|| Some(DEFAULT_PORT))?;
    let mut last_error = None;
    let mut control = None;
    for address in addresses {
        match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
            Ok(stream) => {
                control = Some(stream);
                break;
            }
            Err(error) => last_error = Some(error),
        }
    }
    let control = control.ok_or_else(|| {
        last_error.unwrap_or_else(|| std::io::Error::other("o endereço FTP não resolveu"))
    })?;
    control.set_read_timeout(Some(IO_TIMEOUT.min(total)))?;
    control.set_write_timeout(Some(IO_TIMEOUT.min(total)))?;
    let control_handle = control.try_clone()?;
    let mut ftp = FtpStream::connect_with_stream(control)
        .map_err(convert)?
        .passive_stream_builder(|address| {
            let data = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT)
                .map_err(FtpError::ConnectionError)?;
            data.set_read_timeout(Some(IO_TIMEOUT))
                .and_then(|()| data.set_write_timeout(Some(IO_TIMEOUT)))
                .map_err(FtpError::ConnectionError)?;
            Ok(data)
        });
    ftp.set_mode(Mode::Passive);
    // The data connection goes to the host of the control connection, never to
    // the address a (possibly private or hostile) PASV reply names.
    ftp.set_passive_nat_workaround(true);
    ftp.login("anonymous", "anonymous@").map_err(convert)?;
    ftp.transfer_type(FileType::Binary).map_err(convert)?;
    if remaining().is_none() {
        return Err(too_slow());
    }
    // A server without `SIZE` is fine: the body is bounded anyway.
    if let Ok(size) = ftp.size(path)
        && size as u64 > limit
    {
        return Err(LimitExceeded::download(
            name,
            "bytes declarados (SIZE do FTP)",
            size as u64,
            limit,
        )
        .into());
    }
    let mut stream = ftp.retr_as_stream(path).map_err(convert)?;
    let mut body = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    // Dropping the stream of an unfinished transfer waits for the reply of the
    // server on the control connection. After a failure both connections are
    // shut first, so that the drop does not wait for a server that is stuck.
    let data_handle = stream.get_ref().get_ref().try_clone()?;
    let abort = || {
        let _ = data_handle.shutdown(Shutdown::Both);
        let _ = control_handle.shutdown(Shutdown::Both);
    };
    while body.len() as u64 <= limit {
        let Some(left) = remaining() else {
            abort();
            return Err(too_slow());
        };
        // The wait for one read never goes past the total time.
        let _ = stream
            .get_ref()
            .get_ref()
            .set_read_timeout(Some(IO_TIMEOUT.min(left)));
        let wanted = chunk.len().min((limit + 1 - body.len() as u64) as usize);
        match stream.read(&mut chunk[..wanted]) {
            Ok(0) => break,
            Ok(count) => body.extend_from_slice(&chunk[..count]),
            Err(error) => {
                let timed_out = matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                );
                abort();
                if (timed_out && left < IO_TIMEOUT) || remaining().is_none() {
                    return Err(too_slow());
                }
                return Err(error.into());
            }
        }
    }
    if body.len() as u64 > limit {
        // Close the data connection first: the server then ends the transfer
        // and the control connection is not left waiting for a 226.
        let _ = stream.get_ref().get_ref().shutdown(Shutdown::Both);
        drop(stream);
        return Err(LimitExceeded::download(
            name,
            "bytes recebidos (ao menos)",
            body.len() as u64,
            limit,
        )
        .into());
    }
    stream.finish().map_err(convert)?;
    let _ = ftp.quit();
    Ok(body)
}

/// A transport failure stays an `io::Error` (the retry loop knows which kinds
/// to try again); a refusal of the server is an error with its own text.
fn convert(error: FtpError) -> BoxError {
    match error {
        FtpError::ConnectionError(error) => error.into(),
        other => other.to_string().into(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::thread::JoinHandle;

    /// A one-session FTP server on a thread. It answers by verb:
    /// 220, USER 331, PASS 230, TYPE 200, SIZE 213 (`size_reply`, `None` for a
    /// 550), PASV 227, RETR 150 + `body` on the data connection + 226. It
    /// returns the commands it saw.
    pub(crate) fn server(
        body: Vec<u8>,
        size_reply: Option<usize>,
    ) -> (String, JoinHandle<Vec<String>>) {
        server_pausing(body, size_reply, None)
    }

    /// [`server`] that sends the first byte of the body, waits `pause` and
    /// only then sends the rest.
    fn server_pausing(
        body: Vec<u8>,
        size_reply: Option<usize>,
        pause: Option<Duration>,
    ) -> (String, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ftp://{}/pub/file.zip", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (control, _) = listener.accept().unwrap();
            control
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut writer = control.try_clone().unwrap();
            let mut reader = BufReader::new(control);
            let mut seen = Vec::new();
            let mut data_listener = None;
            let _ = writer.write_all(b"220 ready\r\n");
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                let line = line.trim_end().to_string();
                seen.push(line.clone());
                let verb = line.split(' ').next().unwrap_or("").to_ascii_uppercase();
                let reply = match verb.as_str() {
                    "USER" => "331 password please\r\n".to_string(),
                    "PASS" => "230 logged in\r\n".to_string(),
                    "TYPE" => "200 type set\r\n".to_string(),
                    "SIZE" => match size_reply {
                        Some(size) => format!("213 {size}\r\n"),
                        None => "550 no size\r\n".to_string(),
                    },
                    "PASV" => {
                        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                        let port = listener.local_addr().unwrap().port();
                        data_listener = Some(listener);
                        format!(
                            "227 Entering Passive Mode (10,9,9,9,{},{})\r\n",
                            port >> 8,
                            port & 255
                        )
                    }
                    "RETR" => {
                        let (mut data, _) = data_listener.take().unwrap().accept().unwrap();
                        let _ = writer.write_all(b"150 opening\r\n");
                        // The client may close early on a limit: not an error here.
                        match pause {
                            Some(pause) => {
                                let _ = data.write_all(&body[..1]);
                                let _ = data.flush();
                                std::thread::sleep(pause);
                                let _ = data.write_all(&body[1..]);
                            }
                            None => {
                                let _ = data.write_all(&body);
                            }
                        }
                        drop(data);
                        "226 done\r\n".to_string()
                    }
                    "QUIT" => {
                        let _ = writer.write_all(b"221 bye\r\n");
                        break;
                    }
                    _ => "502 not implemented\r\n".to_string(),
                };
                let _ = writer.write_all(reply.as_bytes());
            }
            seen
        });
        (url, handle)
    }

    #[test]
    fn downloads_the_file_in_binary_passive_mode_as_anonymous() {
        let body: Vec<u8> = (0..=255u8).cycle().take(70_000).collect();
        let (url, handle) = server(body.clone(), Some(body.len()));
        let got = download("cid10_sim", &url, 100_000).unwrap();
        assert_eq!(got, body);
        let seen = handle.join().unwrap();
        assert_eq!(seen[0], "USER anonymous");
        assert!(seen.contains(&"TYPE I".to_string()));
        assert!(seen.contains(&"RETR /pub/file.zip".to_string()));
        assert!(seen.contains(&"PASV".to_string()));
    }

    #[test]
    fn a_download_that_passes_the_total_time_fails_with_a_clear_error_that_is_not_retried() {
        let (url, handle) = server_pausing(vec![5; 1000], Some(1000), Some(Duration::from_secs(3)));
        let started = Instant::now();
        let error =
            download_within("cid10_sim", &url, 10_000, Duration::from_millis(400)).unwrap_err();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        assert!(error.to_string().contains("prazo total"), "{error}");
        assert!(error.to_string().contains("cid10_sim"), "{error}");
        // Not a limit and not an `io::Error`: the retry loop gives up at once.
        assert!(!error.is::<LimitExceeded>() && !error.is::<std::io::Error>());
        handle.join().unwrap();
    }

    #[test]
    fn a_slow_download_inside_the_total_time_completes() {
        let (url, handle) =
            server_pausing(vec![5; 1000], Some(1000), Some(Duration::from_millis(200)));
        let got = download_within("cid10_sim", &url, 10_000, Duration::from_secs(10)).unwrap();
        assert_eq!(got.len(), 1000);
        handle.join().unwrap();
    }

    #[test]
    fn the_size_reply_over_the_limit_fails_before_the_transfer() {
        let (url, handle) = server(vec![0; 100], Some(100));
        let error = download("cid10_sim", &url, 10).unwrap_err();
        let exceeded = error.downcast_ref::<LimitExceeded>().expect("a limit");
        assert_eq!((exceeded.found, exceeded.limit), (100, 10));
        let seen = handle.join().unwrap();
        assert!(!seen.iter().any(|line| line.starts_with("RETR")));
    }

    #[test]
    fn the_body_over_the_limit_fails_even_when_size_is_missing_or_lies() {
        for size_reply in [None, Some(5)] {
            let (url, handle) = server(vec![7; 1000], size_reply);
            let error = download("cid10_sim", &url, 50).unwrap_err();
            let exceeded = error.downcast_ref::<LimitExceeded>().expect("a limit");
            assert_eq!(exceeded.limit, 50);
            assert!(exceeded.found > 50);
            handle.join().unwrap();
        }
    }

    #[test]
    fn a_refusal_of_the_server_is_an_error_that_is_not_a_limit() {
        // The server answers 502 to every verb it does not know: a missing
        // listener makes the data connection fail, so use a closed port.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ftp://{}/x.zip", listener.local_addr().unwrap());
        drop(listener);
        let error = download("cid10_sim", &url, 10).unwrap_err();
        assert!(!error.is::<LimitExceeded>());
        assert!(error.is::<std::io::Error>(), "{error:?}");
    }

    #[test]
    fn only_plain_ftp_without_credentials_is_accepted() {
        for url in [
            "http://127.0.0.1/x.zip",
            "ftp://user:pass@127.0.0.1/x.zip",
            "ftp://user@127.0.0.1/x.zip",
        ] {
            let error = download("cid10_sim", url, 10).unwrap_err();
            assert!(error.to_string().contains("fora do permitido"), "{url}");
        }
    }

    /// The real FTP server of the DATASUS: `cargo test -- --ignored --exact
    /// ftp::tests::the_real_sim_file_downloads_within_its_limit`.
    #[test]
    #[ignore = "needs the network (ftp.datasus.gov.br, port 21, passive mode)"]
    fn the_real_sim_file_downloads_within_its_limit() {
        let started = std::time::Instant::now();
        let bytes = download(
            "cid10_sim",
            crate::downloads::CID10_SIM,
            crate::source_limits::download_limit("cid10_sim"),
        )
        .unwrap();
        eprintln!("{} bytes in {:?}", bytes.len(), started.elapsed());
        assert!(bytes.starts_with(b"PK"));
    }
}
