//! Authentic WDK 16299 `km/wmicore.mof` (`ROOT\WMI`) class definitions and
//! property qualifiers (`MSStorageDriver_FailurePredictStatus`, `RegisteredGuids`).
//!
//! Only immutable class schema definitions and qualifiers are provided here;
//! no synthetic WMI instances or fabricated hardware health data are exposed.

use super::wql::{WmiProperty, WmiVal, CIM_BOOLEAN, CIM_STRING, CIM_UINT32};
use super::{QualEntry, WBEM_FLAVOR_AMENDED, WBEM_FLAVOR_ORIGIN_LOCAL};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StaticQualVal {
    Bool(bool),
    SInt32(i32),
    Str(&'static str),
}

impl StaticQualVal {
    fn to_wmi_val(self) -> WmiVal {
        match self {
            Self::Bool(b) => WmiVal::Bool(b),
            Self::SInt32(v) => WmiVal::SInt32(v),
            Self::Str(s) => WmiVal::String(s.to_string()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StaticQual {
    pub(crate) name: &'static str,
    pub(crate) value: StaticQualVal,
    pub(crate) amended: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ValueMapEntry {
    pub(crate) map_key: &'static str,
    pub(crate) label: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WmiPropSchema {
    pub(crate) name: &'static str,
    pub(crate) cim_type: u32,
    pub(crate) cim_type_name: &'static str,
    pub(crate) is_key: bool,
    pub(crate) qualifiers: &'static [StaticQual],
    /// Single immutable source of truth for both COM `ValueMap`/`Values`
    /// qualifier arrays and `numeric_map`.
    pub(crate) value_map: &'static [ValueMapEntry],
    pub(crate) values_amended: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WmiClassSchema {
    pub(crate) name: &'static str,
    pub(crate) superclass: Option<&'static str>,
    pub(crate) qualifiers: &'static [StaticQual],
    pub(crate) properties: &'static [WmiPropSchema],
}

fn qual_flavor(amended: bool, use_amended: bool) -> i32 {
    if amended && use_amended {
        WBEM_FLAVOR_ORIGIN_LOCAL | WBEM_FLAVOR_AMENDED
    } else {
        WBEM_FLAVOR_ORIGIN_LOCAL
    }
}

impl WmiPropSchema {
    pub(crate) fn qualifiers_for_com(&self, use_amended: bool) -> Vec<QualEntry> {
        let mut out = Vec::with_capacity(
            self.qualifiers.len() + 1 + if self.value_map.is_empty() { 0 } else { 2 },
        );
        out.push(QualEntry {
            name: "CIMTYPE".to_string(),
            value: WmiVal::String(self.cim_type_name.to_string()),
            flavor: WBEM_FLAVOR_ORIGIN_LOCAL,
        });
        for q in self.qualifiers {
            out.push(QualEntry {
                name: q.name.to_string(),
                value: q.value.to_wmi_val(),
                flavor: qual_flavor(q.amended, use_amended),
            });
        }
        if !self.value_map.is_empty() {
            out.push(QualEntry {
                name: "ValueMap".to_string(),
                value: WmiVal::StringArray(
                    self.value_map.iter().map(|e| e.map_key.to_string()).collect(),
                ),
                flavor: WBEM_FLAVOR_ORIGIN_LOCAL,
            });
            out.push(QualEntry {
                name: "Values".to_string(),
                value: WmiVal::StringArray(
                    self.value_map.iter().map(|e| e.label.to_string()).collect(),
                ),
                flavor: qual_flavor(self.values_amended, use_amended),
            });
        }
        out
    }
}

impl WmiClassSchema {
    pub(crate) fn find_property(&self, prop_name: &str) -> Option<&'static WmiPropSchema> {
        self.properties
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(prop_name))
    }

    pub(crate) fn to_wmi_properties(&self) -> Vec<WmiProperty> {
        self.properties
            .iter()
            .map(|p| WmiProperty {
                name: p.name.to_string(),
                cim_type: p.cim_type,
                value: WmiVal::Null,
                is_key: p.is_key,
            })
            .collect()
    }

    pub(crate) fn class_qualifiers(&self, use_amended: bool) -> Vec<QualEntry> {
        self.qualifiers
            .iter()
            .map(|q| QualEntry {
                name: q.name.to_string(),
                value: q.value.to_wmi_val(),
                flavor: qual_flavor(q.amended, use_amended),
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Immutable WDK 16299 km/wmicore.mof ROOT\WMI class definitions
// ---------------------------------------------------------------------------

static KEY_READ_QUALS: &[StaticQual] = &[
    StaticQual {
        name: "key",
        value: StaticQualVal::Bool(true),
        amended: false,
    },
    StaticQual {
        name: "read",
        value: StaticQualVal::Bool(true),
        amended: false,
    },
];

static READ_ONLY_QUALS: &[StaticQual] = &[StaticQual {
    name: "read",
    value: StaticQualVal::Bool(true),
    amended: false,
}];

// WDK 16299 km/wmicore.mof L8364-L8391:
// class MSStorageDriver_FailurePredictStatus : MSStorageDriver
static FAILURE_PREDICT_STATUS_CLASS_QUALS: &[StaticQual] = &[
    StaticQual {
        name: "Dynamic",
        value: StaticQualVal::Bool(true),
        amended: false,
    },
    StaticQual {
        name: "Provider",
        value: StaticQualVal::Str("WMIProv"),
        amended: false,
    },
    StaticQual {
        name: "WMI",
        value: StaticQualVal::Bool(true),
        amended: false,
    },
    StaticQual {
        name: "Description",
        value: StaticQualVal::Str("Storage Device Failure Prediction Status"),
        amended: true,
    },
    StaticQual {
        name: "guid",
        value: StaticQualVal::Str("{78ebc102-4cf9-11d2-ba4a-00a0c9062910}"),
        amended: false,
    },
    StaticQual {
        name: "HeaderName",
        value: StaticQualVal::Str("STORAGE_FAILURE_PREDICT_STATUS"),
        amended: false,
    },
    StaticQual {
        name: "GuidName1",
        value: StaticQualVal::Str("WMI_STORAGE_FAILURE_PREDICT_STATUS_GUID"),
        amended: false,
    },
    StaticQual {
        name: "DisplayName",
        value: StaticQualVal::Str("Failure Predict Status"),
        amended: true,
    },
];

static FAILURE_PREDICT_REASON_QUALS: &[StaticQual] = &[
    StaticQual {
        name: "DisplayName",
        value: StaticQualVal::Str("Reason"),
        amended: true,
    },
    StaticQual {
        name: "WmiDataId",
        value: StaticQualVal::SInt32(1),
        amended: false,
    },
    StaticQual {
        name: "read",
        value: StaticQualVal::Bool(true),
        amended: false,
    },
];

static FAILURE_PREDICT_REASON_MAP: &[ValueMapEntry] = &[
    ValueMapEntry {
        map_key: "0",
        label: "Unknown",
    },
    ValueMapEntry {
        map_key: "255",
        label: "Test - Not a failure",
    },
];

static FAILURE_PREDICT_FLAG_QUALS: &[StaticQual] = &[
    StaticQual {
        name: "DisplayName",
        value: StaticQualVal::Str("Predict Failure"),
        amended: true,
    },
    StaticQual {
        name: "WmiDataId",
        value: StaticQualVal::SInt32(2),
        amended: false,
    },
    StaticQual {
        name: "Description",
        value: StaticQualVal::Str(
            "TRUE if drive is predicting failure. In this case it is critical that the disk is backed up immediately",
        ),
        amended: true,
    },
    StaticQual {
        name: "read",
        value: StaticQualVal::Bool(true),
        amended: false,
    },
];

static FAILURE_PREDICT_STATUS_PROPS: &[WmiPropSchema] = &[
    WmiPropSchema {
        name: "InstanceName",
        cim_type: CIM_STRING,
        cim_type_name: "string",
        is_key: true,
        qualifiers: KEY_READ_QUALS,
        value_map: &[],
        values_amended: false,
    },
    WmiPropSchema {
        name: "Active",
        cim_type: CIM_BOOLEAN,
        cim_type_name: "boolean",
        is_key: false,
        qualifiers: READ_ONLY_QUALS,
        value_map: &[],
        values_amended: false,
    },
    WmiPropSchema {
        name: "Reason",
        cim_type: CIM_UINT32,
        cim_type_name: "uint32",
        is_key: false,
        qualifiers: FAILURE_PREDICT_REASON_QUALS,
        value_map: FAILURE_PREDICT_REASON_MAP,
        values_amended: true,
    },
    WmiPropSchema {
        name: "PredictFailure",
        cim_type: CIM_BOOLEAN,
        cim_type_name: "boolean",
        is_key: false,
        qualifiers: FAILURE_PREDICT_FLAG_QUALS,
        value_map: &[],
        values_amended: false,
    },
];

// WDK 16299 km/wmicore.mof L9617-L9657:
// class RegisteredGuids
static REGISTERED_GUIDS_CLASS_QUALS: &[StaticQual] = &[
    StaticQual {
        name: "WMI",
        value: StaticQualVal::Bool(true),
        amended: false,
    },
    StaticQual {
        name: "Dynamic",
        value: StaticQualVal::Bool(true),
        amended: false,
    },
    StaticQual {
        name: "Provider",
        value: StaticQualVal::Str("WMIProv"),
        amended: false,
    },
    StaticQual {
        name: "guid",
        value: StaticQualVal::Str("{e3dff7bd-3915-11d2-9103-00c04fb998a2}"),
        amended: false,
    },
    StaticQual {
        name: "WmiExpense",
        value: StaticQualVal::SInt32(1),
        amended: false,
    },
    StaticQual {
        name: "Description",
        value: StaticQualVal::Str(
            "Enumerates Guids registered with WMI. The InstanceName is the Guid.",
        ),
        amended: true,
    },
];

static REGISTERED_GUIDS_GUID_TYPE_QUALS: &[StaticQual] = &[
    StaticQual {
        name: "DisplayName",
        value: StaticQualVal::Str("GuidType"),
        amended: true,
    },
    StaticQual {
        name: "read",
        value: StaticQualVal::Bool(true),
        amended: false,
    },
    StaticQual {
        name: "Description",
        value: StaticQualVal::Str("Type of guid"),
        amended: true,
    },
    StaticQual {
        name: "WmiDataId",
        value: StaticQualVal::SInt32(1),
        amended: false,
    },
];

static REGISTERED_GUIDS_GUID_TYPE_MAP: &[ValueMapEntry] = &[
    ValueMapEntry {
        map_key: "0",
        label: "Trace Control Guid",
    },
    ValueMapEntry {
        map_key: "1",
        label: "Trace Guid",
    },
    ValueMapEntry {
        map_key: "2",
        label: "Data Guid",
    },
    ValueMapEntry {
        map_key: "3",
        label: "Event Guid",
    },
];

static REGISTERED_GUIDS_LOGGER_ID_QUALS: &[StaticQual] = &[
    StaticQual {
        name: "DisplayName",
        value: StaticQualVal::Str("LoggerId"),
        amended: true,
    },
    StaticQual {
        name: "read",
        value: StaticQualVal::Bool(true),
        amended: false,
    },
    StaticQual {
        name: "Description",
        value: StaticQualVal::Str(
            "If Trace guid and enabled, indicates the LoggerId to which this Guid is currently logging data",
        ),
        amended: true,
    },
    StaticQual {
        name: "WmiDataId",
        value: StaticQualVal::SInt32(2),
        amended: false,
    },
];

static REGISTERED_GUIDS_ENABLE_LEVEL_QUALS: &[StaticQual] = &[
    StaticQual {
        name: "DisplayName",
        value: StaticQualVal::Str("EnableLevel"),
        amended: true,
    },
    StaticQual {
        name: "read",
        value: StaticQualVal::Bool(true),
        amended: false,
    },
    StaticQual {
        name: "Description",
        value: StaticQualVal::Str(
            "If trace guid and If enabled, indicates the level of logging",
        ),
        amended: true,
    },
    StaticQual {
        name: "WmiDataId",
        value: StaticQualVal::SInt32(3),
        amended: false,
    },
];

static REGISTERED_GUIDS_ENABLE_FLAGS_QUALS: &[StaticQual] = &[
    StaticQual {
        name: "DisplayName",
        value: StaticQualVal::Str("EnableFlags"),
        amended: true,
    },
    StaticQual {
        name: "read",
        value: StaticQualVal::Bool(true),
        amended: false,
    },
    StaticQual {
        name: "Description",
        value: StaticQualVal::Str(
            "If trace guid and enabled, indicates the flags currently used in logging",
        ),
        amended: true,
    },
    StaticQual {
        name: "WmiDataId",
        value: StaticQualVal::SInt32(4),
        amended: false,
    },
];

static REGISTERED_GUIDS_IS_ENABLED_QUALS: &[StaticQual] = &[
    StaticQual {
        name: "DisplayName",
        value: StaticQualVal::Str("IsEnabled"),
        amended: true,
    },
    StaticQual {
        name: "read",
        value: StaticQualVal::Bool(true),
        amended: false,
    },
    StaticQual {
        name: "Description",
        value: StaticQualVal::Str(
            "Indicates whether this Guid is enabled currently. For data guids this means if collection is enabled, For event guids this means if events are enabled. For Trace control guids this means the trace logging is enabled.",
        ),
        amended: true,
    },
    StaticQual {
        name: "WmiDataId",
        value: StaticQualVal::SInt32(5),
        amended: false,
    },
];

static REGISTERED_GUIDS_PROPS: &[WmiPropSchema] = &[
    WmiPropSchema {
        name: "InstanceName",
        cim_type: CIM_STRING,
        cim_type_name: "string",
        is_key: true,
        qualifiers: KEY_READ_QUALS,
        value_map: &[],
        values_amended: false,
    },
    WmiPropSchema {
        name: "Active",
        cim_type: CIM_BOOLEAN,
        cim_type_name: "boolean",
        is_key: false,
        qualifiers: READ_ONLY_QUALS,
        value_map: &[],
        values_amended: false,
    },
    WmiPropSchema {
        name: "GuidType",
        cim_type: CIM_UINT32,
        cim_type_name: "uint32",
        is_key: false,
        qualifiers: REGISTERED_GUIDS_GUID_TYPE_QUALS,
        value_map: REGISTERED_GUIDS_GUID_TYPE_MAP,
        values_amended: true,
    },
    WmiPropSchema {
        name: "LoggerId",
        cim_type: CIM_UINT32,
        cim_type_name: "uint32",
        is_key: false,
        qualifiers: REGISTERED_GUIDS_LOGGER_ID_QUALS,
        value_map: &[],
        values_amended: false,
    },
    WmiPropSchema {
        name: "EnableLevel",
        cim_type: CIM_UINT32,
        cim_type_name: "uint32",
        is_key: false,
        qualifiers: REGISTERED_GUIDS_ENABLE_LEVEL_QUALS,
        value_map: &[],
        values_amended: false,
    },
    WmiPropSchema {
        name: "EnableFlags",
        cim_type: CIM_UINT32,
        cim_type_name: "uint32",
        is_key: false,
        qualifiers: REGISTERED_GUIDS_ENABLE_FLAGS_QUALS,
        value_map: &[],
        values_amended: false,
    },
    WmiPropSchema {
        name: "IsEnabled",
        cim_type: CIM_BOOLEAN,
        cim_type_name: "boolean",
        is_key: false,
        qualifiers: REGISTERED_GUIDS_IS_ENABLED_QUALS,
        value_map: &[],
        values_amended: false,
    },
];

static WMI_CLASS_SCHEMAS: &[WmiClassSchema] = &[
    WmiClassSchema {
        name: "MSStorageDriver_FailurePredictStatus",
        superclass: Some("MSStorageDriver"),
        qualifiers: FAILURE_PREDICT_STATUS_CLASS_QUALS,
        properties: FAILURE_PREDICT_STATUS_PROPS,
    },
    WmiClassSchema {
        name: "RegisteredGuids",
        superclass: None,
        qualifiers: REGISTERED_GUIDS_CLASS_QUALS,
        properties: REGISTERED_GUIDS_PROPS,
    },
];

/// Look up an authentic `ROOT\WMI` class schema definition by class name.
pub(crate) fn find_wmi_class(name: &str) -> Option<&'static WmiClassSchema> {
    WMI_CLASS_SCHEMAS
        .iter()
        .find(|cls| cls.name.eq_ignore_ascii_case(name))
}

/// Resolve numeric `(ValueMap, Values)` pairs directly from the shared
/// immutable `ROOT\WMI` schema definitions.
pub(crate) fn numeric_map(class: &str, property: &str) -> Option<Vec<(u32, &'static str)>> {
    let cls = find_wmi_class(class)?;
    let prop = cls.find_property(property)?;
    if prop.value_map.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(prop.value_map.len());
    for entry in prop.value_map {
        let key = entry.map_key.parse::<u32>().ok()?;
        out.push((key, entry.label));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_map_reads_shared_wmicore_mof_tables() {
        assert_eq!(
            numeric_map("MSStorageDriver_FailurePredictStatus", "Reason"),
            Some(vec![(0, "Unknown"), (255, "Test - Not a failure")])
        );
        assert_eq!(
            numeric_map("msstoragedriver_failurepredictstatus", "reason"),
            Some(vec![(0, "Unknown"), (255, "Test - Not a failure")])
        );
        assert_eq!(
            numeric_map("RegisteredGuids", "GuidType"),
            Some(vec![
                (0, "Trace Control Guid"),
                (1, "Trace Guid"),
                (2, "Data Guid"),
                (3, "Event Guid"),
            ])
        );
        assert_eq!(numeric_map("RegisteredGuids", "LoggerId"), None);
        assert_eq!(
            numeric_map("MSStorageDriver_FailurePredictStatus", "PredictFailure"),
            None
        );
        assert_eq!(numeric_map("Win32_OperatingSystem", "Status"), None);
    }

    #[test]
    fn numeric_map_rejects_whitespace_padded_components() {
        assert_eq!(find_wmi_class(" RegisteredGuids"), None);
        assert_eq!(find_wmi_class("RegisteredGuids "), None);
        let fps = find_wmi_class("MSStorageDriver_FailurePredictStatus").unwrap();
        assert_eq!(fps.find_property(" Reason"), None);
        assert_eq!(fps.find_property("Reason "), None);
        for (cls, prop) in [
            (" RegisteredGuids", "GuidType"),
            ("RegisteredGuids ", "GuidType"),
            ("\tRegisteredGuids", "GuidType"),
            ("RegisteredGuids", " GuidType"),
            ("RegisteredGuids", "GuidType "),
            ("RegisteredGuids", "GuidType\t"),
            (" MSStorageDriver_FailurePredictStatus", "Reason"),
            ("MSStorageDriver_FailurePredictStatus ", "Reason"),
            ("MSStorageDriver_FailurePredictStatus", " Reason"),
            ("MSStorageDriver_FailurePredictStatus", "\tReason\n"),
        ] {
            assert_eq!(
                numeric_map(cls, prop),
                None,
                "expected padded ({cls:?}, {prop:?}) to be rejected"
            );
        }
    }
}
