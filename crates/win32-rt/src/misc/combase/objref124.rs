//! Verified guest-local retail Windows 10 x64 `combase.dll` in-memory `OBJREF`
//! and local `OXID_INFO` marshaling exports replacing Wine 12 stub entries in
//! `db/wine12_exports.tsv`:
//! - `InternalMarshalObjRef`
//! - `InternalFillLocalOXIDInfo`
//! - `InternalCompleteObjRef`
//! - `InternalUnmarshalObjRef`
//! - `InternalReleaseMarshalObjRef`
//! - `InternalFreeObjRef`
//!
//! # Static binary & PDB evidence
//! Inspected statically via `xcrun llvm-objdump -d --x86-asm-syntax=intel` and
//! MSF `S_PUB32` public symbols from official Microsoft Symbol Server builds:
//! - Retail x64 `combase.dll` `10.0.10240.16384`
//!   (SHA-256 `0024eef8897e104a92580a5c7534248c1e89a7934535531d06897b5ccee5ac09`,
//!    `combase.pdb` SHA-256 `bed589f4ba82761a893764e1ccf51c34b26af7d78d2e8743692cae2c72cdbafc`):
//!   - `InternalMarshalObjRef` (ord `412`, RVA `0xccfe0` ->
//!     `?MarshalObjRef@@YAJAEAUtagOBJREF@@AEBU_GUID@@PEAXKK2@Z` RVA `0x47be4` ->
//!     `CStdMarshal::MarshalObjRef` RVA `0x6bb50`):
//!     `HRESULT WINAPI InternalMarshalObjRef(OBJREF *pObjRef, REFIID riid, LPVOID pv, DWORD mshlflags, DWORD dwDestCtx, LPVOID pvDestCtx)`.
//!     Populates 88-byte (`0x58`) in-memory `tagOBJREF` (`RoGetAgileReference`
//!     `0x45d11: lea r8d, [rdx + 0x58]`), sets `cPublicRefs = 0` when
//!     `mshlflags & 3 != 0` (`0x6bbb3`, `0x6caef`) else `5` (`0x6bbc7`), and
//!     stores a refcounted local `OXIDEntry` reference at `+0x40`.
//!   - `InternalFillLocalOXIDInfo` (ord `400`, RVA `0xac360` ->
//!     `?FillLocalOXIDInfo@@YAJAEBUtagOBJREF@@AEAUtagOXID_INFO@@@Z` RVA `0xac2cc`):
//!     `HRESULT WINAPI InternalFillLocalOXIDInfo(const OBJREF *pObjRef, OXID_INFO *pOxidInfo)`.
//!     Extracts `OXIDEntry` via `GetOXIDFromObjRef` (`0x91c70`: `+0x40` for
//!     `OBJREF_STANDARD (1)`, `+0x50` for `OBJREF_HANDLER (2)`, `+0x48` for
//!     `OBJREF_EXTENDED (8)`), populates 64-byte (`0x40`) `tagOXID_INFO` via
//!     `OXIDEntry::FillOXID_INFO` (`0x64de0`: `dwTid` from `GetCurrentApartmentId`
//!     `0x8adc0` -> TID for STA / `0` for MTA, `dwPid = GetCurrentProcessId()`,
//!     `dwAuthnHint = gAuthnLevel (1)`, `version = 5.7` (`0x0007_0005`,
//!     `MakeServerEntry` `0x4384a`), `ipidRemUnknown`, `dwFlags & 0x1f00_0000`,
//!     `guidProcessIdentifier = CoGetProcessIdentifier()`), and allocates
//!     `pOxidInfo->psa` via `CopyStringArray` (`0x2a1d8` ->
//!     `HeapAlloc(g_hHeap, 0, size)` at `0x2a242..0x2a24e`).
//!   - `InternalCompleteObjRef` (ord `396`, RVA `0xace30` ->
//!     `?CompleteObjRef@@YAJAEAUtagOBJREF@@AEBUtagOXID_INFO@@AEBU_GUID@@PEAH@Z` RVA `0xace3c`):
//!     `HRESULT WINAPI InternalCompleteObjRef(OBJREF *pObjRef, const OXID_INFO *pOxidInfo, REFIID riid, BOOL *pfLocal)`.
//!     Requires COM initialized (`InitChannelIfNecessary` `0xace60`), writes
//!     `signature = 0x574f454d` (`'MEOW'`), `flags = 1` (`OBJREF_STANDARD`),
//!     `iid = *riid`, resolves/creates machine-local `OXIDEntry` for
//!     `pObjRef->u_standard.std.oxid` (`+0x20`) and `pOxidInfo` via
//!     `COXIDTable::FindOrCreateMachineLocalOXIDEntry` (`0x438f4`), writes the
//!     refcounted `OXIDEntry` handle to `pObjRef + 0x40`, and sets
//!     `*pfLocal = (resolved == local_oxid) ? TRUE : FALSE` (`0xaced8..0xacee9`).
//!   - `InternalUnmarshalObjRef` (ord `423`, RVA `0x152ed0` ->
//!     `?UnmarshalObjRef@@YAJAEAUtagOBJREF@@W4EffectiveUnmarshalingPolicy@@PEAPEAXH@Z` RVA `0x9311c` ->
//!     `CStdMarshal::UnmarshalObjRef` RVA `0x6a990`):
//!     `HRESULT WINAPI InternalUnmarshalObjRef(OBJREF *pObjRef, void **ppv, BOOL fBypassActLock)`.
//!     Validates `signature`, `flags` (`FindStdMarshal` `0x8e192..0x8e233`), and
//!     `OXIDEntry`, resolves the marshaled object for `pObjRef->iid`, consumes
//!     normal (`cPublicRefs != 0`) packets while preserving `TABLESTRONG`
//!     (`cPublicRefs == 0`) packets, and returns a caller-owned interface pointer.
//!   - `InternalReleaseMarshalObjRef` (ord `416`, RVA `0xc4650` ->
//!     `?ReleaseMarshalObjRef@@YAJAEAUtagOBJREF@@W4EffectiveUnmarshalingPolicy@@@Z` RVA `0x91ab0`):
//!     `HRESULT WINAPI InternalReleaseMarshalObjRef(OBJREF *pObjRef)`.
//!     Rejects `OBJREF_CUSTOM (4)` (`0x91ac2..0x91acb -> 0x13cde0: 0x8001011d`)
//!     and malformed `OBJREF`s with `RPC_E_INVALID_OBJREF`, releases live marshal
//!     state outside internal locks, and maps already-disconnected local IPIDs
//!     (`CO_E_OBJNOTCONNECTED`) to `S_OK` (`0x91c1a..0x91c25`).
//!   - `InternalFreeObjRef` (ord `401`, RVA `0xcd5b0` ->
//!     `?FreeObjRef@@YAXAEAUtagOBJREF@@@Z` RVA `0x9be58`):
//!     `void WINAPI InternalFreeObjRef(OBJREF *pObjRef)`.
//!     Decrements the `OXIDEntry` reference at `+0x40`/`+0x50`/`+0x48` when
//!     `flags & 0xb != 0` (`OXIDEntry::DecRefCnt` `0x64e50`) without releasing
//!     the marshaled interface itself.
//! - Retail x64 `ole32.dll` `10.0.10240.17738`
//!   (SHA-256 `25a283224c55fcfb77b0a271d1817e7f5c22340b9e320abd555b004860d3e0bb`):
//!   - Confirmed 88-byte (`0x58`) `tagOBJREF` and 64-byte (`0x40`) `tagOXID_INFO`
//!     stack layouts, `STDOBJREF` at `objref + 0x18`, `HeapFree(GetProcessHeap(), 0, oxid_info.psa)`
//!     ownership (`0x9d10..0x9d1d`, `0xba2d..0xba3a`, `0x644e2..0x644f0`), and
//!     full drag-drop WIP call sequences at `0x9cc8..0x9d33` (`RevokeDragDrop`),
//!     `0xb9a3..0xba40` (`RegisterDragDrop`), `0x635d7..0x636c5`, and
//!     `0x6447e..0x6450e`.
//! - Retail x64 `combase.dll` `10.0.26100.863`
//!   (SHA-256 `cb97ee199cc1f7f615ef433e33e728c7a21718c681d65e4d0cd7fa77a4c837d2`):
//!   - Retired the five HRESULT exports to `CO_E_NOT_SUPPORTED` (`0x192140`) and
//!     `InternalFreeObjRef` to `ret` (`0x00007780`); we implement the live Win10
//!     contract verified above, pairing directly with `comwin110.rs`.
//!
//! # Parent wiring
//! - `crates/win32-rt/src/misc/combase.rs`:
//!   - `pub(super) mod objref124;`
//!   - `pub use objref124::{InternalCompleteObjRef, InternalFillLocalOXIDInfo, InternalFreeObjRef, InternalMarshalObjRef, InternalReleaseMarshalObjRef, InternalUnmarshalObjRef};`
//!   - `// @exports InternalCompleteObjRef InternalFillLocalOXIDInfo InternalFreeObjRef`
//!   - `// @exports InternalMarshalObjRef InternalReleaseMarshalObjRef InternalUnmarshalObjRef`
//!   - In `retire_apartment(id)`: `objref124::uninitialize(id);`
//! - `crates/win32-rt/src/misc/combase/interface.rs`:
//!   - In `disconnect(...)`: right next to `super::cleanup58::notify_disconnect(apartment, identity.as_usize());` add
//!     `super::objref124::notify_disconnect(apartment, identity.as_usize());`
//!
//! # Scope and limitations
//! - Process-local standard `OBJREF` marshaling and machine-local `OXIDEntry`
//!   handle tracking; no cross-process RPCSS/OXID resolution, out-of-proc proxy
//!   creation, `MSHCTX_DIFFERENTMACHINE`, or `MSHLFLAGS_TABLEWEAK` rundown.
//! - Uses opaque non-zero 64-bit `OXIDEntry` handles (never raw host pointers)
//!   inside guest-accessible `tagOBJREF` memory so forged or freed `OBJREF`
//!   buffers cannot trigger invalid dereferences or use-after-free.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    current_apartment_id, interface, ApartmentId, CoGetProcessIdentifier, IID_INoMarshal,
    CO_E_NOTINITIALIZED, CO_E_NOT_SUPPORTED,
};
use crate::com::{ComPtr, Guid, IID_IAgileObject, IID_IUnknown};
use crate::misc::oleaut32::marshal::check;
use crate::types::{
    BOOL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, FALSE, HRESULT, S_OK, TRUE,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

const RPC_E_INVALID_OBJREF: HRESULT = 0x8001_011du32 as i32;
const RPC_E_WRONG_THREAD: HRESULT = 0x8001_010eu32 as i32;
const CO_E_OBJNOTCONNECTED: HRESULT = 0x8004_01fdu32 as i32;

const MSHCTX_LOCAL: u32 = 0;
const MSHCTX_NOSHAREDMEM: u32 = 1;
const MSHCTX_DIFFERENTMACHINE: u32 = 2;
const MSHCTX_INPROC: u32 = 3;
const MSHCTX_CROSSCTX: u32 = 4;

const MSHLFLAGS_TABLESTRONG: u32 = 1;
const MSHLFLAGS_TABLEWEAK: u32 = 2;
const MSHLFLAGS_NOPING: u32 = 4;

const OBJREF_SIGNATURE: u32 = 0x574f_454d; // 'MEOW'
const OBJREF_STANDARD: u32 = 1;
const OBJREF_HANDLER: u32 = 2;
const OBJREF_CUSTOM: u32 = 4;
const OBJREF_EXTENDED: u32 = 8;

const SORF_NOPING: u32 = 0x1000;
const NORMAL_EXT_REFS: u32 = 5;

const RPC_C_AUTHN_LEVEL_NONE: u32 = 1;
const COM_VERSION_MAJOR: u16 = 5;
const COM_VERSION_MINOR: u16 = 7;
const OXID_FLAGS_MASK: u32 = 0x1f00_0000;
/// `OXIDF_MTASERVER` bit in `OXIDEntry::dwFlags` (within `0x1f00_0000` mask).
const OXIDF_MTASERVER: u32 = 0x0100_0000;
/// `OXIDF_STASERVER` bit in `OXIDEntry::dwFlags` (within `0x1f00_0000` mask).
const OXIDF_STASERVER: u32 = 0x0200_0000;

/// Distinguishing prefix for opaque `OXIDEntry` handles written into `tagOBJREF`.
const OXID_HANDLE_TAG: u64 = 0x4f58_0000_0000_0000;
/// Cap on simultaneously retained external (non-local-apartment) OXID entries.
const MAX_EXTERNAL_OXIDS: usize = 65_536;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct StdObjRef {
    flags: u32,
    c_public_refs: u32,
    oxid: u64,
    oid: u64,
    ipid: Guid,
}

const _: () = {
    assert!(size_of::<StdObjRef>() == 0x28);
    assert!(offset_of!(StdObjRef, flags) == 0x00);
    assert!(offset_of!(StdObjRef, c_public_refs) == 0x04);
    assert!(offset_of!(StdObjRef, oxid) == 0x08);
    assert!(offset_of!(StdObjRef, oid) == 0x10);
    assert!(offset_of!(StdObjRef, ipid) == 0x18);
};

/// Win64 retail in-memory `tagOBJREF` (`0x58` = 88 bytes).
/// For `OBJREF_STANDARD` (`flags == 1`), `+0x40` stores the refcounted
/// `OXIDEntry` handle; for `OBJREF_EXTENDED` (`flags == 8`), `+0x48`; for
/// `OBJREF_HANDLER` (`flags == 2`), `+0x50`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct ObjRefMem {
    signature: u32,
    flags: u32,
    iid: Guid,
    std: StdObjRef,
    oxid_entry: u64,
    tail: [u8; 16],
}

