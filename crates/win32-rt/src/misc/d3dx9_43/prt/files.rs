//! D3DX9 little-endian binary PRT and compressed PCA files. Block sizes
//! and optional cluster IDs follow Microsoft's documented layouts.
//! <https://learn.microsoft.com/windows/win32/direct3d9/d3dxsaveprtbuffertofile>
//! <https://learn.microsoft.com/windows/win32/direct3d9/d3dxsaveprtcompbuffertofile>

use super::super::{file_save::Destination, surface_load::Name};
use super::compressed::{Compressed, Layout};
use super::*;

unsafe fn read_shape(input: Interface) -> PrtResult<Shape> {
    let texture = input.get(6)? != 0;
    let shape = Shape {
        samples: input.get(3)?,
        coeffs: input.get(4)?,
        channels: input.get(5)?,
        width: if texture { input.get(7)? } else { 0 },
        height: if texture { input.get(8)? } else { 0 },
    };
    if texture && shape.width == 0 {
        return Err(D3DERR_INVALIDCALL);
    }
    shape.checked_count()?;
    Ok(shape)
}

pub(super) unsafe fn read_samples(input: Interface) -> PrtResult<(Shape, Vec<f32>)> {
    let shape = read_shape(input)?;
    let mut samples = Vec::new();
    shape.resize(&mut samples)?;
    input.with_lock(
        10,
        null_mut::<f32>(),
        |p| [0, shape.samples as u64, p as u64, 0],
        |data| {
            checked_range(data, samples.len(), false)?;
            for (i, s) in samples.iter_mut().enumerate() {
                *s = data.add(i).read_unaligned();
            }
            Ok(())
        },
    )?;
    Ok((shape, samples))
}

unsafe fn read_compressed(input: Interface) -> PrtResult<Compressed> {
    let shape = read_shape(input)?;
    let layout = Layout::new(shape, input.get(9)?, input.get(10)?)?;
    let mut basis = vec![0.; layout.basis_len()];
    for (id, group) in basis.chunks_exact_mut(layout.group_len()).enumerate() {
        input.request(12, [id as u64, group.as_mut_ptr() as u64, 0, 0])?;
    }
    let mut weights = vec![0.; layout.weights_len()];
    input.request(14, [0, layout.pca as u64, weights.as_mut_ptr() as u64, 0])?;
    let mut ids = vec![0; shape.samples as usize];
    if layout.classes > 1 {
        input.request(13, [ids.as_mut_ptr() as u64, 0, 0, 0])?;
        if ids.iter().any(|&id| id as usize >= layout.classes) {
            return Err(D3DERR_INVALIDCALL);
        }
    }
    Ok(Compressed {
        layout,
        basis,
        weights,
        ids,
    })
}

