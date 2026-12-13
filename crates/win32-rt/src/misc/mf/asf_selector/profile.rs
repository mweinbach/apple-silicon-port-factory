//! Capture one consistent selector configuration via IMFASFProfile's
//! public interfaces. No foreign callbacks are made during selection.

use super::*;
use crate::misc::mfplat::format_helpers::MF_MT_AUDIO_AVG_BYTES_PER_SECOND;

const EXT_AVERAGE: Guid = guid("48f8a523-305d-422d-8524-2502dda33680");
const EXT_MAXIMUM: Guid = guid("48f8a525-305d-422d-8524-2502dda33680");
const STREAM_BITRATE: Guid = guid("a8e182ed-afc8-43d0-b0d1-f65bad9da558");
const AVG_BITRATE: Guid = guid("20332624-fb0d-4d9e-bd0d-cbf6786c102e");

unsafe fn count(obj: Object, slot: usize) -> Hr<u32> {
    let mut count = 0u32;
    check_hr(com_call_slot(obj, slot, addr_of_mut!(count) as u64, 0, 0))?;
    Ok(count)
}

unsafe fn attr(obj: Object, id: &Guid) -> Hr<Option<u32>> {
    let mut n = 0u32;
    let hr = com_call_slot(obj, 7, id as *const Guid as u64, addr_of_mut!(n) as u64, 0);
    if hr == MF_E_ATTRIBUTENOTFOUND {
        return Ok(None);
    }
    check_hr(hr)?;
    Ok((n != 0).then_some(n))
}

fn mask(number: u16) -> Hr<u128> {
    if !(1..=127).contains(&number) {
        Err(MF_E_INVALIDSTREAMNUMBER)
    } else {
        Ok(1u128 << number)
    }
}

unsafe fn track(profile: Object, index: u32) -> Hr<Track> {
    let mut number = 0u16;
    let config = receive_com(|out| {
        com_call_slot(
            profile,
            34,
            index as u64,
            addr_of_mut!(number) as u64,
            out as u64,
        )
    })?;
    let mask = mask(number)?;
    let cfg = config.as_ptr();
    let maximum = attr(cfg, &EXT_MAXIMUM)?;
    let mut average = attr(cfg, &EXT_AVERAGE)?.or(attr(cfg, &STREAM_BITRATE)?);
    if average.is_none() {
        let mt = receive_com(|out| com_call_slot(cfg, 36, out as u64, 0, 0))?;
        average = attr(mt.as_ptr(), &AVG_BITRATE)?;
        if average.is_none() {
            average = attr(mt.as_ptr(), &MF_MT_AUDIO_AVG_BYTES_PER_SECOND)?
                .and_then(|bytes| bytes.checked_mul(8));
        }
    }
    Ok(Track {
        number,
        mask,
        maximum,
        average,
        priority: usize::MAX,
    })
}

unsafe fn exclusion(profile: Object, index: u32, known: u128) -> Hr<Exclusion> {
    let object = receive_com(|out| com_call_slot(profile, 40, index as u64, out as u64, 0))?;
    let p = object.as_ptr();
    let mut kind = Guid::ZERO;
    check_hr(com_call_slot(p, 3, addr_of_mut!(kind) as u64, 0, 0))?;
    let n = count(p, 5)?;
    if n == 0 || n > known.count_ones() {
        return Err(MF_E_INVALIDREQUEST);
    }
    let mut records = Vec::with_capacity(n as usize);
    let mut members = 0u128;
    for i in 0..n {
        // A valid ASF profile contains at most 127 distinct stream numbers.
        // Check the reported size before indexing, including on guest COM.
        let mut numbers = [0u16; 127];
        let mut size = numbers.len() as u32;
        check_hr(com_call_slot(
            p,
            6,
            i as u64,
            numbers.as_mut_ptr() as u64,
            addr_of_mut!(size) as u64,
        ))?;
        if size == 0 || size as usize > numbers.len() {
            return Err(MF_E_INVALIDREQUEST);
        }
        let mut record = 0u128;
        for &number in &numbers[..size as usize] {
            let stream = mask(number)?;
            if stream & known == 0 {
                return Err(MF_E_INVALIDSTREAMNUMBER);
            }
            if stream & members != 0 {
                return Err(MF_E_INVALIDREQUEST);
            }
            record |= stream;
            members |= stream;
        }
        records.push(record);
    }
    Ok(Exclusion {
        object,
        members,
        records,
        kind,
    })
}

