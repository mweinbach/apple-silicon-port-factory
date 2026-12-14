// SPDX-License-Identifier: LGPL-2.1-or-later
// Object layout and factory behavior adapted from Wine 12.0-rc2
// dlls/d3dx9_36/animation.c (C) 2015 Christian Costa and include/d3dx9anim.h
// (C) 2011 Dylan Smith. See LICENSE-LGPL-2.1.
//! ID3DXKeyframedAnimationSet. The editing, sampling and callback methods are
//! stubs in Wine. See the Microsoft Direct3D 9 ID3DXAnimationSet and
//! ID3DXKeyframedAnimationSet documentation and the SDK MultiAnimation sample
//! for the conversion between source key ticks and controller seconds.

use super::{
    checked_range as check, frame::name_bytes, math, D3DERR_INVALIDCALL, D3DXQUATERNION as Quat,
    D3DXVECTOR3 as Vec3,
};
use crate::com::{
    com_add_ref, com_release, guid, name_iid, qi_helper, register_vtable_once, ComObj, Guid,
};
use crate::misc::d3d9::D3DERR_NOTFOUND;
use crate::types::{E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{addr_of, addr_of_mut, null, null_mut};
use std::sync::{Mutex, MutexGuard, OnceLock};

pub(super) const IID_SET: Guid = guid("698cfb3f-9289-4d95-9a57-33a94b5a65f9");
const IID_KEYFRAMED: Guid = guid("fa4e8e3a-9786-407d-8b4c-5995893764af");
pub(super) const LOOP: u32 = 0;
pub(super) const ONCE: u32 = 1;
pub(super) const PINGPONG: u32 = 2;
pub(super) const EXCLUDE_INITIAL: u32 = 1;
pub(super) const SEARCH_BEHIND: u32 = 2;

pub(super) type SetResult<T> = Result<T, HRESULT>;
type Interface = *mut ComObj<AnimationSet>;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Key<T> {
    pub(super) time: f32,
    pub(super) value: T,
}

const _: () = {
    assert!(size_of::<Key<Vec3>>() == 16);
    assert!(size_of::<Key<Quat>>() == 20);
    assert!(size_of::<Key<usize>>() == 16);
    assert!(offset_of!(Key<usize>, value) == 8);
};

pub(super) unsafe fn copy_name(ptr: *const u8) -> SetResult<Vec<u8>> {
    let bytes = name_bytes(ptr)?.ok_or(D3DERR_INVALIDCALL)?;
    let mut name = Vec::new();
    name.try_reserve_exact(bytes.len() + 1)
        .map_err(|_| E_OUTOFMEMORY)?;
    name.extend_from_slice(bytes);
    name.push(0);
    Ok(name)
}

#[derive(Clone, Copy)]
pub(super) struct Timing {
    pub(super) rate: f64,
    pub(super) playback: u32,
}

impl Timing {
    // A positive key must still identify a nonzero instant after conversion
    // to controller seconds. Reflected playback also needs a finite return leg.
    fn valid_time(self, tick: f32) -> bool {
        let seconds = tick as f64 / self.rate;
        tick == 0.0
            || (seconds > 0.0
                && seconds.is_finite()
                && (self.playback != PINGPONG || (2.0 * seconds).is_finite()))
    }
}

pub(super) trait Value: Copy {
    fn finite(self) -> bool;
}

impl Value for Vec3 {
    fn finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }
}

impl Value for Quat {
    fn finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite() && self.w.is_finite()
    }
}

impl Value for usize {
    fn finite(self) -> bool {
        true // Callback data is an opaque caller-owned pointer.
    }
}

impl<T: Copy> Key<T> {
    // Read/write fields separately to leave Win64 D3DXKEY_CALLBACK padding alone.
    unsafe fn read(ptr: *const Self, timing: Timing) -> SetResult<Self>
    where
        T: Value,
    {
        let time = addr_of!((*ptr).time).read_unaligned();
        let value = addr_of!((*ptr).value).read_unaligned();
        if !time.is_finite() || !value.finite() {
            crate::report_boundary_nan(
                "ID3DXKeyframedAnimationSet",
                ptr as usize,
                size_of::<Self>(),
                "non-finite animation key",
            );
            return Err(D3DERR_INVALIDCALL);
        }
        if !timing.valid_time(time) {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(Self { time, value })
    }

    unsafe fn write(self, out: *mut Self) {
        addr_of_mut!((*out).time).write_unaligned(self.time);
        addr_of_mut!((*out).value).write_unaligned(self.value);
    }
}

// Keep key indices stable when Set*Key changes a time. A separate sorted
// index supports logarithmic interpolation without reordering Get*Keys.
pub(super) struct Keys<T> {
    pub(super) values: Vec<Key<T>>,
    order: Vec<u32>,
}

impl<T: Value> Keys<T> {
    pub(super) unsafe fn copy_from(ptr: *const Key<T>, count: u32, timing: Timing) -> SetResult<Self> {
        let count = count as usize;
        check(ptr, count, false)?;
        let mut values = Vec::new();
        values.try_reserve_exact(count).map_err(|_| E_OUTOFMEMORY)?;
        for i in 0..count {
            values.push(Key::read(ptr.add(i), timing)?);
        }
        Self::ordered(values)
    }

    fn ordered(values: Vec<Key<T>>) -> SetResult<Self> {
        if values.len() > u32::MAX as usize {
            return Err(E_OUTOFMEMORY);
        }
        let mut order = Vec::new();
        order
            .try_reserve_exact(values.len())
            .map_err(|_| E_OUTOFMEMORY)?;
        let mut keys = Self { values, order };
        keys.reindex();
        Ok(keys)
    }

    fn reindex(&mut self) {
        self.order.clear();
        self.order.extend(0..self.values.len() as u32);
        self.order.sort_unstable_by(|&a, &b| {
            self.values[a as usize]
                .time
                .total_cmp(&self.values[b as usize].time)
                .then(a.cmp(&b))
        });
    }

    pub(super) fn last_tick(&self) -> f32 {
        self.order
            .last()
            .map_or(0.0, |&i| self.values[i as usize].time)
    }

    pub(super) unsafe fn get(&self, index: Option<u32>, out: *mut Key<T>) -> SetResult<()> {
        let keys = match index {
            Some(i) => std::slice::from_ref(self.values.get(i as usize).ok_or(D3DERR_INVALIDCALL)?),
            None => &self.values[..],
        };
        check(out, keys.len(), true)?;
        for (i, key) in keys.iter().enumerate() {
            key.write(out.add(i));
        }
        Ok(())
    }

    unsafe fn set(&mut self, i: u32, input: *const Key<T>, timing: Timing) -> SetResult<()> {
        let key = self.values.get_mut(i as usize).ok_or(D3DERR_INVALIDCALL)?;
        check(input, 1, false)?;
        *key = Key::read(input, timing)?;
        self.reindex();
        Ok(())
    }

