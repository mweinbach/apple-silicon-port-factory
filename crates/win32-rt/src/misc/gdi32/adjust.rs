// ABI and ranges from Wine 12.0-rc2 include/wingdi.h and Microsoft Learn
// COLORADJUSTMENT. The display driver here works on straight sRGB samples.
// A saved DC shares the precomputed transform until the next change.
use super::*;

const NEGATIVE: u16 = 1;
const LOG_FILTER: u16 = 2;
const D65: u16 = 6;

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
struct Settings {
    size: u16,
    flags: u16,
    illuminant: u16,
    gamma: [u16; 3],
    reference_black: u16,
    reference_white: u16,
    contrast: i16,
    brightness: i16,
    colorfulness: i16,
    tint: i16,
}

const _: () = assert!(std::mem::size_of::<Settings>() == 24);

const DEFAULT: Settings = Settings {
    size: 24,
    flags: 0,
    illuminant: 0,
    gamma: [10_000; 3],
    reference_black: 0,
    reference_white: 10_000,
    contrast: 0,
    brightness: 0,
    colorfulness: 0,
    tint: 0,
};

impl Settings {
    fn valid(self) -> bool {
        self.size == 24
            && self.flags & !(NEGATIVE | LOG_FILTER) == 0
            && self.illuminant <= 8
            && self.gamma.iter().all(|v| (2500..=65000).contains(v))
            && self.reference_black <= 4000
            && (6000..=10000).contains(&self.reference_white)
            && [self.contrast, self.brightness, self.colorfulness, self.tint]
                .into_iter()
                .all(|v| (-100..=100).contains(&v))
    }
}

type Matrix = [[f64; 3]; 3];

fn multiply(m: Matrix, v: [f64; 3]) -> [f64; 3] {
    m.map(|row| row[0] * v[0] + row[1] * v[1] + row[2] * v[2])
}

// CIE 1931 2-degree chromaticity coordinates in ILLUMINANT_* order.
// Convert linear sRGB to XYZ, adapt the device D65 reference white using
// the linear Bradford transform, then return to the same RGB primaries.
// See CIE 15:2018 and W3C CSS Color 4, chromatic adaptation.
fn illuminant_matrix(index: u16) -> Option<Matrix> {
    if matches!(index, 0 | D65) {
        return None;
    }
    const WHITE: [(f64, f64); 9] = [
        (0.31270, 0.32900),
        (0.44758, 0.40745),
        (0.34842, 0.35161),
        (0.31006, 0.31616),
        (0.34570, 0.35850),
        (0.33243, 0.34744),
        (0.31270, 0.32900),
        (0.29903, 0.31488),
        (0.37210, 0.37510),
    ];
    const TO_XYZ: Matrix = [
        [0.4124564, 0.3575761, 0.1804375],
        [0.2126729, 0.7151522, 0.0721750],
        [0.0193339, 0.1191920, 0.9503041],
    ];
    const FROM_XYZ: Matrix = [
        [3.2404542, -1.5371385, -0.4985314],
        [-0.9692660, 1.8760108, 0.0415560],
        [0.0556434, -0.2040259, 1.0572252],
    ];
    const BRADFORD: Matrix = [
        [0.8951, 0.2664, -0.1614],
        [-0.7502, 1.7135, 0.0367],
        [0.0389, -0.0685, 1.0296],
    ];
    const INVERSE: Matrix = [
        [0.9869929, -0.1470543, 0.1599627],
        [0.4323053, 0.5183603, 0.0492912],
        [-0.0085287, 0.0400428, 0.9684867],
    ];
    let response = |i: u16| {
        let (x, y) = WHITE[i as usize];
        multiply(BRADFORD, [x / y, 1., (1. - x - y) / y])
    };
    let source = response(D65);
    let target = response(index);
    let mut matrix = [[0.; 3]; 3];
    for axis in 0..3 {
        let xyz = TO_XYZ.map(|row| row[axis]);
        let cones = multiply(BRADFORD, xyz);
        let adapted = std::array::from_fn(|i| cones[i] * target[i] / source[i]);
        let color = multiply(FROM_XYZ, multiply(INVERSE, adapted));
        for row in 0..3 {
            matrix[row][axis] = color[row];
        }
    }
    Some(matrix)
}