unsafe fn priorities(profile: Object, tracks: &mut [Track]) -> Hr<u128> {
    let object = match receive_com(|out| com_call_slot(profile, 44, out as u64, 0, 0)) {
        Ok(object) => object,
        Err(MF_E_NOT_FOUND | E_NOTIMPL) => return Ok(0),
        Err(hr) => return Err(hr),
    };
    let n = count(object.as_ptr(), 3)?;
    if n as usize > tracks.len() {
        return Err(MF_E_INVALIDREQUEST);
    }
    let mut mandatory = 0u128;
    for i in 0..n {
        let mut number = 0u16;
        let mut flags = 0u16;
        check_hr(com_call_slot(
            object.as_ptr(),
            4,
            i as u64,
            addr_of_mut!(number) as u64,
            addr_of_mut!(flags) as u64,
        ))?;
        let entry = tracks
            .iter_mut()
            .find(|t| t.number == number)
            .ok_or(MF_E_INVALIDSTREAMNUMBER)?;
        if entry.priority != usize::MAX {
            return Err(MF_E_INVALIDREQUEST);
        }
        entry.priority = i as usize;
        if flags != 0 {
            mandatory |= entry.mask;
        }
    }
    Ok(mandatory)
}

fn group(tracks: &[Track], exclusions: &[Exclusion]) -> Vec<Output> {
    let mut seen = 0u128;
    let mut outputs = Vec::new();
    for track in tracks {
        if track.mask & seen != 0 {
            continue;
        }
        let mut members = track.mask;
        loop {
            let before = members;
            for mutex in exclusions {
                if mutex.members & members != 0 {
                    members |= mutex.members;
                }
            }
            if before == members {
                break;
            }
        }
        let indices = exclusions
            .iter()
            .enumerate()
            .filter_map(|(i, e)| (e.members & members != 0).then_some(i))
            .collect();
        outputs.push(Output {
            members,
            exclusions: indices,
        });
        seen |= members;
    }
    outputs
}

impl Selector {
    pub(super) unsafe fn read(profile: Object) -> Hr<Self> {
        let n = count(profile, 33)?;
        if n == 0 || n > 127 {
            return Err(E_INVALIDARG);
        }
        let mut known = 0u128;
        let mut tracks = Vec::with_capacity(n as usize);
        for i in 0..n {
            let track = track(profile, i)?;
            if track.mask & known != 0 {
                return Err(MF_E_INVALIDSTREAMNUMBER);
            }
            known |= track.mask;
            tracks.push(track);
        }
        let mut exclusions = Vec::new();
        for i in 0..count(profile, 39)? {
            exclusions.push(exclusion(profile, i, known)?);
        }
        let mandatory = priorities(profile, &mut tracks)?;
        let outputs = group(&tracks, &exclusions);
        let mut record = Vec::with_capacity(exclusions.len());
        for e in &exclusions {
            let required = e.members & mandatory;
            let choice = if required != 0 {
                Some(
                    e.records
                        .iter()
                        .position(|&r| r & required == required)
                        .ok_or(MF_E_INVALIDREQUEST)?,
                )
            } else if e.kind == BITRATE {
                None
            } else {
                // Language and presentation records are user-selectable.
                // Prefer the first record until the caller chooses another.
                Some(0)
            };
            record.push(choice);
        }
        let options = Mutex::new(Options {
            flags: 0,
            selection: vec![ALL; outputs.len()],
            record,
        });
        Ok(Self {
            tracks,
            exclusions,
            outputs,
            mandatory,
            options,
        })
    }
}
