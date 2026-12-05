use d3d12_metal::{
    layout::{copyable_footprints, SubresourceLayout},
    metal::{
        cmdlist::{CommandList, CopyLoc},
        heap::Heap,
        resource::{allocation_info, Resource},
    },
    types::{dim, heap_type, HeapDesc, HeapProperties, ResourceDesc},
};
use std::sync::Arc;

pub fn placed(d: ResourceDesc, parent: Option<&Resource>) -> Box<Resource> {
    let heap = match parent {
        Some(r) => r.placed_in.as_ref().unwrap().clone(),
        None => Arc::new(
            Heap::new(
                &HeapDesc {
                    SizeInBytes: allocation_info(&d).unwrap().0.max(65536),
                    Properties: HeapProperties {
                        Type: heap_type::DEFAULT,
                        ..Default::default()
                    },
                    Flags: if d.Flags & 1 != 0 { 0x84 } else { 0x44 },
                    ..Default::default()
                },
                "image placement",
            )
            .unwrap(),
        ),
    };
    Box::new(Resource::new_placed_default(&heap, 0, &d, "placed image").unwrap())
}

pub fn shared(bytes: usize, kind: u32) -> Box<Resource> {
    Box::new(
        Resource::new_committed_default(
            &ResourceDesc {
                Dimension: dim::BUFFER,
                Width: bytes as u64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            },
            &HeapProperties {
                Type: kind,
                ..Default::default()
            },
            "image transfer",
        )
        .unwrap(),
    )
}

pub struct Transfer {
    pub data: Box<Resource>,
    layouts: Vec<SubresourceLayout>,
}
impl Transfer {
    pub fn new(r: &Resource, kind: u32) -> Self {
        let (layouts, bytes) =
            copyable_footprints(&r.desc, 0, r.desc.subresource_count(), 0).unwrap();
        let data = shared(bytes.next_multiple_of(512) as usize, kind);
        unsafe {
            data.cpu_ptr()
                .unwrap()
                .write_bytes(0xa7, data.desc.Width as usize)
        };
        Self { data, layouts }
    }
    fn rows(&self) -> impl Iterator<Item = (*mut u8, usize)> + '_ {
        self.layouts.iter().flat_map(move |l| {
            let fp = l.footprint;
            (0..l.num_rows * fp.depth).map(move |i| {
                let off = fp.offset + u64::from(i) * u64::from(fp.row_pitch);
                assert!(off + l.row_size <= self.data.desc.Width);
                (
                    unsafe { self.data.cpu_ptr().unwrap().add(off as usize) },
                    l.row_size as usize,
                )
            })
        })
    }
    pub fn upload(l: &mut CommandList, r: &Resource, bytes: &[u8]) -> Self {
        let t = Self::new(r, heap_type::UPLOAD);
        let mut src = bytes;
        for (ptr, n) in t.rows() {
            unsafe { ptr.copy_from_nonoverlapping(src[..n].as_ptr(), n) };
            src = &src[n..];
        }
        assert!(src.is_empty());
        for (i, row) in t.layouts.iter().enumerate() {
            l.copy_texture_region(
                CopyLoc::Subresource(r, i as u32),
                [0; 3],
                CopyLoc::Footprint(&t.data, row.footprint),
                None,
            )
            .unwrap();
        }
        t
    }
    pub fn download(l: &mut CommandList, r: &Resource) -> Self {
        let t = Self::new(r, heap_type::READBACK);
        for (i, row) in t.layouts.iter().enumerate() {
            l.copy_texture_region(
                CopyLoc::Footprint(&t.data, row.footprint),
                [0; 3],
                CopyLoc::Subresource(r, i as u32),
                None,
            )
            .unwrap();
        }
        t
    }
    pub fn read(&self) -> Vec<u8> {
        let mut result = Vec::new();
        let mut end = 0;
        let base = self.data.cpu_ptr().unwrap();
        for (ptr, n) in self.rows() {
            let offset = ptr as usize - base as usize;
            assert!(
                unsafe { std::slice::from_raw_parts(base.add(end), offset - end) }
                    .iter()
                    .all(|&x| x == 0xa7)
            );
            result.extend_from_slice(unsafe { std::slice::from_raw_parts(ptr, n) });
            end = offset + n;
        }
        assert!(unsafe {
            std::slice::from_raw_parts(base.add(end), self.data.desc.Width as usize - end)
        }
        .iter()
        .all(|&x| x == 0xa7));
        result
    }
}
