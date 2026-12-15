//! Local FlipManager presentations. Win10 19041.7940 AMD64 dxgkrnl.sys
//! (PDB 2ED7A69FFB2CA660A90BB89542F2ED361), producer 63b10/638d0,
//! MarkPending 65c84, completion 64250, consumer 69970/696c0/69aa0,
//! buffer access 69c20/69870. dcomp!CFlipProducer::Present 156850
//! passes eight arguments; the Win11 nine-argument ABI is different.
//!
//! One unsubmitted snapshot and one fence wait at a time per manager.
//! Snapshot at CreatePresentUpdateForProducer (6b950), commit at Pending
//! (6f3a0). KMT owns the wait. Disconnect revokes captured resources.
//! Lock order: KMT registry -> manager -> individual buffer.

use super::*;
use crate::misc::win32u::kmt;
use crate::ntdll::STATUS_NOT_SUPPORTED;
use std::sync::Weak;

type Buffer = Arc<Mutex<PoolBuffer>>;
type Status<T = ()> = Result<T, NTSTATUS>;

#[derive(Default)]
pub(super) struct Presents {
    epoch: Arc<()>,
    staged: Option<(Arc<()>, Update)>,
    target_qpc: u64,
    submitted: u64,
    waiting: Option<Update>,
    ready: VecDeque<Update>,
    active: Option<Update>,
    buffers: HashMap<u64, Buffer>,
    contents: HashMap<u64, ContentVersion>,
}

impl Presents {
    pub(super) fn changed(&mut self) {
        // Refuse stale submissions when the producer edits a staged delta.
        self.staged = None;
    }

    pub(super) fn disconnect(&mut self) {
        // ProcessConsumerDisconnect (26100: 1cac0) destroys content
        // bindings. Explicit usage adjustments are not binding objects.
        for content in self.contents.values() {
            if let Some((_, buffer)) = &content.bound {
                lock_buf(buffer).remove_usage_ref();
            }
        }
        *self = Self {
            submitted: self.submitted,
            ..Default::default()
        };
    }

    // ConsumerAdjustUsageReference (26100: 27238) adjusts the shared
    // resource counter directly. Object lifetimes use separate Arc pins.
    fn adjust(&self, id: u64, add: bool) -> Status {
        let mut b = lock_buf(self.buffers.get(&id).ok_or(STATUS_INVALID_PARAMETER)?);
        if add {
            if b.usage_refs == u32::MAX {
                return Err(STATUS_INTEGER_OVERFLOW);
            }
            b.add_usage_ref();
        } else {
            b.remove_usage_ref();
        }
        Ok(())
    }
}

struct Update {
    discardable: bool,
    target_qpc: u64,
    commands: Vec<u8>,
    properties: Vec<u8>,
    buffers: HashMap<u64, Buffer>,
    contents: HashMap<u64, ContentVersion>,
    // Content ID, pool buffer ID, retained binding.
    used: Vec<(u64, u64, Buffer)>,
}

struct ContentVersion {
    generation: Arc<()>,
    binding: Option<Arc<()>>,
    // Pool buffer ID and handle currently bound to this content in this state.
    bound: Option<(u64, Buffer)>,
    surface: Option<Arc<dyn KObject>>,
    // Offset of a binding delta in this update's stream, if present.
    delta: Option<std::ops::Range<usize>>,
}

impl Drop for Update {
    fn drop(&mut self) {
        for (_, _, b) in &self.used {
            lock_buf(b).remove_usage_ref();
        }
    }
}

impl Update {
    fn replaces(&self, tail: &Self) -> bool {
        tail.discardable && tail.target_qpc == self.target_qpc
    }

