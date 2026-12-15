//! Guest-only DWM visuals. The registry accepts exact live native device
//! faces. A caller-supplied interface pointer never gets dereferenced to
//! discover whether it came from DCompositionCreateDevice*. Only visual and
//! target nodes created on that device participate in the committed graph.
//!
//! See Microsoft Learn, DirectComposition architecture and components,
//! IDCompositionDevice::Commit, IDCompositionVisual::AddVisual and SetOffsetX.

use super::{new_visual, ComObj, ComPtr, DCompDeviceObj, TargetInner, VisualState};
use crate::types::{E_INVALIDARG, E_NOTIMPL, HRESULT};
use crate::user32::RECT;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};

static DEVICES: LazyLock<Mutex<HashMap<usize, Weak<Graph>>>> = LazyLock::new(Default::default);
type Node = Mutex<VisualState>;

#[derive(Default)]
pub(super) struct Graph {
    // Weak edges keep COM ownership entirely in the device / visual tree.
    nodes: Mutex<HashMap<usize, Weak<Node>>>,
    committed: Mutex<HashMap<usize, Placement>>,
    shared: std::sync::atomic::AtomicBool,
}

#[derive(Clone)]
pub(in crate::misc) struct SharedVisual {
    device: Weak<Graph>,
    visual: Weak<Node>,
}

impl SharedVisual {
    pub(in crate::misc) fn live(&self) -> bool {
        self.device.strong_count() > 0 && self.visual.strong_count() > 0
    }

    pub(in crate::misc) fn placement(&self, handle: usize) -> Option<Placement> {
        let graph = self.device.upgrade()?;
        self.visual.upgrade()?;
        let state = graph.committed.lock().unwrap_or_else(|e| e.into_inner());
        state.get(&handle).copied()
    }
}

/// Device transforms which the GDI thumbnail path can represent exactly.
// Win64 D2D uses row vectors, so child offsets are relative to their parent.
#[derive(Clone, Copy)]
pub(in crate::misc) struct Placement {
    pub(in crate::misc) hwnd: usize,
    pub(in crate::misc) topmost: bool,
    pub(in crate::misc) order: usize,
    pub(in crate::misc) clip: Option<RECT>,
    offset: [f32; 2],
    scale: [f32; 2],
}

impl Placement {
    fn root(hwnd: usize, topmost: bool) -> Self {
        Self {
            hwnd,
            topmost,
            order: 0,
            clip: None,
            offset: [0.; 2],
            scale: [1.; 2],
        }
    }

    fn map_floats(self, bounds: [f32; 4]) -> Option<RECT> {
        let mut result = [0; 4];
        for (i, v) in bounds.into_iter().enumerate() {
            let p = v * self.scale[i % 2] + self.offset[i % 2];
            if !p.is_finite() || p.abs() > 1_000_000_000. {
                return None;
            }
            result[i] = p.round() as i32;
        }
        Some(RECT::new(result[0], result[1], result[2], result[3]))
    }

    pub(in crate::misc) fn map(self, r: RECT) -> Option<RECT> {
        self.map_floats([r.left as f32, r.top as f32, r.right as f32, r.bottom as f32])
    }

    fn child(mut self, state: &VisualState, graph: &Graph, now: i64, starts: &mut Vec<Arc<OnceLock<i64>>>) -> Option<Self> {
        let m = state.transform_matrix;
        if state.transform_obj.is_some()
            || state.transform_parent.is_some()
            || state.clip_obj.is_some()
            || state.effect.is_some()
            || m.m12 != 0.
            || m.m21 != 0.
            || m.m11 <= 0.
            || m.m22 <= 0.
        {
            return None;
        }
        let mut offset = |prop: &super::AnimatableProp| {
            let Some(anim) = &prop.anim else { return Some(prop.value) };
            let inner = anim.local()?;
            if !std::ptr::eq(inner.owner.as_ptr(), graph) { return None; }
            inner.sample(now, starts)
        };
        self.offset[0] += self.scale[0] * (offset(&state.offset_x)? + m.dx);
        self.offset[1] += self.scale[1] * (offset(&state.offset_y)? + m.dy);
        self.scale[0] *= m.m11;
        self.scale[1] *= m.m22;
        if self
            .scale
            .iter()
            .chain(self.offset.iter())
            .any(|v| !v.is_finite())
        {
            return None;
        }
        if let Some(r) = state.clip_rect {
            let mut r = self.map_floats([r.left, r.top, r.right, r.bottom])?;
            if let Some(parent) = self.clip {
                r.left = r.left.max(parent.left);
                r.top = r.top.max(parent.top);
                r.right = r.right.min(parent.right);
                r.bottom = r.bottom.min(parent.bottom);
            }
            self.clip = Some(r);
        }
        Some(self)
    }
}

