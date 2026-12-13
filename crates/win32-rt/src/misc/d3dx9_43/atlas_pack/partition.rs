// SPDX-License-Identifier: LGPL-2.1-or-later
// ABI from Wine 12.0-rc2 include/d3dx9mesh.h (C) 2009 David Adam,
// 2010 Tony Wasserka. See LICENSE-LGPL-2.1.
//! <https://learn.microsoft.com/windows/win32/direct3d9/d3dxuvatlascreate>
//! <https://learn.microsoft.com/windows/win32/direct3d9/d3dxuvatlaspartition>

use super::super::{blob, mesh_parts::device};
use super::*;
use std::ptr::null_mut;

type Out = *mut Object;

struct Outputs {
    mesh: Out,
    labels: Out,
    remap: Out,
    edges: Out,
    stretch: *mut f32,
    count: *mut u32,
}
impl Outputs {
    fn check(&self, packing: bool) -> Hr {
        if self.mesh.is_null() || (!packing && self.edges.is_null()) {
            return Err(D3DERR_INVALIDCALL);
        }
        let entries = [
            (self.mesh as usize, 8),
            (self.labels as usize, 8),
            (self.remap as usize, 8),
            (self.edges as usize, 8),
            (self.stretch as usize, 4),
            (self.count as usize, 4),
        ];
        for (i, &(p, size)) in entries.iter().enumerate() {
            if p == 0 {
                continue;
            }
            checked_range(p as *const u8, size, true)?;
            if entries[..i]
                .iter()
                .any(|&(q, n)| q != 0 && q < p.saturating_add(size) && p < q.saturating_add(n))
            {
                return Err(D3DERR_INVALIDCALL);
            }
        }
        Ok(())
    }
}

unsafe fn buffer(out: Out, values: impl IntoIterator<Item = u32>) {
    if !out.is_null() {
        out.write_unaligned(blob::new(
            values.into_iter().flat_map(u32::to_le_bytes).collect(),
        ));
    }
}

unsafe fn split(
    raw: Object,
    maximum: u32,
    stretch: f32,
    sheet: Option<Sheet>,
    index: u32,
    adjacency: *const u32,
    forced: *const u32,
    imt: *const f32,
    callback: Callback,
    frequency: f32,
    flags: u32,
    out: Outputs,
) -> Hr {
    if raw.is_null()
        || adjacency.is_null()
        || index > 15
        || !(0.0..=1.0).contains(&stretch)
        || flags & !3 != 0
    {
        return Err(D3DERR_INVALIDCALL);
    }
    let packing = sheet.is_some();
    out.check(packing)?;
    if callback.address != 0 {
        callback.check()?;
        if !(0.0..=1.0).contains(&frequency) {
            return Err(D3DERR_INVALIDCALL);
        }
    }
    let mesh = Mesh(raw);
    let src = Geometry::read(mesh)?;
    let dev = device(mesh)?;
    let nf = src.faces.len();
    let edges = read_index_buffer(adjacency.cast(), nf as u32, true)?;
    let forced = if forced.is_null() {
        vec![[NONE; 3]; nf]
    } else {
        read_index_buffer(forced.cast(), nf as u32, true)?
    };
    if !imt.is_null() {
        // A single isotropic metric scales the whole atlas uniformly. A
        // spatially varying signal requires a weighted parameterization.
        checked_range(imt, nf * 3, false)?;
        let diagonal = imt.read_unaligned();
        for i in 0..nf {
            let [x, y, z] = imt.cast::<[f32; 3]>().add(i).read_unaligned();
            if !x.is_finite() || x < 0. || x != diagonal || y != 0. || z != diagonal {
                log::warn!("D3DXUVAtlas: varying or anisotropic metric tensors are unsupported");
                return Err(D3DERR_INVALIDCALL);
            }
        }
    }
    callback.progress(0, 4)?;
    let mut map = parameterize::parameterize(&src, &edges, &forced, index, flags, stretch)?;
    if maximum > 0 && maximum < map.count {
        if !out.count.is_null() {
            checked_range(out.count, 1, true)?;
            out.count.write_unaligned(map.count);
        }
        return Err(D3DERR_INVALIDCALL);
    }
    if frequency <= 0.5 {
        callback.progress(2, 4)?;
    }
    if let Some(sheet) = sheet {
        map.pack(index, sheet)?;
    }
    let object = map.geom.create(dev.ptr(), map.geom.options)?;
    drop(dev);
    callback.progress(4, 4)?;
    out.check(packing)?;
    buffer(out.labels, map.labels);
    buffer(out.remap, map.remap);
    buffer(out.edges, map.adjacency.into_iter().flatten());
    if !out.stretch.is_null() {
        out.stretch.write_unaligned(map.stretch);
    }
    if !out.count.is_null() {
        out.count.write_unaligned(map.count);
    }
    out.mesh.write_unaligned(object.into_raw());
    Ok(())
}

