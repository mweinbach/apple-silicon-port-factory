//! Thin streaming/buffer wrapper around system `libz` (raw DEFLATE, zlib, and gzip).
//! Also included directly by `build.rs` via `#[path = "src/zlib.rs"]`.
#![allow(dead_code)]

use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
use std::io::{self, Read};

const Z_NO_FLUSH: c_int = 0;
const Z_FINISH: c_int = 4;
const Z_OK: c_int = 0;
const Z_STREAM_END: c_int = 1;
const Z_BUF_ERROR: c_int = -5;
const Z_DEFLATED: c_int = 8;
const Z_DEFAULT_STRATEGY: c_int = 0;

pub(crate) const RAW_WBITS: c_int = -15;
pub(crate) const ZLIB_WBITS: c_int = 15;
pub(crate) const GZIP_WBITS: c_int = 15 + 16;

#[repr(C)]
struct ZStream {
    next_in: *const u8,
    avail_in: c_uint,
    total_in: c_ulong,
    next_out: *mut u8,
    avail_out: c_uint,
    total_out: c_ulong,
    msg: *const c_char,
    state: *mut c_void,
    zalloc: *const c_void,
    zfree: *const c_void,
    opaque: *mut c_void,
    data_type: c_int,
    adler: c_ulong,
    reserved: c_ulong,
}

#[link(name = "z")]
extern "C" {
    fn zlibVersion() -> *const c_char;
    fn deflateInit2_(
        strm: *mut ZStream,
        level: c_int,
        method: c_int,
        window_bits: c_int,
        mem_level: c_int,
        strategy: c_int,
        version: *const c_char,
        stream_size: c_int,
    ) -> c_int;
    fn deflate(strm: *mut ZStream, flush: c_int) -> c_int;
    fn deflateEnd(strm: *mut ZStream) -> c_int;
    fn inflateInit2_(
        strm: *mut ZStream,
        window_bits: c_int,
        version: *const c_char,
        stream_size: c_int,
    ) -> c_int;
    fn inflateSetDictionary(strm: *mut ZStream, dictionary: *const u8, dict_length: c_uint)
        -> c_int;
    fn inflate(strm: *mut ZStream, flush: c_int) -> c_int;
    fn inflateEnd(strm: *mut ZStream) -> c_int;
}

fn z_err(op: &str, rc: c_int) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{op} failed (zlib {rc})"))
}

struct DeflateGuard(ZStream);
impl Drop for DeflateGuard {
    fn drop(&mut self) {
        unsafe {
            deflateEnd(&mut self.0);
        }
    }
}

struct InflateGuard(ZStream);
impl Drop for InflateGuard {
    fn drop(&mut self) {
        unsafe {
            inflateEnd(&mut self.0);
        }
    }
}

pub(crate) fn compress(input: &[u8], level: c_int, window_bits: c_int) -> io::Result<Vec<u8>> {
    let mut g = DeflateGuard(unsafe { std::mem::zeroed() });
    let rc = unsafe {
        deflateInit2_(
            &mut g.0,
            level,
            Z_DEFLATED,
            window_bits,
            8,
            Z_DEFAULT_STRATEGY,
            zlibVersion(),
            std::mem::size_of::<ZStream>() as c_int,
        )
    };
    if rc != Z_OK {
        return Err(z_err("deflateInit2", rc));
    }
    let mut out = Vec::with_capacity(input.len() / 2 + 64);
    let mut buf = [0u8; 32 * 1024];
    let mut in_pos = 0usize;
    loop {
        if g.0.avail_in == 0 && in_pos < input.len() {
            let chunk = (input.len() - in_pos).min(u32::MAX as usize);
            g.0.next_in = input[in_pos..].as_ptr();
            g.0.avail_in = chunk as c_uint;
            in_pos += chunk;
        }
        let flush = if in_pos == input.len() {
            Z_FINISH
        } else {
            Z_NO_FLUSH
        };
        g.0.next_out = buf.as_mut_ptr();
        g.0.avail_out = buf.len() as c_uint;
        let rc = unsafe { deflate(&mut g.0, flush) };
        let produced = buf.len() - g.0.avail_out as usize;
        out.extend_from_slice(&buf[..produced]);
        if rc == Z_STREAM_END {
            return Ok(out);
        }
        if rc != Z_OK && !(rc == Z_BUF_ERROR && produced > 0) {
            return Err(z_err("deflate", rc));
        }
    }
}

