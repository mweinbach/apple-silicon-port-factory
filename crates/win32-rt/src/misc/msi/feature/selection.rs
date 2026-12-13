//! Feature selection during CostFinalize, adapted from Wine 12.0-rc2
//! dlls/msi/action.c (Copyright 2004-2005 Aric Stewart and 2002-2005
//! Mike McCormack for CodeWeavers). LGPL-2.1-or-later.
//! Component and file lists use the order and least-cost rules in
//! Microsoft Learn's ADDLOCAL, COMPADDLOCAL and FILEADDLOCAL documentation.
use super::*;

const OVERRIDES: [&str; 12] = [
    "ADDLOCAL",
    "REMOVE",
    "ADDSOURCE",
    "ADDDEFAULT",
    "REINSTALL",
    "ADVERTISE",
    "COMPADDLOCAL",
    "COMPADDSOURCE",
    "COMPADDDEFAULT",
    "FILEADDLOCAL",
    "FILEADDSOURCE",
    "FILEADDDEFAULT",
];

impl Component {
    pub(super) fn install_action(&self, requested: INSTALLSTATE) -> INSTALLSTATE {
        if !matches!(requested, INSTALLSTATE_LOCAL | INSTALLSTATE_SOURCE) {
            requested
        } else if self.compressed {
            INSTALLSTATE_LOCAL
        } else if self.attrs & OPTIONAL != 0 {
            requested
        } else if self.attrs & SOURCE_ONLY != 0 {
            INSTALLSTATE_SOURCE
        } else {
            INSTALLSTATE_LOCAL
        }
    }
}

impl Plan {
    pub(super) fn effective_action(
        &self,
        feature: &Feature,
        requested: INSTALLSTATE,
    ) -> INSTALLSTATE {
        if requested == INSTALLSTATE_SOURCE
            && feature.components.iter().any(|&i| {
                let c = &self.components[i];
                c.enabled && c.compressed
            })
        {
            INSTALLSTATE_LOCAL
        } else {
            requested
        }
    }

    // ADVERTISE affects both a named parent and its children. A child
    // that cannot advertise stays absent. A separately selected root or
    // required ancestor that cannot advertise installs at its default location.
    fn advertise(&mut self, names: &HashSet<&str>, all: bool) {
        let mut inherited = vec![false; self.features.len()];
        for &id in &self.order {
            let f = &mut self.features[id];
            let parent = f.parent.is_some_and(|p| inherited[p]);
            if f.level <= 0 || !(parent || all || names.contains(f.name.as_str())) {
                continue;
            }
            inherited[id] = f.can_advertise();
            f.property_request = Some(if inherited[id] {
                INSTALLSTATE_ADVERTISED
            } else if parent {
                INSTALLSTATE_ABSENT
            } else {
                f.placement()
            });
        }
    }

    // The Feature table requires ancestors of an installed child to be
    // installed. A reverse topological pass handles deep packages without
    // recursive calls, keeping explicit parent requests in preference.
    fn select_ancestors(&mut self) {
        for &id in self.order.iter().rev() {
            let f = &self.features[id];
            let (Some(parent), Some(action)) = (f.parent, f.property_request) else {
                continue;
            };
            if !matches!(
                action,
                INSTALLSTATE_LOCAL | INSTALLSTATE_SOURCE | INSTALLSTATE_ADVERTISED
            ) {
                continue;
            }
            let parent = &mut self.features[parent];
            if parent.level > 0 && parent.property_request.is_none() {
                parent.property_request = Some(
                    if action == INSTALLSTATE_ADVERTISED && parent.can_advertise() {
                        INSTALLSTATE_ADVERTISED
                    } else {
                        parent.placement()
                    },
                );
            }
        }
    }

    pub(super) fn projected_cost(&self, feature: &Feature, requested: INSTALLSTATE) -> Result<i64, u32> {
        let action = self.effective_action(feature, requested);
        let mut cost = 0i64;
        for &id in &feature.components {
            let c = &self.components[id];
            let units = c.required_units(c.install_action(action))?;
            cost = cost
                .checked_add(i64::from(units))
                .ok_or(ERROR_FUNCTION_FAILED)?;
        }
        Ok(cost)
    }