    fn remove(&mut self, i: u32) -> SetResult<()> {
        if i as usize >= self.values.len() {
            return Err(D3DERR_INVALIDCALL);
        }
        self.values.remove(i as usize);
        self.reindex();
        Ok(())
    }

    fn sample(
        &self,
        tick: f64,
        default: T,
        interpolate: unsafe fn(*mut T, *const T, *const T, f32) -> *mut T,
    ) -> T {
        let key = |i: usize| self.values[self.order[i] as usize];
        if self.order.is_empty() {
            return default;
        }
        let upper = self
            .order
            .partition_point(|&index| self.values[index as usize].time as f64 <= tick);
        if upper == 0 {
            return key(0).value;
        }
        let a = key(upper - 1);
        if upper == self.order.len() || tick == a.time as f64 {
            return a.value;
        }
        let b = key(upper);
        let amount = ((tick - a.time as f64) / (b.time as f64 - a.time as f64)) as f32;
        let mut result = default;
        unsafe {
            interpolate(&mut result, &a.value, &b.value, amount);
        }
        result
    }
}

impl Keys<Vec3> {
    // X AnimationOptions can request a position spline. Use cubic
    // Hermite interpolation with time-scaled Catmull-Rom tangents, so
    // uneven tick spacing and later SetTranslationKey edits are honored.
    fn spline(&self, tick: f64) -> Vec3 {
        let key = |i: usize| self.values[self.order[i] as usize];
        let upper = self
            .order
            .partition_point(|&i| self.values[i as usize].time as f64 <= tick);
        if self.order.len() < 3 || upper == 0 || upper == self.order.len() {
            return self.sample(tick, Vec3::default(), math::vec3_lerp);
        }
        let (a, b) = (key(upper - 1), key(upper));
        if a.time as f64 == tick {
            return a.value;
        }
        let previous = key(upper.saturating_sub(2));
        let next = key((upper + 1).min(self.order.len() - 1));
        let duration = b.time as f64 - a.time as f64;
        let tangent = |first: Key<Vec3>, last: Key<Vec3>| {
            let factor = duration / (last.time as f64 - first.time as f64);
            let component = |a: f32, b: f32| ((b as f64 - a as f64) * factor) as f32;
            Vec3 {
                x: component(first.value.x, last.value.x),
                y: component(first.value.y, last.value.y),
                z: component(first.value.z, last.value.z),
            }
        };
        let mut out = Vec3::default();
        unsafe {
            math::vec3_hermite(
                &mut out,
                &a.value,
                &tangent(previous, b),
                &b.value,
                &tangent(a, next),
                ((tick - a.time as f64) / duration) as f32,
            );
        }
        out
    }
}

struct Animation {
    spline: bool,
    name: Vec<u8>,
    scale: Keys<Vec3>,
    rotation: Keys<Quat>,
    translation: Keys<Vec3>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Srt {
    pub(super) scale: Vec3,
    pub(super) rotation: Quat,
    pub(super) translation: Vec3,
}

impl Animation {
    fn sample(&self, ticks: f64) -> SetResult<Srt> {
        if !ticks.is_finite() {
            crate::report_boundary_nan("ID3DXAnimationSet::GetSRT", 0, 0, "non-finite source tick");
            return Err(D3DERR_INVALIDCALL);
        }
        let srt = Srt {
            scale: self.scale.sample(
                ticks,
                Vec3 {
                    x: 1.0,
                    y: 1.0,
                    z: 1.0,
                },
                math::vec3_lerp,
            ),
            rotation: self.rotation.sample(
                ticks,
                Quat {
                    w: 1.0,
                    ..Quat::default()
                },
                math::quaternion_slerp,
            ),
            translation: if self.spline {
                self.translation.spline(ticks)
            } else {
                self.translation
                    .sample(ticks, Vec3::default(), math::vec3_lerp)
            },
        };
        if !srt.scale.finite() || !srt.rotation.finite() || !srt.translation.finite() {
            crate::report_boundary_nan(
                "ID3DXAnimationSet::GetSRT",
                0,
                0,
                "non-finite interpolated pose",
            );
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(srt)
    }
}

struct State {
    animations: Vec<Animation>,
    callbacks: Keys<usize>,
    period: f64,
}

impl State {
    fn animation(&mut self, index: u32) -> SetResult<&mut Animation> {
        self.animations
            .get_mut(index as usize)
            .ok_or(D3DERR_INVALIDCALL)
    }

