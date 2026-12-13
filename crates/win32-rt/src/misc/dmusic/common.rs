// Ported from Wine 11.23 dlls/dmusic/, dlls/dmime/, dlls/dmloader/ (LGPL-2.1-or-later)
//
// Shared DirectMusic 8 COM types, GUIDs, HRESULTs, RIFF parser, IReferenceClock,
// IDirectMusicObject/IPersistStream helpers, generic IDirectMusicTrack8 implementation,
// and IClassFactory helper used across the 9 DirectMusic DLL modules.

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals, dead_code)]

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot_raw, com_release,
    guid, qi_helper, read_guid, register_vtable, register_vtable_once, write_guid, write_null_out,
    ComObj, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::types::*;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

// ---------------------------------------------------------------------------
// DirectMusic HRESULTs (dmerror.h: FACILITY_DIRECTMUSIC = 0x878, BASE = 0x1000)
// ---------------------------------------------------------------------------

const fn make_dmus_s(code: u32) -> HRESULT {
    ((0x0878u32 << 16) | (0x1000u32 + code)) as HRESULT
}

const fn make_dmus_e(code: u32) -> HRESULT {
    (0x8000_0000u32 | (0x0878u32 << 16) | (0x1000u32 + code)) as HRESULT
}

pub const DMUS_S_PARTIALLOAD: HRESULT = make_dmus_s(0x091);
pub const DMUS_S_PARTIALDOWNLOAD: HRESULT = make_dmus_s(0x092);
pub const DMUS_S_REQUEUE: HRESULT = make_dmus_s(0x200);
pub const DMUS_S_FREE: HRESULT = make_dmus_s(0x201);
pub const DMUS_S_END: HRESULT = make_dmus_s(0x202);
pub const DMUS_S_STRING_TRUNCATED: HRESULT = make_dmus_s(0x210);
pub const DMUS_S_LAST_TOOL: HRESULT = make_dmus_s(0x211);
pub const DMUS_S_NOBUFFERCONTROL: HRESULT = make_dmus_s(0x215);
pub const DMUS_S_GARBAGE_COLLECTED: HRESULT = make_dmus_s(0x216);

pub const DMUS_E_DRIVER_FAILED: HRESULT = make_dmus_e(0x0101);
pub const DMUS_E_INSUFFICIENTBUFFER: HRESULT = make_dmus_e(0x0104);
pub const DMUS_E_BUFFERNOTSET: HRESULT = make_dmus_e(0x0105);
pub const DMUS_E_NOTADLSCOL: HRESULT = make_dmus_e(0x0108);
pub const DMUS_E_INVALIDOFFSET: HRESULT = make_dmus_e(0x0109);
pub const DMUS_E_ALREADY_LOADED: HRESULT = make_dmus_e(0x0111);
pub const DMUS_E_INVALIDPOS: HRESULT = make_dmus_e(0x0113);
pub const DMUS_E_INVALIDPATCH: HRESULT = make_dmus_e(0x0114);
pub const DMUS_E_CANNOTSEEK: HRESULT = make_dmus_e(0x0115);
pub const DMUS_E_CANNOTWRITE: HRESULT = make_dmus_e(0x0116);
pub const DMUS_E_CHUNKNOTFOUND: HRESULT = make_dmus_e(0x0117);
pub const DMUS_E_INVALID_DOWNLOADID: HRESULT = make_dmus_e(0x0119);
pub const DMUS_E_NOT_DOWNLOADED_TO_PORT: HRESULT = make_dmus_e(0x0120);
pub const DMUS_E_ALREADY_DOWNLOADED: HRESULT = make_dmus_e(0x0121);
pub const DMUS_E_UNKNOWN_PROPERTY: HRESULT = make_dmus_e(0x0122);
pub const DMUS_E_SET_UNSUPPORTED: HRESULT = make_dmus_e(0x0123);
pub const DMUS_E_GET_UNSUPPORTED: HRESULT = make_dmus_e(0x0124);
pub const DMUS_E_NOSYNTHSINK: HRESULT = make_dmus_e(0x012E);
pub const DMUS_E_ALREADYOPEN: HRESULT = make_dmus_e(0x012F);
pub const DMUS_E_ALREADYCLOSED: HRESULT = make_dmus_e(0x0130);
pub const DMUS_E_SYNTHNOTCONFIGURED: HRESULT = make_dmus_e(0x0131);
pub const DMUS_E_SYNTHACTIVE: HRESULT = make_dmus_e(0x0132);
pub const DMUS_E_CANNOTREAD: HRESULT = make_dmus_e(0x0133);
pub const DMUS_E_BUFFER_EMPTY: HRESULT = make_dmus_e(0x0135);
pub const DMUS_E_BUFFER_FULL: HRESULT = make_dmus_e(0x0136);
pub const DMUS_E_ALREADY_ACTIVATED: HRESULT = make_dmus_e(0x013A);
pub const DMUS_E_INVALIDBUFFER: HRESULT = make_dmus_e(0x013B);
pub const DMUS_E_SYNTHINACTIVE: HRESULT = make_dmus_e(0x013D);
pub const DMUS_E_UNSUPPORTED_STREAM: HRESULT = make_dmus_e(0x0150);
pub const DMUS_E_ALREADY_INITED: HRESULT = make_dmus_e(0x0151);
pub const DMUS_E_INVALID_BAND: HRESULT = make_dmus_e(0x0152);
pub const DMUS_E_NOT_FOUND: HRESULT = make_dmus_e(0x0161);
pub const DMUS_E_NOT_INIT: HRESULT = make_dmus_e(0x0162);
pub const DMUS_E_TYPE_UNSUPPORTED: HRESULT = make_dmus_e(0x0164);
pub const DMUS_E_TRACK_NOT_FOUND: HRESULT = make_dmus_e(0x0166);
pub const DMUS_E_NO_MASTER_CLOCK: HRESULT = make_dmus_e(0x0170);
pub const DMUS_E_LOADER_NOCLASSID: HRESULT = make_dmus_e(0x0180);
pub const DMUS_E_LOADER_BADPATH: HRESULT = make_dmus_e(0x0181);
pub const DMUS_E_LOADER_FAILEDOPEN: HRESULT = make_dmus_e(0x0182);
pub const DMUS_E_LOADER_FORMATNOTSUPPORTED: HRESULT = make_dmus_e(0x0183);
pub const DMUS_E_LOADER_FAILEDCREATE: HRESULT = make_dmus_e(0x0184);
pub const DMUS_E_LOADER_OBJECTNOTFOUND: HRESULT = make_dmus_e(0x0185);
pub const DMUS_E_LOADER_NOFILENAME: HRESULT = make_dmus_e(0x0186);
pub const DMUS_E_DESCEND_CHUNK_FAIL: HRESULT = make_dmus_e(0x0210);
// Wine 12.0-rc2 include/dmerror.h, Copyright (C) 2003-2004 Rok Mandeljc,
// LGPL-2.1-or-later. These codes differ from the nearby parser errors.
pub const DMUS_E_ALREADY_EXISTS: HRESULT = make_dmus_e(0x0201);
pub const DMUS_E_OUT_OF_RANGE: HRESULT = make_dmus_e(0x0202);
pub const DMUS_E_ALREADY_SENT: HRESULT = make_dmus_e(0x0204);
pub const DMUS_E_CANNOT_FREE: HRESULT = make_dmus_e(0x0205);
pub const DMUS_E_AUDIOPATHS_NOT_VALID: HRESULT = make_dmus_e(0x0226);
pub const DMUS_E_AUDIOPATHS_IN_USE: HRESULT = make_dmus_e(0x0227);
pub const DMUS_E_AUDIOPATH_INACTIVE: HRESULT = make_dmus_e(0x0229);
pub const DMUS_E_SCRIPT_ROUTINE_NOT_FOUND: HRESULT = make_dmus_e(0x021B);
pub const DMUS_E_SCRIPT_VARIABLE_NOT_FOUND: HRESULT = make_dmus_e(0x021A);
pub const DMUS_E_SCRIPT_VALUE_NOT_SUPPORTED: HRESULT = make_dmus_e(0x021E);

pub const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
pub const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

// ---------------------------------------------------------------------------
// Standard COM & DirectMusic GUIDs
// ---------------------------------------------------------------------------

pub const IID_IPersist: Guid = guid("0000010c-0000-0000-c000-000000000046");
pub const IID_IPersistStream: Guid = guid("00000109-0000-0000-c000-000000000046");
pub const IID_IReferenceClock: Guid = guid("56a86897-0ad4-11ce-b03a-0020af0ba770");

// CLSIDs — dmusic.dll
pub const CLSID_DirectMusic: Guid = guid("636b9f10-0c7d-11d1-95b2-0020afdc7421");
pub const CLSID_DirectMusicCollection: Guid = guid("480ff4b0-28b2-11d1-bef7-00c04fbf8fef");

// CLSIDs — dmsynth.dll
pub const CLSID_DirectMusicSynth: Guid = guid("58c2b4d0-46e7-11d1-89ac-00a0c9054129");
pub const CLSID_DirectMusicSynthSink: Guid = guid("aec17ce3-a514-11d1-afa6-00aa0024d8b6");

