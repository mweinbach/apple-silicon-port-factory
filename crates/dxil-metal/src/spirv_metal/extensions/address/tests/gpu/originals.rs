//! Original Khronos stages. Expectations below come from the source operations
//! and the supplied inputs. Every indirect allocation has guard words.

use super::*;
use objc2_metal::MTL4ArgumentTable;

pub(super) fn run(gpu: &Gpu, stages: &BTreeMap<String, Stage>) {
    for (i, fragment) in FRAGMENTS.iter().enumerate() {
        let kernel = SAMPLES[i * 2];
        let vertex = SAMPLES[i * 2 + 1];
        wave(gpu, &stages[kernel], i == 1, i == 2);
        eprintln!("{kernel} verified 256 positions across two indirect buffers");
        draw(gpu, &stages[vertex], &stages[*fragment], i == 1);
        eprintln!("{vertex} + {fragment} verified two indexed instances and all 16 pixels");
    }
    cull(gpu, &stages[SAMPLES[6]]);
    eprintln!(
        "{} verified visibility, 20-byte stride and untouched command fields",
        SAMPLES[6]
    );
}

fn near(a: f32, b: f32) {
    assert!((a - b).abs() < 0.00001, "expected {b}, got {a}");
}

fn wave(gpu: &Gpu, stage: &Stage, slang: bool, conditional: bool) {
    const TIME: f32 = 0.1875;
    let first = if slang { 3 } else { 2 };
    let targets = [gpu.buffer(&[GUARD; 264]), gpu.buffer(&[GUARD; 264])];
    let ops = stage.accesses();
    assert_eq!(ops.len(), if conditional { 3 } else { 2 });
    assert_eq!(ops[0].lanes[0].kind, LaneKind::Address64);
    assert_eq!(ops[1].direction, Direction::Write);
    let addresses = targets.each_ref().map(|b| {
        let base = b.gpuAddress();
        for i in 0..128 {
            ops[1]
                .checked_address(base, b.length() as u64, (first * 4 + i * 8) as u64)
                .unwrap();
        }
        if conditional {
            // The additional store is present. Its chosen index is outside
            // this allocation. Keep that branch off, as required for this run.
            assert_eq!(ops[2].direction, Direction::Write);
            assert!(ops[2]
                .checked_address(base, b.length() as u64, first as u64 * 4 + 8_000_000)
                .is_err());
        }
        base + first as u64 * 4
    });
    let mut words = vec![GUARD; 8];
    words[2..6].copy_from_slice(&pair(addresses[0], addresses[1]));
    let pointers = gpu.buffer(&words);
    let set = gpu.resident(&[&pointers, &targets[0], &targets[1]]);
    let base = set.address(&pointers, 8, &ops[0]).unwrap();
    set.address(&pointers, 16, &ops[0]).unwrap();
    let push = gpu.buffer(&[base as u32, (base >> 32) as u32, TIME.to_bits(), 0]);
    gpu.push_dispatch(stage, &push, &set, [2, 1, 2]);
    assert_eq!(read(&pointers), words);
    for (slice, b) in targets.iter().enumerate() {
        let actual = read(b);
        assert!(actual[..first]
            .iter()
            .chain(&actual[first + 256..])
            .all(|&v| v == GUARD));
        // This is the literal in the original, which differs from 2*pi.
        let t = 6.2831254_f32 * (TIME + slice as f32 * 0.1).fract();
        for i in 0..128 {
            let mut x = (i % 16) as f32;
            let mut y = (i / 16) as f32;
            x += 0.2 * (2.2 * x + t).sin();
            y += 0.2 * (2.25 * y + 2. * t).sin();
            x += 0.2 * (1.8 * y + 3. * t).cos();
            y += 0.2 * (2.85 * x + 4. * t).cos();
            x += 0.5 * t.sin();
            y += 0.5 * (t + 0.3).sin();
            near(f32::from_bits(actual[first + i * 2]), x / 15. - 0.5);
            near(f32::from_bits(actual[first + i * 2 + 1]), y / 7. - 0.5);
        }
    }
}

