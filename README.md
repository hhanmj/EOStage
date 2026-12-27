<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/eostage-logo-dark.svg" />
  <img src="docs/assets/eostage-logo-light.svg" alt="EOStage" width="280" />
</picture>

<p>
  <strong>Earth observation data, all on one map.</strong><br />
  A native desktop workbench built with Rust + Tauri: global satellites in one view, AOI-clipped downloads that resume cleanly, and GeoAgent working right beside you. Free and open source.
</p>

<p>
  <strong>English</strong> · <a href="README.zh-CN.md">简体中文</a>
</p>

<p>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0--or--later-blue.svg" alt="License: GPL-3.0-or-later" height="20" /></a>
  <a href="#quick-start"><img src="https://img.shields.io/badge/Platforms-macOS%20Apple%20Silicon%20%7C%20Windows%20x64-2563eb.svg" alt="Platforms: macOS Apple Silicon | Windows x64" height="20" /></a>
  <a href="#build-from-source"><img src="https://img.shields.io/badge/Built%20with-Rust%20%2B%20Tauri%202-0f766e.svg" alt="Built with Rust + Tauri 2" height="20" /></a>
  <a href="#why-eostage"><img src="https://img.shields.io/badge/UI-zh--CN%20%7C%20en%20%7C%20ja-475569.svg" alt="UI Languages: zh-CN | en | ja" height="20" /></a>
  <img src="https://img.shields.io/badge/Status-beta-orange.svg" alt="Status: beta" height="20" />
</p>

<p>
  <a href="https://eostage.org"><b>Website</b></a> ·
  <a href="https://github.com/hhanmj/EOStage/releases"><b>Releases</b></a> ·
  <a href="https://earth.eostage.org"><b>3D Earth Atlas</b></a> ·
  <a href="#features">Features</a> ·
  <a href="#data-sources">Data Sources</a> ·
  <a href="#roadmap">Roadmap</a> ·
  <a href="#build-from-source">Build from Source</a> ·
  <a href="#citation">Citation</a>
</p>

</div>

<p align="center">
  <a href="docs/assets/workbench.webp">
    <img src="docs/assets/workbench.webp" alt="EOStage unified map workbench showing AOI selection, Sentinel-1 SLC Burst footprints, parameter filters, and synchronized candidate results" width="100%" />
  </a>
</p>
<p align="center">
  <em>EOStage map workbench: AOI selection, Sentinel-1 SLC Burst footprints, sensor filters, and synchronized results.</em>
</p>

