//! Concrete remote InSAR engine adapters (`isce2`, `dolphin`) and registry lookup.

pub mod dolphin;
pub mod isce2;

use crate::insar_engine_adapter::{InsarEngineAdapter, InsarRemoteEngineKind};

pub use dolphin::{DolphinAdapter, DolphinParams, DolphinUnwrapMethod, NisarBandwidthMode};
pub use isce2::{Isce2Adapter, Isce2Params};

pub fn adapter_for_engine(kind: InsarRemoteEngineKind) -> Option<Box<dyn InsarEngineAdapter>> {
    match kind {
        InsarRemoteEngineKind::Isce2TopsStack => Some(Box::new(Isce2Adapter::tops_stack())),
        InsarRemoteEngineKind::Isce2AlosStack => Some(Box::new(Isce2Adapter::alos_stack())),
        InsarRemoteEngineKind::OperaDolphin => Some(Box::new(DolphinAdapter::new())),
        InsarRemoteEngineKind::GammaCommercial | InsarRemoteEngineKind::Isce3CompassNisar => None,
    }
}

pub fn supported_engines() -> &'static [InsarRemoteEngineKind] {
    &[
        InsarRemoteEngineKind::Isce2TopsStack,
        InsarRemoteEngineKind::Isce2AlosStack,
        InsarRemoteEngineKind::OperaDolphin,
    ]
}
