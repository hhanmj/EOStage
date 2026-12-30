use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use serde_json::Value;
use tauri::ipc::{Origin, RuntimeAuthority};
use tauri::utils::acl::capability::{Capability, CapabilityFile};
use tauri::utils::acl::manifest::Manifest;
use tauri::utils::acl::resolved::Resolved;
use tauri::utils::platform::Target;

const NISAR_PREVIEW_ORIGIN: &str = "https://nisar.asf.earthdatacloud.nasa.gov";
// Reviewed Google Earth Engine `/v1/projects/.../maps` XYZ raster overlay tile
// origin; scoped strictly to `img-src` (all token exchange and compute DAG
// calls execute in the Rust host, never via WebView `connect-src`).
const EARTHENGINE_TILE_ORIGIN: &str = "https://earthengine.googleapis.com";
const PLANETARY_COMPUTER_PREVIEW_ORIGIN: &str = "https://planetarycomputer.microsoft.com";
const WAYBACK_TILE_ORIGIN: &str = "https://wayback-a.maptiles.arcgis.com";
const ONBOARDING_ATLAS_CDN_ORIGIN: &str = "https://earth.eostage.org";
// Public zero-key DEM tiles used only by the 3D globe terrain source.
const TERRAIN_DEM_ORIGIN: &str = "https://s3.amazonaws.com";
// Reviewed loopback dynamic-port origin for isolated MCP App iframe sandboxes;
// scoped strictly to `frame-src` and `child-src`.
const MCP_APP_SANDBOX_LOOPBACK_ORIGIN: &str = "http://127.0.0.1:*";
// Result-row Browse/Thumbnail hosts emitted by the provider mappers (including
// PR #32 ECOSTRESS/EMIT LPDAAC public browse PNGs and Earth Search S2 COG
// thumbnails); the insar-provider browse_image_policy test keeps this aligned.
const RESULT_BROWSE_ORIGINS: [&str; 5] = [
    "https://datapool.asf.alaska.edu",
    "https://cumulus.asf.earthdatacloud.nasa.gov",
    "https://data.lpdaac.earthdatacloud.nasa.gov",
    "https://sentinel-cogs.s3.us-west-2.amazonaws.com",
    "https://bhoonidhi.nrsc.gov.in",
];

fn read_json(relative_path: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative_path);
    let source = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()));
    serde_json::from_str(&source)
        .unwrap_or_else(|error| panic!("failed to parse {}: {error}", path.display()))
}

fn read_capability(relative_path: &str) -> Capability {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative_path);
    match CapabilityFile::load(&path)
        .unwrap_or_else(|error| panic!("failed to load {}: {error}", path.display()))
    {
        CapabilityFile::Capability(capability) => capability,
        CapabilityFile::List(_) | CapabilityFile::NamedList { .. } => {
            panic!("expected one capability in {}", path.display())
        }
    }
}

fn development_runtime_authority() -> RuntimeAuthority {
    runtime_authority("capabilities/development.json", Target::Windows)
}

fn runtime_authority(path: &str, target: Target) -> RuntimeAuthority {
    let capability = read_capability(path);
    let manifests: BTreeMap<String, Manifest> = serde_json::from_str(include_str!(concat!(
        env!("OUT_DIR"),
        "/acl-manifests.json"
    )))
    .expect("tauri build output must contain valid ACL manifests");
    let resolved = Resolved::resolve(
        &manifests,
        BTreeMap::from([(capability.identifier.clone(), capability)]),
        target,
    )
    .expect("development capability must resolve against the locked Tauri manifests");
    RuntimeAuthority::new(manifests, resolved)
}

