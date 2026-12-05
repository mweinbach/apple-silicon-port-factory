//! Source identities shared by offline builds and coverage. Stages are ordered
//! because some hosts assign records by position, e.g. a ray miss table.

use super::{ray, ExecutionModel, Failure, Stage, Translation};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub label: String,
    pub stages: Vec<Input>,
    /// Explicit ray shader binding table, including shared or unused records.
    /// Omission preserves the original positional convention.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ray_groups: Option<ray::Groups>,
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
        let model = self.link_model()?;
        if self.ray_groups.is_some()
            && (model != Some(ExecutionModel::RayGenerationKHR)
                || self.stages[0].execution_model()? != Some(ExecutionModel::RayGenerationKHR))
        {
            return Err(Failure::Invalid(
                "ray_groups requires ray generation first".into(),
            ));
        }
        Ok(())
    }

    /// Resolve by the SHA-256 of each original. The caller verifies the digest
    /// and Vulkan validity before supplying its native-endian words.
    pub fn translate<'a>(
        &self,
        mut words: impl FnMut(&str) -> Option<&'a [u32]>,
    ) -> Result<Translation, Failure> {
        self.validate()?;
        let stages = self
            .stages
            .iter()
            .map(|i| {
                Ok(Stage {
                    words: words(&i.sha256).ok_or_else(|| {
                        Failure::Invalid(format!("missing validated input {}", i.sha256))
                    })?,
                    model: i.execution_model()?,
                    entry: &i.entry,
                    specialization: &i.specialization,
                })
            })
            .collect::<Result<Vec<_>, Failure>>()?;
        super::translate::translate_with_records(&stages, self.ray_groups.as_ref())
    }

    pub fn link_model(&self) -> Result<Option<ExecutionModel>, Failure> {
        let models = self
            .stages
            .iter()
            .map(Input::execution_model)
            .collect::<Result<Vec<_>, _>>()?;
        select(models.into_iter())
    }

    // The function name commits to the emitted ray interface. On replay,
    // also bind that interface to the requested stage order and record table.
    pub(crate) fn check_ray_interface(
        &self,
        interface: &serde_json::Value,
        functions: &[super::Function],
    ) -> Result<(), Failure> {
        use ExecutionModel::*;
        let is_ray = matches!(
            self.link_model()?,
            Some(
                RayGenerationKHR
                    | MissKHR
                    | ClosestHitKHR
                    | AnyHitKHR
                    | IntersectionKHR
                    | CallableKHR
            )
        );
        if !is_ray && interface["schema"] != ray::SCHEMA {
            return Ok(());
        }
        let plan = ray::Interface::decode(interface, functions)?;
        let models = self
            .stages
            .iter()
            .map(Input::execution_model)
            .collect::<Result<Vec<_>, _>>()?;
        let expected = match &self.ray_groups {
            Some(groups) => Some(groups.clone()),
            None => ray::positional_groups(&models)?,
        };
        if !is_ray
            || plan.groups != expected
            || plan.stages.len() != self.stages.len()
            || self.stages.iter().zip(&plan.stages).any(|(input, stage)| {
                input.model != Some(stage.model)
                    || input.entry != stage.entry
                    || input
                        .specialization
                        .iter()
                        .any(|(id, bits)| stage.specialization.get(id) != Some(bits))
            })
        {
            return Err(Failure::Invalid(
                "ray stage or record table mismatch".into(),
            ));
        }
        Ok(())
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
            ray_groups: None,
        };
        let positional = serde_json::to_value(&group).unwrap();
        assert!(positional.get("ray_groups").is_none());
        group.ray_groups = Some(ray::Groups::default());
        assert!(group.validate().is_err());
        group.ray_groups = None;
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
