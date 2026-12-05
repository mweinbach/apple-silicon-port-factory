//! Whole-image transfers with real aliasing, final descriptor writes, guarded
//! dispatch and readback. The fixture shaders are the compiler proof inputs.
use super::*;
use d3d12_metal::metal::cmdlist::Barrier;
use descriptor::resource_heap as heap;
use io::{placed, shared, Transfer};
use std::time::{Duration, Instant};

#[path = "handoff/clear_growth.rs"]
mod clear_growth;
#[path = "handoff/color.rs"]
mod color;
#[path = "handoff/io.rs"]
mod io;
#[path = "handoff/sample.rs"]
mod sample;
#[path = "handoff/tiles.rs"]
mod tiles;
#[path = "handoff/volume.rs"]
mod volume;
#[path = "handoff/witness.rs"]
mod witness;

const MISSING: &str = "without a matching aliasing barrier";
const NO_WRITE: &str = "no confirmed ordered invalidation";
const UAV: u32 = resource_flags::ALLOW_UNORDERED_ACCESS;
const RT: u32 = resource_flags::ALLOW_RENDER_TARGET;

static WARNINGS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
struct Diagnostics;
impl log::Log for Diagnostics {
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        m.target() == "d3d" && m.level() <= log::Level::Warn
    }
    fn log(&self, r: &log::Record<'_>) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let text = r.args().to_string();
        eprintln!("{} {text}", r.level());
        if text.contains("compatibility placed image ")
            || text.contains("compatibility placed color clear ")
        {
            WARNINGS.lock().unwrap().push(text);
        }
    }
    fn flush(&self) {}
}

fn image(format: u32, [w, h, d]: [u32; 3], flags: u32) -> ResourceDesc {
    ResourceDesc {
        Dimension: if d == 1 {
            dim::TEXTURE2D
        } else {
            dim::TEXTURE3D
        },
        Width: w.into(),
        Height: h,
        DepthOrArraySize: d as u16,
        MipLevels: 1,
        Format: format,
        SampleCount: 1,
        Flags: flags,
        ..Default::default()
    }
}

fn begin(a: &CommandAllocator) -> CommandList {
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(a).unwrap();
    l
}

fn transition(r: &Resource, before: u32, after: u32) -> Barrier {
    Barrier::Transition(r as *const _ as usize, before, after)
}

// A readback in the same command list can race a UAV store. Order the
// blit and restore the caller's state for later uses of the same image.
fn snapshot(l: &mut CommandList, r: &Resource, state: u32) -> Transfer {
    l.barrier_list(&[transition(r, state, 0x800)]);
    let data = Transfer::download(l, r);
    l.barrier_list(&[transition(r, 0x800, state)]);
    data
}

fn execute(q: &Queue, mut l: CommandList) {
    l.close().unwrap();
    q.try_submit(&[&l.cb]).unwrap();
    drop(l);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
}

fn decline(q: &Queue, l: &CommandList, reason: &str) {
    let before = q.last_submitted();
    let warnings = WARNINGS.lock().unwrap().len();
    let e = q.try_submit(&[&l.cb]).unwrap_err();
    assert!(e.contains(reason), "{e}");
    assert_eq!(q.last_submitted(), before);
    assert_eq!(WARNINGS.lock().unwrap().len(), warnings);
    assert_eq!(q.take_submission_error(), None);
}

// Always unblock the queue, including if an assertion fails under the wait.
struct Gate(Fence);
impl Gate {
    fn hold(q: &Queue) -> Self {
        let gate = Self(Fence::new(0).unwrap());
        q.wait(&gate.0, 1);
        gate
    }
}
impl Drop for Gate {
    fn drop(&mut self) {
        self.0.signal_cpu(1);
    }
}

// Public queue retirement can precede delivery of Metal commit feedback.
// Only that exact delay is retryable. No admission may consume pending bits.
fn after_feedback(mut send: impl FnMut() -> Result<u64, String>) {
    let end = Instant::now() + Duration::from_secs(5);
    while let Err(e) = send() {
        assert!(e.contains(NO_WRITE) && Instant::now() < end, "{e}");
        std::thread::yield_now();
    }
}

