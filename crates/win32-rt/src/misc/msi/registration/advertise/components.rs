// SPDX-License-Identifier: LGPL-2.1-or-later
//! Qualified component advertising. Descriptor layout and REG_MULTI_SZ
//! ordering follow Wine 12.0-rc2 dlls/msi/action.c, ITERATE_PublishComponent
//! and msi_create_component_advertise_string. Copyright 2002-2005 Mike
//! McCormack and 2004-2005 Aric Stewart for CodeWeavers.
//! See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use super::*;

pub(super) struct Qualified {
    group: String,
    qualifier: String,
    descriptor: String,
}

pub(super) fn collect(
    db: &MsiDatabase,
    properties: &HashMap<String, String>,
    features: &[(String, String)],
) -> Result<Vec<Qualified>, u32> {
    let product = properties
        .get("ProductCode")
        .and_then(|s| descriptor::encode_guid(s))
        .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
    let active: HashMap<_, _> = features
        .iter()
        .map(|(name, parent)| (name.as_str(), !parent.starts_with('\u{6}')))
        .collect();
    let mut components = HashMap::new();
    for row in feature::rows(db, "Component") {
        let key = row.required("Component")?;
        let enabled = selected(properties, row.text("Condition"))?;
        let value = match row.text("ComponentId") {
            Some(code) => format!(
                ">{}",
                descriptor::encode_guid(code).ok_or(ERROR_INSTALL_PACKAGE_INVALID)?
            ),
            None => "<".to_owned(),
        };
        if components.insert(key, (value, enabled)).is_some() {
            return Err(ERROR_INSTALL_PACKAGE_INVALID);
        }
    }
    let mut values = Vec::new();
    for row in feature::rows(db, "PublishComponent") {
        let feature = row.required("Feature_")?;
        let (suffix, enabled) = components
            .get(row.required("Component_")?)
            .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
        if !*enabled || !*active.get(feature).ok_or(ERROR_INSTALL_PACKAGE_INVALID)? {
            continue;
        }
        let group = packed(row.required("ComponentId")?).ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
        let qualifier = row.required("Qualifier")?.to_owned();
        let app = row.text("AppData").unwrap_or_default();
        let descriptor = format!("{product}{feature}{suffix}{app}");
        if qualifier.encode_utf16().count() >= 16384 || descriptor.contains('\0') {
            return Err(ERROR_INSTALL_PACKAGE_INVALID);
        }
        values.push(Qualified {
            group,
            qualifier,
            descriptor,
        });
    }
    Ok(values)
}

impl Qualified {
    pub(super) fn publish(
        self,
        scope: &product::Scope,
        journal: &mut transaction::Journal,
    ) -> Result<(), u32> {
        let (hive, path) = scope.mode.key(&scope.sid, "Components", &self.group);
        let mut items = Vec::new();
        if let Some(key) = Key::open(hive, &path) {
            if let Some(existing) = key.multi_text(&self.qualifier)? {
                for item in existing.split(|u| *u == 0).take_while(|s| !s.is_empty()) {
                    let text = String::from_utf16(item).map_err(|_| ERROR_BAD_CONFIGURATION)?;
                    if text != self.descriptor {
                        items.push(text);
                    }
                }
            }
        }
        items.push(self.descriptor);
        let values = items.iter().map(String::as_str).collect::<Vec<_>>();
        journal.multi(hive, &path, &self.qualifier, &values)
    }
}
