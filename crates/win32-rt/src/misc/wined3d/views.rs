//! Checked buffer and texture views. Based on Wine 12
//! dlls/wined3d/{view,texture}.c (LGPL-2.1-or-later).
use super::*;

const TARGET: u32 = 0;
const SHADER: u32 = 1;
const UNORDERED: u32 = 2;
const DECODER: u32 = 3;
const FORWARD_REFERENCE: u32 = 0x80;

pub(super) type Target = View<TARGET>;
pub(super) type Srv = View<SHADER>;
pub(super) type Uav = View<UNORDERED>;
pub(super) type VideoView = View<DECODER>;

#[derive(Clone, Copy)]
pub(super) struct ViewInfo {
    pub device: usize,
    pub resource: usize,
    pub desc: [u32; 6],
    pub sub: u32,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub all: bool,
    pub format: u32,
}
pub(super) struct View<const KIND: u32> {
    pub info: ViewInfo,
    pub counter: Option<u32>,
    parent: Parent,
    _resource: Option<Owned>,
}

fn fits(start: u32, count: u32, limit: u32) -> bool {
    count != 0 && start < limit && count <= limit - start
}
pub(super) fn family(f: u32) -> u32 {
    match f {
        29..=32 => 29,
        33..=36 => 33,
        37..=42 => 37,
        43..=46 => 43,
        47..=50 => 47,
        51..=55 => 51,
        57..=62 => 57,
        63..=68 => 63,
        69..=73 => 69,
        74..=77 => 74,
        78..=82 => 78,
        83..=89 => 83,
        90..=94 => 90,
        101..=103 => 101,
        104..=106 => 104,
        107..=109 => 107,
        110..=112 => 110,
        113..=115 => 113,
        118 | 120 | 121 => 120,
        119 | 122 | 123 => 122,
        124..=126 => 124,
        127..=129 => 127,
        _ => f,
    }
}
pub(super) fn typeless(f: u32) -> bool {
    matches!(
        f,
        29 | 33
            | 37
            | 43
            | 47
            | 51
            | 57
            | 63
            | 69
            | 74
            | 78
            | 83
            | 90
            | 101
            | 104
            | 107
            | 110
            | 113
            | 120
            | 122
            | 124
            | 127
    )
}
fn validate(kind: u32, resource: usize, r: &Resource, desc: [u32; 6]) -> Option<ViewInfo> {
    let [mut format, flags, first, count, layer, layers] = desc;
    let mut info = ViewInfo {
        device: r.device,
        resource,
        desc,
        sub: 0,
        width: 0,
        height: 1,
        stride: 0,
        all: !r.texture()
            || (first == 0
                && layer == 0
                && count == r.levels
                && layers
                    == if r.desc.kind == 4 {
                        r.desc.depth
                    } else {
                        r.layers
                    }),
        format,
    };
    let binding = match kind {
        SHADER => 8,
        UNORDERED => 0x80,
        DECODER => 0x200,
        _ => 0,
    };
    if r.desc.bind & binding != binding {
        return None;
    }
    if kind == DECODER {
        if r.desc.kind != 3 || layer >= r.layers {
            return None;
        }
        info.width = r.desc.width;
        info.height = r.desc.height;
        info.sub = layer * r.levels;
        return Some(info);
    }
    if flags & !0xff != 0 || (kind != SHADER && flags & FORWARD_REFERENCE != 0) {
        return None;
    }
    if !r.texture() {
        if flags & !7 != 0
            || (flags & 6 != 0 && (kind != UNORDERED || r.stride == 0 || flags & 6 == 6))
        {
            return None;
        }
        if flags & 1 != 0 {
            if format != 69 || r.stride != 0 {
                return None;
            }
            format = 72;
        }
        let stride = if r.stride != 0 {
            if format != 0 {
                return None;
            }
            format = 72;
            r.stride
        } else {
            let layout = layout(format)?;
            if typeless(format) || layout.planar || layout.bw != 1 {
                return None;
            }
            layout.bytes
        };
        if !fits(first, count, r.desc.size / stride) {
            return None;
        }
        info.stride = stride;
        info.format = format;
        info.width = count;
        return Some(info);
    }
    if flags & 7 != 0 || typeless(format) || layout(format).is_none() {
        return None;
    }
    if r.layout.planar {
        if !matches!(r.desc.format, 100 | NV12) || !matches!(format, 91 | 79) {
            return None;
        }
    } else if format != r.desc.format
        && !(family(format) == family(r.desc.format)
            && (typeless(r.desc.format)
                || (kind == TARGET
                    && r.swapchain != 0
                    && matches!(family(format), 57 | 120 | 122))))
    {
        return None;
    }
    let one_level = kind != SHADER;
    if !fits(first, count, r.levels) || one_level && count != 1 {
        return None;
    }
    let sub = &r.subs[first as usize];
    let limit = if one_level && r.desc.kind == 4 {
        sub.dims[2]
    } else {
        r.layers
    };
    if !fits(layer, layers, limit) {
        return None;
    }
    info.sub = if r.desc.kind == 4 {
        first
    } else {
        layer * r.levels + first
    };
    let divisor = if r.layout.planar && format == 79 {
        2
    } else {
        1
    };
    info.width = sub.dims[0] / divisor;
    info.height = sub.dims[1] / divisor;
    Some(info)
}

