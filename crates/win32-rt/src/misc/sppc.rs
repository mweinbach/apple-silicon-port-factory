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

pub use super::slc::policies::{
    SLGetApplicationPolicy, SLLoadApplicationPolicies, SLUnloadApplicationPolicies,
};
pub use super::slc::{SLGetPolicyInformation, SLGetPolicyInformationDWORD};
// @exports SLGetApplicationPolicy SLGetPolicyInformation SLGetPolicyInformationDWORD SLLoadApplicationPolicies SLUnloadApplicationPolicies

mod spp58;
pub use spp58::{SLGetGenuineInformation, SLGetInstalledProductKeyIds, SLSetGenuineInformation};
// @exports SLGetGenuineInformation SLGetInstalledProductKeyIds SLSetGenuineInformation

pub use super::slc::store::{
    SLGetAuthenticationResult, SLInstallProofOfPurchaseEx, SLIsGenuineLocalEx,
    SLSetCurrentProductKey,
};
// @exports SLGetAuthenticationResult SLInstallProofOfPurchaseEx SLIsGenuineLocalEx SLSetCurrentProductKey

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];
