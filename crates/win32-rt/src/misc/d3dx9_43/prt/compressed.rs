// SPDX-License-Identifier: LGPL-2.1-or-later
// Interface layout from Wine 12.0-rc2 include/d3dx9mesh.h, Copyright
// 2009 David Adam and 2010 Tony Wasserka. See LICENSE-LGPL-2.1.
//! Cluster means and vectors are consecutive within each basis, followed on
//! disk by sample-major PCA weights and an optional cluster ID per sample.
//! <https://learn.microsoft.com/windows/win32/direct3d9/id3dxprtcompbuffer>

use super::super::imt::Callback;
use super::*;
use crate::com::{com_add_ref, com_release, qi_helper, ComObj};

#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub shape: Shape,
    pub classes: usize,
    pub pca: usize,
}

impl Layout {
    pub(super) fn new(shape: Shape, classes: u32, pca: u32) -> PrtResult<Self> {
        let n = shape.checked_count()?;
        let (classes, pca) = (classes as usize, pca as usize);
        if classes == 0 || classes > shape.samples as usize || pca == 0 || pca > shape.stride() {
            return Err(D3DERR_INVALIDCALL);
        }
        let basis = shape
            .stride()
            .checked_mul(classes)
            .and_then(|n| n.checked_mul(pca + 1))
            .ok_or(E_OUTOFMEMORY)?;
        let weights = shape.samples as usize * pca;
        debug_assert!(weights <= n);
        if basis > MAX_BUFFER / 4 || basis + weights + shape.samples as usize > MAX_BUFFER / 4 {
            return Err(E_OUTOFMEMORY);
        }
        Ok(Self {
            shape,
            classes,
            pca,
        })
    }
    pub(super) fn basis_len(self) -> usize {
        self.classes * self.group_len()
    }
    pub(super) fn group_len(self) -> usize {
        (self.pca + 1) * self.shape.stride()
    }
    pub(super) fn weights_len(self) -> usize {
        self.pca * self.shape.samples as usize
    }
}

pub(super) struct Compressed {
    pub layout: Layout,
    pub basis: Vec<f32>,
    pub weights: Vec<f32>,
    pub ids: Vec<u32>,
}

impl Compressed {
    fn normalize(&mut self) -> PrtResult {
        let l = self.layout;
        let mut scales = vec![0f32; l.classes * l.pca];
        if self
            .weights
            .iter()
            .chain(&self.basis)
            .any(|x| !x.is_finite())
        {
            return Err(D3DERR_INVALIDCALL);
        }
        for (&id, row) in self.ids.iter().zip(self.weights.chunks_exact(l.pca)) {
            for (x, &w) in scales[id as usize * l.pca..].iter_mut().zip(row) {
                *x = x.max(w.abs());
            }
        }
        let n = l.shape.stride();
        for (i, &s) in scales.iter().enumerate() {
            if s == 0. {
                continue;
            }
            let offset = (i / l.pca) * l.group_len() + (i % l.pca + 1) * n;
            if self.basis[offset..offset + n]
                .iter()
                .any(|&v| !(v * s).is_finite())
            {
                return Err(D3DERR_INVALIDCALL);
            }
        }
        for (i, &s) in scales.iter().enumerate() {
            if s == 0. {
                continue;
            }
            let offset = (i / l.pca) * l.group_len() + (i % l.pca + 1) * n;
            for v in &mut self.basis[offset..offset + n] {
                *v *= s;
            }
        }
        for (&id, row) in self.ids.iter().zip(self.weights.chunks_exact_mut(l.pca)) {
            for (&s, w) in scales[id as usize * l.pca..].iter().zip(row) {
                if s != 0. {
                    *w /= s;
                }
            }
        }
        Ok(())
    }
    unsafe fn as_weights(&self) -> PrtResult<Local> {
        let l = self.layout;
        let shape = Shape {
            channels: 1,
            coeffs: l.pca as u32,
            ..l.shape
        };
        let mut raw = null_mut();
        allocate(shape, self.weights.clone(), &mut raw)?;
        Ok(Local(raw))
    }
}

struct Local(This);
impl Drop for Local {
    fn drop(&mut self) {
        unsafe {
            release(self.0);
        }
    }
}

