//! A synchronous, rateless ASF writer. Calls to caller-owned byte streams,
//! media types and callbacks are made outside the sink state lock.

use super::*;
use crate::misc::mferror::{MF_E_NOT_INITIALIZED, MF_E_UNSUPPORTED_REPRESENTATION};

type Hr<T> = Result<T, HRESULT>;
type Object = *mut c_void;

pub(super) struct Writer {
    header: header::Header,
    data_prefix: [u8; header::DATA_HEADER],
    layout: framing::Layout,
    encoder: framing::Encoder,
    streaming: bool,
    position: Option<u64>,
    poison: Option<HRESULT>,
}

impl Writer {
    unsafe fn prepare(state: &AsfMediaSinkObj) -> Hr<Self> {
        sink_info::synchronize(state)?;
        let (entries, streaming, content) = {
            let st = state.state.lock().unwrap_or_else(|e| e.into_inner());
            let entries: Vec<_> = st
                .streams
                .iter()
                .map(|s| (s.id as u16, s.media_type.clone()))
                .collect();
            (
                entries,
                st.streaming,
                st.content.clone().ok_or(MF_E_SHUTDOWN)?,
            )
        };
        let mut layout = framing::Layout::empty();
        let mut streams = Vec::new();
        for (id, media) in entries {
            let media = media.ok_or(MF_E_NOT_INITIALIZED)?;
            let spec = formats::spec(id, media.as_ptr())?;
            layout.add(&spec);
            streams.push(spec);
        }
        let file_id = if let Some(info) = framing::native_info(content.as_ptr()) {
            let st = info.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.header_info.as_ref().is_some_and(|h| h.is_protected) {
                log::warn!("ASF sink: protected content requires a licensed encoder");
                return Err(MF_E_UNSUPPORTED_REPRESENTATION);
            }
            layout.packet_size = st.packet_size as usize;
            st.file_id
        } else {
            Guid::from_bytes(crate::misc::new_guid())
        };
        if !(29..=16 * 1024 * 1024).contains(&layout.packet_size) {
            return Err(MF_E_ASF_INVALIDDATA);
        }
        let header = header::Header::new(file_id, &streams, layout.packet_size as u32)?;
        Ok(Self {
            header,
            data_prefix: [0; header::DATA_HEADER],
            layout,
            encoder: framing::Encoder::new(),
            streaming,
            position: None,
            poison: None,
        })
    }

    unsafe fn header(&mut self, bs: Object) -> Hr<()> {
        let data = self.header.finish(self.encoder.stats, self.streaming)?;
        check_hr(bs_write_all(bs, &self.header.bytes))?;
        check_hr(bs_write_all(bs, &data))?;
        self.data_prefix = data;
        Ok(())
    }

    unsafe fn start(&mut self, bs: Object) -> Hr<()> {
        if self.position.is_none() {
            let start = if self.streaming { 0 } else { bs_get_pos(bs)? };
            self.header(bs)?;
            self.position = Some(start);
        }
        Ok(())
    }

    unsafe fn finish(&mut self, bs: Object) -> Hr<()> {
        self.start(bs)?;
        if !self.streaming {
            let end = bs_get_pos(bs)?;
            check_hr(bs_set_pos(bs, self.position.ok_or(MF_E_NOT_INITIALIZED)?))?;
            let result = self.header(bs);
            let restore = bs_set_pos(bs, end);
            result?;
            check_hr(restore)?;
        }
        check_hr(com_call_slot(bs, 16, 0, 0, 0))
    }

    unsafe fn output(&mut self, bs: Object, frame: Option<(u16, framing::Input)>) -> Hr<()> {
        if let Some(hr) = self.poison {
            return Err(hr);
        }
        let result = if let Some((id, input)) = frame {
            let mut candidate = self.encoder.clone();
            let packets = candidate.packetize(&self.layout, id, &input)?;
            self.start(bs).and_then(|_| {
                for packet in &packets {
                    check_hr(bs_write_all(bs, packet))?;
                }
                self.encoder = candidate;
                Ok(())
            })
        } else {
            self.finish(bs)
        };
        // A failing byte stream may have committed a partial packet already.
        // Prevent retries from splicing two headers or splitting media frames.
        if let Err(hr) = result {
            self.poison = Some(hr);
        }
        result
    }
}

