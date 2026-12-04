//! Side data only. Public handles always belong to the driver. Copy the bytes
//! while the guest owns the create info, and snapshot set layouts at pipeline
//! layout creation because the guest can destroy the original sets immediately.

use super::super::VkDeviceCreateInfo;
use super::abi::*;
use super::{mode, read, unsupported, words, Failure, VkShaderModuleCreateInfo};
use dxil_metal::vulkan_shader::{Buffer, BufferKind, MoltenVkLayout};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

pub(crate) const FRAGMENT: u32 = 0x10;
pub(crate) const COMPUTE: u32 = 0x20;

type Key = (usize, u64);

// Non-dispatchable handles need not be unique even within a device. In that
// case refuse to guess which create info a subsequent pipeline meant.
struct Handles<T>(HashMap<Key, (usize, Result<Arc<T>, Failure>)>);

impl<T> Default for Handles<T> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<T> Handles<T> {
    fn insert(&mut self, key: Key, item: Result<T, Failure>) {
        self.0
            .entry(key)
            .and_modify(|(count, value)| {
                *count += 1;
                *value = Err(unsupported("ambiguous live handle"));
            })
            .or_insert((1, item.map(Arc::new)));
    }

    fn remove(&mut self, key: Key) {
        if let Some((count, _)) = self.0.get_mut(&key) {
            *count -= 1;
            if *count == 0 {
                self.0.remove(&key);
            }
        }
    }

    fn get(&self, key: Key, kind: &str) -> Result<Arc<T>, Failure> {
        self.0
            .get(&key)
            .ok_or_else(|| unsupported(format!("untracked {kind} {:#x}", key.1)))?
            .1
            .clone()
    }

    fn forget_device(&mut self, device: usize) {
        self.0.retain(|&(d, _), _| d != device);
    }
}

#[derive(Default)]
pub(super) struct Layout {
    pub compute: MoltenVkLayout,
    pub fragment: MoltenVkLayout,
    pub has_sets: bool,
}

type Set = Vec<(u32, BufferKind, u32)>;

#[derive(Default)]
struct State {
    descriptor_access: HashMap<usize, Result<(), Failure>>,
    shaders: Handles<Vec<u32>>,
    sets: Handles<Set>,
    layouts: Handles<Layout>,
    passes: Handles<()>,
}

fn live() -> &'static Mutex<State> {
    static LIVE: OnceLock<Mutex<State>> = OnceLock::new();
    LIVE.get_or_init(Default::default)
}

#[derive(Clone, Copy)]
pub(crate) enum Object {
    Module,
    DescriptorSetLayout,
    PipelineLayout,
    RenderPass,
}

pub(super) fn module(device: usize, handle: u64) -> Result<Arc<Vec<u32>>, Failure> {
    live()
        .lock()
        .unwrap()
        .shaders
        .get((device, handle), "shader module")
}

pub(super) fn layout(device: usize, handle: u64) -> Result<Arc<Layout>, Failure> {
    live()
        .lock()
        .unwrap()
        .layouts
        .get((device, handle), "pipeline layout")
}

pub(super) fn render_pass(device: usize, handle: u64) -> Result<(), Failure> {
    live()
        .lock()
        .unwrap()
        .passes
        .get((device, handle), "simple render pass")
        .map(|_| ())
}

pub(crate) unsafe fn created(device: usize, handle: u64, kind: Object, info: *const c_void) {
    if handle == 0 || !mode().tracks(kind) {
        return;
    }
    let key = (device, handle);
    let mut state = live().lock().unwrap();
    match kind {
        Object::Module => state.shaders.insert(
            key,
            words(&info.cast::<VkShaderModuleCreateInfo>().read_unaligned()),
        ),
        Object::DescriptorSetLayout => state.sets.insert(key, set_info(info.cast())),
        Object::PipelineLayout => {
            let layout = state.pipeline_layout(device, info.cast());
            state.layouts.insert(key, layout);
        }
        Object::RenderPass => state.passes.insert(key, simple_pass(info.cast())),
    }
}

pub(crate) fn destroyed(device: usize, handle: u64, kind: Object) {
    if !mode().tracks(kind) {
        return;
    }
    let key = (device, handle);
    let mut state = live().lock().unwrap();
    match kind {
        Object::Module => state.shaders.remove(key),
        Object::DescriptorSetLayout => state.sets.remove(key),
        Object::PipelineLayout => state.layouts.remove(key),
        Object::RenderPass => state.passes.remove(key),
    }
}

