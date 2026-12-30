<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/eostage-logo-dark.svg" />
  <img src="docs/assets/eostage-logo-light.svg" alt="EOStage" width="280" />
</picture>

<p>
  <strong>Earth observation data, all on one map.</strong><br />
  A free, open-source lightweight desktop workbench for Earth observation — uniting 2D/3D mapping, AOI-clipped downloads, resumable transfers, and conversational natural-language search and analysis.
</p>

<p>
  <strong>English</strong> · <a href="README.zh-CN.md">简体中文</a>
</p>

<p>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0--or--later-blue.svg" alt="License: GPL-3.0-or-later" height="20" /></a>
  <a href="#quick-start"><img src="https://img.shields.io/badge/Platforms-macOS%20Apple%20Silicon%20%7C%20Windows%20x64%20%7C%20Linux%20x86__64-2563eb.svg" alt="Platforms: macOS Apple Silicon | Windows x64 | Linux x86_64" height="20" /></a>
  <a href="#build-from-source"><img src="https://img.shields.io/badge/Built%20with-Rust%20%2B%20Tauri%202-0f766e.svg" alt="Built with Rust + Tauri 2" height="20" /></a>
  <a href="#why-eostage"><img src="https://img.shields.io/badge/UI-zh--CN%20%7C%20en%20%7C%20ja-475569.svg" alt="UI Languages: zh-CN | en | ja" height="20" /></a>
  <img src="https://img.shields.io/badge/Status-beta-orange.svg" alt="Status: beta" height="20" />
</p>

<p>
  <a href="https://eostage.org"><b>Website</b></a> ·
  <a href="https://github.com/hhanmj/EOStage/releases"><b>GitHub Releases</b></a> ·
  <a href="https://gitcode.com/hhanmj/EOStage/releases"><b>GitCode Mirror</b></a> ·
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
    <img src="docs/assets/workbench.webp" alt="EOStage unified 2D/3D MapLibre GL workbench showing hollow AOI overlay, Sentinel-1 SLC Burst scene extents, sensor filters, and synchronized candidate results" width="100%" />
  </a>
</p>
<p align="center">
  <em>EOStage unified 2D/3D MapLibre GL workbench: hollow AOI overlay, scene extents, Flat/Frame/Track grouping, and synchronized results.</em>
</p>

