//! Streaming PCM and IEEE float RIFF/WAVE fallback for hosts without
//! libavformat. Preserve original sample bytes and seek on frame boundaries.
use super::input::Input;
use super::*;

pub(super) struct Reader {
    input: Input,
    start: u64,
    length: u64,
    frame: u64,
    rate: u64,
}
fn word(bytes: &[u8], off: usize) -> u16 {
    u16::from_le_bytes(bytes[off..off + 2].try_into().unwrap())
}
fn dword(bytes: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap())
}
fn time(frames: u64, rate: u64) -> i64 {
    (frames * 10_000_000 / rate) as i64
}
fn parse_format(fmt: &mut Vec<u8>) -> Result<(u64, u64)> {
    if fmt.len() == 16 {
        fmt.extend_from_slice(&[0, 0]);
    }
    if fmt.len() < 18 || 18 + word(fmt, 16) as usize > fmt.len() {
        return Err(FAILED);
    }
    fmt.truncate(18 + word(fmt, 16) as usize);
    let tag = match word(fmt, 0) {
        0xfffe
            if fmt.len() >= 40
                && fmt[26..40] == [0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113] =>
        {
            word(fmt, 24)
        }
        tag => tag,
    };
    if !matches!(tag, 1 | 3) {
        return Err(UNSUPPORTED);
    }
    let channels = word(fmt, 2) as u64;
    let rate = dword(fmt, 4) as u64;
    let bytes = dword(fmt, 8) as u64;
    let frame = word(fmt, 12) as u64;
    let bits = word(fmt, 14);
    if channels == 0
        || rate == 0
        || frame == 0
        || bits == 0
        || bits % 8 != 0
        || frame != channels * (bits as u64 / 8)
        || bytes != rate * frame
        || (tag == 3 && !matches!(bits, 32 | 64))
    {
        return Err(FAILED);
    }
    Ok((frame, rate))
}

pub(super) unsafe fn open(mut input: Input) -> Result<Session> {
    let mut header = [0u8; 12];
    input.exact(&mut header)?;
    if &header[..4] != b"RIFF" || &header[8..] != b"WAVE" {
        return Err(UNSUPPORTED);
    }
    let end = 8 + dword(&header, 4) as u64;
    if input.length.is_some_and(|size| end > size) {
        return Err(FAILED);
    }
    let mut format = None;
    for _ in 0..65536 {
        if input.position + 8 > end {
            break;
        }
        let mut chunk = [0u8; 8];
        input.exact(&mut chunk)?;
        let len = dword(&chunk, 4) as u64;
        if input.position + len > end {
            return Err(FAILED);
        }
        match &chunk[..4] {
            b"fmt " if format.is_none() => {
                if !(16..=65553).contains(&len) {
                    return Err(FAILED);
                }
                let mut data = vec![0u8; len as usize];
                input.exact(&mut data)?;
                let (frame, rate) = parse_format(&mut data)?;
                format = Some((data, frame, rate));
                input.skip(len & 1)?;
            }
            b"data" => {
                let (fmt, frame, rate) = format.ok_or(FAILED)?;
                if len % frame != 0 {
                    return Err(FAILED);
                }
                let start = input.position;
                let reader = Reader {
                    input,
                    start,
                    length: len,
                    frame,
                    rate,
                };
                return Ok(Session {
                    duration: time(len / frame, rate),
                    mime: "audio/wav",
                    source: Source::Wave(reader),
                    tracks: vec![Track {
                        format: Some((AUDIO, fmt)),
                        language: None,
                        title: None,
                    }],
                    pending: None,
                });
            }
            _ => input.skip(len + (len & 1))?,
        }
    }
    Err(FAILED)
}
impl Reader {
    pub(super) unsafe fn next(&mut self) -> Result<Packet> {
        let position = self.input.position.checked_sub(self.start).ok_or(FAILED)?;
        let remaining = self.length.checked_sub(position).ok_or(FAILED)?;
        if remaining == 0 {
            return Err(END);
        }
        let size = remaining.min((4096 / self.frame).max(1) * self.frame);
        let mut data = vec![0u8; size as usize];
        self.input.exact(&mut data)?;
        let pts = time(position / self.frame, self.rate);
        let duration = time((position + size) / self.frame, self.rate) - pts;
        Ok(Packet {
            stream: 0,
            pts,
            dts: pts,
            duration,
            key: true,
            data,
        })
    }
    pub(super) unsafe fn seek(&mut self, ticks: i64) -> Result<()> {
        let frame = ticks as u128 * self.rate as u128 / 10_000_000;
        if frame > (self.length / self.frame) as u128 {
            return Err(FAILED);
        }
        let at = self.start + frame as u64 * self.frame;
        if self.input.seek(at)? != at {
            return Err(FAILED);
        }
        Ok(())
    }
}