// Fixed-size MSL arrays have no descriptor byte lengths. Do not promise
// robust accesses against a shorter bound range, including optional device
// features supplied in an unrecognized pNext chain.
unsafe fn descriptor_access(info: &VkDeviceCreateInfo) -> Result<(), Failure> {
    // robustBufferAccess is the first VkBool32 in VkPhysicalDeviceFeatures.
    let mut features = info.p_enabled_features.cast::<u32>();
    let mut next = info.p_next.cast::<Header>();
    for _ in 0..4 {
        if next.is_null() {
            break;
        }
        let h = next.read_unaligned();
        match h.ty {
            1_000_059_000 => features = next.add(1).cast(), // VkPhysicalDeviceFeatures2
            49 | 51 | 53 => {} // Vulkan 1.1, 1.2 and 1.3 feature structs
            ty => {
                return Err(unsupported(format!(
                    "unverified descriptor access with device pNext sType={ty}"
                )))
            }
        }
        next = h.next;
    }
    if !next.is_null() {
        return Err(unsupported("device feature chain"));
    }
    if !features.is_null() && features.read_unaligned() != 0 {
        return Err(unsupported(
            "robustBufferAccess requires descriptor byte lengths",
        ));
    }
    Ok(())
}

pub(crate) unsafe fn device_created(device: usize, info: &VkDeviceCreateInfo) {
    if mode().tracks(Object::PipelineLayout) {
        live()
            .lock()
            .unwrap()
            .descriptor_access
            .insert(device, descriptor_access(info));
    }
}

pub(super) fn check_descriptor_access(device: usize) -> Result<(), Failure> {
    live()
        .lock()
        .unwrap()
        .descriptor_access
        .get(&device)
        .ok_or_else(|| unsupported("untracked device features"))?
        .clone()
}

pub(crate) fn forget_device(device: usize) {
    if mode().tracks(Object::Module) {
        let mut state = live().lock().unwrap();
        state.descriptor_access.remove(&device);
        state.shaders.forget_device(device);
        state.sets.forget_device(device);
        state.layouts.forget_device(device);
        state.passes.forget_device(device);
    }
}

unsafe fn set_info(ptr: *const SetInfo) -> Result<Set, Failure> {
    let info = read(ptr, "descriptor set layout")?;
    if info.header.ty != 32 || !info.header.next.is_null() || info.flags != 0 || info.count > 31 {
        return Err(unsupported(
            "descriptor set layout flags, chain or binding count",
        ));
    }
    let mut result = Vec::new();
    for i in 0..info.count as usize {
        let b = read(info.bindings.wrapping_add(i), "descriptor binding")?;
        let kind = match (b.kind, b.count) {
            (6, 1) => BufferKind::Uniform,
            (7, 1) => BufferKind::Storage,
            _ => {
                return Err(unsupported(format!(
                    "descriptor type={} count={}",
                    b.kind, b.count
                )))
            }
        };
        result.push((b.binding, kind, b.stages));
    }
    result.sort_unstable_by_key(|b| b.0);
    Ok(result)
}

impl State {
    unsafe fn pipeline_layout(
        &self,
        device: usize,
        ptr: *const LayoutInfo,
    ) -> Result<Layout, Failure> {
        let info = read(ptr, "pipeline layout")?;
        if info.header.ty != 30 || !info.header.next.is_null() || info.flags != 0 {
            return Err(unsupported("pipeline layout flags or chain"));
        }
        let mut layout = Layout {
            has_sets: info.count != 0,
            ..Default::default()
        };
        for set in 0..info.count {
            let handle = read(info.sets.wrapping_add(set as usize), "set layout")?;
            let bindings = self.sets.get((device, handle), "descriptor set layout")?;
            for &(binding, kind, stages) in bindings.iter() {
                for (stage, plan) in [
                    (COMPUTE, &mut layout.compute),
                    (FRAGMENT, &mut layout.fragment),
                ] {
                    if stages & stage != 0 {
                        plan.buffers.push(Buffer { set, binding, kind });
                    }
                }
            }
        }
        for i in 0..info.push_count as usize {
            let push = read(info.pushes.wrapping_add(i), "push range")?;
            for (stage, plan) in [
                (COMPUTE, &mut layout.compute),
                (FRAGMENT, &mut layout.fragment),
            ] {
                if push.stages & stage != 0 {
                    if push.offset != 0 || plan.push_bytes != 0 {
                        return Err(unsupported("nonzero or overlapping push constant ranges"));
                    }
                    plan.push_bytes = push.size;
                }
            }
        }
        Ok(layout)
    }
}

pub(super) fn color_format(format: u32) -> bool {
    // RGBA8/BGRA8 linear or sRGB and RGBA16F.
    matches!(format, 37 | 43 | 44 | 50 | 97)
}

