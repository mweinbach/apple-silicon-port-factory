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
//!       `??0CVisualMarshaler` `0x92810` sets `+0x24 = 0xb5`), rejects `handle == 0`
//!       (`STATUS_INVALID_PARAMETER`, `0x5fc70 -> 0x6101b`) and already-occupied
//!       resource slots (`STATUS_ACCESS_DENIED`, `0x5fc9b -> 0x61025`).
//!     - `cmd 4` (`ReleaseResource`, `0x5fe64`, 8 bytes `[cmd, handle]`):
//!       rejects `handle == 0` or absent slot (`STATUS_ACCESS_DENIED`, `0x5fe8c -> 0x60fb1`),
//!       detaches cross-channel host/parent links (`0x5fec4..0x60601`) and child
//!       references (`0xaa860`, `0xa8e90`, `0xa8dd0`), and removes the slot.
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
//!   `10.0.26100.863` visual lifecycle and child-hierarchy batch commands
//!   (`cmd 2` `CreateResource` for non-shared `TYPE_VISUAL = 0xb5`, `cmd 4`
//!   `ReleaseResource`, `cmd 20` `AddVisualChild`, `cmd 23` `RemoveVisualChild`).
//!   Other valid Win11 command IDs (`0..=0x17` outside `{2, 4, 20, 23}`),
//!   `shared != 0`, and non-visual MIL resource types (`1..=0xbe` != `0xb5`)
//!   honestly fail with `STATUS_NOT_SUPPORTED` (`0xC00000BB`).
//! - `out_has_deleted_resources` is `0` because deletion-notification tags
//!   (`SetResourceDeletedNotificationTag` / `NtDCompositionGetDeletedResources`)
//!   are not registered.
//! - Output copyout faults on an otherwise-succeeding batch roll back all batch
//!   mutations atomically so a faulting probe never leaves leaked visual state.

use super::composition;
use crate::kernel32::memory;
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED,
    STATUS_NO_MEMORY, STATUS_SUCCESS,
};
use crate::types::{BOOL, NTSTATUS};
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

const MAX_TRACKED_CHANNELS: usize = 4096;
const MAX_VISUALS_PER_CHANNEL: usize = 4096;
const MAX_CHILDREN_PER_VISUAL: usize = 4096;
const MAX_CROSS_LINKS: usize = 16_384;

/// Windows 11 `10.0.26100.863` `ProcessCommandBufferIterator` jump table upper bound (`0x00..=0x17`).
const MAX_BATCH_CMD_ID: u32 = 0x17;
/// `CreateResource` (`0x5f607`, 16 bytes: `[cmd=2, handle, resource_type, shared]`).
const CMD_CREATE_RESOURCE: u32 = 2;
/// `ReleaseResource` (`0x5fe64`, 8 bytes: `[cmd=4, handle]`).
const CMD_RELEASE_RESOURCE: u32 = 4;
/// `AddVisualChild` (`0x60038`, 20 bytes: `[cmd=20, parent, child, insert_above, ref_visual]`).
const CMD_ADD_VISUAL_CHILD: u32 = 20;
/// `RemoveVisualChild` (`0x601d4`, 12 bytes: `[cmd=23, parent, child]`).
const CMD_REMOVE_VISUAL_CHILD: u32 = 23;

/// Windows 11 `10.0.26100.863` `MIL_RESOURCE_TYPE` upper bound (`1..=0xbe`, `0x5f61c`).
const MAX_MIL_RESOURCE_TYPE: u32 = 0xbe;
/// Windows 11 `10.0.26100.863` `CVisualMarshaler` type ID (`0x92831`).
const MIL_RESOURCE_TYPE_VISUAL: u32 = 0xb5;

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
}

#[derive(Default)]
struct BatchState {
    next_system_visual_id: u32,
    channels: HashMap<u32, ChannelResources>,
    cross_links: HashMap<u32, CrossChannelLink>,
}

enum UndoOp {
    RemoveVisual {
        channel: u32,
        id: u32,
    },
    RestoreVisual {
        channel: u32,
        id: u32,
        node: VisualNode,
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
}

impl BatchState {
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
            ch.visuals.remove(&id)
        };
        let Some(node) = removed else {
            return;
        };
        undo.push(UndoOp::RestoreVisual {
            channel,
            id,
            node: node.clone(),
        });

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

