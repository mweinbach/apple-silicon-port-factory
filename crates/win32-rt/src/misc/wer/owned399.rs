//! Machine-store cleanup only has authority over single-file reports created
//! by this runtime. A report key, directory name or valid .wer file supplied
//! by the caller is not evidence of ownership.
use crate::kernel32::file::staging::{capture_creation, ChildStamp, Slot};
use std::collections::VecDeque;
use std::sync::Mutex;

const MAX_TRACKED: usize = 1024;
static REPORTS: Mutex<VecDeque<Report>> = Mutex::new(VecDeque::new());

#[derive(Clone)]
pub(in crate::misc) struct Report {
    name: String,
    stamp: ChildStamp,
}

impl Report {
    // Both producers use CREATE_NEW. Capture its descriptor before the guest
    // handle closes, rather than attributing a subsequent reopen to us.
    pub(in crate::misc) fn create(
        dir: &[u16],
        create: impl FnOnce() -> bool,
    ) -> Result<Option<Self>, u32> {
        let dir = String::from_utf16(dir).map_err(|_| crate::types::err::ERROR_INVALID_NAME)?;
        let name = format!(r"{dir}\Report.wer");
        let (ok, saved) = capture_creation(&name, create)?;
        if !ok {
            return Err(crate::teb::last_error());
        }
        Ok(saved.ok().and_then(|slot| slot.child_stamp()).map(|stamp| Self { name, stamp }))
    }

    pub(in crate::misc) fn publish(self) {
        let mut entries = REPORTS.lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|r| !r.name.eq_ignore_ascii_case(&self.name));
        if entries.len() == MAX_TRACKED {
            entries.pop_front();
        }
        entries.push_back(self);
    }

    fn remove(&self) -> bool {
        let Ok(slot) = Slot::destination(&self.name) else {
            // Sharing violations and byte locks are retryable.
            return false;
        };
        if slot.child_stamp() != Some(self.stamp) {
            return true; // retired, including a replacement with identical bytes
        }
        slot.inspect(|_, _| Ok(())).is_ok() && slot.remove_only_child(self.stamp).is_ok()
    }
}

pub(in crate::misc) fn purge_owned_machine_reports() {
    let Some(profile) = crate::process::get_env("ALLUSERSPROFILE") else { return };
    let base = profile.trim_end_matches(['\\', '/']);
    if base.len() > 32767 || base.as_bytes().get(1..3) != Some(b":\\") {
        return;
    }
    let roots = ["ReportQueue", "ReportArchive"].map(|kind| {
        format!(r"{base}\Microsoft\Windows\WER\{kind}")
    });
    // Never take a filesystem lock under the ownership table lock.
    let snapshot = REPORTS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for report in snapshot {
        let Some(store) = report.name.rsplitn(3, '\\').nth(2) else { continue };
        if !roots.iter().any(|root| root.eq_ignore_ascii_case(store))
            || crate::path::fixed_mount_root(&report.name).is_none()
            || crate::kernel32::file::guest_dos_target(report.name.clone()) != report.name
        {
            continue;
        }
        if report.remove() {
            REPORTS.lock().unwrap_or_else(|e| e.into_inner())
                .retain(|r| r.stamp != report.stamp || r.name != report.name);
        }
    }
}