impl Graph {
    pub(super) fn lookup(device: *mut c_void) -> Option<Arc<Self>> {
        DEVICES.lock().unwrap_or_else(|e| e.into_inner())
            .get(&(device as usize)).and_then(Weak::upgrade)
    }

    pub(super) unsafe fn register(device: *mut DCompDeviceObj) {
        let mut devices = DEVICES.lock().unwrap_or_else(|e| e.into_inner());
        for ptr in [
            &raw mut (*device).vtbl_dev1,
            &raw mut (*device).vtbl_dev2,
            &raw mut (*device).vtbl_dev3,
        ] {
            devices.insert(ptr as usize, Arc::downgrade(&(*device).graph));
        }
    }

    pub(super) unsafe fn create(&self, shared: Option<usize>) -> *mut c_void {
        let visual = new_visual();
        let node = &ComObj::inner(visual).state;
        if let Some(handle) = shared {
            node.lock().unwrap_or_else(|e| e.into_inner()).shared_handle = Some(handle);
        }
        let mut nodes = self.nodes.lock().unwrap_or_else(|e| e.into_inner());
        if nodes.len() >= 256 && nodes.len() % 128 == 0 {
            nodes.retain(|_, node| node.strong_count() > 0);
        }
        nodes.insert(visual as usize, Arc::downgrade(node));
        if shared.is_some() {
            self.shared
                .store(true, std::sync::atomic::Ordering::Release);
        }
        visual.cast()
    }

    pub(super) unsafe fn commit(&self, targets: &[ComPtr], now: i64) -> Result<(), HRESULT> {
        if !self.shared.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(());
        }
        let mut arranged = HashMap::new();
        let mut starts = Vec::new();
        for target in targets {
            // DeviceState::targets contains only retained results of new_target.
            let target = ComObj::<TargetInner>::inner(target.as_ptr().cast());
            let root = target
                .root
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .as_ref()
                .map(ComPtr::as_usize);
            let Some(root) = root else { continue };
            let origin = Placement::root(target.hwnd, target.topmost);
            let mut pending = vec![(root, Some(origin))];
            let mut seen = HashSet::new();
            // Iterative walk, independently bounded by the number of distinct
            // local nodes. Do not follow or invoke arbitrary external objects.
            while let Some((address, parent)) = pending.pop() {
                if !seen.insert(address) {
                    return Err(E_INVALIDARG);
                }
                let node = self
                    .nodes
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .get(&address)
                    .and_then(Weak::upgrade);
                let Some(node) = node else { continue };
                let state = node.lock().unwrap_or_else(|p| p.into_inner());
                let location = parent.and_then(|p| p.child(&state, self, now, &mut starts));
                if let Some(handle) = state.shared_handle {
                    let Some(mut placement) = location else {
                        log::warn!(
                            "DWM shared visual requires planar transforms and rectangular clips"
                        );
                        return Err(E_NOTIMPL);
                    };
                    placement.order = arranged.len();
                    if arranged.insert(handle, placement).is_some() {
                        return Err(E_INVALIDARG);
                    }
                }
                // Children are stored bottom first. Reverse on push for a
                // bottom-to-top depth-first walk on this LIFO work list.
                pending.extend(
                    state
                        .children
                        .iter()
                        .rev()
                        .map(|v| (v.as_usize(), location)),
                );
            }
        }
        // Publish the complete graph atomically. A failed commit leaves the
        // last successful transforms, clipping and stacking order in force.
        let mut committed = self.committed.lock().unwrap_or_else(|p| p.into_inner());
        for cell in starts {
            cell.get_or_init(|| now);
        }
        *committed = arranged;
        Ok(())
    }
}

impl Drop for Graph {
    fn drop(&mut self) {
        DEVICES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, graph| !std::ptr::eq(graph.as_ptr(), self));
    }
}