    fn update_period(&mut self, rate: f64) {
        let mut last = self.callbacks.last_tick();
        for animation in &self.animations {
            last = last
                .max(animation.scale.last_tick())
                .max(animation.rotation.last_tick())
                .max(animation.translation.last_tick());
        }
        self.period = last as f64 / rate;
    }
}

// Use a fixed phase and integral cycle number, both when searching and
// advancing. Repeatedly adding the period can round to a different instant
// than a fresh search and replay the preceding key despite EXCLUDE_INITIAL.
pub(super) struct CallbackCursor {
    phase: f64,
    step: f64,
    cycle: f64,
    pub(super) at: f64,
}

impl CallbackCursor {
    fn near(phase: f64, step: f64, position: f64) -> SetResult<Self> {
        let cycle = if step == 0.0 {
            0.0
        } else {
            ((position - phase) / step).round()
        };
        let at = phase + cycle * step;
        if !at.is_finite() {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(Self {
            phase,
            step,
            cycle,
            at,
        })
    }

    pub(super) fn advance(&mut self, bound: f64) -> SetResult<bool> {
        if self.step == 0.0 || self.at == bound {
            return Ok(false);
        }
        self.cycle += 1.0;
        let next = self.phase + self.cycle * self.step;
        if (self.step > 0.0 && next > bound) || (self.step < 0.0 && next < bound) {
            return Ok(false);
        }
        if !next.is_finite() || self.at == next {
            return Err(D3DERR_INVALIDCALL);
        }
        self.at = next;
        Ok(true)
    }

    fn check_end(&self, bound: f64) -> SetResult<()> {
        if self.step != 0.0 {
            // If even adjacent cycles cannot be represented, fail before
            // committing the advance or starting guest callback dispatch.
            let last = ((bound - self.phase) / self.step).floor();
            if !last.is_finite() || last + 1.0 == last || last - 1.0 == last {
                return Err(D3DERR_INVALIDCALL);
            }
        }
        Ok(())
    }
}

pub(super) fn periodic_position(playback: u32, position: f64, period: f64) -> f64 {
    if period == 0.0 {
        return 0.0;
    }
    match playback {
        ONCE => position.clamp(0.0, period),
        PINGPONG => {
            let cycle = 2.0 * period;
            let phase = position.rem_euclid(cycle);
            phase.min(cycle - phase)
        }
        _ => position.rem_euclid(period),
    }
}

// Enumerate one candidate per callback phase. Positions stay on the
// original timeline. A signed interval describes subsequent occurrences.
pub(super) fn callback_candidates(
    timing: Timing,
    callbacks: &Keys<usize>,
    period: f64,
    position: f64,
    flags: u32,
    mut visit: impl FnMut(CallbackCursor, usize) -> SetResult<()>,
) -> SetResult<()> {
    let reverse = flags & SEARCH_BEHIND != 0;
    let exclude = flags & EXCLUDE_INITIAL != 0;
    let in_direction = |at: f64| {
        (!exclude && at == position)
            || if reverse {
                at < position
            } else {
                at > position
            }
    };
    let interval = match timing.playback {
        LOOP => period,
        PINGPONG => 2.0 * period,
        _ => 0.0,
    };
    let step = if reverse { -interval } else { interval };
    for key in &callbacks.values {
        let mut candidate = |offset: f64| -> SetResult<()> {
            let mut cursor = CallbackCursor::near(offset, step, position)?;
            let end = if reverse { -f64::MAX } else { f64::MAX };
            if !in_direction(cursor.at) && !cursor.advance(end)? {
                return Ok(());
            }
            if in_direction(cursor.at) {
                visit(cursor, key.value)?;
            }
            Ok(())
        };
        let time = key.time as f64 / timing.rate;
        candidate(time)?;
        if timing.playback == PINGPONG && time > 0.0 && time < period {
            candidate(interval - time)?;
        }
    }
    Ok(())
}

pub(super) fn find_callback(
    timing: Timing,
    callbacks: &Keys<usize>,
    period: f64,
    position: f64,
    flags: u32,
) -> SetResult<(f64, usize)> {
    let reverse = flags & SEARCH_BEHIND != 0;
    let mut best = None;
    callback_candidates(timing, callbacks, period, position, flags, |cursor, data| {
        let at = cursor.at;
        if best.is_none_or(|(prev, _)| if reverse { at > prev } else { at < prev }) {
            best = Some((at, data));
        }
        Ok(())
    })?;
    best.ok_or(D3DERR_NOTFOUND)
}

pub(super) struct AnimationSet {
    name: Vec<u8>,
    timing: Timing,
    capacity: u32,
    state: Mutex<State>,
}

impl AnimationSet {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn periodic(&self, position: f64, period: f64) -> f64 {
        periodic_position(self.timing.playback, position, period)
    }

    fn callback(&self, state: &State, position: f64, flags: u32) -> SetResult<(f64, usize)> {
        find_callback(self.timing, &state.callbacks, state.period, position, flags)
    }
}

// Only retain objects from our native animation set factories. Native
// reference changes and pose sampling cannot dispatch into guest code under
// the controller's mutex.
pub(super) enum NativeSet {
    Keyframed(Interface),
    Compressed(super::compressed_animation::CompressedInterface),
}

// Already validated X-file channels can be transferred directly to an
// owned animation set. Build every index before publishing the interface.
#[derive(Default)]
pub(super) struct ImportedChannel {
    pub(super) name: Vec<u8>,
    pub(super) scale: Vec<Key<Vec3>>,
    pub(super) rotation: Vec<Key<Quat>>,
    pub(super) translation: Vec<Key<Vec3>>,
    pub(super) spline: bool,
}

impl NativeSet {
    pub(super) fn imported(
        name: Vec<u8>,
        rate: u32,
        open: bool,
        channels: Vec<ImportedChannel>,
    ) -> SetResult<Self> {
        if rate == 0 || channels.is_empty() || name.last() != Some(&0) {
            return Err(D3DERR_INVALIDCALL);
        }
        let capacity = u32::try_from(channels.len()).map_err(|_| E_OUTOFMEMORY)?;
        let timing = Timing {
            rate: rate as f64,
            playback: if open { ONCE } else { LOOP },
        };
        let mut state = State {
            animations: Vec::new(),
            callbacks: Keys::ordered(Vec::new())?,
            period: 0.,
        };
        state
            .animations
            .try_reserve_exact(channels.len())
            .map_err(|_| E_OUTOFMEMORY)?;
        for c in channels {
            if c.name.last() != Some(&0) {
                return Err(D3DERR_INVALIDCALL);
            }
            state.animations.push(Animation {
                name: c.name,
                spline: c.spline,
                scale: Keys::ordered(c.scale)?,
                rotation: Keys::ordered(c.rotation)?,
                translation: Keys::ordered(c.translation)?,
            });
        }
        state.update_period(timing.rate);
        let set = AnimationSet {
            name,
            timing,
            capacity,
            state: Mutex::new(state),
        };
        Ok(Self::Keyframed(ComObj::new(vtable(), set)))
    }

    pub(super) unsafe fn retain(ptr: *mut c_void) -> SetResult<Self> {
        let keyframed = ptr.cast::<ComObj<AnimationSet>>();
        if object(keyframed).is_ok() {
            ComObj::add_ref(keyframed);
            return Ok(Self::Keyframed(keyframed));
        }
        let compressed = ptr.cast::<ComObj<super::compressed_animation::CompressedSet>>();
        super::compressed_animation::object(compressed)?;
        ComObj::add_ref(compressed);
        Ok(Self::Compressed(compressed))
    }

    pub(super) fn ptr(&self) -> *mut c_void {
        match *self {
            Self::Keyframed(p) => p.cast(),
            Self::Compressed(p) => p.cast(),
        }
    }

    pub(super) fn copy_out(&self) -> *mut c_void {
        unsafe {
            match *self {
                Self::Keyframed(p) => {
                    ComObj::add_ref(p);
                    p.cast()
                }
                Self::Compressed(p) => {
                    ComObj::add_ref(p);
                    p.cast()
                }
            }
        }
    }

    pub(super) fn name(&self) -> &[u8] {
        // The checked native interface is held alive by our own reference.
        let name = match *self {
            Self::Keyframed(p) => &unsafe { ComObj::inner(p) }.name,
            Self::Compressed(p) => &unsafe { ComObj::inner(p) }.name,
        };
        &name[..name.len() - 1]
    }

