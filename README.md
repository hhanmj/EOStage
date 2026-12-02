<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/eostage-logo-dark.svg" />
  <img src="docs/assets/eostage-logo-light.svg" alt="EOStage" width="320" />
</picture>

<p>
  <strong>A cross-platform desktop workbench for discovering, inspecting, and delivering multi-source Earth observation data.</strong><br />
  Bring global open Earth observation data into one map workspace—enabling multi-source search, AOI subsetting, recoverable downloads, and GeoAgent-driven geospatial workflows.
</p>

<p>
  <strong>English</strong> · <a href="README.zh-CN.md">简体中文</a>
</p>

<p>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0--or--later-blue.svg" alt="License: GPL-3.0-or-later" height="20" /></a>
  <a href="#installation--quick-start"><img src="https://img.shields.io/badge/Platforms-Windows%20x64%20%7C%20macOS%20Apple%20Silicon-2563eb.svg" alt="Platforms: Windows x64 | macOS Apple Silicon" height="20" /></a>
  <a href="#build-from-source"><img src="https://img.shields.io/badge/Stack-Rust%20%26%20Tauri%202-0f766e.svg" alt="Stack: Rust & Tauri 2" height="20" /></a>
  <a href="#introduction"><img src="https://img.shields.io/badge/UI-zh--CN%20%7C%20en%20%7C%20ja-475569.svg" alt="UI Languages: zh-CN | en | ja" height="20" /></a>
</p>

<p>
  <a href="#installation--quick-start">Quick Start</a> ·
  <a href="#data-sources--delivery-modes">Data Sources</a> ·
  <a href="#build-from-source">Build from Source</a> ·
  <a href="#documentation">Documentation</a> ·
  <a href="https://github.com/hhanmj/EOStage/releases">Releases</a> ·
  <a href="https://earth.eostage.org">3D Earth Atlas</a> ·
  <a href="#citation">Citation</a>
</p>

</div>

---

<p align="center">
  <a href="docs/assets/workbench.webp">
    <img src="docs/assets/workbench.webp" alt="EOStage unified map workbench showing AOI selection, Sentinel-1 SLC Burst footprints, parameter filters, and synchronized candidate results" width="960" />
  </a>
</p>
<p align="center">
  <em>EOStage map workbench: AOI selection, Sentinel-1 SLC Burst footprints, sensor parameter filters, and synchronized candidate list. (Screenshots show the default Simplified Chinese interface; the desktop UI supports <code>zh-CN</code>, <code>en</code>, and <code>ja</code>.)</em>
</p>

## Introduction

**EOStage** is an open-source Rust and Tauri desktop workbench for discovering, inspecting, obtaining, and organizing multi-source Earth observation data across macOS and Windows. It is built for students and researchers learning InSAR and remote-sensing data preparation, practitioners managing repeated multi-provider searches and large transfers, and teams preparing reproducible inputs for downstream scientific pipelines.

Centered on your area of interest (AOI), EOStage builds a complete loop from data discovery to verified local outputs—covering footprint and acquisition-geometry inspection, companion orbit/DEM matching, spatial subsetting, vertical datum conversion, and disk verification, with GeoAgent directly executing search, planning, and tool orchestration.

## Statement of Need

Earth observation workflows often begin with fragmented searches across disparate agency portals, followed by manual checks of scene footprints, orbital timing, product identity, delivery formats, and auxiliary dependencies such as digital elevation models and precise ephemerides. When transfers span dozens of gigabytes or multiple sensor families, interrupted downloads, inconsistent directory layouts, and unverified partial files introduce avoidable bookkeeping and reproducibility errors.

EOStage consolidates these preparation steps into a single persistent desktop workspace. Instead of switching between web portals and ad-hoc scripts, researchers inspect coverage on one map, choose explicitly between full archives, expanded assets, or spatial subsets, coordinate companion products alongside primary imagery, and track recoverable tasks backed by durable local state.

## Key Capabilities

### 1. Unified Map, AOI Workbench & Historical Imagery

- Define an AOI by administrative region lookup, interactive map drawing, or importing local vector boundaries (including multi-feature selection).
- Explore **Esri Wayback historical imagery timelines** alongside **USGS Declassified KeyHole (CORONA / KH-7 / KH-9)** archives in one map workspace to trace land-surface evolution from the 1960s through recent multi-year releases.
- Switch across SAR, optical, DEM, thematic, atmospheric, and Google Earth Engine (GEE) catalog workflows in one capability-driven interface where filters adapt automatically and each completed search freezes its AOI, parameters, and candidate snapshot.

