//! Keep the submission and diagnostic record in the command allocator. The
//! queue fills it once before commit. Completion or allocator recycling retires
//! the ticket. A recycled address cannot authorize an older closed recording.
use super::{DispatchRaysDesc, StateObject};
use crate::metal::binding::UploadRing;
use crate::metal::cmdlist::DescriptorBindings;
use dxil_metal::native_dxil::ray::abi::Admission;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// Bit assignments match PFFault in the native dispatch kernel.
fn describe(bits: u32) -> Result<(), String> {
    if bits == 0 {
        return Ok(());
    }
    let labels = [
        "shader table bounds",
        "shader identifier or table kind",
        "short local root",
        "short payload",
        "trace recursion limit",
        "ray flags",
        "hit attributes",
        "descriptor encoding or backing",
        "private storage bounds",
        "missing queue admission",
    ];
    let faults = labels
        .iter()
        .enumerate()
        .filter_map(|(i, s)| (bits & (1 << i) != 0).then_some(*s))
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!(
        "native DispatchRays GPU fault {bits:#x} ({faults})"
    ))
}

#[derive(Default)]
struct Reports {
    completed: u32,
    next: u64,
    live: BTreeMap<u64, *mut Admission>,
}
// Access is serialized by Status. Only the owning allocator or a queue
// completion retires a pointer. Both outlive its mapped storage use.
unsafe impl Send for Reports {}

#[derive(Default)]
pub(crate) struct Status(Mutex<Reports>);

#[derive(Clone)]
struct Ticket {
    status: Arc<Status>,
    id: u64,
}

pub(crate) struct Pending {
    _state: Arc<StateObject>,
    ticket: Ticket,
}

pub(crate) struct DispatchCheck {
    pub(crate) desc: DispatchRaysDesc,
    pub(crate) local_addresses: bool,
    pub(crate) heaps: DescriptorBindings,
    ticket: Ticket,
}

/// Retire on the observed GPU barrier or with the timeline hold. Only
/// accepted batches own these tickets.
pub(crate) struct Completion(Ticket);

impl Status {
    pub(crate) fn begin(
        self: &Arc<Self>,
        ring: &mut UploadRing,
        state: Arc<StateObject>,
        desc: DispatchRaysDesc,
        local_addresses: bool,
        heaps: DescriptorBindings,
    ) -> Result<(u64, DispatchCheck), String> {
        let mut reports = self.0.lock().unwrap();
        describe(reports.completed)?;
        let id = reports.next;
        reports.next = id.checked_add(1).ok_or("ray ticket overflow")?;
        let (address, ptr) = ring.alloc(size_of::<Admission>(), align_of::<Admission>())?;
        if ptr.is_null() {
            return Err("native DispatchRays requires a mapped argument ring".into());
        }
        let ptr = ptr.cast::<Admission>();
        // SAFETY: fresh aligned storage retained by this allocator.
        unsafe { ptr.write(Admission::default()) };
        reports.live.insert(id, ptr);
        let ticket = Ticket {
            status: self.clone(),
            id,
        };
        ring.rt_dispatches.push(Pending {
            _state: state,
            ticket: ticket.clone(),
        });
        Ok((
            address,
            DispatchCheck {
                desc,
                local_addresses,
                heaps,
                ticket,
            },
        ))
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        let reports = self.0.lock().unwrap();
        describe(reports.completed)?;
        if !reports.live.is_empty() {
            return Err(format!(
                "{} native DispatchRays records still pending queue collection or allocator reset",
                reports.live.len()
            ));
        }
        Ok(())
    }
}

impl DispatchCheck {
    pub(crate) fn publish(&self, record: Admission) -> Result<(), String> {
        let reports = self.ticket.status.0.lock().unwrap();
        describe(reports.completed)?;
        let &ptr = reports
            .live
            .get(&self.ticket.id)
            .ok_or("native ray allocator already reset")?;
        // SAFETY: the queue has claimed this recording for its only commit.
        // A rejected batch may republish before retrying. The allocator
        // removes its registration under this lock before recycling storage.
        unsafe { ptr.write(record) };
        Ok(())
    }

    pub(crate) fn completion(&self) -> Completion {
        Completion(self.ticket.clone())
    }
}

impl Ticket {
    fn retire(&self) -> Option<u32> {
        let mut reports = self.status.0.lock().unwrap();
        let ptr = reports.live.remove(&self.id)?;
        // SAFETY: either the GPU finished this batch, or the allocator is
        // resetting/dropping, which requires GPU completion. A failed or
        // abandoned recording has no GPU writer.
        let bits = unsafe { ptr.cast::<u32>().read_volatile() };
        reports.completed |= bits;
        drop(reports);
        if let Err(e) = describe(bits) {
            log::error!(target:"d3d","{e}");
        }
        Some(bits)
    }
}

impl Completion {
    /// Check just this submitted dispatch, independent of other live or
    /// completed work using the same state object. The GPU must be finished.
    pub(crate) fn check(&self) -> Result<(), String> {
        describe(
            self.0
                .retire()
                .ok_or("native ray diagnostic retired before completion")?,
        )
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.ticket.retire();
    }
}

impl Drop for Completion {
    fn drop(&mut self) {
        self.0.retire();
    }
}
