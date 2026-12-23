use std::panic::{catch_unwind, AssertUnwindSafe};

use geo::{Area, BooleanOps, LineString, MultiPolygon, Polygon};
use insar_core::{
    align_polygonal_to_longitude_domain, align_polygonal_to_longitude_reference,
    validated_authoritative_polygonal_geojson, validated_polygonal_geojson, wrapped_aoi_envelope,
    BBox, SarProduct, SarSearchQuery,
};
use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, Default)]
struct CoverageScore {
    ratio: f64,
    overlap: f64,
}

type EffectiveAoi = (MultiPolygon<f64>, Option<(f64, f64)>);

fn geometry_from_map(value: &Map<String, Value>) -> Option<MultiPolygon<f64>> {
    validated_polygonal_geojson(value)
}

fn authoritative_geometry_from_map(value: &Map<String, Value>) -> Option<MultiPolygon<f64>> {
    validated_authoritative_polygonal_geojson(value).map(|value| value.geometry)
}

fn bbox_geometry(bbox: &BBox) -> Option<MultiPolygon<f64>> {
    if ![bbox.west, bbox.south, bbox.east, bbox.north]
        .into_iter()
        .all(f64::is_finite)
        || bbox.west >= bbox.east
        || bbox.south >= bbox.north
    {
        return None;
    }
    Some(MultiPolygon(vec![Polygon::new(
        LineString::from(vec![
            (bbox.west, bbox.south),
            (bbox.east, bbox.south),
            (bbox.east, bbox.north),
            (bbox.west, bbox.north),
            (bbox.west, bbox.south),
        ]),
        Vec::new(),
    )]))
}

fn effective_aoi(query: &SarSearchQuery) -> Option<EffectiveAoi> {
    match query.aoi_geojson.as_ref() {
        Some(aoi_geojson) => {
            let aoi = authoritative_geometry_from_map(aoi_geojson)?;
            let envelope = wrapped_aoi_envelope(&aoi)?;
            let aligned = align_polygonal_to_longitude_domain(
                &aoi,
                envelope.display_west,
                envelope.display_east,
            )?;
            Some((
                aligned,
                Some((envelope.display_west, envelope.display_east)),
            ))
        }
        None => query
            .bbox
            .as_ref()
            .and_then(bbox_geometry)
            .map(|aoi| (aoi, None)),
    }
}

fn score(
    product: &SarProduct,
    aoi: &MultiPolygon<f64>,
    aoi_area: f64,
    longitude_domain: Option<(f64, f64)>,
) -> CoverageScore {
    let Some(footprint) = product
        .footprint_geojson
        .as_ref()
        .and_then(geometry_from_map)
    else {
        return CoverageScore::default();
    };
    let overlap = if let Some((display_west, display_east)) = longitude_domain {
        let Some(aligned) =
            align_polygonal_to_longitude_reference(&footprint, display_west, display_east)
        else {
            return CoverageScore::default();
        };
        let Some(overlap) = aligned.overlap_area(aoi) else {
            return CoverageScore::default();
        };
        overlap
    } else {
        let Ok(intersection) = catch_unwind(AssertUnwindSafe(|| footprint.intersection(aoi)))
        else {
            return CoverageScore::default();
        };
        intersection.unsigned_area()
    };
    let ratio = overlap / aoi_area;
    if !overlap.is_finite() || !ratio.is_finite() || overlap <= 0.0 || ratio <= 0.0 {
        return CoverageScore::default();
    }
    CoverageScore { ratio, overlap }
}

pub(super) fn prepare_exact_aoi_filter(
    query: &SarSearchQuery,
) -> Option<crate::catalog::spatial::PreparedCatalogueAoi> {
    let aoi_geojson = query.aoi_geojson.as_ref()?;
    let aoi = authoritative_geometry_from_map(aoi_geojson)?;
    if crate::catalog::spatial::is_exact_axis_aligned_rect_geometry(&aoi) {
        return None;
    }
    crate::catalog::spatial::PreparedCatalogueAoi::new(&aoi)
}

pub(super) fn filter_sar_products_with_prepared_aoi(
    products: &mut Vec<SarProduct>,
    prepared: &crate::catalog::spatial::PreparedCatalogueAoi,
) {
    let footprints: Vec<Option<&serde_json::Map<String, serde_json::Value>>> = products
        .iter()
        .map(|product| product.footprint_geojson.as_ref())
        .collect();
    let keep = prepared.intersects_footprints_batch(&footprints);
    let mut keep_iter = keep.into_iter();
    products.retain(|_| keep_iter.next().unwrap_or(false));
}

pub(super) fn filter_sar_products_by_exact_aoi(
    products: &mut Vec<SarProduct>,
    query: &SarSearchQuery,
) {
    let Some(prepared) = prepare_exact_aoi_filter(query) else {
        return;
    };
    filter_sar_products_with_prepared_aoi(products, &prepared);
}

