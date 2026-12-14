//! Local `MFCreateRemoteDesktopPlugin` (`IMFRemoteDesktopPlugin`) for `mf.dll`.
//!
//! Interface contract follows Microsoft Media Foundation SDK `mfidl.h`
//! (`MFCreateRemoteDesktopPlugin`, `IMFRemoteDesktopPlugin::UpdateTopology`,
//! `MF_TOPOLOGY_DXVA_MODE`, `MF_TOPOLOGY_HARDWARE_MODE`, `MF_TOPONODE_D3DAWARE`).
//!
//! `UpdateTopology` validates the supplied `IMFTopology` and normalizes it for
//! software/local-compatible playback by disabling DXVA and hardware-MFT modes
//! on the topology and clearing `MF_TOPONODE_D3DAWARE` on transform and output
//! nodes. Windows Terminal Services / RDP virtual-channel media sink redirection
//! is not implemented.

use std::ffi::c_void;
use std::sync::OnceLock;

use crate::com::{
    com_add_ref, com_call_qi, com_call_slot, com_release, guid, qi_helper, register_vtable_once,
    write_null_out, ComObj, Guid,
};
use crate::types::{E_INVALIDARG, E_POINTER, HRESULT, S_OK};

use super::{
    check_hr, receive_com, IID_IMFTopology, MF_TOPOLOGY_OUTPUT_NODE, MF_TOPOLOGY_TRANSFORM_NODE,
};

// Verified against Windows 10 SDK mfidl.h:15166.
pub(super) const IID_IMFRemoteDesktopPlugin: Guid =
    guid("1cde6309-cae0-4940-907e-c1ec9c3d1d4a");

// Verified against Windows 10 SDK mfidl.h.
pub(super) const MF_TOPOLOGY_DXVA_MODE: Guid = guid("1e8d34f6-f5ab-4e23-bb88-874aa3a1a74d");
pub(super) const MF_TOPOLOGY_HARDWARE_MODE: Guid = guid("d2d362fd-4e4f-4191-a579-c618b66706af");
pub(super) const MF_TOPONODE_D3DAWARE: Guid = guid("494bbced-b031-4e38-97c4-d5422dd618dc");

pub(super) const MFTOPOLOGY_DXVA_NONE: u32 = 1;
pub(super) const MFTOPOLOGY_HWMODE_SOFTWARE_ONLY: u32 = 0;

struct RemoteDesktopInner;
type RemoteDesktopObj = ComObj<RemoteDesktopInner>;

unsafe extern "win64" fn rdp_qi(
    this: *mut RemoteDesktopObj,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IMFRemoteDesktopPlugin])
}

unsafe fn set_u32(attrs: *mut c_void, key: &Guid, value: u32) -> Result<(), HRESULT> {
    // IMFAttributes::SetUINT32 is slot 21.
    check_hr(com_call_slot(
        attrs,
        21,
        (key as *const Guid) as u64,
        value as u64,
        0,
    ))
}

unsafe fn update_topology_impl(p_topology: *mut c_void) -> Result<(), HRESULT> {
    let topo = receive_com(|out| com_call_qi(p_topology, &IID_IMFTopology, out))?;

    // IMFTopology::GetNodeCount is slot 36 (WORD *pwNodes).
    let mut node_count = 0u16;
    check_hr(com_call_slot(
        topo.as_ptr(),
        36,
        (&raw mut node_count) as u64,
        0,
        0,
    ))?;

    for idx in 0..node_count {
        // IMFTopology::GetNode is slot 37 (WORD wIndex, IMFTopologyNode **ppNode).
        let node = receive_com(|out| {
            com_call_slot(topo.as_ptr(), 37, idx as u64, out as u64, 0)
        })?;
        // IMFTopologyNode::GetNodeType is slot 35.
        let mut node_type = u32::MAX;
        check_hr(com_call_slot(
            node.as_ptr(),
            35,
            (&raw mut node_type) as u64,
            0,
            0,
        ))?;
        if node_type == MF_TOPOLOGY_OUTPUT_NODE || node_type == MF_TOPOLOGY_TRANSFORM_NODE {
            set_u32(node.as_ptr(), &MF_TOPONODE_D3DAWARE, 0)?;
        }
    }

    set_u32(topo.as_ptr(), &MF_TOPOLOGY_DXVA_MODE, MFTOPOLOGY_DXVA_NONE)?;
    set_u32(
        topo.as_ptr(),
        &MF_TOPOLOGY_HARDWARE_MODE,
        MFTOPOLOGY_HWMODE_SOFTWARE_ONLY,
    )?;
    Ok(())
}

unsafe extern "win64" fn rdp_update_topology(
    this: *mut RemoteDesktopObj,
    p_topology: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_topology.is_null() {
        return E_POINTER;
    }
    match update_topology_impl(p_topology) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

fn rdp_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            rdp_qi as *const () as usize,
            com_add_ref::<RemoteDesktopInner> as *const () as usize,
            com_release::<RemoteDesktopInner> as *const () as usize,
            rdp_update_topology as *const () as usize,
        ]
    })
}