    // A discardable tail has no structural commands. Drop any unbind delta
    // that only undoes the discarded tail against an already-unbound base,
    // then carry forward any bindings that the successor kept, including
    // explicit clears. A consumer can drain the tail during the fence wait,
    // so merge only on completion.
    fn inherit_bindings(&mut self, tail: &mut Self, base: &HashMap<u64, ContentVersion>) {
        while let Some(range) = self.contents.iter_mut().find_map(|(cid, current)| {
            current.delta.as_ref()?;
            if current.bound.is_some() {
                return None;
            }
            let old = tail.contents.get(cid)?;
            let prev = base.get(cid)?;
            if !Arc::ptr_eq(&old.generation, &current.generation)
                || !Arc::ptr_eq(&prev.generation, &current.generation)
                || old.delta.is_none()
                || prev.bound.is_some()
            {
                return None;
            }
            current.delta.take()
        }) {
            let len = range.len();
            self.commands.drain(range.clone());
            for content in self.contents.values_mut() {
                if let Some(d) = &mut content.delta {
                    if d.start >= range.end {
                        d.start -= len;
                        d.end -= len;
                    }
                }
            }
        }
        for (cid, current) in &mut self.contents {
            if current.delta.is_some() {
                continue;
            }
            let Some(old) = tail.contents.get(cid) else {
                continue;
            };
            // A suppressed unbind above has no delta, but it also did not
            // keep the discarded binding. Never copy that bind back in.
            if !Arc::ptr_eq(&old.generation, &current.generation)
                || old.bound.is_some() != current.bound.is_some()
            {
                continue;
            }
            if let Some(delta) = &old.delta {
                let start = self.commands.len();
                self.commands
                    .extend_from_slice(&tail.commands[delta.clone()]);
                current.delta = Some(start..self.commands.len());
            }
        }
        // Only unchanged bindings retain the same generation. Transfer the
        // hold directly so the availability event never pulses mid-merge.
        for (cid, bid, buf) in tail.used.drain(..) {
            let unchanged = self
                .contents
                .get(&cid)
                .and_then(|c| c.binding.as_ref())
                .zip(tail.contents[&cid].binding.as_ref())
                .is_some_and(|(a, b)| Arc::ptr_eq(a, b));
            if unchanged {
                self.used.push((cid, bid, buf));
            } else {
                lock_buf(&buf).remove_usage_ref();
            }
        }
    }
}

// PrepareIncrementalUpdateForUser uses padded command headers, followed
// immediately by the unpadded GUID/length/payload stream for that command.
fn command(
    out: &mut Vec<u8>,
    tag: u32,
    id: u64,
    bid: Option<u64>,
    props: Option<&FlipPropertySet>,
) -> Status {
    let len = props.map_or(0, |p| p.serialized_size);
    let header = match tag {
        0 | 1 => 16,
        2 | 3 => 24,
        _ => 32,
    };
    let size = header + len as usize;
    if out.len() + size > MAX_PROPERTY_SET_BYTES {
        return Err(STATUS_NO_MEMORY);
    }
    out.try_reserve(size).map_err(|_| STATUS_NO_MEMORY)?;
    out.extend_from_slice(&(tag as u64).to_le_bytes());
    out.extend_from_slice(&id.to_le_bytes());
    if let Some(bid) = bid {
        out.extend_from_slice(&bid.to_le_bytes());
    }
    if tag >= 2 {
        out.extend_from_slice(&(len as u64).to_le_bytes());
        if let Some(p) = props {
            out.extend_from_slice(&p.serialize()?);
        }
    }
    Ok(())
}

