//! Exercise each size, nonzero origins, both defined object branches and
//! both color targets. Compute the oracle in logical framebuffer coordinates.

use super::{buffers, close, matrices, rgba, vertices, CompiledShader, Gpu, Inputs, Value};
use crate::spirv_metal::extensions::image::{
    FragmentBuiltin, FragmentContract, FragmentRegion, FRAGMENT_REGIONS,
};

const SCREEN: [u32; 2] = [32, 24];
const PIXELS: usize = (SCREEN[0] * SCREEN[1]) as usize;
// Twelve 8x8 regions. Masks are expected built-in values. Densities
// independently drive the EXT path using its documented no-filter policy.
const MASKS: [u32; 12] = [0, 4, 1, 5, 6, 9, 10, 0, 2, 8, 5, 0];
const DENSITIES: [[u8; 2]; 12] = [
    [255, 255],
    [127, 255],
    [255, 127],
    [127, 127],
    [127, 63],
    [63, 127],
    [63, 63],
    [255, 255],
    [255, 63],
    [63, 255],
    [127, 127],
    [255, 255],
];

fn regions(density: bool) -> Vec<FragmentRegion> {
    MASKS
        .iter()
        .enumerate()
        .map(|(i, &bits)| {
            let origin = [i as u32 % 4 * 8, i as u32 / 4 * 8];
            if density {
                FragmentRegion::density_rg8(origin, [8, 8], DENSITIES[i]).unwrap()
            } else {
                FragmentRegion::shading_rate(origin, [8, 8], bits).unwrap()
            }
        })
        .collect()
}

fn texel(x: u8, y: u8, sphere: bool) -> [u8; 4] {
    if sphere {
        [2 + 6 * x, 13 + 9 * y, 97, 255]
    } else {
        [4 + 8 * x, 17 + 8 * y, 31, 197]
    }
}

fn inputs(gpu: &Gpu, vs: &Value, fs: &Value, attributes: bool, mode: u32, sphere: bool) -> Inputs {
    let uniforms = |_| {
        let mut words = matrices(mode);
        if sphere {
            // Translate to Z=-4 via push constants and project to Z=0.5.
            // For these positions and +Z normals, the original lighting
            // clamps both diffuse and specular to zero across the triangle.
            words[10] = (-0.125f32).to_bits();
        }
        words
    };
    let mut input = Inputs {
        vertex: buffers(vs, sphere, uniforms),
        fragment: buffers(fs, sphere, uniforms),
        ..Default::default()
    };
    if attributes {
        // Offset the UV ramp by an eighth of a texel so both axes avoid
        // nearest-neighbor ties at the centers of even-sized fragments.
        let mut data = vertices(|u| u + 0.125 / 32.);
        for vertex in data.chunks_exact_mut(8) {
            let y = f32::from_bits(vertex[1]);
            vertex[7] = ((y + 1.) * 0.5 + 0.125 / 24.).to_bits();
        }
        input.vertex.push((12, data));
    }
    for b in fs["bindings"].as_array().unwrap() {
        let i = b["index"].as_u64().unwrap() as usize;
        match b["metal"].as_str().unwrap() {
            "buffer" => {}
            "texture" => input.textures.push((
                i,
                match b["binding"].as_u64().unwrap() {
                    binding @ (1 | 2) => {
                        let colors: Vec<_> = (0..PIXELS)
                            .flat_map(|i| texel((i % 32) as u8, (i / 32) as u8, binding == 2))
                            .collect();
                        gpu.input(32, 24, true, &colors)
                    }
                    3 => {
                        let frequency: Vec<_> = (0..PIXELS)
                            .flat_map(|i| [(i % 32) as u8, (i / 32) as u8])
                            .collect();
                        gpu.input(32, 24, false, &frequency)
                    }
                    _ => panic!("unexpected texture"),
                },
            )),
            "sampler" => input.samplers.push(i),
            other => panic!("unexpected binding {other}"),
        }
    }
    input
}

struct Case<'a> {
    name: &'a str,
    control: bool,
    density: bool,
    sky: bool,
    dynamic: bool,
}