const OBJREF_SIZE: usize = size_of::<ObjRefMem>();
const _: () = {
    assert!(OBJREF_SIZE == 0x58);
    assert!(offset_of!(ObjRefMem, signature) == 0x00);
    assert!(offset_of!(ObjRefMem, flags) == 0x04);
    assert!(offset_of!(ObjRefMem, iid) == 0x08);
    assert!(offset_of!(ObjRefMem, std) == 0x18);
    assert!(offset_of!(ObjRefMem, oxid_entry) == 0x40);
    assert!(offset_of!(ObjRefMem, tail) == 0x48);
};

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct OxidInfo {
    dw_tid: u32,
    dw_pid: u32,
    dw_authn_hint: u32,
    version_major: u16,
    version_minor: u16,
    ipid_rem_unknown: Guid,
    dw_flags: u32,
    _pad: u32,
    psa: *mut u8,
    guid_process_id: Guid,
}

const _: () = {
    assert!(size_of::<OxidInfo>() == 0x40);
    assert!(offset_of!(OxidInfo, dw_tid) == 0x00);
    assert!(offset_of!(OxidInfo, dw_pid) == 0x04);
    assert!(offset_of!(OxidInfo, dw_authn_hint) == 0x08);
    assert!(offset_of!(OxidInfo, version_major) == 0x0c);
    assert!(offset_of!(OxidInfo, version_minor) == 0x0e);
    assert!(offset_of!(OxidInfo, ipid_rem_unknown) == 0x10);
    assert!(offset_of!(OxidInfo, dw_flags) == 0x20);
    assert!(offset_of!(OxidInfo, psa) == 0x28);
    assert!(offset_of!(OxidInfo, guid_process_id) == 0x30);
};

#[derive(Clone)]
struct OxidRecord {
    oxid: u64,
    /// `Some(apt)` for a live local apartment OXID; `None` once retired or for
    /// external/foreign OXIDs created by `InternalCompleteObjRef`.
    apartment: Option<ApartmentId>,
    /// True if this OXID was ever owned by a local apartment in this process
    /// (remains true even if retired while an `OBJREF` still holds a ref).
    local_process: bool,
    ref_count: u32,
    dw_tid: u32,
    dw_pid: u32,
    dw_authn_hint: u32,
    version_major: u16,
    version_minor: u16,
    ipid_rem_unknown: Guid,
    dw_flags: u32,
    guid_process_id: Guid,
}

struct ObjectIdEntry {
    oid: u64,
    packets: usize,
}

struct MarshalEntry {
    owner: ApartmentId,
    canonical: usize,
    agile: bool,
    iid: Guid,
    std: StdObjRef,
    identity: Arc<ComPtr>,
}

struct ObjRefState {
    next_oxid_seq: u64,
    next_oid: u64,
    /// Opaque `handle -> OxidRecord`.
    oxids_by_handle: HashMap<u64, OxidRecord>,
    // Only a published packet owns a reference. A copied guest header or
    // repeated free of a read-only packet must not consume another ref.
    packets: HashMap<usize, (u64, StdObjRef)>,
    /// Active local apartment -> `handle`.
    local_by_apt: HashMap<ApartmentId, u64>,
    /// Lookup index `(oxid, dw_pid) -> handle` for live OXIDs.
    oxid_by_key: HashMap<(u64, u32), u64>,
    /// Count of non-apartment external OXIDs currently live.
    external_oxid_count: usize,
    /// Active marshaled entries keyed by unique `IPID`.
    entries: HashMap<Guid, MarshalEntry>,
    /// Shared `OID` per `(ApartmentId, canonical IUnknown)`.
    objects: HashMap<(ApartmentId, usize), ObjectIdEntry>,
}

impl ObjRefState {
    fn new() -> Self {
        Self {
            next_oxid_seq: 1,
            next_oid: 1,
            oxids_by_handle: HashMap::new(),
            packets: HashMap::new(),
            local_by_apt: HashMap::new(),
            oxid_by_key: HashMap::new(),
            external_oxid_count: 0,
            entries: HashMap::new(),
            objects: HashMap::new(),
        }
    }

    fn alloc_oxid_ids(&mut self) -> (u64, u64) {
        let seq = self.next_oxid_seq;
        self.next_oxid_seq = self.next_oxid_seq.wrapping_add(1).max(1);
        (seq, OXID_HANDLE_TAG | seq)
    }

    fn ensure_local_oxid(
        &mut self,
        apt: ApartmentId,
        dw_tid: u32,
        dw_pid: u32,
        guid_process_id: Guid,
    ) -> Result<(u64, u64), HRESULT> {
        if let Some(&handle) = self.local_by_apt.get(&apt) {
            if let Some(rec) = self.oxids_by_handle.get(&handle) {
                return Ok((rec.oxid, handle));
            }
            self.local_by_apt.remove(&apt);
        }
        self.oxids_by_handle
            .try_reserve(1)
            .map_err(|_| E_OUTOFMEMORY)?;
        self.local_by_apt
            .try_reserve(1)
            .map_err(|_| E_OUTOFMEMORY)?;
        self.oxid_by_key.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        let (oxid, handle) = self.alloc_oxid_ids();
        let ipid_rem_unknown = Guid::from_bytes(crate::misc::new_guid());
        let dw_flags = match apt {
            ApartmentId::Mta(_) => OXIDF_MTASERVER,
            ApartmentId::Sta(_) => OXIDF_STASERVER,
        };
        let rec = OxidRecord {
            oxid,
            apartment: Some(apt),
            local_process: true,
            // Apartment itself holds +1 ref until `uninitialize(apt)`.
            ref_count: 1,
            dw_tid,
            dw_pid,
            dw_authn_hint: RPC_C_AUTHN_LEVEL_NONE,
            version_major: COM_VERSION_MAJOR,
            version_minor: COM_VERSION_MINOR,
            ipid_rem_unknown,
            dw_flags,
            guid_process_id,
        };
        self.oxids_by_handle.insert(handle, rec);
        self.local_by_apt.insert(apt, handle);
        self.oxid_by_key.insert((oxid, dw_pid), handle);
        Ok((oxid, handle))
    }

    fn add_oxid_ref(&mut self, handle: u64) -> Result<(), HRESULT> {
        let rec = self
            .oxids_by_handle
            .get_mut(&handle)
            .ok_or(RPC_E_INVALID_OBJREF)?;
        rec.ref_count = rec.ref_count.checked_add(1).ok_or(E_OUTOFMEMORY)?;
        Ok(())
    }

    fn dec_oxid_ref(&mut self, handle: u64) {
        let remove = if let Some(rec) = self.oxids_by_handle.get_mut(&handle) {
            rec.ref_count = rec.ref_count.saturating_sub(1);
            rec.ref_count == 0
        } else {
            false
        };
        if remove {
            if let Some(removed) = self.oxids_by_handle.remove(&handle) {
                if self.oxid_by_key.get(&(removed.oxid, removed.dw_pid)) == Some(&handle) {
                    self.oxid_by_key.remove(&(removed.oxid, removed.dw_pid));
                }
                if let Some(apt) = removed.apartment {
                    if self.local_by_apt.get(&apt) == Some(&handle) {
                        self.local_by_apt.remove(&apt);
                    }
                }
                if !removed.local_process {
                    self.external_oxid_count = self.external_oxid_count.saturating_sub(1);
                }
            }
        }
    }

    fn find_or_create_oxid(&mut self, oxid: u64, info: &OxidInfo) -> Result<u64, HRESULT> {
        if let Some(&handle) = self.oxid_by_key.get(&(oxid, info.dw_pid)) {
            if let Some(record) = self.oxids_by_handle.get(&handle) {
                if record.dw_tid != info.dw_tid
                    || record.ipid_rem_unknown != info.ipid_rem_unknown
                    || record.guid_process_id != info.guid_process_id
                    || record.dw_flags != info.dw_flags & OXID_FLAGS_MASK
                    || record.version_major != info.version_major
                    || record.version_minor != info.version_minor
                    || record.dw_authn_hint != info.dw_authn_hint
                {
                    return Err(RPC_E_INVALID_OBJREF);
                }
                self.add_oxid_ref(handle)?;
                return Ok(handle);
            }
            self.oxid_by_key.remove(&(oxid, info.dw_pid));
        }
        if oxid == 0 || info.dw_pid == current_process_id() {
            return Err(RPC_E_INVALID_OBJREF);
        }
        if self.external_oxid_count >= MAX_EXTERNAL_OXIDS {
            return Err(E_OUTOFMEMORY);
        }
        self.oxids_by_handle
            .try_reserve(1)
            .map_err(|_| E_OUTOFMEMORY)?;
        self.oxid_by_key.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        let (_, handle) = self.alloc_oxid_ids();
        let rec = OxidRecord {
            oxid,
            apartment: None,
            local_process: false,
            ref_count: 1,
            dw_tid: info.dw_tid,
            dw_pid: info.dw_pid,
            dw_authn_hint: info.dw_authn_hint,
            version_major: info.version_major,
            version_minor: info.version_minor,
            ipid_rem_unknown: info.ipid_rem_unknown,
            dw_flags: info.dw_flags & OXID_FLAGS_MASK,
            guid_process_id: info.guid_process_id,
        };
        self.oxids_by_handle.insert(handle, rec);
        self.oxid_by_key.insert((oxid, info.dw_pid), handle);
        self.external_oxid_count += 1;
        Ok(handle)
    }

    fn owns_packet(&self, addr: *const u8, wire: &ObjRefMem) -> bool {
        self.packets.get(&(addr as usize)) == Some(&(wire.oxid_entry, wire.std))
    }

