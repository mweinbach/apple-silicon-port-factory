//! Precision Touchpad (`PT_TOUCHPAD = 5`) pointer frame publication and
//! current-thread frame lookup backing `win32u::ptp298` and
//! `NtUserDownlevelTouchpad`.
//!
//! All frames stay strictly guest-local and carry the source device's
//! `Weak<()>` live token so device teardown revokes downlevel authority
//! immediately without risking handle-reuse spoofing.

use super::{
    himetric, make_long, message, next_frame, qpc_now, window, Contact, Frame, PointerInfo, Touch,
    CANCELED, CURRENT, DOWN, IN_RANGE, MSG, NEW, PT_TOUCHPAD, RECT, UP, WM_POINTERDOWN,
    WM_POINTERENTER, WM_POINTERLEAVE, WM_POINTERUP, WM_POINTERUPDATE,
};
use crate::misc::win32u::ptp298::{DownlevelFrameLookup, TouchpadContactSample};
use std::sync::{Arc, Weak};

const TOUCH_MASK_PRESSURE: u32 = 0x0004;

fn pointer_msg(p: &PointerInfo, code: u32) -> MSG {
    MSG {
        hwnd: p.target,
        message: code,
        wparam: (p.id | (p.flags << 16)) as usize,
        lparam: make_long(p.pixel.x, p.pixel.y),
        time: p.time,
        pt: p.pixel,
        l_private: 0,
    }
}

impl Frame {
    pub(crate) fn next_frame_id() -> u32 {
        next_frame()
    }

    pub(crate) fn qpc_now() -> u64 {
        qpc_now()
    }

    pub(crate) fn himetric(px: i64, dpi: u32) -> i32 {
        himetric(px, dpi)
    }

