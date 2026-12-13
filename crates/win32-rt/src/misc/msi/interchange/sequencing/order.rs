// SPDX-License-Identifier: LGPL-2.1-or-later
//! Windows Installer patch sequencing. Legacy patch order, minor upgrades,
//! small-update families and supersedence follow the documented sequence.
//! https://learn.microsoft.com/windows/win32/msi/sequencing-patches

use super::*;
use std::collections::BTreeSet;

type Membership<'a> = BTreeMap<&'a str, &'a Family>;

fn membership<'a>(patch: &'a Patch, product: &str) -> Membership<'a> {
    let mut selected = Membership::new();
    for row in &patch.families {
        match row.product.as_deref() {
            // Product-specific rows take precedence over the null default.
            Some(code) if code == product => {
                selected.insert(&row.name, row);
            }
            None => {
                selected.entry(&row.name).or_insert(row);
            }
            _ => {}
        }
    }
    selected
}

// A patch can occur in several families. Build the partial order from
// consecutive sequence levels within each family, then take a stable
// topological ordering. Equal numeric versions impose no dependency.
fn sort_small(indices: &[usize], families: &[Membership<'_>]) -> MsiResult<Vec<usize>> {
    #[derive(Default)]
    struct Pending {
        earlier_levels: usize,
        levels: Vec<usize>,
    }
    struct Level {
        remaining: usize,
        successors: Vec<usize>,
    }

    let mut sequences = BTreeMap::<&str, BTreeMap<[u16; 4], Vec<usize>>>::new();
    let mut graph = BTreeMap::<usize, Pending>::new();
    for &i in indices {
        graph.entry(i).or_default();
        for (family, row) in &families[i] {
            sequences
                .entry(family)
                .or_default()
                .entry(row.sequence.parts)
                .or_default()
                .push(i);
        }
    }
    // Count completion once per family level. If N patches share each of
    // two consecutive sequence numbers, their dependency takes 2N entries
    // instead of N² edges. A patch can participate in several such levels.
    let mut budget = IMPORT_BUDGET;
    let mut levels = Vec::new();
    for family in sequences.into_values() {
        let mut next: Option<Vec<usize>> = None;
        for group in family.into_values().rev() {
            if let Some(successors) = next {
                let cost = size_of::<Level>() + (group.len() + successors.len()) * size_of::<usize>();
                budget = budget.checked_sub(cost).ok_or(ERROR_OUTOFMEMORY)?;
                for &i in &group {
                    graph
                        .get_mut(&i)
                        .ok_or(ERROR_PATCH_NO_SEQUENCE)?
                        .levels
                        .push(levels.len());
                }
                for i in &successors {
                    graph.get_mut(i).ok_or(ERROR_PATCH_NO_SEQUENCE)?.earlier_levels += 1;
                }
                levels.push(Level {
                    remaining: group.len(),
                    successors,
                });
            }
            next = Some(group);
        }
    }
    let mut available = graph
        .iter()
        .filter_map(|(&i, node)| (node.earlier_levels == 0).then_some(i))
        .collect::<BTreeSet<_>>();
    let mut result = Vec::new();
    while let Some(i) = available.pop_first() {
        result.push(i);
        let node = graph.remove(&i).ok_or(ERROR_PATCH_NO_SEQUENCE)?;
        for index in node.levels {
            let level = &mut levels[index];
            level.remaining -= 1;
            if level.remaining != 0 {
                continue;
            }
            for child in &level.successors {
                let pending = graph.get_mut(child).ok_or(ERROR_PATCH_NO_SEQUENCE)?;
                pending.earlier_levels -= 1;
                if pending.earlier_levels == 0 {
                    available.insert(*child);
                }
            }
        }
    }
    if !graph.is_empty() {
        return Err(ERROR_PATCH_NO_SEQUENCE);
    }
    Ok(result)
}

struct Stage {
    product: Product,
    upgrade: Option<usize>,
    updates: Vec<usize>,
}

type Replacements<'a> = HashMap<&'a str, [u16; 4]>;

fn collect<'a>(members: &Membership<'a>, newer: &mut Replacements<'a>) {
    for (&name, row) in members.iter().filter(|(_, r)| r.supersede) {
        let current = newer.entry(name).or_insert(row.sequence.parts);
        *current = (*current).max(row.sequence.parts);
    }
}