unsafe fn simple_pass(ptr: *const RenderPassInfo) -> Result<(), Failure> {
    let info = read(ptr, "render pass")?;
    if info.header.ty != 38
        || !info.header.next.is_null()
        || info.flags != 0
        || info.count != 1
        || info.subpass_count != 1
    {
        return Err(unsupported(
            "direct fragment requires one ordinary color subpass",
        ));
    }
    let attachment = read(info.attachments, "color attachment")?;
    let sub = read(info.subpasses, "subpass")?;
    if !color_format(attachment.format)
        || attachment.samples != 1
        || sub.flags != 0
        || sub.bind_point != 0
        || sub.input_count != 0
        || sub.color_count != 1
        || read(sub.colors, "attachment reference")? != 0
        || !sub.resolves.is_null()
        || !sub.depth.is_null()
    {
        return Err(unsupported("direct fragment render pass attachments"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    #[test]
    fn handles_are_device_scoped_and_ambiguous_until_last_destroy() {
        let mut modules = Handles::default();
        modules.insert((1, 42), Ok("first"));
        modules.insert((2, 42), Ok("other device"));
        let held = modules.get((1, 42), "module").unwrap();
        modules.insert((1, 42), Ok("duplicate"));
        assert!(modules.get((1, 42), "module").is_err());
        modules.remove((1, 42));
        assert!(modules.get((1, 42), "module").is_err());
        modules.remove((1, 42));
        modules.insert((1, 42), Ok("reused"));
        assert_eq!(*modules.get((1, 42), "module").unwrap(), "reused");
        modules.forget_device(1);
        assert!(modules.get((1, 42), "module").is_err());
        assert_eq!(*held, "first");
        assert_eq!(*modules.get((2, 42), "module").unwrap(), "other device");
    }

    #[test]
    fn layouts_snapshot_sorted_stage_visible_slots_across_set_destruction() {
        let mut state = State::default();
        let binding = |binding, kind, stages| SetBinding {
            binding,
            kind,
            count: 1,
            stages,
            immutable_samplers: ptr::null(),
        };
        let bindings = [
            binding(8, 7, COMPUTE),
            binding(3, 6, COMPUTE | FRAGMENT),
            binding(1, 7, 1),
        ];
        let set = SetInfo {
            header: Header {
                ty: 32,
                next: ptr::null(),
            },
            flags: 0,
            count: 3,
            bindings: bindings.as_ptr(),
        };
        state.sets.insert((1, 42), unsafe { set_info(&set) });
        let sets = [42, 42];
        let push = Push {
            stages: COMPUTE,
            offset: 0,
            size: 8,
        };
        let info = LayoutInfo {
            header: Header {
                ty: 30,
                next: ptr::null(),
            },
            flags: 0,
            count: 2,
            sets: sets.as_ptr(),
            push_count: 1,
            pushes: &push,
        };
        let saved = unsafe { state.pipeline_layout(1, &info) }.unwrap();
        state.sets.remove((1, 42));
        assert!(unsafe { state.pipeline_layout(1, &info) }.is_err());
        assert_eq!(saved.compute.push_bytes, 8);
        assert_eq!(saved.fragment.push_bytes, 0);
        assert_eq!(
            saved
                .compute
                .buffers
                .iter()
                .map(|b| (b.set, b.binding))
                .collect::<Vec<_>>(),
            [(0, 3), (0, 8), (1, 3), (1, 8)]
        );
        assert_eq!(
            saved.fragment.buffers,
            [saved.compute.buffers[0], saved.compute.buffers[2]]
        );
        let bad = binding(9, 1, COMPUTE);
        assert!(unsafe {
            set_info(&SetInfo {
                count: 1,
                bindings: &bad,
                ..set
            })
        }
        .is_err());
    }

    #[test]
    fn direct_descriptors_require_known_nonrobust_access() {
        let mut info: VkDeviceCreateInfo = unsafe { std::mem::zeroed() };
        assert!(unsafe { descriptor_access(&info) }.is_ok());
        let feature = 1u32;
        info.p_enabled_features = ptr::from_ref(&feature).cast();
        assert!(unsafe { descriptor_access(&info) }.is_err());
        info.p_enabled_features = ptr::null();
        #[repr(C)]
        struct Features2 {
            header: Header,
            robust: u32,
        }
        let core = Header {
            ty: 53,
            next: ptr::null(),
        };
        let features = Features2 {
            header: Header {
                ty: 1_000_059_000,
                next: &core,
            },
            robust: 0,
        };
        info.p_next = ptr::from_ref(&features).cast();
        assert!(unsafe { descriptor_access(&info) }.is_ok());
        let robust = Features2 {
            robust: 1,
            ..features
        };
        info.p_next = ptr::from_ref(&robust).cast();
        assert!(unsafe { descriptor_access(&info) }.is_err());
        let unknown = Header {
            ty: 0,
            next: ptr::null(),
        };
        info.p_next = ptr::from_ref(&unknown).cast();
        assert!(unsafe { descriptor_access(&info) }.is_err());
    }
}