    /// Snapshot ordered keys while the native set is locked. The X writer
    /// owns the snapshot, so no subsequent COM operation runs under the lock.
    pub(super) fn export(&self) -> SetResult<(f64, bool, Vec<ImportedChannel>)> {
        fn ordered<T: Copy>(keys: &Keys<T>) -> Vec<Key<T>> {
            keys.order
                .iter()
                .map(|&i| keys.values[i as usize])
                .collect()
        }
        let Self::Keyframed(p) = *self else {
            return Err(E_NOTIMPL);
        };
        let set = unsafe { ComObj::inner(p) };
        let state = set.lock();
        if set.timing.playback == PINGPONG || !state.callbacks.values.is_empty() {
            return Err(D3DERR_INVALIDCALL);
        }
        let channels = state
            .animations
            .iter()
            .map(|anim| ImportedChannel {
                name: anim.name.clone(),
                scale: ordered(&anim.scale),
                rotation: ordered(&anim.rotation),
                translation: ordered(&anim.translation),
                spline: anim.spline,
            })
            .collect();
        Ok((set.timing.rate, set.timing.playback == ONCE, channels))
    }

    pub(super) fn pose(&self, position: f64, mut visit: impl FnMut(&[u8], Srt)) -> SetResult<()> {
        let Self::Keyframed(p) = *self else {
            return Ok(());
        };
        let set = unsafe { ComObj::inner(p) };
        let state = set.lock();
        let ticks = set.periodic(position, state.period) * set.timing.rate;
        for animation in &state.animations {
            let name = &animation.name;
            visit(&name[..name.len() - 1], animation.sample(ticks)?);
        }
        Ok(())
    }