#[derive(Debug)]
pub(super) struct Adjustment {
    settings: Settings,
    curve: [[f64; 256]; 3],
    matrix: Option<Matrix>,
}

impl Adjustment {
    fn new(settings: Settings) -> Self {
        let min = settings.reference_black as f64;
        let span = (settings.reference_white - settings.reference_black) as f64;
        let matrix = illuminant_matrix(settings.illuminant);
        let curve = settings.gamma.map(|gamma| {
            std::array::from_fn(|i| {
                let value = ((i as f64 * 10000. / 255. - min) / span)
                    .clamp(0., 1.)
                    .powf(gamma as f64 / 10000.);
                if matrix.is_none() {
                    value
                } else if value <= 0.04045 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            })
        });
        Self {
            settings,
            curve,
            matrix,
        }
    }

    pub(super) fn apply(&self, pixel: [u8; 4]) -> [u8; 4] {
        let s = self.settings;
        let mut c: [f64; 3] = std::array::from_fn(|i| self.curve[i][pixel[i] as usize]);
        if let Some(matrix) = self.matrix {
            c = multiply(matrix, c).map(|v| {
                if v <= 0.0031308 {
                    12.92 * v
                } else {
                    1.055 * v.powf(1. / 2.4) - 0.055
                }
            });
        }
        let grey = c[0] * 0.2126 + c[1] * 0.7152 + c[2] * 0.0722;
        let tint = s.tint as f64 / 100.;
        let mut out = pixel;
        for i in 0..3 {
            let mut value = c[i] + (c[i] - grey) * s.colorfulness as f64 / 100.;
            value += [tint, -tint, 0.][i];
            value = ((value - 0.5) * (1. + s.contrast as f64 / 100.)
                + 0.5
                + s.brightness as f64 / 100.)
                .clamp(0., 1.);
            if s.flags & LOG_FILTER != 0 {
                // Normalize the log-density response to [0,1] for eight-bit samples.
                value = (1. + value * 255.).log2() / 8.;
            }
            if s.flags & NEGATIVE != 0 {
                value = 1. - value;
            }
            out[i] = (value * 255.).round() as u8;
        }
        out
    }
}

pub unsafe extern "win64" fn GetColorAdjustment(hdc: usize, output: *mut u8) -> BOOL {
    if !guest_buffer(output, 24, true) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(settings) = dc_attr(hdc, None, |dc| {
        Some(dc.adjustment.as_ref().map_or(DEFAULT, |v| v.settings))
    }) else {
        return FALSE;
    };
    output.cast::<Settings>().write_unaligned(settings);
    TRUE
}