pub(crate) fn decompress_with_dict(
    input: &[u8],
    window_bits: c_int,
    dict: &[u8],
    max_out: Option<usize>,
) -> io::Result<Vec<u8>> {
    let mut g = Box::new(InflateGuard(unsafe { std::mem::zeroed() }));
    g.0.next_in = input.as_ptr();
    let rc = unsafe {
        inflateInit2_(
            &mut g.0,
            window_bits,
            zlibVersion(),
            std::mem::size_of::<ZStream>() as c_int,
        )
    };
    if rc != Z_OK {
        return Err(z_err("inflateInit2", rc));
    }
    if !dict.is_empty() {
        let len = dict.len().min(32 * 1024);
        let tail = &dict[dict.len() - len..];
        let rc = unsafe { inflateSetDictionary(&mut g.0, tail.as_ptr(), len as c_uint) };
        if rc != Z_OK {
            return Err(z_err("inflateSetDictionary", rc));
        }
    }
    let mut out = Vec::new();
    let mut buf = [0u8; 32 * 1024];
    let mut in_pos = 0usize;
    loop {
        if g.0.avail_in == 0 && in_pos < input.len() {
            let chunk = (input.len() - in_pos).min(u32::MAX as usize);
            g.0.next_in = input[in_pos..].as_ptr();
            g.0.avail_in = chunk as c_uint;
            in_pos += chunk;
        }
        let room = match max_out {
            Some(limit) => {
                if out.len() >= limit {
                    return Ok(out);
                }
                (limit - out.len()).min(buf.len())
            }
            None => buf.len(),
        };
        g.0.next_out = buf.as_mut_ptr();
        g.0.avail_out = room as c_uint;
        let rc = unsafe { inflate(&mut g.0, Z_NO_FLUSH) };
        let produced = room - g.0.avail_out as usize;
        out.extend_from_slice(&buf[..produced]);
        if rc == Z_STREAM_END {
            return Ok(out);
        }
        if rc == Z_BUF_ERROR && in_pos == input.len() && g.0.avail_in == 0 && produced == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated compressed stream",
            ));
        }
        if rc != Z_OK && rc != Z_BUF_ERROR {
            return Err(z_err("inflate", rc));
        }
    }
}

/// Streaming decompressor over any `Read` source (boxed so `ZStream` stays pinned in memory).
pub(crate) struct Decoder<R: Read> {
    inner: R,
    stream: Box<InflateGuard>,
    buf: Vec<u8>,
    pos: usize,
    len: usize,
    done: bool,
}

impl<R: Read> Decoder<R> {
    pub(crate) fn new(inner: R, window_bits: c_int) -> io::Result<Self> {
        let mut stream = Box::new(InflateGuard(unsafe { std::mem::zeroed() }));
        let rc = unsafe {
            inflateInit2_(
                &mut stream.0,
                window_bits,
                zlibVersion(),
                std::mem::size_of::<ZStream>() as c_int,
            )
        };
        if rc != Z_OK {
            return Err(z_err("inflateInit2", rc));
        }
        Ok(Self {
            inner,
            stream,
            buf: vec![0u8; 32 * 1024],
            pos: 0,
            len: 0,
            done: false,
        })
    }
}

impl<R: Read> Read for Decoder<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.done || out.is_empty() {
            return Ok(0);
        }
        loop {
            if self.pos == self.len {
                self.len = self.inner.read(&mut self.buf)?;
                self.pos = 0;
            }
            let avail_in = self.len - self.pos;
            let avail_out = out.len().min(u32::MAX as usize);
            self.stream.0.next_in = self.buf[self.pos..].as_ptr();
            self.stream.0.avail_in = avail_in as c_uint;
            self.stream.0.next_out = out.as_mut_ptr();
            self.stream.0.avail_out = avail_out as c_uint;
            let rc = unsafe { inflate(&mut self.stream.0, Z_NO_FLUSH) };
            let consumed = avail_in - self.stream.0.avail_in as usize;
            let produced = avail_out - self.stream.0.avail_out as usize;
            self.pos += consumed;
            if rc == Z_STREAM_END {
                self.done = true;
                return Ok(produced);
            }
            if rc != Z_OK && rc != Z_BUF_ERROR {
                return Err(z_err("inflate", rc));
            }
            if produced > 0 {
                return Ok(produced);
            }
            if avail_in == 0 && consumed == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated compressed stream",
                ));
            }
        }
    }
}

pub(crate) fn compress_zlib(input: &[u8]) -> io::Result<Vec<u8>> {
    compress(input, 1, ZLIB_WBITS)
}

pub(crate) fn decompress_zlib(input: &[u8]) -> io::Result<Vec<u8>> {
    decompress_with_dict(input, ZLIB_WBITS, &[], None)
}

pub(crate) fn compress_raw(input: &[u8]) -> io::Result<Vec<u8>> {
    compress(input, 1, RAW_WBITS)
}

pub(crate) fn compress_gzip(input: &[u8]) -> io::Result<Vec<u8>> {
    compress(input, 6, GZIP_WBITS)
}
