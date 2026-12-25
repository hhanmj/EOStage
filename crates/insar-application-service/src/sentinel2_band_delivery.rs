use super::*;

/// Shared scientific preparation for single-scene and batch band delivery.
/// A scene is returned only after every requested asset has been verified.
pub(super) fn prepare_sentinel2_band_items(
    source_item: &SnapshotItem,
    source_identity: &FrozenSentinel2AnalysisSource,
    asset_keys: &[String],
    evidence_port: &dyn LiveSentinel2BandEvidence,
    cancelled: &AtomicBool,
) -> Result<(String, Vec<SnapshotItem>), ApplicationServiceError> {
    if cancelled.load(Ordering::Acquire) {
        return Err(ApplicationServiceError::Sentinel2BandCancelled);
    }
    if source_identity.source_provider_id
        == insar_provider::catalog::EARTH_SEARCH_SENTINEL2_L2A_PROVIDER_ID
    {
        let es_item_id = source_identity
            .earth_search_item_id
            .as_deref()
            .ok_or(ApplicationServiceError::Sentinel2BandEvidenceInvalid)?;
        let manifest = evidence_port
            .resolve_earth_search_band_manifest(
                es_item_id,
                &source_identity.safe_name,
                Some(&source_identity.acquisition_datetime),
                asset_keys,
                &|| cancelled.load(Ordering::Acquire),
            )
            .map_err(ApplicationServiceError::Provider)?;
        if cancelled.load(Ordering::Acquire) {
            return Err(ApplicationServiceError::Sentinel2BandCancelled);
        }
        if manifest.item_id != es_item_id
            || manifest.safe_name != source_identity.safe_name
            || manifest
                .assets
                .iter()
                .map(|asset| &asset.asset_key)
                .collect::<Vec<_>>()
                != asset_keys.iter().collect::<Vec<_>>()
        {
            return Err(ApplicationServiceError::Sentinel2BandEvidenceInvalid);
        }
        insar_provider::catalog::validate_earth_search_sentinel2_source_id(
            &manifest.item_id,
            &manifest.safe_name,
            Some(&source_identity.acquisition_datetime),
        )
        .map_err(|_| ApplicationServiceError::Sentinel2BandEvidenceInvalid)?;
        let product_key = provider_product_key(
            insar_provider::catalog::EARTH_SEARCH_SENTINEL2_L2A_PROVIDER_ID,
            insar_provider::catalog::EARTH_SEARCH_SENTINEL2_L2A_COLLECTION_ID,
            &manifest.item_id,
        )
        .map_err(|_| ApplicationServiceError::Sentinel2BandEvidenceInvalid)?;
        let descriptive_assets = manifest
            .assets
            .iter()
            .map(|asset| {
                stable_asset_key(&product_key, &asset.asset_key)
                    .map(|stable_key| {
                        serde_json::json!({
                            "asset_key": asset.asset_key,
                            "stable_asset_key": stable_key,
                            "role": "primary",
                            "native_roles": ["data"],
                            "resolution_m": asset.resolution_m,
                        })
                    })
                    .map_err(|_| ApplicationServiceError::Sentinel2BandEvidenceInvalid)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let reviewed_source = SnapshotItem {
            item_id: product_key.clone(),
            provider_id: insar_provider::catalog::EARTH_SEARCH_SENTINEL2_L2A_PROVIDER_ID.to_owned(),
            display_name: manifest.item_id.clone(),
            acquisition_datetime: Some(source_identity.acquisition_datetime.clone()),
            footprint_geojson: source_item.footprint_geojson.clone(),
            metadata: Map::from_iter([
                (
                    "logical_dataset".to_owned(),
                    Value::String("optical.sentinel-2.l2a".to_owned()),
                ),
                (
                    "native_collection_id".to_owned(),
                    Value::String(
                        insar_provider::catalog::EARTH_SEARCH_SENTINEL2_L2A_COLLECTION_ID
                            .to_owned(),
                    ),
                ),
                (
                    "collection_profile_id".to_owned(),
                    Value::String(
                        insar_provider::catalog::EARTH_SEARCH_SENTINEL2_L2A_BAND_PROFILE_ID
                            .to_owned(),
                    ),
                ),
                (
                    "identity_rule_id".to_owned(),
                    Value::String(
                        insar_provider::catalog::EARTH_SEARCH_SENTINEL2_L2A_IDENTITY_RULE_ID
                            .to_owned(),
                    ),
                ),
                (
                    "provider_product_id".to_owned(),
                    Value::String(manifest.item_id.clone()),
                ),
                (
                    "provider_product_key".to_owned(),
                    Value::String(product_key),
                ),
                (
                    "stac_item_id".to_owned(),
                    Value::String(manifest.item_id.clone()),
                ),
                (
                    "source_kind".to_owned(),
                    Value::String("sentinel2".to_owned()),
                ),
                (
                    "product_kind".to_owned(),
                    Value::String("optical_scene".to_owned()),
                ),
                ("assets".to_owned(), Value::Array(descriptive_assets)),
            ]),
            payload: Map::new(),
            asset_access: None,
            execution_policy: None,
        };
        reviewed_source
            .validate()
            .map_err(|_| ApplicationServiceError::Sentinel2BandEvidenceInvalid)?;
        let mut items = Vec::with_capacity(manifest.assets.len());
        for asset in &manifest.assets {
            if cancelled.load(Ordering::Acquire) {
                return Err(ApplicationServiceError::Sentinel2BandCancelled);
            }
            if sentinel2_l2a_reflectance_band_resolution(&asset.asset_key)
                != Some(asset.resolution_m)
            {
                return Err(ApplicationServiceError::Sentinel2BandEvidenceInvalid);
            }
            let filename =
                insar_provider::catalog::validate_earth_search_sentinel2_stable_band_url(
                    &manifest.item_id,
                    &asset.asset_key,
                    &asset.stable_href,
                )
                .map_err(|_| ApplicationServiceError::Sentinel2BandEvidenceInvalid)?;
            if filename != asset.file_name {
                return Err(ApplicationServiceError::Sentinel2BandEvidenceInvalid);
            }
            let frozen = evidence_port
                .probe_earth_search_band_asset(
                    &manifest.item_id,
                    &asset.asset_key,
                    &asset.stable_href,
                    &|| cancelled.load(Ordering::Acquire),
                )
                .map_err(ApplicationServiceError::Provider)?;
            if frozen.file_name != asset.file_name || frozen.expected_size_bytes == 0 {
                return Err(ApplicationServiceError::Sentinel2BandEvidenceInvalid);
            }
            items.push(
                build_earth_search_sentinel2_band_cog_item(
                    &reviewed_source,
                    &asset.asset_key,
                    &asset.stable_href,
                    &frozen,
                )
                .map_err(|_| ApplicationServiceError::Sentinel2BandEvidenceInvalid)?,
            );
        }
        if cancelled.load(Ordering::Acquire) {
            return Err(ApplicationServiceError::Sentinel2BandCancelled);
        }
        return Ok((manifest.item_id, items));
    }
    let manifest = evidence_port
        .resolve_band_manifest(
            &source_identity.safe_name,
            Some(&source_identity.acquisition_datetime),
            asset_keys,
            &|| cancelled.load(Ordering::Acquire),
        )
        .map_err(ApplicationServiceError::Provider)?;
    if cancelled.load(Ordering::Acquire) {
        return Err(ApplicationServiceError::Sentinel2BandCancelled);
    }
    if manifest.safe_name != source_identity.safe_name
        || manifest
            .assets
            .iter()
            .map(|asset| &asset.asset_key)
            .collect::<Vec<_>>()
            != asset_keys.iter().collect::<Vec<_>>()
    {
        return Err(ApplicationServiceError::Sentinel2BandEvidenceInvalid);
    }
    insar_provider::catalog::validate_mpc_sentinel2_source_id(
        &manifest.item_id,
        &manifest.safe_name,
        Some(&source_identity.acquisition_datetime),
    )
    .map_err(|_| ApplicationServiceError::Sentinel2BandEvidenceInvalid)?;
    let class = PlanetaryComputerReviewedAssetClass::Sentinel2L2aBandCog;
    let product_key = provider_product_key(
        PLANETARY_COMPUTER_REVIEWED_PROVIDER_ID,
        class.collection_id(),
        &manifest.item_id,
    )
    .map_err(|_| ApplicationServiceError::Sentinel2BandEvidenceInvalid)?;
    let descriptive_assets = manifest
        .assets
        .iter()
        .map(|asset| {
            stable_asset_key(&product_key, &asset.asset_key).map(|stable_key| serde_json::json!({
            "asset_key": asset.asset_key, "stable_asset_key": stable_key,
            "role": "primary", "native_roles": ["data"], "resolution_m": asset.resolution_m,
        })).map_err(|_| ApplicationServiceError::Sentinel2BandEvidenceInvalid)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let reviewed_source = SnapshotItem {
        item_id: product_key.clone(),
        provider_id: PLANETARY_COMPUTER_REVIEWED_PROVIDER_ID.to_owned(),
        display_name: manifest.item_id.clone(),
        acquisition_datetime: Some(source_identity.acquisition_datetime.clone()),
        footprint_geojson: source_item.footprint_geojson.clone(),
        metadata: Map::from_iter([
            (
                "logical_dataset".to_owned(),
                Value::String(class.logical_dataset().to_owned()),
            ),
            (
                "native_collection_id".to_owned(),
                Value::String(class.collection_id().to_owned()),
            ),
            (
                "collection_profile_id".to_owned(),
                Value::String(class.collection_profile_id().to_owned()),
            ),
            (
                "identity_rule_id".to_owned(),
                Value::String(MPC_REVIEWED_STAC_IDENTITY_RULE_ID.to_owned()),
            ),
            (
                "provider_product_id".to_owned(),
                Value::String(manifest.item_id.clone()),
            ),
            (
                "provider_product_key".to_owned(),
                Value::String(product_key),
            ),
            (
                "stac_item_id".to_owned(),
                Value::String(manifest.item_id.clone()),
            ),
            (
                "source_kind".to_owned(),
                Value::String("sentinel2".to_owned()),
            ),
            (
                "product_kind".to_owned(),
                Value::String("optical_scene".to_owned()),
            ),
            ("assets".to_owned(), Value::Array(descriptive_assets)),
        ]),
        payload: Map::new(),
        asset_access: None,
        execution_policy: None,
    };
    reviewed_source
        .validate()
        .map_err(|_| ApplicationServiceError::Sentinel2BandEvidenceInvalid)?;
    let mut items = Vec::with_capacity(manifest.assets.len());
    for asset in &manifest.assets {
        if cancelled.load(Ordering::Acquire) {
            return Err(ApplicationServiceError::Sentinel2BandCancelled);
        }
        if sentinel2_l2a_reflectance_band_resolution(&asset.asset_key) != Some(asset.resolution_m) {
            return Err(ApplicationServiceError::Sentinel2BandEvidenceInvalid);
        }
        let filename = insar_provider::planetary_computer_asset::validate_planetary_computer_reviewed_asset_identity(
            class, &manifest.item_id, &asset.asset_key, &asset.stable_href,
        ).map_err(|_| ApplicationServiceError::Sentinel2BandEvidenceInvalid)?;
        let url = url::Url::parse(&asset.stable_href)
            .map_err(|_| ApplicationServiceError::Sentinel2BandEvidenceInvalid)?;
        // The STAC Item ID omits the processing baseline. Bind the URL's full
        // SAFE directory too, before probing; otherwise another baseline can pass.
        if filename != asset.file_name
            || url.path_segments().and_then(|mut path| path.nth(7))
                != Some(manifest.safe_name.as_str())
        {
            return Err(ApplicationServiceError::Sentinel2BandEvidenceInvalid);
        }
        let frozen = evidence_port
            .probe_band_asset(
                &manifest.item_id,
                &asset.asset_key,
                &asset.stable_href,
                &|| cancelled.load(Ordering::Acquire),
            )
            .map_err(ApplicationServiceError::Provider)?;
        if frozen.file_name != asset.file_name || frozen.expected_size_bytes == 0 {
            return Err(ApplicationServiceError::Sentinel2BandEvidenceInvalid);
        }
        items.push(
            build_planetary_computer_reviewed_cog_item(
                &reviewed_source,
                class,
                &asset.asset_key,
                &asset.stable_href,
                &frozen,
            )
            .map_err(|_| ApplicationServiceError::Sentinel2BandEvidenceInvalid)?,
        );
    }
    if cancelled.load(Ordering::Acquire) {
        return Err(ApplicationServiceError::Sentinel2BandCancelled);
    }
    Ok((manifest.item_id, items))
}

pub const SENTINEL2_L1C_BAND_ORDER: &[&str] = &[
    "B01", "B02", "B03", "B04", "B05", "B06", "B07", "B08", "B8A", "B09", "B10", "B11", "B12",
];

pub fn sentinel2_l1c_band_resolution(band: &str) -> Option<u16> {
    match band.trim().to_ascii_uppercase().as_str() {
        "B02" | "B03" | "B04" | "B08" => Some(10),
        "B05" | "B06" | "B07" | "B8A" | "B11" | "B12" => Some(20),
        "B01" | "B09" | "B10" => Some(60),
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ResolvedSentinel2L1cBandAsset {
    pub asset_key: String,
    pub resolution_m: u16,
    pub file_name: String,
    pub stable_href: String,
    pub requires_cdse_auth: bool,
    pub expected_size_bytes: Option<u64>,
}

#[derive(Deserialize)]
struct GcsObjectsResponse {
    #[serde(default)]
    items: Vec<GcsObjectItem>,
}

#[derive(Deserialize)]
struct GcsObjectItem {
    name: String,
    #[serde(default)]
    size: Option<Value>,
}

#[derive(Deserialize)]
struct CdseNodesResponse {
    #[serde(default)]
    result: Vec<CdseNodeItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct CdseNodeItem {
    name: String,
    #[serde(default)]
    content_length: Option<u64>,
}

pub(crate) fn build_optical_http_client(
    network_policy: ProviderNetworkPolicy,
    user_agent: &str,
    timeout: std::time::Duration,
) -> Result<reqwest::blocking::Client, String> {
    let mut builder = reqwest::blocking::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .referer(false)
        .user_agent(user_agent);
    match network_policy.route() {
        insar_core::ProxyPolicy::Direct => {
            builder = builder.no_proxy();
        }
        insar_core::ProxyPolicy::System => {}
        insar_core::ProxyPolicy::Manual(manual) => {
            let proxy = reqwest::Proxy::all(manual.url()).map_err(|_| {
                "OPTICAL_PROXY_INVALID: manual proxy configuration is invalid".to_owned()
            })?;
            builder = builder.proxy(proxy);
        }
    }
    builder
        .build()
        .map_err(|e| format!("OPTICAL_HTTP_INIT_FAILED: failed to initialize HTTP client: {e}"))
}

fn safe_jp2_basename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 160
        && !name.contains(['/', '\\', '\0', '?'])
        && !name.contains("..")
        && name.bytes().all(|b| b.is_ascii_graphic())
}

fn parse_s2_l1c_safe_and_tile(raw_name: &str) -> Option<(String, String, String, String)> {
    let trimmed = raw_name
        .trim()
        .strip_suffix(".zip")
        .unwrap_or(raw_name.trim());
    if trimmed.is_empty()
        || trimmed.contains(['/', '\\', '\0'])
        || trimmed.contains("..")
        || !trimmed.to_ascii_uppercase().contains("_MSIL1C_")
    {
        return None;
    }
    let safe_name = if trimmed.ends_with(".SAFE") {
        trimmed.to_owned()
    } else {
        format!("{trimmed}.SAFE")
    };
    let tile = safe_name.split('_').find(|seg| {
        seg.len() == 6
            && seg.starts_with('T')
            && seg.as_bytes()[1..3].iter().all(u8::is_ascii_digit)
            && seg.as_bytes()[3..6].iter().all(u8::is_ascii_uppercase)
    })?;
    let utm = tile[1..3].to_owned();
    let lat = tile[3..4].to_owned();
    let sq = tile[4..6].to_owned();
    Some((safe_name, utm, lat, sq))
}

fn json_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|s| s.parse::<u64>().ok()))
}

fn match_jp2_for_band(file_name: &str, band: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    lower.ends_with(&format!("_{}.jp2", band.to_ascii_lowercase()))
}

pub(crate) fn is_allowed_sentinel2_l1c_band_url(raw_url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw_url.trim()) else {
        return false;
    };
    if parsed.scheme() != "https" || parsed.port_or_known_default() != Some(443) {
        return false;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    if host == "download.dataspace.copernicus.eu" {
        return true;
    }
    if host == "storage.googleapis.com" {
        return parsed.path().starts_with("/gcp-public-data-sentinel-2/");
    }
    host == "sentinel-cogs.s3.us-west-2.amazonaws.com" || host == "earth-search.aws.element84.com"
}

fn try_resolve_inline_l1c_assets(
    item: &SnapshotItem,
    asset_keys: &[String],
) -> Option<(String, Vec<ResolvedSentinel2L1cBandAsset>)> {
    let assets = item.metadata.get("assets")?.as_array()?;
    let product_dir = item
        .display_name
        .trim()
        .strip_suffix(".zip")
        .unwrap_or(item.display_name.trim())
        .strip_suffix(".SAFE")
        .unwrap_or(item.display_name.trim())
        .to_owned();
    let mut resolved = Vec::with_capacity(asset_keys.len());
    for key in asset_keys {
        let res_m = sentinel2_l1c_band_resolution(key)?;
        let obj = assets.iter().filter_map(Value::as_object).find(|a| {
            a.get("asset_key")
                .and_then(Value::as_str)
                .is_some_and(|k| k.eq_ignore_ascii_case(key))
        })?;
        let href = obj
            .get("url")
            .or_else(|| obj.get("href"))
            .and_then(Value::as_str)?
            .trim()
            .to_owned();
        if href.is_empty() || !is_allowed_sentinel2_l1c_band_url(&href) {
            return None;
        }
        let file_name = obj
            .get("file_name")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}_{}.jp2", product_dir, key));
        if !safe_jp2_basename(&file_name) {
            return None;
        }
        let requires_cdse_auth = href.starts_with("https://download.dataspace.copernicus.eu/");
        resolved.push(ResolvedSentinel2L1cBandAsset {
            asset_key: key.to_ascii_uppercase(),
            resolution_m: res_m,
            file_name,
            stable_href: href,
            requires_cdse_auth,
            expected_size_bytes: obj.get("size_bytes").and_then(json_u64),
        });
    }
    Some((product_dir, resolved))
}

fn fetch_json_bounded<T: serde::de::DeserializeOwned>(
    client: &reqwest::blocking::Client,
    url: &str,
) -> Result<Option<T>, String> {
    use std::io::Read;
    let response = client
        .get(url)
        .send()
        .map_err(|_| "OPTICAL_L1C_DISCOVERY_NETWORK: request failed".to_owned())?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !response.status().is_success() {
        return Err(format!(
            "OPTICAL_L1C_DISCOVERY_HTTP: status {}",
            response.status().as_u16()
        ));
    }
    let mut bytes = Vec::new();
    response
        .take(4 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("OPTICAL_L1C_DISCOVERY_READ: {e}"))?;
    if bytes.len() > 4 * 1024 * 1024 {
        return Err("OPTICAL_L1C_DISCOVERY_TOO_LARGE".to_owned());
    }
    serde_json::from_slice::<T>(&bytes)
        .map(Some)
        .map_err(|e| format!("OPTICAL_L1C_DISCOVERY_JSON: {e}"))
}

pub(crate) fn resolve_sentinel2_l1c_band_assets(
    item: &SnapshotItem,
    asset_keys: &[String],
    network_policy: ProviderNetworkPolicy,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<(String, Vec<ResolvedSentinel2L1cBandAsset>), ApplicationServiceError> {
    if cancelled() {
        return Err(ApplicationServiceError::Sentinel2BandCancelled);
    }
    let mut seen = BTreeSet::new();
    for key in asset_keys {
        if sentinel2_l1c_band_resolution(key).is_none() || !seen.insert(key.to_ascii_uppercase()) {
            return Err(ApplicationServiceError::InvalidRequest {
                reason: format!("OPTICAL_DERIVED_BAND_UNSUPPORTED: unsupported or duplicate Sentinel-2 L1C band '{key}'"),
            });
        }
    }
    if let Some(inline) = try_resolve_inline_l1c_assets(item, asset_keys) {
        return Ok(inline);
    }
    let raw_safe = item
        .metadata
        .get("safe_name")
        .and_then(Value::as_str)
        .unwrap_or(&item.display_name);
    let (safe_name, utm, lat, sq) = parse_s2_l1c_safe_and_tile(raw_safe).ok_or_else(|| {
        ApplicationServiceError::InvalidRequest {
            reason: format!(
                "OPTICAL_DERIVED_EVIDENCE_INVALID: invalid Sentinel-2 L1C SAFE name '{}'",
                item.display_name
            ),
        }
    })?;
    let directory = safe_name.trim_end_matches(".SAFE").to_owned();
    let client = build_optical_http_client(
        network_policy,
        "EOStage/Sentinel2L1cDiscovery",
        std::time::Duration::from_secs(25),
    )
    .map_err(|reason| ApplicationServiceError::InvalidRequest { reason })?;

    let prefix = format!("tiles/{utm}/{lat}/{sq}/{safe_name}/GRANULE/");
    let mut gcs_url =
        url::Url::parse("https://storage.googleapis.com/storage/v1/b/gcp-public-data-sentinel-2/o")
            .expect("constant URL");
    gcs_url
        .query_pairs_mut()
        .append_pair("prefix", &prefix)
        .append_pair("maxResults", "500");

    if cancelled() {
        return Err(ApplicationServiceError::Sentinel2BandCancelled);
    }
    let mut gcs_matches: Vec<(String, Option<u64>)> = Vec::new();
    match fetch_json_bounded::<GcsObjectsResponse>(&client, gcs_url.as_str()) {
        Ok(Some(listing)) => {
            for obj in listing.items {
                if obj.name.contains("/IMG_DATA/") {
                    if let Some(file_name) = obj.name.rsplit('/').next() {
                        if safe_jp2_basename(file_name) {
                            gcs_matches
                                .push((obj.name.clone(), obj.size.as_ref().and_then(json_u64)));
                        }
                    }
                }
            }
        }
        Ok(None) => {}
        Err(_) => {
            // GCS public mirror can be unreachable in mainland environments;
            // log secret-free diagnostic and fail over to CDSE OData below.
            eprintln!("[sentinel2_band_delivery] GCS listing unavailable, falling back to CDSE");
        }
    }

    let mut out = Vec::with_capacity(asset_keys.len());
    let mut missing = Vec::new();
    for key in asset_keys {
        let normalized = key.to_ascii_uppercase();
        let res_m = sentinel2_l1c_band_resolution(&normalized).expect("validated above");
        if let Some((object_name, size)) = gcs_matches.iter().find(|(obj_name, _)| {
            obj_name
                .rsplit('/')
                .next()
                .is_some_and(|f| match_jp2_for_band(f, &normalized))
        }) {
            let file_name = object_name.rsplit('/').next().expect("checked").to_owned();
            let stable_href =
                format!("https://storage.googleapis.com/gcp-public-data-sentinel-2/{object_name}");
            out.push(ResolvedSentinel2L1cBandAsset {
                asset_key: normalized,
                resolution_m: res_m,
                file_name,
                stable_href,
                requires_cdse_auth: false,
                expected_size_bytes: *size,
            });
        } else {
            missing.push(normalized);
        }
    }

    if !missing.is_empty() {
        let product_uuid = item
            .metadata
            .get("provider_product_id")
            .and_then(Value::as_str)
            .filter(|v| canonical_odata_uuid(v))
            .ok_or_else(|| ApplicationServiceError::InvalidRequest {
                reason: "OPTICAL_DERIVED_EVIDENCE_INVALID: Sentinel-2 L1C scene unavailable on GCS mirror and lacks CDSE OData UUID".to_owned(),
            })?;
        if cancelled() {
            return Err(ApplicationServiceError::Sentinel2BandCancelled);
        }
        let granules_url = format!(
            "https://catalogue.dataspace.copernicus.eu/odata/v1/Products({product_uuid})/Nodes({safe_name})/Nodes(GRANULE)/Nodes"
        );
        let granules = fetch_json_bounded::<CdseNodesResponse>(&client, &granules_url)
            .map_err(|reason| ApplicationServiceError::InvalidRequest { reason })?
            .ok_or_else(|| ApplicationServiceError::InvalidRequest {
                reason: "OPTICAL_DERIVED_BAND_MISSING: Sentinel-2 L1C granule directory not found on CDSE".to_owned(),
            })?;
        let granule_name = granules
            .result
            .into_iter()
            .map(|n| n.name)
            .find(|name| !name.is_empty() && !name.contains(['/', '\\', '.']))
            .ok_or_else(|| ApplicationServiceError::InvalidRequest {
                reason: "OPTICAL_DERIVED_BAND_MISSING: Sentinel-2 L1C granule name missing in CDSE response".to_owned(),
            })?;
        if cancelled() {
            return Err(ApplicationServiceError::Sentinel2BandCancelled);
        }
        let img_data_url = format!(
            "https://catalogue.dataspace.copernicus.eu/odata/v1/Products({product_uuid})/Nodes({safe_name})/Nodes(GRANULE)/Nodes({granule_name})/Nodes(IMG_DATA)/Nodes"
        );
        let files = fetch_json_bounded::<CdseNodesResponse>(&client, &img_data_url)
            .map_err(|reason| ApplicationServiceError::InvalidRequest { reason })?
            .ok_or_else(|| ApplicationServiceError::InvalidRequest {
                reason:
                    "OPTICAL_DERIVED_BAND_MISSING: Sentinel-2 L1C IMG_DATA nodes missing on CDSE"
                        .to_owned(),
            })?;

        out.clear();
        for key in asset_keys {
            let normalized = key.to_ascii_uppercase();
            let res_m = sentinel2_l1c_band_resolution(&normalized).expect("validated above");
            if let Some((object_name, size)) = gcs_matches.iter().find(|(obj_name, _)| {
                obj_name
                    .rsplit('/')
                    .next()
                    .is_some_and(|f| match_jp2_for_band(f, &normalized))
            }) {
                let file_name = object_name.rsplit('/').next().expect("checked").to_owned();
                out.push(ResolvedSentinel2L1cBandAsset {
                    asset_key: normalized,
                    resolution_m: res_m,
                    file_name,
                    stable_href: format!(
                        "https://storage.googleapis.com/gcp-public-data-sentinel-2/{object_name}"
                    ),
                    requires_cdse_auth: false,
                    expected_size_bytes: *size,
                });
                continue;
            }
            let node = files
                .result
                .iter()
                .find(|n| safe_jp2_basename(&n.name) && match_jp2_for_band(&n.name, &normalized))
                .ok_or_else(|| ApplicationServiceError::InvalidRequest {
                    reason: format!("OPTICAL_DERIVED_BAND_MISSING: Sentinel-2 L1C band {normalized} not found in SAFE IMG_DATA"),
                })?;
            let stable_href = format!(
                "https://download.dataspace.copernicus.eu/odata/v1/Products({product_uuid})/Nodes({safe_name})/Nodes(GRANULE)/Nodes({granule_name})/Nodes(IMG_DATA)/Nodes({})/$value",
                node.name
            );
            out.push(ResolvedSentinel2L1cBandAsset {
                asset_key: normalized,
                resolution_m: res_m,
                file_name: node.name.clone(),
                stable_href,
                requires_cdse_auth: true,
                expected_size_bytes: node.content_length,
            });
        }
    }

    Ok((directory, out))
}

pub(crate) fn prepare_sentinel2_l1c_band_items(
    source_item: &SnapshotItem,
    asset_keys: &[String],
    network_policy: ProviderNetworkPolicy,
    cancelled: &AtomicBool,
) -> Result<(String, Vec<SnapshotItem>), ApplicationServiceError> {
    if asset_keys.is_empty() || asset_keys.len() > SENTINEL2_L1C_BAND_ORDER.len() {
        return Err(ApplicationServiceError::InvalidRequest {
            reason: "Sentinel-2 L1C band selection is invalid".to_owned(),
        });
    }
    let (directory, assets) =
        resolve_sentinel2_l1c_band_assets(source_item, asset_keys, network_policy, &|| {
            cancelled.load(Ordering::Acquire)
        })?;
    if !valid_catalogue_display_name(&directory) || directory.len() > 128 {
        return Err(ApplicationServiceError::Sentinel2BandEvidenceInvalid);
    }
    let mut items = Vec::with_capacity(assets.len());
    for asset in assets {
        if cancelled.load(Ordering::Acquire) {
            return Err(ApplicationServiceError::Sentinel2BandCancelled);
        }
        let item_id = format!(
            "{}-{}",
            source_item.item_id,
            asset.asset_key.to_ascii_lowercase()
        );
        if !valid_catalogue_opaque_id(&item_id) || !valid_catalogue_display_name(&asset.file_name) {
            return Err(ApplicationServiceError::Sentinel2BandEvidenceInvalid);
        }
        let mut metadata = source_item.metadata.clone();
        metadata.insert(
            "source_item_id".to_owned(),
            Value::String(source_item.item_id.clone()),
        );
        metadata.insert(
            "delivery_asset_key".to_owned(),
            Value::String(asset.asset_key.clone()),
        );
        metadata.insert(
            "delivery_asset_role".to_owned(),
            Value::String("primary".to_owned()),
        );
        metadata.insert(
            "delivery_product_directory".to_owned(),
            Value::String(directory.clone()),
        );
        metadata.insert("resolution_m".to_owned(), Value::from(asset.resolution_m));
        let spec = serde_json::json!({
            "source_url": asset.stable_href,
            "file_name": asset.file_name,
            "directory": directory,
            "band_key": asset.asset_key,
            "resolution_m": asset.resolution_m,
            "requires_cdse_auth": asset.requires_cdse_auth,
            "expected_size_bytes": asset.expected_size_bytes,
        });
        let mut payload = Map::new();
        payload.insert("sentinel2_l1c_band_spec".to_owned(), spec);
        let item = SnapshotItem {
            item_id,
            provider_id: source_item.provider_id.clone(),
            display_name: asset.file_name,
            acquisition_datetime: source_item.acquisition_datetime.clone(),
            footprint_geojson: source_item.footprint_geojson.clone(),
            metadata,
            payload,
            asset_access: None,
            execution_policy: None,
        };
        item.validate()
            .map_err(|_| ApplicationServiceError::Sentinel2BandEvidenceInvalid)?;
        items.push(item);
    }
    Ok((directory, items))
}

pub(crate) const SENTINEL2_BAND_MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;

#[allow(clippy::too_many_arguments)]
pub(crate) fn download_http_asset_to_path_with_cdse_retry(
    proxy_policy: insar_core::ProxyPolicy,
    url: &str,
    part_path: &Path,
    expected_size_bytes: Option<u64>,
    cdse_session: Option<&Arc<insar_download::CdseOAuthSession>>,
    requires_cdse_auth: bool,
    allow_loopback_fixture: bool,
    cancelled: &(dyn Fn() -> bool + Sync),
    paused: &(dyn Fn() -> bool + Sync),
    on_bytes: &mut dyn FnMut(u64),
) -> Result<u64, (String, String, bool)> {
    download_http_asset_with_facade(
        insar_download::DirectTransferFacade::global(),
        proxy_policy,
        url,
        part_path,
        expected_size_bytes,
        cdse_session,
        requires_cdse_auth,
        None,
        allow_loopback_fixture,
        cancelled,
        paused,
        on_bytes,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn download_http_asset_with_facade(
    facade: &insar_download::DirectTransferFacade,
    proxy_policy: insar_core::ProxyPolicy,
    url: &str,
    part_path: &Path,
    expected_size_bytes: Option<u64>,
    cdse_session: Option<&Arc<insar_download::CdseOAuthSession>>,
    requires_cdse_auth: bool,
    domain_profile_override: Option<insar_download::DomainProfile>,
    allow_loopback: bool,
    cancelled: &(dyn Fn() -> bool + Sync),
    paused: &(dyn Fn() -> bool + Sync),
    on_bytes: &mut dyn FnMut(u64),
) -> Result<u64, (String, String, bool)> {
    if let Some(parent) = part_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| {
            (
                "S2_L1C_OUTPUT_UNAVAILABLE".to_owned(),
                format!("无法创建输出目录: {e}"),
                false,
            )
        })?;
    }

    let domain_profile = domain_profile_override.or_else(|| {
        if requires_cdse_auth {
            Some(insar_download::DomainProfile::CdseCopernicus)
        } else {
            url::Url::parse(url)
                .ok()
                .map(|parsed| insar_download::DomainProfile::classify_url(&parsed))
        }
    });
    let item_id = part_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("s2_band")
        .to_owned();
    let max_bytes = Some(SENTINEL2_BAND_MAX_BYTES);
    let mut refreshed_after_401 = false;
    loop {
        if cancelled() || paused() {
            return Err((
                "S2_L1C_INTERRUPTED".to_owned(),
                "下载已暂停或取消".to_owned(),
                true,
            ));
        }

        let (token_gen, auth) = if requires_cdse_auth {
            let session = cdse_session.ok_or_else(|| {
                (
                    "CDSE_CREDENTIALS_MISSING".to_owned(),
                    "该最新 L1C 影像尚未同步至公开镜像，需要配置并登录 CDSE 账号以下载波段"
                        .to_owned(),
                    false,
                )
            })?;
            let (gen, bearer) = session.bearer_token_for_download().map_err(|err| {
                (
                    err.code().to_owned(),
                    format!("CDSE 认证不可用（{}），请检查账号连接", err.code()),
                    false,
                )
            })?;
            let transfer_auth =
                insar_download::TransferAuth::bearer(bearer.as_str()).map_err(|_| {
                    (
                        "CDSE_AUTH_INVALID".to_owned(),
                        "CDSE 认证令牌格式无效".to_owned(),
                        false,
                    )
                })?;
            (Some(gen), transfer_auth)
        } else {
            (None, insar_download::TransferAuth::None)
        };

        let host_allowlist: Option<insar_download::HostAllowlistFn> = if allow_loopback {
            None
        } else {
            Some(Arc::new(|u: &url::Url| {
                is_allowed_sentinel2_l1c_band_url(u.as_str())
            }))
        };
        let request = insar_download::DirectTransferRequest::new(
            "sentinel2_band_delivery",
            &item_id,
            url,
            part_path.to_path_buf(),
        )
        .with_expected_size(expected_size_bytes)
        .with_max_bytes(max_bytes)
        .with_domain_profile(domain_profile)
        .with_proxy_policy(proxy_policy)
        .with_allow_loopback(allow_loopback)
        .with_host_allowlist(host_allowlist)
        .with_probe_unknown_size_for_segmented(true);

        let mut newly_written = 0u64;
        let res = facade.transfer_to_dest(&request, &auth, cancelled, paused, &mut |p| {
            if p.delta_bytes > 0 {
                newly_written = newly_written.saturating_add(p.delta_bytes);
                on_bytes(p.delta_bytes);
            }
        });

        match res {
            Ok(done) => return Ok(done.bytes_written),
            Err(err)
                if err.http_status == Some(401) && requires_cdse_auth && !refreshed_after_401 =>
            {
                refreshed_after_401 = true;
                if let (Some(session), Some(gen)) = (cdse_session, token_gen) {
                    match session.refresh_after_rejection(gen) {
                        Ok(_) => continue,
                        Err(refresh_err) => {
                            let retryable = matches!(
                                refresh_err,
                                insar_download::CdseAuthError::Transport
                                    | insar_download::CdseAuthError::Timeout
                            );
                            return Err((
                                refresh_err.code().to_owned(),
                                format!("CDSE 认证令牌刷新失败：{refresh_err}"),
                                retryable,
                            ));
                        }
                    }
                }
                return Err((err.code, err.reason_zh, false));
            }
            Err(err) if err.cancelled || err.paused => {
                return Err((
                    "S2_L1C_INTERRUPTED".to_owned(),
                    "下载已暂停或取消".to_owned(),
                    true,
                ));
            }
            Err(err) => {
                let code = if let Some(status) = err.http_status {
                    format!("S2_L1C_HTTP_{status}")
                } else {
                    err.code
                };
                return Err((code, err.reason_zh, err.retryable));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[test]
    fn sentinel2_band_delivery_respects_cdse_4_connection_cap_via_facade() {
        let size = 2 * 1024 * 1024;
        let payload = Arc::new(vec![0x42u8; size]);
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let payload_bg = Arc::clone(&payload);
        let active_bg = Arc::clone(&active);
        let peak_bg = Arc::clone(&peak);
        std::thread::spawn(move || {
            for stream in listener.incoming().take(12) {
                let Ok(mut stream) = stream else { break };
                let payload = Arc::clone(&payload_bg);
                let active = Arc::clone(&active_bg);
                let peak = Arc::clone(&peak_bg);
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    let mut range_start = 0usize;
                    let mut range_end = payload.len() - 1;
                    let mut is_range = false;
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        if line == "\r\n" || line == "\n" {
                            break;
                        }
                        if let Some((k, v)) = line.split_once(':') {
                            if k.trim().eq_ignore_ascii_case("range") {
                                if let Some(spec) = v.trim().strip_prefix("bytes=") {
                                    if let Some((s, e)) = spec.split_once('-') {
                                        if let Ok(sv) = s.parse::<usize>() {
                                            range_start = sv;
                                            range_end = e
                                                .parse::<usize>()
                                                .unwrap_or(payload.len() - 1)
                                                .min(payload.len() - 1);
                                            is_range = true;
                                        }
                                    }
                                }
                            }
                        }
                        line.clear();
                    }
                    let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(cur, Ordering::SeqCst);
                    let slice = &payload[range_start..=range_end];
                    let hdr = if is_range {
                        format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {range_start}-{range_end}/{}\r\nContent-Length: {}\r\nETag: \"s2-etag\"\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                            payload.len(),
                            slice.len()
                        )
                    } else {
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"s2-etag\"\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                            slice.len()
                        )
                    };
                    let _ = stream.write_all(hdr.as_bytes());
                    for chunk in slice.chunks(256 * 1024) {
                        std::thread::sleep(Duration::from_millis(10));
                        if stream.write_all(chunk).is_err() {
                            break;
                        }
                    }
                    active.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });

        let tmp = std::env::temp_dir().join(format!("eostage_s2_band_cap_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let facade = Arc::new(
            insar_download::DirectTransferFacade::new()
                .with_host_concurrency_tracker(Arc::new(
                    insar_download::HostConcurrencyTracker::default(),
                ))
                .with_presigned_cache(Arc::new(insar_download::PresignedUrlCache::new())),
        );
        let mut handles = Vec::new();
        for i in 0..6 {
            let facade = Arc::clone(&facade);
            let url = format!("http://{addr}/B0{i}.jp2");
            let dest = tmp.join(format!("B0{i}.jp2.part"));
            handles.push(std::thread::spawn(move || {
                let mut seen = 0u64;
                let n = download_http_asset_with_facade(
                    &facade,
                    insar_core::ProxyPolicy::Direct,
                    &url,
                    &dest,
                    Some(size as u64),
                    None,
                    false,
                    Some(insar_download::DomainProfile::CdseCopernicus),
                    true,
                    &|| false,
                    &|| false,
                    &mut |delta| seen = seen.saturating_add(delta),
                )
                .expect("band download succeeds");
                assert_eq!(n, size as u64);
                assert_eq!(seen, size as u64);
                assert_eq!(std::fs::metadata(&dest).unwrap().len(), size as u64);
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let observed = peak.load(Ordering::SeqCst);
        let _ = std::fs::remove_dir_all(&tmp);
        assert!(
            observed <= 4,
            "CDSE band concurrency exceeded 4: {observed}"
        );
    }

    #[test]
    fn production_sentinel2_band_delivery_rejects_loopback_and_unallowlisted_urls() {
        let tmp = std::env::temp_dir().join(format!("eostage_s2_ssrf_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let dest = tmp.join("B04.jp2");

        let err = download_http_asset_to_path_with_cdse_retry(
            insar_core::ProxyPolicy::Direct,
            "http://127.0.0.1:9/B04.jp2",
            &dest,
            None,
            None,
            false,
            false,
            &|| false,
            &|| false,
            &mut |_| {},
        )
        .expect_err("loopback must be rejected when allow_loopback_fixture=false");
        assert_eq!(err.0, "SSRF_REJECTED_URL");
        assert!(!dest.exists());

        assert!(is_allowed_sentinel2_l1c_band_url(
            "https://download.dataspace.copernicus.eu/odata/v1/Products(1)/$value"
        ));
        assert!(is_allowed_sentinel2_l1c_band_url(
            "https://storage.googleapis.com/gcp-public-data-sentinel-2/tiles/50/R/KV/B04.jp2"
        ));
        assert!(!is_allowed_sentinel2_l1c_band_url(
            "https://storage.googleapis.com/other-bucket/B04.jp2"
        ));
        assert!(!is_allowed_sentinel2_l1c_band_url(
            "https://evil.example/B04.jp2"
        ));
        assert!(!is_allowed_sentinel2_l1c_band_url(
            "http://127.0.0.1:8080/B04.jp2"
        ));
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