fn header(s: Shape) -> Vec<u8> {
    [
        s.samples,
        s.coeffs,
        s.channels,
        s.width,
        s.height,
        s.is_texture() as u32,
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect()
}
fn encode_comp(c: &Compressed) -> Vec<u8> {
    let mut data = header(c.layout.shape);
    data.extend((c.layout.classes as u32).to_le_bytes());
    data.extend((c.layout.pca as u32).to_le_bytes());
    data.extend(
        c.basis
            .iter()
            .chain(&c.weights)
            .flat_map(|v| v.to_le_bytes()),
    );
    if c.layout.classes > 1 {
        data.extend(c.ids.iter().flat_map(|id| id.to_le_bytes()));
    }
    data
}
unsafe fn save(name: Name, ptr: This, compressed: bool) -> HRESULT {
    run(|| {
        let dest = Destination::new(name)?;
        let data = if compressed {
            encode_comp(&read_compressed(Interface(ptr))?)
        } else {
            let (shape, samples) = read_samples(Interface(ptr))?;
            let mut data = header(shape);
            data.extend(samples.into_iter().flat_map(f32::to_le_bytes));
            data
        };
        dest.write(&data).map_err(|_| D3DERR_INVALIDCALL)
    })
}
fn word(bytes: &[u8], i: usize) -> PrtResult<u32> {
    let p = bytes.get(i * 4..i * 4 + 4).ok_or(D3DERR_INVALIDCALL)?;
    Ok(u32::from_le_bytes(p.try_into().unwrap()))
}
fn decode_header(bytes: &[u8]) -> PrtResult<Shape> {
    let tex = word(bytes, 5)? != 0;
    let shape = Shape {
        samples: word(bytes, 0)?,
        coeffs: word(bytes, 1)?,
        channels: word(bytes, 2)?,
        width: if tex { word(bytes, 3)? } else { 0 },
        height: if tex { word(bytes, 4)? } else { 0 },
    };
    if tex && shape.width == 0 {
        return Err(D3DERR_INVALIDCALL);
    }
    shape.checked_count()?;
    Ok(shape)
}
fn decode_floats(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
        .collect()
}
fn decode_comp(data: &[u8]) -> PrtResult<Compressed> {
    let shape = decode_header(data)?;
    let layout = Layout::new(shape, word(data, 6)?, word(data, 7)?)?;
    let end_basis = 32 + 4 * layout.basis_len();
    let end_weights = end_basis + 4 * layout.weights_len();
    let n = shape.samples as usize;
    let size = end_weights + if layout.classes > 1 { 4 * n } else { 0 };
    if data.len() != size {
        return Err(D3DERR_INVALIDCALL);
    }
    let ids = if layout.classes > 1 {
        let ids: Vec<_> = data[end_weights..]
            .chunks_exact(4)
            .map(|p| u32::from_le_bytes(p.try_into().unwrap()))
            .collect();
        if ids.iter().any(|&id| id as usize >= layout.classes) {
            return Err(D3DERR_INVALIDCALL);
        }
        ids
    } else {
        vec![0; n]
    };
    Ok(Compressed {
        layout,
        basis: decode_floats(&data[32..end_basis]),
        weights: decode_floats(&data[end_basis..end_weights]),
        ids,
    })
}
unsafe fn load(name: Name, out: *mut This, compressed: bool) -> HRESULT {
    run(|| {
        checked_range(out, 1, true)?;
        let data = name
            .file_limited(MAX_BUFFER + 32)
            .map_err(|_| D3DERR_INVALIDCALL)?;
        if compressed {
            compressed::publish(decode_comp(&data)?, out)
        } else {
            let shape = decode_header(&data)?;
            if data.len() != 24 + shape.checked_count()? * 4 {
                return Err(D3DERR_INVALIDCALL);
            }
            allocate(shape, decode_floats(&data[24..]), out)
        }
    })
}

macro_rules! files {
    ($save:ident,$load:ident,$kind:ident,$ty:ty,$comp:expr) => {
        pub unsafe extern "win64" fn $save(name: *const $ty, ptr: This) -> HRESULT {
            save(Name::$kind(name), ptr, $comp)
        }
        pub unsafe extern "win64" fn $load(name: *const $ty, out: *mut This) -> HRESULT {
            load(Name::$kind(name), out, $comp)
        }
    };
}
files!(
    D3DXSavePRTBufferToFileA,
    D3DXLoadPRTBufferFromFileA,
    Ansi,
    u8,
    false
);
files!(
    D3DXSavePRTBufferToFileW,
    D3DXLoadPRTBufferFromFileW,
    Wide,
    u16,
    false
);
files!(
    D3DXSavePRTCompBufferToFileA,
    D3DXLoadPRTCompBufferFromFileA,
    Ansi,
    u8,
    true
);
files!(
    D3DXSavePRTCompBufferToFileW,
    D3DXLoadPRTCompBufferFromFileW,
    Wide,
    u16,
    true
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pca_layout_omits_one_cluster_ids_and_rejects_bad_ranges() {
        for classes in [1, 2] {
            let shape = Shape {
                samples: 2,
                coeffs: 2,
                channels: 1,
                width: 2,
                height: 1,
            };
            let layout = Layout::new(shape, classes, 1).unwrap();
            let compressed = Compressed {
                layout,
                basis: (0..layout.basis_len()).map(|i| i as f32).collect(),
                weights: vec![0.75, -1.5],
                ids: vec![0, classes - 1],
            };
            let mut data = encode_comp(&compressed);
            assert_eq!(data.len(), if classes == 1 { 56 } else { 80 });
            assert_eq!(
                data[..32],
                [2u32, 2, 1, 2, 1, 1, classes, 1]
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect::<Vec<_>>()
            );
            let copied = decode_comp(&data).unwrap();
            assert_eq!(copied.ids, compressed.ids);
            assert_eq!(copied.weights, compressed.weights);
            assert_eq!(copied.basis, compressed.basis);
            assert!(decode_comp(&data[..data.len() - 1]).is_err());
            if classes == 2 {
                data[76] = 2;
                assert!(decode_comp(&data).is_err());
            }
            data[12] = 3;
            assert!(decode_header(&data).is_err());
        }
    }

    #[test]
    fn raw_and_compressed_buffers_round_trip_via_vfs() {
        use crate::kernel32::file;
        unsafe {
            let _mount =
                crate::path::tests::scoped_mount_for_test(r"Q:\D3DX9Prt", &std::env::temp_dir());
            let mut file_name = [0u8; 260];
            assert_ne!(
                file::GetTempFileNameA(
                    c"Q:\\D3DX9Prt".as_ptr().cast(),
                    c"prt".as_ptr().cast(),
                    0,
                    file_name.as_mut_ptr()
                ),
                0
            );
            let name = file_name.as_ptr();
            struct Temp(*const u8);
            impl Drop for Temp {
                fn drop(&mut self) {
                    unsafe {
                        file::DeleteFileA(self.0);
                    }
                }
            }
            let _cleanup = Temp(name);
            let mut raw = null_mut();
            let shape = Shape {
                samples: 3,
                coeffs: 2,
                channels: 1,
                width: 0,
                height: 0,
            };
            let input = vec![0., 0., 1., 2., 2., 4.];
            allocate(shape, input.clone(), &mut raw).unwrap();
            assert_eq!(D3DXSavePRTBufferToFileA(name, raw), S_OK);
            let original = Name::Ansi(name).file().unwrap();
            assert_eq!(original.len(), 48);
            assert_eq!(&original[..24], header(shape));
            assert_eq!(decode_floats(&original[24..]), input);
            let mut locked = null_mut();
            assert_eq!(lock_buffer(raw, 0, 1, &mut locked), S_OK);
            assert_eq!(D3DXSavePRTBufferToFileA(name, raw), D3DERR_INVALIDCALL);
            assert_eq!(Name::Ansi(name).file().unwrap(), original);
            assert_eq!(unlock_buffer(raw), S_OK);
            let mut copy = null_mut();
            assert_eq!(D3DXLoadPRTBufferFromFileA(name, &mut copy), S_OK);
            assert_eq!(read_samples(Interface(copy)).unwrap().1, input);
            let mut comp = null_mut();
            assert_eq!(
                D3DXCreatePRTCompBuffer(1, 1, 1, 0, null_mut(), copy, &mut comp),
                S_OK
            );
            assert_eq!(D3DXSavePRTCompBufferToFileA(name, comp), S_OK);
            let mut decoded = null_mut();
            assert_eq!(D3DXLoadPRTCompBufferFromFileA(name, &mut decoded), S_OK);
            assert_eq!(
                encode_comp(&read_compressed(Interface(decoded)).unwrap()),
                Name::Ansi(name).file().unwrap()
            );
            let mut sentinel = 1usize as This;
            assert_eq!(
                D3DXLoadPRTBufferFromFileA(name, &mut sentinel),
                D3DERR_INVALIDCALL
            );
            assert_eq!(sentinel as usize, 1);
            release(raw);
            release(copy);
            crate::com::com_call_release(comp);
            crate::com::com_call_release(decoded);
        }
    }
}