    pub(super) fn callbacks(
        &self,
        from: f64,
        to: f64,
        mut visit: impl FnMut(CallbackCursor, usize) -> SetResult<()>,
    ) -> SetResult<()> {
        let flags = EXCLUDE_INITIAL | if to < from { SEARCH_BEHIND } else { 0 };
        let handle = |cursor: CallbackCursor, data: usize| -> SetResult<()> {
            if (to < from && cursor.at >= to) || (to > from && cursor.at <= to) {
                cursor.check_end(to)?;
                visit(cursor, data)?;
            }
            Ok(())
        };
        match *self {
            Self::Keyframed(p) => {
                let set = unsafe { ComObj::inner(p) };
                let state = set.lock();
                callback_candidates(set.timing, &state.callbacks, state.period, from, flags, handle)
            }
            Self::Compressed(p) => {
                let set = unsafe { ComObj::inner(p) };
                callback_candidates(set.timing, &set.callbacks, set.period, from, flags, handle)
            }
        }
    }
}

impl Clone for NativeSet {
    fn clone(&self) -> Self {
        match *self {
            Self::Keyframed(_) => Self::Keyframed(self.copy_out().cast()),
            Self::Compressed(_) => Self::Compressed(self.copy_out().cast()),
        }
    }
}

impl Drop for NativeSet {
    fn drop(&mut self) {
        unsafe {
            match *self {
                Self::Keyframed(p) => {
                    ComObj::release(p);
                }
                Self::Compressed(p) => {
                    ComObj::release(p);
                }
            }
        }
    }
}

unsafe fn object<'a>(this: Interface) -> SetResult<&'a AnimationSet> {
    if !this.is_aligned() {
        return Err(D3DERR_INVALIDCALL);
    }
    check(this, 1, false)?;
    let obj =
        ComObj::<AnimationSet>::from_iface(this.cast(), vtable()).ok_or(D3DERR_INVALIDCALL)?;
    Ok(&obj.inner)
}

unsafe fn with_state(
    this: Interface,
    action: impl FnOnce(&AnimationSet, &mut State) -> SetResult<()>,
) -> HRESULT {
    object(this)
        .and_then(|set| action(set, &mut set.lock()))
        .err()
        .unwrap_or(S_OK)
}

unsafe extern "win64" fn query(
    this: Interface,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if check(out, 1, true).is_err() {
        return E_POINTER;
    }
    if check(iid, 1, false).is_err() || object(this).is_err() {
        out.write_unaligned(null_mut());
        return E_POINTER;
    }
    qi_helper(this, iid, out, &[IID_SET, IID_KEYFRAMED])
}

unsafe extern "win64" fn get_name(this: Interface) -> *const u8 {
    object(this).map_or(null(), |set| set.name.as_ptr())
}

unsafe extern "win64" fn get_period(this: Interface) -> f64 {
    object(this).map_or(0.0, |set| set.lock().period)
}

unsafe extern "win64" fn get_periodic_position(this: Interface, position: f64) -> f64 {
    if !position.is_finite() {
        crate::report_boundary_nan(
            "ID3DXAnimationSet::GetPeriodicPosition",
            this as usize,
            0,
            "non-finite position",
        );
        return 0.0;
    }
    object(this).map_or(0.0, |set| set.periodic(position, set.lock().period))
}
crate::win64_bridge!(fn get_periodic_position(Interface, f64) -> f64);

unsafe extern "win64" fn num_animations(this: Interface) -> u32 {
    object(this).map_or(0, |set| set.lock().animations.len() as u32)
}

unsafe extern "win64" fn name_by_index(
    this: Interface,
    index: u32,
    out: *mut *const u8,
) -> HRESULT {
    with_state(this, |_, state| {
        check(out, 1, true)?;
        out.write_unaligned(state.animation(index)?.name.as_ptr());
        Ok(())
    })
}

unsafe extern "win64" fn index_by_name(this: Interface, name: *const u8, out: *mut u32) -> HRESULT {
    with_state(this, |_, state| {
        check(out, 1, true)?;
        let name = name_bytes(name)?.ok_or(D3DERR_INVALIDCALL)?;
        let i = state
            .animations
            .iter()
            .position(|a| &a.name[..a.name.len() - 1] == name)
            .ok_or(D3DERR_NOTFOUND)?;
        out.write_unaligned(i as u32);
        Ok(())
    })
}

unsafe extern "win64" fn get_srt(
    this: Interface,
    position: f64,
    animation: u32,
    scale: *mut Vec3,
    rotation: *mut Quat,
    translation: *mut Vec3,
) -> HRESULT {
    if !position.is_finite() {
        crate::report_boundary_nan(
            "ID3DXAnimationSet::GetSRT",
            this as usize,
            0,
            "non-finite position",
        );
        return D3DERR_INVALIDCALL;
    }
    with_state(this, |set, state| {
        check(scale, 1, true)?;
        check(rotation, 1, true)?;
        check(translation, 1, true)?;
        let srt = state
            .animation(animation)?
            .sample(position * set.timing.rate)?;
        scale.write_unaligned(srt.scale);
        rotation.write_unaligned(srt.rotation);
        translation.write_unaligned(srt.translation);
        Ok(())
    })
}
crate::win64_bridge!(fn get_srt(Interface, f64, u32, *mut Vec3, *mut Quat, *mut Vec3) -> HRESULT);

unsafe extern "win64" fn get_callback(
    this: Interface,
    position: f64,
    flags: u32,
    out_position: *mut f64,
    out_data: *mut *mut c_void,
) -> HRESULT {
    if !position.is_finite() {
        crate::report_boundary_nan(
            "ID3DXAnimationSet::GetCallback",
            this as usize,
            0,
            "non-finite position",
        );
        return D3DERR_INVALIDCALL;
    }
    if flags & !(EXCLUDE_INITIAL | SEARCH_BEHIND) != 0 {
        return D3DERR_INVALIDCALL;
    }
    with_state(this, |set, state| {
        check(out_position, 1, true)?;
        check(out_data, 1, true)?;
        let (at, data) = set.callback(state, position, flags)?;
        out_position.write_unaligned(at);
        out_data.write_unaligned(data as *mut c_void);
        Ok(())
    })
}
crate::win64_bridge!(fn get_callback(Interface, f64, u32, *mut f64, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn playback_type(this: Interface) -> u32 {
    object(this).map_or(0, |set| set.timing.playback)
}

unsafe extern "win64" fn ticks_per_second(this: Interface) -> f64 {
    object(this).map_or(0.0, |set| set.timing.rate)
}

macro_rules! channel {
    ($field:ident, $value:ty, $count:ident, $all:ident, $get:ident, $set:ident, $remove:ident) => {
        unsafe extern "win64" fn $count(this: Interface, animation: u32) -> u32 {
            object(this)
                .ok()
                .and_then(|set| {
                    set.lock()
                        .animations
                        .get(animation as usize)
                        .map(|a| a.$field.values.len() as u32)
                })
                .unwrap_or(0)
        }

        unsafe extern "win64" fn $all(
            this: Interface,
            animation: u32,
            out: *mut Key<$value>,
        ) -> HRESULT {
            with_state(this, |_, state| {
                state.animation(animation)?.$field.get(None, out)
            })
        }

        unsafe extern "win64" fn $get(
            this: Interface,
            animation: u32,
            index: u32,
            out: *mut Key<$value>,
        ) -> HRESULT {
            with_state(this, |_, state| {
                state.animation(animation)?.$field.get(Some(index), out)
            })
        }

        unsafe extern "win64" fn $set(
            this: Interface,
            animation: u32,
            index: u32,
            key: *const Key<$value>,
        ) -> HRESULT {
            with_state(this, |set, state| {
                state
                    .animation(animation)?
                    .$field
                    .set(index, key, set.timing)?;
                state.update_period(set.timing.rate);
                Ok(())
            })
        }

        unsafe extern "win64" fn $remove(this: Interface, animation: u32, index: u32) -> HRESULT {
            with_state(this, |set, state| {
                state.animation(animation)?.$field.remove(index)?;
                state.update_period(set.timing.rate);
                Ok(())
            })
        }
    };
}
channel!(
    scale,
    Vec3,
    num_scale,
    scales,
    get_scale,
    set_scale,
    remove_scale
);
channel!(
    rotation,
    Quat,
    num_rotation,
    rotations,
    get_rotation,
    set_rotation,
    remove_rotation
);
channel!(
    translation,
    Vec3,
    num_translation,
    translations,
    get_translation,
    set_translation,
    remove_translation
);

unsafe extern "win64" fn num_callbacks(this: Interface) -> u32 {
    object(this).map_or(0, |set| set.lock().callbacks.values.len() as u32)
}

unsafe extern "win64" fn callbacks(this: Interface, out: *mut Key<usize>) -> HRESULT {
    with_state(this, |_, state| state.callbacks.get(None, out))
}

unsafe extern "win64" fn get_callback_key(
    this: Interface,
    index: u32,
    out: *mut Key<usize>,
) -> HRESULT {
    with_state(this, |_, state| state.callbacks.get(Some(index), out))
}

unsafe extern "win64" fn set_callback_key(
    this: Interface,
    index: u32,
    key: *const Key<usize>,
) -> HRESULT {
    with_state(this, |set, state| {
        state.callbacks.set(index, key, set.timing)?;
        state.update_period(set.timing.rate);
        Ok(())
    })
}

#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn register_animation(
    this: Interface,
    name: *const u8,
    num_scale: u32,
    num_rotation: u32,
    num_translation: u32,
    scale: *const Key<Vec3>,
    rotation: *const Key<Quat>,
    translation: *const Key<Vec3>,
    index: *mut u32,
) -> HRESULT {
    with_state(this, |set, state| {
        if !index.is_null() {
            check(index, 1, true)?;
        }
        if state.animations.len() >= set.capacity as usize {
            return Err(D3DERR_INVALIDCALL);
        }
        let name = copy_name(name)?;
        if state.animations.iter().any(|a| a.name == name) {
            return Err(D3DERR_INVALIDCALL);
        }
        let animation = Animation {
            spline: false,
            name,
            scale: Keys::copy_from(scale, num_scale, set.timing)?,
            rotation: Keys::copy_from(rotation, num_rotation, set.timing)?,
            translation: Keys::copy_from(translation, num_translation, set.timing)?,
        };
        state.animations.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        let i = state.animations.len();
        state.animations.push(animation);
        state.update_period(set.timing.rate);
        if !index.is_null() {
            index.write_unaligned(i as u32);
        }
        Ok(())
    })
}

unsafe extern "win64" fn compress(
    this: Interface,
    flags: u32,
    lossiness: f32,
    root: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    let Ok(set) = object(this) else {
        return D3DERR_INVALIDCALL;
    };
    if check(out, 1, true).is_err() {
        return D3DERR_INVALIDCALL;
    }
    out.write_unaligned(null_mut());
    if !lossiness.is_finite() {
        crate::report_boundary_nan(
            "ID3DXKeyframedAnimationSet::Compress",
            0,
            0,
            "non-finite compression ratio",
        );
        return D3DERR_INVALIDCALL;
    }
    if flags != 0 || !(0.0..=1.0).contains(&lossiness) {
        return D3DERR_INVALIDCALL;
    }
    let frames = match super::frame::validate_transforms(root) {
        Ok(count) => count,
        Err(hr) => return hr,
    };
    // The documented X-file CompressedAnimationSet template wraps an
    // opaque DWORD stream. A raw serialization of SRT keys is not a
    // compatible stream. Keep the Wine COM error until a codec is verified.
    let tracks = set.lock().animations.len();
    log::warn!("ID3DXKeyframedAnimationSet::Compress lacks a D3DX compressed animation encoder (lossiness {lossiness}, {tracks} animations, {frames} frames)");
    E_NOTIMPL
}
crate::win64_bridge!(fn compress(Interface, u32, f32, *mut c_void, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn unregister_animation(this: Interface, index: u32) -> HRESULT {
    with_state(this, |set, state| {
        if index as usize >= state.animations.len() {
            return Err(D3DERR_INVALIDCALL);
        }
        state.animations.remove(index as usize);
        state.update_period(set.timing.rate);
        Ok(())
    })
}

fn vtable() -> *const usize {
    static TABLE: OnceLock<[usize; 35]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        name_iid(IID_SET, "ID3DXAnimationSet");
        name_iid(IID_KEYFRAMED, "ID3DXKeyframedAnimationSet");
        [
            query as *const () as usize,
            com_add_ref::<AnimationSet> as *const () as usize,
            com_release::<AnimationSet> as *const () as usize,
            get_name as *const () as usize,
            get_period as *const () as usize,
            crate::bridge_entry!(get_periodic_position) as usize,
            num_animations as *const () as usize,
            name_by_index as *const () as usize,
            index_by_name as *const () as usize,
            crate::bridge_entry!(get_srt) as usize,
            crate::bridge_entry!(get_callback) as usize,
            playback_type as *const () as usize,
            ticks_per_second as *const () as usize,
            num_scale as *const () as usize,
            scales as *const () as usize,
            get_scale as *const () as usize,
            set_scale as *const () as usize,
            num_rotation as *const () as usize,
            rotations as *const () as usize,
            get_rotation as *const () as usize,
            set_rotation as *const () as usize,
            num_translation as *const () as usize,
            translations as *const () as usize,
            get_translation as *const () as usize,
            set_translation as *const () as usize,
            num_callbacks as *const () as usize,
            callbacks as *const () as usize,
            get_callback_key as *const () as usize,
            set_callback_key as *const () as usize,
            remove_scale as *const () as usize,
            remove_rotation as *const () as usize,
            remove_translation as *const () as usize,
            register_animation as *const () as usize,
            crate::bridge_entry!(compress) as usize,
            unregister_animation as *const () as usize,
        ]
    })
}

pub(super) unsafe extern "win64" fn create_keyframes(
    name: *const u8,
    rate: f64,
    playback: u32,
    capacity: u32,
    callback_count: u32,
    callback_keys: *const c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if check(out, 1, true).is_err() {
        return D3DERR_INVALIDCALL;
    }
    out.write_unaligned(null_mut());
    if !rate.is_finite() {
        crate::report_boundary_nan(
            "D3DXCreateKeyframedAnimationSet",
            0,
            0,
            "non-finite tick rate",
        );
        return D3DERR_INVALIDCALL;
    }
    if capacity == 0 || rate <= 0.0 || playback > PINGPONG {
        return D3DERR_INVALIDCALL;
    }
    let name = match copy_name(name) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    let timing = Timing { rate, playback };
    let callbacks = match Keys::copy_from(callback_keys.cast(), callback_count, timing) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    let period = callbacks.last_tick() as f64 / rate;
    let set = AnimationSet {
        name,
        timing,
        capacity,
        state: Mutex::new(State {
            animations: Vec::new(),
            callbacks,
            period,
        }),
    };
    out.write_unaligned(ComObj::new(vtable(), set).cast());
    S_OK
}
crate::win64_bridge!(fn create_keyframes(*const u8, f64, u32, u32, u32, *const c_void, *mut *mut c_void) -> HRESULT);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::IID_IUnknown;
    use crate::types::E_NOINTERFACE;

    unsafe fn make(playback: u32, callbacks: &[Key<usize>]) -> Interface {
        let mut out = null_mut();
        assert_eq!(
            create_keyframes(
                b"clip\0".as_ptr(),
                5.0,
                playback,
                2,
                callbacks.len() as u32,
                callbacks.as_ptr().cast(),
                &mut out,
            ),
            S_OK
        );
        out.cast()
    }

    fn point(time: f32, x: f32) -> Key<Vec3> {
        Key {
            time,
            value: Vec3 { x, y: 2.0, z: -5.0 },
        }
    }

    #[test]
    fn keyframes_export_is_bridged_across_versions() {
        for version in 24..=43 {
            assert_eq!(
                crate::lookup(
                    &format!("d3dx9_{version}.dll"),
                    "D3DXCreateKeyframedAnimationSet"
                ),
                Some(crate::bridge_entry!(create_keyframes)),
            );
        }
    }

    #[test]
    fn factory_owns_names_and_keys_and_exposes_the_inheritance_chain() {
        unsafe {
            let mut name = *b"\xffSet\0";
            let mut callback = Key {
                time: 15.0,
                value: 0x1234_0000_aabb_ccddusize,
            };
            let mut data = [0xabu8; 10];
            let out = data.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                create_keyframes(name.as_ptr(), 5.0, LOOP, 0, 0, null(), out),
                D3DERR_INVALIDCALL
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!(
                create_keyframes(name.as_ptr(), 5.0, LOOP, 1, 1, null(), out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                create_keyframes(name.as_ptr(), 0.0, LOOP, 1, 0, null(), out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                create_keyframes(name.as_ptr(), 5.0, 3, 1, 0, null(), out),
                D3DERR_INVALIDCALL
            );
            #[cfg(target_arch = "aarch64")]
            let hr = create_keyframes::bridge(
                name.as_ptr() as u64,
                0xdead,
                1 << 32,
                (1 << 32) | 10,
                (1 << 32) | 1,
                addr_of!(callback) as u64,
                out as u64,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                f64::NAN,
                5.0,
                0.0,
                0.0,
            );
            #[cfg(not(target_arch = "aarch64"))]
            let hr = create_keyframes(
                name.as_ptr(),
                5.0,
                LOOP,
                10,
                1,
                addr_of!(callback).cast(),
                out,
            );
            assert_eq!(hr, S_OK);
            let this = out.read_unaligned().cast::<ComObj<AnimationSet>>();
            assert_eq!((data[0], data[9]), (0xab, 0xab));
            name.fill(0);
            callback.value = 0;
            assert_eq!(name_bytes(get_name(this)).unwrap(), Some(&b"\xffSet"[..]));
            assert_eq!(num_animations(this), 0);
            assert_eq!(playback_type(this), LOOP);
            assert_eq!(ticks_per_second(this), 5.0);
            assert_eq!(num_callbacks(this), 1);
            let mut buffer = [0xabu8; 18];
            let key = buffer.as_mut_ptr().add(1).cast::<Key<usize>>();
            assert_eq!(callbacks(this, key), S_OK);
            assert_eq!(key.read_unaligned().value, 0x1234_0000_aabb_ccdd);
            assert_eq!(&buffer[5..9], &[0xab; 4]);
            assert_eq!((buffer[0], buffer[17]), (0xab, 0xab));
            assert_eq!(get_callback_key(this, 0, &mut callback), S_OK);
            assert_eq!(callback.value, 0x1234_0000_aabb_ccdd);
            let vtbl = this.cast::<*const usize>().read_unaligned();
            let release: unsafe extern "win64" fn(Interface) -> u32 =
                std::mem::transmute(vtbl.add(2).read_unaligned());
            for iid in [IID_IUnknown, IID_SET, IID_KEYFRAMED] {
                assert_eq!(query(this, &iid, out), S_OK);
                assert_eq!(out.read_unaligned(), this.cast());
                assert_eq!(release(this), 1);
            }
            assert_eq!(query(this, &Guid::default(), out), E_NOINTERFACE);
            assert!(out.read_unaligned().is_null());
            assert_eq!(compress(this, 1, 0.5, null_mut(), out), D3DERR_INVALIDCALL);
            assert_eq!(compress(this, 0, 2.0, null_mut(), out), D3DERR_INVALIDCALL);
            assert_eq!(compress(this, 0, 0.5, null_mut(), out), E_NOTIMPL);
            assert!(out.read_unaligned().is_null());
            assert_eq!(release(this), 0);
        }
    }

    #[test]
    fn compression_validates_hierarchy_and_never_publishes_an_invalid_block() {
        unsafe {
            let set = make(LOOP, &[]);
            let mut frame = [0u8; 98];
            let root = frame.as_mut_ptr().add(1);
            let name = b"root\0";
            root.cast::<*const u8>().write_unaligned(name.as_ptr());
            let mut out = 1usize as *mut c_void;
            assert_eq!(compress(set, 0, 0., root.cast(), &mut out), E_NOTIMPL);
            assert!(out.is_null());
            root.add(88).cast::<*mut u8>().write_unaligned(root);
            out = 1usize as *mut c_void;
            assert_eq!(
                compress(set, 0, 1., root.cast(), &mut out),
                D3DERR_INVALIDCALL
            );
            assert!(out.is_null());
            root.add(88).cast::<*mut u8>().write_unaligned(null_mut());
            root.add(8).cast::<f32>().write_unaligned(f32::NAN);
            assert_eq!(
                compress(set, 0, 0.25, root.cast(), &mut out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                compress(set, 0, 0.25, 1usize as *mut c_void, &mut out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                compress(set, 0, -0.01, null_mut(), &mut out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                compress(set, 0, 0.5, null_mut(), null_mut()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(num_animations(set), 0);
            assert_eq!(com_release(set), 0);
        }
    }

    #[test]
    fn unrepresentable_key_times_fail_without_changing_the_set() {
        unsafe {
            let mut out = null_mut();
            let key = Key {
                time: 1.0,
                value: 123usize,
            };
            let slow = f64::MIN_POSITIVE / 3.0;
            assert_eq!(
                create_keyframes(
                    b"long\0".as_ptr(),
                    slow,
                    PINGPONG,
                    1,
                    1,
                    addr_of!(key).cast(),
                    &mut out
                ),
                D3DERR_INVALIDCALL
            );
            assert!(out.is_null());
            assert_eq!(
                create_keyframes(
                    b"long\0".as_ptr(),
                    slow,
                    ONCE,
                    1,
                    1,
                    addr_of!(key).cast(),
                    &mut out
                ),
                S_OK
            );
            let this = out.cast::<ComObj<AnimationSet>>();
            assert_eq!(get_period(this), 1.0 / slow);
            let overflow = Key {
                time: 2.0,
                value: 456usize,
            };
            assert_eq!(set_callback_key(this, 0, &overflow), D3DERR_INVALIDCALL);
            let mut current = overflow;
            assert_eq!(get_callback_key(this, 0, &mut current), S_OK);
            assert_eq!(current, key);
            assert_eq!(
                register_animation(
                    this,
                    b"bone\0".as_ptr(),
                    1,
                    0,
                    0,
                    &point(2.0, 1.0),
                    null(),
                    null(),
                    null_mut()
                ),
                D3DERR_INVALIDCALL
            );
            assert_eq!(num_animations(this), 0);
            assert_eq!(com_release(this), 0);
        }
    }

    #[test]
    fn register_and_interpolate_unaligned_srt_keys() {
        unsafe {
            let this = make(LOOP, &[]);
            let rotations_in = [
                Key {
                    time: 0.0,
                    value: Quat {
                        w: 1.0,
                        ..Quat::default()
                    },
                },
                Key {
                    time: 10.0,
                    value: Quat {
                        z: 1.0,
                        ..Quat::default()
                    },
                },
            ];
            let mut storage = [0xabu8; 34];
            let translations_in = storage.as_mut_ptr().add(1).cast::<Key<Vec3>>();
            translations_in.write_unaligned(point(0.0, 1.0));
            translations_in.add(1).write_unaligned(point(10.0, 9.0));
            let mut index = [0xabu8; 6];
            let out = index.as_mut_ptr().add(1).cast::<u32>();
            let mut name = *b"bone\0";
            let register: unsafe extern "win64" fn(
                Interface,
                *const u8,
                u32,
                u32,
                u32,
                *const Key<Vec3>,
                *const Key<Quat>,
                *const Key<Vec3>,
                *mut u32,
            ) -> HRESULT = std::mem::transmute(vtable().add(32).read_unaligned());
            assert_eq!(
                register(
                    this,
                    name.as_ptr(),
                    0,
                    2,
                    2,
                    null(),
                    rotations_in.as_ptr(),
                    translations_in,
                    out
                ),
                S_OK
            );
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!((index[0], index[5]), (0xab, 0xab));
            name.fill(0);
            storage.fill(0xab);
            assert_eq!(num_animations(this), 1);
            assert_eq!(get_period(this), 2.0);
            assert_eq!(num_scale(this, 0), 0);
            assert_eq!(num_rotation(this, 0), 2);
            assert_eq!(num_translation(this, 0), 2);
            let mut ptr = null();
            assert_eq!(name_by_index(this, 0, &mut ptr), S_OK);
            assert_eq!(name_bytes(ptr).unwrap(), Some(&b"bone"[..]));
            assert_eq!(
                index_by_name(this, b"unknown\0".as_ptr(), out),
                D3DERR_NOTFOUND
            );
            assert_eq!(index_by_name(this, ptr, out), S_OK);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(translations(this, 0, translations_in), S_OK);
            assert_eq!(translations_in.read_unaligned(), point(0.0, 1.0));
            assert_eq!(translations_in.add(1).read_unaligned(), point(10.0, 9.0));
            let (mut scale, mut rotation, mut translation) =
                (Vec3::default(), Quat::default(), Vec3::default());
            #[cfg(target_arch = "aarch64")]
            let hr = get_srt::bridge(
                this as u64,
                u64::MAX,
                1 << 32,
                addr_of_mut!(scale) as u64,
                addr_of_mut!(rotation) as u64,
                addr_of_mut!(translation) as u64,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                f64::NAN,
                1.0,
                0.0,
                0.0,
            );
            #[cfg(not(target_arch = "aarch64"))]
            let hr = get_srt(this, 1.0, 0, &mut scale, &mut rotation, &mut translation);
            assert_eq!(hr, S_OK);
            assert_eq!(
                scale,
                Vec3 {
                    x: 1.0,
                    y: 1.0,
                    z: 1.0
                }
            );
            assert_eq!(translation, point(0.0, 5.0).value);
            let half = std::f32::consts::FRAC_1_SQRT_2;
            assert!((rotation.z - half).abs() < 1e-6 && (rotation.w - half).abs() < 1e-6);
            assert_eq!(
                get_srt(this, 1.0, 9, &mut scale, &mut rotation, &mut translation),
                D3DERR_INVALIDCALL
            );
            assert_eq!(translation, point(0.0, 5.0).value);
            assert_eq!(
                register(this, ptr, 1, 0, 0, &point(0.0, 2.0), null(), null(), out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                register(
                    this,
                    b"second\0".as_ptr(),
                    1,
                    0,
                    0,
                    &point(0.0, 2.0),
                    null(),
                    null(),
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(
                register(
                    this,
                    b"full\0".as_ptr(),
                    1,
                    0,
                    0,
                    &point(0.0, 2.0),
                    null(),
                    null(),
                    out
                ),
                D3DERR_INVALIDCALL
            );
            assert_eq!(num_animations(this), 2);
            assert_eq!(set_translation(this, 0, 0, &point(20.0, 15.0)), S_OK);
            assert_eq!(
                set_translation(this, 0, 0, &point(f32::NAN, 4.0)),
                D3DERR_INVALIDCALL
            );
            assert_eq!(get_period(this), 4.0);
            assert_eq!(
                get_srt(this, 3.0, 0, &mut scale, &mut rotation, &mut translation),
                S_OK
            );
            assert_eq!(translation.x, 12.0);
            assert_eq!(get_translation(this, 0, 0, translations_in), S_OK);
            assert_eq!(translations_in.read_unaligned(), point(20.0, 15.0));
            assert_eq!(remove_translation(this, 0, 0), S_OK);
            assert_eq!(remove_translation(this, 0, 1), D3DERR_INVALIDCALL);
            assert_eq!(get_period(this), 2.0);
            assert_eq!(unregister_animation(this, 0), S_OK);
            assert_eq!(index_by_name(this, b"second\0".as_ptr(), out), S_OK);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(get_period(this), 0.0);
            assert_eq!(unregister_animation(this, 1), D3DERR_INVALIDCALL);
            assert_eq!(com_release(this), 0);
        }
    }

    #[test]
    fn non_binary_callback_times_do_not_repeat_the_same_crossing() {
        unsafe {
            let mut set = null_mut();
            let key = Key {
                time: 1.0,
                value: 321usize,
            };
            assert_eq!(
                create_keyframes(
                    b"loop\0".as_ptr(),
                    3.0,
                    LOOP,
                    1,
                    1,
                    addr_of!(key).cast(),
                    &mut set
                ),
                S_OK
            );
            let this = set.cast::<ComObj<AnimationSet>>();
            assert_eq!(
                register_animation(
                    this,
                    b"bone\0".as_ptr(),
                    0,
                    0,
                    1,
                    null(),
                    null(),
                    &point(3.0, 1.0),
                    null_mut()
                ),
                S_OK
            );
            for reverse in [false, true] {
                let flags = EXCLUDE_INITIAL | if reverse { SEARCH_BEHIND } else { 0 };
                let mut position = 0.0;
                let mut data = null_mut();
                for n in 0..12 {
                    assert_eq!(
                        get_callback(this, position, flags, &mut position, &mut data),
                        S_OK
                    );
                    let cycle = if reverse { -1 - n } else { n };
                    assert!(
                        (position - (cycle as f64 + 1.0 / 3.0)).abs() < 1e-13,
                        "cycle {cycle} returned {position}"
                    );
                    assert_eq!(data as usize, 321);
                }
            }
            assert_eq!(com_release(this), 0);
        }
    }
    #[test]
    fn callback_search_respects_direction_wrap_reflection_and_exclusion() {
        unsafe {
            for mode in [LOOP, ONCE, PINGPONG] {
                let this = make(
                    mode,
                    &[
                        Key {
                            time: 5.0,
                            value: 11,
                        },
                        Key {
                            time: 15.0,
                            value: 33,
                        },
                    ],
                );
                assert_eq!(
                    register_animation(
                        this,
                        b"joint\0".as_ptr(),
                        0,
                        0,
                        1,
                        null(),
                        null(),
                        &point(20.0, 1.0),
                        null_mut()
                    ),
                    S_OK
                );
                assert_eq!(get_period(this), 4.0);
                let mut at = -9.0;
                let mut opaque = null_mut();
                for (start, flags, time, id) in [
                    (1.0, 0, 1.0, 11),
                    (1.0, EXCLUDE_INITIAL, 3.0, 33),
                    (3.0, EXCLUDE_INITIAL | SEARCH_BEHIND, 1.0, 11),
                    (3.5, SEARCH_BEHIND, 3.0, 33),
                ] {
                    assert_eq!(get_callback(this, start, flags, &mut at, &mut opaque), S_OK);
                    assert_eq!((at, opaque as usize), (time, id));
                }
                assert_eq!(
                    get_callback(this, 0.0, 4, &mut at, &mut opaque),
                    D3DERR_INVALIDCALL
                );
                let hr = get_callback(this, 3.5, 0, &mut at, &mut opaque);
                if mode == ONCE {
                    assert_eq!(hr, D3DERR_NOTFOUND);
                    assert_eq!(get_periodic_position(this, 5.0), 4.0);
                    assert_eq!(get_periodic_position(this, -1.0), 0.0);
                } else {
                    assert_eq!(hr, S_OK);
                    assert_eq!(
                        (at, opaque as usize),
                        (5.0, if mode == LOOP { 11 } else { 33 })
                    );
                    assert_eq!(
                        get_periodic_position(this, 5.0),
                        if mode == LOOP { 1.0 } else { 3.0 }
                    );
                    assert_eq!(
                        get_callback(this, 0.0, SEARCH_BEHIND, &mut at, &mut opaque),
                        S_OK
                    );
                    assert_eq!(
                        (at, opaque as usize),
                        (-1.0, if mode == LOOP { 33 } else { 11 })
                    );
                }
                assert_eq!(
                    set_callback_key(
                        this,
                        0,
                        &Key {
                            time: 2.5,
                            value: 0x1234
                        }
                    ),
                    S_OK
                );
                assert_eq!(get_callback(this, 0.0, 0, &mut at, &mut opaque), S_OK);
                assert_eq!((at, opaque as usize), (0.5, 0x1234));
                assert_eq!(com_release(this), 0);
            }
        }
    }
}
