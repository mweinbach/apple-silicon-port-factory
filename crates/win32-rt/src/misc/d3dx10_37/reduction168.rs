//! Guest-local `d3dx10_37.dll`..`d3dx10_39.dll` parallel 2D texture reduction
//! export replacing the 3 Wine 12 stub rows in `db/wine12_exports.tsv`:
//! - `D3DX10CreateReduction` (shared across `d3dx10_37.dll`, `d3dx10_38.dll`,
//!   and `d3dx10_39.dll`; removed starting in `d3dx10_40.dll`).
//!
//! # Static factual ABI & COM evidence
//! Verified via read-only PE header/export/table inspection, matched MSDL PDB
//! `S_PUB32` symbol resolution, DXBC shader chunk decoding, and
//! `llvm-objdump -d --x86-asm-syntax=intel` disassembly against all three
//! official retail Microsoft x64 DirectX SDK redistributable binaries extracted
//! from `directx_Jun2010_redist.exe` (never executed):
//! - `d3dx10_37.dll` (Mar 2008, key `475E061583000`, `ImageBase 0x400000`,
//!   SHA-256 `3bb17715d9de0878f65a3a006b8614532a6133f56e12ef5fa392a63337c0c275`,
//!   matching MSDL `d3dx10_37.pdb` key `3FF48DEB6E7043D3B06EC9502BFAE07C1`,
//!   SHA-256 `816f61d4900f30e92cb5aed9d0ed7e6debf53f0ab1bbf0348e615a44a3e86e5c`):
//!   ord `#1` RVA `0x19e38` (`D3DX10CreateReduction`),
//!   `IID_ID3DX10Reduction` at RVA `0x00af30`, `??_7CD3DX10Reduction@@6B@` at
//!   RVA `0x009c10`.
//! - `d3dx10_38.dll` (Jun 2008, key `48337FD785000`, `ImageBase 0x400000`,
//!   SHA-256 `1274a3902a0a8ce9309d2b636eec3d42048ac90a68a0add0e372027b3f000104`,
//!   matching MSDL `d3dx10_38.pdb` key `F1D7C5D44F0B47E7861E79BFBA98A6761`,
//!   SHA-256 `0a3fcc597f10599bd8e8e9d96f0fe3d37a17cf3dff7239823ed4be3f43874963`):
//!   ord `#1` RVA `0x1eb1c` (`D3DX10CreateReduction`),
//!   `IID_ID3DX10Reduction` at RVA `0x0043b8`, `??_7CD3DX10Reduction@@6B@` at
//!   RVA `0x0043c8`.
//! - `d3dx10_39.dll` (Aug 2008, key `486AEDA885000`, `ImageBase 0x400000`,
//!   SHA-256 `1ec45bdb37e9f8bf7b6684deff6799b06d4bc2e2ef72b5f278d6c4b3a7597b13`,
//!   matching MSDL `d3dx10_39.pdb` key `C4EEC7151A894286959101DB4428F00C1`,
//!   SHA-256 `0282c4b70726401774b3eba1c409ec6649dcf4a213589a5e9c361e670f806f1a`):
//!   ord `#1` RVA `0x1eb1c`, bit-for-bit identical `CD3DX10Reduction` code and
//!   tables to `d3dx10_38.dll`.
//!
//! # Verified Win64 contracts
//! - Export signature (`?D3DX10CreateReduction@@YAJPEAUID3D10Device@@PEAUD3DX10_REDUCTION_DESC@@PEAPEAUID3DX10Reduction@@@Z`):
//!   `HRESULT WINAPI D3DX10CreateReduction(ID3D10Device *pDevice, D3DX10_REDUCTION_DESC *pDesc, ID3DX10Reduction **ppReduction)`.
//! - Descriptor layout (`16` bytes on Win64):
//!   `struct D3DX10_REDUCTION_DESC { UINT Operation; DXGI_FORMAT Format; UINT Width; UINT Height; }`.
//!   - `Operation`: `0` = `SUM` (additive, identity `0.0f`), `1` = `MIN`
//!     (per-component minimum, identity `FLT_MAX = 0x7f7fffff`), `2` = `MAX`
//!     (per-component maximum, identity `FLT_MIN = 0x00800000`, verified in
//!     `CD3DX10Reduction::Initialize` at RVA `0x1a1ec` in SDK 37 and RVA
//!     `0x1edd1` in SDK 38/39).
//!   - `Format`: must have `FLOAT`, `SNORM`, or `UNORM` component
//!     interpretation (`CD3D10FormatHelper::GetFormatReturnTypes[0]`) and be
//!     2D shader-resource + render-target capable.
//! - Parameter error precedence:
//!   - Null/inaccessible `pDevice`, `pDesc`, or `ppReduction` returns
//!     `D3DERR_INVALIDCALL` (`0x8876086c`) without modifying `*ppReduction`.
//!   - Invalid `Operation > 2` or unsupported `Format` returns `E_INVALIDARG`
//!     (`0x80070057`) without modifying `*ppReduction`.
//! - `ID3DX10Reduction` (`IID = {98b9922b-627d-4014-a31a-72304464d12f}`),
//!   5-slot COM vtable:
//!   - `0`: `QueryInterface(REFIID, void **)` (`IID_IUnknown` and
//!     `IID_ID3DX10Reduction`; unknown IID writes `NULL` and returns
//!     `E_NOINTERFACE`).
//!   - `1`: `AddRef() -> ULONG`
//!   - `2`: `Release() -> ULONG`
//!   - `3`: `GetDesc(D3DX10_REDUCTION_DESC *pDesc) -> void` (null-safe).
//!   - `4`: `Apply(ID3D10ShaderResourceView *pSrc, ID3D10RenderTargetView *pDst) -> HRESULT`
//!     (rejects null `pSrc` or `pDst` with `D3DERR_INVALIDCALL`; reduces the
//!     `(Width x Height)` domain of `pSrc` into pixel `(0, 0)` of `pDst` on
//!     the bound `ID3D10Device`).
//!
//! # Documented limits
//! - Executes the verified per-component reduction over the caller's D3D10
//!   resources via standard `ID3D10Device` staging readback
//!   (`CreateTexture2D` + `CopySubresourceRegion` + `Map`/`Unmap`) and
//!   `UpdateSubresource` (or direct `Map` when staging-accessible), so it
//!   works identically on both Metal 4-backed `d3d10core` devices and
//!   caller-owned Win64 COM `ID3D10Device` implementations without requiring
//!   external HLSL compilers or unsupported Metal arbitrary sampler border
//!   colors (`FLT_MAX` / `FLT_MIN`).
//! - Bounded to resolved non-MSAA 2D textures within D3D10 limits
//!   (`1..=8192` per edge, `1..=512` array slices, `256 MiB` readback span).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::com::{guid, name_iid, register_vtable_once, Guid, IID_IUnknown};
use crate::d3d11::types::{cpu_access, map_type, usage};
use crate::misc::d3d10core::{
    D3D10_BOX, D3D10_MAPPED_TEXTURE2D, D3D10_RENDER_TARGET_VIEW_DESC,
    D3D10_SHADER_RESOURCE_VIEW_DESC, D3D10_TEXTURE2D_DESC, DXGI_SAMPLE_DESC,
};
use crate::misc::d3dx9_43::{checked_method, checked_range};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
use crate::{call_guest8, call_guest9};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{addr_of, addr_of_mut, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

type Object = *mut c_void;
type Hr<T> = Result<T, HRESULT>;

const D3DERR_INVALIDCALL: HRESULT = 0x8876_086Cu32 as i32;

/// `D3DX10_REDUCTION_SUM` (`0`): sum all texels in the `Width x Height` region.
pub const D3DX10_REDUCTION_SUM: u32 = 0;
/// `D3DX10_REDUCTION_MIN` (`1`): per-component minimum over the region.
pub const D3DX10_REDUCTION_MIN: u32 = 1;
/// `D3DX10_REDUCTION_MAX` (`2`): per-component maximum over the region.
pub const D3DX10_REDUCTION_MAX: u32 = 2;

/// Verified retail `IID_ID3DX10Reduction` (`d3dx10_37` RVA `0xaf30`,
/// `d3dx10_38`/`d3dx10_39` RVA `0x43b8`).
pub const IID_ID3DX10_REDUCTION: Guid = guid("98b9922b-627d-4014-a31a-72304464d12f");

// D3D10 resource / view dimension constants (strictly 2D / 2D-array; cube views
// are unverified and rejected).
const D3D10_RESOURCE_DIMENSION_TEXTURE2D: u32 = 3;
const D3D10_SRV_DIMENSION_TEXTURE2D: u32 = 4;
const D3D10_SRV_DIMENSION_TEXTURE2DARRAY: u32 = 5;
const D3D10_RTV_DIMENSION_TEXTURE2D: u32 = 4;
const D3D10_RTV_DIMENSION_TEXTURE2DARRAY: u32 = 5;
const D3D10_RESOURCE_MISC_TEXTURECUBE: u32 = 0x4;

// D3D10 interface vtable slots (verified against Wine 12 d3d10.idl & d3d10core.rs).
const SLOT_ADD_REF: usize = 1;
const SLOT_RELEASE: usize = 2;
const SLOT_VIEW_GET_RESOURCE: usize = 7;
const SLOT_VIEW_GET_DESC: usize = 8;
const SLOT_RES_GET_TYPE: usize = 7;
const SLOT_TEX2D_MAP: usize = 10;
const SLOT_TEX2D_UNMAP: usize = 11;
const SLOT_TEX2D_GET_DESC: usize = 12;
const SLOT_DEV_COPY_SUBRESOURCE_REGION: usize = 32;
const SLOT_DEV_UPDATE_SUBRESOURCE: usize = 34;
const SLOT_DEV_CREATE_TEXTURE2D: usize = 73;

// Bounded D3D10 resource and live-registry limits.
const MAX_TEXTURE_DIM: u32 = 8192;
const MAX_ARRAY_SLICES: u32 = 512;
const MAX_READBACK_BYTES: usize = 256 * 1024 * 1024;
const MAX_LIVE_REDUCTIONS: usize = 4096;

/// Retail `D3DX10_REDUCTION_DESC` (`16` bytes on Win64).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3dx10ReductionDesc {
    pub operation: u32,
    pub format: u32,
    pub width: u32,
    pub height: u32,
}

const _: () = assert!(size_of::<D3dx10ReductionDesc>() == 16);
const _: () = assert!(offset_of!(D3dx10ReductionDesc, operation) == 0);
const _: () = assert!(offset_of!(D3dx10ReductionDesc, format) == 4);
const _: () = assert!(offset_of!(D3dx10ReductionDesc, width) == 8);
const _: () = assert!(offset_of!(D3dx10ReductionDesc, height) == 12);

