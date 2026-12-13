use super::*;
use crate::misc::mfplat::{
    MFCreateLegacyMediaBufferOnMFMediaBuffer, MFCreateMemoryBuffer, MFCreateSample,
};
use std::ptr::null;

#[repr(C)]
struct TestStream {
    seek: usize,
    read: usize,
    data: Vec<u8>,
    pos: usize,
    max: usize,
    entered: Option<u64>,
}
impl TestStream {
    fn new(data: Vec<u8>) -> Self {
        Self {
            seek: seek as *const () as usize,
            read: read as *const () as usize,
            data,
            pos: 0,
            max: usize::MAX,
            entered: None,
        }
    }
    fn ptr(&mut self) -> Object {
        (self as *mut Self).cast()
    }
}

unsafe extern "win64" fn seek(stream: *mut TestStream, position: *mut u64) -> i32 {
    let stream = &mut *stream;
    let target = position.read_unaligned() as usize;
    if target > stream.data.len() {
        return FAILED;
    }
    stream.pos = target;
    OK
}

unsafe extern "win64" fn read(stream: *mut TestStream, out: *mut u8, len: *mut u32) -> i32 {
    let stream = &mut *stream;
    if let Some(mut key) = stream.entered.take() {
        if winedmo_demuxer_destroy(&mut key) != BUSY {
            return FAILED;
        }
    }
    let bytes = &stream.data[stream.pos..];
    let n = bytes
        .len()
        .min(len.read_unaligned() as usize)
        .min(stream.max);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, n);
    stream.pos += n;
    len.write_unaligned(n as u32);
    OK
}

fn wave_bytes() -> Vec<u8> {
    let mut data=b"RIFF\x2c\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x08\0\0\0".to_vec();
    data.extend([9, 8, 7, 6, 5, 4, 3, 2]);
    data
}

unsafe fn buffer(size: u32) -> (ComPtr, ComPtr) {
    let mut media = null_mut();
    let mut sample = null_mut();
    let mut wrapper = null_mut();
    assert_eq!(MFCreateMemoryBuffer(size, &mut media), 0);
    let media = ComPtr::from_raw(media).unwrap();
    assert_eq!(MFCreateSample(&mut sample), 0);
    assert_eq!(
        MFCreateLegacyMediaBufferOnMFMediaBuffer(sample, media.as_ptr(), 0, &mut wrapper),
        0
    );
    (
        ComPtr::from_raw(wrapper).unwrap(),
        ComPtr::from_raw(sample).unwrap(),
    )
}
unsafe fn bytes(buffer: Object) -> Vec<u8> {
    let mut ptr = null_mut::<u8>();
    let mut len = 0u32;
    assert_eq!(
        com_call_slot(
            buffer,
            5,
            (&mut ptr as *mut *mut u8) as u64,
            (&mut len as *mut u32) as u64,
            0
        ),
        0
    );
    if len == 0 {
        return vec![];
    }
    std::slice::from_raw_parts(ptr, len as usize).to_vec()
}

