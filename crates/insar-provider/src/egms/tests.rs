//! Offline unit and loopback HTTP tests for the pure-Rust EGMS provider.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use ring::signature::{KeyPair, RsaKeyPair, UnparsedPublicKey, RSA_PKCS1_2048_8192_SHA256};
use serde_json::{json, Value};

use crate::declarative_catalog::security::SecurityConfig;
use crate::declarative_catalog::spatial::AoiPolygon;

use super::auth::{
    scrub_egms_error, sign_rs256_jwt_assertion, validate_token_uri, CachedBearerToken,
    ClmsTokenManager, JWT_BEARER_GRANT_TYPE, MAX_JWT_TTL_SECONDS,
    TOKEN_EXPIRY_SAFETY_MARGIN_SECONDS,
};
use super::client::{resolve_archive_download_url, validate_safe_token, EgmsClient};
use super::models::{
    ClmsServiceKey, EgmsDirection, EgmsLevel, EgmsOrthoComponent, EgmsRelease, EgmsSearchRequest,
    EgmsSwath,
};
use super::parquet_mirror::{
    CommunityMirrorClient, CommunityMirrorConfig, COMMUNITY_MIRROR_PROVENANCE,
    SOURCE_COOP_BASE_PATH,
};
use super::spatial::{
    filter_hit_by_aoi, parse_bbox_array, plan_egms_query_bboxes, EGMS_MAX_SINGLE_QUERY_DEGREES,
    EGMS_SUBDIVISION_TILE_DEGREES,
};
use super::{EgmsClientConfig, EgmsError, CLMS_HOST, EGMS_ATTRIBUTION};
use crate::diagnostics::SecretScrubber;