#[test]
fn native_progress_subscriptions_are_allowed_only_for_the_local_main_window() {
    for path in [
        "capabilities/production.json",
        "capabilities/development.json",
    ] {
        for target in [Target::Windows, Target::MacOS, Target::Linux] {
            let authority = runtime_authority(path, target);
            for command in [
                "plugin:event|listen",
                "plugin:event|unlisten",
                "plugin:window|close",
                "plugin:dialog|open",
            ] {
                assert!(
                    authority
                        .resolve_access(command, "main", "main", &Origin::Local)
                        .is_some(),
                    "{path}: {command}"
                );
                assert!(authority
                    .resolve_access(command, "other", "other", &Origin::Local)
                    .is_none());
                assert!(authority
                    .resolve_access(
                        command,
                        "main",
                        "main",
                        &Origin::Remote {
                            url: "https://untrusted.invalid".parse().unwrap()
                        }
                    )
                    .is_none());
            }
            for command in ["plugin:event|emit", "plugin:event|emit_to"] {
                assert!(authority
                    .resolve_access(command, "main", "main", &Origin::Local)
                    .is_none());
            }
        }
    }
}

fn strings(value: &Value) -> BTreeSet<String> {
    match value {
        Value::String(source) => BTreeSet::from([source.clone()]),
        Value::Array(sources) => sources
            .iter()
            .map(|source| {
                source
                    .as_str()
                    .expect("security policy sources must be strings")
                    .to_owned()
            })
            .collect(),
        _ => panic!("security policy directive must be a string or string array"),
    }
}

fn expected_strings(sources: &[&str]) -> BTreeSet<String> {
    sources.iter().map(|source| (*source).to_owned()).collect()
}

fn csp(config: &Value, key: &str) -> BTreeMap<String, BTreeSet<String>> {
    config["app"]["security"][key]
        .as_object()
        .unwrap_or_else(|| panic!("missing app.security.{key}"))
        .iter()
        .map(|(directive, sources)| (directive.clone(), strings(sources)))
        .collect()
}

fn map_provider_contract() -> Value {
    read_json("../contracts/map-providers.v1.json")
}

fn enabled_map_external_origins() -> BTreeSet<String> {
    let contract = map_provider_contract();
    ["providers", "annotation_overlays"]
        .into_iter()
        .flat_map(|field| {
            contract[field]
                .as_array()
                .unwrap_or_else(|| panic!("map provider contract has {field}"))
                .iter()
        })
        .filter(|provider| {
            provider["enabled_in_preview"] == true && provider["production_available"] == true
        })
        .flat_map(|provider| strings(&provider["exact_image_origins"]))
        .filter(|origin| origin.starts_with("https://"))
        .collect()
}

const GCJ02_PROTOCOL_SOURCES: [&str; 2] = ["gcj02:", "http://gcj02.localhost"];
const MAPLIBRE_FETCH_OVERLAY_ORIGINS: [&str; 5] = [
    NISAR_PREVIEW_ORIGIN,
    EARTHENGINE_TILE_ORIGIN,
    PLANETARY_COMPUTER_PREVIEW_ORIGIN,
    WAYBACK_TILE_ORIGIN,
    TERRAIN_DEM_ORIGIN,
];

