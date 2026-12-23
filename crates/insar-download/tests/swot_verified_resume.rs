//! Regression coverage for the SWOT L2 Hydrology "resumable download with
//! checksum verification" contract:
//!
//! - a `.part` recorded by a different/unknown transfer context is discarded
//!   and restarted, never resumed and never promoted to the final file;
//! - a complete-length `.part` is only promoted when its bytes verify against
//!   the Provider checksum (or the recorded stream SHA-256);
//! - a strict transfer sends `If-Range` with the recorded validator and
//!   restarts from zero when the remote answers with a full 200 response;
//! - a checksum mismatch on the streamed body fails the transfer and leaves
//!   no promoted destination file.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use insar_core::DownloadOutcome;
use insar_download::{
    inspect_destination_verified, part_path, verify_file_checksum, ChecksumAlgorithm,
    ExpectedChecksum, FilePreparation, HttpTransfer, TransferOptions, TransferRequest,
};

struct TempDirectory(PathBuf);

impl TempDirectory {
    fn new() -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "insar-download-swot-verified-{}-{nonce}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn checksum_of(bytes: &[u8]) -> ExpectedChecksum {
    ExpectedChecksum::new("sha256", &sha256_hex(bytes)).unwrap()
}

fn meta_path(destination: &Path) -> PathBuf {
    let mut os = part_path(destination).into_os_string();
    os.push(".meta.json");
    PathBuf::from(os)
}

fn part_mtime(destination: &Path) -> (u64, u32) {
    let modified = fs::metadata(part_path(destination))
        .unwrap()
        .modified()
        .unwrap();
    let duration = modified.duration_since(UNIX_EPOCH).unwrap();
    (duration.as_secs(), duration.subsec_nanos())
}

fn url_digest(url: &str) -> String {
    sha256_hex(url.as_bytes())
}

/// Writes a `.part` sidecar the way the downloader records it at every
/// checkpoint: URL digest, length, mtime, ETag, remote size, Provider
/// checksum and streamed SHA-256.
fn write_sidecar(
    destination: &Path,
    url: &str,
    etag: Option<&str>,
    expected_size: Option<u64>,
    checksum: Option<&ExpectedChecksum>,
    stream_sha256: Option<&str>,
) {
    let (mtime_secs, mtime_nanos) = part_mtime(destination);
    let file_len = fs::metadata(part_path(destination)).unwrap().len();
    let value = serde_json::json!({
        "schema_version": 1,
        "file_len": file_len,
        "mtime_secs": mtime_secs,
        "mtime_nanos": mtime_nanos,
        "url_sha256": url_digest(url),
        "etag": etag,
        "last_modified": null,
        "segmented": null,
        "expected_size": expected_size,
        "expected_checksum": checksum.map(|c| vec![c.algorithm().name().to_owned(), c.value().to_owned()]),
        "part_sha256": stream_sha256,
    });
    fs::write(meta_path(destination), serde_json::to_vec(&value).unwrap()).unwrap();
}

fn write_part(destination: &Path, bytes: &[u8]) {
    fs::write(part_path(destination), bytes).unwrap();
}

#[test]
fn a_stale_complete_size_part_without_context_is_discarded_not_promoted() {
    let temp = TempDirectory::new();
    let destination = temp.0.join("SWOT_L2_HR_Raster_100m_fixture.nc");
    let url = "https://data.podaac.earthdatacloud.nasa.gov/product.nc";
    let checksum = checksum_of(b"trusted remote bytes");
    // A `.part` whose length happens to equal the expected remote size but
    // which has no sidecar carrying the verification context.
    write_part(&destination, b"stale unverified bytes");

    let preparation =
        inspect_destination_verified(&destination, Some(22), Some(&checksum), &url_digest(url))
            .expect("inspection");
    assert_eq!(preparation, FilePreparation::Restart);
    assert!(
        !part_path(&destination).exists(),
        "stale .part is discarded"
    );
    assert!(!destination.exists());
}