type State = Mutex<Compressed>;
type Obj = *mut ComObj<State>;
const IID: Guid = guid("a758d465-fe8d-45ad-9cf0-d01e56266a07");

unsafe fn state<'a>(this: Obj) -> MutexGuard<'a, Compressed> {
    ComObj::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}
unsafe extern "win64" fn query_comp(this: Obj, iid: *const Guid, out: *mut This) -> HRESULT {
    if !iid.is_null() && checked_range(iid, 1, false).is_err()
        || !out.is_null() && checked_range(out, 1, true).is_err()
    {
        return E_POINTER;
    }
    qi_helper(this, iid, out, &[IID])
}

unsafe extern "win64" fn dimension<const N: usize>(this: Obj) -> u32 {
    let l = state(this).layout;
    let shape = l.shape;
    [
        shape.samples,
        shape.coeffs,
        shape.channels,
        shape.is_texture() as u32,
        shape.width,
        shape.height,
        l.classes as u32,
        l.pca as u32,
    ][N]
}
unsafe extern "win64" fn normalize(this: Obj) -> HRESULT {
    run(|| state(this).normalize())
}

unsafe fn store<T: Copy>(out: *mut T, values: &[T]) -> PrtResult {
    checked_range(out, values.len(), true)?;
    for (i, &v) in values.iter().enumerate() {
        out.add(i).write_unaligned(v);
    }
    Ok(())
}
unsafe extern "win64" fn basis(this: Obj, cluster: u32, out: *mut f32) -> HRESULT {
    run(|| {
        let s = state(this);
        if cluster as usize >= s.layout.classes {
            return Err(D3DERR_INVALIDCALL);
        }
        let n = s.layout.group_len();
        let off = cluster as usize * n;
        store(out, &s.basis[off..off + n])
    })
}
unsafe extern "win64" fn ids(this: Obj, out: *mut u32) -> HRESULT {
    run(|| store(out, &state(this).ids))
}
unsafe extern "win64" fn weights(this: Obj, first: u32, count: u32, out: *mut f32) -> HRESULT {
    run(|| {
        let s = state(this);
        let (first, count) = (first as usize, count as usize);
        if count == 0 || first + count > s.layout.pca {
            return Err(D3DERR_INVALIDCALL);
        }
        checked_range(out, s.layout.shape.samples as usize * count, true)?;
        for (i, row) in s.weights.chunks_exact(s.layout.pca).enumerate() {
            for (j, &v) in row[first..first + count].iter().enumerate() {
                out.add(i * count + j).write_unaligned(v);
            }
        }
        Ok(())
    })
}