struct Dispatch {
    p: Arc<ComputePipeline>,
    h: DescriptorHeap,
}
impl Dispatch {
    fn new(
        code: &[u8],
        inputs: &[&Resource],
        outputs: &[&Resource],
        cb: Option<&Resource>,
    ) -> Self {
        let (i, o) = (inputs.len() as u32, outputs.len() as u32);
        let mut ranges = vec![range(Class::Srv, 0, 0, i, 0), range(Class::Uav, 0, 0, o, i)];
        if cb.is_some() {
            ranges.push(range(Class::Cbv, 0, 0, 1, i + o));
        }
        let rs = signature(vec![Param::DescriptorTable(ranges)], vec![]);
        let p = Arc::new(
            ComputePipeline::new_with_all_opts(rs, code, "image stores", true, false).unwrap(),
        );
        assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
        let this = Self {
            p,
            h: heap::new(i + o + u32::from(cb.is_some()), true, "handoff").unwrap(),
        };
        for (n, r) in inputs.iter().enumerate() {
            this.srv(n, r);
        }
        for (n, r) in outputs.iter().enumerate() {
            this.uav(inputs.len() + n, r);
        }
        if let Some(r) = cb {
            this.cbv((i + o) as usize, r);
        }
        this
    }
    fn addr(&self, n: usize) -> usize {
        self.h.cpu_base + n * self.h.descriptor_size() as usize
    }
    fn srv(&self, n: usize, r: &Resource) {
        unsafe { heap::write_srv(self.addr(n), Some(r), None).unwrap() };
    }
    fn uav(&self, n: usize, r: &Resource) {
        unsafe { heap::write_uav(self.addr(n), Some(r), None, None).unwrap() };
    }
    fn cbv(&self, n: usize, r: &Resource) {
        unsafe { heap::write_cbv(self.addr(n), Some((r.gpu_va, 256))) };
    }
    fn bind(&self, l: &mut CommandList) {
        l.set_compute_pipeline(self.p.clone());
        l.set_descriptor_heaps(self.h.gpu_base, 0);
        l.compute_root
            .set_root_signature(self.p.rs.clone())
            .unwrap();
        l.compute_root.set_table(0, self.h.gpu_base).unwrap();
    }
    fn run(&self, l: &mut CommandList, [x, y, z]: [u32; 3]) {
        self.bind(l);
        l.dispatch(x, y, z).unwrap();
    }
}

#[test]
fn placed_image_submission() {
    cached_images("handoff::placed_image_submission", direct_images);
}

#[test]
fn sampled_image_submission() {
    cached_images("handoff::sampled_image_submission", sample::run);
}

fn direct_images(q: &Queue) {
    volume::run(q);
    color::run(q);
    witness::run(q);
    let warnings = WARNINGS.lock().unwrap();
    for required in [
        "possible SRV read",
        "GPU zero-origin check",
        "unwritten texels",
        "transparent black",
    ] {
        assert!(
            warnings.iter().any(|s| s
                .to_ascii_lowercase()
                .contains(&required.to_ascii_lowercase())),
            "missing {required}"
        );
    }
}

fn cached_images(test: &str, run: impl FnOnce(&Queue)) {
    let Some(file) = env::var_os("PORT_TEST_NATIVE_CHILD") else {
        return cache_children(test);
    };
    log::set_logger(&Diagnostics).unwrap();
    log::set_max_level(log::LevelFilter::Warn);
    portable::activate();
    let q = Queue::new(ListType::Direct, "placed image ordering").unwrap();
    run(&q);
    q.wait_idle();
    converters::assert_no_converters();
    let pipeline = ShaderPipeline::global().unwrap();
    let stats = pipeline.stats();
    eprintln!(
        "placed image compiles={} disk_hits={}",
        stats.compiles, stats.disk_hits
    );
    if env::var("PORT_SHADER_BACKEND").unwrap() == "cache-only" {
        assert_eq!(stats.compiles, 0);
        assert!(stats.disk_hits > 0);
    } else {
        assert!(stats.compiles > 0);
        let file = std::path::Path::new(&file);
        portable::utility(file.parent().unwrap());
        fs::write(file, pipeline.converter_fingerprint()).unwrap();
    }
}
