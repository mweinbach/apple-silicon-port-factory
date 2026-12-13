//! Local, shared-mode WASAPI session for the MF streaming audio renderer.
//! Device selection and media type contracts follow Wine 12.0-rc2
//! dlls/mf/sar.c (Copyright 2019 Nikolay Sivov for CodeWeavers,
//! LGPL-2.1-or-later). Audio is delivered by the runtime WASAPI backend.

use super::{checked, Hr, Object};
use crate::audio::{
    audioclient::{self, AUDCLNT_STREAMFLAGS_CROSSPROCESS, AUDCLNT_STREAMFLAGS_NOPERSIST},
    com::{
        IID_IAudioClock, IID_IAudioRenderClient, IID_IAudioSessionControl, IID_IAudioStreamVolume,
        IID_ISimpleAudioVolume,
    },
    format::WaveFormat,
    mmdevapi::{self, Endpoint},
};
use crate::com::{com_call_slot, com_call_slot_raw, guid, ComPtr, Guid};
use crate::misc::mfplat::format_helpers::{
    MF_AUDIO_FORMAT_FLOAT, MF_MEDIA_TYPE_AUDIO, MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
    MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS,
    MF_MT_AUDIO_SAMPLES_PER_SECOND,
};
use crate::misc::mfplat::{
    MFCreateMediaType, MFInitMediaTypeFromWaveFormatEx, MF_E_ATTRIBUTENOTFOUND,
    MF_E_INVALIDMEDIATYPE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
};
use crate::misc::ole32::CoTaskMemFree;
use crate::strings::from_wide;
use crate::types::{E_FAIL, E_INVALIDARG, E_POINTER, GUID, HRESULT};
use std::ptr::{addr_of_mut, null_mut};
use std::sync::Arc;

pub(super) const ENDPOINT_ID: Guid = guid("b10aaec3-ef71-4cc3-b873-05a9a08b9f8e");
pub(super) const ENDPOINT_ROLE: Guid = guid("6ba644ff-27c5-4d02-9887-c28619fdb91b");
pub(super) const STREAM_FLAGS: Guid = guid("ede4b5e0-f805-4d6c-99b3-db01bf95dfab");
const SESSION_ID: Guid = guid("ede4b5e3-f805-4d6c-99b3-db01bf95dfab");
const CATEGORY: Guid = guid("a9770471-92ec-4df4-94fe-81c36f0c3a7a");
pub(super) const MF_E_NO_AUDIO_PLAYBACK_DEVICE: HRESULT = 0xc00d_4e84u32 as HRESULT;

unsafe fn attribute<T: Default>(obj: Object, slot: usize, key: &Guid) -> Hr<Option<T>> {
    if obj.is_null() {
        return Ok(None);
    }
    let mut value = T::default();
    match com_call_slot(
        obj,
        slot,
        key as *const Guid as u64,
        addr_of_mut!(value) as u64,
        0,
    ) {
        MF_E_ATTRIBUTENOTFOUND => Ok(None),
        hr if hr < 0 => Err(hr),
        _ => Ok(Some(value)),
    }
}

unsafe fn endpoint_id(attrs: Object) -> Hr<Option<String>> {
    if attrs.is_null() {
        return Ok(None);
    }
    let mut id: *mut u16 = null_mut();
    let mut len = 0u32;
    let hr = com_call_slot(
        attrs,
        13,
        &ENDPOINT_ID as *const Guid as u64,
        addr_of_mut!(id) as u64,
        addr_of_mut!(len) as u64,
    );
    if hr == MF_E_ATTRIBUTENOTFOUND {
        return Ok(None);
    }
    checked(hr)?;
    if id.is_null() {
        return Err(E_POINTER);
    }
    let result = from_wide(id);
    CoTaskMemFree(id.cast());
    Ok(Some(result))
}

pub(super) struct Config {
    endpoint: Arc<Endpoint>,
    pub format: WaveFormat,
    flags: u32,
    category: Option<u32>,
    session: Option<Guid>,
}