// CLSIDs — dmime.dll
pub const CLSID_DirectMusicPerformance: Guid = guid("d2ac2881-b39b-11d1-8704-00600893b1bd");
pub const CLSID_DirectMusicSegment: Guid = guid("d2ac2882-b39b-11d1-8704-00600893b1bd");
pub const CLSID_DirectMusicSegmentState: Guid = guid("d2ac2883-b39b-11d1-8704-00600893b1bd");
pub const CLSID_DirectMusicGraph: Guid = guid("d2ac2884-b39b-11d1-8704-00600893b1bd");
pub const CLSID_DirectMusicTempoTrack: Guid = guid("d2ac2885-b39b-11d1-8704-00600893b1bd");
pub const CLSID_DirectMusicSeqTrack: Guid = guid("d2ac2886-b39b-11d1-8704-00600893b1bd");
pub const CLSID_DirectMusicSysExTrack: Guid = guid("d2ac2887-b39b-11d1-8704-00600893b1bd");
pub const CLSID_DirectMusicTimeSigTrack: Guid = guid("d2ac2888-b39b-11d1-8704-00600893b1bd");
pub const CLSID_DirectMusicSong: Guid = guid("aed5f0a5-d972-483d-a384-649dfeb9c181");
pub const CLSID_DirectMusicParamControlTrack: Guid = guid("4be0537b-5c19-11d3-8bdc-00600893b1b6");
pub const CLSID_DirectMusicMarkerTrack: Guid = guid("55a8fd00-4288-11d3-9bd1-8a0d61c88835");
pub const CLSID_DirectMusicLyricsTrack: Guid = guid("995c1cf5-54ff-11d3-8bda-00600893b1b6");
pub const CLSID_DirectMusicSegTriggerTrack: Guid = guid("bae4d665-4ea1-11d3-8bda-00600893b1b6");
pub const CLSID_DirectMusicAudioPathConfig: Guid = guid("ee0b9ca0-a81e-11d3-9bd1-0080c7150a74");
pub const CLSID_DirectMusicWaveTrack: Guid = guid("eed36461-9ea5-11d3-9bd1-0080c7150a74");

// CLSIDs — dmloader.dll
pub const CLSID_DirectMusicLoader: Guid = guid("d2ac2892-b39b-11d1-8704-00600893b1bd");
pub const CLSID_DirectMusicContainer: Guid = guid("9301e380-1f22-11d3-8226-d2fa76255d47");

// CLSIDs — dmband.dll
pub const CLSID_DirectMusicBand: Guid = guid("79ba9e00-b6ee-11d1-86be-00c04fbf8fef");
pub const CLSID_DirectMusicBandTrack: Guid = guid("d2ac2894-b39b-11d1-8704-00600893b1bd");

// CLSIDs — dmcompos.dll
pub const CLSID_DirectMusicChordMap: Guid = guid("d2ac288f-b39b-11d1-8704-00600893b1bd");
pub const CLSID_DirectMusicComposer: Guid = guid("d2ac2890-b39b-11d1-8704-00600893b1bd");
pub const CLSID_DirectMusicChordMapTrack: Guid = guid("d2ac2896-b39b-11d1-8704-00600893b1bd");
pub const CLSID_DirectMusicTemplate: Guid = guid("d30bcc65-60e8-11d1-a7ce-00a0c913f73c");
pub const CLSID_DirectMusicSignPostTrack: Guid = guid("f17e8672-c3b4-11d1-870b-00600893b1bd");

// CLSIDs — dmscript.dll
pub const CLSID_DirectMusicScript: Guid = guid("810b5013-e88d-11d2-8bc1-00600893b1b6");
pub const CLSID_DirectMusicScriptTrack: Guid = guid("4108fa85-3586-11d3-8bd7-00600893b1b6");
pub const CLSID_DirectMusicScriptAutoImpSegment: Guid =
    guid("4062c116-0270-11d3-8bcb-00600893b1b6");
pub const CLSID_DirectMusicScriptAutoImpPerformance: Guid =
    guid("a861c6e2-fcfc-11d2-8bc9-00600893b1b6");
pub const CLSID_DirectMusicScriptSourceCodeLoader: Guid =
    guid("c70eb77f-efd4-4678-a27b-bf1648f30d04");
pub const CLSID_DirectMusicScriptAutoImpSegmentState: Guid =
    guid("ebf2320a-2502-11d3-8bd1-00600893b1b6");
pub const CLSID_DirectMusicScriptAutoImpAudioPathConfig: Guid =
    guid("1cebde3e-6b91-484a-af48-5e4f4ed6b1e1");
pub const CLSID_DirectMusicScriptAutoImpAudioPath: Guid =
    guid("2c5f9b72-7148-4d97-bfc9-68a0e076bebd");
pub const CLSID_DirectMusicScriptAutoImpSong: Guid =
    guid("a16f1761-b6d8-42eb-8d57-4a44fedd3bd2");
pub const CLSID_AudioVBScript: Guid = guid("4ee17959-931e-49e4-a2c6-977ecf3628f3");

// CLSIDs — dmstyle.dll
pub const CLSID_DirectMusicSection: Guid = guid("3f037241-414e-11d1-a7ce-00a0c913f73c");
pub const CLSID_DirectMusicStyle: Guid = guid("d2ac288a-b39b-11d1-8704-00600893b1bd");
pub const CLSID_DirectMusicChordTrack: Guid = guid("d2ac288b-b39b-11d1-8704-00600893b1bd");
pub const CLSID_DirectMusicCommandTrack: Guid = guid("d2ac288c-b39b-11d1-8704-00600893b1bd");
pub const CLSID_DirectMusicStyleTrack: Guid = guid("d2ac288d-b39b-11d1-8704-00600893b1bd");
pub const CLSID_DirectMusicMotifTrack: Guid = guid("d2ac288e-b39b-11d1-8704-00600893b1bd");
pub const CLSID_DirectMusicPatternTrack: Guid = guid("d2ac2897-b39b-11d1-8704-00600893b1bd");
pub const CLSID_DirectMusicMuteTrack: Guid = guid("d2ac2898-b39b-11d1-8704-00600893b1bd");
pub const CLSID_DirectMusicMelodyFormulationTrack: Guid =
    guid("b0684266-b57f-11d2-97f9-00c04fa36e58");

// CLSIDs — dswave.dll
pub const CLSID_DirectSoundWave: Guid = guid("8a667154-f9cb-11d2-ad8a-0060b0575abc");

// IIDs — DirectMusic interfaces
pub const IID_IDirectMusic: Guid = guid("6536115a-7b2d-11d2-ba18-0000f875ac12");
pub const IID_IDirectMusic2: Guid = guid("6fc2cae1-bc78-11d2-afa6-00aa0024d8b6");
pub const IID_IDirectMusic8: Guid = guid("2d3629f7-813d-4939-8508-f05c6b75fd97");
pub const IID_IDirectMusicBuffer: Guid = guid("d2ac2878-b39b-11d1-8704-00600893b1bd");
pub const IID_IDirectMusicCollection: Guid = guid("d2ac287c-b39b-11d1-8704-00600893b1bd");
pub const IID_IDirectMusicDownload: Guid = guid("d2ac287b-b39b-11d1-8704-00600893b1bd");
pub const IID_IDirectMusicDownloadedInstrument: Guid =
    guid("d2ac287e-b39b-11d1-8704-00600893b1bd");
pub const IID_IDirectMusicInstrument: Guid = guid("d2ac287d-b39b-11d1-8704-00600893b1bd");
pub const IID_IDirectMusicPort: Guid = guid("08f2d8c9-37c2-11d2-b9f9-0000f875ac12");
pub const IID_IDirectMusicPortDownload: Guid = guid("d2ac287a-b39b-11d1-8704-00600893b1bd");
pub const IID_IDirectMusicThru: Guid = guid("ced153e7-3606-11d2-b9f9-0000f875ac12");
pub const IID_IDirectMusicSynth: Guid = guid("09823661-5c85-11d2-afa6-00aa0024d8b6");
pub const IID_IDirectMusicSynth8: Guid = guid("53cab625-2711-4c9f-9de7-1b7f925f6fc8");
pub const IID_IDirectMusicSynthSink: Guid = guid("09823663-5c85-11d2-afa6-00aa0024d8b6");
pub const IID_IDirectMusicAudioPath: Guid = guid("c87631f5-23be-4986-8836-05832fcc48f9");
pub const IID_IDirectMusicBand: Guid = guid("d2ac28c0-b39b-11d1-8704-00600893b1bd");
pub const IID_IDirectMusicChordMap: Guid = guid("d2ac28be-b39b-11d1-8704-00600893b1bd");
pub const IID_IDirectMusicComposer: Guid = guid("d2ac28bf-b39b-11d1-8704-00600893b1bd");
pub const IID_IDirectMusicContainer: Guid = guid("9301e386-1f22-11d3-8226-d2fa76255d47");
pub const IID_IDirectMusicGetLoader: Guid = guid("68a04844-d13d-11d1-afa6-00aa0024d8b6");
pub const IID_IDirectMusicGraph: Guid = guid("2befc277-5497-11d2-bccb-00a0c922e6eb");
pub const IID_IDirectMusicLoader: Guid = guid("2ffaaca2-5dca-11d2-afa6-00aa0024d8b6");
pub const IID_IDirectMusicLoader8: Guid = guid("19e7c08c-0a44-4e6a-a116-595a7cd5de8c");
pub const IID_IDirectMusicObject: Guid = guid("d2ac28b5-b39b-11d1-8704-00600893b1bd");
pub const IID_IDirectMusicPatternTrack: Guid = guid("51c22e10-b49f-46fc-bec2-e6288fb9ede6");
pub const IID_IDirectMusicPerformance: Guid = guid("07d43d03-6523-11d2-871d-00600893b1bd");
pub const IID_IDirectMusicPerformance2: Guid = guid("6fc2cae0-bc78-11d2-afa6-00aa0024d8b6");
pub const IID_IDirectMusicPerformance8: Guid = guid("679c4137-c62e-4147-b2b4-9d569acb254c");
pub const IID_IDirectMusicScript: Guid = guid("2252373a-5814-489b-8209-31fedebaf137");
pub const IID_IDirectMusicSegment: Guid = guid("f96029a2-4282-11d2-8717-00600893b1bd");
pub const IID_IDirectMusicSegment2: Guid = guid("d38894d1-c052-11d2-872f-00600893b1bd");
pub const IID_IDirectMusicSegment8: Guid = guid("c6784488-41a3-418f-aa15-b35093ba42d4");
pub const IID_IDirectMusicSegmentState: Guid = guid("a3afdcc7-d3ee-11d1-bc8d-00a0c922e6eb");
pub const IID_IDirectMusicSegmentState8: Guid = guid("a50e4730-0ae4-48a7-9839-bc04bfe07772");
pub const IID_IDirectMusicStyle: Guid = guid("d2ac28bd-b39b-11d1-8704-00600893b1bd");
pub const IID_IDirectMusicStyle8: Guid = guid("fd24ad8a-a260-453d-bf50-6f9384f70985");
pub const IID_IDirectMusicTool: Guid = guid("d2ac28ba-b39b-11d1-8704-00600893b1bd");
pub const IID_IDirectMusicTool8: Guid = guid("0e674303-3b05-11d3-9bd1-f9e7f0a01536");
pub const IID_IDirectMusicTrack: Guid = guid("f96029a1-4282-11d2-8717-00600893b1bd");
pub const IID_IDirectMusicTrack8: Guid = guid("0e674304-3b05-11d3-9bd1-f9e7f0a01536");