pub(in crate::misc) unsafe fn create_shared_visual(
    device: *mut c_void,
    handle: usize,
) -> Result<(ComPtr, SharedVisual), HRESULT> {
    let graph = Graph::lookup(device).ok_or(E_INVALIDARG)?;
    let visual = graph.create(Some(handle));
    let node = &ComObj::<super::VisualInner>::inner(visual.cast()).state;
    let link = SharedVisual {
        device: Arc::downgrade(&graph),
        visual: Arc::downgrade(node),
    };
    Ok((ComPtr::from_raw(visual).unwrap(), link))
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::create_shared_visual;
    use crate::user32::RECT;
    use std::ptr::null_mut;

    #[test]
    fn private_visual_transforms_become_visible_at_successful_commits_only() {
        unsafe {
            assert!(matches!(
                create_shared_visual(1usize as *mut c_void, 3),
                Err(E_INVALIDARG)
            ));
            let dev = DCompDeviceObj::new(None);
            let second = std::ptr::addr_of_mut!((*dev).vtbl_dev2).cast();
            let (visual, link) = create_shared_visual(second, 33).unwrap();
            let mut target = null_mut();
            let mut root = null_mut();
            assert_eq!(dev_create_visual_impl(dev, &mut root), S_OK);
            assert_eq!(
                dev_create_target_for_hwnd_impl(dev, 0x80usize as HWND, TRUE, &mut target),
                S_OK
            );
            assert_eq!(target_set_root(target.cast(), root), S_OK);
            assert_eq!(
                vis_add_visual(root.cast(), visual.as_ptr(), TRUE, null_mut()),
                S_OK
            );
            let child = visual.as_ptr().cast();
            assert_eq!(vis_set_offset_x_f32(root.cast(), 5.), S_OK);
            assert_eq!(vis_set_offset_y_f32(child, -2.), S_OK);
            let clip = D2D_RECT_F {
                left: 0.,
                top: 0.,
                right: 10.,
                bottom: 20.,
            };
            assert_eq!(vis_set_clip_rect(child, &clip), S_OK);
            assert_eq!(
                vis_set_transform_mat(
                    root.cast(),
                    &D2D_MATRIX_3X2_F {
                        m11: 2.,
                        m22: 3.,
                        ..D2D_MATRIX_3X2_F::IDENTITY
                    }
                ),
                S_OK
            );
            assert!(link.placement(33).is_none());
            assert_eq!(dev_commit_impl(dev), S_OK);
            let placement = link.placement(33).unwrap();
            assert!(placement.topmost);
            assert_eq!(placement.hwnd, 0x80);
            let region = RECT::new(5, -6, 25, 54);
            assert_eq!(placement.clip, Some(region));
            assert_eq!(placement.map(RECT::new(0, 0, 10, 20)), Some(region));
            // A pending clock cannot displace the last committed graph.
            let clock = trigger283::ClockTrigger::new();
            let token = clock.export_handle().unwrap();
            let mut trigger = null_mut();
            assert_eq!(trigger283::dev2_open_shared_resource(
                second, token, &trigger283::IID_IDCompositionAnimationTrigger, &mut trigger
            ), S_OK);
            assert!(crate::handles::close(token));
            let mut anim = null_mut();
            assert_eq!(new_animation(second, &mut anim), S_OK);
            let mut copy = anim_vtbl();
            assert_eq!(vis_set_offset_x_anim(child, (&raw mut copy).cast()), E_INVALIDARG);
            assert_eq!(anim_set_begin_time(anim, 0), S_OK);
            assert_eq!(anim_add_cubic(anim, 0., 4., 0., 0., 0.), S_OK);
            assert_eq!(anim_add_cubic(anim, 2., 1., 2., 3., 4.), S_OK);
            assert_eq!(anim_end(anim, 5., 9.), S_OK);
            assert_eq!(anim_set_begin_time(anim, 123), trigger283::E_ACCESSDENIED);
            let sample = ANIMATIONS.pin(anim).unwrap();
            let mut starts = Vec::new();
            assert_eq!(sample.sample(qpc_freq(), &mut starts), Some(4.));
            assert_eq!(sample.sample(4 * qpc_freq(), &mut starts), Some(49.));
            assert_eq!(sample.sample(5 * qpc_freq(), &mut starts), Some(9.));
            assert!(starts.is_empty());
            assert_eq!(anim_reset(anim), S_OK);
            // Failure after the first axis was sampled must not start it.
            assert_eq!(anim_add_cubic(anim, 0., 0., 2., 0., 0.), S_OK);
            assert_eq!(vis_set_offset_x_anim(child, anim), S_OK);
            assert_eq!(vis_set_offset_y_f32(child, f32::MAX), S_OK);
            assert_eq!(dev_commit_impl(dev), E_NOTIMPL);
            assert_eq!(sample.start.lock().unwrap().qpc(), None);
            assert_eq!(vis_set_offset_y_f32(child, -2.), S_OK);
            assert_eq!(dev_commit_impl(dev), S_OK);
            let first = (*dev).state.lock().unwrap().last_commit_qpc;
            assert_eq!(sample.start.lock().unwrap().qpc(), Some(first));
            assert_eq!(sample.sample(first + qpc_freq(), &mut starts), Some(2.));
            assert_eq!(dev_commit_impl(dev), S_OK);
            assert_eq!(sample.start.lock().unwrap().qpc(), Some(first));
            assert_eq!(anim_reset(anim), S_OK);
            assert_eq!(anim_set_begin_time(anim, 0), S_OK);
            assert_eq!(anim_add_cubic(anim, 0., 0., 0., 0., f32::MAX), S_OK);
            assert_eq!(sample.sample(2 * qpc_freq(), &mut starts), None);
            assert_eq!(anim_reset(anim), S_OK);
            assert_eq!(vis_set_offset_x_f32(child, 0.), S_OK);
            assert_eq!(dev_commit_impl(dev), S_OK);
            drop(sample);
            assert_eq!(trigger283::anim_set_animation_trigger(anim, trigger), S_OK);
            drop(ComPtr::from_raw(trigger));
            assert_eq!(anim_end(anim, 1., 8.), E_INVALIDARG);
            assert_eq!(anim_add_cubic(anim, 0., 3., 0., 0., 0.), S_OK);
            assert_eq!(anim_add_cubic(anim, 0., 0., 0., 0., 0.), E_INVALIDARG);
            assert_eq!(anim_end(anim, 10., 8.), S_OK);
            assert_eq!(vis_set_offset_x_anim(child, anim), S_OK);
            anim_release(anim);
            assert_eq!(dev_commit_impl(dev), E_NOTIMPL);
            assert_eq!(link.placement(33).unwrap().clip, Some(region));
            clock.set_time(Some(qpc_now()));
            assert_eq!(dev_commit_impl(dev), S_OK);
            assert_eq!(link.placement(33).unwrap().clip, Some(RECT::new(11, -6, 31, 54)));
            clock.set_time(Some(qpc_now() - 11 * qpc_freq()));
            assert_eq!(dev_commit_impl(dev), S_OK);
            assert_eq!(link.placement(33).unwrap().clip, Some(RECT::new(21, -6, 41, 54)));
            assert_eq!(vis_set_offset_x_f32(child, 0.), S_OK);
            assert_eq!(dev_commit_impl(dev), S_OK);
            assert_eq!(
                vis_set_transform_mat(
                    root.cast(),
                    &D2D_MATRIX_3X2_F {
                        m12: 0.5,
                        ..D2D_MATRIX_3X2_F::IDENTITY
                    }
                ),
                S_OK
            );
            assert_eq!(dev_commit_impl(dev), E_NOTIMPL);
            assert_eq!(link.placement(33).unwrap().clip, Some(region));
            assert_eq!(vis_set_content(child, null_mut()), S_OK);
            assert_eq!(dev_commit_impl(dev), S_OK);
            assert!(link.placement(33).is_none());
            assert_eq!(vis_remove_all_visuals(root.cast()), S_OK);
            assert_eq!(target_set_root(target.cast(), null_mut()), S_OK);
            drop(visual);
            assert!(!link.live());
            drop(ComPtr::from_raw(target));
            drop(ComPtr::from_raw(root));
            assert_eq!(DCompDeviceObj::release(dev), 0);
            assert!(matches!(
                create_shared_visual(second, 34),
                Err(E_INVALIDARG)
            ));
        }
    }
}