impl Config {
    pub(super) unsafe fn select(attrs: Object) -> Hr<Self> {
        let id = endpoint_id(attrs)?;
        let role = attribute::<u32>(attrs, 7, &ENDPOINT_ROLE)?;
        if id.is_some() && role.is_some() || role.is_some_and(|r| r > 2) {
            return Err(E_INVALIDARG);
        }
        let flags = attribute::<u32>(attrs, 7, &STREAM_FLAGS)?.unwrap_or_default();
        if flags & !7 != 0 {
            return Err(E_INVALIDARG);
        }
        let category = attribute::<u32>(attrs, 7, &CATEGORY)?;
        let session = attribute::<Guid>(attrs, 10, &SESSION_ID)?;
        // As in IMMDeviceEnumerator::GetDefaultAudioEndpoint, the first
        // render endpoint is the default for the three Windows roles.
        let endpoint = mmdevapi::refresh()
            .into_iter()
            .find(|ep| id.as_ref().is_none_or(|id| ep.id.eq_ignore_ascii_case(id)))
            .ok_or(MF_E_NO_AUDIO_PLAYBACK_DEVICE)?;
        let format = endpoint.mix_format();
        if format.channels == 0 || format.rate == 0 || format.block_align == 0 {
            return Err(MF_E_NO_AUDIO_PLAYBACK_DEVICE);
        }
        Ok(Self {
            endpoint,
            format,
            flags,
            category,
            session,
        })
    }

    pub(super) unsafe fn preferred_type(&self) -> Hr<ComPtr> {
        let mut raw = null_mut();
        checked(MFCreateMediaType(&mut raw))?;
        let media = ComPtr::from_raw(raw).ok_or(E_FAIL)?;
        let bytes = self.format.extensible_bytes();
        checked(MFInitMediaTypeFromWaveFormatEx(
            media.as_ptr(),
            bytes.as_ptr(),
            bytes.len() as u32,
        ))?;
        Ok(media)
    }

    pub(super) unsafe fn supports(&self, media: Object) -> Hr<()> {
        if media.is_null() {
            return Err(E_POINTER);
        }
        // Compare to the immutable endpoint layout, not to the mutable
        // preferred IMFMediaType handed out by GetMediaTypeByIndex.
        let fmt = self.format;
        let required = [
            (MF_MT_AUDIO_NUM_CHANNELS, u32::from(fmt.channels)),
            (MF_MT_AUDIO_SAMPLES_PER_SECOND, fmt.rate),
            (MF_MT_AUDIO_BITS_PER_SAMPLE, u32::from(fmt.bits)),
            (MF_MT_AUDIO_BLOCK_ALIGNMENT, u32::from(fmt.block_align)),
            (
                MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                fmt.rate * u32::from(fmt.block_align),
            ),
        ];
        if attribute::<Guid>(media, 10, &MF_MT_MAJOR_TYPE) != Ok(Some(MF_MEDIA_TYPE_AUDIO))
            || attribute::<Guid>(media, 10, &MF_MT_SUBTYPE) != Ok(Some(MF_AUDIO_FORMAT_FLOAT))
            || required
                .iter()
                .any(|(key, value)| attribute::<u32>(media, 7, key) != Ok(Some(*value)))
        {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        Ok(())
    }
}

/// All interfaces here come from audioclient::new_client, never from guest
/// input. Restrict every device operation to this one native WASAPI session.
pub(super) struct Client {
    client: ComPtr,
    render: ComPtr,
    clock: ComPtr,
    pub volume: ComPtr,
    pub channels: ComPtr,
    pub policy: ComPtr,
    pub capacity: u32,
    pub frequency: u64,
    pub format: WaveFormat,
}

impl Client {
    pub(super) unsafe fn open(cfg: &Config) -> Hr<Self> {
        let client = ComPtr::from_raw(audioclient::new_client(Arc::clone(&cfg.endpoint)).cast())
            .ok_or(E_FAIL)?;
        if let Some(category) = cfg.category {
            let props = [16u32, 0, category, 0];
            checked(com_call_slot(
                client.as_ptr(),
                16,
                props.as_ptr() as u64,
                0,
                0,
            ))?;
        }
        let fmt = cfg.format.to_extensible();
        let session = cfg.session.map(|id| id.to_win_guid());
        let session_ptr = session.as_ref().map_or(0, |g| g as *const GUID as u64);
        let mut flags = 0;
        if cfg.flags & 1 != 0 {
            flags |= AUDCLNT_STREAMFLAGS_CROSSPROCESS;
        }
        if cfg.flags & 2 != 0 {
            flags |= AUDCLNT_STREAMFLAGS_NOPERSIST;
        }
        // Timer-driven shared-mode buffering. The mix format remains fixed
        // for this endpoint, including DONT_ALLOW_FORMAT_CHANGES sessions.
        checked(
            com_call_slot_raw(
                client.as_ptr(),
                3,
                &[
                    0,
                    u64::from(flags),
                    1_000_000,
                    0,
                    &fmt as *const _ as u64,
                    session_ptr,
                ],
            )
            .ok_or(E_FAIL)? as HRESULT,
        )?;
        let service = |iid: &GUID| -> Hr<ComPtr> {
            let mut raw = null_mut();
            checked(com_call_slot(
                client.as_ptr(),
                14,
                iid as *const GUID as u64,
                addr_of_mut!(raw) as u64,
                0,
            ))?;
            ComPtr::from_raw(raw).ok_or(E_FAIL)
        };
        let render = service(&IID_IAudioRenderClient)?;
        let clock = service(&IID_IAudioClock)?;
        let volume = service(&IID_ISimpleAudioVolume)?;
        let channels = service(&IID_IAudioStreamVolume)?;
        let policy = service(&IID_IAudioSessionControl)?;
        let mut capacity = 0u32;
        checked(com_call_slot(
            client.as_ptr(),
            4,
            addr_of_mut!(capacity) as u64,
            0,
            0,
        ))?;
        let mut frequency = 0u64;
        checked(com_call_slot(
            clock.as_ptr(),
            3,
            addr_of_mut!(frequency) as u64,
            0,
            0,
        ))?;
        if frequency == 0 || capacity == 0 {
            return Err(E_FAIL);
        }
        Ok(Self {
            client,
            render,
            clock,
            volume,
            channels,
            policy,
            capacity,
            frequency,
            format: cfg.format,
        })
    }

