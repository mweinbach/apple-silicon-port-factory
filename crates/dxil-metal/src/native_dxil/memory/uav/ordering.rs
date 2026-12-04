//! A globally coherent view extends visibility. Neither an interlocked
//! operation nor a group/shared fence publishes unrelated UAV data across
//! groups. Admit mixed data and ticket protocols only with explicit ordering.
use super::super::barrier;
use crate::native_dxil::{bindings::Plan, ir::*, unsupported, Result};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct Pending {
    publish: bool,
    observe: bool,
}

impl Pending {
    fn union(self, other: Self) -> Self {
        Self {
            publish: self.publish || other.publish,
            observe: self.observe || other.observe,
        }
    }
}

pub(in crate::native_dxil) fn verify_publication(ir: &Shader, plan: &Plan) -> Result<()> {
    // A hidden counter can signal even when the data uses ordinary loads.
    if !plan.access.iter().any(|r| r.atomic || r.counter) {
        return Ok(());
    }
    let coherent = |i: &Inst| plan.access[plan.handles[&i.args[0]]].globally_coherent;
    // Another lane can write the data before this lane signals completion.
    // Require an explicit device publication point on every path to such
    // a signal, even on paths without a local write. A subsequent coherent
    // write invalidates the proof. Union at joins, including loop backedges.
    let stores = ir.blocks.iter().flat_map(|b| &b.code).any(|i| {
        matches!(
            i.op,
            Op::Dx {
                opcode: 67 | 69 | 140,
                ..
            }
        ) && coherent(i)
    });
    let mut incoming = vec![None; ir.blocks.len()];
    incoming[0] = Some(Pending {
        publish: stores,
        observe: false,
    });
    let mut work = vec![0];
    while let Some(b) = work.pop() {
        let mut pending = incoming[b].unwrap();
        for i in &ir.blocks[b].code {
            let Op::Dx { opcode, .. } = i.op else {
                continue;
            };
            match opcode {
                80 | 244 | 245 if barrier::covers_device_uavs(ir, i, opcode)? => {
                    pending = Pending::default();
                }
                67 | 69 | 140 if coherent(i) => pending.publish = true,
                70 | 78 | 79 => {
                    if pending.publish {
                        return Err(unsupported("coherent UAV publication needs a device-scope UAV fence before the interlocked update").at(i.loc));
                    }
                    if !coherent(i) {
                        return Err(unsupported(
                            "unproved mixed coherent UAV and noncoherent interlocked access",
                        )
                        .at(i.loc));
                    }
                    pending.observe = true;
                }
                66 | 68 | 139 if coherent(i) && pending.observe => {
                    return Err(unsupported("coherent UAV observation needs a device-scope UAV fence after the interlocked update").at(i.loc));
                }
                _ => {}
            }
        }
        for next in ir.blocks[b].exit.targets() {
            let merged = incoming[next].unwrap_or_default().union(pending);
            if incoming[next] != Some(merged) {
                incoming[next] = Some(merged);
                work.push(next);
            }
        }
    }
    for a in &plan.access {
        a.check_uav_requirements()?;
    }
    Ok(())
}