fn snapshot(
    st: &FlipManagerState,
    target_qpc: u64,
    discardable: bool,
    properties: Vec<u8>,
) -> Status<Update> {
    let prev = &st.presents;
    let (buffers, contents) = match prev.ready.back() {
        Some(tail) => (&tail.buffers, &tail.contents),
        None => (&prev.buffers, &prev.contents),
    };
    if st.pool_buffers.len() > 4096 || st.contents.len() > 4096 {
        return Err(STATUS_NO_MEMORY);
    }
    let mut out = Update {
        commands: Vec::new(),
        properties,
        discardable,
        target_qpc,
        buffers: HashMap::new(),
        contents: HashMap::new(),
        used: Vec::new(),
    };
    out.buffers
        .try_reserve(st.pool_buffers.len())
        .map_err(|_| STATUS_NO_MEMORY)?;
    out.contents
        .try_reserve(st.contents.len())
        .map_err(|_| STATUS_NO_MEMORY)?;
    out.used
        .try_reserve(st.contents.len())
        .map_err(|_| STATUS_NO_MEMORY)?;
    let mut ids = HashMap::new();
    ids.try_reserve(st.pool_buffers.len())
        .map_err(|_| STATUS_NO_MEMORY)?;
    for (&id, old) in buffers {
        if !st
            .pool_buffers
            .get(&id)
            .is_some_and(|b| Arc::ptr_eq(old, b))
        {
            command(&mut out.commands, 0, id, None, None)?;
        }
    }
    for (&id, old) in contents {
        if !st
            .contents
            .get(&id)
            .is_some_and(|c| Arc::ptr_eq(&old.generation, &c.generation))
        {
            command(&mut out.commands, 1, id, None, None)?;
        }
    }
    for (&id, buf) in &st.pool_buffers {
        let b = lock_buf(buf);
        kmt::check_flip_resource(&*b.shared_resource, b.adapter_luid)?;
        if !buffers.get(&id).is_some_and(|old| Arc::ptr_eq(old, buf)) {
            command(&mut out.commands, 2, id, None, b.properties.as_ref())?;
        }
        ids.insert(Arc::as_ptr(buf), id);
        out.buffers.insert(id, buf.clone());
    }
    for (&id, c) in &st.contents {
        if !contents
            .get(&id)
            .is_some_and(|old| Arc::ptr_eq(&old.generation, &c.generation))
        {
            command(&mut out.commands, 3, id, None, c.properties.as_ref())?;
        }
        let bound = if let Some(buf) = &c.bound_buffer {
            let bid = *ids.get(&Arc::as_ptr(buf)).ok_or(STATUS_INVALID_PARAMETER)?;
            Some((bid, buf.clone()))
        } else {
            None
        };
        out.contents.insert(
            id,
            ContentVersion {
                generation: c.generation.clone(),
                binding: c.binding.clone(),
                bound,
                surface: c.comp_surface.clone(),
                delta: None,
            },
        );
    }
    // Structural changes must survive even when the producer requested discard.
    out.discardable &= out.commands.is_empty();
    for (&id, c) in &st.contents {
        let old = contents
            .get(&id)
            .filter(|v| Arc::ptr_eq(&v.generation, &c.generation))
            .and_then(|v| v.binding.as_ref());
        match (old, c.binding.as_ref()) {
            (None, None) => continue,
            (Some(a), Some(b)) if Arc::ptr_eq(a, b) => continue,
            _ => {}
        }
        let start = out.commands.len();
        if let Some(buf) = &c.bound_buffer {
            let bid = *ids.get(&Arc::as_ptr(buf)).ok_or(STATUS_INVALID_PARAMETER)?;
            command(
                &mut out.commands,
                4,
                id,
                Some(bid),
                c.bound_properties.as_ref(),
            )?;
            let mut b = lock_buf(buf);
            if b.usage_refs == u32::MAX {
                return Err(STATUS_INTEGER_OVERFLOW);
            }
            b.add_usage_ref();
            out.used.push((id, bid, buf.clone()));
        } else {
            command(&mut out.commands, 4, id, Some(0), None)?;
        }
        out.contents.get_mut(&id).unwrap().delta = Some(start..out.commands.len());
    }
    if let Some(tail) = prev.ready.back().filter(|u| out.replaces(u)) {
        let carry = tail
            .contents
            .iter()
            .filter_map(|(id, old)| {
                let current = out.contents.get(id)?;
                (current.delta.is_none() && Arc::ptr_eq(&current.generation, &old.generation))
                    .then_some(old.delta.as_ref()?.len())
            })
            .sum::<usize>();
        if out.commands.len() + carry > MAX_PROPERTY_SET_BYTES {
            return Err(STATUS_NO_MEMORY);
        }
        out.commands
            .try_reserve(carry)
            .map_err(|_| STATUS_NO_MEMORY)?;
    }
    Ok(out)
}

enum Action {
    Present {
        revision: Weak<()>,
        id: u64,
        keep: bool,
    },
    Return { id: u64 },
}