    fn rollback(&mut self, mut undo: Vec<UndoOp>) {
        while let Some(op) = undo.pop() {
            match op {
                UndoOp::RemoveVisual { channel, id } => {
                    if let Some(ch) = self.channels.get_mut(&channel) {
                        ch.visuals.remove(&id);
                    }
                }
                UndoOp::RestoreVisual { channel, id, node } => {
                    self.channels.entry(channel).or_default().visuals.insert(id, node);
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
            }
        }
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

/// Eagerly tears down all visual resources and cross-channel links when a
/// channel is destroyed in `composition::NtDCompositionDestroyChannel`.
/// Must be called strictly outside `CHANNELS`.
pub(super) fn retire_channel(channel: u32) {
    if channel == 0 {
        return;
    }
    let mut state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.clear_channel(channel);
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
    state.has_visual(channel, resource_id)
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
/// Supports the verified Windows 11 `10.0.26100.863` visual resource commands:
/// - `cmd 2` (`CreateResource`, 16B): non-shared `TYPE_VISUAL` (`0xb5`)
/// - `cmd 4` (`ReleaseResource`, 8B): visual or bound shared section release
/// - `cmd 20` (`AddVisualChild`, 20B): same-channel visual child insertion
/// - `cmd 23` (`RemoveVisualChild`, 12B): single child removal or `child == 0` remove-all
///
/// Unsupported valid Win11 commands (`0..=0x17` outside `{2, 4, 20, 23}`),
/// `shared != 0`, and non-visual MIL resource types (`1..=0xbe` != `0xb5`)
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
        return STATUS_ACCESS_DENIED;
    };

    let batch_len = batch_buffer_size as usize;
    if batch_len > info.section.size() {
        write_error_outputs(out_commands_processed, out_has_deleted_resources, 0, 0);
        return STATUS_INVALID_PARAMETER;
    }

    if !out_has_deleted_resources.is_null()
        && (out_has_deleted_resources as usize).wrapping_sub(out_commands_processed as usize) < 4
    {
        return STATUS_INVALID_PARAMETER;
    }
    // Snapshot the original reservation before taking the graph lock.
    let mut snapshot = vec![0u8; batch_len];
    if info.section.read_prefix(&mut snapshot).is_none() {
        return STATUS_ACCESS_VIOLATION;
    }

    let outputs_writable = guest_writable(out_commands_processed.cast(), 4)
        && guest_writable(out_has_deleted_resources, 1);

    let (status, commands_processed, undo, released_shared_sections) = {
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
                CMD_CREATE_RESOURCE => {
                    if rem < 16 {
                        status = STATUS_INVALID_PARAMETER;
                        break;
                    }
                    let handle = read_u32_le(&snapshot, offset + 4);
                    let res_type = read_u32_le(&snapshot, offset + 8);
                    let shared = read_u32_le(&snapshot, offset + 12);
                    offset += 16;

                    if res_type == 0 || res_type > MAX_MIL_RESOURCE_TYPE {
                        status = STATUS_INVALID_PARAMETER;
                        break;
                    }
                    if shared != 0 || res_type != MIL_RESOURCE_TYPE_VISUAL {
                        status = STATUS_NOT_SUPPORTED;
                        break;
                    }
                    if handle == 0 {
                        status = STATUS_INVALID_PARAMETER;
                        break;
                    }
                    if shared_sections.contains(&handle) || state.has_visual(channel, handle) {
                        status = STATUS_ACCESS_DENIED;
                        break;
                    }
                    if !state.channels.contains_key(&channel)
                        && state.channels.len() >= MAX_TRACKED_CHANNELS
                    {
                        status = STATUS_NO_MEMORY;
                        break;
                    }
                    let ch = state.channels.entry(channel).or_default();
                    if ch.visuals.len() >= MAX_VISUALS_PER_CHANNEL {
                        status = STATUS_NO_MEMORY;
                        break;
                    }
                    ch.visuals.insert(handle, VisualNode::default());
                    undo.push(UndoOp::RemoveVisual {
                        channel,
                        id: handle,
                    });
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
                    if state.has_visual(channel, handle) {
                        state.remove_visual_with_undo(channel, handle, &mut undo);
                    } else if shared_sections.remove(&handle) {
                        released_shared.push(handle);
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
                        status = if shared_sections.contains(&parent) {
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
                        status = if shared_sections.contains(&parent) {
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

        if !outputs_writable {
            // Roll back mutations so faulting output pointers never leave
            // dangling or partially-created resources in the channel table.
            state.rollback(undo);
            drop(state);
            if status < 0 {
                write_error_outputs(out_commands_processed, out_has_deleted_resources, processed, 0);
                return status;
            }
            return STATUS_ACCESS_VIOLATION;
        }

        (status, processed, undo, released_shared)
    };

    if status == STATUS_SUCCESS {
        let copy_ok = guest_writable(out_commands_processed.cast(), 4)
            && guest_writable(out_has_deleted_resources, 1)
            && memory::write_guest_io_bytes(
                out_commands_processed.cast(),
                &commands_processed.to_le_bytes(),
            )
            .is_ok()
            && memory::write_guest_io_bytes(out_has_deleted_resources, &[0u8]).is_ok();

        if !copy_ok {
            let mut state = BATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
            state.rollback(undo);
            return STATUS_ACCESS_VIOLATION;
        }

        for rid in released_shared_sections {
            composition::unbind_channel_shared_section(channel, rid);
        }
        return STATUS_SUCCESS;
    }

    for rid in released_shared_sections {
        composition::unbind_channel_shared_section(channel, rid);
    }
    write_error_outputs(
        out_commands_processed,
        out_has_deleted_resources,
        commands_processed,
        0,
    );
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
                return if info.shared_section_ids.contains(&ref_visual) {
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
                return if info.shared_section_ids.contains(&child_visual) {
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
            return if parent_info.shared_section_ids.contains(&parent_visual) {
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
                return if info.shared_section_ids.contains(&child_visual) {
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
        return if parent_info.shared_section_ids.contains(&parent_visual) {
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
            let len = ch.write_words(&[CMD_CREATE_RESOURCE, 2, MIL_RESOURCE_TYPE_VISUAL, 1]);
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
}
