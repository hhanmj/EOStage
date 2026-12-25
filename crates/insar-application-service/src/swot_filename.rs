//! Canonical SWOT L2 HR Hydrology granule file-name parser shared by the
//! desktop host search/gating path and the full-scene task freezer.
//!
//! Version D granule names carry the subproduct, subtype/resolution, cycle,
//! pass and continent tokens; a granule that lacks them falls back to the
//! UMM-G `AdditionalAttributes` / `SpatialExtent` metadata. Only the nine
//! official SWOT continent codes are accepted.

use serde_json::Value;

pub const SWOT_LAKESP_D_SHORT_NAME: &str = "SWOT_L2_HR_LakeSP_D";
pub const SWOT_RIVERSP_D_SHORT_NAME: &str = "SWOT_L2_HR_RiverSP_D";
pub const SWOT_RASTER_D_SHORT_NAME: &str = "SWOT_L2_HR_Raster_D";
pub const VALID_SWOT_CONTINENT_CODES: &[&str] =
    &["AF", "AS", "AU", "EU", "GR", "NA", "SA", "SI", "AR"];

#[derive(Clone, Debug, Default)]
pub struct SwotFilenameMeta {
    pub short_name: String,
    pub subproduct: String,
    pub subtype: Option<String>,
    pub resolution: Option<String>,
    pub cycle: Option<u32>,
    pub pass: Option<u32>,
    pub continent_code: Option<String>,
    pub tile_id: Option<String>,
    pub utm_zone: Option<String>,
    pub crid: Option<String>,
}

pub fn parse_swot_asset_metadata(
    file_name: &str,
    fallback_short_name: &str,
    umm: &Value,
) -> SwotFilenameMeta {
    let stem = file_name
        .strip_suffix(".zip")
        .or_else(|| file_name.strip_suffix(".ZIP"))
        .or_else(|| file_name.strip_suffix(".nc"))
        .or_else(|| file_name.strip_suffix(".NC"))
        .unwrap_or(file_name);
    let parts: Vec<&str> = stem.split('_').collect();
    let upper_stem = stem.to_ascii_uppercase();
    let upper_fb = fallback_short_name.to_ascii_uppercase();

    let (short_name, subproduct) = if upper_stem.contains("LAKESP") || upper_fb.contains("LAKESP") {
        (SWOT_LAKESP_D_SHORT_NAME.to_owned(), "LakeSP".to_owned())
    } else if upper_stem.contains("RIVERSP") || upper_fb.contains("RIVERSP") {
        (SWOT_RIVERSP_D_SHORT_NAME.to_owned(), "RiverSP".to_owned())
    } else {
        (SWOT_RASTER_D_SHORT_NAME.to_owned(), "Raster".to_owned())
    };

    let mut meta = SwotFilenameMeta {
        short_name,
        subproduct,
        ..Default::default()
    };

    if parts.len() >= 7
        && parts[0].eq_ignore_ascii_case("SWOT")
        && parts[1].eq_ignore_ascii_case("L2")
        && parts[2].eq_ignore_ascii_case("HR")
    {
        let fam = parts[3];
        if fam.eq_ignore_ascii_case("LakeSP") || fam.eq_ignore_ascii_case("RiverSP") {
            let fourth = parts[4];
            let idx_cycle = if fourth.len() == 3 && fourth.chars().all(|c| c.is_ascii_digit()) {
                4
            } else {
                meta.subtype = Some(fourth.to_owned());
                5
            };
            if parts.len() > idx_cycle + 2 {
                meta.cycle = parts[idx_cycle].parse::<u32>().ok();
                meta.pass = parts[idx_cycle + 1].parse::<u32>().ok();
                let cc = parts[idx_cycle + 2].to_ascii_uppercase();
                if VALID_SWOT_CONTINENT_CODES.contains(&cc.as_str()) {
                    meta.continent_code = Some(cc);
                }
            }
            if parts.len() >= 2 {
                let maybe_crid = parts[parts.len() - 2];
                if maybe_crid.len() == 4 && maybe_crid.starts_with('P') {
                    meta.crid = Some(maybe_crid.to_ascii_uppercase());
                }
            }
        } else if fam.eq_ignore_ascii_case("Raster") {
            let res = parts[4].to_ascii_lowercase();
            if res == "100m" || res == "250m" {
                meta.resolution = Some(res.clone());
                meta.subtype = Some(res);
            }
            if parts.len() > 5 && parts[5].to_ascii_uppercase().starts_with("UTM") {
                meta.utm_zone = Some(parts[5].to_ascii_uppercase());
            }
            for i in 5..parts.len().saturating_sub(2) {
                if parts[i].len() == 3
                    && parts[i].chars().all(|c| c.is_ascii_digit())
                    && parts[i + 1].len() == 3
                    && parts[i + 1].chars().all(|c| c.is_ascii_digit())
                    && parts
                        .get(i + 3)
                        .is_some_and(|ts| ts.len() >= 15 && ts.as_bytes().get(8) == Some(&b'T'))
                {
                    meta.cycle = parts[i].parse::<u32>().ok();
                    meta.pass = parts[i + 1].parse::<u32>().ok();
                    meta.tile_id = Some(parts[i + 2].to_ascii_uppercase());
                    break;
                }
            }
            if parts.len() >= 2 {
                let maybe_crid = parts[parts.len() - 2];
                if maybe_crid.len() == 4 && maybe_crid.starts_with('P') {
                    meta.crid = Some(maybe_crid.to_ascii_uppercase());
                }
            }
        }
    }

    // Fallback to UMM-G OrbitCalculatedSpatialDomains / Track / AdditionalAttributes
    if meta.cycle.is_none() {
        meta.cycle = umm
            .pointer("/SpatialExtent/HorizontalSpatialDomain/Track/Cycle")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .or_else(|| {
                umm.get("OrbitCalculatedSpatialDomains")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.first())
                    .and_then(|o| o.get("OrbitNumber").or_else(|| o.get("CycleNumber")))
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
            })
            .or_else(|| umm_attr_u32(umm, &["CYCLE_NUMBER", "CYCLE"]));
    }
    if meta.pass.is_none() {
        meta.pass = umm
            .pointer("/SpatialExtent/HorizontalSpatialDomain/Track/Passes/0/Pass")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .or_else(|| umm_attr_u32(umm, &["PASS_NUMBER", "PASS", "TRACK_NUMBER"]));
    }
    if meta.continent_code.is_none() {
        meta.continent_code = umm_attr_string(umm, &["CONTINENT_ID", "CONTINENT_CODE"])
            .map(|s| s.to_ascii_uppercase())
            .filter(|s| VALID_SWOT_CONTINENT_CODES.contains(&s.as_str()));
    }
    meta
}

fn umm_attr_string(umm: &Value, names: &[&str]) -> Option<String> {
    let attrs = umm.get("AdditionalAttributes")?.as_array()?;
    for attr in attrs {
        let Some(name) = attr.get("Name").and_then(Value::as_str) else {
            continue;
        };
        if names.iter().any(|n| name.eq_ignore_ascii_case(n)) {
            if let Some(val) = attr
                .get("Values")
                .and_then(Value::as_array)
                .and_then(|vs| vs.first())
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(val.to_owned());
            }
        }
    }
    None
}

fn umm_attr_u32(umm: &Value, names: &[&str]) -> Option<u32> {
    umm_attr_string(umm, names)?.parse::<u32>().ok()
}
