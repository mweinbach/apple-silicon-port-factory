//! X animation sets share one integral tick frequency. D3DRM quaternion
//! values are scalar first and use the conjugate of D3DX's row-vector basis.

use super::super::keyframes::{Key, NativeSet};
use super::*;

fn keys<T: Copy, const N: usize>(
    w: &mut Writer,
    kind: u32,
    values: &[Key<T>],
    scale: f64,
    components: impl Fn(T) -> [f32; N],
) -> Hr {
    if values.is_empty() {
        return Ok(());
    }
    w.block(b"AnimationKey", b"")?;
    w.value(kind)?;
    w.value(values.len() as u32)?;
    let mut previous = None;
    for (i, key) in values.iter().enumerate() {
        let tick = (key.time as f64 * scale).round();
        if !(0.0..=u32::MAX as f64).contains(&tick) || previous.is_some_and(|p| p >= tick) {
            return Err(INVALID);
        }
        previous = Some(tick);
        w.value(tick as u32)?;
        w.value(N as u32)?;
        w.floats(
            &components(key.value),
            b',',
            if i + 1 == values.len() {
                b";;;"
            } else {
                b";;,"
            },
        )?;
    }
    w.end()
}

pub(super) unsafe fn write(w: &mut Writer, controller: Object, targets: &HashSet<Vec<u8>>) -> Hr {
    if controller.is_null() {
        return Ok(());
    }
    let source = Interface::retain(controller)?;
    let count = Mesh(controller).get(10)?;
    if count > 65536 {
        return Err(INVALID);
    }
    let mut rate = None;
    for i in 0..count {
        let mut ptr = null_mut();
        source.request(11, [i as u64, addr_of_mut!(ptr) as u64])?;
        let reference = Interface::adopt(ptr)?;
        let set = NativeSet::retain(reference.ptr())?;
        let (hz, open, channels) = set.export()?;
        let ticks = match rate {
            Some(hz) => hz,
            None => {
                let ticks = if hz.fract() == 0. && (1.0..=u32::MAX as f64).contains(&hz) {
                    hz as u32
                } else {
                    1_000_000
                };
                w.block(b"AnimTicksPerSecond", b"")?;
                w.value(ticks)?;
                w.end()?;
                rate = Some(ticks);
                ticks
            }
        };
        w.block(b"AnimationSet", set.name())?;
        for channel in channels {
            let target = channel.name.strip_suffix(&[0]).ok_or(INVALID)?;
            if !targets.contains(target) {
                return Err(INVALID);
            }
            w.block(b"Animation", b"")?;
            w.reference(target)?;
            let scale = ticks as f64 / hz;
            keys(w, 0, &channel.rotation, scale, |q| [q.w, -q.x, -q.y, -q.z])?;
            keys(w, 1, &channel.scale, scale, |v| [v.x, v.y, v.z])?;
            keys(w, 2, &channel.translation, scale, |v| [v.x, v.y, v.z])?;
            w.block(b"AnimationOptions", b"")?;
            w.value(open as u32)?;
            w.value((!channel.spline) as u32)?;
            w.end()?;
            w.end()?;
        }
        w.end()?;
    }
    Ok(())
}
