//! Smaller builtin DLLs, one file per DLL (`misc/<dll>.rs`).
//!
//! Each file defines its `extern "win64"` exports plus `EXTRA_EXPORTS`
//! (data / C++-mangled names) and `ORDINALS` (ordinal -> name).
//! DLLs without a file here (d3d12, dxgi, d3d11, ...) are unknown to the loader: their imports become trap thunks
//! and LoadLibrary of them fails with ERROR_MOD_NOT_FOUND.

use crate::{BuiltinDll, Export};

pub mod activeds;
pub mod adsldp;
pub mod adsldpc;
pub mod amd_ags_x64;
pub mod amd_fidelityfx_loader_dx12;
pub mod amsi;
pub mod amstream;
pub mod appxdeploymentclient;
pub mod authz;
pub mod avicap32;
pub mod avifil32;
pub mod avrt;
pub mod bcp47langs;
pub mod bcrypt;
pub mod bink2w64;
pub mod bluetoothapis;
pub mod cabinet;
pub mod capabilityaccessmanagerclient;
pub(crate) mod clr;
pub mod cohtml_icuuc;
pub mod cohtml_windowsdesktop;
pub mod colorcnv;
pub mod combase;
pub mod comdlg32;
pub mod concrt140;
pub mod coreclr;
pub mod coremessaging;
pub mod credui;
pub mod crypt32;
pub mod cryptbase;
pub mod cryptdlg;
pub mod cryptext;
pub mod cryptnet;
pub mod cryptowinrt;
pub mod cryptsp;
pub mod cryptui;
pub mod cryptxml;
pub mod d2d1;
pub mod d3d10;
pub mod d3d10_1;
pub mod d3d10core;
pub mod d3d12core;
pub mod d3d8;
pub mod d3d9;
pub mod d3dcompiler_47;
pub mod d3drm;
pub mod d3dx10_43;
pub mod d3dx11_43;
pub mod d3dx9_43;
pub mod d3dxof;
pub mod dataexchange;
pub mod dbghelp;
pub mod dcomp;
pub mod ddraw;
pub mod ddrawex;
pub mod devenum;
pub mod dhcpcsvc;
pub mod dinput;
pub mod dinput8;
pub mod directmanipulation;
pub mod directml;
pub mod dmband;
pub mod dmcompos;
pub mod dmime;
pub mod dmloader;
pub mod dmscript;
pub mod dmstyle;
pub mod dmsynth;
pub mod dmusic;
pub mod dnsapi;
pub mod dpapi;
pub mod dplayx;
pub mod dpnet;
pub mod dpnhpast;
pub mod dpnhupnp;
pub mod dpvoice;
pub mod dpwsockx;
pub mod dsdmo;
pub mod dsound;
pub mod dsquery;
pub mod dsrole;
pub mod dssenh;
pub mod dstorage;
pub mod dsuiext;
pub mod dswave;
pub mod dwmapi;
pub mod dwrite;
pub mod dxcore;
pub mod dxdiagn;
pub mod dxva2;
pub mod esent;
pub mod evr;
pub mod faultrep;
pub mod fmod;
pub mod gameinput;
pub mod gameux;
pub mod gamingtcui;
pub mod gdi32;
pub mod gdiplus;
pub mod geolocation;
pub mod glu32;
pub mod graphicscapture;
pub mod hid;
pub mod hostfxr;
pub mod hrtfapo;
pub mod hvsimanagementapi;
pub mod iccvid;
pub mod icu;
pub mod imagehlp;
pub mod imm32;
pub mod initpki;
pub mod iphlpapi;
pub mod ir50_32;
pub mod iyuv_32;
pub mod kerberos;
pub mod ksuser;
pub mod ktmw32;
pub mod libcurl;
pub mod libprotobuf;
pub mod libxess;
pub mod libxess_dx11;
pub mod lz4;
pub mod mciavi32;
pub mod mcicda;
pub mod mciqtz32;
pub mod mciseq;
pub mod mciwave;
pub(crate) mod mediadecoders;
pub mod mediadecoders_windowsdesktop;
pub mod mf;
pub mod mfasfsrcsnk;
pub mod mfc140u;
pub mod mferror;
pub mod mfmediaengine;
pub mod mfmp4srcsnk;
pub mod mfplat;
pub mod mfplay;
pub mod mfsrcsnk;
pub mod midimap;
pub mod mmdevapi;
pub mod mono_2_0_bdwgc;
pub mod mp3dmod;
pub mod mpr;
pub mod mprapi;
pub mod msacm32;
pub mod msado15;
pub mod msasn1;
pub mod msauddecmft;
pub mod mscms;
pub mod mscoree;
pub mod msctf;
pub mod msdaps;
pub mod msdasql;
pub mod msdmo;
pub mod msi;
pub mod msimg32;
pub mod msisip;
pub mod msmpeg2vdec;
pub mod msrle32;
pub mod mssign32;
pub mod mssip32;
pub mod msv1_0;
pub mod msvcp140;
pub mod msvcp140_1;
pub mod msvcp140_2;
pub mod msvcp140_atomic_wait;
pub mod msvcp140_codecvt_ids;
pub mod msvfw32;
pub mod msvidc32;
pub mod ncrypt;
pub mod netapi32;
pub mod ninput;
pub mod normaliz;
pub mod nrd;
pub mod nri;
pub mod nsi;
pub mod ntdsapi;
pub mod nvapi64;
pub mod nvcloth_x64;
pub mod nvcuda;
pub mod nvngx_dlss;
pub mod odbc32;
pub mod odbcbcp;
pub mod odbccp32;
pub mod ole32;
pub mod oleacc;
pub mod oleaut32;
pub mod openal32;
pub mod opencl;
pub mod opengl32;
pub mod pdh;
pub mod physx3_x64;
pub mod physx3common_x64;
pub mod physx3cooking_x64;
pub mod physxcommon_64;
pub mod physxfoundation_64;
pub mod powrprof;
pub mod profapi;
pub mod propsys;
pub mod pxfoundation_x64;
pub mod qasf;
pub mod qcap;
pub mod qdvd;
pub mod qedit;
pub mod quartz;
pub mod resampledmo;
pub mod rpcrt4;
pub mod rsaenh;
pub mod rstrtmgr;
pub mod rtworkq;
pub mod samlib;
pub mod sapi;
pub mod schannel;
pub mod secur32;
pub mod setupapi;
pub mod shell32;
pub mod slc;
pub mod srvsvc;
pub mod steam_api64;
pub mod tbbmalloc;
pub mod uiautomationcore;
pub mod urlmon;
pub mod usp10;
pub mod uxtheme;
pub mod v8_zlib;
pub mod vcomp140;
pub mod vcruntime140;
pub mod vcruntime140_1;
pub mod version;
pub mod vidreszr;
pub mod vulkan_1;
pub mod wer;
pub mod wevtapi;
pub mod windows_devices_bluetooth;
pub mod windows_devices_enumeration;
pub mod windows_devices_radios;
pub mod windows_devices_usb;
pub mod windows_media;
pub mod windows_media_devices;
pub mod windows_media_mediacontrol;
pub mod windows_media_playback_backgroundmediaplayer;
pub mod windows_media_playback_mediaplayer;
pub mod windows_media_speech;
pub mod windows_networking;
pub mod windows_networking_connectivity;
pub mod windows_networking_hostname;
pub mod windows_security_authentication_onlineid;
pub mod windows_security_credentials_ui_userconsentverifier;
pub mod windows_web;
pub mod windowscodecs;
pub mod winhttp;
pub mod winmm;
pub mod winsqlite3;
pub mod wintrust;
pub mod wintypes;
pub mod wlanapi;
pub mod wldap32;
pub mod wldp;
pub mod wmadmod;
pub mod wmasf;
pub mod wmvcore;
pub mod wmvdecod;
pub mod wpc;
pub mod wpnapps;
pub mod ws2_32;
pub mod wtsapi32;
pub mod x3daudio1_7;
pub mod xactengine3_7;
pub mod xapofx1_5;
pub mod xaudio2_9redist;
pub mod xinput1_4;
pub mod xmllite;
pub mod zlib1;
pub mod zstd;