/// Ephemeral synthetic 2048-bit RSA PKCS#8 DER bytes strictly for offline signing tests.
const SYNTHETIC_PKCS8_DER: &[u8] = &[
    0x30, 0x82, 0x04, 0xbe, 0x02, 0x01, 0x00, 0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7,
    0x0d, 0x01, 0x01, 0x01, 0x05, 0x00, 0x04, 0x82, 0x04, 0xa8, 0x30, 0x82, 0x04, 0xa4, 0x02, 0x01,
    0x00, 0x02, 0x82, 0x01, 0x01, 0x00, 0xec, 0x7d, 0xaa, 0x48, 0x98, 0x15, 0x27, 0x0e, 0x4a, 0x03,
    0x75, 0x1c, 0xa5, 0x1f, 0xd6, 0xe1, 0x49, 0xa2, 0x68, 0x9e, 0x86, 0x9b, 0x23, 0x04, 0x03, 0x5d,
    0x76, 0x44, 0xdf, 0x30, 0x1c, 0x81, 0xbe, 0x27, 0x71, 0xe4, 0x9e, 0xda, 0x53, 0x1d, 0x26, 0x4f,
    0xc3, 0xf6, 0xfc, 0x03, 0x5f, 0xc0, 0xcb, 0xfc, 0x08, 0xa0, 0x0a, 0xe2, 0x80, 0xf0, 0xee, 0xb7,
    0x22, 0x16, 0x25, 0x17, 0xc1, 0xb6, 0xc9, 0xae, 0xa4, 0xbb, 0x4b, 0x67, 0x39, 0x63, 0x92, 0xd1,
    0x72, 0x8a, 0xdc, 0xa3, 0x8f, 0x0a, 0x74, 0xcd, 0x2e, 0x1a, 0x47, 0x99, 0xfd, 0xe5, 0x8f, 0x2e,
    0x88, 0x62, 0x88, 0xb9, 0xce, 0x1e, 0x08, 0x6b, 0x88, 0xad, 0xc3, 0x8b, 0x80, 0x18, 0x11, 0xcd,
    0xd4, 0x41, 0xe8, 0x0e, 0x27, 0x81, 0xda, 0xb7, 0x56, 0x4e, 0x48, 0xd8, 0xdf, 0x52, 0xd8, 0x16,
    0xd1, 0x5e, 0xa7, 0x5b, 0x50, 0x0a, 0xbf, 0x52, 0x37, 0x43, 0x68, 0xcb, 0x39, 0x54, 0x76, 0xf8,
    0x54, 0x51, 0x10, 0x85, 0x54, 0x64, 0x44, 0xaa, 0x7b, 0x86, 0x91, 0x7a, 0xcd, 0x37, 0xf4, 0x50,
    0xdf, 0x20, 0x13, 0x62, 0xb4, 0x4b, 0x4d, 0xf2, 0x96, 0xb2, 0xd6, 0x37, 0x81, 0xc3, 0xa0, 0x0f,
    0x20, 0x0f, 0xc4, 0x74, 0x1c, 0x8e, 0xfa, 0x3b, 0x69, 0x08, 0x64, 0xed, 0xef, 0x69, 0x87, 0xed,
    0xae, 0xb7, 0x48, 0x13, 0xc9, 0x71, 0xe5, 0x94, 0xe7, 0x42, 0x9c, 0x65, 0x61, 0xca, 0x5a, 0x53,
    0x98, 0x99, 0xbc, 0x00, 0x54, 0x5c, 0xf5, 0x77, 0x7c, 0x15, 0xd4, 0xf9, 0x1b, 0xb1, 0x37, 0xf5,
    0x3c, 0x33, 0x03, 0xaf, 0x86, 0x50, 0xca, 0x2c, 0x77, 0x68, 0x3c, 0x4d, 0x2c, 0x2f, 0xd8, 0x3d,
    0xcf, 0xb7, 0xa4, 0x6a, 0xf6, 0x11, 0x43, 0x70, 0x18, 0xb2, 0x4a, 0x60, 0xec, 0xdc, 0x1f, 0xc6,
    0xf1, 0x03, 0x15, 0xb8, 0x0e, 0xe3, 0x02, 0x03, 0x01, 0x00, 0x01, 0x02, 0x82, 0x01, 0x00, 0x24,
    0x19, 0xf0, 0xe7, 0x41, 0x14, 0x25, 0x90, 0xa8, 0x5a, 0xcb, 0xc3, 0x72, 0x2f, 0xa0, 0x99, 0x66,
    0xa8, 0xbc, 0xc8, 0xca, 0x6a, 0x9f, 0x57, 0x4a, 0xfe, 0x37, 0x02, 0x3f, 0x81, 0xf4, 0x30, 0x18,
    0x2b, 0xa4, 0x56, 0xce, 0xab, 0x2c, 0x79, 0xec, 0x31, 0xcc, 0x0c, 0x05, 0x9f, 0xac, 0x3b, 0xdd,
    0xc7, 0xdd, 0x37, 0x35, 0x42, 0x2b, 0x85, 0xdc, 0x23, 0x27, 0xb8, 0x72, 0xb4, 0x24, 0x35, 0xb7,
    0xa7, 0x09, 0xed, 0xaf, 0x8e, 0x93, 0xf3, 0xaf, 0xe3, 0x7a, 0x55, 0x59, 0x66, 0x3c, 0x7d, 0x4f,
    0xa4, 0x4c, 0xcf, 0xe5, 0x33, 0x4c, 0x4f, 0x81, 0x62, 0x8c, 0x9e, 0x62, 0x19, 0xdf, 0x2d, 0xb5,
    0x82, 0x58, 0xec, 0x91, 0xc7, 0xd7, 0x67, 0x95, 0x3c, 0x33, 0x15, 0x56, 0x8b, 0xe6, 0x9b, 0x0b,
    0x9c, 0xe6, 0x37, 0x70, 0x26, 0x6f, 0x3d, 0x11, 0xd0, 0xb5, 0xe8, 0x79, 0xaa, 0xd6, 0x56, 0x6a,
    0x8b, 0x9c, 0x81, 0xed, 0x32, 0x53, 0xd6, 0xed, 0x5d, 0x81, 0x5b, 0xa0, 0x24, 0x1c, 0x0d, 0x98,
    0xae, 0xc2, 0x50, 0x6f, 0x0a, 0xfd, 0x11, 0x19, 0x2f, 0xbf, 0xb4, 0x99, 0xaf, 0x22, 0x53, 0x86,
    0x53, 0xf7, 0xe2, 0x06, 0x7c, 0x08, 0x17, 0x02, 0x62, 0x8c, 0xc6, 0x96, 0x37, 0x20, 0x00, 0x51,
    0xc9, 0xd1, 0x79, 0xf7, 0x05, 0x66, 0x37, 0x40, 0xdc, 0x3f, 0x42, 0xc5, 0x25, 0x20, 0xce, 0xc2,
    0xb5, 0x12, 0xb7, 0xaa, 0xad, 0x1e, 0x8c, 0x0c, 0x2c, 0x67, 0x26, 0xa2, 0x3f, 0xa4, 0x2d, 0xbf,
    0x63, 0x09, 0xb9, 0x52, 0xcb, 0x3a, 0x9f, 0xe9, 0xff, 0xdd, 0x22, 0xac, 0x98, 0x56, 0xf6, 0x8e,
    0xc1, 0x50, 0xd1, 0x29, 0xf8, 0x0b, 0x5d, 0xef, 0x99, 0x3f, 0xd4, 0x49, 0x0d, 0xc7, 0x88, 0xa8,
    0xd1, 0x62, 0xb2, 0xdb, 0x46, 0x62, 0x18, 0xe5, 0x52, 0x19, 0x9c, 0x0f, 0x59, 0xde, 0xd9, 0x02,
    0x81, 0x81, 0x00, 0xf7, 0x86, 0xa5, 0x4c, 0x69, 0x80, 0xed, 0xdd, 0x84, 0xd6, 0x91, 0xae, 0x07,
    0x54, 0xfe, 0xf1, 0x28, 0x87, 0xd4, 0xc8, 0x47, 0x01, 0x0d, 0x00, 0x35, 0x69, 0x8d, 0x8d, 0x99,
    0x22, 0x52, 0x84, 0x10, 0x14, 0x1e, 0xe7, 0xff, 0x49, 0x0d, 0x85, 0x8a, 0x1d, 0x94, 0xa6, 0x55,
    0xdb, 0xeb, 0x1f, 0x10, 0xec, 0x87, 0x3d, 0x6a, 0xf5, 0x1a, 0xc9, 0x8f, 0xe9, 0xd1, 0x7f, 0xe5,
    0xe0, 0x45, 0x5c, 0x4f, 0x7c, 0x2b, 0x1c, 0xa2, 0x9d, 0x28, 0x40, 0x16, 0xf9, 0xb0, 0x74, 0x1f,
    0x0b, 0x55, 0xc8, 0x09, 0xc4, 0x30, 0x37, 0xb5, 0xd2, 0x75, 0xf3, 0xd5, 0x14, 0xe4, 0x23, 0xfe,
    0x49, 0x6b, 0xf2, 0x84, 0xf2, 0x63, 0x75, 0xac, 0x4d, 0x74, 0xb0, 0x09, 0xfb, 0x63, 0x56, 0x46,
    0x21, 0xcc, 0x42, 0x68, 0xf1, 0xee, 0x80, 0xf1, 0xc2, 0xec, 0xad, 0x95, 0xab, 0x8a, 0xef, 0x06,
    0x83, 0xf5, 0xf9, 0x02, 0x81, 0x81, 0x00, 0xf4, 0x96, 0x4e, 0x6f, 0x93, 0xe6, 0xd1, 0x91, 0x3e,
    0xdc, 0x55, 0x41, 0x6a, 0x75, 0x19, 0x0e, 0x38, 0xa5, 0x06, 0x56, 0x43, 0xbc, 0x29, 0xb7, 0x83,
    0xed, 0x10, 0xe6, 0xb1, 0x2b, 0xd2, 0x42, 0xde, 0x55, 0xa7, 0x59, 0x44, 0xba, 0xee, 0x04, 0x5f,
    0x1c, 0xbf, 0x22, 0xae, 0x19, 0x86, 0x4a, 0x3c, 0xd9, 0xdb, 0xed, 0x05, 0xa1, 0x8a, 0xcc, 0x56,
    0x58, 0xd7, 0x23, 0x7d, 0xaf, 0x95, 0x3b, 0x40, 0x8e, 0xfe, 0x7a, 0xf8, 0x78, 0x44, 0x90, 0x80,
    0x44, 0x0f, 0x0a, 0x5d, 0x2b, 0xb1, 0x13, 0xb9, 0x07, 0x22, 0x5a, 0x98, 0xae, 0xa0, 0x70, 0x76,
    0xcd, 0x7b, 0x58, 0x1f, 0x1a, 0x24, 0x60, 0x3f, 0x79, 0x02, 0xcd, 0xc2, 0x49, 0xa8, 0xaf, 0x1b,
    0x5d, 0x99, 0xa5, 0x3e, 0xa8, 0x21, 0xfa, 0xc1, 0x1b, 0x9f, 0x85, 0xc6, 0xaa, 0xc9, 0x11, 0xe1,
    0xe9, 0xfd, 0x39, 0xb6, 0xbe, 0xf2, 0xbb, 0x02, 0x81, 0x80, 0x79, 0xdd, 0x76, 0xc0, 0x9a, 0x28,
    0xf9, 0xf3, 0x58, 0x15, 0x73, 0xff, 0xe4, 0x68, 0x3a, 0x64, 0x6c, 0xfa, 0x03, 0x0e, 0xdf, 0xb6,
    0x6a, 0xba, 0x31, 0x91, 0xd8, 0x39, 0x60, 0xad, 0x7f, 0x46, 0xb9, 0xcb, 0xce, 0x33, 0x96, 0x82,
    0x56, 0xff, 0xea, 0x32, 0x0a, 0x1f, 0xa2, 0xa1, 0xf5, 0xae, 0x83, 0xdc, 0x8f, 0xf0, 0xf3, 0x19,
    0xdd, 0xa8, 0x63, 0x0c, 0x51, 0x32, 0xd0, 0xf0, 0x8b, 0xf5, 0x98, 0xc4, 0x9f, 0x4d, 0x27, 0xda,
    0x8c, 0x18, 0x91, 0xb7, 0x38, 0xe2, 0xd2, 0xed, 0xf7, 0xbb, 0xd6, 0xe3, 0x1a, 0x82, 0x33, 0x28,
    0x7d, 0x1e, 0x21, 0x48, 0x79, 0xd2, 0x26, 0xbd, 0xeb, 0x41, 0xa9, 0xa6, 0xd4, 0xc4, 0xf8, 0xa1,
    0xe1, 0xd3, 0x51, 0xf6, 0xcc, 0xbf, 0x8b, 0x23, 0xd4, 0xb6, 0xd5, 0x88, 0x57, 0x4e, 0x70, 0xb8,
    0xf1, 0x61, 0xbd, 0x10, 0x8a, 0x04, 0x88, 0x86, 0xab, 0xb1, 0x02, 0x81, 0x81, 0x00, 0x90, 0x64,
    0x93, 0xd5, 0xa7, 0x39, 0x23, 0x0b, 0x5e, 0x52, 0xf1, 0x39, 0xf7, 0x41, 0x3e, 0x13, 0x79, 0x39,
    0x63, 0x6e, 0x55, 0xfa, 0xa5, 0x9e, 0x23, 0x92, 0x36, 0xe2, 0x1a, 0x42, 0x46, 0x95, 0x17, 0x70,
    0xf5, 0xa4, 0xeb, 0xc0, 0x77, 0x77, 0xb9, 0x36, 0xdd, 0x57, 0xf9, 0xf4, 0x33, 0xa5, 0x6c, 0x1b,
    0x29, 0x8c, 0xda, 0x40, 0x2e, 0x12, 0xc7, 0xff, 0x16, 0xb3, 0x6b, 0x25, 0xd7, 0x31, 0xed, 0xc0,
    0xfd, 0x57, 0x57, 0x8c, 0x98, 0xdd, 0xbd, 0xfb, 0x6f, 0xed, 0xac, 0x67, 0x78, 0xd8, 0xad, 0xe9,
    0x1a, 0x4c, 0xe5, 0xca, 0x62, 0x09, 0x42, 0xf9, 0xb8, 0x11, 0xa3, 0xfa, 0xe8, 0xf2, 0xb1, 0x46,
    0x1d, 0x73, 0x9f, 0x79, 0xa0, 0xce, 0x0f, 0x97, 0xc8, 0x77, 0x17, 0x70, 0x66, 0xef, 0x04, 0x45,
    0xec, 0x7d, 0x2b, 0x75, 0xf3, 0xd2, 0x4c, 0xce, 0xb8, 0xa1, 0xf3, 0xd2, 0xf2, 0xb5, 0x02, 0x81,
    0x81, 0x00, 0xb9, 0xbd, 0x67, 0x40, 0x8d, 0xc7, 0x35, 0xb8, 0x7c, 0x81, 0x57, 0xee, 0xb8, 0x11,
    0xcc, 0x46, 0x88, 0x17, 0xb3, 0x26, 0x66, 0x82, 0x3b, 0x5c, 0xa5, 0x1b, 0x3c, 0x61, 0xd0, 0x48,
    0x69, 0x5a, 0x36, 0x43, 0xef, 0x6d, 0x90, 0x9c, 0x14, 0x22, 0xe8, 0xd9, 0x12, 0x37, 0x34, 0x0f,
    0xf5, 0x5d, 0xd5, 0x51, 0x43, 0xfe, 0x34, 0xf1, 0xe6, 0x10, 0x89, 0x25, 0x9f, 0x60, 0x66, 0xb8,
    0xa9, 0xcc, 0xd0, 0x1d, 0xb0, 0x44, 0x80, 0x8c, 0xe2, 0x96, 0x5e, 0x3a, 0x5b, 0xb5, 0x0f, 0x1b,
    0xdf, 0x40, 0x58, 0xcb, 0x92, 0xf3, 0x18, 0x54, 0xb2, 0xdb, 0x56, 0xe3, 0x21, 0x43, 0x87, 0x33,
    0xe3, 0xdb, 0x31, 0xa5, 0xbe, 0x45, 0xb3, 0xe6, 0x6b, 0x3b, 0x1a, 0x96, 0x55, 0x4f, 0xb6, 0x46,
    0x6b, 0xaa, 0x2c, 0xd2, 0xfd, 0x1a, 0x10, 0x69, 0x1a, 0x23, 0xab, 0x9d, 0x1b, 0xdf, 0x8c, 0x93,
    0xa6, 0x30,
];