    /// Publishes one immutable, non-coalesced `PT_TOUCHPAD` (`5`) `WM_POINTER*`
    /// frame to a live, registered guest target window. Caller must not hold
    /// any leaf lock (`PTP_STATE`, `CAPTURE`, etc.).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn publish_touchpad_frame(
        target: &Arc<window::Window>,
        queue: &Arc<message::Queue>,
        registration: Weak<()>,
        source: usize,
        source_live: Weak<()>,
        frame_id: u32,
        time_ms: u32,
        keys: u32,
        input_processor_start_qpc: u64,
        samples: &[TouchpadContactSample],
    ) -> bool {
        if samples.is_empty() || source == 0 || source_live.upgrade().is_none() || !queue.has_owner()
        {
            return false;
        }
        let Some(live_window) = window::get(target.hwnd) else {
            return false;
        };
        if !Arc::ptr_eq(&live_window, target) {
            return false;
        }
        let regular = {
            let d = target.data();
            if d.destroying || d.message_only {
                return false;
            }
            d.touchpad_registration.as_ref()
                .is_some_and(|g| registration.ptr_eq(&Arc::downgrade(g)))
        };
        if !regular && !crate::misc::win32u::container453::listener_grant_for(target)
            .is_some_and(|g| registration.ptr_eq(&Arc::downgrade(&g)))
        {
            return false;
        }
        let now_qpc = qpc_now();
        let mut contacts = Vec::with_capacity(samples.len());
        let mut down_frame_ids = Vec::with_capacity(samples.len());
        for s in samples {
            let (mask, pressure) = match s.pressure {
                Some(p) => (TOUCH_MASK_PRESSURE, p.min(1024)),
                None => (0, 0),
            };
            let pointer = PointerInfo {
                kind: PT_TOUCHPAD,
                id: s.pointer_id,
                frame: frame_id,
                flags: s.flags,
                source,
                target: target.hwnd,
                pixel: s.pixel,
                metric: s.metric,
                raw_pixel: s.raw_pixel,
                raw_metric: s.raw_metric,
                time: time_ms,
                history: 1,
                input: 0,
                keys,
                performance: now_qpc,
                change: s.change,
                padding: 0,
            };
            contacts.push(Contact::Touch(Touch {
                pointer,
                flags: 0,
                mask,
                area: RECT::default(),
                raw: RECT::default(),
                orientation: 0,
                pressure,
            }));
            down_frame_ids.push(s.down_frame_id);
        }

        let frame = Arc::new(Frame::new_with_source_live(
            target.hwnd,
            contacts,
            down_frame_ids,
            input_processor_start_qpc,
            Some((source_live, registration)),
        ));
        let mut events = Vec::with_capacity(samples.len() * 2);
        for sample in &frame.contacts {
            let p = sample.pointer();
            if p.flags & NEW != 0 {
                events.push(pointer_msg(p, WM_POINTERENTER));
            }
            let event = match p.flags & (DOWN | UP) {
                DOWN => WM_POINTERDOWN,
                UP => WM_POINTERUP,
                _ => WM_POINTERUPDATE,
            };
            events.push(pointer_msg(p, event));
            if p.flags & (IN_RANGE | CANCELED) != IN_RANGE {
                events.push(pointer_msg(p, WM_POINTERLEAVE));
            }
        }
        if events.is_empty() {
            return false;
        }
        frame.note_messages_generated(qpc_now());
        queue.post_pointer_frame(events, frame);
        true
    }

    /// Inspects the calling thread's currently retrieved pointer frame (`CURRENT`)
    /// for `NtUserDownlevelTouchpad` authorization.
    pub(crate) fn lookup_current_downlevel(pointer_id: u32) -> DownlevelFrameLookup {
        let Some(frame) = CURRENT.with(|current| current.borrow().clone()) else {
            return DownlevelFrameLookup::NoFrame;
        };
        let Some(contact) = frame.find(pointer_id) else {
            return DownlevelFrameLookup::Denied;
        };
        let Some(w) = window::get(frame.target) else {
            return DownlevelFrameLookup::Denied;
        };
        if w.data().destroying {
            return DownlevelFrameLookup::Denied;
        }
        let tid = crate::teb::thread_id();
        if w.tid != tid && !crate::misc::win32u::delegate316::holds_frame(tid, &w, &frame) {
            return DownlevelFrameLookup::Denied;
        }
        let p = contact.pointer();
        if p.kind != PT_TOUCHPAD {
            return DownlevelFrameLookup::WrongKind;
        }
        let Some((source_live, registration)) = &frame.touchpad_grant else {
            return DownlevelFrameLookup::Denied;
        };
        if registration.upgrade().is_none() {
            return DownlevelFrameLookup::Denied;
        }
        DownlevelFrameLookup::Touchpad {
            source: p.source,
            source_live: source_live.clone(),
            registration: registration.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        accept, info, tests as touch_tests, GetPointerPenInfo, GetPointerTouchInfo, CONFIDENCE,
        IN_CONTACT, NO_DATA, PRIMARY, PT_POINTER, PT_TOUCH, UPDATE,
    };
    use super::*;
    use crate::misc::win32u::{
        NtUserRegisterPrecisionTouchpadWindow, NtUserRegisterTouchPadCapable,
    };
    use crate::types::{FALSE, TRUE};
    use crate::user32::{input, wm, POINT};

    #[test]
    fn touchpad_frame_stride_144_type_and_downlevel_lookup() {
        touch_tests::fixture("TouchpadFrameStride144", |hwnd| unsafe {
            let h = hwnd as usize;
            let w = window::get(h).unwrap();
            let q = message::queue_of(w.tid).unwrap();
            let live = Arc::new(());
            let source = 0x5b00_1234usize;

            // Unregistered window must reject publication.
            let fid1 = Frame::next_frame_id();
            let s1 = [TouchpadContactSample {
                pointer_id: 0x8000,
                down_frame_id: fid1,
                flags: NEW | IN_RANGE | IN_CONTACT | CONFIDENCE | DOWN | PRIMARY,
                change: 1,
                pixel: POINT { x: 55, y: 65 },
                raw_pixel: POINT { x: 300, y: 400 },
                metric: POINT { x: 1000, y: 1200 },
                raw_metric: POINT { x: 1000, y: 1200 },
                pressure: Some(320),
            }];
            assert!(!Frame::publish_touchpad_frame(
                &w,
                &q,
                Weak::new(),
                source,
                Arc::downgrade(&live),
                fid1,
                100,
                0,
                Frame::qpc_now(),
                &s1,
            ));

            assert_eq!(NtUserRegisterPrecisionTouchpadWindow(hwnd, TRUE), TRUE);
            assert_eq!(NtUserRegisterTouchPadCapable(TRUE), TRUE);
            let registration = Arc::downgrade(w.data().touchpad_registration.as_ref().unwrap());

            let fid2 = Frame::next_frame_id();
            let two = [
                TouchpadContactSample {
                    pointer_id: 0x8002,
                    down_frame_id: fid2,
                    flags: NEW | IN_RANGE | IN_CONTACT | CONFIDENCE | DOWN | PRIMARY,
                    change: 1,
                    pixel: POINT { x: 55, y: 65 },
                    raw_pixel: POINT { x: 300, y: 400 },
                    metric: POINT { x: 1000, y: 1200 },
                    raw_metric: POINT { x: 1000, y: 1200 },
                    pressure: Some(320),
                },
                TouchpadContactSample {
                    pointer_id: 0x8003,
                    down_frame_id: fid2,
                    flags: NEW | IN_RANGE | IN_CONTACT | CONFIDENCE | DOWN,
                    change: 1,
                    pixel: POINT { x: 55, y: 65 },
                    raw_pixel: POINT { x: 450, y: 400 },
                    metric: POINT { x: 1500, y: 1200 },
                    raw_metric: POINT { x: 1500, y: 1200 },
                    pressure: None,
                },
            ];
            assert!(Frame::publish_touchpad_frame(
                &w,
                &q,
                registration.clone(),
                source,
                Arc::downgrade(&live),
                fid2,
                200,
                0,
                Frame::qpc_now(),
                &two,
            ));

            let _enter0 = touch_tests::peek(hwnd, WM_POINTERENTER);
            let down0 = touch_tests::peek(hwnd, WM_POINTERDOWN);
            assert_eq!((down0.wparam & 0xffff) as u32, 0x8002);

            let mut msg_src = [0u32; 2];
            assert_eq!(
                message::GetCurrentInputMessageSource(msg_src.as_mut_ptr()),
                TRUE
            );
            assert_eq!(msg_src, [16, 2]); // IMDT_TOUCHPAD, IMO_INJECTED

            let mut kind = 0u32;
            assert_eq!(input::GetPointerType(0x8002, &mut kind), TRUE);
            assert_eq!(kind, PT_TOUCHPAD);

            // PT_POINTER (96B) succeeds with kind == PT_TOUCHPAD (5).
            let mut pi = [0u8; 96];
            assert_eq!(input::GetPointerInfo(0x8002, pi.as_mut_ptr()), TRUE);
            assert_eq!(u32::from_le_bytes(pi[0..4].try_into().unwrap()), PT_TOUCHPAD);
            assert_eq!(u32::from_le_bytes(pi[4..8].try_into().unwrap()), 0x8002);
            assert_eq!(usize::from_le_bytes(pi[16..24].try_into().unwrap()), source);

            // PT_TOUCHPAD stride 144 via touch::info returns both contacts cleanly.
            let mut rows = 1u32;
            let mut cols = 2u32;
            let mut pad_buf = [0u8; 144 * 2 + 1];
            let unaligned = pad_buf.as_mut_ptr().add(1);
            assert_eq!(
                info(0x8002, PT_TOUCHPAD, Some(&mut rows), Some(&mut cols), unaligned),
                Ok(())
            );
            assert_eq!((rows, cols), (1, 2));
            let t0 = unaligned.cast::<Touch>().read_unaligned();
            let t1 = unaligned.add(144).cast::<Touch>().read_unaligned();
            assert_eq!((t0.pointer.kind, t0.pointer.id, t0.pressure), (PT_TOUCHPAD, 0x8002, 320));
            assert_eq!((t1.pointer.kind, t1.pointer.id, t1.pressure), (PT_TOUCHPAD, 0x8003, 0));
            assert_eq!(t0.pointer.raw_pixel, POINT { x: 300, y: 400 });
            assert_eq!(t1.pointer.raw_pixel, POINT { x: 450, y: 400 });

            // PT_TOUCH and PT_PEN queries on a PT_TOUCHPAD contact fail with ERROR_NO_DATA.
            let mut touch_out = [0u8; 144];
            assert_eq!(GetPointerTouchInfo(0x8002, touch_out.as_mut_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), NO_DATA);
            let mut pen_out = [0u8; 120];
            assert_eq!(GetPointerPenInfo(0x8002, pen_out.as_mut_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), NO_DATA);

            // Lookup on current thread matches PT_TOUCHPAD and rejects absent IDs.
            match Frame::lookup_current_downlevel(0x8002) {
                DownlevelFrameLookup::Touchpad {
                    source: s,
                    source_live,
                    ..
                } => {
                    assert_eq!(s, source);
                    assert!(Weak::ptr_eq(&source_live, &Arc::downgrade(&live)));
                }
                _ => panic!("expected Touchpad lookup"),
            }
            assert!(matches!(
                Frame::lookup_current_downlevel(0x8099),
                DownlevelFrameLookup::Denied
            ));

            // Foreign thread sees NoFrame.
            let foreign_none = std::thread::spawn(|| Frame::lookup_current_downlevel(0x8002))
                .join()
                .unwrap();
            assert!(matches!(foreign_none, DownlevelFrameLookup::NoFrame));

            // UPDATE and UP + LEAVE round-trip cleanly.
            let fid3 = Frame::next_frame_id();
            let upd = [TouchpadContactSample {
                pointer_id: 0x8002,
                down_frame_id: fid2,
                flags: IN_RANGE | IN_CONTACT | CONFIDENCE | UPDATE | PRIMARY,
                change: 0,
                pixel: POINT { x: 55, y: 65 },
                raw_pixel: POINT { x: 320, y: 410 },
                metric: POINT { x: 1050, y: 1220 },
                raw_metric: POINT { x: 1050, y: 1220 },
                pressure: None,
            }];
            assert!(Frame::publish_touchpad_frame(
                &w,
                &q,
                registration.clone(),
                source,
                Arc::downgrade(&live),
                fid3,
                210,
                0,
                Frame::qpc_now(),
                &upd,
            ));
            let _ = touch_tests::peek(hwnd, WM_POINTERUPDATE);

            let fid4 = Frame::next_frame_id();
            let up = [TouchpadContactSample {
                pointer_id: 0x8002,
                down_frame_id: fid2,
                flags: UP | CONFIDENCE | PRIMARY,
                change: 2,
                pixel: POINT { x: 55, y: 65 },
                raw_pixel: POINT { x: 320, y: 410 },
                metric: POINT { x: 1050, y: 1220 },
                raw_metric: POINT { x: 1050, y: 1220 },
                pressure: None,
            }];
            assert!(Frame::publish_touchpad_frame(
                &w,
                &q,
                registration,
                source,
                Arc::downgrade(&live),
                fid4,
                220,
                0,
                Frame::qpc_now(),
                &up,
            ));
            let _ = touch_tests::peek(hwnd, WM_POINTERUP);
            let _ = touch_tests::peek(hwnd, WM_POINTERLEAVE);

            // A new registration cannot authorize input from the old one.
            assert_eq!(NtUserRegisterPrecisionTouchpadWindow(hwnd, FALSE), TRUE);
            assert_eq!(NtUserRegisterPrecisionTouchpadWindow(hwnd, TRUE), TRUE);
            assert!(matches!(
                Frame::lookup_current_downlevel(0x8002),
                DownlevelFrameLookup::Denied
            ));

            // Retrieving a non-pointer message clears CURRENT to NoFrame.
            assert_eq!(message::post_message(h, wm::USER, 0, 0), TRUE);
            let _ = touch_tests::peek(hwnd, wm::USER);
            assert!(matches!(
                Frame::lookup_current_downlevel(0x8002),
                DownlevelFrameLookup::NoFrame
            ));

            // A PT_TOUCH current frame reports WrongKind for its contact.
            let mut touch_contact: Touch = std::mem::zeroed();
            touch_contact.pointer.kind = PT_TOUCH;
            touch_contact.pointer.id = 42;
            touch_contact.pointer.target = h;
            let tf = Arc::new(Frame::new(
                h,
                vec![Contact::Touch(touch_contact)],
                vec![1],
                Frame::qpc_now(),
            ));
            accept(Some(tf));
            assert!(matches!(
                Frame::lookup_current_downlevel(42),
                DownlevelFrameLookup::WrongKind
            ));
            assert!(matches!(
                Frame::lookup_current_downlevel(0x8002),
                DownlevelFrameLookup::Denied
            ));
            let mut single_rows = 1u32;
            assert_eq!(
                info(42, PT_POINTER, Some(&mut single_rows), None, pi.as_mut_ptr()),
                Ok(())
            );
            assert_eq!(u32::from_le_bytes(pi[0..4].try_into().unwrap()), PT_TOUCH);

            accept(None);
            assert_eq!(NtUserRegisterTouchPadCapable(FALSE), TRUE);
            assert_eq!(NtUserRegisterPrecisionTouchpadWindow(hwnd, FALSE), TRUE);
        });
    }
}
