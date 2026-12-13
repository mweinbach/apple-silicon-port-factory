//! Playback controls for the playlist. Never call a native source while
//! holding the queue lock. Subsequent segments start at zero, including
//! duplicate entries that share the same native source.

use super::*;
use crate::misc::mf::media_helpers::segment_offset;
use crate::misc::mferror::{
    MF_E_INVALID_POSITION, MF_E_INVALID_STATE_TRANSITION, MF_E_UNSUPPORTED_TIME_FORMAT,
};

pub(super) const SEGMENT_OFFSET: Guid = guid("c8b8be77-869c-431d-812e-169693f65a39");

impl Sequence {
    unsafe fn launch(
        self: &Arc<Self>,
        segment: Arc<Segment>,
        pd: Object,
        position: *const u8,
    ) -> Hr<()> {
        let plan = segment.selected(pd)?;
        segment.backend.subscribe(self)?;
        check_hr(com_call_slot(
            segment.backend.source.as_ptr(),
            9,
            plan.as_ptr() as u64,
            0,
            position as u64,
        ))?;
        let prior = {
            let mut state = self.lock();
            state.active()?;
            state.phase = Phase::Playing;
            (state.current.replace(segment), state.preroll.take())
        };
        drop(prior);
        Ok(())
    }

    unsafe fn play(
        self: &Arc<Self>,
        pd: Object,
        format: *const Guid,
        position: *const u8,
    ) -> Hr<()> {
        if pd.is_null() || position.is_null() {
            return Err(E_POINTER);
        }
        let requested = self.live(pd)?;
        let format = read_guid(format).unwrap_or(Guid::ZERO);
        let (next, offset) = if format == SEGMENT_OFFSET {
            let (id, ticks) = segment_offset(position).ok_or(MF_E_INVALID_POSITION)?;
            let state = self.lock();
            let index = state.find(id)?;
            (state.entries[index].segment.clone(), Some(ticks))
        } else if format == Guid::ZERO {
            let ticks = match position.cast::<u16>().read_unaligned() {
                0 => None,
                20 => Some(position.add(8).cast::<i64>().read_unaligned()),
                _ => return Err(MF_E_INVALID_POSITION),
            };
            (requested.clone(), ticks)
        } else {
            return Err(MF_E_UNSUPPORTED_TIME_FORMAT);
        };
        if offset.is_some_and(|v| v < 0) {
            return Err(MF_E_INVALID_POSITION);
        }
        let (active, preroll, phase) = {
            let state = self.lock();
            (state.current.clone(), state.preroll.clone(), state.phase)
        };
        let switching = active.as_ref().is_some_and(|s| !Arc::ptr_eq(s, &next));
        let selected = if Arc::ptr_eq(&next, &requested) {
            ComPtr::retain(pd).ok_or(E_POINTER)?
        } else {
            next.presentation()?
        };
        let ticks = offset.or_else(|| switching.then_some(0));
        let value = ticks.map_or([0u64; 3], |t| [20, t as u64, 0]);
        let plan = next.selected(selected.as_ptr())?;
        next.backend.subscribe(self)?;
        if let Some(old) =
            active.filter(|_| switching && matches!(phase, Phase::Playing | Phase::Paused))
        {
            if !Arc::ptr_eq(&old.backend, &next.backend) {
                check_hr(com_call_slot(old.backend.source.as_ptr(), 10, 0, 0, 0))?;
                self.lock().phase = Phase::Stopped;
            }
            self.end_segment(false)?;
        }
        if switching && preroll.as_ref().is_some_and(|s| !Arc::ptr_eq(s, &next)) {
            self.end_segment(true)?;
        }
        if format == SEGMENT_OFFSET && (switching || !Arc::ptr_eq(&next, &requested)) {
            self.announce(&next)?;
        }
        check_hr(com_call_slot(
            next.backend.source.as_ptr(),
            9,
            plan.as_ptr() as u64,
            0,
            value.as_ptr() as u64,
        ))?;
        let old = {
            let mut state = self.lock();
            state.active()?;
            state.phase = Phase::Playing;
            let previous = state.current.replace(next);
            let prior = if switching {
                state.preroll.take()
            } else {
                None
            };
            (previous, prior)
        };
        drop(old);
        Ok(())
    }

