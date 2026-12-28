//! #22 B slice 5 (Owner decision 2026-11-03, option A): while a search batch
//! is still loading, rows that have *arrived* (are staged) can be checked and
//! downloaded row by row; select-all over the batch waits for its seal.
//!
//! A task snapshot must reference a frozen `search_batches` row, and the
//! loading batch is written there exactly once, by its seal. So admission of
//! arrived rows freezes exactly those staged rows into a small derived batch
//! (`delivery_kind = progressive_admission`, `derived_from_batch_id` = the
//! loading batch) and creates the task against it in one transaction. Every
//! derived candidate carries `metadata.source_item_id`, so the existing
//! reverse index links the task back to the loading batch (`derived`
//! relation): the loading batch's pages show the row state while it loads and
//! after it seals under the same batch id, and admission deduplicates against
//! those links ([`TaskStore::active_task_for_products`]).
//!
//! A row that has not arrived is never frozen: the read refuses it with
//! [`StoreError::RowsNotYetLoaded`], and the write transaction re-checks every
//! derived candidate byte-for-byte against the staged (or, after a racing
//! seal, the sealed) row before anything is written.

use std::collections::HashMap;

use insar_core::{
    FrozenSearchBatch, FrozenTaskSnapshot, SearchWorkbenchState, SnapshotItem,
    StoreCreateTaskRequest, StoreSearchBatchRequest,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::Value;

use crate::repository::StoredTask;
use crate::{StoreError, TaskStore};

/// Shared upper bound for explicit task item selections and progressive
/// loading admissions, aligned with `all_match` batch admission (10,000 items).
/// Store queries pass the ID list via SQLite `json_each` (single bind param),
/// keeping bind-parameter usage constant regardless of selection size.
pub const MAX_EXPLICIT_TASK_ITEMS: usize = 10_000;

/// `query.delivery_kind` of a batch frozen from arrived rows of a loading
/// batch. Admission deduplication follows `derived` links only for tasks
/// frozen from such a batch, so every other derived delivery keeps its
/// existing semantics.
pub const PROGRESSIVE_ADMISSION_DELIVERY_KIND: &str = "progressive_admission";

const DERIVED_FROM_KEY: &str = "derived_from_batch_id";
const DELIVERY_KIND_KEY: &str = "delivery_kind";
const SOURCE_ITEM_ID_KEY: &str = "source_item_id";

/// Whether a task snapshot query names a progressive admission batch.
pub(crate) fn is_progressive_admission_query(query: &serde_json::Map<String, Value>) -> bool {
    query.get(DELIVERY_KIND_KEY).and_then(Value::as_str)
        == Some(PROGRESSIVE_ADMISSION_DELIVERY_KIND)
}

/// Resolve a progressive task to its immutable, sealed original batch. The
/// derived header and every initially frozen source candidate must agree with
/// that batch before callers use its other rows for an operation.
pub(crate) fn verified_progressive_source(
    connection: &Connection,
    snapshot: &FrozenTaskSnapshot,
) -> Result<Option<String>, StoreError> {
    if !is_progressive_admission_query(&snapshot.query) {
        return Ok(None);
    }
    let source_id = snapshot
        .query
        .get(DERIVED_FROM_KEY)
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && *id != snapshot.batch_id)
        .ok_or_else(|| StoreError::invalid("progressive task lacks its source batch"))?;
    if !crate::batch_progress::batch_is_sealed(connection, source_id)? {
        return Err(crate::batch_progress::missing_batch_error(
            connection, source_id,
        ));
    }
    let header_json: String = connection
        .query_row(
            "SELECT json_set(snapshot_json, '$.candidates', json('[]')) FROM search_batches \
         WHERE batch_id = ?1 AND json_type(snapshot_json, '$.candidates') = 'array'",
            [source_id],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| StoreError::invalid("progressive source header is invalid"))?;
    let source: FrozenSearchBatch =
        serde_json::from_str(&header_json).map_err(StoreError::Corrupt)?;
    source.validate().map_err(StoreError::invalid)?;
    let derived = crate::repository::load_batch(connection, &snapshot.batch_id)?
        .ok_or_else(|| StoreError::invalid("progressive admission batch is missing"))?;
    if derived.candidates.is_empty() || derived.candidates.len() > MAX_EXPLICIT_TASK_ITEMS {
        return Err(StoreError::invalid(
            "progressive admission candidate count is invalid",
        ));
    }
    let mut expected = source.clone();
    expected.batch_id = derived.batch_id.clone();
    expected.created_at = derived.created_at.clone();
    expected.search_stats = None;
    expected.query.insert(
        DERIVED_FROM_KEY.to_owned(),
        Value::String(source_id.to_owned()),
    );
    expected.query.insert(
        DELIVERY_KIND_KEY.to_owned(),
        Value::String(PROGRESSIVE_ADMISSION_DELIVERY_KIND.to_owned()),
    );
    let mut header = derived.clone();
    header.candidates.clear();
    if header != expected
        || source.batch_id != source_id
        || snapshot.provider_id != derived.provider_id
        || snapshot.schema_version != derived.schema_version
        || snapshot.aoi_name != derived.aoi_name
        || snapshot.aoi_geojson != derived.aoi_geojson
        || snapshot.query != derived.query
        || source.query.contains_key(DERIVED_FROM_KEY)
        || source.query.contains_key(DELIVERY_KIND_KEY)
    {
        return Err(StoreError::invalid(
            "progressive task source binding is invalid",
        ));
    }
    let ids: Vec<String> = derived
        .candidates
        .iter()
        .map(|item| item.item_id.clone())
        .collect();
    validate_item_ids(&ids)?;
    let rows = crate::batch_candidates::load_batch_candidate_items_connection(
        connection, source_id, &ids,
    )?
    .ok_or(StoreError::NotFound)?;
    if rows.len() != derived.candidates.len() {
        return Err(StoreError::invalid(
            "progressive admission source rows are missing",
        ));
    }
    let originals: HashMap<&str, &SnapshotItem> = rows
        .iter()
        .map(|item| (item.item_id.as_str(), item))
        .collect();
    for item in &derived.candidates {
        let mut unlinked = item.clone();
        if unlinked
            .metadata
            .remove(SOURCE_ITEM_ID_KEY)
            .as_ref()
            .and_then(Value::as_str)
            != Some(item.item_id.as_str())
            || originals.get(item.item_id.as_str()).copied() != Some(&unlinked)
        {
            return Err(StoreError::invalid(
                "progressive admission source row differs",
            ));
        }
    }
    Ok(Some(source_id.to_owned()))
}