/// Same ephemeral synthetic key encoded as PKCS#1 DER for format compatibility testing.
const SYNTHETIC_PKCS1_DER: &[u8] = &[
    0x30, 0x82, 0x04, 0xa4, 0x02, 0x01, 0x00, 0x02, 0x82, 0x01, 0x01, 0x00, 0xec, 0x7d, 0xaa, 0x48,
    0x98, 0x15, 0x27, 0x0e, 0x4a, 0x03, 0x75, 0x1c, 0xa5, 0x1f, 0xd6, 0xe1, 0x49, 0xa2, 0x68, 0x9e,
    0x86, 0x9b, 0x23, 0x04, 0x03, 0x5d, 0x76, 0x44, 0xdf, 0x30, 0x1c, 0x81, 0xbe, 0x27, 0x71, 0xe4,
    0x9e, 0xda, 0x53, 0x1d, 0x26, 0x4f, 0xc3, 0xf6, 0xfc, 0x03, 0x5f, 0xc0, 0xcb, 0xfc, 0x08, 0xa0,
    0x0a, 0xe2, 0x80, 0xf0, 0xee, 0xb7, 0x22, 0x16, 0x25, 0x17, 0xc1, 0xb6, 0xc9, 0xae, 0xa4, 0xbb,
    0x4b, 0x67, 0x39, 0x63, 0x92, 0xd1, 0x72, 0x8a, 0xdc, 0xa3, 0x8f, 0x0a, 0x74, 0xcd, 0x2e, 0x1a,
    0x47, 0x99, 0xfd, 0xe5, 0x8f, 0x2e, 0x88, 0x62, 0x88, 0xb9, 0xce, 0x1e, 0x08, 0x6b, 0x88, 0xad,
    0xc3, 0x8b, 0x80, 0x18, 0x11, 0xcd, 0xd4, 0x41, 0xe8, 0x0e, 0x27, 0x81, 0xda, 0xb7, 0x56, 0x4e,
    0x48, 0xd8, 0xdf, 0x52, 0xd8, 0x16, 0xd1, 0x5e, 0xa7, 0x5b, 0x50, 0x0a, 0xbf, 0x52, 0x37, 0x43,
    0x68, 0xcb, 0x39, 0x54, 0x76, 0xf8, 0x54, 0x51, 0x10, 0x85, 0x54, 0x64, 0x44, 0xaa, 0x7b, 0x86,
    0x91, 0x7a, 0xcd, 0x37, 0xf4, 0x50, 0xdf, 0x20, 0x13, 0x62, 0xb4, 0x4b, 0x4d, 0xf2, 0x96, 0xb2,
    0xd6, 0x37, 0x81, 0xc3, 0xa0, 0x0f, 0x20, 0x0f, 0xc4, 0x74, 0x1c, 0x8e, 0xfa, 0x3b, 0x69, 0x08,
    0x64, 0xed, 0xef, 0x69, 0x87, 0xed, 0xae, 0xb7, 0x48, 0x13, 0xc9, 0x71, 0xe5, 0x94, 0xe7, 0x42,
    0x9c, 0x65, 0x61, 0xca, 0x5a, 0x53, 0x98, 0x99, 0xbc, 0x00, 0x54, 0x5c, 0xf5, 0x77, 0x7c, 0x15,
    0xd4, 0xf9, 0x1b, 0xb1, 0x37, 0xf5, 0x3c, 0x33, 0x03, 0xaf, 0x86, 0x50, 0xca, 0x2c, 0x77, 0x68,
    0x3c, 0x4d, 0x2c, 0x2f, 0xd8, 0x3d, 0xcf, 0xb7, 0xa4, 0x6a, 0xf6, 0x11, 0x43, 0x70, 0x18, 0xb2,
    0x4a, 0x60, 0xec, 0xdc, 0x1f, 0xc6, 0xf1, 0x03, 0x15, 0xb8, 0x0e, 0xe3, 0x02, 0x03, 0x01, 0x00,
    0x01, 0x02, 0x82, 0x01, 0x00, 0x24, 0x19, 0xf0, 0xe7, 0x41, 0x14, 0x25, 0x90, 0xa8, 0x5a, 0xcb,
    0xc3, 0x72, 0x2f, 0xa0, 0x99, 0x66, 0xa8, 0xbc, 0xc8, 0xca, 0x6a, 0x9f, 0x57, 0x4a, 0xfe, 0x37,
    0x02, 0x3f, 0x81, 0xf4, 0x30, 0x18, 0x2b, 0xa4, 0x56, 0xce, 0xab, 0x2c, 0x79, 0xec, 0x31, 0xcc,
    0x0c, 0x05, 0x9f, 0xac, 0x3b, 0xdd, 0xc7, 0xdd, 0x37, 0x35, 0x42, 0x2b, 0x85, 0xdc, 0x23, 0x27,
    0xb8, 0x72, 0xb4, 0x24, 0x35, 0xb7, 0xa7, 0x09, 0xed, 0xaf, 0x8e, 0x93, 0xf3, 0xaf, 0xe3, 0x7a,
    0x55, 0x59, 0x66, 0x3c, 0x7d, 0x4f, 0xa4, 0x4c, 0xcf, 0xe5, 0x33, 0x4c, 0x4f, 0x81, 0x62, 0x8c,
    0x9e, 0x62, 0x19, 0xdf, 0x2d, 0xb5, 0x82, 0x58, 0xec, 0x91, 0xc7, 0xd7, 0x67, 0x95, 0x3c, 0x33,
    0x15, 0x56, 0x8b, 0xe6, 0x9b, 0x0b, 0x9c, 0xe6, 0x37, 0x70, 0x26, 0x6f, 0x3d, 0x11, 0xd0, 0xb5,
    0xe8, 0x79, 0xaa, 0xd6, 0x56, 0x6a, 0x8b, 0x9c, 0x81, 0xed, 0x32, 0x53, 0xd6, 0xed, 0x5d, 0x81,
    0x5b, 0xa0, 0x24, 0x1c, 0x0d, 0x98, 0xae, 0xc2, 0x50, 0x6f, 0x0a, 0xfd, 0x11, 0x19, 0x2f, 0xbf,
    0xb4, 0x99, 0xaf, 0x22, 0x53, 0x86, 0x53, 0xf7, 0xe2, 0x06, 0x7c, 0x08, 0x17, 0x02, 0x62, 0x8c,
    0xc6, 0x96, 0x37, 0x20, 0x00, 0x51, 0xc9, 0xd1, 0x79, 0xf7, 0x05, 0x66, 0x37, 0x40, 0xdc, 0x3f,
    0x42, 0xc5, 0x25, 0x20, 0xce, 0xc2, 0xb5, 0x12, 0xb7, 0xaa, 0xad, 0x1e, 0x8c, 0x0c, 0x2c, 0x67,
    0x26, 0xa2, 0x3f, 0xa4, 0x2d, 0xbf, 0x63, 0x09, 0xb9, 0x52, 0xcb, 0x3a, 0x9f, 0xe9, 0xff, 0xdd,
    0x22, 0xac, 0x98, 0x56, 0xf6, 0x8e, 0xc1, 0x50, 0xd1, 0x29, 0xf8, 0x0b, 0x5d, 0xef, 0x99, 0x3f,
    0xd4, 0x49, 0x0d, 0xc7, 0x88, 0xa8, 0xd1, 0x62, 0xb2, 0xdb, 0x46, 0x62, 0x18, 0xe5, 0x52, 0x19,
    0x9c, 0x0f, 0x59, 0xde, 0xd9, 0x02, 0x81, 0x81, 0x00, 0xf7, 0x86, 0xa5, 0x4c, 0x69, 0x80, 0xed,
    0xdd, 0x84, 0xd6, 0x91, 0xae, 0x07, 0x54, 0xfe, 0xf1, 0x28, 0x87, 0xd4, 0xc8, 0x47, 0x01, 0x0d,
    0x00, 0x35, 0x69, 0x8d, 0x8d, 0x99, 0x22, 0x52, 0x84, 0x10, 0x14, 0x1e, 0xe7, 0xff, 0x49, 0x0d,
    0x85, 0x8a, 0x1d, 0x94, 0xa6, 0x55, 0xdb, 0xeb, 0x1f, 0x10, 0xec, 0x87, 0x3d, 0x6a, 0xf5, 0x1a,
    0xc9, 0x8f, 0xe9, 0xd1, 0x7f, 0xe5, 0xe0, 0x45, 0x5c, 0x4f, 0x7c, 0x2b, 0x1c, 0xa2, 0x9d, 0x28,
    0x40, 0x16, 0xf9, 0xb0, 0x74, 0x1f, 0x0b, 0x55, 0xc8, 0x09, 0xc4, 0x30, 0x37, 0xb5, 0xd2, 0x75,
    0xf3, 0xd5, 0x14, 0xe4, 0x23, 0xfe, 0x49, 0x6b, 0xf2, 0x84, 0xf2, 0x63, 0x75, 0xac, 0x4d, 0x74,
    0xb0, 0x09, 0xfb, 0x63, 0x56, 0x46, 0x21, 0xcc, 0x42, 0x68, 0xf1, 0xee, 0x80, 0xf1, 0xc2, 0xec,
    0xad, 0x95, 0xab, 0x8a, 0xef, 0x06, 0x83, 0xf5, 0xf9, 0x02, 0x81, 0x81, 0x00, 0xf4, 0x96, 0x4e,
    0x6f, 0x93, 0xe6, 0xd1, 0x91, 0x3e, 0xdc, 0x55, 0x41, 0x6a, 0x75, 0x19, 0x0e, 0x38, 0xa5, 0x06,
    0x56, 0x43, 0xbc, 0x29, 0xb7, 0x83, 0xed, 0x10, 0xe6, 0xb1, 0x2b, 0xd2, 0x42, 0xde, 0x55, 0xa7,
    0x59, 0x44, 0xba, 0xee, 0x04, 0x5f, 0x1c, 0xbf, 0x22, 0xae, 0x19, 0x86, 0x4a, 0x3c, 0xd9, 0xdb,
    0xed, 0x05, 0xa1, 0x8a, 0xcc, 0x56, 0x58, 0xd7, 0x23, 0x7d, 0xaf, 0x95, 0x3b, 0x40, 0x8e, 0xfe,
    0x7a, 0xf8, 0x78, 0x44, 0x90, 0x80, 0x44, 0x0f, 0x0a, 0x5d, 0x2b, 0xb1, 0x13, 0xb9, 0x07, 0x22,
    0x5a, 0x98, 0xae, 0xa0, 0x70, 0x76, 0xcd, 0x7b, 0x58, 0x1f, 0x1a, 0x24, 0x60, 0x3f, 0x79, 0x02,
    0xcd, 0xc2, 0x49, 0xa8, 0xaf, 0x1b, 0x5d, 0x99, 0xa5, 0x3e, 0xa8, 0x21, 0xfa, 0xc1, 0x1b, 0x9f,
    0x85, 0xc6, 0xaa, 0xc9, 0x11, 0xe1, 0xe9, 0xfd, 0x39, 0xb6, 0xbe, 0xf2, 0xbb, 0x02, 0x81, 0x80,
    0x79, 0xdd, 0x76, 0xc0, 0x9a, 0x28, 0xf9, 0xf3, 0x58, 0x15, 0x73, 0xff, 0xe4, 0x68, 0x3a, 0x64,
    0x6c, 0xfa, 0x03, 0x0e, 0xdf, 0xb6, 0x6a, 0xba, 0x31, 0x91, 0xd8, 0x39, 0x60, 0xad, 0x7f, 0x46,
    0xb9, 0xcb, 0xce, 0x33, 0x96, 0x82, 0x56, 0xff, 0xea, 0x32, 0x0a, 0x1f, 0xa2, 0xa1, 0xf5, 0xae,
    0x83, 0xdc, 0x8f, 0xf0, 0xf3, 0x19, 0xdd, 0xa8, 0x63, 0x0c, 0x51, 0x32, 0xd0, 0xf0, 0x8b, 0xf5,
    0x98, 0xc4, 0x9f, 0x4d, 0x27, 0xda, 0x8c, 0x18, 0x91, 0xb7, 0x38, 0xe2, 0xd2, 0xed, 0xf7, 0xbb,
    0xd6, 0xe3, 0x1a, 0x82, 0x33, 0x28, 0x7d, 0x1e, 0x21, 0x48, 0x79, 0xd2, 0x26, 0xbd, 0xeb, 0x41,
    0xa9, 0xa6, 0xd4, 0xc4, 0xf8, 0xa1, 0xe1, 0xd3, 0x51, 0xf6, 0xcc, 0xbf, 0x8b, 0x23, 0xd4, 0xb6,
    0xd5, 0x88, 0x57, 0x4e, 0x70, 0xb8, 0xf1, 0x61, 0xbd, 0x10, 0x8a, 0x04, 0x88, 0x86, 0xab, 0xb1,
    0x02, 0x81, 0x81, 0x00, 0x90, 0x64, 0x93, 0xd5, 0xa7, 0x39, 0x23, 0x0b, 0x5e, 0x52, 0xf1, 0x39,
    0xf7, 0x41, 0x3e, 0x13, 0x79, 0x39, 0x63, 0x6e, 0x55, 0xfa, 0xa5, 0x9e, 0x23, 0x92, 0x36, 0xe2,
    0x1a, 0x42, 0x46, 0x95, 0x17, 0x70, 0xf5, 0xa4, 0xeb, 0xc0, 0x77, 0x77, 0xb9, 0x36, 0xdd, 0x57,
    0xf9, 0xf4, 0x33, 0xa5, 0x6c, 0x1b, 0x29, 0x8c, 0xda, 0x40, 0x2e, 0x12, 0xc7, 0xff, 0x16, 0xb3,
    0x6b, 0x25, 0xd7, 0x31, 0xed, 0xc0, 0xfd, 0x57, 0x57, 0x8c, 0x98, 0xdd, 0xbd, 0xfb, 0x6f, 0xed,
    0xac, 0x67, 0x78, 0xd8, 0xad, 0xe9, 0x1a, 0x4c, 0xe5, 0xca, 0x62, 0x09, 0x42, 0xf9, 0xb8, 0x11,
    0xa3, 0xfa, 0xe8, 0xf2, 0xb1, 0x46, 0x1d, 0x73, 0x9f, 0x79, 0xa0, 0xce, 0x0f, 0x97, 0xc8, 0x77,
    0x17, 0x70, 0x66, 0xef, 0x04, 0x45, 0xec, 0x7d, 0x2b, 0x75, 0xf3, 0xd2, 0x4c, 0xce, 0xb8, 0xa1,
    0xf3, 0xd2, 0xf2, 0xb5, 0x02, 0x81, 0x81, 0x00, 0xb9, 0xbd, 0x67, 0x40, 0x8d, 0xc7, 0x35, 0xb8,
    0x7c, 0x81, 0x57, 0xee, 0xb8, 0x11, 0xcc, 0x46, 0x88, 0x17, 0xb3, 0x26, 0x66, 0x82, 0x3b, 0x5c,
    0xa5, 0x1b, 0x3c, 0x61, 0xd0, 0x48, 0x69, 0x5a, 0x36, 0x43, 0xef, 0x6d, 0x90, 0x9c, 0x14, 0x22,
    0xe8, 0xd9, 0x12, 0x37, 0x34, 0x0f, 0xf5, 0x5d, 0xd5, 0x51, 0x43, 0xfe, 0x34, 0xf1, 0xe6, 0x10,
    0x89, 0x25, 0x9f, 0x60, 0x66, 0xb8, 0xa9, 0xcc, 0xd0, 0x1d, 0xb0, 0x44, 0x80, 0x8c, 0xe2, 0x96,
    0x5e, 0x3a, 0x5b, 0xb5, 0x0f, 0x1b, 0xdf, 0x40, 0x58, 0xcb, 0x92, 0xf3, 0x18, 0x54, 0xb2, 0xdb,
    0x56, 0xe3, 0x21, 0x43, 0x87, 0x33, 0xe3, 0xdb, 0x31, 0xa5, 0xbe, 0x45, 0xb3, 0xe6, 0x6b, 0x3b,
    0x1a, 0x96, 0x55, 0x4f, 0xb6, 0x46, 0x6b, 0xaa, 0x2c, 0xd2, 0xfd, 0x1a, 0x10, 0x69, 0x1a, 0x23,
    0xab, 0x9d, 0x1b, 0xdf, 0x8c, 0x93, 0xa6, 0x30,
];

