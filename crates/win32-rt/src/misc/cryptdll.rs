//! Guest cryptographic provider registry. MD5 forwards live in the Wine manifest.
mod retail51;
pub use retail51::*;
// @exports CDBuildIntegrityVect CDBuildVect CDFindCommonCSystem CDFindCommonCSystemWithKey
// @exports CDGenerateRandomBits CDLocateCSystem CDLocateCheckSum CDLocateRng
// @exports CDRegisterCSystem CDRegisterCheckSum CDRegisterRng

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];
