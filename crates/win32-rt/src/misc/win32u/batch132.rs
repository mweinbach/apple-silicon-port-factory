//! Guest-local DirectComposition batch-buffer visual resource parser and
//! cross-channel visual hierarchy syscalls (`win32u.dll`).
//!
//! # Implemented exports (3 `win32u.dll` syscalls)
//! - `NtDCompositionProcessChannelBatchBuffer(channel: u32, batch_buffer_size: u32, out_commands_processed: *mut u32, out_has_deleted_resources: *mut u8) -> NTSTATUS`
//! - `NtDCompositionAddCrossDeviceVisualChild(parent_channel: u32, parent_visual: u32, child_channel: u32, child_visual: u32, insert_above: BOOL, ref_channel: u32, ref_visual: u32) -> NTSTATUS`
//! - `NtDCompositionRemoveCrossDeviceVisualChild(parent_channel: u32, parent_visual: u32, child_channel: u32, child_visual: u32) -> NTSTATUS`
//!
//! # Primary ABI & semantics evidence (static read-only retail PE analysis)
//! - Retail x64 Windows 11 `10.0.26100.863` `win32kbase.sys`
//!   (`sha256:b5bdd12c6a07f6340029d267be6ef5ffca16c7f24e15cb50e557e96906d89227`,
//!   `ImageBase 0x1c0000000`):
//!   - `NtDCompositionProcessChannelBatchBuffer` (RVA `0x5f320..0x5f558`):
//!     resolves and locks `channel` (`0x5f34d..0x5f449`; zero/missing ->
//!     `STATUS_ACCESS_DENIED` `0xC0000022`), verifies `batch_buffer_size <=
//!     channel.section_size` (`0xac0(ch)`, overflow -> `STATUS_INVALID_PARAMETER`
//!     `0xC000000D`), invokes `ProcessCommandBufferIterator` (`0x5f560..0x61071`)
//!     over the channel's mapped section (`0xac8(ch)`), unlocks the channel, and
//!     copies out `(u32 commands_processed, u8 has_deleted_resources)` inside
//!     `__try/__except` (`0x5f4be..0x5f51c`: preserves an already-negative status
//!     if output copyout faults, or returns `STATUS_ACCESS_VIOLATION` `0xC0000005`
//!     if status was `STATUS_SUCCESS`).
//!   - `ProcessCommandBufferIterator` (`0x5f560`, jump table at RVA `0x286607`,
//!     24 entries `0x00..=0x17`; `> 0x17` -> `STATUS_INVALID_PARAMETER`, trailing
//!     1..3 bytes -> `STATUS_INVALID_PARAMETER` at `0x5f8fb..0x5f8fe`, increments
//!     `*out_commands_processed` at top of each loop iteration `0x5f5ca`):
//!     - `cmd 2` (`CreateResource`, `0x5f607`, 16 bytes `[cmd, handle, type, shared]`):
//!       rejects `type == 0 || type > 0xbe` (`STATUS_INVALID_PARAMETER`, `0x5f61c`),
//!       branches on `shared != 0` (`0x5f63c` -> `0x60879`), creates `CVisualMarshaler`
//!       for `MIL_RESOURCE_TYPE::TYPE_VISUAL = 0xb5` (`0x8fdcd` tag `'DCvi'`,
//!       `??0CVisualMarshaler` `0x92810` sets `+0x24 = 0xb5`) and private
//!       `CInteractionMarshaler` for `MIL_RESOURCE_TYPE::TYPE_INTERACTION = 0x57`
//!       (`0x904dc` tag `'DCio'`, `??0CInteractionMarshaler` `0x928c4` sets
//!       `+0x24 = 0x57`, `Initialize` `0x16aa40`), rejects `handle == 0`
//!       (`STATUS_INVALID_PARAMETER`, `0x5fc70 -> 0x6101b`) and already-occupied
//!       resource slots (`STATUS_ACCESS_DENIED`, `0x5fc9b -> 0x61025`).
//!     - `cmd 4` (`ReleaseResource`, `0x5fe64`, 8 bytes `[cmd, handle]`):
//!       rejects `handle == 0` or absent slot (`STATUS_ACCESS_DENIED`, `0x5fe8c -> 0x60fb1`),
//!       detaches cross-channel host/parent links (`0x5fec4..0x60601`) and child
//!       references (`0xaa860`, `0xa8e90`, `0xa8dd0`), removes the slot, and via
//!       `CApplicationChannel::ReleaseResource` (`0x64b48` / `0x1276f8`) enqueues
//!       any non-zero deletion-notification tag into `ch+0x210` while decrementing
//!       the reserved-slot count (`ch+0x240`).
//!     - `cmd 7` (`CapturePointer`, `0x60bc0 -> 0x18e400`, 24 bytes
//!       `[cmd, handle, capture_type, pointer_id, timestamp_lo, timestamp_hi]`):
//!       rejects `< 24` remaining bytes (`STATUS_INVALID_PARAMETER`, `0x60bc3 -> 0x60f8a`),
//!       checks pointer ownership via `CInputManager::OwnsPointerId` (`0x18e4f0`)
//!       before handle/type validation (`STATUS_ACCESS_DENIED`, `0x18e428..0x18e437`),
//!       rejects zero/absent/non-interaction handles (`vtable+0x98`, `0x18e43c..0x18e477`,
//!       `STATUS_INVALID_PARAMETER`), appends `pointer_id` for `capture_type == 0`
//!       (`CInteractionMarshaler::CapturePointer` `0x24886c`) or `(pointer_id, 0, timestamp)`
//!       for `capture_type == 1` (`CStructDynamicArray::Add` `0x1bb0d8`), and rejects
//!       other `capture_type` values (`STATUS_INVALID_PARAMETER`, `0x18e47d..0x18e4c8`).
//!     - `cmd 19` (`0x13`, `SetResourceDeletedNotificationTag`, `0x608a4 -> 0x127598`,
//!       16 bytes `[cmd, handle, tag_lo, tag_hi]`):
//!       rejects `< 16` remaining bytes (`STATUS_INVALID_PARAMETER`, `0x608ab -> 0x60f52`),
//!       `handle == 0` or absent slot (`STATUS_ACCESS_DENIED`, `0x1275b5..0x1275d4`),
//!       already-tagged resource (`[res+0x30] != 0` -> `STATUS_ACCESS_DENIED`,
//!       `0x1275f1..0x1275f6` checked before `tag == 0`), `tag == 0`
//!       (`STATUS_INVALID_PARAMETER`, `0x1275f8..0x127640`), reserves a slot in
//!       `ch+0x210` (`0x127650`, `STATUS_NO_MEMORY` when bounded capacity is full),
//!       and stores `tag` at `[res+0x30]` (`0x127614`).
//!     - `cmd 20` (`0x14`, `AddVisualChild`, `0x60038`, 20 bytes
//!       `[cmd, parent, child, insert_above, ref_visual]`):
//!       absent/zero `parent` -> `STATUS_ACCESS_DENIED` (`0x60fb1`), non-visual `parent`
//!       -> `STATUS_INVALID_PARAMETER` (`0x60fee`), zero/absent/non-visual `child` or
//!       `ref_visual` -> `STATUS_INVALID_PARAMETER`, delegates to
//!       `CVisualMarshaler::AddChild` (`0x126ac0`).
//!     - `cmd 23` (`0x17`, `RemoveVisualChild`, `0x601d4`, 12 bytes
//!       `[cmd, parent, child]`):
//!       absent/zero `parent` -> `STATUS_ACCESS_DENIED` (`0x60fff`), non-visual `parent`
//!       -> `STATUS_INVALID_PARAMETER` (`0x60254`), `child == 0` calls
//!       `RemoveAllChildren` (`0x6088e -> 0x64660`), non-zero `child` validates visual
//!       membership and calls `CVisualMarshaler::RemoveChild` (`0x11f9a0`).
//!   - `NtDCompositionAddCrossDeviceVisualChild` (RVA `0x93970..0x93998` ->
//!     `AddCrossChannelVisualChild` `0x933f0`, `CreateSystemVisualForCrossChannelVisualChild`
//!     `0x92f74`, `CompleteAddCrossChannelVisualChild` `0x935f0`, rollback `0x935ae -> 0xf42a4`):
//!     7 arguments `(parent_ch, parent_vis, child_ch, child_vis, insert_above, ref_ch, ref_vis)`.
//!     Resolves optional cross-channel `ref_visual` (`0x93530` -> `0x939a0`; if
//!     `ref_ch == 0 || ref_ch == parent_ch`, treats `ref_vis` as local to `parent_ch` at
//!     `0x93430`), creates a connection-scoped system visual host for cross-channel
//!     `child_visual` (`0x93436 -> 0x92f74`), enforces matching per-channel `CConnection`
//!     (`0x28(ch)` equality at `0x93586`, `0x9359a` -> `STATUS_INVALID_PARAMETER`),
//!     inserts via `CVisualMarshaler::AddChild` (`0x126ac0`), and rolls back the host
//!     visual on any failure (`0x935ae`).
//!   - `NtDCompositionRemoveCrossDeviceVisualChild` (RVA `0x93a70..0x93b7a` ->
//!     `RemoveCrossChannelVisualChild` `0x93a88`, `GetSystemVisualFromCrossChannelVisualChild`
//!     `0x939a0`, `CompleteRemoveCrossChannelVisualChild` `0x1a2d5c`):
//!     4 arguments `(parent_ch, parent_vis, child_ch, child_vis)`.
//!     Resolves cross-channel `child_visual`'s system visual ID (`0x93aaf -> 0x939a0`),
//!     enforces matching `CConnection` (`0x93b20` -> `STATUS_INVALID_PARAMETER`), and
//!     removes via `CVisualMarshaler::RemoveChild` (`0x11f9a0`).
//! - Retail x64 Windows 10 `10.0.17763.802` `win32kbase.sys`
//!   (`sha256:0c1e5e494af0606c14a58a74888d60b117bd2d30c9323cc86beab1b9d3a47146`):
//!   - Confirms identical syscall signatures (`0x9750`, `0x1ce0`, `0x1b90`) and
//!     struct layouts; note that Windows 10 `17763` used shifted private wire IDs
//!     (`CreateResource=1`, `ReleaseResource=3`, `AddVisualChild=17`,
//!     `RemoveVisualChild=20`, `TYPE_VISUAL=0x9d`). This implementation strictly
//!     targets the Windows 11 `10.0.26100.863` wire format without conflating
//!     colliding build-specific IDs.
//! - Retail x64 `dcomp.dll` `10.0.17763.592`
//!   (`sha256:0ae9af544fdc5ba624f3dbd8a9ca3ed72ac293cdeaae1ccd5c4b104231115b54`):
//!   - Call sites `0x16c7`, `0x1a2b6`, `0x23354`, `0x23586`, `0x23da5`, `0x23ffb`
//!     (`NtDCompositionProcessChannelBatchBuffer`), `0x460b3`
//!     (`NtDCompositionAddCrossDeviceVisualChild`), and `0xedb1`
//!     (`NtDCompositionRemoveCrossDeviceVisualChild`) confirm exact Win64 register
//!     and stack ABI.
//! - Retail x64 `win32u.dll` syscall stubs:
//!   - `26100`: `AddCrossDeviceVisualChild` ord 14 RVA `0x3510` syscall `0x1115`;
//!     `ProcessChannelBatchBuffer` ord 44 RVA `0x38b0` syscall `0x1132`;
//!     `RemoveCrossDeviceVisualChild` ord 48 RVA `0x3930` syscall `0x1136`.
//!   - `17763`: `AddCrossDeviceVisualChild` ord 10 RVA `0x13d0` syscall `0x101e`;
//!     `ProcessChannelBatchBuffer` ord 34 RVA `0x16d0` syscall `0x1036`;
//!     `RemoveCrossDeviceVisualChild` ord 38 RVA `0x1750` syscall `0x103a`.
//!
//! # Documented limits
//! - Process-local guest visual resource tables and cross-channel hierarchy only;
//!   there is no external `dwm.exe` compositor.
//! - `NtDCompositionProcessChannelBatchBuffer` implements the verified Windows 11
//!   `10.0.26100.863` visual lifecycle, deletion-tag, and child-hierarchy batch
//!   commands (`cmd 2` `CreateResource`, `cmd 3` open, `cmd 7` `CapturePointer`,
//!   `cmd 9` export, `cmd 15` legacy trigger timestamps, see `share286` for wire
//!   evidence, `cmd 4` `ReleaseResource`, `cmd 19` `SetResourceDeletedNotificationTag`,
//!   `cmd 20` `AddVisualChild`, `cmd 23` `RemoveVisualChild`).
//!   Other valid Win11 commands and unsupported resource types return `STATUS_NOT_SUPPORTED`.
//! - `out_has_deleted_resources` reflects whether the channel's bounded FIFO
//!   deletion-notification queue (`ch+0x210`, drained by
//!   `NtDCompositionGetDeletedResources`) is non-empty (`[ch+0x23c] != 0`, `0x5f49f`).
//! - Output copyout faults on an otherwise-succeeding batch roll back all batch
//!   mutations (visuals, hierarchy, deletion tags, reserved slots, and enqueued
//!   notifications) atomically so a faulting probe never leaves leaked state.

use super::{composition, share286::Binding};
use crate::kernel32::memory;
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED,
    STATUS_NO_MEMORY, STATUS_SUCCESS,
};
use crate::types::{BOOL, NTSTATUS};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{LazyLock, Mutex};

const MAX_TRACKED_CHANNELS: usize = 4096;
const MAX_VISUALS_PER_CHANNEL: usize = 4096;
const MAX_INTERACTIONS_PER_CHANNEL: usize = 4096;
const MAX_PENDING_CAPTURES_PER_INTERACTION: usize = 1024;
const MAX_CHILDREN_PER_VISUAL: usize = 4096;
const MAX_CROSS_LINKS: usize = 16_384;
const MAX_DELETED_NOTIFICATIONS_PER_CHANNEL: usize = 4096;

/// Windows 11 `10.0.26100.863` `ProcessCommandBufferIterator` jump table upper bound (`0x00..=0x17`).
const MAX_BATCH_CMD_ID: u32 = 0x17;
/// `CreateResource` (`0x5f607`, 16 bytes: `[cmd=2, handle, resource_type, shared]`).
const CMD_CREATE_RESOURCE: u32 = 2;
const CMD_OPEN_SHARED: u32 = 3;
/// `CapturePointer` (`0x60bc0 -> 0x18e400`, 24 bytes: `[cmd=7, handle, capture_type, pointer_id, timestamp_lo, timestamp_hi]`).
const CMD_CAPTURE_POINTER: u32 = 7;
const CMD_EXPORT_SHARED: u32 = 9;
const CMD_SET_BUFFER: u32 = 15;
/// `ReleaseResource` (`0x5fe64`, 8 bytes: `[cmd=4, handle]`).
const CMD_RELEASE_RESOURCE: u32 = 4;
/// `SetResourceDeletedNotificationTag` (`0x608a4 -> 0x127598`, 16 bytes: `[cmd=19, handle, tag_lo, tag_hi]`).
const CMD_SET_RESOURCE_DELETED_NOTIFICATION_TAG: u32 = 19;
/// `AddVisualChild` (`0x60038`, 20 bytes: `[cmd=20, parent, child, insert_above, ref_visual]`).
const CMD_ADD_VISUAL_CHILD: u32 = 20;
/// `RemoveVisualChild` (`0x601d4`, 12 bytes: `[cmd=23, parent, child]`).
const CMD_REMOVE_VISUAL_CHILD: u32 = 23;