#[test]
fn wave_roundtrip_retries_short_buffer_and_preserves_guest_layout() {
    unsafe {
        assert_eq!(winedmo_demuxer_check(c"audio/wav".as_ptr()), OK);
        assert_eq!(winedmo_demuxer_check(c"text/plain".as_ptr()), UNSUPPORTED);
        let mut stream = TestStream::new(wave_bytes());
        let mut duration = -1;
        let mut count = 0;
        let mut mime = [0xccccu16; 256];
        let mut storage = [0xabu8; 10];
        let handle = storage.as_mut_ptr().add(1).cast::<u64>();
        assert_eq!(
            winedmo_demuxer_create(
                null(),
                stream.ptr(),
                stream.data.len() as u64,
                &mut duration,
                &mut count,
                mime.as_mut_ptr(),
                handle
            ),
            OK
        );
        assert_eq!((storage[0], storage[9]), (0xab, 0xab));
        let key = handle.read_unaligned();
        assert_ne!(key, 0);
        assert_eq!(duration, 5000);
        assert_eq!(count, 1);
        assert_eq!(String::from_utf16_lossy(&mime[..9]), "audio/wav");
        assert_eq!((mime[9], mime[10]), (0, 0xcccc));
        let mut major = Guid::ZERO;
        let mut fmt = null_mut();
        assert_eq!(
            winedmo_demuxer_stream_type(key, 1, &mut major, &mut fmt),
            INVALID
        );
        assert_eq!(major, Guid::ZERO);
        assert!(fmt.is_null());
        assert_eq!(
            winedmo_demuxer_stream_type(key, 0, &mut major, &mut fmt),
            OK
        );
        assert_eq!(major, AUDIO);
        assert_eq!(
            std::slice::from_raw_parts(fmt.cast::<u8>(), 16),
            &stream.data[20..36]
        );
        assert!(crate::heap::free(fmt));
        let mut text = [0xcccc; 4];
        assert_eq!(
            winedmo_demuxer_stream_name(key, 0, text.as_mut_ptr(), 4),
            NOT_FOUND
        );
        assert_eq!(
            winedmo_demuxer_stream_lang(key, 0, text.as_mut_ptr(), 4),
            NOT_FOUND
        );
        assert_eq!(text, [0xcccc; 4]);

        let (small, _) = buffer(4);
        let mut index = 999;
        let mut size = 999;
        let mut raw = [0xfau8; 34];
        let out = raw.as_mut_ptr().add(1).cast::<Output>();
        std::ptr::addr_of_mut!((*out).buffer).write_unaligned(small.as_ptr());
        assert_eq!(
            winedmo_demuxer_read(key, &mut index, out.cast(), &mut size),
            SHORT
        );
        assert_eq!(size, 8);
        assert_eq!(bytes(small.as_ptr()), Vec::<u8>::new());
        let (ample, sample) = buffer(32);
        std::ptr::addr_of_mut!((*out).buffer).write_unaligned(ample.as_ptr());
        assert_eq!(
            winedmo_demuxer_read(key, &mut index, out.cast(), &mut size),
            OK
        );
        assert_eq!((index, size), (0, 8));
        assert_eq!(bytes(ample.as_ptr()), &stream.data[44..]);
        assert_eq!(std::ptr::addr_of!((*out).status).read_unaligned(), 7);
        assert_eq!(std::ptr::addr_of!((*out).timestamp).read_unaligned(), 0);
        assert_eq!(std::ptr::addr_of!((*out).length).read_unaligned(), 5000);
        assert_eq!((raw[0], raw[13], raw[33]), (0xfa, 0xfa, 0xfa));
        let mut time = -1i64;
        assert_eq!(
            com_call_slot(sample.as_ptr(), 37, (&mut time as *mut i64) as u64, 0, 0),
            0
        );
        assert_eq!(time, 5000);
        assert_eq!(
            winedmo_demuxer_read(key, &mut index, out.cast(), &mut size),
            END
        );
        assert_eq!(winedmo_demuxer_seek(key, 0), OK);
        assert_eq!(
            winedmo_demuxer_read(key, &mut index, out.cast(), &mut size),
            OK
        );
        assert_eq!(bytes(ample.as_ptr()), &stream.data[44..]);
        assert_eq!(winedmo_demuxer_destroy(handle), OK);
        assert_eq!(handle.read_unaligned(), 0);
        assert_eq!(winedmo_demuxer_destroy(handle), OK);
        assert_eq!(winedmo_demuxer_seek(key, 0), HANDLE);
    }
}

#[test]
fn wave_fallback_handles_partial_reads_and_failed_create() {
    unsafe {
        let mut stream = TestStream::new(wave_bytes());
        stream.max = 3;
        let mut session = wave::open(input::Input::new(stream.ptr(), u64::MAX).unwrap()).unwrap();
        assert_eq!(session.duration, 5000);
        session.seek(2500).unwrap();
        let packet = session.next().unwrap();
        assert_eq!(packet.data, [5, 4, 3, 2]);
        assert_eq!(packet.pts, 2500);
        assert_eq!(packet.duration, 2500);
        let mut output = [0xccu16; 4];
        assert_eq!(wide(output.as_mut_ptr(), 3, "abc"), Err(SHORT));
        assert_eq!(output, [0xcc; 4]);
        assert_eq!(wide(output.as_mut_ptr(), 4, "abc"), Ok(()));
        assert_eq!(output, [97, 98, 99, 0]);
        let mut duration = 123;
        let mut count = 456;
        let mut handle = 999;
        assert_eq!(
            winedmo_demuxer_create(
                null(),
                null_mut(),
                0,
                &mut duration,
                &mut count,
                output.as_mut_ptr(),
                &mut handle
            ),
            INVALID
        );
        assert_eq!((duration, count, handle), (123, 456, 999));
    }
}

#[test]
fn fallback_reentrant_stream_cannot_destroy_a_checked_out_session() {
    unsafe {
        let mut stream = TestStream::new(wave_bytes());
        let session =
            wave::open(input::Input::new(stream.ptr(), stream.data.len() as u64).unwrap()).unwrap();
        let mut key = NEXT.fetch_add(1, Ordering::Relaxed);
        SESSIONS
            .lock()
            .unwrap()
            .insert(key, Some(Box::new(session)));
        stream.entered = Some(key);
        assert_eq!(
            with_session(key, |session| {
                let packet = session.next()?;
                assert_eq!(packet.data, [9, 8, 7, 6, 5, 4, 3, 2]);
                Ok(())
            }),
            OK
        );
        assert!(stream.entered.is_none());
        assert_eq!(winedmo_demuxer_destroy(&mut key), OK);
    }
}

#[test]
fn malformed_media_leaves_creation_outputs_unchanged() {
    unsafe {
        let mut stream = TestStream::new(b"RIFF\x0a\0\0\0WAVEfmt ".to_vec());
        let mut duration = -1;
        let mut count = 77;
        let mut mime = [0xcccc; 256];
        let mut handle = 0x1234;
        assert_ne!(
            winedmo_demuxer_create(
                null(),
                stream.ptr(),
                stream.data.len() as u64,
                &mut duration,
                &mut count,
                mime.as_mut_ptr(),
                &mut handle
            ),
            OK
        );
        assert_eq!((duration, count, handle), (-1, 77, 0x1234));
        assert_eq!(mime, [0xcccc; 256]);
    }
}
