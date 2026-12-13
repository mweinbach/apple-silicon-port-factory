// SPDX-License-Identifier: LGPL-2.1-or-later
// Font selection and metrics adapted from Wine 12.0-rc2 dlls/d3dx9_36/
// {mesh.c,tests/mesh.c}. Copyright (C) 2005 Henri Verbeet, 2006 Ivan Gyurdiev,
// 2008-2009 David Adam, 2008 Luis Busquets, 2009 Henri Verbeet for CodeWeavers,
// 2010 Tony Wasserka, 2011 Dylan Smith, 2011 Michael Mc Donnell,
// 2013 Christian Costa. See LICENSE-LGPL-2.1.
//! Build a managed mesh from the selected font's native GDI outlines.
//! Materialize a design-size font and restore the DC before device callbacks.

use super::super::font;
use super::*;
use crate::misc::gdi32 as gdi;

mod contours;
mod solid;

type Metrics = [f32; 6];

struct Selected {
    dc: usize,
    font: usize,
    old: usize,
}
impl Drop for Selected {
    fn drop(&mut self) {
        unsafe {
            gdi::SelectObject(self.dc, self.old);
            gdi::DeleteObject(self.font);
        }
    }
}

unsafe fn design_font(dc: usize) -> Hr<(Selected, u32)> {
    let mut lf = [0u8; 92];
    let mut otm = [0u8; 232];
    let selected = gdi::GetCurrentObject(dc, 6);
    if selected == 0
        || gdi::GetObjectW(selected, 92, lf.as_mut_ptr()) != 92
        || gdi::GetOutlineTextMetricsW(dc, 232, otm.as_mut_ptr()) < 100
    {
        return Err(D3DERR_INVALIDCALL);
    }
    // Win64 OUTLINETEXTMETRICW::otmEMSquare. Match GetGlyphOutlineW
    // against LOGFONTW at this height with the usual width selection.
    let em = u32::from_le_bytes(otm[96..100].try_into().unwrap());
    if !(1..=16384).contains(&em) {
        return Err(D3DERR_INVALIDCALL);
    }
    lf[..4].copy_from_slice(&em.to_le_bytes());
    lf[4..8].fill(0);
    let font = gdi::CreateFontIndirectW(lf.as_ptr());
    if font == 0 {
        return Err(crate::types::E_OUTOFMEMORY);
    }
    let old = gdi::SelectObject(dc, font);
    if old == 0 {
        gdi::DeleteObject(font);
        return Err(D3DERR_INVALIDCALL);
    }
    Ok((Selected { dc, font, old }, em))
}

