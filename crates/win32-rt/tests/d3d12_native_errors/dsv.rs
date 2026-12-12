//! CPU DSVs are snapshots. Exercise an indexed draw through the actual
//! guest slots, reuse both descriptor handles, and rebind before Close.
use super::com::*;
use d3d12::cmdlist::CopyLocation;
use d3d12::pso::{self, StreamDesc};
use d3d12_metal::{
    layout::PlacedFootprint,
    metal::{
        cmdlist::depth_trace_enabled,
        descriptor::heap_kind,
        pso_manifest::{PsoManifest, PsoRecipe},
    },
};
use std::{
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};

// Select one compatible recipe from the cold child's own portable manifest.
// The other PSO shares its shaders but has a different DSV format.
pub(super) fn compatible_recipe(root: &Path) -> String {
    let manifest = PsoManifest::load(root.join("recipes")).unwrap();
    let mut hits = manifest
        .entries
        .iter()
        .filter(|e| matches!(e.recipe, PsoRecipe::Graphics { dsv_format: 20, .. }));
    let key = hits.next().expect("missing DSV recipe").key;
    assert!(hits.next().is_none());
    format!("{key:032x}")
}

const FIRST: usize = 34_368;

pub(super) fn indexed_probe() -> String {
    format!("36,1,{FIRST},0,0")
}

struct Trace;
static OBSERVATIONS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

impl log::Log for Trace {
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        m.target() == "d3d"
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            let row = record.args().to_string();
            if row.starts_with("indexed depth observation ") {
                eprintln!("{row}");
                OBSERVATIONS.lock().unwrap().push(row);
            } else if row.starts_with("recipe trace event=") {
                eprintln!("{row}");
                EVENTS.lock().unwrap().push(row);
            }
        }
    }

    fn flush(&self) {}
}

// A timeline signal can race the host feedback callback.
fn check_events(key: &str, pso: u32, view: u32) {
    let accepted = (pso, view) == (20, 20);
    let observed = std::mem::take(&mut *OBSERVATIONS.lock().unwrap());
    assert_eq!(observed.len(), usize::from(depth_trace_enabled()), "{observed:?}");
    if let Some(row) = observed.first() {
        for expected in [
            format!("args=(36, 1, {FIRST}, 0, 0) returned_ok={accepted}"),
            format!("raw_dsv=[{view}, 3, 0, 0]"),
            "bound_handle=".into(),
            "created_handle=".into(),
            "last_draw_pass=[".into(),
        ] {
            assert!(row.contains(&expected), "{row}");
        }
        let active = row.split_once("active=[").unwrap().1.split_once("] recording=[").unwrap().0;
        assert!(active.contains("ps_producer=native-dxil"), "{row}");
        assert_eq!(active.contains(&format!("recipe={key} ")), pso == 20, "{row}");
    }

    let start = Instant::now();
    while accepted
        && !EVENTS
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.contains("event=metal_complete"))
    {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "missing Metal feedback"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let rows = std::mem::take(&mut *EVENTS.lock().unwrap());
    let matching = |name: &str| {
        let prefix = format!("recipe trace event={name} ");
        rows.iter()
            .filter(move |s| s.starts_with(&prefix))
            .collect::<Vec<_>>()
    };
    assert!(!matching("ready").is_empty(), "{rows:?}");
    assert_eq!(matching("record").len(), 1, "{rows:?}");
    let row = matching("record")[0];
    let ticket = row
        .split_whitespace()
        .find(|s| s.starts_with("ticket="))
        .unwrap();
    for r in &rows {
        if !r.contains("event=attachments ") {
            assert!(
                r.contains(&format!("recipe={key} ")) && r.contains("ps_producer=native-dxil"),
                "{r}"
            );
        }
        if !r.contains("event=ready ") {
            assert!(r.split_whitespace().any(|s| s == ticket), "{r}");
        }
    }
    for name in ["attachments", "final_bindings"] {
        assert_eq!(
            matching(name).len(),
            usize::from(depth_trace_enabled()),
            "{rows:?}"
        );
    }
    if depth_trace_enabled() {
        let r = matching("attachments")[0];
        for expected in [
            "raw_dsv=[20, 3, 0, 0]",
            "color0=[Load/Store",
            "transient=true",
            "depth=[DontCare/DontCare",
            "stencil=[DontCare/DontCare",
        ] {
            assert!(r.contains(expected), "{r}");
        }
        assert!(matching("final_bindings")[0].contains("final_close_dsv=None"));
    }
    for (name, expected) in [
        ("admitted", "feedback=true"),
        ("commit_attempt", "part=0"),
        ("metal_complete", "success=true"),
    ] {
        let hits = matching(name);
        assert_eq!(hits.len(), usize::from(accepted), "{rows:?}");
        if accepted {
            assert!(
                hits[0].contains(expected) && hits[0].contains("draws=1 "),
                "{rows:?}"
            );
        }
    }
}

