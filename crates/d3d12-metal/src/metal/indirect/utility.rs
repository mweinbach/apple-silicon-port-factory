//! Use the same file-backed Metal functions during device prewarm and play.
//! The local source path is still available for development and old bundles.
use super::super::{indirect_icb, pipeline};
use dxil_metal::{precompiled, pso_cache};
use indirect_icb::MtlRenderPso;
use objc2::rc::Retained;
use objc2_foundation::NSString;
use objc2_metal::*;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy)]
enum Source {
    Dispatch,
    Draw,
    Mesh,
}

#[derive(Clone, Copy)]
pub(crate) enum Kernel {
    Expand,
    TessGrid,
    Icb,
    IcbV2,
    IcbV3,
    IcbClamped,
    PrepBatch,
    Mesh,
}

// The same immutable Metal library and pipelines can be used by encoders
// on different threads. Keep their retains for the lifetime of the device.
struct Library(Retained<pipeline::MtlLibrary>);
unsafe impl Send for Library {}
unsafe impl Sync for Library {}
struct Pipeline(Retained<super::MtlComputePso>);
unsafe impl Send for Pipeline {}
unsafe impl Sync for Pipeline {}

impl Kernel {
    const ALL: [Self; 8] = [
        Self::Expand,
        Self::TessGrid,
        Self::Icb,
        Self::IcbV2,
        Self::IcbV3,
        Self::IcbClamped,
        Self::PrepBatch,
        Self::Mesh,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Expand => "aw2_execute_indirect",
            Self::TessGrid => "aw2_execute_indirect_tess_grid",
            Self::Icb => "aw2_ei_icb",
            Self::IcbV2 => "aw2_ei_icb_v2",
            Self::IcbV3 => "aw2_ei_icb_v3",
            Self::IcbClamped => "aw2_ei_icb_v3_clamped",
            Self::PrepBatch => "aw2_ei_icb_prep_batch",
            Self::Mesh => "aw2_ei_mesh_icb",
        }
    }

    pub(crate) fn get(self) -> Result<&'static super::MtlComputePso, String> {
        static PSOS: [OnceLock<Pipeline>; Kernel::ALL.len()] =
            [const { OnceLock::new() }; Kernel::ALL.len()];
        let slot = &PSOS[self as usize];
        if let Some(p) = slot.get() {
            return Ok(&p.0);
        }
        let source = match self {
            Self::Expand | Self::TessGrid => Source::Dispatch,
            Self::Mesh => Source::Mesh,
            _ => Source::Draw,
        };
        let tg =
            (matches!(self, Self::IcbClamped) || pipeline::fast_bind_pso()).then_some([64, 1, 1]);
        let p = pipeline::compute_pipeline_from_function_tg(library(source)?, self.name(), tg)?;
        // An archive-only miss must leave a subsequent cold lookup possible.
        Ok(&slot.get_or_init(|| Pipeline(p)).0)
    }
}

fn bundled() -> Result<Option<&'static pipeline::MtlLibrary>, String> {
    static FILE: OnceLock<Option<Library>> = OnceLock::new();
    if let Some(result) = FILE.get() {
        return Ok(result.as_ref().map(|l| &*l.0));
    }
    let Some(file) = pso_cache::utility_library_path() else {
        return Ok(None);
    };
    let device = super::super::device().ok_or("no Metal device")?;
    let lib = pso_cache::library_from_file(&device.dev, &file)
        .map_err(|e| format!("indirect utility library: {e}"))?;
    let names = lib.functionNames();
    let missing: Vec<_> = Kernel::ALL
        .into_iter()
        .map(Kernel::name)
        .chain(Expander::ALL.map(Expander::name))
        .filter(|name| !names.containsObject(&NSString::from_str(name)))
        .collect();
    let result = if missing.is_empty() {
        Some(Library(lib))
    } else if missing.len() == Kernel::ALL.len() + Expander::ALL.len()
        && precompiled::active().is_some()
        && names.containsObject(&NSString::from_str("port_fill"))
    {
        // A sealed utility library from before indirect helpers were shipped.
        // A partial set or a broken current export is always an error.
        None
    } else {
        return Err(format!(
            "incomplete indirect utility library, missing {}",
            missing.join(", ")
        ));
    };
    Ok(FILE.get_or_init(|| result).as_ref().map(|l| &*l.0))
}

fn library(source: Source) -> Result<&'static pipeline::MtlLibrary, String> {
    if let Some(lib) = bundled()? {
        return Ok(lib);
    }
    if pso_cache::is_archive_only_mode() {
        return Err("archive-only ExecuteIndirect requires bundled indirect kernels".into());
    }
    static LOCAL: [OnceLock<Result<Library, String>>; 3] = [const { OnceLock::new() }; 3];
    LOCAL[source as usize].get_or_init(|| {
        let (name, source) = match source {
            Source::Dispatch => ("indirect kernel", super::SRC),
            Source::Draw => ("indirect icb kernel", indirect_icb::SRC),
            Source::Mesh => ("mesh indirect icb kernel", crate::mesh::MESH_ICB_SRC),
        };
        if precompiled::active().is_some() {
            log::warn!(target: "d3d", "legacy bundle lacks {name}, compiling the runtime MSL source locally");
        }
        pipeline::library_from_source(name, source).map(Library)
    }).as_ref().map(|l| &*l.0).map_err(Clone::clone)
}

