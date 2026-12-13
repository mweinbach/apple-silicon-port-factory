// SPDX-License-Identifier: LGPL-2.1-or-later
//! X-file animation templates for D3DXLoadMeshHierarchyFromX*. See the
//! Microsoft Direct3D 9 Animation, AnimationKey and AnimationOptions pages.
//! The parser has resolved references and converted input floats to FLOAT.

use super::animation_controller::D3DXCreateAnimationController;
use super::frame::{self, D3DXFrameRegisterNamedMatrices};
use super::image::D3DXERR_INVALIDDATA as INVALID;
use super::keyframes::{ImportedChannel, Key, NativeSet, Srt};
use super::mesh_object::Interface;
use super::xfile::{self, Node};
use super::{math, D3DXMATRIX as Matrix, D3DXQUATERNION as Quat, D3DXVECTOR3 as Vec3};
use crate::com::{guid, Guid};
use crate::types::{E_NOTIMPL, E_OUTOFMEMORY, HRESULT};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::ptr::{addr_of, null_mut};
use std::sync::Arc;

type Hr<T> = Result<T, HRESULT>;
const ANIMATION: Guid = guid("3d82ab4f-62da-11cf-ab39-0020af71e433");
const KEY: Guid = guid("10dd46a8-775b-11cf-8f52-0040333594a3");
const OPTIONS: Guid = guid("e2bf56c0-840f-11cf-8f52-0040333594a3");
const RATE: Guid = guid("9e415a43-7ba6-4a73-8743-b73d47e88476");
const COMPRESSED: Guid = guid("7f9b00b3-f125-4890-876e-1c42bf697c4d");

// Missing AnimTicksPerSecond follows the X9 importer convention described
// at https://www.okino.com/conv/imp_xof.htm. An explicit zero is malformed.
const DEFAULT_RATE: u32 = 4800;

pub(super) fn animation_child(kind: &Guid) -> bool {
    [ANIMATION, xfile::ANIMATION_SET, RATE, COMPRESSED].contains(kind)
}

fn dword(bytes: &[u8], index: usize) -> u32 {
    // The caller has verified this entire fixed-size record.
    u32::from_le_bytes(bytes[index * 4..index * 4 + 4].try_into().unwrap())
}

fn c_name(name: &[u8]) -> Hr<Vec<u8>> {
    if name.contains(&0) {
        return Err(INVALID);
    }
    let mut string = Vec::new();
    string
        .try_reserve_exact(name.len() + 1)
        .map_err(|_| E_OUTOFMEMORY)?;
    string.extend_from_slice(name);
    string.push(0);
    Ok(string)
}

fn decompose(mut m: Matrix) -> Hr<Srt> {
    if !m.m.iter().flatten().all(|n| n.is_finite())
        || m.m[0][3] != 0.
        || m.m[1][3] != 0.
        || m.m[2][3] != 0.
        || m.m[3][3] != 1.
    {
        return Err(INVALID);
    }
    // Retain reflections in the first scale component. D3DXMatrixDecompose
    // computes positive row lengths and expects a proper rotation.
    let reflected = math::mat_det_val(&m) < 0.;
    if reflected {
        for n in &mut m.m[0][..3] {
            *n = -*n;
        }
    }
    let mut scale = Vec3::default();
    let mut rotation = Quat::default();
    let mut translation = Vec3::default();
    if unsafe { math::matrix_decompose(&mut scale, &mut rotation, &mut translation, &m) } < 0 {
        return Err(INVALID);
    }
    // A shear cannot be represented by SRT. Check all reconstructed basis
    // vectors in units of the corresponding row length before accepting it.
    let basis = math::mat_rotation_quaternion_val(rotation);
    for (i, length) in [scale.x, scale.y, scale.z].into_iter().enumerate() {
        if !(length > 0. && length.is_finite()) {
            return Err(INVALID);
        }
        for j in 0..3 {
            let error = (basis.m[i][j] - m.m[i][j] / length).abs();
            if !error.is_finite() || error > 1e-4 {
                return Err(INVALID);
            }
        }
    }
    if reflected {
        scale.x = -scale.x;
    }
    Ok(Srt {
        scale,
        rotation,
        translation,
    })
}

