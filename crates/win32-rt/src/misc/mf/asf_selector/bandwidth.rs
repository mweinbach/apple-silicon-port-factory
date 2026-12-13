//! The profile states the available bit rates, but does not specify a
//! unique ordering for independent variable-rate outputs. Build an ascending
//! ladder, upgrading by profile priority then by the smallest added rate.
//! Each step chooses valid records. Never interpolate between encodings.

use super::*;

pub(super) struct Step {
    pub members: u128,
    pub clean: u128,
    pub rate: u32,
}

struct Ladder {
    priority: usize,
    records: Vec<(u32, u128)>,
    current: usize,
}

impl Selector {
    fn cost(&self, members: u128, flags: u32) -> Hr<u32> {
        self.tracks
            .iter()
            .filter(|t| t.mask & members != 0)
            .try_fold(0u32, |total, track| {
                // In the absence of an explicit clean-point bitrate, retain the
                // full rate as a conservative bound for a manual thinned output.
                let rate = if flags & USE_AVERAGE != 0 {
                    track.average
                } else {
                    track.maximum.or(track.average)
                }
                .ok_or(MF_E_ATTRIBUTENOTFOUND)?;
                total.checked_add(rate).ok_or(E_INVALIDARG)
            })
    }

    pub(super) fn steps(&self, options: &Options) -> Hr<Vec<Step>> {
        let mut chosen = 0u128;
        let mut clean = 0u128;
        let mut ladders = Vec::new();
        for (index, output) in self.outputs.iter().enumerate() {
            if options.selection[index] == OFF {
                continue;
            }
            let mut eligible = output.members;
            for &i in &output.exclusions {
                if let Some(record) = options.record[i] {
                    let e = &self.exclusions[i];
                    eligible &= !e.members | e.records[record];
                }
            }
            if eligible == 0 {
                return Err(MF_E_INVALIDREQUEST);
            }
            if options.selection[index] == CLEAN {
                clean |= eligible;
            }
            let mut variable = 0u128;
            for &i in &output.exclusions {
                let e = &self.exclusions[i];
                if options.record[i].is_some() || e.members & eligible == 0 {
                    continue;
                }
                // Independent bit-rate groups may be nested under a
                // selected language or presentation record. Overlapping
                // automatic bit-rate constraints need an explicit choice.
                let active = e.members & eligible;
                if active & variable != 0 {
                    log::warn!(
                        "IMFASFStreamSelector: overlapping automatic bitrate exclusions on output {index} require a manual selection"
                    );
                    return Err(MF_E_UNSUPPORTED_REPRESENTATION);
                }
                variable |= active;
                let mut records = Vec::new();
                for &record in &e.records {
                    let members = record & eligible;
                    if members != 0 {
                        records.push((self.cost(members, options.flags)?, members));
                    }
                }
                records.sort_by_key(|&(rate, _)| rate);
                records.dedup_by_key(|record| record.0);
                chosen |= records[0].1;
                let priority = self
                    .tracks
                    .iter()
                    .filter(|track| track.mask & active != 0)
                    .map(|track| track.priority)
                    .min()
                    .unwrap_or(usize::MAX);
                ladders.push(Ladder {
                    priority,
                    records,
                    current: 0,
                });
            }
            chosen |= eligible & !variable;
        }
        if chosen & self.mandatory != self.mandatory {
            return Err(MF_E_INVALIDREQUEST);
        }
        let mut steps = Vec::new();
        loop {
            steps.push(Step {
                members: chosen,
                rate: self.cost(chosen, options.flags)?,
                clean,
            });
            let next = ladders
                .iter_mut()
                .filter(|l| l.current + 1 < l.records.len())
                .min_by_key(|l| {
                    (
                        l.priority,
                        l.records[l.current + 1].0 - l.records[l.current].0,
                    )
                });
            let Some(next) = next else {
                break;
            };
            chosen &= !next.records[next.current].1;
            next.current += 1;
            chosen |= next.records[next.current].1;
        }
        Ok(steps)
    }
}
