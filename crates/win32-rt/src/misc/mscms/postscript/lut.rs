//! ICC.1:1998-09 §§6.5.6–7, Annex A. Legacy mft1/mft2 processing runs
//! matrix, input tables, CLUT, output tables in that order. The Level 2
//! Table/RenderTable operators interpolate byte lattice entries, even for
//! profiles that store 16-bit entries. Preserve the original knot positions
//! and all one-dimensional curve samples, quantizing only those lattice bytes.

use super::*;

const IDENTITY: Matrix = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
const XYZ_SCALE: f64 = 65535.0 / 32768.0;

struct Lut<'a> {
    matrix: Matrix,
    inputs: Vec<ToneCurve>,
    outputs: Vec<ToneCurve>,
    // A v4 matrix consumes or produces the M curves, depending on
    // direction. The three offsets follow the nine matrix coefficients.
    middle: Vec<ToneCurve>,
    bias: [f64; 3],
    grid: Vec<usize>,
    legacy_lab: bool,
    stride: usize,
    lattice: &'a [u8],
}

fn tables(data: &[u8], entries: usize, stride: usize) -> Result<Vec<ToneCurve>, u32> {
    let mut curves = Vec::new();
    for channel in data.chunks_exact(entries * stride) {
        let samples: Vec<u16> = channel
            .chunks_exact(stride)
            .map(|bytes| {
                if stride == 1 {
                    u16::from(bytes[0]) * 257
                } else {
                    u16::from_be_bytes([bytes[0], bytes[1]])
                }
            })
            .collect();
        if samples.windows(2).any(|p| p[0] > p[1]) {
            // The PostScript CIE procedures must be monotonic.
            return Err(ERROR_NOT_SUPPORTED);
        }
        let identity = samples
            .iter()
            .enumerate()
            .all(|(i, &v)| usize::from(v) * (entries - 1) == i * 65535);
        curves.push(if identity {
            ToneCurve::Identity
        } else {
            ToneCurve::Lut(
                samples
                    .into_iter()
                    .map(|v| f64::from(v) / 65535.0)
                    .collect(),
            )
        });
    }
    Ok(curves)
}

// ICC.1:2022 §§10.12–13. Offsets are relative to the tag. Curves
// can share an offset, but no element may run into the next one.
fn curves(mut block: &[u8], count: usize) -> Result<Vec<ToneCurve>, u32> {
    let mut result = Vec::with_capacity(count);
    for i in 0..count {
        let (curve, bytes) = IccTags::curve_element(block).ok_or(ERROR_INVALID_PROFILE)?;
        result.push(curve);
        if i + 1 != count {
            let next = (bytes + 3) & !3;
            if block
                .get(bytes..next)
                .is_none_or(|pad| pad.iter().any(|&b| b != 0))
            {
                return Err(ERROR_INVALID_PROFILE);
            }
            block = &block[next..];
        }
    }
    Ok(result)
}

