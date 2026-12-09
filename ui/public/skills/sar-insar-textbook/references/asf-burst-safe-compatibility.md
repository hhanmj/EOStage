# ASF Burst to ESA SAFE Compatibility and Safe Local Invocation

## Trigger, Inputs, and Deliverable

Use this guide when an ASF `SLC-BURST` download must feed a local SAR processor, when range-width metadata disagrees, or when a conversion is expected to preserve the downloaded source files. Inputs are an unpacked ASF burst tree containing per-burst GeoTIFF `primary` assets and XML `metadata` sidecars, the selected processor, and the processor-required annotation set. The deliverable is a compatibility decision, verified geometry metadata, and either a standard ESA SAFE product for local processing or an ASF HyP3 cloud-processing recommendation. Stop rather than converting when geometry fails the closed checks below.

## 1. ASF Burst Dual-Asset Format vs. Standard ESA SAFE

ASF distributes `SLC-BURST` products as two complementary asset types:

- The `primary` GeoTIFF stores the complex burst samples. Its `ImageWidth` is the observable raster range width.
- The `metadata` XML sidecar carries the annotation fields needed to interpret the burst.

A standard ESA SAFE product is a structured directory manifest with measurement and annotation paths. ISCE2, GAMMA, GMTSAR, and SNAP expect standard SAFE inputs; none reads the raw ASF burst pair directly. `ASFHyP3/burst2safe` is a converter for this boundary, not a processor that makes the raw burst pair interchangeable with SAFE.

## 2. Processor Compatibility Matrix (Verified against Upstream Sources)

| Processor | Raw ASF Burst Input | Upstream Metadata Reader and Compatibility Consequence |
|---|---|---|
| **ISCE2** | Not supported directly. Convert to SAFE first. | ISCE2 reads `swathTiming/samplesPerBurst` from the SAFE produced by `burst2safe`; the 1-pixel `numberOfSamples` mismatch does not change this width field. For ISCE3, pass `--all_anns` when all annotations are required. |
| **GAMMA** | Not supported directly. Convert to SAFE first. | GAMMA reads `imageAnnotation/imageInformation/numberOfSamples`. A 1-pixel range-width mismatch therefore affects processing and can cause a black-stripe range shift or coregistration failure. |
| **GMTSAR** | Not supported directly. Convert to SAFE first. | `make_s1a_tops.c` reads `numberOfSamples`, so the 1-pixel mismatch affects processing. In addition, `create_frame_tops.csh` and `make_s1a_tops` can segfault on the self-closing empty `<sliceList count="0"/>` form. |
| **SNAP** | Not supported directly. Convert to standard SAFE first. | Upstream `burst2safe` compatibility with SNAP is officially untested. Treat conversion success there as advisory only; prefer full standard ESA SAFE metadata for local SNAP processing. |

The source-verification basis is the `ASFHyP3/burst2safe` conversion interface and annotation handling, the ISCE2 and ISCE3 `swathTiming` consumers, the GAMMA `imageAnnotation/imageInformation/numberOfSamples` reader, and GMTSAR `make_s1a_tops.c`, `create_frame_tops.csh`, and `make_s1a_tops` XML parsing. This is a static upstream-source compatibility statement, not a claim that every processor version was executed on this machine.

## 3. Mandatory Pre-flight Geometry Checks and Safe Local Invocation

### 3.1 Three-way Range Width Alignment

For each burst and each swath, verify all three values before conversion or processing:

1. Read the TIFF `ImageWidth` from the `primary` GeoTIFF.
2. Read `imageAnnotation/imageInformation/numberOfSamples` from the matching XML metadata.
3. Read `swathTiming/samplesPerBurst` from the matching swath timing annotation.

Apply these decision rules:

- If `ImageWidth == numberOfSamples == samplesPerBurst`, continue.
- If `numberOfSamples` differs while `samplesPerBurst == ImageWidth`, patch only `numberOfSamples` to the TIFF `ImageWidth`. Write the complete modified XML to a temporary file in the same directory, flush and close it, then atomically replace the metadata file with `os.replace`. Preserve the original permissions and leave other elements unchanged.
- If `samplesPerBurst != ImageWidth`, fail closed. Do not guess a scale factor, crop the raster, or patch one field to conceal disagreement between the image and timing geometry.
- If a required field or swath is missing, fail closed and report the burst, swath, and field name.

### 3.2 GMTSAR XML Normalization

When preparing SAFE metadata for GMTSAR, expand the self-closing empty element `<sliceList count="0"/>` to `<sliceList count="0"></sliceList>`. Apply the same atomic replacement procedure used for geometry corrections, and verify the normalized XML parses before conversion.

### 3.3 Non-destructive `local2safe` Invocation

The upstream `ASFHyP3/burst2safe` `local2safe.main()` has a positional-argument bug. Omitting `--work_dir` can pass `None` into `keep_files`, causing `safe.cleanup()` to unlink local `.tiff` and `.xml` source files. Warn about this data-loss behavior before every local conversion, and never rely on positional arguments.

Mandate explicit keyword invocation in this form:

```python
local2safe(slc_tree, all_anns=True, keep_files=True, work_dir=work_dir)
```

Use a dedicated working directory, retain the source tree, and verify after conversion that the original `.tiff` and `.xml` files still exist. For processor-specific annotation needs, select `all_anns` deliberately; keep `keep_files=True` for the non-destructive local workflow.

## 4. Cloud vs. Local Decision Boundary

When the user wants ready-to-invert interferograms or MintPy time series, route directly to **ASF HyP3 Cloud** using `INSAR_ISCE_BURST` or `INSAR_ISCE_MULTI_BURST` instead of asking the user to maintain a local processor stack. Local `burst2safe` conversion is appropriate only when the user specifically needs standard SAFE input for a local processor and accepts the geometry checks, annotation caveats, and source-preservation requirements above.

## Failure and Stop Criteria

Stop before conversion if range geometry cannot be aligned by the narrow rule above, XML normalization fails, source preservation cannot be guaranteed, or the requested processor requires metadata not present in the conversion result. Report the exact processor, asset, swath, and failed field check; do not silently substitute cloud output or claim SAFE compatibility without evidence.

## Verification Protocol

Record the three range-width values per swath, whether any atomic metadata patch occurred, the normalized `sliceList` form when GMTSAR is targeted, the explicit `local2safe` keyword arguments, and a post-conversion source-file existence check. For cloud routing, state the selected HyP3 recipe and the expected output stage so the user does not mistake burst inputs or SAFE conversion for an inverted time series.