#[test]
fn a_part_from_a_different_checksum_context_is_discarded() {
    let temp = TempDirectory::new();
    let destination = temp.0.join("scene.zip");
    let url = "https://archive.podaac.earthdata.nasa.gov/scene.zip";
    let body = b"verified payload bytes";
    write_part(&destination, body);
    let other = checksum_of(b"some other product");
    let current = checksum_of(body);
    write_sidecar(
        &destination,
        url,
        Some("\"etag-1\""),
        Some(body.len() as u64),
        Some(&other),
        Some(&sha256_hex(body)),
    );

    let preparation = inspect_destination_verified(
        &destination,
        Some(body.len() as u64),
        Some(&current),
        &url_digest(url),
    )
    .expect("inspection");
    assert_eq!(preparation, FilePreparation::Restart);
    assert!(!part_path(&destination).exists());
}

#[test]
fn a_complete_part_verifies_against_the_provider_checksum_before_promotion() {
    let temp = TempDirectory::new();
    let destination = temp.0.join("scene.zip");
    let url = "https://archive.podaac.earthdata.nasa.gov/scene.zip";
    let body = b"verified payload bytes";
    let checksum = checksum_of(body);

    // Matching context and matching bytes -> verified finalize.
    write_part(&destination, body);
    write_sidecar(
        &destination,
        url,
        Some("\"etag-1\""),
        Some(body.len() as u64),
        Some(&checksum),
        Some(&sha256_hex(body)),
    );
    let preparation = inspect_destination_verified(
        &destination,
        Some(body.len() as u64),
        Some(&checksum),
        &url_digest(url),
    )
    .expect("inspection");
    assert_eq!(
        preparation,
        FilePreparation::FinalizePart {
            bytes: body.len() as u64
        }
    );

    // Same length, tampered bytes -> the checksum refuses the promotion.
    write_part(&destination, b"tampered payload bytes");
    write_sidecar(
        &destination,
        url,
        Some("\"etag-1\""),
        Some(body.len() as u64),
        Some(&checksum),
        Some(&sha256_hex(b"tampered payload bytes")),
    );
    let preparation = inspect_destination_verified(
        &destination,
        Some(body.len() as u64),
        Some(&checksum),
        &url_digest(url),
    )
    .expect("inspection");
    assert_eq!(preparation, FilePreparation::Restart);
    assert!(!part_path(&destination).exists());
}

#[test]
fn a_partial_part_resumes_only_when_its_recorded_stream_digest_matches() {
    let temp = TempDirectory::new();
    let destination = temp.0.join("scene.zip");
    let url = "https://archive.podaac.earthdata.nasa.gov/scene.zip";
    let prefix = b"first half of the payload";
    let checksum = checksum_of(b"first half of the payload second half");

    write_part(&destination, prefix);
    write_sidecar(
        &destination,
        url,
        Some("\"etag-1\""),
        Some(45),
        Some(&checksum),
        Some(&sha256_hex(prefix)),
    );
    let preparation =
        inspect_destination_verified(&destination, Some(45), Some(&checksum), &url_digest(url))
            .expect("inspection");
    assert_eq!(
        preparation,
        FilePreparation::Resume {
            offset: prefix.len() as u64
        }
    );

    // A sidecar whose recorded stream digest does not describe the bytes on
    // disk (silently corrupted prefix) restarts instead of splicing.
    write_sidecar(
        &destination,
        url,
        Some("\"etag-1\""),
        Some(45),
        Some(&checksum),
        Some(&sha256_hex(b"different recorded bytes")),
    );
    let preparation =
        inspect_destination_verified(&destination, Some(45), Some(&checksum), &url_digest(url))
            .expect("inspection");
    assert_eq!(preparation, FilePreparation::Restart);
    assert!(!part_path(&destination).exists());
}

#[test]
fn a_partial_part_without_a_checksum_context_is_not_resumed() {
    let temp = TempDirectory::new();
    let destination = temp.0.join("scene.zip");
    let url = "https://archive.podaac.earthdata.nasa.gov/scene.zip";
    write_part(&destination, b"partial bytes");

    let preparation = inspect_destination_verified(&destination, None, None, &url_digest(url))
        .expect("inspection");
    assert_eq!(preparation, FilePreparation::Restart);
    assert!(!part_path(&destination).exists());
}