> [!NOTE]
> EOStage is in **beta** and evolving quickly. If you hit a bug or want to suggest a dataset, please [open an issue](https://github.com/hhanmj/EOStage/issues).

## Why EOStage

**🗺️ One map instead of a dozen portals.**  
SAR, optical, elevation, 60 years of historical imagery, and Google Earth Engine catalogs live in one workspace. Filters adapt automatically to each dataset, and every search freezes its own AOI and results so new queries never overwrite earlier batches.

**✂️ Download only what you need — and keep it on disk.**  
Choose between native archives, expanded assets, or AOI-clipped subsets before transferring gigabytes. Interrupted downloads resume cleanly with integrity checks before promotion. Zero telemetry by default, and all accounts and API keys stay strictly on your machine.

**✨ Talk to your map with GeoAgent.**  
Skip complex menus when you want: describe your region and goal in plain language, and GeoAgent searches datasets, orchestrates skills and tools, runs local spatial analysis, and highlights results directly on the map.

## Features

### Map, AOI & Historical Imagery

- Define an AOI by administrative region lookup, interactive drawing, or local vector import (with multi-feature selection).
- Browse **Esri Wayback historical imagery timelines** alongside **USGS Declassified KeyHole (CORONA / KH-7 / KH-9)** archives in one map view.
- Freeze each completed search batch with its AOI, parameters, and candidates so previous work never shifts underneath you.

### AOI Clipping & Offline PMTiles

- Choose explicitly per task: **Native Archive** (`.zip` / `.tar`), **Expanded Asset Sets** (individual bands and metadata), or **Remote Spatial Subsets**.
- Clip **NISAR** scenes by AOI, frequency, and polarization, or clip optical imagery and global satellite tiles to your AOI polygon, reproject (such as CGCS2000 or auto UTM), and export **GeoTIFF** or streaming single-file offline **PMTiles** (up to 2M tiles with resume support) for instant map preview.

<p align="center">
  <a href="docs/assets/nisar-subset.webp">
    <img src="docs/assets/nisar-subset.webp" alt="NISAR AOI subset configuration showing frequency, polarization, and pre-download size estimates" width="880" />
  </a>
</p>
<p align="center">
  <em>NISAR spatial subsetting: pick AOI bounds, frequency, and polarization with pre-transfer size estimates.</em>
</p>

<p align="center">
  <a href="docs/assets/optical-subset.webp">
    <img src="docs/assets/optical-subset.webp" alt="Optical AOI clipping controls showing band selection, output CRS grid, and per-scene coverage preview" width="880" />
  </a>
</p>
<p align="center">
  <em>Optical AOI clipping: choose target bands, output CRS/grid, and check per-scene coverage before downloading.</em>
</p>

### Resumable Transfers & Companion Data

- Track isolated tasks through a six-state lifecycle (`Queued`, `Running`, `Paused`, `Completed`, `Failed`, `Cancelled`) with pause, resume, retry, cancel, and atomic verified promotion to disk.
- Switch across Sentinel-1, DEMs, USGS earthquakes, GNSS stations, and optical imagery on the same AOI, bundling companion `POEORB` orbits, reference DEMs, and GACOS delays alongside primary data.

<p align="center">
  <a href="docs/assets/download-drawer.webp">
    <img src="docs/assets/download-drawer.webp" alt="Live download drawer alongside the map workbench for monitoring, pausing, and resuming transfer tasks" width="880" />
  </a>
</p>
<p align="center">
  <em>Live download drawer docked beside the map for progress tracking, pause/resume, and file verification.</em>
</p>

### DEM Datum Conversion

- Discover Copernicus DEM (GLO-30 / GLO-90), NASADEM, SRTM, ALOS World 3D, FABDEM, and ASTER GDEM in one place.
- Convert orthometric heights (`EGM96` / `EGM2008`) to WGS84 ellipsoidal heights when an audited native GDAL/PROJ runtime and vertical grids are staged locally.

### GeoAgent & Extension Hub

- Work in natural language directly beside the map (or use `#aoi`, `@dataset`, and `/skill` shortcuts) to find scenes, run local spatial analysis, and project vector results onto the canvas.
- Extension Hub keeps local programs clearly separated from prompts and external services:

| Entity | Role in EOStage | Requirements & Boundaries |
| --- | --- | --- |
| **Skill** | Structured workflows, domain rules, and helper scripts | Provides rules and scripts; does not bundle external DL frameworks |
| **Connector (MCP)** | External Model Context Protocol tool servers | Requires configured server endpoint/command and explicit opt-in |
| **Plugin** | Installable `.zip` bundles adding skills or connectors | Isolated per package with instant enable/disable and removal |
| **Runtime Component** | Shared native GDAL/PROJ `runtime/gis` and vertical datum grids | Manifest/SHA-256 verified locally; fails closed when absent |

<p align="center">
  <a href="docs/assets/extensions.webp">
    <img src="docs/assets/extensions.webp" alt="Plugins and Skills manager showing geoscience skill packages, plugins, and MCP connectors" width="880" />
  </a>
</p>
<p align="center">
  <em>Extension Hub: manage geoscience skill packages, `.zip` plugins, MCP connectors, and local runtimes in one view.</em>
</p>

### Private by Default

- **Zero telemetry:** No install IDs, device fingerprints, startup pings, or background usage tracking.
- **Local-only credentials:** Provider accounts and API tokens stay on your computer (`Windows Credential Manager` with SHA-256 chunk manifests on Windows; `0600` private vault on macOS) and never pass through EOStage servers.
- **Direct traffic:** Requests go only to your chosen data providers, GEE endpoints, or your own configured LLM API.

## Data Sources

EOStage integrates **60+ Earth observation datasets** across SAR, optical, elevation, thematic, geodesy, atmosphere, and GEE catalogs — many available with no account required.

| Family | Representative Datasets | Delivery & Access | Credentials |
| --- | --- | --- | --- |
| **SAR** | Sentinel-1 (Standard & SLC Burst), NISAR (L/S), ALOS-2, ALOS PALSAR, OPERA DISP-S1/CSLC, COMET-LiCSAR, ERS, JERS-1, RADARSAT-1, SEASAT | Native archives, single-burst SLC, HTTP Range AOI subsets (client-derived HDF5 for supported NISAR levels), standard InSAR products | Earthdata / ASF or Bhoonidhi (NISAR S-band); COMET-LiCSAR open |
| **Optical** | Sentinel-2 (L2A / L1C), Landsat 4–9 C2-L2, HLS (L30 / S30), Sentinel-3, EMIT, ECOSTRESS | Native archives (`.zip` / `.tar`), expanded COG asset sets, AOI-clipped per-scene/mosaic outputs | MPC open for supported Landsat/S2/HLS; CDSE / USGS M2M / Earthdata as needed |
| **DEM & Elevation** | Copernicus GLO-30 / GLO-90, NASADEM, ALOS World 3D, SRTM GL1/GL3, FABDEM, ASTER GDEM v3, GEM-15, NISAR Ref DEM | Direct tiles, AOI subsets, optional EGM96/EGM2008 to WGS84 conversion | Copernicus AWS keyless; OpenTopography key or Earthdata where required |
| **Thematic & Historical** | USGS KeyHole (CORONA / KH-7 / KH-9), Esri Wayback, ESA WorldCover, JRC Global Surface Water, WHU CLCD, ALOS Mosaic, MODIS NDVI, Overture Maps | Historical archives, online AOI clips, cloud-native mosaics, web tiles | Mostly open / keyless public endpoints |
| **Orbits, Geodesy & Atmosphere** | Sentinel-1 POEORB/RESORB, NISAR OE, Copernicus POD, GACOS, ERA5, IGS/CODE IONEX, NGL GNSS, USGS Earthquakes | Matched ephemeris, atmospheric delay requests, event & GNSS catalogs | POD/CDSE, Earthdata, CDS, or GACOS portal per provider |
| **Google Earth Engine** | S2 SR, S1 GRD, Landsat 8/9, Dynamic World, WorldCover, GSW, ERA5-Land, Sentinel-5P, DEMs | Public catalog browsing, cloud preflight, AOI GeoTIFF export | Public catalog browsable; cloud compute & export require your GEE account |

- **NISAR L-band vs. S-band:** L-band supports **9** product levels (`RSLC`, `GSLC`, `GCOV`, `GUNW`, `GOFF`, `RIFG`, `RUNW`, `ROFF`, `SME2`); S-band supports **8** (excludes `SME2`). `SME2` is full-product only; client-side subsets write client-derived HDF5 files, and S-band preserves slant-range coordinates.
- **Sentinel-1 Orbits:** Requests **`POEORB`** precise orbits by default; **`RESORB`** rapid orbits require explicit selection and never silently fall back.

## Roadmap

- [x] **Unified map & AOI workbench:** administrative lookup, drawing, vector import, and frozen search batches
- [x] **60+ Earth observation datasets:** Sentinel-1, NISAR, Landsat, Sentinel-2, multi-source DEMs, precise orbits, earthquakes, and GNSS
- [x] **60-year historical imagery:** Esri Wayback timeline and USGS KeyHole (CORONA / KH-7 / KH-9) declassified archives
- [x] **AOI clipping & offline export:** NISAR remote HTTP Range subsets across all 16/16 L-band & S-band product types (`RSLC`, `GSLC`, `GCOV`, `GUNW`, `GOFF`, `RIFG`, `RUNW`, `ROFF`) preserving canonical `_SUBSET.h5` naming and standard HDF5/metadata layouts (verified with `isce3`, `GMTSAR`, `GDAL`, `MintPy` L-band `GUNW`, and `GAMMA` within each tool's NISAR support boundaries), optical/tile polygon clipping, GeoTIFF and streaming offline PMTiles (up to 2M tiles)
- [x] **Resumable download engine:** concurrent tasks, pause/resume, integrity verification, unified NISAR taxonomy, and companion orbit/DEM coordination
- [x] **DEM datum conversion:** EGM96 / EGM2008 to WGS84 ellipsoidal height via optional staged native GDAL/PROJ runtime
- [x] **GeoAgent & extensions:** plain-language search, controlled web search/fetch with SSRF protection (pre-DNS IP pinning on direct and user-supplied URLs) and `SourceLedger` citations, and local spatial analysis on the map, plus skills, MCP connectors, and `.zip` plugins
- [x] **Privacy & localization:** zero telemetry, local-only credentials, Simplified Chinese / English / Japanese UI (Windows & macOS)
- [ ] **InSAR processing & deformation viewer:** cloud ASF HyP3 on-demand interferometry and local MintPy velocity / point time-series map overlay *(in progress)*
- [ ] **3D Earth & satellite orbit situational stage:** live orbit tracks, solar terminator, and historical footprint timeline *(in progress; 2D/3D basemap toggle with free terrain, smooth decoupled 3D zoom, and free bearing shipped)*
- [x] **In-app auto-updates** with SHA-256 checksum verification of downloaded packages
- [x] **New data sources:** OPERA RTC-S1, MPC S1 RTC, GEM Active Faults, and Bhoonidhi
- [ ] **Remaining next-generation data sources:** SWOT, ICESat-2 / GEDI, UAVSAR, and ALOS-4 / ESA Biomass
- [ ] **Local asset library & reproducible bundles:** AOI-based local inventory with STAC / RO-Crate provenance export
- [ ] **Linux desktop support** and prebuilt packages

## Quick Start

| Platform | Architecture | Releases |
| --- | --- | --- |
| **Windows 10 / 11** | `x86_64` (x64) | [GitHub Releases](https://github.com/hhanmj/EOStage/releases) |
| **macOS** | Apple Silicon (`arm64`) | [GitHub Releases](https://github.com/hhanmj/EOStage/releases) |

> If no prebuilt binary is posted for the latest commit, follow [Build from Source](#build-from-source) below.

1. Open **Settings → Accounts** to add credentials you need (Earthdata/ASF, Copernicus CDSE, USGS M2M, OpenTopography, or GEE); keyless sources work immediately.
2. Pick a dataset in the **Data Source Catalog** and bind an **AOI** (region lookup, drawing, or vector file).
3. Run **Search** to inspect footprints, orbit direction, and available delivery modes.
4. Choose **Native Archive**, **Expanded Asset Set**, or **Remote Spatial Subset** and track progress in the **Download Drawer**.

## Build from Source

### Prerequisites

- **Rust toolchain** (Cargo, `rustfmt`, `clippy`)
- **Node.js** (tested with `24.14.1` and `npm`)
- **CMake** and platform C/C++ build tools:
  - **macOS:** Xcode Command Line Tools (`xcode-select --install`) and Homebrew `cmake`
  - **Windows:** Visual Studio Build Tools (MSVC + Windows SDK) and CMake

### Build & Launch

```bash
git clone https://github.com/hhanmj/EOStage.git
cd EOStage
cd ui && npm ci && npm run build:tauri && cd ..
```

**macOS (zsh / bash):**

```bash
. scripts/initialize_macos_native_build.sh
npm --prefix ui run tauri:dev
```

**Windows (PowerShell):**

```powershell
. .\scripts\initialize_windows_native_build.ps1
npm --prefix ui run tauri:dev
```

> **Native GIS & packaging:** DEM datum conversion and raster clipping use the native `insar-gis` GDAL/PROJ runtime (`runtime/gis`) and vertical grids (`runtime/vertical-grids`), and fail closed when absent rather than falling back to external Python. `src-tauri/tauri.conf.json` keeps `bundle.active: false` by default; see [Getting Started](docs/getting-started.md) and [Release & Packaging](docs/release.md) for staging and verification gates.

## Documentation

| Topic | Document |
| --- | --- |
| Full documentation index | [docs/README.md](docs/README.md) |
| Getting started guide | [docs/getting-started.md](docs/getting-started.md) |
| Sentinel-1 & ASF downloads | [docs/asf-download.md](docs/asf-download.md) |
| Sentinel-1 SLC-BURST workflow | [docs/sar-burst.md](docs/sar-burst.md) |
| DEM download & datum conversion | [docs/dem.md](docs/dem.md) & [docs/dem-sources.md](docs/dem-sources.md) |
| Architecture & repository map | [docs/architecture/repository-map.md](docs/architecture/repository-map.md) |
| Release & packaging guide | [docs/release.md](docs/release.md) |

## Citation

If you use EOStage in your research, please cite [CITATION.cff](CITATION.cff):

```bibtex
@software{han2026eostage,
  author  = {Han, Mengjia},
  title   = {EOStage},
  version = {0.1.4},
  year    = {2026},
  url     = {https://github.com/hhanmj/EOStage},
  license = {GPL-3.0-or-later}
}
```

## Contributing, Contributors & License

We warmly welcome [bug reports](https://github.com/hhanmj/EOStage/issues/new?template=bug_report.yml), [feature ideas](https://github.com/hhanmj/EOStage/issues/new?template=feature_request.yml), [new data source proposals](https://github.com/hhanmj/EOStage/issues/new?template=research_proposal.yml), and pull requests!

- **How to Contribute:** Read [CONTRIBUTING.md](CONTRIBUTING.md) ([简体中文](CONTRIBUTING.zh-CN.md)) before opening a PR. External contributions follow DCO 1.1 (`Signed-off-by`).
- **Contributor Recognition:** Well-structured, practical PRs merged into `main` preserve Git author attribution, featuring eligible contributors in [GitHub Contributors](https://github.com/hhanmj/EOStage/graphs/contributors) and on the wall below.

<a href="https://github.com/hhanmj/EOStage/graphs/contributors">
  <img src="https://contrib.rocks/image?repo=hhanmj/EOStage" alt="EOStage Contributors" />
</a>

- **License:** Free software under **GPL-3.0-or-later** — see [LICENSE](LICENSE) and [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
