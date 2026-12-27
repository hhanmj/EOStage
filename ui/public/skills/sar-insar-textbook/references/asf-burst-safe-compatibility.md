# ASF Burst to ESA SAFE Compatibility and Safe Local Invocation

## Trigger, Inputs, and Deliverable

Use this guide when an ASF `SLC-BURST` download must feed a local SAR processor, when generated SAFE metadata disagrees, or when a conversion is expected to preserve the downloaded source files. Inputs are an unpacked ASF burst tree containing per-burst GeoTIFF `primary` assets and XML `metadata` sidecars, the selected processor, and the processor-required annotation set. The deliverable is a compatibility decision, post-conversion geometry verification on the generated `*.SAFE/` directory, and either a verified standard ESA SAFE product for local processing or an ASF HyP3 cloud-processing recommendation. Stop before local processor execution when the generated SAFE fails the closed checks below.

Treat the raw downloaded ASF `.tiff` and `.xml` assets as strictly read-only and immutable. All metadata repairs in this guide target only the generated `*.SAFE/` files, never the raw downloaded sidecars.

## 1. ASF Burst Dual-Asset Format vs. Standard ESA SAFE

ASF distributes `SLC-BURST` products as two complementary asset types:

- The `primary` GeoTIFF stores the complex burst samples. Its `ImageWidth` is the observable raster range width.
- The `metadata` XML sidecar carries the annotation fields needed to interpret the burst.

A standard ESA SAFE product is a structured directory manifest with measurement and annotation paths. ISCE2, GAMMA, GMTSAR, and SNAP expect standard SAFE inputs; none reads the raw ASF burst pair directly. `ASFHyP3/burst2safe` is a converter for this boundary, not a processor that makes the raw burst pair interchangeable with SAFE.

Upstream `Product.create_image_annotation` introduces the 1-pixel `numberOfSamples` mismatch and the self-closing `<sliceList count="0"/>` form during SAFE conversion, inside the generated SAFE's `annotation/*.xml` files. These are generated-SAFE defects, not defects in the raw downloaded ASF `.tiff` or `.xml` assets. Keep the raw assets immutable and repair only the generated SAFE.

## 2. Processor Compatibility Matrix (Verified against Upstream Sources)

| Processor | Raw ASF Burst Input | Upstream Metadata Reader and Compatibility Consequence |
|---|---|---|
| **ISCE2** | Not supported directly. Convert to SAFE first. | ISCE2 reads `swathTiming/samplesPerBurst` from the SAFE produced by `burst2safe`; the 1-pixel `numberOfSamples` mismatch does not change this width field. For ISCE3, pass `--all_anns` when all annotations are required. |
| **GAMMA** | Not supported directly. Convert to SAFE first. | GAMMA reads `imageAnnotation` → `imageInformation` → `numberOfSamples` from the generated SAFE. A 1-pixel range-width mismatch therefore affects processing and can cause a black-stripe range shift or coregistration failure. |
| **GMTSAR** | Not supported directly. Convert to SAFE first. | `make_s1a_tops.c` reads `numberOfSamples` from the generated SAFE, so the 1-pixel mismatch affects processing. In addition, `create_frame_tops.csh` and `make_s1a_tops` can segfault on the self-closing empty `<sliceList count="0"/>` form. |
| **SNAP** | Not supported directly. Convert to standard SAFE first. | Upstream `burst2safe` compatibility with SNAP is officially untested. Treat conversion success there as advisory only; prefer full standard ESA SAFE metadata for local SNAP processing. |

The source-verification basis is the `ASFHyP3/burst2safe` conversion interface, `Product.create_image_annotation`, and annotation handling, the ISCE2 and ISCE3 `swathTiming` consumers, the GAMMA `imageAnnotation` → `imageInformation` → `numberOfSamples` reader, and GMTSAR `make_s1a_tops.c`, `create_frame_tops.csh`, and `make_s1a_tops` XML parsing. This is a static upstream-source compatibility statement, not a claim that every processor version was executed on this machine.

## 3. Mandatory Post-Conversion Pre-flight Checks and Safe Local Invocation

Run this section after `burst2safe` creates the `*.SAFE/` directory and before any local ISCE2, GAMMA, GMTSAR, or SNAP execution. Do not patch the raw downloaded ASF `.tiff` or `.xml` files.

### 3.1 Three-way Range Width Alignment on Generated SAFE

For each generated burst and each swath, verify all three values in the generated `*.SAFE/` directory:

1. Read the TIFF `ImageWidth` from the matching generated SAFE's `measurement/*.tiff` file.
2. Read `imageAnnotation` → `imageInformation` → `numberOfSamples` from the matching generated SAFE's `annotation/*.xml` file.
3. Read `swathTiming/samplesPerBurst` from the matching generated SAFE swath timing annotation.

Apply these decision rules only after conversion:

- If `ImageWidth == numberOfSamples == samplesPerBurst`, continue to local processor execution.
- If `numberOfSamples` differs while `samplesPerBurst == ImageWidth`, patch only `numberOfSamples` to the TIFF `ImageWidth` in the generated SAFE's `annotation/*.xml`. Write the complete modified XML to a temporary file in the same generated annotation directory, flush and close it, then atomically replace that generated XML file with `os.replace`. Preserve the original permissions and leave other elements unchanged.
- If `samplesPerBurst != ImageWidth`, fail closed before local processor execution. Do not guess a scale factor, crop the raster, or patch one field to conceal disagreement between the image and timing geometry.
- If a required field or swath is missing from the generated SAFE, fail closed before local processor execution and report the burst, swath, and field name.

### 3.2 GMTSAR XML Normalization on Generated SAFE

After conversion and before GMTSAR execution, expand the self-closing empty element `<sliceList count="0"/>` to an explicit start tag `<sliceList count="0">` followed by its matching end tag in the generated SAFE's `annotation/*.xml`. Apply the same atomic replacement procedure used for geometry corrections, verify the normalized generated XML parses, and leave the raw downloaded XML untouched.

### 3.3 Non-destructive `local2safe` Invocation

The upstream `ASFHyP3/burst2safe` `local2safe.main()` has a positional-argument bug. Omitting `--work_dir` can pass `None` into `keep_files`, causing `safe.cleanup()` to unlink local `.tiff` and `.xml` source files. Warn about this data-loss behavior before every local conversion, and never rely on positional arguments.

The CLI has a separate argument-binding bug: the `--work_dir` argument is misbound so `args.work_dir` goes to `keep_files` instead of `work_dir`, and the CLI therefore ignores the supplied `--work_dir` value. Do not treat a CLI `--work_dir` argument as protection for the raw source tree; use the explicit programmatic keyword invocation below instead.

Mandate explicit keyword invocation in this form:

```python
local2safe(slc_tree, all_anns=True, keep_files=True, work_dir=work_dir)
```

Here `slc_tree` is the nested dictionary shape `{slc_name: {swath: {pol: {burst_index: {"DATA": tiff_path, "METADATA": xml_path}}}}}`. Use a dedicated working directory, retain the source tree, and verify after conversion that the original raw downloaded `.tiff` and `.xml` files still exist. For processor-specific annotation needs, select `all_anns` deliberately; keep `keep_files=True` for the non-destructive local workflow. Run the generated-SAFE checks in Sections 3.1 and 3.2 after this invocation and before local processor execution.

## 4. Cloud vs. Local Decision Boundary

When the user wants ready-to-invert interferograms or MintPy time series, route directly to **ASF HyP3 Cloud** using `INSAR_ISCE_BURST` or `INSAR_ISCE_MULTI_BURST` instead of asking the user to maintain a local processor stack. Local `burst2safe` conversion is appropriate only when the user specifically needs standard SAFE input for a local processor and accepts the post-conversion geometry checks, annotation caveats, and source-preservation requirements above.

## Failure and Stop Criteria

Stop before conversion if source preservation cannot be guaranteed. After conversion, stop before local processor execution if generated-SAFE range geometry cannot be aligned by the narrow rule above, generated XML normalization fails, or the requested processor requires metadata not present in the conversion result. Report the exact processor, generated SAFE asset, swath, and failed field check; do not mutate the raw downloaded assets, silently substitute cloud output, or claim SAFE compatibility without evidence.

## Verification Protocol

Record the three generated-SAFE range-width values per swath, whether any atomic patch to a generated SAFE's `annotation/*.xml` occurred, the normalized generated-SAFE `sliceList` form when GMTSAR is targeted, the explicit `local2safe` keyword arguments and nested `slc_tree` shape, and a post-conversion source-file existence check proving the raw downloaded `.tiff` and `.xml` assets remained immutable. For cloud routing, state the selected HyP3 recipe and the expected output stage so the user does not mistake burst inputs or SAFE conversion for an inverted time series.
