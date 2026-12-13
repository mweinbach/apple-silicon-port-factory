// SPDX-License-Identifier: MIT
//! D3DX10 and D3DX11 floating-point cubemap projection. API contracts
//! from Microsoft Learn (D3DX10Tex.h and D3DX11Tex.h), interface slots
//! from Wine 12 d3d10.idl / d3d11.idl. Formats, face order and readback
//! follow Microsoft DirectXMath SHMath/DirectXSHD3D11.cpp, Copyright
//! (c) Microsoft Corporation, MIT license. See LICENSE-MIT.

use super::{readback::Api, texture::Texel};
use crate::misc::d3dx9_43::{image::*, sh_project::Projection};
use crate::types::{E_FAIL, E_INVALIDARG, HRESULT, S_OK};
use std::ffi::c_void;

type Object = *mut c_void;
type Hr<T> = Result<T, HRESULT>;
const DXGI_FORMAT_R32G32B32_FLOAT: u32 = 6;
const DXGI_FORMAT_R11G11B10_FLOAT: u32 = 26;

unsafe fn project(api: Api, order: u32, texture: Object, channels: [*mut f32; 3]) -> Hr<()> {
    if matches!(api, Api::Eleven(ctx) if ctx.is_null()) || texture.is_null() {
        return Err(E_INVALIDARG);
    }
    let mut result = Projection::new(order, channels).map_err(|_| E_INVALIDARG)?;
    let desc = api.describe(texture)?;
    if desc.width != desc.height || desc.array_size != 6 {
        return Err(E_FAIL);
    }
    if !matches!(
        desc.format,
        DXGI_FORMAT_R32G32B32A32_FLOAT
            | DXGI_FORMAT_R32G32B32_FLOAT
            | DXGI_FORMAT_R16G16B16A16_FLOAT
            | DXGI_FORMAT_R32G32_FLOAT
            | DXGI_FORMAT_R11G11B10_FLOAT
            | DXGI_FORMAT_R16G16_FLOAT
            | DXGI_FORMAT_R32_FLOAT
            | DXGI_FORMAT_R16_FLOAT
    ) {
        log::warn!(
            "D3DX10/11SHProjectCubeMap requires a floating cube format, got DXGI format {}",
            desc.format
        );
        return Err(E_FAIL);
    }
    let texel = Texel::from_dxgi(desc.format)?;
    let mut reader = api.readback(texture, desc, 1)?;
    let edge = desc.width as usize;
    for face in 0..6 {
        let map = reader.map(face, 0)?;
        let bpp = map.row(0).len() / edge;
        result.face(face as usize, edge, |x, y| {
            let row = map.row(y);
            texel.unpack(&row[x * bpp..(x + 1) * bpp])
        });
    }
    // Release caller-created staging resources before revalidating and
    // writing the output arrays. No partial SH data is exposed on failure.
    drop(reader);
    result.write().map_err(|_| E_INVALIDARG)
}

pub unsafe extern "win64" fn D3DX10SHProjectCubeMap(
    order: u32,
    texture: *mut c_void,
    red: *mut f32,
    green: *mut f32,
    blue: *mut f32,
) -> HRESULT {
    project(Api::Ten, order, texture, [red, green, blue])
        .err()
        .unwrap_or(S_OK)
}

