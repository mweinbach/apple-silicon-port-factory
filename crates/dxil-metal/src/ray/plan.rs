//! Pure reference link layout used at state creation and by the offline
//! inventory. Slot order, aliases, root associations and Metal names all
//! affect the keys. Construct them once for both callers.
use super::*;
use crate::pso_manifest::ray::{HitGroupDesc, PipelineConfig, ShaderConfig};
use crate::RayTracingConfig;
use std::collections::BTreeMap;

/// Reference configuration used in the dispatch key for both producers.
pub fn configuration(
    shader: Option<ShaderConfig>,
    pipeline: Option<PipelineConfig>,
) -> RayTracingConfig {
    let (depth, flags) = pipeline.map_or((-1, 0), |p| {
        (p.MaxTraceRecursionDepth as i32, p.Flags & 0x300)
    });
    RayTracingConfig {
        max_attribute_size_in_bytes: shader.map_or(32, |s| s.MaxAttributeSizeInBytes.max(8)),
        pipeline_flags: flags,
        closest_hit_intrinsics: 0x7fff_ffff,
        miss_intrinsics: 0x7fff,
        any_hit_intrinsics: u64::MAX,
        callable_intrinsics: 0x703f,
        max_recursive_depth: depth,
        ray_generation_mode: 1,
        intersection_function_mode: 0,
        intersection_function_groups: false,
        direct_state_access: false,
    }
}

/// The validated graph has already rejected conflicting associations.
pub fn hit_local<'a, R>(
    group: &HitGroupDesc,
    roots: &'a BTreeMap<String, R>,
    default: Option<&'a R>,
) -> Option<&'a R> {
    [
        Some(&group.export),
        group.closest_hit.as_ref(),
        group.any_hit.as_ref(),
        group.intersection.as_ref(),
    ]
    .into_iter()
    .flatten()
    .find_map(|name| roots.get(name))
    .or(default)
}

#[derive(Clone, Copy)]
pub struct ReferenceExport<'a> {
    pub dxil: &'a [u8],
    pub target: &'a str,
    pub kind: ProgramKind,
}

impl<'a> ReferenceExport<'a> {
    fn input(self) -> (&'a [u8], &'a str) {
        (self.dxil, self.target)
    }

    fn stage(self) -> Result<ShaderStage, Error> {
        Ok(match self.kind {
            ProgramKind::RayGeneration => ShaderStage::RayGeneration,
            ProgramKind::Miss => ShaderStage::Miss,
            ProgramKind::Callable => ShaderStage::Callable,
            ProgramKind::ClosestHit => ShaderStage::ClosestHit,
            ProgramKind::AnyHit => ShaderStage::AnyHit,
            ProgramKind::Intersection => ShaderStage::Intersection,
            other => {
                return Err(Error::InvalidInput(format!(
                    "unsupported DXR export kind {other:?}"
                )))
            }
        })
    }
}

struct Function<'a> {
    name: String,
    first: ReferenceExport<'a>,
    fused: Option<ReferenceExport<'a>>,
    global: Option<&'a RootSignature>,
    local: Option<&'a RootSignature>,
    options: CompileOptions,
}

impl Function<'_> {
    fn request(&self) -> CompileRequest<'_> {
        CompileRequest {
            local_root_signature: self.local,
            ..CompileRequest::new(self.first.dxil, self.global, &self.options)
                .entry_point(self.first.target)
        }
    }

    fn compile(&self, c: &ReferenceCompiler<'_>) -> Result<Arc<CompiledShader>, Error> {
        if let Some(any) = self.fused {
            c.combined(
                self.first.input(),
                any.input(),
                self.global,
                self.local,
                &self.options,
            )
        } else {
            c.visible(&self.request(), self.first.stage()?)
        }
    }

    fn key(&self, namespace: &str) -> Result<u128, Error> {
        if let Some(any) = self.fused {
            check_fusion_libraries(self.first.dxil, any.dxil)?;
            Ok(combined_key(
                Some(self.first.input()),
                Some(any.input()),
                self.global,
                self.local,
                &self.options,
                namespace,
            ))
        } else {
            Ok(self.request().cache_key(namespace))
        }
    }
}

pub struct ReferencePlan<'a> {
    /// One-based visible function slots. Zero identifies an absent import.
    pub slots: BTreeMap<String, (u64, u64)>,
    functions: Vec<Function<'a>>,
}