impl<'a> Lut<'a> {
    fn parse(
        data: &'a [u8],
        input: usize,
        output: usize,
        dictionary: bool,
        pcs: u32,
    ) -> Result<Self, u32> {
        let (stride, header, in_count, out_count) = match data.get(..4) {
            Some(b"mAB " | b"mBA ") => return Self::modern(data, input, output, dictionary, pcs),
            Some(b"mft1") => (1usize, 48usize, 256, 256),
            Some(b"mft2") => (
                2,
                52,
                read_be_u16(data, 48).ok_or(ERROR_INVALID_PROFILE)? as usize,
                read_be_u16(data, 50).ok_or(ERROR_INVALID_PROFILE)? as usize,
            ),
            _ => return Err(ERROR_NOT_SUPPORTED),
        };
        if data.len() < header
            || data[4..8] != [0; 4]
            || data[11] != 0
            || data[8] as usize != input
            || data[9] as usize != output
            || !(2..=4096).contains(&in_count)
            || !(2..=4096).contains(&out_count)
        {
            return Err(ERROR_INVALID_PROFILE);
        }
        let grid = data[10] as usize;
        if grid < 2 {
            return Err(ERROR_INVALID_PROFILE);
        }
        let mut matrix = [[0.0; 3]; 3];
        for (i, v) in matrix.iter_mut().flatten().enumerate() {
            *v = f64::from(read_be_i32(data, 12 + i * 4).ok_or(ERROR_INVALID_PROFILE)?) / 65536.0;
        }
        if (stride == 1 && pcs == SPACE_XYZ)
            || (!(dictionary && pcs == SPACE_XYZ) && matrix != IDENTITY)
        {
            return Err(ERROR_INVALID_PROFILE);
        }
        let bytes = grid
            .checked_pow(input as u32)
            .and_then(|n| n.checked_mul(output * stride))
            .ok_or(ERROR_INVALID_PROFILE)?;
        let lattice_start = header + input * in_count * stride;
        let lattice_end = lattice_start
            .checked_add(bytes)
            .ok_or(ERROR_INVALID_PROFILE)?;
        let table_end = lattice_end
            .checked_add(output * out_count * stride)
            .ok_or(ERROR_INVALID_PROFILE)?;
        if table_end > data.len() {
            return Err(ERROR_INVALID_PROFILE);
        }
        // Each PostScript table row is one string (at most 65535 bytes).
        if bytes / stride > 16 * 1024 * 1024 || grid * grid * output > 65535 {
            return Err(ERROR_NOT_SUPPORTED);
        }
        Ok(Self {
            matrix,
            middle: Vec::new(),
            bias: [0.; 3],
            grid: vec![grid; input],
            legacy_lab: stride == 2,
            stride,
            inputs: tables(&data[header..lattice_start], in_count, stride)?,
            outputs: tables(&data[lattice_end..table_end], out_count, stride)?,
            lattice: &data[lattice_start..lattice_end],
        })
    }

    fn modern(
        data: &'a [u8],
        input: usize,
        output: usize,
        dictionary: bool,
        pcs: u32,
    ) -> Result<Self, u32> {
        if data.len() < 32
            || (data[..4] == *b"mBA ") != dictionary
            || data[4..8] != [0; 4]
            || data[8..12] != [input as u8, output as u8, 0, 0]
        {
            return Err(ERROR_INVALID_PROFILE);
        }
        let mut offsets = [0usize; 5];
        for (i, offset) in offsets.iter_mut().enumerate() {
            *offset = read_be_u32(data, 12 + 4 * i).ok_or(ERROR_INVALID_PROFILE)? as usize;
            if *offset != 0 && (*offset < 32 || *offset % 4 != 0 || *offset >= data.len()) {
                return Err(ERROR_INVALID_PROFILE);
            }
        }
        let [b, mat, m, clut, a] = offsets;
        if b == 0
            || (mat == 0) != (m == 0)
            || (a == 0) != (clut == 0)
            || (input != output && clut == 0)
            || (clut != 0 && [a, b, m, mat].contains(&clut))
            || (mat != 0 && [a, b, m].contains(&mat))
        {
            return Err(ERROR_INVALID_PROFILE);
        }
        let block = |start| {
            let end = offsets
                .into_iter()
                .filter(|&o| o > start)
                .min()
                .unwrap_or(data.len());
            &data[start..end]
        };
        let mut matrix = IDENTITY;
        let mut bias = [0.; 3];
        let middle = if mat == 0 {
            Vec::new()
        } else {
            let matrix_data = block(mat);
            for (i, v) in matrix
                .iter_mut()
                .flatten()
                .chain(bias.iter_mut())
                .enumerate()
            {
                *v = f64::from(read_be_i32(matrix_data, i * 4).ok_or(ERROR_INVALID_PROFILE)?)
                    / 65536.;
            }
            let curves = curves(block(m), 3)?;
            if pcs == SPACE_LAB {
                // A Lab conversion already uses both PostScript matrix
                // stages. Do not silently drop a further ICC stage.
                return Err(ERROR_NOT_SUPPORTED);
            }
            curves
        };
        let b_curves = curves(block(b), 3)?;
        let mut grid = Vec::new();
        let mut stride = 1;
        let mut lattice: &'a [u8] = &[];
        let a_curves = if clut == 0 {
            Vec::new()
        } else {
            let table = block(clut);
            if table.len() < 20
                || table[..input].iter().any(|&g| g < 2)
                || table[input..16].iter().any(|&g| g != 0)
                || !matches!(table[16], 1 | 2)
                || table[17..20] != [0; 3]
            {
                return Err(ERROR_INVALID_PROFILE);
            }
            stride = usize::from(table[16]);
            grid.extend(table[..input].iter().map(|&g| usize::from(g)));
            let count = grid
                .iter()
                .try_fold(output, |n, &g| n.checked_mul(g))
                .ok_or(ERROR_INVALID_PROFILE)?;
            let end = count
                .checked_mul(stride)
                .and_then(|n| n.checked_add(20))
                .ok_or(ERROR_INVALID_PROFILE)?;
            lattice = table.get(20..end).ok_or(ERROR_INVALID_PROFILE)?;
            if count > 16 * 1024 * 1024 || grid[input - 2] * grid[input - 1] * output > 65535 {
                return Err(ERROR_NOT_SUPPORTED);
            }
            curves(block(a), if dictionary { output } else { input })?
        };
        let (inputs, outputs) = if dictionary {
            (b_curves, a_curves)
        } else {
            (a_curves, b_curves)
        };
        Ok(Self {
            matrix,
            inputs,
            outputs,
            middle,
            bias,
            grid,
            legacy_lab: false,
            stride,
            lattice,
        })
    }

