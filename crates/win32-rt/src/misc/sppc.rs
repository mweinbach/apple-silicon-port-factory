//! The Software Protection Platform Client has a separate export table.
//! Wine 12.0-rc2 dlls/{sppc/sppc,slc/slc}.spec share the session ABI.
//! Only declared SPP entry points are published here.

pub use super::slc::{
    SLClose, SLGetLicensingStatusInformation, SLOpen, SLPersistApplicationPolicies,
};
// @exports SLClose SLGetLicensingStatusInformation SLOpen SLPersistApplicationPolicies

pub use super::slc::queries::SLGetApplicationInformation;
pub use super::slc::{SLGetProductSkuInformation, SLGetSLIDList, SLGetServiceInformation};
// @exports SLGetApplicationInformation SLGetProductSkuInformation SLGetSLIDList SLGetServiceInformation

pub use super::slc::{SLFireEvent, SLRegisterEvent, SLUnregisterEvent};
// @exports SLFireEvent SLRegisterEvent SLUnregisterEvent

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];
