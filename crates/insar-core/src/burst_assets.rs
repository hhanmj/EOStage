//! Deterministic, validated ASF Burst asset freezing shared by admission and Store.
use crate::{
    stable_asset_key, AssetExecutionAuthority, AssetExecutionPolicy, AssetRole, ProviderAsset,
    SnapshotItem,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use url::Url;

#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("invalid Burst asset evidence")]
pub struct BurstAssetEvidenceInvalid;

/// Compare the complete executable asset set with a fresh deterministic
/// expansion of the authoritative parent rows and the existing task policy.
pub fn validate_burst_task_items(
    parents: &[SnapshotItem],
    existing: &[SnapshotItem],
    proposed: &[SnapshotItem],
) -> Result<(), BurstAssetEvidenceInvalid> {
    let policy = frozen_burst_task_policy(existing)?;
    validate_burst_task_items_for_policy(parents, policy, proposed)
}

const S1_RECONSTRUCT_SAFE_KEY: &str = "s1_reconstruct_safe";
const S1_ENFORCE_ESD_MIN_BURSTS_KEY: &str = "s1_enforce_esd_min_bursts";
pub const S1_TRACK_SUBDIR_KEY: &str = "s1_track_subdir";
pub const S1_ESD_ASF_NEIGHBOR_KEY: &str = "s1_esd_asf_neighbor";
pub const S1_ESD_ANCHOR_SOURCE_ITEM_ID_KEY: &str = "s1_esd_anchor_source_item_id";

/// Formats a deterministic, cross-platform-safe subdirectory name for a
/// Sentinel-1 relative orbit + pass direction (e.g. `T084_ASC`, `T011_DESC`,
/// `T084`, or `Track_Unknown` when the track number is absent/zero).
pub fn format_s1_track_subdir(relative_orbit: Option<u32>, pass_direction: Option<&str>) -> String {
    let Some(track) = relative_orbit.filter(|&t| t > 0) else {
        return "Track_Unknown".to_owned();
    };
    let normalized_pass = pass_direction
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|raw| {
            let upper = raw.to_ascii_uppercase();
            if upper.starts_with("ASC") || raw.contains('升') {
                Some("ASC")
            } else if upper.starts_with("DESC") || raw.contains('降') {
                Some("DESC")
            } else {
                None
            }
        });
    match normalized_pass {
        Some(dir) => format!("T{track:03}_{dir}"),
        None => format!("T{track:03}"),
    }
}

/// Validates a track subdirectory name strictly against path traversal,
/// separators, Windows reserved names, and unexpected characters.
pub fn is_valid_s1_track_subdir(raw: &str) -> bool {
    if raw == "Track_Unknown" {
        return true;
    }
    if raw.len() < 2 || raw.len() > 32 {
        return false;
    }
    let Some(rest) = raw.strip_prefix('T') else {
        return false;
    };
    let (digits, suffix) = match rest.split_once('_') {
        Some((d, s)) => (d, Some(s)),
        None => (rest, None),
    };
    if digits.is_empty() || digits.len() > 6 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    matches!(suffix, None | Some("ASC") | Some("DESC"))
}

/// Extracts `(relative_orbit, pass_direction)` from burst item metadata and
/// formats the canonical track subdirectory name.
pub fn extract_s1_track_subdir_from_metadata(metadata: &Map<String, Value>) -> String {
    let burst_obj = metadata.get("burst").and_then(Value::as_object);
    let parse_u32 = |v: &Value| -> Option<u32> {
        v.as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u32>().ok()))
    };
    let relative_orbit = ["relative_orbit", "track_number", "track", "path_number"]
        .into_iter()
        .find_map(|key| {
            metadata
                .get(key)
                .and_then(parse_u32)
                .or_else(|| burst_obj.and_then(|b| b.get(key)).and_then(parse_u32))
        })
        .filter(|&n| n > 0);
    let pass_direction = [
        "pass_direction",
        "flight_direction",
        "orbit_direction",
        "orbitDirection",
    ]
    .into_iter()
    .find_map(|key| {
        metadata
            .get(key)
            .and_then(Value::as_str)
            .or_else(|| burst_obj.and_then(|b| b.get(key)).and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
    });
    format_s1_track_subdir(relative_orbit, pass_direction)
}