fn draw(gpu: &Gpu, vs: &Stage, fs: &Stage, slang: bool) {
    // The Slang source subtracts both draw bases. GLSL consumes the full
    // Vulkan indices. Put two right triangles at known clip coordinates by
    // inverting the shader's placement and a non-symmetric projection.
    let first_slice = if slang { 0 } else { 2 };
    let first_vertex = if slang { 1 } else { 5 };
    let offset = if slang { 3 } else { 2 };
    let make = |instance: usize| {
        let slice = (first_slice + instance) as f32;
        let mut words = [GUARD; 24];
        let x0 = instance as f32 - 1.;
        for (i, [x, y]) in [[x0, -1.], [x0 + 1., -1.], [x0, 1.]]
            .into_iter()
            .enumerate()
        {
            let at = offset + 2 * (first_vertex + i);
            words[at] = (((x - 0.25) / 0.5 - 3. * (slice - 3.5)) / 2.5).to_bits();
            words[at + 1] = (((y + 0.5_f32) / 0.75 + 10.5) / 2.5).to_bits();
        }
        words
    };
    let inputs = [make(0), make(1)];
    let vertices = inputs.each_ref().map(|w| gpu.buffer(w));
    let addresses = vertices
        .each_ref()
        .map(|b| b.gpuAddress() + offset as u64 * 4);
    // Reverse the unused pair so dropping or double-counting the instance
    // base changes the image while every table entry remains a valid address.
    let real = pair(addresses[0], addresses[1]);
    let reversed = pair(addresses[1], addresses[0]);
    let mut table = vec![GUARD; 2];
    table.extend(
        if slang {
            [real, reversed]
        } else {
            [reversed, real]
        }
        .concat(),
    );
    table.extend([GUARD; 2]);
    let pointers = gpu.buffer(&table);
    let set = gpu.resident(&[&pointers, &vertices[0], &vertices[1]]);
    let base = set.address(&pointers, 8, &vs.accesses()[0]).unwrap();
    for slice in first_slice..first_slice + 2 {
        set.address(&pointers, 8 + 8 * slice as u64, &vs.accesses()[0])
            .unwrap();
    }
    for v in &vertices {
        for i in first_vertex..first_vertex + 3 {
            set.address(v, (offset + 2 * i) as u64 * 4, &vs.accesses()[1])
                .unwrap();
        }
    }
    let mut words = [GUARD; 20];
    let projection: [f32; 16] = [
        0.5, 0., 0., 0., 0., 0.75, 0., 0., 0., 0., 1., 0., 0.25, -0.5, 0.5, 1.,
    ];
    words[..16].copy_from_slice(&projection.map(f32::to_bits));
    words[16] = base as u32;
    words[17] = (base >> 32) as u32;
    let push = gpu.buffer(&words);
    let pixels = gpu.draw(vs, fs, &push, &set, true);
    let color = [0.5 + 0.3 * (first_vertex as f32).sin(), 0.5, 0.15, 1.];
    for (i, actual) in pixels.iter().enumerate() {
        let x = (i % 2) as f32 / 2. + 0.25;
        let y = 1. - ((i / 4) as f32 + 0.5) / 4.;
        // No sample is on the diagonal. Flat interpolation uses vertex zero.
        let expected = if x + y < 1. { color } else { [-1.; 4] };
        for (&a, b) in actual.iter().zip(expected) {
            near(a, b);
        }
    }
    for (v, expected) in vertices.iter().zip(inputs) {
        assert_eq!(read(v), expected);
    }
    assert_eq!(read(&pointers), table);
}

fn cull(gpu: &Gpu, stage: &Stage) {
    // Identity projection. The shader skips both Y planes.
    let cases: [([f32; 4], u32); 6] = [
        ([0., 0., 0., 0.1], 1),
        ([2., 0., 0., 0.2], 0),
        ([-1.25, 0., 0., 0.5], 1),
        ([0., 900., 0., 0.1], 1),
        ([0., 0., -4., 0.25], 0),
        ([0., 0., 4., 0.25], 0),
    ];
    let mut model_words = Vec::new();
    let mut expected = vec![GUARD; 2 + 64 * 5 + 2];
    for (i, (model, flag)) in cases.iter().enumerate() {
        model_words.extend(model.map(f32::to_bits));
        model_words.extend([1, 2, 3, 4]);
        expected[2 + i * 5 + 1] = *flag;
    }
    let models = gpu.buffer(&model_words);
    let mut uniforms = [0u32; 52];
    for i in 0..4 {
        uniforms[32 + i * 5] = 1f32.to_bits();
    }
    uniforms[48] = cases.len() as u32;
    let uniform = gpu.buffer(&uniforms);
    let commands = gpu.buffer(&vec![GUARD; expected.len()]);
    let set = gpu.resident(&[&commands]);
    for i in 0..cases.len() {
        set.address(&commands, 8 + i as u64 * 20 + 4, &stage.accesses()[0])
            .unwrap();
    }
    let address = commands.gpuAddress() + 8;
    let addresses = gpu.buffer(&[address as u32, (address >> 32) as u32]);
    let table = gpu.table();
    let mut sizes = vec![0; stage.json["sizes_word_count"].as_u64().unwrap() as usize];
    let bindings = stage.json["bindings"].as_array().unwrap();
    assert_eq!(bindings.len(), 3);
    for binding in bindings {
        assert_eq!(binding["set"], 0);
        let (b, index) = match binding["binding"].as_u64().unwrap() {
            0 => (&models, 5),
            2 => (&uniform, 9),
            4 => (&addresses, 3),
            other => panic!("unexpected binding {other}"),
        };
        assert_eq!(binding["index"], index);
        assert!(binding["min_bytes"].as_u64().unwrap() <= b.length() as u64);
        if let Some(i) = binding["size_index"].as_u64() {
            assert_eq!(binding["array_stride"], 32);
            sizes[i as usize] = b.length() as u32;
        }
        unsafe { table.setAddress_atIndex(b.gpuAddress(), index) }
    }
    assert_eq!(stage.json["sizes_buffer"], 12);
    let sizes = gpu.buffer(&sizes);
    unsafe { table.setAddress_atIndex(sizes.gpuAddress(), 12) }
    gpu.dispatch(
        stage,
        &table,
        &[&models, &uniform, &addresses, &sizes],
        &set,
        [1, 1, 1],
    );
    assert_eq!(read(&commands), expected);
    assert_eq!(read(&models), model_words);
}