    fn select_for_components(&mut self, key: &str, names: &HashSet<&str>) -> Result<(), u32> {
        // Multiple matching files can belong to one component. Rank each
        // linked feature at most once per property, breaking ties by row.
        let by_file = key.starts_with("FILE");
        let mut ranked = HashMap::new();
        for c in &self.components {
            if !c.enabled {
                continue;
            }
            let matched = if by_file {
                c.files.iter().any(|file| names.contains(file.id.as_str()))
            } else {
                c.guid.as_deref().is_some_and(|guid| names.contains(guid))
            };
            if !matched {
                continue;
            }
            let mut best = None;
            for &id in &c.features {
                let feature = &self.features[id];
                if feature.level <= 0 {
                    continue;
                }
                let request = match key {
                    "COMPADDLOCAL" | "FILEADDLOCAL" => INSTALLSTATE_LOCAL,
                    "COMPADDSOURCE" | "FILEADDSOURCE" => INSTALLSTATE_SOURCE,
                    _ => feature.placement(),
                };
                let cost = match ranked.entry(id) {
                    std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        *entry.insert(self.projected_cost(feature, request)?)
                    }
                };
                let candidate = (cost, id, request);
                if best.is_none_or(|prior| candidate < prior) {
                    best = Some(candidate);
                }
            }
            if let Some((_, id, state)) = best {
                self.features[id].property_request = Some(state);
            }
        }
        Ok(())
    }
}

pub(super) fn clear_preselection(inst: &mut MsiInstall) {
    if inst.feature_plan.set_preselected && number(inst, "Preselected", 0) == 1 {
        inst.properties.remove("Preselected");
    }
    inst.feature_plan.set_preselected = false;
}

pub(super) fn conditions(inst: &mut MsiInstall) -> Result<(), u32> {
    clear_preselection(inst);
    for feature in &mut inst.feature_plan.features {
        feature.level = feature.base_level;
        feature.property_request = None;
    }
    // The Component table's Transitive bit makes an installed component
    // eligible for conditional removal on a reinstall of its owning feature.
    // A previously installed nontransitive component remains enabled.
    const TRANSITIVE: u32 = 0x40;
    let list = inst.properties.get("REINSTALL").map_or("", String::as_str);
    let all = list.eq_ignore_ascii_case("ALL");
    let reinstall: HashSet<_> = list.split(',').collect();
    for id in 0..inst.feature_plan.components.len() {
        let component = &inst.feature_plan.components[id];
        let installed = matches!(
            component.state.installed,
            INSTALLSTATE_LOCAL | INSTALLSTATE_SOURCE
        );
        let recheck = component.attrs & TRANSITIVE != 0
            && (all
                || component
                    .features
                    .iter()
                    .any(|&f| reinstall.contains(inst.feature_plan.features[f].name.as_str())));
        let enabled = if installed && !recheck {
            true
        } else {
            match condition::evaluate(inst, &component.condition) {
                MSICONDITION_FALSE => false,
                MSICONDITION_ERROR => return Err(ERROR_FUNCTION_FAILED),
                _ => true,
            }
        };
        let c = &mut inst.feature_plan.components[id];
        c.transitive_removal = installed && !enabled;
        c.enabled = enabled || installed;
        if !c.enabled {
            c.state.action = INSTALLSTATE_UNKNOWN;
        }
    }
    if OVERRIDES
        .iter()
        .any(|key| inst.properties.get(*key).is_some_and(|s| !s.is_empty()))
    {
        inst.feature_plan.set_preselected = number(inst, "Preselected", 0) != 1;
        inst.properties.insert("Preselected".into(), "1".into());
        return Ok(());
    }

    // Evaluating a condition can query the feature plan. Do not hold the
    // database lock while evaluating package-controlled expressions.
    let conditions: Vec<_> = {
        let db = inst.db.lock().unwrap_or_else(|e| e.into_inner());
        let mut list = Vec::new();
        for row in rows(&db, "Condition") {
            let name = row.required("Feature_")?;
            let Some(&id) = inst.feature_plan.feature_ids.get(name) else {
                continue;
            };
            let level = row.number("Level").ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
            let expr = row.text("Condition").unwrap_or_default().to_owned();
            list.push((id, level, expr));
        }
        list
    };
    for (id, level, expression) in conditions {
        match condition::evaluate(inst, &expression) {
            MSICONDITION_TRUE => inst.feature_plan.features[id].level = level,
            MSICONDITION_ERROR => return Err(ERROR_FUNCTION_FAILED),
            _ => (),
        }
    }
    Ok(())
}

