//! Typed tail of the existing native shader entry and helper reply. Reject bad
//! profile/slot numbers before they can reach a Metal descriptor subscript.
use crate::{
    native_sm13::{
        decode::MAX_WORDS, Bindings, Build, Dimension, Io, Register, SamplerBinding, Semantic,
        StageMetadata, Translation, Version, ABI_VERSION,
    },
    spirv_metal::{ApplePlatform, MetalTarget},
    wire::{Reader, Writer},
    Error, ShaderStage,
};

fn bad(field: &str) -> Error {
    Error::Io(format!("invalid SM1–3 {field}"))
}

fn flag(r: &mut Reader<'_>) -> Result<bool, Error> {
    match r.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(bad("flag")),
    }
}

fn count(r: &mut Reader<'_>, max: usize) -> Result<usize, Error> {
    let n = r.u32()? as usize;
    (n <= max).then_some(n).ok_or_else(|| bad("count"))
}

fn put_io(w: &mut Writer, items: &[Io]) {
    use Register::*;
    w.u32(items.len() as u32);
    for i in items {
        let (tag, n) = match i.register {
            Temp(n) => (0, n),
            Input(n) => (1, n),
            Texture(n) => (2, n),
            Coord(n) => (3, n),
            Position => (4, 0),
            Color(n) => (5, n),
            Output(n) => (6, n),
            Target(n) => (7, n),
            Depth => (8, 0),
            VPos => (9, 0),
            VFace => (10, 0),
            _ => (255, 0), // Invalid public data is rejected on decode.
        };
        w.u8(tag)
            .u32(n.into())
            .u8(i.mask)
            .bool(i.semantic.is_some());
        if let Some(s) = i.semantic {
            w.u8(s.usage).u8(s.index);
        }
    }
}

fn get_io(r: &mut Reader<'_>, v: Version, output: bool) -> Result<Vec<Io>, Error> {
    use Register::*;
    let mut items = Vec::new();
    for _ in 0..count(r, 16)? {
        let tag = r.u8()?;
        let n = count(r, 15)? as u16;
        let register = match (v.vertex(), output, tag) {
            (true, false, 1) => Input(n),
            (true, true, 4) if v.major < 3 && n == 0 => Position,
            (true, true, 5) if v.major < 3 && n < 2 => Color(n),
            (true, true, 6) if n < if v.major == 3 { 12 } else { 8 } => Output(n),
            (false, false, 1) if n < if v.major == 3 { 10 } else { 2 } => Input(n),
            (false, false, 2)
                if (v.major == 2 && n < 8) || (v.major == 1 && !v.early_pixel() && n < 6) =>
            {
                Texture(n)
            }
            (false, false, 3) if v.early_pixel() && n < 4 => Coord(n),
            (false, false, 9) if v.major == 3 && n == 0 => VPos,
            (false, false, 10) if v.major == 3 && n == 0 => VFace,
            (false, true, 0) if v.major == 1 && n == 0 => Temp(0),
            (false, true, 7) if v.major >= 2 && n < 4 => Target(n),
            (false, true, 8) if v.major >= 2 && n == 0 => Depth,
            _ => return Err(bad("I/O register")),
        };
        let mask = r.u8()?;
        let semantic = if flag(r)? {
            let s = Semantic {
                usage: r.u8()?,
                index: r.u8()?,
            };
            if s.usage > 13 || s.index > 15 {
                return Err(bad("semantic"));
            }
            Some(s)
        } else {
            None
        };
        let valid = match register {
            Input(_) if v.vertex() => v.major == 1 || semantic.is_some(),
            Input(_) if v.major == 3 => semantic.is_some() && semantic != Some(Semantic::POSITION),
            Input(n) | Color(n) | Target(n) | Temp(n) => semantic == Some(Semantic::color(n as u8)),
            Output(_) if v.major == 3 => {
                semantic.is_some_and(|s| !matches!(s.usage, 4 | 9 | 11 | 12 | 13))
            }
            Coord(n) | Texture(n) | Output(n) => semantic == Some(Semantic::texcoord(n as u8)),
            Position => semantic == Some(Semantic::POSITION),
            Depth => {
                mask == 1
                    && semantic
                        == Some(Semantic {
                            usage: 12,
                            index: 0,
                        })
            }
            VPos => semantic.is_none() && mask & !3 == 0,
            VFace => semantic.is_none(),
            _ => false,
        };
        if !valid
            || !(1..=15).contains(&mask)
            || output && !v.vertex() && register != Depth && mask != 15
            || semantic.is_some() && items.iter().any(|i: &Io| i.semantic == semantic)
            || items.last().is_some_and(|i: &Io| i.register >= register)
        {
            return Err(bad("I/O mask, semantic or order"));
        }
        items.push(Io {
            register,
            semantic,
            mask,
        });
    }
    if output
        && !items.iter().any(|i| {
            if v.vertex() {
                i.semantic == Some(Semantic::POSITION) && i.mask == 15
            } else {
                i.semantic == Some(Semantic::color(0))
            }
        })
    {
        return Err(bad("required stage output"));
    }
    Ok(items)
}