fn proposed_matches_expected_burst_item(
    expected: &SnapshotItem,
    proposed: &SnapshotItem,
    policy: BurstAssetPolicy,
) -> bool {
    if proposed == expected {
        return true;
    }
    if let Some(val) = proposed.metadata.get(S1_TRACK_SUBDIR_KEY) {
        if !val.as_str().is_some_and(is_valid_s1_track_subdir) {
            return false;
        }
    }
    let reconstruct_val = proposed.metadata.get(S1_RECONSTRUCT_SAFE_KEY);
    if let Some(val) = reconstruct_val {
        if !val.is_boolean() || policy != BurstAssetPolicy::All {
            return false;
        }
    }
    let enforce_esd_val = proposed.metadata.get(S1_ENFORCE_ESD_MIN_BURSTS_KEY);
    if let Some(val) = enforce_esd_val {
        if !val.is_boolean() || policy != BurstAssetPolicy::All {
            return false;
        }
        if val.as_bool() == Some(true) && reconstruct_val.and_then(Value::as_bool) != Some(true) {
            return false;
        }
    }

    let mut normalized_expected = expected.clone();
    normalized_expected.metadata.remove(S1_RECONSTRUCT_SAFE_KEY);
    normalized_expected
        .metadata
        .remove(S1_ENFORCE_ESD_MIN_BURSTS_KEY);
    normalized_expected.metadata.remove(S1_TRACK_SUBDIR_KEY);

    let mut normalized_proposed = proposed.clone();
    normalized_proposed.metadata.remove(S1_RECONSTRUCT_SAFE_KEY);
    normalized_proposed
        .metadata
        .remove(S1_ENFORCE_ESD_MIN_BURSTS_KEY);
    normalized_proposed.metadata.remove(S1_TRACK_SUBDIR_KEY);

    normalized_proposed == normalized_expected
}

fn validate_asf_burst_asset_href(
    official_href: &str,
    file_name: &str,
) -> Result<(), BurstAssetEvidenceInvalid> {
    if official_href
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
        || file_name.is_empty()
        || file_name.len() > 255
        || file_name.contains(['/', '\\', '%'])
        || file_name.chars().any(char::is_control)
        || file_name.chars().any(char::is_whitespace)
    {
        return Err(BurstAssetEvidenceInvalid);
    }
    let parsed = Url::parse(official_href).map_err(|_| BurstAssetEvidenceInvalid)?;
    let url_file_name = parsed
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .ok_or(BurstAssetEvidenceInvalid)?;
    if parsed.scheme() != "https"
        || parsed.host_str() != Some(ASF_BURST_ASSET_HOST)
        || parsed.port_or_known_default() != Some(443)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || parsed.path().contains('%')
        || url_file_name != file_name
    {
        return Err(BurstAssetEvidenceInvalid);
    }
    Ok(())
}

