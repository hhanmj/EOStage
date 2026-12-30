use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Selects whether a provider HTTP client inherits the operating-system proxy
/// configuration, deliberately bypasses it, or uses one user-configured HTTP
/// proxy. This is runtime-only policy and is not part of persisted task or
/// protocol data.
// The inline manual authority keeps the policy `Copy` for the many client
// constructors that pass it by value; policies are built rarely, not per request.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProxyPolicy {
    /// Use the operating-system proxy and network route configuration.
    #[default]
    System,
    /// Bypass system proxies. Callers must opt in explicitly.
    Direct,
    /// Send every request through one credential-free HTTP proxy.
    Manual(ManualProxy),
}

/// Global outbound routing mode persisted in user network settings.
/// Default is `Direct` so domestic/high-throughput providers connect directly
/// while only explicit proxy-required exceptions (`gee`, `bhoonidhi`) use proxy.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GlobalProxyMode {
    #[default]
    #[serde(alias = "none")]
    Direct,
    #[serde(alias = "auto")]
    System,
    #[serde(alias = "custom")]
    Manual,
}

/// Parses a canonical or legacy global proxy mode token (`direct`/`none`,
/// `system`/`auto`, `manual`/`custom`), ignoring leading/trailing ASCII
/// whitespace and case. Returns `None` for empty or unknown strings.
pub fn parse_global_proxy_mode_str(raw: &str) -> Option<GlobalProxyMode> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("direct") || trimmed.eq_ignore_ascii_case("none") {
        Some(GlobalProxyMode::Direct)
    } else if trimmed.eq_ignore_ascii_case("system") || trimmed.eq_ignore_ascii_case("auto") {
        Some(GlobalProxyMode::System)
    } else if trimmed.eq_ignore_ascii_case("manual") || trimmed.eq_ignore_ascii_case("custom") {
        Some(GlobalProxyMode::Manual)
    } else {
        None
    }
}

/// Per-channel override mode persisted under `source_overrides`.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SourceProxyOverride {
    #[default]
    FollowGlobal,
    Direct,
    #[serde(alias = "auto")]
    System,
    Manual,
}

/// One-click network routing presets for remote-sensing data channels.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NetworkScenePreset {
    SmartSplit,
    AllSystem,
    AllDirect,
}

/// Canonical outbound remote-sensing network channels.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum NetworkSourceChannel {
    Gee,
    Bhoonidhi,
    PublicData,
    Earthdata,
    Cdse,
    UsgsM2m,
    Dem,
    Gacos,
    Mpc,
    CometLicsar,
}

impl NetworkSourceChannel {
    pub const ALL: [Self; 10] = [
        Self::Gee,
        Self::Bhoonidhi,
        Self::PublicData,
        Self::Earthdata,
        Self::Cdse,
        Self::UsgsM2m,
        Self::Dem,
        Self::Gacos,
        Self::Mpc,
        Self::CometLicsar,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Gee => "gee",
            Self::Bhoonidhi => "bhoonidhi",
            Self::PublicData => "public_data",
            Self::Earthdata => "earthdata",
            Self::Cdse => "cdse",
            Self::UsgsM2m => "usgs_m2m",
            Self::Dem => "dem",
            Self::Gacos => "gacos",
            Self::Mpc => "mpc",
            Self::CometLicsar => "comet_licsar",
        }
    }

    pub const fn default_override(self) -> SourceProxyOverride {
        match self {
            Self::Gee | Self::Bhoonidhi | Self::PublicData => SourceProxyOverride::System,
            Self::Earthdata
            | Self::Cdse
            | Self::UsgsM2m
            | Self::Dem
            | Self::Gacos
            | Self::Mpc
            | Self::CometLicsar => SourceProxyOverride::FollowGlobal,
        }
    }

    pub const fn default_fallback_policy(self) -> ProviderNetworkPolicy {
        match self {
            Self::Gee | Self::Bhoonidhi | Self::PublicData => ProviderNetworkPolicy::system(),
            Self::Earthdata
            | Self::Cdse
            | Self::UsgsM2m
            | Self::Dem
            | Self::Gacos
            | Self::Mpc
            | Self::CometLicsar => ProviderNetworkPolicy::direct(),
        }
    }

    pub fn from_id(raw: &str) -> Option<Self> {
        let lowered = raw.trim().to_ascii_lowercase();
        if lowered.starts_with("science.gee.") {
            return Some(Self::Gee);
        }
        match lowered.as_str() {
            "gee"
            | "google_earth_engine"
            | "earthengine"
            | "gem15"
            | "gem15_public"
            | "gem15_dtm"
            | "gem15_dsm"
            | "google_gem15"
            | "dem.gem15-dtm.v1"
            | "dem.gem15-dsm.v1" => Some(Self::Gee),
            "bhoonidhi"
            | "isro"
            | "isro_bhoonidhi"
            | "nisar_s"
            | "science.nisar.s.ssar.rslc.v1" => Some(Self::Bhoonidhi),
            "public_data"
            | "public_data_buckets"
            | "fabdem"
            | "fabdem_public"
            | "dem.fabdem.v1"
            | "gem_active_faults"
            | "gaf_db"
            | "geodesy.gem.active-faults.v1"
            | "huggingface"
            | "github" => Some(Self::PublicData),
            "earthdata"
            | "asf"
            | "asf_sentinel1"
            | "asf_nisar"
            | "lpdaac"
            | "nisar_dem_asf"
            | "orbit"
            | "podaac"
            | "pocloud"
            | "swot"
            | "swot_l2_hr"
            | "swot_l2_hydrology"
            | "science.swot.l2-hr.hydrology.v1" => Some(Self::Earthdata),
            "cdse" | "copernicus" => Some(Self::Cdse),
            "usgs" | "usgs_m2m" | "earthexplorer" => Some(Self::UsgsM2m),
            "dem" | "opentopography" | "copernicus_aws" | "cop30" | "cop90" | "nasadem"
            | "aw3d30" => Some(Self::Dem),
            "gacos" | "atmospheric.gacos.ztd.v1" => Some(Self::Gacos),
            "mpc" | "planetary_computer" | "earth_search" => Some(Self::Mpc),
            "comet_licsar"
            | "licsar"
            | "comet.licsar.portal"
            | "sar.comet.licsar.interferogram.v1"
            | "science.comet.licsar.v1"
            | "open_geodata.comet_licsar" => Some(Self::CometLicsar),
            _ => None,
        }
    }

    pub fn from_url(url: &url::Url) -> Option<Self> {
        let host = url.host_str()?.trim().to_ascii_lowercase();
        if dns_name_matches(&host, "earthengine.googleapis.com")
            || dns_name_matches(&host, "earthengine-highvolume.googleapis.com")
            || dns_name_matches(&host, "earthengine.google.com")
            || dns_name_matches(&host, "storage.googleapis.com")
            || dns_name_matches(&host, "oauth2.googleapis.com")
            || dns_name_matches(&host, "accounts.google.com")
            || dns_name_matches(&host, "www.googleapis.com")
            || dns_name_matches(&host, "googleapis.com")
        {
            Some(Self::Gee)
        } else if dns_name_matches(&host, "bhoonidhi.nrsc.gov.in")
            || dns_name_matches(&host, "bhoonidhi-api.nrsc.gov.in")
            || host.contains("bhoonidhi")
        {
            Some(Self::Bhoonidhi)
        } else if dns_name_matches(&host, "huggingface.co")
            || dns_name_matches(&host, "hf.co")
            || dns_name_matches(&host, "github.com")
            || dns_name_matches(&host, "raw.githubusercontent.com")
            || dns_name_matches(&host, "objects.githubusercontent.com")
            || dns_name_matches(&host, "release-assets.githubusercontent.com")
            || dns_name_matches(&host, "githubusercontent.com")
        {
            Some(Self::PublicData)
        } else if dns_name_matches(&host, "earthdata.nasa.gov")
            || dns_name_matches(&host, "earthdatacloud.nasa.gov")
            || dns_name_matches(&host, "asf.alaska.edu")
            || dns_name_matches(&host, "lpdaac.usgs.gov")
            || dns_name_matches(&host, "cmr.earthdata.nasa.gov")
        {
            Some(Self::Earthdata)
        } else if dns_name_matches(&host, "dataspace.copernicus.eu") {
            Some(Self::Cdse)
        } else if dns_name_matches(&host, "m2m.cr.usgs.gov")
            || dns_name_matches(&host, "earthexplorer.usgs.gov")
            || dns_name_matches(&host, "usgs.gov")
        {
            Some(Self::UsgsM2m)
        } else if dns_name_matches(&host, "opentopography.org")
            || host.starts_with("copernicus-dem-")
            || dns_name_matches(&host, "opentopo.sdsc.edu")
        {
            Some(Self::Dem)
        } else if dns_name_matches(&host, "gacos.net") {
            Some(Self::Gacos)
        } else if dns_name_matches(&host, "planetarycomputer.microsoft.com")
            || dns_name_matches(&host, "earth-search.aws.element84.com")
            || dns_name_matches(&host, "blob.core.windows.net")
        {
            Some(Self::Mpc)
        } else if dns_name_matches(&host, "jasmin.ac.uk")
            || dns_name_matches(&host, "comet.nerc.ac.uk")
        {
            Some(Self::CometLicsar)
        } else {
            None
        }
    }
}