impl Case<'_> {
    fn check_pixel(&self, mode: u32, sphere: bool, i: usize, color: [f32; 4], aux: [u32; 2]) {
        let (x, y) = (i as u32 % 32, i as u32 / 32);
        let mask = MASKS[(y / 8 * 4 + x / 8) as usize];
        let (w, h) = (1 << (mask >> 2), 1 << (mask & 3));
        let cx = (x / w * w) as f32 + w as f32 * 0.5;
        let cy = (y / h * h) as f32 + h as f32 * 0.5;
        let row = if self.density || (sphere && !self.dynamic) {
            cy as u8
        } else {
            23 - cy as u8
        };
        let [r, g, b, a] = rgba(texel(cx as u8, row, sphere));
        let expected = if self.name == "control/position" {
            // Metal's upper-left origin reverses clip Y. Interpolate
            // post-divide Z and reciprocal W over the logical viewport.
            [
                mask as f32,
                h as f32,
                0.25 + 0.25 * (1. - cy / 24.),
                0.5 - 0.125 * cx / 32.,
            ]
        } else if self.control {
            if self.density {
                [w as f32, h as f32, cx, cy]
            } else {
                [mask as f32, w as f32, cx, cy]
            }
        } else if self.density {
            let [tr, tg, tb] = tint(mask);
            if self.sky {
                [tr, tg, tb, 1.]
            } else {
                [tr + 0.2 * r, tg + 0.2 * g, tb + 0.2 * b, a]
            }
        } else if mode == 0 {
            [r, g, b, 1.]
        } else if mode == 2 {
            [cx.floor(), cy.floor(), 0., 1.]
        } else {
            // The GLSL shader decodes independent bits. The HLSL and Slang
            // originals compare against seven constants, so their displayed
            // width and height both remain one for masks 2 and 8.
            let listed = self.name.contains("/hlsl/") || self.name.contains("/slang/");
            let val = if self.dynamic {
                1. - (w * h) as f32 / 16.
            } else if mask == 0 || (listed && matches!(mask, 2 | 8)) {
                r
            } else {
                r - (w + h) as f32 * 0.05
            };
            [val, val, val, 1.]
        };
        close(color, expected, (self.name, mode, sphere, x, y));
        if self.dynamic {
            // Both original sky channels use dFdx. The sphere uses dFdy
            // for the second channel, which follows the green vertical ramp.
            let expected = if sphere {
                [(6 * w).pow(2) / 255, (9 * h).pow(2) / 255]
            } else {
                [(8 * w).pow(2) / 255; 2]
            };
            assert_eq!(
                aux, expected,
                "{} mode={mode} sphere={sphere} at {x},{y}",
                self.name
            );
        }
    }
}

pub(super) fn check(
    gpu: &Gpu,
    name: &str,
    v: &CompiledShader,
    f: &CompiledShader,
    reference: Option<&CompiledShader>,
    vs: &Value,
    fs: &Value,
) {
    let c =
        FragmentContract::parse(fs["requirements"][FRAGMENT_REGIONS].as_str().unwrap()).unwrap();
    let case = Case {
        name,
        dynamic: name.starts_with("fragment_shading_rate_dynamic/"),
        control: name.starts_with("control/"),
        density: c.builtin == FragmentBuiltin::FragSizeEXT,
        sky: reference.is_some(),
    };
    let attrs: &[(usize, usize)] = if case.control || case.sky {
        &[]
    } else {
        &[(0, 3), (3, 3), (6, 2)]
    };
    let p = gpu.pipeline(v, f, attrs, case.dynamic);
    let sky = reference.map(|r| gpu.pipeline(v, r, attrs, false));
    let regions = regions(case.density);
    let mut n = 0;
    let modes: &[(u32, bool)] = if case.control || case.density {
        &[(0, false)]
    } else if case.dynamic {
        &[
            (0, false),
            (1, false),
            (2, false),
            (0, true),
            (1, true),
            (2, true),
        ]
    } else {
        &[(0, false), (1, false), (0, true), (1, true)]
    };
    for &(mode, sphere) in modes {
        let mut input = inputs(gpu, vs, fs, !attrs.is_empty(), mode, sphere);
        let mut image = vec![([f32::NAN; 4], [u32::MAX; 2]); PIXELS];
        let mut physical = 0;
        c.render(SCREEN, &regions, &mut image, |draw| {
            input
                .fragment
                .push((draw.buffer as usize, draw.uniform.to_vec()));
            let mut values = gpu.draw(&p, &input, draw.physical_size, draw.viewport);
            input.fragment.pop();
            if let Some(sky) = &sky {
                // Subtract the matching original non-debug star field.
                // Its floating-point hash need not match a CPU approximation.
                let base = gpu.draw(sky, &input, draw.physical_size, draw.viewport);
                for ((color, _), (star, _)) in values.iter_mut().zip(base) {
                    for i in 0..3 {
                        color[i] -= 0.8 * star[i];
                    }
                }
            }
            physical += values.len();
            Ok(values)
        })
        .unwrap();
        assert!(physical < image.len());
        for (i, (color, aux)) in image.into_iter().enumerate() {
            case.check_pixel(mode, sphere, i, color, aux);
            n += 1;
        }
    }
    eprintln!(
        "checked {n} expanded pixels across nine effective fragment sizes, second target={}",
        case.dynamic
    );
}

fn tint(mask: u32) -> [f32; 3] {
    match mask {
        0 => [0., 0.2, 0.],
        1 => [0.2, 0., 0.],
        4 => [0., 0., 0.2],
        5 => [0., 0.2, 0.2],
        6 => [0.2, 0., 0.2],
        9 => [0.2, 0.2, 0.],
        10 => [0.2, 0.1, 0.],
        2 | 8 => [0.2, 0., 0.1],
        _ => unreachable!(),
    }
}
