//! Pure-Rust Sentinel-1 `SLC-BURST` topology planner, SBAS common-stack aligner,
//! zero-seek streaming `CInt16` measurement TIFF reader/stitcher, ESA PSD XML
//! reconstructor, atomic `.SAFE` assembler, and independent fail-closed verifier.

pub mod assemble;
pub mod error;
pub mod local_batch;
pub mod manifest;
pub mod planner;
pub mod sbas;
pub mod stitch;
pub mod tiff_io;
pub mod types;
pub mod verify;
pub mod xml_reconstruct;

pub use assemble::{assemble_safe_product, AssembleOptions, AssembleReport, AssembledStreamReport};
pub use error::S1SafeError;
pub use local_batch::{
    plan_local_s1_burst_safe, reconstruct_local_s1_burst_safe, FailedSafeGroupEntry,
    LocalBurstOrphanEntry, LocalBurstOrphanKind, LocalBurstSafePlanReport,
    LocalBurstSafePlanRequest, LocalBurstSafeReconstructReport, LocalBurstSafeReconstructRequest,
    PlannedSafeGroupSummary, ReconstructedSafeDeliverable, SkippedSafeEntry,
    LOCAL_BURST_MAX_ORPHAN_ENTRIES, LOCAL_BURST_MAX_SCAN_ENTRIES, LOCAL_BURST_SCAN_MAX_DEPTH,
};
pub use manifest::{
    build_manifest_safe_bytes, build_map_overlay_kml_bytes, compute_product_footprint,
    crc16_ccitt_false, format_safe_dir_name, format_stream_stem, validate_posix_relative_href,
    FootprintCorners, ManifestFileEntry, ManifestSpec, MAX_MISSION_DATA_TAKE_ID,
};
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
    BurstGroupKey, GeoPoint, ParsedBurstId, PassDirection, Platform, Polarization,
    PolarizationClass, Subswath, UtcTimestamp,
};
pub use verify::{
    verify_safe_directory, verify_safe_directory_with_expected_name, SafeVerificationReport,
};
pub use xml_reconstruct::{
    parse_xml_file, parse_xml_str, precompute_stream_geogrid_and_timing, reconstruct_stream_xmls,
    write_bytes_with_md5, write_xml_file_with_md5, ReconstructedStreamXmls, RemappedGeoGridPoint,
    SourceIpfSoftware, SourceManifestHints, StreamXmlPaths, WrittenFileDigest, XmlChild,
    XmlElement,
};