    fn table(&self) -> String {
        let dim = self.grid.len();
        let row_bytes = self.grid[dim - 2] * self.grid[dim - 1] * self.outputs.len() * self.stride;
        let outer = dim == 4;
        let mut result = self
            .grid
            .iter()
            .map(|n| format!("{n} "))
            .collect::<String>()
            .into_bytes();
        result.push(b'[');
        for group in self
            .lattice
            .chunks_exact(row_bytes * if outer { self.grid[1] } else { 1 })
        {
            if outer {
                result.push(b'[');
            }
            for row in group.chunks_exact(row_bytes) {
                result.extend_from_slice(b"<~");
                if self.stride == 1 {
                    ascii85(row, &mut result);
                } else {
                    let quantized: Vec<u8> = row
                        .chunks_exact(2)
                        .map(|pair| {
                            let v = u16::from_be_bytes([pair[0], pair[1]]);
                            ((u32::from(v) + 128) / 257) as u8
                        })
                        .collect();
                    ascii85(&quantized, &mut result);
                }
                result.extend_from_slice(b"~>");
            }
            if outer {
                result.push(b']');
            }
        }
        result.push(b']');
        String::from_utf8(result).expect("ASCII85 is ASCII")
    }

    fn lab_scale(&self) -> (String, String) {
        // mft2 retains the v2 Lab encoding even in a v4 profile.
        let scale = if self.legacy_lab {
            65535.0 / 65280.0
        } else {
            1.0
        };
        (number(100.0 * scale), number(255.0 * scale))
    }

