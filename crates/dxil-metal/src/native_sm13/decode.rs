//! DWORD framing is deliberately independent of lowering. COM GetFunction
//! also needs to round-trip comments and instructions the compiler declines.
use super::ir::*;
use super::*;
use Register::*;

pub(super) const MAX_WORDS: usize = 65536;
const END: u32 = 0xffff;
const COMMENT: u16 = 0xfffe;

fn operands(v: Version, token: u32, at: usize) -> Result<usize> {
    let op = token as u16;
    if token & 0x8000_0000 != 0 {
        return Err(Error::invalid(
            at,
            "expected instruction, found parameter token",
        ));
    }
    if op == COMMENT {
        return Ok((token >> 16) as usize);
    }
    if op == END as u16 {
        return Err(Error::invalid(at, "malformed END token"));
    }
    if v.major >= 2 {
        return Ok(((token >> 24) & 15) as usize);
    }
    // SM1 lacks a length field. Include legacy texture operations even where
    // lowering will reject them, so that an opaque shader can be retrieved.
    Ok(match op {
        0 | 0xfffd => 0,
        65 | 87 => 1,
        64 | 66 if v.early_pixel() => 1,
        1 | 6 | 7 | 14..=16 | 19 | 31 | 64 | 66..=75 | 77..=79 | 82..=86 => 2,
        2 | 3 | 5 | 8..=13 | 17 | 20..=24 | 76 | 89 => 3,
        4 | 18 | 80 | 88 => 4,
        81 => 5,
        _ => {
            return Err(Error::unsupported(
                at,
                format!("unknown SM1 opcode {op:#06x}, cannot determine instruction length"),
            ))
        }
    })
}

/// Read one lengthless D3D function. The callback receives a word offset and
/// must return None on an unreadable word. Never probes past an instruction END.
pub fn collect_tokens(mut read: impl FnMut(usize) -> Option<u32>) -> Result<Vec<u32>> {
    let mut next = |i| {
        if i >= MAX_WORDS {
            return Err(Error::invalid(
                i,
                "shader exceeds 65536 words or is missing END",
            ));
        }
        read(i).ok_or_else(|| {
            Error::invalid(
                i,
                "truncated or unreadable shader (expected END or instruction data)",
            )
        })
    };
    let header = next(0)?;
    let v = Version::parse(header)?;
    let mut words = vec![header];
    loop {
        let at = words.len();
        let token = next(at)?;
        words.push(token);
        if token == END {
            return Ok(words);
        }
        for _ in 0..operands(v, token, at)? {
            words.push(next(words.len())?);
        }
    }
}

pub(super) fn decode(words: &[u32]) -> Result<Program> {
    if words.len() > MAX_WORDS {
        return Err(Error::invalid(MAX_WORDS, "shader exceeds 65536 words"));
    }
    let version = Version::parse(
        *words
            .first()
            .ok_or_else(|| Error::invalid(0, "missing version"))?,
    )?;
    let mut p = Program {
        version,
        declarations: Default::default(),
        samplers: Default::default(),
        definitions: Default::default(),
        code: Vec::new(),
        end: 0,
    };
    let mut at = 1;
    let mut phase = false;
    let mut previous = None;
    while let Some(&token) = words.get(at) {
        if token == END {
            if at + 1 != words.len() {
                return Err(Error::invalid(at + 1, "trailing words after END"));
            }
            p.end = at;
            return Ok(p);
        }
        let n = operands(version, token, at)?;
        let end = at + 1 + n;
        let args = words.get(at + 1..end).ok_or_else(|| {
            Error::invalid(
                at,
                format!(
                    "truncated opcode {:#06x}, expected {n} operand words",
                    token as u16
                ),
            )
        })?;
        if token as u16 != COMMENT {
            if token & 0x1000_0000 != 0 {
                return Err(Error::unsupported(at, "predicated instruction"));
            }
            let coissued = token & 0x4000_0000 != 0;
            if coissued && !version.early_pixel() {
                return Err(Error::unsupported(
                    at,
                    "co-issue outside ps_1_0 through ps_1_3",
                ));
            }
            if token & 0x2000_0000 != 0 || version.major == 1 && token & 0x0f00_0000 != 0 {
                return Err(Error::invalid(at, "reserved instruction bits set"));
            }
            let mut reader = Reader {
                v: version,
                at,
                args,
                used: 0,
            };
            let index = p.code.len();
            reader.instruction(&mut p, token as u16, (token >> 16) as u8, &mut phase)?;
            if coissued {
                if previous != index.checked_sub(1)
                    || index == 0
                    || index == p.code.len()
                    || !p.code[index - 1].can_pair(&p.code[index])
                {
                    return Err(Error::unsupported(
                        at,
                        "expected a co-issued RGB and alpha arithmetic pair",
                    ));
                }
                p.code[index].coissued = true;
            }
            previous = (p.code.len() > index).then_some(index);
            if reader.used != n {
                return Err(Error::invalid(
                    at,
                    format!(
                        "wrong instruction length for opcode {:#06x}: consumed {} of {n} operands",
                        token as u16, reader.used
                    ),
                ));
            }
            if p.code.len() > 4096 {
                return Err(Error::unsupported(
                    at,
                    "more than 4096 executable instructions",
                ));
            }
        }
        at = end;
    }
    Err(Error::invalid(at, "missing END"))
}