pub unsafe extern "win64" fn SetColorAdjustment(hdc: usize, input: *const u8) -> BOOL {
    if !guest_buffer(input, 24, false) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let settings = input.cast::<Settings>().read_unaligned();
    if !settings.valid() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let next = (settings != DEFAULT).then(|| Arc::new(Adjustment::new(settings)));
    change_dc_attr(hdc, FALSE, |dc| {
        dc.adjustment = next;
        TRUE
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_unaligned_settings_restore_and_reject_unknown_modes() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut buf = [0xccu8; 26];
            let p = buf.as_mut_ptr().add(1);
            assert_eq!(GetColorAdjustment(dc, p), TRUE);
            assert_eq!(p.cast::<Settings>().read_unaligned(), DEFAULT);
            assert_eq!((buf[0], buf[25]), (0xcc, 0xcc));
            assert_eq!(SaveDC(dc), 1);
            let valid = Settings {
                flags: NEGATIVE,
                ..DEFAULT
            };
            p.cast::<Settings>().write_unaligned(valid);
            assert_eq!(SetColorAdjustment(dc, p), TRUE);
            for bad in [
                Settings {
                    size: 23,
                    ..DEFAULT
                },
                Settings {
                    flags: 4,
                    ..DEFAULT
                },
                Settings {
                    gamma: [2499, 10000, 10000],
                    ..DEFAULT
                },
                Settings {
                    gamma: [65001, 10000, 10000],
                    ..DEFAULT
                },
                Settings {
                    illuminant: 9,
                    ..DEFAULT
                },
                Settings {
                    reference_black: 4001,
                    ..DEFAULT
                },
                Settings {
                    reference_white: 5999,
                    ..DEFAULT
                },
                Settings {
                    contrast: -101,
                    ..DEFAULT
                },
                Settings {
                    tint: 101,
                    ..DEFAULT
                },
            ] {
                assert_eq!(
                    SetColorAdjustment(dc, std::ptr::from_ref(&bad).cast()),
                    FALSE
                );
                assert_eq!(GetColorAdjustment(dc, p), TRUE);
                assert_eq!(p.cast::<Settings>().read_unaligned(), valid);
            }
            assert_eq!(RestoreDC(dc, -1), TRUE);
            assert_eq!(GetColorAdjustment(dc, p), TRUE);
            assert_eq!(p.cast::<Settings>().read_unaligned(), DEFAULT);
            assert_eq!(DeleteDC(dc), TRUE);
            buf.fill(0xaa);
            assert_eq!(GetColorAdjustment(dc, p), FALSE);
            assert_eq!(buf, [0xaa; 26]);
        }
    }

    #[test]
    fn halftone_adjusts_before_resampling_and_excludes_bitblt() {
        unsafe {
            let s = CreateCompatibleDC(0);
            let d = CreateCompatibleDC(0);
            let sb = CreateCompatibleBitmap(s, 2, 1);
            let db = CreateCompatibleBitmap(d, 4, 1);
            let so = SelectObject(s, sb);
            let prior = SelectObject(d, db);
            SetPixel(s, 0, 0, 0x00804020);
            SetPixel(s, 1, 0, 0x00804060);
            let settings = Settings {
                flags: NEGATIVE,
                ..DEFAULT
            };
            assert_eq!(
                SetColorAdjustment(d, std::ptr::from_ref(&settings).cast()),
                TRUE
            );
            assert_eq!(StretchBlt(d, 0, 0, 1, 1, s, 0, 0, 1, 1, SRCCOPY), TRUE);
            assert_eq!(GetPixel(d, 0, 0), 0x804020);
            assert_ne!(SetStretchBltMode(d, HALFTONE), 0);
            assert_eq!(StretchBlt(d, 1, 0, 1, 1, s, 0, 0, 1, 1, SRCCOPY), TRUE);
            assert_eq!(GetPixel(d, 1, 0), 0x7fbfdf);
            assert_eq!(BitBlt(d, 2, 0, 1, 1, s, 0, 0, SRCCOPY), TRUE);
            assert_eq!(GetPixel(d, 2, 0), 0x804020);
            let gamma = Settings {
                gamma: [20000, 10000, 10000],
                ..DEFAULT
            };
            assert_eq!(
                SetColorAdjustment(d, std::ptr::from_ref(&gamma).cast()),
                TRUE
            );
            assert_eq!(StretchBlt(d, 3, 0, 1, 1, s, 0, 0, 2, 1, SRCCOPY), TRUE);
            assert_eq!(GetPixel(d, 3, 0), 0x804014);
            SelectObject(d, prior);
            SelectObject(s, so);
            assert_eq!(DeleteObject(sb), TRUE);
            assert_eq!(DeleteObject(db), TRUE);
            assert_eq!(DeleteDC(s), TRUE);
            assert_eq!(DeleteDC(d), TRUE);
        }
    }

    #[test]
    fn white_point_gamma_luminance_and_tint_preserve_alpha() {
        let apply = |settings, color| Adjustment::new(settings).apply(color);
        let mid = [128, 128, 128, 17];
        assert_eq!(
            apply(
                Settings {
                    illuminant: D65,
                    ..DEFAULT
                },
                mid
            ),
            mid
        );
        let lamp = apply(
            Settings {
                illuminant: 1,
                ..DEFAULT
            },
            mid,
        );
        assert!(lamp[0] > lamp[1] && lamp[1] > lamp[2]);
        assert_eq!(lamp[3], 17);
        let tint = apply(
            Settings {
                tint: -25,
                ..DEFAULT
            },
            mid,
        );
        assert!(tint[0] < 128 && tint[1] > 128);
        let grey = apply(
            Settings {
                colorfulness: -100,
                ..DEFAULT
            },
            [255, 0, 0, 13],
        );
        assert_eq!(grey, [54, 54, 54, 13]);
        let log = apply(
            Settings {
                flags: LOG_FILTER,
                ..DEFAULT
            },
            mid,
        );
        assert!(log[0] > 128);
    }
}