    fn color_space(&self, pcs: u32, white: [f64; 3], force_def: bool) -> String {
        let mut result = if self.grid.is_empty() {
            let header = if force_def {
                format!("DEF << /Table {IDENTITY_TABLE}")
            } else {
                "ABC <<".to_owned()
            };
            format!(
                "[/CIEBased{header} /WhitePoint {} /DecodeABC [",
                array(white)
            )
        } else {
            let components = if self.inputs.len() == 4 {
                "DEFG"
            } else {
                "DEF"
            };
            let decode = procedures(&self.inputs);
            format!(
                "[/CIEBased{components} << /WhitePoint {} /Decode{components} [{decode}] /Table [{}] /DecodeABC [",
                array(white), self.table(),
            )
        };
        if pcs == SPACE_LAB {
            let (lmax, chroma) = self.lab_scale();
            // fY, fX-fY, fY-fZ. MatrixABC reconstructs fX,fY,fZ.
            for (curve, convert) in self.outputs.iter().zip([
                format!("{lmax} mul 16 add 116 div"),
                format!("{chroma} mul 128 sub 500 div"),
                format!("{chroma} mul 128 sub 200 div"),
            ]) {
                write!(
                    &mut result,
                    "{{ {} {convert} }} bind ",
                    transfer_body(curve, false)
                )
                .unwrap();
            }
            result.push_str(
                "] /MatrixABC [1 1 1 1 0 0 0 0 -1] /RangeLMN [-1 2 -1 2 -1 2] /DecodeLMN [",
            );
            for component in white {
                write!(&mut result,
                    "{{ dup 6 29 div gt {{ dup dup mul mul }} {{ 4 29 div sub 108 mul 841 div }} ifelse {} mul }} bind ",
                    number(component)
                ).unwrap();
            }
            result.push(']');
        } else {
            let scale = std::array::from_fn::<_, 3, _>(|i| XYZ_SCALE * white[i] / D50_WHITE[i]);
            // Device -> [A, CLUT] -> [M, matrix, bias] -> B -> XYZ.
            // RangeLMN must not clip an intermediate before its bias
            // has been added. transfer_body clamps the biased result.
            if !self.middle.is_empty() {
                write!(
                    &mut result,
                    "{}] /MatrixABC {} /RangeLMN {} /DecodeLMN [",
                    procedures(&self.middle),
                    ps_matrix(self.matrix),
                    ranges(self.matrix)
                )
                .unwrap();
            }
            for ((curve, factor), bias) in self.outputs.iter().zip(scale).zip(self.bias) {
                let offset = if bias != 0. {
                    format!("{} add ", number(bias))
                } else {
                    String::new()
                };
                write!(
                    &mut result,
                    "{{ {offset}{} {} mul }} bind ",
                    transfer_body(curve, false),
                    number(factor)
                )
                .unwrap();
            }
            result.push(']');
            if self.middle.is_empty() {
                write!(
                    &mut result,
                    " /RangeLMN {}",
                    array(scale.into_iter().flat_map(|x| [0., x]))
                )
                .unwrap();
            }
        }
        result.push_str(" >>]");
        result
    }