struct LocalServer {
    base: String,
    requests: Arc<Mutex<Vec<String>>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl LocalServer {
    fn new(responses: Vec<Vec<u8>>) -> Self {
        Self::raw(
            responses
                .into_iter()
                .map(|bytes| (bytes, Duration::ZERO))
                .collect(),
        )
    }

    /// Serves each `(response bytes, linger)` pair: the bytes are written and
    /// flushed, then the connection lingers for `linger` before closing (used
    /// to model a stalled/partial stream).
    fn raw(responses: Vec<(Vec<u8>, Duration)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&requests);
        let worker = thread::spawn(move || {
            for (response, linger) in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    head.push_str(&line);
                }
                captured.lock().unwrap().push(head);
                stream.write_all(&response).unwrap();
                stream.flush().unwrap();
                if !linger.is_zero() {
                    thread::sleep(linger);
                }
            }
        });
        Self {
            base: format!("http://{address}"),
            requests,
            worker: Some(worker),
        }
    }

    fn finish(mut self) -> Vec<String> {
        self.worker.take().unwrap().join().unwrap();
        Arc::try_unwrap(self.requests)
            .unwrap()
            .into_inner()
            .unwrap()
    }
}

fn header_present(request: &str, name: &str) -> bool {
    request.lines().any(|line| {
        line.to_ascii_lowercase()
            .starts_with(&format!("{}:", name.to_ascii_lowercase()))
    })
}

/// Response without a `Content-Length` header (chunked / close-delimited
/// stream): the client can only learn the body ended when the connection
/// closes.
fn response_without_length(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut value = format!("HTTP/1.1 {status}\r\nConnection: close\r\n");
    for (name, content) in headers {
        value.push_str(&format!("{name}: {content}\r\n"));
    }
    value.push_str("\r\n");
    let mut bytes = value.into_bytes();
    bytes.extend_from_slice(body);
    bytes
}

fn response(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut value = format!("HTTP/1.1 {status}\r\nConnection: close\r\n");
    for (name, content) in headers {
        value.push_str(&format!("{name}: {content}\r\n"));
    }
    value.push_str("\r\n");
    let mut bytes = value.into_bytes();
    bytes.extend_from_slice(body);
    bytes
}

fn transfer(max_attempts: u32) -> HttpTransfer {
    HttpTransfer::new(TransferOptions {
        max_attempts,
        backoff: Duration::ZERO,
        timeout: Duration::from_secs(5),
        chunk_size: 16,
        ..TransferOptions::default()
    })
    .unwrap()
}

#[test]
fn a_corrupt_complete_part_is_redownloaded_and_verified_before_landing() {
    let temp = TempDirectory::new();
    let destination = temp.0.join("SWOT_L2_HR_LakeSP_Obs_fixture.zip");
    let body = b"the true remote science payload bytes";
    let checksum = checksum_of(body);
    let server = LocalServer::new(vec![response(
        "200 OK",
        &[
            ("Content-Length", &body.len().to_string()),
            ("ETag", "\"etag-fresh\""),
        ],
        body,
    )]);
    let url = format!("{}/SWOT_L2_HR_LakeSP_Obs_fixture.zip", server.base);

    // A stale `.part` of the expected length with matching URL/size/checksum
    // context but corrupted bytes: a checksum-less downloader would promote it.
    let corrupt = vec![b'x'; body.len()];
    write_part(&destination, &corrupt);
    write_sidecar(
        &destination,
        &url,
        Some("\"etag-old\""),
        Some(body.len() as u64),
        Some(&checksum),
        Some(&sha256_hex(&corrupt)),
    );

    let request = TransferRequest::new(
        "task-swot",
        "item-swot",
        &url,
        destination.clone(),
        Some(body.len() as u64),
    )
    .unwrap()
    .with_checksum(Some(checksum.clone()))
    .with_strict_part_context(true);
    let result = transfer(1).download(&request, &|| false, &|| false, &mut |_| {});
    let _ = server.finish();

    assert_eq!(result.outcome, DownloadOutcome::Completed);
    assert_eq!(fs::read(&destination).unwrap(), body);
    verify_file_checksum(&destination, &checksum).expect("landed bytes verify");
}

#[test]
fn a_server_body_that_mismatches_the_checksum_never_lands() {
    let temp = TempDirectory::new();
    let destination = temp.0.join("SWOT_L2_HR_LakeSP_Obs_fixture.zip");
    let body = b"a truncated or corrupted remote body";
    let checksum = checksum_of(b"the real payload that never arrives");
    let server = LocalServer::new(vec![response(
        "200 OK",
        &[("Content-Length", &body.len().to_string())],
        body,
    )]);
    let url = format!("{}/SWOT_L2_HR_LakeSP_Obs_fixture.zip", server.base);

    let request = TransferRequest::new(
        "task-swot",
        "item-swot",
        &url,
        destination.clone(),
        Some(body.len() as u64),
    )
    .unwrap()
    .with_checksum(Some(checksum))
    .with_strict_part_context(true);
    let result = transfer(1).download(&request, &|| false, &|| false, &mut |_| {});
    let _ = server.finish();

    assert_ne!(result.outcome, DownloadOutcome::Completed);
    assert!(
        !destination.exists(),
        "an unverified body must never be promoted to the destination"
    );
}