### 2. Multi-Source Discovery, AOI Clipping & Offline PMTiles

- Distinguish explicitly between **Native Archive** downloads (`.zip` / `.tar`), **Expanded Asset Sets** (per-band or metadata cloud-native assets), and **Remote Spatial Subsets** (AOI-clipped products).
- Configure NISAR AOI subsets by frequency and polarization, or clip optical imagery and global satellite tiles precisely to your AOI polygon boundary, reproject to CRS options such as CGCS2000 or auto UTM, and export to **GeoTIFF** or self-contained offline **PMTiles** for instant local map preview.

<p align="center">
  <a href="docs/assets/nisar-subset.webp">
    <img src="docs/assets/nisar-subset.webp" alt="NISAR AOI subset configuration showing frequency, polarization, and pre-download size estimates" width="880" />
  </a>
</p>
<p align="center">
  <em>NISAR spatial subset configuration: selecting AOI bounds, frequency, and polarization with pre-download output size estimates (displayed sizes are pre-transfer estimates, not measured post-transfer savings).</em>
</p>

<p align="center">
  <a href="docs/assets/optical-subset.webp">
    <img src="docs/assets/optical-subset.webp" alt="Optical AOI clipping controls showing band selection, output CRS grid, and per-scene coverage preview" width="880" />
  </a>
</p>
<p align="center">
  <em>Optical AOI clipping controls: configuring band selection, output CRS/grid, and per-scene coverage inspection prior to task creation.</em>
</p>

### 3. Recoverable Transfer Engine & Multi-Source Hazard Coordination

- Manage concurrent downloads across isolated tasks bound to explicit output directories, with pause, resume, retry, cancel, and deletion controls via the Download Center or the slide-out map drawer.
- Switch seamlessly in one AOI across **Sentinel-1 SAR**, **30m DEMs**, **USGS Earthquake catalogs**, **GNSS stations**, and optical scenes, while bundling companion Sentinel-1 orbits (`POEORB`), reference DEMs, and GACOS atmospheric delays.

<p align="center">
  <a href="docs/assets/download-drawer.webp">
    <img src="docs/assets/download-drawer.webp" alt="Live download drawer alongside the map workbench for monitoring, pausing, and resuming transfer tasks" width="880" />
  </a>
</p>
<p align="center">
  <em>Live download drawer docked beside the map workbench for monitoring progress, pausing, resuming, and reviewing task status.</em>
</p>

### 4. DEM Datum Conversion & Analysis-Ready Preparation

- Discover and prepare global elevation datasets including Copernicus DEM (GLO-30 / GLO-90), NASADEM, SRTM, ALOS World 3D, FABDEM, and ASTER GDEM.
- Convert orthometric heights (EGM96 / EGM2008) to WGS84 ellipsoidal heights and format structured outputs when a reviewed native GDAL/PROJ runtime and vertical grids are staged.

### 5. GeoAgent Autonomous Workflows, Local Spatial Analysis & Extension Hub

- Pair natural-language execution directly with the live map workbench: describe your goal in plain language (for example, *"Search all SAR and optical scenes over Hubei from the past three months"*), and GeoAgent autonomously selects tools, invokes matching skills, runs local raster-to-vector analysis, and pushes highlighted vector results onto the map; `#aoi`, `@dataset`, and `/skill` remain available as optional explicit shortcuts for fixed workflows.
- Browse and manage modular **geoscience/GIS skill packages & orchestration workflows**, alongside MCP connectors, installable plugin bundles (`.zip`), and local runtime components.

<p align="center">
  <a href="docs/assets/extensions.webp">
    <img src="docs/assets/extensions.webp" alt="Plugins and Skills manager showing geoscience skill packages, plugins, and MCP connectors" width="880" />
  </a>
</p>
<p align="center">
  <em>Plugins &amp; Skills manager displaying unified extension suites, bundled geoscience skill packages, MCP connectors, and local runtimes.</em>
</p>

### 6. Privacy & Scientific Integrity

- Zero usage telemetry by default; user credentials remain on the local machine and are never uploaded to EOStage servers.
- Strict separation between scientific identities, coordinate datums, orbit precision tiers, preview estimates, and verified files promoted on disk.

## Data Sources & Delivery Modes

The catalog registry declares **68 registered dataset entries** grouped into **67 static catalog entries** (Sentinel-2 L2A and L1C share one family card): **53 standard/auxiliary entries** and **14 Google Earth Engine (GEE) catalog entries**. Entries can overlap across providers, and runtime availability depends on provider status and user configuration.

