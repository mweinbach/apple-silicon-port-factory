//! Use the same file-backed Metal functions during device prewarm and play.
//! The local source path is still available for development and old bundles.
use super::super::{indirect_icb, pipeline};
use dxil_metal::{precompiled, pso_cache};
use objc2::rc::Retained;
use objc2_foundation::NSString;
use objc2_metal::MTLLibrary;
use std::sync::OnceLock;

pub(in crate::metal) const VERTEX: [&str; 3] =
    ["aw2_ei_icb_vs", "aw2_ei_icb_vs_v2", "aw2_ei_icb_vs_v3"];

#[derive(Clone, Copy)]
pub(in crate::metal) enum Kernel {
    Expand,
    TessGrid,
    Icb,
    IcbV2,
    IcbV3,
    IcbClamped,
    PrepBatch,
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
    const ALL: [Self; 7] = [
        Self::Expand,
        Self::TessGrid,
        Self::Icb,
        Self::IcbV2,
        Self::IcbV3,
        Self::IcbClamped,
        Self::PrepBatch,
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
        }
    }

    pub(in crate::metal) fn get(self) -> Result<&'static super::MtlComputePso, String> {
        static PSOS: [OnceLock<Pipeline>; Kernel::ALL.len()] =
            [const { OnceLock::new() }; Kernel::ALL.len()];
        let slot = &PSOS[self as usize];
        if let Some(p) = slot.get() {
            return Ok(&p.0);
        }
        let icb = !matches!(self, Self::Expand | Self::TessGrid);
        let tg =
            (matches!(self, Self::IcbClamped) || pipeline::fast_bind_pso()).then_some([64, 1, 1]);
        let p = pipeline::compute_pipeline_from_function_tg(library(icb)?, self.name(), tg)?;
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
        .chain(VERTEX)
        .filter(|name| !names.containsObject(&NSString::from_str(name)))
        .collect();
    let result = if missing.is_empty() {
        Some(Library(lib))
    } else if missing.len() == Kernel::ALL.len() + VERTEX.len()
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

pub(in crate::metal) fn library(icb: bool) -> Result<&'static pipeline::MtlLibrary, String> {
    if let Some(lib) = bundled()? {
        return Ok(lib);
    }
    if pso_cache::is_archive_only_mode() {
        return Err("archive-only ExecuteIndirect requires bundled indirect kernels".into());
    }
    static LOCAL: [OnceLock<Result<Library, String>>; 2] = [const { OnceLock::new() }; 2];
    LOCAL[usize::from(icb)].get_or_init(|| {
        let (name, source) = if icb {
            ("indirect icb kernel", indirect_icb::SRC)
        } else {
            ("indirect kernel", super::SRC)
        };
        if precompiled::active().is_some() {
            log::warn!(target: "d3d", "legacy bundle lacks {name}, compiling the runtime MSL source locally");
        }
        pipeline::library_from_source(name, source).map(Library)
    }).as_ref().map(|l| &*l.0).map_err(Clone::clone)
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

pub(in crate::metal) fn has_bundle() -> Result<bool, String> {
    Ok(bundled()?.is_some())
}
