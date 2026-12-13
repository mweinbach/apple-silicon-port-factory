//! A single source snapshot feeds SYSTEM_BATTERY_STATE and the two power
//! notifications. Windows SDK winnt.h (SYSTEM_POWER_CONDITION) and poclass.h
//! (unknown values). Apple IOPSKeys.h documents relative capacity, minutes,
//! millivolts and milliamperes. No battery monitoring is enabled here.

const UNKNOWN_CAPACITY: u32 = u32::MAX;
const UNKNOWN_RATE: i32 = i32::MIN;
const UNKNOWN_TIME: u32 = u32::MAX;

pub(super) unsafe fn write_state(
    output: *mut std::ffi::c_void,
    size: u32,
    query: impl FnOnce() -> Option<BatterySnapshot>,
) -> i32 {
    write_snapshot(
        "SystemBatteryState",
        output,
        size,
        query,
        BatterySnapshot::bytes,
    )
}

pub(super) unsafe fn write_snapshot<const N: usize>(
    level: &str,
    output: *mut std::ffi::c_void,
    size: u32,
    query: impl FnOnce() -> Option<BatterySnapshot>,
    encode: impl FnOnce(BatterySnapshot) -> [u8; N],
) -> i32 {
    if output.is_null() || (size as usize) < N {
        return super::STATUS_BUFFER_TOO_SMALL;
    }
    if !super::accessible(output.cast::<[u8; N]>(), true) {
        return super::STATUS_ACCESS_VIOLATION;
    }
    let Some(snapshot) = query() else {
        // The provider can be temporarily absent during a power-source
        // change. Do not infer AC, battery presence or absence from that.
        log::warn!("CallNtPowerInformation({level}): no consistent power source snapshot");
        return super::STATUS_NOT_IMPLEMENTED;
    };
    output.cast::<[u8; N]>().write_unaligned(encode(snapshot));
    super::STATUS_SUCCESS
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Supply {
    Ac = 0,      // PoAc
    Battery = 1, // PoDc
    Ups = 2,     // PoHot
}

#[cfg(any(target_os = "macos", test))]
impl Supply {
    pub(super) fn from_name(name: &[u8]) -> Option<Self> {
        match name {
            b"AC Power" => Some(Self::Ac),
            b"Battery Power" => Some(Self::Battery),
            b"UPS Power" => Some(Self::Ups),
            _ => None,
        }
    }
}

// IOPowerSources.h documents these as returned by
// IOPSGetProvidingPowerSourceType. Its result is borrowed from the snapshot.
#[cfg(target_os = "macos")]
pub(super) unsafe fn supply(snapshot: *const std::ffi::c_void) -> Option<Supply> {
    type CFRef = *const std::ffi::c_void;
    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOPSGetProvidingPowerSourceType(snapshot: CFRef) -> CFRef;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringGetCString(string: CFRef, buf: *mut u8, len: isize, encoding: u32) -> u8;
    }
    let current = IOPSGetProvidingPowerSourceType(snapshot);
    let mut text = [0u8; 32];
    if current.is_null()
        || CFStringGetCString(current, text.as_mut_ptr(), text.len() as isize, 0x0800_0100) == 0
    {
        return None;
    }
    Supply::from_name(std::ffi::CStr::from_bytes_until_nul(&text).ok()?.to_bytes())
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Batteries {
    pub(super) internal: bool,
    pub(super) ups: bool,
}

impl Batteries {
    pub(super) fn any(self) -> bool {
        self.internal || self.ups
    }
}

// A present battery or UPS. Capacity is a pair of readings in consistent,
// source-specific units. A missing reading is distinct from an empty battery.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Sample {
    pub(super) ups: bool,
    pub(super) charging: bool,
    pub(super) discharging: bool,
    pub(super) maximum: Option<i32>,
    pub(super) remaining: Option<i32>,
    pub(super) current_ma: Option<i32>,
    pub(super) voltage_mv: Option<i32>,
    pub(super) minutes: Option<i32>,
}

impl Sample {
    // IOPSKeys.h defines the per-source Power Source State separately
    // from the computer's active provider. A UPS can itself run on AC
    // power or draw from its battery. Only connected sources get here.
    #[cfg(any(target_os = "macos", test))]
    pub(super) fn connected(ups: bool, state: &str, charging: bool) -> Option<Self> {
        let discharging = match state {
            "AC Power" => false,
            "Battery Power" if !charging => true,
            _ => return None,
        };
        Some(Self {
            ups,
            charging,
            discharging,
            ..Self::default()
        })
    }

    fn capacity(self) -> Option<(u32, u32)> {
        let max = u32::try_from(self.maximum?).ok()?;
        let now = u32::try_from(self.remaining?).ok()?;
        (max != 0 && now <= max).then_some((max, now))
    }

