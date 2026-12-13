//! Descriptor-only CryptQueryObject results. The Windows SDK returns no
//! context, store, or message handle for either of these content types.
//! RFC 2986 sections 4.1 and 4.2, RFC 7468 section 7 and ITU-T X.509
//! AuthenticationFramework.CertificatePair. No signature, subject identity
//! or relationship between the certificates is inferred from the encoding.

use super::asn1::{
    der_item_children_bounded as children, parse_cert_der_parts, parse_der_item,
    valid_der_oid as oid, validate_der_name as name, DerItem,
};

const REQUEST: u32 = 11;
const PAIR: u32 = 13;

fn bits(item: &DerItem<'_>) -> bool {
    if item.tag != 3 || item.val.len() < 2 {
        return false;
    }
    let unused = item.val[0];
    unused <= 7 && item.val[item.val.len() - 1] & ((1u8 << unused) - 1) == 0
}

fn algorithm(item: &DerItem<'_>) -> bool {
    item.tag == 0x30 && children(item.val, 2).is_some_and(|v| v.first().is_some_and(oid))
}

fn public_key(fields: &[u8]) -> bool {
    children(fields, 2).is_some_and(
        |fields| matches!(fields.as_slice(), [alg, key] if algorithm(alg) && bits(key)),
    )
}

fn signed(body: &[u8]) -> Option<&[u8]> {
    let parts = children(body, 3)?;
    match parts.as_slice() {
        [content, alg, sig] if content.tag == 0x30 && algorithm(alg) && bits(sig) => {
            Some(content.val)
        }
        _ => None,
    }
}

fn request(body: &[u8]) -> Option<()> {
    let fields = children(signed(body)?, 4)?;
    let [version, subject, key, attributes] = fields.as_slice() else {
        return None;
    };
    if version.raw != [2, 1, 0]
        || subject.tag != 0x30
        || key.tag != 0x30
        || !public_key(key.val)
        || attributes.tag != 0xa0
    {
        return None;
    }
    name(subject.val)?;
    // Attributes is an IMPLICIT SET OF Attribute, possibly empty.
    // Values are open types. Check their framing and leave the contents alone.
    for attr in children(attributes.val, 1024)? {
        if attr.tag != 0x30 {
            return None;
        }
        let pair = children(attr.val, 2)?;
        let [id, values] = pair.as_slice() else {
            return None;
        };
        if !oid(id) || values.tag != 0x31 || children(values.val, 1024)?.is_empty() {
            return None;
        }
    }
    Some(())
}

fn one_sequence(bytes: &[u8]) -> Option<&[u8]> {
    match parse_der_item(bytes)? {
        (seq, []) if seq.tag == 0x30 => Some(seq.val),
        _ => None,
    }
}

fn certificate(bytes: &[u8]) -> Option<()> {
    let tbs = signed(one_sequence(bytes)?)?;
    let parsed = parse_cert_der_parts(bytes)?;
    let tbs_fields = children(tbs, 10)?;
    let fields = match tbs_fields.as_slice() {
        [version, rest @ ..] if version.tag == 0xa0 => {
            if !matches!(version.val, [2, 1, 0..=2]) {
                return None;
            }
            rest
        }
        fields => fields,
    };
    let [serial, alg, issuer, validity, subject, key, optional @ ..] = fields else {
        return None;
    };
    if serial.tag != 2
        || serial.val.is_empty()
        || !algorithm(alg)
        || issuer.tag != 0x30
        || validity.tag != 0x30
        || subject.tag != 0x30
        || key.tag != 0x30
        || !public_key(parsed.spki_inner)
    {
        return None;
    }
    let times = children(validity.val, 2)?;
    if times.len() != 2
        || !times
            .iter()
            .all(|t| matches!(t.tag, 0x17 | 0x18) && !t.val.is_empty())
    {
        return None;
    }
    let mut previous = 0;
    for extension in optional {
        if extension.tag <= previous || !matches!(extension.tag, 0x81 | 0x82 | 0xa3) {
            return None;
        }
        if extension.tag == 0xa3 && one_sequence(extension.val)?.is_empty() {
            return None;
        }
        previous = extension.tag;
    }
    name(parsed.issuer_inner)?;
    name(parsed.subject_inner)
}

fn pair(body: &[u8]) -> Option<()> {
    let fields = children(body, 2)?;
    // The two EXPLICIT components are optional but cannot both be absent.
    match fields.as_slice() {
        [only] if matches!(only.tag, 0xa0 | 0xa1) => certificate(only.val),
        [forward, reverse] if forward.tag == 0xa0 && reverse.tag == 0xa1 => {
            certificate(forward.val)?;
            certificate(reverse.val)
        }
        _ => None,
    }
}

pub(super) fn classify(bytes: &[u8], wanted: u32) -> Option<u32> {
    if wanted & ((1 << REQUEST) | (1 << PAIR)) == 0 {
        return None;
    }
    let body = one_sequence(bytes)?;
    match body.first()? {
        0x30 if wanted & (1 << REQUEST) != 0 => request(body).map(|()| REQUEST),
        0xa0 | 0xa1 if wanted & (1 << PAIR) != 0 => pair(body).map(|()| PAIR),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
