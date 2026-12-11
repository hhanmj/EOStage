//! DEM datum conversion and SARscape export are independent choices: all four
//! `(convert_to_wgs84_ellipsoid, export_sarscape)` combinations must produce
//! exactly the files they claim, and the completed task record must surface
//! every generated deliverable with its real byte size.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use insar_application_service::{
    ApplicationService, ApplicationServiceConfig, CapabilityRuntimeObservations, DemOperationPort,
    DemTransferEvent, StandaloneDemTaskRequest,
};
use insar_core::{
    AsfRemoteSearchRequest, AsfRemoteSearchResponse, BuildCapabilityState, ContractError,
    DownloadItemProgress, DownloadItemResult, DownloadOutcome, ProviderResult,
    RuntimeReadinessState, StoreTaskPageRequest, TaskLifecycleStatus,
};
use insar_download::{DownloadWork, DownloadWorker, WorkerControl};
use insar_service::LiveAsfSearch;
use serde_json::{json, Map, Value};

struct Temp {
    root: PathBuf,
    database: PathBuf,
}

impl Temp {
    fn new(label: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("insar-dem-export-{label}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        Self {
            database: root.join("tasks.sqlite3"),
            root,
        }
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct EmptySearch;

impl LiveAsfSearch for EmptySearch {
    fn search(
        &self,
        _request: &AsfRemoteSearchRequest,
        _cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<AsfRemoteSearchResponse> {
        Err(ContractError::new("FIXTURE_NO_SEARCH", "synthetic", Map::new()).unwrap())
    }
}

struct UnusedWorker;

impl DownloadWorker for UnusedWorker {
    fn execute(
        &self,
        work: DownloadWork,
        _control: WorkerControl,
        _progress: &mut dyn FnMut(DownloadItemProgress),
    ) -> DownloadItemResult {
        DownloadItemResult {
            task_id: work.task.task_id,
            item_id: work.item.item_id,
            outcome: DownloadOutcome::Completed,
            destination: work.task.output_root,
            bytes_written: 0,
            attempt_count: 1,
            failure: None,
            finished_at: "2026-12-31T00:00:05Z".into(),
        }
    }
}

/// Synthetic native port: it performs the DEM download and conversion the way
/// the product-owned GIS runtime would, writing real files to disk.
struct SyntheticDemPort;

impl DemOperationPort for SyntheticDemPort {
    fn call(&self, operation: &str, payload: Value) -> Result<Value, String> {
        self.call_with_transfer_progress(operation, payload, &|| false, &mut |_| {})
    }

    fn call_with_transfer_progress(
        &self,
        operation: &str,
        payload: Value,
        _interrupted: &(dyn Fn() -> bool + Sync),
        _progress: &mut dyn FnMut(DemTransferEvent),
    ) -> Result<Value, String> {
        assert_eq!(operation, "dem_download");
        let input = PathBuf::from(payload["input_path"].as_str().unwrap());
        let output_root = PathBuf::from(payload["output_root"].as_str().unwrap());
        let convert_to_wgs84_ellipsoid = payload["convert_to_wgs84_ellipsoid"].as_bool().unwrap();
        let export_sarscape = payload["export_sarscape"].as_bool().unwrap();
        let source_vertical_datum = payload["source_vertical_datum"]
            .as_str()
            .unwrap()
            .to_owned();
        fs::create_dir_all(&output_root).map_err(|error| error.to_string())?;
        fs::write(&input, b"raw-dem-bytes").map_err(|error| error.to_string())?;

        let mut conversion = Map::new();
        if convert_to_wgs84_ellipsoid {
            let stem = input
                .file_stem()
                .and_then(|value| value.to_str())
                .unwrap()
                .to_owned();
            let ellipsoid = output_root.join(format!("{stem}_ellipsoid.tif"));
            fs::write(&ellipsoid, b"ellipsoid-dem-bytes").map_err(|error| error.to_string())?;
            conversion.insert("ellipsoid_path".to_owned(), json!(ellipsoid));
            conversion.insert("ellipsoid_datum".to_owned(), json!(source_vertical_datum));
        }
        if export_sarscape {
            let stem = input
                .file_stem()
                .and_then(|value| value.to_str())
                .unwrap()
                .to_owned();
            let derived = if convert_to_wgs84_ellipsoid {
                format!("{stem}_ellipsoid.tif")
            } else {
                input.to_string_lossy().to_string()
            };
            let sarscape = output_root.join(format!("{stem}_dem"));
            fs::write(&sarscape, derived.as_bytes()).map_err(|error| error.to_string())?;
            fs::write(sarscape.with_file_name(format!("{stem}_dem.hdr")), b"hdr")
                .map_err(|error| error.to_string())?;
            fs::write(sarscape.with_file_name(format!("{stem}_dem.sml")), b"sml")
                .map_err(|error| error.to_string())?;
            conversion.insert("sarscape_path".to_owned(), json!(sarscape));
            conversion.insert("derived_from".to_owned(), json!(derived));
        }
        let bytes_written = fs::metadata(&input)
            .map(|metadata| metadata.len())
            .unwrap_or(0);
        Ok(json!({
            "ok": true,
            "raw_path": input,
            "bytes_written": bytes_written,
            "native_gis_available": true,
            "conversion": conversion,
        }))
    }
}

fn service(temp: &Temp) -> ApplicationService {
    ApplicationService::with_fixture_business_runtime(
        ApplicationServiceConfig::business_store(&temp.database)
            .with_capability_runtime_observations(
                CapabilityRuntimeObservations::default()
                    .with_build(
                        "dem-provider.copernicus-aws.v1",
                        BuildCapabilityState::Available,
                    )
                    .with_runtime(
                        "dem-provider.copernicus-aws.v1",
                        RuntimeReadinessState::Ready,
                    )
                    .with_build(
                        "dem-provider.user-local.v1",
                        BuildCapabilityState::Available,
                    )
                    .with_runtime("dem-provider.user-local.v1", RuntimeReadinessState::Ready),
            ),
        Arc::new(EmptySearch),
        Arc::new(UnusedWorker),
    )
    .attach_dem_operation_port(Arc::new(SyntheticDemPort))
}

fn status(app: &ApplicationService, id: &str) -> TaskLifecycleStatus {
    app.core_restore(false)
        .unwrap()
        .core
        .tasks
        .into_iter()
        .find(|task| task.task_id == id)
        .unwrap()
        .status
}

fn wait_for(app: &ApplicationService, id: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while status(app, id) != TaskLifecycleStatus::Completed {
        assert!(Instant::now() < deadline, "DEM task did not complete");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn create(
    app: &ApplicationService,
    temp: &Temp,
    id: &str,
    convert_to_wgs84_ellipsoid: bool,
    export_sarscape: bool,
) -> String {
    app.create_standalone_dem_task(&StandaloneDemTaskRequest {
        request_id: format!("request-{id}"),
        task_id: id.to_owned(),
        dataset: "COP30".to_owned(),
        provider: "COPERNICUS_AWS".to_owned(),
        bbox: vec![100.0, 30.0, 100.05, 30.05],
        output_root: temp.root.join(format!("output-{id}")),
        convert: false,
        convert_to_wgs84_ellipsoid: Some(convert_to_wgs84_ellipsoid),
        export_sarscape: Some(export_sarscape),
        concurrency: 1,
        created_at: "2026-12-31T00:00:00Z".to_owned(),
    })
    .unwrap();
    // The frozen operation payload must truthfully carry the two independent
    // flags and the resolved target datum.
    let page = app
        .task_page(&StoreTaskPageRequest {
            task_id: id.to_owned(),
            expected_revision: 0,
            page_index: 0,
            page_size: 50,
        })
        .unwrap();
    let payload = &page.items[0].item.payload;
    assert_eq!(
        payload["convert_to_wgs84_ellipsoid"],
        json!(convert_to_wgs84_ellipsoid)
    );
    assert_eq!(payload["export_sarscape"], json!(export_sarscape));
    assert_eq!(
        payload["target_vertical_datum"],
        json!(if convert_to_wgs84_ellipsoid {
            "WGS84_ELLIPSOID"
        } else {
            "EGM2008"
        })
    );
    id.to_owned()
}

fn deliverables_of(app: &ApplicationService, task_id: &str) -> Vec<Value> {
    let revision = app
        .core_restore(false)
        .unwrap()
        .core
        .tasks
        .into_iter()
        .find(|task| task.task_id == task_id)
        .unwrap()
        .revision;
    let page = app
        .task_page(&StoreTaskPageRequest {
            task_id: task_id.to_owned(),
            expected_revision: revision,
            page_index: 0,
            page_size: 50,
        })
        .unwrap();
    page.items[0]
        .item
        .metadata
        .get("dem_deliverables")
        .and_then(Value::as_array)
        .expect("DEM deliverables are projected into the task page")
        .clone()
}

fn disk_files(output_root: &Path) -> Vec<String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(output_root).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            names.push(entry.file_name().to_string_lossy().to_string());
        }
    }
    names.sort();
    names
}

#[test]
fn all_four_export_combinations_write_and_record_exact_files() {
    let temp = Temp::new("four-combinations");
    let app = service(&temp);
    for (index, (convert, sarscape)) in [(false, false), (true, false), (false, true), (true, true)]
        .into_iter()
        .enumerate()
    {
        let id = format!("dem-{index}");
        create(&app, &temp, &id, convert, sarscape);
        wait_for(&app, &id);
        let output_root = temp.root.join(format!("output-{id}"));
        let recorded = deliverables_of(&app, &id);
        let raw_path = PathBuf::from(recorded[0]["path"].as_str().unwrap());
        assert!(raw_path.starts_with(&output_root));
        let stem = raw_path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap()
            .to_owned();
        let mut expected = vec![format!("{stem}.tif")];
        if convert {
            expected.push(format!("{stem}_ellipsoid.tif"));
        }
        if sarscape {
            expected.push(format!("{stem}_dem"));
            expected.push(format!("{stem}_dem.hdr"));
            expected.push(format!("{stem}_dem.sml"));
        }
        expected.sort();
        assert_eq!(
            disk_files(&output_root),
            expected,
            "combo ({convert}, {sarscape}) wrote unexpected files"
        );

        assert_eq!(recorded.len(), expected.len());
        for role in [
            "raw_dem",
            "ellipsoid_dem",
            "sarscape_dem",
            "sarscape_hdr",
            "sarscape_sml",
        ] {
            let wanted = expected.iter().position(|name| match role {
                "ellipsoid_dem" => name.ends_with("_ellipsoid.tif"),
                "sarscape_dem" => {
                    name.ends_with("_dem") && !name.ends_with(".hdr") && !name.ends_with(".sml")
                }
                "sarscape_hdr" => name.ends_with(".hdr"),
                "sarscape_sml" => name.ends_with(".sml"),
                _ => {
                    !name.ends_with("_ellipsoid.tif")
                        && !name.ends_with("_dem")
                        && !name.ends_with(".hdr")
                        && !name.ends_with(".sml")
                }
            });
            let present = recorded.iter().position(|value| value["role"] == role);
            assert_eq!(
                present.is_some(),
                wanted.is_some(),
                "role {role} truthfulness for combo ({convert}, {sarscape})"
            );
            if let (Some(present), Some(wanted)) = (present, wanted) {
                let path = recorded[present]["path"].as_str().unwrap().to_owned();
                assert_eq!(
                    PathBuf::from(&path),
                    output_root.join(expected[wanted].clone()),
                    "role {role} path truthfulness"
                );
                let size = fs::metadata(&path).unwrap().len();
                assert_eq!(
                    recorded[present]["size_bytes"].as_u64().unwrap(),
                    size,
                    "role {role} byte size truthfulness"
                );
                assert!(size > 0, "role {role} file must not be empty");
            }
        }
    }
}

#[test]
fn legacy_convert_flag_keeps_the_coupled_behavior() {
    let temp = Temp::new("legacy-coupled");
    let app = service(&temp);
    let id = "dem-legacy";
    app.create_standalone_dem_task(&StandaloneDemTaskRequest {
        request_id: "request-legacy".to_owned(),
        task_id: id.to_owned(),
        dataset: "COP30".to_owned(),
        provider: "COPERNICUS_AWS".to_owned(),
        bbox: vec![100.0, 30.0, 100.05, 30.05],
        output_root: temp.root.join("output-legacy"),
        convert: true,
        convert_to_wgs84_ellipsoid: None,
        export_sarscape: None,
        concurrency: 1,
        created_at: "2026-12-31T00:00:00Z".to_owned(),
    })
    .unwrap();
    let page = app
        .task_page(&StoreTaskPageRequest {
            task_id: id.to_owned(),
            expected_revision: 0,
            page_index: 0,
            page_size: 50,
        })
        .unwrap();
    let payload = &page.items[0].item.payload;
    assert_eq!(payload["convert_to_wgs84_ellipsoid"], json!(true));
    assert_eq!(payload["export_sarscape"], json!(true));
    assert_eq!(payload["target_vertical_datum"], json!("WGS84_ELLIPSOID"));
}

#[test]
fn invalid_flags_are_rejected_before_a_task_exists() {
    let temp = Temp::new("invalid-flags");
    let app = service(&temp);
    let err = app
        .create_standalone_dem_task(&StandaloneDemTaskRequest {
            request_id: "request-invalid".to_owned(),
            task_id: "dem-invalid".to_owned(),
            dataset: "COP30".to_owned(),
            provider: "COPERNICUS_AWS".to_owned(),
            // A request window larger than the 10 degree per axis bound must
            // be rejected before any directory or task exists.
            bbox: vec![100.0, 30.0, 120.0, 40.0],
            output_root: temp.root.join("output-invalid"),
            convert: false,
            convert_to_wgs84_ellipsoid: None,
            export_sarscape: None,
            concurrency: 1,
            created_at: "2026-12-31T00:00:00Z".to_owned(),
        })
        .unwrap_err();
    assert_eq!(err.code(), "V3_APPLICATION_INVALID_REQUEST");
    assert!(!temp.root.join("output-invalid").exists());
}