pub fn default_source_overrides() -> BTreeMap<NetworkSourceChannel, SourceProxyOverride> {
    let mut map = BTreeMap::new();
    for channel in NetworkSourceChannel::ALL {
        map.insert(channel, channel.default_override());
    }
    map
}

pub fn all_follow_global_source_overrides() -> BTreeMap<NetworkSourceChannel, SourceProxyOverride> {
    let mut map = BTreeMap::new();
    for channel in NetworkSourceChannel::ALL {
        map.insert(channel, SourceProxyOverride::FollowGlobal);
    }
    map
}

/// Returns the canonical `(global_mode, source_overrides)` pair for a one-click
/// remote-sensing network scene preset.
pub fn preset_mode_and_overrides(
    preset: NetworkScenePreset,
) -> (
    GlobalProxyMode,
    BTreeMap<NetworkSourceChannel, SourceProxyOverride>,
) {
    match preset {
        NetworkScenePreset::SmartSplit => (GlobalProxyMode::Direct, default_source_overrides()),
        NetworkScenePreset::AllSystem => (
            GlobalProxyMode::System,
            all_follow_global_source_overrides(),
        ),
        NetworkScenePreset::AllDirect => (
            GlobalProxyMode::Direct,
            all_follow_global_source_overrides(),
        ),
    }
}

/// Detects which one-click network scene preset matches the effective channel
/// policies of `settings`, or `None` when the user has custom/manual routing.
pub fn detect_network_scene_preset<S: NetworkProxySettingsView + ?Sized>(
    settings: &S,
) -> Option<NetworkScenePreset> {
    if NetworkSourceChannel::ALL
        .iter()
        .all(|&ch| resolve_channel_proxy(settings, ch) == ResolvedProxyPolicy::System)
    {
        return Some(NetworkScenePreset::AllSystem);
    }
    if NetworkSourceChannel::ALL
        .iter()
        .all(|&ch| resolve_channel_proxy(settings, ch) == ResolvedProxyPolicy::Direct)
    {
        return Some(NetworkScenePreset::AllDirect);
    }
    let matches_smart_split = NetworkSourceChannel::ALL.iter().all(|&ch| {
        let expected = match ch.default_override() {
            SourceProxyOverride::System => ResolvedProxyPolicy::System,
            _ => ResolvedProxyPolicy::Direct,
        };
        resolve_channel_proxy(settings, ch) == expected
    });
    if matches_smart_split {
        return Some(NetworkScenePreset::SmartSplit);
    }
    None
}

/// Resolves `(global_mode, source_overrides)` for fresh/v2 configs and legacy
/// configs without `source_overrides` (`proxy_enabled`/`proxy_url`, or legacy
/// `mode`/`proxy_mode`/`global_mode` `"auto"`/`"system"` with empty `proxy_url`).
///
/// Legacy configs without `source_overrides`, empty `proxy_url`, and `"auto"` /
/// `"system"` mode auto-migrate cleanly to Smart Split (`GlobalProxyMode::Direct`
/// + `default_source_overrides()`), while preserving:
/// - any v2 config that explicitly wrote `source_overrides` (such as the
///   "All System Proxy" preset),
/// - any explicit non-empty manual `proxy_url`, and
/// - any explicit `direct` setting.
pub fn resolve_legacy_or_v2_network_mode_and_overrides(
    explicit_global_mode: Option<GlobalProxyMode>,
    has_explicit_overrides: bool,
    proxy_enabled: Option<bool>,
    proxy_url: &str,
) -> (
    GlobalProxyMode,
    BTreeMap<NetworkSourceChannel, SourceProxyOverride>,
) {
    let has_manual_url = !proxy_url.trim().is_empty();
    if let Some(mode) = explicit_global_mode {
        if !has_explicit_overrides {
            return match (mode, has_manual_url) {
                // Legacy config without `source_overrides`, empty `proxy_url`,
                // and legacy `"auto"`/`"system"` mode -> auto-migrate cleanly to
                // Smart Split so ASF/CDSE/USGS are Direct while GEE/Bhoonidhi/
                // PublicData remain System.
                (GlobalProxyMode::System, false) => {
                    (GlobalProxyMode::Direct, default_source_overrides())
                }
                // Legacy explicit `manual` without `source_overrides` -> keep
                // all channels following the configured manual proxy.
                (GlobalProxyMode::Manual, _) => (
                    GlobalProxyMode::Manual,
                    all_follow_global_source_overrides(),
                ),
                // Legacy explicit `direct` without `source_overrides` -> keep
                // all channels Direct (do not flip GEE/Bhoonidhi/PublicData).
                (GlobalProxyMode::Direct, _) => (
                    GlobalProxyMode::Direct,
                    all_follow_global_source_overrides(),
                ),
                // Legacy `system` with a non-empty `proxy_url` -> preserve
                // `System` rather than silently migrating away.
                (GlobalProxyMode::System, true) => (
                    GlobalProxyMode::System,
                    all_follow_global_source_overrides(),
                ),
            };
        }
        return (mode, default_source_overrides());
    }
    if has_explicit_overrides {
        let mode = match (proxy_enabled, has_manual_url) {
            (Some(true), true) | (None, true) => GlobalProxyMode::Manual,
            (Some(true), false) => GlobalProxyMode::System,
            _ => GlobalProxyMode::Direct,
        };
        return (mode, default_source_overrides());
    }
    match (proxy_enabled, has_manual_url) {
        // Legacy explicit manual proxy -> keep all channels (including GEE/Bhoonidhi)
        // following the configured manual proxy.
        (Some(true), true) | (None, true) => (
            GlobalProxyMode::Manual,
            all_follow_global_source_overrides(),
        ),
        // Legacy explicit direct setting -> keep all channels following Direct
        // (do not flip GEE/Bhoonidhi to System).
        (Some(false), _) => (
            GlobalProxyMode::Direct,
            all_follow_global_source_overrides(),
        ),
        // Legacy default system proxy (`proxy_enabled: true`, empty `proxy_url`)
        // and fresh installs -> smart per-channel defaults.
        (Some(true) | None, false) => (GlobalProxyMode::Direct, default_source_overrides()),
    }
}

