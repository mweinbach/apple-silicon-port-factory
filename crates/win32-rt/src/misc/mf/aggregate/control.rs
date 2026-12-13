//! Fan out controls and combine asynchronous source completions. Never
//! retain the state lock while calling a member or delivering an event.

use super::*;
use events::Notice;
use std::collections::VecDeque;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Stopped,
    Playing,
    Paused,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Expected {
    None,
    Start,
    Stop,
    Pause,
}

struct Pending {
    waiting: Vec<Expected>,
    kind: u32,
    time: Option<i64>,
    status: HRESULT,
    phase: Phase,
}

pub(super) struct State {
    pub shutdown: bool,
    pub issuing: bool,
    pub draining: bool,
    pub notices: VecDeque<Notice>,
    pub subscribed: Vec<bool>,
    pub active: Vec<bool>,
    pub streams: Vec<Weak<Stream>>,
    pub announced: Vec<bool>,
    pub ended: Vec<bool>,
    sent_end: bool,
    phase: Phase,
    pending: Option<Pending>,
}

impl State {
    pub(super) fn new(members: usize, streams: usize) -> Self {
        Self {
            shutdown: false,
            issuing: false,
            draining: false,
            notices: VecDeque::new(),
            subscribed: vec![false; members],
            active: vec![false; members],
            streams: vec![Weak::new(); streams],
            announced: vec![false; streams],
            ended: vec![false; members],
            sent_end: false,
            phase: Phase::Stopped,
            pending: None,
        }
    }

    pub(super) fn complete(&mut self, index: usize, kind: u32, status: HRESULT) {
        if let Some(pending) = self.pending.as_mut() {
            let waiting = &mut pending.waiting[index];
            let matches = match *waiting {
                Expected::None => false,
                Expected::Start => matches!(kind, ME_SOURCE_STARTED | ME_SOURCE_SEEKED),
                Expected::Stop => kind == ME_SOURCE_STOPPED,
                Expected::Pause => kind == ME_SOURCE_PAUSED,
            };
            if matches || kind == ME_ERROR && *waiting != Expected::None {
                *waiting = Expected::None;
                if pending.status >= 0 && status < 0 {
                    pending.status = status;
                }
            }
        }
        self.finish();
    }

    pub(super) fn finish(&mut self) {
        if self.issuing || self.shutdown {
            return;
        }
        if let Some(pending) = self.pending.as_ref() {
            if pending.waiting.iter().any(|w| *w != Expected::None) {
                return;
            }
            let pending = self.pending.take().unwrap();
            self.phase = pending.phase;
            if pending.kind != 0 {
                self.notices
                    .push_back(Notice::Signal(pending.kind, pending.status, pending.time));
            }
        }
        if self.phase == Phase::Playing
            && !self.sent_end
            && self
                .active
                .iter()
                .zip(&self.ended)
                .all(|(&active, &ended)| !active || ended)
        {
            self.sent_end = true;
            self.notices
                .push_back(Notice::Signal(ME_END_OF_PRESENTATION, S_OK, None));
        }
    }
}

/// Pending control events may arrive synchronously from a guest
/// BeginGetEvent callback. Hold them until all member calls are accepted.
struct Issue<'a>(&'a Arc<Source>);

impl Drop for Issue<'_> {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.issuing = false;
        state.finish();
        drop(state);
        unsafe { self.0.drain() };
    }
}