pub(in super::super) unsafe extern "win64" fn partition_atlas(
    mesh: Object,
    maximum: u32,
    stretch: f32,
    index: u32,
    adjacency: *const u32,
    forced: *const u32,
    imt: *const f32,
    callback: usize,
    frequency: f32,
    context: Object,
    flags: u32,
    output: Out,
    labels: Out,
    remap: Out,
    edges: Out,
    achieved: *mut f32,
    count: *mut u32,
) -> HRESULT {
    let out = Outputs {
        mesh: output,
        labels,
        remap,
        edges,
        stretch: achieved,
        count,
    };
    split(
        mesh,
        maximum,
        stretch,
        None,
        index,
        adjacency,
        forced,
        imt,
        Callback {
            address: callback,
            context,
        },
        frequency,
        flags,
        out,
    )
    .err()
    .unwrap_or(S_OK)
}

pub(in super::super) unsafe extern "win64" fn create_atlas(
    mesh: Object,
    maximum: u32,
    stretch: f32,
    width: u32,
    height: u32,
    gutter: f32,
    index: u32,
    adjacency: *const u32,
    forced: *const u32,
    imt: *const f32,
    callback: usize,
    frequency: f32,
    context: Object,
    flags: u32,
    output: Out,
    labels: Out,
    remap: Out,
    achieved: *mut f32,
    count: *mut u32,
) -> HRESULT {
    let out = Outputs {
        mesh: output,
        labels,
        remap,
        edges: null_mut(),
        stretch: achieved,
        count,
    };
    Sheet::new(width, height, gutter)
        .and_then(|sheet| {
            split(
                mesh,
                maximum,
                stretch,
                Some(sheet),
                index,
                adjacency,
                forced,
                imt,
                Callback {
                    address: callback,
                    context,
                },
                frequency,
                flags,
                out,
            )
        })
        .err()
        .unwrap_or(S_OK)
}

// host_call_asm forwards sixteen integer slots and the first four XMMs.
// Snapshot the remaining stack words from the same incoming Win64 call
// before any guest callback. Slots are zero-based and include shadow space.
#[cfg(target_arch = "aarch64")]
unsafe fn tail<const N: usize>() -> Option<[u64; N]> {
    let (lo, hi) = crate::incoming_rsp();
    let start = lo.checked_add(16 * 8)?;
    if lo == 0 || start.checked_add((N * 8) as u64)? > hi {
        return None;
    }
    let p = start as *const [u64; N];
    checked_range(p, 1, false).ok()?;
    Some(p.read_unaligned())
}

#[cfg(target_arch = "aarch64")]
pub(in super::super) mod partition_atlas {
    use super::*;
    pub(crate) unsafe extern "C" fn bridge(
        a: u64,
        b: u64,
        _c: u64,
        d: u64,
        e: u64,
        f: u64,
        g: u64,
        h: u64,
        i: u64,
        j: u64,
        k: u64,
        l: u64,
        m: u64,
        n: u64,
        o: u64,
        p: u64,
        _x0: f64,
        _x1: f64,
        x2: f64,
        _x3: f64,
    ) -> HRESULT {
        let Some([q]) = tail() else {
            return D3DERR_INVALIDCALL;
        };
        super::partition_atlas(
            a as Object,
            b as u32,
            f32::from_bits(x2.to_bits() as u32),
            d as u32,
            e as _,
            f as _,
            g as _,
            h as usize,
            f32::from_bits(i as u32),
            j as Object,
            k as u32,
            l as Out,
            m as Out,
            n as Out,
            o as Out,
            p as _,
            q as _,
        )
    }
}

