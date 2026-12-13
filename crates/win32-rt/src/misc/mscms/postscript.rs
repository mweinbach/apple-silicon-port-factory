//! PostScript operands for ICM profiles. Wine 12's mscms.spec declares
//! these interfaces but supplies no implementation. The ICC.1:1998-09
//! profile format (§§6.4.32–37, Annex D) defines the embedded data tags.
//! Generated operands use the PostScript Language Reference, 3rd edition,
//! §§4.8.3, 7.1. No profile-supplied PostScript is interpreted by the host.

mod lut;

use super::matrix::IccTags;
use super::*;
use crate::misc::gdi32::guest_buffer;
use std::fmt::Write as _;

// A 2x2x2 identity lattice is exact under trilinear interpolation.
const IDENTITY_TABLE: &str = "[2 2 2 [<0000000000ff00ff0000ffff> <ff0000ff00ffffff00ffffff>]]";
const CSA_A: u32 = 1;
const CSA_ABC: u32 = 2;
const CSA_DEF: u32 = 3;
const CSA_DEFG: u32 = 4;
const CSA_GRAY: u32 = 5;
const CSA_RGB: u32 = 6;
const CSA_CMYK: u32 = 7;
const CSA_LAB: u32 = 8;

const INTENTS: [&str; 4] = [
    "/Perceptual",
    "/RelativeColorimetric",
    "/Saturation",
    "/AbsoluteColorimetric",
];
const INTENT_ABSOLUTE: usize = 3;
const PS_INTENT: u32 = u32::from_be_bytes(*b"ps2i");
const PS_CSA: u32 = u32::from_be_bytes(*b"ps2s");
const PS_CRD0: u32 = u32::from_be_bytes(*b"psd0");

#[derive(Clone, Copy, Debug)]
pub(super) enum Operand {
    Intent,
    Dictionary,
    Space(u32),
}

impl Operand {
    fn api(self) -> &'static str {
        match self {
            Self::Intent => "GetPS2ColorRenderingIntent",
            Self::Dictionary => "GetPS2ColorRenderingDictionary",
            Self::Space(_) => "GetPS2ColorSpaceArray",
        }
    }

    fn valid(self, space: u32) -> bool {
        match self {
            Self::Space(CSA_A | CSA_GRAY) => space == SPACE_GRAY,
            Self::Space(CSA_ABC | CSA_DEF) => matches!(space, SPACE_RGB | SPACE_LAB),
            Self::Space(CSA_RGB) => space == SPACE_RGB,
            Self::Space(CSA_LAB) => space == SPACE_LAB,
            Self::Space(CSA_DEFG | CSA_CMYK) => space == SPACE_CMYK,
            Self::Space(_) => false,
            _ => true,
        }
    }
}

struct Resource {
    bytes: Vec<u8>,
    binary: bool,
}

impl Resource {
    fn text(text: impl Into<Vec<u8>>) -> Self {
        Self {
            bytes: text.into(),
            binary: false,
        }
    }

    fn stored(tag: &[u8], allow_binary: bool) -> Result<Self, u32> {
        if tag.get(4..8) != Some(&[0; 4]) {
            return Err(ERROR_INVALID_PROFILE);
        }
        let (binary, data) = match &tag[..4] {
            b"data" => match read_be_u32(tag, 8) {
                Some(flag @ (0 | 1)) => (flag == 1, &tag[12..]),
                _ => return Err(ERROR_INVALID_PROFILE),
            },
            // Older ICC PostScript data also use textType and uInt8ArrayType.
            b"text" => (false, &tag[8..]),
            b"ui08" => (true, &tag[8..]),
            _ => return Err(ERROR_INVALID_PROFILE),
        };
        if !binary {
            let text = data.strip_suffix(&[0]).ok_or(ERROR_INVALID_PROFILE)?;
            if text.is_empty() || !text.is_ascii() || text.contains(&0) {
                return Err(ERROR_INVALID_PROFILE);
            }
            // The ICC terminator does not belong to the PostScript stream.
            return Ok(Self::text(text));
        }
        if data.is_empty() {
            return Err(ERROR_INVALID_PROFILE);
        }
        if allow_binary {
            return Ok(Self {
                bytes: data.to_vec(),
                binary: true,
            });
        }
        // A decoded string by itself would leave a string on the operand
        // stack rather than the color space or dictionary. Use the standard
        // Level 2 channel filter so the payload need not fit a PS string.
        let mut out = b"currentfile /ASCII85Decode filter cvx exec\n".to_vec();
        ascii85(data, &mut out);
        out.extend_from_slice(b"~>\n");
        Ok(Self::text(out))
    }
}

fn ascii85(data: &[u8], out: &mut Vec<u8>) {
    for chunk in data.chunks(4) {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        let mut n = u32::from_be_bytes(word);
        if chunk.len() == 4 && n == 0 {
            out.push(b'z');
            continue;
        }
        let mut digits = [0; 5];
        for digit in digits.iter_mut().rev() {
            *digit = b'!' + (n % 85) as u8;
            n /= 85;
        }
        out.extend_from_slice(&digits[..chunk.len() + 1]);
    }
}

