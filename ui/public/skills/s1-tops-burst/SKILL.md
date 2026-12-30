---
name: s1-tops-burst
description: "Searches, filters, and extracts single Sentinel-1 IW/EW TOPS bursts by relative orbit (Path), subswath (IW1/IW2/IW3), burst ID, and polarization for rapid interferometric stack assembly."
license: MIT
metadata:
  author: EOStage
---

# Sentinel-1 TOPS Burst-Level Search & Extraction

## Purpose

Standard Sentinel-1 SLC frames span $250\text{ km} \times 170\text{ km}$ (~4.5 GB compressed), while a single TOPS burst covers ~$85\text{ km} \times 20\text{ km}$. Burst-level retrieval ensures consistent burst synchronization across multi-temporal stacks and reduces bandwidth by $> 85\%$.

## Workflow

1. Specify working AOI, date window, flight direction (`ASCENDING` / `DESCENDING`), and relative orbit (`Path`).
2. Group candidate bursts by `(relative_orbit, subswath, burst_index)` to verify multi-epoch temporal completeness before queueing downloads.

## Known Limitations

- Enhanced Spectral Diversity (ESD) azimuth coregistration requires at least two contiguous bursts with overlap; single-burst stacks rely solely on geometric orbit coregistration and can retain residual azimuth phase ramps.
- Burst boundaries and subswath seamlines can cut directly across a target landslide or fault, requiring adjacent bursts or multi-subswath merging.
- Mixing different relative orbits (Paths), look directions, or polarizations breaks coherent TOPS burst interferometry.

## Boundaries

- **Auth prerequisites**: Searching and downloading bursts requires Copernicus CDSE or ASF Earthdata credentials; extracting bursts from already local SLC products needs none.
- **Out of scope**: Do not use for non-Sentinel-1 missions, for full-scene GRD downloads, or for building interferograms without TOPS burst processing.
