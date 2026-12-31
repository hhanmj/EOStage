//! Pure-Rust WSL2 domain helpers for Dockerless Windows ISCE3 execution:
//! - Deterministic bidirectional `Wsl2PathTranslator` (Windows <-> DrvFS & ext4 QC -> UNC)
//! - Defensive UTF-16LE / UTF-8 `wsl.exe` output decoder (`decode_wsl_output`)
//! - Structured `wsl --status` & `wsl --list --verbose` preflight parsers
//! - Kernel-level `bubblewrap` (`bwrap`) sandbox argv builder with Zone-R RO enforcement
//!
//! Compiles unconditionally on macOS, Linux, and Windows so full adversarial
//! unit and contract tests run on every CI platform.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::compute_target::{
    is_blocked_runtime_env_key, is_valid_strict_identifier, validate_abs_posix_path, NetworkPolicy,
};
use crate::geo_compute::is_blocked_env_key;
use crate::remote_transport::is_untrusted_temp_posix_path;

pub const DEFAULT_WSL2_DISTRO_NAME: &str = "EOStage-ISCE3";
pub const DEFAULT_WSL2_TARGET_ID: &str = "local_wsl2:EOStage-ISCE3";
pub const DEFAULT_WSL2_USER: &str = "eostage";
pub const DEFAULT_WSL2_WORK_ROOT_POSIX: &str = "/var/eostage";
pub const DEFAULT_WSL2_CONDA_ENV_DIR: &str = "/opt/eostage-env";
pub const MIN_WSL2_KERNEL_VERSION: (u32, u32, u32) = (5, 15, 0);

pub const WSL2_REQUIRES_WINDOWS_HOST_CODE: &str = "WSL2_REQUIRES_WINDOWS_HOST";
pub const WSL2_NOT_ENABLED_CODE: &str = "WSL2_NOT_ENABLED";
pub const WSL2_VERSION_1_UNSUPPORTED_CODE: &str = "WSL2_VERSION_1_UNSUPPORTED";
pub const WSL2_KERNEL_TOO_OLD_CODE: &str = "WSL2_KERNEL_TOO_OLD";
pub const WSL2_DISTRO_NOT_INSTALLED_CODE: &str = "WSL2_DISTRO_NOT_INSTALLED";

const MAX_WSL2_PATH_BYTES: usize = 4096;
const MAX_DISTRO_NAME_LEN: usize = 64;
const MAX_BWRAP_COMMAND_ARGS: usize = 64;
const MAX_BWRAP_ARG_BYTES: usize = 4096;
const MAX_BWRAP_ZONE_R_MOUNTS: usize = 32;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum Wsl2PathError {
    #[error("path is empty")]
    Empty,
    #[error("path exceeds maximum length of {0} bytes")]
    TooLong(usize),
    #[error("path contains NUL byte")]
    NullByte,
    #[error("path contains control characters")]
    ControlCharacter,
    #[error("path contains disallowed shell metacharacter")]
    ShellMetacharacter,
    #[error("path contains traversal segment '..'")]
    PathTraversal,
    #[error("UNC network path is disallowed: {0}")]
    UncPathDisallowed(String),
    #[error("Windows device path is disallowed: {0}")]
    DevicePathDisallowed(String),
    #[error("invalid Windows drive letter: {0}")]
    InvalidDriveLetter(String),
    #[error("path contains reserved Windows device stem: {0}")]
    ReservedWindowsDeviceName(String),
    #[error("invalid DrvFS mount path: {0}")]
    InvalidDrvFsPath(String),
    #[error("invalid WSL2 distro name: {0}")]
    InvalidDistroName(String),
    #[error("path is outside confined WSL2 QC output root: {0}")]
    OutsideConfinedRoot(String),
    #[error("sandbox policy rejected mount or argument: {0}")]
    SandboxPolicyRejected(String),
    #[error("invalid path format: {0}")]
    InvalidFormat(String),
}

/// Validates a WSL2 distribution name against `^[A-Za-z0-9._-]{1,64}$`,
/// additionally rejecting `.`, `..`, and leading `-` to prevent CLI flag
/// injection (`wsl.exe -d <name>`) and UNC path traversal.
pub fn validate_wsl2_distro_name(name: &str) -> Result<(), Wsl2PathError> {
    if name.is_empty()
        || name.len() > MAX_DISTRO_NAME_LEN
        || name == "."
        || name == ".."
        || name.starts_with('-')
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(Wsl2PathError::InvalidDistroName(name.to_owned()));
    }
    Ok(())
}

/// Checks whether a path segment's stem matches a reserved Windows DOS device
/// name (`CON`, `PRN`, `AUX`, `NUL`, `COM0..=9`, `LPT0..=9`, Latin-1 superscript
/// `COM¹..³` / `LPT¹..³`, `CONIN$`, `CONOUT$`), trimming trailing spaces both
/// on the full segment and before the first dot (matching Win32 `RtlIsDosDeviceName_U`).
pub fn is_reserved_windows_device_stem(segment: &str) -> bool {
    let trimmed = segment.trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        return false;
    }
    let stem = trimmed
        .split('.')
        .next()
        .unwrap_or(trimmed)
        .trim_end_matches(' ');
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "CONIN$"
            | "CONOUT$"
            | "COM0"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "COM\u{00B9}"
            | "COM\u{00B2}"
            | "COM\u{00B3}"
            | "LPT0"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
            | "LPT\u{00B9}"
            | "LPT\u{00B2}"
            | "LPT\u{00B3}"
    )
}

fn contains_disallowed_path_metachar(s: &str) -> bool {
    s.bytes().any(|b| {
        matches!(
            b,
            b';' | b'|'
                | b'&'
                | b'`'
                | b'$'
                | b'<'
                | b'>'
                | b'('
                | b')'
                | b'\''
                | b'"'
                | b'!'
                | b'*'
                | b'?'
                | b'{'
                | b'}'
                | b'%'
                | b'\n'
                | b'\r'
        )
    })
}

fn reject_common_raw_hazards(raw: &str) -> Result<(), Wsl2PathError> {
    if raw.is_empty() {
        return Err(Wsl2PathError::Empty);
    }
    if raw.len() > MAX_WSL2_PATH_BYTES {
        return Err(Wsl2PathError::TooLong(MAX_WSL2_PATH_BYTES));
    }
    if raw.contains('\0') {
        return Err(Wsl2PathError::NullByte);
    }
    if raw
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(Wsl2PathError::ControlCharacter);
    }
    Ok(())
}

fn validate_path_segment(seg: &str) -> Result<(), Wsl2PathError> {
    if seg.is_empty() {
        return Err(Wsl2PathError::InvalidFormat(
            "empty path segment (redundant separator)".to_owned(),
        ));
    }
    if seg == ".." {
        return Err(Wsl2PathError::PathTraversal);
    }
    if seg == "." {
        return Err(Wsl2PathError::InvalidFormat(
            "dot segment '.' is not permitted in canonical WSL2 paths".to_owned(),
        ));
    }
    if seg.contains(':') {
        return Err(Wsl2PathError::InvalidFormat(format!(
            "colon ':' is not permitted inside path segment '{seg}'"
        )));
    }
    if seg.ends_with('.') || seg.ends_with(' ') {
        return Err(Wsl2PathError::InvalidFormat(format!(
            "trailing dot or space is not permitted in path segment '{seg}'"
        )));
    }
    if is_reserved_windows_device_stem(seg) {
        return Err(Wsl2PathError::ReservedWindowsDeviceName(seg.to_owned()));
    }
    Ok(())
}

/// Returns `true` if `path` is `/mnt` or resides underneath `/mnt/`.
pub fn is_drvfs_path(path: &str) -> bool {
    let norm = path.trim_end_matches('/');
    norm == "/mnt" || norm.starts_with("/mnt/")
}

/// Returns `true` if `path` is a valid DrvFS path pointing to a concrete
/// subdirectory or file beneath `/mnt/<single_ascii_drive>/...` (NEVER bare
/// `/mnt` or bare drive root `/mnt/<drive>`).
pub fn is_valid_drvfs_subpath(path: &str) -> bool {
    if Wsl2PathTranslator::drvfs_to_windows(path).is_err() {
        return false;
    }
    let Some(rest) = path.strip_prefix("/mnt/") else {
        return false;
    };
    let trimmed = rest.trim_end_matches('/');
    match trimmed.split_once('/') {
        Some((drive, tail)) => drive.len() == 1 && !tail.is_empty(),
        None => false,
    }
}

/// Pure-Rust, deterministic bidirectional path translator between Windows host
/// paths, WSL2 DrvFS mounts (`/mnt/<drive>/...`), and confined WSL2 ext4 QC
/// output UNC paths (`\\wsl.localhost\<distro>\var\eostage\runs\<run_id>\qc\...`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wsl2PathTranslator {
    pinned_distro: String,
}

impl Default for Wsl2PathTranslator {
    fn default() -> Self {
        Self {
            pinned_distro: DEFAULT_WSL2_DISTRO_NAME.to_owned(),
        }
    }
}

impl Wsl2PathTranslator {
    pub fn default_eostage() -> Self {
        Self::default()
    }

    pub fn new(distro_name: impl Into<String>) -> Result<Self, Wsl2PathError> {
        let distro_name = distro_name.into();
        validate_wsl2_distro_name(&distro_name)?;
        Ok(Self {
            pinned_distro: distro_name,
        })
    }

    pub fn pinned_distro(&self) -> &str {
        &self.pinned_distro
    }

