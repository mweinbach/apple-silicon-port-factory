//! Legacy state blocks. Public state layout, masks and defaults adapted from
//! Wine 12 include/wine/wined3d.h and dlls/wined3d/stateblock.c
//! (LGPL-2.1-or-later). The guest may keep the borrowed state address across
//! capture, apply and reset. Reference ownership stays outside that record.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

pub(super) type Matrix = [[f32; 4]; 4];
type Vec4 = [u32; 4];
pub(super) type LightData = [u32; 26];
const IDENTITY: Matrix = [
    [1., 0., 0., 0.],
    [0., 1., 0., 0.],
    [0., 0., 1., 0.],
    [0., 0., 0., 1.],
];

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct BlockState {
    pub declaration: usize,
    pub streams: [super::Stream; 16],
    pub index: usize,
    pub format: u32,
    pub base: i32,
    pub vs: usize,
    pub vf: [Vec4; 256],
    pub vi: [Vec4; 16],
    pub vb: [i32; 16],
    pub ps: usize,
    pub pf: [Vec4; 224],
    pub pi: [Vec4; 16],
    pub pb: [i32; 16],
    pub rs: [u32; 210],
    pub alpha: i32,
    pad: u32,
    pub textures: [usize; 20],
    pub samplers: [[u32; 14]; 20],
    pub stages: [[u32; 18]; 8],
    pub transforms: [Matrix; 512],
    pub clip: [Color; 8],
    pub material: [f32; 17],
    pub viewport: [f32; 6],
    pub scissor: Rect,
    pad2: u32,
    light_state: usize,
}
const _: () = {
    assert!(std::mem::size_of::<BlockState>() == 44464);
    assert!(std::mem::offset_of!(BlockState, rs) == 8744);
    assert!(std::mem::offset_of!(BlockState, transforms) == 11448);
    assert!(std::mem::offset_of!(BlockState, viewport) == 44412);
};

impl BlockState {
    fn new(defaults: bool, lights: usize) -> Box<Self> {
        // The pinned state structure is a plain C record with only integers
        // and IEEE-754 bit patterns. Wine starts recorded blocks empty.
        let mut storage = Box::<Self>::new_uninit();
        let mut state = unsafe {
            storage.as_mut_ptr().write_bytes(0, 1);
            storage.assume_init()
        };
        state.light_state = lights;
        if !defaults {
            return state;
        }
        for m in [2, 3].into_iter().chain(16..24).chain(256..512) {
            state.transforms[m] = IDENTITY;
        }
        for s in &mut state.streams {
            s.frequency = 1;
        }
        for (i, stage) in state.stages.iter_mut().enumerate() {
            *stage = [
                if i == 0 { 4 } else { 1 },
                2,
                1,
                if i == 0 { 2 } else { 1 },
                2,
                1,
                0,
                0,
                0,
                0,
                i as u32,
                0,
                0,
                0,
                1,
                1,
                1,
                0,
            ];
        }
        state
            .samplers
            .fill([0, 1, 1, 1, 0, 1, 1, 0, 0, 0, 1, 0, 0, 0]);
        let rs = &mut state.rs;
        for i in [
            7, 14, 16, 20, 53, 54, 55, 136, 137, 141, 142, 145, 161, 171, 173, 186, 187, 188, 208,
            209,
        ] {
            rs[i] = 1;
        }
        for i in [9, 19, 146, 207] {
            rs[i] = 2;
        }
        for i in [8, 22, 172] {
            rs[i] = 3;
        }
        rs[23] = 4;
        for i in [25, 56, 189] {
            rs[i] = 8;
        }
        for i in [168, 190, 191, 192] {
            rs[i] = 15;
        }
        for i in [58, 59, 60, 162, 193] {
            rs[i] = u32::MAX;
        }
        for i in [37, 38, 154, 155, 158, 164, 178, 179, 182] {
            rs[i] = 1f32.to_bits();
        }
        rs[165] = 0xbaadcafe;
        state
    }
}