pub(super) fn overrides(inst: &mut MsiInstall) -> Result<(), u32> {
    for key in OVERRIDES {
        let Some(list) = inst.properties.get(key).filter(|s| !s.is_empty()) else {
            continue;
        };
        let names: HashSet<_> = list.split(',').collect();
        if key.starts_with("COMP") || key.starts_with("FILE") {
            inst.feature_plan.select_for_components(key, &names)?;
            continue;
        }
        let all = list.eq_ignore_ascii_case("ALL");
        if key == "ADVERTISE" {
            inst.feature_plan.advertise(&names, all);
            continue;
        }
        for f in &mut inst.feature_plan.features {
            if f.level <= 0 || (!all && !names.contains(f.name.as_str())) {
                continue;
            }
            f.property_request = Some(match key {
                "ADDLOCAL" => INSTALLSTATE_LOCAL,
                "ADDSOURCE" => INSTALLSTATE_SOURCE,
                "ADDDEFAULT" => f.placement(),
                "REMOVE" if f.state.installed != INSTALLSTATE_ABSENT => INSTALLSTATE_ABSENT,
                "REINSTALL" if f.state.installed != INSTALLSTATE_ABSENT => f.state.installed,
                _ => INSTALLSTATE_UNKNOWN,
            });
        }
    }
    inst.feature_plan.select_ancestors();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{insert, package, s, Session};
    use super::*;
    use FieldVal::{Int, Null};

    const COMPONENT: &str = "{38B4312E-60B8-4678-8143-DDB91D83BCB2}";

    fn shared_file() -> MsiDatabase {
        let mut db = package();
        db.tables.get_mut("Component").unwrap().rows[1][1] = s(COMPONENT);
        let features = &mut db.tables.get_mut("Feature").unwrap().rows;
        features[0][2] = Int(0); // disabled feature links the same file
        features.push(vec![s("Smaller"), Null, Int(4), Int(1)]);
        let links = &mut db.tables.get_mut("FeatureComponents").unwrap().rows;
        links.push(vec![s("Core"), s("Addon")]);
        links.push(vec![s("Smaller"), s("Addon")]);
        db
    }

    #[test]
    fn component_and_file_properties_select_the_least_expensive_linked_feature() {
        for (key, value, expected) in [
            ("COMPADDLOCAL", COMPONENT, INSTALLSTATE_LOCAL),
            ("COMPADDSOURCE", COMPONENT, INSTALLSTATE_SOURCE),
            ("COMPADDDEFAULT", COMPONENT, INSTALLSTATE_SOURCE),
            ("FILEADDLOCAL", "b", INSTALLSTATE_LOCAL),
            ("FILEADDSOURCE", "b", INSTALLSTATE_SOURCE),
            ("FILEADDDEFAULT", "b", INSTALLSTATE_SOURCE),
            ("FILEADDLOCAL", "B", INSTALLSTATE_UNKNOWN),
            ("COMPADDLOCAL", "Addon", INSTALLSTATE_UNKNOWN),
        ] {
            let mut db = shared_file();
            db.set_property(key, Some(value));
            let session = Session::open(db);
            session.finalize();
            assert_eq!(session.state(true, "Smaller").1, expected, "{key}");
            assert_eq!(session.state(false, "Addon").1, expected, "{key}");
            assert_eq!(session.state(true, "Core").1, INSTALLSTATE_UNKNOWN);
            assert_eq!(session.state(true, "Child").1, INSTALLSTATE_UNKNOWN);
        }
    }

    #[test]
    fn default_location_overrides_advertising_but_respects_source_preference() {
        for (attrs, expected) in [
            (FAVOR_ADVERTISE, INSTALLSTATE_LOCAL),
            (FAVOR_ADVERTISE | FAVOR_SOURCE, INSTALLSTATE_SOURCE),
        ] {
            for (key, value) in [
                ("ADDDEFAULT", "Smaller"),
                ("COMPADDDEFAULT", COMPONENT),
                ("FILEADDDEFAULT", "b"),
            ] {
                let mut db = shared_file();
                db.tables
                    .get_mut("Feature")
                    .unwrap()
                    .rows
                    .last_mut()
                    .unwrap()[3] = Int(attrs as i32);
                db.set_property(key, Some(value));
                let session = Session::open(db);
                session.finalize();
                assert_eq!(session.state(true, "Smaller").1, expected, "{key}");
                assert_eq!(session.state(false, "Addon").1, expected, "{key}");
            }
        }
    }

    #[test]
    fn explicit_children_select_ancestors_and_advertising_honors_exclusions() {
        for (key, target, parent, child, expected_parent, expected_child) in [
            (
                "ADDLOCAL",
                "Child",
                0,
                0,
                INSTALLSTATE_LOCAL,
                INSTALLSTATE_LOCAL,
            ),
            (
                "ADVERTISE",
                "Child",
                0,
                0,
                INSTALLSTATE_ADVERTISED,
                INSTALLSTATE_ADVERTISED,
            ),
            (
                "ADVERTISE",
                "Child",
                DISALLOW_ADVERTISE,
                0,
                INSTALLSTATE_LOCAL,
                INSTALLSTATE_ADVERTISED,
            ),
            (
                "ADVERTISE",
                "Core",
                0,
                DISALLOW_ADVERTISE,
                INSTALLSTATE_ADVERTISED,
                INSTALLSTATE_ABSENT,
            ),
            (
                "ADVERTISE",
                "Core",
                0x20,
                0,
                INSTALLSTATE_LOCAL,
                INSTALLSTATE_UNKNOWN,
            ),
        ] {
            let mut db = package();
            let rows = &mut db.tables.get_mut("Feature").unwrap().rows;
            rows[0][3] = Int(child as i32);
            rows[1][2] = Int(4);
            rows[1][3] = Int(parent as i32);
            db.set_property(key, Some(target));
            let session = Session::open(db);
            session.finalize();
            assert_eq!(session.state(true, "Core").1, expected_parent);
            assert_eq!(session.state(true, "Child").1, expected_child);
        }
    }

    #[test]
    fn ordered_overrides_do_not_stick_across_costing_passes() {
        let mut db = shared_file();
        db.set_property("ADDSOURCE", Some("Smaller"));
        db.set_property("COMPADDSOURCE", Some(COMPONENT));
        db.set_property("FILEADDLOCAL", Some("b"));
        let session = Session::open(db);
        session.finalize();
        assert_eq!(session.state(true, "Smaller").1, INSTALLSTATE_LOCAL);
        assert_eq!(
            with_install(session.0, |inst| {
                inst.properties.insert("FILEADDSOURCE".into(), "b".into());
                Ok(())
            }),
            ERROR_SUCCESS
        );
        assert_eq!(do_action(session.0, "CostFinalize"), ERROR_SUCCESS);
        assert_eq!(session.state(true, "Smaller").1, INSTALLSTATE_SOURCE);
        assert_eq!(
            with_install(session.0, |inst| {
                for name in OVERRIDES {
                    inst.properties.remove(name);
                }
                Ok(())
            }),
            ERROR_SUCCESS
        );
        assert_eq!(do_action(session.0, "CostFinalize"), ERROR_SUCCESS);
        assert_eq!(session.state(true, "Smaller").1, INSTALLSTATE_UNKNOWN);
        assert_eq!(session.state(true, "Core").1, INSTALLSTATE_LOCAL);
    }

    #[test]
    fn costing_rechecks_condition_levels_and_component_eligibility() {
        let mut db = package();
        db.set_property("SELECTCHILD", Some("1"));
        db.set_property("ENABLE", Some("1"));
        let session = Session::open(db);
        session.finalize();
        assert_eq!(session.state(true, "Child").1, INSTALLSTATE_LOCAL);
        assert_eq!(
            with_install(session.0, |inst| {
                inst.properties.remove("SELECTCHILD");
                Ok(())
            }),
            ERROR_SUCCESS
        );
        assert_eq!(do_action(session.0, "CostFinalize"), ERROR_SUCCESS);
        assert_eq!(session.state(true, "Child").1, INSTALLSTATE_UNKNOWN);
        assert_eq!(unsafe { MsiSetInstallLevel(session.0, 3) }, ERROR_SUCCESS);
        assert_eq!(session.state(false, "Disabled").1, INSTALLSTATE_LOCAL);
        assert_eq!(
            with_install(session.0, |inst| {
                inst.properties.remove("ENABLE");
                Ok(())
            }),
            ERROR_SUCCESS
        );
        assert_eq!(do_action(session.0, "CostFinalize"), ERROR_SUCCESS);
        assert_eq!(
            session.state(false, "Disabled"),
            (INSTALLSTATE_UNKNOWN, INSTALLSTATE_UNKNOWN)
        );
    }

    #[test]
    fn maintenance_conditions_only_remove_transitive_reinstall_targets() {
        let session = Session::open(package());
        session.finalize();
        let h = session.0;
        assert_eq!(
            with_install(h, |inst| {
                inst.properties.insert("Installed".into(), "1".into());
                let feature = inst.feature_plan.feature_ids["Core"];
                let component = inst.feature_plan.component_ids["Main"];
                inst.feature_plan.features[feature].state.installed = INSTALLSTATE_LOCAL;
                let main = &mut inst.feature_plan.components[component];
                main.state.installed = INSTALLSTATE_LOCAL;
                main.condition = "MAIN_ENABLED".into();
                for (attrs, list, enabled, expected) in [
                    (0, "ALL", false, INSTALLSTATE_LOCAL),
                    (0x40, "Core", false, INSTALLSTATE_ABSENT),
                    (0x40, "ALL", false, INSTALLSTATE_ABSENT),
                    (0x40, "Child", false, INSTALLSTATE_LOCAL),
                    (0x40, "Child,Core", true, INSTALLSTATE_LOCAL),
                ] {
                    inst.properties.insert("REINSTALL".into(), list.into());
                    if enabled {
                        inst.properties.insert("MAIN_ENABLED".into(), "1".into());
                    }
                    inst.feature_plan.components[component].attrs = attrs;
                    conditions(inst)?;
                    overrides(inst)?;
                    select_features(inst);
                    let state = inst.feature_plan.state("Main", false)?;
                    assert_eq!(state.installed, INSTALLSTATE_LOCAL);
                    assert_eq!(state.action, expected, "{attrs} {list}");
                }
                Ok(())
            }),
            ERROR_SUCCESS
        );
    }

    #[test]
    fn a_patched_file_is_local_even_when_its_feature_favors_source() {
        let mut db = shared_file();
        db.set_property("FILEADDSOURCE", Some("b"));
        insert(
            &mut db,
            "Patch",
            &["File_", "Sequence"],
            vec![vec![s("b"), Int(1)]],
        );
        let session = Session::open(db);
        session.finalize();
        assert_eq!(session.state(true, "Smaller").1, INSTALLSTATE_LOCAL);
        assert_eq!(session.state(false, "Addon").1, INSTALLSTATE_LOCAL);
        let mut states = 0;
        assert_eq!(
            unsafe { MsiGetFeatureValidStatesA(session.0, b"Smaller\0".as_ptr(), &mut states) },
            ERROR_SUCCESS
        );
        assert_eq!(states & (1 << INSTALLSTATE_SOURCE), 0);
    }
}
