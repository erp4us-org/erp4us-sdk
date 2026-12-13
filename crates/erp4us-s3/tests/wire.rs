use erp4us_s3::{ConfigError, PutMode, Settings, Storage, StorageError};
use std::{path::Path, sync::Arc, time::Duration};
use tempfile::NamedTempFile;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time::timeout,
};

const KEY: &str = "scope/v1/a b+%/é";
const WIRE_PATH: &str = "/fixture-bucket/scope/v1/a%20b%2B%25/%C3%A9";
const SECRET: &str = "synthetic-secret-for-wire-tests";
const ACCESS: &str = "synthetic-access";
const DEADLINE: Duration = Duration::from_secs(3);

fn settings<'a>(endpoint: &'a str, secret: &'a Path) -> Settings<'a> {
    Settings {
        endpoint,
        bucket: "fixture-bucket",
        region: "garage",
        access_key_id: ACCESS,
        secret_access_key_file: secret,
        max_object_bytes: 8,
        connect_timeout: Duration::from_millis(250),
        operation_timeout: DEADLINE,
    }
}

fn secret_file(bytes: &[u8]) -> NamedTempFile {
    let file = NamedTempFile::new().unwrap();
    std::fs::write(file.path(), bytes).unwrap();
    file
}

#[test]
fn operator_configuration_rejects_unsafe_values_without_echoing_them() {
    let secret = secret_file(format!("{SECRET}\r\n").as_bytes());
    for endpoint in [
        "ftp://storage",
        "https://",
        "http://user:password@storage",
        "http://storage/bucket",
        "http://storage/?query=value",
        "http://storage/#fragment",
        "http://storage\\another",
        "https://storage:0",
        "https://storage:65536",
    ] {
        let error = Storage::from_secret_file(&settings(endpoint, secret.path())).unwrap_err();
        assert_eq!(error, ConfigError::Endpoint);
        assert!(!format!("{error} {error:?}").contains(endpoint));
    }
    let base = settings("https://storage:3900/", secret.path());
    for (settings, expected) in [
        (
            Settings {
                bucket: "A",
                ..base
            },
            ConfigError::Bucket,
        ),
        (
            Settings {
                region: "bad region",
                ..base
            },
            ConfigError::Region,
        ),
        (
            Settings {
                access_key_id: "bad/id",
                ..base
            },
            ConfigError::AccessKey,
        ),
        (
            Settings {
                max_object_bytes: 0,
                ..base
            },
            ConfigError::Limits,
        ),
        (
            Settings {
                operation_timeout: Duration::ZERO,
                ..base
            },
            ConfigError::Limits,
        ),
    ] {
        assert_eq!(Storage::from_secret_file(&settings).unwrap_err(), expected);
    }
    let client = Storage::from_secret_file(&base).unwrap();
    for value in [SECRET, ACCESS, "fixture-bucket", "storage:3900"] {
        assert!(!format!("{client:?}").contains(value));
    }
    for bytes in [vec![b' '; 3], vec![0xff], vec![b'x'; 4097]] {
        let invalid = secret_file(&bytes);
        assert_eq!(
            Storage::from_secret_file(&Settings {
                secret_access_key_file: invalid.path(),
                ..base
            })
            .unwrap_err(),
            ConfigError::SecretFile
        );
    }
    for path in [
        secret.path().parent().unwrap(),
        &secret.path().with_extension("absent"),
    ] {
        let error = Storage::from_secret_file(&Settings {
            secret_access_key_file: path,
            ..base
        })
        .unwrap_err();
        assert_eq!(error, ConfigError::SecretFile);
        assert!(!format!("{error} {error:?}").contains(&*path.to_string_lossy()));
    }
}