fn superseded(members: &Membership<'_>, newer: &Replacements<'_>) -> bool {
    // Every family must be accounted for, and the replacing sequence must
    // be strictly higher. Matching a single family does not remove a patch.
    !members.is_empty()
        && members.iter().all(|(name, row)| {
            newer
                .get(name)
                .is_some_and(|version| *version > row.sequence.parts)
        })
}

fn eliminate(stages: &mut [Stage], families: &[Membership<'_>]) {
    let mut newer = Replacements::new();
    let mut upgrades = Replacements::new();
    // Eliminate superseded updates before graph sorting. Dependencies among
    // patches no longer in the sequence cannot cause a false cycle.
    for stage in stages.iter_mut().rev() {
        for &i in &stage.updates {
            collect(&families[i], &mut newer);
        }
        stage.updates.retain(|&i| !superseded(&families[i], &newer));
        if let Some(i) = stage.upgrade {
            // A small update may supersede only other small updates.
            if superseded(&families[i], &upgrades) {
                stage.upgrade = None;
            } else {
                collect(&families[i], &mut newer);
                collect(&families[i], &mut upgrades);
            }
        }
    }
}

pub(super) fn sequence(
    base: &Product,
    patches: &[Patch],
    installed: usize,
    output: &mut [Position],
) -> MsiResult<()> {
    if installed.checked_add(output.len()) != Some(patches.len()) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut seen = HashMap::new();
    let mut legacy = Vec::new();
    let mut sequenced = Vec::new();
    let mut obsolete = HashSet::new();
    for (index, patch) in patches.iter().enumerate() {
        if let Some(earlier) = seen.insert(&patch.id, index) {
            if patches[earlier] != *patch {
                return Err(ERROR_PATCH_NO_SEQUENCE);
            }
            continue;
        }
        if patch.families.is_empty() || patch.targets.iter().all(|t| t.updated_code.is_some()) {
            if patch.families.is_empty() && patch.products.contains(&base.code) {
                obsolete.extend(patch.obsolete.iter());
            }
            legacy.push(index);
        } else {
            sequenced.push(index);
        }
    }
    let mut current = base.clone();
    let mut rtm = base.clone();
    let mut legacy_order = Vec::new();
    let mut major_prefix = 0;
    let mut positions = vec![Position::excluded(ERROR_SUCCESS); patches.len()];
    let mut next = 0;
    let mut selected = |i: usize, positions: &mut [Position]| {
        if i >= installed {
            positions[i].order = next;
            next += 1;
        }
    };
    // Registered patches precede new patches in input order. Only legacy
    // patches can obsolete one another via PID_REVNUMBER.
    for i in legacy {
        let patch = &patches[i];
        if patch.families.is_empty() && obsolete.contains(&patch.id) {
            continue;
        }
        if let Some(product) = patch.effect(&current)? {
            legacy_order.push(i);
            if current.code != product.code {
                // A major upgrade becomes the baseline for subsequent
                // MinorUpdateTargetRTM patches.
                major_prefix = legacy_order.len();
                rtm = product.clone();
            }
            current = product;
        } else {
            positions[i].status = ERROR_PATCH_TARGET_NOT_FOUND;
        }
    }
    let families: Vec<_> = patches.iter().map(|p| membership(p, &current.code)).collect();
    let mut upgrades = Vec::new();
    let mut small = Vec::new();
    for i in sequenced {
        let patch = &patches[i];
        if !patch.products.contains(&current.code) {
            positions[i].status = ERROR_PATCH_TARGET_NOT_FOUND;
            continue;
        }
        let mut outcomes = patch
            .targets
            .iter()
            .filter(|t| t.code == current.code || t.validation & validation::PRODUCT == 0)
            .map(|t| {
                (
                    t.updated_code.as_deref(),
                    t.updated_version.as_ref().map(Version::product),
                )
            });
        let Some(first) = outcomes.next() else {
            positions[i].status = ERROR_PATCH_TARGET_NOT_FOUND;
            continue;
        };
        if first.0.is_some() || outcomes.any(|other| other != first) {
            log::warn!("MSI patch sequencing cannot select a unique upgrade version");
            return Err(ERROR_PATCH_NO_SEQUENCE);
        }
        if let Some(version) = first.1 {
            upgrades.push((version, i));
        } else {
            small.push(i);
        }
    }
    upgrades.sort_unstable();
    let mut stages = vec![Stage {
        product: current.clone(),
        upgrade: None,
        updates: Vec::new(),
    }];
    for (_, i) in upgrades {
        let patch = &patches[i];
        let target = if patch.targets_rtm {
            &rtm
        } else {
            &stages.last().ok_or(ERROR_PATCH_NO_SEQUENCE)?.product
        };
        if let Some(product) = patch.effect(target)? {
            if patch.targets_rtm {
                legacy_order.truncate(major_prefix);
                current = rtm.clone();
                stages.clear();
            }
            stages.push(Stage {
                product,
                upgrade: Some(i),
                updates: Vec::new(),
            });
        } else {
            positions[i].status = ERROR_PATCH_TARGET_NOT_FOUND;
        }
    }
    // Assign each small update to the highest applicable product version.
    for i in small {
        let mut assigned = false;
        for stage in stages.iter_mut().rev() {
            if let Some(result) = patches[i].effect(&stage.product)? {
                if result != stage.product {
                    // A change to language or upgrade identity may alter the
                    // applicability of another update in this same stage.
                    log::warn!("MSI patch sequencing cannot order an identity-changing small update");
                    return Err(ERROR_PATCH_NO_SEQUENCE);
                }
                stage.updates.push(i);
                assigned = true;
                break;
            }
        }
        if !assigned {
            positions[i].status = ERROR_PATCH_TARGET_NOT_FOUND;
        }
    }
    for i in legacy_order {
        selected(i, &mut positions);
    }
    eliminate(&mut stages, &families);
    let mut ordered = Vec::new();
    for stage in stages {
        ordered.extend(stage.upgrade);
        ordered.extend(sort_small(&stage.updates, &families)?);
    }
    for i in ordered {
        // Recheck after removing superseded patches. Removal of an upgrade
        // can leave an otherwise eligible successor without its prerequisite.
        current = patches[i].effect(&current)?.ok_or(ERROR_PATCH_NO_SEQUENCE)?;
        selected(i, &mut positions);
    }
    output.clone_from_slice(&positions[installed..]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_sequence_levels_share_ordering_across_large_families() {
        let rows = |sequence: &str| {
            (0..9)
                .map(|n| Family::new(&format!("Family{n}"), None, sequence, 0).unwrap())
                .collect::<Vec<_>>()
        };
        let low = rows("1.0");
        let high = rows("2.0");
        let indices = (0..MAX_ENTRIES).collect::<Vec<_>>();
        let families = indices
            .iter()
            .map(|&i| {
                let level = if i % 2 == 0 { &high } else { &low };
                level.iter().map(|row| (row.name.as_str(), row)).collect()
            })
            .collect::<Vec<Membership<'_>>>();
        // Stable within a level, and all nine families require every odd
        // member to complete before the first even member can be selected.
        let expected = (1..MAX_ENTRIES)
            .step_by(2)
            .chain((0..MAX_ENTRIES).step_by(2))
            .collect::<Vec<_>>();
        assert_eq!(sort_small(&indices, &families).unwrap(), expected);
    }
}