#[cfg(target_arch = "aarch64")]
pub(in super::super) mod create_atlas {
    use super::*;
    pub(crate) unsafe extern "C" fn bridge(
        a: u64,
        b: u64,
        _c: u64,
        d: u64,
        e: u64,
        f: u64,
        g: u64,
        h: u64,
        i: u64,
        j: u64,
        k: u64,
        l: u64,
        m: u64,
        n: u64,
        o: u64,
        p: u64,
        _x0: f64,
        _x1: f64,
        x2: f64,
        _x3: f64,
    ) -> HRESULT {
        let Some([q, r, s]) = tail() else {
            return D3DERR_INVALIDCALL;
        };
        super::create_atlas(
            a as Object,
            b as u32,
            f32::from_bits(x2.to_bits() as u32),
            d as u32,
            e as u32,
            f32::from_bits(f as u32),
            g as u32,
            h as _,
            i as _,
            j as _,
            k as usize,
            f32::from_bits(l as u32),
            m as Object,
            n as u32,
            o as Out,
            p as Out,
            q as Out,
            r as _,
            s as _,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::mesh_object::{tests::TestDevice, Interface};
    use super::*;
    use std::ptr::null;

    unsafe fn scene() -> Geometry {
        let layout = Layout::from_fvf(0x102).unwrap();
        let points = [
            [0f32, 0., 0.],
            [2., 0., 0.],
            [0., 1., 0.],
            [2., 1., 0.],
            [3., 0., 0.],
            [4., 0., 0.],
            [4., 2., 0.],
        ];
        let vertices = points
            .into_iter()
            .flat_map(|p| p.into_iter().chain([0., 0.]))
            .flat_map(f32::to_le_bytes)
            .collect();
        Geometry {
            layout,
            vertices,
            faces: vec![[0, 1, 2], [2, 1, 3], [4, 5, 6]],
            attributes: vec![0, 1, 0],
            options: 0x220,
        }
    }
    const ADJ: [u32; 9] = [NONE, 1, NONE, 0, NONE, NONE, NONE, NONE, NONE];

    #[test]
    fn partition_obeys_forced_edges_and_packs_disconnected_charts() {
        unsafe {
            let mut dev = TestDevice::new();
            let src = scene().create(dev.ptr(), 0x220).unwrap();
            let mut raw = 5usize as Object;
            let mut edges = null_mut();
            let mut count = 0;
            let mut achieved = -1.;
            let args = |n, ptr: &mut Object, e: &mut Object, max: &mut f32, c: &mut u32| {
                partition_atlas(
                    src.ptr(),
                    n,
                    0.,
                    0,
                    ADJ.as_ptr(),
                    ADJ.as_ptr(),
                    null(),
                    0,
                    0.,
                    null_mut(),
                    0,
                    ptr,
                    null_mut(),
                    null_mut(),
                    e,
                    max,
                    c,
                )
            };
            assert_eq!(
                args(1, &mut raw, &mut edges, &mut achieved, &mut count),
                D3DERR_INVALIDCALL
            );
            assert_eq!((raw as usize, count, achieved), (5, 2, -1.));
            assert_eq!(
                args(2, &mut raw, &mut edges, &mut achieved, &mut count),
                S_OK
            );
            let partition = Interface::adopt(raw).unwrap();
            let _edges = Interface::adopt(edges).unwrap();
            assert_eq!(Mesh(partition.ptr()).get(5).unwrap(), 7);
            assert_eq!((count, achieved), (2, 0.));
            let mut labels = null_mut();
            let mut remap = null_mut();
            assert_eq!(
                create_atlas(
                    src.ptr(),
                    0,
                    0.,
                    256,
                    128,
                    2.,
                    0,
                    ADJ.as_ptr(),
                    null(),
                    null(),
                    0,
                    0.,
                    null_mut(),
                    2,
                    &mut raw,
                    &mut labels,
                    &mut remap,
                    &mut achieved,
                    &mut count
                ),
                S_OK
            );
            let result = Interface::adopt(raw).unwrap();
            let _labels = Interface::adopt(labels).unwrap();
            let _remap = Interface::adopt(remap).unwrap();
            let geom = Geometry::read(Mesh(result.ptr())).unwrap();
            assert_eq!(geom.attributes, [0, 1, 0]);
            let uv: Vec<_> = geom
                .vertices
                .chunks_exact(20)
                .map(|row| [12, 16].map(|i| f32::from_le_bytes(row[i..i + 4].try_into().unwrap())))
                .collect();
            assert!(uv.iter().flatten().all(|v| (0.0..=1.0).contains(v)));
            assert_ne!(uv[0], uv[4]);
            for face in geom.faces {
                assert!(area(face.map(|i| uv[i as usize].map(f64::from))) > 0.);
            }
        }
    }
    #[test]
    fn null_partition_adjacency_and_anisotropic_metrics_do_not_publish() {
        unsafe {
            let mut dev = TestDevice::new();
            let src = scene().create(dev.ptr(), 0x220).unwrap();
            let mut ptr = 7usize as Object;
            assert_eq!(
                partition_atlas(
                    src.ptr(),
                    0,
                    0.,
                    0,
                    ADJ.as_ptr(),
                    null(),
                    null(),
                    0,
                    0.,
                    null_mut(),
                    0,
                    &mut ptr,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                D3DERR_INVALIDCALL
            );
            let mut adj = null_mut();
            assert_eq!(
                partition_atlas(
                    src.ptr(),
                    0,
                    0.,
                    0,
                    ADJ.as_ptr(),
                    null(),
                    [1f32; 9].as_ptr(),
                    0,
                    0.,
                    null_mut(),
                    0,
                    &mut ptr,
                    null_mut(),
                    null_mut(),
                    &mut adj,
                    null_mut(),
                    null_mut()
                ),
                D3DERR_INVALIDCALL
            );
            assert_eq!(ptr as usize, 7);
            assert!(adj.is_null());
        }
    }
}