    unsafe fn publish(&mut self, dst: *mut u8, wire: ObjRefMem) -> Result<(), HRESULT> {
        if !self.packets.contains_key(&(dst as usize)) && self.packets.len() >= MAX_EXTERNAL_OXIDS {
            return Err(E_OUTOFMEMORY);
        }
        self.packets.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        check(dst, OBJREF_SIZE, true).map_err(|_| E_POINTER)?;
        if let Some((old, _)) = self
            .packets
            .insert(dst as usize, (wire.oxid_entry, wire.std))
        {
            self.dec_oxid_ref(old);
        }
        dst.cast::<ObjRefMem>().write_unaligned(wire);
        Ok(())
    }

    fn reserve_oid(&mut self, owner: ApartmentId, canonical: usize) -> Result<u64, HRESULT> {
        if self.entries.len() >= MAX_EXTERNAL_OXIDS {
            return Err(E_OUTOFMEMORY);
        }
        self.entries.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        self.objects.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        let next_oid = &mut self.next_oid;
        let obj = self.objects.entry((owner, canonical)).or_insert_with(|| {
            let oid = *next_oid;
            *next_oid = next_oid.wrapping_add(1).max(1);
            ObjectIdEntry { oid, packets: 0 }
        });
        obj.packets += 1;
        Ok(obj.oid)
    }

    fn retire_oid(&mut self, owner: ApartmentId, canonical: usize) {
        let key = (owner, canonical);
        if let Some(entry) = self.objects.get_mut(&key) {
            entry.packets = entry.packets.saturating_sub(1);
            if entry.packets == 0 {
                self.objects.remove(&key);
            }
        }
    }

    fn remove_entry(&mut self, ipid: &Guid) -> Option<MarshalEntry> {
        let entry = self.entries.remove(ipid)?;
        self.retire_oid(entry.owner, entry.canonical);
        Some(entry)
    }
}

static STATE: LazyLock<Mutex<ObjRefState>> = LazyLock::new(|| Mutex::new(ObjRefState::new()));

fn state() -> MutexGuard<'static, ObjRefState> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn current_process_id() -> u32 {
    unsafe { crate::kernel32::process::GetCurrentProcessId() }
}

fn current_process_guid() -> Guid {
    let mut guid = Guid::ZERO;
    unsafe {
        let _ = CoGetProcessIdentifier(&mut guid);
    }
    guid
}

/// Matches retail `combase.dll!GetCurrentApartmentId` (`0x8adc0`):
/// STA returns `GetCurrentThreadId()`, MTA returns `0`.
fn apartment_tid(apt: ApartmentId) -> u32 {
    match apt {
        ApartmentId::Sta(_) => crate::teb::thread_id(),
        ApartmentId::Mta(_) => 0,
    }
}

fn validate_marshal_options(
    mshlflags: u32,
    dw_dest_ctx: u32,
    pv_dest_ctx: *mut c_void,
) -> Result<(), HRESULT> {
    if !pv_dest_ctx.is_null()
        || dw_dest_ctx > MSHCTX_CROSSCTX
        || (mshlflags & !(MSHLFLAGS_TABLESTRONG | MSHLFLAGS_TABLEWEAK | MSHLFLAGS_NOPING)) != 0
        || (mshlflags & (MSHLFLAGS_TABLESTRONG | MSHLFLAGS_TABLEWEAK))
            == (MSHLFLAGS_TABLESTRONG | MSHLFLAGS_TABLEWEAK)
    {
        return Err(E_INVALIDARG);
    }
    if dw_dest_ctx == MSHCTX_DIFFERENTMACHINE || (mshlflags & MSHLFLAGS_TABLEWEAK) != 0 {
        return Err(CO_E_NOT_SUPPORTED);
    }
    debug_assert!(matches!(
        dw_dest_ctx,
        MSHCTX_LOCAL | MSHCTX_NOSHAREDMEM | MSHCTX_INPROC | MSHCTX_CROSSCTX
    ));
    Ok(())
}

/// Validates a guest `DUALSTRINGARRAY` without copying it.
unsafe fn validate_dual_string_array(psa: *const u8) -> Result<(), HRESULT> {
    if check(psa, 4, false).is_err() {
        return Err(E_POINTER);
    }
    let num_entries = psa.cast::<u16>().read_unaligned();
    let sec_offset = psa.add(2).cast::<u16>().read_unaligned();
    if sec_offset > num_entries {
        return Err(E_INVALIDARG);
    }
    let Some(byte_len) = 4usize.checked_add((num_entries as usize) * 2) else {
        return Err(E_INVALIDARG);
    };
    if check(psa, byte_len, false).is_err() {
        return Err(E_POINTER);
    }
    Ok(())
}

/// Allocates a local `DUALSTRINGARRAY` directly on the process heap
/// (`GetProcessHeap()`), matching retail `CopyStringArray` (`0x2a242..0x2a24e`)
/// and `ole32.dll`'s `HeapFree(GetProcessHeap(), 0, oxid_info.psa)`.
unsafe fn alloc_local_dual_string_array(dw_pid: u32) -> Result<*mut u8, HRESULT> {
    let endpoint = format!("OLE{:08X}", dw_pid);
    let mut entries: Vec<u16> = Vec::with_capacity(1 + endpoint.len() + 2 + 4);
    // String binding: NCALRPC tower (0x0010), endpoint string, NUL, terminating NUL.
    entries.push(0x0010u16);
    entries.extend(endpoint.encode_utf16());
    entries.push(0u16);
    entries.push(0u16);
    let sec_offset = u16::try_from(entries.len()).map_err(|_| E_OUTOFMEMORY)?;
    // Security binding: RPC_C_AUTHN_WINNT (0x000a), RPC_C_AUTHZ_DEFAULT (0xffff), NUL, terminating NUL.
    entries.push(0x000au16);
    entries.push(0xffffu16);
    entries.push(0u16);
    entries.push(0u16);
    let num_entries = u16::try_from(entries.len()).map_err(|_| E_OUTOFMEMORY)?;
    let byte_len = 4usize + entries.len() * 2;
    let raw = crate::heap::alloc(byte_len, false).cast::<u8>();
    if raw.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    raw.cast::<u16>().write_unaligned(num_entries);
    raw.add(2).cast::<u16>().write_unaligned(sec_offset);
    let dst = raw.add(4);
    for (i, &unit) in entries.iter().enumerate() {
        dst.add(i * 2).cast::<u16>().write_unaligned(unit);
    }
    Ok(raw)
}

/// Matches retail `GetOXIDFromObjRef` (`0x91c70`): returns `(slot_offset, handle)`
/// for `OBJREF_STANDARD` (`+0x40`), `OBJREF_HANDLER` (`+0x50`), and
/// `OBJREF_EXTENDED` (`+0x48`).
fn objref_oxid_slot(wire: &ObjRefMem) -> Option<(usize, u64)> {
    match wire.flags {
        OBJREF_STANDARD => Some((0x40, wire.oxid_entry)),
        OBJREF_EXTENDED => {
            let mut bytes = [0u8; 8];
            bytes.copy_from_slice(&wire.tail[0..8]);
            Some((0x48, u64::from_le_bytes(bytes)))
        }
        OBJREF_HANDLER => {
            let mut bytes = [0u8; 8];
            bytes.copy_from_slice(&wire.tail[8..16]);
            Some((0x50, u64::from_le_bytes(bytes)))
        }
        _ => None,
    }
}

/// Validates `OBJREF` header flags per retail `FindStdMarshal` (`0x8e192..0x8e233`).
fn is_valid_standard_objref(wire: &ObjRefMem) -> bool {
    wire.signature == OBJREF_SIGNATURE
        && (wire.flags & !0x0fu32) == 0
        && wire.flags.count_ones() == 1
        && wire.flags == OBJREF_STANDARD
}

unsafe fn optional_qi(object: *mut c_void, iid: &Guid) -> Result<Option<ComPtr>, HRESULT> {
    match interface::query(object, iid) {
        Ok(iface) => Ok(Some(iface)),
        Err(E_NOINTERFACE) => Ok(None),
        Err(hr) => Err(hr),
    }
}

fn revoke_entries(predicate: impl Fn(&MarshalEntry) -> bool) {
    let retired: Vec<Arc<ComPtr>> = {
        let mut st = state();
        let removed: Vec<(Guid, MarshalEntry)> =
            st.entries.extract_if(|_, entry| predicate(entry)).collect();
        let mut refs = Vec::with_capacity(removed.len());
        for (_, entry) in removed {
            st.retire_oid(entry.owner, entry.canonical);
            refs.push(entry.identity);
        }
        refs
    };
    // Release COM interface pointers strictly outside `STATE`.
    drop(retired);
}

/// Lifecycle hook called from `combase::interface::disconnect` when
/// `CoDisconnectObject` runs on a local COM identity.
pub(super) fn notify_disconnect(apartment: ApartmentId, canonical: usize) {
    revoke_entries(|entry| {
        entry.canonical == canonical && (entry.owner == apartment || entry.agile)
    });
}

/// Lifecycle hook called from `combase::retire_apartment(id)` during
/// `CoUninitialize` / apartment teardown.
pub(super) fn uninitialize(id: ApartmentId) {
    revoke_entries(|entry| entry.owner == id);
    let mut st = state();
    if let Some(handle) = st.local_by_apt.remove(&id) {
        if let Some(rec) = st.oxids_by_handle.get_mut(&handle) {
            rec.apartment = None;
            let key = (rec.oxid, rec.dw_pid);
            if st.oxid_by_key.get(&key) == Some(&handle) {
                st.oxid_by_key.remove(&key);
            }
        }
        st.dec_oxid_ref(handle);
    }
}

