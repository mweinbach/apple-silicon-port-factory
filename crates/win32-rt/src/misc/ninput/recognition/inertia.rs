//! Inertia runs on ProcessInertiaInteractionContext calls, never a worker.
//! The SDK exposes each axis group as either a deceleration or a desired
//! displacement. Integrate constant deceleration up to the stopping time,
//! so the result is independent of how often the caller drives the timer.

use super::*;
use std::time::Instant;

#[derive(Clone, Copy, Debug, Default)]
struct Motion {
    speed: f64,
    deceleration: f64,
}

impl Motion {
    fn new(speed: f32, enabled: bool, params: &HashMap<u32, f32>, key: u32, units: f64) -> Self {
        if !enabled || !speed.is_finite() || speed == 0.0 {
            return Self::default();
        }
        let speed = f64::from(speed);
        // The local recognizer has no host inertia profile. Apply explicit
        // overrides only. No configured rate or distance means no coasting.
        let deceleration = if let Some(&distance) = params.get(&(key + 1)) {
            speed * speed / (2.0 * f64::from(distance) * units)
        } else {
            f64::from(params.get(&key).copied().unwrap_or(0.0)) * units
        };
        if !deceleration.is_finite() || deceleration <= 0.0 {
            return Self::default();
        }
        Self {
            speed,
            deceleration,
        }
    }

    fn step(&mut self, dt: f64) -> f32 {
        if self.speed == 0.0 {
            return 0.0;
        }
        let stop = self.speed.abs() / self.deceleration;
        let t = dt.min(stop);
        let previous = self.speed;
        self.speed = if dt >= stop {
            0.0
        } else {
            previous - previous.signum() * self.deceleration * t
        };
        ((previous + self.speed) * t * 0.5) as f32
    }
}

#[derive(Clone, Debug)]
pub(super) struct Inertia {
    previous: Instant,
    // Guest timestamps belong to one inertia run, not to the handle.
    guest_ms: Option<u32>,
    initial_time_set: bool,
    direction: Position,
    translation: Motion,
    rotation: Motion,
    expansion: Motion,
    radius: f32,
}

impl Inertia {
    pub(super) fn new(
        v: MANIPULATION_VELOCITY,
        radius: f32,
        flags: u32,
        params: &HashMap<u32, f32>,
        units_per_himetric: f64,
    ) -> Option<Self> {
        let speed = v.velocity_x.hypot(v.velocity_y);
        let motion = Self {
            previous: Instant::now(),
            guest_ms: None,
            initial_time_set: false,
            direction: if speed > 0.0 {
                Position {
                    x: v.velocity_x / speed,
                    y: v.velocity_y / speed,
                }
            } else {
                Position::default()
            },
            translation: Motion::new(
                speed,
                flags & INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_INERTIA != 0,
                params,
                INERTIA_PARAMETER_TRANSLATION_DECELERATION,
                units_per_himetric,
            ),
            rotation: Motion::new(
                v.velocity_angular,
                flags & INTERACTION_CONFIGURATION_FLAG_MANIPULATION_ROTATION_INERTIA != 0,
                params,
                INERTIA_PARAMETER_ROTATION_DECELERATION,
                1.0,
            ),
            expansion: Motion::new(
                v.velocity_expansion,
                radius > 0.0
                    && flags & INTERACTION_CONFIGURATION_FLAG_MANIPULATION_SCALING_INERTIA != 0,
                params,
                INERTIA_PARAMETER_EXPANSION_DECELERATION,
                units_per_himetric,
            ),
            radius,
        };
        motion.active().then_some(motion)
    }

    fn active(&self) -> bool {
        self.translation.speed != 0.0 || self.rotation.speed != 0.0 || self.expansion.speed != 0.0
    }

    fn step(&mut self, dt_ms: f64) -> (MANIPULATION_TRANSFORM, MANIPULATION_VELOCITY) {
        let distance = self.translation.step(dt_ms);
        let expansion = self.expansion.step(dt_ms).max(-self.radius);
        let mut delta = MANIPULATION_TRANSFORM {
            translation_x: distance * self.direction.x,
            translation_y: distance * self.direction.y,
            rotation: self.rotation.step(dt_ms),
            expansion,
            ..identity()
        };
        if self.radius > 0.0 {
            delta.scale = (self.radius + expansion) / self.radius;
            self.radius += expansion;
            if self.radius == 0.0 {
                self.expansion = Motion::default();
            }
        }
        let velocity = MANIPULATION_VELOCITY {
            velocity_x: self.translation.speed as f32 * self.direction.x,
            velocity_y: self.translation.speed as f32 * self.direction.y,
            velocity_angular: self.rotation.speed as f32,
            velocity_expansion: self.expansion.speed as f32,
        };
        (delta, velocity)
    }
}