// ---------------------------------------------------------------------------
// Exact 24 renderable FLOAT / UNORM / SNORM DXGI format codecs
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TexelKind {
    F32,
    F16,
    R11G11B10Float,
    Unorm16,
    Snorm16,
    Unorm8,
    Snorm8,
    Bgra8Unorm,
    Bgrx8Unorm,
    R10G10B10A2Unorm,
    B5G6R5Unorm,
    B5G5R5A1Unorm,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TexelCodec {
    kind: TexelKind,
    components: u8,
    bpp: u8,
}

impl TexelCodec {
    /// Returns the codec for all 24 D3D10 2D shader-resource + render-target
    /// capable formats whose component 0 interpretation is `FLOAT`, `UNORM`, or
    /// `SNORM` in `CD3D10FormatHelper::GetFormatReturnTypes`.
    fn from_dxgi(format: u32) -> Option<Self> {
        let (kind, components, bpp) = match format {
            2 => (TexelKind::F32, 4, 16),             // R32G32B32A32_FLOAT
            10 => (TexelKind::F16, 4, 8),             // R16G16B16A16_FLOAT
            11 => (TexelKind::Unorm16, 4, 8),         // R16G16B16A16_UNORM
            13 => (TexelKind::Snorm16, 4, 8),         // R16G16B16A16_SNORM
            16 => (TexelKind::F32, 2, 8),             // R32G32_FLOAT
            24 => (TexelKind::R10G10B10A2Unorm, 4, 4), // R10G10B10A2_UNORM
            26 => (TexelKind::R11G11B10Float, 3, 4),  // R11G11B10_FLOAT
            28 => (TexelKind::Unorm8, 4, 4),          // R8G8B8A8_UNORM
            31 => (TexelKind::Snorm8, 4, 4),          // R8G8B8A8_SNORM
            34 => (TexelKind::F16, 2, 4),             // R16G16_FLOAT
            35 => (TexelKind::Unorm16, 2, 4),         // R16G16_UNORM
            37 => (TexelKind::Snorm16, 2, 4),         // R16G16_SNORM
            41 => (TexelKind::F32, 1, 4),             // R32_FLOAT
            49 => (TexelKind::Unorm8, 2, 2),          // R8G8_UNORM
            51 => (TexelKind::Snorm8, 2, 2),          // R8G8_SNORM
            54 => (TexelKind::F16, 1, 2),             // R16_FLOAT
            56 => (TexelKind::Unorm16, 1, 2),         // R16_UNORM
            58 => (TexelKind::Snorm16, 1, 2),         // R16_SNORM
            61 => (TexelKind::Unorm8, 1, 1),          // R8_UNORM
            63 => (TexelKind::Snorm8, 1, 1),          // R8_SNORM
            85 => (TexelKind::B5G6R5Unorm, 3, 2),     // B5G6R5_UNORM
            86 => (TexelKind::B5G5R5A1Unorm, 4, 2),   // B5G5R5A1_UNORM
            87 => (TexelKind::Bgra8Unorm, 4, 4),      // B8G8R8A8_UNORM
            88 => (TexelKind::Bgrx8Unorm, 3, 4),      // B8G8R8X8_UNORM
            _ => return None,
        };
        Some(Self {
            kind,
            components,
            bpp,
        })
    }

    fn bytes_per_pixel(self) -> usize {
        self.bpp as usize
    }

    fn components(self) -> usize {
        self.components as usize
    }

    fn unpack(self, raw: &[u8]) -> [f32; 4] {
        let mut out = [0.0f32, 0.0, 0.0, 1.0];
        let n = self.components as usize;
        match self.kind {
            TexelKind::F32 => {
                for (i, dst) in out.iter_mut().take(n).enumerate() {
                    let b = [raw[i * 4], raw[i * 4 + 1], raw[i * 4 + 2], raw[i * 4 + 3]];
                    *dst = f32::from_le_bytes(b);
                }
            }
            TexelKind::F16 => {
                for (i, dst) in out.iter_mut().take(n).enumerate() {
                    let bits = u16::from_le_bytes([raw[i * 2], raw[i * 2 + 1]]);
                    *dst = f16_to_f32(bits);
                }
            }
            TexelKind::R11G11B10Float => {
                let bits = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
                out[0] = ufloat_to_f32(bits & 0x7ff, 6);
                out[1] = ufloat_to_f32((bits >> 11) & 0x7ff, 6);
                out[2] = ufloat_to_f32((bits >> 22) & 0x3ff, 5);
            }
            TexelKind::Unorm16 => {
                for (i, dst) in out.iter_mut().take(n).enumerate() {
                    let v = u16::from_le_bytes([raw[i * 2], raw[i * 2 + 1]]) as u32;
                    *dst = v as f32 / 65535.0;
                }
            }
            TexelKind::Snorm16 => {
                for (i, dst) in out.iter_mut().take(n).enumerate() {
                    let v = i16::from_le_bytes([raw[i * 2], raw[i * 2 + 1]]);
                    *dst = (v as f32 / 32767.0).clamp(-1.0, 1.0);
                }
            }
            TexelKind::Unorm8 => {
                for (i, dst) in out.iter_mut().take(n).enumerate() {
                    *dst = raw[i] as f32 / 255.0;
                }
            }
            TexelKind::Snorm8 => {
                for (i, dst) in out.iter_mut().take(n).enumerate() {
                    *dst = ((raw[i] as i8) as f32 / 127.0).clamp(-1.0, 1.0);
                }
            }
            TexelKind::Bgra8Unorm => {
                out[0] = raw[2] as f32 / 255.0;
                out[1] = raw[1] as f32 / 255.0;
                out[2] = raw[0] as f32 / 255.0;
                out[3] = raw[3] as f32 / 255.0;
            }
            TexelKind::Bgrx8Unorm => {
                out[0] = raw[2] as f32 / 255.0;
                out[1] = raw[1] as f32 / 255.0;
                out[2] = raw[0] as f32 / 255.0;
            }
            TexelKind::R10G10B10A2Unorm => {
                let bits = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
                out[0] = (bits & 0x3ff) as f32 / 1023.0;
                out[1] = ((bits >> 10) & 0x3ff) as f32 / 1023.0;
                out[2] = ((bits >> 20) & 0x3ff) as f32 / 1023.0;
                out[3] = ((bits >> 30) & 0x3) as f32 / 3.0;
            }
            TexelKind::B5G6R5Unorm => {
                let bits = u16::from_le_bytes([raw[0], raw[1]]) as u32;
                out[0] = ((bits >> 11) & 0x1f) as f32 / 31.0;
                out[1] = ((bits >> 5) & 0x3f) as f32 / 63.0;
                out[2] = (bits & 0x1f) as f32 / 31.0;
            }
            TexelKind::B5G5R5A1Unorm => {
                let bits = u16::from_le_bytes([raw[0], raw[1]]) as u32;
                out[0] = ((bits >> 10) & 0x1f) as f32 / 31.0;
                out[1] = ((bits >> 5) & 0x1f) as f32 / 31.0;
                out[2] = (bits & 0x1f) as f32 / 31.0;
                out[3] = ((bits >> 15) & 0x1) as f32;
            }
        }
        out
    }

    /// Clamps / quantizes the reduced accumulator to the intermediate format
    /// range and resets inactive channels to D3D10 missing-component defaults.
    fn clamp_intermediate(self, mut rgba: [f32; 4]) -> [f32; 4] {
        let defaults = [0.0f32, 0.0, 0.0, 1.0];
        let active = self.components();
        for (i, slot) in rgba.iter_mut().enumerate() {
            if i >= active {
                *slot = defaults[i];
                continue;
            }
            match self.kind {
                TexelKind::F32 => {}
                TexelKind::F16 => *slot = f16_to_f32(f32_to_f16(*slot)),
                TexelKind::R11G11B10Float => {
                    let mbits = if i == 2 { 5 } else { 6 };
                    *slot = ufloat_to_f32(f32_to_ufloat(*slot, mbits), mbits);
                }
                TexelKind::Unorm16
                | TexelKind::Unorm8
                | TexelKind::Bgra8Unorm
                | TexelKind::Bgrx8Unorm
                | TexelKind::R10G10B10A2Unorm
                | TexelKind::B5G6R5Unorm
                | TexelKind::B5G5R5A1Unorm => {
                    *slot = if slot.is_nan() {
                        0.0
                    } else {
                        slot.clamp(0.0, 1.0)
                    };
                }
                TexelKind::Snorm16 | TexelKind::Snorm8 => {
                    *slot = if slot.is_nan() {
                        0.0
                    } else {
                        slot.clamp(-1.0, 1.0)
                    };
                }
            }
        }
        rgba
    }

    fn pack(self, rgba: [f32; 4], out: &mut [u8; 16]) -> usize {
        let n = self.components as usize;
        match self.kind {
            TexelKind::F32 => {
                for (i, &v) in rgba.iter().take(n).enumerate() {
                    out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
                }
            }
            TexelKind::F16 => {
                for (i, &v) in rgba.iter().take(n).enumerate() {
                    out[i * 2..i * 2 + 2].copy_from_slice(&f32_to_f16(v).to_le_bytes());
                }
            }
            TexelKind::R11G11B10Float => {
                let r = f32_to_ufloat(rgba[0], 6);
                let g = f32_to_ufloat(rgba[1], 6);
                let b = f32_to_ufloat(rgba[2], 5);
                let bits = r | (g << 11) | (b << 22);
                out[0..4].copy_from_slice(&bits.to_le_bytes());
            }
            TexelKind::Unorm16 => {
                for (i, &v) in rgba.iter().take(n).enumerate() {
                    let q = f32_to_unorm(v, 65535) as u16;
                    out[i * 2..i * 2 + 2].copy_from_slice(&q.to_le_bytes());
                }
            }
            TexelKind::Snorm16 => {
                for (i, &v) in rgba.iter().take(n).enumerate() {
                    let q = f32_to_snorm(v, 32767) as i16;
                    out[i * 2..i * 2 + 2].copy_from_slice(&q.to_le_bytes());
                }
            }
            TexelKind::Unorm8 => {
                for (i, &v) in rgba.iter().take(n).enumerate() {
                    out[i] = f32_to_unorm(v, 255) as u8;
                }
            }
            TexelKind::Snorm8 => {
                for (i, &v) in rgba.iter().take(n).enumerate() {
                    out[i] = (f32_to_snorm(v, 127) as i8) as u8;
                }
            }
            TexelKind::Bgra8Unorm => {
                out[0] = f32_to_unorm(rgba[2], 255) as u8;
                out[1] = f32_to_unorm(rgba[1], 255) as u8;
                out[2] = f32_to_unorm(rgba[0], 255) as u8;
                out[3] = f32_to_unorm(rgba[3], 255) as u8;
            }
            TexelKind::Bgrx8Unorm => {
                out[0] = f32_to_unorm(rgba[2], 255) as u8;
                out[1] = f32_to_unorm(rgba[1], 255) as u8;
                out[2] = f32_to_unorm(rgba[0], 255) as u8;
                out[3] = 0xff;
            }
            TexelKind::R10G10B10A2Unorm => {
                let r = f32_to_unorm(rgba[0], 1023);
                let g = f32_to_unorm(rgba[1], 1023);
                let b = f32_to_unorm(rgba[2], 1023);
                let a = f32_to_unorm(rgba[3], 3);
                let bits = r | (g << 10) | (b << 20) | (a << 30);
                out[0..4].copy_from_slice(&bits.to_le_bytes());
            }
            TexelKind::B5G6R5Unorm => {
                let b = f32_to_unorm(rgba[2], 31);
                let g = f32_to_unorm(rgba[1], 63);
                let r = f32_to_unorm(rgba[0], 31);
                let bits = (b | (g << 5) | (r << 11)) as u16;
                out[0..2].copy_from_slice(&bits.to_le_bytes());
            }
            TexelKind::B5G5R5A1Unorm => {
                let b = f32_to_unorm(rgba[2], 31);
                let g = f32_to_unorm(rgba[1], 31);
                let r = f32_to_unorm(rgba[0], 31);
                let a = f32_to_unorm(rgba[3], 1);
                let bits = (b | (g << 5) | (r << 10) | (a << 15)) as u16;
                out[0..2].copy_from_slice(&bits.to_le_bytes());
            }
        }
        self.bytes_per_pixel()
    }
}

fn f32_to_unorm(v: f32, max: u32) -> u32 {
    if v.is_nan() {
        0
    } else {
        (v.clamp(0.0, 1.0) * max as f32).round() as u32
    }
}

fn f32_to_snorm(v: f32, max: i32) -> i32 {
    if v.is_nan() {
        0
    } else {
        (v.clamp(-1.0, 1.0) * max as f32).round() as i32
    }
}

fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits as u32) & 0x8000) << 16;
    let exp = ((bits >> 10) & 0x1f) as u32;
    let mant = (bits & 0x03ff) as u32;
    if exp == 0 {
        if mant == 0 {
            return f32::from_bits(sign);
        }
        let mut m = mant;
        let mut e = 127 - 14;
        while (m & 0x0400) == 0 {
            m <<= 1;
            e -= 1;
        }
        return f32::from_bits(sign | (e << 23) | ((m & 0x03ff) << 13));
    }
    if exp == 31 {
        let frac = if mant != 0 { (mant << 13) | 0x0040_0000 } else { 0 };
        return f32::from_bits(sign | 0x7f80_0000 | frac);
    }
    f32::from_bits(sign | ((exp + 112) << 23) | (mant << 13))
}

fn f32_to_f16(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32 - 127;
    let mant = bits & 0x007f_ffff;
    if exp == 128 {
        if mant != 0 {
            return sign | 0x7e00 | ((mant >> 13) as u16).max(1);
        }
        return sign | 0x7c00;
    }
    if exp > 15 {
        return sign | 0x7c00;
    }
    if exp >= -14 {
        let mut h_exp = (exp + 15) as u32;
        let round_bit = 1u32 << 12;
        let sticky = mant & (round_bit - 1);
        let lsb = (mant >> 13) & 1;
        let mut h_mant = mant >> 13;
        if (mant & round_bit) != 0 && (sticky != 0 || lsb != 0) {
            h_mant += 1;
            if h_mant == 0x0400 {
                h_mant = 0;
                h_exp += 1;
                if h_exp >= 31 {
                    return sign | 0x7c00;
                }
            }
        }
        return sign | ((h_exp as u16) << 10) | (h_mant as u16);
    }
    if exp >= -24 {
        let shift = (-14 - exp + 13) as u32;
        let full = 0x0080_0000u32 | mant;
        let half_lsb = 1u32 << (shift - 1);
        let sticky = full & (half_lsb - 1);
        let lsb = (full >> shift) & 1;
        let mut h_mant = full >> shift;
        if (full & half_lsb) != 0 && (sticky != 0 || lsb != 0) {
            h_mant += 1;
        }
        return sign | (h_mant as u16);
    }
    sign
}

fn ufloat_to_f32(bits: u32, mbits: u32) -> f32 {
    let mmask = (1u32 << mbits) - 1;
    let exp = (bits >> mbits) & 0x1f;
    let mant = bits & mmask;
    let shift = 23 - mbits;
    if exp == 0 {
        if mant == 0 {
            return 0.0;
        }
        let mut m = mant;
        let mut e = 127 - 14;
        let top = 1u32 << mbits;
        while (m & top) == 0 {
            m <<= 1;
            e -= 1;
        }
        return f32::from_bits((e << 23) | ((m & mmask) << shift));
    }
    if exp == 31 {
        let frac = if mant != 0 { (mant << shift) | 0x0040_0000 } else { 0 };
        return f32::from_bits(0x7f80_0000 | frac);
    }
    f32::from_bits(((exp + 112) << 23) | (mant << shift))
}

fn f32_to_ufloat(v: f32, mbits: u32) -> u32 {
    let mmask = (1u32 << mbits) - 1;
    if v.is_nan() {
        return (31u32 << mbits) | (1u32 << (mbits - 1));
    }
    if v <= 0.0 {
        return 0;
    }
    let bits = v.to_bits();
    let exp = ((bits >> 23) & 0xff) as i32 - 127;
    let mant = bits & 0x007f_ffff;
    if exp > 15 {
        return 31u32 << mbits;
    }
    let shift = 23 - mbits;
    if exp >= -14 {
        let mut u_exp = (exp + 15) as u32;
        let round_bit = 1u32 << (shift - 1);
        let sticky = mant & (round_bit - 1);
        let lsb = (mant >> shift) & 1;
        let mut u_mant = mant >> shift;
        if (mant & round_bit) != 0 && (sticky != 0 || lsb != 0) {
            u_mant += 1;
            if u_mant > mmask {
                u_mant = 0;
                u_exp += 1;
                if u_exp >= 31 {
                    return 31u32 << mbits;
                }
            }
        }
        return (u_exp << mbits) | u_mant;
    }
    let min_sub = -14 - (mbits as i32);
    if exp >= min_sub {
        let sub_shift = (-14 - exp) as u32 + shift;
        let full = 0x0080_0000u32 | mant;
        let half_lsb = 1u32 << (sub_shift - 1);
        let sticky = full & (half_lsb - 1);
        let lsb = (full >> sub_shift) & 1;
        let mut u_mant = full >> sub_shift;
        if (full & half_lsb) != 0 && (sticky != 0 || lsb != 0) {
            u_mant += 1;
        }
        return u_mant;
    }
    0
}

// ---------------------------------------------------------------------------
// Checked Win64 COM ownership, private identity registry, & RAII guards
// ---------------------------------------------------------------------------

struct OwnedCom {
    object: usize,
    release: usize,
}

impl OwnedCom {
    fn ptr(&self) -> Object {
        self.object as Object
    }