/// Retail `combase.dll` `10.0.10240.16384` ord `412`, RVA `0xccfe0` ->
/// `MarshalObjRef` (`0x47be4`):
/// `HRESULT WINAPI InternalMarshalObjRef(OBJREF *pObjRef, REFIID riid, LPVOID pv, DWORD mshlflags, DWORD dwDestCtx, LPVOID pvDestCtx)`.
pub unsafe extern "win64" fn InternalMarshalObjRef(
    objref: *mut u8,
    riid: *const Guid,
    pv: *mut c_void,
    mshlflags: u32,
    dw_dest_ctx: u32,
    pv_dest_ctx: *mut c_void,
) -> HRESULT {
    if check(objref, OBJREF_SIZE, true).is_err()
        || check(riid.cast(), size_of::<Guid>(), false).is_err()
    {
        return E_POINTER;
    }
    if pv.is_null() {
        return E_INVALIDARG;
    }
    if let Err(hr) = validate_marshal_options(mshlflags, dw_dest_ctx, pv_dest_ctx) {
        return hr;
    }
    if crate::misc::ole32::thread_state_closing() {
        return CO_E_NOTINITIALIZED;
    }
    let Some(apt) = current_apartment_id() else {
        return CO_E_NOTINITIALIZED;
    };

    let iid = riid.read_unaligned();

    // Perform all guest/native COM QI callbacks strictly outside `STATE`.
    match optional_qi(pv, &IID_INoMarshal) {
        Ok(Some(_)) => return CO_E_NOT_SUPPORTED,
        Ok(None) => {}
        Err(hr) => return hr,
    }
    let identity = match interface::query(pv, &IID_IUnknown) {
        Ok(id) => id,
        Err(hr) => return hr,
    };
    let canonical = identity.as_usize();
    if iid != IID_IUnknown {
        if let Err(hr) = interface::query(identity.as_ptr(), &iid) {
            drop(identity);
            return hr;
        }
    }
    let agile = match optional_qi(pv, &IID_IAgileObject) {
        Ok(opt) => opt.is_some(),
        Err(hr) => {
            drop(identity);
            return hr;
        }
    };

    // Guest callbacks may have retired the apartment or remapped/protected `objref`.
    if crate::misc::ole32::thread_state_closing() || current_apartment_id() != Some(apt) {
        drop(identity);
        return CO_E_OBJNOTCONNECTED;
    }
    if check(objref, OBJREF_SIZE, true).is_err() {
        drop(identity);
        return E_POINTER;
    }

    let dw_tid = apartment_tid(apt);
    let dw_pid = current_process_id();
    let guid_proc = current_process_guid();
    let identity = Arc::new(identity);

    let wire_res: Result<(ObjRefMem, Guid, u64), HRESULT> = {
        let mut st = state();
        if crate::misc::ole32::thread_state_closing() || current_apartment_id() != Some(apt) {
            Err(CO_E_OBJNOTCONNECTED)
        } else {
            (|| -> Result<(ObjRefMem, Guid, u64), HRESULT> {
                let (oxid, oxid_handle) = st.ensure_local_oxid(apt, dw_tid, dw_pid, guid_proc)?;
                st.add_oxid_ref(oxid_handle)?;
                let oid = match st.reserve_oid(apt, canonical) {
                    Ok(oid) => oid,
                    Err(hr) => {
                        st.dec_oxid_ref(oxid_handle);
                        return Err(hr);
                    }
                };
                let ipid = loop {
                    let candidate = Guid::from_bytes(crate::misc::new_guid());
                    if candidate != Guid::ZERO && !st.entries.contains_key(&candidate) {
                        break candidate;
                    }
                };
                let std_ref = StdObjRef {
                    flags: if (mshlflags & MSHLFLAGS_NOPING) != 0 {
                        SORF_NOPING
                    } else {
                        0
                    },
                    c_public_refs: if (mshlflags & MSHLFLAGS_TABLESTRONG) != 0 {
                        0
                    } else {
                        NORMAL_EXT_REFS
                    },
                    oxid,
                    oid,
                    ipid,
                };
                let wire = ObjRefMem {
                    signature: OBJREF_SIGNATURE,
                    flags: OBJREF_STANDARD,
                    iid,
                    std: std_ref,
                    oxid_entry: oxid_handle,
                    tail: [0u8; 16],
                };
                st.entries.insert(
                    ipid,
                    MarshalEntry {
                        owner: apt,
                        canonical,
                        agile,
                        iid,
                        std: std_ref,
                        identity: Arc::clone(&identity),
                    },
                );
                Ok((wire, ipid, oxid_handle))
            })()
        }
    };

    let (wire, ipid, oxid_handle) = match wire_res {
        Ok(v) => v,
        Err(hr) => {
            drop(identity);
            return hr;
        }
    };
    let mut st = state();
    if !st.entries.contains_key(&ipid) {
        st.dec_oxid_ref(oxid_handle);
        return CO_E_OBJNOTCONNECTED;
    }
    if let Err(hr) = st.publish(objref, wire) {
        st.dec_oxid_ref(oxid_handle);
        let rollback = st.remove_entry(&ipid);
        drop(st);
        drop(rollback);
        return hr;
    }
    S_OK
}

/// Retail `combase.dll` `10.0.10240.16384` ord `400`, RVA `0xac360` ->
/// `FillLocalOXIDInfo` (`0xac2cc`):
/// `HRESULT WINAPI InternalFillLocalOXIDInfo(const OBJREF *pObjRef, OXID_INFO *pOxidInfo)`.
pub unsafe extern "win64" fn InternalFillLocalOXIDInfo(
    objref: *const u8,
    p_oxid_info: *mut u8,
) -> HRESULT {
    if check(objref, OBJREF_SIZE, false).is_err()
        || check(p_oxid_info, size_of::<OxidInfo>(), true).is_err()
    {
        return E_POINTER;
    }

    let wire = objref.cast::<ObjRefMem>().read_unaligned();
    if !is_valid_standard_objref(&wire) {
        return RPC_E_INVALID_OBJREF;
    }
    if spans_overlap(objref, OBJREF_SIZE, p_oxid_info, size_of::<OxidInfo>()) {
        return E_INVALIDARG;
    }
    let Some((_, oxid_handle)) = objref_oxid_slot(&wire) else {
        return RPC_E_INVALID_OBJREF;
    };
    if oxid_handle == 0 {
        return RPC_E_INVALID_OBJREF;
    }

    let snapshot = {
        let st = state();
        if !st.owns_packet(objref, &wire) {
            return RPC_E_INVALID_OBJREF;
        }
        let Some(rec) = st.oxids_by_handle.get(&oxid_handle) else {
            return RPC_E_INVALID_OBJREF;
        };
        // Only live local-process apartment OXIDs can supply local OXID info.
        if rec.apartment.is_none() || !rec.local_process || rec.oxid != wire.std.oxid {
            return RPC_E_INVALID_OBJREF;
        }
        rec.clone()
    };

    let psa = match alloc_local_dual_string_array(snapshot.dw_pid) {
        Ok(p) => p,
        Err(hr) => {
            if check(p_oxid_info, size_of::<OxidInfo>(), true).is_ok() {
                p_oxid_info
                    .add(offset_of!(OxidInfo, psa))
                    .cast::<*mut u8>()
                    .write_unaligned(null_mut());
            }
            return hr;
        }
    };

    if check(p_oxid_info, size_of::<OxidInfo>(), true).is_err() {
        crate::heap::free(psa.cast());
        return E_POINTER;
    }

    let info = OxidInfo {
        dw_tid: snapshot.dw_tid,
        dw_pid: snapshot.dw_pid,
        dw_authn_hint: snapshot.dw_authn_hint,
        version_major: snapshot.version_major,
        version_minor: snapshot.version_minor,
        ipid_rem_unknown: snapshot.ipid_rem_unknown,
        dw_flags: snapshot.dw_flags & OXID_FLAGS_MASK,
        _pad: 0,
        psa,
        guid_process_id: snapshot.guid_process_id,
    };
    p_oxid_info.cast::<OxidInfo>().write_unaligned(info);
    S_OK
}

/// Retail `combase.dll` `10.0.10240.16384` ord `396`, RVA `0xace30` ->
/// `CompleteObjRef` (`0xace3c`):
/// `HRESULT WINAPI InternalCompleteObjRef(OBJREF *pObjRef, const OXID_INFO *pOxidInfo, REFIID riid, BOOL *pfLocal)`.
pub unsafe extern "win64" fn InternalCompleteObjRef(
    objref: *mut u8,
    p_oxid_info: *const u8,
    riid: *const Guid,
    pf_local: *mut BOOL,
) -> HRESULT {
    if check(objref, OBJREF_SIZE, true).is_err()
        || check(p_oxid_info, size_of::<OxidInfo>(), false).is_err()
        || check(riid.cast(), size_of::<Guid>(), false).is_err()
        || check(pf_local.cast(), size_of::<BOOL>(), true).is_err()
    {
        return E_POINTER;
    }
    if crate::misc::ole32::thread_state_closing() {
        return CO_E_NOTINITIALIZED;
    }
    let Some(current_apt) = current_apartment_id() else {
        return CO_E_NOTINITIALIZED;
    };

    if spans_overlap(objref, OBJREF_SIZE, pf_local.cast(), size_of::<BOOL>()) {
        return E_INVALIDARG;
    }
    let oxid_info = p_oxid_info.cast::<OxidInfo>().read_unaligned();
    if !oxid_info.psa.is_null() {
        if let Err(hr) = validate_dual_string_array(oxid_info.psa) {
            return hr;
        }
    }
    let iid = riid.read_unaligned();
    let mut wire = objref.cast::<ObjRefMem>().read_unaligned();

    let dw_tid = apartment_tid(current_apt);
    let dw_pid = current_process_id();
    let guid_proc = current_process_guid();

    let (resolved_handle, is_local) = {
        let mut st = state();
        let (_, local_handle) = match st.ensure_local_oxid(current_apt, dw_tid, dw_pid, guid_proc) {
            Ok(v) => v,
            Err(hr) => return hr,
        };
        let resolved = match st.find_or_create_oxid(wire.std.oxid, &oxid_info) {
            Ok(h) => h,
            Err(hr) => return hr,
        };
        (
            resolved,
            if resolved == local_handle {
                TRUE
            } else {
                FALSE
            },
        )
    };

    wire.signature = OBJREF_SIGNATURE;
    wire.flags = OBJREF_STANDARD;
    wire.iid = iid;
    wire.oxid_entry = resolved_handle;
    wire.tail = [0u8; 16];

    let mut st = state();
    if let Err(hr) = st.publish(objref, wire) {
        st.dec_oxid_ref(resolved_handle);
        return hr;
    }
    pf_local.write_unaligned(is_local);
    S_OK
}

fn spans_overlap(a: *const u8, len_a: usize, b: *const u8, len_b: usize) -> bool {
    (a as usize) < (b as usize).saturating_add(len_b)
        && (b as usize) < (a as usize).saturating_add(len_a)
}

/// Retail `combase.dll` `10.0.10240.16384` ord `423`, RVA `0x152ed0` ->
/// `UnmarshalObjRef` (`0x9311c`):
/// `HRESULT WINAPI InternalUnmarshalObjRef(OBJREF *pObjRef, void **ppv, BOOL fBypassActLock)`.
pub unsafe extern "win64" fn InternalUnmarshalObjRef(
    objref: *mut u8,
    ppv: *mut *mut c_void,
    _f_bypass_act_lock: BOOL,
) -> HRESULT {
    if check(ppv.cast(), size_of::<*mut c_void>(), true).is_err() {
        return E_POINTER;
    }
    if spans_overlap(objref, OBJREF_SIZE, ppv.cast(), size_of::<*mut c_void>()) {
        return E_INVALIDARG;
    }
    ppv.write_unaligned(null_mut());
    if check(objref, OBJREF_SIZE, false).is_err() {
        return E_POINTER;
    }
    if crate::misc::ole32::thread_state_closing() {
        return CO_E_NOTINITIALIZED;
    }
    let Some(current_apt) = current_apartment_id() else {
        return CO_E_NOTINITIALIZED;
    };

    let wire = objref.cast::<ObjRefMem>().read_unaligned();
    if !is_valid_standard_objref(&wire) || wire.oxid_entry == 0 {
        return RPC_E_INVALID_OBJREF;
    }

    let (identity, requested_iid) = {
        let mut st = state();
        if !st.owns_packet(objref, &wire) {
            return RPC_E_INVALID_OBJREF;
        }
        let Some(oxid_rec) = st.oxids_by_handle.get(&wire.oxid_entry) else {
            return RPC_E_INVALID_OBJREF;
        };
        if oxid_rec.oxid != wire.std.oxid {
            return RPC_E_INVALID_OBJREF;
        }
        if !oxid_rec.local_process {
            return CO_E_OBJNOTCONNECTED;
        }
        let Some(entry) = st.entries.get(&wire.std.ipid) else {
            return CO_E_OBJNOTCONNECTED;
        };
        if entry.std != wire.std {
            return RPC_E_INVALID_OBJREF;
        }
        if entry.owner != current_apt && !entry.agile {
            return RPC_E_WRONG_THREAD;
        }
        let requested_iid = if wire.iid == Guid::ZERO {
            entry.iid
        } else {
            wire.iid
        };
        let identity = if entry.std.c_public_refs != 0 {
            st.remove_entry(&wire.std.ipid).unwrap().identity
        } else {
            Arc::clone(&entry.identity)
        };
        (identity, requested_iid)
    };

    // Invoke guest/native `QueryInterface` strictly outside `STATE`.
    // `identity` (`Arc<ComPtr>`) keeps the target alive even across reentrant disconnect/release.
    let queried = interface::query(identity.as_ptr(), &requested_iid);
    drop(identity);

    let result = match queried {
        Ok(ptr) => ptr,
        Err(hr) => return hr,
    };

    // Re-check apartment liveness and revalidate guest output slot after callback.
    if crate::misc::ole32::thread_state_closing() || current_apartment_id() != Some(current_apt) {
        drop(result);
        return CO_E_OBJNOTCONNECTED;
    }
    if check(ppv.cast(), size_of::<*mut c_void>(), true).is_err() {
        drop(result);
        return E_POINTER;
    }

    ppv.write_unaligned(result.into_raw());
    S_OK
}