unsafe fn geometry(
    dc: usize,
    units: &[u16],
    deviation: f32,
    depth: f32,
) -> Hr<(Geometry, Vec<Metrics>)> {
    let (_selected, em) = design_font(dc)?;
    let deviation = if deviation == 0. {
        1. / em as f64
    } else {
        deviation as f64
    };
    let mut mesh = Geometry::new(0, 0, Weld::Position)?;
    let mut metrics = reserve(units.len())?;
    let mut offset = 0.;
    for &unit in units {
        let (gm, bytes) = font::outline(dc, unit, 2).map_err(|_| D3DERR_INVALIDCALL)?;
        let metric = [
            gm.width as f32,
            gm.height as f32,
            gm.left as f32,
            gm.top as f32,
            gm.advance[0] as f32,
            gm.advance[1] as f32,
        ]
        .map(|v| v / em as f32);
        if !bytes.is_empty() {
            let rings = contours::read(&bytes, em as f64, deviation)?;
            solid::add(&mut mesh, &rings, offset, depth)?;
        }
        offset += metric[4];
        metrics.push(metric);
    }
    if mesh.faces.is_empty() {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok((mesh, metrics))
}

pub(in super::super) unsafe fn create_text<const W: bool>(
    device: *mut c_void,
    dc: usize,
    ptr: *const u8,
    deviation: f32,
    depth: f32,
    out: Out,
    adj: Out,
    metrics: *mut Metrics,
) -> HRESULT {
    super::super::surface_load::run(|| {
        dimensions(&[deviation, depth])?;
        if dc == 0 || device.is_null() || ptr.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        let units = font::text::<W>(ptr, -1)?;
        if units.is_empty() || units.len() > u16::MAX as usize {
            return Err(D3DERR_INVALIDCALL);
        }
        let validate = || -> Hr<()> {
            outputs(out, adj)?;
            if !metrics.is_null() {
                checked_range(metrics, units.len(), true)?;
                let first = metrics as usize;
                let end = first
                    .checked_add(size_of::<Metrics>() * units.len())
                    .ok_or(D3DERR_INVALIDCALL)?;
                for p in [out, adj] {
                    if !p.is_null()
                        && (p as usize) < end
                        && (p as usize).saturating_add(size_of::<*mut c_void>()) > first
                    {
                        return Err(D3DERR_INVALIDCALL);
                    }
                }
            }
            Ok(())
        };
        validate()?;
        let (shape, values) = geometry(dc, &units, deviation, depth)?;
        let mut mesh = null_mut();
        let mut neighbors = null_mut();
        let target: Out = if adj.is_null() {
            null_mut()
        } else {
            &mut neighbors
        };
        create(device, &mut mesh, target, || Ok(shape))?;
        if let Err(e) = validate() {
            crate::com::com_call_release(mesh);
            if !neighbors.is_null() {
                crate::com::com_call_release(neighbors);
            }
            return Err(e);
        }
        if !metrics.is_null() {
            for (i, value) in values.into_iter().enumerate() {
                metrics.add(i).write_unaligned(value);
            }
        }
        if !adj.is_null() {
            adj.write_unaligned(neighbors);
        }
        out.write_unaligned(mesh);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::super::super::mesh_object::tests::TestDevice;
    use super::*;
    #[test]
    fn mixed_float_text_mesh_restores_dc_and_publishes_metrics_after_allocation() {
        unsafe {
            let dc = gdi::CreateCompatibleDC(0);
            let face: Vec<_> = "Arial\0".encode_utf16().collect();
            let font = gdi::CreateFontW(24, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, face.as_ptr());
            let original = gdi::SelectObject(dc, font);
            let mut device = TestDevice::new();
            let mut raw = 1usize as *mut c_void;
            let mut adj = 2usize as *mut c_void;
            let mut data = [0xccu8; 2 + size_of::<Metrics>() * 3];
            let metrics = data.as_mut_ptr().add(1).cast::<Metrics>();
            for (text, deviation, depth) in [
                (c"", 0., 0.),
                (c" ", 0., 0.),
                (c"O", -0.01, 0.),
                (c"x", 0., -1.),
            ] {
                assert_eq!(
                    create_text::<false>(
                        device.ptr(),
                        dc,
                        text.as_ptr().cast(),
                        deviation,
                        depth,
                        &mut raw,
                        &mut adj,
                        metrics
                    ),
                    D3DERR_INVALIDCALL
                );
                assert_eq!((raw as usize, adj as usize), (1, 2));
                assert!(data.iter().all(|&v| v == 0xcc));
                assert_eq!(gdi::GetCurrentObject(dc, 6), font);
            }
            let text: Vec<_> = "O B\0".encode_utf16().collect();
            assert_eq!(
                create_text::<true>(
                    device.ptr(),
                    dc,
                    text.as_ptr().cast(),
                    0.001,
                    0.375,
                    &mut raw,
                    &mut adj,
                    metrics
                ),
                S_OK
            );
            assert_eq!(gdi::GetCurrentObject(dc, 6), font);
            assert!(Mesh(raw).get(4).unwrap() > 12);
            assert_eq!(Mesh(raw).get(6).unwrap(), FVF);
            assert!(!adj.is_null());
            assert_eq!(data[0], 0xcc);
            assert_eq!(*data.last().unwrap(), 0xcc);
            for i in 0..3 {
                let m = metrics.add(i).read_unaligned();
                assert!(m[4] > 0.);
                if i != 1 {
                    assert!(m[0] > 0.1 && m[1] > 0.1);
                }
            }
            crate::com::com_call_release(adj);
            crate::com::com_call_release(raw);
            gdi::SelectObject(dc, original);
            gdi::DeleteObject(font);
            gdi::DeleteDC(dc);
        }
    }
}