unsafe extern "win64" fn texture(this: Obj, first: u32, count: u32, target: This) -> HRESULT {
    let input = state(this).as_weights();
    match input {
        Ok(input) => extract_texture(input.0, 0, first, count, target),
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn to_mesh(
    this: Obj,
    count: u32,
    usage: u32,
    index: u32,
    scene: This,
) -> HRESULT {
    let input = state(this).as_weights();
    match input {
        Ok(input) => extract_to_mesh(input.0, count, usage, index, scene),
        Err(hr) => hr,
    }
}

pub(super) unsafe fn publish(value: Compressed, out: *mut This) -> PrtResult {
    checked_range(out, 1, true)?;
    static TABLE: OnceLock<[usize; 17]> = OnceLock::new();
    let table = register_vtable_once(&TABLE, || {
        [
            query_comp as *const () as usize,
            com_add_ref::<State> as *const () as usize,
            com_release::<State> as *const () as usize,
            dimension::<0> as *const () as usize,
            dimension::<1> as *const () as usize,
            dimension::<2> as *const () as usize,
            dimension::<3> as *const () as usize,
            dimension::<4> as *const () as usize,
            dimension::<5> as *const () as usize,
            dimension::<6> as *const () as usize,
            dimension::<7> as *const () as usize,
            normalize as *const () as usize,
            basis as *const () as usize,
            ids as *const () as usize,
            weights as *const () as usize,
            texture as *const () as usize,
            to_mesh as *const () as usize,
        ]
    });
    out.write_unaligned(ComObj::new(table, Mutex::new(value)).cast());
    Ok(())
}

pub unsafe extern "win64" fn D3DXCreatePRTCompBuffer(
    quality: u32,
    classes: u32,
    pca_count: u32,
    callback: usize,
    context: This,
    input: This,
    out: *mut This,
) -> HRESULT {
    run(|| {
        checked_range(out, 1, true)?;
        let cb = Callback {
            address: callback,
            context,
        };
        if callback != 0 {
            cb.check()?;
        }
        let (shape, samples) = files::read_samples(Interface(input))?;
        let compressed = pca::compress(shape, &samples, quality, classes, pca_count, |i| {
            cb.progress(i, 100)
        })?;
        publish(compressed, out)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn recover(c: &Compressed) -> Vec<f32> {
        let n = c.layout.shape.stride();
        let k = c.layout.pca;
        let mut out = vec![0.; c.ids.len() * n];
        for (i, &id) in c.ids.iter().enumerate() {
            let start = id as usize * c.layout.group_len();
            for j in 0..n {
                let mut x = c.basis[start + j];
                for p in 0..k {
                    x += c.weights[i * k + p] * c.basis[start + n * (p + 1) + j];
                }
                out[i * n + j] = x;
            }
        }
        out
    }
    #[test]
    fn clustered_pca_preserves_rank_one_groups_through_normalization() {
        let s = Shape {
            samples: 6,
            coeffs: 3,
            channels: 1,
            width: 0,
            height: 0,
        };
        let samples = [
            0., 0., 0., 2., 4., 6., 4., 8., 12., 100., 100., 100., 97., 100., 103., 94., 100., 106.,
        ];
        for quality in [1, 2] {
            let mut progress = Vec::new();
            let mut c = pca::compress(s, &samples, quality, 2, 1, |step| {
                progress.push(step);
                Ok(())
            })
            .unwrap();
            assert!(progress.windows(2).all(|p| p[1] >= p[0]));
            assert_eq!((progress[0], *progress.last().unwrap()), (0, 100));
            assert_eq!(c.ids[0], c.ids[2]);
            assert_ne!(c.ids[0], c.ids[4]);
            for _ in 0..2 {
                for (&x, &y) in recover(&c).iter().zip(&samples) {
                    assert!((x - y).abs() < 1e-5, "{x} {y}");
                }
                c.normalize().unwrap();
                assert!(c.weights.iter().all(|v| v.abs() <= 1.));
            }
        }
        let repeated = pca::compress(s, &[3.; 18], 1, 3, 2, |_| Ok(())).unwrap();
        assert_eq!(recover(&repeated), [3.; 18]);
        assert_eq!(
            pca::compress(s, &samples, 2, 2, 1, |_| Err(0x8000_4004u32 as i32)).err(),
            Some(0x8000_4004u32 as i32)
        );
        assert!(pca::compress(s, &samples, 1, 7, 1, |_| Ok(())).is_err());
    }

    #[test]
    fn partial_pca_extraction_obeys_sample_stride_and_keeps_failure_sentinels() {
        unsafe {
            let shape = Shape {
                samples: 2,
                coeffs: 3,
                channels: 1,
                width: 2,
                height: 1,
            };
            let value = Compressed {
                layout: Layout::new(shape, 1, 3).unwrap(),
                basis: vec![0.; 12],
                weights: vec![1., 2., 3., 4., 5., 6.],
                ids: vec![0, 0],
            };
            let mut ptr = null_mut();
            publish(value, &mut ptr).unwrap();
            let obj = ptr.cast();
            let mut data = [0xccu8; 18];
            let p = data.as_mut_ptr().add(1).cast::<f32>();
            assert_eq!(weights(obj, 2, 2, p), D3DERR_INVALIDCALL);
            assert_eq!(data, [0xcc; 18]);
            assert_eq!(weights(obj, 1, 2, p), S_OK);
            assert_eq!(p.cast::<[f32; 4]>().read_unaligned(), [2., 3., 5., 6.]);
            assert_eq!((data[0], data[17]), (0xcc, 0xcc));
            assert_eq!(basis(obj, 1, p), D3DERR_INVALIDCALL);
            assert_eq!(dimension::<3>(obj), 1);
            assert_eq!(dimension::<4>(obj), 2);
            crate::com::com_call_release(ptr);
        }
    }
}
