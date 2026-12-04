//! Dispatch-time checks run on the GPU because commands may populate a
//! shader table after recording. Keep one word in the allocator's upload
//! ring per dispatch. Its lifetime includes re-executions of the same list.
use super::StateObject;
use crate::metal::binding::UploadRing;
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
        "descriptor encoding",
        "private storage bounds",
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
    // GPU VA -> mapped CPU word. Pending owns this registration, removed
    // before the allocator can recycle any ring storage.
    live: BTreeMap<u64, *const u32>,
}
// Access serialized by Status. GPU completion is required before readback.
unsafe impl Send for Reports {}

#[derive(Default)]
pub(crate) struct Status(Mutex<Reports>);

pub(crate) struct Pending {
    _state: Arc<StateObject>,
    status: Arc<Status>,
    address: u64,
}

impl Status {
    pub(crate) fn begin(
        self: &Arc<Self>,
        ring: &mut UploadRing,
        state: Arc<StateObject>,
    ) -> Result<(u64, Pending), String> {
        let mut reports = self.0.lock().unwrap();
        describe(reports.completed)?;
        let (address, ptr) = ring.alloc(4, 4)?;
        if ptr.is_null() {
            return Err("native DispatchRays requires a mapped argument ring".into());
        }
        let word = ptr.cast::<u32>();
        // SAFETY: fresh aligned storage, mapped for this recording.
        unsafe { word.write(0) };
        if reports.live.contains_key(&address) {
            return Err("overlapping DispatchRays status word".into());
        }
        reports.live.insert(address, word);
        Ok((
            address,
            Pending {
                _state: state,
                status: self.clone(),
                address,
            },
        ))
    }

    /// # Safety
    /// All queues using this state must have completed. Do not submit another
    /// dispatch using it until the call returns.
    pub(crate) unsafe fn after_completion(&self) -> Result<(), String> {
        let reports = self.0.lock().unwrap();
        let mut bits = reports.completed;
        for &ptr in reports.live.values() {
            // SAFETY: Pending still owns the registration under this lock.
            bits |= unsafe { ptr.read_volatile() };
        }
        describe(bits)
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        let mut reports = self.status.0.lock().unwrap();
        let word = reports
            .live
            .remove(&self.address)
            .expect("registered DispatchRays");
        // SAFETY: allocator reset/drop requires GPU completion. Pending is
        // drained before its upload ring can be reset or recycled.
        let bits = unsafe { word.read_volatile() };
        reports.completed |= bits;
        if let Err(e) = describe(bits) {
            log::error!(target:"d3d","{e}");
        }
    }
}