fn assert_map_contract_and_csp_alignment(sources: &BTreeMap<String, BTreeSet<String>>) {
    let contract = map_provider_contract();
    let providers = contract["providers"]
        .as_array()
        .expect("map provider contract has providers");
    let enabled_keys: BTreeSet<String> = providers
        .iter()
        .filter(|provider| {
            provider["enabled_in_preview"] == true && provider["production_available"] == true
        })
        .map(|provider| {
            provider["key"]
                .as_str()
                .expect("map provider key is a string")
                .to_owned()
        })
        .collect();
    assert_eq!(
        enabled_keys,
        expected_strings(&[
            "osm",
            "cartoLight",
            "cartoDark",
            "arcgisSatellite",
            "arcgisTopo",
            "arcgisStreet",
            "arcgisHillshade",
            "arcgisHillshadeDark",
            "arcgisLightGray",
            "arcgisDarkGray",
            "arcgisOcean",
            "openTopoMap",
            "googleSatellite",
            "googleMap",
            "googleHybrid",
            "gaodeMap",
            "gaodeSatellite",
            "tiandituSatellite",
            "tiandituVector",
            "tiandituTerrain",
            "eoxSentinel2",
            "eoxBlackMarble",
            "nasaBlueMarble",
        ])
    );
    assert_eq!(contract["default_provider_key"], "arcgisSatellite");
    assert!(providers
        .iter()
        .all(|provider| provider["key"] != "localFallback"));

    let mut enabled_external_origins = BTreeSet::new();
    for provider in providers {
        for field in [
            "key",
            "display_name",
            "tile_url_template",
            "subdomains",
            "exact_image_origins",
            "requires_token",
            "enabled_in_preview",
            "production_available",
            "tile_route",
            "readiness",
            "crs",
            "csp_origins",
            "contains_labels",
            "attribution",
        ] {
            assert!(
                provider.get(field).is_some(),
                "provider missing field: {field}"
            );
        }
        let template = provider["tile_url_template"]
            .as_str()
            .expect("provider tile URL template is a string");
        let subdomains = strings(&provider["subdomains"]);
        if template.contains("{s}") {
            assert!(
                !subdomains.is_empty(),
                "provider with {{s}} must own subdomains"
            );
        } else {
            assert!(
                subdomains.is_empty(),
                "provider without {{s}} must not invent subdomains"
            );
        }
        let origins = strings(&provider["exact_image_origins"]);
        assert!(origins.iter().all(|origin| !origin.contains('*')));
        enabled_external_origins.extend(
            origins
                .iter()
                .filter(|origin| origin.starts_with("https://"))
                .cloned(),
        );
    }
    let overlays = contract["annotation_overlays"]
        .as_array()
        .expect("map provider contract has annotation_overlays");
    assert_eq!(
        overlays
            .iter()
            .map(|overlay| overlay["key"].as_str().unwrap().to_owned())
            .collect::<BTreeSet<_>>(),
        expected_strings(&[
            "tiandituImageLabels",
            "tiandituVectorLabels",
            "tiandituTerrainLabels",
            "tiandituWorldBoundary",
        ])
    );
    for overlay in overlays {
        for field in [
            "key",
            "display_name",
            "tile_url_template",
            "subdomains",
            "exact_image_origins",
            "requires_token",
            "enabled_in_preview",
            "production_available",
            "layer",
            "source_key",
            "csp_origins",
            "z_index_role",
            "attribution",
        ] {
            assert!(
                overlay.get(field).is_some(),
                "annotation missing field: {field}"
            );
        }
        let origins = strings(&overlay["exact_image_origins"]);
        assert!(origins.iter().all(|origin| !origin.contains('*')));
        enabled_external_origins.extend(origins);
    }
    assert_eq!(enabled_external_origins, enabled_map_external_origins());
    // MapLibre WebGL fetches raster tiles via `connect-src` and decodes images
    // under `img-src`; keep both directives aligned with all 23 basemaps, all 4
    // annotation layers, and the local `gcj02://` protocol.
    assert!(sources["img-src"].is_superset(&enabled_external_origins));
    assert!(sources["connect-src"].is_superset(&enabled_external_origins));
    let gcj_sources = expected_strings(&GCJ02_PROTOCOL_SOURCES);
    assert!(sources["img-src"].is_superset(&gcj_sources));
    assert!(sources["connect-src"].is_superset(&gcj_sources));

    for (directive, directive_sources) in sources {
        assert!(directive_sources.iter().all(|source| source != "https://*"));
        let allow_mcp_sandbox_loopback = matches!(directive.as_str(), "frame-src" | "child-src");
        assert!(
            directive_sources.iter().all(|source| {
                !source.contains('*')
                    || (allow_mcp_sandbox_loopback && source == MCP_APP_SANDBOX_LOOPBACK_ORIGIN)
            }),
            "unexpected wildcard source in CSP directive `{directive}`: {directive_sources:?}"
        );
    }
    let map_origins = enabled_map_external_origins();
    for (directive, directive_sources) in sources {
        if directive != "img-src" {
            // Static browse thumbnails and onboarding atlas CDN assets remain `img-src` only.
            assert!(!directive_sources.contains(ONBOARDING_ATLAS_CDN_ORIGIN));
            assert!(RESULT_BROWSE_ORIGINS
                .iter()
                .all(|origin| !directive_sources.contains(*origin)));
        }
        if directive != "img-src" && directive != "connect-src" {
            for origin in MAPLIBRE_FETCH_OVERLAY_ORIGINS {
                assert!(!directive_sources.contains(origin));
            }
            assert!(directive_sources.is_disjoint(&map_origins));
            assert!(directive_sources.is_disjoint(&gcj_sources));
        }
    }
}