fn wrap_pem(label: &str, der: &[u8]) -> String {
    let mut out = String::new();
    out.push_str(&format!("-----{} {label}-----\n", "BEGIN"));
    let b64 = BASE64_STANDARD.encode(der);
    for chunk in b64.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(chunk).expect("base64 is ascii"));
        out.push('\n');
    }
    out.push_str(&format!("-----{} {label}-----\n", "END"));
    out
}

fn synthetic_service_key(token_uri: &str, pkcs1: bool, allow_loopback: bool) -> ClmsServiceKey {
    let pem = if pkcs1 {
        wrap_pem("RSA PRIVATE KEY", SYNTHETIC_PKCS1_DER)
    } else {
        wrap_pem("PRIVATE KEY", SYNTHETIC_PKCS8_DER)
    };
    let doc = json!({
        "client_id": "test-client-id",
        "user_id": "test-user-id",
        "token_uri": token_uri,
        "private_key": pem,
    });
    ClmsServiceKey::from_json_with_options(&doc.to_string(), allow_loopback)
        .expect("synthetic service key parses")
}

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: String,
}

#[derive(Debug, Clone)]
struct StubResponse {
    status: u16,
    reason: &'static str,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl StubResponse {
    fn json(status: u16, body: Value) -> Self {
        let bytes = body.to_string().into_bytes();
        Self {
            status,
            reason: if status == 200 { "OK" } else { "Error" },
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: bytes,
        }
    }

    fn redirect(status: u16, location: String) -> Self {
        Self {
            status,
            reason: "Found",
            headers: vec![("Location".to_owned(), location)],
            body: Vec::new(),
        }
    }
}

struct LoopbackServer {
    addr: SocketAddr,
    recorded: Arc<Mutex<Vec<RecordedRequest>>>,
    stop: Arc<Mutex<bool>>,
    handle: Option<JoinHandle<()>>,
}

impl LoopbackServer {
    fn spawn<F>(handler: F) -> Self
    where
        F: Fn(&RecordedRequest) -> StubResponse + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let recorded_bg = Arc::clone(&recorded);
        let stop = Arc::new(Mutex::new(false));
        let stop_bg = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if *stop_bg.lock().expect("stop lock") {
                    break;
                }
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        if let Some(req) = read_http_request(&mut stream) {
                            let resp = handler(&req);
                            recorded_bg.lock().expect("recorded lock").push(req);
                            write_http_response(&mut stream, &resp);
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            addr,
            recorded,
            stop,
            handle: Some(handle),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.recorded.lock().expect("recorded lock").clone()
    }
}

impl Drop for LoopbackServer {
    fn drop(&mut self) {
        if let Ok(mut flag) = self.stop.lock() {
            *flag = true;
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_http_request(stream: &mut std::net::TcpStream) -> Option<RecordedRequest> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if buf.len() > 64 * 1024 {
            return None;
        }
    }

    let head = String::from_utf8_lossy(&buf[..header_end - 4]);
    let mut lines = head.lines();
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();

    let mut headers = HashMap::new();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_owned();
            if key == "content-length" {
                content_length = val.parse().unwrap_or(0);
            }
            headers.insert(key, val);
        }
    }

    while buf.len() - header_end < content_length {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }

    let body_end = (header_end + content_length).min(buf.len());
    let body = String::from_utf8_lossy(&buf[header_end..body_end]).into_owned();
    Some(RecordedRequest {
        method,
        target,
        headers,
        body,
    })
}

