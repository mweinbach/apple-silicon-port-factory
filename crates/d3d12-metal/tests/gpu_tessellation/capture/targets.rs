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
    dir: &Path,
    key: &str,
    formats: &[u32],
    depth: u32,
    draw: impl FnOnce(&mut CommandList),
) -> Vec<f32> {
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
    for (index, t) in targets.iter().enumerate() {
        let want = fs::read(dir.join(format!("color{index}.raw"))).unwrap();
        let got = t.packed();
        assert_eq!(got.len(), want.len());
        if let Some(i) = got.iter().zip(&want).position(|(a, b)| a != b) {
            let pitch = t.layout.row_size as usize;
            panic!(
                "{key} color{index} row {}, byte {}: got {:#04x}, expected {:#04x}",
                i / pitch,
                i % pitch,
                got[i],
                want[i]
            );
        }
    }
    let bytes = z.packed();
    if depth == 55 {
        bytes
            .chunks_exact(2)
            .map(|v| u16::from_le_bytes(v.try_into().unwrap()) as f32 / 65535.)
            .collect()
    } else {
        bytes
            .chunks_exact(4)
            .map(|v| f32::from_le_bytes(v.try_into().unwrap()))
            .collect()
    }
}