/// Windows 11 `10.0.26100.863` `MIL_RESOURCE_TYPE` upper bound (`1..=0xbe`, `0x5f61c`).
const MAX_MIL_RESOURCE_TYPE: u32 = 0xbe;
/// Windows 11 `10.0.26100.863` `CInteractionMarshaler` type ID (`0x904dc`, `0x928c4`, `0x16aa40`).
const MIL_RESOURCE_TYPE_INTERACTION: u32 = 0x57;
/// Windows 11 `10.0.26100.863` `CVisualMarshaler` type ID (`0x92831`).
const MIL_RESOURCE_TYPE_VISUAL: u32 = 0xb5;

const CAPTURE_POINTER_TYPE_POINTER: u32 = 0;
const CAPTURE_POINTER_TYPE_MANIPULATION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChildRef {
    Local(u32),
    Cross(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParentLink {
    Local(u32),
    CrossHost(u32),
}

#[derive(Clone, Debug, Default)]
struct VisualNode {
    parent: Option<ParentLink>,
    children: Vec<ChildRef>,
    deleted_tag: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct WireResource {
    pub id: u32,
    generation: u64,
}

// CLinearObjectTableBase (26100 5f6cd, 5ff9e, 64c80). Appending does
// not advance the scan cursor. Releasing a slot never shrinks the table.
// Track the first 64 slots, including transient non-interaction objects.
#[derive(Clone, Default)]
pub(super) struct WireSlots {
    handles: Vec<u32>,
    cursor: usize,
    generation: u64,
}

impl WireSlots {
    fn insert(&mut self, handle: u32) -> Option<WireResource> {
        self.generation = self.generation.checked_add(1)?;
        let high = self.handles.len();
        let slot = (0..high).map(|i| (self.cursor + i) % high).find(|&i| self.handles[i] == 0);
        let slot = match slot {
            Some(i) => {
                self.cursor = (i + 1) % high;
                self.handles[i] = handle;
                i
            }
            None if high < 64 => {
                self.handles.push(handle);
                high
            }
            None => return None,
        };
        Some(WireResource { id: slot as u32 + 1, generation: self.generation })
    }

    fn release(&mut self, handle: u32) {
        if let Some(slot) = self.handles.iter_mut().find(|h| **h == handle) {
            *slot = 0;
        }
    }

    pub(super) fn release_all(&mut self) {
        self.handles.fill(0);
    }
}

#[derive(Clone, Debug, Default)]
struct InteractionNode {
    wire: Option<WireResource>,
    deleted_tag: Option<u64>,
    pending_pointers: Vec<u32>,
    pending_manipulations: Vec<(u32, u64)>,
    staged_pointers: Vec<u32>,
    staged_manipulations: Vec<(u32, u64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CrossChannelLink {
    connection_id: u64,
    parent_channel: u32,
    parent_visual: u32,
    child_channel: u32,
    child_visual: u32,
}

#[derive(Default)]
struct ChannelResources {
    visuals: HashMap<u32, VisualNode>,
    interactions: HashMap<u32, InteractionNode>,
    bindings: HashMap<u32, Binding>,
    shared_section_tags: HashMap<u32, u64>,
    deleted_tags: VecDeque<u64>,
    reserved_deleted_slots: usize,
}

impl ChannelResources {
    fn is_empty(&self) -> bool {
        self.visuals.is_empty()
            && self.interactions.is_empty()
            && self.bindings.is_empty()
            && self.shared_section_tags.is_empty()
            && self.deleted_tags.is_empty()
            && self.reserved_deleted_slots == 0
    }

    fn can_reserve_deleted_slot(&self) -> bool {
        self.deleted_tags
            .len()
            .saturating_add(self.reserved_deleted_slots)
            < MAX_DELETED_NOTIFICATIONS_PER_CHANNEL
    }
}

#[derive(Default)]
struct BatchState {
    next_system_visual_id: u32,
    channels: HashMap<u32, ChannelResources>,
    cross_links: HashMap<u32, CrossChannelLink>,
}

enum UndoOp {
    RemoveBinding(u32, u32),
    RestoreBinding(u32, u32, Binding),
    ResetTrigger(u32, u32),
    RemoveVisual {
        channel: u32,
        id: u32,
    },
    RestoreVisual {
        channel: u32,
        id: u32,
        node: VisualNode,
    },
    RemoveInteraction {
        channel: u32,
        id: u32,
    },
    RestoreInteraction {
        channel: u32,
        id: u32,
        node: InteractionNode,
    },
    SetParent {
        channel: u32,
        id: u32,
        prev_parent: Option<ParentLink>,
    },
    RemoveChildAt {
        channel: u32,
        parent: u32,
        index: usize,
    },
    InsertChildAt {
        channel: u32,
        parent: u32,
        index: usize,
        child_ref: ChildRef,
    },
    RestoreChildren {
        channel: u32,
        parent: u32,
        children: Vec<ChildRef>,
    },
    InsertCrossLink {
        sys_id: u32,
        link: CrossChannelLink,
    },
    ClearVisualTag {
        channel: u32,
        id: u32,
    },
    ClearInteractionTag {
        channel: u32,
        id: u32,
    },
    PopStagedPointer {
        channel: u32,
        id: u32,
    },
    PopStagedManipulation {
        channel: u32,
        id: u32,
    },
    ClearSharedSectionTag {
        channel: u32,
        id: u32,
    },
    RestoreSharedSectionTag {
        channel: u32,
        id: u32,
        tag: u64,
    },
    PopDeletedTag {
        channel: u32,
    },
}

impl BatchState {
    fn occupied(&self, channel: u32, id: u32) -> bool {
        self.channels.get(&channel).is_some_and(|c| {
            c.visuals.contains_key(&id)
                || c.interactions.contains_key(&id)
                || c.bindings.contains_key(&id)
        })
    }

    fn alloc_system_visual_id(&mut self) -> Option<u32> {
        for _ in 0..u32::MAX {
            self.next_system_visual_id = self.next_system_visual_id.wrapping_add(1);
            let candidate = self.next_system_visual_id;
            if candidate != 0 && !self.cross_links.contains_key(&candidate) {
                return Some(candidate);
            }
        }
        None
    }

    fn has_visual(&self, channel: u32, id: u32) -> bool {
        self.channels
            .get(&channel)
            .is_some_and(|ch| ch.visuals.contains_key(&id))
    }

    fn get_visual(&self, channel: u32, id: u32) -> Option<&VisualNode> {
        self.channels.get(&channel)?.visuals.get(&id)
    }

    fn get_visual_mut(&mut self, channel: u32, id: u32) -> Option<&mut VisualNode> {
        self.channels.get_mut(&channel)?.visuals.get_mut(&id)
    }

    fn has_interaction(&self, channel: u32, id: u32) -> bool {
        self.channels
            .get(&channel)
            .is_some_and(|ch| ch.interactions.contains_key(&id))
    }

    fn get_interaction(&self, channel: u32, id: u32) -> Option<&InteractionNode> {
        self.channels.get(&channel)?.interactions.get(&id)
    }

    fn get_interaction_mut(&mut self, channel: u32, id: u32) -> Option<&mut InteractionNode> {
        self.channels.get_mut(&channel)?.interactions.get_mut(&id)
    }

    /// Walks ancestor links (both same-channel and cross-channel) from `parent`
    /// to verify that attaching `child` under `parent` cannot create a cycle.
    fn would_create_cycle(&self, parent: (u32, u32), child: (u32, u32)) -> bool {
        let mut cur = parent;
        let max_hops = self
            .channels
            .values()
            .map(|c| c.visuals.len())
            .sum::<usize>()
            .saturating_add(1);
        for _ in 0..max_hops {
            if cur == child {
                return true;
            }
            let Some(node) = self.get_visual(cur.0, cur.1) else {
                return false;
            };
            match node.parent {
                None => return false,
                Some(ParentLink::Local(p)) => cur = (cur.0, p),
                Some(ParentLink::CrossHost(sys_id)) => {
                    let Some(link) = self.cross_links.get(&sys_id) else {
                        return false;
                    };
                    cur = (link.parent_channel, link.parent_visual);
                }
            }
        }
        true
    }

    fn compute_insert_index(
        children: &[ChildRef],
        insert_above: bool,
        ref_child: Option<ChildRef>,
    ) -> Result<usize, NTSTATUS> {
        match ref_child {
            None => Ok(if insert_above { 0 } else { children.len() }),
            Some(target) => {
                let pos = children
                    .iter()
                    .position(|&c| c == target)
                    .ok_or(STATUS_INVALID_PARAMETER)?;
                Ok(if insert_above { pos + 1 } else { pos })
            }
        }
    }

    fn add_local_child_with_undo(
        &mut self,
        channel: u32,
        parent: u32,
        child: u32,
        insert_above: bool,
        ref_visual: Option<u32>,
        undo: &mut Vec<UndoOp>,
    ) -> Result<(), NTSTATUS> {
        let Some(child_node) = self.get_visual(channel, child) else {
            return Err(STATUS_INVALID_PARAMETER);
        };
        if child_node.parent.is_some() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if self.would_create_cycle((channel, parent), (channel, child)) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let Some(parent_node) = self.get_visual(channel, parent) else {
            return Err(STATUS_ACCESS_DENIED);
        };
        if parent_node.children.len() >= MAX_CHILDREN_PER_VISUAL {
            return Err(STATUS_NO_MEMORY);
        }
        let ref_entry = ref_visual.map(ChildRef::Local);
        let idx = Self::compute_insert_index(&parent_node.children, insert_above, ref_entry)?;

        if let Some(pnode) = self.get_visual_mut(channel, parent) {
            pnode.children.insert(idx, ChildRef::Local(child));
            undo.push(UndoOp::RemoveChildAt {
                channel,
                parent,
                index: idx,
            });
        }
        if let Some(cnode) = self.get_visual_mut(channel, child) {
            cnode.parent = Some(ParentLink::Local(parent));
            undo.push(UndoOp::SetParent {
                channel,
                id: child,
                prev_parent: None,
            });
        }
        Ok(())
    }

    fn remove_local_child_with_undo(
        &mut self,
        channel: u32,
        parent: u32,
        child: u32,
        undo: &mut Vec<UndoOp>,
    ) -> Result<(), NTSTATUS> {
        let Some(child_node) = self.get_visual(channel, child) else {
            return Err(STATUS_INVALID_PARAMETER);
        };
        if child_node.parent != Some(ParentLink::Local(parent)) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let pos = {
            let Some(pnode) = self.get_visual_mut(channel, parent) else {
                return Err(STATUS_ACCESS_DENIED);
            };
            let Some(idx) = pnode
                .children
                .iter()
                .position(|&c| c == ChildRef::Local(child))
            else {
                return Err(STATUS_INVALID_PARAMETER);
            };
            pnode.children.remove(idx);
            idx
        };
        undo.push(UndoOp::InsertChildAt {
            channel,
            parent,
            index: pos,
            child_ref: ChildRef::Local(child),
        });
        if let Some(cnode) = self.get_visual_mut(channel, child) {
            cnode.parent = None;
            undo.push(UndoOp::SetParent {
                channel,
                id: child,
                prev_parent: Some(ParentLink::Local(parent)),
            });
        }
        Ok(())
    }

    fn remove_all_children_with_undo(
        &mut self,
        channel: u32,
        parent: u32,
        undo: &mut Vec<UndoOp>,
    ) {
        let old_children = {
            let Some(pnode) = self.get_visual_mut(channel, parent) else {
                return;
            };
            if pnode.children.is_empty() {
                return;
            }
            std::mem::take(&mut pnode.children)
        };
        undo.push(UndoOp::RestoreChildren {
            channel,
            parent,
            children: old_children.clone(),
        });
        for child_ref in old_children {
            match child_ref {
                ChildRef::Local(cid) => {
                    if let Some(cnode) = self.get_visual_mut(channel, cid) {
                        let prev = cnode.parent.take();
                        undo.push(UndoOp::SetParent {
                            channel,
                            id: cid,
                            prev_parent: prev,
                        });
                    }
                }
                ChildRef::Cross(sys_id) => {
                    if let Some(link) = self.cross_links.remove(&sys_id) {
                        undo.push(UndoOp::InsertCrossLink { sys_id, link });
                        if let Some(cnode) =
                            self.get_visual_mut(link.child_channel, link.child_visual)
                        {
                            let prev = cnode.parent.take();
                            undo.push(UndoOp::SetParent {
                                channel: link.child_channel,
                                id: link.child_visual,
                                prev_parent: prev,
                            });
                        }
                    }
                }
            }
        }
    }

    fn remove_visual_with_undo(&mut self, channel: u32, id: u32, undo: &mut Vec<UndoOp>) {
        let removed = {
            let Some(ch) = self.channels.get_mut(&channel) else {
                return;
            };
            let Some(node) = ch.visuals.remove(&id) else {
                return;
            };
            if let Some(tag) = node.deleted_tag {
                ch.deleted_tags.push_back(tag);
                ch.reserved_deleted_slots = ch.reserved_deleted_slots.saturating_sub(1);
            }
            node
        };
        let node = removed;
        let had_tag = node.deleted_tag.is_some();
        undo.push(UndoOp::RestoreVisual {
            channel,
            id,
            node: node.clone(),
        });
        if had_tag {
            undo.push(UndoOp::PopDeletedTag { channel });
        }

        // Detach from own parent (local or cross-channel host).
        match node.parent {
            None => {}
            Some(ParentLink::Local(p)) => {
                if let Some(pnode) = self.get_visual_mut(channel, p) {
                    if let Some(idx) = pnode
                        .children
                        .iter()
                        .position(|&c| c == ChildRef::Local(id))
                    {
                        pnode.children.remove(idx);
                        undo.push(UndoOp::InsertChildAt {
                            channel,
                            parent: p,
                            index: idx,
                            child_ref: ChildRef::Local(id),
                        });
                    }
                }
            }
            Some(ParentLink::CrossHost(sys_id)) => {
                if let Some(link) = self.cross_links.remove(&sys_id) {
                    undo.push(UndoOp::InsertCrossLink { sys_id, link });
                    if let Some(pnode) =
                        self.get_visual_mut(link.parent_channel, link.parent_visual)
                    {
                        if let Some(idx) = pnode
                            .children
                            .iter()
                            .position(|&c| c == ChildRef::Cross(sys_id))
                        {
                            pnode.children.remove(idx);
                            undo.push(UndoOp::InsertChildAt {
                                channel: link.parent_channel,
                                parent: link.parent_visual,
                                index: idx,
                                child_ref: ChildRef::Cross(sys_id),
                            });
                        }
                    }
                }
            }
        }

        // Detach all children owned by this visual.
        for child_ref in node.children {
            match child_ref {
                ChildRef::Local(cid) => {
                    if let Some(cnode) = self.get_visual_mut(channel, cid) {
                        let prev = cnode.parent.take();
                        undo.push(UndoOp::SetParent {
                            channel,
                            id: cid,
                            prev_parent: prev,
                        });
                    }
                }
                ChildRef::Cross(sys_id) => {
                    if let Some(link) = self.cross_links.remove(&sys_id) {
                        undo.push(UndoOp::InsertCrossLink { sys_id, link });
                        if let Some(cnode) =
                            self.get_visual_mut(link.child_channel, link.child_visual)
                        {
                            let prev = cnode.parent.take();
                            undo.push(UndoOp::SetParent {
                                channel: link.child_channel,
                                id: link.child_visual,
                                prev_parent: prev,
                            });
                        }
                    }
                }
            }
        }
    }

    fn remove_interaction_with_undo(&mut self, channel: u32, id: u32, undo: &mut Vec<UndoOp>) {
        let removed = {
            let Some(ch) = self.channels.get_mut(&channel) else {
                return;
            };
            let Some(node) = ch.interactions.remove(&id) else {
                return;
            };
            if let Some(tag) = node.deleted_tag {
                ch.deleted_tags.push_back(tag);
                ch.reserved_deleted_slots = ch.reserved_deleted_slots.saturating_sub(1);
            }
            node
        };
        let had_tag = removed.deleted_tag.is_some();
        undo.push(UndoOp::RestoreInteraction {
            channel,
            id,
            node: removed,
        });
        if had_tag {
            undo.push(UndoOp::PopDeletedTag { channel });
        }
    }

    fn capture_pointer_with_undo(
        &mut self,
        channel: u32,
        handle: u32,
        capture_type: u32,
        pointer_id: u32,
        timestamp: u64,
        owns: bool,
        undo: &mut Vec<UndoOp>,
    ) -> Result<(), NTSTATUS> {
        if !owns {
            return Err(STATUS_ACCESS_DENIED);
        }
        if handle == 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let Some(node) = self.get_interaction_mut(channel, handle) else {
            return Err(STATUS_INVALID_PARAMETER);
        };
        match capture_type {
            CAPTURE_POINTER_TYPE_POINTER => {
                if node
                    .pending_pointers
                    .len()
                    .saturating_add(node.staged_pointers.len())
                    >= MAX_PENDING_CAPTURES_PER_INTERACTION
                {
                    return Err(STATUS_NO_MEMORY);
                }
                node.staged_pointers.push(pointer_id);
                undo.push(UndoOp::PopStagedPointer {
                    channel,
                    id: handle,
                });
                Ok(())
            }
            CAPTURE_POINTER_TYPE_MANIPULATION => {
                if node
                    .pending_manipulations
                    .len()
                    .saturating_add(node.staged_manipulations.len())
                    >= MAX_PENDING_CAPTURES_PER_INTERACTION
                {
                    return Err(STATUS_NO_MEMORY);
                }
                node.staged_manipulations.push((pointer_id, timestamp));
                undo.push(UndoOp::PopStagedManipulation {
                    channel,
                    id: handle,
                });
                Ok(())
            }
            _ => Err(STATUS_INVALID_PARAMETER),
        }
    }

    fn commit_staged_captures(&mut self, channel: u32) {
        let Some(ch) = self.channels.get_mut(&channel) else {
            return;
        };
        for node in ch.interactions.values_mut() {
            if !node.staged_pointers.is_empty() {
                node.pending_pointers.append(&mut node.staged_pointers);
            }
            if !node.staged_manipulations.is_empty() {
                node.pending_manipulations
                    .append(&mut node.staged_manipulations);
            }
        }
    }

    fn take_captures(&mut self, channel: u32) -> Vec<(u32, Vec<u32>, Vec<(u32, u64)>)> {
        let Some(ch) = self.channels.get_mut(&channel) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (&id, node) in ch.interactions.iter_mut() {
            if !node.pending_pointers.is_empty() || !node.pending_manipulations.is_empty() {
                out.push((
                    id,
                    std::mem::take(&mut node.pending_pointers),
                    std::mem::take(&mut node.pending_manipulations),
                ));
            }
        }
        out.sort_unstable_by_key(|(id, _, _)| *id);
        out
    }

    fn rollback(&mut self, mut undo: Vec<UndoOp>) {
        let mut touched_channels: HashSet<u32> = HashSet::new();
        while let Some(op) = undo.pop() {
            match op {
                UndoOp::RemoveBinding(channel, id) => {
                    touched_channels.insert(channel);
                    if let Some(mut b) = self.channels.get_mut(&channel).and_then(|c| c.bindings.remove(&id)) {
                        b.release(true);
                    }
                }
                UndoOp::RestoreBinding(channel, id, mut b) => {
                    // The transaction lock excludes competing claims. Later
                    // opens in this batch have already been unwound.
                    b.claim().expect("released DComp lease must still be available");
                    self.channels.entry(channel).or_default().bindings.insert(id, b);
                }
                UndoOp::ResetTrigger(channel, id) => {
                    if let Some(b) = self.channels.get_mut(&channel).and_then(|c| c.bindings.get_mut(&id)) {
                        b.triggered = false;
                    }
                }
                UndoOp::RemoveVisual { channel, id } => {
                    touched_channels.insert(channel);
                    if let Some(ch) = self.channels.get_mut(&channel) {
                        ch.visuals.remove(&id);
                    }
                }
                UndoOp::RestoreVisual { channel, id, node } => {
                    touched_channels.insert(channel);
                    self.channels.entry(channel).or_default().visuals.insert(id, node);
                }
                UndoOp::RemoveInteraction { channel, id } => {
                    touched_channels.insert(channel);
                    if let Some(ch) = self.channels.get_mut(&channel) {
                        ch.interactions.remove(&id);
                    }
                }
                UndoOp::RestoreInteraction { channel, id, node } => {
                    touched_channels.insert(channel);
                    self.channels
                        .entry(channel)
                        .or_default()
                        .interactions
                        .insert(id, node);
                }
                UndoOp::SetParent {
                    channel,
                    id,
                    prev_parent,
                } => {
                    if let Some(v) = self.get_visual_mut(channel, id) {
                        v.parent = prev_parent;
                    }
                }
                UndoOp::RemoveChildAt {
                    channel,
                    parent,
                    index,
                } => {
                    if let Some(p) = self.get_visual_mut(channel, parent) {
                        if index < p.children.len() {
                            p.children.remove(index);
                        }
                    }
                }
                UndoOp::InsertChildAt {
                    channel,
                    parent,
                    index,
                    child_ref,
                } => {
                    if let Some(p) = self.get_visual_mut(channel, parent) {
                        let pos = index.min(p.children.len());
                        p.children.insert(pos, child_ref);
                    }
                }
                UndoOp::RestoreChildren {
                    channel,
                    parent,
                    children,
                } => {
                    if let Some(p) = self.get_visual_mut(channel, parent) {
                        p.children = children;
                    }
                }
                UndoOp::InsertCrossLink { sys_id, link } => {
                    self.cross_links.insert(sys_id, link);
                }
                UndoOp::ClearVisualTag { channel, id } => {
                    touched_channels.insert(channel);
                    if let Some(ch) = self.channels.get_mut(&channel) {
                        if let Some(v) = ch.visuals.get_mut(&id) {
                            v.deleted_tag = None;
                        }
                        ch.reserved_deleted_slots = ch.reserved_deleted_slots.saturating_sub(1);
                    }
                }
                UndoOp::ClearInteractionTag { channel, id } => {
                    touched_channels.insert(channel);
                    if let Some(ch) = self.channels.get_mut(&channel) {
                        if let Some(node) = ch.interactions.get_mut(&id) {
                            node.deleted_tag = None;
                        }
                        ch.reserved_deleted_slots = ch.reserved_deleted_slots.saturating_sub(1);
                    }
                }
                UndoOp::PopStagedPointer { channel, id } => {
                    touched_channels.insert(channel);
                    if let Some(node) = self.get_interaction_mut(channel, id) {
                        node.staged_pointers.pop();
                    }
                }
                UndoOp::PopStagedManipulation { channel, id } => {
                    touched_channels.insert(channel);
                    if let Some(node) = self.get_interaction_mut(channel, id) {
                        node.staged_manipulations.pop();
                    }
                }
                UndoOp::ClearSharedSectionTag { channel, id } => {
                    touched_channels.insert(channel);
                    if let Some(ch) = self.channels.get_mut(&channel) {
                        ch.shared_section_tags.remove(&id);
                        ch.reserved_deleted_slots = ch.reserved_deleted_slots.saturating_sub(1);
                    }
                }
                UndoOp::RestoreSharedSectionTag { channel, id, tag } => {
                    touched_channels.insert(channel);
                    self.channels
                        .entry(channel)
                        .or_default()
                        .shared_section_tags
                        .insert(id, tag);
                }
                UndoOp::PopDeletedTag { channel } => {
                    touched_channels.insert(channel);
                    if let Some(ch) = self.channels.get_mut(&channel) {
                        if ch.deleted_tags.pop_back().is_some() {
                            ch.reserved_deleted_slots = ch.reserved_deleted_slots.saturating_add(1);
                        }
                    }
                }
            }
        }
        for channel in touched_channels {
            if self
                .channels
                .get(&channel)
                .is_some_and(ChannelResources::is_empty)
            {
                self.channels.remove(&channel);
            }
        }
    }

    fn has_deleted_resources(&self, channel: u32) -> bool {
        self.channels
            .get(&channel)
            .is_some_and(|ch| !ch.deleted_tags.is_empty())
    }

    /// Releases all live visuals, interactions, and shared-section tags in
    /// ascending handle order (mirroring
    /// `win32kbase!CApplicationChannel::ReleaseAllResources` `0xab0a0`),
    /// enqueuing any non-zero deletion-notification tags onto the channel's
    /// FIFO queue while preserving existing queued notifications.
    fn release_all_resources(&mut self, channel: u32) -> bool {
        let (visuals, interactions, shared_tags) = {
            let Some(ch) = self.channels.get_mut(&channel) else {
                return false;
            };
            ch.bindings.clear();
            (
                std::mem::take(&mut ch.visuals),
                std::mem::take(&mut ch.interactions),
                std::mem::take(&mut ch.shared_section_tags),
            )
        };

        let mut ordered_ids: Vec<u32> = visuals
            .keys()
            .copied()
            .chain(interactions.keys().copied())
            .chain(shared_tags.keys().copied())
            .collect();
        ordered_ids.sort_unstable();
        ordered_ids.dedup();

        if let Some(ch) = self.channels.get_mut(&channel) {
            for id in ordered_ids {
                if let Some(node) = visuals.get(&id) {
                    if let Some(tag) = node.deleted_tag {
                        ch.deleted_tags.push_back(tag);
                        ch.reserved_deleted_slots = ch.reserved_deleted_slots.saturating_sub(1);
                    }
                } else if let Some(node) = interactions.get(&id) {
                    if let Some(tag) = node.deleted_tag {
                        ch.deleted_tags.push_back(tag);
                        ch.reserved_deleted_slots = ch.reserved_deleted_slots.saturating_sub(1);
                    }
                } else if let Some(&tag) = shared_tags.get(&id) {
                    ch.deleted_tags.push_back(tag);
                    ch.reserved_deleted_slots = ch.reserved_deleted_slots.saturating_sub(1);
                }
            }
        }

        for (_vid, node) in visuals {
            if let Some(ParentLink::CrossHost(sys_id)) = node.parent {
                if let Some(link) = self.cross_links.remove(&sys_id) {
                    if let Some(pnode) =
                        self.get_visual_mut(link.parent_channel, link.parent_visual)
                    {
                        pnode.children.retain(|&c| c != ChildRef::Cross(sys_id));
                    }
                }
            }
            for child_ref in node.children {
                if let ChildRef::Cross(sys_id) = child_ref {
                    if let Some(link) = self.cross_links.remove(&sys_id) {
                        if let Some(cnode) =
                            self.get_visual_mut(link.child_channel, link.child_visual)
                        {
                            if cnode.parent == Some(ParentLink::CrossHost(sys_id)) {
                                cnode.parent = None;
                            }
                        }
                    }
                }
            }
        }

        let has_deleted = self.has_deleted_resources(channel);
        if self
            .channels
            .get(&channel)
            .is_some_and(ChannelResources::is_empty)
        {
            self.channels.remove(&channel);
        }
        has_deleted
    }

    /// Detaches all visuals and cross-channel links belonging to `channel`.
    fn clear_channel(&mut self, channel: u32) {
        let Some(ch) = self.channels.remove(&channel) else {
            return;
        };

        for (_vid, node) in ch.visuals {
            if let Some(ParentLink::CrossHost(sys_id)) = node.parent {
                if let Some(link) = self.cross_links.remove(&sys_id) {
                    if let Some(pnode) =
                        self.get_visual_mut(link.parent_channel, link.parent_visual)
                    {
                        pnode.children.retain(|&c| c != ChildRef::Cross(sys_id));
                    }
                }
            }
            for child_ref in node.children {
                if let ChildRef::Cross(sys_id) = child_ref {
                    if let Some(link) = self.cross_links.remove(&sys_id) {
                        if let Some(cnode) =
                            self.get_visual_mut(link.child_channel, link.child_visual)
                        {
                            if cnode.parent == Some(ParentLink::CrossHost(sys_id)) {
                                cnode.parent = None;
                            }
                        }
                    }
                }
            }
        }
    }
}

static BATCH_STATE: LazyLock<Mutex<BatchState>> = LazyLock::new(Default::default);

/// Eagerly tears down all visual resources, cross-channel links, and pending
/// deletion notifications when a channel is destroyed in
/// `composition::NtDCompositionDestroyChannel`.
/// Must be called strictly outside `CHANNELS`.
pub(super) fn retire_channel(channel: u32) {
    if channel == 0 {
        return;
    }
    let mut state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.clear_channel(channel);
}

/// Releases all live visual resources and shared-section deletion tags in
/// `channel` while preserving the channel's deletion-notification queue for
/// `NtDCompositionReleaseAllResources` (`win32kbase!0xab0a0`).
/// Returns `true` if the channel has queued deletion notifications afterward.
/// Must be called strictly outside `CHANNELS`.
pub(super) fn release_all_channel_resources(channel: u32) -> bool {
    if channel == 0 {
        return false;
    }
    let mut state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.release_all_resources(channel)
}

/// Reports whether `channel` has any queued deletion-notification tags
/// (`CApplicationChannel+0x23c != 0`). Must be called strictly outside `CHANNELS`.
pub(super) fn has_deleted_resources(channel: u32) -> bool {
    if channel == 0 {
        return false;
    }
    let state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.has_deleted_resources(channel)
}

/// Dequeues up to `max_count` (`1..=8`) FIFO deletion-notification tags from
/// `channel`'s queue (`CApplicationChannel+0x210`) into `out_tags`, returning
/// the number of tags dequeued. Must be called strictly outside `CHANNELS`.
pub(super) fn dequeue_deleted_resources(
    channel: u32,
    max_count: usize,
    out_tags: &mut [u64; 8],
) -> usize {
    if channel == 0 || max_count == 0 {
        return 0;
    }
    let mut state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let count = {
        let Some(ch) = state.channels.get_mut(&channel) else {
            return 0;
        };
        let n = ch.deleted_tags.len().min(max_count).min(out_tags.len());
        for slot in out_tags.iter_mut().take(n) {
            if let Some(tag) = ch.deleted_tags.pop_front() {
                *slot = tag;
            }
        }
        n
    };
    if state
        .channels
        .get(&channel)
        .is_some_and(ChannelResources::is_empty)
    {
        state.channels.remove(&channel);
    }
    count
}

/// Restores `tags` to the front of `channel`'s FIFO deletion-notification queue
/// when guest copyout fails after dequeue, preserving FIFO order.
/// Must be called strictly outside `CHANNELS`.
pub(super) fn restore_deleted_resources_front(channel: u32, tags: &[u64]) {
    if channel == 0 || tags.is_empty() {
        return;
    }
    let mut state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let ch = state.channels.entry(channel).or_default();
    for &tag in tags.iter().rev() {
        ch.deleted_tags.push_front(tag);
    }
}

/// Reports whether `resource_id` is currently occupied by a live visual
/// resource in `channel` so `NtDCompositionCreateAndBindSharedSection` rejects
/// duplicate resource IDs in the shared per-channel table.
/// Must be called strictly outside `CHANNELS`.
pub(super) fn has_channel_resource(channel: u32, resource_id: u32) -> bool {
    if channel == 0 || resource_id == 0 {
        return false;
    }
    let state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.occupied(channel, resource_id)
}

pub(super) fn has_channel_visual(channel: u32, resource_id: u32) -> bool {
    BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner()).has_visual(channel, resource_id)
}

// RESOURCES serializes the snapshot with both rollback and successful drain.
// The local transport supports a single private interaction at a time.
pub(super) struct InteractionUpdate {
    pub wire: WireResource,
    pub pointers: Vec<u32>,
    pub manipulations: Vec<(u32, u64)>,
}

pub(super) fn interaction_update(channel: u32, eligible: bool) -> Result<Option<InteractionUpdate>, NTSTATUS> {
    let state = crate::thread::defer_lock(&BATCH_STATE);
    let ch = state.channels.get(&channel);
    if !eligible || ch.is_some_and(|ch| ch.interactions.len() > 1 || !ch.visuals.is_empty() || !ch.bindings.is_empty()) {
        return Err(STATUS_NOT_SUPPORTED);
    }
    let Some(node) = ch.and_then(|ch| ch.interactions.values().next()) else { return Ok(None) };
    Ok(Some(InteractionUpdate {
        wire: node.wire.ok_or(STATUS_NOT_SUPPORTED)?,
        pointers: node.pending_pointers.clone(),
        manipulations: node.pending_manipulations.clone(),
    }))
}

pub(super) fn has_pending_captures(channel: u32) -> bool {
    crate::thread::defer_lock(&BATCH_STATE).channels.get(&channel).is_some_and(|ch| {
        ch.interactions.values().any(|node| {
            !node.pending_pointers.is_empty() || !node.pending_manipulations.is_empty()
        })
    })
}

/// Drains pending pointer and manipulation captures for all live `0x57`
/// interaction resources on `channel`, returning `(resource_id, pointers, manipulations)`
/// tuples sorted by resource ID for consumption during channel commit.
/// Only acquires the leaf `BATCH_STATE` lock.
pub(super) fn take_captures(channel: u32) -> Vec<(u32, Vec<u32>, Vec<(u32, u64)>)> {
    if channel == 0 {
        return Vec::new();
    }
    let mut state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.take_captures(channel)
}

#[inline]
fn guest_writable(ptr: *mut u8, len: usize) -> bool {
    let addr = ptr as usize;
    addr != 0
        && addr.checked_add(len).is_some()
        && memory::guest_io_accessible(addr, len, true)
}

#[inline]
fn read_u32_le(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

#[inline]
fn read_u64_le(buf: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
        buf[offset + 4],
        buf[offset + 5],
        buf[offset + 6],
        buf[offset + 7],
    ])
}

/// Mirrors `NtDCompositionProcessChannelBatchBuffer`'s sequential `__try`
/// copyout (`0x5f4be..0x5f51c`) when an error status has already been produced:
/// writes `commands_processed` if writable, then writes `has_deleted` if
/// writable; any AV stops copyout without replacing the prior error status.
unsafe fn write_error_outputs(
    out_commands_processed: *mut u32,
    out_has_deleted_resources: *mut u8,
    commands_processed: u32,
    has_deleted: u8,
) {
    if !guest_writable(out_commands_processed.cast(), 4) {
        return;
    }
    if memory::write_guest_io_bytes(
        out_commands_processed.cast(),
        &commands_processed.to_le_bytes(),
    )
    .is_err()
    {
        return;
    }
    if !guest_writable(out_has_deleted_resources, 1) {
        return;
    }
    let _ = memory::write_guest_io_bytes(out_has_deleted_resources, &[has_deleted]);
}

/// Processes a guest-local DirectComposition batch command stream from
/// `channel`'s mapped RW batch section (`win32kbase!NtDCompositionProcessChannelBatchBuffer`).
///
/// Supports the verified Windows 11 `10.0.26100.863` visual & interaction commands:
/// - `cmd 2` (`CreateResource`, 16B: visual `0xb5`, private interaction `0x57`, or shared resources), `cmd 3` (open shared, 24B)
/// - `cmd 7` (`CapturePointer`, 24B): pointer (`0`) or manipulation (`1`) capture on a live `0x57` interaction
/// - `cmd 9` (export shared handle, 16B), `cmd 15` (trigger, 16B + payload)
/// - `cmd 4` (`ReleaseResource`, 8B): visual, interaction, or bound shared section release (enqueues deletion tag if set)
/// - `cmd 19` (`SetResourceDeletedNotificationTag`, 16B): attaches a non-zero `u64` deletion tag
/// - `cmd 20` (`AddVisualChild`, 20B): same-channel visual child insertion
/// - `cmd 23` (`RemoveVisualChild`, 12B): single child removal or `child == 0` remove-all
///
/// Unsupported valid Win11 commands and MIL resource types
/// return `STATUS_NOT_SUPPORTED`. Output copyout faults on a succeeding batch
/// roll back all batch mutations cleanly before returning `STATUS_ACCESS_VIOLATION`.
pub unsafe extern "win64" fn NtDCompositionProcessChannelBatchBuffer(
    channel: u32,
    batch_buffer_size: u32,
    out_commands_processed: *mut u32,
    out_has_deleted_resources: *mut u8,
) -> NTSTATUS {
    let _resources = composition::resource_transaction();
    if channel == 0 {
        write_error_outputs(out_commands_processed, out_has_deleted_resources, 0, 0);
        return STATUS_ACCESS_DENIED;
    }
    let Some(info) = composition::channel_batch_info(channel) else {
        write_error_outputs(out_commands_processed, out_has_deleted_resources, 0, 0);
        if super::dconn::is_dwm_channel(channel) {
            return STATUS_INVALID_PARAMETER;
        }
        return STATUS_ACCESS_DENIED;
    };

    let batch_len = batch_buffer_size as usize;
    if batch_len > info.section.size() {
        let has_deleted = u8::from(has_deleted_resources(channel));
        write_error_outputs(
            out_commands_processed,
            out_has_deleted_resources,
            0,
            has_deleted,
        );
        return STATUS_INVALID_PARAMETER;
    }

    if !out_has_deleted_resources.is_null()
        && (out_has_deleted_resources as usize).wrapping_sub(out_commands_processed as usize) < 4
    {
        return STATUS_INVALID_PARAMETER;
    }
    let outputs = crate::kernel32::guest::OutputBatch::capture([
        (out_commands_processed as usize, 4),
        (out_has_deleted_resources as usize, 1),
    ]);
    // Snapshot the original reservation before taking the graph lock.
    let mut snapshot = vec![0u8; batch_len];
    if info.section.read_prefix(&mut snapshot).is_none() {
        return STATUS_ACCESS_VIOLATION;
    }

    // Defer visible effects until both output probes and the reservation
    // generation check succeed. The receiver never sees rolled-back times or captures.
    let mut exports = Vec::new();
    let mut times = Vec::new();
    let mut has_staged_captures = false;
    let mut slots = info.wire_slots;
    let (status, commands_processed, has_deleted, undo, released_shared_sections) = {
        let mut state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let mut shared_sections: HashSet<u32> = info.shared_section_ids.into_iter().collect();
        let mut released_shared: Vec<u32> = Vec::new();
        let mut undo: Vec<UndoOp> = Vec::new();
        let mut offset = 0usize;
        let mut processed = 0u32;
        let mut status = STATUS_SUCCESS;

        while status == STATUS_SUCCESS && snapshot.len() - offset >= 4 {
            if processed >= 65_536 {
                status = STATUS_NO_MEMORY;
                break;
            }
            processed = processed.wrapping_add(1);
            let cmd_id = read_u32_le(&snapshot, offset);
            let rem = snapshot.len() - offset;

            match cmd_id {
                CMD_CREATE_RESOURCE | CMD_OPEN_SHARED => {
                    let open = cmd_id == CMD_OPEN_SHARED;
                    let len = if open { 24 } else { 16 };
                    if rem < len {
                        status = STATUS_INVALID_PARAMETER;
                        break;
                    }
                    let handle = read_u32_le(&snapshot, offset + 4);
                    let res_type = read_u32_le(&snapshot, offset + len - 8);
                    let flag = read_u32_le(&snapshot, offset + len - 4);
                    let source = read_u64_le(&snapshot, offset + 8);
                    offset += len;

                    if res_type == 0 || res_type > MAX_MIL_RESOURCE_TYPE {
                        status = STATUS_INVALID_PARAMETER;
                        break;
                    }
                    if !open
                        && flag == 0
                        && !matches!(
                            res_type,
                            MIL_RESOURCE_TYPE_VISUAL | MIL_RESOURCE_TYPE_INTERACTION
                        )
                    {
                        status = STATUS_NOT_SUPPORTED;
                        break;
                    }
                    if handle == 0 {
                        status = STATUS_INVALID_PARAMETER;
                        break;
                    }
                    if shared_sections.contains(&handle) || state.occupied(channel, handle) {
                        status = STATUS_ACCESS_DENIED;
                        break;
                    }
                    if !state.channels.contains_key(&channel)
                        && state.channels.len() >= MAX_TRACKED_CHANNELS
                    {
                        status = STATUS_NO_MEMORY;
                        break;
                    }
                    if state.channels.get(&channel).is_some_and(|c| {
                        ((open || flag != 0) && c.bindings.len() >= MAX_VISUALS_PER_CHANNEL)
                            || (res_type == MIL_RESOURCE_TYPE_VISUAL
                                && (!open || flag != 0)
                                && c.visuals.len() >= MAX_VISUALS_PER_CHANNEL)
                            || (res_type == MIL_RESOURCE_TYPE_INTERACTION
                                && !open
                                && flag == 0
                                && c.interactions.len() >= MAX_INTERACTIONS_PER_CHANNEL)
                    }) {
                        status = STATUS_NO_MEMORY;
                        break;
                    }
                    if open || flag != 0 {
                        let binding = if open {
                            Binding::open(source as usize as _, res_type, flag != 0)
                        } else {
                            Binding::create(res_type)
                        };
                        let binding = match binding {
                            Ok(b) => b,
                            Err(code) => { status = code; break; }
                        };
                        state.channels.entry(channel).or_default().bindings.insert(handle, binding);
                        undo.push(UndoOp::RemoveBinding(channel, handle));
                    }
                    let wire = slots.as_mut().and_then(|table| table.insert(handle));
                    if wire.is_none() {
                        slots = None;
                    }
                    if res_type == MIL_RESOURCE_TYPE_VISUAL && (!open || flag != 0) {
                        state.channels.entry(channel).or_default().visuals.insert(handle, VisualNode::default());
                        undo.push(UndoOp::RemoveVisual { channel, id: handle });
                    } else if res_type == MIL_RESOURCE_TYPE_INTERACTION && !open && flag == 0 {
                        state
                            .channels
                            .entry(channel)
                            .or_default()
                            .interactions
                            .insert(handle, InteractionNode { wire, ..Default::default() });
                        undo.push(UndoOp::RemoveInteraction { channel, id: handle });
                    }
                }
                CMD_CAPTURE_POINTER => {
                    if rem < 24 {
                        status = STATUS_INVALID_PARAMETER;
                        break;
                    }
                    let handle = read_u32_le(&snapshot, offset + 4);
                    let capture_type = read_u32_le(&snapshot, offset + 8);
                    let pointer_id = read_u32_le(&snapshot, offset + 12);
                    let timestamp = read_u64_le(&snapshot, offset + 16);
                    offset += 24;

                    // Keep BATCH_STATE a leaf lock: check pointer ownership outside it.
                    drop(state);
                    let owns = super::capture668::owns(channel, pointer_id);
                    state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
                    if let Err(err) = state.capture_pointer_with_undo(
                        channel,
                        handle,
                        capture_type,
                        pointer_id,
                        timestamp,
                        owns,
                        &mut undo,
                    ) {
                        status = err;
                        break;
                    }
                    has_staged_captures = true;
                }
                CMD_EXPORT_SHARED => {
                    if rem < 16 {
                        status = STATUS_INVALID_PARAMETER;
                        break;
                    }
                    let id = read_u32_le(&snapshot, offset + 4);
                    let Some(b) = state.channels.get(&channel).and_then(|c| c.bindings.get(&id)) else {
                        status = if state.occupied(channel, id) || shared_sections.contains(&id) {
                            STATUS_NOT_SUPPORTED
                        } else { STATUS_ACCESS_DENIED };
                        break;
                    };
                    let dest = info.section.base() + offset + 8;
                    let count = out_commands_processed as usize;
                    if (count < dest + 8 && count.saturating_add(4) > dest)
                        || (out_has_deleted_resources as usize).wrapping_sub(dest) < 8 {
                        status = STATUS_INVALID_PARAMETER;
                        break;
                    }
                    if exports.len() >= MAX_VISUALS_PER_CHANNEL {
                        status = STATUS_NO_MEMORY;
                        break;
                    }
                    match b.export_handle() {
                        Ok(h) => exports.push((offset + 8, h)),
                        Err(code) => { status = code; break; }
                    }
                    offset += 16;
                }
                CMD_SET_BUFFER => {
                    if rem < 16 {
                        status = STATUS_INVALID_PARAMETER;
                        break;
                    }
                    let id = read_u32_le(&snapshot, offset + 4);
                    let prop = read_u32_le(&snapshot, offset + 8);
                    let len = read_u32_le(&snapshot, offset + 12) as usize;
                    if len > rem - 16 {
                        status = STATUS_INVALID_PARAMETER;
                        break;
                    }
                    let Some(b) = state.channels.get_mut(&channel).and_then(|c| c.bindings.get_mut(&id)) else {
                        status = STATUS_NOT_SUPPORTED;
                        break;
                    };
                    if !b.writer || prop != 0 {
                        status = STATUS_INVALID_PARAMETER;
                        break;
                    }
                    let Some(trigger) = b.obj.trigger_state() else {
                        status = STATUS_NOT_SUPPORTED;
                        break;
                    };
                    if b.triggered {
                        status = STATUS_ACCESS_DENIED;
                        break;
                    }
                    let time = match len {
                        0 => None,
                        8 => Some(read_u64_le(&snapshot, offset + 16) as i64),
                        _ => { status = STATUS_INVALID_PARAMETER; break; }
                    };
                    b.triggered = true;
                    undo.push(UndoOp::ResetTrigger(channel, id));
                    times.push((trigger.clone(), time));
                    offset += 16 + len;
                }
                CMD_RELEASE_RESOURCE => {
                    if rem < 8 {
                        status = STATUS_INVALID_PARAMETER;
                        break;
                    }
                    let handle = read_u32_le(&snapshot, offset + 4);
                    offset += 8;

                    if handle == 0 {
                        status = STATUS_ACCESS_DENIED;
                        break;
                    }
                    let binding = state.channels.get_mut(&channel).and_then(|c| c.bindings.remove(&handle));
                    let was_bound = binding.is_some();
                    if let Some(mut b) = binding {
                        b.release(false);
                        undo.push(UndoOp::RestoreBinding(channel, handle, b));
                    }
                    if state.has_visual(channel, handle) {
                        state.remove_visual_with_undo(channel, handle, &mut undo);
                    } else if state.has_interaction(channel, handle) {
                        state.remove_interaction_with_undo(channel, handle, &mut undo);
                    } else if was_bound || shared_sections.remove(&handle) {
                        if !was_bound { released_shared.push(handle); }
                        if let Some(ch) = state.channels.get_mut(&channel) {
                            if let Some(tag) = ch.shared_section_tags.remove(&handle) {
                                ch.deleted_tags.push_back(tag);
                                ch.reserved_deleted_slots =
                                    ch.reserved_deleted_slots.saturating_sub(1);
                                undo.push(UndoOp::RestoreSharedSectionTag {
                                    channel,
                                    id: handle,
                                    tag,
                                });
                                undo.push(UndoOp::PopDeletedTag { channel });
                            }
                        }
                    } else {
                        status = STATUS_ACCESS_DENIED;
                        break;
                    }
                    if let Some(table) = &mut slots {
                        table.release(handle);
                    }
                }
                CMD_SET_RESOURCE_DELETED_NOTIFICATION_TAG => {
                    if rem < 16 {
                        status = STATUS_INVALID_PARAMETER;
                        break;
                    }
                    let handle = read_u32_le(&snapshot, offset + 4);
                    let tag = read_u64_le(&snapshot, offset + 8);
                    offset += 16;

                    if handle == 0 {
                        status = STATUS_ACCESS_DENIED;
                        break;
                    }
                    if state.has_visual(channel, handle) {
                        let already_tagged = state
                            .get_visual(channel, handle)
                            .is_some_and(|v| v.deleted_tag.is_some());
                        if already_tagged {
                            status = STATUS_ACCESS_DENIED;
                            break;
                        }
                        if tag == 0 {
                            status = STATUS_INVALID_PARAMETER;
                            break;
                        }
                        let Some(ch) = state.channels.get_mut(&channel) else {
                            status = STATUS_ACCESS_DENIED;
                            break;
                        };
                        if !ch.can_reserve_deleted_slot() {
                            status = STATUS_NO_MEMORY;
                            break;
                        }
                        ch.reserved_deleted_slots += 1;
                        if let Some(v) = ch.visuals.get_mut(&handle) {
                            v.deleted_tag = Some(tag);
                        }
                        undo.push(UndoOp::ClearVisualTag {
                            channel,
                            id: handle,
                        });
                    } else if state.has_interaction(channel, handle) {
                        let already_tagged = state
                            .get_interaction(channel, handle)
                            .is_some_and(|n| n.deleted_tag.is_some());
                        if already_tagged {
                            status = STATUS_ACCESS_DENIED;
                            break;
                        }
                        if tag == 0 {
                            status = STATUS_INVALID_PARAMETER;
                            break;
                        }
                        let Some(ch) = state.channels.get_mut(&channel) else {
                            status = STATUS_ACCESS_DENIED;
                            break;
                        };
                        if !ch.can_reserve_deleted_slot() {
                            status = STATUS_NO_MEMORY;
                            break;
                        }
                        ch.reserved_deleted_slots += 1;
                        if let Some(n) = ch.interactions.get_mut(&handle) {
                            n.deleted_tag = Some(tag);
                        }
                        undo.push(UndoOp::ClearInteractionTag {
                            channel,
                            id: handle,
                        });
                    } else if shared_sections.contains(&handle) || state.occupied(channel, handle) {
                        let already_tagged = state
                            .channels
                            .get(&channel)
                            .is_some_and(|ch| ch.shared_section_tags.contains_key(&handle));
                        if already_tagged {
                            status = STATUS_ACCESS_DENIED;
                            break;
                        }
                        if tag == 0 {
                            status = STATUS_INVALID_PARAMETER;
                            break;
                        }
                        if !state.channels.contains_key(&channel)
                            && state.channels.len() >= MAX_TRACKED_CHANNELS
                        {
                            status = STATUS_NO_MEMORY;
                            break;
                        }
                        let ch = state.channels.entry(channel).or_default();
                        if !ch.can_reserve_deleted_slot() {
                            status = STATUS_NO_MEMORY;
                            break;
                        }
                        ch.reserved_deleted_slots += 1;
                        ch.shared_section_tags.insert(handle, tag);
                        undo.push(UndoOp::ClearSharedSectionTag {
                            channel,
                            id: handle,
                        });
                    } else {
                        status = STATUS_ACCESS_DENIED;
                        break;
                    }
                }
                CMD_ADD_VISUAL_CHILD => {
                    if rem < 20 {
                        status = STATUS_INVALID_PARAMETER;
                        break;
                    }
                    let parent = read_u32_le(&snapshot, offset + 4);
                    let child = read_u32_le(&snapshot, offset + 8);
                    let insert_above = read_u32_le(&snapshot, offset + 12) != 0;
                    let ref_visual = read_u32_le(&snapshot, offset + 16);
                    offset += 20;

                    if parent == 0 {
                        status = STATUS_ACCESS_DENIED;
                        break;
                    }
                    if !state.has_visual(channel, parent) {
                        status = if shared_sections.contains(&parent)
                            || state.occupied(channel, parent)
                        {
                            STATUS_INVALID_PARAMETER
                        } else {
                            STATUS_ACCESS_DENIED
                        };
                        break;
                    }
                    if child == 0 || !state.has_visual(channel, child) {
                        status = STATUS_INVALID_PARAMETER;
                        break;
                    }
                    if ref_visual != 0 && !state.has_visual(channel, ref_visual) {
                        status = STATUS_INVALID_PARAMETER;
                        break;
                    }
                    if let Err(err) = state.add_local_child_with_undo(
                        channel,
                        parent,
                        child,
                        insert_above,
                        (ref_visual != 0).then_some(ref_visual),
                        &mut undo,
                    ) {
                        status = err;
                        break;
                    }
                }
                CMD_REMOVE_VISUAL_CHILD => {
                    if rem < 12 {
                        status = STATUS_INVALID_PARAMETER;
                        break;
                    }
                    let parent = read_u32_le(&snapshot, offset + 4);
                    let child = read_u32_le(&snapshot, offset + 8);
                    offset += 12;

                    if parent == 0 {
                        status = STATUS_ACCESS_DENIED;
                        break;
                    }
                    if !state.has_visual(channel, parent) {
                        status = if shared_sections.contains(&parent)
                            || state.occupied(channel, parent)
                        {
                            STATUS_INVALID_PARAMETER
                        } else {
                            STATUS_ACCESS_DENIED
                        };
                        break;
                    }
                    if child == 0 {
                        state.remove_all_children_with_undo(channel, parent, &mut undo);
                    } else if !state.has_visual(channel, child) {
                        status = STATUS_INVALID_PARAMETER;
                        break;
                    } else if let Err(err) =
                        state.remove_local_child_with_undo(channel, parent, child, &mut undo)
                    {
                        status = err;
                        break;
                    }
                }
                id if id <= MAX_BATCH_CMD_ID => {
                    status = STATUS_NOT_SUPPORTED;
                    break;
                }
                _ => {
                    status = STATUS_INVALID_PARAMETER;
                    break;
                }
            }
        }

        if status == STATUS_SUCCESS && offset < snapshot.len() {
            status = STATUS_INVALID_PARAMETER;
        }

        if outputs.is_none() {
            // Roll back mutations so faulting output pointers never leave
            // dangling or partially-created resources or tags in the channel table.
            state.rollback(undo);
            let has_deleted = u8::from(state.has_deleted_resources(channel));
            drop(state);
            for (_, h) in exports { crate::handles::close(h); }
            if status < 0 {
                write_error_outputs(
                    out_commands_processed,
                    out_has_deleted_resources,
                    processed,
                    has_deleted,
                );
                return status;
            }
            return STATUS_ACCESS_VIOLATION;
        }

        let has_deleted = u8::from(state.has_deleted_resources(channel));
        (status, processed, has_deleted, undo, released_shared)
    };

    let export_slots: Vec<_> = exports.iter()
        .map(|&(offset, handle)| (offset, (handle as usize).to_le_bytes()))
        .collect();
    if !outputs.is_some_and(|out| out.publish_with_slots(
        [&commands_processed.to_le_bytes(), &[has_deleted]], info.section, &export_slots,
    )) {
        BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner()).rollback(undo);
        for (_, h) in exports { crate::handles::close(h); }
        return STATUS_ACCESS_VIOLATION;
    }
    composition::set_wire_slots(channel, slots);
    if has_staged_captures {
        BATCH_STATE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .commit_staged_captures(channel);
    }
    for (trigger, time) in times {
        trigger.set_time(time);
    }

    for rid in released_shared_sections {
        composition::unbind_channel_shared_section(channel, rid);
    }
    status
}

/// Attaches `child_visual` (from `child_channel`) as a child of `parent_visual`
/// (in `parent_channel`), optionally positioned relative to `ref_visual` (from
/// `ref_channel`, or `parent_channel` when `ref_channel == 0 || ref_channel == parent_channel`).
///
/// Mirrors `win32kbase!NtDCompositionAddCrossDeviceVisualChild` (`0x93970` ->
/// `CApplicationChannel::AddCrossChannelVisualChild` `0x933f0`):
/// - Enforces live channels, matching per-channel `CConnection` bindings, live
///   1-based `CVisualMarshaler` handles (absent -> `STATUS_ACCESS_DENIED`,
///   non-visual such as `CSharedSectionMarshaler` -> `STATUS_INVALID_PARAMETER`),
///   single-parent and acyclic hierarchy invariants, and atomic rollback on any
///   failure.
pub unsafe extern "win64" fn NtDCompositionAddCrossDeviceVisualChild(
    parent_channel: u32,
    parent_visual: u32,
    child_channel: u32,
    child_visual: u32,
    insert_above: BOOL,
    ref_channel: u32,
    ref_visual: u32,
) -> NTSTATUS {
    let _resources = composition::resource_transaction();
    let cross_ref = ref_channel != 0 && ref_channel != parent_channel;
    let cross_child = child_channel != parent_channel;

    let mut expected_connection: Option<u64> = None;

    // Step 1: resolve optional cross-channel reference channel strictly outside BATCH_STATE.
    let ref_info = if cross_ref {
        let Some(info) = composition::channel_batch_info(ref_channel) else {
            return STATUS_ACCESS_DENIED;
        };
        expected_connection = Some(info.connection_id);
        Some(info)
    } else {
        None
    };

    // Validate cross-channel ref visual before resolving child_channel (retail 0x93530..0x93581).
    let ref_sys_id = if let Some(ref info) = ref_info {
        let state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
        if ref_visual == 0 {
            return STATUS_ACCESS_DENIED;
        }
        match state.get_visual(ref_channel, ref_visual) {
            Some(node) => match node.parent {
                Some(ParentLink::CrossHost(sys_id)) => Some(sys_id),
                _ => return STATUS_INVALID_PARAMETER,
            },
            None => {
                return if info.shared_section_ids.contains(&ref_visual)
                    || state.occupied(ref_channel, ref_visual)
                {
                    STATUS_INVALID_PARAMETER
                } else {
                    STATUS_ACCESS_DENIED
                };
            }
        }
    } else {
        None
    };

    // Step 2: resolve optional cross-channel child channel strictly outside BATCH_STATE.
    let child_info = if cross_child {
        if child_channel == 0 {
            return STATUS_ACCESS_DENIED;
        }
        let Some(info) = composition::channel_batch_info(child_channel) else {
            return STATUS_ACCESS_DENIED;
        };
        if let Some(conn) = expected_connection {
            if info.connection_id != conn {
                return STATUS_INVALID_PARAMETER;
            }
        } else {
            expected_connection = Some(info.connection_id);
        }
        Some(info)
    } else {
        None
    };

    // Validate cross-channel child visual before resolving parent_channel (retail 0x93436..0x9348a).
    if let Some(ref info) = child_info {
        let state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
        if child_visual == 0 {
            return STATUS_ACCESS_DENIED;
        }
        match state.get_visual(child_channel, child_visual) {
            Some(node) => {
                if node.parent.is_some() {
                    return STATUS_INVALID_PARAMETER;
                }
            }
            None => {
                return if info.shared_section_ids.contains(&child_visual)
                    || state.occupied(child_channel, child_visual)
                {
                    STATUS_INVALID_PARAMETER
                } else {
                    STATUS_ACCESS_DENIED
                };
            }
        }
    }

    // Step 3: resolve parent channel strictly outside BATCH_STATE.
    if parent_channel == 0 {
        return STATUS_ACCESS_DENIED;
    }
    let Some(parent_info) = composition::channel_batch_info(parent_channel) else {
        return STATUS_ACCESS_DENIED;
    };
    if let Some(conn) = expected_connection {
        if parent_info.connection_id != conn {
            return STATUS_INVALID_PARAMETER;
        }
    }
    let connection_id = parent_info.connection_id;
    let local_ref_visual = if cross_ref { 0 } else { ref_visual };

    // Perform full validation and graph mutation atomically under BATCH_STATE so
    // any Step-3 error (bad parent visual, bad ref visual, cycle, capacity) leaves
    // child_channel completely rolled back with zero orphaned host visuals.
    {
        let mut state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());

        // Re-verify cross-channel ref visual under the atomic lock.
        let resolved_ref = if cross_ref {
            let Some(expected_sys) = ref_sys_id else {
                return STATUS_INVALID_PARAMETER;
            };
            let Some(rnode) = state.get_visual(ref_channel, ref_visual) else {
                return STATUS_ACCESS_DENIED;
            };
            if rnode.parent != Some(ParentLink::CrossHost(expected_sys)) {
                return STATUS_INVALID_PARAMETER;
            }
            Some(ChildRef::Cross(expected_sys))
        } else if local_ref_visual != 0 {
            if !state.has_visual(parent_channel, local_ref_visual) {
                // Retail CompleteAddCrossChannelVisualChild 0x93818/0x93831:
                // missing or non-visual local ref returns STATUS_INVALID_PARAMETER
                // after parent_visual has been verified; check parent_visual first below!
                None
            } else {
                Some(ChildRef::Local(local_ref_visual))
            }
        } else {
            None
        };

        // 1. Validate parent_visual (retail 0x93616..0x9367c).
        if parent_visual == 0 {
            return STATUS_ACCESS_DENIED;
        }
        if !state.has_visual(parent_channel, parent_visual) {
            return if parent_info.shared_section_ids.contains(&parent_visual)
                || state.occupied(parent_channel, parent_visual)
            {
                STATUS_INVALID_PARAMETER
            } else {
                STATUS_ACCESS_DENIED
            };
        }

        // 2. Validate local/cross ref_visual (retail 0x937de..0x93847).
        if !cross_ref && local_ref_visual != 0 && resolved_ref.is_none() {
            return STATUS_INVALID_PARAMETER;
        }

        // 3. Validate child_visual (same-channel or cross-channel).
        if cross_child {
            let Some(cnode) = state.get_visual(child_channel, child_visual) else {
                return STATUS_ACCESS_DENIED;
            };
            if cnode.parent.is_some() {
                return STATUS_INVALID_PARAMETER;
            }
            if state.would_create_cycle(
                (parent_channel, parent_visual),
                (child_channel, child_visual),
            ) {
                return STATUS_INVALID_PARAMETER;
            }
            if state.cross_links.len() >= MAX_CROSS_LINKS {
                return STATUS_NO_MEMORY;
            }
            let pnode = state
                .get_visual(parent_channel, parent_visual)
                .ok_or(STATUS_ACCESS_DENIED);
            let pnode = match pnode {
                Ok(n) => n,
                Err(e) => return e,
            };
            if pnode.children.len() >= MAX_CHILDREN_PER_VISUAL {
                return STATUS_NO_MEMORY;
            }
            let idx = match BatchState::compute_insert_index(
                &pnode.children,
                insert_above != 0,
                resolved_ref,
            ) {
                Ok(i) => i,
                Err(e) => return e,
            };
            let Some(sys_id) = state.alloc_system_visual_id() else {
                return STATUS_NO_MEMORY;
            };
            state.cross_links.insert(
                sys_id,
                CrossChannelLink {
                    connection_id,
                    parent_channel,
                    parent_visual,
                    child_channel,
                    child_visual,
                },
            );
            if let Some(pnode_mut) = state.get_visual_mut(parent_channel, parent_visual) {
                pnode_mut.children.insert(idx, ChildRef::Cross(sys_id));
            }
            if let Some(cnode_mut) = state.get_visual_mut(child_channel, child_visual) {
                cnode_mut.parent = Some(ParentLink::CrossHost(sys_id));
            }
        } else {
            // Same-channel child (retail 0x93683..0x937d1): missing or non-visual
            // child returns STATUS_INVALID_PARAMETER.
            if child_visual == 0 || !state.has_visual(parent_channel, child_visual) {
                return STATUS_INVALID_PARAMETER;
            }
            let Some(cnode) = state.get_visual(parent_channel, child_visual) else {
                return STATUS_INVALID_PARAMETER;
            };
            if cnode.parent.is_some() {
                return STATUS_INVALID_PARAMETER;
            }
            if state.would_create_cycle(
                (parent_channel, parent_visual),
                (parent_channel, child_visual),
            ) {
                return STATUS_INVALID_PARAMETER;
            }
            let Some(pnode) = state.get_visual(parent_channel, parent_visual) else {
                return STATUS_ACCESS_DENIED;
            };
            if pnode.children.len() >= MAX_CHILDREN_PER_VISUAL {
                return STATUS_NO_MEMORY;
            }
            let idx = match BatchState::compute_insert_index(
                &pnode.children,
                insert_above != 0,
                resolved_ref,
            ) {
                Ok(i) => i,
                Err(e) => return e,
            };
            if let Some(pnode_mut) = state.get_visual_mut(parent_channel, parent_visual) {
                pnode_mut
                    .children
                    .insert(idx, ChildRef::Local(child_visual));
            }
            if let Some(cnode_mut) = state.get_visual_mut(parent_channel, child_visual) {
                cnode_mut.parent = Some(ParentLink::Local(parent_visual));
            }
        }
    }

    STATUS_SUCCESS
}

/// Removes `child_visual` (from `child_channel`) from `parent_visual`'s child
/// list (in `parent_channel`) and tears down its cross-channel host binding if
/// cross-channel (`win32kbase!NtDCompositionRemoveCrossDeviceVisualChild`,
/// `0x93a70` -> `CApplicationChannel::RemoveCrossChannelVisualChild` `0x93a88`).
pub unsafe extern "win64" fn NtDCompositionRemoveCrossDeviceVisualChild(
    parent_channel: u32,
    parent_visual: u32,
    child_channel: u32,
    child_visual: u32,
) -> NTSTATUS {
    let _resources = composition::resource_transaction();
    let cross_child = child_channel != parent_channel;
    let mut expected_connection: Option<u64> = None;

    // Step 1: resolve optional cross-channel child channel strictly outside BATCH_STATE.
    let child_info = if cross_child {
        if child_channel == 0 {
            return STATUS_ACCESS_DENIED;
        }
        let Some(info) = composition::channel_batch_info(child_channel) else {
            return STATUS_ACCESS_DENIED;
        };
        expected_connection = Some(info.connection_id);
        Some(info)
    } else {
        None
    };

    let child_sys_id = if let Some(ref info) = child_info {
        let state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
        if child_visual == 0 {
            return STATUS_ACCESS_DENIED;
        }
        match state.get_visual(child_channel, child_visual) {
            Some(node) => match node.parent {
                Some(ParentLink::CrossHost(sys_id)) => Some(sys_id),
                _ => return STATUS_INVALID_PARAMETER,
            },
            None => {
                return if info.shared_section_ids.contains(&child_visual)
                    || state.occupied(child_channel, child_visual)
                {
                    STATUS_INVALID_PARAMETER
                } else {
                    STATUS_ACCESS_DENIED
                };
            }
        }
    } else {
        None
    };

    // Step 2: resolve parent channel strictly outside BATCH_STATE.
    if parent_channel == 0 {
        return STATUS_ACCESS_DENIED;
    }
    let Some(parent_info) = composition::channel_batch_info(parent_channel) else {
        return STATUS_ACCESS_DENIED;
    };
    if let Some(conn) = expected_connection {
        if parent_info.connection_id != conn {
            return STATUS_INVALID_PARAMETER;
        }
    }

    let mut state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());

    // Validate parent_visual (retail 0x1a2d7c..0x1a2e52).
    if parent_visual == 0 {
        return STATUS_ACCESS_DENIED;
    }
    if !state.has_visual(parent_channel, parent_visual) {
        return if parent_info.shared_section_ids.contains(&parent_visual)
            || state.occupied(parent_channel, parent_visual)
        {
            STATUS_INVALID_PARAMETER
        } else {
            STATUS_ACCESS_DENIED
        };
    }

    if cross_child {
        let Some(sys_id) = child_sys_id else {
            return STATUS_INVALID_PARAMETER;
        };
        // Verify child still holds this exact cross-channel host link and is
        // currently mounted directly under (parent_channel, parent_visual).
        let Some(link) = state.cross_links.get(&sys_id).copied() else {
            return STATUS_INVALID_PARAMETER;
        };
        if link.connection_id != parent_info.connection_id
            || link.parent_channel != parent_channel
            || link.parent_visual != parent_visual
            || link.child_channel != child_channel
            || link.child_visual != child_visual
        {
            return STATUS_INVALID_PARAMETER;
        }
        let Some(pnode) = state.get_visual_mut(parent_channel, parent_visual) else {
            return STATUS_ACCESS_DENIED;
        };
        let Some(pos) = pnode
            .children
            .iter()
            .position(|&c| c == ChildRef::Cross(sys_id))
        else {
            return STATUS_INVALID_PARAMETER;
        };
        pnode.children.remove(pos);
        state.cross_links.remove(&sys_id);
        if let Some(cnode) = state.get_visual_mut(child_channel, child_visual) {
            if cnode.parent == Some(ParentLink::CrossHost(sys_id)) {
                cnode.parent = None;
            }
        }
        STATUS_SUCCESS
    } else {
        if child_visual == 0 {
            return STATUS_INVALID_PARAMETER;
        }
        let Some(cnode) = state.get_visual(parent_channel, child_visual) else {
            return STATUS_INVALID_PARAMETER;
        };
        if cnode.parent != Some(ParentLink::Local(parent_visual)) {
            return STATUS_INVALID_PARAMETER;
        }
        let Some(pnode) = state.get_visual_mut(parent_channel, parent_visual) else {
            return STATUS_ACCESS_DENIED;
        };
        let Some(pos) = pnode
            .children
            .iter()
            .position(|&c| c == ChildRef::Local(child_visual))
        else {
            return STATUS_INVALID_PARAMETER;
        };
        pnode.children.remove(pos);
        if let Some(cnode_mut) = state.get_visual_mut(parent_channel, child_visual) {
            cnode_mut.parent = None;
        }
        STATUS_SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::kernel32::threads::CloseHandle;
    use crate::misc::win32u::{dcomp52, dconn};
    use crate::teb;
    use crate::types::{FALSE, HANDLE, TRUE};
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use std::sync::{Arc, Barrier};

    const PAGE_STRIDE: usize = 0x4000;
    static TEST_SERIAL: LazyLock<Mutex<()>> = LazyLock::new(Default::default);

    struct ChannelFixture {
        handle: HANDLE,
        id: u32,
        base: *mut u8,
        size: usize,
    }

    impl ChannelFixture {
        unsafe fn new(requested_size: usize) -> Self {
            let mut ch: HANDLE = null_mut();
            let mut sz: usize = requested_size;
            let mut map: *mut c_void = null_mut();
            assert_eq!(
                composition::NtDCompositionCreateChannel(&mut ch, &mut sz, &mut map),
                STATUS_SUCCESS
            );
            assert!(!ch.is_null() && !map.is_null() && sz >= requested_size);
            Self {
                handle: ch,
                id: ch as usize as u32,
                base: map.cast(),
                size: sz,
            }
        }

        unsafe fn write_words(&self, words: &[u32]) -> u32 {
            let byte_len = words.len() * 4;
            assert!(byte_len <= self.size);
            let dst = std::slice::from_raw_parts_mut(self.base, byte_len);
            for (i, &w) in words.iter().enumerate() {
                dst[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
            }
            byte_len as u32
        }

        unsafe fn create_visuals(&self, handles: &[u32]) {
            let mut words = Vec::with_capacity(handles.len() * 4);
            for &h in handles {
                words.extend_from_slice(&[CMD_CREATE_RESOURCE, h, MIL_RESOURCE_TYPE_VISUAL, 0]);
            }
            let len = self.write_words(&words);
            let mut processed = 0u32;
            let mut deleted = 0xffu8;
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(self.id, len, &mut processed, &mut deleted),
                STATUS_SUCCESS
            );
            assert_eq!(processed, handles.len() as u32);
            assert_eq!(deleted, 0);
        }

        unsafe fn destroy(mut self) {
            if !self.handle.is_null() {
                assert_eq!(
                    composition::NtDCompositionDestroyChannel(self.handle),
                    STATUS_SUCCESS
                );
                self.handle = null_mut();
            }
        }
    }

    impl Drop for ChannelFixture {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    let _ = composition::NtDCompositionDestroyChannel(self.handle);
                }
                self.handle = null_mut();
            }
        }
    }

    struct ConnectionFixture {
        handle: HANDLE,
    }

    impl ConnectionFixture {
        unsafe fn new() -> Self {
            let mut conn: HANDLE = null_mut();
            assert_eq!(
                dconn::NtDCompositionCreateConnection(FALSE, null_mut(), &mut conn),
                STATUS_SUCCESS
            );
            assert!(!conn.is_null());
            Self { handle: conn }
        }

        unsafe fn destroy(mut self) {
            if !self.handle.is_null() {
                assert_eq!(
                    dconn::NtDCompositionDestroyConnection(self.handle),
                    STATUS_SUCCESS
                );
                self.handle = null_mut();
            }
        }
    }

    impl Drop for ConnectionFixture {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    let _ = dconn::NtDCompositionDestroyConnection(self.handle);
                }
                self.handle = null_mut();
            }
        }
    }

    fn visual_children_snapshot(channel: u32, visual: u32) -> Option<Vec<(u32, u32)>> {
        let state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let node = state.get_visual(channel, visual)?;
        let mut out = Vec::with_capacity(node.children.len());
        for &c in &node.children {
            match c {
                ChildRef::Local(cid) => out.push((channel, cid)),
                ChildRef::Cross(sys_id) => {
                    let link = state.cross_links.get(&sys_id)?;
                    out.push((link.child_channel, link.child_visual));
                }
            }
        }
        Some(out)
    }

    fn cross_link_count() -> usize {
        BATCH_STATE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cross_links
            .len()
    }

    #[test]
    fn remapped_batch_section_is_neither_parsed_nor_freed() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let ch = ChannelFixture::new(PAGE_STRIDE);
            let base = ch.base.cast();
            assert_eq!(VirtualFree(base, 0, MEM_RELEASE), TRUE);
            assert_eq!(
                VirtualAlloc(base, ch.size, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE),
                base
            );
            let len = ch.write_words(&[CMD_CREATE_RESOURCE, 42, MIL_RESOURCE_TYPE_VISUAL, 0]);
            let mut count = 0;
            let mut deleted = 0;
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut count, &mut deleted),
                STATUS_ACCESS_VIOLATION
            );
            assert!(!has_channel_resource(ch.id, 42));
            ch.destroy();
            assert_eq!(VirtualFree(base, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn batch_buffer_validation_guard_pages_rollback_and_commands() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let ch = ChannelFixture::new(PAGE_STRIDE);
            teb::set_last_error(0x1320_0001);

            let mut cnt_guard = [0xaau8; 6];
            let mut del_guard = [0xbbu8; 3];
            let odd_cnt = cnt_guard.as_mut_ptr().add(1).cast::<u32>();
            let odd_del = del_guard.as_mut_ptr().add(1);
            odd_cnt.write_unaligned(0xdead_beef);
            odd_del.write_unaligned(0x55);

            // Invalid / zero / unknown channel returns STATUS_ACCESS_DENIED
            // (preserving status even when output pointers are NULL/unwritable).
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(0, 0, null_mut(), null_mut()),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id ^ 0x7fff, 0, null_mut(), null_mut()),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(0, 0, odd_cnt, odd_del),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(odd_cnt.read_unaligned(), 0);
            assert_eq!(odd_del.read_unaligned(), 0);
            assert_eq!((cnt_guard[0], cnt_guard[5]), (0xaa, 0xaa));
            assert_eq!((del_guard[0], del_guard[2]), (0xbb, 0xbb));

            // Oversized batch_buffer_size > channel.section_size -> STATUS_INVALID_PARAMETER.
            odd_cnt.write_unaligned(0x7777);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(
                    ch.id,
                    (ch.size + 4) as u32,
                    odd_cnt,
                    odd_del
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(odd_cnt.read_unaligned(), 0);

            // Guard-page straddle, PAGE_NOACCESS, PAGE_READONLY, wraparound, and
            // NULL outputs return STATUS_ACCESS_VIOLATION AND roll back visual creation.
            let pair = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!pair.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(
                    pair.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                0
            );
            let ro = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!ro.is_null());
            assert_ne!(
                VirtualProtect(ro.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                0
            );

            teb::set_last_error(0x1320_0001);

            let create_v1 = ch.write_words(&[CMD_CREATE_RESOURCE, 1, MIL_RESOURCE_TYPE_VISUAL, 0]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, create_v1, null_mut(), odd_del),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, create_v1, odd_cnt, null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(
                    ch.id,
                    create_v1,
                    pair.add(PAGE_STRIDE - 2).cast(),
                    odd_del
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(
                    ch.id,
                    create_v1,
                    odd_cnt,
                    pair.add(PAGE_STRIDE)
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, create_v1, ro.cast(), odd_del),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(
                    ch.id,
                    create_v1,
                    (usize::MAX - 1) as *mut u32,
                    odd_del
                ),
                STATUS_ACCESS_VIOLATION
            );
            // Rollback verified: handle 1 was NOT leaked into the channel table.
            assert!(!has_channel_resource(ch.id, 1));

            // Protecting mapped batch section to PAGE_NOACCESS fails cleanly with AV.
            assert_ne!(
                VirtualProtect(ch.base.cast(), ch.size, PAGE_NOACCESS, &mut old_prot),
                0
            );
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, create_v1, odd_cnt, odd_del),
                STATUS_ACCESS_VIOLATION
            );
            assert_ne!(
                VirtualProtect(ch.base.cast(), ch.size, PAGE_READWRITE, &mut old_prot),
                0
            );
            teb::set_last_error(0x1320_0001);

            // Empty batch succeeds on odd-aligned outputs.
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, 0, odd_cnt, odd_del),
                STATUS_SUCCESS
            );
            assert_eq!(odd_cnt.read_unaligned(), 0);
            assert_eq!(odd_del.read_unaligned(), 0);

            // Exact end-of-page writable outputs right before PAGE_NOACCESS succeed.
            let edge_cnt = pair.add(PAGE_STRIDE - 4).cast::<u32>();
            let edge_del = pair.add(PAGE_STRIDE - 5);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, create_v1, edge_cnt, edge_del),
                STATUS_SUCCESS
            );
            assert_eq!(edge_cnt.read_unaligned(), 1);
            assert_eq!(edge_del.read_unaligned(), 0);
            assert!(has_channel_resource(ch.id, 1));

            // Negative command parsing: unsupported valid cmds, out-of-range cmd,
            // non-visual type, shared != 0, invalid type, truncated/trailing bytes,
            // handle == 0, duplicate handle.
            let mut cnt = 0u32;
            let mut del = 1u8;

            let len = ch.write_words(&[0, 0, 0, 0, 0, 0]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(cnt, 1);

            let len = ch.write_words(&[MAX_BATCH_CMD_ID + 1, 0]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(cnt, 1);

            let len = ch.write_words(&[CMD_CREATE_RESOURCE, 2, 0, 0]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_INVALID_PARAMETER
            );
            let len = ch.write_words(&[CMD_CREATE_RESOURCE, 2, MAX_MIL_RESOURCE_TYPE + 1, 0]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_INVALID_PARAMETER
            );
            let len = ch.write_words(&[CMD_CREATE_RESOURCE, 2, 1, 0]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_NOT_SUPPORTED
            );
            let len = ch.write_words(&[CMD_CREATE_RESOURCE, 2, 1, 1]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_NOT_SUPPORTED
            );
            let len = ch.write_words(&[CMD_CREATE_RESOURCE, 0, MIL_RESOURCE_TYPE_VISUAL, 0]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_INVALID_PARAMETER
            );
            // Truncated CreateResource (12 bytes < 16 bytes) and trailing 2 bytes.
            let len = ch.write_words(&[CMD_CREATE_RESOURCE, 2, MIL_RESOURCE_TYPE_VISUAL]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, 2, &mut cnt, &mut del),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(cnt, 0);

            // Partial batch: cmd 1 creates visual 2, cmd 2 duplicates visual 1 -> ACCESS_DENIED, count == 2.
            let len = ch.write_words(&[
                CMD_CREATE_RESOURCE,
                2,
                MIL_RESOURCE_TYPE_VISUAL,
                0,
                CMD_CREATE_RESOURCE,
                1,
                MIL_RESOURCE_TYPE_VISUAL,
                0,
            ]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(cnt, 2);
            assert!(has_channel_resource(ch.id, 2));

            // Multi-command positive: create 3, add 2 & 3 under 1, remove 2, release 2, recreate 2.
            let len = ch.write_words(&[
                CMD_CREATE_RESOURCE,
                3,
                MIL_RESOURCE_TYPE_VISUAL,
                0,
                CMD_ADD_VISUAL_CHILD,
                1,
                2,
                1,
                0,
                CMD_ADD_VISUAL_CHILD,
                1,
                3,
                0,
                2,
                CMD_REMOVE_VISUAL_CHILD,
                1,
                2,
                CMD_RELEASE_RESOURCE,
                2,
                CMD_CREATE_RESOURCE,
                2,
                MIL_RESOURCE_TYPE_VISUAL,
                0,
            ]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_SUCCESS
            );
            assert_eq!(cnt, 6);
            assert_eq!(visual_children_snapshot(ch.id, 1), Some(vec![(ch.id, 3)]));

            // RemoveAllChildren via CMD_REMOVE_VISUAL_CHILD with child == 0.
            let len = ch.write_words(&[CMD_REMOVE_VISUAL_CHILD, 1, 0]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_SUCCESS
            );
            assert_eq!(visual_children_snapshot(ch.id, 1), Some(vec![]));

            // Shared section resource-table interoperability & type checks.
            let mut sec: HANDLE = null_mut();
            assert_eq!(
                dconn::NtDCompositionCreateAndBindSharedSection(ch.id, 50, 0x1000, &mut sec),
                STATUS_SUCCESS
            );
            // Occupied shared-section slot rejects visual CreateResource with STATUS_ACCESS_DENIED.
            let len = ch.write_words(&[CMD_CREATE_RESOURCE, 50, MIL_RESOURCE_TYPE_VISUAL, 0]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_ACCESS_DENIED
            );
            // Occupied visual slot rejects CreateAndBindSharedSection with STATUS_INVALID_PARAMETER.
            let mut dup_sec: HANDLE = null_mut();
            assert_eq!(
                dconn::NtDCompositionCreateAndBindSharedSection(ch.id, 1, 0x1000, &mut dup_sec),
                STATUS_INVALID_PARAMETER
            );
            // Non-visual shared section in AddVisualChild returns STATUS_INVALID_PARAMETER.
            let len = ch.write_words(&[CMD_ADD_VISUAL_CHILD, 50, 1, 1, 0]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_INVALID_PARAMETER
            );
            // ReleaseResource unbinds shared section 50, allowing visual 50 to be created.
            let len = ch.write_words(&[
                CMD_RELEASE_RESOURCE,
                50,
                CMD_CREATE_RESOURCE,
                50,
                MIL_RESOURCE_TYPE_VISUAL,
                0,
            ]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_SUCCESS
            );
            assert!(has_channel_resource(ch.id, 50));

            assert_eq!(teb::last_error(), 0x1320_0001);
            assert_ne!(CloseHandle(sec), 0);
            assert_ne!(VirtualFree(ro.cast(), 0, MEM_RELEASE), 0);
            assert_ne!(VirtualFree(pair.cast(), 0, MEM_RELEASE), 0);
            ch.destroy();
        }
    }

    #[test]
    fn cross_device_visual_child_lifecycle_ordering_connections_rollback_and_teardown() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let base_links = cross_link_count();
            let ch1 = ChannelFixture::new(0x1000);
            let ch2 = ChannelFixture::new(0x1000);
            let ch3 = ChannelFixture::new(0x1000);
            ch1.create_visuals(&[1, 2, 3]);
            ch2.create_visuals(&[10, 11, 12]);
            ch3.create_visuals(&[20]);

            // Bind a non-visual shared section on ch1 (id 60) and ch2 (id 61).
            let mut sec1: HANDLE = null_mut();
            let mut sec2: HANDLE = null_mut();
            assert_eq!(
                dconn::NtDCompositionCreateAndBindSharedSection(ch1.id, 60, 0x1000, &mut sec1),
                STATUS_SUCCESS
            );
            assert_eq!(
                dconn::NtDCompositionCreateAndBindSharedSection(ch2.id, 61, 0x1000, &mut sec2),
                STATUS_SUCCESS
            );

            teb::set_last_error(0x1320_0002);

            // Absent vs non-visual error precedence.
            assert_eq!(
                NtDCompositionAddCrossDeviceVisualChild(0, 1, ch2.id, 10, TRUE, 0, 0),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtDCompositionAddCrossDeviceVisualChild(ch1.id, 1, 0, 10, TRUE, 0, 0),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtDCompositionAddCrossDeviceVisualChild(ch1.id, 1, ch2.id, 999, TRUE, 0, 0),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtDCompositionAddCrossDeviceVisualChild(ch1.id, 1, ch2.id, 61, TRUE, 0, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionAddCrossDeviceVisualChild(ch1.id, 60, ch2.id, 10, TRUE, 0, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionRemoveCrossDeviceVisualChild(ch1.id, 1, ch2.id, 10),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionRemoveCrossDeviceVisualChild(ch1.id, 1, ch2.id, 999),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtDCompositionRemoveCrossDeviceVisualChild(ch1.id, 1, ch2.id, 61),
                STATUS_INVALID_PARAMETER
            );

            // Rollback check: failing parent_visual (999) after valid child (ch2!12)
            // leaves ch2!12 unparented and zero leaked cross-channel links.
            assert_eq!(
                NtDCompositionAddCrossDeviceVisualChild(ch1.id, 999, ch2.id, 12, TRUE, 0, 0),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(cross_link_count(), base_links);

            // Attach local child ch1!2 under ch1!1, then cross-channel ch2!10 above ch1!2,
            // then cross-channel ch3!20 below cross-channel ref ch2!10, then ch2!12 at head.
            assert_eq!(
                NtDCompositionAddCrossDeviceVisualChild(ch1.id, 1, ch1.id, 2, TRUE, 0, 0),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtDCompositionAddCrossDeviceVisualChild(ch1.id, 1, ch2.id, 10, TRUE, 0, 2),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtDCompositionAddCrossDeviceVisualChild(ch1.id, 1, ch3.id, 20, FALSE, ch2.id, 10),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtDCompositionAddCrossDeviceVisualChild(ch1.id, 1, ch2.id, 12, TRUE, 0, 0),
                STATUS_SUCCESS
            );
            assert_eq!(
                visual_children_snapshot(ch1.id, 1),
                Some(vec![(ch2.id, 12), (ch1.id, 2), (ch3.id, 20), (ch2.id, 10)])
            );

            // Duplicate attach and cross-channel cycle are rejected.
            assert_eq!(
                NtDCompositionAddCrossDeviceVisualChild(ch1.id, 3, ch2.id, 10, TRUE, 0, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionAddCrossDeviceVisualChild(ch2.id, 10, ch1.id, 1, TRUE, 0, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionAddCrossDeviceVisualChild(ch1.id, 1, ch1.id, 1, TRUE, 0, 0),
                STATUS_INVALID_PARAMETER
            );

            // Wrong-parent removal fails and preserves attachment under ch1!1.
            assert_eq!(
                NtDCompositionRemoveCrossDeviceVisualChild(ch1.id, 3, ch2.id, 10),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionRemoveCrossDeviceVisualChild(ch1.id, 1, ch2.id, 10),
                STATUS_SUCCESS
            );
            // Double remove fails; ch2!10 can now be re-attached to ch1!3.
            assert_eq!(
                NtDCompositionRemoveCrossDeviceVisualChild(ch1.id, 1, ch2.id, 10),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionAddCrossDeviceVisualChild(ch1.id, 3, ch2.id, 10, FALSE, 0, 0),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtDCompositionRemoveCrossDeviceVisualChild(ch1.id, 1, ch1.id, 2),
                STATUS_SUCCESS
            );

            // Connection mismatch check: channels created under distinct
            // NtDCompositionCreateConnection lifecycles cannot cross-attach.
            let conn1 = ConnectionFixture::new();
            let ch_c1 = ChannelFixture::new(0x1000);
            ch_c1.create_visuals(&[1]);
            conn1.destroy();

            let conn2 = ConnectionFixture::new();
            let ch_c2a = ChannelFixture::new(0x1000);
            let ch_c2b = ChannelFixture::new(0x1000);
            ch_c2a.create_visuals(&[1]);
            ch_c2b.create_visuals(&[1]);

            assert_eq!(
                NtDCompositionAddCrossDeviceVisualChild(ch_c1.id, 1, ch_c2a.id, 1, TRUE, 0, 0),
                STATUS_INVALID_PARAMETER
            );
            // Rollback verified: ch_c2a!1 can still attach to ch_c2b!1 on the same connection.
            assert_eq!(
                NtDCompositionAddCrossDeviceVisualChild(ch_c2b.id, 1, ch_c2a.id, 1, TRUE, 0, 0),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtDCompositionRemoveCrossDeviceVisualChild(ch_c1.id, 1, ch_c2a.id, 1),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionRemoveCrossDeviceVisualChild(ch_c2b.id, 1, ch_c2a.id, 1),
                STATUS_SUCCESS
            );
            ch_c2b.destroy();
            ch_c2a.destroy();
            ch_c1.destroy();
            conn2.destroy();

            // Teardown via ReleaseResource (ch2!12), ReleaseAllResources (ch3), DestroyChannel (ch2).
            let len = ch2.write_words(&[CMD_RELEASE_RESOURCE, 12]);
            let mut cnt = 0u32;
            let mut del = 0u8;
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch2.id, len, &mut cnt, &mut del),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtDCompositionRemoveCrossDeviceVisualChild(ch1.id, 1, ch2.id, 12),
                STATUS_ACCESS_DENIED
            );

            let mut pending = 0xffu8;
            assert_eq!(
                dcomp52::NtDCompositionReleaseAllResources(ch3.id, &mut pending),
                STATUS_SUCCESS
            );
            assert_eq!(pending, 0);
            assert_eq!(visual_children_snapshot(ch1.id, 1), Some(vec![]));

            ch2.destroy();
            assert_eq!(visual_children_snapshot(ch1.id, 3), Some(vec![]));
            assert_eq!(cross_link_count(), base_links);

            assert_eq!(teb::last_error(), 0x1320_0002);
            assert_ne!(CloseHandle(sec1), 0);
            assert_ne!(CloseHandle(sec2), 0);
            ch3.destroy();
            ch1.destroy();
        }
    }

    #[test]
    fn concurrent_cross_device_attach_is_mutually_exclusive() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let parent_ch = ChannelFixture::new(0x1000);
            let child_ch = ChannelFixture::new(0x1000);
            parent_ch.create_visuals(&[1]);
            child_ch.create_visuals(&[1]);

            let p_id = parent_ch.id;
            let c_id = child_ch.id;
            let threads = 4usize;
            let barrier = Arc::new(Barrier::new(threads));
            let mut handles = Vec::with_capacity(threads);
            for _ in 0..threads {
                let b = Arc::clone(&barrier);
                handles.push(std::thread::spawn(move || {
                    b.wait();
                    NtDCompositionAddCrossDeviceVisualChild(p_id, 1, c_id, 1, TRUE, 0, 0)
                }));
            }

            let mut ok = 0usize;
            let mut rejected = 0usize;
            for h in handles {
                match h.join().unwrap() {
                    STATUS_SUCCESS => ok += 1,
                    STATUS_INVALID_PARAMETER => rejected += 1,
                    other => panic!("unexpected status {other:#x}"),
                }
            }
            assert_eq!(ok, 1);
            assert_eq!(rejected, threads - 1);
            assert_eq!(
                NtDCompositionRemoveCrossDeviceVisualChild(p_id, 1, c_id, 1),
                STATUS_SUCCESS
            );

            child_ch.destroy();
            parent_ch.destroy();
        }
    }

    #[test]
    fn interaction_lifecycle_tags_release_all_export_rejection_and_cmd7_wire_checks() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let ch = ChannelFixture::new(PAGE_STRIDE);
            let mut cnt = 0u32;
            let mut del = 0u8;

            // Private type 0x57 creation alongside visual 1.
            let len = ch.write_words(&[
                CMD_CREATE_RESOURCE,
                1,
                MIL_RESOURCE_TYPE_VISUAL,
                0,
                CMD_CREATE_RESOURCE,
                10,
                MIL_RESOURCE_TYPE_INTERACTION,
                0,
                CMD_CREATE_RESOURCE,
                20,
                MIL_RESOURCE_TYPE_INTERACTION,
                0,
            ]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_SUCCESS
            );
            assert_eq!((cnt, del), (3, 0));
            assert!(has_channel_resource(ch.id, 10));
            assert!(!has_channel_visual(ch.id, 10));

            // Handle 0, duplicate handle, and shared != 0 on 0x57 are rejected cleanly.
            let len = ch.write_words(&[CMD_CREATE_RESOURCE, 0, MIL_RESOURCE_TYPE_INTERACTION, 0]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_INVALID_PARAMETER
            );
            let len = ch.write_words(&[CMD_CREATE_RESOURCE, 10, MIL_RESOURCE_TYPE_INTERACTION, 0]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_ACCESS_DENIED
            );
            let len = ch.write_words(&[CMD_CREATE_RESOURCE, 30, MIL_RESOURCE_TYPE_INTERACTION, 1]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_NOT_SUPPORTED
            );
            assert!(!has_channel_resource(ch.id, 30));

            // Private 0x57 cannot be exported as a shared handle (cmd 9 -> STATUS_NOT_SUPPORTED).
            let len = ch.write_words(&[CMD_EXPORT_SHARED, 10, 0, 0]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_NOT_SUPPORTED
            );

            // Non-visual 0x57 handle is rejected with STATUS_INVALID_PARAMETER on visual APIs
            // and shared-section binding.
            let len = ch.write_words(&[CMD_ADD_VISUAL_CHILD, 10, 1, 1, 0]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_INVALID_PARAMETER
            );
            let len = ch.write_words(&[CMD_REMOVE_VISUAL_CHILD, 10, 0]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionAddCrossDeviceVisualChild(ch.id, 10, ch.id, 1, TRUE, 0, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionRemoveCrossDeviceVisualChild(ch.id, 10, ch.id, 1),
                STATUS_INVALID_PARAMETER
            );
            let mut sec: HANDLE = null_mut();
            assert_eq!(
                dconn::NtDCompositionCreateAndBindSharedSection(ch.id, 10, 0x1000, &mut sec),
                STATUS_INVALID_PARAMETER
            );

            // Cmd 19 deletion tag validation on 0x57.
            let len = ch.write_words(&[CMD_SET_RESOURCE_DELETED_NOTIFICATION_TAG, 10, 0, 0]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_INVALID_PARAMETER
            );
            let len = ch.write_words(&[
                CMD_SET_RESOURCE_DELETED_NOTIFICATION_TAG,
                10,
                0x3030_4040,
                0x1010_2020,
            ]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_SUCCESS
            );
            // Already-tagged check runs before tag == 0 check.
            let len = ch.write_words(&[CMD_SET_RESOURCE_DELETED_NOTIFICATION_TAG, 10, 0, 0]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_ACCESS_DENIED
            );

            // Output-fault rollback across cmd 2 (0x57), cmd 19, and cmd 4.
            let len = ch.write_words(&[
                CMD_CREATE_RESOURCE,
                30,
                MIL_RESOURCE_TYPE_INTERACTION,
                0,
                CMD_SET_RESOURCE_DELETED_NOTIFICATION_TAG,
                20,
                0x55,
                0,
                CMD_RELEASE_RESOURCE,
                10,
            ]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, null_mut(), &mut del),
                STATUS_ACCESS_VIOLATION
            );
            assert!(!has_channel_resource(ch.id, 30));
            assert!(has_channel_resource(ch.id, 10));
            assert!(!has_deleted_resources(ch.id));
            // Rolled-back tag on 20 was cleared, so tagging 20 now succeeds.
            let len = ch.write_words(&[CMD_SET_RESOURCE_DELETED_NOTIFICATION_TAG, 20, 0x55, 0]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_SUCCESS
            );

            // Cmd 4 releases 10, enqueues its tag, and frees slot 10 for recreation.
            let len = ch.write_words(&[CMD_RELEASE_RESOURCE, 10]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_SUCCESS
            );
            assert_eq!((cnt, del), (1, 1));
            assert!(!has_channel_resource(ch.id, 10));
            let mut tags = [0u64; 8];
            assert_eq!(dequeue_deleted_resources(ch.id, 8, &mut tags), 1);
            assert_eq!(tags[0], 0x1010_2020_3030_4040);

            let len = ch.write_words(&[
                CMD_CREATE_RESOURCE,
                10,
                MIL_RESOURCE_TYPE_INTERACTION,
                0,
                CMD_SET_RESOURCE_DELETED_NOTIFICATION_TAG,
                1,
                0x11,
                0,
                CMD_SET_RESOURCE_DELETED_NOTIFICATION_TAG,
                10,
                0x22,
                0,
            ]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_SUCCESS
            );

            // Cmd 7 wire length check (< 24 bytes) and unowned pointer rejection before handle/type.
            let len = ch.write_words(&[CMD_CAPTURE_POINTER, 10, 0, 7, 0]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(cnt, 1);
            let len = ch.write_words(&[
                CMD_CAPTURE_POINTER,
                0,
                99,
                0x42,
                0x1111_2222,
                0x3333_4444,
            ]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(cnt, 1);

            // ReleaseAllResources discards pending captures on 0x57 resources and enqueues
            // all deletion tags (visuals + interactions) in ascending handle order.
            {
                let mut state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
                let mut undo = Vec::new();
                assert_eq!(
                    state.capture_pointer_with_undo(
                        ch.id,
                        10,
                        CAPTURE_POINTER_TYPE_POINTER,
                        77,
                        0,
                        true,
                        &mut undo,
                    ),
                    Ok(())
                );
                assert_eq!(
                    state.capture_pointer_with_undo(
                        ch.id,
                        20,
                        CAPTURE_POINTER_TYPE_MANIPULATION,
                        88,
                        999,
                        true,
                        &mut undo,
                    ),
                    Ok(())
                );
                state.commit_staged_captures(ch.id);
            }
            let mut pending = 0xffu8;
            assert_eq!(
                dcomp52::NtDCompositionReleaseAllResources(ch.id, &mut pending),
                STATUS_SUCCESS
            );
            assert_eq!(pending, 1);
            assert!(take_captures(ch.id).is_empty());
            assert!(!has_channel_resource(ch.id, 10));
            assert!(!has_channel_resource(ch.id, 20));
            let mut out_tags = [0u64; 8];
            assert_eq!(dequeue_deleted_resources(ch.id, 8, &mut out_tags), 3);
            assert_eq!(&out_tags[..3], &[0x11, 0x22, 0x55]);

            ch.destroy();
        }
    }

    #[test]
    fn pointer_capture_lists_bounds_rollback_and_take_captures_consumption() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let ch = ChannelFixture::new(PAGE_STRIDE);
            let mut cnt = 0u32;
            let mut del = 0u8;

            let len = ch.write_words(&[
                CMD_CREATE_RESOURCE,
                1,
                MIL_RESOURCE_TYPE_VISUAL,
                0,
                CMD_CREATE_RESOURCE,
                10,
                MIL_RESOURCE_TYPE_INTERACTION,
                0,
                CMD_CREATE_RESOURCE,
                5,
                MIL_RESOURCE_TYPE_INTERACTION,
                0,
            ]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, &mut cnt, &mut del),
                STATUS_SUCCESS
            );

            // Validation precedence, exact IDs/timestamps, and staging isolation.
            {
                let mut state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
                let mut undo = Vec::new();
                assert_eq!(
                    state.capture_pointer_with_undo(ch.id, 0, 99, 7, 123, false, &mut undo),
                    Err(STATUS_ACCESS_DENIED)
                );
                assert_eq!(
                    state.capture_pointer_with_undo(ch.id, 0, 0, 7, 0, true, &mut undo),
                    Err(STATUS_INVALID_PARAMETER)
                );
                assert_eq!(
                    state.capture_pointer_with_undo(ch.id, 999, 0, 7, 0, true, &mut undo),
                    Err(STATUS_INVALID_PARAMETER)
                );
                assert_eq!(
                    state.capture_pointer_with_undo(ch.id, 1, 0, 7, 0, true, &mut undo),
                    Err(STATUS_INVALID_PARAMETER)
                );
                assert_eq!(
                    state.capture_pointer_with_undo(ch.id, 10, 2, 7, 0, true, &mut undo),
                    Err(STATUS_INVALID_PARAMETER)
                );
                assert_eq!(
                    state.capture_pointer_with_undo(ch.id, 10, u32::MAX, 7, 0, true, &mut undo),
                    Err(STATUS_INVALID_PARAMETER)
                );
                assert!(undo.is_empty());

                assert_eq!(
                    state.capture_pointer_with_undo(
                        ch.id,
                        10,
                        CAPTURE_POINTER_TYPE_POINTER,
                        100,
                        0xdead_beef,
                        true,
                        &mut undo,
                    ),
                    Ok(())
                );
                assert_eq!(
                    state.capture_pointer_with_undo(
                        ch.id,
                        10,
                        CAPTURE_POINTER_TYPE_POINTER,
                        100,
                        0,
                        true,
                        &mut undo,
                    ),
                    Ok(())
                );
                assert_eq!(
                    state.capture_pointer_with_undo(
                        ch.id,
                        10,
                        CAPTURE_POINTER_TYPE_POINTER,
                        101,
                        1,
                        true,
                        &mut undo,
                    ),
                    Ok(())
                );
                assert_eq!(
                    state.capture_pointer_with_undo(
                        ch.id,
                        10,
                        CAPTURE_POINTER_TYPE_MANIPULATION,
                        102,
                        0x1234_5678_9abc_def0,
                        true,
                        &mut undo,
                    ),
                    Ok(())
                );
                assert_eq!(
                    state.capture_pointer_with_undo(
                        ch.id,
                        10,
                        CAPTURE_POINTER_TYPE_MANIPULATION,
                        103,
                        u64::MAX,
                        true,
                        &mut undo,
                    ),
                    Ok(())
                );
                assert_eq!(
                    state.capture_pointer_with_undo(
                        ch.id,
                        5,
                        CAPTURE_POINTER_TYPE_POINTER,
                        50,
                        0,
                        true,
                        &mut undo,
                    ),
                    Ok(())
                );
                assert_eq!(
                    state.capture_pointer_with_undo(
                        ch.id,
                        5,
                        CAPTURE_POINTER_TYPE_MANIPULATION,
                        51,
                        0,
                        true,
                        &mut undo,
                    ),
                    Ok(())
                );
            }

            // Staged captures are invisible until committed.
            assert!(take_captures(ch.id).is_empty());
            BATCH_STATE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .commit_staged_captures(ch.id);

            let drained = take_captures(ch.id);
            assert_eq!(
                drained,
                vec![
                    (5, vec![50], vec![(51, 0)]),
                    (
                        10,
                        vec![100, 100, 101],
                        vec![(102, 0x1234_5678_9abc_def0), (103, u64::MAX)],
                    ),
                ]
            );
            assert!(take_captures(ch.id).is_empty());
            assert!(take_captures(0).is_empty());
            assert!(take_captures(ch.id ^ 0x7fff).is_empty());
            assert!(has_channel_resource(ch.id, 5));
            assert!(has_channel_resource(ch.id, 10));

            // Rollback across staged capture -> release -> recreate -> capture preserves
            // prior committed captures and leaves no staged residue.
            {
                let mut state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
                let mut init_undo = Vec::new();
                assert_eq!(
                    state.capture_pointer_with_undo(
                        ch.id,
                        10,
                        CAPTURE_POINTER_TYPE_POINTER,
                        200,
                        0,
                        true,
                        &mut init_undo,
                    ),
                    Ok(())
                );
                assert_eq!(
                    state.capture_pointer_with_undo(
                        ch.id,
                        10,
                        CAPTURE_POINTER_TYPE_MANIPULATION,
                        201,
                        555,
                        true,
                        &mut init_undo,
                    ),
                    Ok(())
                );
                state.commit_staged_captures(ch.id);

                let mut undo = Vec::new();
                assert_eq!(
                    state.capture_pointer_with_undo(
                        ch.id,
                        10,
                        CAPTURE_POINTER_TYPE_POINTER,
                        202,
                        0,
                        true,
                        &mut undo,
                    ),
                    Ok(())
                );
                state.remove_interaction_with_undo(ch.id, 10, &mut undo);
                state
                    .channels
                    .entry(ch.id)
                    .or_default()
                    .interactions
                    .insert(10, InteractionNode::default());
                undo.push(UndoOp::RemoveInteraction {
                    channel: ch.id,
                    id: 10,
                });
                assert_eq!(
                    state.capture_pointer_with_undo(
                        ch.id,
                        10,
                        CAPTURE_POINTER_TYPE_MANIPULATION,
                        203,
                        777,
                        true,
                        &mut undo,
                    ),
                    Ok(())
                );
                state.rollback(undo);
                state.commit_staged_captures(ch.id);
            }
            assert_eq!(
                take_captures(ch.id),
                vec![(10, vec![200], vec![(201, 555)])]
            );

            // Output-fault rollback on CMD_RELEASE_RESOURCE restores pending captures intact.
            {
                let mut state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
                let mut undo = Vec::new();
                assert_eq!(
                    state.capture_pointer_with_undo(
                        ch.id,
                        10,
                        CAPTURE_POINTER_TYPE_POINTER,
                        300,
                        0,
                        true,
                        &mut undo,
                    ),
                    Ok(())
                );
                assert_eq!(
                    state.capture_pointer_with_undo(
                        ch.id,
                        10,
                        CAPTURE_POINTER_TYPE_MANIPULATION,
                        301,
                        0xfeed_face_cafe_babe,
                        true,
                        &mut undo,
                    ),
                    Ok(())
                );
                state.commit_staged_captures(ch.id);
            }
            let len = ch.write_words(&[CMD_RELEASE_RESOURCE, 10]);
            assert_eq!(
                NtDCompositionProcessChannelBatchBuffer(ch.id, len, null_mut(), &mut del),
                STATUS_ACCESS_VIOLATION
            );
            assert!(has_channel_resource(ch.id, 10));
            assert_eq!(
                take_captures(ch.id),
                vec![(10, vec![300], vec![(301, 0xfeed_face_cafe_babe)])]
            );

            // Per-resource bounds on both pending lists independently -> STATUS_NO_MEMORY.
            {
                let mut state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
                let mut undo = Vec::new();
                for i in 0..MAX_PENDING_CAPTURES_PER_INTERACTION {
                    assert_eq!(
                        state.capture_pointer_with_undo(
                            ch.id,
                            10,
                            CAPTURE_POINTER_TYPE_POINTER,
                            i as u32,
                            0,
                            true,
                            &mut undo,
                        ),
                        Ok(())
                    );
                }
                assert_eq!(
                    state.capture_pointer_with_undo(
                        ch.id,
                        10,
                        CAPTURE_POINTER_TYPE_POINTER,
                        0xffff,
                        0,
                        true,
                        &mut undo,
                    ),
                    Err(STATUS_NO_MEMORY)
                );
                for i in 0..MAX_PENDING_CAPTURES_PER_INTERACTION {
                    assert_eq!(
                        state.capture_pointer_with_undo(
                            ch.id,
                            10,
                            CAPTURE_POINTER_TYPE_MANIPULATION,
                            (i as u32) + 10_000,
                            (i as u64) * 17,
                            true,
                            &mut undo,
                        ),
                        Ok(())
                    );
                }
                assert_eq!(
                    state.capture_pointer_with_undo(
                        ch.id,
                        10,
                        CAPTURE_POINTER_TYPE_MANIPULATION,
                        0xffff,
                        1,
                        true,
                        &mut undo,
                    ),
                    Err(STATUS_NO_MEMORY)
                );
                state.commit_staged_captures(ch.id);
            }
            let full = take_captures(ch.id);
            assert_eq!(full.len(), 1);
            assert_eq!(full[0].0, 10);
            assert_eq!(full[0].1.len(), MAX_PENDING_CAPTURES_PER_INTERACTION);
            assert_eq!(full[0].2.len(), MAX_PENDING_CAPTURES_PER_INTERACTION);
            assert_eq!(full[0].1[0], 0);
            assert_eq!(
                full[0].1[MAX_PENDING_CAPTURES_PER_INTERACTION - 1],
                (MAX_PENDING_CAPTURES_PER_INTERACTION - 1) as u32
            );
            assert_eq!(full[0].2[0], (10_000, 0));
            assert_eq!(
                full[0].2[MAX_PENDING_CAPTURES_PER_INTERACTION - 1],
                (
                    (MAX_PENDING_CAPTURES_PER_INTERACTION - 1) as u32 + 10_000,
                    ((MAX_PENDING_CAPTURES_PER_INTERACTION - 1) as u64) * 17,
                )
            );

            ch.destroy();
        }
    }
}
