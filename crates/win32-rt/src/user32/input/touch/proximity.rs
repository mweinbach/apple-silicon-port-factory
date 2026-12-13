//! Target a registered guest control using its WM_TOUCHHITTESTING response.
//! SDK shapes and ranges from winuser.h. Microsoft documents inclusion,
//! intersection and nearest-target ordering but no numeric score formula.
//! We normalize distance to the contact diagonal and reserve 0xfff for misses.
use super::*;
const FARTHEST: u16 = 0xfff;
const WM_TOUCHHITTESTING: u32 = 0x024d;

#[repr(C)]
#[derive(Clone, Copy)]
struct Hit {
    pointer_id: u32,
    point: POINT,
    bounds: RECT,
    visible: RECT,
    orientation: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Evaluation {
    score: u16,
    padding: u16,
    adjusted: POINT,
}

const _: () = assert!(size_of::<Hit>() == 48 && size_of::<Evaluation>() == 12);

fn evaluate(rect: RECT, hit: Hit) -> Evaluation {
    let point = hit.point;
    let Some(r) = hit
        .bounds
        .intersect(&hit.visible)
        .and_then(|v| v.intersect(&rect))
    else {
        return Evaluation {
            score: FARTHEST,
            padding: 0,
            adjusted: point,
        };
    };
    let adjusted = POINT {
        x: point.x.clamp(r.left, r.right - 1),
        y: point.y.clamp(r.top, r.bottom - 1),
    };
    let score = if point == adjusted {
        0
    } else {
        let delta = |x: i32, y: i32| f64::from(x) - f64::from(y);
        let area = hit.bounds;
        let diagonal = delta(area.right, area.left).hypot(delta(area.bottom, area.top));
        let distance = delta(adjusted.x, point.x).hypot(delta(adjusted.y, point.y));
        ((distance * f64::from(FARTHEST) / diagonal).round() as u16).clamp(1, FARTHEST - 1)
    };
    Evaluation {
        score,
        padding: 0,
        adjusted,
    }
}

pub unsafe extern "win64" fn EvaluateProximityToRect(
    rect: *const RECT,
    input: *const u8,
    output: *mut u8,
) -> BOOL {
    if rect.is_null() || input.is_null() || output.is_null() {
        return fail(INVALID);
    }
    if !guest::valid(rect as usize, size_of::<RECT>(), false)
        || !guest::valid(input as usize, size_of::<Hit>(), false)
        || !guest::valid(output as usize, size_of::<Evaluation>(), true)
    {
        return fail(err::ERROR_NOACCESS);
    }
    let hit = input.cast::<Hit>().read_unaligned();
    output
        .cast::<Evaluation>()
        .write_unaligned(evaluate(rect.read_unaligned(), hit));
    TRUE
}

// The return value is opaque to the application. This private Win64
// encoding is consumed only by adjust() below, including across threads.
// Keep signed offsets from the timestamped sample so the caller can be
// moved without truncating the original virtual screen coordinates.
fn pack(origin: POINT, result: Evaluation) -> Option<isize> {
    if result.score > FARTHEST {
        return None;
    }
    if result.score == FARTHEST {
        return Some(FARTHEST as isize);
    }
    let encode = |a: i32, b: i32| {
        let n = a.checked_sub(b)?;
        (-0x800000..=0x7fffff)
            .contains(&n)
            .then_some(n as usize & 0xffffff)
    };
    let dx = encode(result.adjusted.x, origin.x)?;
    let dy = encode(result.adjusted.y, origin.y)?;
    Some(((dy << 40) | (dx << 16) | usize::from(result.score)) as isize)
}

fn unpack(hit: Hit, result: isize) -> Option<POINT> {
    if result as u16 >= FARTHEST {
        return None;
    }
    let point = POINT {
        x: hit.point.x.checked_add((result << 24 >> 40) as i32)?,
        y: hit.point.y.checked_add((result >> 40) as i32)?,
    };
    hit.visible.contains(point.x, point.y).then_some(point)
}

pub unsafe extern "win64" fn PackTouchHitTestingProximityEvaluation(
    input: *const u8,
    proximity: *const u8,
) -> isize {
    if input.is_null() || proximity.is_null() {
        fail(INVALID);
        return 0;
    }
    if !guest::valid(input as usize, size_of::<Hit>(), false)
        || !guest::valid(proximity as usize, size_of::<Evaluation>(), false)
    {
        fail(err::ERROR_NOACCESS);
        return 0;
    }
    let score = proximity.cast::<u16>().read_unaligned();
    if score == FARTHEST {
        // The adjusted point need not be initialized for a miss.
        return FARTHEST as isize;
    }
    let point = input.add(4).cast::<POINT>().read_unaligned();
    let adjusted = proximity.add(4).cast::<POINT>().read_unaligned();
    pack(
        point,
        Evaluation {
            score,
            padding: 0,
            adjusted,
        },
    )
    .unwrap_or_else(|| {
        fail(INVALID);
        0
    })
}

pub(super) unsafe fn adjust(touch: Touch, id: u32, target: usize) -> Option<POINT> {
    let recipient = config::hit_receiver(target)?;
    let owner = window::get(recipient)?.tid;
    let point = touch.pointer.pixel;
    let bounds = if touch.mask & 1 != 0 {
        touch.area
    } else {
        RECT::new(
            point.x,
            point.y,
            point.x.checked_add(1)?,
            point.y.checked_add(1)?,
        )
    };
    let mut window_rect = RECT::default();
    if window::GetWindowRect(recipient as HWND, &mut window_rect) == FALSE {
        return None;
    }
    let hit = Hit {
        pointer_id: id,
        point,
        bounds,
        visible: bounds.intersect(&window_rect)?,
        orientation: touch.orientation,
    };
    // The owner retains the input for the full WndProc call. No device,
    // registration, queue or window locks may be held across guest code.
    let result = message::OwnerSignal::call(owner, 200, move || {
        let mut request = hit;
        message::send_message(
            recipient,
            WM_TOUCHHITTESTING,
            0,
            &mut request as *mut _ as isize,
        )
    })?;
    let adjusted = unpack(hit, result)?;
    if adjusted == point {
        return None;
    }
    // An overlapping window could occlude part of the rectangular clipping
    // area. Never let the application retarget a different window tree.
    let under = window::WindowFromPoint(adjusted) as usize;
    (under == target && window::exists(recipient)).then_some(adjusted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit() -> Hit {
        Hit {
            pointer_id: 100,
            point: POINT {
                x: -54000,
                y: 39700,
            },
            bounds: RECT::new(-54010, 39690, -53990, 39710),
            visible: RECT::new(-54007, 39690, -53990, 39710),
            orientation: 90,
        }
    }

    #[test]
    fn proximity_preserves_inclusion_clips_and_ranks() {
        let h = hit();
        let inside = evaluate(h.visible, h);
        assert_eq!((inside.score, inside.adjusted), (0, h.point));
        let near = evaluate(RECT::new(-54010, 39680, -54002, 39699), h);
        let far = evaluate(RECT::new(-54010, 39705, -54006, 39712), h);
        let miss = evaluate(RECT::new(-54010, 39690, -54007, 39704), h);
        assert_eq!(
            near.adjusted,
            POINT {
                x: -54003,
                y: 39698
            }
        );
        assert!(0 < near.score && near.score < far.score && far.score < miss.score);
        assert_eq!(miss.score, FARTHEST);
        for evaluation in [inside, near, far] {
            assert_eq!(
                unpack(h, pack(h.point, evaluation).unwrap()),
                Some(evaluation.adjusted)
            );
        }
        assert_eq!(unpack(h, pack(h.point, miss).unwrap()), None);
    }

    #[test]
    fn invalid_output_is_never_partially_written() {
        let mut output = [0xaa; 14];
        let mut unaligned = [0; 49];
        unsafe {
            let h = hit();
            let ptr = unaligned.as_mut_ptr().add(1);
            ptr.cast::<Hit>().write_unaligned(h);
            let out = output.as_mut_ptr().add(1);
            assert_eq!(EvaluateProximityToRect(std::ptr::null(), ptr, out), FALSE);
            assert_eq!(output, [0xaa; 14]);
            assert_eq!(EvaluateProximityToRect(&h.visible, ptr, out), TRUE);
            assert_eq!(out.cast::<Evaluation>().read_unaligned().adjusted, h.point);
            assert_eq!((output[0], output[13]), (0xaa, 0xaa));
            out.cast::<u16>().write_unaligned(FARTHEST + 1);
            assert_eq!(PackTouchHitTestingProximityEvaluation(ptr, out), 0);
            assert_eq!(crate::teb::last_error(), INVALID);
        }
    }
}