unsafe fn make_view<const KIND: u32>(
    desc: [u32; 6],
    resource: usize,
    parent: usize,
    ops: usize,
    dst: usize,
) -> i32 {
    if !output::<usize>(dst) {
        return E_INVALIDARG;
    }
    let Some(hold) = Owned::acquire::<Resource>(resource) else {
        return E_INVALIDARG;
    };
    let Some(info) =
        access::<Resource, _>(resource, |r| validate(KIND, resource, r, desc)).flatten()
    else {
        return E_INVALIDARG;
    };
    if desc[1] & FORWARD_REFERENCE != 0 {
        // The internal forward-reference bit is reserved for the texture's
        // canonical view. Only that view can outlive individual API refs.
        if parent != 0 || ops != 0 {
            return E_INVALIDARG;
        }
        let identity = wined3d_texture_acquire_identity_srv(resource);
        if identity == 0 || access::<Srv, _>(identity, |v| v.info.desc) != Some(desc) {
            return E_INVALIDARG;
        }
        write(dst, identity);
        std::mem::forget(hold);
        return S_OK;
    }
    let Some(parent) = Parent::new(parent, ops) else {
        return E_INVALIDARG;
    };
    let counter = (KIND == UNORDERED && desc[1] & 6 != 0).then_some(0);
    write(
        dst,
        create(View::<KIND> {
            info,
            counter,
            parent,
            _resource: Some(hold),
        }),
    );
    S_OK
}
macro_rules! view_creator {
    ($new:ident,$kind:ident) => {
        pub unsafe extern "win64" fn $new(
            desc: usize,
            resource: usize,
            parent: usize,
            ops: usize,
            dst: usize,
        ) -> i32 {
            let Some(desc) = read::<[u32; 6]>(desc) else {
                return E_INVALIDARG;
            };
            make_view::<$kind>(desc, resource, parent, ops, dst)
        }
    };
}
// names: wined3d_rendertarget_view_create wined3d_shader_resource_view_create wined3d_unordered_access_view_create wined3d_decoder_output_view_create
view_creator!(wined3d_rendertarget_view_create, TARGET);
view_creator!(wined3d_shader_resource_view_create, SHADER);
view_creator!(wined3d_unordered_access_view_create, UNORDERED);
view_creator!(wined3d_decoder_output_view_create, DECODER);
// names: wined3d_rendertarget_view_incref wined3d_rendertarget_view_decref wined3d_unordered_access_view_incref wined3d_unordered_access_view_decref
ref_pair!(
    Target,
    wined3d_rendertarget_view_incref,
    wined3d_rendertarget_view_decref
);
ref_pair!(
    Uav,
    wined3d_unordered_access_view_incref,
    wined3d_unordered_access_view_decref
);
// names: wined3d_decoder_output_view_incref wined3d_decoder_output_view_decref
ref_pair!(
    VideoView,
    wined3d_decoder_output_view_incref,
    wined3d_decoder_output_view_decref
);