#[test]
fn strict_resume_sends_if_range_and_restarts_when_the_remote_changed() {
    let temp = TempDirectory::new();
    let destination = temp.0.join("SWOT_L2_HR_Raster_100m_fixture.nc");
    let old_prefix = b"old product prefix";
    let new_body = b"new product body, completely re-processed";
    let checksum = checksum_of(new_body);
    // The remote ignores If-Range and answers with a full 200 response for
    // the resumed request; the restarted verified transfer then asks again.
    let full = response(
        "200 OK",
        &[("Content-Length", &new_body.len().to_string())],
        new_body,
    );
    let server = LocalServer::new(vec![full.clone(), full]);
    let url = format!("{}/SWOT_L2_HR_Raster_100m_fixture.nc", server.base);

    write_part(&destination, old_prefix);
    write_sidecar(
        &destination,
        &url,
        Some("\"etag-old\""),
        Some(new_body.len() as u64),
        Some(&checksum),
        Some(&sha256_hex(old_prefix)),
    );

    let request = TransferRequest::new(
        "task-swot",
        "item-swot",
        &url,
        destination.clone(),
        Some(new_body.len() as u64),
    )
    .unwrap()
    .with_checksum(Some(checksum.clone()))
    .with_strict_part_context(true);
    let result = transfer(2).download(&request, &|| false, &|| false, &mut |_| {});
    let _ = server.finish();

    assert_eq!(result.outcome, DownloadOutcome::Completed);
    assert_eq!(fs::read(&destination).unwrap(), new_body);
    verify_file_checksum(&destination, &checksum).expect("replaced file verifies");
}

#[test]
fn existing_destination_is_verified_against_the_checksum_before_skip() {
    let temp = TempDirectory::new();
    let destination = temp.0.join("scene.zip");
    let url = "https://archive.podaac.earthdata.nasa.gov/scene.zip";
    let body = b"already landed good bytes";
    let checksum = checksum_of(body);
    fs::write(&destination, body).unwrap();

    let preparation = inspect_destination_verified(
        &destination,
        Some(body.len() as u64),
        Some(&checksum),
        &url_digest(url),
    )
    .expect("inspection");
    assert_eq!(
        preparation,
        FilePreparation::SkipComplete {
            bytes: body.len() as u64
        }
    );

    fs::write(&destination, b"already landed bad! bytes").unwrap();
    let preparation = inspect_destination_verified(
        &destination,
        Some(body.len() as u64),
        Some(&checksum),
        &url_digest(url),
    )
    .expect("inspection");
    assert_ne!(
        preparation,
        FilePreparation::SkipComplete {
            bytes: body.len() as u64
        },
        "a mismatching existing file is never skipped as complete"
    );
}

#[test]
fn md5_provider_checksums_are_supported_for_swot_granules() {
    let temp = TempDirectory::new();
    let destination = temp.0.join("scene.zip");
    let url = "https://archive.podaac.earthdata.nasa.gov/scene.zip";
    let body = b"md5 verified bytes";
    let md5_hex = {
        use md5::Digest as _;
        let digest = md5::Md5::digest(body);
        let mut hex = String::with_capacity(32);
        for byte in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{byte:02x}");
        }
        hex
    };
    let checksum = ExpectedChecksum::new("md5", &md5_hex).unwrap();
    assert_eq!(checksum.algorithm(), ChecksumAlgorithm::Md5);
    write_part(&destination, body);
    write_sidecar(
        &destination,
        url,
        None,
        Some(body.len() as u64),
        Some(&checksum),
        Some(&sha256_hex(body)),
    );
    let preparation = inspect_destination_verified(
        &destination,
        Some(body.len() as u64),
        Some(&checksum),
        &url_digest(url),
    )
    .expect("inspection");
    assert_eq!(
        preparation,
        FilePreparation::FinalizePart {
            bytes: body.len() as u64
        }
    );
}