/// Retail `combase.dll` `10.0.10240.16384` ord `416`, RVA `0xc4650` ->
/// `ReleaseMarshalObjRef` (`0x91ab0`):
/// `HRESULT WINAPI InternalReleaseMarshalObjRef(OBJREF *pObjRef)`.
pub unsafe extern "win64" fn InternalReleaseMarshalObjRef(objref: *mut u8) -> HRESULT {
    if check(objref, OBJREF_SIZE, false).is_err() {
        return E_POINTER;
    }
    let wire = objref.cast::<ObjRefMem>().read_unaligned();
    if (wire.flags & OBJREF_CUSTOM) != 0 || !is_valid_standard_objref(&wire) || wire.oxid_entry == 0
    {
        return RPC_E_INVALID_OBJREF;
    }
    if crate::misc::ole32::thread_state_closing() {
        return CO_E_NOTINITIALIZED;
    }
    let Some(current_apt) = current_apartment_id() else {
        return CO_E_NOTINITIALIZED;
    };

    let released: Option<Arc<ComPtr>> = {
        let mut st = state();
        if !st.owns_packet(objref, &wire) {
            return RPC_E_INVALID_OBJREF;
        }
        let Some(oxid_rec) = st.oxids_by_handle.get(&wire.oxid_entry) else {
            return RPC_E_INVALID_OBJREF;
        };
        if oxid_rec.oxid != wire.std.oxid {
            return RPC_E_INVALID_OBJREF;
        }
        if !oxid_rec.local_process {
            return CO_E_NOT_SUPPORTED;
        }
        let Some(entry) = st.entries.get(&wire.std.ipid) else {
            // Matches retail `ReleaseMarshalObjRef` (`0x91c1a..0x91c25`):
            // an already-disconnected or already-released local IPID returns `S_OK`.
            return S_OK;
        };
        if entry.std != wire.std {
            return RPC_E_INVALID_OBJREF;
        }
        if entry.owner != current_apt && !entry.agile {
            return RPC_E_WRONG_THREAD;
        }
        st.remove_entry(&wire.std.ipid).map(|e| e.identity)
    };

    // Drop `ComPtr` strictly outside `STATE` so reentrant `Release` never deadlocks.
    drop(released);
    S_OK
}