struct Token {
    // dxgkrnl 26100.863: Close (5bb10) disconnects the endpoints, but
    // the token's object reference delays Delete (1cc10). Do not count
    // this pin as an open handle or a connected consumer.
    owner: Arc<FlipManagerInner>,
    epoch: Weak<()>,
    action: Mutex<Option<Action>>,
}

impl Drop for Token {
    fn drop(&mut self) {
        let Some(Action::Present { revision, .. }) = self
            .action
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        else {
            return;
        };
        let mut st = self.owner.lock();
        // An unsubmitted or unpublished token owns only its snapshot.
        // The keep flag is applied when the submission becomes pending.
        if st
            .presents
            .staged
            .as_ref()
            .is_some_and(|(current, _)| revision.ptr_eq(&Arc::downgrade(current)))
        {
            st.presents.staged = None;
        }
    }
}

fn clear_bindings(st: &mut FlipManagerState) {
    for c in st.contents.values_mut() {
        if let Some(buf) = c.bound_buffer.take() {
            lock_buf(&buf).remove_usage_ref();
        }
        c.binding = None;
        c.bound_properties = None;
    }
}

impl KObject for Token {
    fn type_name(&self) -> &'static str {
        "DxgkCompositionObject"
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn outputs(a: usize, n: usize, b: usize, m: usize) -> Status {
    if (n != 0 && a == 0) || (m != 0 && b == 0) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if n != 0 && m != 0 && a < b.saturating_add(m) && b < a.saturating_add(n) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if (n != 0 && !memory::guest_io_accessible(a, n, true))
        || (m != 0 && !memory::guest_io_accessible(b, m, true))
    {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    Ok(())
}

unsafe fn publish(
    token: &Arc<Token>,
    output: *mut HANDLE,
    present_id: *mut u64,
    id: Option<u64>,
) -> Status {
    outputs(
        output as usize,
        8,
        present_id as usize,
        if present_id.is_null() { 0 } else { 8 },
    )?;
    if let Some(id) = id {
        if !present_id.is_null() {
            write_guest_bytes(present_id.cast(), &id.to_le_bytes())?;
        }
    }
    let h = handles::insert(token.clone());
    write_guest_handle(output, h).inspect_err(|_| {
        handles::close(h);
    })
}

fn status(r: Status) -> NTSTATUS {
    r.err().unwrap_or(STATUS_SUCCESS)
}

// A surface binding prevents opening a new consumer, but an existing
// consumer handle survives DisconnectEndpoint. Require that local reader;
// there is no guest DWM service to drain the queue on its behalf.
fn local_consumer(owner: &FlipManagerInner, st: &FlipManagerState) -> bool {
    match st.consumer {
        ConsumerState::Disconnected => false,
        ConsumerState::Connected => true,
        ConsumerState::DwmBound => owner.consumer_handles.load(Ordering::Acquire) != 0,
    }
}

pub unsafe extern "win64" fn NtTokenManagerCreateFlipObjectTokenHandle(
    h: HANDLE,
    qpc: *const u64,
    keep: i32,
    discardable: i32,
    count: u32,
    props: *const u8,
    output: *mut HANDLE,
    present_id: *mut u64,
) -> NTSTATUS {
    status((|| {
        if output.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let owner = resolve_flip_handle(h, FLIP_PRODUCER_ACCESS)?;
        let requested = if qpc.is_null() {
            0
        } else {
            read_guest_u64(qpc)?
        };
        let properties = capture_property_set(count, props)?
            .map(|p| p.serialize())
            .transpose()?
            .unwrap_or_default();
        outputs(
            output as usize,
            8,
            present_id as usize,
            if present_id.is_null() { 0 } else { 8 },
        )?;
        let mut st = owner.lock();
        if !st.producer_connected || !local_consumer(&owner, &st) {
            return Err(STATUS_NOT_SUPPORTED);
        }
        // 19041 63c5e, 6b97d, 6b9d9: zero inherits the last target. An
        // explicit target is legal only for a surface and cannot go back.
        let target = if requested == 0 {
            st.presents.target_qpc
        } else if st.consumer == ConsumerState::DwmBound && requested >= st.presents.target_qpc {
            requested
        } else {
            return Err(STATUS_INVALID_PARAMETER);
        };
        if st.presents.waiting.is_some() || st.presents.staged.is_some() {
            return Err(STATUS_UNSUCCESSFUL);
        }
        let update = snapshot(&st, target, discardable != 0, properties)?;
        let p = &mut st.presents;
        let revision = Arc::new(());
        let id = p.submitted.checked_add(1).ok_or(STATUS_INTEGER_OVERFLOW)?;
        let action = Action::Present {
            revision: Arc::downgrade(&revision),
            id,
            keep: keep != 0,
        };
        let token = Arc::new(Token {
            owner: Arc::clone(&owner),
            epoch: Arc::downgrade(&p.epoch),
            action: Mutex::new(Some(action)),
        });
        // Keep the manager locked through publication. Neither a failed
        // copyout nor a concurrent cancellation can roll back a newer QPC.
        // Our token pin must outlive the lock: Token::drop takes it again.
        let result = publish(&token, output, present_id, Some(id));
        if result.is_ok() {
            p.target_qpc = target;
            p.staged = Some((revision, update));
        }
        drop(st);
        result
    })())
}

/// 19041 CFlipManager::PresentCancel (6c220) sets the inherited target
/// time. Only DWM discards canceled presents (6b828). Local consumers see
/// the time through equal-target tail coalescing (6bb88).
pub unsafe extern "win64" fn NtFlipObjectPresentCancel(h: HANDLE, qpc: *const u64) -> NTSTATUS {
    status((|| {
        let owner = resolve_flip_handle(h, FLIP_PRODUCER_ACCESS)?;
        let target = if qpc.is_null() {
            0
        } else {
            read_guest_u64(qpc)?
        };
        let mut st = owner.lock();
        if !st.producer_connected || !local_consumer(&owner, &st) {
            return Err(STATUS_NOT_SUPPORTED);
        }
        st.presents.target_qpc = target;
        Ok(())
    })())
}

pub unsafe extern "win64" fn NtTokenManagerCreateFlipObjectReturnTokenHandle(
    h: HANDLE,
    bid: *const u64,
    output: *mut HANDLE,
) -> NTSTATUS {
    status((|| {
        if bid.is_null() || output.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let id = read_guest_u64(bid)?;
        let owner = resolve_flip_handle(h, FLIP_CONSUMER_ACCESS)?;
        // 26100.863 CreateWaitedConsumerReturnForConsumer (26f84)
        // captures the ID, not a reference to the current pool buffer.
        let token = Arc::new(Token {
            owner,
            epoch: Weak::new(),
            action: Mutex::new(Some(Action::Return { id })),
        });
        publish(&token, output, std::ptr::null_mut(), None)
    })())
}

pub(in crate::misc::win32u) struct PendingFlip {
    owner: Arc<FlipManagerInner>,
    epoch: Weak<()>,
    action: Option<Action>,
}

pub(in crate::misc::win32u) fn mark_pending(token: HANDLE, luid: u64) -> Status<PendingFlip> {
    let raw = handles::get(token).ok_or(STATUS_INVALID_HANDLE)?;
    let token = raw
        .as_any()
        .downcast_ref::<Token>()
        .ok_or(STATUS_OBJECT_TYPE_MISMATCH)?;
    let owner = &token.owner;
    let mut st = owner.lock();
    let mut slot = token.action.lock().unwrap_or_else(|e| e.into_inner());
    match slot.as_mut().ok_or(STATUS_UNSUCCESSFUL)? {
        Action::Present { revision, id, keep } => {
            if token.epoch.strong_count() == 0 || !local_consumer(owner, &st) {
                return Err(STATUS_UNSUCCESSFUL);
            }
            let p = &mut st.presents;
            if revision.strong_count() == 0
                || p.submitted.checked_add(1) != Some(*id)
                || p.waiting.is_some()
            {
                return Err(STATUS_UNSUCCESSFUL);
            }
            let (_, update) = p.staged.as_ref().ok_or(STATUS_UNSUCCESSFUL)?;
            for buf in update.buffers.values() {
                let b = lock_buf(buf);
                if b.adapter_luid != luid {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                kmt::check_flip_resource(&*b.shared_resource, luid)?;
            }
            if p.ready.len() >= 32
                || p.ready
                    .iter()
                    .chain([update])
                    .map(|u| u.commands.len() + u.properties.len())
                    .sum::<usize>()
                    > 64 * 1024 * 1024
            {
                return Err(STATUS_NO_MEMORY);
            }
            p.ready.try_reserve(1).map_err(|_| STATUS_NO_MEMORY)?;
            p.waiting = p.staged.take().map(|(_, u)| u);
            p.submitted = *id;
            if !*keep {
                clear_bindings(&mut st);
            }
        }
        Action::Return { .. } => {}
    }
    Ok(PendingFlip {
        owner: token.owner.clone(),
        epoch: token.epoch.clone(),
        action: slot.take(),
    })
}

impl PendingFlip {
    pub(in crate::misc::win32u) fn retired(&self) -> bool {
        match self.action {
            Some(Action::Return { .. }) => false,
            _ => self.epoch.strong_count() == 0,
        }
    }

    pub(in crate::misc::win32u) fn complete(mut self) {
        let mut st = self.owner.lock();
        if self.retired() {
            return;
        }
        let p = &mut st.presents;
        match self.action.take() {
            Some(Action::Present { .. }) => {
                let Some(mut update) = p.waiting.take() else {
                    return;
                };
                if p.ready.back().is_some_and(|tail| update.replaces(tail)) {
                    let mut tail = p.ready.pop_back().unwrap();
                    let base = p.ready.back().map(|u| &u.contents).unwrap_or(&p.contents);
                    update.inherit_bindings(&mut tail, base);
                }
                p.ready.push_back(update);
                self.owner.consumer_event.set();
            }
            Some(Action::Return { id }) => {
                // Complete (563a0) resolves the ID on the consumer at
                // fence completion, ignoring a missing resource.
                let _ = p.adjust(id, false);
            }
            _ => {}
        }
    }
}

impl Drop for PendingFlip {
    fn drop(&mut self) {
        if let Some(Action::Present { id, .. }) = &self.action {
            let mut st = self.owner.lock();
            if !self.retired() && st.presents.submitted == *id {
                st.presents.waiting = None;
            }
        }
    }
}

pub unsafe extern "win64" fn NtFlipObjectConsumerBeginProcessPresent(
    h: HANDLE,
    bytes: *mut u32,
    props: *mut u32,
) -> NTSTATUS {
    status((|| {
        if h.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        outputs(bytes as usize, 4, props as usize, 4)?;
        let owner = resolve_flip_handle(h, FLIP_CONSUMER_ACCESS)?;
        let mut st = owner.lock();
        let p = &mut st.presents;
        if p.active.is_some() {
            return Err(STATUS_UNSUCCESSFUL);
        }
        let update = p.ready.front().ok_or(STATUS_UNSUCCESSFUL)?;
        // 26100 ApplyIncrementalUpdate (24ac0/24b47 -> SetBoundBuffer 1f3ae)
        // acquires independent consumer usage refs when a content's bound
        // buffer changes; active update refs stay on update.used until
        // EndProcessPresent (1d070 -> 1d250/1d2a6).
        let mut added = HashMap::<u64, u32>::new();
        for (cid, next) in &update.contents {
            let Some((bid, next_buf)) = &next.bound else {
                continue;
            };
            let same = p
                .contents
                .get(cid)
                .filter(|old| Arc::ptr_eq(&old.generation, &next.generation))
                .and_then(|old| old.bound.as_ref())
                .is_some_and(|(_, old_buf)| Arc::ptr_eq(old_buf, next_buf));
            if !same {
                added.try_reserve(1).map_err(|_| STATUS_NO_MEMORY)?;
                *added.entry(*bid).or_default() += 1;
            }
        }
        for (&bid, &inc) in &added {
            let buf = &update.buffers[&bid];
            if lock_buf(buf).usage_refs.checked_add(inc).is_none() {
                return Err(STATUS_INTEGER_OVERFLOW);
            }
        }
        write_guest_u32(bytes, update.commands.len() as u32)?;
        write_guest_u32(props, update.properties.len() as u32)?;
        let mut update = p.ready.pop_front().unwrap();
        // ApplyIncrementalUpdate (26100.863, 24b7e) counts applied tag-4
        // commands, including clears. Snapshot identity survives producer
        // edits, and inherited deltas are counted only after coalescing.
        for content in update.contents.values() {
            if let (Some(_), Some(surface)) = (&content.delta, &content.surface) {
                super::super::surf74::notify_frame(&**surface);
            }
        }
        for (cid, old) in &p.contents {
            let Some((_, old_buf)) = &old.bound else {
                continue;
            };
            let still_bound = update
                .contents
                .get(cid)
                .filter(|next| Arc::ptr_eq(&old.generation, &next.generation))
                .and_then(|next| next.bound.as_ref())
                .is_some_and(|(_, next_buf)| Arc::ptr_eq(old_buf, next_buf));
            if !still_bound {
                lock_buf(old_buf).remove_usage_ref();
            }
        }
        p.buffers = std::mem::take(&mut update.buffers);
        p.contents = std::mem::take(&mut update.contents);
        for (bid, inc) in added {
            let mut b = lock_buf(&p.buffers[&bid]);
            for _ in 0..inc {
                b.add_usage_ref();
            }
        }
        p.active = Some(update);
        if p.ready.is_empty() {
            owner.consumer_event.reset();
        }
        Ok(())
    })())
}

pub unsafe extern "win64" fn NtFlipObjectConsumerAcquirePresent(
    h: HANDLE,
    bytes: u32,
    props: u32,
    commands: *mut u8,
    properties: *mut u8,
) -> NTSTATUS {
    status((|| {
        if (bytes > 0 && commands.is_null()) || (props > 0 && properties.is_null()) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let owner = resolve_flip_handle(h, FLIP_CONSUMER_ACCESS)?;
        let st = owner.lock();
        let update = st.presents.active.as_ref().ok_or(STATUS_UNSUCCESSFUL)?;
        if bytes as usize != update.commands.len() || props as usize != update.properties.len() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        outputs(
            commands as usize,
            bytes as usize,
            properties as usize,
            props as usize,
        )?;
        write_guest_bytes(commands, &update.commands)?;
        write_guest_bytes(properties, &update.properties)
    })())
}

pub unsafe extern "win64" fn NtFlipObjectConsumerEndProcessPresent(h: HANDLE) -> NTSTATUS {
    status(resolve_flip_handle(h, FLIP_CONSUMER_ACCESS).map(|owner| {
        owner.lock().presents.active = None;
    }))
}

pub unsafe extern "win64" fn NtFlipObjectConsumerQueryBufferInfo(
    h: HANDLE,
    bid: *const u64,
    luid: *mut u64,
    output: *mut HANDLE,
) -> NTSTATUS {
    status((|| {
        if h.is_null() || bid.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        outputs(luid as usize, 8, output as usize, 8)?;
        let owner = resolve_flip_handle(h, FLIP_CONSUMER_ACCESS)?;
        let id = read_guest_u64(bid)?;
        let st = owner.lock();
        let b = lock_buf(
            st.presents
                .buffers
                .get(&id)
                .ok_or(STATUS_INVALID_PARAMETER)?,
        );
        kmt::check_flip_resource(&*b.shared_resource, b.adapter_luid)?;
        write_guest_bytes(luid.cast(), &b.adapter_luid.to_le_bytes())?;
        let resource = handles::insert(b.shared_resource.clone());
        write_guest_handle(output, resource).inspect_err(|_| {
            handles::close(resource);
        })
    })())
}

pub unsafe extern "win64" fn NtFlipObjectConsumerAdjustUsageReference(
    h: HANDLE,
    bid: *const u64,
    add: u32,
) -> NTSTATUS {
    status((|| {
        if h.is_null() || bid.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let id = read_guest_u64(bid)?;
        let owner = resolve_flip_handle(h, FLIP_CONSUMER_ACCESS)?;
        let st = owner.lock();
        st.presents.adjust(id, add != 0)
    })())
}