fn rotation(values: &[f32]) -> Hr<Quat> {
    let length = values
        .iter()
        .map(|v| (*v as f64).powi(2))
        .sum::<f64>()
        .sqrt();
    if length == 0. || !length.is_finite() {
        return Err(INVALID);
    }
    // X carries retained-mode (scalar, vector) quaternions. The off-diagonal
    // signs in D3DRMMatrixFromQuaternion are the conjugate of D3DX's.
    let unit = |i: usize| (values[i] as f64 / length) as f32;
    Ok(Quat {
        x: -unit(1),
        y: -unit(2),
        z: -unit(3),
        w: unit(0),
    })
}

fn reserve<T>(keys: &mut Vec<Key<T>>, count: usize) -> Hr<()> {
    if !keys.is_empty() {
        return Err(INVALID);
    }
    keys.try_reserve_exact(count).map_err(|_| E_OUTOFMEMORY)
}

fn read_keys(channel: &mut ImportedChannel, bytes: &[u8]) -> Hr<()> {
    if bytes.len() < 8 {
        return Err(INVALID);
    }
    let kind = dword(bytes, 0);
    let count = dword(bytes, 1) as usize;
    // Some X exporters use 4 for matrix keys (also read by Assimp's X
    // importer). Both use the complete row-major 16-FLOAT layout.
    let width = match kind {
        0 => 4,
        1 | 2 => 3,
        3 | 4 => 16,
        _ => return Err(INVALID),
    };
    let stride = (width + 2) * 4;
    if count == 0 || count.checked_mul(stride) != Some(bytes.len() - 8) {
        return Err(INVALID);
    }
    match kind {
        0 => reserve(&mut channel.rotation, count)?,
        1 => reserve(&mut channel.scale, count)?,
        2 => reserve(&mut channel.translation, count)?,
        _ => {
            reserve(&mut channel.scale, count)?;
            reserve(&mut channel.rotation, count)?;
            reserve(&mut channel.translation, count)?;
        }
    }
    let mut previous = -1.;
    for record in bytes[8..].chunks_exact(stride) {
        let tick = dword(record, 0);
        let time = tick as f32;
        if time as u64 != tick as u64 || time <= previous || dword(record, 1) as usize != width {
            return Err(INVALID);
        }
        previous = time;
        let mut values = [0.; 16];
        for (i, v) in values[..width].iter_mut().enumerate() {
            *v = f32::from_bits(dword(record, i + 2));
            if !v.is_finite() {
                return Err(INVALID);
            }
        }
        match kind {
            0 => channel.rotation.push(Key {
                time,
                value: rotation(&values[..4])?,
            }),
            1 | 2 => {
                let value = Vec3 {
                    x: values[0],
                    y: values[1],
                    z: values[2],
                };
                let keys = if kind == 1 {
                    &mut channel.scale
                } else {
                    &mut channel.translation
                };
                keys.push(Key { time, value });
            }
            _ => {
                let m = Matrix {
                    m: std::array::from_fn(|i| std::array::from_fn(|j| values[i * 4 + j])),
                };
                let srt = decompose(m)?;
                channel.scale.push(Key {
                    time,
                    value: srt.scale,
                });
                channel.rotation.push(Key {
                    time,
                    value: srt.rotation,
                });
                channel.translation.push(Key {
                    time,
                    value: srt.translation,
                });
            }
        }
    }
    Ok(())
}

