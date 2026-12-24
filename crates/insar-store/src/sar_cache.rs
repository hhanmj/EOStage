use std::cmp::Reverse;

use insar_core::{
    active_control_plane_overlay_revision, catalog_query_superset_contains,
    catalog_search_cache_key_with_overlay_revision, decide_sar_search_cache,
    filter_catalog_batch_for_subset, filter_sar_batch_for_subset_with_limit,
    is_complete_catalog_superset_with_overlay_revision, is_complete_sar_superset,
    sar_query_superset_contains, sar_search_cache_key, CatalogSearchQuery, FrozenSearchBatch,
    FrozenSearchStats, SarSearchCacheDecision, SarSearchQuery, SearchWorkbenchState,
    StoreSearchBatchRequest,
};
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde_json::Value;

use crate::repository::save_search_batch_in_transaction;
use crate::{StoreError, TaskStore};

const SUPERSET_SCAN_LIMIT: i64 = 64;
const MAX_SUPERSET_SNAPSHOT_BYTES: i64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum StoreSarCacheDecision {
    Reuse {
        batch: FrozenSearchBatch,
    },
    SubsetReuse {
        batch: FrozenSearchBatch,
        matched_count: u64,
    },
    Incremental {
        source_batch: FrozenSearchBatch,
        older_than: String,
        missing_results: u64,
    },
    Miss,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoreCatalogCacheHit {
    pub batch: FrozenSearchBatch,
    pub reused_from_superset: bool,
    pub matched_count: Option<u64>,
}

struct SupersetScanRow {
    cache_key: String,
    updated_at_epoch: i64,
    batch_id: String,
    query_json: Option<String>,
    stats_json: Option<String>,
    candidates_len: Option<i64>,
}

struct SupersetCandidateMeta {
    cache_key: String,
    updated_at_epoch: i64,
    batch_id: String,
    candidates_len: usize,
}

impl TaskStore {
    pub fn load_catalog_cache_batch(
        &self,
        query: &CatalogSearchQuery,
        now_epoch: u64,
        max_age_seconds: u64,
    ) -> Result<Option<FrozenSearchBatch>, StoreError> {
        Ok(self
            .load_catalog_cache_hit(query, now_epoch, max_age_seconds)?
            .map(|hit| hit.batch))
    }

    pub fn load_catalog_cache_hit(
        &self,
        query: &CatalogSearchQuery,
        now_epoch: u64,
        max_age_seconds: u64,
    ) -> Result<Option<StoreCatalogCacheHit>, StoreError> {
        self.load_catalog_cache_hit_with_overlay_revision(
            query,
            now_epoch,
            max_age_seconds,
            active_control_plane_overlay_revision(),
        )
    }

    pub fn load_catalog_cache_hit_with_overlay_revision(
        &self,
        query: &CatalogSearchQuery,
        now_epoch: u64,
        max_age_seconds: u64,
        overlay_revision: u64,
    ) -> Result<Option<StoreCatalogCacheHit>, StoreError> {
        let cache_key = catalog_search_cache_key_with_overlay_revision(query, overlay_revision)
            .map_err(|error| StoreError::invalid(error.user_message))?;
        let cutoff = sqlite_epoch(
            now_epoch.saturating_sub(max_age_seconds),
            "catalogue cache expiry cutoff",
        )?;
        let snapshot_json = self
            .connection
            .query_row(
                "SELECT b.snapshot_json \
                 FROM sar_search_batch_cache AS c \
                 JOIN search_batches AS b ON b.batch_id = c.source_batch_id \
                 WHERE c.cache_key = ?1 AND c.updated_at_epoch >= ?2 AND c.complete = 1 \
                 LIMIT 1",
                params![cache_key, cutoff],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        if let Some(snapshot_json) = snapshot_json {
            let batch: FrozenSearchBatch =
                serde_json::from_str(&snapshot_json).map_err(StoreError::Corrupt)?;
            batch.validate().map_err(StoreError::invalid)?;
            let frozen_query: CatalogSearchQuery =
                serde_json::from_value(Value::Object(batch.query.clone()))
                    .map_err(StoreError::Corrupt)?;
            let frozen_key =
                catalog_search_cache_key_with_overlay_revision(&frozen_query, overlay_revision)
                    .map_err(|error| StoreError::invalid(error.user_message))?;
            if frozen_key != cache_key {
                return Err(StoreError::invalid(
                    "catalogue cache pointer query identity differs",
                ));
            }
            return Ok(Some(StoreCatalogCacheHit {
                batch,
                reused_from_superset: false,
                matched_count: None,
            }));
        }

        // Phase 1 & 2: bounded complete-superset fallback for non-paginated queries.
        if query.cursor.is_some() {
            return Ok(None);
        }
        self.load_catalog_superset_hit(query, cutoff, overlay_revision)
    }

    fn scan_fresh_complete_cache_rows(
        &self,
        cutoff: i64,
    ) -> Result<Vec<SupersetScanRow>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT c.cache_key, \
                    c.updated_at_epoch, \
                    b.batch_id, \
                    CASE WHEN length(CAST(b.snapshot_json AS BLOB)) <= ?3 AND json_valid(b.snapshot_json) AND json_type(b.snapshot_json, '$.query') = 'object' THEN json_extract(b.snapshot_json, '$.query') ELSE NULL END, \
                    CASE WHEN length(CAST(b.snapshot_json AS BLOB)) <= ?3 AND json_valid(b.snapshot_json) AND json_type(b.snapshot_json, '$.search_stats') = 'object' THEN json_extract(b.snapshot_json, '$.search_stats') ELSE NULL END, \
                    CASE WHEN length(CAST(b.snapshot_json AS BLOB)) <= ?3 AND json_valid(b.snapshot_json) AND json_type(b.snapshot_json, '$.candidates') = 'array' THEN json_array_length(b.snapshot_json, '$.candidates') ELSE NULL END \
             FROM sar_search_batch_cache AS c \
             JOIN search_batches AS b ON b.batch_id = c.source_batch_id \
             WHERE c.updated_at_epoch >= ?1 \
               AND c.complete = 1 \
               AND length(CAST(b.snapshot_json AS BLOB)) <= ?3 \
             ORDER BY c.updated_at_epoch DESC, c.cache_key ASC \
             LIMIT ?2",
        )?;
        let rows = statement
            .query_map(
                params![cutoff, SUPERSET_SCAN_LIMIT, MAX_SUPERSET_SNAPSHOT_BYTES],
                |row| {
                    let (Ok(cache_key), Ok(updated_at_epoch), Ok(batch_id)) = (
                        row.get::<_, String>(0),
                        row.get::<_, i64>(1),
                        row.get::<_, String>(2),
                    ) else {
                        return Ok(None);
                    };
                    Ok(Some(SupersetScanRow {
                        cache_key,
                        updated_at_epoch,
                        batch_id,
                        query_json: row.get::<_, Option<String>>(3).ok().flatten(),
                        stats_json: row.get::<_, Option<String>>(4).ok().flatten(),
                        candidates_len: row.get::<_, Option<i64>>(5).ok().flatten(),
                    }))
                },
            )?
            .collect::<Result<Vec<Option<SupersetScanRow>>, _>>()?
            .into_iter()
            .flatten()
            .collect();
        Ok(rows)
    }

    fn load_catalog_superset_hit(
        &self,
        query: &CatalogSearchQuery,
        cutoff: i64,
        overlay_revision: u64,
    ) -> Result<Option<StoreCatalogCacheHit>, StoreError> {
        let rows = self.scan_fresh_complete_cache_rows(cutoff)?;
        let mut candidates = Vec::new();
        for row in rows {
            let (Some(query_json), Some(stats_json), Some(len_i64)) =
                (&row.query_json, &row.stats_json, row.candidates_len)
            else {
                continue;
            };
            let Ok(candidates_len) = usize::try_from(len_i64) else {
                continue;
            };
            let Ok(cached_query) = serde_json::from_str::<CatalogSearchQuery>(query_json) else {
                continue;
            };
            let Ok(stats) = serde_json::from_str::<FrozenSearchStats>(stats_json) else {
                continue;
            };
            if !is_complete_catalog_superset_with_overlay_revision(
                &cached_query,
                &row.cache_key,
                Some(&stats),
                candidates_len,
                true,
                overlay_revision,
            ) {
                continue;
            }
            if !catalog_query_superset_contains(&cached_query, query) {
                continue;
            }
            candidates.push(SupersetCandidateMeta {
                cache_key: row.cache_key,
                updated_at_epoch: row.updated_at_epoch,
                batch_id: row.batch_id,
                candidates_len,
            });
        }
        candidates.sort_by(|left, right| {
            left.candidates_len
                .cmp(&right.candidates_len)
                .then_with(|| Reverse(left.updated_at_epoch).cmp(&Reverse(right.updated_at_epoch)))
                .then_with(|| left.cache_key.cmp(&right.cache_key))
        });

        for candidate in candidates {
            let Some(snapshot_json) = self
                .connection
                .query_row(
                    "SELECT snapshot_json FROM search_batches WHERE batch_id = ?1 AND length(CAST(snapshot_json AS BLOB)) <= ?2 LIMIT 1",
                    params![candidate.batch_id, MAX_SUPERSET_SNAPSHOT_BYTES],
                    |row| Ok(row.get::<_, String>(0).ok()),
                )
                .optional()?
                .flatten()
            else {
                continue;
            };
            let Ok(batch) = serde_json::from_str::<FrozenSearchBatch>(&snapshot_json) else {
                continue;
            };
            if batch.validate().is_err() {
                continue;
            }
            let Ok(frozen_query) =
                serde_json::from_value::<CatalogSearchQuery>(Value::Object(batch.query.clone()))
            else {
                continue;
            };
            if !is_complete_catalog_superset_with_overlay_revision(
                &frozen_query,
                &candidate.cache_key,
                batch.search_stats.as_ref(),
                batch.candidates.len(),
                true,
                overlay_revision,
            ) {
                continue;
            }
            if let Ok(Some((filtered_batch, matched_count))) =
                filter_catalog_batch_for_subset(&batch, query)
            {
                return Ok(Some(StoreCatalogCacheHit {
                    batch: filtered_batch,
                    reused_from_superset: true,
                    matched_count: Some(matched_count),
                }));
            }
        }
        Ok(None)
    }

    pub fn seal_catalog_search_batch_staging_with_cache(
        &mut self,
        request_id: &str,
        search_stats: Option<FrozenSearchStats>,
        activate_workbench: bool,
        query: &CatalogSearchQuery,
        cache_key: &str,
        now_epoch: u64,
    ) -> Result<(), StoreError> {
        self.seal_catalog_search_batch_staging_with_cache_with_overlay_revision(
            request_id,
            search_stats,
            activate_workbench,
            query,
            cache_key,
            now_epoch,
            active_control_plane_overlay_revision(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn seal_catalog_search_batch_staging_with_cache_with_overlay_revision(
        &mut self,
        request_id: &str,
        search_stats: Option<FrozenSearchStats>,
        activate_workbench: bool,
        query: &CatalogSearchQuery,
        cache_key: &str,
        now_epoch: u64,
        overlay_revision: u64,
    ) -> Result<(), StoreError> {
        let expected_key = catalog_search_cache_key_with_overlay_revision(query, overlay_revision)
            .map_err(|error| StoreError::invalid(error.user_message))?;
        if cache_key != expected_key {
            return Err(StoreError::invalid(
                "catalogue cache key does not match the typed query",
            ));
        }
        let updated_at_epoch = sqlite_epoch(now_epoch, "catalogue cache timestamp")?;
        self.seal_search_batch_staging_with_cache_pointer(
            request_id,
            search_stats,
            activate_workbench,
            Some((cache_key, updated_at_epoch, overlay_revision)),
        )
    }

    /// #22 B slice 3(b) review fix 2: the streaming counterpart of
    /// [`Self::seal_catalog_search_batch_staging_with_cache`]. The seal
    /// streams the staged rows into the snapshot blob without ever holding
    /// the whole candidate list in memory, and writes the same cache
    /// pointer row in the same transaction.
    pub fn seal_catalog_search_batch_staging_with_cache_streaming(
        &mut self,
        request_id: &str,
        search_stats: Option<FrozenSearchStats>,
        activate_workbench: bool,
        query: &CatalogSearchQuery,
        cache_key: &str,
        now_epoch: u64,
    ) -> Result<(), StoreError> {
        self.seal_catalog_search_batch_staging_with_cache_streaming_with_overlay_revision(
            request_id,
            search_stats,
            activate_workbench,
            query,
            cache_key,
            now_epoch,
            active_control_plane_overlay_revision(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn seal_catalog_search_batch_staging_with_cache_streaming_with_overlay_revision(
        &mut self,
        request_id: &str,
        search_stats: Option<FrozenSearchStats>,
        activate_workbench: bool,
        query: &CatalogSearchQuery,
        cache_key: &str,
        now_epoch: u64,
        overlay_revision: u64,
    ) -> Result<(), StoreError> {
        let expected_key = catalog_search_cache_key_with_overlay_revision(query, overlay_revision)
            .map_err(|error| StoreError::invalid(error.user_message))?;
        if cache_key != expected_key {
            return Err(StoreError::invalid(
                "catalogue cache key does not match the typed query",
            ));
        }
        let updated_at_epoch = sqlite_epoch(now_epoch, "catalogue cache timestamp")?;
        self.seal_search_batch_staging_streaming_with_cache_pointer(
            request_id,
            search_stats,
            activate_workbench,
            Some((cache_key, updated_at_epoch, overlay_revision)),
        )
    }

    pub fn load_sar_cache_decision(
        &self,
        query: &SarSearchQuery,
        now_epoch: u64,
        max_age_seconds: u64,
    ) -> Result<StoreSarCacheDecision, StoreError> {
        self.load_sar_cache_decision_with_candidate_limit(query, now_epoch, max_age_seconds, None)
    }

    pub fn load_sar_cache_decision_with_candidate_limit(
        &self,
        query: &SarSearchQuery,
        now_epoch: u64,
        max_age_seconds: u64,
        candidate_limit_override: Option<u64>,
    ) -> Result<StoreSarCacheDecision, StoreError> {
        let cache_key =
            sar_search_cache_key(query).map_err(|error| StoreError::invalid(error.user_message))?;
        let cutoff = sqlite_epoch(
            now_epoch.saturating_sub(max_age_seconds),
            "SAR cache expiry cutoff",
        )?;
        let row = self
            .connection
            .query_row(
                "SELECT c.complete, b.snapshot_json \
                 FROM sar_search_batch_cache AS c \
                 JOIN search_batches AS b ON b.batch_id = c.source_batch_id \
                 WHERE c.cache_key = ?1 AND c.updated_at_epoch >= ?2 \
                 LIMIT 1",
                params![cache_key, cutoff],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;
        if let Some((complete, snapshot_json)) = row {
            let batch: FrozenSearchBatch =
                serde_json::from_str(&snapshot_json).map_err(StoreError::Corrupt)?;
            batch.validate().map_err(StoreError::invalid)?;
            let frozen_query: SarSearchQuery =
                serde_json::from_value(Value::Object(batch.query.clone()))
                    .map_err(StoreError::Corrupt)?;
            let available = u64::try_from(batch.candidates.len()).unwrap_or(u64::MAX);
            let stats_incomplete = match batch.search_stats.as_ref() {
                None => {
                    frozen_query
                        .max_results
                        .is_some_and(|limit| available >= limit)
                        || available >= insar_core::SEARCH_SAFETY_CAP
                }
                Some(stats) => {
                    stats.truncated
                        || stats
                            .matched_count
                            .is_some_and(|matched| matched != available)
                        || (stats.matched_count.is_none()
                            && (frozen_query.max_results.is_some_and(|limit| {
                                available >= limit || stats.provider_returned_count >= limit
                            }) || available >= insar_core::SEARCH_SAFETY_CAP))
                }
            };
            let effective_complete = complete == 1 && !stats_incomplete;
            match decide_sar_search_cache(query, &batch, effective_complete)
                .map_err(|error| StoreError::invalid(error.user_message))?
            {
                SarSearchCacheDecision::Reuse => {
                    let under_continuation_cap = !effective_complete
                        && candidate_limit_override.is_some_and(|cap| available < cap);
                    if !under_continuation_cap {
                        return Ok(StoreSarCacheDecision::Reuse { batch });
                    }
                    let has_aoi = query.aoi_geojson.is_some()
                        || query
                            .aoi_wkt
                            .as_deref()
                            .is_some_and(|value| !value.trim().is_empty())
                        || query.bbox.is_some();
                    if !has_aoi {
                        if let Some(cap) = candidate_limit_override {
                            let mut effective_query = query.clone();
                            effective_query.max_results = Some(
                                effective_query
                                    .max_results
                                    .map_or(cap, |limit| limit.max(cap)),
                            );
                            match decide_sar_search_cache(&effective_query, &batch, false)
                                .map_err(|error| StoreError::invalid(error.user_message))?
                            {
                                SarSearchCacheDecision::Reuse => {
                                    return Ok(StoreSarCacheDecision::Reuse { batch })
                                }
                                SarSearchCacheDecision::Incremental {
                                    older_than,
                                    missing_results,
                                } => {
                                    return Ok(StoreSarCacheDecision::Incremental {
                                        source_batch: batch,
                                        older_than,
                                        missing_results,
                                    })
                                }
                                SarSearchCacheDecision::Miss => {}
                            }
                        }
                    }
                }
                SarSearchCacheDecision::Incremental {
                    older_than,
                    missing_results,
                } => {
                    return Ok(StoreSarCacheDecision::Incremental {
                        source_batch: batch,
                        older_than,
                        missing_results,
                    })
                }
                SarSearchCacheDecision::Miss => {}
            }
        }
        self.load_sar_superset_decision(query, cutoff, candidate_limit_override)
    }

    fn load_sar_superset_decision(
        &self,
        query: &SarSearchQuery,
        cutoff: i64,
        candidate_limit_override: Option<u64>,
    ) -> Result<StoreSarCacheDecision, StoreError> {
        let rows = self.scan_fresh_complete_cache_rows(cutoff)?;
        let mut candidates = Vec::new();
        for row in rows {
            let (Some(query_json), Some(stats_json), Some(len_i64)) =
                (&row.query_json, &row.stats_json, row.candidates_len)
            else {
                continue;
            };
            let Ok(candidates_len) = usize::try_from(len_i64) else {
                continue;
            };
            let Ok(cached_query) = serde_json::from_str::<SarSearchQuery>(query_json) else {
                continue;
            };
            let Ok(stats) = serde_json::from_str::<FrozenSearchStats>(stats_json) else {
                continue;
            };
            if !is_complete_sar_superset(
                &cached_query,
                &row.cache_key,
                Some(&stats),
                candidates_len,
                true,
            ) {
                continue;
            }
            if !sar_query_superset_contains(&cached_query, query) {
                continue;
            }
            candidates.push(SupersetCandidateMeta {
                cache_key: row.cache_key,
                updated_at_epoch: row.updated_at_epoch,
                batch_id: row.batch_id,
                candidates_len,
            });
        }
        candidates.sort_by(|left, right| {
            left.candidates_len
                .cmp(&right.candidates_len)
                .then_with(|| Reverse(left.updated_at_epoch).cmp(&Reverse(right.updated_at_epoch)))
                .then_with(|| left.cache_key.cmp(&right.cache_key))
        });

        let limit_override =
            candidate_limit_override.map(|cap| query.max_results.map(|limit| limit.max(cap)));
        for candidate in candidates {
            let Some(snapshot_json) = self
                .connection
                .query_row(
                    "SELECT snapshot_json FROM search_batches WHERE batch_id = ?1 AND length(CAST(snapshot_json AS BLOB)) <= ?2 LIMIT 1",
                    params![candidate.batch_id, MAX_SUPERSET_SNAPSHOT_BYTES],
                    |row| Ok(row.get::<_, String>(0).ok()),
                )
                .optional()?
                .flatten()
            else {
                continue;
            };
            let Ok(batch) = serde_json::from_str::<FrozenSearchBatch>(&snapshot_json) else {
                continue;
            };
            if batch.validate().is_err() {
                continue;
            }
            let Ok(frozen_query) =
                serde_json::from_value::<SarSearchQuery>(Value::Object(batch.query.clone()))
            else {
                continue;
            };
            if !is_complete_sar_superset(
                &frozen_query,
                &candidate.cache_key,
                batch.search_stats.as_ref(),
                batch.candidates.len(),
                true,
            ) {
                continue;
            }
            if let Ok(Some((filtered_batch, matched_count))) =
                filter_sar_batch_for_subset_with_limit(&batch, query, limit_override)
            {
                return Ok(StoreSarCacheDecision::SubsetReuse {
                    batch: filtered_batch,
                    matched_count,
                });
            }
        }
        Ok(StoreSarCacheDecision::Miss)
    }

    pub fn save_search_batch_with_sar_cache(
        &mut self,
        request: &StoreSearchBatchRequest,
        cache_key: &str,
        now_epoch: u64,
        complete: bool,
    ) -> Result<(), StoreError> {
        let frozen_query: SarSearchQuery =
            serde_json::from_value(Value::Object(request.batch.query.clone()))
                .map_err(StoreError::Corrupt)?;
        let expected_key = sar_search_cache_key(&frozen_query)
            .map_err(|error| StoreError::invalid(error.user_message))?;
        if cache_key != expected_key {
            return Err(StoreError::invalid(
                "SAR cache key does not match the frozen typed query",
            ));
        }
        if cache_key.len() != 64
            || !cache_key
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(StoreError::invalid(
                "SAR cache key is not canonical SHA-256",
            ));
        }
        let updated_at_epoch = sqlite_epoch(now_epoch, "SAR cache timestamp")?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        save_search_batch_in_transaction(&transaction, request)?;
        transaction.execute(
            "INSERT INTO sar_search_batch_cache(\
                 cache_key, source_batch_id, updated_at_epoch, complete\
             ) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(cache_key) DO UPDATE SET \
                 source_batch_id = excluded.source_batch_id, \
                 updated_at_epoch = excluded.updated_at_epoch, \
                 complete = excluded.complete",
            params![
                cache_key,
                request.batch.batch_id,
                updated_at_epoch,
                i64::from(complete)
            ],
        )?;
        crate::cache_maintenance::prune_disposable_search_batches_in_tx(
            &transaction,
            Some(&request.batch.batch_id),
            Some(now_epoch),
            crate::cache_maintenance::SEARCH_CACHE_DEFAULT_TTL_SECONDS,
            crate::cache_maintenance::SEARCH_CACHE_MAX_ENTRIES,
            crate::cache_maintenance::SEARCH_CACHE_MAX_BYTES,
            false,
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn update_active_sar_matched_count(
        &mut self,
        batch_id: &str,
        expected_workbench_revision: u64,
        expected_query_fingerprint: &str,
        matched_count: u64,
    ) -> Result<bool, StoreError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let active = transaction
            .query_row(
                "SELECT w.batch_id, w.revision, w.state_json, b.snapshot_json \
                 FROM workbench_state AS w \
                 JOIN search_batches AS b ON b.batch_id = w.batch_id \
                 WHERE w.slot = 1",
                [],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((active_batch_id, revision, state_json, batch_json)) = active else {
            return Ok(false);
        };
        let revision = u64::try_from(revision)
            .map_err(|_| StoreError::invalid("workbench revision is invalid"))?;
        if active_batch_id != batch_id || revision != expected_workbench_revision {
            return Ok(false);
        }
        let state: SearchWorkbenchState =
            serde_json::from_str(&state_json).map_err(StoreError::Corrupt)?;
        state.validate().map_err(StoreError::invalid)?;
        if state.batch_id != active_batch_id || state.revision != revision {
            return Err(StoreError::invalid("workbench state envelope differs"));
        }
        let batch: FrozenSearchBatch =
            serde_json::from_str(&batch_json).map_err(StoreError::Corrupt)?;
        batch.validate().map_err(StoreError::invalid)?;
        let frozen_query: SarSearchQuery =
            serde_json::from_value(Value::Object(batch.query.clone()))
                .map_err(StoreError::Corrupt)?;
        let actual_fingerprint = sar_search_cache_key(&frozen_query)
            .map_err(|error| StoreError::invalid(error.user_message))?;
        if actual_fingerprint != expected_query_fingerprint {
            return Ok(false);
        }
        if batch.search_stats.is_none() {
            return Ok(false);
        }
        let matched_count = i64::try_from(matched_count)
            .map_err(|_| StoreError::invalid("SAR matched count exceeds SQLite range"))?;
        let observed_revision = i64::try_from(expected_workbench_revision)
            .map_err(|_| StoreError::invalid("workbench revision exceeds SQLite range"))?;
        let changed = transaction.execute(
            "INSERT INTO sar_search_batch_count( \
                 batch_id, query_fingerprint, observed_workbench_revision, matched_count, updated_at\
             ) VALUES (?1, ?2, ?3, ?4, strftime('%Y-%m-%dT%H:%M:%fZ', 'now')) \
             ON CONFLICT(batch_id) DO UPDATE SET \
                 query_fingerprint = excluded.query_fingerprint, \
                 observed_workbench_revision = excluded.observed_workbench_revision, \
                 matched_count = excluded.matched_count, \
                 updated_at = excluded.updated_at",
            params![
                batch_id,
                expected_query_fingerprint,
                observed_revision,
                matched_count
            ],
        )?;
        if changed != 1 {
            return Ok(false);
        }
        transaction.commit()?;
        Ok(true)
    }
}

fn sqlite_epoch(value: u64, label: &str) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(|_| StoreError::invalid(format!("{label} exceeds SQLite range")))
}