pub unsafe extern "win64" fn wined3d_rendertarget_view_create_from_sub_resource(
    texture: usize,
    index: u32,
    parent: usize,
    ops: usize,
    dst: usize,
) -> i32 {
    let Some(desc) = access::<Resource, _>(texture, |r| {
        (r.texture() && (index as usize) < r.subs.len())
            .then(|| [r.desc.format, 0, index % r.levels, 1, index / r.levels, 1])
    })
    .flatten() else {
        return E_INVALIDARG;
    };
    make_view::<TARGET>(desc, texture, parent, ops, dst)
}
pub unsafe extern "win64" fn wined3d_rendertarget_view_get_resource(view: usize) -> usize {
    access::<Target, _>(view, |v| v.info.resource).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_rendertarget_view_get_sub_resource_parent(
    view: usize,
) -> usize {
    let Some(info) = access::<Target, _>(view, |v| v.info) else {
        return 0;
    };
    access::<Resource, _>(info.resource, |r| {
        if !r.texture() {
            r.parent.addr
        } else {
            r.subs.get(info.sub as usize).map_or(0, |s| s.parent.addr)
        }
    })
    .unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_rendertarget_view_set_parent(
    view: usize,
    parent: usize,
    ops: usize,
) {
    access::<Target, _>(view, |v| {
        if let Some(p) = Parent::new(parent, ops) {
            v.parent.replace(p)
        }
    });
}
pub unsafe extern "win64" fn wined3d_rendertarget_view_get_parent(view: usize) -> usize {
    access::<Target, _>(view, |v| v.parent.addr).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_unordered_access_view_get_parent(view: usize) -> usize {
    access::<Uav, _>(view, |v| v.parent.addr).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_shader_resource_view_get_parent(view: usize) -> usize {
    access::<Srv, _>(view, |v| v.parent.addr).unwrap_or(0)
}

pub unsafe extern "win64" fn wined3d_texture_acquire_identity_srv(texture: usize) -> usize {
    access::<Resource, _>(texture, |r| {
        if !r.texture() {
            return 0;
        }
        if r.identity.is_some() {
            return id(&r.identity);
        }
        let cube = if r.desc.usage & 0x01000000 != 0 { 8 } else { 0 };
        let desc = [
            r.desc.format,
            FORWARD_REFERENCE | cube,
            0,
            r.levels,
            0,
            r.layers,
        ];
        let Some(info) = validate(SHADER, texture, r, desc) else {
            return 0;
        };
        let view = Owned::new(Srv {
            info,
            counter: None,
            parent: Parent::default(),
            _resource: None,
        });
        let result = view.key();
        r.identity = Some(view);
        result
    })
    .unwrap_or(0)
}
fn forward(view: usize) -> Option<usize> {
    access::<Srv, _>(view, |v| {
        (v.info.desc[1] & FORWARD_REFERENCE != 0).then_some(v.info.resource)
    })
    .flatten()
}
pub(super) fn hold_srv(view: usize) -> Option<Owned> {
    match forward(view) {
        Some(r) => Owned::acquire::<Resource>(r),
        None => Owned::acquire::<Srv>(view),
    }
}
pub unsafe extern "win64" fn wined3d_shader_resource_view_incref(view: usize) -> u32 {
    match forward(view) {
        Some(r) => retain::<Resource>(r),
        None => retain::<Srv>(view),
    }
}
pub unsafe extern "win64" fn wined3d_shader_resource_view_decref(view: usize) -> u32 {
    match forward(view) {
        Some(r) => release::<Resource>(r),
        None => release::<Srv>(view),
    }
}