fn write_http_response(stream: &mut std::net::TcpStream, resp: &StubResponse) {
    let mut out = format!("HTTP/1.1 {} {}\r\n", resp.status, resp.reason);
    for (k, v) in &resp.headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        resp.body.len()
    ));
    let _ = stream.write_all(out.as_bytes());
    let _ = stream.write_all(&resp.body);
    let _ = stream.flush();
}

fn verify_signed_jwt(jwt: &str, expected_aud: &str, expected_iat: u64, expected_ttl: u64) {
    let parts: Vec<&str> = jwt.split('.').collect();
    assert_eq!(parts.len(), 3, "JWT must have 3 dot-separated parts");

    let header: Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).expect("decode jwt header"))
            .expect("parse jwt header");
    assert_eq!(header["alg"], "RS256");
    assert_eq!(header["typ"], "JWT");

    let claims: Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).expect("decode jwt claims"))
            .expect("parse jwt claims");
    assert_eq!(claims["iss"], "test-client-id");
    assert_eq!(claims["sub"], "test-user-id");
    assert_eq!(claims["aud"], expected_aud);
    assert_eq!(claims["iat"], expected_iat);
    assert_eq!(claims["exp"], expected_iat + expected_ttl);

    let sig = URL_SAFE_NO_PAD.decode(parts[2]).expect("decode jwt sig");
    let kp = RsaKeyPair::from_pkcs8(SYNTHETIC_PKCS8_DER).expect("load public key");
    let pub_key = UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, kp.public_key().as_ref());
    let signed_msg = format!("{}.{}", parts[0], parts[1]);
    pub_key
        .verify(signed_msg.as_bytes(), &sig)
        .expect("RS256 signature verifies");
}

#[test]
fn signs_and_verifies_rs256_jwt_for_pkcs8_and_pkcs1() {
    let aud = "https://land.copernicus.eu/@@oauth2-token";
    let now = 1_760_000_000u64;

    for pkcs1 in [false, true] {
        let key = synthetic_service_key(aud, pkcs1, false);
        let jwt = sign_rs256_jwt_assertion(&key, now, MAX_JWT_TTL_SECONDS)
            .expect("sign assertion succeeds");
        verify_signed_jwt(jwt.as_str(), aud, now, MAX_JWT_TTL_SECONDS);

        // Enforce strict TTL bounds.
        assert!(sign_rs256_jwt_assertion(&key, now, 0).is_err());
        assert!(sign_rs256_jwt_assertion(&key, now, MAX_JWT_TTL_SECONDS + 1).is_err());
    }
}

#[test]
fn redacts_private_key_and_bearer_secrets_in_debug_and_display() {
    let key = synthetic_service_key("https://land.copernicus.eu/@@oauth2-token", false, false);
    let key_b64_fragment = &BASE64_STANDARD.encode(SYNTHETIC_PKCS8_DER)[16..48];
    let dbg = format!("{key:?}");
    let disp = format!("{key}");
    assert!(dbg.contains("[REDACTED]"));
    assert!(disp.contains("[REDACTED]"));
    assert!(!dbg.contains(key_b64_fragment));
    assert!(!disp.contains(key_b64_fragment));

    let synthetic_bearer = "synthetic-cached-bearer-do-not-leak";
    let cached = CachedBearerToken::for_redaction_test(synthetic_bearer, 1_900_000_000);
    let cached_dbg = format!("{cached:?}");
    let cached_disp = format!("{cached}");
    assert!(cached_dbg.contains("[REDACTED]"));
    assert!(cached_disp.contains("[REDACTED]"));
    assert!(!cached_dbg.contains(synthetic_bearer));
    assert!(!cached_disp.contains(synthetic_bearer));

    let manager = ClmsTokenManager::new(SecurityConfig::default());
    let mgr_dbg = format!("{manager:?}");
    assert!(mgr_dbg.contains("[REDACTED]"));
    assert!(!mgr_dbg.contains(synthetic_bearer));

    let scrubber = SecretScrubber::new().with_secret(synthetic_bearer);
    let scrubbed_err = scrub_egms_error(
        EgmsError::InvalidQuery(format!("upstream error mentioning {synthetic_bearer}")),
        &scrubber,
    );
    assert!(!scrubbed_err.to_string().contains(synthetic_bearer));
    assert!(scrubbed_err.to_string().contains("[REDACTED]"));
}

#[test]
fn token_uri_validation_enforces_clms_host_and_path() {
    assert!(validate_token_uri("https://land.copernicus.eu/@@oauth2-token", false).is_ok());
    assert!(validate_token_uri("http://land.copernicus.eu/@@oauth2-token", false).is_err());
    assert!(validate_token_uri("https://evil.example.com/@@oauth2-token", false).is_err());
    assert!(validate_token_uri("https://land.copernicus.eu/other", false).is_err());
    assert!(validate_token_uri("https://land.copernicus.eu/@@oauth2-token?x=1", false).is_err());
    assert!(
        validate_token_uri("https://user:pass@land.copernicus.eu/@@oauth2-token", false).is_err()
    );
    assert!(validate_token_uri("http://127.0.0.1:9999/@@oauth2-token", false).is_err());
    assert!(validate_token_uri("http://127.0.0.1:9999/@@oauth2-token", true).is_ok());
}

#[test]
fn token_exchange_omits_authorization_header_and_respects_cache_margin() {
    let counter = Arc::new(Mutex::new(0usize));
    let counter_bg = Arc::clone(&counter);
    let token_server = LoopbackServer::spawn(move |_req| {
        let mut n = counter_bg.lock().expect("counter lock");
        *n += 1;
        let idx = *n;
        let expires_in = if idx == 2 { 30 } else { 3600 };
        StubResponse::json(
            200,
            json!({
                "access_token": format!("synthetic-bearer-fixture-{idx}"),
                "expires_in": expires_in,
                "token_type": "Bearer"
            }),
        )
    });

    let token_url = token_server.url("/@@oauth2-token");
    let key = synthetic_service_key(&token_url, false, true);
    let manager = ClmsTokenManager::new(SecurityConfig {
        allow_loopback_http: true,
        resolve_dns: false,
        ..SecurityConfig::default()
    });

    let t0 = 1_760_000_000u64;
    let tok1 = manager.bearer_token_at(&key, t0).expect("first exchange");
    assert_eq!(tok1.as_str(), "synthetic-bearer-fixture-1");

    // Within margin: cache hit (still 1 HTTP call).
    let tok1_cached = manager
        .bearer_token_at(&key, t0 + 3600 - TOKEN_EXPIRY_SAFETY_MARGIN_SECONDS - 1)
        .expect("cached token");
    assert_eq!(tok1_cached.as_str(), "synthetic-bearer-fixture-1");
    assert_eq!(token_server.requests().len(), 1);

    // Inside 60s expiry safety margin: must refresh.
    let tok2 = manager
        .bearer_token_at(&key, t0 + 3600 - TOKEN_EXPIRY_SAFETY_MARGIN_SECONDS)
        .expect("refreshed token");
    assert_eq!(tok2.as_str(), "synthetic-bearer-fixture-2");
    assert_eq!(token_server.requests().len(), 2);

    // Token #2 had expires_in=30 (<= 60 margin), so it must not remain cached.
    let tok3 = manager
        .bearer_token_at(&key, t0 + 3600 - TOKEN_EXPIRY_SAFETY_MARGIN_SECONDS + 1)
        .expect("uncached short token refreshes");
    assert_eq!(tok3.as_str(), "synthetic-bearer-fixture-3");
    assert_eq!(token_server.requests().len(), 3);

    let first_req = &token_server.requests()[0];
    assert_eq!(first_req.method, "POST");
    assert_eq!(first_req.target, "/@@oauth2-token");
    assert!(
        !first_req.headers.contains_key("authorization"),
        "token exchange must NEVER attach an Authorization header"
    );
    assert_eq!(
        first_req.headers.get("content-type").map(String::as_str),
        Some("application/x-www-form-urlencoded")
    );
    assert_eq!(
        first_req.headers.get("accept").map(String::as_str),
        Some("application/json")
    );

    let form: HashMap<String, String> = url::form_urlencoded::parse(first_req.body.as_bytes())
        .into_owned()
        .collect();
    assert_eq!(
        form.get("grant_type").map(String::as_str),
        Some(JWT_BEARER_GRANT_TYPE)
    );
    let assertion = form.get("assertion").expect("assertion present");
    verify_signed_jwt(assertion, &token_url, t0, MAX_JWT_TTL_SECONDS);
}

