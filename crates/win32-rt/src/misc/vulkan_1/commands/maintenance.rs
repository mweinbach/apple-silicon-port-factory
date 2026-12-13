//! Exact static-import equivalents for plain maintenance5 and maintenance6
//! records. The current command and its native aliases take precedence. These
//! paths do not expose an extension or change the reported API version.
//!
//! Layouts from Wine 12 include/wine/vulkan.h, VkBindDescriptorSetsInfo and
//! VkPush*Info. The Vulkan reference pages for VkBindDescriptorSetsInfo and
//! VkPushDescriptorSetInfo specify one original bind per affected bind point.

use super::{
    vkCmdBindDescriptorSets, vkCmdBindIndexBuffer, vkCmdPushConstants, vkCmdPushDescriptorSet,
    vkCmdPushDescriptorSetWithTemplate,
};
use std::ffi::c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct Header {
    s_type: u32,
    next: *const c_void,
}

#[repr(C)]
struct BindSets {
    header: Header,
    stages: u32,
    layout: u64,
    first: u32,
    count: u32,
    sets: *const u64,
    offset_count: u32,
    offsets: *const u32,
}

#[repr(C)]
struct PushConstants {
    header: Header,
    layout: u64,
    stages: u32,
    offset: u32,
    size: u32,
    values: *const c_void,
}

#[repr(C)]
struct PushSet {
    header: Header,
    stages: u32,
    layout: u64,
    set: u32,
    count: u32,
    writes: *const c_void,
}

#[repr(C)]
struct PushTemplate {
    header: Header,
    template: u64,
    layout: u64,
    set: u32,
    data: *const c_void,
}

const _: () = {
    assert!(std::mem::size_of::<BindSets>() == 64);
    assert!(std::mem::offset_of!(BindSets, sets) == 40);
    assert!(std::mem::size_of::<PushConstants>() == 48);
    assert!(std::mem::offset_of!(PushConstants, values) == 40);
    assert!(std::mem::size_of::<PushSet>() == 48);
    assert!(std::mem::offset_of!(PushSet, writes) == 40);
    assert!(std::mem::size_of::<PushTemplate>() == 48);
    assert!(std::mem::offset_of!(PushTemplate, data) == 40);
};

const BIND_SETS: u32 = 1_000_545_003;
const PUSH_CONSTANTS: u32 = 1_000_545_004;
const PUSH_SET: u32 = 1_000_545_005;
const PUSH_TEMPLATE: u32 = 1_000_545_006;

unsafe fn plain(info: *const c_void, s_type: u32) -> bool {
    // A chained layout, push constant bank or future extension cannot be
    // represented by the legacy command. Never discard it.
    let header = info.cast::<Header>().read_unaligned();
    header.s_type == s_type && header.next.is_null()
}

fn bind_points(stages: u32, mut bind: impl FnMut(u32)) {
    const GRAPHICS: u32 = 0x1f | 0x40 | 0x80; // classic graphics, task and mesh
    const COMPUTE: u32 = 0x20;
    // Validate the whole mask before emitting anything. In particular an
    // unhandled ray-tracing stage cannot produce a partial graphics bind.
    if stages & !(GRAPHICS | COMPUTE) != 0 {
        return;
    }
    if stages & GRAPHICS != 0 {
        bind(0);
    }
    if stages & COMPUTE != 0 {
        bind(1);
    }
}

pub(super) unsafe fn bind_index(cmd: usize, buffer: u64, offset: u64, size: u64, kind: u32) {
    // vkCmdBindIndexBuffer always binds through the end of the buffer.
    if buffer != 0 && size == u64::MAX {
        vkCmdBindIndexBuffer(cmd, buffer, offset, kind);
    }
}

pub(super) unsafe fn bind_sets(cmd: usize, info: *const c_void) {
    if !plain(info, BIND_SETS) {
        return;
    }
    let b = info.cast::<BindSets>().read_unaligned();
    if b.layout != 0 {
        bind_points(b.stages, |point| {
            vkCmdBindDescriptorSets(
                cmd,
                point,
                b.layout,
                b.first,
                b.count,
                b.sets,
                b.offset_count,
                b.offsets,
            )
        });
    }
}

pub(super) unsafe fn push_constants(cmd: usize, info: *const c_void) {
    if !plain(info, PUSH_CONSTANTS) {
        return;
    }
    let p = info.cast::<PushConstants>().read_unaligned();
    if p.layout != 0 && p.stages != 0 && p.size != 0 && (p.size | p.offset) & 3 == 0 {
        vkCmdPushConstants(cmd, p.layout, p.stages, p.offset, p.size, p.values);
    }
}

pub(super) unsafe fn push_set(cmd: usize, info: *const c_void) {
    if !plain(info, PUSH_SET) {
        return;
    }
    let p = info.cast::<PushSet>().read_unaligned();
    if p.layout != 0 {
        bind_points(p.stages, |point| {
            vkCmdPushDescriptorSet(cmd, point, p.layout, p.set, p.count, p.writes)
        });
    }
}