/// Resolved effective proxy policy for one channel or request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedProxyPolicy {
    Direct,
    System,
    Manual(String),
}

impl ResolvedProxyPolicy {
    pub fn to_proxy_policy(&self) -> ProxyPolicy {
        match self {
            Self::Direct => ProxyPolicy::Direct,
            Self::System => ProxyPolicy::System,
            Self::Manual(url) => ManualProxy::from_url(url)
                .map(ProxyPolicy::Manual)
                .unwrap_or(ProxyPolicy::System),
        }
    }

    pub fn to_provider_policy(&self) -> ProviderNetworkPolicy {
        ProviderNetworkPolicy::from(self.to_proxy_policy())
    }
}

/// Read-only view over persisted network proxy settings so the core resolver
/// works uniformly across `ApplicationNetworkSettings` and raw settings files.
pub trait NetworkProxySettingsView {
    fn global_proxy_mode(&self) -> GlobalProxyMode;
    fn manual_proxy_url(&self) -> &str;
    fn channel_override(&self, channel: NetworkSourceChannel) -> SourceProxyOverride;
}

/// Resolves the outbound proxy policy for `channel` from `settings`.
pub fn resolve_channel_proxy<S: NetworkProxySettingsView + ?Sized>(
    settings: &S,
    channel: NetworkSourceChannel,
) -> ResolvedProxyPolicy {
    let global_mode = settings.global_proxy_mode();
    let effective_mode = match settings.channel_override(channel) {
        SourceProxyOverride::FollowGlobal => global_mode,
        SourceProxyOverride::Direct => GlobalProxyMode::Direct,
        SourceProxyOverride::System => GlobalProxyMode::System,
        SourceProxyOverride::Manual => GlobalProxyMode::Manual,
    };
    resolve_mode_policy(
        effective_mode,
        settings.manual_proxy_url(),
        channel.default_fallback_policy().route(),
    )
}

/// Resolves the global default outbound proxy policy from `settings`.
pub fn resolve_global_proxy<S: NetworkProxySettingsView + ?Sized>(
    settings: &S,
) -> ResolvedProxyPolicy {
    resolve_mode_policy(
        settings.global_proxy_mode(),
        settings.manual_proxy_url(),
        ProxyPolicy::Direct,
    )
}

/// Resolves the outbound proxy policy for overseas administrative-boundary
/// providers (`nominatim`, `geoboundaries`). Under `GlobalProxyMode::Direct`
/// (and `System`), overseas boundary requests default to `System` proxy
/// (matching GEE & Bhoonidhi behavior; `reqwest` falls back cleanly to Direct
/// when no OS/env proxy is active), while explicit `Manual` routes through
/// the configured manual proxy. Domestic providers (DataV, Tianditu) remain
/// strictly `Direct` and never call this resolver.
pub fn resolve_overseas_boundary_proxy<S: NetworkProxySettingsView + ?Sized>(
    settings: &S,
) -> ResolvedProxyPolicy {
    match settings.global_proxy_mode() {
        GlobalProxyMode::Direct | GlobalProxyMode::System => ResolvedProxyPolicy::System,
        GlobalProxyMode::Manual => resolve_mode_policy(
            GlobalProxyMode::Manual,
            settings.manual_proxy_url(),
            ProxyPolicy::System,
        ),
    }
}

/// Resolves the outbound proxy policy for AI model provider channels, model
/// OAuth/catalog discovery, and official AI account traffic so AI providers
/// remain independent of remote-sensing `Direct` defaults.
///
/// Under `GlobalProxyMode::Direct` (including Smart Split and All Direct
/// remote-sensing presets) and `GlobalProxyMode::System`, AI model clients
/// inherit OS/environment proxy rules (`ResolvedProxyPolicy::System`, which
/// connects directly when no OS/env proxy is configured and never calls
/// `.no_proxy()`). Under explicit `GlobalProxyMode::Manual`, AI model clients
/// route through the configured manual proxy.
pub fn resolve_ai_model_proxy<S: NetworkProxySettingsView + ?Sized>(
    settings: &S,
) -> ResolvedProxyPolicy {
    match settings.global_proxy_mode() {
        GlobalProxyMode::Direct | GlobalProxyMode::System => ResolvedProxyPolicy::System,
        GlobalProxyMode::Manual => resolve_mode_policy(
            GlobalProxyMode::Manual,
            settings.manual_proxy_url(),
            ProxyPolicy::System,
        ),
    }
}

fn resolve_mode_policy(
    mode: GlobalProxyMode,
    proxy_url: &str,
    fallback: ProxyPolicy,
) -> ResolvedProxyPolicy {
    match mode {
        GlobalProxyMode::Direct => ResolvedProxyPolicy::Direct,
        GlobalProxyMode::System => ResolvedProxyPolicy::System,
        GlobalProxyMode::Manual => match ManualProxy::from_url(proxy_url) {
            Ok(manual) => ResolvedProxyPolicy::Manual(manual.url()),
            Err(_) => match fallback {
                ProxyPolicy::Direct => ResolvedProxyPolicy::Direct,
                ProxyPolicy::System => ResolvedProxyPolicy::System,
                ProxyPolicy::Manual(manual) => ResolvedProxyPolicy::Manual(manual.url()),
            },
        },
    }
}

/// Resolved proxy policies for all 10 canonical remote-sensing channels plus a
/// fallback global policy, kept `Copy` for provider/worker construction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelProxyPolicies {
    pub gee: ProviderNetworkPolicy,
    pub bhoonidhi: ProviderNetworkPolicy,
    pub public_data: ProviderNetworkPolicy,
    pub earthdata: ProviderNetworkPolicy,
    pub cdse: ProviderNetworkPolicy,
    pub usgs_m2m: ProviderNetworkPolicy,
    pub dem: ProviderNetworkPolicy,
    pub gacos: ProviderNetworkPolicy,
    pub mpc: ProviderNetworkPolicy,
    pub comet_licsar: ProviderNetworkPolicy,
    pub fallback: ProviderNetworkPolicy,
}

impl Default for ChannelProxyPolicies {
    fn default() -> Self {
        Self {
            gee: ProviderNetworkPolicy::system(),
            bhoonidhi: ProviderNetworkPolicy::system(),
            public_data: ProviderNetworkPolicy::system(),
            earthdata: ProviderNetworkPolicy::direct(),
            cdse: ProviderNetworkPolicy::direct(),
            usgs_m2m: ProviderNetworkPolicy::direct(),
            dem: ProviderNetworkPolicy::direct(),
            gacos: ProviderNetworkPolicy::direct(),
            mpc: ProviderNetworkPolicy::direct(),
            comet_licsar: ProviderNetworkPolicy::direct(),
            fallback: ProviderNetworkPolicy::direct(),
        }
    }
}

impl ChannelProxyPolicies {
    pub const fn uniform(policy: ProviderNetworkPolicy) -> Self {
        Self {
            gee: policy,
            bhoonidhi: policy,
            public_data: policy,
            earthdata: policy,
            cdse: policy,
            usgs_m2m: policy,
            dem: policy,
            gacos: policy,
            mpc: policy,
            comet_licsar: policy,
            fallback: policy,
        }
    }