impl<'a> ReferencePlan<'a> {
    /// Inputs come from a validated, resolved state object. Keep historical
    /// Metal names and sharing exactly stable for reference cache replay.
    pub fn new(
        exports: &BTreeMap<String, ReferenceExport<'a>>,
        groups: &BTreeMap<String, HitGroupDesc>,
        global: Option<&'a RootSignature>,
        roots: &'a BTreeMap<String, Arc<RootSignature>>,
        default: Option<&'a Arc<RootSignature>>,
        base: &CompileOptions,
    ) -> Result<Self, Error> {
        let mut slots = BTreeMap::new();
        let mut functions = Vec::new();
        let mut add = |name: &str, first, fused, local, hit_group_type| {
            let slot = functions.len() as u64 + 1;
            let options = CompileOptions {
                metal_function_name: Some(format!("aw2_rt_fn_{slot}")),
                hit_group_type,
                ..base.clone()
            };
            functions.push(Function {
                name: name.into(),
                first,
                fused,
                global,
                local,
                options,
            });
            slot
        };
        for (name, &export) in exports {
            if matches!(
                export.kind,
                ProgramKind::RayGeneration | ProgramKind::Miss | ProgramKind::Callable
            ) {
                let local = roots.get(name).or(default).map(Arc::as_ref);
                slots.insert(name.clone(), (add(name, export, None, local, None), 0));
            }
        }
        let mut closest_slots = BTreeMap::new();
        for (name, group) in groups {
            let local = hit_local(group, roots, default).map(Arc::as_ref);
            let ty = Some(group.hit_group_type);
            let import = |s: &str| {
                exports.get(s).copied().ok_or_else(|| {
                    Error::InvalidInput(format!("DXR hit group '{name}' has no import '{s}'"))
                })
            };
            let closest = if let Some(ch) = group.closest_hit.as_deref().filter(|s| !s.is_empty()) {
                let export = import(ch)?;
                let key = (ch, local.map(RootSignature::hash), ty);
                *closest_slots
                    .entry(key)
                    .or_insert_with(|| add(ch, export, None, local, ty))
            } else {
                0
            };
            let intersection = group
                .intersection
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(import)
                .transpose()?;
            let any = group
                .any_hit
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(import)
                .transpose()?;
            let hit = match (intersection, any) {
                (Some(i), a) => add(name, i, a, local, ty),
                (None, Some(a)) => add(name, a, None, local, ty),
                (None, None) => 0,
            };
            slots.insert(name.clone(), (closest, hit));
        }
        Ok(Self { slots, functions })
    }

    pub fn compile(&self, c: &ReferenceCompiler<'_>) -> Result<Vec<Arc<CompiledShader>>, String> {
        self.functions
            .iter()
            .map(|f| {
                f.compile(c).map_err(|e| {
                    if f.fused.is_some() {
                        format!("DXR fused hit group '{}': {e}", f.name)
                    } else {
                        format!("DXR export '{}' ({}): {e}", f.name, f.first.target)
                    }
                })
            })
            .collect()
    }

    /// Validate the dependencies of a selected reference dispatch without
    /// initializing the runtime, consulting a fallback namespace or compiling.
    pub(crate) fn check(
        &self,
        base: &CompileOptions,
        namespace: &str,
        read: impl Fn(u128) -> Result<CompiledShader, Error>,
    ) -> Result<(), Error> {
        for kind in [RayHelper::Triangle, RayHelper::Procedural] {
            let key = kind.cache_key(base, namespace);
            let shader = read(key)?;
            validate_artifact(&shader, kind.name(), false, key, false)?;
            check_stage(&shader, kind.stage())?;
        }
        for f in &self.functions {
            let key = f.key(namespace)?;
            let shader = read(key)?;
            let fused = f.fused.is_some();
            validate_artifact(&shader, metal_name(&f.options)?, fused, key, false)?;
            if !(fused && shader.stage == ShaderStage::AnyHit) {
                check_stage(&shader, f.first.stage()?)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn historical_reference_slots_preserve_aliases_roots_and_fusion() {
        let exports = [
            ("ray", "launch", ProgramKind::RayGeneration),
            ("alias", "shade", ProgramKind::ClosestHit),
            ("closest", "shade", ProgramKind::ClosestHit),
            ("intersect", "report", ProgramKind::Intersection),
            ("any", "filter", ProgramKind::AnyHit),
        ]
        .into_iter()
        .map(|(name, target, kind)| {
            (
                name.into(),
                ReferenceExport {
                    dxil: &[],
                    target,
                    kind,
                },
            )
        })
        .collect();
        let groups = ["a", "b", "c", "d", "e"]
            .into_iter()
            .map(|name| {
                let procedural = name == "e";
                let group = HitGroupDesc {
                    export: name.into(),
                    hit_group_type: u32::from(procedural),
                    closest_hit: Some(if name == "c" { "alias" } else { "closest" }.into()),
                    any_hit: procedural.then(|| "any".into()),
                    intersection: procedural.then(|| "intersect".into()),
                };
                (name.into(), group)
            })
            .collect();
        let local = RootSignature::new_deferred(crate::RootSignatureDesc::covering(&[]));
        let roots = BTreeMap::from([("d".into(), local)]);
        let plan =
            ReferencePlan::new(&exports, &groups, None, &roots, None, &Default::default()).unwrap();
        assert_eq!(plan.slots["ray"], (1, 0));
        assert_eq!(plan.slots["a"], (2, 0));
        assert_eq!(plan.slots["b"], (2, 0));
        assert_eq!(plan.slots["c"], (3, 0));
        assert_eq!(plan.slots["d"], (4, 0));
        assert_eq!(plan.slots["e"], (5, 6));
        assert_eq!(plan.functions.len(), 6);
        assert_eq!(plan.functions[3].local.unwrap().hash(), roots["d"].hash());
        assert_eq!(plan.functions[5].first.target, "report");
        assert_eq!(plan.functions[5].fused.unwrap().target, "filter");
        for (n, f) in plan.functions.iter().enumerate() {
            assert_eq!(
                metal_name(&f.options).unwrap(),
                format!("aw2_rt_fn_{}", n + 1)
            );
        }
    }
}