pub(super) fn prioritize_sar_products(
    products: &mut Vec<SarProduct>,
    query: &SarSearchQuery,
    requested_limit: u64,
) {
    if products.len() <= requested_limit as usize {
        return;
    }
    let Some((aoi, longitude_domain)) = effective_aoi(query) else {
        return;
    };
    let aoi_area = aoi.unsigned_area();
    if !aoi_area.is_finite() || aoi_area <= 0.0 {
        return;
    }

    let mut ranked = products
        .drain(..)
        .enumerate()
        .map(|(index, product)| {
            let score = score(&product, &aoi, aoi_area, longitude_domain);
            (index, product, score)
        })
        .collect::<Vec<_>>();
    if ranked.iter().all(|(_, _, score)| score.overlap == 0.0) {
        ranked.sort_by_key(|(index, _, _)| *index);
    } else {
        ranked.sort_by(|left, right| {
            right
                .2
                .ratio
                .total_cmp(&left.2.ratio)
                .then_with(|| right.2.overlap.total_cmp(&left.2.overlap))
                .then_with(|| left.0.cmp(&right.0))
                .then_with(|| left.1.product_key.cmp(&right.1.product_key))
        });
    }
    products.extend(ranked.into_iter().map(|(_, product, _)| product));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_product(id: &str, footprint: Option<Value>) -> SarProduct {
        serde_json::from_value(json!({
            "product_key": format!("asf:{id}"),
            "provider_product_id": id,
            "product_id": id,
            "provider": "asf",
            "dataset": "SENTINEL-1",
            "processing_level": "SLC",
            "beam_mode": "IW",
            "polarization": "VV",
            "flight_direction": "ASCENDING",
            "acquisition_start": "2024-01-01T00:00:00Z",
            "acquisition_stop": "2024-01-01T00:00:25Z",
            "download_url": format!("https://datapool.asf.alaska.edu/SLC/SA/{id}.zip"),
            "footprint_geojson": footprint
        }))
        .expect("valid sample SarProduct")
    }

    #[test]
    fn filter_sar_products_by_exact_aoi_rejects_missing_footprint_under_polygonal_aoi() {
        // L-shaped concave polygon over [110, 18]..[112, 20] with NE notch [111, 19]..[112, 20].
        let concave_aoi = json!({
            "type": "Polygon",
            "coordinates": [[
                [110.0, 18.0],
                [112.0, 18.0],
                [112.0, 19.0],
                [111.0, 19.0],
                [111.0, 20.0],
                [110.0, 20.0],
                [110.0, 18.0]
            ]]
        })
        .as_object()
        .unwrap()
        .clone();

        let query_with_poly: SarSearchQuery = serde_json::from_value(json!({
            "dataset": "SENTINEL-1",
            "bbox": null,
            "aoi_geojson": concave_aoi,
            "start": "2024-01-01",
            "end": "2024-01-31",
            "max_results": 10
        }))
        .unwrap();

        let mut products = vec![
            sample_product(
                "ARM_HIT",
                Some(json!({
                    "type": "Polygon",
                    "coordinates": [[[110.2, 18.2], [110.8, 18.2], [110.8, 18.8], [110.2, 18.8], [110.2, 18.2]]]
                })),
            ),
            sample_product(
                "NOTCH_FALSE_HIT",
                Some(json!({
                    "type": "Polygon",
                    "coordinates": [[[111.2, 19.2], [111.8, 19.2], [111.8, 19.8], [111.2, 19.8], [111.2, 19.2]]]
                })),
            ),
            sample_product("MISSING_FOOTPRINT", None),
        ];

        filter_sar_products_by_exact_aoi(&mut products, &query_with_poly);
        let ids: Vec<Option<&str>> = products
            .iter()
            .map(|p| p.provider_product_id.as_deref())
            .collect();
        assert_eq!(ids, vec![Some("ARM_HIT")]);

        // Without a polygonal AOI, bbox-only search semantics preserve missing-footprint products.
        let query_bbox_only: SarSearchQuery = serde_json::from_value(json!({
            "dataset": "SENTINEL-1",
            "bbox": {"west": 110.0, "south": 18.0, "east": 112.0, "north": 20.0, "crs": "EPSG:4326"},
            "aoi_geojson": null,
            "start": "2024-01-01",
            "end": "2024-01-31",
            "max_results": 10
        }))
        .unwrap();
        let mut bbox_products = vec![sample_product("MISSING_FOOTPRINT", None)];
        filter_sar_products_by_exact_aoi(&mut bbox_products, &query_bbox_only);
        assert_eq!(bbox_products.len(), 1);
    }
}
