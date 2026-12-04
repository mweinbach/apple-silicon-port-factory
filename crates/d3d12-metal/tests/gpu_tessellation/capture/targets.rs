use super::*;
use d3d12_metal::layout::{copyable_footprints, SubresourceLayout};

struct Target {
    tex: Resource,
    layout: SubresourceLayout,
    rb: Resource,
}

impl Target {
    fn new(format: u32, flags: u32) -> Self {
        let tex = attachment(format, flags, "probe attachment");
        let (layouts, size) = copyable_footprints(&tex.desc, 0, 1, 0).unwrap();
        Self {
            tex,
            layout: layouts[0],
            rb: readback_buf(size, "probe readback"),
        }
    }

    fn copy(&self, l: &mut CommandList) {
        l.copy_texture_region(
            CopyLoc::Footprint(&self.rb, self.layout.footprint),
            [0; 3],
            CopyLoc::Subresource(&self.tex, 0),
            None,
        )
        .unwrap();
    }

    fn packed(&self) -> Vec<u8> {
        let base = self.rb.buffer().unwrap().contents().as_ptr().cast::<u8>();
        let mut data = Vec::new();
        for y in 0..self.layout.num_rows as usize {
            // Called after run waits. Read only the bytes reserved for this
            // row by copyable_footprints, excluding pitch and end padding.
            let row = unsafe {
                std::slice::from_raw_parts(
                    base.add(y * self.layout.footprint.row_pitch as usize),
                    self.layout.row_size as usize,
                )
            };
            data.extend_from_slice(row);
        }
        data
    }
}

pub(super) fn read(
    formats: &[u32],
    depth: u32,
    draw: impl FnOnce(&mut CommandList),
) -> (Vec<f32>, Vec<Vec<u8>>) {
    assert!(
        matches!(depth, 20 | DXGI_FORMAT_D32_FLOAT | 55),
        "probe requires D32S8, D32 or D16"
    );
    let z = Target::new(depth, resource_flags::ALLOW_DEPTH_STENCIL);
    let targets = formats
        .iter()
        .map(|&f| Target::new(f, resource_flags::ALLOW_RENDER_TARGET))
        .collect::<Vec<_>>();
    run(|l| {
        let colors = targets
            .iter()
            .map(|t| {
                let view = TargetView::rtv(&t.tex, None).unwrap();
                unsafe { l.clear_rtv(&view, [1.; 4], &[]).unwrap() };
                view
            })
            .collect();
        let dsv = TargetView::dsv(&z.tex, None).unwrap();
        unsafe { l.clear_dsv(&dsv, true, 1., false, 0, &[]).unwrap() };
        l.set_render_targets(colors, Some(dsv));
        draw(l);
        z.copy(l);
        for target in &targets {
            target.copy(l);
        }
    });
    let bytes = z.packed();
    let z = if depth == 55 {
        bytes
            .chunks_exact(2)
            .map(|v| u16::from_le_bytes(v.try_into().unwrap()) as f32 / 65535.)
            .collect()
    } else {
        bytes
            .chunks_exact(4)
            .map(|v| f32::from_le_bytes(v.try_into().unwrap()))
            .collect()
    };
    (z, targets.iter().map(Target::packed).collect())
}

// When many original pipelines use the same draw inputs, a separate
// reference image per recipe avoids duplicating all their resources.
pub(super) fn colors(dir: &Path, id: u128, p: &GraphicsPipeline, actual: &[Vec<u8>]) {
    let key = format!("{id:032x}");
    let reference = std::env::var_os("PORT_TEST_TESS_COLOR_EXPECT");
    if let Some(out) = std::env::var_os("PORT_TEST_TESS_COLOR_RECORD") {
        use std::io::Write;
        assert!(reference.is_none(), "choose either record or compare");
        assert!(!actual.is_empty(), "record requires color attachments");
        let emu = p.tess_emu.as_ref().unwrap();
        for stage in [&p.vs, &emu.hs, &emu.ds]
            .into_iter()
            .chain(emu.gs.iter())
            .chain(p.ps.iter())
        {
            assert_eq!(
                stage.producer,
                dxil_metal::ShaderProducer::Msc,
                "reference recording requires MSC"
            );
        }
        let dest = Path::new(&out).join(&key);
        fs::create_dir(&dest).unwrap();
        for (index, data) in actual.iter().enumerate() {
            fs::File::create_new(dest.join(format!("color{index}.raw")))
                .unwrap()
                .write_all(data)
                .unwrap();
        }
        eprintln!(
            "{key} recorded {} MSC color target(s) without comparing color",
            actual.len()
        );
        return;
    }
    let specific = reference.map(|base| Path::new(&base).join(&key));
    let dir = specific.as_deref().unwrap_or(dir);
    for (index, got) in actual.iter().enumerate() {
        let want = fs::read(dir.join(format!("color{index}.raw"))).unwrap();
        assert_eq!(got.len(), want.len());
        if let Some(i) = got.iter().zip(&want).position(|(a, b)| a != b) {
            let pitch = got.len() / SIZE as usize;
            panic!(
                "{key} color{index} row {}, byte {}: got {:#04x}, expected {:#04x}",
                i / pitch,
                i % pitch,
                got[i],
                want[i]
            );
        }
    }
    eprintln!("{key} compared {} color target(s)", actual.len());
}