impl TaskStore {
    /// Original batch for a progressive task, after the source is sealed and
    /// the persisted binding has been checked. Other tasks return None.
    pub fn progressive_task_source_batch_id(
        &self,
        task_id: &str,
    ) -> Result<Option<String>, StoreError> {
        let task = crate::repository::load_compact_task_connection(&self.connection, task_id)?
            .ok_or(StoreError::NotFound)?;
        verified_progressive_source(&self.connection, &task.snapshot)
    }
}

fn requested_ids_json(item_ids: &[String]) -> Result<String, StoreError> {
    serde_json::to_string(item_ids).map_err(StoreError::Corrupt)
}

/// The staged JSON of `item_ids` for a loading request, keyed by item id.
fn staged_rows(
    connection: &Connection,
    request_id: &str,
    item_ids: &[String],
) -> Result<HashMap<String, String>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT item_id, item_json FROM search_batch_staging_candidates \
         WHERE request_id = ?1 AND item_id IN (SELECT value FROM json_each(?2))",
    )?;
    let rows = statement
        .query_map(params![request_id, requested_ids_json(item_ids)?], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<HashMap<_, _>, _>>()?;
    Ok(rows)
}

/// The sealed JSON of `item_ids` in a batch that sealed after the admission
/// batch was read (the progressive seal always writes candidate rows).
fn sealed_rows(
    connection: &Connection,
    batch_id: &str,
    item_ids: &[String],
) -> Result<HashMap<String, String>, StoreError> {
    if !matches!(
        crate::batch_candidates::candidate_rows_kind_connection(connection, batch_id)?,
        Some(crate::batch_candidates::StoreCandidateKind::Rows)
    ) {
        return Err(StoreError::invalid(
            "sealed progressive batch candidate rows are missing",
        ));
    }
    let rows = crate::batch_candidates::load_batch_candidate_items_connection(
        connection, batch_id, item_ids,
    )?
    .ok_or(StoreError::NotFound)?;
    rows.into_iter()
        .map(|item| {
            let json = serde_json::to_string(&item).map_err(StoreError::Corrupt)?;
            Ok((item.item_id, json))
        })
        .collect()
}

