//! Binary16 samples observed at the output of original, authored DXIL.
//! Compare raw binary32 words, including the signs of exact zeros.
use super::*;
#[path = "half/state.rs"]
mod cases;
#[path = "half/oracle.rs"]
mod oracle;
#[path = "half/routes.rs"]
pub(super) mod routes;

const EDGES: &[u8] = include_bytes!("../../fixtures/packed_filter.edges.dxil");
const GRAD: &[u8] = include_bytes!("../../fixtures/packed_filter.gradient.dxil");

fn rgba(c: [u16; 4]) -> [u8; 8] {
    std::array::from_fn(|i| c[i / 2].to_le_bytes()[i % 2])
}

fn ramp(q: &Queue, producer: ShaderProducer) {
    let inputs: Vec<_> = (0..=256)
        .map(|i| [0.25 + i as f32 / 512., 0.5, 0.5, 0.])
        .collect();
    let p = Probe::with_producer(EDGES, &inputs, 4 * inputs.len(), producer);
    let plane = upload_bytes(q, dim::TEXTURE2D, [2, 2, 1], 1, 0, 10, |_, _, x, _, _| {
        rgba([
            0x3800 + x as u16,
            [0x3400, 0x3a00][x as usize],
            0xb800 + x as u16,
            0x8000,
        ])
    });
    let volume = upload_bytes(q, dim::TEXTURE3D, [2; 3], 1, 0, 34, |_, _, x, y, z| {
        let side = (x ^ y ^ z) as usize;
        ([0xfbffu16, 0x7bff][side] as u32 | ([1u32, 2][x as usize] << 16)).to_le_bytes()
    });
    p.image(2, Some(&plane), &[10, 4, ID, 0, 0, 1]);
    p.image(4, Some(&volume), &[34, 8, ID, 0, 0, 1]);
    p.sampler(0, state());
    let result = p.read(q, &p.record(inputs.len() as u32));
    let mut different = 0;
    for (i, row) in result.chunks_exact(4).enumerate() {
        let f = i as f32 / 256.;
        let red = 0.5 + f / 2048.;
        let expected = [red, 0.25 + f / 2., -red, -0.0].map(f32::to_bits);
        different += usize::from(row[0][0] != expected[0]);
        if producer == ShaderProducer::NativeDxil {
            assert_eq!(row[0], expected, "2D {i}/256");
            assert_eq!(
                row[2],
                [0., (1. + f) * 2f32.powi(-24), 0., 1.].map(f32::to_bits),
                "3D {i}/256"
            );
        }
    }
    eprintln!(
        "{producer:?} RGBA16F red differs at {different}/257, midpoint {:?}",
        result[512].map(f32::from_bits)
    );
}

#[test]
#[ignore = "physical M3 Ultra reference observation, no agreement requirement"]
fn reference() {
    let q = Queue::new(ListType::Direct, "reference half samples").unwrap();
    ramp(&q, ShaderProducer::Msc);
}

pub(super) fn run(q: &Queue) {
    ramp(q, ShaderProducer::NativeDxil);
    oracle::run(q);
    cases::run(q);
    routes::run(q, false);
}

#[test]
#[ignore = "offline Metal compilation and physical readbacks"]
fn physical() {
    let q = Queue::new(ListType::Direct, "native half samples").unwrap();
    run(&q);
    converters::assert_no_converters();
}

#[test]
#[ignore = "fresh prefer-native process with shared physical descriptor heaps"]
fn shared() {
    let q = Queue::new(ListType::Direct, "shared half samples").unwrap();
    routes::run(&q, true);
    let pipeline = ShaderPipeline::global().unwrap();
    let stats = pipeline.stats();
    eprintln!(
        "{} conversions, {} disk hits, {}",
        stats.compiles,
        stats.disk_hits,
        pipeline.converter_fingerprint()
    );
    // Each pipeline asserts the actual producer. Mixed discovery also
    // opens the reference compiler to identify its cache namespace.
    if std::env::var("PORT_SHADER_BACKEND").as_deref() == Ok("cache-only") {
        assert_eq!(stats.compiles, 0);
        assert!(stats.disk_hits > 0);
        converters::assert_no_converters();
    } else {
        assert_eq!(
            std::env::var("PORT_SHADER_COMPILER").unwrap(),
            "prefer-native"
        );
    }
}