- **Account-free discovery (`40` tagged entries):** Covers keyless open endpoints as well as the 14 GEE public catalog entries and EnMAP. Note that EnMAP is currently a catalog search entry, and GEE cloud computation or export requires your own GEE account.
- **Online AOI subsetting (`30` registered / `29` catalog entries flagged):** Availability varies by product level, band, and upstream service rather than applying uniformly to every asset.
- **NISAR L-band vs. S-band:** L-band supports **9** product levels (`RSLC`, `GSLC`, `GCOV`, `GUNW`, `GOFF`, `RIFG`, `RUNW`, `ROFF`, `SME2`); S-band supports **8** (excludes `SME2`). `SME2` supports full-product download only (no AOI subsetting). Client-side AOI subsets produce client-derived HDF5 files rather than official NASA/ASF archives, and S-band preserves source slant-range coordinates without empirical offset shifting.
- **Sentinel-1 orbits:** Requests **`POEORB`** precise orbits by default; **`RESORB`** rapid orbits require explicit user selection and are stored separately without silent fallback.

| Family | Representative Datasets | Delivery & Access Modes | Credentials / Notes |
| --- | --- | --- | --- |
| **SAR** | Sentinel-1 (Standard & SLC Burst), NISAR (L/S), ALOS-2, ALOS PALSAR, OPERA DISP-S1/CSLC, COMET-LiCSAR, ERS, JERS-1, RADARSAT-1, SEASAT | Native archives, single-burst SLC, HTTP Range AOI subsets (client-derived HDF5 for supported NISAR levels), standard InSAR products | Earthdata / ASF or Bhoonidhi (NISAR S-band); COMET-LiCSAR open |
| **Optical & Hyperspectral** | Sentinel-2 (L2A / L1C), Landsat 4–9 C2-L2, HLS (L30 / S30), Sentinel-3, EMIT, ECOSTRESS, EnMAP | Native archives (`.zip`/`.tar`), expanded COG asset sets, AOI-clipped per-scene/mosaic outputs | MPC open for supported Landsat/S2/HLS; CDSE / USGS M2M / Earthdata as needed; EnMAP search-only |
| **DEM & Elevation** | Copernicus GLO-30 / GLO-90, NASADEM, ALOS World 3D, SRTM GL1/GL3, FABDEM, ASTER GDEM v3, NISAR Ref DEM | Direct tiles, AOI subsets, optional EGM96/EGM2008 to WGS84 ellipsoidal conversion | Copernicus AWS keyless; OpenTopography key or Earthdata where required |
| **Thematic & Basemaps** | ESA WorldCover, JRC Global Surface Water, WHU CLCD, ALOS PALSAR Mosaic, MODIS NDVI, Overture Maps, Esri Wayback / XYZ tiles | Online AOI clips, cloud-native mosaics, web basemap tiles | Mostly open / keyless public endpoints |
| **Orbits, Geodesy & Atmosphere** | Sentinel-1 POEORB/RESORB, NISAR OE, Copernicus POD, GACOS, ERA5, IGS/CODE IONEX, NGL GNSS, USGS Earthquakes | Matched ephemeris files, atmospheric delay requests, catalog/time-series files | POD/CDSE, Earthdata, CDS, or GACOS portal per provider |
| **Google Earth Engine Catalog** | S2 SR, S1 GRD, Landsat 8/9, Dynamic World, WorldCover, GSW, ERA5-Land, Sentinel-5P, DEMs | Public catalog browsing, cloud preflight/computation, AOI GeoTIFF export | Public catalog browsable; cloud compute & export require your own GEE account |

## GeoAgent & Extension Hub

EOStage separates map-assisted agent workflows from its four extension primitives so users always know what runs locally versus externally:

| Entity | Role in EOStage | Requirements & Boundaries |
| --- | --- | --- |
| **Skill** | Structured procedures, domain rules, and helper scripts (bundled packages & core orchestration workflows) | Skill packages provide guidance and scripts; they do not bundle external deep-learning frameworks or GPU runtimes |
| **Connector (MCP)** | External Model Context Protocol tool servers managed in the Extensions hub | Requires configured server command/endpoint and explicit user enablement |
| **Plugin** | Installable extension bundles (`.zip`) adding domain skills, recipes, or connectors | Managed with package-level isolation and enable/disable controls |
| **Runtime Component** | Shared host engines (native GDAL/PROJ `runtime/gis`, vertical datum grids) | Staged locally with manifest/hash verification; GIS capabilities fail closed when absent |

