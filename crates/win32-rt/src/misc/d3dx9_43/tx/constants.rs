//! D3DXSHADER_CONSTANTTABLE records. The texture profile stores numeric
//! constants in float4 registers, including integer and Boolean inputs.
//! Register allocation is by row, column, array element, or struct field,
//! while SetValue and descriptor byte sizes use tightly packed scalars.

use std::ffi::CString;

const REG_LIMIT: usize = 4096;
const NODE_LIMIT: usize = 16384;

#[derive(Debug)]
pub(super) struct Constant {
    pub name: CString,
    pub register: usize,
    pub registers: usize,
    pub class: u32,
    pub kind: u32,
    pub rows: usize,
    pub cols: usize,
    pub count: usize,
    pub members: Vec<usize>,
    pub elements: Vec<usize>,
    pub has_default: bool,
    // Pairs of (physical DWORD, D3DXPARAMETER_TYPE), in logical order.
    pub lanes: Vec<(usize, u32)>,
}

#[derive(Debug, Default)]
pub(super) struct Table {
    pub creator: CString,
    pub roots: Vec<usize>,
    pub constants: Vec<Constant>,
    pub defaults: Vec<f32>,
}

struct Info<'a>(&'a [u8]);

impl Info<'_> {
    fn dword(&self, offset: usize) -> Option<usize> {
        Some(u32::from_le_bytes(self.0.get(offset..offset + 4)?.try_into().ok()?) as usize)
    }
    fn word(&self, offset: usize) -> Option<usize> {
        Some(u16::from_le_bytes(self.0.get(offset..offset + 2)?.try_into().ok()?) as usize)
    }
    fn name(&self, offset: usize) -> Option<CString> {
        let p = self.0.get(self.dword(offset)?..)?;
        let end = p.iter().take(1025).position(|&c| c == 0)?;
        CString::new(&p[..end]).ok()
    }
}

impl Table {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let info = Info(bytes);
        if info.dword(0)? != 28 {
            return None;
        }
        let creator = info.name(4)?;
        let count = info.dword(12)?;
        let start = info.dword(16)?;
        if count > REG_LIMIT {
            return None;
        }
        let mut table = Self {
            creator,
            ..Self::default()
        };
        let mut used = vec![false; REG_LIMIT];
        for i in 0..count {
            let offset = start + 20 * i;
            let name = info.name(offset)?;
            let file = info.word(offset + 4)?;
            let register = info.word(offset + 6)?;
            let registers = info.word(offset + 8)?;
            let ty = info.dword(offset + 12)?;
            let defaults = info.dword(offset + 16)?;
            if file != 2 || registers == 0 || register + registers > REG_LIMIT {
                return None;
            }
            let span = &mut used[register..register + registers];
            if span.iter().any(|&b| b) {
                return None;
            }
            span.fill(true);
            let id = table.read(&info, ty, name, register, defaults != 0, false, 0)?;
            if table.constants[id].registers != registers {
                return None;
            }
            table.roots.push(id);
            let end = 4 * (register + registers);
            if table.defaults.len() < end {
                table.defaults.resize(end, 0.);
            }
            if defaults != 0 {
                for (j, dst) in table.defaults[4 * register..end].iter_mut().enumerate() {
                    *dst = f32::from_bits(info.dword(defaults + 4 * j)? as u32);
                }
            }
        }
        Some(table)
    }

    fn read(
        &mut self,
        info: &Info,
        offset: usize,
        name: CString,
        register: usize,
        has_default: bool,
        element: bool,
        depth: usize,
    ) -> Option<usize> {
        if depth >= 16 || register >= REG_LIMIT || self.constants.len() >= NODE_LIMIT {
            return None;
        }
        let class = info.word(offset)? as u32;
        let kind = info.word(offset + 2)? as u32;
        let rows = info.word(offset + 4)?;
        let cols = info.word(offset + 6)?;
        let count = if element { 1 } else { info.word(offset + 8)? };
        let fields = info.word(offset + 10)?;
        let children = info.dword(offset + 12)?;
        if count == 0 || count > REG_LIMIT {
            return None;
        }
        let mut c = Constant {
            name,
            register,
            registers: 0,
            class,
            kind,
            rows,
            cols,
            count,
            members: Vec::new(),
            elements: Vec::new(),
            has_default,
            lanes: Vec::new(),
        };
        if count > 1 {
            for _ in 0..count {
                let child = self.read(
                    info,
                    offset,
                    c.name.clone(),
                    register + c.registers,
                    has_default,
                    true,
                    depth + 1,
                )?;
                c.elements.push(child);
                c.registers += self.constants[child].registers;
                c.lanes.extend_from_slice(&self.constants[child].lanes);
            }
        } else if class == 5 {
            if fields == 0 || fields > REG_LIMIT {
                return None;
            }
            for i in 0..fields {
                let name = info.name(children + i * 8)?;
                let ty = info.dword(children + i * 8 + 4)?;
                let child = self.read(
                    info,
                    ty,
                    name,
                    register + c.registers,
                    has_default,
                    false,
                    depth + 1,
                )?;
                c.members.push(child);
                c.registers += self.constants[child].registers;
                c.lanes.extend_from_slice(&self.constants[child].lanes);
            }
        } else {
            if !(1..=3).contains(&kind)
                || !(1..=4).contains(&rows)
                || !(1..=4).contains(&cols)
                || class > 3
                || class == 0 && (rows != 1 || cols != 1)
                || class == 1 && rows != 1
            {
                return None;
            }
            c.registers = if class == 3 { cols } else { rows };
            for row in 0..rows {
                for col in 0..cols {
                    let slot = if class == 3 {
                        4 * col + row
                    } else {
                        4 * row + col
                    };
                    c.lanes.push((4 * register + slot, kind));
                }
            }
        }
        if register + c.registers > REG_LIMIT || self.constants.len() >= NODE_LIMIT {
            return None;
        }
        self.constants.push(c);
        Some(self.constants.len() - 1)
    }

    pub fn lookup(&self, parent: Option<usize>, name: &[u8]) -> Option<usize> {
        let mut group = if let Some(i) = parent {
            &self.constants.get(i)?.members
        } else {
            &self.roots
        };
        let mut id = None;
        for part in name.split(|&c| c == b'.') {
            let bound = part.iter().position(|&c| c == b'[').unwrap_or(part.len());
            let mut i = group
                .iter()
                .copied()
                .find(|&n| self.constants[n].name.as_bytes() == &part[..bound])?;
            if bound < part.len() {
                let index = std::str::from_utf8(part[bound + 1..].strip_suffix(b"]")?)
                    .ok()?
                    .parse::<usize>()
                    .ok()?;
                i = *self.constants[i].elements.get(index)?;
            }
            id = Some(i);
            group = &self.constants[i].members;
        }
        id
    }
}
