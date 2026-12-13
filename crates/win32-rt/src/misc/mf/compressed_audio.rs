//! Elementary-stream audio sink formats (mfidl.h and ISO/IEC 14496-3).
//! AC-3, E-AC-3 and pre-framed AAC samples are already transport packets.
//! Raw AAC samples contain one access unit each and need an ADTS header.

use std::ffi::c_void;

use crate::com::{com_call_slot, guid, Guid};
use crate::misc::mfplat::{
    MF_E_ATTRIBUTENOTFOUND, MF_E_INVALIDMEDIATYPE, MF_MT_SUBTYPE, MF_MT_USER_DATA,
};
use crate::misc::mfreadwrite::{MFAudioFormat_AAC, MF_MT_AAC_PAYLOAD_TYPE};
use crate::types::{E_OUTOFMEMORY, HRESULT};

const AC3: Guid = guid("e06d802c-db46-11cf-b4d1-00805f6cbbea");
const DD_PLUS: Guid = guid("a7fb87af-2d02-42fb-a4d4-05cd93843bdd");

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Kind {
    Ac3,
    Adts,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Framing {
    PassThrough,
    RawAac {
        profile: u8,
        frequency: u8,
        channels: u8,
    },
}

pub(crate) unsafe fn subtype(mt: *mut c_void) -> Result<Guid, HRESULT> {
    let mut value = Guid::ZERO;
    let hr = com_call_slot(
        mt,
        10,
        &MF_MT_SUBTYPE as *const Guid as u64,
        &mut value as *mut Guid as u64,
        0,
    );
    if hr < 0 {
        Err(MF_E_INVALIDMEDIATYPE)
    } else {
        Ok(value)
    }
}

impl Kind {
    pub(crate) unsafe fn framing(self, mt: *mut c_void) -> Result<Framing, HRESULT> {
        let subtype = subtype(mt)?;
        match self {
            Self::Ac3 if subtype == AC3 || subtype == DD_PLUS => Ok(Framing::PassThrough),
            Self::Adts if subtype == MFAudioFormat_AAC => {
                let mut payload = 0u32;
                let hr = com_call_slot(
                    mt,
                    7,
                    &MF_MT_AAC_PAYLOAD_TYPE as *const Guid as u64,
                    &mut payload as *mut u32 as u64,
                    0,
                );
                if hr < 0 && hr != MF_E_ATTRIBUTENOTFOUND {
                    return Err(MF_E_INVALIDMEDIATYPE);
                }
                match payload {
                    0 => raw_aac(mt),
                    1 => Ok(Framing::PassThrough),
                    _ => Err(MF_E_INVALIDMEDIATYPE),
                }
            }
            _ => Err(MF_E_INVALIDMEDIATYPE),
        }
    }
}

unsafe fn raw_aac(mt: *mut c_void) -> Result<Framing, HRESULT> {
    // A native IMFMediaType stores the HEAACWAVEINFO extension followed by
    // AudioSpecificConfig in MF_MT_USER_DATA. The writer also accepts bare ASC.
    let mut size = 0u32;
    let key = &MF_MT_USER_DATA as *const Guid as u64;
    if com_call_slot(mt, 14, key, &mut size as *mut u32 as u64, 0) < 0
        || !(2..=65535).contains(&size)
    {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    let mut bytes = vec![0u8; size as usize];
    if com_call_slot(mt, 15, key, bytes.as_mut_ptr() as u64, size as u64) < 0 {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    let asc = if size >= 14 { &bytes[12..] } else { &bytes[..] };
    let object_type = asc[0] >> 3;
    let frequency = ((asc[0] & 7) << 1) | (asc[1] >> 7);
    let channels = (asc[1] >> 3) & 15;
    // The ADTS fixed header cannot signal an explicit frequency or arbitrary
    // channel maps. Preserve the decoder configuration instead of guessing.
    if !(1..=4).contains(&object_type)
        || frequency > 12
        || !(1..=7).contains(&channels)
        || asc[1] & 7 != 0
    {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    Ok(Framing::RawAac {
        profile: object_type - 1,
        frequency,
        channels,
    })
}

impl Framing {
    pub(crate) fn packet(self, mut bytes: Vec<u8>) -> Result<Vec<u8>, HRESULT> {
        let Self::RawAac {
            profile,
            frequency,
            channels,
        } = self
        else {
            return Ok(bytes);
        };
        let length = bytes.len().checked_add(7).ok_or(MF_E_INVALIDMEDIATYPE)?;
        if length > 0x1fff || length == 7 {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        // MPEG-4, no CRC, VBR buffer fullness and one raw data block.
        bytes.try_reserve_exact(7).map_err(|_| E_OUTOFMEMORY)?;
        bytes.resize(length, 0);
        bytes.copy_within(..length - 7, 7);
        bytes[..7].copy_from_slice(&[
            0xff,
            0xf1,
            (profile << 6) | (frequency << 2) | (channels >> 2),
            ((channels & 3) << 6) | ((length >> 11) as u8),
            (length >> 3) as u8,
            ((length as u8) << 5) | 0x1f,
            0xfc,
        ]);
        Ok(bytes)
    }
}