GeoAgent interactions require user-configured LLM credentials/endpoints and network connectivity when invoking external models.

## Privacy & Scientific Integrity

- **No default telemetry:** EOStage includes no installation ID, device fingerprint, startup ping, or background usage analytics.
- **Local-only credentials:** Provider accounts and API tokens stay on your machine and are never transmitted to EOStage servers. On Windows, secrets are stored in **Windows Credential Manager** (with transparent chunking and SHA-256 manifest verification for long credentials such as GEE service-account JSON). On macOS, credentials are persisted in a user-private (`0600`) local JSON vault.
- **Direct external traffic:** Network requests go only to your selected Earth observation providers, optional GEE endpoints, tile/extension mirrors, or user-configured LLM APIs.
- **Six-state task lifecycle & safe promotion:** Tasks explicitly track `Queued`, `Running`, `Paused`, `Completed`, `Failed`, and `Cancelled` states. Transfers write to temporary controlled files and validate size/headers/hashes before atomic promotion to the target output directory.

## Installation & Quick Start

### Supported Platforms & Release Status

| Platform | Architecture | Current Status |
| --- | --- | --- |
| **Windows 10 / 11** | `x86_64` (x64) | Supported desktop target; see [Releases](https://github.com/hhanmj/EOStage/releases) |
| **macOS** | Apple Silicon (`arm64`) | Supported desktop target; see [Releases](https://github.com/hhanmj/EOStage/releases) |

> **Release status:** Prebuilt desktop installers are tracked on the [GitHub Releases](https://github.com/hhanmj/EOStage/releases) page. When no published binary asset is posted for the current commit, follow [Build from Source](#build-from-source) below.

### Quick Start (First Session)

1. Open **Settings → Accounts** to add credentials for providers you plan to use (e.g., Earthdata/ASF, Copernicus CDSE, USGS M2M, OpenTopography, or GEE), and configure **Network & Proxy** if required. Keyless sources (such as Copernicus AWS DEM or Microsoft Planetary Computer optical products) work immediately.
2. Choose a dataset from the capability-driven **Data Source Catalog**.
3. Define your **AOI** via administrative region search, map drawing, or vector boundary upload.
4. Run **Search** to inspect scene footprints, acquisition geometry, orbit direction, and available delivery modes.
5. Select **Native Archive**, **Expanded Asset Set**, or **Remote Spatial Subset**, confirm an output directory, and monitor transfer progress in the **Download Drawer** or **Download Center**.

## Build from Source

### Prerequisites

- **Rust toolchain** (Cargo, `rustfmt`, `clippy`)
- **Node.js** (tested with Node.js `24.14.1` and `npm`)
- **CMake** and platform C/C++ build tools:
  - **macOS:** Xcode Command Line Tools (`xcode-select --install`) and Homebrew `cmake`
  - **Windows:** Visual Studio Build Tools (MSVC + Windows SDK) and CMake

### 1. Clone and Build the Frontend

```bash
git clone https://github.com/hhanmj/EOStage.git
cd EOStage
cd ui
npm ci
npm run build:tauri
cd ..
```

### 2. Initialize Native Build Environment & Launch Dev Desktop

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

> **Note on native GIS & packaging:** Production DEM conversion and raster clipping use the native `insar-gis` GDAL/PROJ runtime (`runtime/gis`) and vertical datum grids (`runtime/vertical-grids`). Without a staged native GIS runtime, the desktop app still builds and runs, while native GIS execution fails closed rather than silently falling back to external Python environments. Note also that `src-tauri/tauri.conf.json` keeps `bundle.active: false` by default; see [Getting Started](docs/getting-started.md) and [Release & Packaging](docs/release.md) for full staging and verification gates.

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

If you use EOStage in your research, please cite the repository metadata in [CITATION.cff](CITATION.cff):

```bibtex
@software{han2026eostage,
  author  = {Han, Mengjia},
  title   = {EOStage},
  version = {0.1.0-beta.1},
  year    = {2026},
  url     = {https://github.com/hhanmj/EOStage},
  license = {GPL-3.0-or-later}
}
```

## Contributing & License

- **Contributing:** Please read [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request. External contributions follow the Developer Certificate of Origin (DCO 1.1) and require a `Signed-off-by` commit sign-off.
- **License:** EOStage is free software licensed under **GPL-3.0-or-later** — see [LICENSE](LICENSE) and [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