pub(crate) fn encode_metadata(w: &mut Writer, m: &StageMetadata) {
    let t = &m.translation;
    let b = &t.bindings;
    w.u8(1)
        .u32(ABI_VERSION)
        .u128(m.original_hash)
        .bool(m.optimize)
        .u128(m.stage_key);
    w.u32(t.version.stage.to_raw())
        .u8(t.version.major)
        .u8(t.version.minor);
    put_io(w, &t.inputs);
    put_io(w, &t.outputs);
    w.bool(b.relative_floats);
    for slots in [&b.floats, &b.ints, &b.bools] {
        w.u32(slots.len() as u32);
        for &n in slots {
            w.u32(n.into());
        }
    }
    w.u32(b.samplers.len() as u32);
    for s in &b.samplers {
        w.u32(s.register.into()).u8(match s.dimension {
            Dimension::D2 => 2,
            Dimension::Cube => 3,
            Dimension::Volume => 4,
        });
    }
    w.bool(t.discards)
        .bool(t.uses_derivatives)
        .u32(t.instructions as u32)
        .u32(t.eliminated.len() as u32);
    for &at in &t.eliminated {
        w.u32(at as u32);
    }
    w.bool(m.build.is_some());
    if let Some(b) = &m.build {
        let platform = match b.target.platform {
            ApplePlatform::MacOS => 1,
            ApplePlatform::Ios => 2,
            ApplePlatform::IosSimulator => 3,
        };
        w.str(&b.namespace)
            .str(&b.compiler)
            .str(&b.toolchain)
            .u8(platform)
            .u32(b.target.min_os.0.into())
            .u32(b.target.min_os.1.into())
            .u128(b.library_hash);
    }
}

fn slots(r: &mut Reader<'_>, limit: usize) -> Result<Vec<u16>, Error> {
    let mut slots = vec![];
    for _ in 0..count(r, limit)? {
        let n = count(r, limit - 1)? as u16;
        if slots.last().is_some_and(|&prev| prev >= n) {
            return Err(bad("constant register order"));
        }
        slots.push(n);
    }
    Ok(slots)
}

pub(crate) fn decode_metadata(r: &mut Reader<'_>) -> Result<StageMetadata, Error> {
    if r.u8()? != 1 || r.u32()? != ABI_VERSION {
        return Err(bad("metadata version or ABI"));
    }
    let original_hash = r.u128()?;
    let optimize = flag(r)?;
    let stage_key = r.u128()?;
    let prefix = match ShaderStage::from_raw(r.u32()?) {
        ShaderStage::Vertex => 0xfffe0000,
        ShaderStage::Fragment => 0xffff0000,
        _ => return Err(bad("stage")),
    };
    let version = Version::parse(prefix | (r.u8()? as u32) << 8 | r.u8()? as u32)
        .map_err(|_| bad("profile"))?;
    let inputs = get_io(r, version, false)?;
    let outputs = get_io(r, version, true)?;
    let mut bindings = Bindings {
        relative_floats: flag(r)?,
        floats: slots(r, version.floats().into())?,
        ints: slots(r, if version.major >= 2 { 16 } else { 0 })?,
        bools: slots(r, if version.major >= 2 { 16 } else { 0 })?,
        samplers: vec![],
    };
    if bindings.relative_floats && !version.vertex() {
        return Err(bad("relative pixel constants"));
    }
    let limit = if version.vertex() {
        if version.major == 3 {
            4
        } else {
            0
        }
    } else if version.early_pixel() {
        4
    } else if version.major == 1 {
        6
    } else {
        16
    };
    for _ in 0..count(r, limit)? {
        let register = count(r, limit - 1)? as u16;
        let dimension = match r.u8()? {
            2 => Dimension::D2,
            3 if version.major >= 2 => Dimension::Cube,
            4 if version.major >= 2 => Dimension::Volume,
            _ => return Err(bad("sampler dimension")),
        };
        if bindings
            .samplers
            .last()
            .is_some_and(|s| s.register >= register)
        {
            return Err(bad("sampler order"));
        }
        bindings.samplers.push(SamplerBinding {
            register,
            dimension,
        });
    }
    let discards = flag(r)?;
    let uses_derivatives = flag(r)?;
    let instructions = count(r, MAX_WORDS)?;
    let mut eliminated = vec![];
    for _ in 0..count(r, if optimize { instructions } else { 0 })? {
        let at = count(r, MAX_WORDS - 1)?;
        if at == 0 || eliminated.last().is_some_and(|&prev| prev >= at) {
            return Err(bad("eliminated word"));
        }
        eliminated.push(at);
    }
    let translation = Translation {
        version,
        entry_point: version.entry_point(),
        msl: String::new(),
        inputs,
        outputs,
        bindings,
        discards,
        uses_derivatives,
        instructions,
        eliminated,
    };
    let build = if flag(r)? {
        let namespace = r.string()?;
        let compiler = r.string()?;
        let toolchain = r.string()?;
        let platform = r.u8()?;
        let major = count(r, u16::MAX.into())? as u16;
        let minor = count(r, u16::MAX.into())? as u16;
        let target = match platform {
            1 => MetalTarget::macos(major, minor),
            2 => MetalTarget::ios(major, minor),
            3 => MetalTarget::ios_simulator(major, minor),
            _ => return Err(bad("deployment platform")),
        };
        Some(Build {
            namespace,
            compiler,
            toolchain,
            target,
            library_hash: r.u128()?,
        })
    } else {
        None
    };
    if r.remaining() != 0 {
        return Err(bad("trailing metadata"));
    }
    Ok(StageMetadata {
        original_hash,
        optimize,
        stage_key,
        translation,
        build,
    })
}