fn validate_s1_esd_asf_neighbor_items(
    parent_ids: &BTreeSet<&str>,
    policy: BurstAssetPolicy,
    neighbors: &[&SnapshotItem],
) -> Result<(), BurstAssetEvidenceInvalid> {
    if neighbors.is_empty() {
        return Ok(());
    }
    if policy != BurstAssetPolicy::All {
        return Err(BurstAssetEvidenceInvalid);
    }
    let mut by_source: std::collections::BTreeMap<&str, Vec<&SnapshotItem>> =
        std::collections::BTreeMap::new();
    for item in neighbors {
        let source_item_id = item
            .metadata
            .get("source_item_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or(BurstAssetEvidenceInvalid)?;
        if parent_ids.contains(source_item_id) {
            return Err(BurstAssetEvidenceInvalid);
        }
        by_source.entry(source_item_id).or_default().push(*item);
    }

    for (neighbor_source_id, group) in by_source {
        if group.len() != 2 {
            return Err(BurstAssetEvidenceInvalid);
        }
        let mut seen_primary = false;
        let mut seen_metadata = false;
        let mut group_anchor_id: Option<&str> = None;

        for item in group {
            if item.provider_id != "asf.catalog"
                || item
                    .metadata
                    .get("dataset")
                    .and_then(Value::as_str)
                    .is_none_or(|dataset| !dataset.eq_ignore_ascii_case("SLC-BURST"))
                || item
                    .metadata
                    .get("product_family")
                    .and_then(Value::as_str)
                    .is_none_or(|family| !family.eq_ignore_ascii_case("BURST"))
                || item
                    .metadata
                    .get("product_id")
                    .and_then(Value::as_str)
                    .is_none_or(|pid| !pid.ends_with("-BURST"))
            {
                return Err(BurstAssetEvidenceInvalid);
            }
            let anchor_id = item
                .metadata
                .get(S1_ESD_ANCHOR_SOURCE_ITEM_ID_KEY)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or(BurstAssetEvidenceInvalid)?;
            if !parent_ids.contains(anchor_id) {
                return Err(BurstAssetEvidenceInvalid);
            }
            match group_anchor_id {
                Some(existing) if existing != anchor_id => return Err(BurstAssetEvidenceInvalid),
                None => group_anchor_id = Some(anchor_id),
                _ => {}
            }
            if item
                .metadata
                .get("burst_asset_policy")
                .and_then(Value::as_str)
                != Some("all")
                || item
                    .payload
                    .get("burst_asset_policy")
                    .and_then(Value::as_str)
                    != Some("all")
                || item.payload.get("burst_asset").and_then(Value::as_bool) != Some(true)
                || item.payload.get("source_item_id").and_then(Value::as_str)
                    != Some(neighbor_source_id)
                || item
                    .metadata
                    .get("stable_asset_key")
                    .and_then(Value::as_str)
                    != Some(item.item_id.as_str())
            {
                return Err(BurstAssetEvidenceInvalid);
            }
            if let Some(val) = item.metadata.get(S1_TRACK_SUBDIR_KEY) {
                if !val.as_str().is_some_and(is_valid_s1_track_subdir) {
                    return Err(BurstAssetEvidenceInvalid);
                }
            }
            let reconstruct_val = item.metadata.get(S1_RECONSTRUCT_SAFE_KEY);
            if let Some(val) = reconstruct_val {
                if !val.is_boolean() {
                    return Err(BurstAssetEvidenceInvalid);
                }
            }
            if let Some(val) = item.metadata.get(S1_ENFORCE_ESD_MIN_BURSTS_KEY) {
                if !val.is_boolean() {
                    return Err(BurstAssetEvidenceInvalid);
                }
                if val.as_bool() == Some(true)
                    && reconstruct_val.and_then(Value::as_bool) != Some(true)
                {
                    return Err(BurstAssetEvidenceInvalid);
                }
            }
            let Some(exec_policy) = item.execution_policy.as_ref() else {
                return Err(BurstAssetEvidenceInvalid);
            };
            if exec_policy.authority != AssetExecutionAuthority::ResolverAuthoritative
                || exec_policy.policy_id != ASF_BURST_ASSET_EXECUTION_POLICY_ID
                || exec_policy.collection_profile_id.as_deref()
                    != Some(ASF_BURST_COLLECTION_PROFILE_ID)
            {
                return Err(BurstAssetEvidenceInvalid);
            }
            let official_href = item
                .metadata
                .get("official_href")
                .and_then(Value::as_str)
                .ok_or(BurstAssetEvidenceInvalid)?;
            let file_name = item
                .metadata
                .get("asset_basename")
                .and_then(Value::as_str)
                .ok_or(BurstAssetEvidenceInvalid)?;
            let media_type = item
                .metadata
                .get("media_type")
                .and_then(Value::as_str)
                .ok_or(BurstAssetEvidenceInvalid)?;
            let role = item
                .metadata
                .get("asset_role")
                .and_then(Value::as_str)
                .ok_or(BurstAssetEvidenceInvalid)?;
            if item.payload.get("download_url").and_then(Value::as_str) != Some(official_href)
                || item.payload.get("file_name").and_then(Value::as_str) != Some(file_name)
                || item.payload.get("media_type").and_then(Value::as_str) != Some(media_type)
                || item.payload.get("asset_role").and_then(Value::as_str) != Some(role)
                || item.display_name != file_name
            {
                return Err(BurstAssetEvidenceInvalid);
            }
            validate_asf_burst_asset_href(official_href, file_name)?;
            match (role, media_type) {
                ("primary", "image/tiff") if file_name.ends_with(".tiff") => {
                    let size_ok = item
                        .metadata
                        .get("size_bytes")
                        .and_then(Value::as_i64)
                        .is_some_and(|size| size > 0);
                    if !size_ok || seen_primary {
                        return Err(BurstAssetEvidenceInvalid);
                    }
                    seen_primary = true;
                }
                ("metadata", "application/xml") if file_name.ends_with(".xml") => {
                    if seen_metadata {
                        return Err(BurstAssetEvidenceInvalid);
                    }
                    seen_metadata = true;
                }
                _ => return Err(BurstAssetEvidenceInvalid),
            }
        }
        if !seen_primary || !seen_metadata {
            return Err(BurstAssetEvidenceInvalid);
        }
    }
    Ok(())
}

pub fn validate_burst_task_items_for_policy(
    parents: &[SnapshotItem],
    policy: BurstAssetPolicy,
    proposed: &[SnapshotItem],
) -> Result<(), BurstAssetEvidenceInvalid> {
    let refs = parents.iter().collect::<Vec<_>>();
    let expected = freeze_burst_task_items(&refs, policy)?;
    let proposed_by_id = proposed
        .iter()
        .map(|item| (item.item_id.as_str(), item))
        .collect::<std::collections::HashMap<_, _>>();
    if proposed_by_id.len() != proposed.len() {
        return Err(BurstAssetEvidenceInvalid);
    }

    let mut parent_proposed_by_id = std::collections::HashMap::new();
    let mut neighbor_proposed = Vec::new();
    for item in proposed {
        if item
            .metadata
            .get(S1_ESD_ASF_NEIGHBOR_KEY)
            .and_then(Value::as_bool)
            == Some(true)
        {
            neighbor_proposed.push(item);
        } else {
            parent_proposed_by_id.insert(item.item_id.as_str(), item);
        }
    }

    if expected.len() != parent_proposed_by_id.len()
        || expected.iter().any(|item| {
            parent_proposed_by_id
                .get(item.item_id.as_str())
                .copied()
                .is_none_or(|cand| !proposed_matches_expected_burst_item(item, cand, policy))
        })
    {
        return Err(BurstAssetEvidenceInvalid);
    }

    if !neighbor_proposed.is_empty() {
        let parent_ids = parents
            .iter()
            .map(|parent| parent.item_id.as_str())
            .collect::<BTreeSet<_>>();
        validate_s1_esd_asf_neighbor_items(&parent_ids, policy, &neighbor_proposed)?;
    }

    Ok(())
}

pub const ASF_BURST_ASSET_EXECUTION_POLICY_ID: &str = "asf.sentinel-1.burst.asset.v1";
pub const ASF_BURST_COLLECTION_PROFILE_ID: &str = "asf.sentinel-1.burst.v1";
const ASF_BURST_ASSET_HOST: &str = "sentinel1-burst.asf.alaska.edu";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BurstAssetPolicy {
    All,
    Primary,
    Metadata,
}

impl BurstAssetPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Primary => "primary",
            Self::Metadata => "metadata",
        }
    }

    const fn includes(self, role: &AssetRole) -> bool {
        matches!(
            (self, role),
            (Self::All, AssetRole::Primary | AssetRole::Metadata)
                | (Self::Primary, AssetRole::Primary)
                | (Self::Metadata, AssetRole::Metadata)
        )
    }
}