pub(super) struct Claim<'a>(pub(super) &'a AsfMediaSinkObj);

impl<'a> Claim<'a> {
    pub(super) fn enter(obj: &'a AsfMediaSinkObj, configuring: bool) -> Hr<Self> {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return Err(MF_E_SHUTDOWN);
        }
        if st.busy {
            return Err(MF_E_NOTACCEPTING);
        }
        if st.finalized || (configuring && st.writer.is_some()) {
            return Err(MF_E_INVALIDREQUEST);
        }
        st.busy = true;
        Ok(Self(obj))
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner()).busy = false;
    }
}

unsafe fn run(obj: &AsfMediaSinkObj, sample: Option<(&AsfStreamSinkObj, Object)>) -> Hr<()> {
    let _claim = Claim::enter(obj, false)?;
    let frame = if let Some((ss, sample)) = sample {
        asf_ss_lookup_eq(ss)?;
        Some((ss.stream_id as u16, framing::Input::read(sample, 0)?))
    } else {
        None
    };
    let (bs, previous) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (
            st.bytestream.clone().ok_or(MF_E_SHUTDOWN)?,
            st.writer.take(),
        )
    };
    let mut writer = match previous {
        Some(writer) => writer,
        None => Writer::prepare(obj)?,
    };
    let mut result = writer.output(bs.as_ptr(), frame);
    let completed = if sample.is_none() && result.is_ok() {
        match parse_asf_header(&writer.header.bytes) {
            Ok(info) => Some(info),
            Err(hr) => {
                writer.poison = Some(hr);
                result = Err(hr);
                None
            }
        }
    } else {
        None
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(header) = completed {
        st.finalized = true;
        if let Some(ci) = st
            .content
            .as_ref()
            .and_then(|c| framing::native_info(c.as_ptr()))
        {
            let mut info = ci.state.lock().unwrap_or_else(|e| e.into_inner());
            // Publish the exact header as written. Broadcast metadata has
            // zero counts and must not be regenerated as a seekable file.
            info.raw_header.clone_from(&writer.header.bytes);
            info.raw_header.extend_from_slice(&writer.data_prefix);
            info.header_info = Some(header);
            info.index = None;
            info.stats = writer.encoder.stats;
        }
    }
    if writer.position.is_some() || writer.poison.is_some() {
        st.writer = Some(writer);
    }
    result
}

pub(super) unsafe fn process(ss: &AsfStreamSinkObj, sample: Object) -> HRESULT {
    let Some(parent) = asf_sink_from_offset(ss.parent_sink, 0) else {
        return MF_E_STREAMSINK_REMOVED;
    };
    if let Err(hr) = run(parent, Some((ss, sample))) {
        return hr;
    }
    asf_ss_queue_event(
        ss as *const _ as usize,
        crate::misc::mf::ME_STREAM_SINK_REQUEST_SAMPLE,
        &GUID_NULL,
        S_OK,
        std::ptr::null(),
    )
}

pub(super) unsafe fn flush(ss: &AsfStreamSinkObj) -> Hr<()> {
    let parent = asf_sink_from_offset(ss.parent_sink, 0).ok_or(MF_E_STREAMSINK_REMOVED)?;
    let _claim = Claim::enter(parent, false)?;
    asf_ss_lookup_eq(ss)?;
    let bs = parent
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .bytestream
        .clone()
        .ok_or(MF_E_SHUTDOWN)?;
    check_hr(com_call_slot(bs.as_ptr(), 16, 0, 0, 0))
}

pub(super) unsafe fn begin(this: usize, callback: Object, state: Object) -> Hr<()> {
    let obj = asf_sink_from_offset(this, 0).ok_or(E_INVALIDARG)?;
    sink_io::begin_finalize(this, callback, state, || run(obj, None))
}