fn expected_maplibre_connect_sources(extra: &[&str]) -> BTreeSet<String> {
    let mut expected = expected_strings(extra);
    expected.extend(expected_strings(&GCJ02_PROTOCOL_SOURCES));
    expected.extend(expected_strings(&MAPLIBRE_FETCH_OVERLAY_ORIGINS));
    expected.extend(enabled_map_external_origins());
    expected
}

fn assert_reviewed_image_policy(
    sources: &BTreeMap<String, BTreeSet<String>>,
    expected_base_connect_sources: &[&str],
) {
    let mut expected_image_sources = expected_strings(&[
        "'self'",
        "blob:",
        "data:",
        NISAR_PREVIEW_ORIGIN,
        EARTHENGINE_TILE_ORIGIN,
        PLANETARY_COMPUTER_PREVIEW_ORIGIN,
        WAYBACK_TILE_ORIGIN,
        ONBOARDING_ATLAS_CDN_ORIGIN,
        TERRAIN_DEM_ORIGIN,
    ]);
    expected_image_sources.extend(expected_strings(&GCJ02_PROTOCOL_SOURCES));
    expected_image_sources.extend(expected_strings(&RESULT_BROWSE_ORIGINS));
    expected_image_sources.extend(enabled_map_external_origins());
    assert_eq!(sources.get("img-src"), Some(&expected_image_sources));
    assert_eq!(
        sources.get("worker-src"),
        Some(&expected_strings(&["'self'", "blob:"]))
    );
    assert_eq!(
        sources.get("frame-src"),
        Some(&expected_strings(&[
            "'self'",
            MCP_APP_SANDBOX_LOOPBACK_ORIGIN,
        ]))
    );
    assert_eq!(
        sources.get("child-src"),
        Some(&expected_strings(&[
            "'self'",
            MCP_APP_SANDBOX_LOOPBACK_ORIGIN,
        ]))
    );
    assert_eq!(
        sources.get("connect-src"),
        Some(&expected_maplibre_connect_sources(
            expected_base_connect_sources
        ))
    );
    assert_map_contract_and_csp_alignment(sources);
}

#[test]
fn profiles_allow_only_reviewed_preview_and_basemap_image_origins() {
    let production = csp(&read_json("tauri.conf.json"), "csp");
    let development = csp(&read_json("tauri.dev.conf.json"), "devCsp");

    assert_reviewed_image_policy(&production, &["'self'", "ipc:", "http://ipc.localhost"]);
    assert_reviewed_image_policy(
        &development,
        &[
            "'self'",
            "ipc:",
            "http://ipc.localhost",
            "http://127.0.0.1:5173",
            "ws://127.0.0.1:5173",
        ],
    );
}

#[test]
fn ordinary_development_and_capability_boundaries_remain_closed() {
    let base = read_json("tauri.conf.json");
    let development = read_json("tauri.dev.conf.json");

    assert_eq!(
        strings(&base["app"]["security"]["capabilities"]),
        expected_strings(&["production"])
    );
    assert_eq!(
        strings(&development["app"]["security"]["capabilities"]),
        expected_strings(&["development"])
    );
    let ordinary_sources = csp(&development, "devCsp");
    assert_eq!(
        ordinary_sources["connect-src"],
        expected_maplibre_connect_sources(&[
            "'self'",
            "ipc:",
            "http://ipc.localhost",
            "http://127.0.0.1:5173",
            "ws://127.0.0.1:5173",
        ])
    );

    let production_capability = read_json("capabilities/production.json");
    let development_capability = read_json("capabilities/development.json");
    let expected_permissions = expected_strings(&[
        "core:event:allow-listen",
        "core:event:allow-unlisten",
        "core:window:allow-close",
        "core:window:allow-inner-size",
        "core:window:allow-internal-toggle-maximize",
        "core:window:allow-is-maximized",
        "core:window:allow-maximize",
        "core:window:allow-minimize",
        "core:window:allow-start-dragging",
        "core:window:allow-start-resize-dragging",
        "core:window:allow-toggle-maximize",
        "core:window:allow-unmaximize",
        "dialog:allow-message",
        "dialog:allow-open",
    ]);

    assert_eq!(production_capability["identifier"], "production");
    assert_eq!(production_capability["local"], true);
    assert_eq!(
        strings(&production_capability["windows"]),
        expected_strings(&["main"])
    );
    assert!(production_capability.get("remote").is_none());
    assert_eq!(
        strings(&production_capability["permissions"]),
        expected_permissions
    );

    assert_eq!(development_capability["identifier"], "development");
    assert_eq!(development_capability["local"], true);
    assert_eq!(
        strings(&development_capability["windows"]),
        expected_strings(&["main"])
    );
    assert!(development_capability.get("remote").is_none());
    assert_eq!(
        strings(&development_capability["permissions"]),
        expected_permissions
    );
}