    unsafe fn verify(&self) -> Hr<()> {
        if checked_method(self.ptr(), SLOT_RELEASE)? != self.release {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(())
    }

    unsafe fn retain(object: Object) -> Hr<Self> {
        let add_ref = checked_method(object, SLOT_ADD_REF)?;
        let release = checked_method(object, SLOT_RELEASE)?;
        let refs = call_guest8(add_ref, object as u64, 0, 0, 0, 0, 0, 0, 0) as u32;
        if refs == 0 {
            return Err(D3DERR_INVALIDCALL);
        }
        let owned = Self {
            object: object as usize,
            release,
        };
        owned.verify()?;
        Ok(owned)
    }

    unsafe fn adopt(object: Object) -> Hr<Self> {
        if object.is_null() {
            return Err(E_FAIL);
        }
        let release = checked_method(object, SLOT_RELEASE).map_err(|_| E_FAIL)?;
        Ok(Self {
            object: object as usize,
            release,
        })
    }
}

impl Drop for OwnedCom {
    fn drop(&mut self) {
        unsafe {
            if self.verify().is_ok() {
                call_guest8(self.release, self.object as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

struct BusyGuard<'a> {
    flag: &'a AtomicBool,
}

impl<'a> BusyGuard<'a> {
    fn acquire(flag: &'a AtomicBool) -> Hr<Self> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| Self { flag })
            .map_err(|_| E_FAIL)
    }
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::Release);
    }
}

struct MapGuard {
    texture: usize,
    unmap: usize,
    subresource: u32,
}

impl Drop for MapGuard {
    fn drop(&mut self) {
        unsafe {
            if checked_method(self.texture as Object, SLOT_TEX2D_UNMAP) == Ok(self.unmap) {
                call_guest8(
                    self.unmap,
                    self.texture as u64,
                    self.subresource as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// D3D10 format compatibility & COM helpers (all revalidated before each call)
// ---------------------------------------------------------------------------

/// Maps a supported typed DXGI format to its exact D3D10 typeless parent family
/// (guaranteeing identical per-texel byte width between texture and view).
fn typeless_family_for_typed(format: u32) -> Option<u32> {
    match format {
        2 => Some(1),             // R32G32B32A32_FLOAT -> R32G32B32A32_TYPELESS
        10 | 11 | 13 => Some(9),  // R16G16B16A16_{FLOAT,UNORM,SNORM} -> R16G16B16A16_TYPELESS
        16 => Some(15),           // R32G32_FLOAT -> R32G32_TYPELESS
        24 => Some(23),           // R10G10B10A2_UNORM -> R10G10B10A2_TYPELESS
        28 | 31 => Some(27),      // R8G8B8A8_{UNORM,SNORM} -> R8G8B8A8_TYPELESS
        34 | 35 | 37 => Some(33), // R16G16_{FLOAT,UNORM,SNORM} -> R16G16_TYPELESS
        41 => Some(39),           // R32_FLOAT -> R32_TYPELESS
        49 | 51 => Some(48),      // R8G8_{UNORM,SNORM} -> R8G8_TYPELESS
        54 | 56 | 58 => Some(53), // R16_{FLOAT,UNORM,SNORM} -> R16_TYPELESS
        61 | 63 => Some(60),      // R8_{UNORM,SNORM} -> R8_TYPELESS
        87 => Some(90),           // B8G8R8A8_UNORM -> B8G8R8A8_TYPELESS
        88 => Some(92),           // B8G8R8X8_UNORM -> B8G8R8X8_TYPELESS
        _ => None,
    }
}

/// Validates that a view format is either identical to the underlying texture
/// format or a compatible D3D10 same-width typeless-family cast.
fn compatible_view_format(tex_fmt: u32, view_fmt: u32) -> Option<TexelCodec> {
    if tex_fmt == 0 {
        return None;
    }
    let effective_fmt = if view_fmt != 0 { view_fmt } else { tex_fmt };
    let codec = TexelCodec::from_dxgi(effective_fmt)?;
    if tex_fmt == effective_fmt || typeless_family_for_typed(effective_fmt) == Some(tex_fmt) {
        Some(codec)
    } else {
        None
    }
}

fn max_mip_levels(width: u32, height: u32) -> u32 {
    let mut edge = width.max(height);
    let mut levels = 1u32;
    while edge > 1 {
        edge >>= 1;
        levels += 1;
    }
    levels
}

fn valid_tex2d_shape(desc: D3D10_TEXTURE2D_DESC, mip: u32, slice: u32) -> bool {
    desc.width >= 1
        && desc.width <= MAX_TEXTURE_DIM
        && desc.height >= 1
        && desc.height <= MAX_TEXTURE_DIM
        && (1..=MAX_ARRAY_SLICES).contains(&desc.array_size)
        && (1..=max_mip_levels(desc.width, desc.height)).contains(&desc.mip_levels)
        && mip < desc.mip_levels
        && slice < desc.array_size
        && desc.sample_desc.count == 1
        && desc.sample_desc.quality == 0
        && (desc.misc_flags & D3D10_RESOURCE_MISC_TEXTURECUBE) == 0
}

unsafe fn get_view_resource_and_tex2d(view: &OwnedCom) -> Hr<(OwnedCom, D3D10_TEXTURE2D_DESC)> {
    view.verify()?;
    let get_res = checked_method(view.ptr(), SLOT_VIEW_GET_RESOURCE)?;
    let mut res_raw: Object = null_mut();
    call_guest8(
        get_res,
        view.ptr() as u64,
        addr_of_mut!(res_raw) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    );
    let res = OwnedCom::adopt(res_raw)?;
    let get_type = checked_method(res.ptr(), SLOT_RES_GET_TYPE).map_err(|_| E_INVALIDARG)?;
    let mut dim = 0u32;
    call_guest8(
        get_type,
        res.ptr() as u64,
        addr_of_mut!(dim) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    );
    if dim != D3D10_RESOURCE_DIMENSION_TEXTURE2D {
        return Err(E_INVALIDARG);
    }
    res.verify().map_err(|_| E_INVALIDARG)?;
    let get_desc = checked_method(res.ptr(), SLOT_TEX2D_GET_DESC).map_err(|_| E_INVALIDARG)?;
    let mut tex_desc = D3D10_TEXTURE2D_DESC::default();
    call_guest8(
        get_desc,
        res.ptr() as u64,
        addr_of_mut!(tex_desc) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    );
    Ok((res, tex_desc))
}

unsafe fn map_tex2d(
    texture: Object,
    subresource: u32,
    mode: u32,
) -> Hr<(D3D10_MAPPED_TEXTURE2D, MapGuard)> {
    let map_fn = checked_method(texture, SLOT_TEX2D_MAP).map_err(|_| E_FAIL)?;
    let unmap_fn = checked_method(texture, SLOT_TEX2D_UNMAP).map_err(|_| E_FAIL)?;
    let mut mapped = D3D10_MAPPED_TEXTURE2D {
        data: null_mut(),
        row_pitch: 0,
    };
    let hr = call_guest8(
        map_fn,
        texture as u64,
        subresource as u64,
        mode as u64,
        0,
        addr_of_mut!(mapped) as u64,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    Ok((
        mapped,
        MapGuard {
            texture: texture as usize,
            unmap: unmap_fn,
            subresource,
        },
    ))
}

// ---------------------------------------------------------------------------
// ID3DX10Reduction COM implementation (private bounded identity registry)
// ---------------------------------------------------------------------------

/// Private reduction state. Only the single-word COM vtable header (`header`)
/// is exposed to guest code; all refcounts, device ownership, and busy flags
/// live strictly in host-private storage behind `LIVE_REDUCTIONS`.
struct Reduction {
    header: Box<usize>,
    device: OwnedCom,
    desc: D3dx10ReductionDesc,
    codec: TexelCodec,
    busy: AtomicBool,
}

impl Reduction {
    fn key(&self) -> usize {
        std::ptr::from_ref(&*self.header) as usize
    }

    fn identity(&self) -> [f32; 4] {
        // Exact retail CD3DX10Reduction::Initialize clear/border values:
        //   SUM (0): 0.0f
        //   MIN (1): FLT_MAX (0x7f7fffff)
        //   MAX (2): FLT_MIN (0x00800000)
        match self.desc.operation {
            D3DX10_REDUCTION_SUM => [0.0f32; 4],
            D3DX10_REDUCTION_MIN => [f32::from_bits(0x7f7f_ffff); 4],
            D3DX10_REDUCTION_MAX => [f32::from_bits(0x0080_0000); 4],
            _ => [0.0f32; 4],
        }
    }

    unsafe fn apply_inner(&self, src_srv_raw: Object, dst_rtv_raw: Object) -> Hr<()> {
        // Pre-validate both view vtables before issuing any guest call.
        for view in [src_srv_raw, dst_rtv_raw] {
            for slot in [
                SLOT_ADD_REF,
                SLOT_RELEASE,
                SLOT_VIEW_GET_RESOURCE,
                SLOT_VIEW_GET_DESC,
            ] {
                checked_method(view, slot)?;
            }
        }

        // Retain both views across intervening guest callbacks so neither can
        // be destroyed out from under this reduction.
        let src_srv = OwnedCom::retain(src_srv_raw)?;
        let dst_rtv = OwnedCom::retain(dst_rtv_raw)?;

        // 1. Revalidate and inspect source SRV and its underlying 2D texture.
        src_srv.verify()?;
        let srv_get_desc = checked_method(src_srv.ptr(), SLOT_VIEW_GET_DESC)?;
        let mut srv_desc = D3D10_SHADER_RESOURCE_VIEW_DESC::default();
        call_guest8(
            srv_get_desc,
            src_srv.ptr() as u64,
            addr_of_mut!(srv_desc) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        );
        let (src_mip, src_slice) = match srv_desc.view_dimension {
            D3D10_SRV_DIMENSION_TEXTURE2D => {
                if srv_desc.union_words[1] == 0 {
                    return Err(E_INVALIDARG);
                }
                (srv_desc.union_words[0], 0u32)
            }
            D3D10_SRV_DIMENSION_TEXTURE2DARRAY => {
                if srv_desc.union_words[1] == 0 || srv_desc.union_words[3] == 0 {
                    return Err(E_INVALIDARG);
                }
                (srv_desc.union_words[0], srv_desc.union_words[2])
            }
            _ => return Err(E_INVALIDARG),
        };
        let (src_res, src_tex_desc) = get_view_resource_and_tex2d(&src_srv)?;
        if !valid_tex2d_shape(src_tex_desc, src_mip, src_slice) {
            return Err(E_INVALIDARG);
        }
        let src_codec =
            compatible_view_format(src_tex_desc.format, srv_desc.format).ok_or(E_INVALIDARG)?;
        let mip_w = (src_tex_desc.width >> src_mip).max(1);
        let mip_h = (src_tex_desc.height >> src_mip).max(1);
        let src_sub = src_slice
            .checked_mul(src_tex_desc.mip_levels)
            .and_then(|v| v.checked_add(src_mip))
            .ok_or(E_INVALIDARG)?;

        // 2. Compute reduction over (0..reduce_w, 0..reduce_h). Pixels outside
        //    the texture sample the operation's identity border color, which is
        //    a mathematical no-op for SUM (0.0), MIN (FLT_MAX), and MAX (FLT_MIN).
        let reduce_w = self.desc.width.min(mip_w) as usize;
        let reduce_h = self.desc.height.min(mip_h) as usize;
        let mut acc = self.identity();

        if reduce_w > 0 && reduce_h > 0 {
            let bpp = src_codec.bytes_per_pixel();
            let min_read_bytes = reduce_w
                .checked_mul(reduce_h)
                .and_then(|px| px.checked_mul(bpp))
                .ok_or(E_OUTOFMEMORY)?;
            if min_read_bytes > MAX_READBACK_BYTES {
                return Err(E_OUTOFMEMORY);
            }
            let direct_readable = src_tex_desc.usage == usage::STAGING
                && (src_tex_desc.cpu_access_flags & cpu_access::READ) != 0;
            let staging_holder = if direct_readable {
                None
            } else {
                // Bound staging texture footprint BEFORE asking the device to
                // allocate it.
                let stage_bytes = (mip_w as usize)
                    .checked_mul(mip_h as usize)
                    .and_then(|px| px.checked_mul(bpp))
                    .ok_or(E_OUTOFMEMORY)?;
                if stage_bytes > MAX_READBACK_BYTES {
                    return Err(E_OUTOFMEMORY);
                }
                self.device.verify()?;
                let create_tex = checked_method(self.device.ptr(), SLOT_DEV_CREATE_TEXTURE2D)?;
                let stage_desc = D3D10_TEXTURE2D_DESC {
                    width: mip_w,
                    height: mip_h,
                    mip_levels: 1,
                    array_size: 1,
                    format: src_tex_desc.format,
                    sample_desc: DXGI_SAMPLE_DESC {
                        count: 1,
                        quality: 0,
                    },
                    usage: usage::STAGING,
                    bind_flags: 0,
                    cpu_access_flags: cpu_access::READ,
                    misc_flags: 0,
                };
                let mut stage_raw: Object = null_mut();
                let hr = call_guest8(
                    create_tex,
                    self.device.ptr() as u64,
                    addr_of!(stage_desc) as u64,
                    0,
                    addr_of_mut!(stage_raw) as u64,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT;
                if hr < 0 {
                    return Err(hr);
                }
                let stage = OwnedCom::adopt(stage_raw)?;
                if stage.ptr() == src_res.ptr() {
                    return Err(E_FAIL);
                }
                let get_stage_desc =
                    checked_method(stage.ptr(), SLOT_TEX2D_GET_DESC).map_err(|_| E_FAIL)?;
                let mut got_desc = D3D10_TEXTURE2D_DESC::default();
                call_guest8(
                    get_stage_desc,
                    stage.ptr() as u64,
                    addr_of_mut!(got_desc) as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                );
                if got_desc.width != mip_w
                    || got_desc.height != mip_h
                    || got_desc.mip_levels != 1
                    || got_desc.array_size != 1
                    || got_desc.format != src_tex_desc.format
                    || got_desc.sample_desc.count != 1
                    || got_desc.sample_desc.quality != 0
                    || got_desc.usage != usage::STAGING
                    || (got_desc.cpu_access_flags & cpu_access::READ) == 0
                {
                    return Err(E_FAIL);
                }
                // Revalidate device vtable & CopySubresourceRegion after
                // intervening CreateTexture2D and staging GetDesc callbacks.
                self.device.verify()?;
                let copy_region =
                    checked_method(self.device.ptr(), SLOT_DEV_COPY_SUBRESOURCE_REGION)?;
                call_guest9(
                    copy_region,
                    [
                        self.device.ptr() as u64,
                        stage.ptr() as u64,
                        0,
                        0,
                        0,
                        0,
                        src_res.ptr() as u64,
                        src_sub as u64,
                        0,
                    ],
                )
                .ok_or(E_FAIL)?;
                Some(stage)
            };

            let (read_tex, read_sub) = match staging_holder.as_ref() {
                Some(s) => (s.ptr(), 0u32),
                None => (src_res.ptr(), src_sub),
            };
            let (mapped, _map_guard) = map_tex2d(read_tex, read_sub, map_type::READ)?;
            let row_pitch = mapped.row_pitch as usize;
            let min_row = reduce_w.checked_mul(bpp).ok_or(E_OUTOFMEMORY)?;
            if row_pitch < min_row {
                return Err(E_FAIL);
            }
            let span = (reduce_h - 1)
                .checked_mul(row_pitch)
                .and_then(|v| v.checked_add(min_row))
                .ok_or(E_OUTOFMEMORY)?;
            if span > MAX_READBACK_BYTES {
                return Err(E_OUTOFMEMORY);
            }
            let base = mapped.data.cast::<u8>();
            checked_range(base, span, false).map_err(|_| E_FAIL)?;

            let mut sum = [0.0f64; 4];
            let mut texel_buf = [0u8; 16];
            for y in 0..reduce_h {
                let row_ptr = base.add(y * row_pitch);
                for x in 0..reduce_w {
                    let px_ptr = row_ptr.add(x * bpp);
                    std::ptr::copy_nonoverlapping(px_ptr, texel_buf.as_mut_ptr(), bpp);
                    let v = src_codec.unpack(&texel_buf[..bpp]);
                    match self.desc.operation {
                        D3DX10_REDUCTION_SUM => {
                            for c in 0..4 {
                                sum[c] += v[c] as f64;
                            }
                        }
                        D3DX10_REDUCTION_MIN => {
                            for c in 0..4 {
                                acc[c] = acc[c].min(v[c]);
                            }
                        }
                        D3DX10_REDUCTION_MAX => {
                            for c in 0..4 {
                                acc[c] = acc[c].max(v[c]);
                            }
                        }
                        _ => return Err(E_INVALIDARG),
                    }
                }
            }
            if self.desc.operation == D3DX10_REDUCTION_SUM {
                for c in 0..4 {
                    acc[c] = sum[c] as f32;
                }
            }
            // `_map_guard` unmaps and `staging_holder` releases here before
            // touching `dst_rtv` (handles src == dst aliasing safely).
        }
        drop(src_res);
        drop(src_srv);

        // Apply intermediate format domain clamping & active component count.
        let reduced = self.codec.clamp_intermediate(acc);

        // 3. Revalidate destination RTV vtable after all intervening source,
        //    staging, copy, map/unmap, and release callbacks, then write (0, 0).
        dst_rtv.verify()?;
        let rtv_get_desc = checked_method(dst_rtv.ptr(), SLOT_VIEW_GET_DESC)?;
        let mut rtv_desc = D3D10_RENDER_TARGET_VIEW_DESC::default();
        call_guest8(
            rtv_get_desc,
            dst_rtv.ptr() as u64,
            addr_of_mut!(rtv_desc) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        );
        let (dst_mip, dst_slice) = match rtv_desc.view_dimension {
            D3D10_RTV_DIMENSION_TEXTURE2D => (rtv_desc.union_words[0], 0u32),
            D3D10_RTV_DIMENSION_TEXTURE2DARRAY => {
                if rtv_desc.union_words[2] == 0 {
                    return Err(E_INVALIDARG);
                }
                (rtv_desc.union_words[0], rtv_desc.union_words[1])
            }
            _ => return Err(E_INVALIDARG),
        };
        let (dst_res, dst_tex_desc) = get_view_resource_and_tex2d(&dst_rtv)?;
        if !valid_tex2d_shape(dst_tex_desc, dst_mip, dst_slice) {
            return Err(E_INVALIDARG);
        }
        let dst_codec =
            compatible_view_format(dst_tex_desc.format, rtv_desc.format).ok_or(E_INVALIDARG)?;
        let dst_sub = dst_slice
            .checked_mul(dst_tex_desc.mip_levels)
            .and_then(|v| v.checked_add(dst_mip))
            .ok_or(E_INVALIDARG)?;

        let mut pixel = [0u8; 16];
        let dst_bpp = dst_codec.pack(reduced, &mut pixel);

        if dst_tex_desc.usage == usage::STAGING
            && (dst_tex_desc.cpu_access_flags & cpu_access::WRITE) != 0
        {
            let (mapped, _map_guard) = map_tex2d(dst_res.ptr(), dst_sub, map_type::WRITE)?;
            if (mapped.row_pitch as usize) < dst_bpp {
                return Err(E_FAIL);
            }
            let dst_ptr = mapped.data.cast::<u8>();
            checked_range(dst_ptr, dst_bpp, true).map_err(|_| E_FAIL)?;
            if overlaps_vtbl(dst_ptr as usize, dst_bpp)
                || ranges_overlap(dst_ptr as usize, dst_bpp, self.key(), size_of::<usize>())
                || overlaps_live_headers(&live_reductions(), dst_ptr as usize, dst_bpp)
            {
                return Err(E_FAIL);
            }
            std::ptr::copy_nonoverlapping(pixel.as_ptr(), dst_ptr, dst_bpp);
        } else {
            self.device.verify()?;
            let update = checked_method(self.device.ptr(), SLOT_DEV_UPDATE_SUBRESOURCE)?;
            let bx = D3D10_BOX {
                left: 0,
                top: 0,
                front: 0,
                right: 1,
                bottom: 1,
                back: 1,
            };
            call_guest8(
                update,
                self.device.ptr() as u64,
                dst_res.ptr() as u64,
                dst_sub as u64,
                addr_of!(bx) as u64,
                pixel.as_ptr() as u64,
                dst_bpp as u64,
                dst_bpp as u64,
                0,
            );
        }
        drop(dst_res);
        drop(dst_rtv);
        Ok(())
    }
}

struct LiveEntry {
    refs: u32,
    state: Arc<Reduction>,
}

static LIVE_REDUCTIONS: OnceLock<Mutex<HashMap<usize, LiveEntry>>> = OnceLock::new();

fn live_reductions() -> MutexGuard<'static, HashMap<usize, LiveEntry>> {
    LIVE_REDUCTIONS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn pin_reduction(this: Object) -> Option<Arc<Reduction>> {
    if this.is_null() {
        return None;
    }
    live_reductions()
        .get(&(this as usize))
        .filter(|entry| entry.refs > 0)
        .map(|entry| Arc::clone(&entry.state))
}

fn ranges_overlap(a_start: usize, a_len: usize, b_start: usize, b_len: usize) -> bool {
    let Some(a_end) = a_start.checked_add(a_len) else {
        return true;
    };
    let Some(b_end) = b_start.checked_add(b_len) else {
        return true;
    };
    a_start < b_end && b_start < a_end
}

fn overlaps_vtbl(ptr: usize, len: usize) -> bool {
    ranges_overlap(ptr, len, reduction_vtbl() as usize, 5 * size_of::<usize>())
}

fn overlaps_live_headers(live: &HashMap<usize, LiveEntry>, ptr: usize, len: usize) -> bool {
    live.keys()
        .any(|&hdr| ranges_overlap(ptr, len, hdr, size_of::<usize>()))
}

unsafe extern "win64" fn query_interface(
    this: Object,
    riid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    if out.is_null() || checked_range(out, 1, true).is_err() {
        return E_POINTER;
    }
    let out_addr = out as usize;
    if overlaps_vtbl(out_addr, size_of::<Object>()) {
        return E_POINTER;
    }
    let requested = if riid.is_null() || checked_range(riid, 1, false).is_err() {
        None
    } else {
        Some(riid.read_unaligned())
    };
    let mut live = live_reductions();
    if overlaps_live_headers(&live, out_addr, size_of::<Object>()) {
        return E_POINTER;
    }
    let Some(entry) = live.get_mut(&(this as usize)).filter(|e| e.refs > 0) else {
        drop(live);
        out.write_unaligned(null_mut());
        return D3DERR_INVALIDCALL;
    };
    let Some(iid) = requested else {
        drop(live);
        out.write_unaligned(null_mut());
        return E_POINTER;
    };
    if iid != IID_IUnknown && iid != IID_ID3DX10_REDUCTION {
        drop(live);
        out.write_unaligned(null_mut());
        return E_NOINTERFACE;
    }
    let Some(next) = entry.refs.checked_add(1) else {
        drop(live);
        out.write_unaligned(null_mut());
        return E_OUTOFMEMORY;
    };
    entry.refs = next;
    drop(live);
    out.write_unaligned(this);
    S_OK
}

unsafe extern "win64" fn add_ref(this: Object) -> u32 {
    if this.is_null() {
        return 0;
    }
    let mut live = live_reductions();
    let Some(entry) = live.get_mut(&(this as usize)).filter(|e| e.refs > 0) else {
        return 0;
    };
    let Some(next) = entry.refs.checked_add(1) else {
        return 0;
    };
    entry.refs = next;
    next
}

unsafe extern "win64" fn release(this: Object) -> u32 {
    if this.is_null() {
        return 0;
    }
    let removed = {
        let mut live = live_reductions();
        let key = this as usize;
        let Some(entry) = live.get_mut(&key).filter(|e| e.refs > 0) else {
            return 0;
        };
        entry.refs -= 1;
        if entry.refs > 0 {
            return entry.refs;
        }
        live.remove(&key)
    };
    // Final drop runs strictly outside `LIVE_REDUCTIONS` so `ID3D10Device::Release`
    // can safely reenter without deadlocking.
    drop(removed);
    0
}

unsafe extern "win64" fn get_desc(this: Object, out: *mut D3dx10ReductionDesc) {
    if this.is_null()
        || out.is_null()
        || checked_range(out, 1, true).is_err()
        || overlaps_vtbl(out as usize, size_of::<D3dx10ReductionDesc>())
    {
        return;
    }
    let desc = {
        let live = live_reductions();
        if overlaps_live_headers(&live, out as usize, size_of::<D3dx10ReductionDesc>()) {
            return;
        }
        let Some(entry) = live.get(&(this as usize)).filter(|e| e.refs > 0) else {
            return;
        };
        entry.state.desc
    };
    out.write_unaligned(desc);
}

unsafe extern "win64" fn apply(this: Object, src_srv: Object, dst_rtv: Object) -> HRESULT {
    let Some(reduction) = pin_reduction(this) else {
        return D3DERR_INVALIDCALL;
    };
    if src_srv.is_null() || dst_rtv.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let _busy = match BusyGuard::acquire(&reduction.busy) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    reduction.apply_inner(src_srv, dst_rtv).err().unwrap_or(S_OK)
}

fn reduction_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        name_iid(IID_ID3DX10_REDUCTION, "ID3DX10Reduction");
        [
            query_interface as *const () as usize,
            add_ref as *const () as usize,
            release as *const () as usize,
            get_desc as *const () as usize,
            apply as *const () as usize,
        ]
    })
}

/// `HRESULT WINAPI D3DX10CreateReduction(ID3D10Device *pDevice, D3DX10_REDUCTION_DESC *pDesc, ID3DX10Reduction **ppReduction)`
#[allow(non_snake_case)]
#[inline(never)]
pub unsafe extern "win64" fn D3DX10CreateReduction(
    device: Object,
    desc: *const D3dx10ReductionDesc,
    out: *mut Object,
) -> HRESULT {
    if device.is_null()
        || desc.is_null()
        || out.is_null()
        || checked_range(desc, 1, false).is_err()
        || checked_range(out, 1, true).is_err()
    {
        return D3DERR_INVALIDCALL;
    }
    let out_addr = out as usize;
    if overlaps_vtbl(out_addr, size_of::<Object>()) {
        return D3DERR_INVALIDCALL;
    }
    {
        let live = live_reductions();
        if overlaps_live_headers(&live, out_addr, size_of::<Object>()) {
            return D3DERR_INVALIDCALL;
        }
    }
    let d = desc.read_unaligned();
    if d.operation > D3DX10_REDUCTION_MAX {
        return E_INVALIDARG;
    }
    let Some(codec) = TexelCodec::from_dxgi(d.format) else {
        return E_INVALIDARG;
    };
    // Verify the device exposes the required ID3D10Device slots before retaining.
    for slot in [
        SLOT_ADD_REF,
        SLOT_RELEASE,
        SLOT_DEV_COPY_SUBRESOURCE_REGION,
        SLOT_DEV_UPDATE_SUBRESOURCE,
        SLOT_DEV_CREATE_TEXTURE2D,
    ] {
        if checked_method(device, slot).is_err() {
            return D3DERR_INVALIDCALL;
        }
    }
    if live_reductions().len() >= MAX_LIVE_REDUCTIONS {
        return E_OUTOFMEMORY;
    }
    let owned_device = match OwnedCom::retain(device) {
        Ok(dev) => dev,
        Err(hr) => return hr,
    };
    // Re-check output writability in case AddRef was re-entrant.
    if checked_range(out, 1, true).is_err() || overlaps_vtbl(out_addr, size_of::<Object>()) {
        return D3DERR_INVALIDCALL;
    }
    let mut state = Some(Arc::new(Reduction {
        header: Box::new(reduction_vtbl() as usize),
        device: owned_device,
        desc: d,
        codec,
        busy: AtomicBool::new(false),
    }));
    let key = state.as_ref().unwrap().key();
    let hr = {
        let mut live = live_reductions();
        if overlaps_live_headers(&live, out_addr, size_of::<Object>())
            || ranges_overlap(out_addr, size_of::<Object>(), key, size_of::<usize>())
        {
            D3DERR_INVALIDCALL
        } else if live.len() >= MAX_LIVE_REDUCTIONS || live.try_reserve(1).is_err() {
            E_OUTOFMEMORY
        } else {
            live.insert(
                key,
                LiveEntry {
                    refs: 1,
                    state: state.take().unwrap(),
                },
            );
            S_OK
        }
    };
    // Drop any uninserted `state` strictly outside `LIVE_REDUCTIONS` lock.
    drop(state);
    if hr != S_OK {
        return hr;
    }
    out.write_unaligned(key as Object);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_add_ref, com_call_qi, com_call_release};
    use crate::d3d11::types::bind_flag;
    use crate::misc::d3d10::D3D10CreateDevice;
    use std::cell::{Cell, RefCell};
    use std::ptr::null;

    // -----------------------------------------------------------------------
    // Mock Win64 D3D10 COM fixture (guest-local, zero Metal dependency)
    // -----------------------------------------------------------------------

    #[repr(C)]
    struct MockDevice {
        vtbl: *const usize,
        refs: Cell<u32>,
        fail_add_ref: Cell<bool>,
        release_calls: Cell<u32>,
        fail_create_tex: Cell<HRESULT>,
        create_tex_calls: Cell<u32>,
        copy_calls: Cell<u32>,
        last_copy_dst_xyz: Cell<(u32, u32, u32)>,
        last_copy_src_sub: Cell<u32>,
        last_copy_src_box: Cell<usize>,
        staging_live: Cell<u32>,
        update_calls: Cell<u32>,
        last_update_sub: Cell<u32>,
        last_update_box: Cell<D3D10_BOX>,
        reenter_reduction: Cell<Object>,
        reenter_srv: Cell<Object>,
        reenter_rtv: Cell<Object>,
        reenter_hr: Cell<HRESULT>,
        reenter_release_red: Cell<Object>,
        reenter_release_ret: Cell<u32>,
        reenter_addref_ret: Cell<u32>,
        reenter_qi_hr: Cell<HRESULT>,
        reenter_apply_hr: Cell<HRESULT>,
        reenter_getdesc_wrote: Cell<bool>,
        reenter_dev_refs_after_release: Cell<u32>,
        recreate_on_release: Cell<bool>,
        recreate_hr: Cell<HRESULT>,
        recreated_red: Cell<Object>,
        corrupt_dev_copy_in_create: Cell<*mut usize>,
        corrupt_rtv_desc_in_copy: Cell<*mut usize>,
        observe_srv: Cell<*mut MockView>,
        observe_rtv: Cell<*mut MockView>,
        observed_srv_refs_in_copy: Cell<u32>,
        observed_rtv_refs_in_copy: Cell<u32>,
        drop_rtv_caller_ref_in_copy: Cell<bool>,
    }

    #[repr(C)]
    struct MockTex2d {
        vtbl: *const usize,
        refs: Cell<u32>,
        device: *const MockDevice,
        dim: Cell<u32>,
        desc: Cell<D3D10_TEXTURE2D_DESC>,
        /// Subresource data indexed by `sub`. Each buffer starts at `data_offset`
        /// inside the Vec so tests can exercise unaligned `+1` mapped pointers.
        sub_data: RefCell<Vec<(usize, u32, Vec<u8>)>>,
        mapped: Cell<u32>,
        fail_map: Cell<HRESULT>,
        map_override_ptr: Cell<Object>,
        is_staging_temp: bool,
    }

    #[repr(C)]
    struct MockView {
        vtbl: *const usize,
        refs: Cell<u32>,
        fail_add_ref: Cell<bool>,
        release_calls: Cell<u32>,
        get_desc_calls: Cell<u32>,
        resource: *mut MockTex2d,
        srv_desc: D3D10_SHADER_RESOURCE_VIEW_DESC,
        rtv_desc: D3D10_RENDER_TARGET_VIEW_DESC,
    }

    fn mock_format_bpp(format: u32) -> usize {
        if let Some(c) = TexelCodec::from_dxgi(format) {
            return c.bytes_per_pixel();
        }
        match format {
            1 => 16,
            9 | 15 => 8,
            23 | 27 | 33 | 39 | 90 | 92 => 4,
            48 | 53 => 2,
            60 => 1,
            _ => 4,
        }
    }

    unsafe extern "win64" fn mock_dev_add_ref(this: *mut MockDevice) -> u32 {
        if (*this).fail_add_ref.get() {
            return 0;
        }
        let n = (*this).refs.get() + 1;
        (*this).refs.set(n);
        n
    }
    unsafe extern "win64" fn mock_dev_release(this: *mut MockDevice) -> u32 {
        (*this).release_calls.set((*this).release_calls.get() + 1);
        let n = (*this).refs.get().saturating_sub(1);
        (*this).refs.set(n);
        if (*this).recreate_on_release.replace(false) {
            let desc = D3dx10ReductionDesc {
                operation: D3DX10_REDUCTION_SUM,
                format: 2,
                width: 1,
                height: 1,
            };
            let mut out: Object = null_mut();
            let hr = D3DX10CreateReduction(this.cast(), &desc, &mut out);
            (*this).recreate_hr.set(hr);
            (*this).recreated_red.set(out);
        }
        n
    }
    unsafe extern "win64" fn mock_dev_copy_subresource_region(
        this: *mut MockDevice,
        dst: *mut MockTex2d,
        dst_sub: u32,
        dst_x: u32,
        dst_y: u32,
        dst_z: u32,
        src: *mut MockTex2d,
        src_sub: u32,
        src_box: *const D3D10_BOX,
    ) {
        (*this).copy_calls.set((*this).copy_calls.get() + 1);
        (*this).last_copy_dst_xyz.set((dst_x, dst_y, dst_z));
        (*this).last_copy_src_sub.set(src_sub);
        (*this).last_copy_src_box.set(src_box as usize);

        if !(*this).observe_srv.get().is_null() {
            (*this)
                .observed_srv_refs_in_copy
                .set((*(*this).observe_srv.get()).refs.get());
        }
        if !(*this).observe_rtv.get().is_null() {
            let rtv = (*this).observe_rtv.get();
            (*this).observed_rtv_refs_in_copy.set((*rtv).refs.get());
            if (*this).drop_rtv_caller_ref_in_copy.replace(false) {
                mock_view_release(rtv);
            }
        }
        if !(*this).corrupt_rtv_desc_in_copy.get().is_null() {
            let vtbl = (*this).corrupt_rtv_desc_in_copy.replace(null_mut());
            *vtbl.add(SLOT_VIEW_GET_DESC) = 0;
        }
        if !(*this).reenter_reduction.get().is_null() {
            let red = (*this).reenter_reduction.replace(null_mut());
            let hr = call_apply(red, (*this).reenter_srv.get(), (*this).reenter_rtv.get());
            (*this).reenter_hr.set(hr);
        }
        if !(*this).reenter_release_red.get().is_null() {
            let red = (*this).reenter_release_red.replace(null_mut());
            let saved_vtbl = *(red as *const *const usize);
            let rel_ret = com_call_release(red);
            (*this).reenter_release_ret.set(rel_ret);
            (*this)
                .reenter_dev_refs_after_release
                .set((*this).refs.get());
            // Attempt resurrection and calls through saved vtable pointers while
            // outer Apply still holds its Arc pin.
            let add_ret = call_guest8(*saved_vtbl.add(1), red as u64, 0, 0, 0, 0, 0, 0, 0) as u32;
            (*this).reenter_addref_ret.set(add_ret);
            let mut qi_out = 0x1234usize as Object;
            let qi_hr = call_guest8(
                *saved_vtbl.add(0),
                red as u64,
                (&IID_IUnknown as *const Guid) as u64,
                addr_of_mut!(qi_out) as u64,
                0,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            (*this).reenter_qi_hr.set(qi_hr);
            let sentinel_desc = D3dx10ReductionDesc {
                operation: 0xDEAD_BEEF,
                format: 0xCAFE_BABE,
                width: 77,
                height: 88,
            };
            let mut got_desc = sentinel_desc;
            call_guest8(
                *saved_vtbl.add(3),
                red as u64,
                addr_of_mut!(got_desc) as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            );
            (*this).reenter_getdesc_wrote.set(got_desc != sentinel_desc);
            let app_hr = call_guest8(
                *saved_vtbl.add(4),
                red as u64,
                (*this).reenter_srv.get() as u64,
                (*this).reenter_rtv.get() as u64,
                0,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            (*this).reenter_apply_hr.set(app_hr);
        }
        let src_subs = (*src).sub_data.borrow();
        let mut dst_subs = (*dst).sub_data.borrow_mut();
        if let (Some(s), Some(d)) = (
            src_subs.get(src_sub as usize),
            dst_subs.get_mut(dst_sub as usize),
        ) {
            *d = s.clone();
        }
    }
    unsafe extern "win64" fn mock_dev_update_subresource(
        this: *mut MockDevice,
        dst: *mut MockTex2d,
        dst_sub: u32,
        dst_box: *const D3D10_BOX,
        src_data: *const u8,
        src_row_pitch: u32,
        _src_depth_pitch: u32,
    ) {
        (*this).update_calls.set((*this).update_calls.get() + 1);
        (*this).last_update_sub.set(dst_sub);
        let bx = if dst_box.is_null() {
            D3D10_BOX::default()
        } else {
            dst_box.read_unaligned()
        };
        (*this).last_update_box.set(bx);
        let mut dst_subs = (*dst).sub_data.borrow_mut();
        if let Some((off, pitch, buf)) = dst_subs.get_mut(dst_sub as usize) {
            let bpp = mock_format_bpp((*dst).desc.get().format);
            let row_bytes = (bx.right.saturating_sub(bx.left) as usize) * bpp;
            for y in bx.top..bx.bottom {
                let dst_start = *off + (y as usize) * (*pitch as usize) + (bx.left as usize) * bpp;
                let src_start = ((y - bx.top) as usize) * (src_row_pitch as usize);
                if dst_start + row_bytes <= buf.len() {
                    std::ptr::copy_nonoverlapping(
                        src_data.add(src_start),
                        buf.as_mut_ptr().add(dst_start),
                        row_bytes,
                    );
                }
            }
        }
    }
    unsafe extern "win64" fn mock_dev_create_tex2d(
        this: *mut MockDevice,
        desc: *const D3D10_TEXTURE2D_DESC,
        _init: *const c_void,
        out: *mut Object,
    ) -> HRESULT {
        (*this)
            .create_tex_calls
            .set((*this).create_tex_calls.get() + 1);
        if !(*this).corrupt_dev_copy_in_create.get().is_null() {
            let vtbl = (*this).corrupt_dev_copy_in_create.replace(null_mut());
            *vtbl.add(SLOT_DEV_COPY_SUBRESOURCE_REGION) = 0;
        }
        let fail = (*this).fail_create_tex.get();
        if fail < 0 {
            if !out.is_null() {
                out.write_unaligned(null_mut());
            }
            return fail;
        }
        let d = desc.read_unaligned();
        let bpp = mock_format_bpp(d.format);
        let pitch = (d.width as usize) * bpp;
        let tex = Box::into_raw(Box::new(MockTex2d {
            vtbl: mock_tex_vtbl(),
            refs: Cell::new(1),
            device: this,
            dim: Cell::new(D3D10_RESOURCE_DIMENSION_TEXTURE2D),
            desc: Cell::new(d),
            sub_data: RefCell::new(vec![(0, pitch as u32, vec![0u8; pitch * d.height as usize])]),
            mapped: Cell::new(0),
            fail_map: Cell::new(S_OK),
            map_override_ptr: Cell::new(null_mut()),
            is_staging_temp: true,
        }));
        (*this).staging_live.set((*this).staging_live.get() + 1);
        out.write_unaligned(tex.cast());
        S_OK
    }

    unsafe extern "win64" fn mock_tex_add_ref(this: *mut MockTex2d) -> u32 {
        let n = (*this).refs.get() + 1;
        (*this).refs.set(n);
        n
    }
    unsafe extern "win64" fn mock_tex_release(this: *mut MockTex2d) -> u32 {
        let n = (*this).refs.get().saturating_sub(1);
        (*this).refs.set(n);
        if n == 0 && (*this).is_staging_temp {
            let dev = (*this).device;
            (*dev).staging_live.set((*dev).staging_live.get().saturating_sub(1));
            drop(Box::from_raw(this));
        }
        n
    }
    unsafe extern "win64" fn mock_tex_get_type(this: *mut MockTex2d, out: *mut u32) {
        out.write_unaligned((*this).dim.get());
    }
    unsafe extern "win64" fn mock_tex_map(
        this: *mut MockTex2d,
        sub: u32,
        _mode: u32,
        _flags: u32,
        out: *mut D3D10_MAPPED_TEXTURE2D,
    ) -> HRESULT {
        let fail = (*this).fail_map.get();
        if fail < 0 {
            return fail;
        }
        let mut subs = (*this).sub_data.borrow_mut();
        let Some((off, pitch, buf)) = subs.get_mut(sub as usize) else {
            return E_INVALIDARG;
        };
        (*this).mapped.set((*this).mapped.get() + 1);
        let override_ptr = (*this).map_override_ptr.get();
        let data = if !override_ptr.is_null() {
            override_ptr
        } else {
            buf.as_mut_ptr().add(*off).cast()
        };
        out.write_unaligned(D3D10_MAPPED_TEXTURE2D {
            data,
            row_pitch: *pitch,
        });
        S_OK
    }
    unsafe extern "win64" fn mock_tex_unmap(this: *mut MockTex2d, _sub: u32) {
        (*this).mapped.set((*this).mapped.get().saturating_sub(1));
    }
    unsafe extern "win64" fn mock_tex_get_desc(
        this: *mut MockTex2d,
        out: *mut D3D10_TEXTURE2D_DESC,
    ) {
        out.write_unaligned((*this).desc.get());
    }

    unsafe extern "win64" fn mock_view_add_ref(this: *mut MockView) -> u32 {
        if (*this).fail_add_ref.get() {
            return 0;
        }
        let n = (*this).refs.get() + 1;
        (*this).refs.set(n);
        n
    }
    unsafe extern "win64" fn mock_view_release(this: *mut MockView) -> u32 {
        (*this).release_calls.set((*this).release_calls.get() + 1);
        let n = (*this).refs.get().saturating_sub(1);
        (*this).refs.set(n);
        n
    }
    unsafe extern "win64" fn mock_view_get_resource(this: *mut MockView, out: *mut Object) {
        let res = (*this).resource;
        mock_tex_add_ref(res);
        out.write_unaligned(res.cast());
    }
    unsafe extern "win64" fn mock_srv_get_desc(
        this: *mut MockView,
        out: *mut D3D10_SHADER_RESOURCE_VIEW_DESC,
    ) {
        (*this).get_desc_calls.set((*this).get_desc_calls.get() + 1);
        out.write_unaligned((*this).srv_desc);
    }
    unsafe extern "win64" fn mock_rtv_get_desc(
        this: *mut MockView,
        out: *mut D3D10_RENDER_TARGET_VIEW_DESC,
    ) {
        (*this).get_desc_calls.set((*this).get_desc_calls.get() + 1);
        out.write_unaligned((*this).rtv_desc);
    }

    fn mock_dev_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 74]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            let mut t = [0usize; 74];
            t[SLOT_ADD_REF] = mock_dev_add_ref as *const () as usize;
            t[SLOT_RELEASE] = mock_dev_release as *const () as usize;
            t[SLOT_DEV_COPY_SUBRESOURCE_REGION] =
                mock_dev_copy_subresource_region as *const () as usize;
            t[SLOT_DEV_UPDATE_SUBRESOURCE] = mock_dev_update_subresource as *const () as usize;
            t[SLOT_DEV_CREATE_TEXTURE2D] = mock_dev_create_tex2d as *const () as usize;
            t
        })
    }

    fn mock_tex_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            let mut t = [0usize; 13];
            t[SLOT_ADD_REF] = mock_tex_add_ref as *const () as usize;
            t[SLOT_RELEASE] = mock_tex_release as *const () as usize;
            t[SLOT_RES_GET_TYPE] = mock_tex_get_type as *const () as usize;
            t[SLOT_TEX2D_MAP] = mock_tex_map as *const () as usize;
            t[SLOT_TEX2D_UNMAP] = mock_tex_unmap as *const () as usize;
            t[SLOT_TEX2D_GET_DESC] = mock_tex_get_desc as *const () as usize;
            t
        })
    }

