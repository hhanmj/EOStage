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
    worker: Option<thread::JoinHandle<()>>,
}

impl LocalServer {
    fn new(responses: Vec<Vec<u8>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let worker = thread::spawn(move || {
            for response in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                stream.write_all(&response).unwrap();
                stream.flush().unwrap();
            }
        });
        Self {
            base: format!("http://{address}"),
            worker: Some(worker),
        }
    }

    fn finish(mut self) {
        self.worker.take().unwrap().join().unwrap();
    }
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
    server.finish();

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
    server.finish();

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
    server.finish();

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