fn pattern_bytes(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|index| seed.wrapping_add((index % 251) as u8))
        .collect()
}

#[test]
fn strict_resume_without_a_strong_etag_discards_the_part_and_restarts_from_zero() {
    let full = pattern_bytes(400, 7);
    let prefix = &full[..40];
    let checksum = checksum_of(&full);
    for (label, etag) in [("missing-etag", None), ("weak-etag", Some("W/\"weak-1\""))] {
        let temp = TempDirectory::new();
        let destination = temp.0.join("SWOT_L2_HR_LakeSP_Obs_fixture.zip");
        let server = LocalServer::new(vec![response(
            "200 OK",
            &[
                ("Content-Length", &full.len().to_string()),
                ("ETag", "\"fresh-1\""),
            ],
            &full,
        )]);
        let url = format!("{}/SWOT_L2_HR_LakeSP_Obs_fixture.zip", server.base);

        write_part(&destination, prefix);
        write_sidecar(
            &destination,
            &url,
            etag,
            Some(full.len() as u64),
            Some(&checksum),
            Some(&sha256_hex(prefix)),
        );

        // Without a strong validator the recorded prefix can never be
        // appended to an unprotected Range: it is discarded and restarted.
        let preparation = inspect_destination_verified(
            &destination,
            Some(full.len() as u64),
            Some(&checksum),
            &url_digest(&url),
        )
        .expect("inspection");
        assert_eq!(preparation, FilePreparation::Restart, "{label}");
        assert!(!part_path(&destination).exists(), "{label}");

        write_part(&destination, prefix);
        write_sidecar(
            &destination,
            &url,
            etag,
            Some(full.len() as u64),
            Some(&checksum),
            Some(&sha256_hex(prefix)),
        );
        let request = TransferRequest::new(
            "task-swot",
            "item-swot",
            &url,
            destination.clone(),
            Some(full.len() as u64),
        )
        .unwrap()
        .with_checksum(Some(checksum.clone()))
        .with_strict_part_context(true);
        let result = transfer(1).download(&request, &|| false, &|| false, &mut |_| {});
        let requests = server.finish();

        assert_eq!(result.outcome, DownloadOutcome::Completed, "{label}");
        assert_eq!(requests.len(), 1, "{label}: single fresh request");
        assert!(
            !header_present(&requests[0], "range"),
            "{label}: no bare Range append may be sent: {}",
            requests[0]
        );
        assert_eq!(fs::read(&destination).unwrap(), full, "{label}");
        verify_file_checksum(&destination, &checksum).expect("landed bytes verify");
        assert_eq!(
            fs::read_to_string(destination.with_extension("zip.sha256")).unwrap(),
            format!("{}  SWOT_L2_HR_LakeSP_Obs_fixture.zip\n", sha256_hex(&full)),
            "{label}: strict landing records the sha256 sidecar"
        );
    }
}

#[test]
fn strict_resume_discards_a_206_whose_strong_etag_changed_or_is_missing() {
    let full = pattern_bytes(400, 13);
    let prefix = &full[..40];
    let checksum = checksum_of(&full);
    for (label, etag_header) in [("changed-etag", Some("\"e2\"")), ("missing-etag", None)] {
        let temp = TempDirectory::new();
        let destination = temp.0.join("SWOT_L2_HR_LakeSP_Obs_fixture.zip");
        // First response: a 206 resume that answers with a different (or no)
        // strong validator. Second response: the full 200 body after restart.
        let mut resume_headers: Vec<(&str, &str)> = vec![
            ("Content-Range", "bytes 40-399/400"),
            ("Content-Length", "360"),
        ];
        if let Some(etag) = etag_header {
            resume_headers.push(("ETag", etag));
        }
        let server = LocalServer::new(vec![
            response("206 Partial Content", &resume_headers, &full[40..]),
            response(
                "200 OK",
                &[("Content-Length", "400"), ("ETag", "\"e1\"")],
                &full,
            ),
        ]);
        let url = format!("{}/SWOT_L2_HR_LakeSP_Obs_fixture.zip", server.base);

        write_part(&destination, prefix);
        write_sidecar(
            &destination,
            &url,
            Some("\"e1\""),
            Some(full.len() as u64),
            Some(&checksum),
            Some(&sha256_hex(prefix)),
        );
        let request = TransferRequest::new(
            "task-swot",
            "item-swot",
            &url,
            destination.clone(),
            Some(full.len() as u64),
        )
        .unwrap()
        .with_checksum(Some(checksum.clone()))
        .with_strict_part_context(true);
        let result = transfer(1).download(&request, &|| false, &|| false, &mut |_| {});
        let requests = server.finish();

        assert_eq!(result.outcome, DownloadOutcome::Completed, "{label}");
        assert_eq!(requests.len(), 2, "{label}: resume then restart");
        assert!(
            header_present(&requests[0], "range"),
            "{label}: the first request resumes with a Range"
        );
        assert!(
            !header_present(&requests[1], "range"),
            "{label}: the restart must be a plain GET: {}",
            requests[1]
        );
        assert_eq!(fs::read(&destination).unwrap(), full, "{label}");
        verify_file_checksum(&destination, &checksum).expect("landed bytes verify");
    }
}