impl Source {
    fn issue(self: &Arc<Self>, next: Phase) -> Hr<Issue<'_>> {
        let mut state = self.lock();
        if state.shutdown {
            return Err(MF_E_SHUTDOWN);
        }
        if state.issuing || state.pending.is_some() {
            return Err(MF_E_NOTACCEPTING);
        }
        if next == Phase::Paused && state.phase != Phase::Playing {
            return Err(MF_E_INVALID_STATE_TRANSITION);
        }
        state.issuing = true;
        Ok(Issue(self))
    }

    /// If a later member rejects Start after others have started, stop
    /// those members and wait for their actual stops. No aggregate success
    /// or partial stream announcements escape from the failed operation.
    unsafe fn rollback(&self, running: &[bool], previous: Vec<bool>) {
        let discarded = {
            let mut state = self.lock();
            if state.shutdown {
                return;
            }
            state.announced = previous;
            state.active.fill(false);
            state.pending = Some(Pending {
                waiting: running
                    .iter()
                    .map(|&on| if on { Expected::Stop } else { Expected::None })
                    .collect(),
                kind: 0,
                status: S_OK,
                time: None,
                phase: Phase::Stopped,
            });
            std::mem::take(&mut state.notices)
        };
        drop(discarded);
        for (i, &on) in running.iter().enumerate() {
            if on {
                let hr = com_call_slot(self.layout.members[i].source.as_ptr(), 10, 0, 0, 0);
                if hr < 0 {
                    let mut state = self.lock();
                    state.complete(i, ME_SOURCE_STOPPED, hr);
                    if !state.shutdown {
                        state.notices.push_back(Notice::Signal(ME_ERROR, hr, None));
                    }
                }
            }
        }
    }

    unsafe fn apply(
        self: &Arc<Self>,
        next: Phase,
        plans: &[Option<ComPtr>],
        format: *const Guid,
        position: *const u8,
        target: Option<i64>,
    ) -> Hr<()> {
        let (prior, mut running, announced) = {
            let state = self.lock();
            (state.phase, state.active.clone(), state.announced.clone())
        };
        let mut actions = vec![Expected::None; running.len()];
        let mut active = running.clone();
        for (i, action) in actions.iter_mut().enumerate() {
            *action = match next {
                Phase::Playing if plans[i].is_some() => {
                    self.listen(i)?;
                    active[i] = true;
                    Expected::Start
                }
                _ if !running[i] => Expected::None,
                Phase::Paused => Expected::Pause,
                _ => {
                    active[i] = false;
                    Expected::Stop
                }
            };
        }
        let kind = match next {
            Phase::Playing if prior != Phase::Stopped && target.is_some() => ME_SOURCE_SEEKED,
            Phase::Playing => ME_SOURCE_STARTED,
            Phase::Paused => ME_SOURCE_PAUSED,
            Phase::Stopped => ME_SOURCE_STOPPED,
        };
        {
            let mut state = self.lock();
            if state.shutdown {
                return Err(MF_E_SHUTDOWN);
            }
            state.active = active;
            if next == Phase::Playing && (prior == Phase::Stopped || target.is_some()) {
                state.ended.fill(false);
                state.sent_end = false;
            }
            state.pending = Some(Pending {
                waiting: actions.clone(),
                kind,
                status: S_OK,
                time: target,
                phase: next,
            });
        }
        for (i, action) in actions.into_iter().enumerate() {
            self.active()?;
            let member = self.layout.members[i].source.as_ptr();
            let hr = match action {
                Expected::None => continue,
                Expected::Start => {
                    let pd = plans[i].as_ref().unwrap().as_ptr();
                    com_call_slot(member, 9, pd as u64, format as u64, position as u64)
                }
                Expected::Stop => com_call_slot(member, 10, 0, 0, 0),
                Expected::Pause => com_call_slot(member, 11, 0, 0, 0),
            };
            if hr < 0 {
                self.rollback(&running, announced);
                return Err(hr);
            }
            running[i] = action != Expected::Stop;
        }
        self.active()
    }
}

pub(super) unsafe extern "win64" fn start(
    this: *const Source,
    pd: Object,
    format: *const Guid,
    position: *const u8,
) -> HRESULT {
    if pd.is_null() || position.is_null() {
        return E_POINTER;
    }
    let source = retain(this);
    status((|| {
        let _issuing = source.issue(Phase::Playing)?;
        if read_guid(format).is_some_and(|id| id != Guid::ZERO) {
            return Err(MF_E_UNSUPPORTED_TIME_FORMAT);
        }
        let target = match position.cast::<u16>().read_unaligned() {
            0 => None, // VT_EMPTY resumes the current position
            20 => Some(position.add(8).cast::<i64>().read_unaligned()), // VT_I8
            _ => return Err(MF_E_INVALID_POSITION),
        };
        let plans = source.layout.plan(pd)?;
        source.apply(Phase::Playing, &plans, format, position, target)
    })())
}

unsafe fn transition(this: *const Source, next: Phase) -> Hr<()> {
    let source = retain(this);
    let _issuing = source.issue(next)?;
    source.apply(next, &[], std::ptr::null(), std::ptr::null(), None)
}

pub(super) unsafe extern "win64" fn stop(this: *const Source) -> HRESULT {
    status(transition(this, Phase::Stopped))
}

pub(super) unsafe extern "win64" fn pause(this: *const Source) -> HRESULT {
    status(transition(this, Phase::Paused))
}

pub(super) unsafe extern "win64" fn shutdown(this: *const Source) -> HRESULT {
    let source = retain(this);
    let discarded = {
        let mut state = source.lock();
        if state.shutdown {
            return MF_E_SHUTDOWN;
        }
        state.shutdown = true;
        state.pending = None;
        std::mem::take(&mut state.notices)
    };
    drop(discarded);
    let mut result = com_call_slot(source.queue.as_ptr(), 9, 0, 0, 0);
    for member in &source.layout.members {
        let hr = com_call_slot(member.source.as_ptr(), 12, 0, 0, 0);
        if result >= 0 && hr < 0 && hr != MF_E_SHUTDOWN {
            result = hr;
        }
    }
    result
}
