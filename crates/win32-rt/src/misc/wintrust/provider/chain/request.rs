//! Private binding between a provider's chain and the request that created
//! it. Guest structures remain inspectable and writable, but a later policy
//! step may not silently apply an earlier chain to another subject.

use super::*;
use crate::misc::wintrust::{
    registration, DRIVER_ACTION_VERIFY, OFFICESIGN_ACTION_VERIFY, TRUST_E_ACTION_UNKNOWN,
};

#[derive(PartialEq, Eq)]
pub(super) struct Request {
    pub(super) policy: usize,
    signer: Guest,
    wtd: Guest,
    action: Option<[u8; 16]>,
    object: Guest,
    pub(super) choice: u32,
    message: Guest,
    signer_info: Guest,
    pub(super) leaf: Guest,
    reported_time: u64,
    pub(super) verify_time: Option<u64>,
    pub(super) flags: u32,
    pub(super) stores: Vec<Guest>,
    pub(super) ssl: Option<SslPolicy>,
    pub(super) callback: Option<(Guest, Guest)>,
}

pub(super) fn check_callback(address: Guest) -> Result<()> {
    if address.0 != 0
        && (crate::is_unregistered_host_text(address.0)
            || crate::kernel32::memory::inaccessible(address.0, 1, false).is_some())
    {
        return Err(INVALID);
    }
    Ok(())
}

impl Request {
    pub(super) unsafe fn read(data: Guest, index: usize, policy: usize) -> Result<Self> {
        let current = signer(data, index)?;
        let wtd = wintrust(data)?;
        let target = data.pointer(offset_of!(CryptProviderData, pg_action_id))?;
        let action = (target.0 != 0).then(|| target.read::<16>(0)).transpose()?;
        if let Some(id) = action {
            if matches!(id, DRIVER_ACTION_VERIFY | OFFICESIGN_ACTION_VERIFY) {
                return Err(NO_PROVIDER);
            }
            let name = match policy {
                BASE => "GenericChainFinalProv",
                SSL => "HTTPSFinalProv",
                AUTHENTICODE => "SoftpubAuthenticode",
                _ => return Err(NO_PROVIDER),
            };
            if !registration::uses_policy(id, name) {
                return Err(TRUST_E_ACTION_UNKNOWN as u32);
            }
        }
        if current.u32(offset_of!(CryptProviderSgnr, cs_counter_signers))? != 0
            || data
                .pointer(offset_of!(CryptProviderData, psz_usage_oid))?
                .0
                != 0
            || data
                .pointer(offset_of!(CryptProviderData, psz_ctl_signer_usage_oid))?
                .0
                != 0
        {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let flags = chain_flags(data, wtd, policy == BASE)?;
        let certs = current.pointer(CERTS)?;
        let leaf = certs.pointer(offset_of!(CryptProviderCert, p_cert))?;
        storage::check_leaf(data, certs, leaf)?;
        let object = wtd.pointer(40)?;
        let choice = wtd.u32(32)?;
        let message = data.pointer(MSG)?;
        let signer_info = current.pointer(offset_of!(CryptProviderSgnr, ps_signer))?;
        let reported_time = u64::from_le_bytes(current.read(4)?);
        let stores = storage::store_list(data)?;
        let verify_time = if choice == WTD_CHOICE_CERT {
            if message.0 != 0
                || signer_info.0 != 0
                || messages::has_message(data)
                || object.u32(0)? < 24
                || object.pointer(16)? != leaf
            {
                return Err(BAD_DIGEST);
            }
            let size = object.u32(0)?;
            if size >= 44 && object.u32(40)? != 0 {
                // An unrestricted system store lookup cannot honor WTCI
                // root-only or no-store requests.
                return Err(err::ERROR_NOT_SUPPORTED);
            }
            let count = if size >= 32 {
                object.u32(24)? as usize
            } else {
                0
            };
            if count > 0 {
                if count > stores.len() || size < 40 {
                    return Err(BAD_DIGEST);
                }
                let handles = object.pointer(32)?;
                for (i, store) in stores.iter().take(count).enumerate() {
                    if handles.pointer(8 * i)? != *store {
                        return Err(BAD_DIGEST);
                    }
                }
            }
            if size >= 56 && object.pointer(48)?.0 != 0 {
                let selected = u64::from_le_bytes(object.pointer(48)?.read(0)?);
                if selected != reported_time {
                    return Err(BAD_DIGEST);
                }
                Some(selected)
            } else {
                None
            }
        } else {
            if message.0 == 0 || signer_info.0 == 0 || !messages::has_message(data) {
                return Err(NO_SIGNATURE);
            }
            // Never use a writable sftVerifyAsOf as an authenticated
            // timestamp. This provider has no timestamp policy stage.
            None
        };
        let ssl = (policy == SSL).then(|| ssl_policy(wtd)).transpose()?;
        let callback = if policy == BASE && wtd.pointer(8)?.0 != 0 {
            let policy = wtd.pointer(8)?;
            let entry = policy.pointer(24)?;
            check_callback(entry)?;
            (entry.0 != 0)
                .then(|| policy.pointer(32).map(|arg| (entry, arg)))
                .transpose()?
        } else {
            None
        };
        Ok(Self {
            policy,
            signer: current,
            wtd,
            action,
            object,
            choice,
            message,
            signer_info,
            leaf,
            reported_time,
            verify_time,
            flags,
            stores,
            ssl,
            callback,
        })
    }
}

#[derive(PartialEq, Eq)]
pub(in crate::misc::wintrust::provider) struct Binding {
    pub(super) request: Request,
    status: u32,
    elements: Vec<(Guest, Guest, u32, u32, Vec<u8>)>,
}

impl Binding {
    pub(super) unsafe fn capture(request: Request, status: u32, items: &[Element]) -> Result<Self> {
        let mut elements = Vec::with_capacity(items.len());
        for item in items {
            let der = cert_der(item.certificate)?;
            let digest = crate::misc::wintrust::Digest::Sha256.hash(&der);
            elements.push((
                item.address,
                item.certificate,
                item.status,
                item.info,
                digest,
            ));
        }
        Ok(Self {
            request,
            status,
            elements,
        })
    }

    pub(super) unsafe fn check(
        &self,
        data: Guest,
        index: usize,
        status: u32,
        items: &[Element],
    ) -> Result<()> {
        let request = Request::read(data, index, self.request.policy)?;
        let current = Self::capture(request, status, items)?;
        if &current != self {
            return Err(BAD_DIGEST);
        }
        Ok(())
    }
}