fn channel(
    node: &Node,
    targets: &HashMap<Vec<u8>, Matrix>,
    budget: &mut usize,
) -> Hr<(ImportedChannel, bool)> {
    if node.kind != ANIMATION || !node.data.is_empty() {
        return Err(INVALID);
    }
    let mut channel = ImportedChannel::default();
    let mut target = None;
    let mut open = None;
    for child in &node.children {
        if child.kind == xfile::FRAME {
            if target.is_some() || !child.is_reference || child.name.is_empty() {
                return Err(INVALID);
            }
            target = Some(targets.get(&child.name).ok_or(INVALID)?);
            channel.name = c_name(&child.name)?;
        } else if child.kind == KEY {
            *budget = budget.checked_sub(child.data.len()).ok_or(E_OUTOFMEMORY)?;
            read_keys(&mut channel, &child.data)?;
        } else if child.kind == OPTIONS {
            if open.is_some() || child.data.len() != 8 {
                return Err(INVALID);
            }
            let mode = dword(&child.data, 0);
            let quality = dword(&child.data, 1);
            if mode > 1 || quality > 1 {
                return Err(INVALID);
            }
            open = Some(mode == 1);
            channel.spline = quality == 0;
        }
    }
    let rest = *target.ok_or(INVALID)?;
    let missing = [
        channel.scale.is_empty(),
        channel.rotation.is_empty(),
        channel.translation.is_empty(),
    ];
    if missing.iter().all(|b| *b) {
        return Err(INVALID);
    }
    // Preserve unkeyed components of the referenced frame. The native
    // animation sampler already supplies identity defaults for empty tracks.
    if missing.contains(&true) && rest.m != Matrix::identity().m {
        let initial = decompose(rest)?;
        if missing[0]
            && initial.scale
                != (Vec3 {
                    x: 1.,
                    y: 1.,
                    z: 1.,
                })
        {
            channel.scale.push(Key {
                time: 0.,
                value: initial.scale,
            });
        }
        if missing[1]
            && initial.rotation
                != (Quat {
                    x: 0.,
                    y: 0.,
                    z: 0.,
                    w: 1.,
                })
        {
            channel.rotation.push(Key {
                time: 0.,
                value: initial.rotation,
            });
        }
        if missing[2] && initial.translation != Vec3::default() {
            channel.translation.push(Key {
                time: 0.,
                value: initial.translation,
            });
        }
    }
    Ok((channel, open.unwrap_or(false)))
}

fn read_set<'a>(
    name: &[u8],
    nodes: impl Iterator<Item = &'a Arc<Node>>,
    rate: u32,
    targets: &HashMap<Vec<u8>, Matrix>,
    budget: &mut usize,
) -> Hr<NativeSet> {
    let mut channels = Vec::new();
    let mut names = HashSet::new();
    let mut mode = None;
    for node in nodes {
        let (channel, open) = channel(node, targets, budget)?;
        if mode.is_some_and(|m| m != open) {
            log::warn!("D3DXLoadMeshHierarchyFromX: mixed open and closed animations in one set");
            return Err(E_NOTIMPL);
        }
        mode = Some(open);
        channels.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        names.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        if !names.insert(channel.name.clone()) {
            return Err(INVALID);
        }
        channels.push(channel);
    }
    NativeSet::imported(c_name(name)?, rate, mode.ok_or(INVALID)?, channels)
}

fn compressed(data: &[u8]) -> Hr<()> {
    if data.len() < 16 {
        return Err(INVALID);
    }
    let bytes = dword(data, 0) as usize;
    let rate = f32::from_bits(dword(data, 1));
    let words = dword(data, 3) as usize;
    if bytes == 0
        || bytes.div_ceil(4) != words
        || words.checked_mul(4) != Some(data.len() - 16)
        || !(rate > 0. && rate.is_finite())
        || dword(data, 2) > 2
    {
        return Err(INVALID);
    }
    log::warn!("D3DXLoadMeshHierarchyFromX: unsupported compressed animation stream");
    Err(E_NOTIMPL)
}