#[test]
fn a_checksum_mismatch_with_unknown_expected_size_removes_the_part_and_retries_cleanly() {
    let good = pattern_bytes(400, 21);
    let corrupt = pattern_bytes(400, 99);
    let checksum = checksum_of(&good);
    let temp = TempDirectory::new();
    let destination = temp.0.join("SWOT_L2_HR_LakeSP_Obs_fixture.zip");
    // Attempt 1: a full-length body that fails the Provider checksum.
    // Attempt 2: the clean retry must not see a leftover `.part` (no 416).
    let full_headers = [("Content-Length", "400"), ("ETag", "\"e1\"")];
    let server = LocalServer::new(vec![
        response("200 OK", &full_headers, &corrupt),
        response("200 OK", &full_headers, &good),
    ]);
    let url = format!("{}/SWOT_L2_HR_LakeSP_Obs_fixture.zip", server.base);

    let request = TransferRequest::new("task-swot", "item-swot", &url, destination.clone(), None)
        .unwrap()
        .with_checksum(Some(checksum.clone()))
        .with_strict_part_context(true);
    let result = transfer(2).download(&request, &|| false, &|| false, &mut |_| {});
    let requests = server.finish();

    assert_eq!(result.outcome, DownloadOutcome::Completed);
    assert_eq!(
        requests.len(),
        2,
        "one corrupt attempt then one clean retry"
    );
    for request_head in &requests {
        assert!(
            !header_present(request_head, "range"),
            "no Range request may be issued for an unknown-size retry: {request_head}"
        );
    }
    assert_eq!(fs::read(&destination).unwrap(), good);
    verify_file_checksum(&destination, &checksum).expect("landed bytes verify");
    assert_eq!(
        fs::read_to_string(destination.with_extension("zip.sha256")).unwrap(),
        format!("{}  SWOT_L2_HR_LakeSP_Obs_fixture.zip\n", sha256_hex(&good))
    );
}

#[test]
fn a_complete_part_uses_the_sidecar_length_when_the_request_size_is_unknown() {
    let good = pattern_bytes(400, 31);
    let corrupt = pattern_bytes(400, 77);
    let checksum = checksum_of(&good);
    let url = "https://archive.podaac.earthdata.nasa.gov/SWOT_L2_HR_LakeSP_Obs_fixture.zip";

    let temp = TempDirectory::new();
    let destination = temp.0.join("SWOT_L2_HR_LakeSP_Obs_fixture.zip");
    write_part(&destination, &good);
    write_sidecar(
        &destination,
        url,
        Some("\"e1\""),
        Some(good.len() as u64),
        Some(&checksum),
        Some(&sha256_hex(&good)),
    );
    let preparation =
        inspect_destination_verified(&destination, None, Some(&checksum), &url_digest(url))
            .expect("inspection");
    assert_eq!(
        preparation,
        FilePreparation::FinalizePart {
            bytes: good.len() as u64
        },
        "a full-length .part recorded by the sidecar must never be resumed at its own length"
    );

    // Same length, tampered bytes: the sidecar length still classifies it as
    // complete and the checksum refuses the promotion (no Resume/416).
    write_part(&destination, &corrupt);
    write_sidecar(
        &destination,
        url,
        Some("\"e1\""),
        Some(corrupt.len() as u64),
        Some(&checksum),
        Some(&sha256_hex(&corrupt)),
    );
    let preparation =
        inspect_destination_verified(&destination, None, Some(&checksum), &url_digest(url))
            .expect("inspection");
    assert_eq!(preparation, FilePreparation::Restart);
    assert!(!part_path(&destination).exists());
}

