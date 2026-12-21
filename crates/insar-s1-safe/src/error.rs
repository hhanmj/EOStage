use thiserror::Error;

/// Typed errors returned by the Sentinel-1 SLC-BURST to ESA `.SAFE` engine.
#[derive(Debug, Error)]
pub enum S1SafeError {
    #[error("I/O error during {context}: {source}")]
    Io {
        context: String,
        #[source]
        source: std::io::Error,
    },

    #[error("XML parsing error in {context}: {message}")]
    Xml { context: String, message: String },

    #[error("invalid burst ID '{raw}': {reason}")]
    InvalidBurstId { raw: String, reason: String },

    #[error("invalid UTC timestamp '{raw}': {reason}")]
    InvalidTimestamp { raw: String, reason: String },

    #[error("invalid burst asset pair: {reason}")]
    InvalidAssetPair { reason: String },

    #[error("no burst inputs were provided")]
    EmptyInput,

    #[error("unsupported Sentinel-1 platform '{raw}'")]
    UnsupportedPlatform { raw: String },

    #[error("unsupported Sentinel-1 IW subswath '{raw}'")]
    UnsupportedSubswath { raw: String },

    #[error("unsupported Sentinel-1 polarization '{raw}'")]
    UnsupportedPolarization { raw: String },

    #[error("unsupported Sentinel-1 pass direction '{raw}'")]
    UnsupportedPassDirection { raw: String },

    #[error("incompatible burst group for '{field}': expected '{expected}', got '{actual}'")]
    IncompatibleBurstGroup {
        field: String,
        expected: String,
        actual: String,
    },

    #[error("invalid burst parameter '{field}' ({value}): {reason}")]
    InvalidBurstParameter {
        field: String,
        value: String,
        reason: String,
    },

    #[error("duplicate burst conflict for '{burst_key}': {reason}")]
    DuplicateBurstConflict { burst_key: String, reason: String },

    #[error(
        "burst spacing gap detected in group {group_key}: burst {prev_burst_id} -> {next_burst_id} delta {delta_secs:.6}s exceeds max allowed {max_allowed_secs:.6}s"
    )]
    BurstGapDetected {
        group_key: String,
        prev_burst_id: u32,
        next_burst_id: u32,
        delta_secs: f64,
        max_allowed_secs: f64,
    },

    #[error(
        "non-monotonic azimuth time in group {group_key}: burst {prev_burst_id} -> {next_burst_id}"
    )]
    NonMonotonicAzimuthTime {
        group_key: String,
        prev_burst_id: u32,
        next_burst_id: u32,
    },

    #[error(
        "insufficient bursts for TOPS ESD in group {group_key}: got {burst_count}, minimum required is 2"
    )]
    EsdInsufficientBursts {
        group_key: String,
        burst_count: usize,
    },

    #[error("missing required metadata field '{field}'")]
    MissingRequiredMetadata { field: String },

    #[error("ambiguous XML selection in {context}: {reason}")]
    AmbiguousXmlSelection { context: String, reason: String },

    #[error("invalid TIFF format: {reason}")]
    TiffFormat { reason: String },

    #[error("unsupported TIFF compression scheme: {compression}")]
    UnsupportedTiffCompression { compression: u16 },

    #[error(
        "unsupported TIFF predictor {predictor} for bits_per_sample={bits_per_sample:?}, samples_per_pixel={samples_per_pixel}"
    )]
    UnsupportedTiffPredictor {
        predictor: u16,
        bits_per_sample: Vec<u16>,
        samples_per_pixel: u16,
    },

    #[error(
        "unsupported complex pixel format: sample_format={sample_format:?}, bits_per_sample={bits_per_sample:?}, samples_per_pixel={samples_per_pixel}"
    )]
    UnsupportedComplexFormat {
        sample_format: Vec<u16>,
        bits_per_sample: Vec<u16>,
        samples_per_pixel: u16,
    },

    #[error(
        "TIFF buffer limit exceeded: required {required_bytes} bytes, limit is {limit_bytes} bytes"
    )]
    TiffBufferLimitExceeded {
        required_bytes: u64,
        limit_bytes: u64,
    },

    #[error("truncated TIFF file: {reason}")]
    TiffTruncated { reason: String },

    #[error(
        "BigTIFF required: estimated output size {estimated_bytes} bytes reaches or exceeds Classic TIFF safety limit {limit_bytes} bytes"
    )]
    BigTiffRequired {
        estimated_bytes: u64,
        limit_bytes: u64,
    },

    #[error("integer overflow during {context}")]
    ArithmeticOverflow { context: String },

    #[error(
        "input TIFF dimensions mismatch burst metadata for burst {relative_burst_id}: metadata {meta_width}x{meta_height}, TIFF {tiff_width}x{tiff_height}"
    )]
    TiffDimensionMismatch {
        relative_burst_id: u32,
        meta_width: u32,
        meta_height: u32,
        tiff_width: u32,
        tiff_height: u32,
    },

    #[error("destination SAFE directory already exists: '{path}'")]
    OutputAlreadyExists { path: String },

    #[error("SAFE verification failed: {reason}")]
    VerificationFailed { reason: String },
}

impl S1SafeError {
    pub(crate) fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }

    pub(crate) fn overflow(context: impl Into<String>) -> Self {
        Self::ArithmeticOverflow {
            context: context.into(),
        }
    }

    pub(crate) fn verify_failed(reason: impl Into<String>) -> Self {
        Self::VerificationFailed {
            reason: reason.into(),
        }
    }
}