/// Retail `combase.dll` `10.0.10240.16384` ord `401`, RVA `0xcd5b0` ->
/// `FreeObjRef` (`0x9be58`):
/// `void WINAPI InternalFreeObjRef(OBJREF *pObjRef)`.
pub unsafe extern "win64" fn InternalFreeObjRef(objref: *mut u8) {
    if check(objref, OBJREF_SIZE, false).is_err() {
        return;
    }
    let wire = objref.cast::<ObjRefMem>().read_unaligned();
    if wire.signature != OBJREF_SIGNATURE || wire.flags != OBJREF_STANDARD {
        return;
    }
    let Some((slot_offset, oxid_handle)) = objref_oxid_slot(&wire) else {
        return;
    };
    if oxid_handle == 0 {
        return;
    }
    let mut st = state();
    if st.packets.get(&(objref as usize)) != Some(&(oxid_handle, wire.std)) {
        return;
    }
    st.packets.remove(&(objref as usize));
    st.dec_oxid_ref(oxid_handle);
    // Clear the handle slot when writable so a second `InternalFreeObjRef` is
    // strictly idempotent and cannot decrement another `OBJREF`'s OXID ref.
    let slot_ptr = objref.add(slot_offset);
    if check(slot_ptr, size_of::<u64>(), true).is_ok() {
        slot_ptr.cast::<u64>().write_unaligned(0u64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{
        com_add_ref, com_call_release, com_release, guid, register_vtable_once, ComObj,
    };
    use crate::kernel32::memory::{
        GetProcessHeap, HeapFree, VirtualAlloc, VirtualFree, VirtualProtect,
    };
    use crate::misc::combase::{
        CoDisconnectObject, CoInitializeEx, CoUninitialize, InternalGetWindowPropInterface,
        InternalRegisterWindowPropInterface,
    };
    use crate::misc::ole32::{CoTaskMemFree, CreateStreamOnHGlobal};
    use crate::user32::window::{create_virtual_dialog_hwnd, DestroyWindow};
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering};
    use std::sync::OnceLock;

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READWRITE: u32 = 0x04;
    const GUARD_STRIDE: usize = 0x4000;
    const COINIT_MULTITHREADED: u32 = 0x0;
    const COINIT_APARTMENTTHREADED: u32 = 0x2;

    const IID_CUSTOM_TEST: Guid = guid("12401240-aaaa-4bbb-8ccc-001122334455");
    const IID_UNSUPPORTED: Guid = guid("12401240-ffff-4eee-8ddd-998877665544");

    static TEST_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    fn serial_guard() -> MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    struct ComInitGuard;

    impl ComInitGuard {
        unsafe fn sta() -> Self {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            Self
        }

        unsafe fn mta() -> Self {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_MULTITHREADED), S_OK);
            Self
        }
    }

    impl Drop for ComInitGuard {
        fn drop(&mut self) {
            unsafe {
                CoUninitialize();
            }
        }
    }

    struct MockObj {
        agile: bool,
        no_marshal: bool,
        qi_hits: AtomicU32,
        reenter_release_objref: AtomicUsize,
        reenter_release_hr: AtomicI32,
        protect_page_on_qi: AtomicUsize,
        protect_done: AtomicBool,
        reenter_marshal_on_release: AtomicUsize,
        reenter_marshal_hr: AtomicI32,
    }

    impl MockObj {
        fn new(agile: bool, no_marshal: bool) -> Self {
            Self {
                agile,
                no_marshal,
                qi_hits: AtomicU32::new(0),
                reenter_release_objref: AtomicUsize::new(0),
                reenter_release_hr: AtomicI32::new(-1),
                protect_page_on_qi: AtomicUsize::new(0),
                protect_done: AtomicBool::new(false),
                reenter_marshal_on_release: AtomicUsize::new(0),
                reenter_marshal_hr: AtomicI32::new(-1),
            }
        }
    }

    unsafe extern "win64" fn mock_qi(
        this: *mut c_void,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned(null_mut());
        if riid.is_null() {
            return E_POINTER;
        }
        let inner = ComObj::<MockObj>::inner(this.cast());
        inner.qi_hits.fetch_add(1, Ordering::Relaxed);
        let iid = riid.read_unaligned();

        if iid == IID_CUSTOM_TEST {
            let re_ptr = inner.reenter_release_objref.swap(0, Ordering::AcqRel) as *mut u8;
            if !re_ptr.is_null() {
                let hr = InternalReleaseMarshalObjRef(re_ptr);
                inner.reenter_release_hr.store(hr, Ordering::SeqCst);
            }
            let prot_page = inner.protect_page_on_qi.swap(0, Ordering::AcqRel) as *mut c_void;
            if !prot_page.is_null() {
                let mut old = 0u32;
                let ok = VirtualProtect(prot_page, GUARD_STRIDE, PAGE_NOACCESS, &mut old);
                inner.protect_done.store(ok != 0, Ordering::SeqCst);
            }
        }

        if iid == IID_IUnknown
            || iid == IID_CUSTOM_TEST
            || (inner.agile && iid == IID_IAgileObject)
            || (inner.no_marshal && iid == IID_INoMarshal)
        {
            com_add_ref::<MockObj>(this.cast());
            out.write_unaligned(this);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_release(this: *mut ComObj<MockObj>) -> u32 {
        let inner = ComObj::<MockObj>::inner(this);
        let other = inner.reenter_marshal_on_release.swap(0, Ordering::AcqRel) as *mut c_void;
        if !other.is_null() {
            let mut tmp = [0u8; OBJREF_SIZE];
            let hr = InternalMarshalObjRef(
                tmp.as_mut_ptr(),
                &IID_IUnknown,
                other,
                0,
                MSHCTX_LOCAL,
                null_mut(),
            );
            if hr == S_OK {
                let _ = InternalReleaseMarshalObjRef(tmp.as_mut_ptr());
                InternalFreeObjRef(tmp.as_mut_ptr());
            }
            inner.reenter_marshal_hr.store(hr, Ordering::SeqCst);
        }
        com_release::<MockObj>(this)
    }

    fn mock_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mock_qi as *const () as usize,
                com_add_ref::<MockObj> as *const () as usize,
                mock_release as *const () as usize,
            ]
        })
    }

    #[test]
    fn marshal_fill_complete_unmarshal_release_free_and_wip_roundtrip() {
        let _serial = serial_guard();
        unsafe {
            // Before COM init, marshal/complete/unmarshal/release fail with CO_E_NOTINITIALIZED.
            let pre_obj = ComObj::new(mock_vtbl(), MockObj::new(false, false));
            let mut pre_ref = [0u8; OBJREF_SIZE];
            let pre_oxid = OxidInfo {
                dw_tid: 0,
                dw_pid: current_process_id(),
                dw_authn_hint: 1,
                version_major: 5,
                version_minor: 7,
                ipid_rem_unknown: Guid::ZERO,
                dw_flags: 0,
                _pad: 0,
                psa: null_mut(),
                guid_process_id: Guid::ZERO,
            };
            let mut pre_local = 99;
            let mut pre_out = 0x1234usize as *mut c_void;
            assert_eq!(
                InternalMarshalObjRef(
                    pre_ref.as_mut_ptr(),
                    &IID_IUnknown,
                    pre_obj.cast(),
                    0,
                    MSHCTX_LOCAL,
                    null_mut(),
                ),
                CO_E_NOTINITIALIZED
            );
            assert_eq!(
                InternalCompleteObjRef(
                    pre_ref.as_mut_ptr(),
                    std::ptr::from_ref(&pre_oxid).cast(),
                    &IID_IUnknown,
                    &mut pre_local,
                ),
                CO_E_NOTINITIALIZED
            );
            assert_eq!(
                InternalUnmarshalObjRef(pre_ref.as_mut_ptr(), &mut pre_out, FALSE),
                CO_E_NOTINITIALIZED
            );
            assert!(pre_out.is_null());
            let mut bogus_std = ObjRefMem {
                signature: OBJREF_SIGNATURE,
                flags: OBJREF_STANDARD,
                iid: IID_IUnknown,
                std: StdObjRef::default(),
                oxid_entry: OXID_HANDLE_TAG | 9999,
                tail: [0u8; 16],
            };
            assert_eq!(
                InternalReleaseMarshalObjRef(std::ptr::addr_of_mut!(bogus_std).cast()),
                CO_E_NOTINITIALIZED
            );
            com_call_release(pre_obj.cast());

            let _com = ComInitGuard::sta();

            // 1. MSHLFLAGS_TABLESTRONG + MSHCTX_LOCAL + full retail ole32 WIP round-trip.
            let obj = ComObj::new(mock_vtbl(), MockObj::new(false, false));
            assert_eq!(ComObj::ref_count(obj), 1);

            let mut raw_objref = [0xAAu8; OBJREF_SIZE + 2];
            let mut raw_oxid = [0xBBu8; size_of::<OxidInfo>() + 2];
            assert_eq!(
                InternalMarshalObjRef(
                    raw_objref.as_mut_ptr().add(1),
                    &IID_CUSTOM_TEST,
                    obj.cast(),
                    MSHLFLAGS_TABLESTRONG | MSHLFLAGS_NOPING,
                    MSHCTX_LOCAL,
                    null_mut(),
                ),
                S_OK
            );
            assert_eq!(raw_objref[0], 0xAA);
            assert_eq!(raw_objref[OBJREF_SIZE + 1], 0xAA);
            assert_eq!(ComObj::ref_count(obj), 2);

            let wire = raw_objref
                .as_ptr()
                .add(1)
                .cast::<ObjRefMem>()
                .read_unaligned();
            assert_eq!(wire.signature, OBJREF_SIGNATURE);
            assert_eq!(wire.flags, OBJREF_STANDARD);
            assert_eq!(wire.iid, IID_CUSTOM_TEST);
            assert_eq!(wire.std.flags, SORF_NOPING);
            assert_eq!(wire.std.c_public_refs, 0);
            assert_ne!(wire.std.oxid, 0);
            assert_ne!(wire.std.oid, 0);
            assert_ne!(wire.std.ipid, Guid::ZERO);
            assert_ne!(wire.oxid_entry, 0);
            let mut copy = wire;
            let refs = state().oxids_by_handle[&wire.oxid_entry].ref_count;
            let copy_ptr = std::ptr::from_mut(&mut copy).cast::<u8>();
            assert_eq!(InternalReleaseMarshalObjRef(copy_ptr), RPC_E_INVALID_OBJREF);
            let mut out_copy = null_mut();
            assert_eq!(InternalUnmarshalObjRef(copy_ptr, &mut out_copy, FALSE), RPC_E_INVALID_OBJREF);
            assert!(out_copy.is_null());
            InternalFreeObjRef((&mut copy as *mut ObjRefMem).cast());
            assert_eq!(state().oxids_by_handle[&wire.oxid_entry].ref_count, refs);

            assert_eq!(
                InternalFillLocalOXIDInfo(raw_objref.as_ptr().add(1), raw_oxid.as_mut_ptr().add(1),),
                S_OK
            );
            assert_eq!(raw_oxid[0], 0xBB);
            assert_eq!(raw_oxid[size_of::<OxidInfo>() + 1], 0xBB);

            let oxid_info = raw_oxid.as_ptr().add(1).cast::<OxidInfo>().read_unaligned();
            assert_eq!(oxid_info.dw_tid, crate::teb::thread_id());
            assert_eq!(oxid_info.dw_pid, current_process_id());
            assert_eq!(oxid_info.dw_authn_hint, RPC_C_AUTHN_LEVEL_NONE);
            assert_eq!(oxid_info.version_major, 5);
            assert_eq!(oxid_info.version_minor, 7);
            assert_ne!(oxid_info.ipid_rem_unknown, Guid::ZERO);
            assert_eq!(oxid_info.guid_process_id, current_process_guid());
            assert!(!oxid_info.psa.is_null());
            let num_entries = oxid_info.psa.cast::<u16>().read_unaligned();
            let sec_offset = oxid_info.psa.add(2).cast::<u16>().read_unaligned();
            assert!(num_entries >= 4 && sec_offset < num_entries);

            // Pair directly with InternalRegisterWindowPropInterface / InternalGetWindowPropInterface.
            let hwnd = create_virtual_dialog_hwnd(
                "ObjRef124Wip",
                "ObjRef124Wip",
                0,
                crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as crate::types::HWND;
            assert!(!hwnd.is_null());
            let mut cookie = 0u64;
            assert_eq!(
                InternalRegisterWindowPropInterface(
                    hwnd,
                    raw_objref.as_ptr().add(1 + offset_of!(ObjRefMem, std)),
                    raw_oxid.as_ptr().add(1),
                    TRUE,
                    &mut cookie,
                ),
                S_OK
            );
            assert_ne!(cookie, 0);

            // Retail ole32 ownership: free `psa` via HeapFree(GetProcessHeap(), 0, psa)
            // and free the marshal-side OBJREF OXID ref via InternalFreeObjRef.
            assert_ne!(HeapFree(GetProcessHeap(), 0, oxid_info.psa.cast()), 0);
            InternalFreeObjRef(raw_objref.as_mut_ptr().add(1));
            // Idempotent second free and cleared OXID slot.
            let cleared_wire = raw_objref
                .as_ptr()
                .add(1)
                .cast::<ObjRefMem>()
                .read_unaligned();
            assert_eq!(cleared_wire.oxid_entry, 0);
            InternalFreeObjRef(raw_objref.as_mut_ptr().add(1));
            assert_eq!(
                InternalFillLocalOXIDInfo(raw_objref.as_ptr().add(1), raw_oxid.as_mut_ptr().add(1),),
                RPC_E_INVALID_OBJREF
            );
            // Marshaled object ref is still alive because TABLESTRONG wasn't released yet.
            assert_eq!(ComObj::ref_count(obj), 2);

            // Unmarshal twice from WIP peek -> CompleteObjRef -> UnmarshalObjRef -> FreeObjRef.
            for _ in 0..2 {
                let mut dst_ref = [0u8; OBJREF_SIZE + 2];
                let mut dst_oxid = [0u8; size_of::<OxidInfo>() + 2];
                let mut local_buf = [0xCCu8; size_of::<BOOL>() + 2];
                assert_eq!(
                    InternalGetWindowPropInterface(
                        hwnd,
                        cookie,
                        FALSE,
                        dst_ref.as_mut_ptr().add(1 + offset_of!(ObjRefMem, std)),
                        dst_oxid.as_mut_ptr().add(1),
                    ),
                    S_OK
                );
                assert_eq!(
                    InternalCompleteObjRef(
                        dst_ref.as_mut_ptr().add(1),
                        dst_oxid.as_ptr().add(1),
                        &IID_CUSTOM_TEST,
                        local_buf.as_mut_ptr().add(1).cast(),
                    ),
                    S_OK
                );
                assert_eq!(local_buf[0], 0xCC);
                assert_eq!(local_buf[size_of::<BOOL>() + 1], 0xCC);
                assert_eq!(
                    local_buf.as_ptr().add(1).cast::<BOOL>().read_unaligned(),
                    TRUE
                );
                let got_oxid = dst_oxid.as_ptr().add(1).cast::<OxidInfo>().read_unaligned();
                assert!(!got_oxid.psa.is_null());
                CoTaskMemFree(got_oxid.psa.cast());

                let mut ppv_raw = [0xDDu8; size_of::<*mut c_void>() + 2];
                assert_eq!(
                    InternalUnmarshalObjRef(
                        dst_ref.as_mut_ptr().add(1),
                        ppv_raw.as_mut_ptr().add(1).cast(),
                        FALSE,
                    ),
                    S_OK
                );
                assert_eq!(ppv_raw[0], 0xDD);
                assert_eq!(ppv_raw[size_of::<*mut c_void>() + 1], 0xDD);
                let iface = ppv_raw
                    .as_ptr()
                    .add(1)
                    .cast::<*mut c_void>()
                    .read_unaligned();
                assert_eq!(iface, obj.cast());
                assert_eq!(ComObj::ref_count(obj), 3);
                com_call_release(iface);
                assert_eq!(ComObj::ref_count(obj), 2);
                InternalFreeObjRef(dst_ref.as_mut_ptr().add(1));
            }

            // Revoke WIP -> CompleteObjRef -> ReleaseMarshalObjRef -> FreeObjRef.
            let mut rev_ref = [0u8; OBJREF_SIZE];
            let mut rev_oxid = [0u8; size_of::<OxidInfo>()];
            let mut rev_local = 0;
            assert_eq!(
                InternalGetWindowPropInterface(
                    hwnd,
                    cookie,
                    TRUE,
                    rev_ref.as_mut_ptr().add(offset_of!(ObjRefMem, std)),
                    rev_oxid.as_mut_ptr(),
                ),
                S_OK
            );
            assert_eq!(
                InternalCompleteObjRef(
                    rev_ref.as_mut_ptr(),
                    rev_oxid.as_ptr(),
                    &IID_CUSTOM_TEST,
                    &mut rev_local,
                ),
                S_OK
            );
            assert_eq!(rev_local, TRUE);
            let rev_oxid_s = rev_oxid.as_ptr().cast::<OxidInfo>().read_unaligned();
            CoTaskMemFree(rev_oxid_s.psa.cast());

            assert_eq!(InternalReleaseMarshalObjRef(rev_ref.as_mut_ptr()), S_OK);
            assert_eq!(ComObj::ref_count(obj), 1);
            // Second release on already-released local IPID is idempotent S_OK and does not drop ref again.
            assert_eq!(InternalReleaseMarshalObjRef(rev_ref.as_mut_ptr()), S_OK);
            assert_eq!(ComObj::ref_count(obj), 1);

            let mut after_out = 0x5555usize as *mut c_void;
            assert_eq!(
                InternalUnmarshalObjRef(rev_ref.as_mut_ptr(), &mut after_out, FALSE),
                CO_E_OBJNOTCONNECTED
            );
            assert!(after_out.is_null());
            InternalFreeObjRef(rev_ref.as_mut_ptr());

            assert_ne!(DestroyWindow(hwnd), 0);
            com_call_release(obj.cast());

            // 2. Native COM object (CreateStreamOnHGlobal) with MSHLFLAGS_NORMAL (single unmarshal).
            let mut stm: *mut c_void = null_mut();
            assert_eq!(CreateStreamOnHGlobal(null_mut(), TRUE, &mut stm), S_OK);
            assert!(!stm.is_null());
            let mut stm_ref = [0u8; OBJREF_SIZE];
            assert_eq!(
                InternalMarshalObjRef(
                    stm_ref.as_mut_ptr(),
                    &IID_IUnknown,
                    stm,
                    0,
                    MSHCTX_INPROC,
                    null_mut(),
                ),
                S_OK
            );
            let stm_wire = stm_ref.as_ptr().cast::<ObjRefMem>().read_unaligned();
            assert_eq!(stm_wire.std.c_public_refs, NORMAL_EXT_REFS);
            let mut stm_out = null_mut();
            assert_eq!(
                InternalUnmarshalObjRef(stm_ref.as_mut_ptr(), &mut stm_out, TRUE),
                S_OK
            );
            assert!(!stm_out.is_null());
            com_call_release(stm_out);
            // Normal packet was consumed on first unmarshal.
            let mut stm_out2 = null_mut();
            assert_eq!(
                InternalUnmarshalObjRef(stm_ref.as_mut_ptr(), &mut stm_out2, FALSE),
                CO_E_OBJNOTCONNECTED
            );
            InternalFreeObjRef(stm_ref.as_mut_ptr());
            com_call_release(stm);
        }
    }

    #[test]
    fn cross_apartment_agility_disconnect_and_external_oxid() {
        let _serial = serial_guard();
        unsafe {
            let _com = ComInitGuard::sta();

            let apt_obj = ComObj::new(mock_vtbl(), MockObj::new(false, false));
            let agile_obj = ComObj::new(mock_vtbl(), MockObj::new(true, false));
            let no_marshal = ComObj::new(mock_vtbl(), MockObj::new(false, true));

            // INoMarshal rejected with CO_E_NOT_SUPPORTED.
            let mut nm_ref = [0u8; OBJREF_SIZE];
            assert_eq!(
                InternalMarshalObjRef(
                    nm_ref.as_mut_ptr(),
                    &IID_IUnknown,
                    no_marshal.cast(),
                    0,
                    MSHCTX_LOCAL,
                    null_mut(),
                ),
                CO_E_NOT_SUPPORTED
            );
            com_call_release(no_marshal.cast());

            // Marshal both apartment-bound and agile objects with TABLESTRONG.
            let mut apt_ref = [0u8; OBJREF_SIZE];
            let mut apt_oxid = [0u8; size_of::<OxidInfo>()];
            assert_eq!(
                InternalMarshalObjRef(
                    apt_ref.as_mut_ptr(),
                    &IID_CUSTOM_TEST,
                    apt_obj.cast(),
                    MSHLFLAGS_TABLESTRONG,
                    MSHCTX_LOCAL,
                    null_mut(),
                ),
                S_OK
            );
            assert_eq!(
                InternalFillLocalOXIDInfo(apt_ref.as_ptr(), apt_oxid.as_mut_ptr()),
                S_OK
            );

            let mut ag_ref = [0u8; OBJREF_SIZE];
            let mut ag_oxid = [0u8; size_of::<OxidInfo>()];
            assert_eq!(
                InternalMarshalObjRef(
                    ag_ref.as_mut_ptr(),
                    &IID_CUSTOM_TEST,
                    agile_obj.cast(),
                    MSHLFLAGS_TABLESTRONG,
                    MSHCTX_LOCAL,
                    null_mut(),
                ),
                S_OK
            );
            assert_eq!(
                InternalFillLocalOXIDInfo(ag_ref.as_ptr(), ag_oxid.as_mut_ptr()),
                S_OK
            );

            let apt_std = apt_ref
                .as_ptr()
                .add(offset_of!(ObjRefMem, std))
                .cast::<StdObjRef>()
                .read_unaligned();
            let ag_std = ag_ref
                .as_ptr()
                .add(offset_of!(ObjRefMem, std))
                .cast::<StdObjRef>()
                .read_unaligned();
            let apt_oxid_val = apt_oxid.as_ptr().cast::<OxidInfo>().read_unaligned();
            let mut forged = apt_oxid_val;
            forged.guid_process_id = Guid::ZERO;
            let mut local = 17;
            let mut candidate = apt_ref;
            assert_eq!(InternalCompleteObjRef(
                candidate.as_mut_ptr(), std::ptr::from_ref(&forged).cast(), &IID_CUSTOM_TEST, &mut local
            ), RPC_E_INVALID_OBJREF);
            assert_eq!(local, 17);
            assert_eq!(InternalUnmarshalObjRef(
                apt_ref.as_mut_ptr(), apt_ref.as_mut_ptr().add(1).cast(), FALSE
            ), E_INVALIDARG);
            let ag_oxid_val = ag_oxid.as_ptr().cast::<OxidInfo>().read_unaligned();
            let agile_addr = agile_obj as usize;

            // Worker STA thread: pfLocal must be FALSE; non-agile -> RPC_E_WRONG_THREAD; agile -> S_OK.
            let mut apt_oxid_bytes = apt_oxid;
            apt_oxid_bytes[offset_of!(OxidInfo, psa)..offset_of!(OxidInfo, psa) + 8].fill(0);
            let mut ag_oxid_bytes = ag_oxid;
            ag_oxid_bytes[offset_of!(OxidInfo, psa)..offset_of!(OxidInfo, psa) + 8].fill(0);
            let handle = std::thread::spawn(move || {
                let _wcom = ComInitGuard::sta();
                let mut w_apt = [0u8; OBJREF_SIZE];
                w_apt
                    .as_mut_ptr()
                    .add(offset_of!(ObjRefMem, std))
                    .cast::<StdObjRef>()
                    .write_unaligned(apt_std);
                let mut f_local = 1;
                assert_eq!(
                    InternalCompleteObjRef(
                        w_apt.as_mut_ptr(),
                        apt_oxid_bytes.as_ptr(),
                        &IID_CUSTOM_TEST,
                        &mut f_local,
                    ),
                    S_OK
                );
                assert_eq!(f_local, FALSE);
                let mut out = null_mut();
                assert_eq!(
                    InternalUnmarshalObjRef(w_apt.as_mut_ptr(), &mut out, FALSE),
                    RPC_E_WRONG_THREAD
                );
                assert_eq!(
                    InternalReleaseMarshalObjRef(w_apt.as_mut_ptr()),
                    RPC_E_WRONG_THREAD
                );
                InternalFreeObjRef(w_apt.as_mut_ptr());

                let mut w_ag = [0u8; OBJREF_SIZE];
                w_ag.as_mut_ptr()
                    .add(offset_of!(ObjRefMem, std))
                    .cast::<StdObjRef>()
                    .write_unaligned(ag_std);
                let mut f_local2 = 1;
                assert_eq!(
                    InternalCompleteObjRef(
                        w_ag.as_mut_ptr(),
                        ag_oxid_bytes.as_ptr(),
                        &IID_CUSTOM_TEST,
                        &mut f_local2,
                    ),
                    S_OK
                );
                assert_eq!(f_local2, FALSE);
                let mut out2 = null_mut();
                assert_eq!(
                    InternalUnmarshalObjRef(w_ag.as_mut_ptr(), &mut out2, FALSE),
                    S_OK
                );
                assert_eq!(out2 as usize, agile_addr);
                com_call_release(out2);
                InternalFreeObjRef(w_ag.as_mut_ptr());
            });
            handle.join().unwrap();

            assert_ne!(HeapFree(GetProcessHeap(), 0, apt_oxid_val.psa.cast()), 0);
            assert_ne!(HeapFree(GetProcessHeap(), 0, ag_oxid_val.psa.cast()), 0);

            // MTA worker verifies dwTid == 0 and OXIDF_MTASERVER.
            let mta_handle = std::thread::spawn(|| {
                let _mcom = ComInitGuard::mta();
                let mobj = ComObj::new(mock_vtbl(), MockObj::new(false, false));
                let mut mref = [0u8; OBJREF_SIZE];
                let mut moxid = [0u8; size_of::<OxidInfo>()];
                assert_eq!(
                    InternalMarshalObjRef(
                        mref.as_mut_ptr(),
                        &IID_IUnknown,
                        mobj.cast(),
                        0,
                        MSHCTX_LOCAL,
                        null_mut(),
                    ),
                    S_OK
                );
                assert_eq!(
                    InternalFillLocalOXIDInfo(mref.as_ptr(), moxid.as_mut_ptr()),
                    S_OK
                );
                let minfo = moxid.as_ptr().cast::<OxidInfo>().read_unaligned();
                assert_eq!(minfo.dw_tid, 0);
                assert_eq!(minfo.dw_flags, OXIDF_MTASERVER);
                assert_ne!(HeapFree(GetProcessHeap(), 0, minfo.psa.cast()), 0);
                assert_eq!(InternalReleaseMarshalObjRef(mref.as_mut_ptr()), S_OK);
                InternalFreeObjRef(mref.as_mut_ptr());
                com_call_release(mobj.cast());
            });
            mta_handle.join().unwrap();

            // CoDisconnectObject revokes live InternalMarshalObjRef entries.
            assert_eq!(ComObj::ref_count(apt_obj), 2);
            assert_eq!(CoDisconnectObject(apt_obj.cast(), 0), S_OK);
            assert_eq!(ComObj::ref_count(apt_obj), 1);
            let mut post_dc = null_mut();
            assert_eq!(
                InternalUnmarshalObjRef(apt_ref.as_mut_ptr(), &mut post_dc, FALSE),
                CO_E_OBJNOTCONNECTED
            );
            assert_eq!(InternalReleaseMarshalObjRef(apt_ref.as_mut_ptr()), S_OK);
            InternalFreeObjRef(apt_ref.as_mut_ptr());

            assert_eq!(InternalReleaseMarshalObjRef(ag_ref.as_mut_ptr()), S_OK);
            assert_eq!(ComObj::ref_count(agile_obj), 1);
            InternalFreeObjRef(ag_ref.as_mut_ptr());

            com_call_release(apt_obj.cast());
            com_call_release(agile_obj.cast());

            // External (foreign PID) OXID completed via InternalCompleteObjRef -> pfLocal = FALSE.
            let foreign_oxid = OxidInfo {
                dw_tid: 42,
                dw_pid: current_process_id().wrapping_add(777),
                dw_authn_hint: 1,
                version_major: 5,
                version_minor: 7,
                ipid_rem_unknown: IID_CUSTOM_TEST,
                dw_flags: 0,
                _pad: 0,
                psa: null_mut(),
                guid_process_id: IID_UNSUPPORTED,
            };
            let mut ext_ref = [0u8; OBJREF_SIZE];
            let ext_std = StdObjRef {
                flags: 0,
                c_public_refs: 5,
                oxid: 0xDEAD_BEEF_1234_5678,
                oid: 0x1111_2222,
                ipid: IID_UNSUPPORTED,
            };
            ext_ref
                .as_mut_ptr()
                .add(offset_of!(ObjRefMem, std))
                .cast::<StdObjRef>()
                .write_unaligned(ext_std);
            let mut ext_local = TRUE;
            assert_eq!(
                InternalCompleteObjRef(
                    ext_ref.as_mut_ptr(),
                    std::ptr::from_ref(&foreign_oxid).cast(),
                    &IID_IUnknown,
                    &mut ext_local,
                ),
                S_OK
            );
            assert_eq!(ext_local, FALSE);
            let mut dummy_oxid = [0u8; size_of::<OxidInfo>()];
            assert_eq!(
                InternalFillLocalOXIDInfo(ext_ref.as_ptr(), dummy_oxid.as_mut_ptr()),
                RPC_E_INVALID_OBJREF
            );
            let mut ext_out = null_mut();
            assert_eq!(
                InternalUnmarshalObjRef(ext_ref.as_mut_ptr(), &mut ext_out, FALSE),
                CO_E_OBJNOTCONNECTED
            );
            assert_eq!(
                InternalReleaseMarshalObjRef(ext_ref.as_mut_ptr()),
                CO_E_NOT_SUPPORTED
            );
            InternalFreeObjRef(ext_ref.as_mut_ptr());
        }
    }

    #[test]
    fn reentrancy_output_revalidation_errors_and_guard_pages() {
        let _serial = serial_guard();
        unsafe {
            let _com = ComInitGuard::sta();

            // Allocate 2 pages at 0x4000 stride: page 0 RW, page 1 NOACCESS.
            let pages = VirtualAlloc(
                null_mut(),
                GUARD_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!pages.is_null());
            let boundary = pages.add(GUARD_STRIDE);
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(boundary.cast(), GUARD_STRIDE, PAGE_NOACCESS, &mut old_prot),
                0
            );

            // 1. Reentrant ReleaseMarshalObjRef during UnmarshalObjRef QI must not deadlock.
            let re_obj = ComObj::new(mock_vtbl(), MockObj::new(false, false));
            let mut re_ref = [0u8; OBJREF_SIZE];
            assert_eq!(
                InternalMarshalObjRef(
                    re_ref.as_mut_ptr(),
                    &IID_IUnknown,
                    re_obj.cast(),
                    MSHLFLAGS_TABLESTRONG,
                    MSHCTX_LOCAL,
                    null_mut(),
                ),
                S_OK
            );
            // Set iid to IID_CUSTOM_TEST so mock_qi triggers reentrant InternalReleaseMarshalObjRef.
            let mut wire = re_ref.as_ptr().cast::<ObjRefMem>().read_unaligned();
            wire.iid = IID_CUSTOM_TEST;
            re_ref
                .as_mut_ptr()
                .cast::<ObjRefMem>()
                .write_unaligned(wire);
            ComObj::inner(re_obj)
                .reenter_release_objref
                .store(re_ref.as_mut_ptr() as usize, Ordering::Release);

            let mut out = null_mut();
            assert_eq!(
                InternalUnmarshalObjRef(re_ref.as_mut_ptr(), &mut out, FALSE),
                S_OK
            );
            assert_eq!(out, re_obj.cast());
            assert_eq!(
                ComObj::inner(re_obj)
                    .reenter_release_hr
                    .load(Ordering::SeqCst),
                S_OK
            );
            com_call_release(out);
            assert_eq!(ComObj::ref_count(re_obj), 1);
            InternalFreeObjRef(re_ref.as_mut_ptr());

            // 2. Reentrant Release during InternalReleaseMarshalObjRef must not deadlock.
            let other = ComObj::new(mock_vtbl(), MockObj::new(false, false));
            let mut re_ref2 = [0u8; OBJREF_SIZE];
            assert_eq!(
                InternalMarshalObjRef(
                    re_ref2.as_mut_ptr(),
                    &IID_IUnknown,
                    re_obj.cast(),
                    MSHLFLAGS_TABLESTRONG,
                    MSHCTX_LOCAL,
                    null_mut(),
                ),
                S_OK
            );
            ComObj::inner(re_obj)
                .reenter_marshal_on_release
                .store(other as usize, Ordering::Release);
            assert_eq!(InternalReleaseMarshalObjRef(re_ref2.as_mut_ptr()), S_OK);
            assert_eq!(
                ComObj::inner(re_obj)
                    .reenter_marshal_hr
                    .load(Ordering::SeqCst),
                S_OK
            );
            assert_eq!(ComObj::ref_count(other), 1);
            InternalFreeObjRef(re_ref2.as_mut_ptr());
            com_call_release(other.cast());

            // 3. Revalidate output pointer after QI callback protects output page to PAGE_NOACCESS.
            let dynamic_page =
                VirtualAlloc(null_mut(), GUARD_STRIDE, MEM_COMMIT_RESERVE, PAGE_READWRITE)
                    .cast::<u8>();
            assert!(!dynamic_page.is_null());

            // 3a. InternalMarshalObjRef output page becomes NOACCESS during QI.
            ComObj::inner(re_obj)
                .protect_page_on_qi
                .store(dynamic_page as usize, Ordering::Release);
            assert_eq!(
                InternalMarshalObjRef(
                    dynamic_page,
                    &IID_CUSTOM_TEST,
                    re_obj.cast(),
                    MSHLFLAGS_TABLESTRONG,
                    MSHCTX_LOCAL,
                    null_mut(),
                ),
                E_POINTER
            );
            assert!(ComObj::inner(re_obj).protect_done.load(Ordering::SeqCst));
            assert_eq!(ComObj::ref_count(re_obj), 1);

            // Restore RW for 3b: InternalUnmarshalObjRef ppv page becomes NOACCESS during QI.
            assert_ne!(
                VirtualProtect(
                    dynamic_page.cast(),
                    GUARD_STRIDE,
                    PAGE_READWRITE,
                    &mut old_prot
                ),
                0
            );
            let mut re_ref3 = [0u8; OBJREF_SIZE];
            assert_eq!(
                InternalMarshalObjRef(
                    re_ref3.as_mut_ptr(),
                    &IID_IUnknown,
                    re_obj.cast(),
                    MSHLFLAGS_TABLESTRONG,
                    MSHCTX_LOCAL,
                    null_mut(),
                ),
                S_OK
            );
            let mut w3 = re_ref3.as_ptr().cast::<ObjRefMem>().read_unaligned();
            w3.iid = IID_CUSTOM_TEST;
            re_ref3.as_mut_ptr().cast::<ObjRefMem>().write_unaligned(w3);
            ComObj::inner(re_obj)
                .protect_done
                .store(false, Ordering::SeqCst);
            ComObj::inner(re_obj)
                .protect_page_on_qi
                .store(dynamic_page as usize, Ordering::Release);
            assert_eq!(
                InternalUnmarshalObjRef(re_ref3.as_mut_ptr(), dynamic_page.cast(), FALSE),
                E_POINTER
            );
            assert!(ComObj::inner(re_obj).protect_done.load(Ordering::SeqCst));
            // Queried reference was released cleanly; only marshal entry + caller ref remain.
            assert_eq!(ComObj::ref_count(re_obj), 2);
            assert_eq!(InternalReleaseMarshalObjRef(re_ref3.as_mut_ptr()), S_OK);
            InternalFreeObjRef(re_ref3.as_mut_ptr());
            assert_eq!(ComObj::ref_count(re_obj), 1);
            assert_ne!(VirtualFree(dynamic_page.cast(), 0, MEM_RELEASE), 0);

            // 4. Error & guard-page checks (0x4000 stride).
            let mut ok_ref = [0u8; OBJREF_SIZE];
            let mut ok_oxid = [0u8; size_of::<OxidInfo>()];
            let mut ok_local = 0;
            let mut ok_ppv = null_mut();

            assert_eq!(
                InternalMarshalObjRef(null_mut(), &IID_IUnknown, re_obj.cast(), 0, 0, null_mut()),
                E_POINTER
            );
            assert_eq!(
                InternalMarshalObjRef(
                    ok_ref.as_mut_ptr(),
                    std::ptr::null(),
                    re_obj.cast(),
                    0,
                    0,
                    null_mut()
                ),
                E_POINTER
            );
            assert_eq!(
                InternalMarshalObjRef(
                    ok_ref.as_mut_ptr(),
                    &IID_IUnknown,
                    null_mut(),
                    0,
                    0,
                    null_mut()
                ),
                E_INVALIDARG
            );
            assert_eq!(
                InternalMarshalObjRef(
                    ok_ref.as_mut_ptr(),
                    &IID_IUnknown,
                    re_obj.cast(),
                    0,
                    MSHCTX_LOCAL,
                    1usize as *mut c_void,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                InternalMarshalObjRef(
                    ok_ref.as_mut_ptr(),
                    &IID_IUnknown,
                    re_obj.cast(),
                    0x80,
                    MSHCTX_LOCAL,
                    null_mut(),
                ),
                E_INVALIDARG
            );
            assert_eq!(
                InternalMarshalObjRef(
                    ok_ref.as_mut_ptr(),
                    &IID_IUnknown,
                    re_obj.cast(),
                    0,
                    MSHCTX_DIFFERENTMACHINE,
                    null_mut(),
                ),
                CO_E_NOT_SUPPORTED
            );
            assert_eq!(
                InternalMarshalObjRef(
                    ok_ref.as_mut_ptr(),
                    &IID_IUnknown,
                    re_obj.cast(),
                    MSHLFLAGS_TABLEWEAK,
                    MSHCTX_LOCAL,
                    null_mut(),
                ),
                CO_E_NOT_SUPPORTED
            );
            assert_eq!(
                InternalMarshalObjRef(
                    ok_ref.as_mut_ptr(),
                    &IID_UNSUPPORTED,
                    re_obj.cast(),
                    0,
                    MSHCTX_LOCAL,
                    null_mut(),
                ),
                E_NOINTERFACE
            );

            // Guard boundary straddles (0x4000 stride) for all 6 exports.
            assert_eq!(
                InternalMarshalObjRef(
                    boundary.sub(OBJREF_SIZE - 1),
                    &IID_IUnknown,
                    re_obj.cast(),
                    0,
                    0,
                    null_mut(),
                ),
                E_POINTER
            );
            assert_eq!(
                InternalMarshalObjRef(
                    ok_ref.as_mut_ptr(),
                    boundary.sub(8).cast(),
                    re_obj.cast(),
                    0,
                    0,
                    null_mut(),
                ),
                E_POINTER
            );
            assert_eq!(
                InternalFillLocalOXIDInfo(boundary.sub(OBJREF_SIZE - 1), ok_oxid.as_mut_ptr()),
                E_POINTER
            );
            assert_eq!(
                InternalFillLocalOXIDInfo(ok_ref.as_ptr(), boundary.sub(size_of::<OxidInfo>() - 1)),
                E_POINTER
            );
            assert_eq!(
                InternalCompleteObjRef(
                    boundary.sub(OBJREF_SIZE - 1),
                    ok_oxid.as_ptr(),
                    &IID_IUnknown,
                    &mut ok_local,
                ),
                E_POINTER
            );
            assert_eq!(
                InternalCompleteObjRef(
                    ok_ref.as_mut_ptr(),
                    boundary.sub(size_of::<OxidInfo>() - 1),
                    &IID_IUnknown,
                    &mut ok_local,
                ),
                E_POINTER
            );
            assert_eq!(
                InternalCompleteObjRef(
                    ok_ref.as_mut_ptr(),
                    ok_oxid.as_ptr(),
                    boundary.sub(8).cast(),
                    &mut ok_local,
                ),
                E_POINTER
            );
            assert_eq!(
                InternalCompleteObjRef(
                    ok_ref.as_mut_ptr(),
                    ok_oxid.as_ptr(),
                    &IID_IUnknown,
                    boundary.sub(2).cast(),
                ),
                E_POINTER
            );
            // Invalid `pOxidInfo->psa` straddling guard boundary.
            let bad_psa_oxid = OxidInfo {
                dw_tid: 0,
                dw_pid: current_process_id(),
                dw_authn_hint: 1,
                version_major: 5,
                version_minor: 7,
                ipid_rem_unknown: Guid::ZERO,
                dw_flags: 0,
                _pad: 0,
                psa: boundary.sub(2),
                guid_process_id: Guid::ZERO,
            };
            assert_eq!(
                InternalCompleteObjRef(
                    ok_ref.as_mut_ptr(),
                    std::ptr::from_ref(&bad_psa_oxid).cast(),
                    &IID_IUnknown,
                    &mut ok_local,
                ),
                E_POINTER
            );
            assert_eq!(
                InternalUnmarshalObjRef(boundary.sub(OBJREF_SIZE - 1), &mut ok_ppv, FALSE),
                E_POINTER
            );
            assert_eq!(
                InternalUnmarshalObjRef(ok_ref.as_mut_ptr(), boundary.sub(4).cast(), FALSE),
                E_POINTER
            );
            assert_eq!(
                InternalReleaseMarshalObjRef(boundary.sub(OBJREF_SIZE - 1)),
                E_POINTER
            );
            // OBJREF_CUSTOM must be rejected with RPC_E_INVALID_OBJREF.
            let custom_wire = ObjRefMem {
                signature: OBJREF_SIGNATURE,
                flags: OBJREF_CUSTOM,
                iid: IID_IUnknown,
                std: StdObjRef::default(),
                oxid_entry: 0,
                tail: [0u8; 16],
            };
            ok_ref
                .as_mut_ptr()
                .cast::<ObjRefMem>()
                .write_unaligned(custom_wire);
            assert_eq!(
                InternalReleaseMarshalObjRef(ok_ref.as_mut_ptr()),
                RPC_E_INVALID_OBJREF
            );
            assert_eq!(
                InternalUnmarshalObjRef(ok_ref.as_mut_ptr(), &mut ok_ppv, FALSE),
                RPC_E_INVALID_OBJREF
            );
            // InternalFreeObjRef on NULL, guard boundary, and OBJREF_CUSTOM must not fault.
            InternalFreeObjRef(null_mut());
            InternalFreeObjRef(boundary.sub(OBJREF_SIZE - 1));
            InternalFreeObjRef(boundary);
            InternalFreeObjRef(ok_ref.as_mut_ptr());

            // Verify zero leaked active entries for re_obj.
            let active_for_re = {
                let st = state();
                let addr = re_obj as usize;
                st.entries.values().filter(|e| e.canonical == addr).count()
            };
            assert_eq!(active_for_re, 0);

            com_call_release(re_obj.cast());
            assert_ne!(VirtualFree(pages.cast(), 0, MEM_RELEASE), 0);
        }
    }
}