// Standard / Parameter / Clock GUIDs
pub const GUID_DirectMusicAllTypes: Guid = guid("d2ac2893-b39b-11d1-8704-00600893b1bd");
pub const GUID_DefaultGMCollection: Guid = guid("f17e8673-c3b4-11d1-870b-00600893b1bd");
pub const GUID_StandardMIDIFile: Guid = guid("06621075-e92e-11d1-a8c5-00c04fa3726e");
pub const GUID_SystemClock: Guid = guid("58d58419-71b4-11d1-a74c-0000f875ac12");
pub const GUID_PerfMasterTempo: Guid = guid("d2ac28b0-b39b-11d1-8704-00600893b1bd");
pub const GUID_PerfMasterVolume: Guid = guid("d2ac28b1-b39b-11d1-8704-00600893b1bd");
pub const GUID_PerfMasterGrooveLevel: Guid = guid("d2ac28b2-b39b-11d1-8704-00600893b1bd");
pub const GUID_BandParam: Guid = guid("02bb1938-cb8b-11d2-8bb9-00600893b1b6");
pub const GUID_ChordParam: Guid = guid("d2ac289e-b39b-11d1-8704-00600893b1bd");
pub const GUID_CommandParam: Guid = guid("d2ac289d-b39b-11d1-8704-00600893b1bd");
pub const GUID_TempoParam: Guid = guid("d2ac28a5-b39b-11d1-8704-00600893b1bd");
pub const GUID_TimeSignature: Guid = guid("d2ac28a4-b39b-11d1-8704-00600893b1bd");
pub const GUID_Download: Guid = guid("d2ac28a7-b39b-11d1-8704-00600893b1bd");
pub const GUID_Unload: Guid = guid("d2ac28a8-b39b-11d1-8704-00600893b1bd");
pub const GUID_DownloadToAudioPath: Guid = guid("9f2c0341-c5c4-11d3-9bd1-444553540000");
pub const GUID_UnloadFromAudioPath: Guid = guid("9f2c0342-c5c4-11d3-9bd1-444553540000");
pub const GUID_Clear_All_Bands: Guid = guid("d2ac28ab-b39b-11d1-8704-00600893b1bd");
pub const GUID_EnableTempo: Guid = guid("45fc707e-1db4-11d2-bcac-00a0c922e6eb");
pub const GUID_EnableTimeSig: Guid = guid("45fc707c-1db4-11d2-bcac-00a0c922e6eb");
pub const GUID_IDirectMusicStyle: Guid = guid("d2ac28a1-b39b-11d1-8704-00600893b1bd");
pub const GUID_KSDATAFORMAT_SUBTYPE_MIDI: Guid = guid("1d262760-e957-11cf-a5d6-28db04c10000");

// ---------------------------------------------------------------------------
// DirectMusic constants & structs
// ---------------------------------------------------------------------------

pub const DMUS_MAX_NAME: usize = 64;
pub const DMUS_MAX_CATEGORY: usize = 64;
pub const DMUS_MAX_FILENAME: usize = 260;
pub const DMUS_MAX_DESCRIPTION: usize = 128;

pub const DMUS_OBJ_OBJECT: u32 = 0x001;
pub const DMUS_OBJ_CLASS: u32 = 0x002;
pub const DMUS_OBJ_NAME: u32 = 0x004;
pub const DMUS_OBJ_CATEGORY: u32 = 0x008;
pub const DMUS_OBJ_FILENAME: u32 = 0x010;
pub const DMUS_OBJ_FULLPATH: u32 = 0x020;
pub const DMUS_OBJ_URL: u32 = 0x040;
pub const DMUS_OBJ_VERSION: u32 = 0x080;
pub const DMUS_OBJ_DATE: u32 = 0x100;
pub const DMUS_OBJ_LOADED: u32 = 0x200;
pub const DMUS_OBJ_MEMORY: u32 = 0x400;
pub const DMUS_OBJ_STREAM: u32 = 0x800;

pub const DMUS_PC_DLS: u32 = 0x0000_0001;
pub const DMUS_PC_SOFTWARESYNTH: u32 = 0x0000_0004;
pub const DMUS_PC_DIRECTSOUND: u32 = 0x0000_0080;
pub const DMUS_PC_DLS2: u32 = 0x0000_0200;
pub const DMUS_PC_AUDIOPATH: u32 = 0x0000_0400;
pub const DMUS_PC_WAVE: u32 = 0x0000_0800;
pub const DMUS_PC_GMINHARDWARE: u32 = 0x0000_0010;
pub const DMUS_PC_SHAREABLE: u32 = 0x0000_0008;

pub const DMUS_PORT_USER_MODE_SYNTH: u32 = 1;
pub const DMUS_PORT_CLASS_OUTPUT: u32 = 0;

pub const DMUS_PPQ: i32 = 768;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DmusObjectDesc {
    pub dw_size: u32,
    pub dw_valid_data: u32,
    pub guid_object: Guid,
    pub guid_class: Guid,
    pub ft_date: [u32; 2],
    pub v_version: [u32; 2],
    pub wsz_name: [u16; DMUS_MAX_NAME],
    pub wsz_category: [u16; DMUS_MAX_CATEGORY],
    pub wsz_file_name: [u16; DMUS_MAX_FILENAME],
    pub ll_mem_length: i64,
    pub pb_mem_data: *mut u8,
    pub p_stream: *mut c_void,
}