/// `STDAPI MFCreateRemoteDesktopPlugin(IMFRemoteDesktopPlugin **ppPlugin);` (`mfidl.h`).
pub unsafe extern "win64" fn MFCreateRemoteDesktopPlugin(
    pp_plugin: *mut *mut c_void,
) -> HRESULT {
    if pp_plugin.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_plugin);
    pp_plugin.write_unaligned(RemoteDesktopObj::new(rdp_vtable(), RemoteDesktopInner).cast());
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, IID_IUnknown};
    use crate::misc::mf::{
        MFCreateTopology, MFCreateTopologyNode, MF_TOPOLOGY_SOURCESTREAM_NODE,
    };
    use crate::misc::mfplat::{IID_IMFAttributes, MFCreateAttributes};
    use crate::types::E_NOINTERFACE;
    use std::ptr::null_mut;

    unsafe fn get_u32(attrs: *mut c_void, key: &Guid) -> u32 {
        let mut val = u32::MAX;
        assert_eq!(
            com_call_slot(attrs, 7, (key as *const Guid) as u64, (&raw mut val) as u64, 0),
            S_OK
        );
        val
    }

    #[test]
    fn remote_desktop_plugin_validates_and_normalizes_topology() {
        unsafe {
            assert_eq!(MFCreateRemoteDesktopPlugin(null_mut()), E_POINTER);

            // Unaligned output buffer.
            let mut raw = [0xD5u8; 10];
            let out = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(MFCreateRemoteDesktopPlugin(out), S_OK);
            assert_eq!((raw[0], raw[9]), (0xD5, 0xD5));
            let plugin = out.read_unaligned();
            assert!(!plugin.is_null());

            // QueryInterface checks.
            let mut unk: *mut c_void = null_mut();
            assert_eq!(com_call_qi(plugin, &IID_IUnknown, &mut unk), S_OK);
            assert_eq!(unk, plugin);
            com_call_release(unk);

            let mut rdp: *mut c_void = null_mut();
            assert_eq!(com_call_qi(plugin, &IID_IMFRemoteDesktopPlugin, &mut rdp), S_OK);
            assert_eq!(rdp, plugin);
            com_call_release(rdp);

            let mut bad: *mut c_void = 1usize as *mut c_void;
            assert_eq!(com_call_qi(plugin, &IID_IMFAttributes, &mut bad), E_NOINTERFACE);
            assert!(bad.is_null());

            // Negative UpdateTopology inputs: NULL and non-topology COM object.
            assert_eq!(com_call_slot(plugin, 3, 0, 0, 0), E_POINTER);
            let attrs = receive_com(|p| MFCreateAttributes(p, 1)).unwrap();
            assert_eq!(com_call_slot(plugin, 3, attrs.as_ptr() as u64, 0, 0), E_NOINTERFACE);

            // Empty topology succeeds and receives software/no-DXVA attributes.
            let empty_topo = receive_com(|p| MFCreateTopology(p)).unwrap();
            assert_eq!(com_call_slot(plugin, 3, empty_topo.as_ptr() as u64, 0, 0), S_OK);
            assert_eq!(get_u32(empty_topo.as_ptr(), &MF_TOPOLOGY_DXVA_MODE), MFTOPOLOGY_DXVA_NONE);
            assert_eq!(
                get_u32(empty_topo.as_ptr(), &MF_TOPOLOGY_HARDWARE_MODE),
                MFTOPOLOGY_HWMODE_SOFTWARE_ONLY
            );

            // Populated topology: source -> transform -> output, initially hardware/D3D-aware.
            let topo = receive_com(|p| MFCreateTopology(p)).unwrap();
            set_u32(topo.as_ptr(), &MF_TOPOLOGY_DXVA_MODE, 2).unwrap(); // MFTOPOLOGY_DXVA_FULL
            set_u32(topo.as_ptr(), &MF_TOPOLOGY_HARDWARE_MODE, 1).unwrap(); // USE_HARDWARE

            let src = receive_com(|p| MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE, p))
                .unwrap();
            let xform =
                receive_com(|p| MFCreateTopologyNode(MF_TOPOLOGY_TRANSFORM_NODE, p)).unwrap();
            let out_node =
                receive_com(|p| MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE, p)).unwrap();

            for n in [&src, &xform, &out_node] {
                set_u32(n.as_ptr(), &MF_TOPONODE_D3DAWARE, 1).unwrap();
                assert_eq!(com_call_slot(topo.as_ptr(), 34, n.as_ptr() as u64, 0, 0), S_OK);
            }
            // ConnectOutput (slot 40): src:0 -> xform:0 -> out_node:0
            assert_eq!(com_call_slot(src.as_ptr(), 40, 0, xform.as_ptr() as u64, 0), S_OK);
            assert_eq!(com_call_slot(xform.as_ptr(), 40, 0, out_node.as_ptr() as u64, 0), S_OK);

            assert_eq!(com_call_slot(plugin, 3, topo.as_ptr() as u64, 0, 0), S_OK);

            assert_eq!(get_u32(topo.as_ptr(), &MF_TOPOLOGY_DXVA_MODE), MFTOPOLOGY_DXVA_NONE);
            assert_eq!(
                get_u32(topo.as_ptr(), &MF_TOPOLOGY_HARDWARE_MODE),
                MFTOPOLOGY_HWMODE_SOFTWARE_ONLY
            );
            assert_eq!(get_u32(src.as_ptr(), &MF_TOPONODE_D3DAWARE), 1);
            assert_eq!(get_u32(xform.as_ptr(), &MF_TOPONODE_D3DAWARE), 0);
            assert_eq!(get_u32(out_node.as_ptr(), &MF_TOPONODE_D3DAWARE), 0);

            let mut count = 0u16;
            assert_eq!(
                com_call_slot(topo.as_ptr(), 36, (&raw mut count) as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 3);

            assert_eq!(com_call_release(plugin), 0);
        }
    }
}
