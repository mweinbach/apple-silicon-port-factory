use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

static WARNINGS: AtomicUsize = AtomicUsize::new(0);
struct Warnings;
impl log::Log for Warnings {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, r: &log::Record<'_>) {
        let s = r.args().to_string();
        if s.contains("binds writable R32_FLOAT target 0") {
            assert_eq!(r.level(), log::Level::Warn);
            assert!(
                s.contains("at t3 space 0") && s.contains("D3D12 does not define this feedback"),
                "{s}"
            );
            WARNINGS.fetch_add(1, Ordering::Relaxed);
        }
        eprintln!("{s}");
    }
    fn flush(&self) {}
}

pub(super) fn no_warning_yet() {
    assert_eq!(WARNINGS.load(Ordering::Relaxed), 0);
}

// Global pool counters are meaningful only in the isolated child.
fn storage() {
    use d3d12_metal::metal::view_pool::stats;
    let p = pipeline(VS, PS, 0);
    let f = Fixture::new(&p, texture(41, 1, 1, RT));
    for armed in [false, true] {
        f.set(0, if armed { &f.target } else { &f.other });
        let mut l = f.begin();
        let before = stats();
        for _ in 0..3 {
            Fixture::draw(&mut l, (0, 4, 5));
        }
        l.close().unwrap();
        let during = stats();
        // All three ordered copies can reuse one image in this recording.
        assert_eq!(
            during.total_texture_views - before.total_texture_views,
            u64::from(armed)
        );
        drop(l);
        assert_eq!(stats().active_views, before.active_views);
    }
}

fn missing(p: &ShaderPipeline) {
    // Same valid request as the independent compute control. Neither
    // cache contains it and neither player may invoke a compiler.
    let rs = signature(
        vec![
            Param::Constants {
                shader_register: 2,
                register_space: 3,
                num_32bit_values: 3,
            },
            Param::DescriptorTable(vec![
                range(Class::Srv, 3, 1, 2, 2),
                range(Class::Uav, 7, 2, 1, u32::MAX),
            ]),
        ],
        vec![],
    );
    let opts = dxil_metal::CompileOptions::default();
    let request = dxil_metal::CompileRequest::new(CONTROL, Some(&rs), &opts)
        .stage(dxil_metal::ShaderStage::Compute);
    let Err(e) = p.compile(&request) else {
        panic!("uncached stage succeeded")
    };
    assert!(e.to_string().contains("cache miss for key"), "{e}");
    eprintln!("expected miss {e}");
    assert_eq!(p.stats().compiles, 0);
}

#[test]
#[ignore = "cold, loose and sealed native draw feedback on Metal 4"]
fn replay() {
    let Some(file) = env::var_os("PORT_TEST_NATIVE_CHILD") else {
        d3d12_metal::metal::device().expect("Metal 4 device");
        return cache_children("draw_feedback::cache::replay");
    };
    log::set_logger(&Warnings).unwrap();
    log::set_max_level(log::LevelFilter::Warn);
    portable::activate();
    storage();
    run();
    assert_eq!(WARNINGS.load(Ordering::Relaxed), 1);
    let p = ShaderPipeline::global().unwrap();
    let stats = p.stats();
    eprintln!(
        "{:?} conversions {} disk hits {}",
        p.backend(),
        stats.compiles,
        stats.disk_hits
    );
    if p.backend() == dxil_metal::BackendKind::CacheOnly {
        assert_eq!(stats.compiles, 0);
        assert_eq!(stats.disk_hits, 4);
        if let Some(bundle) = dxil_metal::precompiled::active() {
            assert_eq!(p.converter_fingerprint(), bundle.namespace);
        }
        missing(p);
    } else {
        assert_eq!(stats.compiles, 4);
        assert_eq!(stats.disk_hits, 0);
        let file = std::path::PathBuf::from(file);
        portable::utility(file.parent().unwrap());
        fs::write(file, p.converter_fingerprint()).unwrap();
    }
    converters::assert_no_converters();
}