#[test]
fn token_cache_binds_to_service_key_fingerprint() {
    let counter = Arc::new(Mutex::new(0usize));
    let counter_bg = Arc::clone(&counter);
    let token_server = LoopbackServer::spawn(move |_req| {
        let mut n = counter_bg.lock().expect("counter lock");
        *n += 1;
        StubResponse::json(
            200,
            json!({
                "access_token": format!("synthetic-key-bound-token-{}", *n),
                "expires_in": 3600,
                "token_type": "Bearer"
            }),
        )
    });

    let token_url = token_server.url("/@@oauth2-token");
    let pem = wrap_pem("PRIVATE KEY", SYNTHETIC_PKCS8_DER);
    let key_a = ClmsServiceKey::from_json_with_options(
        &json!({
            "client_id": "client-a",
            "user_id": "user-a",
            "token_uri": token_url,
            "private_key": pem,
        })
        .to_string(),
        true,
    )
    .expect("key a");
    let key_b = ClmsServiceKey::from_json_with_options(
        &json!({
            "client_id": "client-b",
            "user_id": "user-a",
            "token_uri": token_url,
            "private_key": pem,
        })
        .to_string(),
        true,
    )
    .expect("key b");

    let manager = ClmsTokenManager::new(SecurityConfig {
        allow_loopback_http: true,
        resolve_dns: false,
        ..SecurityConfig::default()
    });
    let t0 = 1_760_000_000u64;
    let tok_a1 = manager.bearer_token_at(&key_a, t0).expect("tok a1");
    let tok_a2 = manager.bearer_token_at(&key_a, t0 + 10).expect("tok a2");
    assert_eq!(tok_a1.as_str(), tok_a2.as_str());
    assert_eq!(token_server.requests().len(), 1);

    // Different ClmsServiceKey MUST invalidate cache and mint a fresh token.
    let tok_b = manager.bearer_token_at(&key_b, t0 + 10).expect("tok b");
    assert_ne!(tok_a1.as_str(), tok_b.as_str());
    assert_eq!(token_server.requests().len(), 2);
}

#[test]
fn token_exchange_rejects_non_bearer_type_and_malformed_pem_upfront() {
    let bad_pem = json!({
        "client_id": "client-bad",
        "user_id": "user-bad",
        "token_uri": "https://land.copernicus.eu/@@oauth2-token",
        "private_key": "not-a-valid-pem",
    });
    assert!(ClmsServiceKey::from_json_with_options(&bad_pem.to_string(), false).is_err());

    let token_server = LoopbackServer::spawn(|_| {
        StubResponse::json(
            200,
            json!({
                "access_token": "synthetic-mac-token",
                "expires_in": 3600,
                "token_type": "MAC"
            }),
        )
    });
    let key = synthetic_service_key(&token_server.url("/@@oauth2-token"), false, true);
    let manager = ClmsTokenManager::new(SecurityConfig {
        allow_loopback_http: true,
        resolve_dns: false,
        ..SecurityConfig::default()
    });
    let err = manager
        .bearer_token_at(&key, 1_760_000_000)
        .expect_err("non-Bearer token_type must be rejected");
    assert!(matches!(err, EgmsError::DecodeError(_)));
}

#[test]
fn token_exchange_refuses_redirects_without_forwarding_assertion() {
    let other_server = LoopbackServer::spawn(|_| StubResponse::json(200, json!({})));
    let redirect_target = other_server.url("/@@oauth2-token");
    let token_server =
        LoopbackServer::spawn(move |_| StubResponse::redirect(307, redirect_target.clone()));

    let key = synthetic_service_key(&token_server.url("/@@oauth2-token"), false, true);
    let manager = ClmsTokenManager::new(SecurityConfig {
        allow_loopback_http: true,
        resolve_dns: false,
        ..SecurityConfig::default()
    });
    let err = manager
        .bearer_token_at(&key, 1_760_000_000)
        .expect_err("redirect must fail");
    assert!(matches!(err, EgmsError::SecurityViolation(_)));
    assert!(other_server.requests().is_empty());
}

#[test]
fn spatial_subdivision_enforces_three_degree_cap_and_tile_budget() {
    let small_aoi = AoiPolygon::from_exterior(vec![
        [10.0, 45.0],
        [12.0, 45.0],
        [12.0, 47.0],
        [10.0, 47.0],
        [10.0, 45.0],
    ])
    .expect("small aoi");
    let small_tiles = plan_egms_query_bboxes(&small_aoi, 16).expect("small tiles");
    assert_eq!(small_tiles.len(), 1);
    assert!(small_tiles[0][2] - small_tiles[0][0] <= EGMS_MAX_SINGLE_QUERY_DEGREES);

    // 6 deg x 4 deg => ceil(6 / 2.5)=3 by ceil(4 / 2.5)=2 => 6 tiles, each <= 2.5 x 2.5.
    let large_aoi = AoiPolygon::from_exterior(vec![
        [6.0, 44.0],
        [12.0, 44.0],
        [12.0, 48.0],
        [6.0, 48.0],
        [6.0, 44.0],
    ])
    .expect("large aoi");
    let tiles = plan_egms_query_bboxes(&large_aoi, 16).expect("subdivided tiles");
    assert_eq!(tiles.len(), 6);
    for [w, s, e, n] in &tiles {
        assert!((e - w) <= EGMS_SUBDIVISION_TILE_DEGREES + 1e-9);
        assert!((n - s) <= EGMS_SUBDIVISION_TILE_DEGREES + 1e-9);
    }

    // Tile budget cap fails closed.
    let err = plan_egms_query_bboxes(&large_aoi, 5).expect_err("budget exceeded");
    assert!(matches!(
        err,
        EgmsError::TileBudgetExceeded {
            required_tiles: 6,
            max_tiles: 5
        }
    ));

    // Degenerate repeated-vertex, collinear, and polar-point AOIs must be rejected.
    let repeated =
        AoiPolygon::from_exterior(vec![[10.0, 45.0], [10.0, 45.0], [10.0, 45.0], [10.0, 45.0]]);
    if let Ok(poly) = repeated {
        assert!(matches!(
            plan_egms_query_bboxes(&poly, 16),
            Err(EgmsError::InvalidQuery(_))
        ));
    }
    let collinear =
        AoiPolygon::from_exterior(vec![[10.0, 45.0], [11.0, 45.0], [12.0, 45.0], [10.0, 45.0]])
            .expect("collinear ring parses");
    assert!(matches!(
        plan_egms_query_bboxes(&collinear, 16),
        Err(EgmsError::InvalidQuery(_))
    ));
    let polar_point =
        AoiPolygon::from_exterior(vec![[0.0, 90.0], [10.0, 90.0], [20.0, 90.0], [0.0, 90.0]])
            .expect("polar ring parses");
    assert!(matches!(
        plan_egms_query_bboxes(&polar_point, 16),
        Err(EgmsError::InvalidQuery(_))
    ));

    // Antimeridian crossing: east half [176..180] x [0..4] (2x2=4) + west half [-180..-176] x [0..4] (2x2=4) = 8 total.
    let antimeridian = AoiPolygon::from_exterior(vec![
        [176.0, 0.0],
        [-176.0, 0.0],
        [-176.0, 4.0],
        [176.0, 4.0],
        [176.0, 0.0],
    ])
    .expect("antimeridian aoi");
    let err = plan_egms_query_bboxes(&antimeridian, 5).expect_err("total exceeds 5");
    assert!(matches!(
        err,
        EgmsError::TileBudgetExceeded {
            required_tiles: 8,
            max_tiles: 5
        }
    ));

    // Both 2-pair and flat bbox arrays parse identically.
    assert_eq!(
        parse_bbox_array(&json!([[10.0, 45.0], [12.0, 47.0]])),
        Some([10.0, 45.0, 12.0, 47.0])
    );
    assert_eq!(
        parse_bbox_array(&json!([10.0, 45.0, 12.0, 47.0])),
        Some([10.0, 45.0, 12.0, 47.0])
    );
}

