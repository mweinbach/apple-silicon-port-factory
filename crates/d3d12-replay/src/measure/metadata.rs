use super::*;
use objc2_foundation::NSProcessInfo;
use objc2_metal::MTLDevice;
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) fn conditions() -> Value {
    let process = NSProcessInfo::processInfo();
    json!({
        "unix_ms": SystemTime::now().duration_since(UNIX_EPOCH).ok().map(|t| t.as_millis() as u64),
        "thermal_state": process.thermalState().0,
        "low_power_mode": process.isLowPowerModeEnabled(),
    })
}

pub(super) fn host() -> Result<Value, String> {
    let d = d3d12_metal::metal::device().ok_or("no Metal 4 device")?;
    let binary =
        std::env::current_exe().and_then(std::fs::read).map_err(|e| format!("hashing runner: {e}"))?;
    Ok(json!({
        "device": dxil_metal::pso_cache::device_identity(&d.dev),
        "registry_id": format!("{:016x}", d.dev.registryID()),
        "architecture": std::env::consts::ARCH,
        "executable_hash": hash(&binary),
        "debug_assertions": cfg!(debug_assertions),
        "MTL_DEBUG_LAYER": std::env::var("MTL_DEBUG_LAYER").ok(),
        "MTL_SHADER_VALIDATION": std::env::var("MTL_SHADER_VALIDATION").ok(),
        "before": conditions(),
    }))
}

pub(super) fn capture(s: &Snapshot) -> Result<Value, String> {
    let id = &s.identity;
    let opts = &id.scheduling;
    let resources = s
        .resources
        .iter()
        .map(|r| {
            json!({
                "bytes": r.before.len(),
                "before_hash": hash(&r.before),
                "expected_hash": hash(&r.after),
                "changed_bytes": r.before.iter().zip(&r.after).filter(|(a,b)| a != b).count(),
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "format": "PFCDSP v1",
        "snapshot_hash": hash(&s.encode()?),
        "recipe": hex(id.recipe), "shader": hex(id.shader), "device_key": hex(id.device_key),
        "device": id.device, "dispatch_index": id.dispatch_index,
        "dxil_hash": hash(&s.dxil), "root_signature_hash": hash(&s.root_signature),
        "groups": s.groups, "threads": s.kernel.threads,
        "pin_tg": id.pin_tg, "immutable": id.immutable,
        "specialization_generation": id.specialization_generation,
        "scheduling": {
            "forward_progress": opts.forward_progress.map(|v| format!("{v:?}")),
            "contention_relief": opts.contention_relief.map(|v| format!("{v:?}")),
            "optimize_for_persistent_kernel": opts.optimize_for_persistent_kernel,
        },
        "resources": resources,
    }))
}