    pub fn from_settings<S: NetworkProxySettingsView + ?Sized>(settings: &S) -> Self {
        Self {
            gee: resolve_channel_proxy(settings, NetworkSourceChannel::Gee).to_provider_policy(),
            bhoonidhi: resolve_channel_proxy(settings, NetworkSourceChannel::Bhoonidhi)
                .to_provider_policy(),
            public_data: resolve_channel_proxy(settings, NetworkSourceChannel::PublicData)
                .to_provider_policy(),
            earthdata: resolve_channel_proxy(settings, NetworkSourceChannel::Earthdata)
                .to_provider_policy(),
            cdse: resolve_channel_proxy(settings, NetworkSourceChannel::Cdse).to_provider_policy(),
            usgs_m2m: resolve_channel_proxy(settings, NetworkSourceChannel::UsgsM2m)
                .to_provider_policy(),
            dem: resolve_channel_proxy(settings, NetworkSourceChannel::Dem).to_provider_policy(),
            gacos: resolve_channel_proxy(settings, NetworkSourceChannel::Gacos)
                .to_provider_policy(),
            mpc: resolve_channel_proxy(settings, NetworkSourceChannel::Mpc).to_provider_policy(),
            comet_licsar: resolve_channel_proxy(settings, NetworkSourceChannel::CometLicsar)
                .to_provider_policy(),
            fallback: resolve_global_proxy(settings).to_provider_policy(),
        }
    }

    pub const fn for_channel(self, channel: NetworkSourceChannel) -> ProviderNetworkPolicy {
        match channel {
            NetworkSourceChannel::Gee => self.gee,
            NetworkSourceChannel::Bhoonidhi => self.bhoonidhi,
            NetworkSourceChannel::PublicData => self.public_data,
            NetworkSourceChannel::Earthdata => self.earthdata,
            NetworkSourceChannel::Cdse => self.cdse,
            NetworkSourceChannel::UsgsM2m => self.usgs_m2m,
            NetworkSourceChannel::Dem => self.dem,
            NetworkSourceChannel::Gacos => self.gacos,
            NetworkSourceChannel::Mpc => self.mpc,
            NetworkSourceChannel::CometLicsar => self.comet_licsar,
        }
    }

    pub fn for_provider_id(self, provider_id: &str) -> ProviderNetworkPolicy {
        NetworkSourceChannel::from_id(provider_id)
            .map(|channel| self.for_channel(channel))
            .unwrap_or(self.fallback)
    }
}

/// Lightweight parser for `network-settings.json` used by standalone desktop
/// tools (`geodata_tools`, `gee_cloud_suite`, `nisar_multilevel_subset`) that
/// read the settings file directly without `ApplicationService`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedNetworkProxyFile {
    pub global_mode: GlobalProxyMode,
    pub proxy_url: String,
    pub source_overrides: BTreeMap<NetworkSourceChannel, SourceProxyOverride>,
    pub test_loopback: bool,
}

impl Default for ParsedNetworkProxyFile {
    fn default() -> Self {
        Self {
            global_mode: GlobalProxyMode::Direct,
            proxy_url: String::new(),
            source_overrides: default_source_overrides(),
            test_loopback: false,
        }
    }
}

impl NetworkProxySettingsView for ParsedNetworkProxyFile {
    fn global_proxy_mode(&self) -> GlobalProxyMode {
        self.global_mode
    }

    fn manual_proxy_url(&self) -> &str {
        &self.proxy_url
    }

    fn channel_override(&self, channel: NetworkSourceChannel) -> SourceProxyOverride {
        self.source_overrides
            .get(&channel)
            .copied()
            .unwrap_or_else(|| channel.default_override())
    }
}

impl ParsedNetworkProxyFile {
    pub fn from_json_value(doc: &serde_json::Value) -> Self {
        if !doc.is_object() {
            return Self::default();
        }
        let test_loopback = cfg!(debug_assertions)
            && doc.get("test_loopback").and_then(|v| v.as_bool()) == Some(true);
        let raw_proxy_url = doc
            .get("proxy_url")
            .and_then(|v| v.as_str())
            .or_else(|| doc.get("https_proxy").and_then(|v| v.as_str()))
            .or_else(|| doc.get("http_proxy").and_then(|v| v.as_str()))
            .or_else(|| doc.get("all_proxy").and_then(|v| v.as_str()))
            .map(str::trim)
            .unwrap_or("");
        let proxy_url = if !raw_proxy_url.is_empty() && !raw_proxy_url.contains("://") {
            format!("http://{raw_proxy_url}")
        } else {
            raw_proxy_url.to_owned()
        };

        let parse_opt_mode = |key: &str| -> Result<Option<GlobalProxyMode>, ()> {
            match doc.get(key) {
                None | Some(serde_json::Value::Null) => Ok(None),
                Some(serde_json::Value::String(raw)) => {
                    parse_global_proxy_mode_str(raw).map(Some).ok_or(())
                }
                Some(_) => Err(()),
            }
        };
        let (Ok(parsed_global), Ok(parsed_mode), Ok(parsed_proxy_mode)) = (
            parse_opt_mode("global_mode"),
            parse_opt_mode("mode"),
            parse_opt_mode("proxy_mode"),
        ) else {
            return Self::default();
        };
        let explicit_mode = parsed_global.or(parsed_mode).or(parsed_proxy_mode);

        let proxy_enabled = doc.get("proxy_enabled").and_then(|v| v.as_bool());
        let raw_overrides = match doc.get("source_overrides") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::Object(map)) => Some(map),
            Some(_) => return Self::default(),
        };
        let has_explicit_overrides = raw_overrides.is_some_and(|map| !map.is_empty());
        let (global_mode, mut source_overrides) = resolve_legacy_or_v2_network_mode_and_overrides(
            explicit_mode,
            has_explicit_overrides,
            proxy_enabled,
            &proxy_url,
        );
        if let Some(map) = raw_overrides {
            for (k, v) in map {
                if let (Some(ch), Some(ov_str)) = (NetworkSourceChannel::from_id(k), v.as_str()) {
                    let ov = match ov_str.trim().to_ascii_lowercase().as_str() {
                        "follow_global" => Some(SourceProxyOverride::FollowGlobal),
                        "direct" | "none" => Some(SourceProxyOverride::Direct),
                        "system" | "auto" => Some(SourceProxyOverride::System),
                        "manual" | "custom" => Some(SourceProxyOverride::Manual),
                        _ => None,
                    };
                    if let Some(ov) = ov {
                        source_overrides.insert(ch, ov);
                    }
                }
            }
        }

        Self {
            global_mode,
            proxy_url,
            source_overrides,
            test_loopback,
        }
    }

    pub fn load_from_app_data_dir(app_data_dir: &std::path::Path) -> Self {
        let path = app_data_dir.join("network-settings.json");
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let Ok(doc) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return Self::default();
        };
        Self::from_json_value(&doc)
    }

    pub fn load_from_store_path(store_path: &std::path::Path) -> Self {
        let path = store_path.with_file_name("network-settings.json");
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let Ok(doc) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return Self::default();
        };
        Self::from_json_value(&doc)
    }
}

const MAX_PROXY_HOST_BYTES: usize = 253;

/// A validated, credential-free HTTP or HTTPS proxy authority (scheme, host and explicit port).
/// Stored inline so policies stay `Copy` across provider construction.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ManualProxy {
    host: [u8; MAX_PROXY_HOST_BYTES],
    host_len: u8,
    port: u16,
    is_https: bool,
}

