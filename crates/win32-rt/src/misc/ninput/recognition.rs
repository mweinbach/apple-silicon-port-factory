//! Packet-driven recognition for the NInput Interaction Context API.
//! Each frame describes one instant. Treating its contacts as sequential
//! samples causes phantom motion when the order of the contacts changes.
//!
//! See the Windows SDK interactioncontext.h and Microsoft Learn documentation
//! for ProcessPointerFramesInteractionContext, INTERACTION_CONTEXT_OUTPUT2,
//! HOLD_PARAMETER, TAP_PARAMETER and TRANSLATION_PARAMETER.

mod inertia;

use super::*;
use inertia::Inertia;
use std::collections::BTreeMap;

pub(super) const MAX_TOUCH_COUNT: u32 = 256; // winuser.h
const PT_MOUSE: u32 = 4;
const HOLD_MOUSE: u32 = 2;
const TAP_DOUBLE: u32 = 2;
const TAP_RADIUS_DIP: f32 = 10.0;
const MULTIPLE_FINGER: u32 = 4; // TAP_MULTIPLE_FINGER / HOLD_MULTIPLE_FINGER

#[derive(Clone, Copy)]
pub(super) enum Group {
    Tap,
    Hold,
    Translation,
}

#[derive(Clone, Debug)]
pub(super) struct Settings {
    // Indices 0 and 1 are the minimum and maximum contact counts in all
    // three enums. HOLD_PARAMETER adds the radius (DIPs) and delay (ms).
    tap: [f32; 2],
    hold: [f32; 4],
    translation: [f32; 2],
}

impl Default for Settings {
    fn default() -> Self {
        // Local recognizer defaults. Keep the existing ten-unit tap slop,
        // use the runtime's press interval, and allow the SDK's full contact
        // range. TAP/HOLD_MULTIPLE_FINGER still gates multi-contact gestures.
        let delay = unsafe { crate::user32::window::GetDoubleClickTime() };
        Self {
            tap: [1.0, MAX_TOUCH_COUNT as f32],
            hold: [1.0, MAX_TOUCH_COUNT as f32, TAP_RADIUS_DIP, delay as f32],
            translation: [1.0, MAX_TOUCH_COUNT as f32],
        }
    }
}

impl Settings {
    pub(super) fn get(&self, group: Group, key: u32) -> Option<f32> {
        let values: &[f32] = match group {
            Group::Tap => &self.tap,
            Group::Hold => &self.hold,
            Group::Translation => &self.translation,
        };
        values.get(key as usize).copied()
    }

    pub(super) fn set(&mut self, group: Group, key: u32, value: f32) -> HRESULT {
        let values: &mut [f32] = match group {
            Group::Tap => &mut self.tap,
            Group::Hold => &mut self.hold,
            Group::Translation => &mut self.translation,
        };
        if !value.is_finite() || value < 0.0 || key as usize >= values.len() {
            return E_INVALIDARG;
        }
        if key <= 1
            && (value.fract() != 0.0
                || !(1.0..=MAX_TOUCH_COUNT as f32).contains(&value)
                || (key == 0 && value > values[1])
                || (key == 1 && value < values[0]))
        {
            return E_INVALIDARG;
        }
        values[key as usize] = value;
        S_OK
    }
}

fn in_range(range: &[f32], count: u32) -> bool {
    (range[0]..=range[1]).contains(&(count as f32))
}

#[derive(Clone, Copy, Default, Debug)]
struct Position {
    x: f32,
    y: f32,
}

#[derive(Clone, Copy, Debug)]
struct Contact {
    origin: Position,
    previous: Position,
    current: Position,
    lifted: bool,
}

#[derive(Clone, Copy, Debug)]
struct PendingTap {
    completed: std::time::Instant,
    timestamp: u32,
    input_type: u32,
    source_device: usize,
    position: Position,
    contacts: u32,
}