pub fn freeze_burst_task_items(
    source_products: &[&SnapshotItem],
    policy: BurstAssetPolicy,
) -> Result<Vec<SnapshotItem>, BurstAssetEvidenceInvalid> {
    let mut items = Vec::new();
    let mut stable_keys = BTreeSet::new();
    for source in source_products {
        if source.provider_id != "asf.catalog"
            || source
                .metadata
                .get("dataset")
                .and_then(Value::as_str)
                .is_none_or(|dataset| !dataset.eq_ignore_ascii_case("SLC-BURST"))
            || source
                .metadata
                .get("product_family")
                .and_then(Value::as_str)
                .is_none_or(|family| !family.eq_ignore_ascii_case("BURST"))
        {
            return Err(BurstAssetEvidenceInvalid);
        }
        let assets = source
            .metadata
            .get("assets")
            .cloned()
            .and_then(|value| serde_json::from_value::<Vec<ProviderAsset>>(value).ok())
            .ok_or(BurstAssetEvidenceInvalid)?;
        if assets.len() != 2 {
            return Err(BurstAssetEvidenceInvalid);
        }
        let primary = unique_burst_asset(&assets, &AssetRole::Primary)?;
        let metadata = unique_burst_asset(&assets, &AssetRole::Metadata)?;
        for asset in [primary, metadata] {
            validate_frozen_burst_asset(source, asset)?;
            if !policy.includes(&asset.role) {
                continue;
            }
            let stable_asset_key = asset
                .stable_asset_key
                .as_deref()
                .ok_or(BurstAssetEvidenceInvalid)?;
            if !stable_keys.insert(stable_asset_key.to_owned()) {
                return Err(BurstAssetEvidenceInvalid);
            }
            let official_href = asset.url.as_deref().ok_or(BurstAssetEvidenceInvalid)?;
            let file_name = asset
                .file_name
                .as_deref()
                .ok_or(BurstAssetEvidenceInvalid)?;
            let media_type = asset
                .media_type
                .as_deref()
                .ok_or(BurstAssetEvidenceInvalid)?;
            let role = burst_asset_role_name(&asset.role)?;

            let mut frozen_metadata = source.metadata.clone();
            frozen_metadata.remove("assets");
            frozen_metadata.insert(
                "source_item_id".to_owned(),
                Value::String(source.item_id.clone()),
            );
            frozen_metadata.insert(
                "stable_asset_key".to_owned(),
                Value::String(stable_asset_key.to_owned()),
            );
            frozen_metadata.insert("asset_role".to_owned(), Value::String(role.to_owned()));
            frozen_metadata.insert(
                "official_href".to_owned(),
                Value::String(official_href.to_owned()),
            );
            frozen_metadata.insert(
                "asset_basename".to_owned(),
                Value::String(file_name.to_owned()),
            );
            frozen_metadata.insert(
                "media_type".to_owned(),
                Value::String(media_type.to_owned()),
            );
            frozen_metadata.insert(
                "size_bytes".to_owned(),
                asset.size_bytes.map(Value::from).unwrap_or(Value::Null),
            );
            frozen_metadata.insert(
                "burst_asset_policy".to_owned(),
                Value::String(policy.as_str().to_owned()),
            );

            let mut payload = Map::from_iter([
                ("burst_asset".to_owned(), Value::Bool(true)),
                (
                    "download_url".to_owned(),
                    Value::String(official_href.to_owned()),
                ),
                ("file_name".to_owned(), Value::String(file_name.to_owned())),
                (
                    "media_type".to_owned(),
                    Value::String(media_type.to_owned()),
                ),
                (
                    "source_item_id".to_owned(),
                    Value::String(source.item_id.clone()),
                ),
                ("asset_role".to_owned(), Value::String(role.to_owned())),
                (
                    "burst_asset_policy".to_owned(),
                    Value::String(policy.as_str().to_owned()),
                ),
            ]);
            if let Some(size_bytes) = asset.size_bytes {
                payload.insert("file_size_remote".to_owned(), Value::from(size_bytes));
            }
            items.push(SnapshotItem {
                item_id: stable_asset_key.to_owned(),
                provider_id: source.provider_id.clone(),
                display_name: file_name.to_owned(),
                acquisition_datetime: source.acquisition_datetime.clone(),
                footprint_geojson: source.footprint_geojson.clone(),
                metadata: frozen_metadata,
                payload,
                asset_access: None,
                execution_policy: Some(AssetExecutionPolicy {
                    authority: AssetExecutionAuthority::ResolverAuthoritative,
                    policy_id: ASF_BURST_ASSET_EXECUTION_POLICY_ID.to_owned(),
                    collection_profile_id: Some(ASF_BURST_COLLECTION_PROFILE_ID.to_owned()),
                }),
            });
        }
    }
    if items.is_empty() {
        return Err(BurstAssetEvidenceInvalid);
    }
    Ok(items)
}