#[test]
fn development_acl_allows_local_dev_page_commands_and_rejects_remote_origins() {
    let authority = development_runtime_authority();

    // Tauri 2.11 classifies the configured devUrl and URLs relative to it as
    // Origin::Local before resolving IPC access. The development capability
    // must therefore authorize the local context, not grant the HTTP origin.
    for command in [
        "plugin:window|close",
        "plugin:dialog|open",
        "plugin:event|listen",
        "plugin:event|unlisten",
    ] {
        assert!(
            authority
                .resolve_access(command, "main", "main", &Origin::Local)
                .is_some(),
            "{command} must resolve for the configured local development page"
        );

        for url in [
            "http://127.0.0.1:5173/tauri.html",
            "https://untrusted.invalid/",
        ] {
            assert!(
                authority
                    .resolve_access(
                        command,
                        "main",
                        "main",
                        &Origin::Remote {
                            url: url.parse().expect("test URL must parse"),
                        },
                    )
                    .is_none(),
                "{command} must reject remote origin {url}"
            );
        }
    }
}

#[test]
fn tauri_bundle_category_and_user_agent_version_stay_valid() {
    let config = read_json("tauri.conf.json");
    let category = config["bundle"]["category"]
        .as_str()
        .expect("tauri.conf.json must declare bundle.category");
    let valid_app_categories = [
        "Business",
        "DeveloperTool",
        "Education",
        "Entertainment",
        "Finance",
        "Game",
        "ActionGame",
        "AdventureGame",
        "ArcadeGame",
        "BoardGame",
        "CardGame",
        "CasinoGame",
        "DiceGame",
        "EducationalGame",
        "FamilyGame",
        "KidsGame",
        "MusicGame",
        "PuzzleGame",
        "RacingGame",
        "RolePlayingGame",
        "SimulationGame",
        "SportsGame",
        "StrategyGame",
        "TriviaGame",
        "WordGame",
        "GraphicsAndDesign",
        "HealthcareAndFitness",
        "Lifestyle",
        "Medical",
        "Music",
        "News",
        "Photography",
        "Productivity",
        "Reference",
        "SocialNetworking",
        "Sports",
        "Travel",
        "Utility",
        "Video",
        "Weather",
    ];
    assert_ne!(
        category, "Science",
        "tauri-bundler v2 rejects 'Science' as bundle.category on all platforms"
    );
    assert!(
        valid_app_categories.contains(&category),
        "bundle.category={category:?} is not a valid tauri-bundler v2 AppCategory"
    );
    assert_eq!(
        config["bundle"]["linux"]["deb"]["section"].as_str(),
        Some("science"),
        "Debian package section should remain 'science'"
    );

    let app_version = config["version"]
        .as_str()
        .expect("tauri.conf.json must declare version");
    assert_eq!(
        app_version,
        env!("CARGO_PKG_VERSION"),
        "tauri.conf.json version must equal src-tauri Cargo.toml version"
    );
    let expected_ua_prefix = format!("EOStage/{app_version}");
    assert!(
        insar_provider::boundary::EOSTAGE_USER_AGENT.contains(&expected_ua_prefix),
        "EOSTAGE_USER_AGENT ({}) must contain {expected_ua_prefix}",
        insar_provider::boundary::EOSTAGE_USER_AGENT
    );
}