fn pipeline(d: &Com, root: &Com, format: u32) -> Com {
    let vs = include_bytes!("../../../dxil-metal/tests/fixtures/entry_v2.vs.dxil");
    let ps = include_bytes!("../../../d3d12-metal/tests/fixtures/placed_stencil.ps.dxil");
    // Pointer-aligned D3D12 pipeline stream. Disable culling, depth and
    // stencil, but require an exact DSV format for the render pass.
    let keep = 1 | (1 << 32);
    let always = 1 | (8 << 32);
    let words = [
        0,
        root.0 as u64,
        1,
        vs.as_ptr() as u64,
        vs.len() as u64,
        2,
        ps.as_ptr() as u64,
        ps.len() as u64,
        10 | (3 << 32),
        1,
        0,
        1 << 32,
        0,
        0, // rasterizer
        11,
        2 << 32,
        0xffff << 32,
        keep,
        always,
        keep,
        always,         // depth/stencil
        14 | (3 << 32), // triangles
        15 | (2 << 32),
        0,
        0,
        0,
        1 << 32, // one RGBA32_FLOAT output
        16 | (u64::from(format) << 32),
    ];
    let desc = StreamDesc {
        size: size_of_val(&words),
        stream: words.as_ptr().cast(),
    };
    let p = create(ID3D12PipelineState1, |out| {
        call!(d, CreatePipelineState(
            &desc => *const StreamDesc, &IID_ID3D12PipelineState => *const Guid, out => *mut P
        ) -> HRESULT)
    });
    let pso::PipelineKind::Graphics(g) = &unsafe { pso::pso_from_ptr(p.0) }.unwrap().kind else {
        panic!("expected a graphics pipeline")
    };
    assert!(g.vs.producer.is_native() && g.ps.as_ref().unwrap().producer.is_native());
    p
}

fn handles(d: &Com, kind: u32) -> (Com, usize, usize) {
    let desc = DescriptorHeapDesc {
        Type: kind,
        NumDescriptors: 2,
        ..Default::default()
    };
    let h = create(ID3D12DescriptorHeap, |out| {
        call!(d, CreateDescriptorHeap(
            &desc => *const DescriptorHeapDesc, &IID_ID3D12DescriptorHeap => *const Guid, out => *mut P
        ) -> HRESULT)
    });
    let mut cpu = 0;
    call!(h, GetCPUDescriptorHandleForHeapStart(&mut cpu => *mut usize) -> *mut usize);
    let stride = call!(d, GetDescriptorHandleIncrementSize(kind => u32) -> u32);
    (h, cpu, cpu + stride as usize)
}

