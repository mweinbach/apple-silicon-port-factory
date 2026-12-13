//! System XAudio2 2.8. Ordinals from Wine 12.0-rc2 dlls/xaudio2_8/xaudio2_8.spec.
//! Factory behavior adapted from dlls/xaudio2_7/xaudio_dll.c (Copyright 2015
//! Mark Harmstone and Andrew Eikum, 2018 Ethan Lee, CodeWeavers, LGPL-2.1-or-later).

use super::xaudio2_9redist::{
    create_engine, EngineVersion, XAudio2Engine, X3DAUDIO_INITIALIZE_ENTRY,
};

pub use super::xaudio2_9redist::{
    CreateAudioReverb, CreateAudioVolumeMeter, CreateFX, X3DAudioCalculate,
};
// @exports CreateAudioReverb CreateAudioVolumeMeter CreateFX X3DAudioCalculate

pub static ORDINALS: &[(u16, &str)] = &[
    (1, "XAudio2Create"),
    (2, "CreateAudioReverb"),
    (3, "CreateAudioVolumeMeter"),
    (4, "CreateFX"),
    (5, "X3DAudioCalculate"),
    (6, "X3DAudioInitialize"),
    (7, "XAudio2CreateWithVersionInfo"),
];

pub static EXTRA_EXPORTS: &[crate::Export] = &[crate::Export {
    name: "X3DAudioInitialize",
    ptr: X3DAUDIO_INITIALIZE_ENTRY,
}];

pub unsafe extern "win64" fn XAudio2Create(
    out: *mut *mut XAudio2Engine,
    flags: u32,
    processor: u32,
) -> i32 {
    create_engine(out, flags, processor, EngineVersion::V28)
}

pub unsafe extern "win64" fn XAudio2CreateWithVersionInfo(
    out: *mut *mut XAudio2Engine,
    flags: u32,
    processor: u32,
    _version: u32,
) -> i32 {
    XAudio2Create(out, flags, processor)
}