> [!NOTE]
> EOStage **v0.2.0** is in **beta** and evolving quickly. If you hit a bug or want to suggest a dataset, please [open an issue](https://github.com/hhanmj/EOStage/issues).

## Why EOStage

**🗺️ One unified 2D/3D map instead of a dozen portals.**<br />
SAR, optical, SWOT L2 hydrology, elevation, 60 years of historical imagery, and Google Earth Engine catalogs live in one open-source **MapLibre GL** workspace. Filters adapt automatically to each dataset, and every search freezes its own AOI and results so new queries never overwrite earlier batches.

**✂️ Download only what you need — faster and verified on disk.**<br />
Choose between native archives, expanded assets, or AOI-clipped remote subsets before transferring gigabytes. Accelerated HTTP Range streaming for NISAR V2 and multi-connection Byte-Range DEM downloads resume cleanly with SHA-256 integrity checks before atomic promotion. Zero telemetry by default, and all accounts stay strictly on your machine.

**✨ Talk to your map with GeoAgent.**<br />
Describe your region and goal in plain language: GeoAgent searches datasets, orchestrates skills and tools, runs local spatial analysis, and renders results on an isolated split map without polluting your manual workbench.

## Features

### Multi-Source Map Workbench, Scientific Basemaps & Offline Local Layers

- Switch seamlessly between a **2D flat map** and an interactive **3D globe** inside a single open-source **MapLibre GL** engine, with automatic North-Up bearing/pitch reset when returning to 2D, a conditional 3D compass, and a high-contrast hollow AOI overlay layered above raster previews and below scene extents.
- **Multi-source result tabs & simultaneous map overlays:** Compare multiple satellite search batches side by side with per-batch grouping/filter memory, active native orbit colors, non-colliding dashed background overlays, **6 keyless scientific basemaps** (ArcGIS Hillshade / Dark Hillshade / Light Gray / Dark Gray / Ocean & EOX Black Marble) plus **Tianditu global boundary (`ibo_w`)**, and seamless per-channel proxy Smart Split.
- Define an AOI via administrative region lookup (including fast local Chinese administrative lookup and hardened >2,048-vertex topology validation), interactive drawing, or local vector import with multi-feature selection.
- **Offline local vector & raster drag-and-drop:** Drop `GeoJSON`, `KML`, `KMZ`, `Shapefile (.shp/.zip)`, `GeoTIFF`, and `PMTiles` directly onto the map canvas for zero-upload local rendering, unified layer stacking, AOI binding, or GeoAgent reference cards.
- Browse **Esri Wayback historical imagery timelines** alongside **USGS Declassified KeyHole (CORONA / KH-7 / KH-9)** archives, and organize results by **Flat / Frame / Track** with group-level map visibility toggles.

<p align="center">
  <a href="docs/assets/workbench-swot-3d.webp">
    <img src="docs/assets/workbench-swot-3d.webp" alt="EOStage unified MapLibre GL 3D globe mode showing NASA SWOT L2 High-Rate Hydrology search results (LakeSP, RiverSP, Raster) and hollow AOI overlay" width="880" />
  </a>
</p>
<p align="center">
  <em>Unified MapLibre GL 3D globe: NASA SWOT L2 High-Rate Hydrology (LakeSP, RiverSP, 100m/250m Raster) with keyless CMR spatial search.</em>
</p>

### AOI Clipping, SWOT L2 Hydrology & Offline Archives

- Choose explicitly per task: **Native Archive** (`.zip` / `.tar`), **Expanded Asset Sets** (individual bands and metadata), or **Remote Spatial Subsets**.
- Clip **NISAR** scenes (both Validated and Provisional L-band via ASF/Earthdata and S-band via Bhoonidhi) across all 16/16 official product types by AOI, frequency, and polarization — with along-track L1 `RSLC` concatenation, seamless L2 mosaicking, and ExFAT sparse-staging resilience.
- Search and verify **NASA SWOT L2 High-Rate Hydrology** (`LakeSP` & `RiverSP` Shapefile `.zip` vectors and 100m/250m `Raster` water-surface elevation NetCDF-4 `.nc` via NASA PO.DAAC) with keyless CMR spatial queries and one-click local map overlay.
- Clip optical imagery and global satellite tiles to your AOI polygon, reproject (such as CGCS2000 or auto UTM), and export **GeoTIFF**, **MBTiles**, or streaming single-file offline **PMTiles** (up to 2M tiles with resume support).

<p align="center">
  <a href="docs/assets/nisar-subset.webp">
    <img src="docs/assets/nisar-subset.webp" alt="NISAR V2 remote spatial subsetting configuration showing frequency, polarization, cross-frame options, and pre-download size estimates" width="880" />
  </a>
</p>
<p align="center">
  <em>NISAR V2 spatial subsetting: pick AOI bounds, frequency, and polarization with pre-transfer size estimates.</em>
</p>

<p align="center">
  <a href="docs/assets/optical-subset.webp">
    <img src="docs/assets/optical-subset.webp" alt="Optical AOI clipping controls showing band selection, output CRS grid, and per-scene coverage preview" width="880" />
  </a>
</p>
<p align="center">
  <em>Optical AOI clipping: choose target bands, output CRS/grid, and check per-scene coverage before downloading.</em>
</p>

### Download Acceleration 2.0 & Companion Workflows

- **Accelerated concurrent streaming:** Faster HTTP Range concurrency and post-metadata science data streaming for **NISAR V2** online spatial subsetting, **multi-connection Byte-Range DEM downloads** (Copernicus GLO-30/90, NISAR Ref DEM, FABDEM, GEM-15), and multi-segment Range acceleration with HTTP 202 prewarming for **Sentinel-1 `SLC-BURST`**.
- **Pure-Rust `SLC-BURST` to ESA `.SAFE`:** Reconstruct downloaded Sentinel-1 `SLC-BURST` directories into standard ESA `.SAFE` structures directly inside the workbench or GeoAgent, with automatic TOPS ESD neighbor completion.
- Track isolated multi-scene task cards through a six-state lifecycle (`Queued`, `Running`, `Paused`, `Completed`, `Failed`, `Cancelled`) with resumable SHA-256 verification, atomic disk promotion, and bundled companion `POEORB` orbits, reference DEMs, and GACOS atmospheric delays.

<p align="center">
  <a href="docs/assets/download-drawer.webp">
    <img src="docs/assets/download-drawer.webp" alt="Live Download Center drawer showing unified multi-scene task cards, streaming throughput, pause/resume controls, and SHA-256 verification status" width="880" />
  </a>
</p>
<p align="center">
  <em>Download Center drawer: unified multi-scene task cards, live streaming throughput, pause/resume, and SHA-256 verification.</em>
</p>

### DEM Datum Conversion

- Discover Copernicus DEM (GLO-30 / GLO-90), NASADEM, SRTM, ALOS World 3D, FABDEM, ASTER GDEM v3, GEM-15 (15m DTM/DSM), and NISAR Ref DEM in one place.
- Convert orthometric heights (`EGM96` / `EGM2008`) to WGS84 ellipsoidal heights using the audited native GDAL/PROJ runtime and vertical grids staged locally.

### InSAR Processing (Beta)

- **Cloud ASF HyP3 + Local MintPy SBAS Closed Loop:** Submit on-demand Sentinel-1 interferograms to ASF HyP3 from your selected search results, track background jobs, prepare aligned interferogram stacks, and run local MintPy SBAS time-series inversion across 6 study-area presets with physical QC guardrails.
- **Scientific Visualization & Interoperability:** Render deformation velocity with **19 Fabio Crameri v8.0.1 zero-anchored perceptual colormaps**, inspect interactive single-pixel displacement time series on the map, consult the built-in AI diagnosis assistant, and export self-contained **QGIS `.qgz/.qml`** project bundles.

### Agent 2.0, Code Runner & Local Extensibility

- **Multi-workspace project isolation:** Organize projects with isolated writable `Zone-W` workspaces and read-only `Zone-R` source mounts, an editable local Python / GEE **Code Runner**, **35+ built-in Earth-observation skills**, and one-click **PROV-O / STAC** lineage provenance export.
- **Local ACP & zero-config MCP bridge:** Connect local ACP CLI agents (**Gemini CLI**, **Claude Code**, **Codex CLI**, **OpenCode**) directly inside EOStage, or expose **10 tiered remote-sensing MCP tools** (read, workspace-disclose, and confirmation-gated execution/download) via the bundled loopback `mcp-bridge` to 5 external clients (Claude Desktop, Cursor, Gemini CLI, Codex, and Claude Code).
- **Cleaner reasoning & split-map isolation:** Multi-step thoughts and tool calls collapse into a structured work timeline, web citations condense into compact `SourceLedger` pills backed by controlled `web_search` / `web_fetch` with pre-DNS IP pinning SSRF protection, and GeoAgent split-map layers stay strictly isolated from your manual workbench until you choose to sync.

<p align="center">
  <a href="docs/assets/agent-split.webp">
    <img src="docs/assets/agent-split.webp" alt="GeoAgent isolated split-map workspace showing natural-language prompts, quick scientific workflows, and synchronized scene extents beside the conversation" width="880" />
  </a>
</p>
<p align="center">
  <em>GeoAgent split-map workspace: natural-language workflows and isolated map preview with one-click handoff to the manual workbench.</em>
</p>

- Extension Hub keeps local programs clearly separated from prompts and external services:

| Entity | Role in EOStage | Requirements & Boundaries |
| --- | --- | --- |
| **Skill** | Structured workflows, domain rules, and helper scripts | Provides rules and scripts; does not bundle external DL frameworks |
| **Connector (MCP)** | External Model Context Protocol tool servers | Requires configured server endpoint/command and explicit opt-in |
| **Plugin** | Installable `.zip` bundles adding skills or connectors | Isolated per package with instant enable/disable and removal |
| **Runtime Component** | Shared native GDAL/PROJ `runtime/gis` and vertical datum grids | Manifest/SHA-256 verified locally; fails closed when absent |

<p align="center">
  <a href="docs/assets/extensions.webp">
    <img src="docs/assets/extensions.webp" alt="Extension Hub showing geoscience skill packages, .zip plugins, MCP connectors, and local native GIS runtime components" width="880" />
  </a>
</p>
<p align="center">
  <em>Extension Hub: manage geoscience skill packages, `.zip` plugins, MCP connectors, and local runtimes in one view.</em>
</p>

### Native In-App Auto-Updates & Privacy by Default

- **Built-in auto-updates:** Automatic update checks with Ed25519 signed manifests + SHA-256 package verification and one-click in-app updates on macOS and Windows (release-page download link on Linux).
- **Zero telemetry:** No install IDs, device fingerprints, startup pings, or background usage tracking.
- **Local-only credentials:** Provider accounts and API tokens stay strictly on your machine — **macOS Keychain / `0600` AES-256-GCM encrypted vault**, **Windows Credential Manager** (with SHA-256 chunk manifests), and **Linux `org.freedesktop.secrets` Secret Service** with local `0600` AES-256-GCM encrypted vault fallback — and never pass through EOStage servers.
- **Direct traffic:** Requests go only to your chosen data providers, GEE endpoints, or your own configured LLM API, with per-channel proxy Smart Split routing and one-click proxy retry.

## Data Sources

EOStage integrates **60+ Earth observation datasets** across SAR, optical, hydrology, elevation, thematic, geodesy, atmosphere, and GEE catalogs — many available with no account required.

| Family | Representative Datasets | Delivery & Access | Credentials |
| --- | --- | --- | --- |
| **SAR** | Sentinel-1 (Standard & SLC Burst), NISAR (L/S), OPERA DISP-S1/CSLC/RTC-S1, MPC S1 RTC, COMET-LiCSAR, ALOS-2, ALOS PALSAR, EOS-04, ERS, JERS-1, RADARSAT-1, SEASAT | Native archives, single-burst SLC & pure-Rust `.SAFE` reconstruction, HTTP Range AOI subsets (NISAR L/S 16/16), standard InSAR products | Earthdata / ASF or Bhoonidhi (NISAR S-band); COMET-LiCSAR & MPC S1 RTC open |
| **Optical** | Sentinel-2 (L2A / L1C), Landsat 4–9 C2-L2, HLS (L30 / S30), Sentinel-3, EMIT, ECOSTRESS, ResourceSat LISS-4 | Native archives (`.zip` / `.tar`), expanded COG asset sets, AOI-clipped per-scene/mosaic outputs | MPC / Earth Search open for supported Landsat/S2/HLS; CDSE / USGS M2M / Earthdata / Bhoonidhi as needed |
| **DEM & Elevation** | Copernicus GLO-30 / GLO-90, NASADEM, ALOS World 3D, SRTM GL1/GL3, FABDEM, ASTER GDEM v3, GEM-15 (DTM/DSM), NISAR Ref DEM | Multi-connection Byte-Range tiles, AOI subsets, optional EGM96/EGM2008 to WGS84 conversion | Copernicus AWS, FABDEM & GEM-15 keyless; OpenTopography key or Earthdata where required |
| **Hydrology, Thematic & Historical** | **SWOT L2 High-Rate Hydrology** (`LakeSP` / `RiverSP` / 100m & 250m `Raster`), USGS KeyHole (CORONA / KH-7 / KH-9), Esri Wayback, ESA WorldCover, JRC GSW, WHU CLCD, ALOS Mosaic, MODIS NDVI, Overture Maps | Keyless CMR/STAC search, verified `.zip`/`.nc` downloads with map overlay, historical archives, online AOI clips, offline PMTiles/MBTiles | Mostly open / keyless; SWOT downloads via NASA Earthdata (PO.DAAC) |
| **Orbits, Geodesy & Atmosphere** | Sentinel-1 POEORB/RESORB, NISAR OE, Copernicus POD, GACOS, ERA5, IGS/CODE IONEX, NGL GNSS, USGS Earthquakes, GEM Active Faults | Matched ephemeris, atmospheric delay requests, fault vectors, event & GNSS catalogs | POD/CDSE, Earthdata, CDS, or GACOS per provider; GEM Active Faults, NGL & USGS open |
| **Google Earth Engine** | S2 SR, S1 GRD, Landsat 8/9, Dynamic World, WorldCover, GSW, ERA5-Land, Sentinel-5P, GEM-15 & DEMs | Public catalog browsing, pixel cloud masking, cloud pixel probe, dynamic restyling, AOI GeoTIFF export & reproducible scripts | Public catalog browsable; cloud compute & export require your GEE account |

- **NISAR L-band vs. S-band:** L-band supports **9** product levels across Validated (P05036) and Provisional collections (`RSLC`, `GSLC`, `GCOV`, `GUNW`, `GOFF`, `RIFG`, `RUNW`, `ROFF`, `SME2`); S-band supports **8** via ISRO Bhoonidhi (excludes `SME2`). `SME2` is full-product only; client-side subsets write canonical `*_SUBSET.h5` files (plus `*_CONCAT_SUBSET.h5` / `*_MOSAIC_SUBSET.h5` for multi-frame runs), and S-band preserves slant-range coordinates.
- **Sentinel-1 Orbits:** Requests **`POEORB`** precise orbits by default; **`RESORB`** rapid orbits require explicit selection and never silently fall back.

## Roadmap

- [x] **Unified 2D/3D MapLibre GL workbench:** seamless 2D/3D globe with automatic North-Up reset, hollow AOI overlay, Flat/Frame/Track grouping, offline local vector/raster drag-and-drop, and frozen search batches
- [x] **60+ Earth observation datasets:** Sentinel-1, NISAR (Validated + Provisional L-band & Bhoonidhi S-band), SWOT L2 Hydrology, Landsat, Sentinel-2, multi-source DEMs, precise orbits, earthquakes, active faults, and GNSS
- [x] **60-year historical imagery:** Esri Wayback timeline and USGS KeyHole (CORONA / KH-7 / KH-9) declassified archives
- [x] **AOI clipping, cross-frame stitching & offline export:** NISAR V2 remote HTTP Range subsets across all 16/16 L/S-band product types (with L1 RSLC concatenation, L2 mosaicking, and `isce3` / `GMTSAR` / `GDAL` / `MintPy` / `GAMMA` compatibility), optical/tile polygon clipping, GeoTIFF, MBTiles, and streaming offline PMTiles (up to 2M tiles)
- [x] **Download Acceleration 2.0:** accelerated NISAR V2 streaming, multi-connection Byte-Range DEM downloads, Sentinel-1 `SLC-BURST` multi-segment Range + pure-Rust `.SAFE` reconstruction, unified multi-scene task cards, and SHA-256 verification
- [x] **DEM datum conversion:** EGM96 / EGM2008 to WGS84 ellipsoidal height via staged native GDAL/PROJ runtime
- [x] **GeoAgent & Extension Hub:** collapsible reasoning trace tree, compact `SourceLedger` citation pills, split-map workspace isolation, controlled web search/fetch with SSRF protection, GEE cloud workflows, skills, MCP connectors, and `.zip` plugins
- [x] **In-app auto-updates** with SHA-256 verification on macOS and Windows
- [x] **Privacy & localization:** zero telemetry, local-only credentials, Simplified Chinese / English / Japanese UI (Windows, macOS & Linux)
- [x] **New data sources:** SWOT L2 Hydrology (NASA PO.DAAC), OPERA RTC-S1, MPC S1 RTC, GEM Active Faults, and Bhoonidhi
- [x] **InSAR processing & deformation viewer (Beta):** cloud ASF HyP3 on-demand interferometry, local MintPy SBAS time-series inversion, Crameri v8.0.1 zero-anchored colormaps, interactive pixel time-series probe, AI diagnosis assistant, and QGIS `.qgz/.qml` export
- [x] **STAC / PROV-O provenance export:** one-click W3C PROV-O & STAC 1.0.0 lineage bundle export alongside multi-workspace project isolation
- [x] **Linux `x86_64` desktop packages:** prebuilt `.AppImage` and `.deb` packages (Ubuntu 22.04+ / `glibc >= 2.35`)
- [ ] **Remaining next-generation data sources:** ICESat-2 / GEDI, UAVSAR, and ALOS-4 / ESA Biomass
- [ ] **3D satellite orbit situational stage:** live orbit tracks, solar terminator, and historical extent timeline *(in progress; unified 2D/3D MapLibre GL globe with terrain and North-Up reset shipped)*
- [ ] **AOI-based local asset inventory & RO-Crate archive bundles**

## Quick Start

| Platform | Architecture | GitHub Releases | China Mirror (GitCode) |
| --- | --- | --- | --- |
| **Windows 10 / 11** | `x86_64` (x64) | [GitHub Releases (v0.2.0)](https://github.com/hhanmj/EOStage/releases) | [GitCode Mirror (v0.2.0)](https://gitcode.com/hhanmj/EOStage/releases) |
| **macOS** | Apple Silicon (`arm64`) | [GitHub Releases (v0.2.0)](https://github.com/hhanmj/EOStage/releases) | [GitCode Mirror (v0.2.0)](https://gitcode.com/hhanmj/EOStage/releases) |
| **Linux** | `x86_64` (`.AppImage` / `.deb`) | [GitHub Releases (v0.2.0)](https://github.com/hhanmj/EOStage/releases) | [GitCode Mirror (v0.2.0)](https://gitcode.com/hhanmj/EOStage/releases) |

> [!NOTE]
> **InSAR Processing (Beta) Prerequisites:** Cloud interferometry requires a free NASA Earthdata account (subject to ASF HyP3 monthly quota). Local SBAS time-series inversion requires a local Conda / Mamba / Pixi environment with `mintpy` installed (`conda create -n mintpy -c conda-forge mintpy`). Local single- and multi-subswath Burst L2 processing is experimental.

> [!NOTE]
> **Linux `x86_64` Notes:** Supports Ubuntu 22.04+ / Debian 12+ (`glibc >= 2.35`, `libwebkit2gtk-4.1-0`). For clipboard path/file actions, install `wl-clipboard` (Wayland) or `xclip` (X11). The optional Native GIS (GDAL/PROJ) one-click extension package currently ships for macOS Apple Silicon and Windows x64 (Linux support coming next).

> If no prebuilt binary is posted for the latest commit, follow [Build from Source](#build-from-source) below.

1. Open **Settings → Accounts** to add credentials you need (Earthdata/ASF, Copernicus CDSE, USGS M2M, Bhoonidhi, OpenTopography, or GEE); keyless sources work immediately.
2. Pick a dataset in the **Data Source Catalog** and bind an **AOI** (region lookup, drawing, or drag-and-drop local vector/raster file).
3. Run **Search** to inspect scene extents, orbit direction, Flat/Frame/Track grouping, and available delivery modes.
4. Choose **Native Archive**, **Expanded Asset Set**, or **Remote Spatial Subset** and track progress in the **Download Center**.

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
  version = {0.2.0},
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