type Entry = (&'static str, &'static [Export], &'static [Export], &'static [(u16, &'static str)]);

static LIST: &[Entry] = include!(concat!(env!("OUT_DIR"), "/misc_dlls.rs"));

pub fn dlls() -> Vec<BuiltinDll> {
    LIST.iter()
        .map(|(name, ex, extra, ords)| {
            let mut v: Vec<Export> = ex.to_vec();
            v.extend_from_slice(extra);
            BuiltinDll { name, exports: Box::leak(v.into_boxed_slice()), ordinals: ords }
        })
        .collect()
}

/// Random (version 4) GUID bytes.
pub fn new_guid() -> [u8; 16] {
    let mut g = [0u8; 16];
    unsafe { libc::arc4random_buf(g.as_mut_ptr() as *mut libc::c_void, 16) };
    // Data3 high nibble = 4 (little-endian u16 at bytes 6..8), variant 10xx.
    g[7] = (g[7] & 0x0F) | 0x40;
    g[8] = (g[8] & 0x3F) | 0x80;
    g
}

/// `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}` from a GUID in memory.
pub unsafe fn guid_string(p: *const u8) -> String {
    let b = std::slice::from_raw_parts(p, 16);
    let d1 = u32::from_le_bytes(b[0..4].try_into().unwrap());
    let d2 = u16::from_le_bytes(b[4..6].try_into().unwrap());
    let d3 = u16::from_le_bytes(b[6..8].try_into().unwrap());
    format!(
        "{{{d1:08X}-{d2:04X}-{d3:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}
