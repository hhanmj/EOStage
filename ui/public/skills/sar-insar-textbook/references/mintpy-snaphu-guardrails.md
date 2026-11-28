# MintPy & SNAPHU Static Configuration Guardrails and Diagnostic Matrix

Distilled from source-level analysis of MintPy, SNAPHU, ISCE2, LiCSBAS, GMTSAR, StaMPS, SNAP, and Dolphin (`guaaaxy/InSAR-OpenSource`, `CC0-1.0`). Consult this reference whenever configuring or troubleshooting MintPy (`smallbaselineApp`) or 2D phase unwrapping workflows.

## 1. Silent Pitfalls & Configuration Invariants

1. **Underscore Unwrap Error Method Names (`mintpy.unwrapError.method`)**:
   - Upstream MintPy (`cli/ifgram_inversion.py` / `unwrap_error_*`) maps method keys strictly with underscores (`bridging`, `phase_closure`, `bridging+phase_closure`).
   - Passing hyphenated spellings such as `phase-closure` or `bridging+phase-closure` causes `KeyError` / `un-recognized method` at runtime — always normalize hyphens to underscores.
2. **Connected-Component (`conncomp`) Prerequisite & Silent-Skip Trap**:
   - Both `bridging` and `phase_closure` require every interferogram to supply a `_conncomp` connected-component mask layer.
   - If the spatially common connected-component area across the stack drops below `connCompMinArea` (upstream default: `2500` pixels), `phase_closure` may **silently skip** writing the expected camelCase dataset (`unwrapPhase_bridging`, `unwrapPhase_phaseClosure`, `unwrapPhase_bridging_phaseClosure`) into `inputs/ifgramStack.h5`, causing delayed failure later in `invert_network`.
   - Remediation: inspect valid `conncomp` overlap area before `invert_network`; either lower `connCompMinArea` cautiously or fall back to `bridging`.
3. **Inversion Weighting vs. Coherence Mask (`smallbaselineApp.cfg`)**:
   - When variance weighting is enabled (`mintpy.networkInversion.weightFunc = var`, MintPy default), set `mintpy.networkInversion.maskDataset = no` so phase variance down-weights noisy pixels smoothly without hard pixel dropout.
   - Enable `maskDataset = coherence` only for classic unweighted SBAS (`weightFunc = no`).
   - Keep `mintpy.network.keepMinSpanTree = yes` to prevent disconnected sub-networks after coherence/baseline thresholding.
4. **Explicit Step Disabling**:
   - To bypass an optional processing stage in MintPy configs, set its option explicitly to `no` rather than omitting intermediate steps arbitrarily.

## 2. Source-Level Error Diagnosis Priority Table

| Observed Failure Pattern | Root Cause | Recommended Fix |
|---|---|---|
| `Zero interferogram left` | Baseline, temporal, or coherence thresholds pruned all edges in the interferogram network | Relax `tempBaseMax` / `perpBaseMax` / `minCoherence` or verify `keepMinSpanTree = yes` |
| `un-recognized method` / `KeyError` in unwrap error | Hyphenated name (`phase-closure`) or typo in `mintpy.unwrapError.method` | Normalize to underscore spelling (`phase_closure`, `bridging`, `bridging+phase_closure`) |
| Missing `unwrapPhase_phaseClosure` at `invert_network` | Common `conncomp` area `< connCompMinArea` caused silent skip in `correct_unwrap_error` | Inspect common connected-component pixels; reduce `connCompMinArea` or switch to `bridging` |
| `INSAR_UNWRAP_CONNCOMP_MISSING` | Interferogram stack missing aligned `_conncomp` masks for SNAPHU unwrapping error correction | Re-generate/ingest `conncomp` masks for every pair or disable `unwrapError` (`no`) |
| `singular design matrix` | Disconnected temporal sub-networks in SBAS inversion graph | Inspect network connectivity plot; restore bridge pairs or enable `keepMinSpanTree = yes` |
| `Not enough reliable pixels` | Reference selection mask or coherence threshold too strict for noisy scene | Lower `minCoherence` or relax temporal coherence threshold after verifying mask alignment |
| `reference y/x have nan value` | Chosen reference pixel falls on water, shadow, layover, or masked `NoData` border | Relocate `(referenceY, referenceX)` onto high-coherence exposed rock/urban pixels |
| `water mask file has different size` / `NOT all input unwrapped interferograms have the same row/column` | Grid dimension/CRS mismatch across interferograms or auxiliary mask | Resample/snap all interferograms and masks to identical grid bounds and resolution before `load_data` |
| `No data files found for the required dataset` | Glob pattern mismatch or unsupported non-MintPy displacement archive fed into `load_data` | Check path template matching (`*.unw` / `S1-GUNW-*.nc` / `*.geo.unw.tif`) vs pre-inverted products (OPERA DISP-S1 / EGMS) |
| `poly order` error during deramping | Too few unmasked reliable pixels to constrain quadratic/plane ramp polynomial | Lower `mintpy.deramp` order (`linear` instead of `quadratic`) or verify valid mask coverage |