pub fn frozen_burst_task_policy(
    task_items: &[SnapshotItem],
) -> Result<BurstAssetPolicy, BurstAssetEvidenceInvalid> {
    let Some(first) = task_items
        .first()
        .and_then(|item| item.metadata.get("burst_asset_policy"))
        .and_then(Value::as_str)
    else {
        return Err(BurstAssetEvidenceInvalid);
    };
    if task_items.iter().any(|item| {
        item.metadata
            .get("burst_asset_policy")
            .and_then(Value::as_str)
            != Some(first)
    }) {
        return Err(BurstAssetEvidenceInvalid);
    }
    match first {
        "all" => Ok(BurstAssetPolicy::All),
        "primary" => Ok(BurstAssetPolicy::Primary),
        "metadata" => Ok(BurstAssetPolicy::Metadata),
        _ => Err(BurstAssetEvidenceInvalid),
    }
}

fn unique_burst_asset<'a>(
    assets: &'a [ProviderAsset],
    role: &AssetRole,
) -> Result<&'a ProviderAsset, BurstAssetEvidenceInvalid> {
    let mut matching = assets.iter().filter(|asset| &asset.role == role);
    let asset = matching.next().ok_or(BurstAssetEvidenceInvalid)?;
    if matching.next().is_some() {
        return Err(BurstAssetEvidenceInvalid);
    }
    Ok(asset)
}