pub(super) unsafe fn push_template(cmd: usize, info: *const c_void) {
    if !plain(info, PUSH_TEMPLATE) {
        return;
    }
    let p = info.cast::<PushTemplate>().read_unaligned();
    if p.layout != 0 && p.template != 0 {
        vkCmdPushDescriptorSetWithTemplate(cmd, p.template, p.layout, p.set, p.data);
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::VK_ERROR_EXTENSION_NOT_PRESENT;
    use super::super::{
        allocated, bindings, forget_device, vkCmdBindDescriptorSets2, vkCmdBindIndexBuffer2,
        vkCmdPushConstants2, vkCmdPushDescriptorSet2, vkCmdPushDescriptorSetWithTemplate2,
        VkCommandBufferAllocateInfo,
    };
    use super::*;
    use std::ptr::{addr_of, null};

    type Words = [u64; 7];

    unsafe extern "C" fn sets(
        cmd: usize,
        point: u32,
        layout: u64,
        first: u32,
        count: u32,
        sets: *const u64,
        dynamic: u32,
        offsets: *const u32,
    ) {
        if point < 2 {
            (cmd as *mut Words).add(point as usize).write_unaligned([
                point as u64,
                layout,
                first as u64,
                count as u64,
                sets as u64,
                dynamic as u64,
                offsets as u64,
            ]);
        }
    }

    unsafe extern "C" fn index(cmd: usize, buffer: u64, offset: u64, kind: u32) {
        (cmd as *mut Words).write_unaligned([buffer, offset, kind as u64, 0, 0, 0, 0]);
    }

    unsafe extern "C" fn constants(
        cmd: usize,
        layout: u64,
        stages: u32,
        offset: u32,
        size: u32,
        values: *const c_void,
    ) {
        (cmd as *mut Words).write_unaligned([
            layout,
            stages as u64,
            offset as u64,
            size as u64,
            values as u64,
            0,
            0,
        ]);
    }

    unsafe extern "C" fn pushed(
        cmd: usize,
        point: u32,
        layout: u64,
        set: u32,
        count: u32,
        writes: *const c_void,
    ) {
        (cmd as *mut Words).write_unaligned([
            point as u64,
            layout,
            set as u64,
            count as u64,
            writes as u64,
            0,
            0,
        ]);
    }

    unsafe extern "C" fn template(cmd: usize, id: u64, layout: u64, set: u32, data: *const c_void) {
        (cmd as *mut Words).write_unaligned([id, layout, set as u64, data as u64, 0, 0, 0]);
    }

    #[test]
    fn old_device_uses_exact_bind_points_ranges_and_unchained_layouts() {
        let mut words = [[0u64; 7]; 2];
        let cmd = words.as_mut_ptr() as usize;
        let device = cmd + 1;
        let info = VkCommandBufferAllocateInfo {
            s_type: 40,
            p_next: null(),
            command_pool: 2,
            level: 0,
            command_buffer_count: 1,
        };
        unsafe { allocated(device, &info, &cmd) };
        let procs = bindings().read().unwrap().by_device[&device].clone();
        macro_rules! pair {
            ($new:ident, $old:ident, $recorder:ident) => {
                procs.$new.set(Err(VK_ERROR_EXTENSION_NOT_PRESENT)).unwrap();
                procs.$old.set(Ok($recorder as *const () as usize)).unwrap();
            };
        }
        pair!(vkCmdBindDescriptorSets2, vkCmdBindDescriptorSets, sets);
        pair!(vkCmdBindIndexBuffer2, vkCmdBindIndexBuffer, index);
        pair!(vkCmdPushConstants2, vkCmdPushConstants, constants);
        pair!(vkCmdPushDescriptorSet2, vkCmdPushDescriptorSet, pushed);
        pair!(
            vkCmdPushDescriptorSetWithTemplate2,
            vkCmdPushDescriptorSetWithTemplate,
            template
        );

        let layout = 0xdead_beef_9900_0001;
        let data = [7u32; 2];
        let values = data.as_ptr().cast();
        let descriptors = [11u64, 12];
        let header = |s_type| Header {
            s_type,
            next: null(),
        };
        unsafe {
            let mut b = BindSets {
                header: header(BIND_SETS),
                stages: 0x31,
                layout,
                first: 2,
                count: 2,
                sets: descriptors.as_ptr(),
                offset_count: 1,
                offsets: data.as_ptr(),
            };
            vkCmdBindDescriptorSets2(cmd, addr_of!(b).cast());
            for (point, entry) in words.iter().enumerate() {
                assert_eq!(
                    *entry,
                    [
                        point as u64,
                        layout,
                        2,
                        2,
                        descriptors.as_ptr() as u64,
                        1,
                        values as u64,
                    ]
                );
            }
            words.fill([0; 7]);
            b.stages = 0x101;
            vkCmdBindDescriptorSets2(cmd, addr_of!(b).cast());
            b.stages = 1;
            b.header.next = values;
            vkCmdBindDescriptorSets2(cmd, addr_of!(b).cast());
            vkCmdBindIndexBuffer2(cmd, layout, 8, 12, 1);
            assert_eq!(words, [[0; 7]; 2]);
            vkCmdBindIndexBuffer2(cmd, layout, 8, u64::MAX, 1);
            assert_eq!(words[0], [layout, 8, 1, 0, 0, 0, 0]);

            let mut storage = [0u8; 49];
            let pc = storage.as_mut_ptr().add(1).cast::<PushConstants>();
            pc.write_unaligned(PushConstants {
                header: header(PUSH_CONSTANTS),
                layout,
                stages: 0x21,
                offset: 12,
                size: 8,
                values,
            });
            vkCmdPushConstants2(cmd, pc.cast());
            assert_eq!(words[0], [layout, 0x21, 12, 8, values as u64, 0, 0]);

            let p = PushSet {
                header: header(PUSH_SET),
                stages: 0x20,
                layout,
                set: 3,
                count: 1,
                writes: values,
            };
            vkCmdPushDescriptorSet2(cmd, addr_of!(p).cast());
            assert_eq!(words[0], [1, layout, 3, 1, values as u64, 0, 0]);
            let t = PushTemplate {
                header: header(PUSH_TEMPLATE),
                template: 17,
                layout,
                set: 2,
                data: values,
            };
            vkCmdPushDescriptorSetWithTemplate2(cmd, addr_of!(t).cast());
            assert_eq!(words[0], [17, layout, 2, values as u64, 0, 0, 0]);
        }
        forget_device(device);
    }
}