pub unsafe extern "win64" fn D3DX11SHProjectCubeMap(
    context: *mut c_void,
    order: u32,
    texture: *mut c_void,
    red: *mut f32,
    green: *mut f32,
    blue: *mut f32,
) -> HRESULT {
    project(Api::Eleven(context), order, texture, [red, green, blue])
        .err()
        .unwrap_or(S_OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::register_vtable;
    use crate::d3d11::types::{cpu_access, D3D11_MAPPED_SUBRESOURCE};
    use crate::misc::d3d10core::{
        D3D10_MAPPED_TEXTURE2D, D3D10_TEXTURE2D_DESC as Desc, DXGI_SAMPLE_DESC,
    };
    use crate::types::E_OUTOFMEMORY;
    use std::cell::{Cell, RefCell};
    use std::ptr::null_mut;

    #[repr(C)]
    struct Endpoint {
        table: *const usize,
        state: *const Cube,
        refs: Cell<u32>,
    }

    impl Endpoint {
        fn object(&self) -> Object {
            std::ptr::from_ref(self).cast_mut().cast()
        }
    }

    // The four interfaces use different slots. The fixture keeps their
    // storage alive and verifies every acquired reference is released.
    struct Cube {
        table: [usize; 74],
        texture: Endpoint,
        context: Endpoint,
        device: Endpoint,
        temp: Endpoint,
        eleven: bool,
        source: Cell<Desc>,
        requested_levels: Cell<u32>,
        selected_level: Cell<u32>,
        stage: Cell<Desc>,
        planes: [Vec<u8>; 6],
        copy: RefCell<Vec<u8>>,
        written: RefCell<Vec<u8>>,
        pitch: Cell<u32>,
        created: Cell<u32>,
        copies: Cell<u32>,
        maps: Cell<u32>,
        unmaps: Cell<u32>,
        held: Cell<Option<u32>>,
        fail_map: Cell<Option<u32>>,
        invalid_pointer: Cell<bool>,
        bad_temp: Cell<bool>,
        wrong_device: Cell<bool>,
        fail_create: Cell<HRESULT>,
        fault: Cell<bool>,
    }

    unsafe fn state<'a>(this: Object) -> &'a Cube {
        &*(*this.cast::<Endpoint>()).state
    }

    unsafe extern "win64" fn release(this: Object) -> u32 {
        let refs = &(*this.cast::<Endpoint>()).refs;
        if refs.get() == 0 {
            state(this).fault.set(true);
            return 0;
        }
        refs.set(refs.get() - 1);
        refs.get()
    }

    unsafe extern "win64" fn get_device(this: Object, out: *mut Object) {
        let c = state(this);
        let dev = if c.wrong_device.get() && this == c.context.object() {
            &c.context
        } else {
            &c.device
        };
        dev.refs.set(dev.refs.get() + 1);
        out.write_unaligned(dev.object());
    }

    unsafe extern "win64" fn describe(this: Object, out: *mut Desc) {
        let c = state(this);
        out.write_unaligned(if this == c.texture.object() {
            c.source.get()
        } else {
            c.stage.get()
        });
    }

    unsafe extern "win64" fn create(
        this: Object,
        desc: *const Desc,
        initial: Object,
        out: *mut Object,
    ) -> HRESULT {
        let c = state(this);
        let mut d = desc.read_unaligned();
        if this != c.device.object()
            || !initial.is_null()
            || d.width != c.source.get().width
            || d.height != c.source.get().height
            || d.array_size != 1
            || d.mip_levels != c.requested_levels.get()
            || d.format != c.source.get().format
            || d.usage != 3
            || d.bind_flags != 0
            || d.misc_flags != 0
            || d.cpu_access_flags != 0x20000
        {
            return E_INVALIDARG;
        }
        if c.bad_temp.get() {
            d.width += 1;
        }
        if c.fail_create.get() < 0 {
            out.write_unaligned(null_mut());
            return c.fail_create.get();
        }
        c.stage.set(d);
        c.temp.refs.set(c.temp.refs.get() + 1);
        c.created.set(c.created.get() + 1);
        out.write_unaligned(c.temp.object());
        S_OK
    }

    unsafe extern "win64" fn copy(
        this: Object,
        dst: Object,
        level: u32,
        x: u32,
        y: u32,
        z: u32,
        src: Object,
        sub: u32,
        area: *const c_void,
    ) {
        let c = state(this);
        let count = c.copies.get();
        let owner = if c.eleven {
            c.context.object()
        } else {
            c.device.object()
        };
        if this != owner
            || dst != c.temp.object()
            || src != c.texture.object()
            || (level, x, y, z) != (c.selected_level.get(), 0, 0, 0)
            || !area.is_null()
            || count >= 6
            || sub != count * c.source.get().mip_levels + c.selected_level.get()
            || c.held.get().is_some()
            || c.temp.refs.get() != 1
        {
            c.fault.set(true);
            return;
        }
        c.copy
            .borrow_mut()
            .copy_from_slice(&c.planes[count as usize]);
        c.copies.set(count + 1);
    }

    unsafe fn mapped(texture: Object, sub: u32, read: u32, flags: u32) -> Hr<(*mut c_void, u32)> {
        let c = state(texture);
        let direct = c.source.get().cpu_access_flags & cpu_access::READ != 0;
        let face = c.maps.get();
        if read == 2 && c.source.get().cpu_access_flags == cpu_access::WRITE {
            if texture != c.texture.object()
                || sub != 0
                || flags != 0
                || c.held.get().is_some()
                || c.temp.refs.get() != 0
                || face != 1
                || c.unmaps.get() != 1
            {
                return Err(E_INVALIDARG);
            }
            c.held.set(Some(sub));
            c.maps.set(face + 1);
            return Ok((
                c.written.borrow_mut().as_mut_ptr().add(1).cast(),
                c.pitch.get(),
            ));
        }
        if face >= 6
            || read != 1
            || flags != 0
            || c.held.get().is_some()
            || if direct {
                texture != c.texture.object()
                    || sub != face * c.source.get().mip_levels + c.selected_level.get()
            } else {
                texture != c.temp.object()
                    || sub != c.selected_level.get()
                    || c.copies.get() != face + 1
            }
        {
            return Err(E_INVALIDARG);
        }
        if c.fail_map.get() == Some(face) {
            return Err(E_OUTOFMEMORY);
        }
        c.maps.set(face + 1);
        c.held.set(Some(sub));
        let data = if c.invalid_pointer.get() {
            null_mut()
        } else if direct {
            c.planes[face as usize].as_ptr().add(1).cast_mut().cast()
        } else {
            c.copy.borrow().as_ptr().add(1).cast_mut().cast()
        };
        Ok((data, c.pitch.get()))
    }

    unsafe extern "win64" fn map10(
        this: Object,
        sub: u32,
        read: u32,
        flags: u32,
        out: *mut D3D10_MAPPED_TEXTURE2D,
    ) -> HRESULT {
        match mapped(this, sub, read, flags) {
            Ok((data, row_pitch)) => {
                out.write_unaligned(D3D10_MAPPED_TEXTURE2D { data, row_pitch });
                S_OK
            }
            Err(hr) => hr,
        }
    }

    unsafe extern "win64" fn map11(
        this: Object,
        texture: Object,
        sub: u32,
        read: u32,
        flags: u32,
        out: *mut D3D11_MAPPED_SUBRESOURCE,
    ) -> HRESULT {
        if this != state(texture).context.object() {
            return E_INVALIDARG;
        }
        match mapped(texture, sub, read, flags) {
            Ok((data, pitch)) => {
                out.write_unaligned(D3D11_MAPPED_SUBRESOURCE {
                    pData: data,
                    RowPitch: pitch,
                    DepthPitch: 0,
                });
                S_OK
            }
            Err(hr) => hr,
        }
    }

    unsafe extern "win64" fn unmap10(this: Object, sub: u32) {
        let c = state(this);
        if c.held.take() != Some(sub) {
            c.fault.set(true);
        }
        c.unmaps.set(c.unmaps.get() + 1);
    }
    unsafe extern "win64" fn unmap11(this: Object, texture: Object, sub: u32) {
        if this != state(texture).context.object() {
            state(texture).fault.set(true);
        }
        unmap10(texture, sub);
    }

    impl Cube {
        fn new(eleven: bool, staged: bool, format: u32, pixel: &[u8]) -> Box<Self> {
            let mut table = [0; 74];
            table[2] = release as *const () as usize;
            table[3] = get_device as *const () as usize;
            if eleven {
                table[5] = create as *const () as usize;
                table[10] = describe as *const () as usize;
                table[14] = map11 as *const () as usize;
                table[15] = unmap11 as *const () as usize;
                table[46] = copy as *const () as usize;
            } else {
                table[10] = map10 as *const () as usize;
                table[11] = unmap10 as *const () as usize;
                table[12] = describe as *const () as usize;
                table[32] = copy as *const () as usize;
                table[73] = create as *const () as usize;
            }
            let edge = 2usize;
            let pitch = edge * pixel.len() + 3;
            let mut plane = vec![0xcc; 1 + pitch * edge];
            for row in plane[1..].chunks_exact_mut(pitch) {
                for texel in row[..edge * pixel.len()].chunks_exact_mut(pixel.len()) {
                    texel.copy_from_slice(pixel);
                }
            }
            let desc = Desc {
                width: edge as u32,
                height: edge as u32,
                mip_levels: 2,
                array_size: 6,
                format,
                sample_desc: DXGI_SAMPLE_DESC {
                    count: 1,
                    quality: 0,
                },
                usage: if staged { 0 } else { 3 },
                bind_flags: if staged { 8 } else { 0 },
                misc_flags: if staged { 4 } else { 0 },
                cpu_access_flags: if staged { 0 } else { 0x20000 },
            };
            let endpoint = |refs| Endpoint {
                table: std::ptr::null(),
                state: std::ptr::null(),
                refs: Cell::new(refs),
            };
            let mut c = Box::new(Cube {
                table: register_vtable(table),
                texture: endpoint(1),
                context: endpoint(1),
                device: endpoint(1),
                temp: endpoint(0),
                eleven,
                source: Cell::new(desc),
                requested_levels: Cell::new(1),
                selected_level: Cell::new(0),
                stage: Cell::default(),
                planes: std::array::from_fn(|_| plane.clone()),
                copy: RefCell::new(vec![0; plane.len()]),
                written: RefCell::new(vec![0x5a; plane.len()]),
                pitch: Cell::new(pitch as u32),
                created: Cell::default(),
                copies: Cell::default(),
                maps: Cell::default(),
                unmaps: Cell::default(),
                held: Cell::default(),
                fail_map: Cell::default(),
                invalid_pointer: Cell::default(),
                bad_temp: Cell::default(),
                wrong_device: Cell::default(),
                fail_create: Cell::new(S_OK),
                fault: Cell::default(),
            });
            let ptr = std::ptr::from_ref(c.as_ref());
            let table = c.table.as_ptr();
            for entry in [&mut c.texture, &mut c.device, &mut c.temp, &mut c.context] {
                entry.state = ptr;
                entry.table = table;
            }
            c
        }

        unsafe fn project(&self, order: u32, [r, g, b]: [*mut f32; 3]) -> HRESULT {
            let hr = if self.eleven {
                type F = unsafe extern "win64" fn(
                    Object,
                    u32,
                    Object,
                    *mut f32,
                    *mut f32,
                    *mut f32,
                ) -> HRESULT;
                let f: F = std::mem::transmute(
                    crate::lookup("d3dx11_43.dll", "D3DX11SHProjectCubeMap").unwrap(),
                );
                f(self.context.object(), order, self.texture.object(), r, g, b)
            } else {
                type F =
                    unsafe extern "win64" fn(u32, Object, *mut f32, *mut f32, *mut f32) -> HRESULT;
                let f: F = std::mem::transmute(
                    crate::lookup("d3dx10_43.dll", "D3DX10SHProjectCubeMap").unwrap(),
                );
                f(order, self.texture.object(), r, g, b)
            };
            assert!(!self.fault.get());
            assert_eq!(self.maps.get(), self.unmaps.get());
            assert!(self.held.get().is_none());
            assert_eq!(self.device.refs.get(), 1);
            assert_eq!(self.texture.refs.get(), 1);
            assert_eq!(self.context.refs.get(), 1);
            assert_eq!(self.temp.refs.get(), 0);
            hr
        }
    }

    #[test]
    fn write_only_regions_restore_existing_texels_before_upload() {
        for eleven in [false, true] {
            for fail in [false, true] {
                let c = Cube::new(eleven, true, DXGI_FORMAT_R8G8B8A8_UNORM, &[1, 2, 3, 4]);
                c.source.set(Desc {
                    usage: 3,
                    bind_flags: 0,
                    misc_flags: 0,
                    cpu_access_flags: cpu_access::WRITE,
                    ..c.source.get()
                });
                let api = if eleven {
                    Api::Eleven(c.context.object())
                } else {
                    Api::Ten
                };
                let mut writer = api.writer(c.texture.object(), c.source.get()).unwrap();
                if fail {
                    c.fail_map.set(Some(0));
                }
                let result = unsafe { writer.write_region(0, 0, 4, 1, 4, &[9, 8, 7, 6]) };
                let mut expected = vec![0x5a; 23];
                if fail {
                    assert_eq!(result, Err(E_OUTOFMEMORY));
                    assert_eq!(c.maps.get(), 0);
                } else {
                    result.unwrap();
                    expected[1..9].copy_from_slice(&[1, 2, 3, 4, 1, 2, 3, 4]);
                    expected[12..20].copy_from_slice(&[1, 2, 3, 4, 9, 8, 7, 6]);
                    assert_eq!(c.maps.get(), 2);
                }
                assert_eq!(c.maps.get(), c.unmaps.get());
                assert_eq!(*c.written.borrow(), expected);
                assert_eq!(c.copies.get(), 1);
                assert_eq!(c.temp.refs.get(), 0);
                assert_eq!(c.device.refs.get(), 1);
                assert!(!c.fault.get());
            }
        }
    }
    // A non-square BC1 chain exercises the common readback path used
    // by D3DX10/11 savers. Mip 1 resides in subresources 1, 4, 7, ...
    // in the original texture and subresource 1 in the temporary slice.
    #[test]
    fn readback_selects_tight_block_rows_and_native_mip_indices() {
        for eleven in [false, true] {
            for staged in [false, true] {
                for level in [0, 1] {
                    let c = Cube::new(eleven, staged, DXGI_FORMAT_BC1_UNORM, &[0x5e; 8]);
                    c.source.set(Desc {
                        width: 7,
                        height: 5,
                        mip_levels: 3,
                        misc_flags: 0,
                        ..c.source.get()
                    });
                    c.requested_levels.set(2);
                    c.selected_level.set(level);
                    let api = if eleven {
                        Api::Eleven(c.context.object())
                    } else {
                        Api::Ten
                    };
                    let texture = c.texture.object();
                    unsafe {
                        let desc = api.describe(texture).unwrap();
                        let mut reader = api.readback(texture, desc, 2).unwrap();
                        assert!(matches!(reader.map(6, 0), Err(E_INVALIDARG)));
                        assert!(matches!(reader.map(0, 2), Err(E_INVALIDARG)));
                        for slice in 0..6 {
                            let map = reader.map(slice, level).unwrap();
                            let n = if level == 0 { 2 } else { 1 };
                            assert_eq!(map.rows(), n);
                            for i in 0..n {
                                assert_eq!(map.row(i), &[0x5e; 16][..8 * n]);
                            }
                        }
                    }
                    assert_eq!((c.maps.get(), c.unmaps.get()), (6, 6));
                    assert_eq!(c.temp.refs.get(), 0);
                    assert_eq!(c.device.refs.get(), 1);
                    assert!(!c.fault.get());
                }
            }
        }
    }

    #[test]
    fn missing_unmap_rejects_before_asking_the_caller_to_map() {
        for eleven in [false, true] {
            let mut c = Cube::new(eleven, false, 41, &1_f32.to_le_bytes());
            c.table[if eleven { 15 } else { 11 }] = 0;
            let mut red = [-1.; 4];
            assert_eq!(
                unsafe { c.project(2, [red.as_mut_ptr(), null_mut(), null_mut()]) },
                E_INVALIDARG
            );
            assert_eq!(c.maps.get(), 0);
            assert_eq!(red, [-1.; 4]);
        }
    }

    #[test]
    fn direct_level_zero_faces_decode_all_floating_formats_and_ignore_padding() {
        let full = [1_f32, 2., 0.5, 0.25].map(f32::to_le_bytes).concat();
        let half = [0x3c00_u16, 0x4000, 0x3800, 0x3400]
            .map(u16::to_le_bytes)
            .concat();
        let packed = (0x3c0_u32 | (0x400 << 11) | (0x1c0 << 22)).to_le_bytes();
        for eleven in [false, true] {
            for (format, pixel, expected) in [
                (2, &full[..], [1., 2., 0.5]),
                (6, &full[..12], [1., 2., 0.5]),
                (10, &half[..], [1., 2., 0.5]),
                (16, &full[..8], [1., 2., 0.]),
                (26, &packed[..], [1., 2., 0.5]),
                (34, &half[..4], [1., 2., 0.]),
                (41, &full[..4], [1., 0., 0.]),
                (54, &half[..2], [1., 0., 0.]),
            ] {
                let c = Cube::new(eleven, false, format, pixel);
                let mut bytes = [[0xcc; 18]; 3];
                let ptr = bytes
                    .each_mut()
                    .map(|v| v.as_mut_ptr().wrapping_add(1).cast::<f32>());
                assert_eq!(unsafe { c.project(2, ptr) }, S_OK, "{eleven} {format}");
                assert_eq!((c.maps.get(), c.copies.get(), c.created.get()), (6, 0, 0));
                for (v, color) in bytes.iter().zip(expected) {
                    assert_eq!((v[0], v[17]), (0xcc, 0xcc));
                    for (i, word) in v[1..17].chunks_exact(4).enumerate() {
                        let actual = f32::from_le_bytes(word.try_into().unwrap());
                        let value = if i == 0 {
                            color * (4. * std::f32::consts::PI).sqrt()
                        } else {
                            0.
                        };
                        assert!(
                            (actual - value).abs() < 3e-6,
                            "{eleven} {format} {i} {actual} {value}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn one_staging_face_matches_direct_mapping_for_all_orders() {
        for eleven in [false, true] {
            for order in 2..=6 {
                let mut reference = [0_f32; 37];
                for staged in [false, true] {
                    let mut c = Cube::new(eleven, staged, 16, &[0, 0, 0, 0, 0, 0, 128, 63]);
                    for plane in &mut c.planes[1..] {
                        plane.fill(0);
                    }
                    let mut g = [-37.; 37];
                    assert_eq!(
                        unsafe { c.project(order, [null_mut(), g.as_mut_ptr(), null_mut()]) },
                        S_OK
                    );
                    let count = (order * order) as usize;
                    assert!(g[count..].iter().all(|&v| v == -37.));
                    assert!((g[0] - (4. * std::f32::consts::PI).sqrt() / 6.).abs() < 1e-6);
                    assert!(g[1].abs() < 1e-6 && g[2].abs() < 1e-6 && g[3] < -0.8);
                    if staged {
                        assert_eq!(g, reference);
                        assert_eq!((c.copies.get(), c.created.get()), (6, 1));
                    } else {
                        reference = g;
                    }
                }
            }
        }
    }

    #[test]
    fn failed_maps_and_bad_mappings_leave_every_coefficient_unpublished() {
        for eleven in [false, true] {
            for staged in [false, true] {
                for mode in 0..4 {
                    let c = Cube::new(eleven, staged, 41, &1_f32.to_le_bytes());
                    let (expected, locks) = match mode {
                        0 => {
                            c.fail_map.set(Some(4));
                            (E_OUTOFMEMORY, 4)
                        }
                        1 => {
                            c.pitch.set(7);
                            (E_FAIL, 1)
                        }
                        2 => {
                            c.pitch.set(u32::MAX);
                            (E_FAIL, 1)
                        }
                        _ => {
                            c.invalid_pointer.set(true);
                            (E_FAIL, 1)
                        }
                    };
                    let mut red = [-1.; 36];
                    assert_eq!(
                        unsafe { c.project(6, [red.as_mut_ptr(), null_mut(), null_mut()]) },
                        expected
                    );
                    assert_eq!(red, [-1.; 36]);
                    assert_eq!(c.maps.get(), locks);
                }
            }
        }
    }

    #[test]
    fn invalid_arrays_and_unusable_temporary_resources_never_map() {
        for eleven in [false, true] {
            let c = Cube::new(eleven, true, 41, &1_f32.to_le_bytes());
            let mut red = [-1.; 4];
            let output = [red.as_mut_ptr(), null_mut(), null_mut()];
            for order in [0, 1, 7, u32::MAX] {
                assert_eq!(unsafe { c.project(order, output) }, E_INVALIDARG);
            }
            assert_eq!(unsafe { c.project(2, [null_mut(); 3]) }, E_INVALIDARG);
            assert_eq!(
                unsafe {
                    D3DX11SHProjectCubeMap(
                        null_mut(),
                        2,
                        c.texture.object(),
                        red.as_mut_ptr(),
                        null_mut(),
                        null_mut(),
                    )
                },
                E_INVALIDARG
            );
            let d = c.source.get();
            for desc in [
                Desc { width: 0, ..d },
                Desc { height: 3, ..d },
                Desc {
                    array_size: 12,
                    ..d
                },
                Desc { mip_levels: 0, ..d },
                Desc { mip_levels: 3, ..d },
                Desc {
                    format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    ..d
                },
                Desc {
                    format: DXGI_FORMAT_BC1_UNORM,
                    ..d
                },
                Desc {
                    cpu_access_flags: cpu_access::READ,
                    ..d
                },
                Desc {
                    sample_desc: DXGI_SAMPLE_DESC {
                        count: 4,
                        quality: 0,
                    },
                    ..d
                },
            ] {
                c.source.set(desc);
                assert_eq!(unsafe { c.project(2, output) }, E_FAIL);
            }
            c.source.set(Desc {
                width: 16384,
                height: 16384,
                ..d
            });
            assert_eq!(
                unsafe { c.project(2, output) },
                if eleven { E_OUTOFMEMORY } else { E_FAIL }
            );
            c.source.set(d);
            if eleven {
                c.wrong_device.set(true);
                assert_eq!(unsafe { c.project(2, output) }, E_INVALIDARG);
                c.wrong_device.set(false);
            }
            assert_eq!(c.created.get(), 0);
            c.bad_temp.set(true);
            assert_eq!(unsafe { c.project(2, output) }, E_FAIL);
            c.bad_temp.set(false);
            c.fail_create.set(E_OUTOFMEMORY);
            assert_eq!(unsafe { c.project(2, output) }, E_OUTOFMEMORY);
            assert_eq!(c.created.get(), 1);
            assert_eq!((c.maps.get(), c.copies.get()), (0, 0));
            assert_eq!(red, [-1.; 4]);
        }
    }
}
