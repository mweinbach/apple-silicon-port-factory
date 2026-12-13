// SPDX-License-Identifier: LGPL-2.1-or-later
// Factory and interface adapted from Wine 12.0-rc2 dlls/d3dx9_36/animation.c
// (C) 2015 Christian Costa, include/d3dx9anim.h (C) 2011 Dylan Smith.
// See LICENSE-LGPL-2.1.
//! CPU controller for this module's keyframed animation sets. The mixer,
//! event scheduler and callbacks follow the Direct3D 9 ID3DXAnimationController
//! and D3DXTRANSITION_TYPE documentation. Wine only implements the factory,
//! IUnknown and capacity queries. Foreign sets are rejected before retention.

use super::{
    checked_method, checked_range as check,
    frame::name_bytes,
    keyframes::{CallbackCursor, NativeSet, Srt},
    math, D3DERR_INVALIDCALL, D3DXMATRIX as Matrix, D3DXQUATERNION as Quat, D3DXVECTOR3 as Vec3,
};
use crate::com::{
    com_add_ref, com_release, guid, name_iid, qi_helper, register_vtable_once, ComObj, Guid,
};
use crate::misc::d3d9::D3DERR_NOTFOUND;
use crate::types::{E_FAIL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{addr_of_mut, null_mut};
use std::sync::{Mutex, MutexGuard, OnceLock};

const IID_CONTROLLER: Guid = guid("ac8948ec-f86d-43e2-96de-31fc35f96d9e");
const SPEED: u32 = 0;
const WEIGHT: u32 = 1;
const POSITION: u32 = 2;
const ENABLE: u32 = 3;
const PRIORITY_BLEND: u32 = 4;
const LINEAR: u32 = 0;
const EASE: u32 = 1;

type ControllerResult<T> = Result<T, HRESULT>;
type Interface = *mut ComObj<Controller>;

fn finite(value: f64) -> bool {
    if !value.is_finite() {
        crate::report_boundary_nan(
            "ID3DXAnimationController",
            0,
            0,
            "non-finite animation value",
        );
        return false;
    }
    true
}

fn copied<T: Clone>(src: &[T]) -> ControllerResult<Vec<T>> {
    let mut copy = Vec::new();
    copy.try_reserve_exact(src.len())
        .map_err(|_| E_OUTOFMEMORY)?;
    copy.extend_from_slice(src);
    Ok(copy)
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct TrackDesc {
    priority: u32,
    weight: f32,
    speed: f32,
    position: f64,
    enabled: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EventDesc {
    kind: u32,
    track: u32,
    start: f64,
    duration: f64,
    transition: u32,
    value: u64,
}

const _: () = {
    assert!(size_of::<TrackDesc>() == 32);
    assert!(offset_of!(TrackDesc, position) == 16);
    assert!(offset_of!(TrackDesc, enabled) == 24);
    assert!(size_of::<EventDesc>() == 40);
    assert!(offset_of!(EventDesc, value) == 32);
};

impl TrackDesc {
    fn new(index: u32) -> Self {
        // The ordinary single-track playback path uses track zero at unit
        // speed and weight. Secondary tracks need explicit enabling.
        Self {
            priority: 0,
            weight: 1.0,
            speed: 1.0,
            position: 0.0,
            enabled: i32::from(index == 0),
        }
    }

    fn valid(&self) -> bool {
        self.priority <= 1
            && finite(self.weight as f64)
            && self.weight >= 0.0
            && finite(self.speed as f64)
            && finite(self.position)
    }

    unsafe fn write(self, out: *mut TrackDesc) {
        addr_of_mut!((*out).priority).write_unaligned(self.priority);
        addr_of_mut!((*out).weight).write_unaligned(self.weight);
        addr_of_mut!((*out).speed).write_unaligned(self.speed);
        addr_of_mut!((*out).position).write_unaligned(self.position);
        addr_of_mut!((*out).enabled).write_unaligned(self.enabled);
    }
}

#[derive(Clone)]
struct Track {
    index: u32,
    desc: TrackDesc,
    set: Option<NativeSet>,
    origin: Option<Origin>,
}

#[derive(Clone, Copy)]
struct Event {
    handle: u32,
    kind: u32,
    track: u32,
    start: f64,
    duration: f64,
    transition: u32,
    target: f64,
    // Capture the initial scalar once, when the event becomes current.
    from: Option<f64>,
}

impl Event {
    fn new(kind: u32, track: u32, target: f64, start: f64, duration: f64, transition: u32) -> Self {
        Self {
            handle: 0,
            kind,
            track,
            start,
            duration,
            transition,
            target,
            from: None,
        }
    }

    fn end(self) -> f64 {
        self.start + self.duration
    }

    fn valid(self) -> bool {
        finite(self.start)
            && finite(self.duration)
            && self.duration >= 0.0
            && finite(self.end())
            && (self.duration == 0.0 || self.end() > self.start)
            && self.transition <= EASE
            && finite(self.target)
            && match self.kind {
                WEIGHT => self.target >= 0.0,
                PRIORITY_BLEND => (0.0..=1.0).contains(&self.target),
                _ => true,
            }
    }

    fn value(self, time: f64) -> f64 {
        if time >= self.end() {
            return self.target;
        }
        let from = self.from.unwrap_or(self.target);
        let mut t = (time - self.start) / self.duration;
        if self.transition == EASE {
            t = t * t * (3.0 - 2.0 * t);
        }
        from + (self.target - from) * t
    }

    fn apply(&mut self, time: f64, scalar: &mut f32) {
        self.from.get_or_insert(*scalar as f64);
        *scalar = self.value(time) as f32;
    }

    unsafe fn write(self, out: *mut EventDesc) {
        addr_of_mut!((*out).kind).write_unaligned(self.kind);
        addr_of_mut!((*out).track).write_unaligned(self.track);
        addr_of_mut!((*out).start).write_unaligned(self.start);
        addr_of_mut!((*out).duration).write_unaligned(self.duration);
        addr_of_mut!((*out).transition).write_unaligned(self.transition);
        let value = addr_of_mut!((*out).value);
        match self.kind {
            POSITION => value.cast::<f64>().write_unaligned(self.target),
            ENABLE => value.cast::<i32>().write_unaligned(self.target as i32),
            _ => value.cast::<f32>().write_unaligned(self.target as f32),
        }
    }
}

// Integrate from a stable origin until a speed change, seek or pause. If
// each AdvanceTime used the previous rounded position as a new origin,
// dividing a ramp into frames could miss a key exactly at the end.
#[derive(Clone, Copy)]
struct Origin {
    time: f64,
    position: f64,
    event: u32,
}

// One continuous segment of a track, bounded by event starts and ends.
// The speed is either constant or a linear/cubic ramp over this interval.
#[derive(Clone, Copy)]
struct Motion {
    origin: Origin,
    start: f64,
    end: f64,
    from: f64,
    speed: f64,
    ramp: Option<Event>,
}

impl Motion {
    fn speed_at(self, t: f64) -> f64 {
        self.ramp.map_or(self.speed, |event| event.value(t))
    }

    fn position(self, t: f64) -> f64 {
        let start = self.origin.time;
        let dt = t - start;
        let mean = match self.ramp {
            None => self.speed,
            Some(event) if event.transition == LINEAR => {
                (self.speed_at(start) + self.speed_at(t)) * 0.5
            }
            // Simpson's rule is exact for the cubic D3DX ease transition.
            Some(_) => {
                (self.speed_at(start) + 4.0 * self.speed_at(start + dt * 0.5) + self.speed_at(t))
                    / 6.0
            }
        };
        self.origin.position + dt * mean
    }

    fn bisect(self, before: impl Fn(f64) -> bool) -> f64 {
        let (mut lo, mut hi) = (self.start, self.end);
        for _ in 0..56 {
            let mid = lo + (hi - lo) * 0.5;
            if mid == lo || mid == hi {
                break;
            }
            if before(mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        hi
    }

    fn time_at(self, position: f64) -> f64 {
        if self.ramp.is_none() {
            return self.origin.time + (position - self.origin.position) / self.speed;
        }
        let forward = position > self.from;
        self.bisect(|t| {
            if forward {
                self.position(t) < position
            } else {
                self.position(t) > position
            }
        })
    }

    fn callbacks(
        self,
        set: &NativeSet,
        track: u32,
        pending: &mut BinaryHeap<Pending>,
    ) -> ControllerResult<()> {
        let bound = self.position(self.end);
        let before = self.speed_at(self.start);
        let after = self.speed_at(self.end);
        if before * after < 0.0 {
            // A speed reversal can cross the same key twice in a single step.
            let turn = self.bisect(|t| self.speed_at(t) * before > 0.0);
            let apex = self.position(turn);
            if !finite(apex) {
                return Err(D3DERR_INVALIDCALL);
            }
            Self { end: turn, ..self }.queue(set, track, apex, pending)?;
            Self {
                start: turn,
                from: apex,
                ..self
            }
            .queue(set, track, bound, pending)
        } else {
            self.queue(set, track, bound, pending)
        }
    }

    fn queue(
        self,
        set: &NativeSet,
        track: u32,
        bound: f64,
        pending: &mut BinaryHeap<Pending>,
    ) -> ControllerResult<()> {
        if self.from == bound {
            return Ok(());
        }
        set.callbacks(self.from, bound, |cursor, data| {
            pending.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            let order = pending.len();
            pending.push(Pending {
                due: self.time_at(cursor.at),
                motion: self,
                bound,
                cursor,
                data,
                track,
                order,
            });
            Ok(())
        })
    }
}

// Store just one cursor per key and phase, even across many repeated periods.
// Sort by global time, then by track and original callback order for ties.
struct Pending {
    motion: Motion,
    bound: f64,
    cursor: CallbackCursor,
    due: f64,
    data: usize,
    track: u32,
    order: usize,
}

impl Ord for Pending {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .due
            .total_cmp(&self.due)
            .then(other.track.cmp(&self.track))
            .then(other.order.cmp(&self.order))
    }
}
impl PartialOrd for Pending {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for Pending {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Pending {}

impl Pending {
    unsafe fn dispatch(
        mut queue: BinaryHeap<Self>,
        handler: *mut c_void,
        method: usize,
    ) -> HRESULT {
        while let Some(mut item) = queue.pop() {
            let hr = crate::call_guest8(
                method,
                handler as u64,
                item.track as u64,
                item.data as u64,
                0,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            if hr < 0 {
                return hr;
            }
            match item.cursor.advance(item.bound) {
                Ok(true) => {
                    item.due = item.motion.time_at(item.cursor.at);
                    queue.push(item);
                }
                Ok(false) => (),
                Err(hr) => return hr,
            }
        }
        S_OK
    }
}

#[derive(Default)]
struct Playback {
    time: f64,
    blend: f32,
    tracks: Vec<Track>,
    events: Vec<Event>,
    last_handle: u32,
}

impl Playback {
    fn copy(&self) -> ControllerResult<Self> {
        Ok(Self {
            time: self.time,
            blend: self.blend,
            tracks: copied(&self.tracks)?,
            events: copied(&self.events)?,
            last_handle: self.last_handle,
        })
    }

    fn track(&self, index: u32) -> Option<&Track> {
        self.tracks
            .binary_search_by_key(&index, |track| track.index)
            .ok()
            .map(|i| &self.tracks[i])
    }

    // Sparse storage avoids allocating an unchecked guest-provided maximum.
    fn track_mut(&mut self, index: u32) -> ControllerResult<&mut Track> {
        let i = match self
            .tracks
            .binary_search_by_key(&index, |track| track.index)
        {
            Ok(i) => i,
            Err(i) => {
                self.tracks.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
                self.tracks.insert(
                    i,
                    Track {
                        index,
                        origin: None,
                        set: None,
                        desc: TrackDesc::new(index),
                    },
                );
                i
            }
        };
        Ok(&mut self.tracks[i])
    }

    fn schedule(&mut self, mut new: Event, limit: u32) -> ControllerResult<u32> {
        if self.events.len() >= limit as usize || !new.valid() || new.start < self.time {
            return Err(D3DERR_INVALIDCALL);
        }
        // Reject ambiguous concurrent writes to one property. Adjacent ramps
        // and independent events on the same track can share a boundary.
        if self.events.iter().any(|e| {
            e.kind == new.kind
                && e.track == new.track
                && (e.start == new.start || (new.start < e.end() && e.start < new.end()))
        }) {
            return Err(D3DERR_INVALIDCALL);
        }
        self.events.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        if new.kind != PRIORITY_BLEND {
            self.track_mut(new.track)?;
        }
        let mut handle = self.last_handle;
        loop {
            handle = handle.wrapping_add(1).max(1);
            if self.events.iter().all(|e| e.handle != handle) {
                break;
            }
        }
        self.last_handle = handle;
        new.handle = handle;
        let i = self.events.partition_point(|e| e.start <= new.start);
        self.events.insert(i, new);
        Ok(handle)
    }

    fn apply_due(&mut self) -> ControllerResult<()> {
        for e in self.events.iter_mut().take_while(|e| e.start <= self.time) {
            if e.kind == PRIORITY_BLEND {
                e.apply(self.time, &mut self.blend);
                continue;
            }
            let index = self
                .tracks
                .binary_search_by_key(&e.track, |track| track.index)
                .map_err(|_| D3DERR_INVALIDCALL)?;
            let track = &mut self.tracks[index];
            if matches!(e.kind, POSITION | ENABLE) || (e.kind == SPEED && e.from.is_none()) {
                track.origin = None;
            }
            let desc = &mut track.desc;
            match e.kind {
                SPEED => e.apply(self.time, &mut desc.speed),
                WEIGHT => e.apply(self.time, &mut desc.weight),
                POSITION => desc.position = e.target,
                ENABLE => desc.enabled = e.target as i32,
                _ => return Err(D3DERR_INVALIDCALL),
            }
        }
        self.events.retain(|e| e.end() > self.time);
        Ok(())
    }

    fn advance(&mut self, delta: f64, callbacks: bool) -> ControllerResult<BinaryHeap<Pending>> {
        let target = self.time + delta;
        if !finite(target) || delta < 0.0 {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut pending = BinaryHeap::new();
        loop {
            self.apply_due()?;
            if self.time == target {
                return Ok(pending);
            }
            let mut next = target;
            for e in &self.events {
                next = next.min(if e.start > self.time {
                    e.start
                } else {
                    e.end()
                });
            }
            for track in &mut self.tracks {
                let desc = &mut track.desc;
                if desc.enabled == 0 {
                    continue;
                }
                let ramp = self
                    .events
                    .iter()
                    .find(|e| e.kind == SPEED && e.track == track.index && e.from.is_some())
                    .copied();
                let event = ramp.map_or(0, |r| r.handle);
                let origin = track
                    .origin
                    .filter(|origin| origin.event == event)
                    .unwrap_or(Origin {
                        time: self.time,
                        position: desc.position,
                        event,
                    });
                track.origin = Some(origin);
                let motion = Motion {
                    origin,
                    start: self.time,
                    end: next,
                    from: desc.position,
                    speed: desc.speed as f64,
                    ramp,
                };
                desc.position = motion.position(next);
                if !finite(desc.position) {
                    return Err(D3DERR_INVALIDCALL);
                }
                if callbacks {
                    if let Some(set) = track.set.as_ref() {
                        motion.callbacks(set, track.index, &mut pending)?;
                    }
                }
            }
            self.time = next;
        }
    }
}

fn interpolate(a: Srt, b: Srt, t: f32) -> Srt {
    if t <= 0.0 {
        return a;
    }
    if t >= 1.0 {
        return b;
    }
    let mut result = a;
    unsafe {
        math::vec3_lerp(&mut result.scale, &a.scale, &b.scale, t);
        math::quaternion_slerp(&mut result.rotation, &a.rotation, &b.rotation, t);
        math::vec3_lerp(&mut result.translation, &a.translation, &b.translation, t);
    }
    result
}

#[derive(Clone, Copy)]
struct Pose {
    srt: Srt,
    matrix: Matrix,
}

impl Pose {
    fn new(srt: Srt) -> ControllerResult<Self> {
        let scale = srt.scale;
        let t = srt.translation;
        // D3DX uses row vectors. Apply scale, then rotation, then translation.
        let sr = math::mat_mul_val(
            &math::mat_scaling_val(scale.x, scale.y, scale.z),
            &math::mat_rotation_quaternion_val(srt.rotation),
        );
        let matrix = math::mat_mul_val(&sr, &math::mat_translation_val(t.x, t.y, t.z));
        if !matrix.m.iter().flatten().all(|x| finite(*x as f64)) {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(Self { srt, matrix })
    }
}

#[derive(Default)]
struct Mix {
    groups: [Option<(Srt, f64)>; 2],
    result: Option<Pose>,
}

impl Mix {
    fn add(&mut self, desc: TrackDesc, srt: Srt) {
        let group = &mut self.groups[desc.priority as usize];
        let weight = desc.weight as f64;
        *group = Some(match *group {
            None => (srt, weight),
            Some((old, total)) => {
                let updated = total + weight;
                (interpolate(old, srt, (weight / updated) as f32), updated)
            }
        });
    }

    fn finish(&mut self, blend: f32) -> ControllerResult<()> {
        let srt = match self.groups {
            [Some((low, _)), Some((high, _))] => interpolate(low, high, blend),
            [Some((srt, _)), None] | [None, Some((srt, _))] => srt,
            [None, None] => return Ok(()),
        };
        self.result = Some(Pose::new(srt)?);
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Output {
    matrix: *mut Matrix,
    scale: *mut Vec3,
    rotation: *mut Quat,
    translation: *mut Vec3,
    last: Option<Pose>,
}

impl Output {
    fn validate(self) -> ControllerResult<()> {
        check(self.matrix, usize::from(!self.matrix.is_null()), true)?;
        check(self.scale, usize::from(!self.scale.is_null()), true)?;
        check(self.rotation, usize::from(!self.rotation.is_null()), true)?;
        check(
            self.translation,
            usize::from(!self.translation.is_null()),
            true,
        )
    }

    unsafe fn write(&mut self, pose: Pose) {
        if !self.matrix.is_null() {
            self.matrix.write_unaligned(pose.matrix);
        }
        if !self.scale.is_null() {
            self.scale.write_unaligned(pose.srt.scale);
        }
        if !self.rotation.is_null() {
            self.rotation.write_unaligned(pose.srt.rotation);
        }
        if !self.translation.is_null() {
            self.translation.write_unaligned(pose.srt.translation);
        }
        self.last = Some(pose);
    }
}

#[derive(Default)]
struct Mixer {
    sets: Vec<NativeSet>,
    by_name: HashMap<Vec<u8>, usize>,
    outputs: Vec<Output>,
    playback: Playback,
}

impl Mixer {
    fn copy(&self) -> ControllerResult<Self> {
        let mut by_name = HashMap::new();
        by_name
            .try_reserve(self.by_name.len())
            .map_err(|_| E_OUTOFMEMORY)?;
        for (name, &index) in &self.by_name {
            by_name.insert(copied(name)?, index);
        }
        Ok(Self {
            sets: copied(&self.sets)?,
            by_name,
            outputs: copied(&self.outputs)?,
            playback: self.playback.copy()?,
        })
    }

    unsafe fn register(
        &mut self,
        name: &[u8],
        mut dest: Output,
        limit: u32,
    ) -> ControllerResult<()> {
        dest.validate()?;
        if let Some(&index) = self.by_name.get(name) {
            let old = self.outputs[index];
            if let Some(pose) = old.last {
                dest.write(pose);
            } else if !old.matrix.is_null() && !dest.matrix.is_null() {
                check(old.matrix, 1, false)?;
                std::ptr::copy(
                    old.matrix.cast::<u8>(),
                    dest.matrix.cast::<u8>(),
                    size_of::<Matrix>(),
                );
            }
            self.outputs[index] = dest;
            return Ok(());
        }
        if self.outputs.len() >= limit as usize {
            return Err(D3DERR_INVALIDCALL);
        }
        self.outputs.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        self.by_name.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        self.by_name.insert(copied(name)?, self.outputs.len());
        self.outputs.push(dest);
        Ok(())
    }

    unsafe fn advance(
        &mut self,
        delta: f64,
        callbacks: bool,
    ) -> ControllerResult<BinaryHeap<Pending>> {
        // Stage time, events and output data. A stale guest pointer or a bad
        // interpolation must not leave a skeleton only partially animated.
        let mut playback = self.playback.copy()?;
        let pending = playback.advance(delta, callbacks)?;
        let mut mixes = Vec::new();
        mixes
            .try_reserve_exact(self.outputs.len())
            .map_err(|_| E_OUTOFMEMORY)?;
        mixes.resize_with(self.outputs.len(), Mix::default);
        for track in &playback.tracks {
            let Some(set) = &track.set else {
                continue;
            };
            let desc = track.desc;
            if desc.enabled == 0 || desc.weight == 0.0 {
                continue;
            }
            set.pose(desc.position, |name, srt| {
                if let Some(&index) = self.by_name.get(name) {
                    mixes[index].add(desc, srt);
                }
            })?;
        }
        for (output, mix) in self.outputs.iter().zip(&mut mixes) {
            mix.finish(playback.blend)?;
            if mix.result.is_some() {
                output.validate()?;
            }
        }
        for (output, mix) in self.outputs.iter_mut().zip(mixes) {
            if let Some(pose) = mix.result {
                output.write(pose);
            }
        }
        self.playback = playback;
        Ok(pending)
    }
}

struct Controller {
    max_outputs: u32,
    max_sets: u32,
    max_tracks: u32,
    max_events: u32,
    mixer: Mutex<Mixer>,
}

impl Controller {
    fn lock(&self) -> MutexGuard<'_, Mixer> {
        self.mixer.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn check_track(&self, index: u32) -> ControllerResult<()> {
        if index >= self.max_tracks {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(())
    }

    fn create(outputs: u32, sets: u32, tracks: u32, events: u32, mixer: Mixer) -> *mut c_void {
        let controller = Self {
            max_outputs: outputs,
            max_sets: sets,
            max_tracks: tracks,
            max_events: events,
            mixer: Mutex::new(mixer),
        };
        ComObj::new(vtable(), controller).cast()
    }
}

unsafe fn object<'a>(this: Interface) -> ControllerResult<&'a Controller> {
    if !this.is_aligned() {
        return Err(D3DERR_INVALIDCALL);
    }
    check(this, 1, false)?;
    let obj = ComObj::<Controller>::from_iface(this.cast(), vtable()).ok_or(D3DERR_INVALIDCALL)?;
    Ok(&obj.inner)
}

unsafe fn with_mixer(
    this: Interface,
    action: impl FnOnce(&Controller, &mut Mixer) -> ControllerResult<()>,
) -> HRESULT {
    object(this)
        .and_then(|c| action(c, &mut c.lock()))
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
    qi_helper(this, iid, out, &[IID_CONTROLLER])
}

unsafe extern "win64" fn max_outputs(this: Interface) -> u32 {
    object(this).map_or(0, |c| c.max_outputs)
}
unsafe extern "win64" fn max_sets(this: Interface) -> u32 {
    object(this).map_or(0, |c| c.max_sets)
}
unsafe extern "win64" fn max_tracks(this: Interface) -> u32 {
    object(this).map_or(0, |c| c.max_tracks)
}
unsafe extern "win64" fn max_events(this: Interface) -> u32 {
    object(this).map_or(0, |c| c.max_events)
}

unsafe extern "win64" fn register_output(
    this: Interface,
    name: *const u8,
    matrix: *mut Matrix,
    scale: *mut Vec3,
    rotation: *mut Quat,
    translation: *mut Vec3,
) -> HRESULT {
    with_mixer(this, |c, mixer| {
        let name = name_bytes(name)?.ok_or(D3DERR_INVALIDCALL)?;
        let dest = Output {
            matrix,
            scale,
            rotation,
            translation,
            last: None,
        };
        mixer.register(name, dest, c.max_outputs)
    })
}

unsafe extern "win64" fn register_set(this: Interface, ptr: *mut c_void) -> HRESULT {
    with_mixer(this, |c, mixer| {
        if mixer.sets.len() >= c.max_sets as usize || mixer.sets.iter().any(|s| s.ptr() == ptr) {
            return Err(D3DERR_INVALIDCALL);
        }
        let set = NativeSet::retain(ptr)?;
        mixer.sets.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        mixer.sets.push(set);
        Ok(())
    })
}

unsafe extern "win64" fn unregister_set(this: Interface, ptr: *mut c_void) -> HRESULT {
    with_mixer(this, |_, mixer| {
        if ptr.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        let i = mixer
            .sets
            .iter()
            .position(|s| s.ptr() == ptr)
            .ok_or(D3DERR_NOTFOUND)?;
        mixer.sets.remove(i);
        Ok(())
    })
}

unsafe extern "win64" fn num_sets(this: Interface) -> u32 {
    object(this).map_or(0, |c| c.lock().sets.len() as u32)
}

unsafe fn copy_set(
    this: Interface,
    out: *mut *mut c_void,
    find: impl FnOnce(&Mixer) -> ControllerResult<&NativeSet>,
) -> HRESULT {
    with_mixer(this, |_, mixer| {
        check(out, 1, true)?;
        out.write_unaligned(null_mut());
        out.write_unaligned(find(mixer)?.copy_out());
        Ok(())
    })
}

unsafe extern "win64" fn get_set(this: Interface, index: u32, out: *mut *mut c_void) -> HRESULT {
    copy_set(this, out, |mixer| {
        mixer.sets.get(index as usize).ok_or(D3DERR_INVALIDCALL)
    })
}

unsafe extern "win64" fn get_set_by_name(
    this: Interface,
    name: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    copy_set(this, out, |mixer| {
        let name = name_bytes(name)?.ok_or(D3DERR_INVALIDCALL)?;
        mixer
            .sets
            .iter()
            .find(|s| s.name() == name)
            .ok_or(D3DERR_INVALIDCALL)
    })
}

unsafe extern "win64" fn advance_time(
    this: Interface,
    delta: f64,
    handler: *mut c_void,
) -> HRESULT {
    let method = if handler.is_null() {
        None
    } else {
        match checked_method(handler, 0) {
            Ok(method) => Some(method),
            Err(hr) => return hr,
        }
    };
    let pending = match object(this).and_then(|c| c.lock().advance(delta, method.is_some())) {
        Ok(pending) => pending,
        Err(hr) => return hr,
    };
    // A guest handler may query or update this same controller. Dispatch only
    // after dropping all locks, once the new time and outputs are visible.
    match method {
        Some(method) => Pending::dispatch(pending, handler, method),
        None => S_OK,
    }
}
crate::win64_bridge!(fn advance_time(Interface, f64, *mut c_void) -> HRESULT);

unsafe extern "win64" fn reset_time(this: Interface) -> HRESULT {
    with_mixer(this, |_, mixer| {
        let playback = &mut mixer.playback;
        for event in &mut playback.events {
            event.start -= playback.time;
        }
        for track in &mut playback.tracks {
            track.origin = None;
        }
        playback.time = 0.0;
        Ok(())
    })
}

unsafe extern "win64" fn get_time(this: Interface) -> f64 {
    object(this).map_or(0.0, |c| c.lock().playback.time)
}

unsafe extern "win64" fn set_track_set(this: Interface, track: u32, ptr: *mut c_void) -> HRESULT {
    with_mixer(this, |c, mixer| {
        c.check_track(track)?;
        let set = if ptr.is_null() {
            None
        } else {
            Some(NativeSet::retain(ptr)?)
        };
        mixer.playback.track_mut(track)?.set = set;
        Ok(())
    })
}

unsafe extern "win64" fn get_track_set(
    this: Interface,
    track: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    copy_set(this, out, |mixer| {
        mixer
            .playback
            .track(track)
            .and_then(|t| t.set.as_ref())
            .ok_or(D3DERR_INVALIDCALL)
    })
}

unsafe fn change_track(
    this: Interface,
    track: u32,
    change: impl FnOnce(&mut TrackDesc),
) -> HRESULT {
    with_mixer(this, |c, mixer| {
        c.check_track(track)?;
        let mut desc = mixer
            .playback
            .track(track)
            .map_or_else(|| TrackDesc::new(track), |t| t.desc);
        change(&mut desc);
        if !desc.valid() {
            return Err(D3DERR_INVALIDCALL);
        }
        desc.enabled = i32::from(desc.enabled != 0);
        let track = mixer.playback.track_mut(track)?;
        if desc.speed != track.desc.speed
            || desc.position != track.desc.position
            || desc.enabled != track.desc.enabled
        {
            track.origin = None;
        }
        track.desc = desc;
        Ok(())
    })
}

unsafe extern "win64" fn set_priority(this: Interface, track: u32, priority: u32) -> HRESULT {
    change_track(this, track, |desc| desc.priority = priority)
}

unsafe extern "win64" fn set_speed(this: Interface, track: u32, speed: f32) -> HRESULT {
    change_track(this, track, |desc| desc.speed = speed)
}
crate::win64_bridge!(fn set_speed(Interface, u32, f32) -> HRESULT);

unsafe extern "win64" fn set_weight(this: Interface, track: u32, weight: f32) -> HRESULT {
    change_track(this, track, |desc| desc.weight = weight)
}
crate::win64_bridge!(fn set_weight(Interface, u32, f32) -> HRESULT);

unsafe extern "win64" fn set_position(this: Interface, track: u32, position: f64) -> HRESULT {
    change_track(this, track, |desc| desc.position = position)
}
crate::win64_bridge!(fn set_position(Interface, u32, f64) -> HRESULT);

unsafe extern "win64" fn set_enabled(this: Interface, track: u32, enabled: i32) -> HRESULT {
    change_track(this, track, |desc| desc.enabled = enabled)
}

unsafe extern "win64" fn set_track_desc(
    this: Interface,
    track: u32,
    input: *const TrackDesc,
) -> HRESULT {
    if check(input, 1, false).is_err() {
        return D3DERR_INVALIDCALL;
    }
    change_track(this, track, |desc| *desc = input.read_unaligned())
}

unsafe extern "win64" fn get_track_desc(
    this: Interface,
    track: u32,
    out: *mut TrackDesc,
) -> HRESULT {
    with_mixer(this, |c, mixer| {
        c.check_track(track)?;
        check(out, 1, true)?;
        mixer
            .playback
            .track(track)
            .map_or_else(|| TrackDesc::new(track), |t| t.desc)
            .write(out);
        Ok(())
    })
}

unsafe extern "win64" fn set_blend(this: Interface, weight: f32) -> HRESULT {
    with_mixer(this, |_, mixer| {
        if !finite(weight as f64) || !(0.0..=1.0).contains(&weight) {
            return Err(D3DERR_INVALIDCALL);
        }
        mixer.playback.blend = weight;
        Ok(())
    })
}
crate::win64_bridge!(fn set_blend(Interface, f32) -> HRESULT);

unsafe extern "win64" fn get_blend(this: Interface) -> f32 {
    object(this).map_or(0.0, |c| c.lock().playback.blend)
}

unsafe fn schedule(this: Interface, event: Event) -> u32 {
    object(this)
        .and_then(|c| {
            if event.kind != PRIORITY_BLEND {
                c.check_track(event.track)?;
            }
            c.lock().playback.schedule(event, c.max_events)
        })
        .unwrap_or(0)
}

unsafe extern "win64" fn key_speed(
    this: Interface,
    track: u32,
    speed: f32,
    start: f64,
    duration: f64,
    transition: u32,
) -> u32 {
    schedule(
        this,
        Event::new(SPEED, track, speed as f64, start, duration, transition),
    )
}
crate::win64_bridge!(fn key_speed(Interface, u32, f32, f64, f64, u32) -> u32);

unsafe extern "win64" fn key_weight(
    this: Interface,
    track: u32,
    weight: f32,
    start: f64,
    duration: f64,
    transition: u32,
) -> u32 {
    schedule(
        this,
        Event::new(WEIGHT, track, weight as f64, start, duration, transition),
    )
}
crate::win64_bridge!(fn key_weight(Interface, u32, f32, f64, f64, u32) -> u32);

unsafe extern "win64" fn key_position(
    this: Interface,
    track: u32,
    position: f64,
    start: f64,
) -> u32 {
    schedule(
        this,
        Event::new(POSITION, track, position, start, 0.0, LINEAR),
    )
}
crate::win64_bridge!(fn key_position(Interface, u32, f64, f64) -> u32);

unsafe extern "win64" fn key_enable(this: Interface, track: u32, enabled: i32, start: f64) -> u32 {
    schedule(
        this,
        Event::new(
            ENABLE,
            track,
            i32::from(enabled != 0) as f64,
            start,
            0.0,
            LINEAR,
        ),
    )
}
crate::win64_bridge!(fn key_enable(Interface, u32, i32, f64) -> u32);

unsafe extern "win64" fn key_blend(
    this: Interface,
    weight: f32,
    start: f64,
    duration: f64,
    transition: u32,
) -> u32 {
    schedule(
        this,
        Event::new(
            PRIORITY_BLEND,
            0,
            weight as f64,
            start,
            duration,
            transition,
        ),
    )
}
crate::win64_bridge!(fn key_blend(Interface, f32, f64, f64, u32) -> u32);

unsafe extern "win64" fn unkey_event(this: Interface, handle: u32) -> HRESULT {
    with_mixer(this, |_, mixer| {
        let events = &mut mixer.playback.events;
        let i = events
            .iter()
            .position(|e| e.handle == handle)
            .ok_or(D3DERR_INVALIDCALL)?;
        events.remove(i);
        Ok(())
    })
}

unsafe extern "win64" fn unkey_track(this: Interface, track: u32) -> HRESULT {
    with_mixer(this, |c, mixer| {
        c.check_track(track)?;
        mixer
            .playback
            .events
            .retain(|e| e.kind == PRIORITY_BLEND || e.track != track);
        Ok(())
    })
}

unsafe extern "win64" fn unkey_blends(this: Interface) -> HRESULT {
    with_mixer(this, |_, mixer| {
        mixer.playback.events.retain(|e| e.kind != PRIORITY_BLEND);
        Ok(())
    })
}

unsafe fn current(this: Interface, track: u32, kind: u32) -> u32 {
    object(this).map_or(0, |c| {
        c.lock()
            .playback
            .events
            .iter()
            .find(|e| e.track == track && e.kind == kind && e.from.is_some())
            .map_or(0, |e| e.handle)
    })
}

unsafe extern "win64" fn current_track(this: Interface, track: u32, kind: u32) -> u32 {
    if kind >= PRIORITY_BLEND {
        return 0;
    }
    current(this, track, kind)
}

unsafe extern "win64" fn current_blend(this: Interface) -> u32 {
    current(this, 0, PRIORITY_BLEND)
}

unsafe fn upcoming(this: Interface, track: Option<u32>, after: u32) -> u32 {
    object(this).map_or(0, |c| {
        let mixer = c.lock();
        let mut matches = mixer.playback.events.iter().filter(|e| match track {
            None => e.kind == PRIORITY_BLEND,
            Some(index) => e.kind != PRIORITY_BLEND && e.track == index,
        });
        if after != 0 && !matches.any(|e| e.handle == after) {
            return 0;
        }
        matches.find(|e| e.from.is_none()).map_or(0, |e| e.handle)
    })
}

unsafe extern "win64" fn upcoming_track(this: Interface, track: u32, after: u32) -> u32 {
    upcoming(this, Some(track), after)
}

unsafe extern "win64" fn upcoming_blend(this: Interface, after: u32) -> u32 {
    upcoming(this, None, after)
}

unsafe extern "win64" fn validate_event(this: Interface, handle: u32) -> HRESULT {
    with_mixer(this, |_, mixer| {
        if mixer.playback.events.iter().any(|e| e.handle == handle) {
            Ok(())
        } else {
            Err(E_FAIL)
        }
    })
}

unsafe extern "win64" fn get_event_desc(
    this: Interface,
    handle: u32,
    out: *mut EventDesc,
) -> HRESULT {
    with_mixer(this, |_, mixer| {
        check(out, 1, true)?;
        let event = mixer
            .playback
            .events
            .iter()
            .find(|e| e.handle == handle)
            .ok_or(D3DERR_INVALIDCALL)?;
        event.write(out);
        Ok(())
    })
}

unsafe extern "win64" fn clone_controller(
    this: Interface,
    outputs: u32,
    sets: u32,
    tracks: u32,
    events: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    with_mixer(this, |_, mixer| {
        check(out, 1, true)?;
        out.write_unaligned(null_mut());
        if [outputs, sets, tracks, events].contains(&0)
            || mixer.outputs.len() > outputs as usize
            || mixer.sets.len() > sets as usize
            || mixer
                .playback
                .tracks
                .last()
                .is_some_and(|t| t.index >= tracks)
            || mixer.playback.events.len() > events as usize
        {
            return Err(D3DERR_INVALIDCALL);
        }
        out.write_unaligned(Controller::create(
            outputs,
            sets,
            tracks,
            events,
            mixer.copy()?,
        ));
        Ok(())
    })
}

fn vtable() -> *const usize {
    static TABLE: OnceLock<[usize; 42]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        name_iid(IID_CONTROLLER, "ID3DXAnimationController");
        [
            query as *const () as usize,
            com_add_ref::<Controller> as *const () as usize,
            com_release::<Controller> as *const () as usize,
            max_outputs as *const () as usize,
            max_sets as *const () as usize,
            max_tracks as *const () as usize,
            max_events as *const () as usize,
            register_output as *const () as usize,
            register_set as *const () as usize,
            unregister_set as *const () as usize,
            num_sets as *const () as usize,
            get_set as *const () as usize,
            get_set_by_name as *const () as usize,
            crate::bridge_entry!(advance_time) as usize,
            reset_time as *const () as usize,
            get_time as *const () as usize,
            set_track_set as *const () as usize,
            get_track_set as *const () as usize,
            set_priority as *const () as usize,
            crate::bridge_entry!(set_speed) as usize,
            crate::bridge_entry!(set_weight) as usize,
            crate::bridge_entry!(set_position) as usize,
            set_enabled as *const () as usize,
            set_track_desc as *const () as usize,
            get_track_desc as *const () as usize,
            crate::bridge_entry!(set_blend) as usize,
            get_blend as *const () as usize,
            crate::bridge_entry!(key_speed) as usize,
            crate::bridge_entry!(key_weight) as usize,
            crate::bridge_entry!(key_position) as usize,
            crate::bridge_entry!(key_enable) as usize,
            crate::bridge_entry!(key_blend) as usize,
            unkey_event as *const () as usize,
            unkey_track as *const () as usize,
            unkey_blends as *const () as usize,
            current_track as *const () as usize,
            current_blend as *const () as usize,
            upcoming_track as *const () as usize,
            upcoming_blend as *const () as usize,
            validate_event as *const () as usize,
            get_event_desc as *const () as usize,
            clone_controller as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn D3DXCreateAnimationController(
    outputs: u32,
    sets: u32,
    tracks: u32,
    events: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    // Wine dlls/d3dx9_36/tests/mesh.c:D3DXCreateAnimationControllerTest
    // verifies the unusual success-without-writing behavior for zero limits.
    if out.is_null() || [outputs, sets, tracks, events].contains(&0) {
        return S_OK;
    }
    if check(out, 1, true).is_err() {
        return D3DERR_INVALIDCALL;
    }
    out.write_unaligned(Controller::create(
        outputs,
        sets,
        tracks,
        events,
        Mixer::default(),
    ));
    S_OK
}

#[cfg(test)]
mod tests {
    use super::super::keyframes::create_keyframes;
    use super::*;
    use crate::com::{register_vtable, IID_IUnknown};
    use std::ptr::{addr_of, null};

    #[repr(C)]
    struct Callback {
        tick: f32,
        data: usize,
    }

    unsafe fn clip(name: &[u8], x0: f32, x1: f32, callbacks: &[Callback]) -> *mut c_void {
        let mut set = null_mut();
        assert_eq!(
            create_keyframes(
                name.as_ptr(),
                2.0,
                0,
                1,
                callbacks.len() as u32,
                callbacks.as_ptr().cast(),
                &mut set
            ),
            S_OK
        );
        let scale = [0.0f32, 2.0, 3.0, 4.0];
        let rotation = [0.0f32, 0.0, 0.0, 1.0, 0.0];
        let translation = [0.0, x0, 2.0, -3.0, 8.0, x1, 2.0, -3.0];
        let register: unsafe extern "win64" fn(
            *mut c_void,
            *const u8,
            u32,
            u32,
            u32,
            *const f32,
            *const f32,
            *const f32,
            *mut u32,
        ) -> HRESULT = std::mem::transmute(checked_method(set, 32).unwrap());
        assert_eq!(
            register(
                set,
                b"bone\0".as_ptr(),
                1,
                1,
                2,
                scale.as_ptr(),
                rotation.as_ptr(),
                translation.as_ptr(),
                null_mut()
            ),
            S_OK
        );
        set
    }

    unsafe fn release_set(set: *mut c_void) -> u32 {
        let release: unsafe extern "win64" fn(*mut c_void) -> u32 =
            std::mem::transmute(checked_method(set, 2).unwrap());
        release(set)
    }

    unsafe fn make() -> Interface {
        let mut dst = [0xabu8; 10];
        let out = dst.as_mut_ptr().add(1).cast::<*mut c_void>();
        assert_eq!(D3DXCreateAnimationController(1, 3, 4, 6, out), S_OK);
        assert_eq!((dst[0], dst[9]), (0xab, 0xab));
        let c = out.read_unaligned();
        assert!(!c.is_null());
        c.cast()
    }

    unsafe fn track(c: Interface, index: u32) -> TrackDesc {
        let mut buf = [0xabu8; 34];
        let out = buf.as_mut_ptr().add(1).cast::<TrackDesc>();
        assert_eq!(get_track_desc(c, index, out), S_OK);
        assert_eq!(
            (buf[0], buf[13], buf[29], buf[33]),
            (0xab, 0xab, 0xab, 0xab)
        );
        out.read_unaligned()
    }

    #[test]
    fn controller_bound_for_every_version() {
        for version in 24..=43 {
            assert_eq!(
                crate::lookup(
                    &format!("d3dx9_{version}.dll"),
                    "D3DXCreateAnimationController"
                ),
                Some(D3DXCreateAnimationController as *const ())
            );
        }
    }

    #[test]
    fn capacity_queries_and_independent_com_ownership() {
        unsafe {
            let mut out = 0xdeadbeefusize as *mut c_void;
            for (a, b, c, d) in [(0, 1, 1, 1), (1, 0, 1, 1), (1, 1, 0, 1), (1, 1, 1, 0)] {
                assert_eq!(D3DXCreateAnimationController(a, b, c, d, &mut out), S_OK);
                assert_eq!(out as usize, 0xdeadbeef);
            }
            assert_eq!(D3DXCreateAnimationController(0, 0, 0, 0, null_mut()), S_OK);
            assert_eq!(
                D3DXCreateAnimationController(1, 1, 1, 1, 1usize as *mut _),
                D3DERR_INVALIDCALL
            );
            let c = make();
            assert_eq!(
                (max_outputs(c), max_sets(c), max_tracks(c), max_events(c)),
                (1, 3, 4, 6)
            );
            for iid in [IID_IUnknown, IID_CONTROLLER] {
                assert_eq!(query(c, &iid, &mut out), S_OK);
                assert_eq!(out, c.cast());
                assert_eq!(com_release(c), 1);
            }
            assert_eq!(query(c, null(), &mut out), E_POINTER);
            assert!(out.is_null());
            assert_eq!(register_set(c, c.cast()), D3DERR_INVALIDCALL);
            assert_eq!(set_track_set(c, 0, c.cast()), D3DERR_INVALIDCALL);
            assert_eq!(num_sets(c), 0);
            let set = clip(b"\xffclip\0", 0.0, 8.0, &[]);
            assert_eq!(register_set(c, set), S_OK);
            assert_eq!(register_set(c, set), D3DERR_INVALIDCALL);
            assert_eq!(get_set(c, 0, &mut out), S_OK);
            assert_eq!(out, set);
            assert_eq!(release_set(out), 2);
            assert_eq!(get_set(c, 1, &mut out), D3DERR_INVALIDCALL);
            assert!(out.is_null());
            assert_eq!(get_set_by_name(c, b"\xffclip\0".as_ptr(), &mut out), S_OK);
            assert_eq!(out, set);
            assert_eq!(release_set(out), 2);
            assert_eq!(
                get_set_by_name(c, b"\xfeclip\0".as_ptr(), &mut out),
                D3DERR_INVALIDCALL
            );
            assert!(out.is_null());
            assert_eq!(set_track_set(c, 4, set), D3DERR_INVALIDCALL);
            assert_eq!(set_track_set(c, 2, set), S_OK);
            assert_eq!(release_set(set), 2);
            assert_eq!(
                clone_controller(c, 1, 1, 2, 1, &mut out),
                D3DERR_INVALIDCALL
            );
            assert!(out.is_null());
            assert_eq!(clone_controller(c, 1, 1, 3, 1, &mut out), S_OK);
            let clone = out.cast::<ComObj<Controller>>();
            assert_eq!(max_tracks(clone), 3);
            assert_eq!(unregister_set(c, set), S_OK);
            assert_eq!(unregister_set(c, set), D3DERR_NOTFOUND);
            assert_eq!((num_sets(c), num_sets(clone)), (0, 1));
            assert_eq!(get_track_set(c, 2, &mut out), S_OK);
            assert_eq!(out, set);
            assert_eq!(set_track_set(c, 2, null_mut()), S_OK);
            assert_eq!(release_set(out), 2);
            assert_eq!(com_release(c), 0);
            assert_eq!(get_track_set(clone, 2, &mut out), S_OK);
            assert_eq!(out, set);
            assert_eq!(com_release(clone), 0);
            assert_eq!(release_set(out), 0);
        }
    }

    #[test]
    fn outputs_mix_by_weight_and_priority_then_apply_srt_in_row_order() {
        unsafe {
            let c = make();
            let mut buf = [0xabu8; 66];
            let out = buf.as_mut_ptr().add(1).cast::<Matrix>();
            let mut scale = Vec3::default();
            let mut rotation = Quat::default();
            let mut translation = Vec3::default();
            let mut name = *b"bone\0";
            assert_eq!(
                register_output(
                    c,
                    name.as_ptr(),
                    out,
                    &mut scale,
                    &mut rotation,
                    &mut translation
                ),
                S_OK
            );
            name.fill(0);
            assert_eq!(
                register_output(
                    c,
                    b"extra\0".as_ptr(),
                    out,
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                D3DERR_INVALIDCALL
            );
            let clips = [
                clip(b"a\0", 0.0, 8.0, &[]),
                clip(b"b\0", 10.0, 10.0, &[]),
                clip(b"c\0", 30.0, 30.0, &[]),
            ];
            for (i, set) in clips.into_iter().enumerate() {
                assert_eq!(set_track_set(c, i as u32, set), S_OK);
                assert_eq!(release_set(set), 1);
                assert_eq!(set_enabled(c, i as u32, 1), S_OK);
            }
            assert_eq!(set_weight(c, 1, 3.0), S_OK);
            assert_eq!(set_priority(c, 2, 1), S_OK);
            assert_eq!(set_priority(c, 2, 2), D3DERR_INVALIDCALL);
            assert_eq!(set_blend(c, 0.25), S_OK);
            assert_eq!(set_blend(c, 1.01), D3DERR_INVALIDCALL);
            assert_eq!(get_blend(c), 0.25);
            assert_eq!(advance_time(c, 1.0, null_mut()), S_OK);
            assert_eq!(
                scale,
                Vec3 {
                    x: 2.0,
                    y: 3.0,
                    z: 4.0
                }
            );
            assert_eq!(
                rotation,
                Quat {
                    x: 0.0,
                    y: 0.0,
                    z: 1.0,
                    w: 0.0
                }
            );
            assert_eq!(
                translation,
                Vec3 {
                    x: 13.5,
                    y: 2.0,
                    z: -3.0
                }
            );
            let matrix = out.read_unaligned();
            assert_eq!(matrix.m[3], [13.5, 2.0, -3.0, 1.0]);
            assert_eq!(
                (matrix.m[0][0], matrix.m[1][1], matrix.m[2][2]),
                (-2.0, -3.0, 4.0)
            );
            assert_eq!((buf[0], buf[65]), (0xab, 0xab));
            let mut replacement = Matrix::default();
            assert_eq!(
                register_output(
                    c,
                    b"bone\0".as_ptr(),
                    &mut replacement,
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(replacement, matrix);
            assert_eq!(set_blend(c, 1.0), S_OK);
            assert_eq!(advance_time(c, 0.0, null_mut()), S_OK);
            assert_eq!(replacement.m[3][0], 30.0);
            assert_eq!(out.read_unaligned(), matrix);
            assert_eq!(advance_time(c, -0.25, null_mut()), D3DERR_INVALIDCALL);
            object(c).unwrap().lock().outputs[0].matrix = 1usize as *mut _;
            assert_eq!(advance_time(c, 0.5, null_mut()), D3DERR_INVALIDCALL);
            assert_eq!((get_time(c), track(c, 0).position), (1.0, 1.0));
            assert_eq!(com_release(c), 0);
        }
    }

    #[test]
    fn scheduled_events_integrate_speed_and_survive_a_global_reset() {
        unsafe {
            let c = make();
            let mut raw = [0xabu8; 34];
            let input = raw.as_mut_ptr().add(1).cast::<TrackDesc>();
            let mut desc = TrackDesc {
                priority: 0,
                weight: 1.0,
                speed: 1.0,
                position: 0.0,
                enabled: 1,
            };
            desc.write(input);
            assert_eq!(set_track_desc(c, 0, input), S_OK);
            desc.weight = -1.0;
            desc.write(input);
            assert_eq!(set_track_desc(c, 0, input), D3DERR_INVALIDCALL);
            assert_eq!(key_speed(c, 4, 1.0, 1.0, 2.0, LINEAR), 0);
            assert_eq!(key_speed(c, 0, 1.0, 1.0, 2.0, 2), 0);
            assert_eq!(key_speed(c, 0, 1.0, 1.0, -1.0, LINEAR), 0);
            assert_eq!(key_blend(c, 2.0, 0.0, 0.0, LINEAR), 0);
            #[cfg(target_arch = "aarch64")]
            let speed = key_speed::bridge(
                c as u64,
                1 << 32,
                0xdead,
                0xbeef,
                2f64.to_bits(),
                1 << 32,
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
                0.0,
                0.0,
                f64::from_bits(3f32.to_bits() as u64 | 0xdeadbeef00000000),
                1.0,
            );
            #[cfg(not(target_arch = "aarch64"))]
            let speed = key_speed(c, 0, 3.0, 1.0, 2.0, LINEAR);
            let disable = key_enable(c, 0, 0, 5.0);
            let position = key_position(c, 0, 7.0, 4.0);
            let weight = key_weight(c, 0, 0.25, 1.0, 2.0, EASE);
            let blend = key_blend(c, 1.0, 1.0, 2.0, EASE);
            let spare = key_blend(c, 0.0, 4.0, 2.0, LINEAR);
            assert!([speed, disable, position, weight, blend, spare]
                .iter()
                .all(|&h| h != 0));
            assert_eq!(key_enable(c, 1, 0, 5.0), 0);
            assert_eq!(upcoming_track(c, 0, 0), speed);
            assert_eq!(upcoming_track(c, 0, speed), weight);
            assert_eq!(upcoming_track(c, 0, weight), position);
            assert_eq!(upcoming_track(c, 0, position), disable);
            assert_eq!(upcoming_track(c, 0, disable), 0);
            assert_eq!(upcoming_blend(c, 0), blend);
            assert_eq!(upcoming_blend(c, blend), spare);
            assert_eq!(unkey_event(c, spare), S_OK);
            assert_eq!(unkey_event(c, spare), D3DERR_INVALIDCALL);
            assert_eq!(key_speed(c, 0, 2.0, 1.5, 2.0, EASE), 0);
            let mut buf = [0xabu8; 42];
            let out = buf.as_mut_ptr().add(1).cast::<EventDesc>();
            assert_eq!(get_event_desc(c, speed, out), S_OK);
            let event = out.read_unaligned();
            assert_eq!(
                (
                    event.kind,
                    event.track,
                    event.start,
                    event.duration,
                    event.transition
                ),
                (SPEED, 0, 1.0, 2.0, LINEAR)
            );
            assert_eq!(event.value, 0xabababab00000000 | 3f32.to_bits() as u64);
            assert_eq!((buf[0], buf[29], buf[41]), (0xab, 0xab, 0xab));
            assert_eq!(advance_time(c, 2.0, null_mut()), S_OK);
            assert_eq!(current_track(c, 0, SPEED), speed);
            assert_eq!(current_track(c, 0, WEIGHT), weight);
            assert_eq!(current_blend(c), blend);
            assert_eq!(
                track(c, 0),
                TrackDesc {
                    priority: 0,
                    speed: 2.0,
                    weight: 0.625,
                    position: 2.5,
                    enabled: 1
                }
            );
            assert_eq!(get_blend(c), 0.5);
            assert_eq!(validate_event(c, speed), S_OK);
            assert_eq!(reset_time(c), S_OK);
            assert_eq!(get_time(c), 0.0);
            assert_eq!(get_event_desc(c, position, out), S_OK);
            let event = out.read_unaligned();
            assert_eq!((event.start, f64::from_bits(event.value)), (2.0, 7.0));
            assert_eq!(advance_time(c, 1.0, null_mut()), S_OK);
            assert_eq!((track(c, 0).position, track(c, 0).speed), (5.0, 3.0));
            assert_eq!((current_blend(c), get_blend(c)), (0, 1.0));
            assert_eq!(validate_event(c, speed), E_FAIL);
            assert_eq!(get_event_desc(c, speed, out), D3DERR_INVALIDCALL);
            assert_eq!(advance_time(c, 3.0, null_mut()), S_OK);
            assert_eq!((track(c, 0).enabled, track(c, 0).position), (0, 10.0));
            let b = key_blend(c, 0.0, 5.0, 2.0, LINEAR);
            let t = key_position(c, 0, 0.0, 5.0);
            assert_eq!(unkey_track(c, 0), S_OK);
            assert_eq!(validate_event(c, t), E_FAIL);
            assert_eq!(validate_event(c, b), S_OK);
            assert_eq!(unkey_blends(c), S_OK);
            assert_eq!(validate_event(c, b), E_FAIL);
            assert_eq!(com_release(c), 0);
        }
    }

    #[repr(C)]
    struct Handler {
        table: *const usize,
        controller: Interface,
        calls: Vec<(u64, u64, f64)>,
        fail: usize,
    }

    unsafe extern "win64" fn callback(
        this: u64,
        index: u64,
        data: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let h = &mut *(this as *mut Handler);
        h.calls.push((index, data, get_time(h.controller)));
        if h.calls.len() == h.fail {
            E_FAIL as u32 as u64
        } else {
            0
        }
    }

    #[test]
    fn ramp_integrals_match_partitioned_steps_and_split_callback_counts() {
        unsafe {
            let c = make();
            let table = register_vtable([callback as *const () as usize]);
            let mut handler = Handler {
                table: table.as_ptr(),
                controller: c,
                calls: Vec::new(),
                fail: 0,
            };
            let p = addr_of_mut!(handler).cast();
            let set = clip(
                b"callbacks\0",
                0.0,
                8.0,
                &[
                    Callback { tick: 1.0, data: 1 },
                    Callback { tick: 4.0, data: 2 },
                    Callback { tick: 0.0, data: 3 },
                ],
            );
            assert_eq!(set_track_set(c, 0, set), S_OK);
            assert_eq!(release_set(set), 1);
            // The linear -6 -> 1 ramp touches a key exactly at its turning
            // point. Other cases land on a key at the final boundary.
            for transition in [LINEAR, EASE] {
                for (start, finish) in [
                    (-6.0f32, 1.0f32),
                    (-6.0, 2.0),
                    (-3.0, 1.0),
                    (4.0, 0.0),
                    (2.0, -2.0),
                ] {
                    let mut run = |count: i32| {
                        handler.calls.clear();
                        assert_eq!(reset_time(c), S_OK);
                        assert_eq!(set_position(c, 0, 0.0), S_OK);
                        assert_eq!(set_speed(c, 0, start), S_OK);
                        assert_ne!(key_speed(c, 0, finish, 0.25, 1.75, transition), 0);
                        for _ in 0..count {
                            assert_eq!(advance_time(c, 2.5 / (count as f64), p), S_OK);
                        }
                        let expected =
                            ((0.25 + 0.875) * start as f64) + ((0.875 + 0.5) * finish as f64);
                        let actual = track(c, 0).position;
                        assert!((actual-expected).abs() < 1e-12, "wrong position {transition} {start} {finish} {count} {actual} vs {expected}");
                        handler
                            .calls
                            .iter()
                            .map(|&(_, data, _)| data)
                            .collect::<Vec<_>>()
                    };
                    let a = run(1);
                    assert_eq!(
                        a,
                        run(20),
                        "different callbacks {transition} {start} {finish}"
                    );
                    if start == -6.0 && finish == 1.0 && transition == LINEAR {
                        assert_eq!(a, [2, 1, 3, 2]);
                    }
                }
            }
            assert_eq!(com_release(c), 0);
        }
    }
    #[test]
    fn seek_pause_and_unkey_rebase_active_speed_transitions() {
        unsafe {
            let c = make();
            assert_ne!(key_speed(c, 0, 3.0, 0.0, 2.0, LINEAR), 0);
            assert_eq!(advance_time(c, 0.5, null_mut()), S_OK);
            assert_eq!(track(c, 0).position, 0.625);
            assert_eq!(set_position(c, 0, 10.0), S_OK);
            assert_eq!(advance_time(c, 0.5, null_mut()), S_OK);
            assert_eq!(track(c, 0).position, 10.875);
            assert_eq!(set_enabled(c, 0, 0), S_OK);
            assert_eq!(advance_time(c, 0.5, null_mut()), S_OK);
            assert_eq!(track(c, 0).position, 10.875);
            assert_eq!(set_enabled(c, 0, 1), S_OK);
            assert_eq!(advance_time(c, 0.5, null_mut()), S_OK);
            assert_eq!(track(c, 0).position, 12.25);
            let event = key_speed(c, 0, 1.0, 2.0, 2.0, LINEAR);
            assert_ne!(event, 0);
            assert_eq!(advance_time(c, 1.0, null_mut()), S_OK);
            assert_eq!(track(c, 0).position, 14.75);
            assert_eq!(unkey_event(c, event), S_OK);
            assert_eq!(advance_time(c, 1.0, null_mut()), S_OK);
            assert_eq!(track(c, 0).position, 16.75);
            assert_eq!(com_release(c), 0);
        }
    }

    #[test]
    fn callbacks_reenter_the_controller_and_follow_crossings_in_both_directions() {
        unsafe {
            let c = make();
            let table = register_vtable([callback as *const () as usize]);
            let mut handler = Handler {
                table: table.as_ptr(),
                controller: c,
                calls: Vec::new(),
                fail: 0,
            };
            let p = addr_of_mut!(handler).cast();
            let data = 0x1234_5678_9abc_def0usize;
            let set = clip(
                b"callbacks\0",
                0.0,
                8.0,
                &[
                    Callback { tick: 1.0, data },
                    Callback { tick: 4.0, data: 2 },
                ],
            );
            for i in 0..2 {
                assert_eq!(set_track_set(c, i, set), S_OK);
                assert_eq!(set_enabled(c, i, 1), S_OK);
            }
            assert_eq!(release_set(set), 2);
            assert_eq!(set_speed(c, 1, 2.0), S_OK);
            assert_eq!(advance_time(c, 2.25, p), S_OK);
            assert_eq!(
                handler.calls,
                [
                    (1, data as u64, 2.25),
                    (0, data as u64, 2.25),
                    (1, 2, 2.25),
                    (0, 2, 2.25),
                    (1, data as u64, 2.25)
                ]
            );
            assert_eq!(set_enabled(c, 1, 0), S_OK);
            assert_eq!(set_speed(c, 0, 2.0), S_OK);
            assert_eq!(set_position(c, 0, 0.0), S_OK);
            assert_ne!(key_speed(c, 0, -2.0, 2.25, 2.0, LINEAR), 0);
            handler.calls.clear();
            assert_eq!(advance_time(c, 2.0, p), S_OK);
            assert_eq!(
                handler.calls,
                [(0, data as u64, 4.25), (0, data as u64, 4.25)]
            );
            assert_eq!(track(c, 0).position, 0.0);
            handler.calls.clear();
            handler.fail = 1;
            assert_eq!(advance_time(c, 4.0, p), E_FAIL);
            assert_eq!(handler.calls, [(0, 2, 8.25)]);
            let missing = null::<usize>();
            assert_eq!(
                advance_time(c, 1.0, addr_of!(missing).cast_mut().cast()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(get_time(c), 8.25);
            assert_eq!(com_release(c), 0);
        }
    }
}