    /// Translates a Windows host path (e.g. `D:\SAR\NISAR\frame_042` or
    /// `\\?\D:\SAR\NISAR\frame_042`) into a WSL2 DrvFS POSIX path
    /// (`/mnt/d/SAR/NISAR/frame_042`).
    pub fn windows_to_drvfs(win_path: &str) -> Result<String, Wsl2PathError> {
        reject_common_raw_hazards(win_path)?;

        // Check device and UNC prefixes before metachar scanning because verbatim `\\?\`
        // legitimately contains `?`.
        if win_path.starts_with(r"\\.\")
            || win_path.starts_with("//./")
            || win_path.starts_with(r"\??\")
        {
            return Err(Wsl2PathError::DevicePathDisallowed(win_path.to_owned()));
        }

        let stripped = if let Some(after_verbatim) = win_path.strip_prefix(r"\\?\") {
            let upper_prefix: String = after_verbatim.chars().take(4).collect();
            if upper_prefix.eq_ignore_ascii_case(r"UNC\")
                || upper_prefix.eq_ignore_ascii_case("UNC/")
            {
                return Err(Wsl2PathError::UncPathDisallowed(win_path.to_owned()));
            }
            let mut chars = after_verbatim.chars();
            let has_drive_prefix = matches!(
                (chars.next(), chars.next(), chars.next()),
                (Some(d), Some(':'), Some('\\' | '/')) if d.is_ascii_alphabetic()
            );
            if !has_drive_prefix {
                return Err(Wsl2PathError::DevicePathDisallowed(win_path.to_owned()));
            }
            after_verbatim
        } else if win_path.starts_with(r"\\") || win_path.starts_with("//") {
            return Err(Wsl2PathError::UncPathDisallowed(win_path.to_owned()));
        } else {
            win_path
        };

        if contains_disallowed_path_metachar(stripped) {
            return Err(Wsl2PathError::ShellMetacharacter);
        }

        let mut chars = stripped.chars();
        let Some(drive_ch) = chars.next() else {
            return Err(Wsl2PathError::Empty);
        };
        let Some(colon_ch) = chars.next() else {
            return Err(Wsl2PathError::InvalidDriveLetter(stripped.to_owned()));
        };
        if colon_ch != ':' {
            return Err(Wsl2PathError::InvalidDriveLetter(stripped.to_owned()));
        }
        if !drive_ch.is_ascii_alphabetic() {
            return Err(Wsl2PathError::InvalidDriveLetter(drive_ch.to_string()));
        }
        let rest = chars.as_str();
        let Some(after_root_sep) = rest.strip_prefix('\\').or_else(|| rest.strip_prefix('/'))
        else {
            return Err(Wsl2PathError::InvalidFormat(
                "Windows path must be drive-absolute (e.g. D:\\SAR\\...)".to_owned(),
            ));
        };

        let drive_lower = drive_ch.to_ascii_lowercase();
        if after_root_sep.is_empty() {
            return Ok(format!("/mnt/{drive_lower}"));
        }

        let trimmed_tail = after_root_sep
            .strip_suffix('\\')
            .or_else(|| after_root_sep.strip_suffix('/'))
            .unwrap_or(after_root_sep);
        if trimmed_tail.is_empty() {
            // Multiple trailing separators after root (e.g. `D:\\`).
            return Err(Wsl2PathError::InvalidFormat(
                "redundant separator after Windows drive root".to_owned(),
            ));
        }

        let mut segments = Vec::new();
        for seg in trimmed_tail.split(['\\', '/']) {
            validate_path_segment(seg)?;
            segments.push(seg);
        }
        Ok(format!("/mnt/{drive_lower}/{}", segments.join("/")))
    }

    /// Translates a WSL2 DrvFS POSIX path (`/mnt/d/SAR/NISAR/frame_042`) back
    /// into a canonical Windows path (`D:\SAR\NISAR\frame_042`).
    pub fn drvfs_to_windows(wsl_path: &str) -> Result<String, Wsl2PathError> {
        reject_common_raw_hazards(wsl_path)?;
        if contains_disallowed_path_metachar(wsl_path) {
            return Err(Wsl2PathError::ShellMetacharacter);
        }
        if wsl_path.contains('\\') {
            return Err(Wsl2PathError::InvalidDrvFsPath(
                "DrvFS POSIX path must not contain backslashes".to_owned(),
            ));
        }
        let Some(after_mnt) = wsl_path.strip_prefix("/mnt/") else {
            return Err(Wsl2PathError::InvalidDrvFsPath(wsl_path.to_owned()));
        };
        if after_mnt.is_empty() {
            return Err(Wsl2PathError::InvalidDrvFsPath(wsl_path.to_owned()));
        }

        let (drive_seg, tail_opt) = match after_mnt.split_once('/') {
            Some((d, t)) => (d, Some(t)),
            None => (after_mnt, None),
        };
        let mut drive_chars = drive_seg.chars();
        let (Some(drive_ch), None) = (drive_chars.next(), drive_chars.next()) else {
            return Err(Wsl2PathError::InvalidDriveLetter(drive_seg.to_owned()));
        };
        if !drive_ch.is_ascii_alphabetic() {
            return Err(Wsl2PathError::InvalidDriveLetter(drive_seg.to_owned()));
        }
        let drive_upper = drive_ch.to_ascii_uppercase();

        let Some(tail) = tail_opt else {
            return Ok(format!("{drive_upper}:\\"));
        };
        if tail.is_empty() {
            return Ok(format!("{drive_upper}:\\"));
        }
        let trimmed_tail = tail.strip_suffix('/').unwrap_or(tail);
        if trimmed_tail.is_empty() {
            return Err(Wsl2PathError::InvalidDrvFsPath(
                "redundant separator after DrvFS drive mount".to_owned(),
            ));
        }

        let mut segments = Vec::new();
        for seg in trimmed_tail.split('/') {
            validate_path_segment(seg)?;
            segments.push(seg);
        }
        Ok(format!("{drive_upper}:\\{}", segments.join("\\")))
    }

    /// Translates a WSL2 ext4 QC output path strictly confined under
    /// `/var/eostage/runs/<run_id>/qc` into a Windows `\\wsl.localhost\...` UNC
    /// path pinned to `self.pinned_distro`.
    pub fn ext4_qc_to_windows_unc(
        &self,
        wsl_path: &str,
        run_id: &str,
    ) -> Result<String, Wsl2PathError> {
        validate_wsl2_distro_name(&self.pinned_distro)?;
        if !is_valid_strict_identifier(run_id) || run_id == "." || run_id == ".." {
            return Err(Wsl2PathError::InvalidFormat(format!(
                "invalid run_id '{run_id}'"
            )));
        }
        reject_common_raw_hazards(wsl_path)?;
        if contains_disallowed_path_metachar(wsl_path) {
            return Err(Wsl2PathError::ShellMetacharacter);
        }
        if !wsl_path.starts_with('/') || wsl_path.contains('\\') {
            return Err(Wsl2PathError::InvalidFormat(
                "WSL ext4 path must be an absolute POSIX path without backslashes".to_owned(),
            ));
        }
        let trimmed = wsl_path.strip_suffix('/').unwrap_or(wsl_path);
        if trimmed.is_empty() || trimmed == "/" {
            return Err(Wsl2PathError::OutsideConfinedRoot(wsl_path.to_owned()));
        }

        let mut segments = Vec::new();
        for seg in trimmed[1..].split('/') {
            validate_path_segment(seg)?;
            segments.push(seg);
        }

        // Strict confinement: `/var/eostage/runs/<run_id>/qc` or descendant.
        if segments.len() < 5
            || segments[0] != "var"
            || segments[1] != "eostage"
            || segments[2] != "runs"
            || segments[3] != run_id
            || segments[4] != "qc"
        {
            return Err(Wsl2PathError::OutsideConfinedRoot(wsl_path.to_owned()));
        }

        Ok(format!(
            r"\\wsl.localhost\{}\{}",
            self.pinned_distro,
            segments.join("\\")
        ))
    }
}

// ---------------------------------------------------------------------------
// Defensive UTF-16LE / UTF-8 Decoder for `wsl.exe` stdout/stderr
// ---------------------------------------------------------------------------

/// Decodes raw bytes emitted by `wsl.exe`, supporting:
/// - UTF-16LE with BOM (`0xFF 0xFE`)
/// - UTF-16BE with BOM (`0xFE 0xFF`)
/// - UTF-16LE without BOM (NUL-interleaved bytes on Windows 10 21H2/22H2)
/// - UTF-8 with or without BOM (`0xEF 0xBB 0xBF`)
pub fn decode_wsl_output(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return decode_utf16_bytes(rest, true);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return decode_utf16_bytes(rest, false);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).replace('\0', "");
    }

    if bytes.len() >= 2 && bytes.contains(&0) {
        let mut even_nuls = 0usize;
        let mut odd_nuls = 0usize;
        for &[lo, hi] in bytes.as_chunks::<2>().0 {
            if lo == 0 {
                even_nuls += 1;
            }
            if hi == 0 {
                odd_nuls += 1;
            }
        }
        if odd_nuls > 0 && odd_nuls >= even_nuls {
            return decode_utf16_bytes(bytes, true);
        }
        if even_nuls > 0 && even_nuls > odd_nuls {
            return decode_utf16_bytes(bytes, false);
        }
    }

    let decoded = String::from_utf8_lossy(bytes);
    decoded
        .strip_prefix('\u{FEFF}')
        .unwrap_or(&decoded)
        .replace('\0', "")
}

fn decode_utf16_bytes(bytes: &[u8], little_endian: bool) -> String {
    let (chunks, remainder) = bytes.as_chunks::<2>();
    let units: Vec<u16> = chunks
        .iter()
        .map(|&pair| {
            if little_endian {
                u16::from_le_bytes(pair)
            } else {
                u16::from_be_bytes(pair)
            }
        })
        .collect();
    let mut decoded: String = char::decode_utf16(units)
        .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    if !remainder.is_empty() {
        decoded.push(char::REPLACEMENT_CHARACTER);
    }
    decoded
        .strip_prefix('\u{FEFF}')
        .unwrap_or(&decoded)
        .replace('\0', "")
}

// ---------------------------------------------------------------------------
// Structured `wsl --status` & `wsl --list --verbose` Preflight Parsers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Wsl2DistroState {
    Running,
    Stopped,
    Installing,
    Converting,
    Uninstalling,
    NotInstalled,
    Unknown,
}