fn draw(pipeline_format: u32, view_format: u32, tracing: bool) {
    let d = device();
    let q = d.queue();
    let a = d.alloc();
    let root = d.root(vec![]);
    let pso = pipeline(&d, &root, pipeline_format);
    let props = HeapProperties {
        Type: heap_type::DEFAULT,
        ..Default::default()
    };
    let heap = HeapDesc {
        SizeInBytes: 65536,
        Properties: props,
        ..Default::default()
    };
    let storage = create(
        ID3D12Heap1,
        |out| call!(d, CreateHeap(&heap => *const HeapDesc, &IID_ID3D12Heap => *const Guid, out => *mut P) -> HRESULT),
    );
    let ds = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: 8,
        Height: 2,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: 19,
        SampleCount: 1,
        Flags: resource_flags::ALLOW_DEPTH_STENCIL,
        ..Default::default()
    };
    let depth = create(ID3D12Resource2, |out| {
        call!(d, CreatePlacedResource(storage.0 => P, 0 => u64, &ds => *const ResourceDesc,
            0 => u32, null() => *const ClearValue, &IID_ID3D12Resource => *const Guid, out => *mut P) -> HRESULT)
    });
    let rt = ResourceDesc {
        Format: 2,
        Flags: resource_flags::ALLOW_RENDER_TARGET,
        ..ds
    };
    let color = create(ID3D12Resource2, |out| {
        call!(d, CreateCommittedResource(&props => *const HeapProperties, 0 => u32,
            &rt => *const ResourceDesc, 4 => u32, null() => *const ClearValue,
            &IID_ID3D12Resource => *const Guid, out => *mut P) -> HRESULT)
    });
    let (_colors, rtv, _) = handles(&d, heap_kind::RTV);
    let (depths, src, dsv) = handles(&d, heap_kind::DSV);
    call!(d, CreateRenderTargetView(color.0 => P, null() => *const [u32; 6], rtv => usize) -> ());
    let set = |handle, format| {
        let desc = [format, 3, 0, 0, 0, 0];
        call!(d, CreateDepthStencilView(depth.0 => P, &desc => *const [u32; 6], handle => usize) -> ());
    };
    set(src, view_format);
    call!(d, CopyDescriptorsSimple(1 => u32, dsv => usize, src => usize, heap_kind::DSV => u32) -> ());
    // Twelve full-screen triangles. Exercise a 16-bit index offset above 64 KiB.
    let mut indices = vec![0; FIRST / 2];
    indices.extend([1 << 16, 2, 1 | (2 << 16)].repeat(6));
    let ib = d.upload(&indices);
    let ibv = [
        call!(ib, GetGPUVirtualAddress() -> u64),
        indices.len() as u64 * 4 | (57 << 32),
    ];
    let readback = d.buffer(128, heap_type::READBACK, 0, 0x400);
    let seed = d.upload(&[0xdeadbeef; 128]);
    let init = d.list(&a, null_mut());
    init.copy(&readback, &seed, 512);
    assert_eq!(init.close(), S_OK);
    q.execute(&[&init]);
    q.sync(&d.fence(), 1);

    let invalid = pipeline_format != 20 || view_format != 20;
    // Leave a real successful draw on each poisoned list. Neither a recorded
    // recipe nor its earlier attachment actions prove that the list ran.
    let prior = invalid.then(|| pipeline(&d, &root, 20));
    let l = d.list(&a, prior.as_ref().unwrap_or(&pso).0);
    let viewport = Viewport {
        w: 8.,
        h: 2.,
        max_depth: 1.,
        ..Default::default()
    };
    let scissor = Rect {
        right: 8,
        bottom: 2,
        ..Default::default()
    };
    call!(l, SetGraphicsRootSignature(root.0 => P) -> ());
    call!(l, IASetPrimitiveTopology(4 => u32) -> ());
    call!(l, IASetIndexBuffer(&ibv => *const [u64; 2]) -> ());
    call!(l, RSSetViewports(1 => u32, &viewport => *const Viewport) -> ());
    call!(l, RSSetScissorRects(1 => u32, &scissor => *const Rect) -> ());
    l.transition(&depth, 0, 0x10);
    if prior.is_some() {
        call!(l, DiscardResource(depth.0 => P, null() => *const c_void) -> ());
        set(src, 20);
        call!(l, OMSetRenderTargets(1 => u32, &rtv => *const usize, 0 => i32, &src => *const usize) -> ());
        call!(l, DrawInstanced(3 => u32, 1 => u32, 0 => u32, 0 => u32) -> ());
        call!(l, SetPipelineState(pso.0 => P) -> ());
    }
    call!(l, OMSetRenderTargets(1 => u32, &rtv => *const usize, 0 => i32, &dsv => *const usize) -> ());
    // Invert validity in the heap. Neither handle has to remain live.
    let replacement = if view_format == 20 { 45 } else { 20 };
    set(src, replacement);
    set(dsv, replacement);
    drop(depths);
    // Successful no-ops share four arguments with the traced call. Neither
    // should generate an observation or be counted as a recorded draw.
    call!(l, DrawIndexedInstanced(36 => u32, 0 => u32, FIRST as u32 => u32, 0 => i32, 0 => u32) -> ());
    call!(l, DrawIndexedInstanced(0 => u32, 1 => u32, FIRST as u32 => u32, 0 => i32, 0 => u32) -> ());
    call!(l, DrawIndexedInstanced(36 => u32, 1 => u32, FIRST as u32 => u32, 0 => i32, 0 => u32) -> ());
    call!(l, OMSetRenderTargets(0 => u32, null() => *const usize, 0 => i32, null() => *const usize) -> ());
    l.transition(&color, 4, 0x800);
    let from = CopyLocation {
        resource: color.0,
        ty: 0,
        _pad: 0,
        u: PlacedFootprint::default(),
    };
    let to = CopyLocation {
        resource: readback.0,
        ty: 1,
        _pad: 0,
        u: PlacedFootprint {
            width: 8,
            height: 2,
            depth: 1,
            format: 2,
            row_pitch: 256,
            ..Default::default()
        },
    };
    call!(l, CopyTextureRegion(&to => *const CopyLocation, 0 => u32, 0 => u32, 0 => u32,
        &from => *const CopyLocation, null() => *const c_void) -> ());
    if invalid {
        assert_eq!(l.close(), E_FAIL);
        assert_eq!(l.reset_list(&a), E_FAIL);
        assert_eq!(d.reason(), S_OK);
        q.execute(&[&l]);
        assert_eq!(d.reason(), DXGI_ERROR_INVALID_CALL);
        let e = d.diagnostic();
        eprintln!("refused indexed draw: {e}");
        assert!(e.contains("list 0 failed Close (0x80004005)"), "{e}");
        assert!(
            e.contains("DrawIndexedInstanced(36, 1, 34368, 0, 0)"),
            "{e}"
        );
        assert!(e.contains("invalid inactive depth/stencil view"), "{e}");
        let reason = if view_format != 20 {
            "inexact DSV descriptor"
        } else {
            "pipeline DSV format differs from resource family"
        };
        assert!(
            e.contains(reason) && e.contains("rejected_draw_actions=none"),
            "{e}"
        );
        assert!(
            e.contains(&format!("pipeline_format={pipeline_format} samples=1 ")),
            "{e}"
        );
        if depth_trace_enabled() {
            if tracing {
                assert!(
                    e.contains("recorded_tickets=[") && !e.contains("recorded_tickets=[]"),
                    "{e}"
                );
            }
            for expected in [
                format!("raw_dsv=[{view_format}, 3, 0, 0]"),
                format!("created_handle={src:#x}"),
                format!("bound_handle={dsv:#x}"),
                format!("execute_list={:#x}", l.0 as usize),
                format!("queue_handle={:#x}", q.0 as usize),
            ] {
                assert!(e.contains(&expected), "{e}");
            }
            for expected in [
                "ps_producer=native-dxil",
                "transition flags=0x0 sub=0x0 before=0x0 after=0x10",
                "discard rects_first_count=None",
                "transient=true",
                "depth=[DontCare/DontCare",
                "stencil=[DontCare/DontCare",
                "final_close_dsv=None",
            ] {
                assert!(e.contains(expected), "{e}");
            }
        } else {
            assert!(!e.contains("recent_recorded="), "{e}");
        }
        q.metal_queue().wait_idle();
        readback.check_words(&[0xdeadbeef; 128]);
        return;
    }
    assert_eq!(l.close(), S_OK);
    // On one replay, put the only traced list past the queue's inline array.
    // Its completion must still be attached to its own native recording.
    let overflow = tracing && std::env::var("PORT_ASYNC_COMMIT").as_deref() == Ok("1");
    let mut prefix = Vec::new();
    if overflow {
        for _ in 0..8 {
            let dst = d.buffer(1, heap_type::READBACK, 0, 0x400);
            let copy = d.list(&a, null_mut());
            copy.copy(&dst, &seed, 4);
            assert_eq!(copy.close(), S_OK);
            prefix.push((copy, dst));
        }
    }
    let mut lists: Vec<_> = prefix.iter().map(|(copy, _)| copy).collect();
    lists.push(&l);
    q.execute(&lists);
    assert_eq!(d.reason(), S_OK, "{}", d.diagnostic());
    q.sync(&d.fence(), 1);
    for (_, dst) in &prefix {
        dst.check_words(&[0xdeadbeef]);
    }
    for row in readback.read::<128>().chunks_exact(64) {
        for pixel in row[..32].chunks_exact(4) {
            assert_eq!(pixel, [2f32, 3., 5., 7.].map(f32::to_bits));
        }
        assert_eq!(row[32..], [0xdeadbeef; 32]);
    }
    eprintln!("accepted indexed draw preserved 16 colors and row padding after DSV heap reuse");
}

pub(super) fn run() {
    let key = std::env::var("PORT_D3D12_TRACE_RECIPES").ok();
    assert_eq!(
        key.is_some(),
        std::env::var("PORT_SHADER_BACKEND").as_deref() == Ok("cache-only"),
        "each native cache-only child must trace the compatible recipe"
    );
    if key.is_some() {
        log::set_logger(&Trace).unwrap();
        log::set_max_level(log::LevelFilter::Warn);
    }
    for (pso, view) in [
        (20, 20),
        (20, 45), // Inexact DXGI view with identical normalized Metal storage.
        (40, 20), // Exact view, incompatible pipeline.
    ] {
        draw(pso, view, key.is_some());
        if let Some(key) = &key {
            check_events(key, pso, view);
        }
    }
}
