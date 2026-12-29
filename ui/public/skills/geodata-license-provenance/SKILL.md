---
name: geodata-license-provenance
description: "Per-collection license isolation, product maturity labeling (Provisional vs Validated vs Derived), citation tracking, and mandatory SAS/Bearer token redaction from provenance manifests prior to export or scientific report delivery."
license: GPL-3.0-or-later
compatibility: Works offline across EOStage workspace provenance manifests, lineage logs, and export bundles; no external network access required.
allowed-tools:
  - geo_inspect
  - workspace_fs
metadata:
  author: EOStage
  version: "1.0.0"
---

# Geodata License & Provenance Protocol

Enforce dataset attribution, per-collection license isolation, scientific maturity tagging, and secret redaction before exporting data products, sharing bundles, or delivering scientific reports.

## Trigger Conditions

Activate whenever a workflow:
- Combines datasets from multiple providers or collections (e.g., Copernicus, NASA Earthdata, USGS, JAXA, OpenTopography, Microsoft Planetary Computer, ECMWF).
- Prepares derived rasters, tables, figures, or publication methods sections from downloaded or computed EO products.
- Exports provenance manifests (`lineage.jsonl`, `run_manifest.json`, STAC/PROV-O sidecars, or CSV metadata headers).

## Mandatory Provenance & Licensing Rules

1. **Per-Collection License Isolation**
   - Record the exact license of **every** source collection independently; never collapse a multi-source project under the most permissive license.
   - Distinguish **online preview/discovery rights** from **bulk download, derivative redistribution, and commercial use rights**:
     - Public Domain / CC0: USGS Landsat, NASA SRTM/NASADEM/OPERA/SWOT (attribution still required by scientific practice).
     - CC BY 4.0: Copernicus Sentinel / COP-DEM, ECMWF Open Data, geoBoundaries gbOpen (requires explicit credit and modification notice).
     - Non-Commercial / Share-Alike (`CC BY-NC-SA` or `CC BY-NC`): e.g., FABDEM V1-2, restricted academic datasets — must be flagged explicitly so users do not redistribute derivatives under commercial or incompatible terms.
     - Commercial / BYOK / Portal-Restricted: retain source-specific restriction notice and never bundle raw restricted imagery in public releases.

2. **Product Maturity & Derivation Labeling**
   - Preserve authoritative product maturity tags end-to-end and never promote preliminary data to validated status:
     - `Provisional` (e.g., early-mission cal/val NISAR or rapid-response products) vs `Validated` (science-quality calibrated releases).
     - `Near-Real-Time / RESORB` vs `Final / POEORB` orbits or final reanalysis products.
     - `Derived Statistics` (e.g., temporal medians, STAC scene counts, modeled indices) vs `Raw Calibrated Observation`.
   - Always state when a product was spatially subsetted, reprojected, resampled, datum-converted, or filtered.

3. **Zero-Secret Redaction in Provenance & Artifacts**
   - Before writing or sharing any manifest, CSV header, figure caption, script, or markdown report, deterministically strip or redact:
     - Presigned cloud URL query tokens (SAS parameters such as `sig`, `se`, `sp`, `sv`, `sr`; AWS `X-Amz-Signature`, `X-Amz-Credential`, `X-Amz-Security-Token`; GCS signed parameters).
     - `Authorization: Bearer ...` headers, API keys, OAuth tokens, cookies, and `.netrc` credentials.
     - Machine-local personal directory paths (replace with workspace-relative paths such as `Zone-W/outputs/...`).
   - Record stable canonical identifiers instead of expiring signed URLs: `provider`, `collection_id`, `item_id`, `asset_key`, `doi` (when published), and local file `sha256`.

4. **Minimum Deliverable Provenance Sidecar**
   Every exported scientific deliverable should carry a compact sidecar or report block containing:
   - `sources`: array of `{ collection_id, provider, license, maturity, item_ids_or_count, access_date_utc, doi }`
   - `transformations`: ordered list of operations (datum conversion, resampling kernel, cloud mask, filtering, script version)
   - `outputs`: `{ relative_path, sha256, crs, units, nodata }`
   - `redaction_verified`: `true` (confirming zero signed query tokens, credentials, or personal host paths remain)

## Verification & Stop Criteria

- **Stop before export** if any input collection has an unknown/unverified license when redistribution is requested, if a presigned token appears in a manifest or report draft, or if `Provisional` maturity tags were stripped during processing.
- Verify output manifests contain relative paths and canonical collection/item IDs rather than raw presigned URLs.

## Known Limitations

- License strings in upstream STAC or catalog metadata can be coarse (e.g., `proprietary` or `various`) and may require checking the provider's official legal notice for edge-case redistribution questions.
- Automated token redaction catches standard query parameters and bearer headers, but non-standard custom URL path tokens require manual review before publishing artifacts.
- This protocol tracks technical provenance and attribution metadata only and does not constitute formal legal advice.

## Boundaries

- **Auth prerequisites**: No credentials are required; license auditing and provenance redaction run locally on workspace metadata and manifests.
- **Out of scope**: Do not use as legal counsel, to bypass provider terms of use, or to embed or echo live API keys, cookies, or presigned download tokens into logs or files.
