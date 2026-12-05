//! These are Metal link probes. No command queue or Vulkan device is created.

mod patch;
pub use super::interface::Interface;
use super::{
    input::Location,
    report::{Check, Module, Status},
};
use dxil_metal::{
    cache::run_cache_only,
    pso_cache::{Library, PipelineCache, PipelineCacheConfig},
    vulkan_shader::program,
    CompiledShader, ShaderStage,
};
use objc2::{
    rc::{autoreleasepool, Retained},
    runtime::ProtocolObject,
};
use objc2_foundation::NSString;
use objc2_metal::*;
pub use patch::PatchVertex;
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::Path};

type Key = (String, usize);
pub type Functions = BTreeMap<Key, Function>;

pub struct Function {
    lib: Library,
    name: String,
    stage: ShaderStage,
    interface: Result<Interface, String>,
}

impl Function {
    fn descriptor(&self) -> Retained<MTL4LibraryFunctionDescriptor> {
        let f = MTL4LibraryFunctionDescriptor::new();
        f.setLibrary(Some(&self.lib));
        f.setName(Some(&NSString::from_str(&self.name)));
        f
    }
}

pub struct Device {
    pub raw: Retained<ProtocolObject<dyn MTLDevice>>,
    pipelines: PipelineCache,
}

impl Device {
    pub fn open() -> Result<Self, String> {
        let raw = MTLCreateSystemDefaultDevice().ok_or("no system Metal device")?;
        if !raw.supportsFamily(MTLGPUFamily::Metal4) {
            return Err("device lacks Metal 4".into());
        }
        let pipelines = PipelineCache::open(
            &raw,
            &PipelineCacheConfig {
                dir: None,
                max_archives: 0,
                flush_on_drop: false,
            },
        )
        .map_err(|e| e.to_string())?;
        Ok(Self { raw, pipelines })
    }

    pub fn identity(&self) -> Value {
        json!({
            "name": self.raw.name().to_string(), "registry_id": format!("{:x}", self.raw.registryID()),
            "os_device": self.pipelines.device_identity_str(), "ordinary_api": "MTL4Compiler",
            "post_tessellation_api":patch::API,
            "supports_apple10":self.raw.supportsFamily(MTLGPUFamily::Apple10),
            "execution_support":"not_inferred", "draw":"not_run", "dispatch":"not_run",
            "debug_layer_env": std::env::var("MTL_DEBUG_LAYER").ok(),
            "shader_validation_env": std::env::var("MTL_SHADER_VALIDATION").ok(),
            "validation_stderr_env": std::env::var("MTL_SHADER_VALIDATION_REPORT_TO_STDERR").ok(),
            "ordinary_pipeline_builds": self.pipelines.stats().compiles,
        })
    }

    pub fn resolve(
        &self,
        shader: &CompiledShader,
        interface: Result<Interface, String>,
    ) -> Result<Function, String> {
        let lib = program::load_library(&self.raw, &shader.metallib).map_err(|e| e.to_string())?;
        Self::resolved(lib, &shader.function_name, shader.stage, interface)
    }

    pub fn resolved(
        lib: Library,
        name: &str,
        stage: ShaderStage,
        interface: Result<Interface, String>,
    ) -> Result<Function, String> {
        let f = lib
            .newFunctionWithName(&NSString::from_str(name))
            .ok_or_else(|| format!("missing Metal function {name:?}"))?;
        let expected = match stage {
            ShaderStage::Vertex => MTLFunctionType::Vertex,
            ShaderStage::Fragment => MTLFunctionType::Fragment,
            ShaderStage::Compute => MTLFunctionType::Kernel,
            stage => return Err(format!("unexpected standalone Metal stage {stage:?}")),
        };
        if f.name().to_string() != name || f.functionType() != expected {
            return Err(format!(
                "unexpected Metal export {} {:?}",
                f.name(),
                f.functionType()
            ));
        }
        Ok(Function {
            lib,
            name: name.to_owned(),
            stage,
            interface,
        })
    }