fn validate_frozen_burst_asset(
    source: &SnapshotItem,
    asset: &ProviderAsset,
) -> Result<(), BurstAssetEvidenceInvalid> {
    asset.validate().map_err(|_| BurstAssetEvidenceInvalid)?;
    let asset_key = asset
        .asset_key
        .as_deref()
        .ok_or(BurstAssetEvidenceInvalid)?;
    let frozen_stable_key = asset
        .stable_asset_key
        .as_deref()
        .ok_or(BurstAssetEvidenceInvalid)?;
    let expected_stable_key =
        stable_asset_key(&source.item_id, asset_key).map_err(|_| BurstAssetEvidenceInvalid)?;
    if frozen_stable_key != expected_stable_key
        || asset.access_descriptor.is_some()
        || asset.native_roles.as_slice() != ["USE SERVICE API"]
        || asset.size_bytes.is_some_and(|size| size < 0)
    {
        return Err(BurstAssetEvidenceInvalid);
    }
    let official_href = asset.url.as_deref().ok_or(BurstAssetEvidenceInvalid)?;
    let file_name = asset
        .file_name
        .as_deref()
        .ok_or(BurstAssetEvidenceInvalid)?;
    let media_type = asset
        .media_type
        .as_deref()
        .ok_or(BurstAssetEvidenceInvalid)?;
    if official_href
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
        || file_name.is_empty()
        || file_name.len() > 255
        || file_name.contains(['/', '\\', '%'])
        || file_name.chars().any(char::is_control)
        || file_name.chars().any(char::is_whitespace)
    {
        return Err(BurstAssetEvidenceInvalid);
    }
    let parsed = Url::parse(official_href).map_err(|_| BurstAssetEvidenceInvalid)?;
    let url_file_name = parsed
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .ok_or(BurstAssetEvidenceInvalid)?;
    if parsed.scheme() != "https"
        || parsed.host_str() != Some(ASF_BURST_ASSET_HOST)
        || parsed.port_or_known_default() != Some(443)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || parsed.path().contains('%')
        || url_file_name != file_name
    {
        return Err(BurstAssetEvidenceInvalid);
    }
    match (&asset.role, media_type) {
        (AssetRole::Primary, "image/tiff")
            if file_name.ends_with(".tiff") && asset.size_bytes.is_some_and(|size| size > 0) => {}
        (AssetRole::Metadata, "application/xml") if file_name.ends_with(".xml") => {}
        _ => return Err(BurstAssetEvidenceInvalid),
    }
    Ok(())
}