struct Request {
    line: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    async fn read(socket: &mut TcpStream) -> Self {
        let mut reader = BufReader::new(socket);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let mut request = Self {
            line: line.trim_end().to_owned(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        loop {
            line.clear();
            assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            request
                .headers
                .push((name.to_ascii_lowercase(), value.trim().to_owned()));
        }
        let length = request
            .header("content-length")
            .map_or(0, |value| value.parse().unwrap());
        request.body.resize(length, 0);
        reader.read_exact(&mut request.body).await.unwrap();
        request
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    fn assert_signed(&self) {
        let authorization = self.header("authorization").unwrap();
        assert!(authorization.starts_with("AWS4-HMAC-SHA256 Credential=synthetic-access/"));
        assert!(authorization.contains("/garage/s3/aws4_request, SignedHeaders="));
        assert_eq!(authorization.split("Signature=").nth(1).unwrap().len(), 64);
        assert_eq!(self.header("x-amz-date").unwrap().len(), 16);
        assert_eq!(self.header("x-amz-content-sha256").unwrap().len(), 64);
        assert!(
            self.headers.iter().all(|(name, _)| {
                !name.starts_with("x-amz-checksum") && name != "x-amz-trailer"
            })
        );
    }
}

struct Peer {
    listener: Arc<TcpListener>,
    endpoint: String,
}

impl Peer {
    async fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        Self {
            endpoint: format!("http://{}", listener.local_addr().unwrap()),
            listener: Arc::new(listener),
        }
    }

    fn storage(&self, operation_timeout: Duration) -> Storage {
        let file = secret_file(format!("{SECRET}\n").as_bytes());
        Storage::from_secret_file(&Settings {
            operation_timeout,
            ..settings(&self.endpoint, file.path())
        })
        .unwrap()
    }

    fn reply(
        &self,
        wire: impl AsRef<[u8]> + Send + 'static,
        hold_open: bool,
    ) -> JoinHandle<Request> {
        let listener = self.listener.clone();
        tokio::spawn(async move {
            timeout(2 * DEADLINE, async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let request = Request::read(&mut socket).await;
                socket.write_all(wire.as_ref()).await.unwrap();
                if hold_open {
                    // The declared response body never finishes.
                    let mut byte = [0];
                    let _ = socket.read(&mut byte).await;
                }
                request
            })
            .await
            .unwrap()
        })
    }

    async fn assert_no_next_request(&self) {
        assert!(
            timeout(Duration::from_millis(50), self.listener.accept())
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn signed_path_style_operations_keep_object_keys_and_put_modes_on_the_wire() {
    let peer = Peer::new().await;
    let storage = peer.storage(DEADLINE);
    for (mode, precondition) in [
        (PutMode::Unconditional, None),
        (PutMode::IfAbsent, Some("*")),
    ] {
        let reply = peer.reply(
            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            false,
        );
        storage
            .put(KEY, "application/octet-stream", vec![0, 0xff], mode)
            .await
            .unwrap();
        let request = reply.await.unwrap();
        assert_eq!(
            request.line,
            format!("PUT {WIRE_PATH}?x-id=PutObject HTTP/1.1")
        );
        assert_eq!(request.header("if-none-match"), precondition);
        assert_eq!(
            request.header("content-type"),
            Some("application/octet-stream")
        );
        assert_eq!(request.body, [0, 0xff]);
        assert_eq!(
            request.header("x-amz-content-sha256"),
            Some("06eb7d6a69ee19e5fbdf749018d3d2abfa04bcbd1365db312eb86dc7169389b8")
        );
        request.assert_signed();
    }

    let reply = peer.reply(
        b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\n12345678",
        false,
    );
    assert_eq!(storage.get(KEY).await.unwrap(), b"12345678");
    let request = reply.await.unwrap();
    assert_eq!(
        request.line,
        format!("GET {WIRE_PATH}?x-id=GetObject HTTP/1.1")
    );
    request.assert_signed();

    let reply = peer.reply(
        b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n",
        false,
    );
    storage.delete(KEY).await.unwrap();
    let request = reply.await.unwrap();
    assert_eq!(
        request.line,
        format!("DELETE {WIRE_PATH}?x-id=DeleteObject HTTP/1.1")
    );
    request.assert_signed();

    let reply = peer.reply(
        b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        false,
    );
    storage.ping().await.unwrap();
    let request = reply.await.unwrap();
    assert_eq!(request.line, "HEAD /fixture-bucket/ HTTP/1.1");
    request.assert_signed();
}

#[tokio::test]
async fn maps_expected_statuses_and_does_not_follow_redirects_or_replay_writes() {
    let peer = Peer::new().await;
    let storage = peer.storage(DEADLINE);
    let missing = b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let reply = peer.reply(missing, false);
    assert_eq!(storage.get(KEY).await, Err(StorageError::NotFound));
    reply.await.unwrap();
    let reply = peer.reply(missing, false);
    assert_eq!(storage.delete(KEY).await, Ok(()));
    reply.await.unwrap();
    let precondition =
        b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let reply = peer.reply(precondition, false);
    assert_eq!(
        storage
            .put(KEY, "image/png", vec![], PutMode::IfAbsent)
            .await,
        Err(StorageError::PreconditionFailed)
    );
    reply.await.unwrap();

    let redirect = format!(
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: {}/elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        peer.endpoint
    );
    for (response, mode) in [
        (Vec::new(), PutMode::IfAbsent), // The peer consumed the bytes and dropped the reply.
        (
            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_vec(),
            PutMode::Unconditional,
        ),
        (redirect.into_bytes(), PutMode::IfAbsent),
    ] {
        let reply = peer.reply(response, false);
        assert_eq!(
            storage.put(KEY, "image/png", vec![7], mode).await,
            Err(StorageError::Unavailable)
        );
        assert_eq!(reply.await.unwrap().body, [7]);
        peer.assert_no_next_request().await;
    }

    let forged_message =
        b"<Error><Code>AccessDenied</Code><Message>private-key-and-secret</Message></Error>";
    let mut denied = format!(
        "HTTP/1.1 403 Forbidden\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        forged_message.len()
    )
    .into_bytes();
    denied.extend_from_slice(forged_message);
    let reply = peer.reply(denied, false);
    let error = storage.get(KEY).await.unwrap_err();
    assert_eq!(error, StorageError::Unavailable);
    assert!(!format!("{error} {error:?}").contains("private-key-and-secret"));
    assert!(std::error::Error::source(&error).is_none());
    reply.await.unwrap();
}

#[tokio::test]
async fn bounds_buffered_and_streamed_responses_and_the_full_read_deadline() {
    let peer = Peer::new().await;
    let storage = peer.storage(Duration::from_secs(1));
    assert_eq!(
        storage
            .put(KEY, "image/png", vec![0; 9], PutMode::Unconditional)
            .await,
        Err(StorageError::TooLarge)
    );
    peer.assert_no_next_request().await;

    for response in [
        b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\n".as_slice(),
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\n12345\r\n4\r\n6789\r\n",
    ] {
        let reply = peer.reply(response, true);
        assert_eq!(storage.get(KEY).await, Err(StorageError::TooLarge));
        reply.await.unwrap();
    }
    let short = peer.reply(
        b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\n123",
        false,
    );
    assert_eq!(storage.get(KEY).await, Err(StorageError::Unavailable));
    short.await.unwrap();

    let mut error =
        b"HTTP/1.1 500 Error\r\nContent-Length: 80000\r\nConnection: close\r\n\r\n".to_vec();
    error.extend(vec![b'x'; 65_537]);
    let reply = peer.reply(error, true);
    assert_eq!(storage.get(KEY).await, Err(StorageError::Unavailable));
    reply.await.unwrap();

    let stalled = peer.reply(
        b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n123",
        true,
    );
    assert_eq!(storage.get(KEY).await, Err(StorageError::Timeout));
    stalled.await.unwrap();
}