impl Gesture {
    pub(in crate::misc::ninput) fn inertia_end(
        &self,
    ) -> Option<(MANIPULATION_TRANSFORM, u32, u32, u32)> {
        let mut motion = self.inertia.clone()?;
        let duration = |axis: Motion| {
            if axis.speed == 0.0 {
                0.0
            } else {
                axis.speed.abs() / axis.deceleration
            }
        };
        let translation = duration(motion.translation);
        let rotation = duration(motion.rotation);
        let mut expansion = duration(motion.expansion);
        // Contraction can reach radius zero before deceleration stops it.
        let speed = -motion.expansion.speed;
        let radius = f64::from(motion.radius);
        let discriminant = speed * speed - 2.0 * motion.expansion.deceleration * radius;
        if speed > 0.0 && discriminant > 0.0 {
            expansion = 2.0 * radius / (speed + discriminant.sqrt());
        }
        let (delta, _) = motion.step(f64::INFINITY);
        Some((
            delta,
            translation.ceil() as u32,
            rotation.ceil() as u32,
            expansion.ceil() as u32,
        ))
    }

    pub(in crate::misc::ninput) fn predict(&self, ms: f64) -> MANIPULATION_TRANSFORM {
        self.inertia
            .clone()
            .map_or_else(identity, |mut motion| motion.step(ms).0)
    }

    pub(in crate::misc::ninput) fn set_initial_ms(&mut self, ms: u32) -> bool {
        let Some(motion) = self.inertia.as_mut() else {
            return false;
        };
        if motion.initial_time_set {
            return false;
        }
        motion.initial_time_set = true;
        motion.guest_ms = Some(ms);
        true
    }

    pub(in crate::misc::ninput) fn tick_guest(&mut self, ms: u32) -> Result<Option<Output>, ()> {
        let Some(motion) = self.inertia.as_mut() else {
            return Ok(None);
        };
        let elapsed = ms.wrapping_sub(*motion.guest_ms.get_or_insert(ms));
        if elapsed > 0x8000_0000 || (elapsed == 0x8000_0000 && ms >= 0x8000_0000) {
            return Err(());
        }
        motion.guest_ms = Some(ms);
        if elapsed == 0 {
            return Ok(None);
        }
        motion.previous = Instant::now();
        Ok(self.advance(f64::from(elapsed)))
    }

    pub(in crate::misc::ninput) fn tick(&mut self, now: Instant) -> Option<Output> {
        let motion = self.inertia.as_mut()?;
        let dt = now.saturating_duration_since(motion.previous).as_secs_f64() * 1000.0;
        if dt == 0.0 {
            return None;
        }
        motion.previous = now;
        motion.guest_ms = None;
        self.advance(dt)
    }

    fn advance(&mut self, dt: f64) -> Option<Output> {
        let motion = self.inertia.as_mut()?;
        let (delta, velocity) = motion.step(dt);
        let done = !motion.active();
        self.velocity = velocity;
        self.position.x += delta.translation_x;
        self.position.y += delta.translation_y;
        self.accumulate(delta);
        let mut flags = INTERACTION_FLAG_INERTIA;
        if done {
            self.inertia = None;
            flags |= INTERACTION_FLAG_END;
        }
        Some(self.manipulation(flags, 0, delta))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_inertia_is_configured_in_himetric_even_with_pixel_coordinates() {
        let params = HashMap::from([(INERTIA_PARAMETER_TRANSLATION_DISPLACEMENT, 2540.0)]);
        let velocity = MANIPULATION_VELOCITY {
            velocity_x: 1.0,
            ..Default::default()
        };
        let mut motion = Inertia::new(velocity, 0.0, 0x20, &params, 96.0 / 2540.0).unwrap();
        let (delta, _) = motion.step(500.0);
        assert_eq!(delta.translation_x, 96.0);
        assert!(!motion.active());
    }

    #[test]
    fn timer_intervals_integrate_to_the_configured_displacements_without_reversing() {
        let params = HashMap::from([
            (INERTIA_PARAMETER_TRANSLATION_DISPLACEMENT, 100.0),
            (INERTIA_PARAMETER_ROTATION_ANGLE, 0.25),
            (INERTIA_PARAMETER_EXPANSION_DECELERATION, 0.1),
        ]);
        let velocity = MANIPULATION_VELOCITY {
            velocity_x: 3.0,
            velocity_y: 4.0,
            velocity_angular: -0.05,
            velocity_expansion: -2.0,
        };
        let mut motion = Inertia::new(velocity, 10.0, 0xe0, &params, 1.0).unwrap();
        let (first, v) = motion.step(10.0);
        assert!((first.translation_x - 26.25).abs() < 1e-5);
        assert_eq!(first.translation_y, 35.0);
        assert_eq!((v.velocity_x, v.velocity_y), (2.25, 3.0));
        assert_eq!(first.expansion, -10.0);
        assert_eq!(first.scale, 0.0);
        assert!((first.rotation + 0.25).abs() < 1e-6);
        let (last, v) = motion.step(1000.0);
        assert!((first.translation_x + last.translation_x - 60.0).abs() < 1e-5);
        assert_eq!(first.translation_y + last.translation_y, 80.0);
        assert_eq!((last.expansion, last.rotation), (0.0, 0.0));
        assert_eq!((v.velocity_x, v.velocity_y), (0.0, 0.0));
        assert!(!motion.active());
        assert!(Inertia::new(velocity, 10.0, 0, &params, 1.0).is_none());
    }
}
