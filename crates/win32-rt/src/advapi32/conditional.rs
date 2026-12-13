//! Guest conditional ACE compilation and membership evaluation. See Microsoft
//! AddConditionalAce, MS-DTYP 2.4.4.17.5–9 and SDDL 2.5.1.3. The guest has
//! no central claims service, so unsupported predicates never grant access.

use super::{access, acl, guest_io as io, sid, trustee};
use crate::types::{err::*, BOOL, LPCWSTR};
const INVALID: u32 = 805; // ERROR_INVALID_ACE_CONDITION
const INVALID_ACL: u32 = 1336;
const MAX_NESTING: usize = 32;

fn sized(bytes: &mut Vec<u8>, tag: u8, value: &[u8]) {
    bytes.push(tag);
    bytes.extend((value.len() as u32).to_le_bytes());
    bytes.extend_from_slice(value);
}
fn wide(bytes: &mut Vec<u8>, tag: u8, value: &str) {
    let units: Vec<_> = value.encode_utf16().flat_map(u16::to_le_bytes).collect();
    sized(bytes, tag, &units);
}
struct Compiler<'a> {
    input: &'a str,
}
impl<'a> Compiler<'a> {
    fn trim(&mut self) {
        self.input = self
            .input
            .trim_start_matches(|c: char| c.is_ascii_whitespace());
    }
    fn take(&mut self, op: &str) -> bool {
        self.trim();
        if let Some(next) = self.input.strip_prefix(op) {
            self.input = next;
            true
        } else {
            false
        }
    }
    fn word(&mut self) -> Result<&'a str, u32> {
        self.trim();
        let n = self
            .input
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || b"@_.-+".contains(b))
            .count();
        if n == 0 {
            return Err(INVALID);
        }
        let (name, tail) = self.input.split_at(n);
        self.input = tail;
        Ok(name)
    }
    fn attribute(name: &str, bytes: &mut Vec<u8>) -> Result<u8, u32> {
        let (tag, field) = if let Some(prefix) = name.strip_prefix('@') {
            let (scope, field) = prefix.split_once('.').ok_or(INVALID)?;
            let tag = match scope.to_ascii_lowercase().as_str() {
                "user" => 0xf9,
                "resource" => 0xfa,
                "device" => 0xfb,
                _ => return Err(INVALID),
            };
            (tag, field)
        } else {
            (0xf8, name)
        };
        if field.is_empty() || field.contains('@') || field.starts_with(['-', '+']) {
            return Err(INVALID);
        }
        wide(bytes, tag, field);
        Ok(tag)
    }
    fn integer(word: &str, bytes: &mut Vec<u8>) -> Result<(), u32> {
        let (sign, digits) = match word.as_bytes().first() {
            Some(b'+') => (1, &word[1..]),
            Some(b'-') => (2, &word[1..]),
            _ => (3, word),
        };
        let (base, radix, digits) = if digits.starts_with("0x") || digits.starts_with("0X") {
            (3, 16, &digits[2..])
        } else if digits.starts_with('0') && digits.len() > 1 {
            (1, 8, digits)
        } else {
            (2, 10, digits)
        };
        if digits.starts_with(['-', '+']) {
            return Err(INVALID);
        }
        let number = i128::from_str_radix(digits, radix).map_err(|_| INVALID)?;
        let number =
            i64::try_from(if sign == 2 { -number } else { number }).map_err(|_| INVALID)?;
        bytes.push(4);
        bytes.extend(number.to_le_bytes());
        bytes.extend([sign, base]);
        Ok(())
    }

    fn literal(&mut self, bytes: &mut Vec<u8>) -> Result<u8, u32> {
        if self.take("\"") {
            let (value, tail) = self.input.split_once('"').ok_or(INVALID)?;
            self.input = tail;
            wide(bytes, 0x10, value);
            return Ok(0x10);
        }
        if self.take("#") {
            let n = self.input.bytes().take_while(u8::is_ascii_hexdigit).count();
            if n == 0 || n % 2 != 0 {
                return Err(INVALID);
            }
            let blob = (0..n)
                .step_by(2)
                .map(|i| u8::from_str_radix(&self.input[i..i + 2], 16).map_err(|_| INVALID))
                .collect::<Result<Vec<u8>, u32>>()?;
            self.input = &self.input[n..];
            sized(bytes, 0x18, &blob);
            return Ok(0x18);
        }
        let word = self.word()?;
        if word.eq_ignore_ascii_case("SID") && self.take("(") {
            let name = self.word()?;
            if !self.take(")") {
                return Err(INVALID);
            }
            let binary = sid::string_sid(name).ok_or(INVALID)?;
            sized(bytes, 0x51, &binary);
            Ok(0x51)
        } else if word.starts_with('@') {
            Self::attribute(word, bytes)
        } else {
            Self::integer(word, bytes)?;
            Ok(4)
        }
    }
    fn operand(&mut self, bytes: &mut Vec<u8>, membership: bool) -> Result<u8, u32> {
        if self.take("{") {
            let mut group = Vec::new();
            let mut kind = None;
            loop {
                let tag = self.literal(&mut group)?;
                if tag >= 0xf8 || membership && tag != 0x51 || kind.is_some_and(|prev| prev != tag)
                {
                    return Err(INVALID);
                }
                kind = Some(tag);
                if self.take("}") {
                    break;
                }
                if !self.take(",") {
                    return Err(INVALID);
                }
            }
            sized(bytes, 0x50, &group);
            Ok(0x50)
        } else {
            let tag = self.literal(bytes)?;
            if membership && tag != 0x51 {
                return Err(INVALID);
            }
            Ok(tag)
        }
    }
    fn term(&mut self, bytes: &mut Vec<u8>, depth: usize) -> Result<(), u32> {
        if depth > MAX_NESTING {
            return Err(INVALID);
        }
        if self.take("(") {
            self.expr(bytes, depth + 1)?;
            if !self.take(")") {
                return Err(INVALID);
            }
            return Ok(());
        }
        if self.take("!") {
            self.term(bytes, depth + 1)?;
            bytes.push(0xa2);
            return Ok(());
        }
        let name = self.word()?;
        let unary = match name.to_ascii_lowercase().as_str() {
            "member_of" => 0x89,
            "device_member_of" => 0x8a,
            "member_of_any" => 0x8b,
            "device_member_of_any" => 0x8c,
            "not_member_of" => 0x90,
            "not_device_member_of" => 0x91,
            "not_member_of_any" => 0x92,
            "not_device_member_of_any" => 0x93,
            "exists" => 0x87,
            "not_exists" => 0x8d,
            _ => 0,
        };
        if unary != 0 {
            if matches!(unary, 0x87 | 0x8d) {
                let tag = Self::attribute(self.word()?, bytes)?;
                if !matches!(tag, 0xf8 | 0xfa) {
                    return Err(INVALID);
                }
            } else {
                self.operand(bytes, true)?;
            }
            bytes.push(unary);
            return Ok(());
        }

        Self::attribute(name, bytes)?;
        let opcode = if self.take("==") {
            0x80
        } else if self.take("!=") {
            0x81
        } else if self.take("<=") {
            0x83
        } else if self.take(">=") {
            0x85
        } else if self.take("<") {
            0x82
        } else if self.take(">") {
            0x84
        } else {
            match self.word()?.to_ascii_lowercase().as_str() {
                "contains" => 0x86,
                "any_of" => 0x88,
                "not_contains" => 0x8e,
                "not_any_of" => 0x8f,
                _ => return Err(INVALID),
            }
        };
        let rhs = self.operand(bytes, false)?;
        if matches!(opcode, 0x82..=0x85) && matches!(rhs, 0x50 | 0x51) {
            return Err(INVALID);
        }
        bytes.push(opcode);
        Ok(())
    }
    fn and(&mut self, bytes: &mut Vec<u8>, depth: usize) -> Result<(), u32> {
        self.term(bytes, depth)?;
        while self.take("&&") {
            self.term(bytes, depth)?;
            bytes.push(0xa0);
        }
        Ok(())
    }
    fn expr(&mut self, bytes: &mut Vec<u8>, depth: usize) -> Result<(), u32> {
        self.and(bytes, depth)?;
        while self.take("||") {
            self.and(bytes, depth)?;
            bytes.push(0xa1);
        }
        Ok(())
    }
}
fn compile(input: &str) -> Result<Vec<u8>, u32> {
    let mut compiler = Compiler { input };
    let mut bytes = b"artx".to_vec();
    compiler.expr(&mut bytes, 0)?;
    compiler.trim();
    if !compiler.input.is_empty() {
        return Err(INVALID);
    }
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    Ok(bytes)
}
pub unsafe extern "win64" fn AddConditionalAce(
    acl_ptr: *mut u8,
    revision: u32,
    flags: u32,
    kind: u8,
    mask: u32,
    principal: *const u8,
    condition: LPCWSTR,
    length: *mut u32,
) -> BOOL {
    io::boolean((|| {
        if acl_ptr.is_null()
            || length.is_null()
            || !matches!(revision, 2 | 4)
            || !matches!(kind, 9 | 10 | 13)
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if flags & !(if kind == 13 { 0xdf } else { 0x1f }) != 0 {
            return Err(ERROR_INVALID_FLAGS);
        }
        let size = acl::acl_size(acl_ptr).ok_or(INVALID_ACL)?;
        if !trustee::valid_outputs(&[(acl_ptr as usize, size), (length as usize, 4)]) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let mut info = [0u32; 3];
        if crate::ntdll::RtlQueryInformationAcl(acl_ptr, info.as_mut_ptr().cast(), 12, 2) != 0 {
            return Err(INVALID_ACL);
        }
        let principal = access::read_sid(principal)?;
        let data = compile(&io::name(condition.cast(), true, 32768)?)?;
        let len = 8 + principal.len() + data.len();
        let required = info[1] as usize + len;
        if required > size {
            length.write_unaligned(required as u32);
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        let mut ace = vec![kind, flags as u8];
        ace.extend((len as u16).to_le_bytes());
        ace.extend(mask.to_le_bytes());
        ace.extend(principal);
        ace.extend(data);
        let status = crate::ntdll::RtlAddAce(acl_ptr, revision, u32::MAX, ace.as_ptr(), len as u32);
        if status != 0 {
            return Err(crate::ntdll::ntstatus_to_win32(status as u32));
        }
        length.write_unaligned(required as u32);
        Ok(())
    })())
}

fn scalar_sid(data: &[u8]) -> Option<&[u8]> {
    if data.len() < 8 || data[0] != 1 || data[1] > 15 || data.len() != 8 + data[1] as usize * 4 {
        return None;
    }
    Some(data)
}
fn read_item<'a>(expression: &mut &'a [u8]) -> Option<&'a [u8]> {
    let size = u32::from_le_bytes(expression.get(..4)?.try_into().ok()?) as usize;
    let item = expression.get(4..4 + size)?;
    *expression = &expression[4 + size..];
    Some(item)
}
fn member_set(mut data: &[u8], matches: &impl Fn(&[u8]) -> Option<bool>) -> Option<(bool, bool)> {
    if data.is_empty() {
        return None;
    }
    let (mut any, mut all) = (false, true);
    while let Some((&tag, tail)) = data.split_first() {
        if tag != 0x51 {
            return None;
        }
        data = tail;
        let result = matches(scalar_sid(read_item(&mut data)?)?)?;
        any |= result;
        all &= result;
    }
    Some((any, all))
}
// Evaluate the supported postfix subset using the exact subject selected
// for this DACL pass, including the separate restricting-SID pass. Raw
// callbacks, device SIDs, absent claims providers and malformed expressions
// must all retain the access check's explicit unsupported-result path.
pub(super) fn callback(
    body: &[u8],
    matches: impl Fn(&[u8]) -> Option<bool>,
) -> Option<(u32, &[u8], bool)> {
    let mask = u32::from_le_bytes(body.get(..4)?.try_into().ok()?);
    let boundary = 12 + usize::from(*body.get(5)?) * 4;
    let principal = scalar_sid(body.get(4..boundary)?)?;
    let mut expression = body.get(boundary..)?.strip_prefix(b"artx")?;
    if expression.len() % 4 != 0 {
        return None;
    }
    let mut stack = Vec::new();
    while let Some((&op, tail)) = expression.split_first() {
        expression = tail;
        match op {
            0 if tail.len() <= 2 && tail.iter().all(|b| *b == 0) => break,
            0x51 | 0x50 => {
                let item = read_item(&mut expression)?;
                let (any, all) = if op == 0x50 {
                    member_set(item, &matches)?
                } else {
                    let yes = matches(scalar_sid(item)?)?;
                    (yes, yes)
                };
                let (&unary, tail) = expression.split_first()?;
                expression = tail;
                stack.push(match unary {
                    0x89 => all,
                    0x8b => any,
                    0x90 => !all,
                    0x92 => !any,
                    _ => return None,
                });
            }
            0xa0 | 0xa1 => {
                let rhs = stack.pop()?;
                let lhs = stack.pop()?;
                stack.push(if op == 0xa0 { lhs && rhs } else { lhs || rhs });
            }
            0xa2 => {
                let result = stack.pop()?;
                stack.push(!result);
            }
            _ => return None,
        }
    }
    if stack.len() != 1 {
        return None;
    }
    Some((mask, principal, stack[0]))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ms_dtyp_example_and_membership() {
        assert_eq!(
            compile(r#"(Title=="VP")"#).unwrap(),
            b"artx\xf8\x0a\0\0\0T\0i\0t\0l\0e\0\x10\x04\0\0\0V\0P\0\x80\0\0\0"
        );
        let world = sid::string_sid("WD").unwrap();
        let mut body = 1u32.to_le_bytes().to_vec();
        body.extend(&world);
        body.extend(compile("(Member_of{SID(WD)} && !Member_of{SID(BA)})").unwrap());
        assert!(callback(&body, |s| Some(s == world)).unwrap().2);
        assert!(!callback(&body, |_| Some(false)).unwrap().2);
        assert!(callback(&body, |_| None).is_none());
        assert!(compile("(Member_of{})").is_err());
    }
}