fn decode_item(json: &str) -> Result<SnapshotItem, StoreError> {
    let item: SnapshotItem = serde_json::from_str(json).map_err(StoreError::Corrupt)?;
    item.validate().map_err(StoreError::invalid)?;
    Ok(item)
}

fn validate_item_ids(item_ids: &[String]) -> Result<(), StoreError> {
    if item_ids.is_empty() || item_ids.len() > MAX_EXPLICIT_TASK_ITEMS {
        return Err(StoreError::invalid(format!(
            "a loading admission names between 1 and {MAX_EXPLICIT_TASK_ITEMS} rows"
        )));
    }
    let unique = item_ids
        .iter()
        .map(String::as_str)
        .collect::<std::collections::HashSet<_>>();
    if unique.len() != item_ids.len() || item_ids.iter().any(|id| id.trim().is_empty()) {
        return Err(StoreError::invalid(
            "loading admission row IDs must be unique and non-empty",
        ));
    }
    Ok(())
}

impl TaskStore {
    /// The admission batch for exact arrived rows of a loading batch, built
    /// in memory (nothing is written). `Ok(None)` when `loading_batch_id` is
    /// not loading (sealed, never published or unknown): the caller keeps the
    /// classic frozen-batch path. A row that has not arrived is the typed
    /// [`StoreError::RowsNotYetLoaded`]. Candidates are in the frozen
    /// (item-ID) order and each carries `metadata.source_item_id`.
    pub fn loading_admission_batch(
        &self,
        loading_batch_id: &str,
        item_ids: &[String],
        admission_batch_id: &str,
        created_at: &str,
    ) -> Result<Option<FrozenSearchBatch>, StoreError> {
        validate_item_ids(item_ids)?;
        let Some(request_id) =
            crate::batch_progress::loading_request_for_batch(&self.connection, loading_batch_id)?
        else {
            return Ok(None);
        };
        let header_json: String = self
            .connection
            .query_row(
                "SELECT batch_header_json FROM search_batch_staging WHERE request_id = ?1",
                [&request_id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound)?;
        let mut batch: FrozenSearchBatch =
            serde_json::from_str(&header_json).map_err(StoreError::Corrupt)?;
        if batch.query.contains_key(DERIVED_FROM_KEY) || batch.query.contains_key(DELIVERY_KIND_KEY)
        {
            return Err(StoreError::invalid(
                "loading batch uses reserved admission query fields",
            ));
        }
        let rows = staged_rows(&self.connection, &request_id, item_ids)?;
        if rows.len() != item_ids.len() {
            return Err(StoreError::RowsNotYetLoaded {
                batch_id: loading_batch_id.to_owned(),
            });
        }
        let mut sorted: Vec<&String> = item_ids.iter().collect();
        sorted.sort();
        let mut candidates = Vec::with_capacity(sorted.len());
        for item_id in sorted {
            let mut item = decode_item(&rows[item_id])?;
            if item.metadata.contains_key(SOURCE_ITEM_ID_KEY) {
                return Err(StoreError::invalid(
                    "loading batch row uses reserved admission source field",
                ));
            }
            item.metadata.insert(
                SOURCE_ITEM_ID_KEY.to_owned(),
                Value::String(item.item_id.clone()),
            );
            candidates.push(item);
        }
        batch.batch_id = admission_batch_id.to_owned();
        batch.created_at = created_at.to_owned();
        batch.search_stats = None;
        batch.query.insert(
            DERIVED_FROM_KEY.to_owned(),
            Value::String(loading_batch_id.to_owned()),
        );
        batch.query.insert(
            DELIVERY_KIND_KEY.to_owned(),
            Value::String(PROGRESSIVE_ADMISSION_DELIVERY_KIND.to_owned()),
        );
        batch.candidates = candidates;
        batch.validate().map_err(StoreError::invalid)?;
        Ok(Some(batch))
    }

    /// Atomically freeze an admission batch from
    /// [`Self::loading_admission_batch`] and create its task. Inside the write
    /// transaction every candidate (without its `source_item_id` link) must
    /// equal the row still staged for the loading batch, or the row its seal
    /// wrote if it sealed meanwhile; otherwise nothing is written. `explicit`
    /// carries the source product ids and task items of an explicit (burst
    /// asset) task.
    pub fn create_task_from_loading_admission(
        &mut self,
        loading_batch_id: &str,
        admission: &FrozenSearchBatch,
        request: &StoreCreateTaskRequest,
        explicit: Option<(&[String], &[SnapshotItem])>,
    ) -> Result<StoredTask, StoreError> {
        if admission
            .query
            .get(DERIVED_FROM_KEY)
            .and_then(Value::as_str)
            != Some(loading_batch_id)
            || !is_progressive_admission_query(&admission.query)
            || admission.batch_id == loading_batch_id
            || request.batch_id != admission.batch_id
            || admission.candidates.is_empty()
        {
            return Err(StoreError::invalid(
                "a loading admission batch must derive from its loading batch",
            ));
        }
        let item_ids: Vec<String> = admission
            .candidates
            .iter()
            .map(|item| item.item_id.clone())
            .collect();
        validate_item_ids(&item_ids)?;
        let admission_ids = item_ids
            .iter()
            .map(String::as_str)
            .collect::<std::collections::HashSet<_>>();
        let requested_sources =
            explicit.map_or(request.selected_item_ids.as_slice(), |(ids, _)| ids);
        validate_item_ids(requested_sources)?;
        if requested_sources
            .iter()
            .map(String::as_str)
            .collect::<std::collections::HashSet<_>>()
            != admission_ids
            || (explicit.is_none()
                && request
                    .checked_item_ids
                    .iter()
                    .map(String::as_str)
                    .collect::<std::collections::HashSet<_>>()
                    != admission_ids)
        {
            return Err(StoreError::invalid(
                "loading admission must match the selected sources",
            ));
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (rows, source_header_json) =
            match crate::batch_progress::loading_request_for_batch(&transaction, loading_batch_id)?
            {
                Some(request_id) => {
                    let header: String = transaction.query_row(
                        "SELECT batch_header_json FROM search_batch_staging WHERE request_id = ?1",
                        [&request_id],
                        |row| row.get(0),
                    )?;
                    (staged_rows(&transaction, &request_id, &item_ids)?, header)
                }
                None if crate::batch_progress::batch_is_sealed(&transaction, loading_batch_id)? => {
                    let (length, header): (Option<i64>, String) = transaction.query_row(
                        "SELECT json_array_length(snapshot_json, '$.candidates'), \
                         json_set(snapshot_json, '$.candidates', json('[]')) \
                         FROM search_batches WHERE batch_id = ?1",
                        [loading_batch_id],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )?;
                    if length.is_none() {
                        return Err(StoreError::invalid(
                            "sealed batch candidate array is invalid",
                        ));
                    }
                    (
                        sealed_rows(&transaction, loading_batch_id, &item_ids)?,
                        header,
                    )
                }
                None => return Err(StoreError::NotFound),
            };
        let mut expected: FrozenSearchBatch =
            serde_json::from_str(&source_header_json).map_err(StoreError::Corrupt)?;
        if expected.batch_id != loading_batch_id
            || expected.query.contains_key(DERIVED_FROM_KEY)
            || expected.query.contains_key(DELIVERY_KIND_KEY)
        {
            return Err(StoreError::invalid(
                "invalid source batch for loading admission",
            ));
        }
        expected.batch_id = admission.batch_id.clone();
        expected.created_at = admission.created_at.clone();
        expected.search_stats = None;
        expected.candidates.clear();
        expected.query.insert(
            DERIVED_FROM_KEY.to_owned(),
            Value::String(loading_batch_id.to_owned()),
        );
        expected.query.insert(
            DELIVERY_KIND_KEY.to_owned(),
            Value::String(PROGRESSIVE_ADMISSION_DELIVERY_KIND.to_owned()),
        );
        let mut actual = admission.clone();
        actual.candidates.clear();
        if actual != expected {
            return Err(StoreError::invalid(
                "loading admission header differs from its source",
            ));
        }
        let requested_json = serde_json::to_string(&item_ids).map_err(StoreError::Corrupt)?;
        let conflict: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM batch_task_items i JOIN task_runtime r ON r.task_id = i.task_id \
             LEFT JOIN task_tombstones d ON d.task_id = i.task_id WHERE i.source_batch_id = ?1 \
             AND i.source_item_id IN (SELECT value FROM json_each(?2)) AND i.task_id != ?3 \
             AND d.task_id IS NULL AND r.status IN ('queued','running','paused','interrupted'))",
            params![loading_batch_id, requested_json, request.task_id], |row| row.get(0),
        )?;
        if conflict {
            return Err(StoreError::PartialActiveTaskOverlap);
        }
        for candidate in &admission.candidates {
            let Some(json) = rows.get(&candidate.item_id) else {
                return Err(StoreError::RowsNotYetLoaded {
                    batch_id: loading_batch_id.to_owned(),
                });
            };
            let mut unlinked = candidate.clone();
            if unlinked
                .metadata
                .remove(SOURCE_ITEM_ID_KEY)
                .and_then(|value| value.as_str().map(str::to_owned))
                .as_deref()
                != Some(candidate.item_id.as_str())
            {
                return Err(StoreError::invalid(
                    "a loading admission row must link to itself",
                ));
            }
            if decode_item(json)? != unlinked {
                return Err(StoreError::invalid(
                    "a loading admission row differs from the arrived row",
                ));
            }
        }
        let parents = item_ids
            .iter()
            .map(|id| {
                rows.get(id)
                    .ok_or_else(|| StoreError::invalid("loading source row is missing"))
                    .and_then(|json| decode_item(json))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let contains_burst = parents.iter().any(|item| {
            item.provider_id == "asf.catalog"
                && item
                    .metadata
                    .get("dataset")
                    .and_then(Value::as_str)
                    .is_some_and(|dataset| dataset.eq_ignore_ascii_case("SLC-BURST"))
        });
        if contains_burst && explicit.is_none() {
            return Err(StoreError::invalid(
                "loading Burst requires explicit assets",
            ));
        }
        if let Some((_, task_items)) = explicit {
            // The progressive explicit path is the unified Burst All policy.
            // Derive executable assets again from transaction-checked rows.
            if request.layout != insar_core::DownloadLayout::Direct {
                return Err(StoreError::invalid("loading Burst requires direct layout"));
            }
            insar_core::validate_burst_task_items_for_policy(
                &parents,
                insar_core::BurstAssetPolicy::All,
                task_items,
            )
            .map_err(|_| StoreError::invalid("loading Burst assets differ from source"))?;
        }
        crate::repository::save_search_batch_in_transaction(
            &transaction,
            &StoreSearchBatchRequest {
                batch: admission.clone(),
                workbench: SearchWorkbenchState {
                    batch_id: admission.batch_id.clone(),
                    checked_item_ids: Vec::new(),
                    page_index: 0,
                    page_size: request.page_size,
                    revision: 0,
                },
                activate_workbench: false,
            },
        )?;
        let stored = match explicit {
            Some((source_item_ids, task_items)) => {
                crate::repository::create_task_with_explicit_items_in_transaction(
                    &transaction,
                    request,
                    source_item_ids,
                    task_items,
                    None,
                    None,
                )?
            }
            None => {
                crate::repository::create_task_in_transaction(&transaction, request, None, None)?
            }
        };
        transaction.commit()?;
        Ok(stored)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use insar_core::{
        AssetRole, DownloadLayout, FrozenSearchBatch, ProviderAsset, SearchWorkbenchState,
        SnapshotItem, StoreCreateTaskRequest,
    };
    use serde_json::{json, Map, Value};

    use crate::{StoreSearchBatchStagingRequest, TaskStore};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_db_path(label: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "insar-store-loading-admission-{label}-{}-{seq}.sqlite3",
            std::process::id()
        ))
    }

    fn burst_parent_fixture(scene_id: &str) -> SnapshotItem {
        let parent_id = format!("ASF::SLC-BURST::{scene_id}");
        let make_asset =
            |role: AssetRole, file: &str, media_type: &str, size_bytes: Option<i64>| {
                let asset_key = format!("{scene_id}:{file}");
                ProviderAsset {
                    stable_asset_key: Some(
                        insar_core::stable_asset_key(&parent_id, &asset_key).unwrap(),
                    ),
                    asset_key: Some(asset_key),
                    access_descriptor: None,
                    role,
                    native_roles: vec!["USE SERVICE API".to_owned()],
                    url: Some(format!(
                        "https://sentinel1-burst.asf.alaska.edu/{scene_id}/{file}"
                    )),
                    file_name: Some(file.to_owned()),
                    media_type: Some(media_type.to_owned()),
                    size_bytes,
                }
            };
        let assets = vec![
            make_asset(
                AssetRole::Primary,
                "measurement.tiff",
                "image/tiff",
                Some(1_024),
            ),
            make_asset(AssetRole::Metadata, "metadata.xml", "application/xml", None),
        ];
        let mut metadata = Map::new();
        metadata.insert("provider".to_owned(), json!("asf.catalog"));
        metadata.insert("dataset".to_owned(), json!("SLC-BURST"));
        metadata.insert("product_family".to_owned(), json!("BURST"));
        metadata.insert("scene_id".to_owned(), json!(scene_id));
        metadata.insert(
            "assets".to_owned(),
            serde_json::to_value(assets).expect("serialize burst assets"),
        );
        SnapshotItem {
            item_id: parent_id,
            provider_id: "asf.catalog".to_owned(),
            display_name: scene_id.to_owned(),
            acquisition_datetime: Some("2025-05-01T10:09:28Z".to_owned()),
            footprint_geojson: None,
            metadata,
            payload: Map::new(),
            asset_access: None,
            execution_policy: None,
        }
    }

    fn publish_loading_burst_batch(store: &mut TaskStore, request_id: &str, batch_id: &str) {
        let header = FrozenSearchBatch {
            schema_version: 1,
            batch_id: batch_id.to_owned(),
            provider_id: "asf.catalog".to_owned(),
            created_at: "2026-12-20T00:00:00Z".to_owned(),
            aoi_name: "Synthetic Burst AOI".to_owned(),
            aoi_geojson: None,
            query: json!({
                "dataset": "SLC-BURST",
                "provider_id": "asf.catalog"
            })
            .as_object()
            .unwrap()
            .clone(),
            search_stats: None,
            candidates: Vec::new(),
        };
        store
            .begin_search_batch_staging(&StoreSearchBatchStagingRequest {
                request_id: request_id.to_owned(),
                batch_header: header,
                workbench: SearchWorkbenchState {
                    batch_id: batch_id.to_owned(),
                    checked_item_ids: Vec::new(),
                    page_index: 0,
                    page_size: 24,
                    revision: 0,
                },
                max_candidates: 1_000,
            })
            .expect("begin staging");
        let parents: Vec<SnapshotItem> = (0..250)
            .map(|idx| {
                let scene = if idx == 0 {
                    "S1A_135522_IW1_20250501T100928_VV_E764-BURST".to_owned()
                } else {
                    format!("S1A_{:06}_IW1_20250501T100928_VV_E764-BURST", 135_522 + idx)
                };
                burst_parent_fixture(&scene)
            })
            .collect();
        store
            .append_search_batch_staging_candidates(request_id, &parents)
            .expect("append burst candidates");
        store
            .publish_search_batch_staging_progressive(request_id, Some(500), false)
            .expect("publish progressive");
    }

    #[test]
    fn loading_admission_accepts_reconstruct_safe_burst_items_and_rejects_tampered_assets() {
        let db_path = temp_db_path("burst-reconstruct-safe");
        let mut store = TaskStore::open(&db_path).expect("open store");
        publish_loading_burst_batch(&mut store, "req-burst-safe", "batch-burst-safe");

        let parent_id = "ASF::SLC-BURST::S1A_135522_IW1_20250501T100928_VV_E764-BURST".to_owned();
        let admission = store
            .loading_admission_batch(
                "batch-burst-safe",
                std::slice::from_ref(&parent_id),
                "batch-burst-safe-admit-1",
                "2026-12-20T00:01:00Z",
            )
            .expect("loading admission batch")
            .expect("batch is loading");

        let parent_refs: Vec<&SnapshotItem> = admission.candidates.iter().collect();
        let mut burst_items =
            insar_core::freeze_burst_task_items(&parent_refs, insar_core::BurstAssetPolicy::All)
                .expect("freeze burst task items");
        assert_eq!(burst_items.len(), 2);
        for item in &mut burst_items {
            item.metadata
                .insert("s1_reconstruct_safe".to_owned(), Value::Bool(true));
            item.metadata
                .insert("s1_enforce_esd_min_bursts".to_owned(), Value::Bool(true));
        }
        let item_ids: Vec<String> = burst_items.iter().map(|i| i.item_id.clone()).collect();
        let out_dir = std::env::temp_dir().join("insar-store-loading-admission-out");

        // (1) Tampered Burst asset URL must still be strictly rejected.
        let mut tampered_url = burst_items.clone();
        tampered_url[0].payload.insert(
            "download_url".to_owned(),
            Value::String("https://evil.example/tampered.tiff".to_owned()),
        );
        let tampered_req = StoreCreateTaskRequest {
            task_id: "task-burst-tampered-url".to_owned(),
            batch_id: admission.batch_id.clone(),
            selected_item_ids: item_ids.clone(),
            checked_item_ids: item_ids.clone(),
            page_index: 0,
            page_size: 24,
            output_root: out_dir.clone(),
            layout: DownloadLayout::Direct,
            concurrency: 2,
            created_at: "2026-12-20T00:01:01Z".to_owned(),
        };
        let err = store
            .create_task_from_loading_admission(
                "batch-burst-safe",
                &admission,
                &tampered_req,
                Some((std::slice::from_ref(&parent_id), &tampered_url)),
            )
            .expect_err("tampered Burst URL must be rejected");
        assert!(
            matches!(
                &err,
                crate::StoreError::InvalidSnapshot { reason }
                    if reason.contains("loading Burst assets differ from source")
            ),
            "unexpected error for tampered URL: {err:?}"
        );

        // (2) Tampered item_id must still be strictly rejected.
        let mut tampered_id = burst_items.clone();
        tampered_id[0].item_id = "forged-item-id".to_owned();
        let tampered_id_req = StoreCreateTaskRequest {
            task_id: "task-burst-tampered-id".to_owned(),
            selected_item_ids: tampered_id.iter().map(|i| i.item_id.clone()).collect(),
            checked_item_ids: tampered_id.iter().map(|i| i.item_id.clone()).collect(),
            ..tampered_req.clone()
        };
        let err = store
            .create_task_from_loading_admission(
                "batch-burst-safe",
                &admission,
                &tampered_id_req,
                Some((std::slice::from_ref(&parent_id), &tampered_id)),
            )
            .expect_err("tampered Burst item_id must be rejected");
        assert!(
            matches!(
                &err,
                crate::StoreError::InvalidSnapshot { reason }
                    if reason.contains("loading Burst assets differ from source")
            ),
            "unexpected error for tampered item_id: {err:?}"
        );

        // (3) Non-boolean s1_reconstruct_safe must be rejected.
        let mut bad_flag = burst_items.clone();
        bad_flag[0]
            .metadata
            .insert("s1_reconstruct_safe".to_owned(), json!("yes"));
        let err = store
            .create_task_from_loading_admission(
                "batch-burst-safe",
                &admission,
                &tampered_req,
                Some((std::slice::from_ref(&parent_id), &bad_flag)),
            )
            .expect_err("non-bool s1_reconstruct_safe must be rejected");
        assert!(
            matches!(
                &err,
                crate::StoreError::InvalidSnapshot { reason }
                    if reason.contains("loading Burst assets differ from source")
            ),
            "unexpected error for non-bool flag: {err:?}"
        );

        // (4) Valid s1_reconstruct_safe + s1_enforce_esd_min_bursts succeeds and preserves metadata.
        let ok_req = StoreCreateTaskRequest {
            task_id: "task-burst-safe-ok".to_owned(),
            ..tampered_req
        };
        let created = store
            .create_task_from_loading_admission(
                "batch-burst-safe",
                &admission,
                &ok_req,
                Some((std::slice::from_ref(&parent_id), &burst_items)),
            )
            .expect("valid reconstruct_safe Burst loading admission must succeed");
        assert_eq!(created.snapshot.candidates.len(), 2);
        for candidate in &created.snapshot.candidates {
            assert_eq!(
                candidate
                    .metadata
                    .get("s1_reconstruct_safe")
                    .and_then(Value::as_bool),
                Some(true),
                "s1_reconstruct_safe must be preserved on admitted task candidate"
            );
            assert_eq!(
                candidate
                    .metadata
                    .get("s1_enforce_esd_min_bursts")
                    .and_then(Value::as_bool),
                Some(true),
                "s1_enforce_esd_min_bursts must be preserved on admitted task candidate"
            );
        }

        let _ = std::fs::remove_file(&db_path);
    }

    #[test]
    fn loading_admission_accepts_anchored_s1_esd_asf_neighbor_and_rejects_unanchored() {
        let db_path = temp_db_path("burst-esd-asf-neighbor");
        let mut store = TaskStore::open(&db_path).expect("open store");
        publish_loading_burst_batch(&mut store, "req-burst-esd", "batch-burst-esd");

        let parent_id = "ASF::SLC-BURST::S1A_135522_IW1_20250501T100928_VV_E764-BURST".to_owned();
        let admission = store
            .loading_admission_batch(
                "batch-burst-esd",
                std::slice::from_ref(&parent_id),
                "progressive-admission-esd-1",
                "2026-12-20T00:00:01Z",
            )
            .expect("loading admission batch")
            .expect("admission exists");

        // Build parent + out-of-batch ASF ESD neighbor burst items (2 assets each = 4 total).
        let neighbor_product_id = "S1A_135523_IW1_20250501T100931_VV_E764-BURST";
        let mut neighbor_parent = burst_parent_fixture(neighbor_product_id);
        neighbor_parent
            .metadata
            .insert("product_id".to_owned(), json!(neighbor_product_id));
        neighbor_parent
            .metadata
            .insert(insar_core::S1_ESD_ASF_NEIGHBOR_KEY.to_owned(), json!(true));
        neighbor_parent.metadata.insert(
            insar_core::S1_ESD_ANCHOR_SOURCE_ITEM_ID_KEY.to_owned(),
            json!(parent_id.clone()),
        );
        let combined_parents = [admission.candidates[0].clone(), neighbor_parent];
        let mut burst_items = insar_core::freeze_burst_task_items(
            &combined_parents.iter().collect::<Vec<_>>(),
            insar_core::BurstAssetPolicy::All,
        )
        .expect("freeze parent + ESD neighbor burst assets");
        for item in &mut burst_items {
            item.metadata
                .insert("s1_reconstruct_safe".to_owned(), json!(true));
            item.metadata
                .insert("s1_enforce_esd_min_bursts".to_owned(), json!(true));
        }

        let make_req = |task_id: &str, items: &[SnapshotItem]| StoreCreateTaskRequest {
            task_id: task_id.to_owned(),
            batch_id: admission.batch_id.clone(),
            created_at: "2026-12-20T00:00:02Z".to_owned(),
            output_root: std::env::temp_dir().join("eostage-burst-esd-out"),
            layout: DownloadLayout::Direct,
            concurrency: 2,
            selected_item_ids: items.iter().map(|i| i.item_id.clone()).collect(),
            checked_item_ids: items.iter().map(|i| i.item_id.clone()).collect(),
            page_index: 0,
            page_size: 24,
        };

        // (1) Unanchored / forged s1_esd_asf_neighbor (anchor not in parents) must be rejected.
        let mut unanchored = burst_items.clone();
        for item in &mut unanchored[2..] {
            item.metadata.insert(
                insar_core::S1_ESD_ANCHOR_SOURCE_ITEM_ID_KEY.to_owned(),
                json!("ASF::SLC-BURST::FORGED_NOT_IN_PARENTS-BURST"),
            );
        }
        let unanchored_req = make_req("task-burst-esd-unanchored", &unanchored);
        let err = store
            .create_task_from_loading_admission(
                "batch-burst-esd",
                &admission,
                &unanchored_req,
                Some((std::slice::from_ref(&parent_id), &unanchored)),
            )
            .expect_err("unanchored s1_esd_asf_neighbor must be rejected");
        assert!(
            matches!(
                &err,
                crate::StoreError::InvalidSnapshot { reason }
                    if reason.contains("loading Burst assets differ from source")
            ),
            "unexpected error for unanchored ESD neighbor: {err:?}"
        );

        // (2) Incomplete 1-asset neighbor (missing .xml metadata) must be rejected.
        let single_asset_neighbor = burst_items[..3].to_vec();
        let single_req = make_req("task-burst-esd-half", &single_asset_neighbor);
        let err = store
            .create_task_from_loading_admission(
                "batch-burst-esd",
                &admission,
                &single_req,
                Some((std::slice::from_ref(&parent_id), &single_asset_neighbor)),
            )
            .expect_err("single-asset s1_esd_asf_neighbor must be rejected");
        assert!(
            matches!(
                &err,
                crate::StoreError::InvalidSnapshot { reason }
                    if reason.contains("loading Burst assets differ from source")
            ),
            "unexpected error for single-asset ESD neighbor: {err:?}"
        );

        // (3) Valid anchored s1_esd_asf_neighbor succeeds under progressive loading admission.
        let ok_req = make_req("task-burst-esd-ok", &burst_items);
        let created = store
            .create_task_from_loading_admission(
                "batch-burst-esd",
                &admission,
                &ok_req,
                Some((std::slice::from_ref(&parent_id), &burst_items)),
            )
            .expect("valid anchored s1_esd_asf_neighbor must be admitted during BatchStillLoading");
        assert_eq!(created.snapshot.candidates.len(), 4);

        let _ = std::fs::remove_file(&db_path);
    }
}
