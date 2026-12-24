use std::io;

use insar_s1_safe::S1SafeError;
use thiserror::Error;

/// Error type returned by all `insar-burst-l2` operations.
#[derive(Debug, Error)]
pub enum BurstL2Error {
    #[error("I/O error during {context}: {source}")]
    Io {
        context: String,
        #[source]
        source: io::Error,
    },

    #[error("Sentinel-1 SAFE error: {0}")]
    S1Safe(#[from] S1SafeError),

    #[error("invalid request: {0}")]
    InvalidRequest(String),

    #[error("incompatible burst pair on {field}: master={master}, secondary={secondary}")]
    IncompatiblePair {
        field: String,
        master: String,
        secondary: String,
    },

    #[error("XML metadata parse error: {0}")]
    XmlParse(String),

    #[error("insufficient orbit coverage: {reason}")]
    OrbitCoverageInsufficient { reason: String },

    #[error("unsupported DEM coordinate reference system: {reason}")]
    DemCrsUnsupported { reason: String },

    #[error("external DEM has insufficient overlap with burst (coverage={coverage_ratio:.4})")]
    DemNoOverlap { coverage_ratio: f64 },

    #[error("DEM GeoTIFF decode error: {0}")]
    DemDecode(String),

    #[error("Range-Doppler geometry failed to converge: {reason}")]
    GeometryDidNotConverge { reason: String },

    #[error("output path already exists (overwrite=false): {path}")]
    OutputAlreadyExists { path: String },

    #[error("arithmetic overflow: {0}")]
    ArithmeticOverflow(String),

    #[error("GeoTIFF encode error: {0}")]
    TiffEncode(String),

    #[error("PNG encode error: {0}")]
    PngEncode(String),

    #[error("operation cancelled by caller")]
    Cancelled,
}

impl BurstL2Error {
    pub(crate) fn io(context: impl Into<String>, source: io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }
}