    pub(super) fn start(&self) -> Hr<()> {
        checked(unsafe { com_call_slot(self.client.as_ptr(), 10, 0, 0, 0) })
    }

    pub(super) fn stop(&self, reset: bool) -> Hr<()> {
        checked(unsafe { com_call_slot(self.client.as_ptr(), 11, 0, 0, 0) })?;
        if reset {
            checked(unsafe { com_call_slot(self.client.as_ptr(), 12, 0, 0, 0) })?;
        }
        Ok(())
    }

    pub(super) fn position(&self) -> Hr<(u64, i64)> {
        let mut pos = 0u64;
        let mut qpc = 0i64;
        checked(unsafe {
            com_call_slot(
                self.clock.as_ptr(),
                4,
                addr_of_mut!(pos) as u64,
                addr_of_mut!(qpc) as u64,
                0,
            )
        })?;
        Ok((pos, qpc))
    }

    pub(super) fn space(&self) -> Hr<(u32, u64)> {
        let mut pad = 0u32;
        checked(unsafe { com_call_slot(self.client.as_ptr(), 6, addr_of_mut!(pad) as u64, 0, 0) })?;
        let (position, _) = self.position()?;
        let tail =
            position.saturating_add(u64::from(pad) * self.frequency / u64::from(self.format.rate));
        Ok((self.capacity.saturating_sub(pad), tail))
    }

    pub(super) fn submit(&self, data: &[f32]) -> Hr<()> {
        let channels = usize::from(self.format.channels);
        if data.is_empty() || data.len() % channels != 0 {
            return Err(E_INVALIDARG);
        }
        let frames = u32::try_from(data.len() / channels).map_err(|_| E_INVALIDARG)?;
        if frames > self.capacity {
            return Err(E_INVALIDARG);
        }
        let mut dst: *mut u8 = null_mut();
        unsafe {
            checked(com_call_slot(
                self.render.as_ptr(),
                3,
                frames as u64,
                addr_of_mut!(dst) as u64,
                0,
            ))?;
            if dst.is_null() {
                let _ = com_call_slot(self.render.as_ptr(), 4, 0, 0, 0);
                return Err(E_FAIL);
            }
            std::ptr::copy_nonoverlapping(
                data.as_ptr().cast::<u8>(),
                dst,
                std::mem::size_of_val(data),
            );
            checked(com_call_slot(self.render.as_ptr(), 4, frames as u64, 0, 0))
        }
    }
}