#[derive(Clone, Copy)]
struct LightInfo {
    data: LightData,
    enabled: bool,
}
impl Default for LightInfo {
    fn default() -> Self {
        let mut data = [0; 26];
        data[0] = 3;
        for i in [1, 2, 3, 18] {
            data[i] = 1f32.to_bits();
        }
        Self {
            data,
            enabled: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Field {
    Decl,
    Source(usize),
    Frequency(usize),
    Indices,
    Vs,
    Ps,
    Vf(usize),
    Vi(usize),
    Vb(usize),
    Pf(usize),
    Pi(usize),
    Pb(usize),
    Render(usize),
    Alpha,
    Texture(usize),
    Sampler(usize, usize),
    Stage(usize, usize),
    Transform(usize),
    Clip(usize),
    Material,
    Viewport,
    Scissor,
    Light(u32),
}
use Field::*;

type Fields = BTreeSet<Field>;
fn mask(kind: u32) -> Fields {
    if kind == 5 {
        let mut initial = Fields::from([
            Material,
            Render(7),
            Render(8),
            Render(155),
            Render(166),
            Render(171),
        ]);
        initial.extend((0..512).map(Transform));
        return initial;
    }
    let all = kind == 1;
    let mut result = Fields::new();
    if all {
        result.extend([Indices, Material, Viewport, Scissor]);
        result.extend((0..16).map(Source));
        result.extend((0..16).map(Frequency));
        result.extend((0..20).map(Texture));
        result.extend((0..512).map(Transform));
        result.extend((0..8).map(Clip));
        result.extend((0..210).map(Render));
    }
    if all || kind == 3 {
        result.extend([Vs, Decl, Alpha]);
        result.extend((0..256).map(Vf));
        result.extend((0..16).map(Vi));
        result.extend((0..16).map(Vb));
        result.extend((0..20).map(|i| Sampler(i, 13)));
        if !all {
            result.extend((0..210).filter(|&i|matches!(i,9|22|28|29|34..=38|48|136|137|139..=143|145..=148|151|152|154..=163|166|167|170|172|173|178..=184)).map(Render));
            for i in 0..8 {
                result.extend([Stage(i, 10), Stage(i, 13)]);
            }
        }
    }
    if all || kind == 2 {
        result.insert(Ps);
        result.extend((0..224).map(Pf));
        result.extend((0..16).map(Pi));
        result.extend((0..16).map(Pb));
        for i in 0..20 {
            result.extend((1..=12).map(|j| Sampler(i, j)));
        }
        for i in 0..8 {
            result.extend((0..if all { 18 } else { 17 }).map(|j| Stage(i, j)));
        }
        if !all {
            result.extend((0..210).filter(|&i|matches!(i,7..=9|14..=16|19|20|23..=27|36..=38|52..=60|128..=135|168|171|174..=176|185..=188|190..=195|198..=209)).map(Render));
        }
    }
    result
}
type Lights = BTreeMap<u32, LightInfo>;

pub(super) struct Block {
    pub device: usize,
    kind: u32,
    pub data: Box<BlockState>,
    owners: BTreeMap<Field, Owned>,
    lights: Box<Lights>,
    pub changed: Fields,
    contained: Option<Vec<Field>>,
    capture_offset: bool,
}

pub(super) struct BlockSnapshot {
    pub device: usize,
    pub data: Box<BlockState>,
    pub fields: Vec<Field>,
    lights: Lights,
    owners: BTreeMap<Field, Owned>,
}
impl BlockSnapshot {
    pub fn active_lights(&self) -> Vec<LightData> {
        self.lights
            .values()
            .filter(|l| l.enabled && l.data[0] <= 4)
            .take(32)
            .map(|l| l.data)
            .collect()
    }
}
impl Block {
    fn new(device: usize, kind: u32) -> Self {
        let lights = Box::new(Lights::new());
        let data = BlockState::new(kind == 5, &*lights as *const Lights as usize);
        Self {
            device,
            kind,
            data,
            owners: BTreeMap::new(),
            lights,
            changed: mask(kind),
            contained: None,
            capture_offset: true,
        }
    }
    fn mark(&mut self, field: Field) {
        if self.changed.insert(field) {
            self.contained = None;
        }
    }
    fn fields(&mut self) -> Vec<Field> {
        self.contained
            .get_or_insert_with(|| self.changed.iter().copied().collect())
            .clone()
    }
    pub fn snapshot(&mut self) -> BlockSnapshot {
        BlockSnapshot {
            device: self.device,
            data: self.data.clone(),
            fields: self.fields(),
            lights: (*self.lights).clone(),
            owners: self.owners.clone(),
        }
    }
    pub fn clean(&mut self) {
        self.changed.clear();
        self.contained = None;
    }
    fn dirty_all(&mut self) {
        self.changed = mask(1);
        self.changed.extend(self.lights.keys().copied().map(Light));
        self.contained = None;
    }
    fn own(&mut self, field: Field, value: Option<Owned>) {
        if let Some(owner) = value {
            self.owners.insert(field, owner);
        } else {
            self.owners.remove(&field);
        }
        self.mark(field);
    }
    fn transfer(&mut self, source: &BlockSnapshot, apply: bool) {
        if self.device != source.device {
            return;
        }
        let capture = if apply { None } else { Some(self.fields()) };
        let fields = capture.as_deref().unwrap_or(&source.fields);
        let src = &source.data;
        for &field in fields {
            let s = &mut self.data;
            match field {
                Decl if apply && src.declaration == 0 => continue,
                Decl => s.declaration = src.declaration,
                Source(i) => {
                    s.streams[i].buffer = src.streams[i].buffer;
                    s.streams[i].stride = src.streams[i].stride;
                    if apply || self.capture_offset {
                        s.streams[i].offset = src.streams[i].offset;
                    }
                }
                Frequency(i) => {
                    s.streams[i].flags = src.streams[i].flags;
                    s.streams[i].frequency = src.streams[i].frequency;
                }
                Indices => {
                    s.index = src.index;
                    s.format = src.format;
                    s.base = src.base;
                }
                Vs => s.vs = src.vs,
                Ps => s.ps = src.ps,
                Vf(i) => s.vf[i] = src.vf[i],
                Vi(i) => s.vi[i] = src.vi[i],
                Vb(i) => s.vb[i] = src.vb[i],
                Pf(i) => s.pf[i] = src.pf[i],
                Pi(i) => s.pi[i] = src.pi[i],
                Pb(i) => s.pb[i] = src.pb[i],
                Render(i) => s.rs[i] = src.rs[i],
                Alpha => s.alpha = src.alpha,
                Texture(i) => s.textures[i] = src.textures[i],
                Sampler(i, j) => s.samplers[i][j] = src.samplers[i][j],
                Stage(i, j) => s.stages[i][j] = src.stages[i][j],
                Transform(i) => s.transforms[i] = src.transforms[i],
                Clip(i) => s.clip[i] = src.clip[i],
                Material => s.material = src.material,
                Viewport => s.viewport = src.viewport,
                Scissor => s.scissor = src.scissor,
                Light(i) => {
                    self.lights
                        .insert(i, source.lights.get(&i).copied().unwrap_or_default());
                }
            }
            if matches!(field, Decl | Source(_) | Indices | Vs | Ps | Texture(_)) {
                self.own(field, source.owners.get(&field).cloned());
            } else if apply {
                self.mark(field);
            }
        }
    }
}

pub unsafe extern "win64" fn wined3d_stateblock_create(
    device: usize,
    device_state: usize,
    kind: u32,
    dst: usize,
) -> i32 {
    if !is::<Device>(device) || !(1..=5).contains(&kind) || !output::<usize>(dst) {
        return INVALID;
    }
    let mut block = Block::new(device, kind);
    if kind <= 3 {
        let Some(state) =
            access::<Block, _>(device_state, Block::snapshot).filter(|s| s.device == device)
        else {
            return INVALID;
        };
        if kind != 2 {
            block
                .changed
                .extend(state.lights.keys().copied().map(Light));
        }
        block.transfer(&state, false);
        // Creation captures stream offsets. Subsequent captures retain those
        // initial offsets except in blocks recorded with BeginStateBlock.
        block.capture_offset = false;
    }
    write(dst, create(block));
    S_OK
}
// names: wined3d_stateblock_incref wined3d_stateblock_decref
ref_pair!(Block, wined3d_stateblock_incref, wined3d_stateblock_decref);
pub unsafe extern "win64" fn wined3d_stateblock_get_state(block: usize) -> usize {
    access::<Block, _>(block, |b| &*b.data as *const BlockState as usize).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_stateblock_reset(block: usize) {
    access::<Block, _>(block, |b| {
        b.owners.clear();
        b.lights.clear();
        *b.data = *BlockState::new(true, &*b.lights as *const Lights as usize);
        b.dirty_all();
    });
}
pub unsafe extern "win64" fn wined3d_stateblock_init_contained_states(block: usize) {
    access::<Block, _>(block, |b| {
        b.contained = Some(b.changed.iter().copied().collect())
    });
}
pub unsafe extern "win64" fn wined3d_stateblock_primary_dirtify_all_states(
    device: usize,
    block: usize,
) {
    access::<Block, _>(block, |b| {
        if b.device == device {
            b.dirty_all();
        }
    });
}
pub unsafe extern "win64" fn wined3d_stateblock_capture(block: usize, state: usize) {
    if block == state {
        return;
    }
    if let Some(src) = access::<Block, _>(state, Block::snapshot) {
        access::<Block, _>(block, |b| b.transfer(&src, false));
    }
}
pub unsafe extern "win64" fn wined3d_stateblock_apply(block: usize, state: usize) {
    if block == state {
        return;
    }
    if let Some(src) = access::<Block, _>(block, Block::snapshot) {
        access::<Block, _>(state, |b| b.transfer(&src, true));
    }
}

fn constants(start: u32, count: u32, limit: u32, ptr: usize) -> Option<std::ops::Range<usize>> {
    if ptr == 0 || start > limit {
        return None;
    }
    let n = if limit == 16 {
        if start == limit {
            return None;
        }
        count.min(limit - start)
    } else {
        if count > limit - start {
            return None;
        }
        count
    };
    Some(start as usize..(start + n) as usize)
}
macro_rules! const_pair {
    ($get:ident,$set:ident,$field:ident,$mark:ident,$ty:ty,$size:literal) => {
        pub unsafe extern "win64" fn $get(block: usize, start: u32, count: u32, ptr: usize) -> i32 {
            let Some(range) = constants(start, count, $size, ptr) else {
                return INVALID;
            };
            access::<Block, _>(block, |b| {
                if store(ptr, &b.data.$field[range]) {
                    S_OK
                } else {
                    INVALID
                }
            })
            .unwrap_or(INVALID)
        }
        pub unsafe extern "win64" fn $set(block: usize, start: u32, count: u32, ptr: usize) -> i32 {
            let Some(range) = constants(start, count, $size, ptr) else {
                return INVALID;
            };
            let Some(data) = array::<$ty>(ptr, range.len() as u32, $size) else {
                return INVALID;
            };
            access::<Block, _>(block, |b| {
                b.data.$field[range.clone()].copy_from_slice(&data);
                for i in range {
                    b.mark($mark(i));
                }
                S_OK
            })
            .unwrap_or(INVALID)
        }
    };
}
// names: wined3d_stateblock_get_vs_consts_f wined3d_stateblock_set_vs_consts_f
const_pair!(
    wined3d_stateblock_get_vs_consts_f,
    wined3d_stateblock_set_vs_consts_f,
    vf,
    Vf,
    Vec4,
    256
);
// names: wined3d_stateblock_get_vs_consts_i wined3d_stateblock_set_vs_consts_i
const_pair!(
    wined3d_stateblock_get_vs_consts_i,
    wined3d_stateblock_set_vs_consts_i,
    vi,
    Vi,
    Vec4,
    16
);
// names: wined3d_stateblock_get_vs_consts_b wined3d_stateblock_set_vs_consts_b
const_pair!(
    wined3d_stateblock_get_vs_consts_b,
    wined3d_stateblock_set_vs_consts_b,
    vb,
    Vb,
    i32,
    16
);
// names: wined3d_stateblock_get_ps_consts_f wined3d_stateblock_set_ps_consts_f
const_pair!(
    wined3d_stateblock_get_ps_consts_f,
    wined3d_stateblock_set_ps_consts_f,
    pf,
    Pf,
    Vec4,
    224
);
// names: wined3d_stateblock_get_ps_consts_i wined3d_stateblock_set_ps_consts_i
const_pair!(
    wined3d_stateblock_get_ps_consts_i,
    wined3d_stateblock_set_ps_consts_i,
    pi,
    Pi,
    Vec4,
    16
);
// names: wined3d_stateblock_get_ps_consts_b wined3d_stateblock_set_ps_consts_b
const_pair!(
    wined3d_stateblock_get_ps_consts_b,
    wined3d_stateblock_set_ps_consts_b,
    pb,
    Pb,
    i32,
    16
);

pub unsafe extern "win64" fn wined3d_stateblock_set_render_state(
    block: usize,
    index: u32,
    value: u32,
) {
    let i = index as usize;
    access::<Block, _>(block, |b| {
        let Some(slot) = b.data.rs.get_mut(i) else {
            return;
        };
        if b.kind == 5 && *slot == value {
            return;
        }
        *slot = value;
        b.mark(Render(i));
        if i == 154 && matches!(&value.to_le_bytes(), b"A2M0" | b"A2M1") {
            b.data.alpha = i32::from(value == u32::from_le_bytes(*b"A2M1"));
            b.mark(Alpha);
        }
    });
}
pub unsafe extern "win64" fn wined3d_stateblock_set_sampler_state(
    block: usize,
    stage: u32,
    state: u32,
    value: u32,
) {
    if stage >= 20 || state >= 14 {
        return;
    }
    let (i, j) = (stage as usize, state as usize);
    access::<Block, _>(block, |b| {
        b.data.samplers[i][j] = value;
        b.mark(Sampler(i, j));
    });
}
pub unsafe extern "win64" fn wined3d_stateblock_set_texture_stage_state(
    block: usize,
    stage: u32,
    state: u32,
    value: u32,
) {
    if stage >= 8 || state >= 18 {
        return;
    }
    let (i, j) = (stage as usize, state as usize);
    access::<Block, _>(block, |b| {
        if b.kind == 5 && b.data.stages[i][j] == value {
            return;
        }
        b.data.stages[i][j] = value;
        b.mark(Stage(i, j));
    });
}

pub(super) fn mul_matrix(lhs: &Matrix, rhs: &Matrix) -> Matrix {
    std::array::from_fn(|i| {
        std::array::from_fn(|j| {
            lhs[i][0] * rhs[0][j]
                + lhs[i][1] * rhs[1][j]
                + lhs[i][2] * rhs[2][j]
                + lhs[i][3] * rhs[3][j]
        })
    })
}
pub unsafe extern "win64" fn wined3d_stateblock_set_transform(
    block: usize,
    index: u32,
    matrix: usize,
) {
    let Some(value) = read::<Matrix>(matrix) else {
        return;
    };
    let i = index as usize;
    access::<Block, _>(block, |b| {
        if i < 512 {
            b.data.transforms[i] = value;
            b.mark(Transform(i));
        }
    });
}
pub unsafe extern "win64" fn wined3d_stateblock_multiply_transform(
    block: usize,
    index: u32,
    matrix: usize,
) {
    let Some(value) = read::<Matrix>(matrix) else {
        return;
    };
    let i = index as usize;
    access::<Block, _>(block, |b| {
        if i < 512 {
            // Direct3D pre-multiplies the supplied transform.
            b.data.transforms[i] = mul_matrix(&value, &b.data.transforms[i]);
            b.mark(Transform(i));
        }
    });
}
pub unsafe extern "win64" fn wined3d_stateblock_set_clip_plane(
    block: usize,
    index: u32,
    plane: usize,
) -> i32 {
    let Some(value) = read::<Color>(plane) else {
        return INVALID;
    };
    let i = index as usize;
    access::<Block, _>(block, |b| {
        if i >= 8 {
            return INVALID;
        }
        b.data.clip[i] = value;
        b.mark(Clip(i));
        S_OK
    })
    .unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_stateblock_set_material(block: usize, material: usize) {
    if let Some(v) = read::<[f32; 17]>(material) {
        access::<Block, _>(block, |b| {
            b.data.material = v;
            b.mark(Material);
        });
    }
}
pub unsafe extern "win64" fn wined3d_stateblock_set_viewport(block: usize, viewport: usize) {
    if let Some(v) = read::<[f32; 6]>(viewport) {
        access::<Block, _>(block, |b| {
            b.data.viewport = v;
            b.mark(Viewport);
        });
    }
}
pub unsafe extern "win64" fn wined3d_stateblock_set_scissor_rect(block: usize, rect: usize) {
    if let Some(v) = read::<Rect>(rect) {
        access::<Block, _>(block, |b| {
            b.data.scissor = v;
            b.mark(Scissor);
        });
    }
}

pub unsafe extern "win64" fn wined3d_stateblock_set_light(
    block: usize,
    index: u32,
    light: usize,
) -> i32 {
    let Some(data) = read::<LightData>(light) else {
        return INVALID;
    };
    match data[0] {
        1 | 2 | 5 if data[21..=23].iter().any(|&v| f32::from_bits(v) < 0.) => return INVALID,
        1..=5 => {}
        _ => return INVALID,
    }
    access::<Block, _>(block, |b| {
        b.lights.entry(index).or_default().data = data;
        b.mark(Light(index));
        S_OK
    })
    .unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_stateblock_set_light_enable(
    block: usize,
    index: u32,
    enable: i32,
) -> i32 {
    access::<Block, _>(block, |b| {
        b.lights.entry(index).or_default().enabled = enable != 0;
        b.mark(Light(index));
        S_OK
    })
    .unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_stateblock_get_light(
    block: usize,
    index: u32,
    light: usize,
    enabled: usize,
) -> i32 {
    if !output::<LightData>(light) || !output::<i32>(enabled) {
        return INVALID;
    }
    access::<Block, _>(block, |b| {
        let Some(info) = b.lights.get(&index) else {
            return INVALID;
        };
        write(light, info.data);
        write(enabled, if info.enabled { 128i32 } else { 0 });
        S_OK
    })
    .unwrap_or(INVALID)
}

impl Block {
    fn bind(&mut self, field: Field, object: usize) -> bool {
        if object == 0 {
            self.own(field, None);
            return true;
        }
        let owner = match field {
            Decl if access::<Declaration, _>(object, |d| d.device) == Some(self.device) => {
                Owned::acquire::<Declaration>(object)
            }
            Vs | Ps
                if access::<Shader, _>(object, |s| (s.device, s.kind))
                    == Some((self.device, u32::from(field == Vs))) =>
            {
                Owned::acquire::<Shader>(object)
            }
            Indices | Source(_) | Texture(_)
                if resource_for(self.device, object, Some(matches!(field, Texture(_)))) =>
            {
                Owned::acquire::<Resource>(object)
            }
            _ => None,
        };
        let Some(owner) = owner else { return false };
        self.own(field, Some(owner));
        true
    }
}

pub unsafe extern "win64" fn wined3d_stateblock_set_vertex_shader(block: usize, shader: usize) {
    access::<Block, _>(block, |b| {
        if b.bind(Vs, shader) {
            b.data.vs = shader;
        }
    });
}
pub unsafe extern "win64" fn wined3d_stateblock_set_pixel_shader(block: usize, shader: usize) {
    access::<Block, _>(block, |b| {
        if b.bind(Ps, shader) {
            b.data.ps = shader;
        }
    });
}
pub unsafe extern "win64" fn wined3d_stateblock_set_vertex_declaration(block: usize, decl: usize) {
    access::<Block, _>(block, |b| {
        if b.bind(Decl, decl) {
            b.data.declaration = decl;
        }
    });
}
pub unsafe extern "win64" fn wined3d_stateblock_set_base_vertex_index(block: usize, base: i32) {
    access::<Block, _>(block, |b| b.data.base = base);
}
pub unsafe extern "win64" fn wined3d_stateblock_set_index_buffer(
    block: usize,
    buffer: usize,
    format: u32,
) {
    access::<Block, _>(block, |b| {
        if b.bind(Indices, buffer) {
            b.data.index = buffer;
            b.data.format = format;
        }
    });
}
pub unsafe extern "win64" fn wined3d_stateblock_set_stream_source(
    block: usize,
    idx: u32,
    buffer: usize,
    offset: u32,
    stride: u32,
) -> i32 {
    let i = idx as usize;
    access::<Block, _>(block, |b| {
        if i >= 16 || !b.bind(Source(i), buffer) {
            return INVALID;
        }
        let s = &mut b.data.streams[i];
        s.buffer = buffer;
        s.stride = stride;
        s.offset = offset;
        S_OK
    })
    .unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_stateblock_set_stream_source_freq(
    block: usize,
    idx: u32,
    divider: u32,
) -> i32 {
    let flags = divider & 0xc0000000;
    if idx >= 16 || divider == 0 || flags == 0xc0000000 || (idx == 0 && flags == 0x80000000) {
        return INVALID;
    }
    let i = idx as usize;
    access::<Block, _>(block, |b| {
        b.data.streams[i].frequency = divider & 0x007fffff;
        b.data.streams[i].flags = flags;
        b.mark(Frequency(i));
        S_OK
    })
    .unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_stateblock_set_texture(
    block: usize,
    stage: u32,
    texture: usize,
) {
    let i = stage as usize;
    access::<Block, _>(block, |b| {
        if i < 20 && b.bind(Texture(i), texture) {
            b.data.textures[i] = texture;
        }
    });
}
pub unsafe extern "win64" fn wined3d_stateblock_texture_changed(block: usize, texture: usize) {
    access::<Block, _>(block, |b| {
        for i in 0..20 {
            if b.data.textures[i] == texture {
                b.mark(Texture(i));
            }
        }
    });
}
pub unsafe extern "win64" fn wined3d_stateblock_set_texture_lod(
    block: usize,
    texture: usize,
    lod: u32,
) -> u32 {
    let Some(device) = access::<Block, _>(block, |b| b.device) else {
        return 0;
    };
    if !resource_for(device, texture, Some(true)) {
        return 0;
    }
    let old = wined3d_texture_set_lod(texture, lod);
    if old != lod {
        wined3d_stateblock_texture_changed(block, texture);
    }
    old
}
pub unsafe extern "win64" fn wined3d_stateblock_depth_buffer_changed(block: usize) {
    access::<Block, _>(block, |b| {
        if access::<Declaration, _>(b.data.declaration, |d| {
            d.elements.iter().any(|e| e[6] >> 8 & 255 == 9)
        }) == Some(true)
        {
            b.mark(Decl);
        }
    });
}