// An ordinary plain dispatch needs no expansion. Keep it available with
// older sealed libraries that predate the optional use of this kernel.
pub(in crate::metal) fn optional_expand() -> Result<Option<&'static super::MtlComputePso>, String> {
    if bundled()?.is_none()
        && (precompiled::active().is_some() || pso_cache::is_archive_only_mode())
    {
        return Ok(None);
    }
    Kernel::Expand.get().map(Some)
}

pub(in crate::metal) fn prewarm_compute() -> Result<usize, String> {
    if bundled()?.is_none() {
        return Ok(0);
    }
    for k in Kernel::ALL {
        k.get()?;
    }
    Ok(Kernel::ALL.len())
}

// A miss is remembered only for optional archive probes. A caller explicitly
// creating a vertex expander can still populate the entry afterwards.
type ExpanderKey = (Vec<u32>, u32, Expander);
struct Expanders(Mutex<HashMap<ExpanderKey, Option<Retained<MtlRenderPso>>>>);
unsafe impl Send for Expanders {}
unsafe impl Sync for Expanders {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Expander {
    Draw,
    DrawV2,
    DrawV3,
    Mesh,
}

impl Expander {
    const ALL: [Self; 4] = [Self::Draw, Self::DrawV2, Self::DrawV3, Self::Mesh];

    pub(crate) fn draw(v2: bool, v3: bool) -> Self {
        if v3 {
            Self::DrawV3
        } else if v2 {
            Self::DrawV2
        } else {
            Self::Draw
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Draw => "aw2_ei_icb_vs",
            Self::DrawV2 => "aw2_ei_icb_vs_v2",
            Self::DrawV3 => "aw2_ei_icb_vs_v3",
            Self::Mesh => "aw2_ei_mesh_icb_vs",
        }
    }

    /// Rasterization-disabled vertex pipelines can serialize and appear
    /// in the index but fail to reopen. MSL §5.11 requires a void vertex
    /// return for these buffer writes. For bundled play use the matching
    /// prewarmed compute kernel unless Metal can return the actual PSO.
    pub(crate) fn in_pass(self, formats: &[u32], samples: u32) -> Result<bool, String> {
        if !indirect_icb::in_pass() {
            return Ok(false);
        }
        if bundled()?.is_none() {
            return Ok(true);
        }
        Ok(self.lookup(formats, samples, true)?.is_some())
    }

    pub(crate) fn get(
        self,
        formats: &[u32],
        samples: u32,
    ) -> Result<Retained<MtlRenderPso>, String> {
        self.lookup(formats, samples, false)?
            .ok_or("missing ICB expander".into())
    }

    fn lookup(
        self,
        rtv_formats: &[u32],
        sample_count: u32,
        probe: bool,
    ) -> Result<Option<Retained<MtlRenderPso>>, String> {
        static E: OnceLock<Expanders> = OnceLock::new();
        let e = E.get_or_init(|| Expanders(Mutex::new(HashMap::new())));
        let key = (rtv_formats.to_vec(), sample_count.max(1), self);
        if let Some(p) = e.0.lock().unwrap().get(&key) {
            if probe || p.is_some() {
                return Ok(p.clone());
            }
        }
        let lib = library(if self == Self::Mesh {
            Source::Mesh
        } else {
            Source::Draw
        })?;
        let fn_name = self.name();
        let (label, salt) = match self {
            Self::Draw => ("aw2 ExecuteIndirect expander", "d3d12-metal ei expander v1"),
            Self::DrawV2 => (
                "aw2 ExecuteIndirect expander v2",
                "d3d12-metal ei expander v2",
            ),
            Self::DrawV3 => (
                "aw2 ExecuteIndirect expander v3",
                "d3d12-metal ei expander v3",
            ),
            Self::Mesh => (
                "aw2 ExecuteIndirect mesh expander",
                "d3d12-metal ei mesh expander v1",
            ),
        };
        let desc = MTL4RenderPipelineDescriptor::new();
        desc.setVertexFunctionDescriptor(Some(&pipeline::function_descriptor(lib, fn_name)));
        desc.setRasterizationEnabled(false);
        desc.setLabel(Some(&objc2_foundation::NSString::from_str(label)));
        let ca = desc.colorAttachments();
        for (i, f) in rtv_formats.iter().enumerate().take(8) {
            let a = unsafe { ca.objectAtIndexedSubscript(i) };
            a.setPixelFormat(crate::format::info(*f).mtl);
        }
        unsafe { desc.setRasterSampleCount(key.1 as usize) };
        desc.setInputPrimitiveTopology(MTLPrimitiveTopologyClass::Point);
        let mut h = dxil_metal::hash::KeyHasher::new(salt);
        h.bytes(format!("{:?}|{}", key.0, key.1).as_bytes());
        let cache = pipeline::pso_cache()?;
        let build = || cache.render_pipeline(Some(h.finish()), &desc);
        let pso = if probe {
            match dxil_metal::pso_cache::run_archive_only(build) {
                Ok(p) => p,
                Err(reason) => {
                    log::info!(target: "d3d", "{fn_name} unavailable for {key:?} ({reason}), using GPU compute ICB expansion");
                    return Ok(e.0.lock().unwrap().entry(key).or_default().clone());
                }
            }
        } else {
            build().map_err(|e| format!("ExecuteIndirect expander: {e}"))?
        };
        e.0.lock().unwrap().insert(key, Some(pso.clone()));
        Ok(Some(pso))
    }
}