impl Wsl2DistroState {
    fn from_token(token: &str) -> Self {
        match token.trim().to_ascii_lowercase().as_str() {
            "running" => Self::Running,
            "stopped" => Self::Stopped,
            "installing" => Self::Installing,
            "converting" => Self::Converting,
            "uninstalling" => Self::Uninstalling,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wsl2DistroEntry {
    pub name: String,
    pub state: Wsl2DistroState,
    pub version: u8,
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Wsl2HostStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_distribution: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_version: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wsl_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_semver: Option<(u32, u32, u32)>,
    pub virtualization_disabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wsl2PreflightReport {
    pub available: bool,
    pub host_supported: bool,
    pub target_distro: String,
    pub distro_state: Wsl2DistroState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distro_version: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_status: Option<Wsl2HostStatus>,
    #[serde(default)]
    pub installed_distros: Vec<Wsl2DistroEntry>,
    pub supports_gpu: bool,
    pub supports_dockerless_linux: bool,
    #[serde(default)]
    pub blockers: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

impl Wsl2PreflightReport {
    pub fn unsupported_host(target_distro: impl Into<String>) -> Self {
        Self {
            available: false,
            host_supported: false,
            target_distro: target_distro.into(),
            distro_state: Wsl2DistroState::NotInstalled,
            distro_version: None,
            host_status: None,
            installed_distros: Vec::new(),
            supports_gpu: false,
            supports_dockerless_linux: false,
            blockers: vec![format!(
                "{WSL2_REQUIRES_WINDOWS_HOST_CODE}: LocalWSL2 is only supported on Windows 10/11 hosts. Use LocalHost (Linux) or RemoteSsh/SlurmHpc instead."
            )],
            warnings: Vec::new(),
        }
    }
}

pub fn parse_kernel_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let token = raw.split_whitespace().next()?;
    let numeric_prefix = token.split(['-', '+']).next()?;
    let mut parts = numeric_prefix.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    let patch = parts
        .next()
        .and_then(|p| p.parse::<u32>().ok())
        .unwrap_or(0);
    Some((major, minor, patch))
}

fn split_status_kv(line: &str) -> Option<(&str, &str)> {
    if let Some((k, v)) = line.split_once(':') {
        return Some((k.trim(), v.trim()));
    }
    if let Some((k, v)) = line.split_once('\u{FF1A}') {
        return Some((k.trim(), v.trim()));
    }
    None
}

/// Parses `wsl --status` output (English, Chinese, and Japanese Windows
/// variants) into a structured `Wsl2HostStatus`.
pub fn parse_wsl_status(raw: &str) -> Wsl2HostStatus {
    let mut status = Wsl2HostStatus::default();
    let lower_all = raw.to_ascii_lowercase();
    if lower_all.contains("0x80370102")
        || lower_all.contains("0x8007019e")
        || lower_all.contains("0x80370114")
        || lower_all.contains("hcs_e_")
        || lower_all.contains("wsl_e_")
        || lower_all.contains("enable the virtual machine platform")
        || lower_all.contains("virtualization is enabled in the bios")
        || raw.contains("请启用虚拟机平台")
        || raw.contains("仮想マシン プラットフォーム")
        || raw.contains("仮想マシンプラットフォーム")
    {
        status.virtualization_disabled = true;
    }

    for line in raw.lines() {
        let cleaned = line.trim().trim_start_matches('\u{FEFF}');
        if cleaned.is_empty() {
            continue;
        }
        let Some((key, val)) = split_status_kv(cleaned) else {
            continue;
        };
        if val.is_empty() {
            continue;
        }
        let key_lower = key.to_ascii_lowercase();
        if key_lower == "default distribution"
            || key == "默认分发"
            || key == "既定のディストリビューション"
        {
            status.default_distribution = Some(val.to_owned());
        } else if key_lower == "default version" || key == "默认版本" || key == "既定のバージョン"
        {
            if let Some(ver) = val
                .split_whitespace()
                .next()
                .and_then(|t| t.parse::<u8>().ok())
            {
                status.default_version = Some(ver);
            }
        } else if key_lower == "wsl version"
            || key_lower == "wsl 版本"
            || key_lower == "wsl版本"
            || key_lower == "wsl バージョン"
            || key_lower == "wslバージョン"
        {
            status.wsl_version = Some(val.to_owned());
        } else if key_lower == "kernel version"
            || key == "内核版本"
            || key == "カーネル バージョン"
            || key == "カーネルバージョン"
        {
            status.kernel_semver = parse_kernel_semver(val);
            status.kernel_version = Some(val.to_owned());
        }
    }

    status
}

/// Parses `wsl --version` output (emitted by packaged Microsoft Store WSL2
/// installations where `wsl --status` omits the kernel version line) into a
/// `Wsl2HostStatus`.
pub fn parse_wsl_version(raw: &str) -> Wsl2HostStatus {
    parse_wsl_status(raw)
}

impl Wsl2HostStatus {
    /// Merges missing `wsl_version` and `kernel_version`/`kernel_semver` fields
    /// from a `wsl --version` probe into a `wsl --status` result without
    /// overwriting values already parsed from `wsl --status`.
    pub fn merge_version_fallback(&mut self, version_status: &Wsl2HostStatus) {
        if self.wsl_version.is_none() && version_status.wsl_version.is_some() {
            self.wsl_version = version_status.wsl_version.clone();
        }
        if self.kernel_semver.is_none() && version_status.kernel_semver.is_some() {
            self.kernel_semver = version_status.kernel_semver;
            self.kernel_version = version_status.kernel_version.clone();
        }
        if version_status.virtualization_disabled {
            self.virtualization_disabled = true;
        }
    }
}

/// Raw decoded outputs and exit codes from `wsl --status`, optional
/// `wsl --version`, and `wsl --list --verbose` preflight probes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Wsl2PreflightRaw {
    pub status_exit: i32,
    pub status_output: String,
    pub version_exit: Option<i32>,
    pub version_output: Option<String>,
    pub list_exit: i32,
    pub list_output: String,
}

/// Parses `wsl --list --verbose` output into structured `Wsl2DistroEntry` rows,
/// stripping leading `*` default markers, BOMs, and header lines.
pub fn parse_wsl_list_verbose(raw: &str) -> Vec<Wsl2DistroEntry> {
    let mut entries = Vec::new();
    for line in raw.lines() {
        let cleaned = line.trim().trim_start_matches('\u{FEFF}');
        if cleaned.is_empty() {
            continue;
        }
        let (is_default, body) = match cleaned.strip_prefix('*') {
            Some(rest) => (true, rest.trim()),
            None => (false, cleaned),
        };
        let tokens: Vec<&str> = body.split_whitespace().collect();
        if tokens.len() < 3 {
            continue;
        }
        let Ok(version) = tokens[tokens.len() - 1].parse::<u8>() else {
            // Skips header line (`NAME STATE VERSION`) or informational text.
            continue;
        };
        let state_token = tokens[tokens.len() - 2];
        let name = tokens[..tokens.len() - 2].join(" ");
        if name.is_empty() {
            continue;
        }
        entries.push(Wsl2DistroEntry {
            name,
            state: Wsl2DistroState::from_token(state_token),
            version,
            is_default,
        });
    }
    entries
}

/// Evaluates `wsl --status` and `wsl --list --verbose` outputs for a target
/// EOStage WSL2 distro, returning a fail-closed `Wsl2PreflightReport`.
pub fn evaluate_wsl2_preflight(
    target_distro: &str,
    status_output: &str,
    list_output: &str,
) -> Wsl2PreflightReport {
    evaluate_wsl2_preflight_raw(
        target_distro,
        &Wsl2PreflightRaw {
            status_exit: 0,
            status_output: status_output.to_owned(),
            version_exit: None,
            version_output: None,
            list_exit: 0,
            list_output: list_output.to_owned(),
        },
    )
}

/// Evaluates `wsl --status` and `wsl --list --verbose` outputs along with
/// subprocess exit codes, failing closed when either `wsl.exe` invocation exits
/// non-zero even if localized error text did not match a known pattern.
pub fn evaluate_wsl2_preflight_with_exit_codes(
    target_distro: &str,
    status_exit: i32,
    status_output: &str,
    list_exit: i32,
    list_output: &str,
) -> Wsl2PreflightReport {
    evaluate_wsl2_preflight_raw(
        target_distro,
        &Wsl2PreflightRaw {
            status_exit,
            status_output: status_output.to_owned(),
            version_exit: None,
            version_output: None,
            list_exit,
            list_output: list_output.to_owned(),
        },
    )
}

/// Evaluates `wsl --status`, optional `wsl --version` fallback (required on
/// packaged Microsoft Store WSL2 installs where `wsl --status` omits the kernel
/// version line), and `wsl --list --verbose` with strict fail-closed semantics.
pub fn evaluate_wsl2_preflight_raw(
    target_distro: &str,
    raw: &Wsl2PreflightRaw,
) -> Wsl2PreflightReport {
    let mut blockers = Vec::new();
    let mut warnings = Vec::new();

    if let Err(err) = validate_wsl2_distro_name(target_distro) {
        blockers.push(format!("WSL2_INVALID_DISTRO_NAME: {err}"));
    }

    let mut host_status = parse_wsl_status(&raw.status_output);
    if let Some(version_output) = raw.version_output.as_deref() {
        let version_status = parse_wsl_version(version_output);
        if raw.version_exit.unwrap_or(0) == 0 {
            host_status.merge_version_fallback(&version_status);
        } else if version_status.virtualization_disabled {
            host_status.virtualization_disabled = true;
        }
    }
    let installed_distros = parse_wsl_list_verbose(&raw.list_output);

    if host_status.virtualization_disabled {
        blockers.push(format!(
            "{WSL2_NOT_ENABLED_CODE}: Windows Virtual Machine Platform / Hyper-V virtualization is disabled. Run `wsl --install --no-distribution` and enable BIOS virtualization."
        ));
    }

    match host_status.kernel_semver {
        Some(semver) if semver < MIN_WSL2_KERNEL_VERSION => {
            let raw_k = host_status.kernel_version.as_deref().unwrap_or("unknown");
            blockers.push(format!(
                "{WSL2_KERNEL_TOO_OLD_CODE}: WSL2 kernel {raw_k} is older than required {}.{}.{}. Run `wsl --update`.",
                MIN_WSL2_KERNEL_VERSION.0, MIN_WSL2_KERNEL_VERSION.1, MIN_WSL2_KERNEL_VERSION.2
            ));
        }
        None if !host_status.virtualization_disabled => {
            blockers.push(format!(
                "{WSL2_KERNEL_TOO_OLD_CODE}: unable to verify WSL2 kernel version from `wsl --status` or `wsl --version` (minimum {}.{}.{} required). Run `wsl --update`.",
                MIN_WSL2_KERNEL_VERSION.0, MIN_WSL2_KERNEL_VERSION.1, MIN_WSL2_KERNEL_VERSION.2
            ));
        }
        _ => {}
    }

    if host_status.default_version == Some(1) {
        warnings.push(
            "WSL default version is 1; EOStage-ISCE3 requires WSL version 2 (`wsl --set-default-version 2`)."
                .to_owned(),
        );
    }

    let matched = installed_distros
        .iter()
        .find(|d| d.name.eq_ignore_ascii_case(target_distro));

    let (distro_state, distro_version) = match matched {
        Some(entry) => {
            if entry.version != 2 {
                blockers.push(format!(
                    "{WSL2_VERSION_1_UNSUPPORTED_CODE}: distribution '{}' is WSL version {} (WSL2 is required for bwrap namespaces and /dev/dxg).",
                    entry.name, entry.version
                ));
            }
            (entry.state, Some(entry.version))
        }
        None => {
            blockers.push(format!(
                "{WSL2_DISTRO_NOT_INSTALLED_CODE}: dedicated distribution '{target_distro}' is not installed."
            ));
            (Wsl2DistroState::NotInstalled, None)
        }
    };

    let mut host_supported = !host_status.virtualization_disabled;
    let has_not_enabled = |list: &[String]| list.iter().any(|b| b.contains(WSL2_NOT_ENABLED_CODE));
    if raw.status_exit != 0 {
        host_supported = false;
        if !has_not_enabled(&blockers) {
            blockers.push(format!(
                "{WSL2_NOT_ENABLED_CODE}: `wsl.exe --status` exited with status {}.",
                raw.status_exit
            ));
        }
    }
    if raw.list_exit != 0 {
        host_supported = false;
        if !has_not_enabled(&blockers) {
            let list_status = parse_wsl_status(&raw.list_output);
            let detail = if list_status.virtualization_disabled {
                "virtualization or WSL service error reported"
            } else {
                "command failed"
            };
            blockers.push(format!(
                "{WSL2_NOT_ENABLED_CODE}: `wsl.exe --list --verbose` exited with status {} ({detail}).",
                raw.list_exit
            ));
        }
    }

    let available = blockers.is_empty();
    Wsl2PreflightReport {
        available,
        host_supported,
        target_distro: target_distro.to_owned(),
        distro_state,
        distro_version,
        host_status: Some(host_status),
        installed_distros,
        supports_gpu: false,
        supports_dockerless_linux: available,
        blockers,
        warnings,
    }
}

// ---------------------------------------------------------------------------
// Kernel-Level `bubblewrap` (`bwrap`) Sandbox Argv Builder
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BwrapZoneRMount {
    pub mount_id: String,
    pub host_wsl_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BwrapSandboxSpec {
    #[serde(default)]
    pub zone_r_mounts: Vec<BwrapZoneRMount>,
    pub zone_w_ext4_path: String,
    pub conda_env_dir: String,
    #[serde(default)]
    pub work_subdir_rel: String,
    #[serde(default)]
    pub gpu_enabled: bool,
    #[serde(default)]
    pub network_policy: NetworkPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_scratch_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outputs_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mounts_json: Option<String>,
    #[serde(default)]
    pub extra_env: BTreeMap<String, String>,
    pub command_argv: Vec<String>,
}

pub(crate) fn validate_bwrap_zone_r_source(path: &str) -> Result<(), Wsl2PathError> {
    reject_common_raw_hazards(path)?;
    if contains_disallowed_path_metachar(path) {
        return Err(Wsl2PathError::ShellMetacharacter);
    }
    if !path.starts_with('/') || path.contains('\\') {
        return Err(Wsl2PathError::SandboxPolicyRejected(format!(
            "Zone-R source '{path}' must be an absolute POSIX path"
        )));
    }
    let norm = path.strip_suffix('/').unwrap_or(path);
    if norm.is_empty() || norm == "/" {
        return Err(Wsl2PathError::SandboxPolicyRejected(
            "Zone-R source must not be root '/'".to_owned(),
        ));
    }
    let mut segments = Vec::new();
    for seg in norm[1..].split('/') {
        validate_path_segment(seg)?;
        segments.push(seg);
    }
    if segments[0] == "mnt" {
        // NEVER mount `/mnt` root or a bare Windows drive root `/mnt/<drive>`.
        if segments.len() < 3 {
            return Err(Wsl2PathError::SandboxPolicyRejected(format!(
                "Zone-R mount '{path}' must bind a specific directory beneath /mnt/<drive>/..., never /mnt or drive root"
            )));
        }
        let mut drive_chars = segments[1].chars();
        if !matches!(
            (drive_chars.next(), drive_chars.next()),
            (Some(c), None) if c.is_ascii_alphabetic()
        ) {
            return Err(Wsl2PathError::InvalidDriveLetter(segments[1].to_owned()));
        }
    } else if is_untrusted_temp_posix_path(norm)
        || matches!(
            segments[0],
            "etc"
                | "proc"
                | "sys"
                | "dev"
                | "root"
                | "bin"
                | "sbin"
                | "lib"
                | "lib64"
                | "usr"
                | "zone_w"
                | "zone_r"
        )
    {
        return Err(Wsl2PathError::SandboxPolicyRejected(format!(
            "Zone-R mount '{path}' must not bind reserved or system directory '/{}'",
            segments[0]
        )));
    }
    Ok(())
}

pub(crate) fn validate_ext4_dir_path(path: &str, label: &str) -> Result<(), Wsl2PathError> {
    validate_abs_posix_path(path, label)
        .map_err(|e| Wsl2PathError::SandboxPolicyRejected(e.to_string()))?;
    if is_drvfs_path(path) {
        return Err(Wsl2PathError::SandboxPolicyRejected(format!(
            "{label} '{path}' must reside on WSL2 ext4, never under /mnt"
        )));
    }
    if is_untrusted_temp_posix_path(path) {
        return Err(Wsl2PathError::SandboxPolicyRejected(format!(
            "{label} '{path}' must not reside under /tmp, /var/tmp, or /dev/shm"
        )));
    }
    let first_seg = path[1..].split('/').next().unwrap_or("");
    if matches!(
        first_seg,
        "etc"
            | "proc"
            | "sys"
            | "dev"
            | "root"
            | "bin"
            | "sbin"
            | "lib"
            | "lib64"
            | "usr"
            | "zone_w"
            | "zone_r"
    ) {
        return Err(Wsl2PathError::SandboxPolicyRejected(format!(
            "{label} '{path}' must not reside under reserved or system root '/{first_seg}'"
        )));
    }
    Ok(())
}

fn validate_work_subdir_rel(rel: &str) -> Result<(), Wsl2PathError> {
    if rel.is_empty() {
        return Ok(());
    }
    reject_common_raw_hazards(rel)?;
    if rel.starts_with('/') || rel.contains('\\') || rel.contains("//") {
        return Err(Wsl2PathError::SandboxPolicyRejected(format!(
            "work_subdir_rel '{rel}' must be a clean relative POSIX subpath"
        )));
    }
    if !rel
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'))
    {
        return Err(Wsl2PathError::SandboxPolicyRejected(format!(
            "work_subdir_rel '{rel}' contains disallowed characters"
        )));
    }
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.starts_with('-') {
            return Err(Wsl2PathError::SandboxPolicyRejected(format!(
                "work_subdir_rel '{rel}' contains invalid segment '{seg}'"
            )));
        }
    }
    Ok(())
}

pub(crate) fn paths_overlap(a: &str, b: &str) -> bool {
    let na = a.trim_end_matches('/');
    let nb = b.trim_end_matches('/');
    na == nb
        || na.strip_prefix(nb).is_some_and(|r| r.starts_with('/'))
        || nb.strip_prefix(na).is_some_and(|r| r.starts_with('/'))
}

/// Builds a deterministic, zero-shell-interpolation `bwrap` argv enforcing:
/// - `--unshare-net` (when `NetworkPolicy::Deny`), `--unshare-pid`,
///   `--die-with-parent`, `--new-session`
/// - Per-mount `--ro-bind <drvfs> /zone_r/<mount_id>` (NEVER binding `/mnt` root)
/// - Writable ext4 `--bind <zone_w_ext4_path> /zone_w`
/// - Read-only `--ro-bind <conda_env_dir> <conda_env_dir>`
/// - Optional GPU passthrough (`--ro-bind /usr/lib/wsl/lib /usr/lib/wsl/lib`
///   and `--dev-bind /dev/dxg /dev/dxg` placed AFTER `--dev /dev`)
/// - Offline guardrails (`PROJ_NETWORK=OFF`, `NO_PROXY=*`,
///   `CPL_VSIL_CURL_ALLOWED_EXTENSIONS=NONE`)
pub fn build_bwrap_sandbox_argv(spec: &BwrapSandboxSpec) -> Result<Vec<String>, Wsl2PathError> {
    if spec.command_argv.is_empty() || spec.command_argv.len() > MAX_BWRAP_COMMAND_ARGS {
        return Err(Wsl2PathError::SandboxPolicyRejected(
            "command_argv must contain 1..=64 arguments".to_owned(),
        ));
    }
    for arg in &spec.command_argv {
        if arg.len() > MAX_BWRAP_ARG_BYTES {
            return Err(Wsl2PathError::TooLong(MAX_BWRAP_ARG_BYTES));
        }
        if arg.contains('\0')
            || arg
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        {
            return Err(Wsl2PathError::ControlCharacter);
        }
    }

    validate_ext4_dir_path(&spec.zone_w_ext4_path, "zone_w_ext4_path")?;
    validate_ext4_dir_path(&spec.conda_env_dir, "conda_env_dir")?;
    if paths_overlap(&spec.conda_env_dir, &spec.zone_w_ext4_path) {
        return Err(Wsl2PathError::SandboxPolicyRejected(format!(
            "conda_env_dir '{}' overlaps writable zone_w_ext4_path '{}'",
            spec.conda_env_dir, spec.zone_w_ext4_path
        )));
    }
    validate_work_subdir_rel(&spec.work_subdir_rel)?;

    if spec.zone_r_mounts.len() > MAX_BWRAP_ZONE_R_MOUNTS {
        return Err(Wsl2PathError::SandboxPolicyRejected(format!(
            "zone_r_mounts count {} exceeds maximum {MAX_BWRAP_ZONE_R_MOUNTS}",
            spec.zone_r_mounts.len()
        )));
    }
    let mut seen_ids = BTreeSet::new();
    for m in &spec.zone_r_mounts {
        if !is_valid_strict_identifier(&m.mount_id) || m.mount_id == "." || m.mount_id == ".." {
            return Err(Wsl2PathError::SandboxPolicyRejected(format!(
                "invalid Zone-R mount_id '{}'",
                m.mount_id
            )));
        }
        if !seen_ids.insert(m.mount_id.as_str()) {
            return Err(Wsl2PathError::SandboxPolicyRejected(format!(
                "duplicate Zone-R mount_id '{}'",
                m.mount_id
            )));
        }
        validate_bwrap_zone_r_source(&m.host_wsl_path)?;
        if paths_overlap(&m.host_wsl_path, &spec.zone_w_ext4_path) {
            return Err(Wsl2PathError::SandboxPolicyRejected(format!(
                "Zone-R mount '{}' overlaps writable Zone-W '{}'",
                m.host_wsl_path, spec.zone_w_ext4_path
            )));
        }
        if paths_overlap(&m.host_wsl_path, &spec.conda_env_dir) {
            return Err(Wsl2PathError::SandboxPolicyRejected(format!(
                "Zone-R mount '{}' overlaps conda_env_dir '{}'",
                m.host_wsl_path, spec.conda_env_dir
            )));
        }
    }

    for (k, v) in &spec.extra_env {
        if k.is_empty()
            || is_blocked_env_key(k)
            || is_blocked_runtime_env_key(k)
            || !k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || k.starts_with(|c: char| c.is_ascii_digit())
        {
            return Err(Wsl2PathError::SandboxPolicyRejected(format!(
                "environment variable '{k}' is blocked or invalid"
            )));
        }
        if v.len() > MAX_BWRAP_ARG_BYTES
            || v.contains('\0')
            || v.chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        {
            return Err(Wsl2PathError::SandboxPolicyRejected(format!(
                "environment variable '{k}' value is invalid"
            )));
        }
    }

    if spec.network_policy != NetworkPolicy::Deny {
        return Err(Wsl2PathError::SandboxPolicyRejected(
            "LocalWsl2 bwrap sandbox requires NetworkPolicy::Deny (--unshare-net); loopback-only network namespace isolation (AllowLocalhost) is not yet supported".to_owned(),
        ));
    }

    let mut argv = vec![
        "bwrap".to_owned(),
        "--unshare-net".to_owned(),
        "--unshare-pid".to_owned(),
        "--die-with-parent".to_owned(),
        "--new-session".to_owned(),
    ];

    for sys_dir in ["/usr", "/lib", "/lib64", "/bin", "/sbin", "/etc"] {
        argv.push("--ro-bind".to_owned());
        argv.push(sys_dir.to_owned());
        argv.push(sys_dir.to_owned());
    }

    argv.push("--ro-bind".to_owned());
    argv.push(spec.conda_env_dir.clone());
    argv.push(spec.conda_env_dir.clone());

    for m in &spec.zone_r_mounts {
        argv.push("--ro-bind".to_owned());
        argv.push(m.host_wsl_path.trim_end_matches('/').to_owned());
        argv.push(format!("/zone_r/{}", m.mount_id));
    }

    argv.push("--bind".to_owned());
    argv.push(spec.zone_w_ext4_path.trim_end_matches('/').to_owned());
    argv.push("/zone_w".to_owned());

    argv.extend([
        "--tmpfs".to_owned(),
        "/tmp".to_owned(),
        "--dev".to_owned(),
        "/dev".to_owned(),
        "--proc".to_owned(),
        "/proc".to_owned(),
    ]);

    // GPU passthrough binds MUST come after `--dev /dev` so devtmpfs does not mask `/dev/dxg`.
    if spec.gpu_enabled {
        argv.extend([
            "--ro-bind".to_owned(),
            "/usr/lib/wsl/lib".to_owned(),
            "/usr/lib/wsl/lib".to_owned(),
            "--dev-bind".to_owned(),
            "/dev/dxg".to_owned(),
            "/dev/dxg".to_owned(),
        ]);
    }

    argv.extend([
        "--setenv".to_owned(),
        "PROJ_NETWORK".to_owned(),
        "OFF".to_owned(),
        "--setenv".to_owned(),
        "NO_PROXY".to_owned(),
        "*".to_owned(),
        "--setenv".to_owned(),
        "CPL_VSIL_CURL_ALLOWED_EXTENSIONS".to_owned(),
        "NONE".to_owned(),
    ]);
    if spec.gpu_enabled {
        argv.extend([
            "--setenv".to_owned(),
            "LD_LIBRARY_PATH".to_owned(),
            "/usr/lib/wsl/lib".to_owned(),
        ]);
    }
    for (k, opt_v) in [
        (
            "EOSTAGE_WORKSPACE_SCRATCH",
            spec.workspace_scratch_dir.as_deref(),
        ),
        ("EOSTAGE_OUTPUTS_DIR", spec.outputs_dir.as_deref()),
        ("EOSTAGE_MOUNTS_JSON", spec.mounts_json.as_deref()),
    ] {
        if let Some(v) = opt_v {
            if v.len() > MAX_BWRAP_ARG_BYTES
                || v.contains('\0')
                || v.chars()
                    .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
            {
                return Err(Wsl2PathError::SandboxPolicyRejected(format!(
                    "host sandbox variable '{k}' value is invalid"
                )));
            }
            argv.extend(["--setenv".to_owned(), k.to_owned(), v.to_owned()]);
        }
    }
    for (k, v) in &spec.extra_env {
        argv.extend(["--setenv".to_owned(), k.clone(), v.clone()]);
    }

    let chdir = if spec.work_subdir_rel.is_empty() {
        "/zone_w".to_owned()
    } else {
        format!("/zone_w/{}", spec.work_subdir_rel)
    };
    argv.extend(["--chdir".to_owned(), chdir, "--".to_owned()]);
    argv.extend(spec.command_argv.iter().cloned());

    Ok(argv)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_translator_windows_to_drvfs_valid_and_verbatim() {
        assert_eq!(
            Wsl2PathTranslator::windows_to_drvfs(r"D:\SAR\NISAR\frame_042").unwrap(),
            "/mnt/d/SAR/NISAR/frame_042"
        );
        assert_eq!(
            Wsl2PathTranslator::windows_to_drvfs(r"\\?\D:\SAR\NISAR\frame_042").unwrap(),
            "/mnt/d/SAR/NISAR/frame_042"
        );
        assert_eq!(
            Wsl2PathTranslator::windows_to_drvfs("c:/Users/alice/SAR/scene_01/").unwrap(),
            "/mnt/c/Users/alice/SAR/scene_01"
        );
        assert_eq!(
            Wsl2PathTranslator::windows_to_drvfs(r"C:\Users\alice\SAR Data\nisar scene.h5")
                .unwrap(),
            "/mnt/c/Users/alice/SAR Data/nisar scene.h5"
        );
        assert_eq!(
            Wsl2PathTranslator::windows_to_drvfs(r"D:\").unwrap(),
            "/mnt/d"
        );
    }

    #[test]
    fn path_translator_windows_to_drvfs_rejects_adversarial_inputs() {
        // Empty, NUL, control chars
        assert_eq!(
            Wsl2PathTranslator::windows_to_drvfs(""),
            Err(Wsl2PathError::Empty)
        );
        assert_eq!(
            Wsl2PathTranslator::windows_to_drvfs("D:\\SAR\\\0evil"),
            Err(Wsl2PathError::NullByte)
        );
        assert_eq!(
            Wsl2PathTranslator::windows_to_drvfs("D:\\SAR\\line\nbreak"),
            Err(Wsl2PathError::ControlCharacter)
        );
        assert_eq!(
            Wsl2PathTranslator::windows_to_drvfs("D:\\SAR\\sep\u{2028}x"),
            Err(Wsl2PathError::ControlCharacter)
        );

        // Traversal segments
        for bad in [r"D:\SAR\..\Windows\System32", r"\\?\D:\SAR\..\secret"] {
            assert_eq!(
                Wsl2PathTranslator::windows_to_drvfs(bad),
                Err(Wsl2PathError::PathTraversal),
                "expected traversal rejection for {bad}"
            );
        }

        // UNC and Windows device / NT object paths
        for bad_unc in [
            r"\\evil-server\share\payload",
            "//evil-server/share/payload",
            r"\\?\UNC\evil-server\share\payload",
            r"\\wsl.localhost\Ubuntu\etc\passwd",
        ] {
            assert!(
                matches!(
                    Wsl2PathTranslator::windows_to_drvfs(bad_unc),
                    Err(Wsl2PathError::UncPathDisallowed(_))
                ),
                "expected UNC rejection for {bad_unc}"
            );
        }
        for bad_dev in [
            r"\\.\PhysicalDrive0",
            r"\\.\COM1",
            r"\\?\Volume{1234}\file",
            r"\??\C:\Windows",
        ] {
            assert!(
                matches!(
                    Wsl2PathTranslator::windows_to_drvfs(bad_dev),
                    Err(Wsl2PathError::DevicePathDisallowed(_))
                ),
                "expected device rejection for {bad_dev}"
            );
        }

        // Non-ASCII / invalid drive letters & drive-relative paths
        assert!(matches!(
            Wsl2PathTranslator::windows_to_drvfs("\u{0421}:\\SAR\\frame"), // Cyrillic Es
            Err(Wsl2PathError::InvalidDriveLetter(_))
        ));
        assert!(matches!(
            Wsl2PathTranslator::windows_to_drvfs(r"1:\SAR\frame"),
            Err(Wsl2PathError::InvalidDriveLetter(_))
        ));
        assert!(matches!(
            Wsl2PathTranslator::windows_to_drvfs(r"D:relative\path"),
            Err(Wsl2PathError::InvalidFormat(_))
        ));

        // Shell metacharacters
        for bad_meta in [
            r"D:\SAR\a;id",
            r"D:\SAR\a|cat",
            r"D:\SAR\a&bg",
            r"D:\SAR\`id`",
            r"D:\SAR\$(whoami)",
            r"D:\SAR\a'b",
            r"D:\SAR\a%USERPROFILE%",
        ] {
            assert_eq!(
                Wsl2PathTranslator::windows_to_drvfs(bad_meta),
                Err(Wsl2PathError::ShellMetacharacter),
                "expected metachar rejection for {bad_meta}"
            );
        }

        // NTFS ADS colon and reserved device stems
        assert!(matches!(
            Wsl2PathTranslator::windows_to_drvfs(r"D:\SAR\file.tif:evil"),
            Err(Wsl2PathError::InvalidFormat(_))
        ));
        for bad_stem in [
            r"D:\SAR\CON",
            r"D:\SAR\CON .txt",
            r"D:\SAR\nul.txt",
            r"D:\SAR\NUL .json",
            r"D:\SAR\LPT9.tif",
            "D:\\SAR\\COM\u{00B9}.tif",
            "D:\\SAR\\lpt\u{00B2}",
        ] {
            assert!(
                matches!(
                    Wsl2PathTranslator::windows_to_drvfs(bad_stem),
                    Err(Wsl2PathError::ReservedWindowsDeviceName(_))
                ),
                "expected reserved stem rejection for {bad_stem}"
            );
        }
    }

    #[test]
    fn path_translator_drvfs_to_windows_valid_and_rejections() {
        assert_eq!(
            Wsl2PathTranslator::drvfs_to_windows("/mnt/d/SAR/NISAR/frame_042").unwrap(),
            r"D:\SAR\NISAR\frame_042"
        );
        assert_eq!(
            Wsl2PathTranslator::drvfs_to_windows("/mnt/c/Users/alice/out/").unwrap(),
            r"C:\Users\alice\out"
        );
        assert_eq!(
            Wsl2PathTranslator::drvfs_to_windows("/mnt/d").unwrap(),
            r"D:\"
        );

        // Reject traversal, NUL, non-DrvFS, invalid drive, and Windows reserved stems.
        assert_eq!(
            Wsl2PathTranslator::drvfs_to_windows("/mnt/d/SAR/../secret"),
            Err(Wsl2PathError::PathTraversal)
        );
        assert_eq!(
            Wsl2PathTranslator::drvfs_to_windows("/mnt/d/SAR/\0x"),
            Err(Wsl2PathError::NullByte)
        );
        assert!(matches!(
            Wsl2PathTranslator::drvfs_to_windows("/var/eostage/runs/r01"),
            Err(Wsl2PathError::InvalidDrvFsPath(_))
        ));
        assert!(matches!(
            Wsl2PathTranslator::drvfs_to_windows("/mnt/cd/SAR/frame"),
            Err(Wsl2PathError::InvalidDriveLetter(_))
        ));
        for reserved in [
            "/mnt/d/SAR/CON",
            "/mnt/d/SAR/CON .txt",
            "/mnt/d/SAR/PRN.log",
            "/mnt/d/SAR/aux",
            "/mnt/d/SAR/NUL.json",
            "/mnt/d/SAR/NUL .json",
            "/mnt/d/SAR/COM1",
            "/mnt/d/SAR/com9.tif",
            "/mnt/d/SAR/COM\u{00B9}.tif",
            "/mnt/d/SAR/COM\u{00B3} .log",
            "/mnt/d/SAR/LPT1",
            "/mnt/d/SAR/lpt9.bin",
            "/mnt/d/SAR/LPT\u{00B2}.tif",
        ] {
            assert!(
                matches!(
                    Wsl2PathTranslator::drvfs_to_windows(reserved),
                    Err(Wsl2PathError::ReservedWindowsDeviceName(_))
                ),
                "expected reserved stem rejection for {reserved}"
            );
        }
    }

    #[test]
    fn path_translator_ext4_qc_to_windows_unc_strict_confinement() {
        let tx = Wsl2PathTranslator::default_eostage();
        assert_eq!(tx.pinned_distro(), DEFAULT_WSL2_DISTRO_NAME);
        assert_eq!(
            tx.ext4_qc_to_windows_unc("/var/eostage/runs/run_042/qc", "run_042")
                .unwrap(),
            r"\\wsl.localhost\EOStage-ISCE3\var\eostage\runs\run_042\qc"
        );
        assert_eq!(
            tx.ext4_qc_to_windows_unc("/var/eostage/runs/run_042/qc/earthscope_qc.json", "run_042")
                .unwrap(),
            r"\\wsl.localhost\EOStage-ISCE3\var\eostage\runs\run_042\qc\earthscope_qc.json"
        );

        // Reject escapes outside `/var/eostage/runs/<run_id>/qc/`
        for bad in [
            "/var/eostage/runs/run_042/scripts/run.sh",
            "/var/eostage/runs/other_run/qc/report.json",
            "/var/eostage/runs/run_042/qc_evil/report.json",
            "/etc/passwd",
        ] {
            assert!(
                matches!(
                    tx.ext4_qc_to_windows_unc(bad, "run_042"),
                    Err(Wsl2PathError::OutsideConfinedRoot(_))
                ),
                "expected confinement rejection for {bad}"
            );
        }
        assert_eq!(
            tx.ext4_qc_to_windows_unc("/var/eostage/runs/run_042/qc/../../etc/passwd", "run_042"),
            Err(Wsl2PathError::PathTraversal)
        );
        assert!(matches!(
            tx.ext4_qc_to_windows_unc("/var/eostage/runs/run_042/qc/NUL.json", "run_042"),
            Err(Wsl2PathError::ReservedWindowsDeviceName(_))
        ));
        assert!(matches!(
            Wsl2PathTranslator::new("-bad-distro"),
            Err(Wsl2PathError::InvalidDistroName(_))
        ));
        assert!(matches!(
            Wsl2PathTranslator::new("bad/distro"),
            Err(Wsl2PathError::InvalidDistroName(_))
        ));
    }

    fn encode_utf16le(s: &str, with_bom: bool) -> Vec<u8> {
        let mut out = Vec::new();
        if with_bom {
            out.extend_from_slice(&[0xFF, 0xFE]);
        }
        for unit in s.encode_utf16() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        out
    }

    #[test]
    fn decode_wsl_output_handles_utf16le_bom_nobom_and_utf8() {
        let sample = "Default Distribution: Ubuntu-22.04\r\nDefault Version: 2\r\nKernel version: 5.15.153.1-2\r\n";
        let with_bom = encode_utf16le(sample, true);
        let without_bom = encode_utf16le(sample, false);
        assert_eq!(decode_wsl_output(&with_bom), sample);
        assert_eq!(decode_wsl_output(&without_bom), sample);
        assert_eq!(decode_wsl_output(sample.as_bytes()), sample);

        let zh = "默认分发: EOStage-ISCE3\r\n默认版本: 2\r\n内核版本: 5.15.153.1\r\n";
        assert_eq!(decode_wsl_output(&encode_utf16le(zh, true)), zh);
        assert_eq!(decode_wsl_output(&encode_utf16le(zh, false)), zh);

        let mut utf8_bom = vec![0xEF, 0xBB, 0xBF];
        utf8_bom.extend_from_slice(sample.as_bytes());
        assert_eq!(decode_wsl_output(&utf8_bom), sample);
        assert_eq!(decode_wsl_output(&[]), "");

        // P2-2: Odd-length UTF-16LE buffers (both with BOM and BOM-less) append U+FFFD without panic.
        let mut odd_bom = encode_utf16le(zh, true);
        odd_bom.push(0x41);
        assert_eq!(decode_wsl_output(&odd_bom), format!("{zh}\u{FFFD}"));

        let mut odd_nobom = encode_utf16le(zh, false);
        odd_nobom.push(0x41);
        assert_eq!(decode_wsl_output(&odd_nobom), format!("{zh}\u{FFFD}"));

        // P2-2: Equal even/odd NUL ties in BOM-less UTF-16LE (both ASCII-range and non-UTF-8 bytes).
        let tie_utf16le = encode_utf16le("一2", false);
        assert_eq!(tie_utf16le, vec![0x00, 0x4E, 0x32, 0x00]);
        assert_eq!(decode_wsl_output(&tie_utf16le), "一2");

        let tie_non_utf8 = encode_utf16le("\u{9000}2", false);
        assert_eq!(tie_non_utf8, vec![0x00, 0x90, 0x32, 0x00]);
        assert!(std::str::from_utf8(&tie_non_utf8).is_err());
        assert_eq!(decode_wsl_output(&tie_non_utf8), "\u{9000}2");
    }

    #[test]
    fn wsl_preflight_parsers_handle_default_marker_wsl1_missing_distro_and_old_kernel() {
        let status_ok = "\
Default Distribution: Ubuntu-22.04\r\n\
Default Version: 2\r\n\
WSL version: 2.2.4.0\r\n\
Kernel version: 5.15.153.1-2\r\n";
        let list_ok = "\
  NAME                   STATE           VERSION\r\n\
* Ubuntu-22.04           Running         2\r\n\
  EOStage-ISCE3          Stopped         2\r\n\
  LegacyDistro           Stopped         1\r\n";

        // Decode through UTF-16LE without BOM to test full pipeline.
        let status_decoded = decode_wsl_output(&encode_utf16le(status_ok, false));
        let list_decoded = decode_wsl_output(&encode_utf16le(list_ok, true));

        let report = evaluate_wsl2_preflight("EOStage-ISCE3", &status_decoded, &list_decoded);
        assert!(report.available, "blockers: {:?}", report.blockers);
        assert!(report.host_supported);
        assert!(report.supports_dockerless_linux);
        assert_eq!(report.distro_state, Wsl2DistroState::Stopped);
        assert_eq!(report.distro_version, Some(2));
        assert_eq!(report.installed_distros.len(), 3);
        assert!(report.installed_distros[0].is_default);
        assert_eq!(report.installed_distros[0].name, "Ubuntu-22.04");
        assert_eq!(report.installed_distros[0].state, Wsl2DistroState::Running);
        assert_eq!(
            report.host_status.as_ref().unwrap().kernel_semver,
            Some((5, 15, 153))
        );

        // Reject WSL1 distro
        let wsl1_report = evaluate_wsl2_preflight("LegacyDistro", &status_decoded, &list_decoded);
        assert!(!wsl1_report.available);
        assert!(wsl1_report
            .blockers
            .iter()
            .any(|b| b.contains(WSL2_VERSION_1_UNSUPPORTED_CODE)));

        // Reject missing EOStage-ISCE3
        let list_missing = "  NAME STATE VERSION\n* Ubuntu-22.04 Running 2\n";
        let missing_report =
            evaluate_wsl2_preflight("EOStage-ISCE3", &status_decoded, list_missing);
        assert!(!missing_report.available);
        assert_eq!(missing_report.distro_state, Wsl2DistroState::NotInstalled);
        assert!(missing_report
            .blockers
            .iter()
            .any(|b| b.contains(WSL2_DISTRO_NOT_INSTALLED_CODE)));

        // Reject kernel < 5.15
        let status_old_kernel = "Default Version: 2\nKernel version: 5.10.102.1\n";
        let old_k_report =
            evaluate_wsl2_preflight("EOStage-ISCE3", status_old_kernel, &list_decoded);
        assert!(!old_k_report.available);
        assert!(old_k_report
            .blockers
            .iter()
            .any(|b| b.contains(WSL2_KERNEL_TOO_OLD_CODE)));

        // Reject virtualization disabled
        let status_no_virt = "Error: 0x80370102 Please enable the Virtual Machine Platform Windows feature and ensure virtualization is enabled in the BIOS.\n";
        let no_virt_report = evaluate_wsl2_preflight("EOStage-ISCE3", status_no_virt, "");
        assert!(!no_virt_report.available);
        assert!(!no_virt_report.host_supported);
        assert!(no_virt_report
            .blockers
            .iter()
            .any(|b| b.contains(WSL2_NOT_ENABLED_CODE)));

        // P1-3: Fail closed when kernel version is missing/unparseable from wsl --status
        let status_no_kernel = "Default Distribution: Ubuntu-22.04\nDefault Version: 2\n";
        let no_k_report = evaluate_wsl2_preflight("EOStage-ISCE3", status_no_kernel, &list_decoded);
        assert!(!no_k_report.available);
        assert!(no_k_report
            .blockers
            .iter()
            .any(|b| b.contains(WSL2_KERNEL_TOO_OLD_CODE)));

        // P1-3: Japanese (ja) wsl --status valid (>= 5.15) and too-old (< 5.15) kernel
        let status_ja_ok = "既定のディストリビューション: Ubuntu-22.04\r\n既定のバージョン: 2\r\nWSL バージョン: 2.2.4.0\r\nカーネル バージョン: 5.15.153.1-2\r\n";
        let ja_ok = evaluate_wsl2_preflight("EOStage-ISCE3", status_ja_ok, &list_decoded);
        assert!(ja_ok.available, "ja blockers: {:?}", ja_ok.blockers);
        assert_eq!(
            ja_ok.host_status.as_ref().unwrap().kernel_semver,
            Some((5, 15, 153))
        );

        let status_ja_old = "既定のディストリビューション: Ubuntu-22.04\r\n既定のバージョン: 2\r\nカーネル バージョン: 5.10.16.3\r\n";
        let ja_old = evaluate_wsl2_preflight("EOStage-ISCE3", status_ja_old, &list_decoded);
        assert!(!ja_old.available);
        assert!(ja_old
            .blockers
            .iter()
            .any(|b| b.contains(WSL2_KERNEL_TOO_OLD_CODE)));

        // P1-3: Non-zero wsl.exe exit codes fail closed even with unrecognized localized errors
        let nz_status = evaluate_wsl2_preflight_with_exit_codes(
            "EOStage-ISCE3",
            1,
            "Unrecognized localized WSL error\n",
            0,
            &list_decoded,
        );
        assert!(!nz_status.available);
        assert!(!nz_status.host_supported);
        assert!(nz_status
            .blockers
            .iter()
            .any(|b| b.contains(WSL2_NOT_ENABLED_CODE)));

        let nz_list = evaluate_wsl2_preflight_with_exit_codes(
            "EOStage-ISCE3",
            0,
            &status_decoded,
            1,
            "HCS_E_SERVICE_NOT_AVAILABLE (0x80370114)\n",
        );
        assert!(!nz_list.available);
        assert!(!nz_list.host_supported);
        assert!(nz_list
            .blockers
            .iter()
            .any(|b| b.contains(WSL2_NOT_ENABLED_CODE)));

        // PR #304 P1: Packaged Microsoft Store WSL2 omits kernel version in `wsl --status`
        // and reports it in `wsl --version` (EN, ZH, JA).
        let store_status_no_kernel = "Default Distribution: Ubuntu-22.04\r\nDefault Version: 2\r\n";
        for (lang, ver_out) in [
            (
                "en",
                "WSL version: 2.3.26.0\r\nKernel version: 5.15.153.1-2\r\nWSLg version: 1.0.65\r\n",
            ),
            ("zh", "WSL 版本: 2.3.26.0\r\n内核版本: 5.15.153.1-2\r\n"),
            (
                "ja",
                "WSL バージョン: 2.3.26.0\r\nカーネル バージョン: 5.15.153.1-2\r\n",
            ),
        ] {
            let store_ok = evaluate_wsl2_preflight_raw(
                "EOStage-ISCE3",
                &Wsl2PreflightRaw {
                    status_exit: 0,
                    status_output: store_status_no_kernel.to_owned(),
                    version_exit: Some(0),
                    version_output: Some(ver_out.to_owned()),
                    list_exit: 0,
                    list_output: list_decoded.clone(),
                },
            );
            assert!(
                store_ok.available,
                "expected Store WSL2 {lang} fallback to succeed, blockers: {:?}",
                store_ok.blockers
            );
            assert_eq!(
                store_ok.host_status.as_ref().unwrap().kernel_semver,
                Some((5, 15, 153))
            );
        }

        // Store WSL2 where `wsl --version` reports kernel < 5.15 still fails closed.
        let store_old_kernel = evaluate_wsl2_preflight_raw(
            "EOStage-ISCE3",
            &Wsl2PreflightRaw {
                status_exit: 0,
                status_output: store_status_no_kernel.to_owned(),
                version_exit: Some(0),
                version_output: Some(
                    "WSL version: 2.0.0.0\r\nKernel version: 5.10.102.1\r\n".to_owned(),
                ),
                list_exit: 0,
                list_output: list_decoded.clone(),
            },
        );
        assert!(!store_old_kernel.available);
        assert!(store_old_kernel
            .blockers
            .iter()
            .any(|b| b.contains(WSL2_KERNEL_TOO_OLD_CODE)));

        // When BOTH `wsl --status` and `wsl --version` omit kernel version or fail, fail closed.
        let both_missing = evaluate_wsl2_preflight_raw(
            "EOStage-ISCE3",
            &Wsl2PreflightRaw {
                status_exit: 0,
                status_output: store_status_no_kernel.to_owned(),
                version_exit: Some(1),
                version_output: Some("Invalid command line option: --version\r\n".to_owned()),
                list_exit: 0,
                list_output: list_decoded,
            },
        );
        assert!(!both_missing.available);
        assert!(both_missing
            .blockers
            .iter()
            .any(|b| b.contains(WSL2_KERNEL_TOO_OLD_CODE)));
    }

    #[test]
    fn bwrap_sandbox_argv_enforces_zone_r_ro_never_binds_mnt_root_and_gates_gpu() {
        let base_spec = BwrapSandboxSpec {
            zone_r_mounts: vec![
                BwrapZoneRMount {
                    mount_id: "slc".to_owned(),
                    host_wsl_path: "/mnt/d/SAR/NISAR_RSLC".to_owned(),
                },
                BwrapZoneRMount {
                    mount_id: "dem".to_owned(),
                    host_wsl_path: "/mnt/d/DEM/cop30".to_owned(),
                },
            ],
            zone_w_ext4_path: "/var/eostage/workspaces/ws01/runs/r01".to_owned(),
            conda_env_dir: "/opt/eostage-env".to_owned(),
            work_subdir_rel: "work".to_owned(),
            gpu_enabled: false,
            network_policy: NetworkPolicy::Deny,
            workspace_scratch_dir: Some("/zone_w/work".to_owned()),
            outputs_dir: Some("/zone_w/qc".to_owned()),
            mounts_json: Some(r#"{"slc":"/zone_r/slc"}"#.to_owned()),
            extra_env: BTreeMap::from([("SAR_TRACK".to_owned(), "042".to_owned())]),
            command_argv: vec![
                "/opt/eostage-env/bin/python3".to_owned(),
                "/zone_w/scripts/eostage_isce3.py".to_owned(),
            ],
        };

        let argv_cpu = build_bwrap_sandbox_argv(&base_spec).expect("valid CPU bwrap argv");
        assert_eq!(argv_cpu[0], "bwrap");
        assert!(argv_cpu.contains(&"--unshare-net".to_owned()));
        assert!(argv_cpu.contains(&"--unshare-pid".to_owned()));
        assert!(argv_cpu.contains(&"--die-with-parent".to_owned()));
        assert!(argv_cpu.contains(&"--new-session".to_owned()));
        assert!(!argv_cpu.iter().any(|a| a == "/mnt"));
        assert!(!argv_cpu.iter().any(|a| a == "/dev/dxg"));
        assert!(!argv_cpu.iter().any(|a| a == "/usr/lib/wsl/lib"));
        assert!(!argv_cpu.iter().any(|a| a == "sh" || a == "-c"));

        // Verify Zone-R mounts are strictly `--ro-bind` (never `--bind`).
        let slc_pos = argv_cpu
            .iter()
            .position(|a| a == "/mnt/d/SAR/NISAR_RSLC")
            .unwrap();
        assert_eq!(argv_cpu[slc_pos - 1], "--ro-bind");
        assert_eq!(argv_cpu[slc_pos + 1], "/zone_r/slc");

        let zone_w_pos = argv_cpu
            .iter()
            .position(|a| a == "/var/eostage/workspaces/ws01/runs/r01")
            .unwrap();
        assert_eq!(argv_cpu[zone_w_pos - 1], "--bind");
        assert_eq!(argv_cpu[zone_w_pos + 1], "/zone_w");

        // Verify offline guardrails
        let proj_pos = argv_cpu.iter().position(|a| a == "PROJ_NETWORK").unwrap();
        assert_eq!(argv_cpu[proj_pos - 1], "--setenv");
        assert_eq!(argv_cpu[proj_pos + 1], "OFF");
        let noproxy_pos = argv_cpu.iter().position(|a| a == "NO_PROXY").unwrap();
        assert_eq!(argv_cpu[noproxy_pos + 1], "*");

        // GPU enabled adds `/usr/lib/wsl/lib` RO bind and `/dev/dxg` AFTER `--dev /dev`.
        let mut gpu_spec = base_spec.clone();
        gpu_spec.gpu_enabled = true;
        let argv_gpu = build_bwrap_sandbox_argv(&gpu_spec).expect("valid GPU bwrap argv");
        let dev_pos = argv_gpu.iter().position(|a| a == "--dev").unwrap();
        let dxg_pos = argv_gpu.iter().position(|a| a == "--dev-bind").unwrap();
        assert!(
            dev_pos < dxg_pos,
            "--dev /dev must precede --dev-bind /dev/dxg"
        );
        assert_eq!(argv_gpu[dxg_pos + 1], "/dev/dxg");
        assert!(argv_gpu.contains(&"/usr/lib/wsl/lib".to_owned()));
        assert!(argv_gpu.contains(&"LD_LIBRARY_PATH".to_owned()));

        // Reject mounting `/mnt` root or bare drive `/mnt/c`
        for forbidden_mount in ["/mnt", "/mnt/", "/mnt/c", "/mnt/d/", "/etc", "/root"] {
            let mut bad = base_spec.clone();
            bad.zone_r_mounts = vec![BwrapZoneRMount {
                mount_id: "bad".to_owned(),
                host_wsl_path: forbidden_mount.to_owned(),
            }];
            assert!(
                matches!(
                    build_bwrap_sandbox_argv(&bad),
                    Err(Wsl2PathError::SandboxPolicyRejected(_))
                ),
                "expected bwrap rejection for Zone-R '{forbidden_mount}'"
            );
        }

        // Reject Zone-W on DrvFS `/mnt/...`
        let mut bad_zone_w = base_spec.clone();
        bad_zone_w.zone_w_ext4_path = "/mnt/d/work".to_owned();
        assert!(matches!(
            build_bwrap_sandbox_argv(&bad_zone_w),
            Err(Wsl2PathError::SandboxPolicyRejected(_))
        ));

        // Reject Zone-R overlapping Zone-W or conda_env_dir, and conda_env_dir overlapping Zone-W or /zone_w
        let mut overlap = base_spec.clone();
        overlap.zone_r_mounts = vec![BwrapZoneRMount {
            mount_id: "overlap".to_owned(),
            host_wsl_path: "/var/eostage/workspaces/ws01/runs/r01/sub".to_owned(),
        }];
        assert!(matches!(
            build_bwrap_sandbox_argv(&overlap),
            Err(Wsl2PathError::SandboxPolicyRejected(_))
        ));

        let mut conda_in_zone_w = base_spec.clone();
        conda_in_zone_w.conda_env_dir = "/var/eostage/workspaces/ws01/runs/r01/env".to_owned();
        assert!(matches!(
            build_bwrap_sandbox_argv(&conda_in_zone_w),
            Err(Wsl2PathError::SandboxPolicyRejected(_))
        ));

        let mut conda_at_virtual_zone = base_spec.clone();
        conda_at_virtual_zone.conda_env_dir = "/zone_w/env".to_owned();
        assert!(matches!(
            build_bwrap_sandbox_argv(&conda_at_virtual_zone),
            Err(Wsl2PathError::SandboxPolicyRejected(_))
        ));

        let mut zone_r_on_conda = base_spec.clone();
        zone_r_on_conda.zone_r_mounts = vec![BwrapZoneRMount {
            mount_id: "conda_overlap".to_owned(),
            host_wsl_path: "/opt/eostage-env/lib".to_owned(),
        }];
        assert!(matches!(
            build_bwrap_sandbox_argv(&zone_r_on_conda),
            Err(Wsl2PathError::SandboxPolicyRejected(_))
        ));

        // PR #304 P2: AllowLocalhost must fail closed instead of silently dropping --unshare-net
        let mut allow_localhost = base_spec.clone();
        allow_localhost.network_policy = NetworkPolicy::AllowLocalhost;
        assert!(matches!(
            build_bwrap_sandbox_argv(&allow_localhost),
            Err(Wsl2PathError::SandboxPolicyRejected(_))
        ));

        // Reject blocked credential, host-owned, or runtime env vars in extra_env
        for blocked in [
            "EOSTAGE_RUN_ID",
            "AWS_SECRET_ACCESS_KEY",
            "LD_PRELOAD",
            "PATH",
            "PROJ_NETWORK",
        ] {
            let mut bad_env = base_spec.clone();
            bad_env
                .extra_env
                .insert(blocked.to_owned(), "evil".to_owned());
            assert!(
                matches!(
                    build_bwrap_sandbox_argv(&bad_env),
                    Err(Wsl2PathError::SandboxPolicyRejected(_))
                ),
                "expected blocked env rejection for {blocked}"
            );
        }
    }
}