fn burst_asset_role_name(role: &AssetRole) -> Result<&'static str, BurstAssetEvidenceInvalid> {
    match role {
        AssetRole::Primary => Ok("primary"),
        AssetRole::Metadata => Ok("metadata"),
        _ => Err(BurstAssetEvidenceInvalid),
    }
}

#[cfg(test)]
mod s1_track_subdir_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn formats_deterministic_track_subdirs_and_fallback() {
        assert_eq!(
            format_s1_track_subdir(Some(84), Some("ASCENDING")),
            "T084_ASC"
        );
        assert_eq!(format_s1_track_subdir(Some(11), Some("asc")), "T011_ASC");
        assert_eq!(
            format_s1_track_subdir(Some(84), Some("DESCENDING")),
            "T084_DESC"
        );
        assert_eq!(format_s1_track_subdir(Some(175), Some("降轨")), "T175_DESC");
        assert_eq!(format_s1_track_subdir(Some(7), None), "T007");
        assert_eq!(
            format_s1_track_subdir(None, Some("ASCENDING")),
            "Track_Unknown"
        );
        assert_eq!(
            format_s1_track_subdir(Some(0), Some("ASCENDING")),
            "Track_Unknown"
        );
    }

    #[test]
    fn rejects_traversal_and_invalid_track_subdirs() {
        assert!(is_valid_s1_track_subdir("T084_ASC"));
        assert!(is_valid_s1_track_subdir("T011_DESC"));
        assert!(is_valid_s1_track_subdir("T007"));
        assert!(is_valid_s1_track_subdir("Track_Unknown"));
        for bad in [
            "",
            "..",
            "../T084_ASC",
            "T084_ASC/..",
            "T084\\ASC",
            "CON",
            "T084_INVALID",
            "T_ASC",
            "T084_ASC;rm",
        ] {
            assert!(
                !is_valid_s1_track_subdir(bad),
                "expected {bad:?} to be rejected"
            );
        }
    }

    #[test]
    fn extracts_track_subdir_from_metadata_or_nested_burst() {
        let mut meta = Map::new();
        meta.insert("relative_orbit".to_owned(), json!(84));
        meta.insert("flight_direction".to_owned(), json!("ASCENDING"));
        assert_eq!(extract_s1_track_subdir_from_metadata(&meta), "T084_ASC");

        let mut nested = Map::new();
        nested.insert(
            "burst".to_owned(),
            json!({ "track": 11, "pass_direction": "DESCENDING" }),
        );
        assert_eq!(extract_s1_track_subdir_from_metadata(&nested), "T011_DESC");
    }
}
