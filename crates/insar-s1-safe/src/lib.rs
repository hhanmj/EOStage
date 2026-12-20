//! Pure-Rust Sentinel-1 `SLC-BURST` topology planner, SBAS common-stack aligner,
//! and zero-seek streaming `CInt16` measurement TIFF reader/stitcher for ESA `.SAFE`
//! reconstruction.

pub mod error;
pub mod planner;
pub mod sbas;
pub mod stitch;
pub mod tiff_io;
pub mod types;

pub use error::S1SafeError;
pub use planner::{
    parse_asf_burst_xml_file, parse_asf_burst_xml_reader, plan_burst_topology,
    suggest_esd_neighbor_bursts, validate_asset_pairs, BurstAssetPair, BurstMetadata, DedupReason,
    DeduplicatedBurst, EsdGuardrailWarning, EsdNeighborSuggestion, NeighborDirection, PlannedBurst,
    PlannedSwathGroup, PlannerOptions, TopologyPlan, XmlBurstSelector,
    DEFAULT_IW_BURST_SPACING_SECS, DEFAULT_MAX_BURST_GAP_SECS,
    DEFAULT_OVERLAP_DEDUP_THRESHOLD_SECS, ESD_MIN_BURSTS,
};
pub use sbas::{
    align_sbas_stacks, IncompleteAcquisitionDate, SbasAlignmentOptions, SbasAlignmentReport,
    SbasBurstObservation, SbasTrackAlignment, SbasTrackKey,
};
pub use stitch::{
    compute_stitched_grid, stitch_bursts_to_tiff, BurstGridSlot, StitchOptions, StitchReport,
    StitchedGridLayout,
};
pub use tiff_io::{
    compute_measurement_tiff_layout, default_wgs84_geo_double_params,
    default_wgs84_geo_key_directory, parse_tiff_metadata, ImageStatistics, MeasurementTiffLayout,
    MeasurementTiffSpec, MeasurementTiffSummary, MeasurementTiffWriter, TiffByteOrder,
    TiffMetadata, TiffReader, TiffVersion, DEFAULT_GEO_ASCII_PARAMS, MAX_CLASSIC_TIFF_BYTES,
    MAX_TIFF_BUFFER_BYTES,
};
pub use types::{
    BurstGroupKey, GeoPoint, ParsedBurstId, PassDirection, Platform, Polarization, Subswath,
    UtcTimestamp,
};