impl ManualProxy {
    /// Accepts a DNS name or an IP literal (IPv6 optionally bracketed) and a
    /// nonzero port, defaulting to HTTP.
    pub fn new(host: &str, port: u16) -> Result<Self, &'static str> {
        Self::new_with_scheme("http", host, port)
    }

    /// Accepts `"http"` or `"https"`, a DNS name or an IP literal (IPv6 optionally
    /// bracketed), and a nonzero port.
    pub fn new_with_scheme(scheme: &str, host: &str, port: u16) -> Result<Self, &'static str> {
        let is_https = match scheme.trim().to_ascii_lowercase().as_str() {
            "http" => false,
            "https" => true,
            _ => return Err("unsupported_proxy_scheme"),
        };
        if port == 0 {
            return Err("invalid_proxy_port");
        }
        let trimmed = host.trim();
        let unbracketed = trimmed
            .strip_prefix('[')
            .and_then(|value| value.strip_suffix(']'))
            .unwrap_or(trimmed);
        let normalized = match unbracketed.parse::<std::net::IpAddr>() {
            Ok(address) => address.to_string(),
            Err(_) => normalize_dns_name(trimmed).map_err(|_| "invalid_proxy_host")?,
        };
        if normalized.len() > MAX_PROXY_HOST_BYTES {
            return Err("invalid_proxy_host");
        }
        let mut bytes = [0u8; MAX_PROXY_HOST_BYTES];
        bytes[..normalized.len()].copy_from_slice(normalized.as_bytes());
        Ok(Self {
            host: bytes,
            host_len: normalized.len() as u8,
            port,
            is_https,
        })
    }

    /// Parses a credential-free `http://host:port` or `https://host:port` proxy URL.
    /// Accepts explicit default ports such as `:443` on `https://` and `:80` on `http://`
    /// while still rejecting missing ports and port `0`.
    pub fn from_url(raw: &str) -> Result<Self, &'static str> {
        let trimmed = raw.trim();
        let parsed = url::Url::parse(trimmed).map_err(|_| "invalid_proxy_url")?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err("unsupported_proxy_scheme");
        }
        if !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.path() != "/"
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return Err("invalid_proxy_url");
        }
        let host = parsed.host_str().ok_or("invalid_proxy_host")?;
        let port = extract_explicit_proxy_port(trimmed, &parsed)?;
        Self::new_with_scheme(parsed.scheme(), host, port)
    }

    pub fn host(&self) -> &str {
        std::str::from_utf8(&self.host[..usize::from(self.host_len)])
            .expect("manual proxy host is validated ASCII")
    }

    pub const fn port(&self) -> u16 {
        self.port
    }

    /// The proxy URL for HTTP clients, e.g. `http://proxy.example:8080` or `https://proxy.example:8443`.
    pub fn url(&self) -> String {
        let scheme = if self.is_https { "https" } else { "http" };
        if self.host().contains(':') {
            format!("{scheme}://[{}]:{}", self.host(), self.port)
        } else {
            format!("{scheme}://{}:{}", self.host(), self.port)
        }
    }
}

fn extract_explicit_proxy_port(raw: &str, parsed: &url::Url) -> Result<u16, &'static str> {
    match parsed.port() {
        Some(0) => return Err("invalid_proxy_port"),
        Some(port) => return Ok(port),
        None => {}
    }
    let after_scheme = raw
        .split_once("://")
        .map(|(_, rest)| rest)
        .ok_or("invalid_proxy_url")?;
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let port_suffix = if let Some(after_bracket) = authority.strip_prefix('[') {
        after_bracket
            .split_once("]:")
            .map(|(_, port)| port)
            .ok_or("invalid_proxy_port")?
    } else {
        authority
            .split_once(':')
            .map(|(_, port)| port)
            .ok_or("invalid_proxy_port")?
    };
    let explicit_port = port_suffix
        .parse::<u16>()
        .map_err(|_| "invalid_proxy_port")?;
    if explicit_port == 0 {
        return Err("invalid_proxy_port");
    }
    Ok(explicit_port)
}

impl std::fmt::Debug for ManualProxy {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ManualProxy")
            .field("scheme", &if self.is_https { "https" } else { "http" })
            .field("host", &self.host())
            .field("port", &self.port)
            .finish()
    }
}

/// Bounded, provider-level network configuration shared by control and archive
/// construction. It carries at most one credential-free manual proxy authority;
/// credentials and provider host authority remain owned by provider clients.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProviderNetworkPolicy {
    route: ProxyPolicy,
}

impl From<ProxyPolicy> for ProviderNetworkPolicy {
    fn from(route: ProxyPolicy) -> Self {
        match route {
            ProxyPolicy::System => Self::system(),
            ProxyPolicy::Direct => Self::direct(),
            ProxyPolicy::Manual(proxy) => Self::manual(proxy),
        }
    }
}

impl ProviderNetworkPolicy {
    pub const fn system() -> Self {
        Self {
            route: ProxyPolicy::System,
        }
    }

    pub const fn direct() -> Self {
        Self {
            route: ProxyPolicy::Direct,
        }
    }

    pub const fn manual(proxy: ManualProxy) -> Self {
        Self {
            route: ProxyPolicy::Manual(proxy),
        }
    }

    pub const fn route(self) -> ProxyPolicy {
        self.route
    }
}

pub fn normalize_dns_name(value: &str) -> Result<String, &'static str> {
    let lowered = value.trim().to_ascii_lowercase();
    let normalized = lowered.strip_suffix('.').unwrap_or(&lowered);
    let labels_are_valid = normalized.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    });
    if normalized.is_empty()
        || normalized.len() > 253
        || normalized.ends_with('.')
        || !normalized.is_ascii()
        || !labels_are_valid
    {
        return Err("invalid_dns_name");
    }
    Ok(normalized.to_string())
}