struct Reader<'a> {
    v: Version,
    at: usize,
    args: &'a [u32],
    used: usize,
}

impl Reader<'_> {
    fn word(&mut self) -> Result<u32> {
        let w = *self
            .args
            .get(self.used)
            .ok_or_else(|| Error::invalid(self.at, "instruction too short for its operands"))?;
        self.used += 1;
        Ok(w)
    }
    fn register(&self, w: u32) -> Result<Register> {
        let at = self.at + self.used;
        if w & 0x8000_c000 != 0x8000_0000 {
            return Err(Error::invalid(
                at,
                format!("invalid parameter token {w:#010x}"),
            ));
        }
        let n = (w & 0x7ff) as u16;
        let kind = ((w >> 28) & 7) | ((w >> 8) & 24);
        let vs = self.v.vertex();
        let m = self.v.major;
        let temps = match (vs, m) {
            (true, 1) => 12,
            (true, 2) if self.v.minor == 0 => 12,
            (false, 1) if self.v.early_pixel() => 2,
            (false, 1) => 6,
            _ => 32,
        };
        let inputs = if vs {
            16
        } else if m == 3 {
            10
        } else {
            2
        };
        let coords = if self.v.early_pixel() {
            4
        } else if m == 1 {
            6
        } else {
            8
        };
        let r = match kind {
            0 if n < temps => Temp(n),
            1 if n < inputs => Input(n),
            2 if n < self.v.floats() => Float(n),
            3 if vs && n == 0 => Address,
            3 if !vs && m < 3 && n < coords => Texture(n),
            4 if vs && m < 3 && n == 0 => Position,
            4 if vs && m < 3 && n <= 2 => {
                return Err(Error::unsupported(at, "fog and point-size raster outputs"))
            }
            5 if vs && m < 3 && n < 2 => Color(n),
            6 if vs && n < if m == 3 { 12 } else { 8 } => Output(n),
            7 if m >= 2 && n < 16 => Int(n),
            8 if !vs && m >= 2 && n < 4 => Target(n),
            9 if !vs && m >= 2 && n == 0 => Depth,
            10 if m >= 2 && ((!vs && n < 16) || (vs && m == 3 && n < 4)) => Sampler(n),
            14 if m >= 2 && n < 16 => Bool(n),
            17 if !vs && m == 3 && n == 0 => VPos,
            17 if !vs && m == 3 && n == 1 => VFace,
            11..=13 | 15 | 16 | 18..=19 => {
                return Err(Error::unsupported(
                    at,
                    format!("register file {kind}, index {n}"),
                ))
            }
            _ => {
                return Err(Error::invalid(
                    at,
                    format!(
                        "register file {kind}, index {n} is out of range for {}",
                        self.v
                    ),
                ))
            }
        };
        Ok(r)
    }
    fn dest(&mut self, declaration: bool) -> Result<Dest> {
        let w = self.word()?;
        let reg = self.register(w)?;
        let mask = ((w >> 16) & 15) as u8;
        let mods = (w >> 20) & 15;
        let shift = ((w << 4) as i32 >> 28) as i8;
        let at = self.at + self.used;
        if w & 0x2000 != 0 {
            return Err(Error::unsupported(at, "relative destination"));
        }
        if mask == 0 {
            return Err(Error::invalid(at, "empty write mask"));
        }
        // Partial precision permits full precision. Centroid needs a different
        // interpolation qualifier and must never be silently dropped.
        if mods & !3 != 0 || declaration && mods & 1 != 0 || mods & 2 != 0 && self.v.vertex() {
            return Err(Error::unsupported(
                at,
                format!("destination modifiers {mods:#x} (including centroid)"),
            ));
        }
        let scales = if self.v.early_pixel() { -1..=2 } else { -3..=3 };
        if shift != 0
            && (declaration || self.v.vertex() || self.v.major != 1 || !scales.contains(&shift))
        {
            return Err(Error::invalid(at, "invalid destination scale"));
        }
        if reg == Depth && !matches!(mask, 1 | 15) {
            return Err(Error::invalid(at, "oDepth is scalar"));
        }
        Ok(Dest {
            reg,
            mask: if reg == Depth { 1 } else { mask },
            saturate: mods & 1 != 0,
            shift,
        })
    }
    fn source(&mut self) -> Result<Source> {
        let w = self.word()?;
        let reg = self.register(w)?;
        let at = self.at + self.used;
        let modifier = ((w >> 24) & 15) as u8;
        let swizzle = (w >> 16) as u8;
        if !match modifier {
            0 => true,
            1 => !matches!(reg, Sampler(_) | Int(_) | Bool(_)),
            2..=8 => !self.v.vertex() && self.v.major == 1,
            9 | 10 => !self.v.vertex() && self.v.major == 1 && self.v.minor == 4,
            11 | 12 => self.v.major >= 2 && !matches!(reg, Sampler(_) | Int(_) | Bool(_)),
            13 => matches!(reg, Bool(_)),
            _ => false,
        } {
            return Err(Error::unsupported(
                at,
                format!("source modifier {modifier} on {reg:?} for {}", self.v),
            ));
        }
        let relative = if w & 0x2000 == 0 {
            None
        } else {
            if !self.v.vertex() || !matches!(reg, Float(_)) {
                return Err(Error::unsupported(
                    at,
                    "only vertex c[a0.component + n] relative access is supported",
                ));
            }
            if self.v.major == 1 {
                Some(0)
            } else {
                let index = self.word()?;
                let lane = ((index >> 16) & 3) as u8;
                if self.register(index)? != Address
                    || index & 0x0fff_2000 != u32::from(lane) * 0x0055_0000
                {
                    return Err(Error::unsupported(
                        at + 1,
                        "expected an unmodified, replicated a0 component",
                    ));
                }
                Some(lane)
            }
        };
        Ok(Source {
            reg,
            swizzle,
            modifier,
            relative,
        })
    }

    fn declaration(&mut self, p: &mut Program) -> Result<()> {
        let usage = self.word()?;
        let d = self.dest(true)?;
        if let Sampler(slot) = d.reg {
            if usage & !0x7800_0000 != 0x8000_0000 || d.mask != 15 {
                return Err(Error::invalid(self.at, "malformed sampler DCL"));
            }
            let dimension = match (usage >> 27) & 15 {
                2 => Dimension::D2,
                3 => Dimension::Cube,
                4 => Dimension::Volume,
                ty => {
                    return Err(Error::unsupported(
                        self.at,
                        format!("sampler dimension {ty}"),
                    ))
                }
            };
            if p.samplers.insert(slot, dimension).is_some() {
                return Err(Error::invalid(self.at, "duplicate sampler declaration"));
            }
            return Ok(());
        }
        if usage & !0x000f_000f != 0x8000_0000 || usage & 15 > 13 {
            return Err(Error::invalid(self.at, "invalid DCL usage token"));
        }
        let semantic = Semantic {
            usage: (usage & 15) as u8,
            index: ((usage >> 16) & 15) as u8,
        };
        let semantic = match d.reg {
            Input(_) if self.v.vertex() || self.v.major == 3 => Some(semantic),
            Output(_) if self.v.major == 3 => {
                if matches!(semantic.usage, 4 | 9 | 11 | 12 | 13) {
                    return Err(Error::unsupported(
                        self.at,
                        format!("special vertex output {semantic:?}"),
                    ));
                }
                Some(semantic)
            }
            Input(_) | Texture(_) if self.v.major == 2 && !self.v.vertex() => {
                p.io(d.reg, d.mask).semantic
            }
            VPos if d.mask & !3 == 0 => None,
            VFace => None,
            _ => {
                return Err(Error::invalid(
                    self.at,
                    format!("illegal declaration of {:?}", d.reg),
                ))
            }
        };
        let io = Io {
            register: d.reg,
            semantic,
            mask: d.mask,
        };
        if semantic.is_some()
            && p.declarations
                .values()
                .any(|x| x.semantic == semantic && p.is_output(x.register) == p.is_output(d.reg))
        {
            return Err(Error::unsupported(
                self.at,
                format!("duplicate or split semantic {semantic:?}"),
            ));
        }
        if p.declarations.insert(d.reg, io).is_some() {
            return Err(Error::unsupported(
                self.at,
                format!("duplicate or packed DCL for {:?}", d.reg),
            ));
        }
        Ok(())
    }

    fn definition(&mut self, p: &mut Program, opcode: u16) -> Result<()> {
        let d = self.dest(true)?;
        if d.mask != 15
            || !matches!(
                (opcode, d.reg),
                (81, Float(_)) | (47, Bool(_)) | (48, Int(_))
            )
        {
            return Err(Error::invalid(
                self.at,
                "DEF, DEFB or DEFI has the wrong destination",
            ));
        }
        let mut value = [0; 4];
        for v in &mut value[..if opcode == 47 { 1 } else { 4 }] {
            *v = self.word()?;
        }
        if p.definitions.insert(d.reg, value).is_some() {
            return Err(Error::invalid(
                self.at,
                format!("duplicate definition of {:?}", d.reg),
            ));
        }
        Ok(())
    }

    fn instruction(&mut self, p: &mut Program, op: u16, ctrl: u8, phase: &mut bool) -> Result<()> {
        let at = self.at;
        let vs = self.v.vertex();
        let m = self.v.major;
        if ctrl != 0 && !matches!(op, 41 | 66) {
            return Err(Error::unsupported(
                at,
                format!("control bits {ctrl:#x} on opcode {op:#06x}"),
            ));
        }
        if matches!(op, 31 | 47 | 48 | 81) && !p.code.is_empty() {
            return Err(Error::invalid(
                at,
                "declarations and definitions must precede code",
            ));
        }
        match op {
            0 => return Ok(()),
            31 => return self.declaration(p),
            47 | 48 | 81 => return self.definition(p, op),
            0xfffd if !vs && m == 1 && self.v.minor == 4 && !*phase => {
                *phase = true;
                p.code.push(Instruction::new(at, Op::Phase, None, vec![]));
                return Ok(());
            }
            64..=66 | 93 | 95 => return self.texture(p, op, ctrl, *phase),
            69 | 70 | 85 if self.v.early_pixel() && (op == 69 || self.v.minor >= 2) => {
                return self.dependent(p, op);
            }
            _ => {}
        }
        let (kind, n) = match op {
            1 => (Op::Mov, 1),
            2 => (Op::Add, 2),
            3 => (Op::Sub, 2),
            4 => (Op::Mad, 3),
            5 => (Op::Mul, 2),
            6 if vs || m >= 2 => (Op::Rcp, 1),
            7 if vs || m >= 2 => (Op::Rsq, 1),
            8 => (Op::Dp3, 2),
            9 if vs || m >= 2 || self.v.minor >= 2 => (Op::Dp4, 2),
            10 if vs || m >= 2 => (Op::Min, 2),
            11 if vs || m >= 2 => (Op::Max, 2),
            12 if vs => (Op::Slt, 2),
            13 if vs => (Op::Sge, 2),
            14 if vs || m >= 2 => (Op::Exp, 1),
            15 if vs || m >= 2 => (Op::Log, 1),
            16 if vs => (Op::Lit, 1),
            17 if vs => (Op::Dst, 2),
            18 if !vs || m >= 2 => (Op::Lrp, 3),
            19 if vs || m >= 2 => (Op::Frc, 1),
            20..=24 if vs || m >= 2 => {
                let (width, rows) = [(4, 4), (4, 3), (3, 4), (3, 3), (3, 2)][op as usize - 20];
                (Op::Matrix { width, rows }, 2)
            }
            32 if m >= 2 => (Op::Pow, 2),
            33 if m >= 2 => (Op::Crs, 2),
            35 if m >= 2 => (Op::Abs, 1),
            36 if m >= 2 => (Op::Nrm, 1),
            37 if m >= 2 => (Op::SinCos, if m == 2 { 3 } else { 1 }),
            38 if m >= 2 => (Op::Rep, 1),
            39 if m >= 2 => (Op::EndRep, 0),
            40 if m >= 2 => (Op::If, 1),
            41 if m >= 2 && (1..=6).contains(&ctrl) => (Op::IfCompare(ctrl), 2),
            42 if m >= 2 => (Op::Else, 0),
            43 if m >= 2 => (Op::EndIf, 0),
            46 if vs && m >= 2 => (Op::Mov, 1),
            78 if vs => (if m == 1 { Op::ExpParts } else { Op::Exp }, 1),
            79 if vs && m >= 2 => (Op::Log, 1),
            80 if !vs && m == 1 => (Op::Cnd, 3),
            88 if !vs && (m >= 2 || self.v.minor >= 2) => (Op::Cmp, 3),
            90 if !vs && m >= 2 => (Op::Dp2Add, 3),
            91 if !vs && m >= 2 => (Op::Dsx, 1),
            92 if !vs && m >= 2 => (Op::Dsy, 1),
            _ => {
                return Err(Error::unsupported(
                    at,
                    format!("opcode {op:#06x} or control {ctrl} for {}", self.v),
                ))
            }
        };
        let dst = if kind.flow() {
            None
        } else {
            let d = self.dest(false)?;
            if (op == 46) != (d.reg == Address && m >= 2)
                || d.reg == Address && (op != 1 && op != 46 || d.saturate || m == 1 && d.mask != 1)
            {
                return Err(Error::invalid(at, "invalid address register write"));
            }
            if (kind == Op::Crs && d.mask & 8 != 0) || (kind == Op::SinCos && d.mask & !3 != 0) {
                return Err(Error::invalid(
                    at,
                    format!("undefined result components for {kind:?}"),
                ));
            }
            Some(d)
        };
        let mut src = (0..n).map(|_| self.source()).collect::<Result<Vec<_>>>()?;
        if src.iter().any(|s| matches!(s.modifier, 9 | 10)) {
            return Err(Error::invalid(
                at,
                "projective divide requires ps_1_4 TEXLD or TEXCRD",
            ));
        }
        if kind == Op::SinCos {
            if !matches!(dst.unwrap().reg, Temp(_)) {
                return Err(Error::invalid(
                    at,
                    "SINCOS requires a temporary destination",
                ));
            }
            if m == 2 {
                // D3DSINCOSCONST1/2 are fixed by the SM2 contract. A native
                // sin/cos replaces the approximation only for verified values.
                let coeffs: [[f32; 4]; 2] = [
                    [-1.5500992e-6, -2.170139e-5, 0.0026041667, 0.00026041668],
                    [-0.020833334, -0.125, 1.0, 0.5],
                ];
                for (s, c) in src[1..].iter().zip(coeffs) {
                    if !matches!(s.reg, Float(_))
                        || s.relative.is_some()
                        || s.modifier != 0
                        || s.swizzle != 0xe4
                        || p.definitions.get(&s.reg) != Some(&c.map(f32::to_bits))
                    {
                        return Err(Error::unsupported(
                            at,
                            "SM2 SINCOS needs local D3DSINCOSCONST1/2 definitions",
                        ));
                    }
                }
                src.truncate(1);
            }
        }
        if kind == Op::Cnd
            && self.v.early_pixel()
            && (src[0].reg != Temp(0) || src[0].swizzle != 255)
        {
            return Err(Error::invalid(at, "ps_1_1–1_3 CND requires r0.a"));
        }
        if let Op::Matrix { rows, .. } = kind {
            let Float(base) = src[1].reg else {
                return Err(Error::unsupported(
                    at,
                    "matrix rows must come from consecutive float constants",
                ));
            };
            if dst.unwrap().mask & !((1 << rows) - 1) != 0
                || base + u16::from(rows) > self.v.floats()
            {
                return Err(Error::invalid(
                    at,
                    "matrix result mask or row range is out of bounds",
                ));
            }
            for row in 1..rows {
                src.push(Source {
                    reg: Float(base + u16::from(row)),
                    ..src[1]
                });
            }
        }
        p.code.push(Instruction::new(at, kind, dst, src));
        Ok(())
    }

    fn dependent(&mut self, p: &mut Program, op: u16) -> Result<()> {
        let d = self.dest(false)?;
        let mut s = self.source()?;
        let (Texture(stage), Texture(input)) = (d.reg, s.reg) else {
            return Err(Error::invalid(
                self.at,
                "dependent texture operation expects tM, tN",
            ));
        };
        if input >= stage || d.mask != 15 || d.shift != 0 || d.saturate || s.swizzle != 0xe4 {
            return Err(Error::invalid(
                self.at,
                "expected tM, tN with M > N and no masks or swizzles",
            ));
        }
        let (op, src) = match (op, s.modifier) {
            (85, 0 | 4) => (Op::Dp3, vec![Source::plain(Coord(stage)), s]),
            (69 | 70, 0) => {
                // TEXREG2AR selects (w,x), TEXREG2GB selects (y,z).
                s.swizzle = if op == 69 { 0x03 } else { 0x09 };
                p.samplers.insert(stage, Dimension::D2);
                (
                    Op::Sample(Sampling::Implicit),
                    vec![s, Source::plain(Sampler(stage))],
                )
            }
            _ => {
                return Err(Error::unsupported(
                    self.at,
                    "dependent texture source modifier",
                ))
            }
        };
        p.code.push(Instruction::new(self.at, op, Some(d), src));
        Ok(())
    }

    fn texture(&mut self, p: &mut Program, op: u16, ctrl: u8, phase: bool) -> Result<()> {
        let at = self.at;
        let m = self.v.major;
        if self.v.vertex() && op != 95
            || op == 95 && m < 3
            || op == 93 && m < 2
            || op == 64 && m != 1
        {
            return Err(Error::unsupported(
                at,
                format!("texture opcode {op} for {}", self.v),
            ));
        }
        let mut d = self.dest(false)?;
        if op == 65 {
            let reg = match d.reg {
                Texture(n) if self.v.early_pixel() => Coord(n),
                Texture(_) | Temp(_) | Input(_) if !self.v.early_pixel() => d.reg,
                _ => return Err(Error::invalid(at, "bad TEXKILL operand")),
            };
            if d.shift != 0 || d.saturate || d.mask != 15 {
                return Err(Error::invalid(at, "modified TEXKILL operand"));
            }
            p.code.push(Instruction::new(
                at,
                Op::Kill,
                None,
                vec![Source::plain(reg)],
            ));
            return Ok(());
        }
        let coord = if self.v.early_pixel() {
            let Texture(n) = d.reg else {
                return Err(Error::invalid(at, "expected tN destination"));
            };
            Source::plain(Coord(n))
        } else {
            if !matches!(d.reg, Temp(_)) {
                return Err(Error::invalid(
                    at,
                    "texture instruction requires rN destination",
                ));
            }
            self.source()?
        };
        if m == 1 && !self.v.early_pixel() {
            if !matches!(coord.reg, Texture(_) | Temp(_)) || !matches!(coord.modifier, 0 | 9 | 10) {
                return Err(Error::invalid(at, "expected ps_1_4 texture coordinate"));
            }
            if matches!(coord.reg, Temp(_)) && !phase {
                return Err(Error::invalid(at, "ps_1_4 dependent read requires PHASE"));
            }
            if op == 64 {
                if !matches!(coord.reg, Texture(_)) {
                    return Err(Error::invalid(at, "TEXCRD requires tN"));
                }
                // Alpha, and z after a projective divide, are undefined.
                d.mask &= if coord.modifier == 0 { 7 } else { 3 };
                if d.mask == 0 {
                    return Err(Error::invalid(at, "empty TEXCRD result"));
                }
            }
        }
        if op == 64 {
            p.code
                .push(Instruction::new(at, Op::TexCoord, Some(d), vec![coord]));
            return Ok(());
        }
        let mode = match (op, ctrl) {
            (66, 0) => Sampling::Implicit,
            (66, 1) if m >= 2 => Sampling::Project,
            (66, 2) if m >= 2 => Sampling::Bias,
            (93, 0) => Sampling::Grad,
            (95, 0) => Sampling::Level,
            _ => return Err(Error::unsupported(at, format!("texture control {ctrl}"))),
        };
        let sampler = if m == 1 {
            let (Temp(n) | Texture(n)) = d.reg else {
                unreachable!()
            };
            p.samplers.insert(n, Dimension::D2);
            Source::plain(Sampler(n))
        } else {
            self.source()?
        };
        let Sampler(slot) = sampler.reg else {
            return Err(Error::invalid(at, "expected sampler operand"));
        };
        let dimension = p
            .samplers
            .get(&slot)
            .ok_or_else(|| Error::invalid(at, format!("missing DCL for s{slot}")))?;
        if *dimension != Dimension::D2 && matches!(mode, Sampling::Grad | Sampling::Project) {
            return Err(Error::unsupported(
                at,
                "gradient or projected non-2D sample",
            ));
        }
        if matches!(coord.reg, Sampler(_)) {
            return Err(Error::invalid(at, "sampler used as coordinates"));
        }
        let mut src = vec![coord, sampler];
        if mode == Sampling::Grad {
            src.push(self.source()?);
            src.push(self.source()?);
        }
        p.code
            .push(Instruction::new(at, Op::Sample(mode), Some(d), src));
        Ok(())
    }
}