    fn dictionary(&self, pcs: u32, intent: usize, white: [f64; 3]) -> String {
        let limits = array(white.into_iter().flat_map(|w| [0.0, w.max(1.0)]));
        let mut result = format!(
            "<< /ColorRenderingType 1 /RenderingIntent {} /WhitePoint {} /RangePQR {limits} /TransformPQR {} ",
            INTENTS[intent], array(white), transform_pqr(intent),
        );
        if pcs == SPACE_LAB {
            let (lmax, chroma) = self.lab_scale();
            result.push_str("/EncodeLMN [");
            for component in white {
                write!(&mut result,
                    "{{ {} div dup 216 24389 div gt {{ 1 3 div exp }} {{ 841 mul 108 div 4 29 div add }} ifelse }} bind ",
                    number(component)
                ).unwrap();
            }
            result.push_str("] /MatrixABC [0 1 0 1 -1 1 0 0 -1] /EncodeABC [");
            for (curve, convert) in self.inputs.iter().zip([
                format!("116 mul 16 sub {lmax} div"),
                format!("500 mul 128 add {chroma} div"),
                format!("200 mul 128 add {chroma} div"),
            ]) {
                write!(
                    &mut result,
                    "{{ {convert} {} }} bind ",
                    transfer_body(curve, false)
                )
                .unwrap();
            }
            result.push(']');
        } else if !self.middle.is_empty() {
            // XYZ -> B -> matrix, bias -> M -> [CLUT, A] -> device.
            result.push_str("/EncodeLMN [");
            for (i, curve) in self.inputs.iter().enumerate() {
                let factor = D50_WHITE[i] / (white[i] * XYZ_SCALE);
                write!(
                    &mut result,
                    "{{ {} mul {} }} bind ",
                    number(factor),
                    transfer_body(curve, false)
                )
                .unwrap();
            }
            write!(
                &mut result,
                "] /MatrixABC {} /EncodeABC [",
                ps_matrix(self.matrix)
            )
            .unwrap();
            for (curve, bias) in self.middle.iter().zip(self.bias) {
                write!(
                    &mut result,
                    "{{ {} add {} }} bind ",
                    number(bias),
                    transfer_body(curve, false)
                )
                .unwrap();
            }
            result.push(']');
        } else {
            let mut matrix = self.matrix;
            for row in &mut matrix {
                for i in 0..3 {
                    row[i] *= D50_WHITE[i] / (white[i] * XYZ_SCALE);
                }
            }
            write!(
                &mut result,
                "/RangeLMN {limits} /MatrixABC {} /EncodeABC [{}]",
                ps_matrix(matrix),
                procedures(&self.inputs)
            )
            .unwrap();
        }
        if !self.grid.is_empty() {
            write!(
                &mut result,
                " /RenderTable [{} {} {}]",
                self.table(),
                self.outputs.len(),
                procedures(&self.outputs)
            )
            .unwrap();
        }
        result.push_str(" >>");
        result
    }
}

fn procedures(curves: &[ToneCurve]) -> String {
    curves
        .iter()
        .map(|curve| transfer(curve, false))
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn generate(
    tags: &IccTags<'_>,
    data: &[u8],
    intent: usize,
    request: Operand,
) -> Result<Resource, u32> {
    let pcs = tags.header.ph_connection_space;
    let channels = match tags.header.ph_data_color_space {
        SPACE_RGB | SPACE_LAB => 3,
        SPACE_CMYK => 4,
        _ => return Err(ERROR_NOT_SUPPORTED),
    };
    if !matches!(pcs, SPACE_XYZ | SPACE_LAB) {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let white = white(tags, intent)?;
    let dictionary = matches!(request, Operand::Dictionary);
    let (input, output) = if dictionary {
        (3, channels)
    } else {
        (channels, 3)
    };
    if dictionary && tags.header.ph_data_color_space == SPACE_LAB {
        // RenderTable output describes a device space (RGB or CMYK).
        return Err(ERROR_NOT_SUPPORTED);
    }
    let lut = Lut::parse(data, input, output, dictionary, pcs)?;
    let result = match request {
        Operand::Dictionary => lut.dictionary(pcs, intent, white),
        Operand::Space(CSA_DEF | CSA_DEFG) => lut.color_space(pcs, white, true),
        Operand::Space(CSA_LAB | CSA_ABC) if lut.grid.is_empty() => {
            lut.color_space(pcs, white, false)
        }
        Operand::Space(CSA_ABC | CSA_RGB) if lut.grid.is_empty() || tags.rgb().is_some() => {
            let fallback = if lut.grid.is_empty() {
                Resource::text(lut.color_space(pcs, white, false))
            } else {
                space_array(tags, intent, CSA_ABC)?
            };
            if matches!(request, Operand::Space(CSA_ABC)) {
                return Ok(fallback);
            }
            format!(
                "/CIEBasedDEF /ColorSpaceFamily resourcestatus {{ pop pop {} }} {{ {} }} ifelse",
                lut.color_space(pcs, white, true),
                std::str::from_utf8(&fallback.bytes).map_err(|_| ERROR_INVALID_PROFILE)?,
            )
        }
        _ => return Err(ERROR_NOT_SUPPORTED),
    };
    Ok(Resource::text(result))
}