fn number(v: f64) -> String {
    // A legal decimal real in LanguageLevel 2, independent of locale.
    let n = format!("{v:.12}");
    n.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn array(values: impl IntoIterator<Item = f64>) -> String {
    let values = values.into_iter().map(number).collect::<Vec<_>>();
    format!("[{}]", values.join(" "))
}

type Matrix = [[f64; 3]; 3];

fn ps_matrix(matrix: Matrix) -> String {
    // PostScript matrices place the three contributions of the first
    // input component first. Our ICC matrices keep those in column zero.
    array((0..3).flat_map(|component| matrix.map(|row| row[component])))
}

fn ranges(matrix: Matrix) -> String {
    array(matrix.into_iter().flat_map(|row| {
        let minimum = row.map(|x| x.min(0.0)).into_iter().sum::<f64>();
        let maximum = row.map(|x| x.max(0.0)).into_iter().sum::<f64>();
        [minimum, maximum.max(1.0)]
    }))
}

const NONNEGATIVE: &str = "dup 0 lt { pop 0 } if";
const CLAMP: &str = "dup 0 lt { pop 0 } if dup 1 gt { pop 1 } if";

fn sampled_curve(samples: &[f64], inverse: bool) -> String {
    // Use the original 16-bit samples, not a fitted gamma. Arrays hold
    // packed strings with one overlapping knot per span so two adjacent
    // samples always fit even at the 65535-byte PS string limit.
    const SPAN: usize = 16384;
    let n = samples.len() - 1;
    let mut table = String::from("[");
    for start in (0..n).step_by(SPAN) {
        table.push('<');
        for &v in &samples[start..=n.min(start + SPAN)] {
            write!(&mut table, "{:04x}", (v * 65535.0).round() as u16).unwrap();
        }
        table.push('>');
    }
    table.push(']');
    // (table i -- fourbytes), then (fourbytes -- lower upper).
    let pair = "dup 16384 idiv 3 -1 roll exch get exch 16384 mod 2 mul 4 getinterval";
    let unpack = "dup 0 get 256 mul 1 index 1 get add exch dup 2 get 256 mul exch 3 get add";
    if !inverse {
        // i=floor(x*N), t=x*N-i. Keep the last interval for x exactly 1.
        return format!(
            "{n} mul dup floor cvi dup {n} ge {{ pop {} }} if \
             dup 3 1 roll sub exch {table} exch {pair} {unpack} 1 index sub 3 -1 roll mul add 65535 div",
            n - 1,
        );
    }
    // Search for the first knot at or above y. Equal-valued runs use
    // their first knot, consistent with ToneCurve::eval_inv. Each loop
    // leaves (y table lo hi) on the stack. At exit lower < y <= upper.
    let first = (samples[0] * 65535.0).round() as u16;
    let last = (samples[n] * 65535.0).round() as u16;
    let turns = n.next_power_of_two().trailing_zeros();
    format!(
        "65535 mul dup {first} le {{ pop 0 }} {{ dup {last} gt {{ pop 1 }} {{ \
         {table} 0 {n} {turns} {{ 2 copy add 2 idiv 3 index 1 index {pair} \
         dup 0 get 256 mul exch 1 get add 5 index lt \
         {{ 3 -1 roll pop exch }} {{ exch pop }} ifelse }} repeat \
         pop dup 4 1 roll {pair} {unpack} 1 index sub 3 1 roll sub exch div add {n} div \
         }} ifelse }} ifelse"
    )
}

fn transfer_body(curve: &ToneCurve, inverse: bool) -> String {
    let power = |g: f64| number(if inverse { 1.0 / g } else { g });
    let body = match *curve {
        ToneCurve::Identity => String::new(),
        ToneCurve::Gamma(g) => format!("{} exp", power(g)),
        ToneCurve::Lut(ref values) => sampled_curve(values, inverse),
        ToneCurve::Parametric {
            func_type: 0, g, ..
        } => format!("{} exp", power(g)),
        ToneCurve::Parametric {
            func_type,
            g,
            a,
            b,
            c,
            d,
            e,
            f,
        } => {
            // ICC parametricCurveType 1–4: low linear segment and a
            // shifted power function above its breakpoint.
            let offset = if func_type == 2 { c } else { e };
            let split = if func_type <= 2 { -b / a } else { d };
            let slope = if func_type <= 2 { 0.0 } else { c };
            let (low, high, breakpoint) = if inverse {
                let low = if slope == 0.0 {
                    String::from("pop 0")
                } else {
                    format!("{} sub {} div", number(f), number(slope))
                };
                let high = format!(
                    "{} sub {NONNEGATIVE} {} exp {} sub {} div",
                    number(offset),
                    power(g),
                    number(b),
                    number(a)
                );
                (low, high, curve.eval(split))
            } else {
                let low = format!("{} mul {} add", number(slope), number(f));
                let high = format!(
                    "{} mul {} add {NONNEGATIVE} {} exp {} add",
                    number(a),
                    number(b),
                    power(g),
                    number(offset)
                );
                (low, high, split)
            };
            // At a flat segment's upper endpoint, select the first
            // preimage (zero), as in the ICC inverse-curve search.
            let test = if inverse && slope == 0.0 { "le" } else { "lt" };
            format!(
                "dup {} {test} {{ {low} }} {{ {high} }} ifelse {CLAMP}",
                number(breakpoint)
            )
        }
    };
    format!("{CLAMP} {body}")
}

fn transfer(curve: &ToneCurve, inverse: bool) -> String {
    format!("{{ {} }} bind", transfer_body(curve, inverse))
}

fn channels(model: &ParsedColorModel, inverse: bool) -> Result<String, u32> {
    let mut out = String::from("[");
    for curve in [&model.trc_r, &model.trc_g, &model.trc_b] {
        out.push_str(&transfer(
            curve.as_ref().ok_or(ERROR_INVALID_PROFILE)?,
            inverse,
        ));
        out.push(' ');
    }
    out.push(']');
    Ok(out)
}

fn white(tags: &IccTags<'_>, intent: usize) -> Result<[f64; 3], u32> {
    // Matrix/TRC colorants are PCS-relative. Only absolute colorimetry
    // reintroduces the media white instead of the PCS illuminant.
    if intent != INTENT_ABSOLUTE {
        return Ok(D50_WHITE);
    }
    let [x, y, z] = tags.xyz(TAG_WTPT).ok_or(ERROR_INVALID_PROFILE)?;
    if x <= 0.0 || y <= 0.0 || z <= 0.0 {
        return Err(ERROR_INVALID_PROFILE);
    }
    Ok([x / y, 1.0, z / y])
}

fn scaled_matrix(model: &ParsedColorModel, white: [f64; 3]) -> Matrix {
    let mut matrix = model.to_xyz;
    for i in 0..3 {
        for coefficient in &mut matrix[i] {
            *coefficient *= white[i] / D50_WHITE[i];
        }
    }
    matrix
}

fn transform_pqr(intent: usize) -> String {
    // The input stack is (Ws Bs Wd Bd component). Relative rendering
    // maps diffuse white to diffuse white. Absolute leaves XYZ unchanged.
    let mut out = String::from("[");
    for index in 3..6 {
        out.push_str("{ ");
        if intent != INTENT_ABSOLUTE {
            write!(&mut out, "2 index {index} get mul 4 index {index} get div ").unwrap();
        }
        out.push_str("5 1 roll pop pop pop pop } bind ");
    }
    out.push(']');
    out
}

fn dictionary(tags: &IccTags<'_>, intent: usize) -> Result<Resource, u32> {
    if tags.header.ph_data_color_space != SPACE_RGB || tags.header.ph_connection_space != SPACE_XYZ
    {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let model = tags.rgb().ok_or(ERROR_INVALID_PROFILE)?;
    let white = white(tags, intent)?;
    let xyz_to_rgb = invert_3x3(scaled_matrix(&model, white)).ok_or(ERROR_INVALID_PROFILE)?;
    let colorant_range = array(white.into_iter().flat_map(|v| [0.0, v.max(1.0)]));
    Ok(Resource::text(format!(
        "<< /ColorRenderingType 1 /RenderingIntent {} /WhitePoint {} \
         /RangePQR {colorant_range} /TransformPQR {} /RangeLMN {colorant_range} \
         /MatrixABC {} /EncodeABC {} >>",
        INTENTS[intent],
        array(white),
        transform_pqr(intent),
        ps_matrix(xyz_to_rgb),
        channels(&model, true)?
    )))
}

fn space_array(tags: &IccTags<'_>, intent: usize, kind: u32) -> Result<Resource, u32> {
    if tags.header.ph_connection_space != SPACE_XYZ {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let white = white(tags, intent)?;
    if matches!(kind, CSA_A | CSA_GRAY) {
        let curve = tags.curve(TAG_KTRC).ok_or(ERROR_INVALID_PROFILE)?;
        return Ok(Resource::text(format!(
            "[/CIEBasedA << /WhitePoint {} /MatrixA {} /DecodeA {} >>]",
            array(white),
            array(white),
            transfer(&curve, false)
        )));
    }
    if tags.header.ph_data_color_space != SPACE_RGB {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let model = tags.rgb().ok_or(ERROR_INVALID_PROFILE)?;
    let fields = format!(
        "/WhitePoint {} /DecodeABC {} /MatrixABC {} /RangeLMN {}",
        array(white),
        channels(&model, false)?,
        ps_matrix(scaled_matrix(&model, white)),
        ranges(scaled_matrix(&model, white)),
    );
    let abc = || format!("[/CIEBasedABC << {fields} >>]");
    // The original matrix and tone curves are applied in the ABC stage.
    let def = || format!("[/CIEBasedDEF << /Table {IDENTITY_TABLE} {fields} >>]");
    let result = match kind {
        CSA_ABC => abc(),
        CSA_DEF => def(),
        CSA_RGB => format!(
            "/CIEBasedDEF /ColorSpaceFamily resourcestatus {{ pop pop {} }} {{ {} }} ifelse",
            def(),
            abc()
        ),
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    Ok(Resource::text(result))
}

fn build(
    tags: &IccTags<'_>,
    intent: usize,
    request: Operand,
    allow_binary: bool,
) -> Result<Resource, u32> {
    if !request.valid(tags.header.ph_data_color_space) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let tag = match request {
        Operand::Intent if tags.header.ph_rendering_intent as usize == intent => {
            tags.tag(PS_INTENT)
        }
        Operand::Intent => None,
        Operand::Space(_) => tags.tag(PS_CSA),
        Operand::Dictionary => tags.tag(PS_CRD0 + intent as u32),
    };
    if let Some(tag) = tag {
        // Bound transport encoding before allocating an expanded copy.
        if tag.len() > 64 * 1024 * 1024 {
            return Err(ERROR_NOT_SUPPORTED);
        }
        let stored = Resource::stored(tag, allow_binary)?;
        // A single ps2s tag can hold a different member of the requested
        // RGB family. Generate the requested representation in that case.
        let mismatch = match request {
            Operand::Space(CSA_ABC | CSA_LAB) => stored.bytes.starts_with(b"[/CIEBasedDEF "),
            Operand::Space(CSA_DEF) => stored.bytes.starts_with(b"[/CIEBasedABC "),
            _ => false,
        };
        if !mismatch {
            return Ok(stored);
        }
    }
    // ICC matrix profiles have one transform for all intents. Do not
    // override a preferred device LUT with the matrix fallback.
    let lut = match request {
        Operand::Intent => return Ok(Resource::text(INTENTS[intent])),
        Operand::Space(_) => u32::from_be_bytes(*b"A2B0"),
        Operand::Dictionary => u32::from_be_bytes(*b"B2A0"),
    };
    let index = if intent == INTENT_ABSOLUTE { 1 } else { intent };
    if let Some(tag) = tags.tag(lut + index as u32).or_else(|| tags.tag(lut)) {
        return lut::generate(tags, tag, intent, request);
    }
    match request {
        Operand::Dictionary => dictionary(tags, intent),
        Operand::Space(kind) => space_array(tags, intent, kind),
        Operand::Intent => unreachable!(),
    }
}

pub(super) unsafe fn request(
    handle: HANDLE,
    intent: u32,
    request: Operand,
    output: *mut u8,
    size: *mut u32,
    binary: *mut BOOL,
) -> BOOL {
    let has_binary = !matches!(request, Operand::Intent);
    if intent as usize >= INTENTS.len()
        || !guest_buffer(size, 1, true)
        || (!output.is_null() && !guest_buffer(size, 1, false))
        || (has_binary && (!guest_buffer(binary, 1, true) || !guest_buffer(binary, 1, false)))
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(profile) = get_profile(handle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let allow_binary = has_binary && binary.read_unaligned() != FALSE;
    let resource = {
        let profile = profile.lock().unwrap_or_else(|e| e.into_inner());
        let Some(tags) = IccTags::parse(&profile.data) else {
            set_last_error(ERROR_INVALID_PROFILE);
            return FALSE;
        };
        match build(&tags, intent as usize, request, allow_binary) {
            Ok(resource) => resource,
            Err(error) => {
                if error == ERROR_NOT_SUPPORTED {
                    log::warn!(
                        "mscms!{} unsupported ICC transform or resource size, space={:#010x}, PCS={:#010x}, intent={intent}, request={request:?}",
                        request.api(), tags.header.ph_data_color_space, tags.header.ph_connection_space
                    );
                }
                set_last_error(error);
                return FALSE;
            }
        }
    };
    let Ok(required) = u32::try_from(resource.bytes.len()) else {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    };
    if !output.is_null() {
        if size.read_unaligned() < required {
            size.write_unaligned(required);
            set_last_error(ERROR_INSUFFICIENT_BUFFER);
            return FALSE;
        }
        if !guest_buffer(output, required as usize, true) {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        std::ptr::copy_nonoverlapping(resource.bytes.as_ptr(), output, resource.bytes.len());
    }
    size.write_unaligned(required);
    if has_binary {
        binary.write_unaligned(resource.binary as BOOL);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb::last_error;
    use std::ptr::null_mut;

    /// A memory profile owns a copy of the fixture until CloseColorProfile.
    struct Profile(HANDLE);

    impl Profile {
        fn open(data: &[u8]) -> Self {
            let info = PROFILE {
                dw_type: PROFILE_MEMBUFFER,
                p_profile_data: data.as_ptr() as *mut c_void,
                cb_data_size: data.len() as u32,
            };
            let handle = unsafe { OpenColorProfileW(&info, PROFILE_READ, 0, 3) };
            assert!(!handle.is_null());
            Self(handle)
        }
    }

    impl Drop for Profile {
        fn drop(&mut self) {
            unsafe {
                assert_eq!(CloseColorProfile(self.0), TRUE);
            }
        }
    }

    fn fixture(color: u32, tags: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let mut data = builtin_srgb_icc_bytes()[..128].to_vec();
        data[16..20].copy_from_slice(&color.to_be_bytes());
        data.extend_from_slice(&(tags.len() as u32).to_be_bytes());
        data.resize(132 + 12 * tags.len(), 0);
        for (i, (sig, tag)) in tags.iter().enumerate() {
            let start = 132 + i * 12;
            let offset = data.len() as u32;
            data[start..start + 4].copy_from_slice(&sig.to_be_bytes());
            data[start + 4..start + 8].copy_from_slice(&offset.to_be_bytes());
            data[start + 8..start + 12].copy_from_slice(&(tag.len() as u32).to_be_bytes());
            data.extend_from_slice(tag);
            data.resize((data.len() + 3) & !3, 0);
        }
        let size = data.len() as u32;
        data[..4].copy_from_slice(&size.to_be_bytes());
        data
    }

    fn tagged(binary: bool, bytes: &[u8]) -> Vec<u8> {
        let mut data = b"data\0\0\0\0".to_vec();
        data.extend_from_slice(&u32::from(binary).to_be_bytes());
        data.extend_from_slice(bytes);
        data
    }

    fn read(profile: &Profile, intent: u32, what: Operand, allow_binary: bool) -> (Vec<u8>, BOOL) {
        unsafe {
            // Both DWORDs and the byte destination are intentionally odd.
            let mut storage = [0xaau8; 11];
            let size = storage.as_mut_ptr().add(1).cast::<u32>();
            let binary = storage.as_mut_ptr().add(5).cast::<BOOL>();
            let invoke = |p| match what {
                Operand::Dictionary => {
                    GetPS2ColorRenderingDictionary(profile.0, intent, p, size, binary)
                }
                Operand::Intent => GetPS2ColorRenderingIntent(profile.0, intent, p, size),
                Operand::Space(kind) => {
                    GetPS2ColorSpaceArray(profile.0, intent, kind, p, size, binary)
                }
            };
            binary.write_unaligned(allow_binary as BOOL);
            assert_eq!(invoke(null_mut()), TRUE);
            let required = size.read_unaligned();
            let is_binary = binary.read_unaligned();
            assert_ne!(required, 0);
            let mut out = vec![0xccu8; required as usize + 2];
            size.write_unaligned(required - 1);
            binary.write_unaligned(allow_binary as BOOL);
            assert_eq!(invoke(out.as_mut_ptr().add(1)), FALSE);
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(size.read_unaligned(), required);
            assert!(out.iter().all(|v| *v == 0xcc));
            assert_eq!(invoke(out.as_mut_ptr().add(1)), TRUE);
            assert_eq!(size.read_unaligned(), required);
            assert_eq!(binary.read_unaligned(), is_binary);
            assert_eq!(storage[0], 0xaa);
            assert_eq!(&storage[9..], &[0xaa; 2]);
            assert_eq!(out[0], 0xcc);
            assert_eq!(out.last(), Some(&0xcc));
            (out[1..1 + required as usize].to_vec(), is_binary)
        }
    }

    #[test]
    fn ps2_uses_header_matched_intent_and_per_intent_crd_tags() {
        let profile = Profile::open(&fixture(
            SPACE_RGB,
            &[
                (PS_INTENT, tagged(false, b"/ProofIntent\0")),
                (
                    PS_CRD0,
                    tagged(false, b"<< /RenderingIntent /ProofIntent >>\0"),
                ),
                (
                    PS_CRD0 + 1,
                    tagged(false, b"<< /RenderingIntent /Viewing >>\0"),
                ),
                (
                    PS_CSA,
                    tagged(false, b"[/CIEBasedABC << /WhitePoint [1 1 1] >>]\0"),
                ),
            ],
        ));
        assert_eq!(read(&profile, 0, Operand::Intent, false).0, b"/ProofIntent");
        assert_eq!(
            read(&profile, 1, Operand::Intent, false).0,
            b"/RelativeColorimetric"
        );
        assert_eq!(
            read(&profile, 0, Operand::Dictionary, true),
            (b"<< /RenderingIntent /ProofIntent >>".to_vec(), FALSE)
        );
        assert_eq!(
            read(&profile, 1, Operand::Dictionary, true).0,
            b"<< /RenderingIntent /Viewing >>"
        );
        assert_eq!(
            read(&profile, 1, Operand::Space(CSA_ABC), true).0,
            b"[/CIEBasedABC << /WhitePoint [1 1 1] >>]"
        );
    }

    #[test]
    fn ps2_embedded_binary_transport_honors_channel_and_tail() {
        let payload = [0, 0, 0, 0, 1, 2, 3, 255, 21, 79];
        let profile = Profile::open(&fixture(
            SPACE_CMYK,
            &[
                (PS_CSA, tagged(true, &payload)),
                (PS_CRD0 + 3, tagged(true, &payload)),
            ],
        ));
        for request in [Operand::Space(CSA_DEFG), Operand::Dictionary] {
            assert_eq!(read(&profile, 3, request, true), (payload.to_vec(), TRUE));
            assert_eq!(
                read(&profile, 3, request, false),
                (
                    b"currentfile /ASCII85Decode filter cvx exec\nz!<NB''i+~>\n".to_vec(),
                    FALSE
                )
            );
        }
        let mut encoded = Vec::new();
        ascii85(&[255; 4], &mut encoded);
        assert_eq!(encoded, b"s8W-!");
    }

    #[test]
    fn ps2_generation_uses_selected_rgb_curves_and_column_order() {
        let profile = Profile::open(builtin_srgb_icc_bytes());
        for (intent, name) in INTENTS.iter().enumerate() {
            assert_eq!(
                read(&profile, intent as u32, Operand::Intent, false).0,
                name.as_bytes()
            );
        }
        let (dictionary, binary) = read(&profile, 1, Operand::Dictionary, true);
        assert_eq!(binary, FALSE);
        let dictionary = String::from_utf8(dictionary).unwrap();
        assert!(dictionary
            .starts_with("<< /ColorRenderingType 1 /RenderingIntent /RelativeColorimetric "));
        assert!(dictionary.contains("/TransformPQR [{ 2 index 3 get mul"));
        assert!(dictionary.contains("/MatrixABC [3."));
        assert!(dictionary.contains("/EncodeABC ["));
        assert!(dictionary.contains("repeat"));
        let absolute = read(&profile, 3, Operand::Dictionary, false).0;
        assert!(String::from_utf8(absolute)
            .unwrap()
            .contains("/TransformPQR [{ 5 1 roll"));
        let (abc, binary) = read(&profile, 0, Operand::Space(CSA_ABC), true);
        assert_eq!(binary, FALSE);
        let abc = String::from_utf8(abc).unwrap();
        assert!(abc.starts_with("[/CIEBasedABC << /WhitePoint ["));
        assert!(abc.contains("/MatrixABC [0.436065673828 0.22248840332 0.013916015625 "));
        assert!(abc.contains("255 mul dup floor cvi"));
        let def = String::from_utf8(read(&profile, 0, Operand::Space(CSA_DEF), false).0).unwrap();
        assert!(def.contains("/Table [2 2 2 [<0000000000ff00ff0000ffff>"));
        let rgb = String::from_utf8(read(&profile, 0, Operand::Space(CSA_RGB), false).0).unwrap();
        assert!(rgb.contains("resourcestatus"));
        assert!(rgb.contains(&abc) && rgb.contains(&def));
    }

    #[test]
    fn ps2_gray_matrix_uses_actual_media_white_and_gray_gamma() {
        let profile = Profile::open(&fixture(
            SPACE_GRAY,
            &[
                (TAG_KTRC, make_gamma_curv_tag(2.5)),
                (TAG_WTPT, make_xyz_tag(0.75, 1.0, 0.5)),
            ],
        ));
        let a = read(&profile, 3, Operand::Space(CSA_A), true);
        assert_eq!(a, read(&profile, 3, Operand::Space(CSA_GRAY), false));
        let gray = String::from_utf8(a.0).unwrap();
        assert!(gray.starts_with("[/CIEBasedA << /WhitePoint [0.75 1 0.5] /MatrixA [0.75 1 0.5]"));
        assert!(gray.contains("2.5 exp"));
    }

    fn lut_fixture(input: u8, output: u8, wide: bool) -> Vec<u8> {
        let mut data = if wide {
            b"mft2".to_vec()
        } else {
            b"mft1".to_vec()
        };
        data.resize(48, 0);
        data[8..12].copy_from_slice(&[input, output, 2, 0]);
        for i in [12, 28, 44] {
            data[i..i + 4].copy_from_slice(&65536u32.to_be_bytes());
        }
        let curve = if wide {
            data.extend_from_slice(&[0, 2, 0, 2]);
            vec![0, 0, 255, 255]
        } else {
            (0..=255u8).collect()
        };
        for _ in 0..input {
            data.extend_from_slice(&curve);
        }
        for v in 0..(1 << input) * output {
            data.push(v);
            if wide {
                data.push(v);
            }
        }
        for _ in 0..output {
            data.extend_from_slice(&curve);
        }
        data
    }

    #[test]
    fn ps2_lut8_cmyk_profile_emits_deferred_lab_conversion_and_render_table() {
        let mut data = fixture(
            SPACE_CMYK,
            &[
                (u32::from_be_bytes(*b"A2B0"), lut_fixture(4, 3, false)),
                (u32::from_be_bytes(*b"B2A1"), lut_fixture(3, 4, false)),
            ],
        );
        data[20..24].copy_from_slice(b"Lab ");
        let profile = Profile::open(&data);
        let (csa, binary) = read(&profile, 2, Operand::Space(CSA_DEFG), true);
        assert_eq!(binary, FALSE);
        let csa = String::from_utf8(csa).unwrap();
        assert!(csa.starts_with("[/CIEBasedDEFG <<"));
        assert!(csa.contains("/Table [2 2 2 2 [[<~!!*-'\"9eu7#RLhG~>"));
        assert!(csa.contains("100 mul 16 add 116 div"));
        assert!(csa.contains("255 mul 128 sub 500 div"));
        assert!(csa.contains("/MatrixABC [1 1 1 1 0 0 0 0 -1]"));
        let crd = String::from_utf8(read(&profile, 1, Operand::Dictionary, false).0).unwrap();
        assert!(crd.contains("/MatrixABC [0 1 0 1 -1 1 0 0 -1]"));
        assert!(crd.contains("500 mul 128 add 255 div"));
        assert!(crd.contains("/RenderTable [2 2 2 [<~!!*-'\"9eu7#RLhG$k3[W~>"));
        assert!(crd.contains("~>] 4 {"));
    }

    #[test]
    fn ps2_lut16_preserves_legacy_pcs_scaling_and_checks_matrix_and_size() {
        let a2b = u32::from_be_bytes(*b"A2B0");
        let b2a = u32::from_be_bytes(*b"B2A0");
        let tag = lut_fixture(3, 3, true);
        let mut data = fixture(SPACE_RGB, &[(a2b, tag.clone()), (b2a, tag.clone())]);
        let profile = Profile::open(&data);
        let csa = String::from_utf8(read(&profile, 1, Operand::Space(CSA_DEF), false).0).unwrap();
        assert!(csa.contains("/Table [2 2 2 [<~!!*-'\"9eu7#RLhG~>"));
        assert!(csa.contains("1.999969482422 mul"));
        let crd = String::from_utf8(read(&profile, 1, Operand::Dictionary, false).0).unwrap();
        assert!(crd.contains("/MatrixABC [0.500007629511 0 0"));
        assert!(crd.contains("~>] 3 {"));
        data[20..24].copy_from_slice(b"Lab ");
        let lab = Profile::open(&data);
        let csa = String::from_utf8(read(&lab, 0, Operand::Space(CSA_DEF), false).0).unwrap();
        assert!(csa.contains("100.390625 mul"));
        assert!(csa.contains("255.99609375 mul"));
        let mut non_identity = tag.clone();
        non_identity[12..16].fill(0);
        for corrupt in [tag[..tag.len() - 1].to_vec(), non_identity] {
            let data = fixture(SPACE_RGB, &[(a2b, corrupt)]);
            let tags = IccTags::parse(&data).unwrap();
            assert!(matches!(
                build(&tags, 0, Operand::Space(CSA_DEF), false),
                Err(ERROR_INVALID_PROFILE)
            ));
        }
    }

    // B is a mixture of a padded u8Fixed8 gamma, a parametric curve
    // and an identity. Share it with M or A to exercise aliasing.
    fn modern_fixture(reverse: bool, matrix: bool, stride: usize) -> Vec<u8> {
        let mut data = if reverse {
            b"mBA ".to_vec()
        } else {
            b"mAB ".to_vec()
        };
        data.resize(32, 0);
        data[8..10].copy_from_slice(&[3, 3]);
        data[12..16].copy_from_slice(&32u32.to_be_bytes());
        data.extend_from_slice(b"curv\0\0\0\0\0\0\0\x01\x02\0\0\0");
        data.extend_from_slice(b"para\0\0\0\0\0\0\0\0\0\x01\x80\0");
        data.extend_from_slice(b"curv\0\0\0\0\0\0\0\0");
        if matrix {
            let mat = data.len() as u32;
            data[16..20].copy_from_slice(&mat.to_be_bytes());
            data[20..24].copy_from_slice(&32u32.to_be_bytes());
            for v in [1., 0.5, 0., 0., 1., 0., 0., 0., 1., -0.125, 0.25, 0.] {
                data.extend_from_slice(&((v * 65536.) as i32).to_be_bytes());
            }
        }
        if stride != 0 {
            let clut = data.len();
            data[24..28].copy_from_slice(&(clut as u32).to_be_bytes());
            data[28..32].copy_from_slice(&32u32.to_be_bytes());
            data.resize(clut + 20, 0);
            data[clut..clut + 3].copy_from_slice(&[2, 3, 2]);
            data[clut + 16] = stride as u8;
            for v in 0..36u8 {
                data.extend(std::iter::repeat_n(v, stride));
            }
        }
        data
    }

    fn modern_profile(stride: usize, matrix: bool, lab: bool) -> Vec<u8> {
        let mut data = fixture(
            SPACE_RGB,
            &[
                (
                    u32::from_be_bytes(*b"A2B0"),
                    modern_fixture(false, matrix, stride),
                ),
                (
                    u32::from_be_bytes(*b"B2A0"),
                    modern_fixture(true, matrix, stride),
                ),
            ],
        );
        data[8..12].copy_from_slice(&[4, 0x30, 0, 0]);
        if lab {
            data[20..24].copy_from_slice(b"Lab ");
        }
        data
    }

    #[test]
    fn ps2_v4_preserves_clut_dimensions_b_curves_and_full_lab_encoding() {
        let mut first = None;
        for stride in [1, 2] {
            let p = Profile::open(&modern_profile(stride, false, true));
            let csa = String::from_utf8(read(&p, 0, Operand::Space(CSA_DEF), false).0).unwrap();
            assert!(csa.contains("/Table [2 3 2 [<~!!*-'\"9eu7#RLhG"));
            assert!(csa.contains("2 exp 100 mul 16 add 116 div"));
            assert!(csa.contains("1.5 exp 255 mul 128 sub 500 div"));
            let crd = String::from_utf8(read(&p, 0, Operand::Dictionary, false).0).unwrap();
            assert!(crd.contains("500 mul 128 add 255 div"));
            assert!(crd.contains("/RenderTable [2 3 2 [<~!!*-'\"9eu7#RLhG"));
            if let Some((a, b)) = first {
                assert_eq!(csa, a);
                assert_eq!(crd, b);
            }
            first = Some((csa, crd));
        }
    }

    #[test]
    fn ps2_v4_xyz_places_matrix_bias_between_the_correct_curves() {
        for stride in [0, 1] {
            let p = Profile::open(&modern_profile(stride, true, false));
            let csa = String::from_utf8(read(&p, 0, Operand::Space(CSA_DEF), false).0).unwrap();
            assert!(csa.contains("/MatrixABC [1 0 0 0.5 1 0 0 0 1]"));
            assert!(csa.contains("/RangeLMN [0 1.5 0 1 0 1] /DecodeLMN [{ -0.125 add "));
            assert!(csa.contains("2 exp 1.999969482422 mul"));
            let crd = String::from_utf8(read(&p, 0, Operand::Dictionary, false).0).unwrap();
            assert!(crd.contains("/EncodeLMN [{ 0.500007629511 mul "));
            assert!(crd.contains("/MatrixABC [1 0 0 0.5 1 0 0 0 1] /EncodeABC [{ -0.125 add "));
            assert_eq!(crd.contains("/RenderTable"), stride != 0);
            if stride == 0 {
                let auto =
                    String::from_utf8(read(&p, 0, Operand::Space(CSA_RGB), false).0).unwrap();
                assert!(auto.contains("} { [/CIEBasedABC <<"));
            }
        }
        let lab = modern_profile(2, true, true);
        let tags = IccTags::parse(&lab).unwrap();
        for request in [Operand::Space(CSA_DEF), Operand::Dictionary] {
            assert!(matches!(
                build(&tags, 0, request, false),
                Err(ERROR_NOT_SUPPORTED)
            ));
        }
    }

    #[test]
    fn ps2_v4_rejects_wrong_direction_unaligned_or_overlapping_elements_and_short_clut() {
        let mut data = modern_fixture(false, false, 2);
        for (i, value) in [(15, 33), (27, 48), (31, 0), (46, 1), (77, 1), (92, 3)] {
            let mut bad = data.clone();
            bad[i] = value;
            let profile = fixture(SPACE_RGB, &[(u32::from_be_bytes(*b"A2B0"), bad)]);
            let tags = IccTags::parse(&profile).unwrap();
            assert!(
                matches!(
                    build(&tags, 0, Operand::Space(CSA_DEF), false),
                    Err(ERROR_INVALID_PROFILE)
                ),
                "index {i}"
            );
        }
        data.pop();
        for tag in [data, modern_fixture(true, false, 1)] {
            let profile = fixture(SPACE_RGB, &[(u32::from_be_bytes(*b"A2B0"), tag)]);
            let tags = IccTags::parse(&profile).unwrap();
            assert!(matches!(
                build(&tags, 0, Operand::Space(CSA_DEF), false),
                Err(ERROR_INVALID_PROFILE)
            ));
        }
    }

    #[test]
    fn ps2_rejects_wrong_family_invalid_tags_luts_and_closed_handles() {
        unsafe {
            let profile = Profile::open(builtin_srgb_icc_bytes());
            let mut size = 17;
            let mut binary = TRUE;
            for kind in [0, CSA_A, CSA_CMYK, 9] {
                assert_eq!(
                    GetPS2ColorSpaceArray(profile.0, 0, kind, null_mut(), &mut size, &mut binary),
                    FALSE
                );
                assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            }
            assert_eq!(
                GetPS2ColorRenderingDictionary(profile.0, 0, null_mut(), &mut size, null_mut()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                GetPS2ColorRenderingIntent(profile.0, 4, null_mut(), &mut size),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            let old = profile.0;
            drop(profile);
            assert_eq!(
                GetPS2ColorRenderingIntent(old, 0, null_mut(), &mut size),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            let malformed = Profile::open(&fixture(
                SPACE_RGB,
                &[(PS_CSA, tagged(false, b"unterminated"))],
            ));
            assert_eq!(
                GetPS2ColorSpaceArray(malformed.0, 0, CSA_ABC, null_mut(), &mut size, &mut binary),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PROFILE);
            let lut = Profile::open(&fixture(
                SPACE_CMYK,
                &[(u32::from_be_bytes(*b"A2B0"), b"mAB \0\0\0\0".to_vec())],
            ));
            assert_eq!(
                GetPS2ColorSpaceArray(lut.0, 0, CSA_DEFG, null_mut(), &mut size, &mut binary),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PROFILE); // truncated mAB header
            assert_eq!((size, binary), (17, TRUE));
        }
    }
}