    pub fn link(
        &self,
        modules: &mut [Module],
        functions: &Functions,
        patches: &[PatchVertex],
    ) -> Vec<Check> {
        // Metal requires a void vertex return with rasterization disabled.
        // Pair real input stages instead. Cover fragments first, then vertices
        // that have not taken part in a probe. Keep all failures in the log
        // even when another real pair links the same vertex successfully.
        let paths: BTreeMap<_, _> = modules
            .iter()
            .map(|m| (m.sha256.clone(), m.paths.clone()))
            .collect();
        let mut results = BTreeMap::new();
        let mut probes = Vec::new();
        for stage in [
            ShaderStage::Compute,
            ShaderStage::Fragment,
            ShaderStage::Vertex,
        ] {
            for (key, f) in functions.iter().filter(|(_, f)| f.stage == stage) {
                if results.contains_key(key) {
                    continue;
                }
                let io = match &f.interface {
                    Ok(io) => io,
                    Err(e) => {
                        results.insert(key.clone(), Check::unsupported(e));
                        continue;
                    }
                };
                if stage == ShaderStage::Compute {
                    let mut check = self.measured(|| self.compute(f));
                    check.evidence["compute"] =
                        json!({"sha256":key.0,"entry_index":key.1,"metal_entry":f.name});
                    results.insert(key.clone(), record(&mut probes, check));
                    continue;
                }
                let matched = functions
                    .iter()
                    .filter_map(|(other, g)| {
                        let other_io = g.interface.as_ref().ok()?;
                        let (vs, fs) = match (stage, g.stage) {
                            (ShaderStage::Vertex, ShaderStage::Fragment) => {
                                ((key, f, io), (other, g, other_io))
                            }
                            (ShaderStage::Fragment, ShaderStage::Vertex) => {
                                ((other, g, other_io), (key, f, io))
                            }
                            _ => return None,
                        };
                        let extra = vs.2.extra_outputs_for(fs.2)?;
                        let rank = locality(&key.0, &other.0, &paths[&key.0], &paths[&other.0]);
                        Some(((rank, extra, other), vs, fs))
                    })
                    .min_by_key(|(rank, _, _)| *rank);
                let Some((_, (vk, vs, inputs), (fk, fs, outputs))) = matched else {
                    if stage == ShaderStage::Fragment {
                        if let Some(p) = PatchVertex::best(patches, key, io, &paths) {
                            let check = p.link(self, key, f, io);
                            results.insert(key.clone(), record(&mut probes, check));
                            continue;
                        }
                    }
                    let reason =
                        "no supplied translated partner with matching varying locations and types";
                    results.insert(key.clone(), Check::unsupported(reason));
                    continue;
                };
                let mut check = self.measured(|| self.graphics(vs, inputs, fs, outputs));
                for (name, id, shader) in [("vertex", vk, vs), ("fragment", fk, fs)] {
                    check.evidence[name] =
                        json!({"sha256": id.0, "entry_index":id.1,"metal_entry":shader.name});
                }
                let reference = record(&mut probes, check);
                for key in [vk, fk] {
                    let previous = results
                        .entry(key.clone())
                        .or_insert_with(|| reference.clone());
                    if previous.status != Status::Passed && reference.status == Status::Passed {
                        *previous = reference.clone();
                    }
                }
            }
        }
        for m in modules {
            for (index, entry) in m.entries.iter_mut().enumerate() {
                if let Some(result) = results.remove(&(m.sha256.clone(), index)) {
                    entry.synthetic_link = result;
                }
            }
        }
        probes
    }

    fn measured(&self, build: impl FnOnce() -> Check) -> Check {
        let before = self.pipelines.stats();
        let result = autoreleasepool(|_| run_cache_only(build));
        let after = self.pipelines.stats();
        if result.status == Status::Passed
            && (after.compiles != before.compiles + 1
                || after.failures != before.failures
                || after.memory_hits != before.memory_hits
                || after.archive_hits != before.archive_hits)
        {
            return Check::error("missing evidence of one fresh Metal pipeline build");
        }
        result
    }

    fn compute(&self, f: &Function) -> Check {
        match self
            .pipelines
            .compute_pipeline_from_function(None, &f.lib, &f.name)
        {
            Ok(p) => Check::passed().with(json!({
                "kind": "compute", "max_total_threads": p.maxTotalThreadsPerThreadgroup(),
            })),
            Err(e) => Check::error(e).with(json!({"kind": "compute"})),
        }
    }

    fn graphics(
        &self,
        vs: &Function,
        inputs: &Interface,
        fs: &Function,
        outputs: &Interface,
    ) -> Check {
        let desc = MTL4RenderPipelineDescriptor::new();
        desc.setVertexFunctionDescriptor(Some(&vs.descriptor()));
        let (topology, name) = inputs.topology();
        desc.setInputPrimitiveTopology(topology);
        unsafe { desc.setRasterSampleCount(1) };
        let (vd, layout) = match inputs.vertex_descriptor() {
            Ok(v) => v,
            Err(e) => return Check::unsupported(e),
        };
        desc.setVertexDescriptor(Some(&vd));
        desc.setRasterizationEnabled(true);
        desc.setFragmentFunctionDescriptor(Some(&fs.descriptor()));
        let colors = outputs.set_colors(|i, format, mask| unsafe {
            let target = desc.colorAttachments().objectAtIndexedSubscript(i);
            target.setPixelFormat(format);
            target.setWriteMask(mask);
        });
        let evidence = json!({
            "kind": "vertex_fragment", "topology": name, "samples": 1, "rasterization": true,
            "vertex_layout": layout, "vertex_interface": inputs,
            "fragment_interface": outputs, "colors": colors,
        });
        match self.pipelines.render_pipeline(None, &desc) {
            Ok(_) => Check::passed(),
            Err(e) => Check::error(e),
        }
        .with(evidence)
    }
}

fn record(probes: &mut Vec<Check>, check: Check) -> Check {
    let reference = Check::new(check.status, &check.detail).with(json!({"probe":probes.len()}));
    probes.push(check);
    reference
}

fn locality(a: &str, b: &str, left: &[Location], right: &[Location]) -> u8 {
    if a == b {
        return 0;
    }
    let mut rank = 3;
    for x in left {
        for y in right.iter().filter(|y| y.root == x.root) {
            if Path::new(&x.path).parent() == Path::new(&y.path).parent() {
                return 1;
            }
            rank = 2;
        }
    }
    rank
}
