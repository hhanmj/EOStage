//! Concrete remote InSAR engine adapters (`isce2`, `gamma`, `isce3`, `dolphin`)
//! and registry lookup.

pub mod dolphin;
pub mod gamma;
pub mod isce2;
pub mod isce3;

use crate::insar_engine_adapter::{InsarEngineAdapter, InsarRemoteEngineKind};

pub use dolphin::{DolphinAdapter, DolphinParams, DolphinUnwrapMethod, NisarBandwidthMode};
pub use gamma::{GammaAdapter, GammaParams};
pub use isce2::{Isce2Adapter, Isce2Params};
pub use isce3::{Isce3Adapter, Isce3Params, Isce3WorkflowKind};

pub fn adapter_for_engine(kind: InsarRemoteEngineKind) -> Option<Box<dyn InsarEngineAdapter>> {
    match kind {
        InsarRemoteEngineKind::Isce2TopsStack => Some(Box::new(Isce2Adapter::tops_stack())),
        InsarRemoteEngineKind::Isce2AlosStack => Some(Box::new(Isce2Adapter::alos_stack())),
        InsarRemoteEngineKind::GammaCommercial => Some(Box::new(GammaAdapter::new())),
        InsarRemoteEngineKind::Isce3CompassNisar => Some(Box::new(Isce3Adapter::new())),
        InsarRemoteEngineKind::OperaDolphin => Some(Box::new(DolphinAdapter::new())),
    }
}

pub fn supported_engines() -> &'static [InsarRemoteEngineKind] {
    &[
        InsarRemoteEngineKind::Isce2TopsStack,
        InsarRemoteEngineKind::Isce2AlosStack,
        InsarRemoteEngineKind::GammaCommercial,
        InsarRemoteEngineKind::Isce3CompassNisar,
        InsarRemoteEngineKind::OperaDolphin,
    ]
}