#[test]
fn strict_resume_preserves_the_streamed_sha256_sidecar_across_a_stalled_attempt() {
    let full = pattern_bytes(400, 41);
    let prefix = &full[..40];
    let checksum = checksum_of(&full);
    let temp = TempDirectory::new();
    let destination = temp.0.join("SWOT_L2_HR_LakeSP_Obs_fixture.zip");

    // Attempt 1: resume from 40 bytes, receive 20 more bytes, then stall.
    let server = LocalServer::raw(vec![(
        response(
            "206 Partial Content",
            &[
                ("Content-Range", "bytes 40-399/400"),
                ("Content-Length", "360"),
                ("ETag", "\"e1\""),
            ],
            &full[40..60],
        ),
        Duration::from_millis(1500),
    )]);
    let url = format!("{}/SWOT_L2_HR_LakeSP_Obs_fixture.zip", server.base);
    write_part(&destination, prefix);
    write_sidecar(
        &destination,
        &url,
        Some("\"e1\""),
        Some(full.len() as u64),
        Some(&checksum),
        Some(&sha256_hex(prefix)),
    );
    let request = TransferRequest::new(
        "task-swot",
        "item-swot",
        &url,
        destination.clone(),
        Some(full.len() as u64),
    )
    .unwrap()
    .with_checksum(Some(checksum.clone()))
    .with_strict_part_context(true);
    let stalled_transfer = HttpTransfer::new(TransferOptions {
        max_attempts: 1,
        backoff: Duration::ZERO,
        timeout: Duration::from_secs(5),
        chunk_size: 16,
        ..TransferOptions::default()
    })
    .unwrap()
    .with_stall_watchdog(true, 1, Duration::from_millis(100), 1)
    .with_no_byte_stall_timeout_for_test(Duration::from_millis(200));
    let first = stalled_transfer.download(&request, &|| false, &|| false, &mut |_| {});
    let requests = server.finish();

    assert_ne!(first.outcome, DownloadOutcome::Completed);
    assert_eq!(first.bytes_written, 60, "40 resumed bytes + 20 streamed");
    assert!(header_present(&requests[0], "range"));
    assert!(
        requests[0]
            .to_ascii_lowercase()
            .contains("if-range: \"e1\""),
        "strict resume must send If-Range with the strong validator: {}",
        requests[0]
    );
    // The checkpoint written while resuming must keep a full-part streamed
    // SHA-256 (never clobbered to null when the prefix hash is skipped).
    let sidecar: serde_json::Value =
        serde_json::from_slice(&fs::read(meta_path(&destination)).unwrap()).unwrap();
    assert_eq!(sidecar["file_len"], serde_json::json!(60));
    assert_eq!(
        sidecar["part_sha256"],
        serde_json::json!(sha256_hex(&full[..60])),
        "resumed checkpoint must preserve the streamed SHA-256"
    );

    // Attempt 2: resume verified at 60 bytes and finish.
    let server = LocalServer::new(vec![response(
        "206 Partial Content",
        &[
            ("Content-Range", "bytes 60-399/400"),
            ("Content-Length", "340"),
            ("ETag", "\"e1\""),
        ],
        &full[60..],
    )]);
    let url = format!("{}/SWOT_L2_HR_LakeSP_Obs_fixture.zip", server.base);
    write_sidecar(
        &destination,
        &url,
        Some("\"e1\""),
        Some(full.len() as u64),
        Some(&checksum),
        Some(&sha256_hex(&full[..60])),
    );
    let request = TransferRequest::new(
        "task-swot",
        "item-swot",
        &url,
        destination.clone(),
        Some(full.len() as u64),
    )
    .unwrap()
    .with_checksum(Some(checksum.clone()))
    .with_strict_part_context(true);
    let second = transfer(1).download(&request, &|| false, &|| false, &mut |_| {});
    let requests = server.finish();

    assert_eq!(second.outcome, DownloadOutcome::Completed);
    assert!(header_present(&requests[0], "range"));
    assert_eq!(fs::read(&destination).unwrap(), full);
    verify_file_checksum(&destination, &checksum).expect("landed bytes verify");
    assert_eq!(
        fs::read_to_string(destination.with_extension("zip.sha256")).unwrap(),
        format!("{}  SWOT_L2_HR_LakeSP_Obs_fixture.zip\n", sha256_hex(&full))
    );
}