    fn mock_srv_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            let mut t = [0usize; 9];
            t[SLOT_ADD_REF] = mock_view_add_ref as *const () as usize;
            t[SLOT_RELEASE] = mock_view_release as *const () as usize;
            t[SLOT_VIEW_GET_RESOURCE] = mock_view_get_resource as *const () as usize;
            t[SLOT_VIEW_GET_DESC] = mock_srv_get_desc as *const () as usize;
            t
        })
    }

    fn mock_rtv_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            let mut t = [0usize; 9];
            t[SLOT_ADD_REF] = mock_view_add_ref as *const () as usize;
            t[SLOT_RELEASE] = mock_view_release as *const () as usize;
            t[SLOT_VIEW_GET_RESOURCE] = mock_view_get_resource as *const () as usize;
            t[SLOT_VIEW_GET_DESC] = mock_rtv_get_desc as *const () as usize;
            t
        })
    }

    fn new_mock_device() -> Box<MockDevice> {
        Box::new(MockDevice {
            vtbl: mock_dev_vtbl(),
            refs: Cell::new(1),
            fail_add_ref: Cell::new(false),
            release_calls: Cell::new(0),
            fail_create_tex: Cell::new(S_OK),
            create_tex_calls: Cell::new(0),
            copy_calls: Cell::new(0),
            last_copy_dst_xyz: Cell::new((u32::MAX, u32::MAX, u32::MAX)),
            last_copy_src_sub: Cell::new(u32::MAX),
            last_copy_src_box: Cell::new(usize::MAX),
            staging_live: Cell::new(0),
            update_calls: Cell::new(0),
            last_update_sub: Cell::new(u32::MAX),
            last_update_box: Cell::new(D3D10_BOX::default()),
            reenter_reduction: Cell::new(null_mut()),
            reenter_srv: Cell::new(null_mut()),
            reenter_rtv: Cell::new(null_mut()),
            reenter_hr: Cell::new(S_OK),
            reenter_release_red: Cell::new(null_mut()),
            reenter_release_ret: Cell::new(u32::MAX),
            reenter_addref_ret: Cell::new(u32::MAX),
            reenter_qi_hr: Cell::new(S_OK),
            reenter_apply_hr: Cell::new(S_OK),
            reenter_getdesc_wrote: Cell::new(true),
            reenter_dev_refs_after_release: Cell::new(0),
            recreate_on_release: Cell::new(false),
            recreate_hr: Cell::new(E_FAIL),
            recreated_red: Cell::new(null_mut()),
            corrupt_dev_copy_in_create: Cell::new(null_mut()),
            corrupt_rtv_desc_in_copy: Cell::new(null_mut()),
            observe_srv: Cell::new(null_mut()),
            observe_rtv: Cell::new(null_mut()),
            observed_srv_refs_in_copy: Cell::new(0),
            observed_rtv_refs_in_copy: Cell::new(0),
            drop_rtv_caller_ref_in_copy: Cell::new(false),
        })
    }

    fn new_mock_tex(
        dev: &MockDevice,
        width: u32,
        height: u32,
        format: u32,
        usage_val: u32,
        cpu_flags: u32,
        data: Vec<u8>,
        unaligned_offset: usize,
    ) -> Box<MockTex2d> {
        let bpp = mock_format_bpp(format);
        let pitch = width * bpp as u32;
        let mut padded = vec![0xA5u8; unaligned_offset];
        padded.extend_from_slice(&data);
        padded.push(0x5Au8);
        Box::new(MockTex2d {
            vtbl: mock_tex_vtbl(),
            refs: Cell::new(1),
            device: dev as *const MockDevice,
            dim: Cell::new(D3D10_RESOURCE_DIMENSION_TEXTURE2D),
            desc: Cell::new(D3D10_TEXTURE2D_DESC {
                width,
                height,
                mip_levels: 1,
                array_size: 1,
                format,
                sample_desc: DXGI_SAMPLE_DESC {
                    count: 1,
                    quality: 0,
                },
                usage: usage_val,
                bind_flags: 0,
                cpu_access_flags: cpu_flags,
                misc_flags: 0,
            }),
            sub_data: RefCell::new(vec![(unaligned_offset, pitch, padded)]),
            mapped: Cell::new(0),
            fail_map: Cell::new(S_OK),
            map_override_ptr: Cell::new(null_mut()),
            is_staging_temp: false,
        })
    }

    fn new_mock_srv(tex: &mut MockTex2d, format: u32) -> Box<MockView> {
        Box::new(MockView {
            vtbl: mock_srv_vtbl(),
            refs: Cell::new(1),
            fail_add_ref: Cell::new(false),
            release_calls: Cell::new(0),
            get_desc_calls: Cell::new(0),
            resource: tex as *mut MockTex2d,
            srv_desc: D3D10_SHADER_RESOURCE_VIEW_DESC {
                format,
                view_dimension: D3D10_SRV_DIMENSION_TEXTURE2D,
                union_words: [0, 1, 0, 0],
            },
            rtv_desc: D3D10_RENDER_TARGET_VIEW_DESC::default(),
        })
    }

    fn new_mock_rtv(tex: &mut MockTex2d, format: u32) -> Box<MockView> {
        Box::new(MockView {
            vtbl: mock_rtv_vtbl(),
            refs: Cell::new(1),
            fail_add_ref: Cell::new(false),
            release_calls: Cell::new(0),
            get_desc_calls: Cell::new(0),
            resource: tex as *mut MockTex2d,
            srv_desc: D3D10_SHADER_RESOURCE_VIEW_DESC::default(),
            rtv_desc: D3D10_RENDER_TARGET_VIEW_DESC {
                format,
                view_dimension: D3D10_RTV_DIMENSION_TEXTURE2D,
                union_words: [0, 0, 0],
            },
        })
    }

    unsafe fn call_get_desc(red: Object, out: *mut D3dx10ReductionDesc) {
        let m = checked_method(red, 3).expect("valid GetDesc slot");
        call_guest8(m, red as u64, out as u64, 0, 0, 0, 0, 0, 0);
    }

    unsafe fn call_apply(red: Object, srv: Object, rtv: Object) -> HRESULT {
        let m = checked_method(red, 4).expect("valid Apply slot");
        call_guest8(m, red as u64, srv as u64, rtv as u64, 0, 0, 0, 0, 0) as HRESULT
    }

    #[test]
    fn negative_validation_and_com_qi_contracts() {
        let mut dev = new_mock_device();
        let dev_ptr: Object = (&mut *dev as *mut MockDevice).cast();
        let valid_desc = D3dx10ReductionDesc {
            operation: D3DX10_REDUCTION_SUM,
            format: 2, // R32G32B32A32_FLOAT
            width: 4,
            height: 4,
        };
        let sentinel = 0x1234_5678usize as Object;
        let mut out = sentinel;

        unsafe {
            // Null parameter checks return D3DERR_INVALIDCALL without modifying *out.
            assert_eq!(
                D3DX10CreateReduction(null_mut(), &valid_desc, &mut out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(out, sentinel);
            assert_eq!(
                D3DX10CreateReduction(dev_ptr, null(), &mut out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(out, sentinel);
            assert_eq!(
                D3DX10CreateReduction(dev_ptr, &valid_desc, null_mut()),
                D3DERR_INVALIDCALL
            );

            // Bogus non-COM device pointer (null vtable) returns D3DERR_INVALIDCALL.
            let mut bogus_obj: *const usize = null();
            assert_eq!(
                D3DX10CreateReduction((&mut bogus_obj as *mut *const usize).cast(), &valid_desc, &mut out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(out, sentinel);

            // Invalid operations > 2 return E_INVALIDARG without touching *out.
            for bad_op in [3u32, 4, 0x8000_0000, u32::MAX] {
                let d = D3dx10ReductionDesc {
                    operation: bad_op,
                    ..valid_desc
                };
                assert_eq!(D3DX10CreateReduction(dev_ptr, &d, &mut out), E_INVALIDARG);
                assert_eq!(out, sentinel);
            }

            // Unsupported formats (UNKNOWN, UINT, SINT, TYPELESS, SRGB, DEPTH, A8, BCn, OOB).
            for bad_fmt in [0u32, 1, 3, 4, 6, 27, 29, 40, 55, 65, 66, 67, 71, 94, 999] {
                let d = D3dx10ReductionDesc {
                    format: bad_fmt,
                    ..valid_desc
                };
                assert_eq!(
                    D3DX10CreateReduction(dev_ptr, &d, &mut out),
                    E_INVALIDARG,
                    "format {bad_fmt} should be rejected"
                );
                assert_eq!(out, sentinel);
            }
            assert_eq!(dev.refs.get(), 1);

            // Valid creation retains device, answers QI for IUnknown & IID_ID3DX10_REDUCTION.
            assert_eq!(D3DX10CreateReduction(dev_ptr, &valid_desc, &mut out), S_OK);
            assert!(!out.is_null());
            assert_eq!(dev.refs.get(), 2);

            let mut unk: Object = null_mut();
            assert_eq!(com_call_qi(out, &IID_IUnknown, &mut unk), S_OK);
            assert_eq!(unk, out);
            assert_eq!(com_call_release(unk), 1);

            let mut same: Object = null_mut();
            assert_eq!(com_call_qi(out, &IID_ID3DX10_REDUCTION, &mut same), S_OK);
            assert_eq!(same, out);
            assert_eq!(com_call_release(same), 1);

            let bogus_iid = guid("11111111-2222-3333-4444-555555555555");
            let mut missing: Object = sentinel;
            assert_eq!(com_call_qi(out, &bogus_iid, &mut missing), E_NOINTERFACE);
            assert!(missing.is_null());

            // QI null pointer guards.
            assert_eq!(query_interface(out.cast(), &IID_IUnknown, null_mut()), E_POINTER);
            missing = sentinel;
            assert_eq!(query_interface(out.cast(), null(), &mut missing), E_POINTER);
            assert!(missing.is_null());

            // GetDesc handles NULL safely and matches exact created descriptor.
            call_get_desc(out, null_mut());
            let mut got = D3dx10ReductionDesc::default();
            call_get_desc(out, &mut got);
            assert_eq!(got, valid_desc);

            // Apply rejects null SRV or RTV with D3DERR_INVALIDCALL.
            assert_eq!(call_apply(out, null_mut(), null_mut()), D3DERR_INVALIDCALL);
            assert_eq!(call_apply(out, out, null_mut()), D3DERR_INVALIDCALL);
            assert_eq!(call_apply(out, null_mut(), out), D3DERR_INVALIDCALL);

            // Final Release frees the reduction and releases the retained device ref.
            assert_eq!(com_call_release(out), 0);
            assert_eq!(dev.refs.get(), 1);
        }
    }

    #[test]
    fn sum_min_max_float32_unorm_snorm_and_packed_formats() {
        let mut dev = new_mock_device();
        let dev_ptr: Object = (&mut *dev as *mut MockDevice).cast();

        // 1. 4x4 R32G32B32A32_FLOAT: SUM, MIN, MAX (including negative and NaN).
        let mut f32_pixels = Vec::new();
        let mut exp_sum = [0.0f64; 4];
        let mut exp_min = [f32::MAX; 4];
        let mut exp_max = [f32::from_bits(0x0080_0000); 4];
        for i in 0..16 {
            let px = [
                (i as f32) * 0.5 - 2.0,
                10.0 - (i as f32),
                if i == 5 { -4.25 } else { (i as f32) * 1.25 },
                (i as f32 + 1.0) * 0.25,
            ];
            for c in 0..4 {
                exp_sum[c] += px[c] as f64;
                exp_min[c] = exp_min[c].min(px[c]);
                exp_max[c] = exp_max[c].max(px[c]);
                f32_pixels.extend_from_slice(&px[c].to_le_bytes());
            }
        }
        let mut src = new_mock_tex(&dev, 4, 4, 2, usage::DEFAULT, 0, f32_pixels, 1);
        let mut dst = new_mock_tex(&dev, 2, 2, 2, usage::DEFAULT, 0, vec![0xCCu8; 2 * 2 * 16], 0);
        let mut srv = new_mock_srv(&mut src, 2);
        let mut rtv = new_mock_rtv(&mut dst, 2);
        let srv_ptr: Object = (&mut *srv as *mut MockView).cast();
        let rtv_ptr: Object = (&mut *rtv as *mut MockView).cast();

        unsafe {
            for (op, expected) in [
                (D3DX10_REDUCTION_SUM, exp_sum.map(|v| v as f32)),
                (D3DX10_REDUCTION_MIN, exp_min),
                (D3DX10_REDUCTION_MAX, exp_max),
            ] {
                let desc = D3dx10ReductionDesc {
                    operation: op,
                    format: 2,
                    width: 4,
                    height: 4,
                };
                let mut red = null_mut();
                assert_eq!(D3DX10CreateReduction(dev_ptr, &desc, &mut red), S_OK);
                assert_eq!(call_apply(red, srv_ptr, rtv_ptr), S_OK);
                assert_eq!(dev.staging_live.get(), 0);
                assert_eq!(src.refs.get(), 1);
                assert_eq!(dst.refs.get(), 1);
                assert_eq!(src.mapped.get(), 0);
                assert_eq!(
                    dev.last_update_box.get(),
                    D3D10_BOX {
                        left: 0,
                        top: 0,
                        front: 0,
                        right: 1,
                        bottom: 1,
                        back: 1,
                    }
                );
                let subs = dst.sub_data.borrow();
                let (off, _, ref buf) = subs[0];
                let got = TexelCodec::from_dxgi(2).unwrap().unpack(&buf[off..off + 16]);
                for c in 0..4 {
                    assert!(
                        (got[c] - expected[c]).abs() < 1e-5,
                        "op={op} ch={c} got={} exp={}",
                        got[c],
                        expected[c]
                    );
                }
                // Neighboring pixel (1, 0) in the 2x2 destination must stay untouched.
                assert!(buf[off + 16..off + 32].iter().all(|&b| b == 0xCC));
                assert_eq!(com_call_release(red), 0);
            }

            // 2. Partial sub-rect (2x2 of 4x4) and oversized (10x10 of 4x4) + zero-dim.
            let desc_sub = D3dx10ReductionDesc {
                operation: D3DX10_REDUCTION_SUM,
                format: 2,
                width: 2,
                height: 2,
            };
            let mut red = null_mut();
            assert_eq!(D3DX10CreateReduction(dev_ptr, &desc_sub, &mut red), S_OK);
            assert_eq!(call_apply(red, srv_ptr, rtv_ptr), S_OK);
            {
                let subs = dst.sub_data.borrow();
                let (off, _, ref buf) = subs[0];
                let got = TexelCodec::from_dxgi(2).unwrap().unpack(&buf[off..off + 16]);
                // Indices (0,0)=0, (1,0)=1, (0,1)=4, (1,1)=5 -> R = -2.0 + -1.5 + 0.0 + 0.5 = -3.0
                assert!((got[0] - (-3.0)).abs() < 1e-5, "subrect R={}", got[0]);
            }
            assert_eq!(com_call_release(red), 0);

            let desc_zero = D3dx10ReductionDesc {
                operation: D3DX10_REDUCTION_MIN,
                format: 2,
                width: 0,
                height: 4,
            };
            assert_eq!(D3DX10CreateReduction(dev_ptr, &desc_zero, &mut red), S_OK);
            assert_eq!(call_apply(red, srv_ptr, rtv_ptr), S_OK);
            {
                let subs = dst.sub_data.borrow();
                let (off, _, ref buf) = subs[0];
                let got = TexelCodec::from_dxgi(2).unwrap().unpack(&buf[off..off + 16]);
                assert_eq!(got[0].to_bits(), 0x7f7f_ffff);
            }
            assert_eq!(com_call_release(red), 0);

            // 3. R8G8B8A8_UNORM SUM clamps at 1.0 (matches UNORM render target saturation).
            let unorm_data: Vec<u8> = vec![
                100, 10, 50, 255,
                200, 20, 60, 255,
            ];
            let mut u_src = new_mock_tex(&dev, 2, 1, 28, usage::STAGING, cpu_access::READ, unorm_data, 1);
            let mut u_dst = new_mock_tex(&dev, 1, 1, 28, usage::STAGING, cpu_access::WRITE, vec![0; 4], 1);
            let mut u_srv = new_mock_srv(&mut u_src, 0); // 0 inherits format from texture
            let mut u_rtv = new_mock_rtv(&mut u_dst, 0);
            let desc_u = D3dx10ReductionDesc {
                operation: D3DX10_REDUCTION_SUM,
                format: 28,
                width: 2,
                height: 1,
            };
            assert_eq!(D3DX10CreateReduction(dev_ptr, &desc_u, &mut red), S_OK);
            assert_eq!(
                call_apply(
                    red,
                    (&mut *u_srv as *mut MockView).cast(),
                    (&mut *u_rtv as *mut MockView).cast(),
                ),
                S_OK
            );
            {
                let subs = u_dst.sub_data.borrow();
                let (off, _, ref buf) = subs[0];
                // R: (100+200)/255 -> clamped 255; G: 30; B: 110; A: clamped 255.
                assert_eq!(&buf[off..off + 4], &[255, 30, 110, 255]);
            }
            assert_eq!(u_src.mapped.get(), 0);
            assert_eq!(u_dst.mapped.get(), 0);
            assert_eq!(com_call_release(red), 0);

            // 4. All-negative R32_FLOAT MAX matches retail FLT_MIN (0x00800000) floor,
            //    while MIN ignores NaN and returns the minimum finite texel.
            let mut r32_data = Vec::new();
            for v in [-5.0f32, f32::NAN, -1.5, -3.0] {
                r32_data.extend_from_slice(&v.to_le_bytes());
            }
            let mut n_src = new_mock_tex(&dev, 2, 2, 41, usage::DEFAULT, 0, r32_data, 0);
            let mut n_dst = new_mock_tex(&dev, 1, 1, 41, usage::DEFAULT, 0, vec![0; 4], 0);
            let mut n_srv = new_mock_srv(&mut n_src, 41);
            let mut n_rtv = new_mock_rtv(&mut n_dst, 41);

            let desc_max = D3dx10ReductionDesc {
                operation: D3DX10_REDUCTION_MAX,
                format: 41,
                width: 2,
                height: 2,
            };
            assert_eq!(D3DX10CreateReduction(dev_ptr, &desc_max, &mut red), S_OK);
            assert_eq!(
                call_apply(
                    red,
                    (&mut *n_srv as *mut MockView).cast(),
                    (&mut *n_rtv as *mut MockView).cast(),
                ),
                S_OK
            );
            {
                let subs = n_dst.sub_data.borrow();
                let (off, _, ref buf) = subs[0];
                let got = f32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]);
                assert_eq!(got.to_bits(), 0x0080_0000);
            }
            assert_eq!(com_call_release(red), 0);

            let desc_min = D3dx10ReductionDesc {
                operation: D3DX10_REDUCTION_MIN,
                format: 41,
                width: 2,
                height: 2,
            };
            assert_eq!(D3DX10CreateReduction(dev_ptr, &desc_min, &mut red), S_OK);
            assert_eq!(
                call_apply(
                    red,
                    (&mut *n_srv as *mut MockView).cast(),
                    (&mut *n_rtv as *mut MockView).cast(),
                ),
                S_OK
            );
            {
                let subs = n_dst.sub_data.borrow();
                let (off, _, ref buf) = subs[0];
                let got = f32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]);
                assert_eq!(got, -5.0);
            }
            assert_eq!(com_call_release(red), 0);
            assert_eq!(dev.refs.get(), 1);
        }
    }

    #[test]
    fn unaligned_pointers_mip_array_slices_and_reentrancy_guard() {
        let mut dev = new_mock_device();
        let dev_ptr: Object = (&mut *dev as *mut MockDevice).cast();

        // Unaligned +1 pDesc, +1 ppReduction, +1 GetDesc, +1 QI riid/ppv.
        let mut desc_raw = [0xAAu8; 18];
        let desc_val = D3dx10ReductionDesc {
            operation: D3DX10_REDUCTION_SUM,
            format: 10, // R16G16B16A16_FLOAT
            width: 2,
            height: 2,
        };
        let mut out_raw = [0xBBu8; 10];
        let mut iid_raw = [0xCCu8; 18];
        let mut qi_out_raw = [0xDDu8; 10];

        unsafe {
            let p_desc = desc_raw.as_mut_ptr().add(1).cast::<D3dx10ReductionDesc>();
            p_desc.write_unaligned(desc_val);
            let p_out = out_raw.as_mut_ptr().add(1).cast::<Object>();

            assert_eq!(D3DX10CreateReduction(dev_ptr, p_desc, p_out), S_OK);
            assert_eq!((out_raw[0], out_raw[9]), (0xBB, 0xBB));
            let red = p_out.read_unaligned();
            assert!(!red.is_null());

            let mut get_raw = [0xEEu8; 18];
            let p_get = get_raw.as_mut_ptr().add(1).cast::<D3dx10ReductionDesc>();
            call_get_desc(red, p_get);
            assert_eq!((get_raw[0], get_raw[17]), (0xEE, 0xEE));
            assert_eq!(p_get.read_unaligned(), desc_val);

            let p_iid = iid_raw.as_mut_ptr().add(1).cast::<Guid>();
            p_iid.write_unaligned(IID_ID3DX10_REDUCTION);
            let p_qi = qi_out_raw.as_mut_ptr().add(1).cast::<Object>();
            assert_eq!(query_interface(red.cast(), p_iid, p_qi), S_OK);
            assert_eq!((qi_out_raw[0], qi_out_raw[9]), (0xDD, 0xDD));
            let qi_obj = p_qi.read_unaligned();
            assert_eq!(qi_obj, red);
            assert_eq!(com_call_release(qi_obj), 1);

            // TEXTURE2DARRAY mip 1, slice 1 (2x2 F16) -> TEXTURE2DARRAY mip 0, slice 2.
            let mut mip1_bytes = Vec::new();
            let codec10 = TexelCodec::from_dxgi(10).unwrap();
            let mut px = [0u8; 16];
            for v in [1.0f32, 2.0, 3.0, 4.0] {
                let n = codec10.pack([v, v * 0.5, 0.25, 1.0], &mut px);
                mip1_bytes.extend_from_slice(&px[..n]);
            }
            let mut src = new_mock_tex(&dev, 4, 4, 10, usage::DEFAULT, 0, vec![0; 4 * 4 * 8], 0);
            src.desc.set(D3D10_TEXTURE2D_DESC {
                width: 4,
                height: 4,
                mip_levels: 2,
                array_size: 2,
                format: 10,
                sample_desc: DXGI_SAMPLE_DESC { count: 1, quality: 0 },
                usage: usage::DEFAULT,
                bind_flags: 0,
                cpu_access_flags: 0,
                misc_flags: 0,
            });
            // Subresources: 0=(m0,s0), 1=(m1,s0), 2=(m0,s1), 3=(m1,s1).
            src.sub_data.replace(vec![
                (0, 32, vec![0; 4 * 32]),
                (0, 16, vec![0; 2 * 16]),
                (0, 32, vec![0; 4 * 32]),
                (0, 16, mip1_bytes),
            ]);
            let mut dst = new_mock_tex(&dev, 1, 1, 10, usage::DEFAULT, 0, vec![0; 8], 0);
            dst.desc.set(D3D10_TEXTURE2D_DESC {
                width: 1,
                height: 1,
                mip_levels: 1,
                array_size: 3,
                format: 10,
                sample_desc: DXGI_SAMPLE_DESC { count: 1, quality: 0 },
                usage: usage::DEFAULT,
                bind_flags: 0,
                cpu_access_flags: 0,
                misc_flags: 0,
            });
            dst.sub_data.replace(vec![
                (0, 8, vec![0; 8]),
                (0, 8, vec![0; 8]),
                (0, 8, vec![0; 8]),
            ]);
            let mut srv = new_mock_srv(&mut src, 10);
            srv.srv_desc = D3D10_SHADER_RESOURCE_VIEW_DESC {
                format: 10,
                view_dimension: D3D10_SRV_DIMENSION_TEXTURE2DARRAY,
                union_words: [1, 1, 1, 1], // mip=1, slice=1
            };
            let mut rtv = new_mock_rtv(&mut dst, 10);
            rtv.rtv_desc = D3D10_RENDER_TARGET_VIEW_DESC {
                format: 10,
                view_dimension: D3D10_RTV_DIMENSION_TEXTURE2DARRAY,
                union_words: [0, 2, 1], // mip=0, slice=2
            };
            let srv_ptr: Object = (&mut *srv as *mut MockView).cast();
            let rtv_ptr: Object = (&mut *rtv as *mut MockView).cast();

            // Arm re-entrancy probe during CopySubresourceRegion: inner Apply must return E_FAIL.
            dev.reenter_reduction.set(red);
            dev.reenter_srv.set(srv_ptr);
            dev.reenter_rtv.set(rtv_ptr);
            assert_eq!(call_apply(red, srv_ptr, rtv_ptr), S_OK);
            assert_eq!(dev.reenter_hr.get(), E_FAIL);
            assert_eq!(dev.last_update_sub.get(), 2);
            {
                let subs = dst.sub_data.borrow();
                let got = codec10.unpack(&subs[2].2[0..8]);
                assert_eq!(got, [10.0, 5.0, 1.0, 4.0]);
            }

            // Failure propagation: CreateTexture2D OOM, non-2D view dim, non-2D resource dim, and Map failure.
            assert!(dev.update_calls.get() >= 1);
            dev.fail_create_tex.set(E_OUTOFMEMORY);
            assert_eq!(call_apply(red, srv_ptr, rtv_ptr), E_OUTOFMEMORY);
            dev.fail_create_tex.set(S_OK);
            assert_eq!(dev.staging_live.get(), 0);
            assert_eq!(src.refs.get(), 1);
            assert_eq!(dst.refs.get(), 1);

            src.dim.set(2); // TEXTURE1D resource dimension
            assert_eq!(call_apply(red, srv_ptr, rtv_ptr), E_INVALIDARG);
            src.dim.set(D3D10_RESOURCE_DIMENSION_TEXTURE2D);

            let mut map_fail_src =
                new_mock_tex(&dev, 2, 2, 10, usage::STAGING, cpu_access::READ, vec![0; 32], 0);
            map_fail_src.fail_map.set(E_FAIL);
            let mut map_fail_srv = new_mock_srv(&mut map_fail_src, 10);
            assert_eq!(
                call_apply(red, (&mut *map_fail_srv as *mut MockView).cast(), rtv_ptr),
                E_FAIL
            );
            assert_eq!(map_fail_src.refs.get(), 1);
            assert_eq!(map_fail_src.mapped.get(), 0);

            srv.srv_desc.view_dimension = 2; // TEXTURE1D
            assert_eq!(call_apply(red, srv_ptr, rtv_ptr), E_INVALIDARG);

            assert_eq!(com_call_release(red), 0);
            assert_eq!(dev.refs.get(), 1);
        }
    }

    #[test]
    fn codec_roundtrip_across_all_24_supported_formats() {
        let formats = [
            2u32, 10, 11, 13, 16, 24, 26, 28, 31, 34, 35, 37, 41, 49, 51, 54, 56, 58, 61, 63, 85,
            86, 87, 88,
        ];
        let sample = [0.75f32, 0.5, 0.25, 1.0];
        let mut buf = [0u8; 16];
        for fmt in formats {
            let codec = TexelCodec::from_dxgi(fmt).expect("format must be supported");
            let n = codec.pack(sample, &mut buf);
            assert_eq!(n, codec.bytes_per_pixel());
            let back = codec.unpack(&buf[..n]);
            for c in 0..codec.components() {
                assert!(
                    (back[c] - sample[c]).abs() < 0.05,
                    "fmt={fmt} ch={c} back={} sample={}",
                    back[c],
                    sample[c]
                );
            }
        }
    }

    #[test]
    fn forged_stale_identities_and_live_header_write_protection() {
        let mut dev = new_mock_device();
        let dev_ptr: Object = (&mut *dev as *mut MockDevice).cast();
        let desc = D3dx10ReductionDesc {
            operation: D3DX10_REDUCTION_SUM,
            format: 28,
            width: 2,
            height: 1,
        };
        let mut src = new_mock_tex(&dev, 2, 1, 28, usage::STAGING, cpu_access::READ, vec![10, 20, 30, 40, 5, 5, 5, 5], 0);
        let mut dst = new_mock_tex(&dev, 1, 1, 28, usage::STAGING, cpu_access::WRITE, vec![0; 4], 0);
        let mut srv = new_mock_srv(&mut src, 28);
        let mut rtv = new_mock_rtv(&mut dst, 28);
        let srv_ptr: Object = (&mut *srv as *mut MockView).cast();
        let rtv_ptr: Object = (&mut *rtv as *mut MockView).cast();

        unsafe {
            let mut red1: Object = null_mut();
            let mut red2: Object = null_mut();
            assert_eq!(D3DX10CreateReduction(dev_ptr, &desc, &mut red1), S_OK);
            assert_eq!(D3DX10CreateReduction(dev_ptr, &desc, &mut red2), S_OK);
            let saved_vtbl = *(red1 as *const usize);
            assert_eq!(saved_vtbl, reduction_vtbl() as usize);

            // Forged identity copying reduction_vtbl() onto the stack must be rejected.
            let mut forged_hdr: usize = saved_vtbl;
            let forged: Object = addr_of_mut!(forged_hdr).cast();
            let mut qi_out: Object = 0x1234usize as Object;
            assert_eq!(com_call_qi(forged, &IID_IUnknown, &mut qi_out), D3DERR_INVALIDCALL);
            assert!(qi_out.is_null());
            assert_eq!(com_call_add_ref(forged), 0);
            assert_eq!(com_call_release(forged), 0);
            let sentinel_desc = D3dx10ReductionDesc {
                operation: 99,
                format: 99,
                width: 99,
                height: 99,
            };
            let mut got_desc = sentinel_desc;
            call_get_desc(forged, &mut got_desc);
            assert_eq!(got_desc, sentinel_desc);
            assert_eq!(call_apply(forged, srv_ptr, rtv_ptr), D3DERR_INVALIDCALL);

            // Prevent writing into live COM headers via Create, QI, GetDesc, or staging Map.
            assert_eq!(
                D3DX10CreateReduction(dev_ptr, &desc, red1.cast::<Object>()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(*(red1 as *const usize), saved_vtbl);
            assert_eq!(dev.refs.get(), 3);

            assert_eq!(com_call_qi(red1, &IID_IUnknown, red1.cast::<Object>()), E_POINTER);
            assert_eq!(com_call_qi(red2, &IID_IUnknown, red1.cast::<Object>()), E_POINTER);
            assert_eq!(*(red1 as *const usize), saved_vtbl);

            call_get_desc(red1, red1.cast::<D3dx10ReductionDesc>());
            call_get_desc(red2, red1.cast::<D3dx10ReductionDesc>());
            assert_eq!(*(red1 as *const usize), saved_vtbl);

            dst.map_override_ptr.set(red1);
            assert_eq!(call_apply(red2, srv_ptr, rtv_ptr), E_FAIL);
            dst.map_override_ptr.set(null_mut());
            assert_eq!(*(red1 as *const usize), saved_vtbl);
            assert_eq!(dst.mapped.get(), 0);

            // Stale identity rejected across all 5 vtable methods after final Release.
            let vtbl_ptr = saved_vtbl as *const usize;
            assert_eq!(com_call_release(red1), 0);
            let mut stale_out: Object = 0x5678usize as Object;
            assert_eq!(
                call_guest8(
                    *vtbl_ptr.add(0),
                    red1 as u64,
                    (&IID_IUnknown as *const Guid) as u64,
                    addr_of_mut!(stale_out) as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT,
                D3DERR_INVALIDCALL
            );
            assert!(stale_out.is_null());
            assert_eq!(
                call_guest8(*vtbl_ptr.add(1), red1 as u64, 0, 0, 0, 0, 0, 0, 0) as u32,
                0
            );
            assert_eq!(
                call_guest8(*vtbl_ptr.add(2), red1 as u64, 0, 0, 0, 0, 0, 0, 0) as u32,
                0
            );
            got_desc = sentinel_desc;
            call_guest8(
                *vtbl_ptr.add(3),
                red1 as u64,
                addr_of_mut!(got_desc) as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            );
            assert_eq!(got_desc, sentinel_desc);
            assert_eq!(
                call_guest8(
                    *vtbl_ptr.add(4),
                    red1 as u64,
                    srv_ptr as u64,
                    rtv_ptr as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT,
                D3DERR_INVALIDCALL
            );

            assert_eq!(com_call_release(red2), 0);
            assert_eq!(dev.refs.get(), 1);
        }
    }

    #[test]
    fn failed_addref_view_retention_and_vtable_revalidation() {
        let mut dev = new_mock_device();
        let dev_ptr: Object = (&mut *dev as *mut MockDevice).cast();
        let desc = D3dx10ReductionDesc {
            operation: D3DX10_REDUCTION_SUM,
            format: 2,
            width: 2,
            height: 2,
        };
        let mut src = new_mock_tex(&dev, 2, 2, 2, usage::DEFAULT, 0, vec![0; 4 * 16], 0);
        let mut dst = new_mock_tex(&dev, 1, 1, 2, usage::DEFAULT, 0, vec![0; 16], 0);
        let mut srv = new_mock_srv(&mut src, 2);
        let mut rtv = new_mock_rtv(&mut dst, 2);
        let srv_ptr: Object = (&mut *srv as *mut MockView).cast();
        let rtv_ptr: Object = (&mut *rtv as *mut MockView).cast();

        unsafe {
            // 1. Failed AddRef (returning 0) on device must reject creation without calling Release.
            let sentinel: Object = 0x9999usize as Object;
            let mut out = sentinel;
            dev.fail_add_ref.set(true);
            assert_eq!(D3DX10CreateReduction(dev_ptr, &desc, &mut out), D3DERR_INVALIDCALL);
            assert_eq!(out, sentinel);
            assert_eq!(dev.release_calls.get(), 0);
            dev.fail_add_ref.set(false);

            let mut red: Object = null_mut();
            assert_eq!(D3DX10CreateReduction(dev_ptr, &desc, &mut red), S_OK);

            // 2. Failed AddRef on SRV / RTV must fail without spurious Release on the failed view.
            srv.fail_add_ref.set(true);
            assert_eq!(call_apply(red, srv_ptr, rtv_ptr), D3DERR_INVALIDCALL);
            assert_eq!(srv.release_calls.get(), 0);
            assert_eq!(rtv.release_calls.get(), 0);
            srv.fail_add_ref.set(false);

            rtv.fail_add_ref.set(true);
            assert_eq!(call_apply(red, srv_ptr, rtv_ptr), D3DERR_INVALIDCALL);
            assert_eq!(srv.refs.get(), 1);
            assert_eq!(srv.release_calls.get(), 1);
            assert_eq!(rtv.release_calls.get(), 0);
            rtv.fail_add_ref.set(false);

            // 3. Retain srv/rtv across CopySubresourceRegion even when caller drops rtv ref in-flight.
            dev.observe_srv.set(&mut *srv as *mut MockView);
            dev.observe_rtv.set(&mut *rtv as *mut MockView);
            dev.drop_rtv_caller_ref_in_copy.set(true);
            assert_eq!(call_apply(red, srv_ptr, rtv_ptr), S_OK);
            assert_eq!(dev.observed_srv_refs_in_copy.get(), 2);
            assert_eq!(dev.observed_rtv_refs_in_copy.get(), 2);
            assert_eq!(dev.last_copy_dst_xyz.get(), (0, 0, 0));
            assert_eq!(dev.last_copy_src_sub.get(), 0);
            assert_eq!(dev.last_copy_src_box.get(), 0);
            assert_eq!(srv.refs.get(), 1);
            assert_eq!(rtv.refs.get(), 0); // caller ref dropped in callback; Apply released its pin on exit
            rtv.refs.set(1);
            dev.observe_srv.set(null_mut());
            dev.observe_rtv.set(null_mut());

            // 4. Revalidate copy_region after CreateTexture2D callback mutates device vtable.
            let mut local_dev_vt = [0usize; 74];
            std::ptr::copy_nonoverlapping(mock_dev_vtbl(), local_dev_vt.as_mut_ptr(), 74);
            dev.vtbl = local_dev_vt.as_ptr();
            dev.copy_calls.set(0);
            dev.corrupt_dev_copy_in_create.set(local_dev_vt.as_mut_ptr());
            assert_eq!(call_apply(red, srv_ptr, rtv_ptr), D3DERR_INVALIDCALL);
            assert_eq!(dev.copy_calls.get(), 0);
            assert_eq!(dev.staging_live.get(), 0);
            assert_eq!(srv.refs.get(), 1);
            assert_eq!(rtv.refs.get(), 1);
            dev.vtbl = mock_dev_vtbl();

            // 5. Revalidate rtv_get_desc after CopySubresourceRegion mutates RTV vtable.
            let mut local_rtv_vt = [0usize; 9];
            std::ptr::copy_nonoverlapping(mock_rtv_vtbl(), local_rtv_vt.as_mut_ptr(), 9);
            rtv.vtbl = local_rtv_vt.as_ptr();
            rtv.get_desc_calls.set(0);
            dev.corrupt_rtv_desc_in_copy.set(local_rtv_vt.as_mut_ptr());
            assert_eq!(call_apply(red, srv_ptr, rtv_ptr), D3DERR_INVALIDCALL);
            assert_eq!(rtv.get_desc_calls.get(), 0);
            assert_eq!(dev.staging_live.get(), 0);
            assert_eq!(srv.refs.get(), 1);
            assert_eq!(rtv.refs.get(), 1);
            rtv.vtbl = mock_rtv_vtbl();

            assert_eq!(com_call_release(red), 0);
            assert_eq!(dev.refs.get(), 1);
        }
    }

    #[test]
    fn reentrant_release_non_resurrection_and_unlocked_final_release() {
        let mut dev = new_mock_device();
        let dev_ptr: Object = (&mut *dev as *mut MockDevice).cast();
        let desc = D3dx10ReductionDesc {
            operation: D3DX10_REDUCTION_SUM,
            format: 2,
            width: 2,
            height: 1,
        };
        let mut px = Vec::new();
        for v in [1.5f32, 2.5, 3.5, 4.5, 0.5, 1.5, 2.5, 3.5] {
            px.extend_from_slice(&v.to_le_bytes());
        }
        let mut src = new_mock_tex(&dev, 2, 1, 2, usage::DEFAULT, 0, px, 0);
        let mut dst = new_mock_tex(&dev, 1, 1, 2, usage::DEFAULT, 0, vec![0; 16], 0);
        let mut srv = new_mock_srv(&mut src, 2);
        let mut rtv = new_mock_rtv(&mut dst, 2);
        let srv_ptr: Object = (&mut *srv as *mut MockView).cast();
        let rtv_ptr: Object = (&mut *rtv as *mut MockView).cast();

        unsafe {
            // 1. Reentrant Release to 0 inside CopySubresourceRegion:
            //    - non-resurrection (AddRef==0, QI/Apply==D3DERR_INVALIDCALL, GetDesc no-op)
            //    - Apply's Arc pin keeps Reduction & device alive until Apply completes
            //    - Final device Release runs after Apply returns, outside all locks.
            let mut red: Object = null_mut();
            assert_eq!(D3DX10CreateReduction(dev_ptr, &desc, &mut red), S_OK);
            assert_eq!(dev.refs.get(), 2);
            dev.reenter_release_red.set(red);
            dev.reenter_srv.set(srv_ptr);
            dev.reenter_rtv.set(rtv_ptr);
            assert_eq!(call_apply(red, srv_ptr, rtv_ptr), S_OK);
            assert_eq!(dev.reenter_release_ret.get(), 0);
            assert_eq!(dev.reenter_dev_refs_after_release.get(), 2);
            assert_eq!(dev.reenter_addref_ret.get(), 0);
            assert_eq!(dev.reenter_qi_hr.get(), D3DERR_INVALIDCALL);
            assert!(!dev.reenter_getdesc_wrote.get());
            assert_eq!(dev.reenter_apply_hr.get(), D3DERR_INVALIDCALL);
            assert_eq!(dev.refs.get(), 1);
            {
                let subs = dst.sub_data.borrow();
                let got = TexelCodec::from_dxgi(2).unwrap().unpack(&subs[0].2[0..16]);
                assert_eq!(got, [2.0, 4.0, 6.0, 8.0]);
            }

            // 2. Final Release outside locks: reentering D3DX10CreateReduction inside
            //    device->Release() must succeed without deadlocking LIVE_REDUCTIONS.
            let mut red2: Object = null_mut();
            assert_eq!(D3DX10CreateReduction(dev_ptr, &desc, &mut red2), S_OK);
            dev.recreate_on_release.set(true);
            assert_eq!(com_call_release(red2), 0);
            assert_eq!(dev.recreate_hr.get(), S_OK);
            let recreated = dev.recreated_red.replace(null_mut());
            assert!(!recreated.is_null());
            assert_eq!(dev.refs.get(), 2);
            assert_eq!(com_call_release(recreated), 0);
            assert_eq!(dev.refs.get(), 1);
        }
    }

    #[test]
    fn staging_size_bound_format_mismatch_typeless_and_cube_rejection() {
        let mut dev = new_mock_device();
        let dev_ptr: Object = (&mut *dev as *mut MockDevice).cast();
        let desc = D3dx10ReductionDesc {
            operation: D3DX10_REDUCTION_SUM,
            format: 2,
            width: 4,
            height: 4,
        };

        unsafe {
            let mut red: Object = null_mut();
            assert_eq!(D3DX10CreateReduction(dev_ptr, &desc, &mut red), S_OK);

            // 1. Oversized staging texture (8192x8192 RGBA32F = 1 GiB > 256 MiB)
            //    must be rejected BEFORE CreateTexture2D is called.
            let mut huge_src = new_mock_tex(&dev, 1, 1, 2, usage::DEFAULT, 0, vec![0; 16], 0);
            let mut hd = huge_src.desc.get();
            hd.width = 8192;
            hd.height = 8192;
            huge_src.desc.set(hd);
            let mut dst = new_mock_tex(&dev, 1, 1, 2, usage::DEFAULT, 0, vec![0; 16], 0);
            let mut huge_srv = new_mock_srv(&mut huge_src, 2);
            let mut rtv = new_mock_rtv(&mut dst, 2);
            dev.create_tex_calls.set(0);
            assert_eq!(
                call_apply(
                    red,
                    (&mut *huge_srv as *mut MockView).cast(),
                    (&mut *rtv as *mut MockView).cast(),
                ),
                E_OUTOFMEMORY
            );
            assert_eq!(dev.create_tex_calls.get(), 0);

            // 2. Mismatched view/texture format sizes must be rejected (source & dest).
            let mut r8_src = new_mock_tex(&dev, 2, 2, 61, usage::DEFAULT, 0, vec![1, 2, 3, 4], 0);
            let mut bad_srv = new_mock_srv(&mut r8_src, 2); // 16 bpp view over 1 bpp texture
            assert_eq!(
                call_apply(
                    red,
                    (&mut *bad_srv as *mut MockView).cast(),
                    (&mut *rtv as *mut MockView).cast(),
                ),
                E_INVALIDARG
            );

            let mut good_src = new_mock_tex(&dev, 1, 1, 2, usage::DEFAULT, 0, vec![0; 16], 0);
            let mut good_srv = new_mock_srv(&mut good_src, 2);
            let mut r8_dst = new_mock_tex(&dev, 1, 1, 61, usage::DEFAULT, 0, vec![0], 0);
            let mut bad_rtv = new_mock_rtv(&mut r8_dst, 2); // 16 bpp RTV over 1 bpp texture
            assert_eq!(
                call_apply(
                    red,
                    (&mut *good_srv as *mut MockView).cast(),
                    (&mut *bad_rtv as *mut MockView).cast(),
                ),
                E_INVALIDARG
            );

            // 3. Valid same-family typeless cast (R8G8B8A8_TYPELESS -> R8G8B8A8_UNORM) works.
            let mut tl_src = new_mock_tex(
                &dev,
                2,
                1,
                27, // R8G8B8A8_TYPELESS
                usage::DEFAULT,
                0,
                vec![50, 60, 70, 255, 10, 20, 30, 255],
                0,
            );
            let mut tl_dst = new_mock_tex(&dev, 1, 1, 27, usage::DEFAULT, 0, vec![0; 4], 0);
            let mut tl_srv = new_mock_srv(&mut tl_src, 28); // R8G8B8A8_UNORM
            let mut tl_rtv = new_mock_rtv(&mut tl_dst, 28);
            let desc_u8 = D3dx10ReductionDesc {
                operation: D3DX10_REDUCTION_SUM,
                format: 28,
                width: 2,
                height: 1,
            };
            let mut red_u8: Object = null_mut();
            assert_eq!(D3DX10CreateReduction(dev_ptr, &desc_u8, &mut red_u8), S_OK);
            assert_eq!(
                call_apply(
                    red_u8,
                    (&mut *tl_srv as *mut MockView).cast(),
                    (&mut *tl_rtv as *mut MockView).cast(),
                ),
                S_OK
            );
            {
                let subs = tl_dst.sub_data.borrow();
                assert_eq!(&subs[0].2[0..4], &[60, 80, 100, 255]);
            }
            assert_eq!(com_call_release(red_u8), 0);

            // 4. Unverified cube SRV dimensions (9, 10) and MISC_TEXTURECUBE flag rejected.
            for cube_dim in [9u32, 10u32] {
                good_srv.srv_desc.view_dimension = cube_dim;
                assert_eq!(
                    call_apply(
                        red,
                        (&mut *good_srv as *mut MockView).cast(),
                        (&mut *rtv as *mut MockView).cast(),
                    ),
                    E_INVALIDARG
                );
            }
            good_srv.srv_desc.view_dimension = D3D10_SRV_DIMENSION_TEXTURE2DARRAY;
            good_srv.srv_desc.union_words = [0, 1, 0, 6];
            let mut cd = good_src.desc.get();
            cd.array_size = 6;
            cd.misc_flags = D3D10_RESOURCE_MISC_TEXTURECUBE;
            good_src.desc.set(cd);
            assert_eq!(
                call_apply(
                    red,
                    (&mut *good_srv as *mut MockView).cast(),
                    (&mut *rtv as *mut MockView).cast(),
                ),
                E_INVALIDARG
            );

            assert_eq!(com_call_release(red), 0);
            assert_eq!(dev.refs.get(), 1);
        }
    }

    #[test]
    fn bounded_live_registry_cap() {
        let mut dev = new_mock_device();
        let dev_ptr: Object = (&mut *dev as *mut MockDevice).cast();
        let desc = D3dx10ReductionDesc {
            operation: D3DX10_REDUCTION_SUM,
            format: 41,
            width: 1,
            height: 1,
        };
        unsafe {
            let remaining = MAX_LIVE_REDUCTIONS.saturating_sub(live_reductions().len());
            let mut created = Vec::with_capacity(remaining);
            for _ in 0..remaining {
                let mut obj: Object = null_mut();
                assert_eq!(D3DX10CreateReduction(dev_ptr, &desc, &mut obj), S_OK);
                created.push(obj);
            }
            let sentinel: Object = 0x4242usize as Object;
            let mut overflow_out = sentinel;
            let refs_before = dev.refs.get();
            assert_eq!(
                D3DX10CreateReduction(dev_ptr, &desc, &mut overflow_out),
                E_OUTOFMEMORY
            );
            assert_eq!(overflow_out, sentinel);
            assert_eq!(dev.refs.get(), refs_before);

            for obj in created {
                assert_eq!(com_call_release(obj), 0);
            }
            assert_eq!(dev.refs.get(), 1);

            let mut after: Object = null_mut();
            assert_eq!(D3DX10CreateReduction(dev_ptr, &desc, &mut after), S_OK);
            assert_eq!(com_call_release(after), 0);
            assert_eq!(dev.refs.get(), 1);
        }
    }

    #[test]
    fn real_d3d10_device_end_to_end_when_gpu_available() {
        unsafe {
            let mut dev: Object = null_mut();
            if D3D10CreateDevice(null_mut(), 0, null_mut(), 0, 29, &mut dev) != S_OK || dev.is_null() {
                return;
            }
            let create_tex2d = checked_method(dev, SLOT_DEV_CREATE_TEXTURE2D).unwrap();
            let create_srv = checked_method(dev, 75).unwrap();
            let create_rtv = checked_method(dev, 76).unwrap();
            let copy_region = checked_method(dev, SLOT_DEV_COPY_SUBRESOURCE_REGION).unwrap();

            let src_pixels: [[f32; 4]; 4] = [
                [1.0, 2.0, -3.0, 0.5],
                [4.0, -1.0, 5.0, 1.5],
                [2.0, 6.0, 1.0, 2.0],
                [3.0, 3.0, 7.0, 4.0],
            ];
            let src_desc = D3D10_TEXTURE2D_DESC {
                width: 2,
                height: 2,
                mip_levels: 1,
                array_size: 1,
                format: 2,
                sample_desc: DXGI_SAMPLE_DESC { count: 1, quality: 0 },
                usage: usage::DEFAULT,
                bind_flags: bind_flag::SHADER_RESOURCE,
                cpu_access_flags: 0,
                misc_flags: 0,
            };
            let init = crate::misc::d3d10core::D3D10_SUBRESOURCE_DATA {
                sys_mem: src_pixels.as_ptr().cast(),
                sys_mem_pitch: 32,
                sys_mem_slice_pitch: 64,
            };
            let mut src_tex: Object = null_mut();
            assert_eq!(
                call_guest8(
                    create_tex2d,
                    dev as u64,
                    addr_of!(src_desc) as u64,
                    addr_of!(init) as u64,
                    addr_of_mut!(src_tex) as u64,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT,
                S_OK
            );
            let mut srv: Object = null_mut();
            assert_eq!(
                call_guest8(
                    create_srv,
                    dev as u64,
                    src_tex as u64,
                    0,
                    addr_of_mut!(srv) as u64,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT,
                S_OK
            );

            let dst_desc = D3D10_TEXTURE2D_DESC {
                width: 1,
                height: 1,
                mip_levels: 1,
                array_size: 1,
                format: 2,
                sample_desc: DXGI_SAMPLE_DESC { count: 1, quality: 0 },
                usage: usage::DEFAULT,
                bind_flags: bind_flag::RENDER_TARGET,
                cpu_access_flags: 0,
                misc_flags: 0,
            };
            let mut dst_tex: Object = null_mut();
            assert_eq!(
                call_guest8(
                    create_tex2d,
                    dev as u64,
                    addr_of!(dst_desc) as u64,
                    0,
                    addr_of_mut!(dst_tex) as u64,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT,
                S_OK
            );
            let mut rtv: Object = null_mut();
            assert_eq!(
                call_guest8(
                    create_rtv,
                    dev as u64,
                    dst_tex as u64,
                    0,
                    addr_of_mut!(rtv) as u64,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT,
                S_OK
            );

            let stage_desc = D3D10_TEXTURE2D_DESC {
                usage: usage::STAGING,
                bind_flags: 0,
                cpu_access_flags: cpu_access::READ,
                ..dst_desc
            };
            let mut stage_tex: Object = null_mut();
            assert_eq!(
                call_guest8(
                    create_tex2d,
                    dev as u64,
                    addr_of!(stage_desc) as u64,
                    0,
                    addr_of_mut!(stage_tex) as u64,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT,
                S_OK
            );

            for (op, expected) in [
                (D3DX10_REDUCTION_SUM, [10.0f32, 10.0, 10.0, 8.0]),
                (D3DX10_REDUCTION_MIN, [1.0f32, -1.0, -3.0, 0.5]),
                (D3DX10_REDUCTION_MAX, [4.0f32, 6.0, 7.0, 4.0]),
            ] {
                let desc = D3dx10ReductionDesc {
                    operation: op,
                    format: 2,
                    width: 2,
                    height: 2,
                };
                let mut red = null_mut();
                assert_eq!(D3DX10CreateReduction(dev, &desc, &mut red), S_OK);
                assert_eq!(call_apply(red, srv, rtv), S_OK);

                call_guest9(
                    copy_region,
                    [
                        dev as u64,
                        stage_tex as u64,
                        0,
                        0,
                        0,
                        0,
                        dst_tex as u64,
                        0,
                        0,
                    ],
                )
                .unwrap();
                let (mapped, _g) = map_tex2d(stage_tex, 0, map_type::READ).unwrap();
                let got = mapped.data.cast::<[f32; 4]>().read_unaligned();
                assert_eq!(got, expected, "real D3D10 op={op}");
                drop(_g);
                assert_eq!(com_call_release(red), 0);
            }

            assert_eq!(com_call_release(stage_tex), 0);
            assert_eq!(com_call_release(rtv), 0);
            assert_eq!(com_call_release(dst_tex), 0);
            assert_eq!(com_call_release(srv), 0);
            assert_eq!(com_call_release(src_tex), 0);
            assert_eq!(com_call_release(dev), 0);
        }
    }
}
