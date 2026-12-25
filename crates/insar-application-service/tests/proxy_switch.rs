use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use insar_application_service::{
    ApplicationNetworkSettings, ApplicationService, ApplicationServiceConfig, DemOperationPort,
};
use insar_core::{
    DownloadLayout, FrozenSearchBatch, SearchWorkbenchState, SnapshotItem, StoreCreateTaskRequest,
    StoreSearchBatchRequest,
};
use insar_store::TaskStore;
use serde_json::{json, Map};

struct UnusedPort;
impl DemOperationPort for UnusedPort {
    fn call(
        &self,
        _operation: &str,
        _payload: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        panic!("Sentinel-2 fixture must not call the DEM port")
    }
}

struct TempDir(std::path::PathBuf);
impl TempDir {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("app-proxy-switch-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn proxy() -> (String, thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0_u8; 4096];
        let count = stream.read(&mut request).unwrap();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndata"
        )
        .unwrap();
        String::from_utf8_lossy(&request[..count]).into_owned()
    });
    (format!("http://{address}"), handle)
}

fn seed(database: &std::path::Path, output: &std::path::Path) {
    let mut store = TaskStore::open(database).unwrap();
    let mut payload = Map::new();
    payload.insert(
        "sentinel2_l1c_band_spec".to_owned(),
        json!({
            "source_url": "http://127.0.0.1:9/band.tif",
            "directory": "bands",
            "file_name": "band.tif",
            "expected_size_bytes": 4,
            "requires_cdse_auth": false
        }),
    );
    let item = SnapshotItem {
        item_id: "band-item".to_owned(),
        provider_id: "fixture.provider".to_owned(),
        display_name: "band.tif".to_owned(),
        acquisition_datetime: None,
        footprint_geojson: None,
        metadata: Map::new(),
        payload,
        asset_access: None,
        execution_policy: None,
    };
    store
        .save_search_batch(&StoreSearchBatchRequest {
            batch: FrozenSearchBatch {
                schema_version: 1,
                batch_id: "proxy-batch".to_owned(),
                provider_id: "fixture.provider".to_owned(),
                created_at: "2026-12-09T00:00:00Z".to_owned(),
                aoi_name: "fixture".to_owned(),
                aoi_geojson: None,
                query: Map::new(),
                search_stats: None,
                candidates: vec![item],
            },
            workbench: SearchWorkbenchState {
                batch_id: "proxy-batch".to_owned(),
                checked_item_ids: vec!["band-item".to_owned()],
                page_index: 0,
                page_size: 25,
                revision: 0,
            },
            activate_workbench: false,
        })
        .unwrap();
    store
        .create_task(&StoreCreateTaskRequest {
            task_id: "proxy-task".to_owned(),
            batch_id: "proxy-batch".to_owned(),
            selected_item_ids: vec!["band-item".to_owned()],
            checked_item_ids: vec!["band-item".to_owned()],
            page_index: 0,
            page_size: 25,
            output_root: output.to_path_buf(),
            layout: DownloadLayout::Direct,
            concurrency: 1,
            created_at: "2026-12-09T00:00:00Z".to_owned(),
        })
        .unwrap();
}

#[test]
fn manual_pause_with_stale_revision_clears_network_recovery_eligibility() {
    let dir = TempDir::new();
    let database = dir.0.join("store.sqlite3");
    seed(&database, &dir.0.join("out"));
    let service = ApplicationService::with_dem_operation_port(
        ApplicationServiceConfig::business_store(&database).with_test_allow_loopback_for_fixture(),
        Arc::new(UnusedPort),
    );
    service
        .save_network_settings(&ApplicationNetworkSettings {
            proxy_enabled: false,
            ..ApplicationNetworkSettings::default()
        })
        .unwrap();
    service.task_overview().unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !TaskStore::open(&database)
        .unwrap()
        .load_network_paused_tasks()
        .unwrap()
        .contains_key("proxy-task")
    {
        assert!(Instant::now() < deadline, "network pause was not recorded");
        thread::sleep(Duration::from_millis(25));
    }
    service
        .task_action(
            "proxy-task".to_owned(),
            0,
            insar_application_service::UnifiedTaskAction::Pause,
        )
        .unwrap();
    assert!(TaskStore::open(&database)
        .unwrap()
        .load_network_paused_tasks()
        .unwrap()
        .is_empty());
    service.shutdown().unwrap();
}

#[test]
fn application_service_save_network_settings_recovers_paused_task_through_new_proxy() {
    let dir = TempDir::new();
    let database = dir.0.join("store.sqlite3");
    let output = dir.0.join("out");
    seed(&database, &output);
    let service = ApplicationService::with_dem_operation_port(
        ApplicationServiceConfig::business_store(&database).with_test_allow_loopback_for_fixture(),
        Arc::new(UnusedPort),
    );
    service
        .save_network_settings(&ApplicationNetworkSettings {
            proxy_enabled: false,
            ..ApplicationNetworkSettings::default()
        })
        .unwrap();
    service.task_overview().unwrap();
    let (proxy_url, request) = proxy();
    fn wait(label: &str, mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting for {label}");
            thread::sleep(Duration::from_millis(25));
        }
    }
    wait("network pause", || {
        TaskStore::open(&database)
            .unwrap()
            .load_network_paused_tasks()
            .unwrap()
            .contains_key("proxy-task")
    });
    service
        .save_network_settings(&ApplicationNetworkSettings {
            proxy_enabled: true,
            proxy_url: proxy_url.clone(),
            ..ApplicationNetworkSettings::default()
        })
        .unwrap();
    service.task_overview().unwrap();
    wait("download completion", || {
        TaskStore::open(&database)
            .unwrap()
            .load_task("proxy-task")
            .unwrap()
            .unwrap()
            .runtime
            .status
            == insar_core::TaskLifecycleStatus::Completed
    });
    assert!(request
        .join()
        .unwrap()
        .starts_with("GET http://127.0.0.1:9/band.tif HTTP/1.1"));
    assert_eq!(fs::read(output.join("bands/band.tif")).unwrap(), b"data");
    service.shutdown().unwrap();
}
