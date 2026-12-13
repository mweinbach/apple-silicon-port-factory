//! RFC 6455 client framing. Frame lengths and UTF-8 state span calls so
//! neither a large frame nor a fragmented message requires a full copy.

use super::{http, random, ERROR_INVALID_OPERATION, ERROR_INVALID_PARAMETER, INVALID_RESPONSE};
use std::io::{Read, Write};

pub(super) fn write(out: &mut impl Write, flags: u8, data: &[u8]) -> Result<(), u32> {
    let key = random::<4>();
    let mut header = Vec::with_capacity(14);
    header.push(flags);
    match data.len() {
        n @ 0..=125 => header.push(0x80 | n as u8),
        n @ 126..=65535 => {
            header.push(0xfe);
            header.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            header.push(0xff);
            header.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    header.extend_from_slice(&key);
    out.write_all(&header).map_err(|e| http::map_io_error(&e))?;
    let mut masked = [0; 8192];
    for chunk in data.chunks(masked.len()) {
        for (i, &b) in chunk.iter().enumerate() {
            masked[i] = b ^ key[i % 4];
        }
        out.write_all(&masked[..chunk.len()])
            .map_err(|e| http::map_io_error(&e))?;
    }
    out.flush().map_err(|e| http::map_io_error(&e))
}

fn valid_status(code: u16) -> bool {
    matches!(code, 1000..=1003 | 1007..=1014 | 3000..=4999)
}

// Keep at most three bytes from an incomplete UTF-8 sequence. Only commit
// state on success so a rejected outgoing fragment can be retried.
#[derive(Default)]
struct Utf8(Vec<u8>);

impl Utf8 {
    fn accept(&mut self, mut bytes: &[u8], last: bool) -> bool {
        if !self.0.is_empty() {
            let mut partial = self.0.clone();
            while let Some((&byte, rest)) = bytes.split_first() {
                partial.push(byte);
                bytes = rest;
                match std::str::from_utf8(&partial) {
                    Ok(_) => break,
                    Err(e) if e.error_len().is_some() => return false,
                    Err(_) => {}
                }
            }
            if std::str::from_utf8(&partial).is_err() {
                if last {
                    return false;
                }
                self.0 = partial;
                return true;
            }
        }
        match std::str::from_utf8(bytes) {
            Ok(_) => self.0.clear(),
            Err(e) if !last && e.error_len().is_none() => {
                self.0 = bytes[e.valid_up_to()..].to_vec()
            }
            Err(_) => return false,
        }
        true
    }
}

#[derive(Default)]
pub(super) struct Encoder {
    fragment: Option<u8>,
    utf8: Utf8,
    shutdown: bool,
    closed: bool,
}

impl Encoder {
    pub(super) fn send(
        &mut self,
        writer: &mut impl Write,
        kind: u32,
        bytes: &[u8],
    ) -> Result<(), u32> {
        if self.shutdown {
            return Err(ERROR_INVALID_OPERATION);
        }
        let opcode = if kind < 2 { 2 } else { 1 };
        let last = kind & 1 == 0;
        if self.fragment.is_some_and(|prev| prev != opcode)
            || (opcode == 1 && !self.utf8.accept(bytes, last))
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let flags = if self.fragment.is_some() { 0 } else { opcode };
        self.fragment = (!last).then_some(opcode);
        write(writer, flags | (u8::from(last) << 7), bytes).inspect_err(|_| self.shutdown = true)
    }

    pub(super) fn close(
        &mut self,
        writer: &mut impl Write,
        status: u16,
        reason: &[u8],
        wait: bool,
    ) -> Result<(), u32> {
        if self.closed || self.shutdown && !wait {
            return Err(ERROR_INVALID_OPERATION);
        }
        if !self.shutdown {
            let mut bytes = Vec::with_capacity(125);
            if status == 1005 && reason.is_empty() {
                // WINHTTP_WEB_SOCKET_EMPTY_CLOSE_STATUS encodes an empty payload.
            } else if valid_status(status) && std::str::from_utf8(reason).is_ok() {
                bytes.extend_from_slice(&status.to_be_bytes());
                bytes.extend_from_slice(reason);
            } else {
                return Err(ERROR_INVALID_PARAMETER);
            }
            self.shutdown = true;
            write(writer, 0x88, &bytes)?;
        }
        self.closed = wait;
        Ok(())
    }
}

fn fixed<const N: usize>(reader: &mut impl Read) -> Result<[u8; N], u32> {
    let mut bytes = [0; N];
    reader
        .read_exact(&mut bytes)
        .map_err(|e| http::map_io_error(&e))?;
    Ok(bytes)
}

#[derive(Default)]
pub(super) struct Decoder {
    opcode: Option<u8>,
    remaining: u64,
    last: bool,
    utf8: Utf8,
    pub(super) close: Option<(u16, Vec<u8>)>,
}

impl Decoder {
    pub(super) fn read(
        &mut self,
        reader: &mut impl Read,
        capacity: u32,
        pong: impl FnOnce(&[u8]) -> Result<(), u32>,
    ) -> Result<Option<(u32, Vec<u8>)>, u32> {
        if self.remaining == 0 {
            let [flags, size] = fixed(reader)?;
            let opcode = flags & 15;
            let last = flags & 0x80 != 0;
            // Server frames are unmasked. No extensions are negotiated.
            if flags & 0x70 != 0 || size & 0x80 != 0 {
                return Err(INVALID_RESPONSE);
            }
            if opcode >= 8 {
                if !last || size > 125 {
                    return Err(INVALID_RESPONSE);
                }
                let mut data = vec![0; size as usize];
                reader
                    .read_exact(&mut data)
                    .map_err(|e| http::map_io_error(&e))?;
                match opcode {
                    8 => {
                        self.close = Some(match data.as_slice() {
                            [] => (1005, Vec::new()),
                            [a, b, reason @ ..] => {
                                let status = u16::from_be_bytes([*a, *b]);
                                if !valid_status(status) || std::str::from_utf8(reason).is_err() {
                                    return Err(INVALID_RESPONSE);
                                }
                                (status, reason.to_vec())
                            }
                            _ => return Err(INVALID_RESPONSE),
                        });
                        return Ok(Some((4, Vec::new())));
                    }
                    9 => pong(&data)?,
                    10 => {}
                    _ => return Err(INVALID_RESPONSE),
                }
                return Ok(None);
            }
            match (self.opcode, opcode) {
                (Some(_), 0) => {}
                (None, 1 | 2) => self.opcode = Some(opcode),
                _ => return Err(INVALID_RESPONSE),
            }
            self.remaining = match size {
                126 => {
                    let length = u16::from_be_bytes(fixed(reader)?);
                    if length < 126 {
                        return Err(INVALID_RESPONSE);
                    }
                    u64::from(length)
                }
                127 => {
                    let length = u64::from_be_bytes(fixed(reader)?);
                    if !(65536..=i64::MAX as u64).contains(&length) {
                        return Err(INVALID_RESPONSE);
                    }
                    length
                }
                n => u64::from(n),
            };
            self.last = last;
        }
        let take = self.remaining.min(u64::from(capacity)).min(64 * 1024) as usize;
        let mut data = vec![0; take];
        reader
            .read_exact(&mut data)
            .map_err(|e| http::map_io_error(&e))?;
        self.remaining -= take as u64;
        let done = self.remaining == 0 && self.last;
        let text = self.opcode == Some(1);
        if text && !self.utf8.accept(&data, done) {
            return Err(INVALID_RESPONSE);
        }
        if done {
            self.opcode = None;
        }
        let kind = 2 * u32::from(text) + u32::from(!done);
        Ok(Some((kind, data)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_rejects_mask_rsv_noncanonical_lengths_control_and_broken_utf8() {
        for mut wire in [
            &[0x81, 0x80][..],
            &[0xC2, 0],
            &[0x80, 0],
            &[0x89, 126],
            &[0x09, 0],
            &[0x81, 126, 0, 125],
            &[0x82, 127, 128, 0, 0, 0, 0, 0, 1, 0],
            &[0x88, 1, 0],
            &[0x88, 2, 3, 237],
            &[0x81, 1, 0xc2],
        ] {
            assert_eq!(
                Decoder::default().read(&mut wire, 4, |_| Ok(())),
                Err(INVALID_RESPONSE)
            );
        }
    }

    #[test]
    fn streaming_message_preserves_unicode_across_fragments_and_interleaved_ping() {
        let mut wire = &[1, 2, 0xf0, 0x9f, 0x89, 1, 17, 0x80, 2, 0x8c, 0x8e][..];
        let mut decoder = Decoder::default();
        let mut pong = Vec::new();
        let mut result = Vec::new();
        while !wire.is_empty() {
            if let Some((kind, b)) = decoder
                .read(&mut wire, 1, |data| {
                    pong.extend_from_slice(data);
                    Ok(())
                })
                .unwrap()
            {
                assert_eq!(kind, if wire.is_empty() { 2 } else { 3 });
                result.extend(b);
            }
        }
        assert_eq!(result, "🌎".as_bytes());
        assert_eq!(pong, [17]);

        let mut output = Vec::new();
        let mut encoder = Encoder::default();
        encoder.send(&mut output, 3, &[0xc3]).unwrap();
        let unchanged = output.len();
        assert_eq!(
            encoder.send(&mut output, 2, b"!"),
            Err(ERROR_INVALID_PARAMETER)
        );
        assert_eq!(
            encoder.send(&mut output, 0, &[1]),
            Err(ERROR_INVALID_PARAMETER)
        );
        assert_eq!(unchanged, output.len());
        encoder.send(&mut output, 2, &[0xa9]).unwrap();
        assert_eq!(output[0], 1);
        assert_eq!(output[unchanged], 0x80);
    }

    #[test]
    fn client_masks_every_frame_and_encodes_length_in_network_order() {
        for length in [0, 125, 126, 65535, 65536, 65537] {
            let mut wire = Vec::new();
            let bytes: Vec<_> = (0..length).map(|i| i as u8).collect();
            write(&mut wire, 0x82, &bytes).unwrap();
            assert_eq!(wire[0], 0x82);
            assert_ne!(wire[1] & 128, 0);
            let (len, offset) = match wire[1] & 127 {
                126 => (
                    u16::from_be_bytes(wire[2..4].try_into().unwrap()) as usize,
                    4,
                ),
                127 => (
                    u64::from_be_bytes(wire[2..10].try_into().unwrap()) as usize,
                    10,
                ),
                n => (n as usize, 2),
            };
            assert_eq!(len, length);
            assert_eq!(wire.len(), len + offset + 4);
            for (i, b) in bytes.iter().enumerate() {
                assert_eq!(wire[offset + 4 + i] ^ wire[offset + i % 4], *b);
            }
        }
    }
}