    pub(super) unsafe fn refresh(self: &Arc<Self>) -> Hr<()> {
        let (phase, last, next, previous) = {
            let mut state = self.lock();
            state.active()?;
            let Some(active) = state.current.as_ref() else {
                return Ok(());
            };
            if state.phase == Phase::Stopped {
                return Ok(());
            }
            let index = state.find(active.id)?;
            let last = state.entries[index].last;
            let next = if last {
                None
            } else {
                state
                    .entries
                    .get(index + 1)
                    .map(|item| item.segment.clone())
            };
            let same = match (&next, &state.preroll) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            };
            if same && state.phase != Phase::Waiting {
                return Ok(());
            }
            let previous = std::mem::replace(&mut state.preroll, next.clone());
            (state.phase, last, next, previous)
        };
        if previous.is_some() && phase != Phase::Waiting {
            self.end_segment(true)?;
        }
        if let Some(segment) = next {
            if !previous.as_ref().is_some_and(|p| Arc::ptr_eq(p, &segment)) {
                self.announce(&segment)?;
            }
            if phase == Phase::Waiting {
                self.end_segment(false)?;
                let value = [20u64, 0, 0];
                self.launch(
                    segment.clone(),
                    segment.master.as_ptr(),
                    value.as_ptr().cast(),
                )?;
            }
        } else if last && phase == Phase::Waiting {
            self.lock().phase = Phase::Stopped;
            self.signal(ME_END_OF_PRESENTATION, S_OK)?;
        }
        Ok(())
    }

    pub(super) unsafe fn end(self: &Arc<Self>, force: bool) -> Hr<()> {
        let (active, same_backend) = {
            let state = self.lock();
            state.active()?;
            if !matches!(state.phase, Phase::Playing | Phase::Paused) {
                return Err(MF_E_INVALIDREQUEST);
            }
            let active = state.current()?;
            let same = state
                .preroll
                .as_ref()
                .is_some_and(|next| Arc::ptr_eq(&active.backend, &next.backend));
            (active, same)
        };
        if force && !same_backend {
            check_hr(com_call_slot(active.backend.source.as_ptr(), 10, 0, 0, 0))?;
        }
        self.lock().phase = Phase::Waiting;
        self.refresh()
    }

    pub(super) unsafe fn delete(self: &Arc<Self>, id: u32) -> Hr<()> {
        let (item, old, was_running) = {
            let mut state = self.lock();
            let index = state.find(id)?;
            let mut old = None;
            let mut running = false;
            if state.current.as_ref().is_some_and(|active| active.id == id) {
                running = state.phase != Phase::Stopped;
                state.phase = Phase::Stopped;
                old = Some((state.current.take(), state.preroll.take()));
            }
            (state.entries.remove(index), old, running)
        };
        self.remember(&item.segment);
        if let Some((Some(active), _)) = old {
            if was_running {
                let hr = com_call_slot(active.backend.source.as_ptr(), 10, 0, 0, 0);
                if hr < 0 && hr != MF_E_INVALID_STATE_TRANSITION {
                    return Err(hr);
                }
                if item.last {
                    self.signal(ME_END_OF_PRESENTATION, S_OK)?;
                } else {
                    self.end_segment(false)?;
                }
            }
        }
        self.refresh()
    }

    unsafe fn change(self: &Arc<Self>, phase: Phase) -> Hr<()> {
        let (active, old) = {
            let state = self.lock();
            state.active()?;
            if phase == Phase::Paused && state.phase != Phase::Playing {
                return Err(MF_E_INVALID_STATE_TRANSITION);
            }
            (state.current()?, state.phase)
        };
        if old == Phase::Stopped && phase == Phase::Stopped {
            return self.signal(ME_SOURCE_STOPPED, S_OK);
        }
        let slot = if phase == Phase::Stopped { 10 } else { 11 };
        check_hr(com_call_slot(active.backend.source.as_ptr(), slot, 0, 0, 0))?;
        let old = {
            let mut state = self.lock();
            state.phase = phase;
            if phase == Phase::Stopped {
                state.preroll.take()
            } else {
                None
            }
        };
        drop(old);
        Ok(())
    }
}

unsafe extern "win64" fn characteristics(this: Object, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let owner = retain::<SOURCE>(this);
    let backends = {
        let state = owner.lock();
        if state.shutdown {
            return MF_E_SHUTDOWN;
        }
        state
            .entries
            .iter()
            .map(|i| i.segment.backend.clone())
            .collect::<Vec<_>>()
    };
    let mut supported = if backends.is_empty() { 0 } else { 0xe6 };
    let mut flags = 0x10; // MFMEDIASOURCE_HAS_MULTIPLE_PRESENTATIONS
    for backend in backends {
        match number(backend.source.as_ptr(), 7) {
            Ok(mask) => {
                supported &= mask;
                flags |= mask & 9;
            }
            Err(hr) => return hr,
        }
    }
    out.write_unaligned(flags | supported);
    S_OK
}

unsafe extern "win64" fn presentation(this: Object, out: *mut Object) -> HRESULT {
    result_object(out, || {
        let owner = retain::<SOURCE>(this);
        let segment = owner.lock().current()?;
        segment.presentation()
    })
}

unsafe extern "win64" fn start(
    this: Object,
    pd: Object,
    format: *const Guid,
    position: *const u8,
) -> HRESULT {
    let owner = retain::<SOURCE>(this);
    owner.edit(|| owner.play(pd, format, position))
}

unsafe extern "win64" fn stop(this: Object) -> HRESULT {
    let owner = retain::<SOURCE>(this);
    owner.edit(|| owner.change(Phase::Stopped))
}

unsafe extern "win64" fn pause(this: Object) -> HRESULT {
    let owner = retain::<SOURCE>(this);
    owner.edit(|| owner.change(Phase::Paused))
}

unsafe extern "win64" fn shutdown(this: Object) -> HRESULT {
    let owner = retain::<SOURCE>(this);
    let state = {
        let mut state = owner.lock();
        if state.shutdown {
            return MF_E_SHUTDOWN;
        }
        std::mem::replace(
            &mut *state,
            State {
                shutdown: true,
                ..State::default()
            },
        )
    };
    let mut result = com_call_slot(owner.events.as_ptr(), 9, 0, 0, 0);
    for backend in state.backends {
        let hr = com_call_slot(backend.source.as_ptr(), 12, 0, 0, 0);
        if result >= 0 && hr < 0 && hr != MF_E_SHUTDOWN {
            result = hr;
        }
    }
    result
}

pub(super) fn source_table() -> usize {
    static TABLE: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            query::<SOURCE> as *const () as usize,
            add::<SOURCE> as *const () as usize,
            release::<SOURCE> as *const () as usize,
            events::get::<false> as *const () as usize,
            events::begin::<false> as *const () as usize,
            events::end::<false> as *const () as usize,
            events::queue::<false> as *const () as usize,
            characteristics as *const () as usize,
            presentation as *const () as usize,
            start as *const () as usize,
            stop as *const () as usize,
            pause as *const () as usize,
            shutdown as *const () as usize,
        ]
    }) as usize
}