#[test]
fn search_aligns_with_live_egms_wire_protocol_and_metadata_subendpoints() {
    let token_server = LoopbackServer::spawn(|_| {
        StubResponse::json(
            200,
            json!({
                "access_token": "synthetic-api-bearer-fixture",
                "expires_in": 3600,
                "token_type": "Bearer"
            }),
        )
    });

    let api_server = LoopbackServer::spawn(|req| {
        match (req.method.as_str(), req.target.as_str()) {
            ("GET", "/insar-api/archive/levels") => {
                StubResponse::json(200, json!(["L2a", "L2b", "L3"]))
            }
            ("GET", "/insar-api/archive/releases") => {
                StubResponse::json(200, json!(["2020-2025", "2020-2024"]))
            }
            ("GET", "/insar-api/archive/swaths") => {
                StubResponse::json(200, json!(["IW1", "IW2", "IW3"]))
            }
            ("GET", "/insar-api/archive/directions") => {
                StubResponse::json(200, json!(["Ascending", "Descending"]))
            }
            ("GET", "/insar-api/archive/burst_cycles") => {
                StubResponse::json(200, json!(["202401"]))
            }
            ("GET", "/insar-api/archive/relative_orbits") => {
                StubResponse::json(200, json!([15, 88]))
            }
            ("POST", "/insar-api/archive/search") => {
                if req.body.contains("\"burst_cycles\":[\"reject-me\"]") {
                    return StubResponse::json(
                        200,
                        json!({
                            "status": false,
                            "message": "invalid filter containing synthetic-api-bearer-fixture"
                        }),
                    );
                }
                StubResponse::json(
                    200,
                    json!({
                        "status": true,
                        "id": "q-egms-2025-001",
                        "hits": [
                            {
                                "filename": "EGMS_L2b_088_0123_IW2_VV_2020_2025_1.zip",
                                "level": "L2B",
                                "release": "2020_2025",
                                "direction": "Ascending",
                                "bbox": [[10.0, 45.0], [10.6, 45.6]],
                                "geometry": {
                                    "type": "Polygon",
                                    "coordinates": [[[10.0,45.0],[10.6,45.0],[10.6,45.6],[10.0,45.6],[10.0,45.0]]]
                                }
                            },
                            {
                                "id": "tile-corner-outside-l-shape",
                                "level": "L2b",
                                "release": "2020-2025",
                                "bbox": [[11.4, 46.4], [11.9, 46.9]],
                                "geometry": {
                                    "type": "Polygon",
                                    "coordinates": [[[11.4,46.4],[11.9,46.4],[11.9,46.9],[11.4,46.9],[11.4,46.4]]]
                                }
                            },
                            "EGMS_L3_E40N20_100km_U_2020_2025_1.zip",
                            "EGMS_L3_E40N20_100km_E_2020_2025_1.zip"
                        ]
                    }),
                )
            }
            _ => StubResponse::json(404, json!({"message": "not found"})),
        }
    });

    let key = synthetic_service_key(&token_server.url("/@@oauth2-token"), false, true);
    let client = EgmsClient::new(EgmsClientConfig {
        archive_base_url: api_server.url("/insar-api/archive"),
        allow_loopback_http: true,
        resolve_dns: false,
        allowed_hosts: vec!["127.0.0.1".to_owned()],
        ..EgmsClientConfig::default()
    })
    .expect("egms client");

    let meta = client.discover_metadata(&key).expect("metadata");
    assert_eq!(meta.levels, vec!["L2a", "L2b", "L3"]);
    assert_eq!(meta.releases, vec!["2020-2025", "2020-2024"]);
    assert_eq!(meta.swaths, vec!["IW1", "IW2", "IW3"]);
    assert_eq!(meta.directions, vec!["Ascending", "Descending"]);
    assert_eq!(meta.burst_cycles, vec!["202401"]);
    assert_eq!(meta.relative_orbits, vec![15, 88]);

    // L-shaped polygon whose bbox covers [10,45,12,47] while excluding upper-right corner.
    let l_shape = AoiPolygon::from_exterior(vec![
        [10.0, 45.0],
        [12.0, 45.0],
        [12.0, 46.0],
        [11.0, 46.0],
        [11.0, 47.0],
        [10.0, 47.0],
        [10.0, 45.0],
    ])
    .expect("l-shape aoi");

    // Empty levels/releases must be rejected.
    let mut bad_req = EgmsSearchRequest::with_default_release(l_shape.clone(), Vec::new());
    assert!(client.search(&key, &bad_req).is_err());
    bad_req.levels = vec![EgmsLevel::L2b];
    bad_req.releases.clear();
    assert!(client.search(&key, &bad_req).is_err());

    // status: false envelope surfaces scrubbed InvalidQuery.
    let mut rejected_req =
        EgmsSearchRequest::with_default_release(l_shape.clone(), vec![EgmsLevel::L2b]);
    rejected_req.burst_cycles = vec!["reject-me".to_owned()];
    let rejected_err = client
        .search(&key, &rejected_req)
        .expect_err("status=false must fail");
    assert!(matches!(rejected_err, EgmsError::InvalidQuery(_)));
    assert!(!rejected_err
        .to_string()
        .contains("synthetic-api-bearer-fixture"));

    // Search with ortho_components=Vertical and limit=2 filters locally (not remotely).
    let mut req = EgmsSearchRequest::with_default_release(l_shape.clone(), vec![EgmsLevel::L2b]);
    req.directions = vec![EgmsDirection::Ascending];
    req.swaths = vec![EgmsSwath::Iw2];
    req.relative_orbits = vec![88];

    let resp = client.search(&key, &req).expect("search succeeds");
    assert_eq!(resp.query_ids, vec!["q-egms-2025-001"]);
    assert_eq!(resp.filtered_out_count, 1);
    assert_eq!(resp.tiles.len(), 3);
    assert!(resp.tiles.iter().all(|t| t.intersects_aoi));
    assert_eq!(resp.attribution, EGMS_ATTRIBUTION);

    let l2b_hit = resp
        .tiles
        .iter()
        .find(|t| t.id == "EGMS_L2b_088_0123_IW2_VV_2020_2025_1.zip")
        .expect("l2b hit");
    assert_eq!(l2b_hit.level, EgmsLevel::L2b);
    assert_eq!(l2b_hit.release, EgmsRelease::R2020_2025);
    assert_eq!(l2b_hit.relative_orbit, Some(88));
    assert_eq!(l2b_hit.swath, Some(EgmsSwath::Iw2));
    assert_eq!(l2b_hit.query_id.as_deref(), Some("q-egms-2025-001"));
    assert_eq!(
        l2b_hit.download_url.as_deref(),
        Some(
            api_server
                .url("/insar-api/archive/download/EGMS_L2b_088_0123_IW2_VV_2020_2025_1.zip?id=q-egms-2025-001")
                .as_str()
        )
    );

    // Local ortho_components filter keeps only U bare-filename hit.
    let mut ortho_req =
        EgmsSearchRequest::with_default_release(l_shape.clone(), vec![EgmsLevel::L3]);
    ortho_req.ortho_components = vec![EgmsOrthoComponent::Vertical];
    ortho_req.limit = Some(1);
    let ortho_resp = client.search(&key, &ortho_req).expect("ortho search");
    assert_eq!(ortho_resp.tiles.len(), 1);
    assert_eq!(
        ortho_resp.tiles[0].id,
        "EGMS_L3_E40N20_100km_U_2020_2025_1.zip"
    );
    assert_eq!(
        ortho_resp.tiles[0].ortho_component,
        Some(EgmsOrthoComponent::Vertical)
    );
    assert_eq!(ortho_resp.tiles[0].tile_code.as_deref(), Some("E40N20"));

    // Confirm remote POST transmitted 2-pair bbox only and omitted ortho_components/limit.
    let search_req = api_server
        .requests()
        .into_iter()
        .rfind(|r| r.method == "POST")
        .expect("search POST recorded");
    assert_eq!(
        search_req.headers.get("authorization").map(String::as_str),
        Some("Bearer synthetic-api-bearer-fixture")
    );
    let sent_json: Value = serde_json::from_str(&search_req.body).expect("sent json");
    assert_eq!(sent_json["bbox"], json!([[10.0, 45.0], [12.0, 47.0]]));
    assert!(sent_json.get("polygon").is_none());
    assert!(sent_json.get("geometry").is_none());
    assert!(sent_json.get("aoi").is_none());
    assert!(sent_json.get("ortho_components").is_none());
    assert!(sent_json.get("limit").is_none());
    assert_eq!(sent_json["levels"], json!(["L3"]));
    assert_eq!(sent_json["releases"], json!(["2020-2025"]));

    // Sanity check direct helper on excluded corner tile.
    let corner = filter_hit_by_aoi(&l_shape, Some([11.4, 46.4, 11.9, 46.9]), None);
    assert!(!corner.intersects);
}

#[test]
fn metadata_discovery_falls_back_to_root_on_404() {
    let token_server = LoopbackServer::spawn(|_| {
        StubResponse::json(
            200,
            json!({
                "access_token": "synthetic-fallback-token",
                "expires_in": 3600,
                "token_type": "Bearer"
            }),
        )
    });
    let api_server = LoopbackServer::spawn(|req| {
        if req.target == "/insar-api/archive" {
            return StubResponse::json(
                200,
                json!({
                    "levels": ["L2a", "L3"],
                    "releases": ["2020-2025"],
                    "relative_orbits": [42]
                }),
            );
        }
        StubResponse::json(404, json!({}))
    });
    let key = synthetic_service_key(&token_server.url("/@@oauth2-token"), false, true);
    let client = EgmsClient::new(EgmsClientConfig {
        archive_base_url: api_server.url("/insar-api/archive"),
        allow_loopback_http: true,
        resolve_dns: false,
        allowed_hosts: vec!["127.0.0.1".to_owned()],
        ..EgmsClientConfig::default()
    })
    .expect("client");
    let meta = client.discover_metadata(&key).expect("fallback metadata");
    assert_eq!(meta.levels, vec!["L2a", "L3"]);
    assert_eq!(meta.relative_orbits, vec![42]);
}