pub fn dns_name_matches(host: &str, allowed: &str) -> bool {
    let Ok(host) = normalize_dns_name(host) else {
        return false;
    };
    let Ok(allowed) = normalize_dns_name(allowed) else {
        return false;
    };
    host == allowed
        || host
            .strip_suffix(&allowed)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_proxy_preserves_http_and_https_schemes() {
        let http = ManualProxy::new_with_scheme("http", "127.0.0.1", 7890).unwrap();
        assert_eq!(http.url(), "http://127.0.0.1:7890");
        let https = ManualProxy::new_with_scheme("https", "proxy.example", 8443).unwrap();
        assert_eq!(https.url(), "https://proxy.example:8443");
        let v6 = ManualProxy::new_with_scheme("HTTPS", "[::1]", 8443).unwrap();
        assert_eq!(v6.url(), "https://[::1]:8443");
        // Explicit default ports (443 on https://, 80 on http://) and single optional trailing root `/`
        // must pass validation and normalize cleanly without trailing slash.
        let https_default = ManualProxy::from_url("https://proxy.example:443").unwrap();
        assert_eq!(https_default.url(), "https://proxy.example:443");
        let http_default = ManualProxy::from_url("http://proxy.example:80").unwrap();
        assert_eq!(http_default.url(), "http://proxy.example:80");
        let http_trailing_slash = ManualProxy::from_url("http://proxy.example:80/").unwrap();
        assert_eq!(http_trailing_slash.url(), "http://proxy.example:80");
        let v6_default = ManualProxy::from_url("https://[::1]:443/").unwrap();
        assert_eq!(v6_default.url(), "https://[::1]:443");
        assert_eq!(
            ManualProxy::from_url("http://my_proxy:7890").unwrap_err(),
            "invalid_proxy_host"
        );
        assert_eq!(
            ManualProxy::from_url("http://proxy.example:80/foo").unwrap_err(),
            "invalid_proxy_url"
        );
        assert_eq!(
            ManualProxy::from_url("https://proxy.example").unwrap_err(),
            "invalid_proxy_port"
        );
        assert_eq!(
            ManualProxy::from_url("http://proxy.example").unwrap_err(),
            "invalid_proxy_port"
        );
        assert_eq!(
            ManualProxy::from_url("http://127.0.0.1:0").unwrap_err(),
            "invalid_proxy_port"
        );
        assert_eq!(
            ManualProxy::from_url("socks5://127.0.0.1:1080").unwrap_err(),
            "unsupported_proxy_scheme"
        );
        assert!(ManualProxy::new_with_scheme("ftp", "proxy.example", 21).is_err());
    }

    #[test]
    fn default_per_channel_routing_is_direct_except_gee_bhoonidhi_and_public_data() {
        let settings = ParsedNetworkProxyFile::default();
        assert_eq!(settings.global_proxy_mode(), GlobalProxyMode::Direct);
        assert_eq!(
            detect_network_scene_preset(&settings),
            Some(NetworkScenePreset::SmartSplit)
        );
        assert_eq!(
            resolve_channel_proxy(&settings, NetworkSourceChannel::Gee),
            ResolvedProxyPolicy::System
        );
        assert_eq!(
            resolve_channel_proxy(&settings, NetworkSourceChannel::Bhoonidhi),
            ResolvedProxyPolicy::System
        );
        assert_eq!(
            resolve_channel_proxy(&settings, NetworkSourceChannel::PublicData),
            ResolvedProxyPolicy::System
        );
        for ch in [
            NetworkSourceChannel::Earthdata,
            NetworkSourceChannel::Cdse,
            NetworkSourceChannel::UsgsM2m,
            NetworkSourceChannel::Dem,
            NetworkSourceChannel::Gacos,
            NetworkSourceChannel::Mpc,
            NetworkSourceChannel::CometLicsar,
        ] {
            assert_eq!(
                resolve_channel_proxy(&settings, ch),
                ResolvedProxyPolicy::Direct,
                "channel {ch:?} must default to direct"
            );
        }
        assert_eq!(
            NetworkSourceChannel::from_url(
                &url::Url::parse(
                    "https://gws-access.jasmin.ac.uk/public/nceo_geohazards/LiCSAR_products/"
                )
                .unwrap()
            ),
            Some(NetworkSourceChannel::CometLicsar)
        );
        assert_eq!(
            NetworkSourceChannel::from_url(
                &url::Url::parse("https://comet.nerc.ac.uk/COMET-LiCS-portal/").unwrap()
            ),
            Some(NetworkSourceChannel::CometLicsar)
        );
    }

    #[test]
    fn manual_proxy_url_can_route_specific_channels_while_global_stays_direct() {
        let doc = serde_json::json!({
            "global_mode": "direct",
            "proxy_url": "http://127.0.0.1:7897",
            "source_overrides": {
                "gee": "manual",
                "bhoonidhi": "manual",
                "earthdata": "follow_global",
                "cdse": "system"
            }
        });
        let settings = ParsedNetworkProxyFile::from_json_value(&doc);
        assert_eq!(
            resolve_channel_proxy(&settings, NetworkSourceChannel::Gee),
            ResolvedProxyPolicy::Manual("http://127.0.0.1:7897".to_owned())
        );
        assert_eq!(
            resolve_channel_proxy(&settings, NetworkSourceChannel::Bhoonidhi),
            ResolvedProxyPolicy::Manual("http://127.0.0.1:7897".to_owned())
        );
        assert_eq!(
            resolve_channel_proxy(&settings, NetworkSourceChannel::Earthdata),
            ResolvedProxyPolicy::Direct
        );
        assert_eq!(
            resolve_channel_proxy(&settings, NetworkSourceChannel::Cdse),
            ResolvedProxyPolicy::System
        );
    }

    #[test]
    fn legacy_two_field_json_preserves_backward_compatibility() {
        // 1. Fresh install (empty JSON) -> smart default (Direct global, System GEE/Bhoonidhi)
        let fresh = ParsedNetworkProxyFile::from_json_value(&serde_json::json!({}));
        assert_eq!(fresh.global_proxy_mode(), GlobalProxyMode::Direct);
        assert_eq!(
            resolve_channel_proxy(&fresh, NetworkSourceChannel::Gee),
            ResolvedProxyPolicy::System
        );
        assert_eq!(
            resolve_channel_proxy(&fresh, NetworkSourceChannel::Bhoonidhi),
            ResolvedProxyPolicy::System
        );
        assert_eq!(
            resolve_channel_proxy(&fresh, NetworkSourceChannel::Earthdata),
            ResolvedProxyPolicy::Direct
        );

        // 2. Legacy default system proxy (`proxy_enabled: true`, empty `proxy_url`) -> smart default
        let legacy_system = ParsedNetworkProxyFile::from_json_value(&serde_json::json!({
            "proxy_enabled": true,
            "proxy_url": ""
        }));
        assert_eq!(legacy_system.global_proxy_mode(), GlobalProxyMode::Direct);
        assert_eq!(
            resolve_channel_proxy(&legacy_system, NetworkSourceChannel::Gee),
            ResolvedProxyPolicy::System
        );
        assert_eq!(
            resolve_channel_proxy(&legacy_system, NetworkSourceChannel::Bhoonidhi),
            ResolvedProxyPolicy::System
        );
        assert_eq!(
            resolve_channel_proxy(&legacy_system, NetworkSourceChannel::Cdse),
            ResolvedProxyPolicy::Direct
        );

        // 3. Legacy explicit manual proxy -> ALL channels keep using configured manual proxy
        let legacy_manual = serde_json::json!({
            "proxy_enabled": true,
            "proxy_url": "http://127.0.0.1:7890"
        });
        let parsed = ParsedNetworkProxyFile::from_json_value(&legacy_manual);
        assert_eq!(parsed.global_proxy_mode(), GlobalProxyMode::Manual);
        for ch in NetworkSourceChannel::ALL {
            assert_eq!(
                resolve_channel_proxy(&parsed, ch),
                ResolvedProxyPolicy::Manual("http://127.0.0.1:7890".to_owned()),
                "legacy explicit manual must keep {ch:?} on manual proxy"
            );
        }

        // 4. Legacy explicit direct -> ALL channels stay Direct (do not flip GEE/Bhoonidhi)
        let legacy_direct = serde_json::json!({
            "proxy_enabled": false,
            "proxy_url": ""
        });
        let parsed_direct = ParsedNetworkProxyFile::from_json_value(&legacy_direct);
        assert_eq!(parsed_direct.global_proxy_mode(), GlobalProxyMode::Direct);
        for ch in NetworkSourceChannel::ALL {
            assert_eq!(
                resolve_channel_proxy(&parsed_direct, ch),
                ResolvedProxyPolicy::Direct,
                "legacy explicit direct must keep {ch:?} direct"
            );
        }

        // 5. Port 0 is rejected by ManualProxy::from_url
        assert_eq!(
            ManualProxy::from_url("http://127.0.0.1:0").unwrap_err(),
            "invalid_proxy_port"
        );
    }

    #[test]
    fn overseas_boundary_proxy_routes_system_on_direct_and_honors_manual() {
        let fresh = ParsedNetworkProxyFile::from_json_value(&serde_json::json!({}));
        assert_eq!(
            resolve_overseas_boundary_proxy(&fresh),
            ResolvedProxyPolicy::System
        );

        let system = ParsedNetworkProxyFile::from_json_value(&serde_json::json!({
            "global_mode": "system",
            "proxy_enabled": true,
            "source_overrides": {
                "earthdata": "follow_global"
            }
        }));
        assert_eq!(system.global_proxy_mode(), GlobalProxyMode::System);
        assert_eq!(
            resolve_overseas_boundary_proxy(&system),
            ResolvedProxyPolicy::System
        );

        let manual = ParsedNetworkProxyFile::from_json_value(&serde_json::json!({
            "global_mode": "manual",
            "proxy_enabled": true,
            "proxy_url": "http://127.0.0.1:7897"
        }));
        assert_eq!(
            resolve_overseas_boundary_proxy(&manual),
            ResolvedProxyPolicy::Manual("http://127.0.0.1:7897".to_owned())
        );

        let invalid_manual = ParsedNetworkProxyFile::from_json_value(&serde_json::json!({
            "global_mode": "manual",
            "proxy_enabled": true,
            "proxy_url": "not-a-proxy-url"
        }));
        assert_eq!(
            resolve_overseas_boundary_proxy(&invalid_manual),
            ResolvedProxyPolicy::System
        );
    }

    #[test]
    fn gem15_routes_to_gee_and_huggingface_github_route_to_public_data() {
        for id in [
            "gem15",
            "GEM15_PUBLIC",
            "gem15_dtm",
            "gem15_dsm",
            "dem.gem15-dtm.v1",
            "dem.gem15-dsm.v1",
            "science.gee.gem-15.v1",
        ] {
            assert_eq!(
                NetworkSourceChannel::from_id(id),
                Some(NetworkSourceChannel::Gee),
                "id {id} must route to Gee channel"
            );
        }
        for gcs_host in [
            "storage.googleapis.com",
            "earthengine-stac.storage.googleapis.com",
            "earthengine.googleapis.com",
        ] {
            let parsed_url = url::Url::parse(&format!("https://{gcs_host}/")).unwrap();
            assert_eq!(
                NetworkSourceChannel::from_url(&parsed_url),
                Some(NetworkSourceChannel::Gee),
                "host {gcs_host} must route to Gee channel"
            );
        }

        for id in [
            "public_data",
            "fabdem",
            "FABDEM_PUBLIC",
            "dem.fabdem.v1",
            "gem_active_faults",
            "gaf_db",
            "geodesy.gem.active-faults.v1",
        ] {
            assert_eq!(
                NetworkSourceChannel::from_id(id),
                Some(NetworkSourceChannel::PublicData),
                "id {id} must route to PublicData channel"
            );
        }
        for bucket_host in [
            "huggingface.co",
            "cdn-lfs.huggingface.co",
            "cdn-lfs-us-1.huggingface.co",
            "cas-bridge.xethub.hf.co",
            "github.com",
            "raw.githubusercontent.com",
            "objects.githubusercontent.com",
            "release-assets.githubusercontent.com",
        ] {
            let parsed_url = url::Url::parse(&format!("https://{bucket_host}/")).unwrap();
            assert_eq!(
                NetworkSourceChannel::from_url(&parsed_url),
                Some(NetworkSourceChannel::PublicData),
                "host {bucket_host} must route to PublicData channel"
            );
        }
    }

    #[test]
    fn upgrading_saved_9_channel_json_preserves_overrides_and_defaults_public_data_to_system() {
        let saved_v013 = serde_json::json!({
            "proxy_enabled": false,
            "proxy_url": "http://127.0.0.1:7890",
            "global_mode": "direct",
            "source_overrides": {
                "gee": "system",
                "bhoonidhi": "direct",
                "earthdata": "follow_global",
                "cdse": "manual",
                "usgs_m2m": "follow_global",
                "dem": "follow_global",
                "gacos": "follow_global",
                "mpc": "follow_global",
                "comet_licsar": "system"
            }
        });
        let upgraded = ParsedNetworkProxyFile::from_json_value(&saved_v013);
        assert_eq!(
            resolve_channel_proxy(&upgraded, NetworkSourceChannel::Bhoonidhi),
            ResolvedProxyPolicy::Direct
        );
        assert_eq!(
            resolve_channel_proxy(&upgraded, NetworkSourceChannel::Cdse),
            ResolvedProxyPolicy::Manual("http://127.0.0.1:7890".to_owned())
        );
        assert_eq!(
            resolve_channel_proxy(&upgraded, NetworkSourceChannel::CometLicsar),
            ResolvedProxyPolicy::System
        );
        assert_eq!(
            resolve_channel_proxy(&upgraded, NetworkSourceChannel::PublicData),
            ResolvedProxyPolicy::System
        );
        assert_eq!(detect_network_scene_preset(&upgraded), None);
    }

    #[test]
    fn scene_presets_apply_and_ai_model_proxy_stays_independent_of_direct_defaults() {
        for preset in [
            NetworkScenePreset::SmartSplit,
            NetworkScenePreset::AllSystem,
            NetworkScenePreset::AllDirect,
        ] {
            let (mode, overrides) = preset_mode_and_overrides(preset);
            let settings = ParsedNetworkProxyFile {
                global_mode: mode,
                proxy_url: String::new(),
                source_overrides: overrides,
                test_loopback: false,
            };
            assert_eq!(detect_network_scene_preset(&settings), Some(preset));
            match preset {
                NetworkScenePreset::SmartSplit => {
                    for ch in NetworkSourceChannel::ALL {
                        let expected = match ch {
                            NetworkSourceChannel::Gee
                            | NetworkSourceChannel::Bhoonidhi
                            | NetworkSourceChannel::PublicData => ResolvedProxyPolicy::System,
                            _ => ResolvedProxyPolicy::Direct,
                        };
                        assert_eq!(resolve_channel_proxy(&settings, ch), expected);
                    }
                }
                NetworkScenePreset::AllSystem => {
                    for ch in NetworkSourceChannel::ALL {
                        assert_eq!(
                            resolve_channel_proxy(&settings, ch),
                            ResolvedProxyPolicy::System
                        );
                    }
                }
                NetworkScenePreset::AllDirect => {
                    for ch in NetworkSourceChannel::ALL {
                        assert_eq!(
                            resolve_channel_proxy(&settings, ch),
                            ResolvedProxyPolicy::Direct
                        );
                    }
                }
            }
            assert_eq!(
                resolve_ai_model_proxy(&settings),
                ResolvedProxyPolicy::System
            );
        }

        let manual = ParsedNetworkProxyFile {
            global_mode: GlobalProxyMode::Manual,
            proxy_url: "http://127.0.0.1:7890".to_owned(),
            source_overrides: all_follow_global_source_overrides(),
            test_loopback: false,
        };
        assert_eq!(
            resolve_ai_model_proxy(&manual),
            ResolvedProxyPolicy::Manual("http://127.0.0.1:7890".to_owned())
        );
    }

    #[test]
    fn google_oauth_and_gee_api_hosts_route_to_gee_system_proxy_under_smart_split() {
        let (mode, overrides) = preset_mode_and_overrides(NetworkScenePreset::SmartSplit);
        let settings = ParsedNetworkProxyFile {
            global_mode: mode,
            proxy_url: String::new(),
            source_overrides: overrides,
            test_loopback: false,
        };
        assert_eq!(settings.global_mode, GlobalProxyMode::Direct);
        for raw_url in [
            "https://oauth2.googleapis.com/token",
            "https://accounts.google.com/o/oauth2/auth",
            "https://www.googleapis.com/oauth2/v3/tokeninfo",
            "https://earthengine.googleapis.com/v1/projects/demo/algorithms",
            "https://earthengine-highvolume.googleapis.com/v1/projects/demo/image:computePixels",
            "https://storage.googleapis.com/earthengine-public/assets/demo",
            "https://custom-service.googleapis.com/v1/demo",
        ] {
            let parsed = url::Url::parse(raw_url).expect("valid Google URL");
            let channel = NetworkSourceChannel::from_url(&parsed);
            assert_eq!(
                channel,
                Some(NetworkSourceChannel::Gee),
                "{raw_url} must route to NetworkSourceChannel::Gee"
            );
            assert_eq!(
                resolve_channel_proxy(&settings, channel.unwrap()),
                ResolvedProxyPolicy::System,
                "{raw_url} must inherit System proxy under SmartSplit even when global default is Direct"
            );
        }
    }

    #[test]
    fn legacy_system_auto_configs_without_overrides_auto_migrate_to_smart_split() {
        // Legacy v0.1.x configs that lacked `source_overrides` and had empty
        // `proxy_url` with `mode` / `proxy_mode` / `global_mode` set to
        // `"auto"` or `"system"` must auto-migrate cleanly to Smart Split.
        for legacy_doc in [
            serde_json::json!({ "mode": "auto", "proxy_url": "" }),
            serde_json::json!({ "mode": "system", "proxy_url": "" }),
            serde_json::json!({ "proxy_mode": "auto", "proxy_url": "" }),
            serde_json::json!({ "proxy_mode": "system", "proxy_enabled": true, "proxy_url": "" }),
            serde_json::json!({ "global_mode": "auto", "proxy_url": "" }),
            serde_json::json!({ "global_mode": "system", "proxy_enabled": true, "proxy_url": "" }),
            serde_json::json!({ "proxy_enabled": true, "proxy_url": "" }),
            serde_json::json!({ "proxy_enabled": true, "proxy_url": "", "source_overrides": {} }),
            serde_json::json!({ "mode": "auto", "proxy_url": "", "source_overrides": {} }),
            serde_json::json!({ "mode": " AUTO ", "proxy_url": "", "source_overrides": {} }),
            serde_json::json!({ "mode": "system", "proxy_url": "", "source_overrides": {} }),
            serde_json::json!({ "proxy_mode": "auto", "proxy_url": "", "source_overrides": {} }),
            serde_json::json!({ "global_mode": "auto", "proxy_url": "", "source_overrides": {} }),
            serde_json::json!({ "global_mode": "system", "proxy_enabled": true, "proxy_url": "", "source_overrides": {} }),
        ] {
            let parsed = ParsedNetworkProxyFile::from_json_value(&legacy_doc);
            assert_eq!(
                parsed.global_proxy_mode(),
                GlobalProxyMode::Direct,
                "legacy doc {legacy_doc} must auto-migrate global_mode to Direct (Smart Split)"
            );
            assert_eq!(
                detect_network_scene_preset(&parsed),
                Some(NetworkScenePreset::SmartSplit),
                "legacy doc {legacy_doc} must resolve to SmartSplit preset"
            );
            for direct_ch in [
                NetworkSourceChannel::Earthdata,
                NetworkSourceChannel::Cdse,
                NetworkSourceChannel::UsgsM2m,
                NetworkSourceChannel::Dem,
                NetworkSourceChannel::Gacos,
                NetworkSourceChannel::Mpc,
                NetworkSourceChannel::CometLicsar,
            ] {
                assert_eq!(
                    resolve_channel_proxy(&parsed, direct_ch),
                    ResolvedProxyPolicy::Direct,
                    "legacy doc {legacy_doc} must route {direct_ch:?} Direct"
                );
            }
            for system_ch in [
                NetworkSourceChannel::Gee,
                NetworkSourceChannel::Bhoonidhi,
                NetworkSourceChannel::PublicData,
            ] {
                assert_eq!(
                    resolve_channel_proxy(&parsed, system_ch),
                    ResolvedProxyPolicy::System,
                    "legacy doc {legacy_doc} must keep {system_ch:?} on System"
                );
            }
        }

        // Explicit new-UI "All System Proxy" preset (writes `global_mode: "system"`
        // plus `source_overrides`) MUST be preserved as AllSystem.
        let all_system_doc = serde_json::json!({
            "proxy_enabled": true,
            "proxy_url": "",
            "global_mode": "system",
            "source_overrides": {
                "gee": "follow_global",
                "bhoonidhi": "follow_global",
                "public_data": "follow_global",
                "earthdata": "follow_global",
                "cdse": "follow_global",
                "usgs_m2m": "follow_global",
                "dem": "follow_global",
                "gacos": "follow_global",
                "mpc": "follow_global",
                "comet_licsar": "follow_global"
            }
        });
        let all_system = ParsedNetworkProxyFile::from_json_value(&all_system_doc);
        assert_eq!(all_system.global_proxy_mode(), GlobalProxyMode::System);
        assert_eq!(
            detect_network_scene_preset(&all_system),
            Some(NetworkScenePreset::AllSystem)
        );
        for ch in NetworkSourceChannel::ALL {
            assert_eq!(
                resolve_channel_proxy(&all_system, ch),
                ResolvedProxyPolicy::System
            );
        }

        // Explicit manual proxy_url without `source_overrides` MUST be preserved across all channels.
        for manual_doc in [
            serde_json::json!({ "mode": "manual", "proxy_url": "http://127.0.0.1:7890" }),
            serde_json::json!({ "proxy_mode": "manual", "proxy_url": "http://127.0.0.1:7890" }),
            serde_json::json!({ "global_mode": "manual", "proxy_url": "http://127.0.0.1:7890" }),
            serde_json::json!({ "mode": "manual", "proxy_url": "http://127.0.0.1:7890", "source_overrides": {} }),
            serde_json::json!({ "proxy_enabled": true, "proxy_url": "http://127.0.0.1:7890", "source_overrides": {} }),
        ] {
            let parsed = ParsedNetworkProxyFile::from_json_value(&manual_doc);
            assert_eq!(parsed.global_proxy_mode(), GlobalProxyMode::Manual);
            for ch in NetworkSourceChannel::ALL {
                assert_eq!(
                    resolve_channel_proxy(&parsed, ch),
                    ResolvedProxyPolicy::Manual("http://127.0.0.1:7890".to_owned()),
                    "manual doc {manual_doc} must preserve Manual for {ch:?}"
                );
            }
        }

        // Explicit `system` with a non-empty `proxy_url` is NOT silently downgraded to Direct.
        let system_with_url = ParsedNetworkProxyFile::from_json_value(&serde_json::json!({
            "global_mode": "system",
            "proxy_url": "http://127.0.0.1:7890"
        }));
        assert_eq!(system_with_url.global_proxy_mode(), GlobalProxyMode::System);

        // Explicit `direct` without `source_overrides` MUST keep all channels Direct
        // (even if a stale `http_proxy` field is present).
        for direct_doc in [
            serde_json::json!({ "mode": "direct", "proxy_url": "" }),
            serde_json::json!({ "proxy_mode": "direct" }),
            serde_json::json!({ "global_mode": "direct", "proxy_url": "" }),
            serde_json::json!({ "mode": "direct", "http_proxy": "http://127.0.0.1:7897" }),
            serde_json::json!({ "mode": "direct", "proxy_url": "", "source_overrides": {} }),
            serde_json::json!({ "proxy_enabled": false, "proxy_url": "", "source_overrides": {} }),
            serde_json::json!({ "global_mode": null, "mode": "direct", "proxy_url": "" }),
            serde_json::json!({ "global_mode": null, "mode": " Direct ", "proxy_url": "" }),
        ] {
            let parsed = ParsedNetworkProxyFile::from_json_value(&direct_doc);
            assert_eq!(parsed.global_proxy_mode(), GlobalProxyMode::Direct);
            assert_eq!(
                detect_network_scene_preset(&parsed),
                Some(NetworkScenePreset::AllDirect),
                "explicit direct doc {direct_doc} must keep all channels Direct"
            );
        }

        // Invalid non-null mode fields or non-object `source_overrides` fail closed to
        // `ParsedNetworkProxyFile::default()` without adopting a potentially corrupt `proxy_url`.
        for invalid_doc in [
            serde_json::json!({ "mode": "bogus_invalid", "proxy_enabled": true, "proxy_url": "http://127.0.0.1:7890" }),
            serde_json::json!({ "mode": "auto", "proxy_mode": "bogus", "proxy_url": "http://127.0.0.1:7890" }),
            serde_json::json!({ "global_mode": "", "proxy_enabled": true, "proxy_url": "http://127.0.0.1:7890" }),
            serde_json::json!({ "global_mode": 42, "proxy_enabled": true, "proxy_url": "http://127.0.0.1:7890" }),
            serde_json::json!({ "source_overrides": "bad", "proxy_enabled": true, "proxy_url": "http://127.0.0.1:7890" }),
            serde_json::json!({ "source_overrides": [], "proxy_enabled": true, "proxy_url": "http://127.0.0.1:7890" }),
            serde_json::json!("not-an-object"),
        ] {
            let parsed = ParsedNetworkProxyFile::from_json_value(&invalid_doc);
            assert_eq!(
                parsed,
                ParsedNetworkProxyFile::default(),
                "invalid doc {invalid_doc} must fail closed to default"
            );
        }
    }
}