    fn rate(self) -> Option<i32> {
        let current = i64::from(self.current_ma?).abs();
        if current == 0 {
            return Some(0);
        }
        let voltage = self.voltage_mv?;
        if voltage <= 0 {
            return None;
        }
        let mw = i32::try_from((current * i64::from(voltage)) / 1000).ok()?;
        match (self.charging, self.discharging) {
            (true, false) => Some(mw),
            (false, true) => Some(-mw),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct BatterySnapshot {
    pub(super) supply: Supply,
    pub(super) batteries: Batteries,
    sample: Sample,
}

impl BatterySnapshot {
    pub(super) fn from_samples(supply: Supply, samples: &[Sample]) -> Option<Self> {
        let batteries = Batteries {
            internal: samples.iter().any(|s| !s.ups),
            ups: samples.iter().any(|s| s.ups),
        };
        // AC with an empty source list is a desktop without a battery.
        // A claimed finite supply with no matching source is inconsistent.
        if (supply == Supply::Battery && !batteries.internal)
            || (supply == Supply::Ups && !batteries.ups)
        {
            return None;
        }
        let use_ups = supply == Supply::Ups || !batteries.internal;
        let mut selected = samples.iter().filter(|s| s.ups == use_ups).copied();
        let mut sample = selected.next().unwrap_or_default();
        for next in selected {
            // Independent providers can report different capacity units.
            // Do not add their readings or pick one provider's percentage.
            sample = Sample {
                charging: sample.charging || next.charging,
                discharging: sample.discharging || next.discharging,
                ..Sample::default()
            };
        }
        if sample.charging && sample.discharging {
            return None;
        }
        Some(Self {
            supply,
            batteries,
            sample,
        })
    }

    #[cfg(any(target_os = "ios", test))]
    pub(super) fn mobile(state: isize, fraction: f32) -> Option<Self> {
        let supply = match state {
            1 => Supply::Battery, // UIDeviceBatteryStateUnplugged
            2 | 3 => Supply::Ac,  // Charging or Full
            _ => return None,
        };
        let remaining = (0.0..=1.0)
            .contains(&fraction)
            .then(|| (fraction * 100.0).round() as i32);
        let sample = Sample {
            charging: state == 2,
            discharging: state == 1,
            maximum: Some(100),
            remaining,
            ..Sample::default()
        };
        Self::from_samples(supply, &[sample])
    }

    pub(super) fn percentage(self) -> Option<u32> {
        let (max, now) = self.sample.capacity()?;
        Some((u64::from(now) * 100 / u64::from(max)) as u32)
    }

    pub(super) fn bytes(self) -> [u8; 32] {
        let mut out = [0u8; 32];
        out[0] = (self.supply == Supply::Ac) as u8;
        out[1] = self.batteries.any() as u8;
        if !self.batteries.any() {
            // No battery. The time remaining is zero in this case.
            return out;
        }
        let sample = self.sample;
        out[2] = sample.charging as u8;
        out[3] = sample.discharging as u8;
        // No Windows battery miniport tag or manufacturer alert thresholds.
        let (maximum, remaining) = sample
            .capacity()
            .unwrap_or((UNKNOWN_CAPACITY, UNKNOWN_CAPACITY));
        out[8..12].copy_from_slice(&maximum.to_le_bytes());
        out[12..16].copy_from_slice(&remaining.to_le_bytes());
        out[16..20].copy_from_slice(&sample.rate().unwrap_or(UNKNOWN_RATE).to_le_bytes());
        let seconds = sample
            .minutes
            .filter(|_| sample.discharging)
            .and_then(|v| u32::try_from(v).ok())
            .and_then(|v| v.checked_mul(60))
            .unwrap_or(UNKNOWN_TIME);
        out[20..24].copy_from_slice(&seconds.to_le_bytes());
        out[24..28].copy_from_slice(&UNKNOWN_CAPACITY.to_le_bytes());
        out[28..32].copy_from_slice(&UNKNOWN_CAPACITY.to_le_bytes());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    #[test]
    fn missing_snapshot_and_short_output_leave_guest_memory_untouched() {
        unsafe {
            let mut raw = [0xddu8; 34];
            let out = raw.as_mut_ptr().add(1).cast();
            assert_eq!(
                write_state(out, 31, || unreachable!()),
                super::super::STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(
                write_state(usize::MAX as *mut _, 32, || unreachable!()),
                super::super::STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                write_state(out, 32, || None),
                super::super::STATUS_NOT_IMPLEMENTED
            );
            assert_eq!(raw, [0xdd; 34]);
            let snap = BatterySnapshot::mobile(2, 0.75).unwrap();
            assert_eq!(
                write_state(out, 32, || Some(snap)),
                super::super::STATUS_SUCCESS
            );
            assert_eq!(raw[1..33], snap.bytes());
            assert_eq!((raw[0], raw[33]), (0xdd, 0xdd));
        }
    }

    #[test]
    fn battery_record_uses_signed_milliwatts_and_checked_seconds() {
        let sample = Sample {
            maximum: Some(200),
            remaining: Some(75),
            discharging: true,
            minutes: Some(28),
            current_ma: Some(-900),
            voltage_mv: Some(12_000),
            ..Sample::default()
        };
        let snap = BatterySnapshot::from_samples(Supply::Battery, &[sample]).unwrap();
        assert_eq!(snap.percentage(), Some(37));
        let bytes = snap.bytes();
        assert_eq!(&bytes[..4], &[0, 1, 0, 1]);
        assert_eq!(word(&bytes, 8), 200);
        assert_eq!(word(&bytes, 12), 75);
        assert_eq!(word(&bytes, 16) as i32, -10_800);
        assert_eq!(word(&bytes, 20), 28 * 60);
        assert_eq!(word(&bytes, 24), UNKNOWN_CAPACITY);
        assert_eq!(word(&bytes, 28), UNKNOWN_CAPACITY);
        let charging = Sample {
            charging: true,
            discharging: false,
            ..sample
        };
        let bytes = BatterySnapshot::from_samples(Supply::Ac, &[charging])
            .unwrap()
            .bytes();
        assert_eq!(&bytes[..4], &[1, 1, 1, 0]);
        assert_eq!(word(&bytes, 16), 10_800);
        assert_eq!(word(&bytes, 20), UNKNOWN_TIME);
    }

    #[test]
    fn inconsistent_missing_or_overflowing_readings_do_not_imply_full_charge() {
        let mut sample = Sample {
            discharging: true,
            minutes: Some(i32::MAX),
            voltage_mv: Some(i32::MAX),
            current_ma: Some(i32::MIN),
            ..Sample::default()
        };
        for (maximum, remaining) in [
            (None, None),
            (Some(0), Some(0)),
            (Some(100), Some(-1)),
            (Some(100), Some(101)),
        ] {
            sample.maximum = maximum;
            sample.remaining = remaining;
            let snap = BatterySnapshot::from_samples(Supply::Battery, &[sample]).unwrap();
            assert_eq!(snap.percentage(), None);
            let bytes = snap.bytes();
            assert_eq!(word(&bytes, 8), UNKNOWN_CAPACITY);
            assert_eq!(word(&bytes, 12), UNKNOWN_CAPACITY);
            assert_eq!(word(&bytes, 16) as i32, UNKNOWN_RATE);
            assert_eq!(word(&bytes, 20), UNKNOWN_TIME);
        }
        assert!(BatterySnapshot::mobile(0, 1.0).is_none());
        assert_eq!(BatterySnapshot::mobile(1, -1.0).unwrap().percentage(), None);
        assert_eq!(
            BatterySnapshot::mobile(1, f32::NAN).unwrap().percentage(),
            None
        );
        assert_eq!(
            BatterySnapshot::mobile(1, 0.0).unwrap().percentage(),
            Some(0)
        );
    }

    #[test]
    fn provider_distinguishes_desktops_internal_batteries_and_ups() {
        assert_eq!(Supply::from_name(b"UPS Power"), Some(Supply::Ups));
        assert_eq!(Supply::from_name(b"Off Line"), None);
        assert!(Sample::connected(true, "Off Line", false).is_none());
        assert!(Sample::connected(true, "UPS Power", false).is_none());
        assert!(Sample::connected(false, "Battery Power", true).is_none());
        assert!(BatterySnapshot::from_samples(Supply::Battery, &[]).is_none());
        let empty = BatterySnapshot::from_samples(Supply::Ac, &[]).unwrap();
        assert_eq!(empty.percentage(), None);
        assert_eq!(&empty.bytes()[..4], &[1, 0, 0, 0]);
        assert_eq!(word(&empty.bytes(), 20), 0);
        let ups = Sample {
            maximum: Some(40),
            remaining: Some(10),
            ..Sample::connected(true, "Battery Power", false).unwrap()
        };
        let internal = Sample {
            maximum: Some(100),
            remaining: Some(90),
            ..Sample::connected(false, "AC Power", true).unwrap()
        };
        let sources = [ups, internal];
        let snap = BatterySnapshot::from_samples(Supply::Ups, &sources).unwrap();
        assert_eq!(&snap.bytes()[..4], &[0, 1, 0, 1]);
        assert!(snap.batteries.ups && snap.batteries.internal);
        assert_eq!(snap.supply as u32, 2);
        assert_eq!(snap.percentage(), Some(25));
        let snap = BatterySnapshot::from_samples(Supply::Ac, &sources).unwrap();
        assert_eq!(&snap.bytes()[..4], &[1, 1, 1, 0]);
        assert_eq!(snap.percentage(), Some(90));
        assert_eq!(
            BatterySnapshot::from_samples(Supply::Ups, &[ups, ups])
                .unwrap()
                .percentage(),
            None
        );
    }
}