impl PendingTap {
    fn matches(
        &self,
        when: u32,
        input_type: u32,
        device: usize,
        position: Position,
        radius: f32,
    ) -> bool {
        let interval = unsafe { crate::user32::window::GetDoubleClickTime() };
        self.input_type == input_type
            && self.source_device == device
            && when.wrapping_sub(self.timestamp) <= interval
            && (position.x - self.position.x).hypot(position.y - self.position.y) <= radius
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Gesture {
    contacts: BTreeMap<u32, Contact>,
    peak: u32,
    started: u32,
    input_type: u32,
    source_device: usize,
    pending_tap: Option<PendingTap>,
    outside_tap_radius: bool,
    position: Position,
    cumulative: MANIPULATION_TRANSFORM,
    velocity: MANIPULATION_VELOCITY,
    last_time: Option<u32>,
    radius: f32,
    inertia: Option<Inertia>,
    moved: bool,
    manipulating: bool,
    holding: bool,
    held: bool,
}

type Output = INTERACTION_CONTEXT_OUTPUT2;

fn identity() -> MANIPULATION_TRANSFORM {
    MANIPULATION_TRANSFORM {
        scale: 1.0,
        ..Default::default()
    }
}

impl Gesture {
    pub(super) fn active(&self) -> bool {
        !self.contacts.is_empty() || self.inertia.is_some()
    }

    pub(super) fn remove(&mut self, id: u32) {
        if self.contacts.remove(&id).is_some() && !self.active() {
            *self = Self::default();
        }
    }

    fn output(&self, id: u32, flags: u32, current: u32) -> Output {
        Output {
            interaction_id: id,
            interaction_flags: flags,
            input_type: self.input_type,
            contact_count: self.peak,
            current_contact_count: current,
            x: self.position.x,
            y: self.position.y,
            arguments: Default::default(),
        }
    }

    fn manipulation(&self, flags: u32, current: u32, delta: MANIPULATION_TRANSFORM) -> Output {
        let mut out = self.output(INTERACTION_ID_MANIPULATION, flags, current);
        out.arguments.delta = delta;
        out.arguments.cumulative = self.cumulative;
        out.arguments.velocity = self.velocity;
        out
    }

    fn accumulate(&mut self, delta: MANIPULATION_TRANSFORM) {
        self.cumulative.translation_x += delta.translation_x;
        self.cumulative.translation_y += delta.translation_y;
        self.cumulative.rotation += delta.rotation;
        self.cumulative.expansion += delta.expansion;
        self.cumulative.scale *= delta.scale;
    }

    fn update_velocity(&mut self, now: u32, delta: MANIPULATION_TRANSFORM) {
        let Some(previous) = self.last_time.replace(now) else {
            return;
        };
        // Pointer timestamps are DWORD milliseconds. Multiple packets can
        // have the same tick, and a contact can span the DWORD rollover.
        let elapsed = now.wrapping_sub(previous);
        if (1..=i32::MAX as u32).contains(&elapsed) {
            let ms = elapsed as f32;
            self.velocity = MANIPULATION_VELOCITY {
                velocity_x: delta.translation_x / ms,
                velocity_y: delta.translation_y / ms,
                velocity_angular: delta.rotation / ms,
                velocity_expansion: delta.expansion / ms,
            };
        }
    }

    pub(super) fn cancel(&mut self, outputs: &mut Vec<Output>) {
        let flags = INTERACTION_FLAG_END | INTERACTION_FLAG_CANCEL;
        if self.inertia.is_some() {
            outputs.push(self.manipulation(flags | INTERACTION_FLAG_INERTIA, 0, identity()));
        } else if self.manipulating {
            outputs.push(self.manipulation(flags, 0, identity()));
        }
        if self.holding {
            outputs.push(self.output(INTERACTION_ID_HOLD, flags, 0));
        }
        *self = Self::default();
    }

    // Match contacts by ID across adjacent samples. A newly added finger is
    // stationary for this interval, so it cannot introduce a translation.
    fn transform(&mut self, flags: u32) -> MANIPULATION_TRANSFORM {
        let n = self.contacts.len() as f64;
        let mut old = (0.0, 0.0);
        let mut new = (0.0, 0.0);
        for c in self.contacts.values() {
            old.0 += c.previous.x as f64;
            old.1 += c.previous.y as f64;
            new.0 += c.current.x as f64;
            new.1 += c.current.y as f64;
        }
        let (x0, y0) = (old.0 / n, old.1 / n);
        let (x1, y1) = (new.0 / n, new.1 / n);
        self.position = Position {
            x: x1 as f32,
            y: y1 as f32,
        };
        let mut delta = identity();
        if flags & INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_X != 0 {
            delta.translation_x = (x1 - x0) as f32;
        }
        if flags & INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_Y != 0 {
            delta.translation_y = (y1 - y0) as f32;
        }
        if self.contacts.len() > 1 {
            let (mut dot, mut cross, mut before, mut after) = (0.0, 0.0, 0.0, 0.0);
            for c in self.contacts.values() {
                let (ax, ay) = (c.previous.x as f64 - x0, c.previous.y as f64 - y0);
                let (bx, by) = (c.current.x as f64 - x1, c.current.y as f64 - y1);
                dot += ax * bx + ay * by;
                cross += ax * by - ay * bx;
                before += ax.hypot(ay);
                after += bx.hypot(by);
            }
            if flags & INTERACTION_CONFIGURATION_FLAG_MANIPULATION_ROTATION != 0 {
                delta.rotation = cross.atan2(dot) as f32;
            }
            if flags & INTERACTION_CONFIGURATION_FLAG_MANIPULATION_SCALING != 0 && before > 0.0 {
                self.radius = (after / n) as f32;
                delta.scale = (after / before) as f32;
                delta.expansion = ((after - before) / n) as f32;
            }
        }
        delta
    }
}

impl InteractionContext {
    fn units_per_dip(&self) -> f32 {
        if self.measurement_units == INTERACTION_CONTEXT_PROPERTY_MEASUREMENT_UNITS_SCREEN {
            unsafe { crate::user32::window::GetDpiForSystem() as f32 / 96.0 }
        } else {
            2540.0 / 96.0 // hundredths of a millimeter per DIP
        }
    }

    pub(super) fn clear_pending_tap(&mut self) {
        self.gesture.pending_tap = None;
    }

    pub(super) fn possible_double_tap(&self, pointer: Option<POINTER_INFO>) -> bool {
        let Some(tap) = self.gesture.pending_tap else {
            return false;
        };
        // A pointer history is timestamped by the input device. A state
        // query without a pending packet instead uses elapsed host time.
        if let Some(info) = pointer {
            let (x, y) = self.pointer_coords(&info);
            tap.matches(
                info.dw_time,
                info.pointer_type,
                info.source_device,
                Position { x, y },
                TAP_RADIUS_DIP * self.units_per_dip(),
            )
        } else {
            let interval = unsafe { crate::user32::window::GetDoubleClickTime() };
            tap.completed.elapsed().as_millis() <= u128::from(interval)
        }
    }

    pub(super) fn process_frame(&mut self, frame: &[POINTER_INFO], outputs: &mut Vec<Output>) {
        let mut timestamp = None;
        let units_per_dip = self.units_per_dip();
        // SetInertiaParameterInteractionContext uses HIMETRIC for linear
        // displacements, including when the output is in screen pixels.
        let units_per_himetric =
            if self.measurement_units == INTERACTION_CONTEXT_PROPERTY_MEASUREMENT_UNITS_SCREEN {
                f64::from(units_per_dip) * 96.0 / 2540.0
            } else {
                1.0
            };
        for info in frame {
            let id = info.pointer_id;
            if self.filter_pointers != 0 && !self.registered_pointers.contains(&id) {
                continue;
            }
            let flags = info.pointer_flags;
            if flags & POINTER_FLAG_CANCELED != 0 {
                if self.gesture.contacts.contains_key(&id) {
                    self.gesture.cancel(outputs);
                    return;
                }
                continue;
            }
            let (x, y) = self.pointer_coords(info);
            let current = Position { x, y };
            if flags & POINTER_FLAG_DOWN != 0 {
                if self.gesture.contacts.contains_key(&id) {
                    continue;
                }
                if self.gesture.inertia.is_some() {
                    self.gesture.cancel(outputs);
                }
                if !self.gesture.active() {
                    self.gesture = Gesture {
                        started: info.dw_time,
                        input_type: info.pointer_type,
                        source_device: info.source_device,
                        pending_tap: self.gesture.pending_tap.take(),
                        cumulative: identity(),
                        ..Default::default()
                    };
                }
                self.gesture.contacts.insert(
                    id,
                    Contact {
                        origin: current,
                        previous: current,
                        current,
                        lifted: false,
                    },
                );
            } else if flags & (POINTER_FLAG_UPDATE | POINTER_FLAG_UP) != 0 {
                let Some(contact) = self.gesture.contacts.get_mut(&id) else {
                    continue;
                };
                contact.current = current;
                contact.lifted = flags & POINTER_FLAG_UP != 0;
                let distance = (x - contact.origin.x).hypot(y - contact.origin.y);
                self.gesture.outside_tap_radius |= distance > TAP_RADIUS_DIP * units_per_dip;
                self.gesture.moved |= distance > self.settings.hold[2] * units_per_dip;
            } else {
                continue;
            }
            timestamp = Some(info.dw_time);
        }
        let Some(timestamp) = timestamp else { return };
        let gesture = &mut self.gesture;
        let contacts = gesture.contacts.len() as u32;
        let current = gesture.contacts.values().filter(|c| !c.lifted).count() as u32;
        gesture.peak = gesture.peak.max(contacts);
        let manip = self.config_flags[(INTERACTION_ID_MANIPULATION - 1) as usize];
        let tap = self.config_flags[(INTERACTION_ID_TAP - 1) as usize];
        let hold = self.config_flags[(INTERACTION_ID_HOLD - 1) as usize];
        let delta = gesture.transform(manip);
        let translating = in_range(&self.settings.translation, contacts);
        let enabled = manip & INTERACTION_CONFIGURATION_FLAG_MANIPULATION != 0 && translating;
        if enabled {
            let mut flags = INTERACTION_FLAG_NONE;
            let mut delta = delta;
            if !gesture.manipulating {
                flags |= INTERACTION_FLAG_BEGIN;
                gesture.cumulative = identity();
                gesture.last_time = None;
                gesture.velocity = MANIPULATION_VELOCITY::default();
                delta = identity();
            }
            gesture.update_velocity(timestamp, delta);
            gesture.accumulate(delta);
            gesture.manipulating = in_range(&self.settings.translation, current);
            if !gesture.manipulating {
                if current == 0 {
                    gesture.inertia = Inertia::new(
                        gesture.velocity,
                        gesture.radius,
                        manip,
                        &self.inertia_params,
                        units_per_himetric,
                    );
                }
                flags |= if gesture.inertia.is_some() {
                    INTERACTION_FLAG_INERTIA
                } else {
                    INTERACTION_FLAG_END
                };
            }
            outputs.push(gesture.manipulation(flags, current, delta));
        } else if gesture.manipulating {
            gesture.manipulating = false;
            outputs.push(gesture.manipulation(INTERACTION_FLAG_END, current, identity()));
        }

        let can_hold = hold & 1 != 0
            && (gesture.input_type != PT_MOUSE || hold & HOLD_MOUSE != 0)
            && (gesture.peak == 1 || hold & MULTIPLE_FINGER != 0)
            && in_range(&self.settings.hold, contacts)
            && !gesture.moved;
        let elapsed = timestamp.wrapping_sub(gesture.started);
        if can_hold && !gesture.held && elapsed as f32 >= self.settings.hold[3] {
            gesture.held = true;
            gesture.holding = true;
            outputs.push(gesture.output(INTERACTION_ID_HOLD, INTERACTION_FLAG_BEGIN, contacts));
        }
        if gesture.holding && (!can_hold || !in_range(&self.settings.hold, current)) {
            gesture.holding = false;
            let flags = INTERACTION_FLAG_END | if can_hold { 0 } else { INTERACTION_FLAG_CANCEL };
            outputs.push(gesture.output(INTERACTION_ID_HOLD, flags, current));
        }
        if current == 0
            && gesture.inertia.is_none()
            && !gesture.outside_tap_radius
            && !gesture.held
            && tap & INTERACTION_CONFIGURATION_FLAG_TAP != 0
            && (gesture.peak == 1 || tap & MULTIPLE_FINGER != 0)
            && in_range(&self.settings.tap, gesture.peak)
        {
            let mut out = gesture.output(INTERACTION_ID_TAP, INTERACTION_FLAG_NONE, 0);
            let double = tap & TAP_DOUBLE != 0
                && gesture.pending_tap.is_some_and(|first| {
                    first.contacts == gesture.peak
                        && first.matches(
                            gesture.started,
                            gesture.input_type,
                            gesture.source_device,
                            gesture.position,
                            TAP_RADIUS_DIP * units_per_dip,
                        )
                });
            gesture.pending_tap = if !double && tap & TAP_DOUBLE != 0 {
                Some(PendingTap {
                    completed: std::time::Instant::now(),
                    timestamp,
                    input_type: gesture.input_type,
                    source_device: gesture.source_device,
                    position: gesture.position,
                    contacts: gesture.peak,
                })
            } else {
                None
            };
            // INTERACTION_ARGUMENTS_TAP.count is the first u32 in the union.
            out.arguments.delta.translation_x = f32::from_bits(if double { 2 } else { 1 });
            outputs.push(out);
        } else if current == 0 {
            gesture.pending_tap = None;
        }
        gesture.contacts.retain(|_, c| {
            c.previous = c.current;
            !c.lifted
        });
    }
}