#[test]
fn cross_origin_redirect_strips_authorization_header_and_blocks_disallowed_hosts() {
    let token_server = LoopbackServer::spawn(|_| {
        StubResponse::json(
            200,
            json!({
                "access_token": "synthetic-redirect-secret-fixture",
                "expires_in": 3600,
                "token_type": "Bearer"
            }),
        )
    });

    let secondary_origin = LoopbackServer::spawn(|_| StubResponse::json(200, json!({"ok": true})));
    let target_url = secondary_origin.url("/payload");

    let primary_origin = LoopbackServer::spawn(move |req| {
        if req.target == "/insar-api/archive/download/evil.zip?id=q1" {
            return StubResponse::redirect(302, "https://evil.example.com/file.zip".to_owned());
        }
        StubResponse::redirect(302, target_url.clone())
    });

    let key = synthetic_service_key(&token_server.url("/@@oauth2-token"), false, true);
    let client = EgmsClient::new(EgmsClientConfig {
        archive_base_url: primary_origin.url("/insar-api/archive"),
        allow_loopback_http: true,
        resolve_dns: false,
        allowed_hosts: vec!["127.0.0.1".to_owned(), "evil.example.com".to_owned()],
        ..EgmsClientConfig::default()
    })
    .expect("client");

    // Pre-validation rejects off-origin / non-download URLs BEFORE calling token server.
    assert!(client
        .fetch_download_bytes(
            &key,
            "https://evil.example.com/insar-api/archive/download/a.zip"
        )
        .is_err());
    assert!(client
        .fetch_download_bytes(&key, &primary_origin.url("/insar-api/archive/levels"))
        .is_err());
    assert!(
        token_server.requests().is_empty(),
        "invalid download URL must fail BEFORE minting a bearer token"
    );

    // Redirect to another origin (different port) strips Authorization header and sends binary Accept.
    let body = client
        .fetch_download_bytes(
            &key,
            &primary_origin.url("/insar-api/archive/download/ok.zip?id=q1"),
        )
        .expect("redirect to allowed loopback host succeeds");
    assert_eq!(body, br#"{"ok":true}"#);

    let first_req = &primary_origin.requests()[0];
    assert!(first_req.headers.contains_key("authorization"));
    assert_eq!(
        first_req.headers.get("accept").map(String::as_str),
        Some("application/zip, application/octet-stream, */*")
    );
    let second_req = &secondary_origin.requests()[0];
    assert!(
        !second_req.headers.contains_key("authorization"),
        "Authorization header MUST be stripped on cross-origin redirect"
    );

    // Redirect to disallowed external host fails closed even if listed in loopback config.
    let err = client
        .fetch_download_bytes(
            &key,
            &primary_origin.url("/insar-api/archive/download/evil.zip?id=q1"),
        )
        .expect_err("disallowed redirect host rejected");
    assert!(matches!(err, EgmsError::SecurityViolation(_)));
    assert!(!err
        .to_string()
        .contains("synthetic-redirect-secret-fixture"));
}

#[test]
fn download_cap_is_separate_from_json_response_cap() {
    let token_server = LoopbackServer::spawn(|_| {
        StubResponse::json(
            200,
            json!({
                "access_token": "synthetic-dl-cap-token",
                "expires_in": 3600,
                "token_type": "Bearer"
            }),
        )
    });
    let api_server = LoopbackServer::spawn(|_| StubResponse {
        status: 200,
        reason: "OK",
        headers: vec![("Content-Type".to_owned(), "application/zip".to_owned())],
        body: vec![0x50; 300],
    });
    let key = synthetic_service_key(&token_server.url("/@@oauth2-token"), false, true);
    let client = EgmsClient::new(EgmsClientConfig {
        archive_base_url: api_server.url("/insar-api/archive"),
        allow_loopback_http: true,
        resolve_dns: false,
        // Token JSON fits within 256 bytes, while the 300-byte binary ZIP exceeds max_response_bytes
        // and must succeed using max_download_bytes (512).
        max_response_bytes: 256,
        max_download_bytes: 512,
        allowed_hosts: vec!["127.0.0.1".to_owned()],
        ..EgmsClientConfig::default()
    })
    .expect("client");

    let dl_url = api_server.url("/insar-api/archive/download/sample.zip?id=q1");
    let bytes = client
        .fetch_download_bytes(&key, &dl_url)
        .expect("binary download uses max_download_bytes");
    assert_eq!(bytes.len(), 300);
}

#[test]
fn ssrf_and_token_validation_guards_fail_closed() {
    assert!(EgmsClient::new(EgmsClientConfig {
        archive_base_url: "http://egms.land.copernicus.eu/insar-api/archive".to_owned(),
        ..EgmsClientConfig::default()
    })
    .is_err());

    assert!(EgmsClient::new(EgmsClientConfig {
        archive_base_url: "https://169.254.169.254/insar-api/archive".to_owned(),
        ..EgmsClientConfig::default()
    })
    .is_err());

    assert!(EgmsClient::new(EgmsClientConfig {
        archive_base_url: "https://user:pass@egms.land.copernicus.eu/insar-api/archive".to_owned(),
        ..EgmsClientConfig::default()
    })
    .is_err());

    // Production allowed_hosts must not include CLMS_HOST or arbitrary domains.
    assert!(EgmsClient::new(EgmsClientConfig {
        allowed_hosts: vec![CLMS_HOST.to_owned()],
        ..EgmsClientConfig::default()
    })
    .is_err());
    assert!(EgmsClientConfig::default()
        .allowed_hosts
        .iter()
        .all(|h| h != CLMS_HOST));

    for bad in [
        "",
        "  ",
        "../secret",
        "a/b",
        "a\\b",
        "q?x=1",
        "q#frag",
        "q%2f",
        "q\0id",
    ] {
        assert!(
            validate_safe_token(bad, "query_id").is_err(),
            "expected error for {bad:?}"
        );
    }

    let base = url::Url::parse("https://egms.land.copernicus.eu/insar-api/archive").expect("url");
    let resolved =
        resolve_archive_download_url(&base, "query-123", "EGMS_L3_E40N20_100km_U_2020_2025_1.zip")
            .expect("resolved");
    assert_eq!(
        resolved.as_str(),
        "https://egms.land.copernicus.eu/insar-api/archive/download/EGMS_L3_E40N20_100km_U_2020_2025_1.zip?id=query-123"
    );
    assert!(resolve_archive_download_url(&base, "../escape", "tile.zip").is_err());
    assert!(resolve_archive_download_url(&base, "query-123", "../tile.zip").is_err());
}

#[test]
fn community_preview_mirror_is_opt_in_host_pinned_and_credential_free() {
    let cfg = EgmsClientConfig {
        allow_community_preview_mirror: true,
        timeout: Duration::from_secs(12),
        resolve_dns: false,
        ..EgmsClientConfig::default()
    };
    let derived = cfg.community_mirror_config();
    assert!(derived.enabled);
    assert_eq!(derived.timeout, Duration::from_secs(12));
    assert!(!derived.resolve_dns);

    let disabled = CommunityMirrorClient::new(CommunityMirrorConfig::default()).expect("disabled");
    assert!(!disabled.is_enabled());
    assert!(matches!(
        disabled.build_parquet_url("IT", "EGMS_L2a_sample_2019_2023_1.parquet"),
        Err(EgmsError::MirrorDisabled)
    ));

    // Production host/path/port/query/percent-encoding pinning.
    for bad_url in [
        "https://evil.example.com/youssef-harby/egms-copernicus",
        "https://data.source.coop/other-owner/repo",
        "https://data.source.coop:8443/youssef-harby/egms-copernicus",
        "https://data.source.coop/youssef-harby/egms-copernicus?token=1",
        "https://data.source.coop/youssef-harby/egms-copernicus#frag",
        "https://data.source.coop/youssef-harby/egms-copernicus/L2a%2fparquet",
    ] {
        assert!(
            CommunityMirrorClient::new(CommunityMirrorConfig {
                enabled: true,
                base_url: bad_url.to_owned(),
                ..CommunityMirrorConfig::default()
            })
            .is_err(),
            "expected error for mirror url {bad_url}"
        );
    }

    let mirror_server = LoopbackServer::spawn(|req| {
        if req.method == "HEAD" {
            return StubResponse {
                status: 200,
                reason: "OK",
                headers: vec![
                    ("Content-Length".to_owned(), "2048".to_owned()),
                    (
                        "Content-Type".to_owned(),
                        "application/octet-stream".to_owned(),
                    ),
                ],
                body: Vec::new(),
            };
        }
        if req.target.contains("full-200") {
            return StubResponse {
                status: 200,
                reason: "OK",
                headers: vec![("Content-Length".to_owned(), "4".to_owned())],
                body: b"FULL".to_vec(),
            };
        }
        StubResponse {
            status: 206,
            reason: "Partial Content",
            headers: vec![
                ("Content-Length".to_owned(), "4".to_owned()),
                (
                    "Content-Type".to_owned(),
                    "application/octet-stream".to_owned(),
                ),
            ],
            body: b"PAR1".to_vec(),
        }
    });

    let mirror = CommunityMirrorClient::new(CommunityMirrorConfig {
        enabled: true,
        base_url: mirror_server.url(SOURCE_COOP_BASE_PATH),
        allow_loopback_http: true,
        resolve_dns: false,
        ..CommunityMirrorConfig::default()
    })
    .expect("mirror client");

    let pq_url = mirror
        .build_parquet_url("it", "EGMS_L2a_sample_2019_2023_1.parquet")
        .expect("parquet url");
    assert!(pq_url.as_str().ends_with(
        "/youssef-harby/egms-copernicus/L2a/parquet/IT/EGMS_L2a_sample_2019_2023_1.parquet"
    ));
    assert!(mirror.build_parquet_url("ITA", "a.parquet").is_err());
    assert!(mirror.build_parquet_url("IT", "a.csv").is_err());

    let head = mirror.probe_head(&pq_url).expect("head probe");
    assert_eq!(head.status, 200);
    assert_eq!(head.content_length, Some(2048));
    assert_eq!(head.provenance, COMMUNITY_MIRROR_PROVENANCE);
    assert_eq!(head.attribution, EGMS_ATTRIBUTION);

    let (bytes, range_meta) = mirror.fetch_range(&pq_url, 0, 3).expect("range fetch");
    assert_eq!(bytes, b"PAR1");
    assert_eq!(range_meta.status, 206);
    assert_eq!(range_meta.provenance, COMMUNITY_MIRROR_PROVENANCE);

    // HTTP 200 OK (ignoring Range) MUST fail closed.
    let full_200_url = mirror
        .build_parquet_url("IT", "full-200.parquet")
        .expect("full-200 url");
    assert!(matches!(
        mirror.fetch_range(&full_200_url, 0, 3),
        Err(EgmsError::HttpStatus { status: 200, .. })
    ));

    for req in mirror_server.requests() {
        assert!(
            !req.headers.contains_key("authorization"),
            "community preview mirror must NEVER receive Authorization headers"
        );
    }

    assert!(EgmsRelease::R2019_2023.supports_community_mirror());
    assert!(!EgmsRelease::R2020_2025.supports_community_mirror());
}
