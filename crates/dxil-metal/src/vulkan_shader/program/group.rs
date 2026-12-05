//! Source identities shared by offline builds and coverage. Stages are ordered
//! because some hosts assign records by position, e.g. a ray miss table.

use super::{ExecutionModel, Failure};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub label: String,
    pub stages: Vec<Input>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    /// SHA-256 over the exact bytes supplied to the SPIR-V validator.
    pub sha256: String,
    /// Numeric SPIR-V execution model. An explicit null selects a graph.
    #[serde(deserialize_with = "model")]
    pub model: Option<u32>,
    pub entry: String,
    #[serde(default)]
    pub specialization: Vec<(u32, u32)>,
}

// Require the field even when its value is null.
fn model<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
    Option::deserialize(d)
}

impl Input {
    pub fn execution_model(&self) -> Result<Option<ExecutionModel>, Failure> {
        self.model
            .map(|tag| {
                ExecutionModel::from_u32(tag)
                    .ok_or_else(|| Failure::Unsupported(format!("execution model {tag}")))
            })
            .transpose()
    }
}

pub(super) fn check_constants(values: &[(u32, u32)]) -> Result<(), Failure> {
    let mut ids = BTreeSet::new();
    for &(id, _) in values {
        if !ids.insert(id) {
            return Err(Failure::Invalid(format!("duplicate SpecId {id}")));
        }
    }
    Ok(())
}

impl Group {
    pub fn validate(&self) -> Result<(), Failure> {
        if self.label.trim().is_empty() || self.label.contains('\0') {
            return Err(Failure::Invalid("missing or invalid program label".into()));
        }
        for input in &self.stages {
            crate::vulkan_store::check_digest(&input.sha256)
                .map_err(|e| Failure::Invalid(e.to_string()))?;
            if input.entry.contains('\0') {
                return Err(Failure::Invalid("NUL in entry name".into()));
            }
            check_constants(&input.specialization)?;
        }
        self.link_model()?;
        Ok(())
    }

    pub fn link_model(&self) -> Result<Option<ExecutionModel>, Failure> {
        let models = self
            .stages
            .iter()
            .map(Input::execution_model)
            .collect::<Result<Vec<_>, _>>()?;
        select(models.into_iter())
    }
}

pub(super) fn select(
    models: impl Iterator<Item = Option<ExecutionModel>>,
) -> Result<Option<ExecutionModel>, Failure> {
    use ExecutionModel::*;
    let mut first = None;
    for m in models {
        if !matches!(m, Some(Vertex | Fragment | GLCompute)) {
            return Ok(m);
        }
        first.get_or_insert(m);
    }
    first.ok_or_else(|| Failure::Invalid("empty program".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_backend_without_discarding_other_stages() {
        let id = "0".repeat(64);
        let entry = serde_json::json!({"sha256":id, "entry":"main","model":0});
        let mut input: Input = serde_json::from_value(entry.clone()).unwrap();
        let mut group = Group {
            label: "linked".into(),
            stages: vec![input.clone()],
        };
        input.model = Some(3);
        group.stages.push(input);
        group.validate().unwrap();
        assert_eq!(group.link_model().unwrap(), Some(ExecutionModel::Geometry));
        group.stages[1].model = None;
        assert_eq!(group.link_model().unwrap(), None);
        let mut bad = entry.clone();
        bad.as_object_mut().unwrap().remove("model");
        assert!(serde_json::from_value::<Input>(bad).is_err());
        group.stages[1].model = Some(u32::MAX);
        assert!(group.validate().is_err());
        group.stages[1].model = Some(3);
        group.stages[1].specialization = vec![(1, 0), (1, 1)];
        assert!(group.validate().is_err());
        group.stages.clear();
        assert!(group.validate().is_err());
    }
}