impl Default for DmusObjectDesc {
    fn default() -> Self {
        Self {
            dw_size: std::mem::size_of::<Self>() as u32,
            dw_valid_data: 0,
            guid_object: Guid::ZERO,
            guid_class: Guid::ZERO,
            ft_date: [0; 2],
            v_version: [0; 2],
            wsz_name: [0; DMUS_MAX_NAME],
            wsz_category: [0; DMUS_MAX_CATEGORY],
            wsz_file_name: [0; DMUS_MAX_FILENAME],
            ll_mem_length: 0,
            pb_mem_data: ptr::null_mut(),
            p_stream: ptr::null_mut(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DmusPortCaps {
    pub dw_size: u32,
    pub dw_flags: u32,
    pub guid_port: Guid,
    pub dw_class: u32,
    pub dw_type: u32,
    pub dw_memory_size: u32,
    pub dw_max_channel_groups: u32,
    pub dw_max_voices: u32,
    pub dw_max_audio_channels: u32,
    pub dw_effect_flags: u32,
    pub wsz_description: [u16; DMUS_MAX_DESCRIPTION],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DmusPortParams8 {
    pub dw_size: u32,
    pub dw_valid_params: u32,
    pub dw_voices: u32,
    pub dw_channel_groups: u32,
    pub dw_audio_channels: u32,
    pub dw_sample_rate: u32,
    pub dw_effect_flags: u32,
    pub f_share: i32,
    pub dw_features: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DmusBufferDesc {
    pub dw_size: u32,
    pub dw_flags: u32,
    pub guid_buffer_format: Guid,
    pub cb_buffer: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DmusClockInfo8 {
    pub dw_size: u32,
    pub ct_type: u32,
    pub guid_clock: Guid,
    pub wsz_description: [u16; DMUS_MAX_DESCRIPTION],
    pub dw_flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DmusSynthStats8 {
    pub dw_size: u32,
    pub dw_valid_stats: u32,
    pub dw_voices: u32,
    pub dw_total_cpu: u32,
    pub dw_cpu_per_voice: u32,
    pub dw_lost_notes: u32,
    pub dw_free_memory: u32,
    pub l_peak_volume: i32,
    pub dw_synth_mem_use: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DmusTimeSignature {
    pub mt_time: i32,
    pub b_beats_per_measure: u8,
    pub b_beat: u8,
    pub w_grids_per_beat: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DmusTempoParam {
    pub mt_time: i32,
    pub dbl_tempo: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DmusAudioParams {
    pub dw_size: u32,
    pub f_init_now: i32,
    pub dw_valid_data: u32,
    pub dw_features: u32,
    pub dw_voices: u32,
    pub dw_sample_rate: u32,
    pub clsid_default_synth: Guid,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DmusPmsg {
    pub dw_size: u32,
    pub _pad0: u32,
    pub rt_time: i64,
    pub mt_time: i32,
    pub dw_flags: u32,
    pub dw_pchannel: u32,
    pub dw_virtual_track_id: u32,
    pub p_tool: *mut c_void,
    pub p_graph: *mut c_void,
    pub dw_type: u32,
    pub dw_voice_id: u32,
    pub dw_group_id: u32,
    pub _pad1: u32,
    pub punk_user: *mut c_void,
}

// ---------------------------------------------------------------------------
// Wide-string & unaligned struct helpers
// ---------------------------------------------------------------------------

pub fn write_wstr_slice(dst: &mut [u16], s: &str) {
    dst.fill(0);
    if dst.is_empty() {
        return;
    }
    let max = dst.len() - 1;
    for (i, ch) in s.encode_utf16().take(max).enumerate() {
        dst[i] = ch;
    }
}

pub fn read_wstr_slice(src: &[u16]) -> String {
    let len = src.iter().position(|&c| c == 0).unwrap_or(src.len());
    String::from_utf16_lossy(&src[..len])
}

pub unsafe fn read_wstr_ptr(p: *const u16) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let mut buf = Vec::new();
    let mut i = 0usize;
    while i < 4096 {
        let ch = ptr::read_unaligned(p.add(i));
        if ch == 0 {
            break;
        }
        buf.push(ch);
        i += 1;
    }
    Some(String::from_utf16_lossy(&buf))
}

pub unsafe fn write_wstr_ptr(dst: *mut u16, cap: usize, s: &str) -> HRESULT {
    if dst.is_null() || cap == 0 {
        return E_POINTER;
    }
    let utf16: Vec<u16> = s.encode_utf16().collect();
    let max = cap - 1;
    let copy_len = utf16.len().min(max);
    for (i, &ch) in utf16.iter().take(copy_len).enumerate() {
        ptr::write_unaligned(dst.add(i), ch);
    }
    ptr::write_unaligned(dst.add(copy_len), 0);
    if utf16.len() > max {
        DMUS_S_STRING_TRUNCATED
    } else {
        S_OK
    }
}

pub unsafe fn read_object_desc(p: *const DmusObjectDesc) -> Option<DmusObjectDesc> {
    if p.is_null() {
        return None;
    }
    let sz = ptr::read_unaligned(p as *const u32) as usize;
    let full = std::mem::size_of::<DmusObjectDesc>();
    if sz == 0 || sz > full * 2 {
        // Still allow reading full descriptor if caller set dwSize correctly.
        return None;
    }
    let mut out = DmusObjectDesc::default();
    let copy_len = sz.min(full);
    ptr::copy_nonoverlapping(p as *const u8, &mut out as *mut DmusObjectDesc as *mut u8, copy_len);
    Some(out)
}

pub unsafe fn write_object_desc(dst: *mut DmusObjectDesc, src: &DmusObjectDesc) -> HRESULT {
    if dst.is_null() {
        return E_POINTER;
    }
    let full = std::mem::size_of::<DmusObjectDesc>();
    let dst_sz = ptr::read_unaligned(dst as *const u32) as usize;
    let copy_len = if dst_sz == 0 || dst_sz >= full {
        full
    } else {
        dst_sz
    };
    let mut tmp = *src;
    tmp.dw_size = copy_len as u32;
    ptr::copy_nonoverlapping(&tmp as *const DmusObjectDesc as *const u8, dst as *mut u8, copy_len);
    S_OK
}

// ---------------------------------------------------------------------------
// Stream & RIFF helpers
// ---------------------------------------------------------------------------

/// Invoke COM vtable `slot` with up to 7 arguments beyond `this` (guest or registered native).
#[inline]
pub unsafe fn call_slot(
    obj: *mut c_void,
    slot: usize,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
    a6: u64,
    a7: u64,
) -> u64 {
    com_call_slot_raw(obj, slot, &[a1, a2, a3, a4, a5, a6, a7]).unwrap_or(E_POINTER as u64)
}

const MAX_STREAM_BYTES: usize = 64 * 1024 * 1024;

/// Read all remaining bytes from a COM `IStream` (guest or native) using `ISequentialStream::Read` (slot 3).
pub unsafe fn read_istream_all(p_stream: *mut c_void) -> Result<Vec<u8>, HRESULT> {
    if p_stream.is_null() {
        return Err(E_POINTER);
    }
    let mut out = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut total = 0usize;
    loop {
        let mut cb_read: u32 = 0;
        let hr = call_slot(
            p_stream,
            3,
            chunk.as_mut_ptr() as u64,
            chunk.len() as u64,
            &mut cb_read as *mut u32 as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        let n = cb_read as usize;
        if n > chunk.len() {
            return Err(DMUS_E_CANNOTREAD);
        }
        if n == 0 {
            break;
        }
        total += n;
        if total > MAX_STREAM_BYTES {
            return Err(DMUS_E_CANNOTREAD);
        }
        out.extend_from_slice(&chunk[..n]);
        if hr == S_FALSE {
            break;
        }
    }
    Ok(out)
}

/// Write `data` into a COM `IStream` using `ISequentialStream::Write` (slot 4).
pub unsafe fn write_istream_all(p_stream: *mut c_void, data: &[u8]) -> HRESULT {
    if p_stream.is_null() {
        return E_POINTER;
    }
    if data.is_empty() {
        return S_OK;
    }
    let Ok(size) = u32::try_from(data.len()) else { return E_INVALIDARG; };
    let mut written: u32 = 0;
    let hr = call_slot(
        p_stream,
        4,
        data.as_ptr() as u64,
        u64::from(size),
        &mut written as *mut u32 as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr >= 0 && written != size { DMUS_E_CANNOTWRITE } else { hr }
}

/// Lightweight RIFF chunk view for parsing DirectMusic `.sgt`/`.sty`/`.bnd`/`.dls`/`.wav`/etc.
#[derive(Clone, Copy)]
pub struct RiffChunk<'a> {
    pub id: [u8; 4],
    pub form_type: Option<[u8; 4]>,
    pub payload: &'a [u8],
}

pub fn parse_riff_header(data: &[u8]) -> Option<RiffChunk<'_>> {
    if data.len() < 12 {
        return None;
    }
    let id: [u8; 4] = data[0..4].try_into().ok()?;
    if &id != b"RIFF" && &id != b"LIST" {
        return None;
    }
    let size = u32::from_le_bytes(data[4..8].try_into().ok()?) as usize;
    let end = (8usize.saturating_add(size)).min(data.len());
    if end < 12 {
        return None;
    }
    let form: [u8; 4] = data[8..12].try_into().ok()?;
    Some(RiffChunk {
        id,
        form_type: Some(form),
        payload: &data[12..end],
    })
}

pub fn iter_riff_subchunks(payload: &[u8]) -> Vec<RiffChunk<'_>> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off + 8 <= payload.len() {
        let id: [u8; 4] = payload[off..off + 4].try_into().unwrap_or([0; 4]);
        let sz = u32::from_le_bytes(payload[off + 4..off + 8].try_into().unwrap_or([0; 4])) as usize;
        let data_start = off + 8;
        let data_end = data_start.saturating_add(sz).min(payload.len());
        if (&id == b"RIFF" || &id == b"LIST") && data_end >= data_start + 4 {
            let form: [u8; 4] = payload[data_start..data_start + 4]
                .try_into()
                .unwrap_or([0; 4]);
            out.push(RiffChunk {
                id,
                form_type: Some(form),
                payload: &payload[data_start + 4..data_end],
            });
        } else {
            out.push(RiffChunk {
                id,
                form_type: None,
                payload: &payload[data_start..data_end],
            });
        }
        let step = sz.saturating_add(sz & 1);
        off = data_start.saturating_add(step);
    }
    out
}

/// Extract standard DirectMusic RIFF descriptor fields (`guid`, `vers`, `LIST UNFO/INFO` `UNAM`/`INAM`).
pub fn parse_dmus_riff_descriptor(data: &[u8], clsid: Guid) -> DmusObjectDesc {
    let mut desc = DmusObjectDesc::default();
    desc.guid_class = clsid;
    desc.dw_valid_data |= DMUS_OBJ_CLASS;

    if let Some(root) = parse_riff_header(data) {
        for sub in iter_riff_subchunks(root.payload) {
            if &sub.id == b"guid" && sub.payload.len() >= 16 {
                let mut g = [0u8; 16];
                g.copy_from_slice(&sub.payload[..16]);
                desc.guid_object = Guid::from_bytes(g);
                desc.dw_valid_data |= DMUS_OBJ_OBJECT;
            } else if &sub.id == b"vers" && sub.payload.len() >= 8 {
                desc.v_version[0] =
                    u32::from_le_bytes(sub.payload[0..4].try_into().unwrap_or([0; 4]));
                desc.v_version[1] =
                    u32::from_le_bytes(sub.payload[4..8].try_into().unwrap_or([0; 4]));
                desc.dw_valid_data |= DMUS_OBJ_VERSION;
            } else if &sub.id == b"LIST"
                && (sub.form_type == Some(*b"UNFO") || sub.form_type == Some(*b"INFO"))
            {
                for info in iter_riff_subchunks(sub.payload) {
                    if &info.id == b"UNAM" && info.payload.len() >= 2 {
                        let wlen = info.payload.len() / 2;
                        let mut units = Vec::with_capacity(wlen);
                        for i in 0..wlen {
                            let u = u16::from_le_bytes([
                                info.payload[i * 2],
                                info.payload[i * 2 + 1],
                            ]);
                            if u == 0 {
                                break;
                            }
                            units.push(u);
                        }
                        let name = String::from_utf16_lossy(&units);
                        write_wstr_slice(&mut desc.wsz_name, &name);
                        desc.dw_valid_data |= DMUS_OBJ_NAME;
                    } else if &info.id == b"INAM"
                        && (desc.dw_valid_data & DMUS_OBJ_NAME) == 0
                        && !info.payload.is_empty()
                    {
                        let nul = info
                            .payload
                            .iter()
                            .position(|&b| b == 0)
                            .unwrap_or(info.payload.len());
                        let name = String::from_utf8_lossy(&info.payload[..nul]);
                        write_wstr_slice(&mut desc.wsz_name, &name);
                        desc.dw_valid_data |= DMUS_OBJ_NAME;
                    }
                }
            }
        }
    }
    desc
}

// ---------------------------------------------------------------------------
// Shared DirectMusic Object Descriptor + Persistence state
// ---------------------------------------------------------------------------

pub struct DmObjMeta {
    pub clsid: Guid,
    pub desc: DmusObjectDesc,
    pub raw_data: Vec<u8>,
    pub dirty: bool,
}

impl DmObjMeta {
    pub fn new(clsid: Guid) -> Self {
        let mut desc = DmusObjectDesc::default();
        desc.guid_class = clsid;
        desc.dw_valid_data = DMUS_OBJ_CLASS;
        Self {
            clsid,
            desc,
            raw_data: Vec::new(),
            dirty: false,
        }
    }

    pub unsafe fn get_descriptor(&self, p_desc: *mut DmusObjectDesc) -> HRESULT {
        write_object_desc(p_desc, &self.desc)
    }

    pub unsafe fn set_descriptor(&mut self, p_desc: *const DmusObjectDesc) -> HRESULT {
        let Some(incoming) = read_object_desc(p_desc) else {
            return E_POINTER;
        };
        let mask = incoming.dw_valid_data;
        if (mask & DMUS_OBJ_OBJECT) != 0 {
            self.desc.guid_object = incoming.guid_object;
            self.desc.dw_valid_data |= DMUS_OBJ_OBJECT;
        }
        if (mask & DMUS_OBJ_NAME) != 0 {
            self.desc.wsz_name = incoming.wsz_name;
            self.desc.dw_valid_data |= DMUS_OBJ_NAME;
        }
        if (mask & DMUS_OBJ_CATEGORY) != 0 {
            self.desc.wsz_category = incoming.wsz_category;
            self.desc.dw_valid_data |= DMUS_OBJ_CATEGORY;
        }
        if (mask & DMUS_OBJ_FILENAME) != 0 {
            self.desc.wsz_file_name = incoming.wsz_file_name;
            self.desc.dw_valid_data |= DMUS_OBJ_FILENAME;
        }
        if (mask & DMUS_OBJ_VERSION) != 0 {
            self.desc.v_version = incoming.v_version;
            self.desc.dw_valid_data |= DMUS_OBJ_VERSION;
        }
        if (mask & DMUS_OBJ_DATE) != 0 {
            self.desc.ft_date = incoming.ft_date;
            self.desc.dw_valid_data |= DMUS_OBJ_DATE;
        }
        self.dirty = true;
        S_OK
    }

    pub unsafe fn parse_descriptor(
        clsid: Guid,
        p_stream: *mut c_void,
        p_desc: *mut DmusObjectDesc,
    ) -> HRESULT {
        if p_stream.is_null() || p_desc.is_null() {
            return E_POINTER;
        }
        let data = match read_istream_all(p_stream) {
            Ok(d) => d,
            Err(hr) => return hr,
        };
        let parsed = parse_dmus_riff_descriptor(&data, clsid);
        write_object_desc(p_desc, &parsed)
    }

    pub fn apply_loaded_bytes(&mut self, data: Vec<u8>) {
        let parsed = parse_dmus_riff_descriptor(&data, self.clsid);
        if (parsed.dw_valid_data & DMUS_OBJ_OBJECT) != 0 {
            self.desc.guid_object = parsed.guid_object;
            self.desc.dw_valid_data |= DMUS_OBJ_OBJECT;
        }
        if (parsed.dw_valid_data & DMUS_OBJ_NAME) != 0 {
            self.desc.wsz_name = parsed.wsz_name;
            self.desc.dw_valid_data |= DMUS_OBJ_NAME;
        }
        if (parsed.dw_valid_data & DMUS_OBJ_VERSION) != 0 {
            self.desc.v_version = parsed.v_version;
            self.desc.dw_valid_data |= DMUS_OBJ_VERSION;
        }
        self.desc.dw_valid_data |= DMUS_OBJ_LOADED;
        self.raw_data = data;
        self.dirty = false;
    }
}

// ---------------------------------------------------------------------------
// IReferenceClock COM object (monotonic 100ns system clock)
// ---------------------------------------------------------------------------

// Wine 12.0-rc2 dlls/dmusic/dmusic.c, master_IReferenceClock_GetTime.
// Copyright (C) 2003-2004 Rok Mandeljc, 2012 Christian Costa (LGPL-2.1-or-later).
struct RefClockInner {
    last_time: Option<i64>,
    next_cookie: u64,
}

static REF_CLOCK_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

fn ref_clock_vtbl() -> *const usize {
    register_vtable_once(&REF_CLOCK_VTBL, || {
        [
            ref_clock_qi as *const () as usize,
            com_add_ref::<Mutex<RefClockInner>> as *const () as usize,
            com_release::<Mutex<RefClockInner>> as *const () as usize,
            ref_clock_get_time as *const () as usize,
            ref_clock_advise_time as *const () as usize,
            ref_clock_advise_periodic as *const () as usize,
            ref_clock_unadvise as *const () as usize,
        ]
    })
}

pub fn create_reference_clock() -> *mut c_void {
    let inner = Mutex::new(RefClockInner {
        last_time: None,
        next_cookie: 1,
    });
    ComObj::new(ref_clock_vtbl(), inner) as *mut c_void
}

unsafe extern "win64" fn ref_clock_qi(
    this: *mut ComObj<Mutex<RefClockInner>>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IReferenceClock])
}

unsafe extern "win64" fn ref_clock_get_time(
    this: *mut ComObj<Mutex<RefClockInner>>,
    p_time: *mut i64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_time.is_null() {
        return E_POINTER;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    // This is the same 10 MHz counter exposed by QueryPerformanceCounter,
    // including the deterministic clock when shadow execution is enabled.
    let now = crate::kernel32::time::interrupt_time_100ns() as i64;
    p_time.write_unaligned(now);
    if st.last_time.replace(now) == Some(now) { S_FALSE } else { S_OK }
}

unsafe extern "win64" fn ref_clock_advise_time(
    this: *mut ComObj<Mutex<RefClockInner>>,
    _base_time: i64,
    _stream_time: i64,
    _h_event: usize,
    pdw_cookie: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pdw_cookie.is_null() {
        return E_POINTER;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    let c = st.next_cookie;
    st.next_cookie = st.next_cookie.wrapping_add(1).max(1);
    ptr::write_unaligned(pdw_cookie, c as usize);
    S_OK
}

unsafe extern "win64" fn ref_clock_advise_periodic(
    this: *mut ComObj<Mutex<RefClockInner>>,
    _start_time: i64,
    _period_time: i64,
    _h_semaphore: usize,
    pdw_cookie: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pdw_cookie.is_null() {
        return E_POINTER;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    let c = st.next_cookie;
    st.next_cookie = st.next_cookie.wrapping_add(1).max(1);
    ptr::write_unaligned(pdw_cookie, c as usize);
    S_OK
}

unsafe extern "win64" fn ref_clock_unadvise(
    this: *mut ComObj<Mutex<RefClockInner>>,
    _dw_cookie: usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Generic DirectMusic Track COM object (IDirectMusicTrack8 + IPersistStream)
// ---------------------------------------------------------------------------

pub struct DmTrackState {
    pub clsid: Guid,
    pub meta: DmObjMeta,
    pub tempo_bpm: f64,
    pub time_sig: DmusTimeSignature,
    pub notifications: Vec<Guid>,
    pub downloaded: bool,
    pub raw_params: Vec<(Guid, Vec<u8>)>,
}

#[repr(C)]
pub struct DmTrackObj {
    pub vtbl_track: *const usize,
    pub vtbl_persist: *const usize,
    pub refs: AtomicU32,
    pub state: Mutex<DmTrackState>,
}

static TRACK_VTBL: OnceLock<[usize; 18]> = OnceLock::new();
static TRACK_PERSIST_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

fn track_vtbl() -> *const usize {
    TRACK_VTBL
        .get_or_init(|| {
            register_vtable([
                track_qi as *const () as usize,
                track_add_ref as *const () as usize,
                track_release as *const () as usize,
                track_init as *const () as usize,
                track_init_play as *const () as usize,
                track_end_play as *const () as usize,
                track_play as *const () as usize,
                track_get_param as *const () as usize,
                track_set_param as *const () as usize,
                track_is_param_supported as *const () as usize,
                track_add_notification_type as *const () as usize,
                track_remove_notification_type as *const () as usize,
                track_clone as *const () as usize,
                track_play_ex as *const () as usize,
                track_get_param_ex as *const () as usize,
                track_set_param_ex as *const () as usize,
                track_compose as *const () as usize,
                track_join as *const () as usize,
            ])
        })
        .as_ptr()
}

fn track_persist_vtbl() -> *const usize {
    TRACK_PERSIST_VTBL
        .get_or_init(|| {
            register_vtable([
                track_ps_qi as *const () as usize,
                track_ps_add_ref as *const () as usize,
                track_ps_release as *const () as usize,
                track_ps_get_class_id as *const () as usize,
                track_ps_is_dirty as *const () as usize,
                track_ps_load as *const () as usize,
                track_ps_save as *const () as usize,
                track_ps_get_size_max as *const () as usize,
            ])
        })
        .as_ptr()
}

pub fn create_dmus_track(clsid: Guid) -> *mut DmTrackObj {
    Box::into_raw(Box::new(DmTrackObj {
        vtbl_track: track_vtbl(),
        vtbl_persist: track_persist_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(DmTrackState {
            clsid,
            meta: DmObjMeta::new(clsid),
            tempo_bpm: 120.0,
            time_sig: DmusTimeSignature {
                mt_time: 0,
                b_beats_per_measure: 4,
                b_beat: 4,
                w_grids_per_beat: 4,
            },
            notifications: Vec::new(),
            downloaded: false,
            raw_params: Vec::new(),
        }),
    }))
}

pub unsafe fn create_dmus_track_qi(clsid: Guid, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let obj = create_dmus_track(clsid);
    let hr = track_qi(obj, riid, ppv);
    track_release(obj);
    hr
}

unsafe fn track_from_persist(p: *mut c_void) -> *mut DmTrackObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmTrackObj, vtbl_persist)) as *mut DmTrackObj
}

unsafe extern "win64" fn track_qi(
    this: *mut DmTrackObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IDirectMusicTrack || iid == IID_IDirectMusicTrack8 {
        track_add_ref(this);
        ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IPersist || iid == IID_IPersistStream {
        track_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_persist as *mut *const usize as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn track_add_ref(this: *mut DmTrackObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn track_release(this: *mut DmTrackObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn track_ps_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    track_qi(track_from_persist(this), riid, ppv)
}

unsafe extern "win64" fn track_ps_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    track_add_ref(track_from_persist(this))
}

unsafe extern "win64" fn track_ps_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    track_release(track_from_persist(this))
}

unsafe extern "win64" fn track_ps_get_class_id(this: *mut c_void, p_clsid: *mut Guid) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_clsid.is_null() {
        return E_POINTER;
    }
    let obj = track_from_persist(this);
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    write_guid(p_clsid, st.clsid);
    S_OK
}

unsafe extern "win64" fn track_ps_is_dirty(this: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let obj = track_from_persist(this);
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.meta.dirty { S_OK } else { S_FALSE }
}

// Wine 12.0-rc2 dlls/dmime/tempotrack.c and include/dmusicf.h.
// Copyright (C) 2003-2004 Rok Mandeljc, 2004 Raphael Junqueira (LGPL-2.1-or-later).
// Keep the serialized "tetr" chunk as the single source for both parameter
// lookup and IPersistStream. Win64 DMUS_IO_TEMPO_ITEM is padded before f64.
const _: () = assert!(std::mem::size_of::<DmusTempoParam>() == 16);

fn tempo_time(item: &[u8; 16]) -> i32 {
    i32::from_le_bytes(item[..4].try_into().unwrap())
}

fn tempo_value(item: &[u8; 16]) -> f64 {
    f64::from_le_bytes(item[8..16].try_into().unwrap())
}

fn validate_tempo_chunk(data: &[u8]) -> Result<(), HRESULT> {
    if data.len() < 12 { return Err(E_FAIL); }
    if &data[..4] != b"tetr" || data[8..12] != 16u32.to_le_bytes() {
        return Err(DMUS_E_UNSUPPORTED_STREAM);
    }
    let size = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
    let (items, remainder) = data[12..].as_chunks::<16>();
    if size != data.len() - 8 || !remainder.is_empty() { return Err(E_FAIL); }
    if !items.is_sorted_by_key(tempo_time)
        || items.iter().any(|item| !(1.0..=1000.0).contains(&tempo_value(item)))
    {
        return Err(DMUS_E_OUT_OF_RANGE);
    }
    Ok(())
}

fn set_tempo_at(data: &mut Vec<u8>, time: i32, tempo: f64) -> Result<(), HRESULT> {
    if !(1.0..=1000.0).contains(&tempo) { return Err(DMUS_E_OUT_OF_RANGE); }
    if data.is_empty() {
        data.extend_from_slice(b"tetr");
        data.extend_from_slice(&4u32.to_le_bytes());
        data.extend_from_slice(&16u32.to_le_bytes());
    }
    let (items, _) = data[12..].as_chunks::<16>();
    let index = items.partition_point(|item| tempo_time(item) <= time);
    let mut entry = [0u8; 16];
    entry[..4].copy_from_slice(&time.to_le_bytes());
    entry[8..].copy_from_slice(&tempo.to_le_bytes());
    let end = 12 + index * 16;
    if index != 0 && tempo_time(&items[index - 1]) == time {
        data[end - 16..end].copy_from_slice(&entry);
    } else {
        let size = u32::try_from(data.len() + 8).map_err(|_| E_OUTOFMEMORY)?;
        data.try_reserve(16).map_err(|_| E_OUTOFMEMORY)?;
        data.splice(end..end, entry);
        data[4..8].copy_from_slice(&size.to_le_bytes());
    }
    Ok(())
}

unsafe extern "win64" fn track_ps_load(this: *mut c_void, p_stm: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_stm.is_null() {
        return E_POINTER;
    }
    let data = match read_istream_all(p_stm) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    let obj = track_from_persist(this);
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.clsid == CLSID_DirectMusicTempoTrack {
        if let Err(hr) = validate_tempo_chunk(&data) { return hr; }
    }
    st.meta.apply_loaded_bytes(data);
    S_OK
}

unsafe extern "win64" fn track_ps_save(
    this: *mut c_void,
    p_stm: *mut c_void,
    f_clear_dirty: i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_stm.is_null() {
        return E_POINTER;
    }
    let obj = track_from_persist(this);
    let bytes = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).meta.raw_data.clone();
    let hr = write_istream_all(p_stm, &bytes);
    if hr >= 0 && f_clear_dirty != 0 {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        // A guest IStream::Write callback can edit the track during Save.
        if st.meta.raw_data == bytes {
            st.meta.dirty = false;
        }
    }
    hr
}

unsafe extern "win64" fn track_ps_get_size_max(this: *mut c_void, pcb_size: *mut u64) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pcb_size.is_null() {
        return E_POINTER;
    }
    let obj = track_from_persist(this);
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    ptr::write_unaligned(pcb_size, st.meta.raw_data.len() as u64);
    S_OK
}

unsafe extern "win64" fn track_init(this: *mut DmTrackObj, _p_segment: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn track_init_play(
    this: *mut DmTrackObj,
    _p_seg_state: *mut c_void,
    _p_perf: *mut c_void,
    pp_state_data: *mut *mut c_void,
    _dw_virtual_track_id: u32,
    _dw_flags: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !pp_state_data.is_null() {
        let token = Box::into_raw(Box::new(0u64)) as *mut c_void;
        ptr::write_unaligned(pp_state_data, token);
    }
    S_OK
}

unsafe extern "win64" fn track_end_play(this: *mut DmTrackObj, p_state_data: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !p_state_data.is_null() {
        drop(Box::from_raw(p_state_data as *mut u64));
    }
    S_OK
}

unsafe extern "win64" fn track_play(
    this: *mut DmTrackObj,
    _p_state_data: *mut c_void,
    _mt_start: i32,
    _mt_end: i32,
    _mt_offset: i32,
    _dw_flags: u32,
    _p_perf: *mut c_void,
    _p_seg_st: *mut c_void,
    _dw_virtual_id: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    DMUS_S_END
}

unsafe extern "win64" fn track_play_ex(
    this: *mut DmTrackObj,
    _p_state_data: *mut c_void,
    _rt_start: i64,
    _rt_end: i64,
    _rt_offset: i64,
    _dw_flags: u32,
    _p_perf: *mut c_void,
    _p_seg_st: *mut c_void,
    _dw_virtual_id: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    DMUS_S_END
}

unsafe extern "win64" fn track_get_param(
    this: *mut DmTrackObj,
    rguid_type: *const Guid,
    mt_time: i32,
    pmt_next: *mut i32,
    p_param: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(g) = read_guid(rguid_type) else {
        return E_POINTER;
    };
    if p_param.is_null() {
        return E_POINTER;
    }
    if !pmt_next.is_null() {
        ptr::write_unaligned(pmt_next, 0);
    }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g == GUID_TempoParam && st.clsid == CLSID_DirectMusicTempoTrack {
        let Some(payload) = st.meta.raw_data.get(12..) else { return DMUS_E_NOT_FOUND; };
        let (items, _) = payload.as_chunks::<16>();
        let next = items.partition_point(|item| tempo_time(item) <= mt_time);
        // Before the first event the following tempo is returned with a
        // positive offset. Otherwise mtTime is relative to the last change.
        let Some(current) = items.get(next.saturating_sub(1)) else { return DMUS_E_NOT_FOUND; };
        let Some(offset) = tempo_time(current).checked_sub(mt_time) else { return DMUS_E_OUT_OF_RANGE; };
        let next_time = match items.get(next) {
            Some(item) => match tempo_time(item).checked_sub(mt_time) {
                Some(time) => time,
                None => return DMUS_E_OUT_OF_RANGE,
            },
            None => 0,
        };
        let out = p_param.cast::<DmusTempoParam>();
        ptr::addr_of_mut!((*out).mt_time).write_unaligned(offset);
        ptr::addr_of_mut!((*out).dbl_tempo).write_unaligned(tempo_value(current));
        if !pmt_next.is_null() { pmt_next.write_unaligned(next_time); }
        return S_OK;
    }
    if g == GUID_TimeSignature && st.clsid == CLSID_DirectMusicTimeSigTrack {
        let mut ts = st.time_sig;
        ts.mt_time = mt_time;
        ptr::copy_nonoverlapping(
            &ts as *const DmusTimeSignature as *const u8,
            p_param as *mut u8,
            std::mem::size_of::<DmusTimeSignature>(),
        );
        return S_OK;
    }
    if let Some((_, bytes)) = st.raw_params.iter().find(|(k, _)| *k == g) {
        ptr::copy_nonoverlapping(bytes.as_ptr(), p_param as *mut u8, bytes.len());
        return S_OK;
    }
    DMUS_E_GET_UNSUPPORTED
}

unsafe extern "win64" fn track_set_param(
    this: *mut DmTrackObj,
    rguid_type: *const Guid,
    mt_time: i32,
    p_param: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(g) = read_guid(rguid_type) else {
        return E_POINTER;
    };
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g == GUID_Download || g == GUID_DownloadToAudioPath {
        st.downloaded = true;
        return S_OK;
    }
    if g == GUID_Unload || g == GUID_UnloadFromAudioPath || g == GUID_Clear_All_Bands {
        st.downloaded = false;
        return S_OK;
    }
    if g == GUID_EnableTempo || g == GUID_EnableTimeSig || g == GUID_StandardMIDIFile {
        return S_OK;
    }
    if g == GUID_TempoParam && st.clsid == CLSID_DirectMusicTempoTrack {
        if p_param.is_null() { return E_POINTER; }
        let tempo = ptr::addr_of!((*p_param.cast::<DmusTempoParam>()).dbl_tempo).read_unaligned();
        if let Err(hr) = set_tempo_at(&mut st.meta.raw_data, mt_time, tempo) { return hr; }
        st.meta.dirty = true;
        return S_OK;
    }
    if g == GUID_TimeSignature && !p_param.is_null() {
        let mut ts = DmusTimeSignature::default();
        ptr::copy_nonoverlapping(
            p_param as *const u8,
            &mut ts as *mut DmusTimeSignature as *mut u8,
            std::mem::size_of::<DmusTimeSignature>(),
        );
        st.time_sig = ts;
        return S_OK;
    }
    DMUS_E_SET_UNSUPPORTED
}

unsafe extern "win64" fn track_is_param_supported(
    this: *mut DmTrackObj,
    rguid_type: *const Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(g) = read_guid(rguid_type) else {
        return E_POINTER;
    };
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let supported = match st.clsid {
        c if c == CLSID_DirectMusicTempoTrack => g == GUID_TempoParam || g == GUID_EnableTempo,
        c if c == CLSID_DirectMusicTimeSigTrack => g == GUID_TimeSignature || g == GUID_EnableTimeSig,
        c if c == CLSID_DirectMusicBandTrack => {
            g == GUID_BandParam
                || g == GUID_Download
                || g == GUID_Unload
                || g == GUID_DownloadToAudioPath
                || g == GUID_UnloadFromAudioPath
                || g == GUID_Clear_All_Bands
                || g == GUID_StandardMIDIFile
        }
        c if c == CLSID_DirectMusicWaveTrack => {
            g == GUID_Download
                || g == GUID_Unload
                || g == GUID_DownloadToAudioPath
                || g == GUID_UnloadFromAudioPath
        }
        c if c == CLSID_DirectMusicChordTrack => g == GUID_ChordParam,
        c if c == CLSID_DirectMusicCommandTrack => g == GUID_CommandParam,
        c if c == CLSID_DirectMusicStyleTrack => g == GUID_IDirectMusicStyle,
        _ => g == GUID_Download || g == GUID_Unload,
    };
    if supported { S_OK } else { DMUS_E_TYPE_UNSUPPORTED }
}

unsafe extern "win64" fn track_add_notification_type(
    this: *mut DmTrackObj,
    rguid: *const Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(g) = read_guid(rguid) else {
        return E_POINTER;
    };
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.notifications.contains(&g) {
        st.notifications.push(g);
    }
    S_OK
}

unsafe extern "win64" fn track_remove_notification_type(
    this: *mut DmTrackObj,
    rguid: *const Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(g) = read_guid(rguid) else {
        return E_POINTER;
    };
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.notifications.retain(|x| *x != g);
    S_OK
}

unsafe extern "win64" fn track_clone(
    this: *mut DmTrackObj,
    _mt_start: i32,
    _mt_end: i32,
    pp_track: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pp_track.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_track);
    let (clsid, tempo, time_sig, raw_data, notifications) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (
            st.clsid,
            st.tempo_bpm,
            st.time_sig,
            st.meta.raw_data.clone(),
            st.notifications.clone(),
        )
    };
    let cloned = create_dmus_track(clsid);
    {
        let mut dst = (*cloned).state.lock().unwrap_or_else(|e| e.into_inner());
        dst.tempo_bpm = tempo;
        dst.time_sig = time_sig;
        dst.meta.raw_data = raw_data;
        dst.notifications = notifications;
    }
    ptr::write_unaligned(pp_track, cloned as *mut c_void);
    S_OK
}

unsafe extern "win64" fn track_get_param_ex(
    this: *mut DmTrackObj,
    rguid_type: *const Guid,
    rt_time: i64,
    prt_next: *mut i64,
    p_param: *mut c_void,
    _p_state_data: *mut c_void,
    _dw_flags: u32,
) -> HRESULT {
    let mut next_mt = 0i32;
    let hr = track_get_param(this, rguid_type, rt_time as i32, &mut next_mt, p_param);
    if !prt_next.is_null() {
        ptr::write_unaligned(prt_next, next_mt as i64);
    }
    hr
}

unsafe extern "win64" fn track_set_param_ex(
    this: *mut DmTrackObj,
    rguid_type: *const Guid,
    rt_time: i64,
    p_param: *mut c_void,
    _p_state_data: *mut c_void,
    _dw_flags: u32,
) -> HRESULT {
    track_set_param(this, rguid_type, rt_time as i32, p_param)
}

unsafe extern "win64" fn track_compose(
    this: *mut DmTrackObj,
    _p_context: *mut c_void,
    _dw_track_group: u32,
    pp_result_track: *mut *mut c_void,
) -> HRESULT {
    track_clone(this, 0, 0, pp_result_track)
}

unsafe extern "win64" fn track_join(
    this: *mut DmTrackObj,
    _p_new_track: *mut c_void,
    _mt_join: i32,
    _p_context: *mut c_void,
    _dw_track_group: u32,
    pp_result_track: *mut *mut c_void,
) -> HRESULT {
    track_clone(this, 0, 0, pp_result_track)
}

// ---------------------------------------------------------------------------
// Generic DirectMusic Object (IDirectMusicObject + IPersistStream)
// Used for Song, Template, Section, ScriptSourceCodeLoader, etc.
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct DmSimpleObj {
    pub vtbl_dmobj: *const usize,
    pub vtbl_persist: *const usize,
    pub refs: AtomicU32,
    pub meta: Mutex<DmObjMeta>,
}

static SIMPLE_DMOBJ_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
static SIMPLE_PERSIST_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

fn simple_dmobj_vtbl() -> *const usize {
    SIMPLE_DMOBJ_VTBL
        .get_or_init(|| {
            register_vtable([
                simple_qi as *const () as usize,
                simple_add_ref as *const () as usize,
                simple_release as *const () as usize,
                simple_get_desc as *const () as usize,
                simple_set_desc as *const () as usize,
                simple_parse_desc as *const () as usize,
            ])
        })
        .as_ptr()
}

fn simple_persist_vtbl() -> *const usize {
    SIMPLE_PERSIST_VTBL
        .get_or_init(|| {
            register_vtable([
                simple_ps_qi as *const () as usize,
                simple_ps_add_ref as *const () as usize,
                simple_ps_release as *const () as usize,
                simple_ps_get_class_id as *const () as usize,
                simple_ps_is_dirty as *const () as usize,
                simple_ps_load as *const () as usize,
                simple_ps_save as *const () as usize,
                simple_ps_get_size_max as *const () as usize,
            ])
        })
        .as_ptr()
}

pub unsafe fn create_simple_dmobj_qi(
    clsid: Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let obj = Box::into_raw(Box::new(DmSimpleObj {
        vtbl_dmobj: simple_dmobj_vtbl(),
        vtbl_persist: simple_persist_vtbl(),
        refs: AtomicU32::new(1),
        meta: Mutex::new(DmObjMeta::new(clsid)),
    }));
    let hr = simple_qi(obj, riid, ppv);
    simple_release(obj);
    hr
}

unsafe fn simple_from_persist(p: *mut c_void) -> *mut DmSimpleObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmSimpleObj, vtbl_persist)) as *mut DmSimpleObj
}

unsafe extern "win64" fn simple_qi(
    this: *mut DmSimpleObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IDirectMusicObject {
        simple_add_ref(this);
        ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IPersist || iid == IID_IPersistStream {
        simple_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_persist as *mut *const usize as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn simple_add_ref(this: *mut DmSimpleObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn simple_release(this: *mut DmSimpleObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn simple_get_desc(
    this: *mut DmSimpleObj,
    p_desc: *mut DmusObjectDesc,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = (*this).meta.lock().unwrap_or_else(|e| e.into_inner());
    st.get_descriptor(p_desc)
}

unsafe extern "win64" fn simple_set_desc(
    this: *mut DmSimpleObj,
    p_desc: *const DmusObjectDesc,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).meta.lock().unwrap_or_else(|e| e.into_inner());
    st.set_descriptor(p_desc)
}

unsafe extern "win64" fn simple_parse_desc(
    this: *mut DmSimpleObj,
    p_stm: *mut c_void,
    p_desc: *mut DmusObjectDesc,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let clsid = {
        let st = (*this).meta.lock().unwrap_or_else(|e| e.into_inner());
        st.clsid
    };
    DmObjMeta::parse_descriptor(clsid, p_stm, p_desc)
}

unsafe extern "win64" fn simple_ps_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    simple_qi(simple_from_persist(this), riid, ppv)
}

unsafe extern "win64" fn simple_ps_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    simple_add_ref(simple_from_persist(this))
}

unsafe extern "win64" fn simple_ps_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    simple_release(simple_from_persist(this))
}

unsafe extern "win64" fn simple_ps_get_class_id(this: *mut c_void, p_clsid: *mut Guid) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_clsid.is_null() {
        return E_POINTER;
    }
    let obj = simple_from_persist(this);
    let st = (*obj).meta.lock().unwrap_or_else(|e| e.into_inner());
    write_guid(p_clsid, st.clsid);
    S_OK
}

unsafe extern "win64" fn simple_ps_is_dirty(this: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let obj = simple_from_persist(this);
    let st = (*obj).meta.lock().unwrap_or_else(|e| e.into_inner());
    if st.dirty { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn simple_ps_load(this: *mut c_void, p_stm: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let data = match read_istream_all(p_stm) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    let obj = simple_from_persist(this);
    let mut st = (*obj).meta.lock().unwrap_or_else(|e| e.into_inner());
    st.apply_loaded_bytes(data);
    S_OK
}

unsafe extern "win64" fn simple_ps_save(
    this: *mut c_void,
    p_stm: *mut c_void,
    f_clear_dirty: i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let obj = simple_from_persist(this);
    let bytes = {
        let mut st = (*obj).meta.lock().unwrap_or_else(|e| e.into_inner());
        if f_clear_dirty != 0 {
            st.dirty = false;
        }
        st.raw_data.clone()
    };
    write_istream_all(p_stm, &bytes)
}

unsafe extern "win64" fn simple_ps_get_size_max(this: *mut c_void, pcb_size: *mut u64) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pcb_size.is_null() {
        return E_POINTER;
    }
    let obj = simple_from_persist(this);
    let st = (*obj).meta.lock().unwrap_or_else(|e| e.into_inner());
    ptr::write_unaligned(pcb_size, st.raw_data.len() as u64);
    S_OK
}

// ---------------------------------------------------------------------------
// Generic IClassFactory for DirectMusic DLLs
// ---------------------------------------------------------------------------

pub type CreateInstanceFn = unsafe fn(clsid: Guid, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT;

struct DmClassFactory {
    clsid: Guid,
    create_fn: CreateInstanceFn,
}

static DM_CF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

fn dm_cf_vtbl() -> *const usize {
    register_vtable_once(&DM_CF_VTBL, || {
        [
            dm_cf_qi as *const () as usize,
            com_add_ref::<DmClassFactory> as *const () as usize,
            com_release::<DmClassFactory> as *const () as usize,
            dm_cf_create_instance as *const () as usize,
            dm_cf_lock_server as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn dm_cf_qi(
    this: *mut ComObj<DmClassFactory>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn dm_cf_create_instance(
    this: *mut ComObj<DmClassFactory>,
    p_unk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !p_unk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let inner = &(*this).inner;
    (inner.create_fn)(inner.clsid, riid, ppv)
}

unsafe extern "win64" fn dm_cf_lock_server(
    this: *mut ComObj<DmClassFactory>,
    _f_lock: i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

pub unsafe fn dmus_get_class_object(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
    supported: &[Guid],
    create_fn: CreateInstanceFn,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    if !supported.contains(&clsid) {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let cf = ComObj::new(dm_cf_vtbl(), DmClassFactory { clsid, create_fn });
    let hr = dm_cf_qi(cf, riid, ppv);
    com_release(cf);
    hr
}

/// Safe helper to AddRef/Release/QI raw COM pointers without holding any mutex.
pub unsafe fn safe_com_addref(ptr: *mut c_void) {
    if !ptr.is_null() {
        com_call_add_ref(ptr);
    }
}

pub unsafe fn safe_com_release(ptr: *mut c_void) {
    if !ptr.is_null() {
        com_call_release(ptr);
    }
}

pub unsafe fn safe_com_qi(ptr: *mut c_void, iid: Guid) -> Option<*mut c_void> {
    if ptr.is_null() {
        return None;
    }
    let mut out: *mut c_void = ptr::null_mut();
    let hr = com_call_qi(ptr, &iid, &mut out);
    if hr >= 0 && !out.is_null() {
        Some(out)
    } else {
        None
    }
}

/// Create an in-memory `IStream` wrapping `bytes` (for loading memory/file buffers into `IPersistStream`).
struct MemStreamInner {
    data: Vec<u8>,
    pos: usize,
}

static MEM_STREAM_VTBL: OnceLock<[usize; 14]> = OnceLock::new();

fn mem_stream_vtbl() -> *const usize {
    register_vtable_once(&MEM_STREAM_VTBL, || {
        [
            ms_qi as *const () as usize,
            com_add_ref::<Mutex<MemStreamInner>> as *const () as usize,
            com_release::<Mutex<MemStreamInner>> as *const () as usize,
            ms_read as *const () as usize,
            ms_write as *const () as usize,
            ms_seek as *const () as usize,
            ms_set_size as *const () as usize,
            ms_copy_to as *const () as usize,
            ms_commit as *const () as usize,
            ms_revert as *const () as usize,
            ms_lock_region as *const () as usize,
            ms_unlock_region as *const () as usize,
            ms_stat as *const () as usize,
            ms_clone as *const () as usize,
        ]
    })
}

pub fn create_memory_istream(data: Vec<u8>) -> *mut c_void {
    ComObj::new(mem_stream_vtbl(), Mutex::new(MemStreamInner { data, pos: 0 })) as *mut c_void
}

unsafe extern "win64" fn ms_qi(
    this: *mut ComObj<Mutex<MemStreamInner>>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[crate::com::IID_ISequentialStream, crate::com::IID_IStream],
    )
}

unsafe extern "win64" fn ms_read(
    this: *mut ComObj<Mutex<MemStreamInner>>,
    pv: *mut u8,
    cb: u32,
    pcb_read: *mut u32,
) -> HRESULT {
    if this.is_null() || pv.is_null() {
        return E_POINTER;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    let avail = st.data.len().saturating_sub(st.pos);
    let n = (cb as usize).min(avail);
    if n > 0 {
        ptr::copy_nonoverlapping(st.data[st.pos..].as_ptr(), pv, n);
        st.pos += n;
    }
    if !pcb_read.is_null() {
        ptr::write_unaligned(pcb_read, n as u32);
    }
    if n < cb as usize { S_FALSE } else { S_OK }
}

unsafe extern "win64" fn ms_write(
    this: *mut ComObj<Mutex<MemStreamInner>>,
    pv: *const u8,
    cb: u32,
    pcb_written: *mut u32,
) -> HRESULT {
    if this.is_null() || pv.is_null() {
        return E_POINTER;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    let n = cb as usize;
    let pos = st.pos;
    let Some(end) = pos.checked_add(n) else { return E_OUTOFMEMORY; };
    if n > 0 && end > st.data.len() {
        let extra = end - st.data.len();
        if end > MAX_STREAM_BYTES || st.data.try_reserve(extra).is_err() { return E_OUTOFMEMORY; }
        st.data.resize(end, 0);
    }
    if n > 0 {
        ptr::copy_nonoverlapping(pv, st.data[pos..].as_mut_ptr(), n);
        st.pos = end;
    }
    if !pcb_written.is_null() {
        ptr::write_unaligned(pcb_written, n as u32);
    }
    S_OK
}

unsafe extern "win64" fn ms_seek(
    this: *mut ComObj<Mutex<MemStreamInner>>,
    dlib_move: i64,
    dw_origin: u32,
    plib_new_pos: *mut u64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    let base: i64 = match dw_origin {
        0 => 0,
        1 => st.pos as i64,
        2 => st.data.len() as i64,
        _ => return E_INVALIDARG,
    };
    let next = base.saturating_add(dlib_move);
    if next < 0 {
        return E_INVALIDARG;
    }
    st.pos = next as usize;
    if !plib_new_pos.is_null() {
        ptr::write_unaligned(plib_new_pos, st.pos as u64);
    }
    S_OK
}

unsafe extern "win64" fn ms_set_size(
    this: *mut ComObj<Mutex<MemStreamInner>>,
    lib_new_size: u64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if lib_new_size > MAX_STREAM_BYTES as u64 { return E_OUTOFMEMORY; }
    let extra = (lib_new_size as usize).saturating_sub(st.data.len());
    if st.data.try_reserve(extra).is_err() { return E_OUTOFMEMORY; }
    st.data.resize(lib_new_size as usize, 0);
    S_OK
}

unsafe extern "win64" fn ms_copy_to(
    this: *mut ComObj<Mutex<MemStreamInner>>,
    pstm: *mut c_void,
    cb: u64,
    pcb_read: *mut u64,
    pcb_written: *mut u64,
) -> HRESULT {
    if this.is_null() || pstm.is_null() {
        return E_POINTER;
    }
    let slice = {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        let avail = st.data.len().saturating_sub(st.pos);
        let n = (cb as usize).min(avail);
        let v = st.data.get(st.pos..st.pos + n).unwrap_or_default().to_vec();
        st.pos += n;
        v
    };
    let hr = write_istream_all(pstm, &slice);
    if !pcb_read.is_null() {
        ptr::write_unaligned(pcb_read, slice.len() as u64);
    }
    if !pcb_written.is_null() {
        ptr::write_unaligned(pcb_written, if hr >= 0 { slice.len() as u64 } else { 0 });
    }
    hr
}

unsafe extern "win64" fn ms_commit(_this: *mut ComObj<Mutex<MemStreamInner>>, _flags: u32) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn ms_revert(_this: *mut ComObj<Mutex<MemStreamInner>>) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn ms_lock_region(
    _this: *mut ComObj<Mutex<MemStreamInner>>,
    _offset: u64,
    _cb: u64,
    _lock_type: u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn ms_unlock_region(
    _this: *mut ComObj<Mutex<MemStreamInner>>,
    _offset: u64,
    _cb: u64,
    _lock_type: u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn ms_stat(
    this: *mut ComObj<Mutex<MemStreamInner>>,
    pstatstg: *mut u8,
    _grf_flag: u32,
) -> HRESULT {
    if this.is_null() || pstatstg.is_null() {
        return E_POINTER;
    }
    // STATSTG is 80 bytes on Win64: pwcsName(8), type(4 @ 8), pad(4), cbSize(8 @ 16)...
    let len = {
        let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        st.data.len() as u64
    };
    ptr::write_bytes(pstatstg, 0, 80);
    ptr::write_unaligned(pstatstg.add(8) as *mut u32, 2); // STGTY_STREAM
    ptr::write_unaligned(pstatstg.add(16) as *mut u64, len);
    S_OK
}

unsafe extern "win64" fn ms_clone(
    this: *mut ComObj<Mutex<MemStreamInner>>,
    ppstm: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || ppstm.is_null() {
        return E_POINTER;
    }
    let (data, pos) = {
        let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        (st.data.clone(), st.pos)
    };
    let cloned = ComObj::new(mem_stream_vtbl(), Mutex::new(MemStreamInner { data, pos })) as *mut c_void;
    ptr::write_unaligned(ppstm, cloned);
    S_OK
}