#[test]
fn a_strict_transfer_without_a_provider_checksum_enforces_content_length_and_records_sha256() {
    let body = pattern_bytes(300, 55);
    let temp = TempDirectory::new();
    let destination = temp.0.join("SWOT_L2_HR_LakeSP_Obs_fixture.zip");
    let server = LocalServer::new(vec![response(
        "200 OK",
        &[("Content-Length", "300"), ("ETag", "\"e1\"")],
        &body,
    )]);
    let url = format!("{}/SWOT_L2_HR_LakeSP_Obs_fixture.zip", server.base);
    let request = TransferRequest::new("task-swot", "item-swot", &url, destination.clone(), None)
        .unwrap()
        .with_strict_part_context(true);
    let result = transfer(1).download(&request, &|| false, &|| false, &mut |_| {});
    let _ = server.finish();

    assert_eq!(result.outcome, DownloadOutcome::Completed);
    assert_eq!(fs::read(&destination).unwrap(), body);
    assert_eq!(
        fs::read_to_string(destination.with_extension("zip.sha256")).unwrap(),
        format!("{}  SWOT_L2_HR_LakeSP_Obs_fixture.zip\n", sha256_hex(&body)),
        "checksum-less strict landing must record the computed SHA-256"
    );
}

#[test]
fn a_strict_transfer_without_checksum_or_content_length_fails_closed() {
    let body = pattern_bytes(300, 66);
    let temp = TempDirectory::new();
    let destination = temp.0.join("SWOT_L2_HR_LakeSP_Obs_fixture.zip");
    let server = LocalServer::new(vec![response_without_length(
        "200 OK",
        &[("ETag", "\"e1\"")],
        &body,
    )]);
    let url = format!("{}/SWOT_L2_HR_LakeSP_Obs_fixture.zip", server.base);
    let request = TransferRequest::new("task-swot", "item-swot", &url, destination.clone(), None)
        .unwrap()
        .with_strict_part_context(true);
    let result = transfer(1).download(&request, &|| false, &|| false, &mut |_| {});
    let _ = server.finish();

    assert_ne!(result.outcome, DownloadOutcome::Completed);
    assert!(
        !destination.exists(),
        "an unverifiable response (no checksum, no Content-Length) must never land"
    );
    assert!(
        result
            .failure
            .as_ref()
            .is_some_and(|failure| failure.reason_zh.contains("unverifiable_response")),
        "expected the fail-closed integrity diagnostic, got {:?}",
        result.failure
    );
}

#[test]
fn strict_transfers_never_enter_segmented_mode() {
    let full = pattern_bytes(400, 71);
    let checksum = checksum_of(&full);
    let temp = TempDirectory::new();
    let destination = temp.0.join("SWOT_L2_HR_LakeSP_Obs_fixture.zip");
    let server = LocalServer::new(vec![response(
        "200 OK",
        &[("Content-Length", "400"), ("ETag", "\"e1\"")],
        &full,
    )]);
    let url = format!("{}/SWOT_L2_HR_LakeSP_Obs_fixture.zip", server.base);
    let request = TransferRequest::new(
        "task-swot",
        "item-swot",
        &url,
        destination.clone(),
        Some(full.len() as u64),
    )
    .unwrap()
    .with_checksum(Some(checksum.clone()))
    .with_strict_part_context(true);
    let engine = HttpTransfer::new(TransferOptions {
        max_attempts: 1,
        backoff: Duration::ZERO,
        timeout: Duration::from_secs(5),
        chunk_size: 16,
        ..TransferOptions::default()
    })
    .unwrap()
    .with_per_file_segments(4)
    .with_segment_threshold_bytes(64);
    let result = engine.download(&request, &|| false, &|| false, &mut |_| {});
    let requests = server.finish();

    assert_eq!(result.outcome, DownloadOutcome::Completed);
    assert_eq!(
        requests.len(),
        1,
        "a strict transfer must be a single verified stream, not segmented: {requests:?}"
    );
    assert!(!header_present(&requests[0], "range"));
    assert_eq!(fs::read(&destination).unwrap(), full);
}