pub(super) unsafe fn build(data: &[Arc<Node>], root: *mut c_void) -> Hr<Option<Interface>> {
    let mut rate = None;
    let mut referenced = HashSet::new();
    let mut sets = Vec::new();
    for node in data {
        if node.kind == RATE {
            if node.data.len() != 4 || rate.is_some() || dword(&node.data, 0) == 0 {
                return Err(INVALID);
            }
            rate = Some(dword(&node.data, 0));
        } else if node.kind == COMPRESSED {
            compressed(&node.data)?;
        } else if node.kind == xfile::ANIMATION_SET {
            if node.children.is_empty() || !node.data.is_empty() {
                return Err(INVALID);
            }
            for child in &node.children {
                if child.is_reference && child.kind == ANIMATION {
                    referenced.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
                    referenced.insert(child.name.as_slice());
                }
            }
            sets.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            sets.push(node);
        }
    }
    let loose = data
        .iter()
        .filter(|n| n.kind == ANIMATION && !referenced.contains(n.name.as_slice()));
    let has_loose = loose.clone().next().is_some();
    if sets.is_empty() && !has_loose {
        return Ok(None);
    }

    let mut targets = HashMap::new();
    frame::walk(root.cast(), (), &mut HashSet::new(), |frame, ()| {
        if let Some(name) = frame::name_bytes(addr_of!((*frame).name).read_unaligned())? {
            let matrix = addr_of!((*frame).matrix).read_unaligned();
            targets.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            if targets.insert(name.to_vec(), matrix).is_some() {
                return Err(INVALID);
            }
        }
        Ok(Some(()))
    })?;
    if targets.is_empty() {
        return Err(INVALID);
    }
    // Repeated references must not multiply a small file into arbitrarily
    // many private editable key arrays. Match the X reader's byte budget.
    let mut budget = 64 << 20;
    let rate = rate.unwrap_or(DEFAULT_RATE);
    let mut imported = Vec::new();
    imported
        .try_reserve_exact(sets.len() + usize::from(has_loose))
        .map_err(|_| E_OUTOFMEMORY)?;
    for set in sets {
        imported.push(read_set(
            &set.name,
            set.children.iter(),
            rate,
            &targets,
            &mut budget,
        )?);
    }
    if has_loose {
        imported.push(read_set(&[], loose, rate, &targets, &mut budget)?);
    }

    // D3DX documents default track/event capacities without numerical
    // limits. Support the SDK MultiAnimation two-track crossfade and room
    // for speed, weight, position and enable events on each track.
    let mut raw = null_mut();
    let outputs = u32::try_from(targets.len()).map_err(|_| E_OUTOFMEMORY)?;
    let count = u32::try_from(imported.len()).map_err(|_| E_OUTOFMEMORY)?;
    let hr = D3DXCreateAnimationController(outputs, count, 2, 8, &mut raw);
    if hr < 0 {
        return Err(hr);
    }
    let controller = Interface::adopt(raw)?;
    let hr = D3DXFrameRegisterNamedMatrices(root, controller.ptr());
    if hr < 0 {
        return Err(hr);
    }
    for set in &imported {
        controller.request(8, [set.ptr() as u64])?;
    }
    controller.request(16, [0, imported[0].ptr() as u64])?;
    Ok(Some(controller))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::addr_of_mut;

    fn root() -> frame::Frame {
        frame::Frame {
            name: b"F\0".as_ptr(),
            matrix: Matrix::identity(),
            ..Default::default()
        }
    }

    fn doc(text: &str) -> Vec<Arc<Node>> {
        xfile::mesh_document(format!("xof 0303txt 0032\nFrame F {{}} {text}").as_bytes()).unwrap()
    }

    fn load(text: &str, root: &mut frame::Frame) -> Hr<Option<Interface>> {
        let data = doc(text);
        unsafe { build(&data, (root as *mut frame::Frame).cast()) }
    }

    fn animation(controller: &Interface, index: u32) -> NativeSet {
        unsafe {
            let mut ptr = null_mut();
            controller
                .request(11, [index as u64, addr_of_mut!(ptr) as u64])
                .unwrap();
            let retained = Interface::adopt(ptr).unwrap();
            NativeSet::retain(retained.ptr()).unwrap()
        }
    }

    fn sample(set: &NativeSet, seconds: f64) -> Srt {
        let mut result = None;
        set.pose(seconds, |name, srt| {
            assert_eq!(name, b"F");
            assert!(result.replace(srt).is_none());
        })
        .unwrap();
        result.unwrap()
    }

    #[test]
    fn missing_rate_uses_x9_timing_and_controller_drives_the_registered_matrix() {
        let mut frame = root();
        frame.matrix.m[2][2] = 2.;
        let controller = load(
            "AnimationSet Walk { Animation { {F}
            AnimationKey {2;2; 0;3;1,2,3;;,4800;3;11,6,3;;; } } }",
            &mut frame,
        )
        .unwrap()
        .unwrap();
        let set = animation(&controller, 0);
        assert_eq!(set.name(), b"Walk");
        let middle = sample(&set, 0.5);
        assert_eq!(
            middle.translation,
            Vec3 {
                x: 6.,
                y: 4.,
                z: 3.
            }
        );
        assert_eq!(middle.scale.z, 2.);
        assert_eq!(sample(&set, 1.25).translation.x, 3.5);
        assert_eq!(frame.matrix.m[3], [0., 0., 0., 1.]);
        unsafe {
            let advance = super::super::checked_method(controller.ptr(), 13).unwrap();
            let (hr, _) = crate::call_guest8_xmm(
                advance,
                controller.ptr() as u64,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                [0, 0.5f64.to_bits() as u128, 0, 0],
            );
            assert_eq!(hr as HRESULT, 0);
        }
        assert_eq!(frame.matrix.m[3], [6., 4., 3., 1.]);
        assert_eq!(frame.matrix.m[2][2], 2.);
        drop(controller);
        assert_eq!(sample(&set, 0.25).translation.x, 3.5);
    }

    #[test]
    fn referenced_animation_is_registered_once_and_explicit_rate_and_options_apply() {
        let mut frame = root();
        let controller = load(
            "AnimTicksPerSecond {10;}
            Animation Slide { {F} AnimationOptions {1;0;}
              AnimationKey {2;3;0;3;0,0,0;;,10;3;8,0,0;;,20;3;0,0,0;;; } }
            AnimationSet Move { {Slide} }",
            &mut frame,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            unsafe {
                crate::call_guest8(
                    super::super::checked_method(controller.ptr(), 10).unwrap(),
                    controller.ptr() as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as u32
            },
            1
        );
        let set = animation(&controller, 0);
        // The first Hermite span has endpoint tangents 8 and 0.
        assert_eq!(sample(&set, 0.5).translation.x, 5.);
        assert_eq!(sample(&set, 2.5).translation.x, 0.);
    }

    #[test]
    fn quaternion_and_matrix_keys_share_the_same_row_vector_basis() {
        let mut frame = root();
        let controller = load(
            "AnimTicksPerSecond {1;}
            AnimationSet Spin { Animation { {F} AnimationKey {0;1;0;4;1,0,0,1;;; }
                AnimationKey {1;1;0;3;-2,3,4;;; } AnimationKey {2;1;0;3;5,6,7;;; } } }
            AnimationSet Transform { Animation { {F} AnimationKey {3;1;0;16;
                0,2,0,0, 3,0,0,0, 0,0,4,0, 5,6,7,1;;; } } }",
            &mut frame,
        )
        .unwrap()
        .unwrap();
        let spin = sample(&animation(&controller, 0), 0.);
        let transform = sample(&animation(&controller, 1), 0.);
        assert_eq!(spin.scale, transform.scale);
        assert_eq!(spin.translation, transform.translation);
        for (actual, expected) in math::mat_rotation_quaternion_val(spin.rotation)
            .m
            .iter()
            .flatten()
            .zip(
                math::mat_rotation_quaternion_val(transform.rotation)
                    .m
                    .iter()
                    .flatten(),
            )
        {
            assert!((actual - expected).abs() < 1e-5);
        }
    }

    #[test]
    fn malformed_or_unsupported_data_never_publishes_a_controller_or_mutates_frames() {
        let mut frame = root();
        assert!(load("", &mut frame).unwrap().is_none());
        for text in [
            "AnimTicksPerSecond {0;}",
            "AnimTicksPerSecond {1;} AnimTicksPerSecond {2;}",
            "AnimationSet Empty {}",
            "Animation { {F} }",
            "Animation { AnimationKey {2;1;0;3;1,1,1;;; } }",
            "Animation { {F} {F} AnimationKey {2;1;0;3;1,1,1;;; } }",
            "Animation { {F} AnimationKey {0;1;0;4;0,0,0,0;;; } }",
            "Animation { {F} AnimationKey {1;1;0;2;1,2;;; } }",
            "Animation { {F} AnimationKey {2;2;2;3;1,2,3;;,1;3;3,4,5;;; } }",
            "Animation { {F} AnimationKey {2;1;16777217;3;1,2,3;;; } }",
            "Animation { {F} AnimationKey {3;1;0;16;1,0,0,0, 1,1,0,0, 0,0,1,0, 0,0,0,1;;; } }",
            "Animation { {F} AnimationKey {2;1;0;3;1,2,3;;; } AnimationKey {2;1;1;3;1,2,3;;; } }",
            "Animation { {F} AnimationOptions {2;0;} AnimationKey {2;1;0;3;1,2,3;;; } }",
            "CompressedAnimationSet {4;0;0;1;2;;}",
        ] {
            assert_eq!(load(text, &mut frame).err(), Some(INVALID), "{text}");
        }
        assert_eq!(
            load("CompressedAnimationSet {4;30;0;1;2;;}", &mut frame).err(),
            Some(E_NOTIMPL)
        );
        assert_eq!(frame.matrix.m, Matrix::identity().m);
    }

    #[test]
    fn loose_channels_target_distinct_frames_and_a_mixed_playback_set_fails() {
        let mut parent = root();
        let mut child = frame::Frame {
            name: b"G\0".as_ptr(),
            ..root()
        };
        parent.child = &mut child;
        let text = "Frame G {} Animation { {F} AnimationKey {2;1;0;3;1,2,3;;; } }
            Animation { {G} AnimationKey {2;1;0;3;4,5,6;;; } }";
        let controller = load(text, &mut parent).unwrap().unwrap();
        let set = animation(&controller, 0);
        let mut translations = Vec::new();
        set.pose(0., |name, srt| {
            translations.push((name.to_vec(), srt.translation.x))
        })
        .unwrap();
        assert_eq!(translations, vec![(b"F".to_vec(), 1.), (b"G".to_vec(), 4.)]);
        let mixed = text.replace("{G}", "{G} AnimationOptions {1;1;}");
        assert_eq!(load(&mixed, &mut parent).err(), Some(E_NOTIMPL));
        parent.child = null_mut();
        assert_eq!(load(text, &mut parent).err(), Some(INVALID));
    }

    #[test]
    fn packed_records_must_match_lengths_and_have_finite_components() {
        for record in [
            vec![],
            vec![0, u32::MAX],
            vec![2, 1, 0, 2, 0, 0, 0],
            vec![2, 1, 0, 3, 0, 0, f32::NAN.to_bits()],
            vec![2, 1, 0, 3, 0, 0, 0, 0],
            vec![5, 1, 0, 3, 0, 0, 0],
        ] {
            let bytes: Vec<u8> = record.into_iter().flat_map(u32::to_le_bytes).collect();
            assert_eq!(
                read_keys(&mut ImportedChannel::default(), &bytes),
                Err(INVALID)
            );
        }
    }
}
