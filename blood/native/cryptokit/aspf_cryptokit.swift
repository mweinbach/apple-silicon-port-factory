// SPDX-License-Identifier: MIT OR Apache-2.0
// Public Apple CryptoKit / Security.framework `@_cdecl` bridge:
//   - RFC 8439 ChaCha20-Poly1305 AEAD (`CryptoKit.ChaChaPoly`)
//   - Strict DER Ed25519 SPKI extraction & `SecTrust` / `SecKeyVerifySignature`
//   - Thread-safe handle table & C-ABI entry points for `Tls13Session`
//
// Zero private SPI; zero hand-rolled cryptographic primitives.

import CryptoKit
import Foundation
import Security

let ckOk: Int32 = 0
let ckErrInvalid: Int32 = -1
let ckErrAuth: Int32 = -2
let ckErrBufferTooSmall: Int32 = -3
let ckErrNomem: Int32 = -4
let ckErrUnavailable: Int32 = -5
let ckErrInternal: Int32 = -6

// Mirror `ASPF_C32_*` error codes used by `get_alpn` / `copy_peer_cert`.
let c32Ok: Int32 = 0
let c32ErrInvalid: Int32 = -1
let c32ErrBufferTooSmall: Int32 = -2
let c32ErrNotFound: Int32 = -7

// Mirror `ASPF_C32_TLS_*` status codes.
let tlsOk: Int32 = 0
let tlsContinue: Int32 = 1
let tlsIncomplete: Int32 = 2
let tlsExpired: Int32 = 3
let tlsErrInvalid: Int32 = -1
let tlsErrHandle: Int32 = -2
let tlsErrBuffer: Int32 = -3
let tlsErrNomem: Int32 = -4
let tlsErrToken: Int32 = -6
let tlsErrUntrusted: Int32 = -7
let tlsErrExpiredCert: Int32 = -8
let tlsErrHostname: Int32 = -9
let tlsErrHandshake: Int32 = -10
let tlsErrAlgo: Int32 = -11
let tlsErrDecrypt: Int32 = -12

private let maxAeadBytes: UInt32 = 64 * 1024 * 1024
private let maxSessions = 4096
private let ed25519Oid: [UInt8] = [0x2B, 0x65, 0x70] // 1.3.101.112

func copyIn(_ ptr: UnsafePointer<UInt8>?, _ len: UInt32) -> Data? {
    if len == 0 { return Data() }
    guard let p = ptr else { return nil }
    return Data(bytes: p, count: Int(len))
}

func copyOut(
    _ data: Data,
    _ outPtr: UnsafeMutablePointer<UInt8>?,
    _ outCap: UInt32,
    _ outLen: UnsafeMutablePointer<UInt32>?,
    _ smallErr: Int32
) -> Int32 {
    guard let ol = outLen else { return c32ErrInvalid }
    if data.count > Int(UInt32.max) {
        ol.pointee = 0
        return c32ErrInvalid
    }
    ol.pointee = UInt32(data.count)
    if data.isEmpty { return 0 }
    guard let op = outPtr, Int(outCap) >= data.count else { return smallErr }
    data.copyBytes(to: op, count: data.count)
    return 0
}

func secureZero(_ data: inout Data) {
    if data.isEmpty { return }
    data.withUnsafeMutableBytes { raw in
        if let base = raw.baseAddress {
            _ = memset_s(base, raw.count, 0, raw.count)
        }
    }
}

func unpackFlatBlob(
    _ blob: UnsafePointer<UInt8>?,
    _ blobLen: UInt32,
    _ lens: UnsafePointer<UInt32>?,
    _ count: UInt32,
    maxCount: UInt32
) -> [Data]? {
    if count == 0 { return blobLen == 0 ? [] : nil }
    guard count <= maxCount, let lp = lens else { return nil }
    var out: [Data] = []
    out.reserveCapacity(Int(count))
    var off: UInt64 = 0
    for i in 0..<Int(count) {
        let n = lp[i]
        if n == 0 || off + UInt64(n) > UInt64(blobLen) { return nil }
        guard let bp = blob else { return nil }
        out.append(Data(bytes: bp.advanced(by: Int(off)), count: Int(n)))
        off += UInt64(n)
    }
    if off != UInt64(blobLen) { return nil }
    return out
}

func parseAlpnWire(_ wire: Data) -> [Data]? {
    if wire.isEmpty { return [] }
    var out: [Data] = []
    var i = wire.startIndex
    while i < wire.endIndex {
        let n = Int(wire[i])
        i += 1
        if n == 0 || wire.endIndex - i < n || out.count >= 64 { return nil }
        let slice = Data(wire[i..<(i + n)])
        if slice.contains(0) { return nil }
        out.append(slice)
        i += n
    }
    return out
}

// Strict DER TLV reader (rejects indefinite and non-minimal lengths).
private func readDerTlv(_ bytes: [UInt8], _ pos: inout Int) -> (UInt8, [UInt8])? {
    guard pos < bytes.count else { return nil }
    let tag = bytes[pos]
    pos += 1
    guard pos < bytes.count else { return nil }
    let first = bytes[pos]
    pos += 1
    let length: Int
    if first < 0x80 {
        length = Int(first)
    } else {
        let numBytes = Int(first & 0x7F)
        if numBytes == 0 || numBytes > 4 || pos + numBytes > bytes.count { return nil }
        if bytes[pos] == 0 { return nil }
        var acc = 0
        for _ in 0..<numBytes {
            acc = (acc << 8) | Int(bytes[pos])
            pos += 1
        }
        if acc < 0x80 { return nil }
        length = acc
    }
    guard bytes.count - pos >= length else { return nil }
    let value = Array(bytes[pos..<(pos + length)])
    pos += length
    return (tag, value)
}

// Extract raw 32-byte Ed25519 public key from a DER X.509 certificate's SPKI.
// Requires exact OID 1.3.101.112 with absent parameters (RFC 8410 section 4).
func extractEd25519PublicKey(certDer: Data) -> Data? {
    let outer = [UInt8](certDer)
    var p = 0
    guard let (ctag, certVal) = readDerTlv(outer, &p), ctag == 0x30, p == outer.count else {
        return nil
    }
    var cp = 0
    guard let (ttag, tbs) = readDerTlv(certVal, &cp), ttag == 0x30 else { return nil }
    var tp = 0
    guard tp < tbs.count else { return nil }
    if tbs[tp] == 0xA0 {
        guard readDerTlv(tbs, &tp) != nil else { return nil } // optional version
    }
    guard let (s1, _) = readDerTlv(tbs, &tp), s1 == 0x02 else { return nil } // serialNumber
    guard let (s2, _) = readDerTlv(tbs, &tp), s2 == 0x30 else { return nil } // signature
    guard let (s3, _) = readDerTlv(tbs, &tp), s3 == 0x30 else { return nil } // issuer
    guard let (s4, _) = readDerTlv(tbs, &tp), s4 == 0x30 else { return nil } // validity
    guard let (s5, _) = readDerTlv(tbs, &tp), s5 == 0x30 else { return nil } // subject
    guard let (spkiTag, spki) = readDerTlv(tbs, &tp), spkiTag == 0x30 else { return nil }
    var sp = 0
    guard let (algTag, alg) = readDerTlv(spki, &sp), algTag == 0x30 else { return nil }
    guard let (bitTag, bits) = readDerTlv(spki, &sp), bitTag == 0x03, sp == spki.count else {
        return nil
    }
    var ap = 0
    guard let (oidTag, oid) = readDerTlv(alg, &ap), oidTag == 0x06, ap == alg.count else {
        return nil
    }
    guard oid == ed25519Oid, bits.count == 33, bits[0] == 0x00 else { return nil }
    return Data(bits[1...32])
}

func randomBytes(_ count: Int) -> Data? {
    if count == 0 { return Data() }
    var buf = Data(count: count)
    let st = buf.withUnsafeMutableBytes { raw -> OSStatus in
        guard let base = raw.baseAddress else { return errSecParam }
        return SecRandomCopyBytes(kSecRandomDefault, count, base)
    }
    return st == errSecSuccess ? buf : nil
}

private final class SessionTable: @unchecked Sendable {
    private let lock = NSLock()
    private var slots: [UInt64: Tls13Session] = [:]
    private var nextId: UInt64 = 1

    func insert(_ session: Tls13Session) -> UInt64? {
        lock.lock()
        defer { lock.unlock() }
        if slots.count >= maxSessions { return nil }
        while slots[nextId] != nil || nextId == 0 {
            nextId &+= 1
        }
        let id = nextId
        nextId &+= 1
        slots[id] = session
        return id
    }

    func get(_ handle: UInt64) -> Tls13Session? {
        lock.lock()
        defer { lock.unlock() }
        return slots[handle]
    }

    func remove(_ handle: UInt64) -> Tls13Session? {
        lock.lock()
        defer { lock.unlock() }
        return slots.removeValue(forKey: handle)
    }

    func count() -> UInt32 {
        lock.lock()
        defer { lock.unlock() }
        return UInt32(slots.count)
    }
}

private let gSessions = SessionTable()

@_cdecl("aspf_ck_link_anchor")
public func aspf_ck_link_anchor() -> Int32 {
    return 1
}

@_cdecl("aspf_ck_available")
public func aspf_ck_available() -> Int32 {
    return 1
}

@_cdecl("aspf_ck_chachapoly_seal")
public func aspf_ck_chachapoly_seal(
    _ key: UnsafePointer<UInt8>?,
    _ keyLen: UInt32,
    _ nonce: UnsafePointer<UInt8>?,
    _ nonceLen: UInt32,
    _ aad: UnsafePointer<UInt8>?,
    _ aadLen: UInt32,
    _ plain: UnsafePointer<UInt8>?,
    _ plainLen: UInt32,
    _ out: UnsafeMutablePointer<UInt8>?,
    _ outCap: UInt32,
    _ outLen: UnsafeMutablePointer<UInt32>?
) -> Int32 {
    if let ol = outLen { ol.pointee = 0 }
    guard keyLen == 32, nonceLen == 12, plainLen <= maxAeadBytes, aadLen <= maxAeadBytes,
          let ol = outLen,
          let keyData = copyIn(key, keyLen),
          let nonceData = copyIn(nonce, nonceLen),
          let aadData = copyIn(aad, aadLen),
          let plainData = copyIn(plain, plainLen) else {
        return ckErrInvalid
    }
    let need = UInt64(plainLen) + 16
    if need > UInt64(UInt32.max) { return ckErrInvalid }
    ol.pointee = UInt32(need)
    guard let outPtr = out, UInt64(outCap) >= need else { return ckErrBufferTooSmall }
    var kMut = keyData
    var pMut = plainData
    defer {
        secureZero(&kMut)
        secureZero(&pMut)
    }
    do {
        let sk = SymmetricKey(data: kMut)
        let nc = try ChaChaPoly.Nonce(data: nonceData)
        let box = try ChaChaPoly.seal(pMut, using: sk, nonce: nc, authenticating: aadData)
        if !box.ciphertext.isEmpty {
            box.ciphertext.copyBytes(to: outPtr, count: box.ciphertext.count)
        }
        box.tag.copyBytes(to: outPtr.advanced(by: box.ciphertext.count), count: 16)
        return ckOk
    } catch {
        return ckErrInternal
    }
}

@_cdecl("aspf_ck_chachapoly_open")
public func aspf_ck_chachapoly_open(
    _ key: UnsafePointer<UInt8>?,
    _ keyLen: UInt32,
    _ nonce: UnsafePointer<UInt8>?,
    _ nonceLen: UInt32,
    _ aad: UnsafePointer<UInt8>?,
    _ aadLen: UInt32,
    _ ct: UnsafePointer<UInt8>?,
    _ ctLen: UInt32,
    _ tag: UnsafePointer<UInt8>?,
    _ tagLen: UInt32,
    _ out: UnsafeMutablePointer<UInt8>?,
    _ outCap: UInt32,
    _ outLen: UnsafeMutablePointer<UInt32>?
) -> Int32 {
    if let ol = outLen { ol.pointee = 0 }
    guard keyLen == 32, nonceLen == 12, tagLen == 16,
          ctLen <= maxAeadBytes, aadLen <= maxAeadBytes,
          let ol = outLen,
          let keyData = copyIn(key, keyLen),
          let nonceData = copyIn(nonce, nonceLen),
          let aadData = copyIn(aad, aadLen),
          let ctData = copyIn(ct, ctLen),
          let tagData = copyIn(tag, tagLen) else {
        return ckErrInvalid
    }
    if ctLen > 0 && (out == nil || outCap < ctLen) {
        ol.pointee = ctLen
        return ckErrBufferTooSmall
    }
    var kMut = keyData
    defer { secureZero(&kMut) }
    do {
        let sk = SymmetricKey(data: kMut)
        let nc = try ChaChaPoly.Nonce(data: nonceData)
        let box = try ChaChaPoly.SealedBox(nonce: nc, ciphertext: ctData, tag: tagData)
        var plain = try ChaChaPoly.open(box, using: sk, authenticating: aadData)
        defer { secureZero(&plain) }
        ol.pointee = UInt32(plain.count)
        if !plain.isEmpty, let outPtr = out {
            plain.copyBytes(to: outPtr, count: plain.count)
        }
        return ckOk
    } catch CryptoKitError.authenticationFailure {
        return ckErrAuth
    } catch {
        return ckErrInternal
    }
}

@_cdecl("aspf_ck_tls_server_create")
public func aspf_ck_tls_server_create(
    _ certsBlob: UnsafePointer<UInt8>?,
    _ certsBlobLen: UInt32,
    _ certLens: UnsafePointer<UInt32>?,
    _ certCount: UInt32,
    _ ed25519Seed: UnsafePointer<UInt8>?,
    _ seedLen: UInt32,
    _ alpnWire: UnsafePointer<UInt8>?,
    _ alpnWireLen: UInt32,
    _ outHandle: UnsafeMutablePointer<UInt64>?
) -> Int32 {
    guard let oh = outHandle else { return tlsErrInvalid }
    oh.pointee = 0
    guard seedLen == 32, certCount >= 1,
          let certs = unpackFlatBlob(certsBlob, certsBlobLen, certLens, certCount, maxCount: 64),
          var seed = copyIn(ed25519Seed, seedLen),
          let alpnData = copyIn(alpnWire, alpnWireLen),
          let alpn = parseAlpnWire(alpnData) else {
        return tlsErrInvalid
    }
    defer { secureZero(&seed) }
    guard let priv = try? Curve25519.Signing.PrivateKey(rawRepresentation: seed),
          let leafPub = extractEd25519PublicKey(certDer: certs[0]),
          leafPub == priv.publicKey.rawRepresentation else {
        return tlsErrInvalid
    }
    for der in certs {
        if SecCertificateCreateWithData(nil, der as CFData) == nil {
            return tlsErrInvalid
        }
    }
    let session = Tls13Session.makeServer(certChain: certs, signingKey: priv, alpn: alpn)
    guard let id = gSessions.insert(session) else { return tlsErrNomem }
    oh.pointee = id
    return tlsOk
}

@_cdecl("aspf_ck_tls_client_create")
public func aspf_ck_tls_client_create(
    _ serverName: UnsafePointer<CChar>?,
    _ serverNameLen: UInt32,
    _ manualVerify: UInt32,
    _ alpnWire: UnsafePointer<UInt8>?,
    _ alpnWireLen: UInt32,
    _ anchorsBlob: UnsafePointer<UInt8>?,
    _ anchorsBlobLen: UInt32,
    _ anchorLens: UnsafePointer<UInt32>?,
    _ anchorCount: UInt32,
    _ anchorsOnly: UInt32,
    _ outHandle: UnsafeMutablePointer<UInt64>?
) -> Int32 {
    guard let oh = outHandle else { return tlsErrInvalid }
    oh.pointee = 0
    guard serverNameLen <= 1024,
          let alpnData = copyIn(alpnWire, alpnWireLen),
          let alpn = parseAlpnWire(alpnData),
          let anchors = unpackFlatBlob(anchorsBlob, anchorsBlobLen, anchorLens, anchorCount, maxCount: 256) else {
        return tlsErrInvalid
    }
    var host = ""
    if serverNameLen > 0 {
        guard let sn = serverName else { return tlsErrInvalid }
        let raw = Data(bytes: sn, count: Int(serverNameLen))
        if raw.contains(0) { return tlsErrInvalid }
        guard let s = String(data: raw, encoding: .utf8) else { return tlsErrInvalid }
        host = s
    }
    var anchorCerts: [SecCertificate] = []
    for der in anchors {
        guard let sc = SecCertificateCreateWithData(nil, der as CFData) else { return tlsErrInvalid }
        anchorCerts.append(sc)
    }
    let session = Tls13Session.makeClient(
        serverName: host,
        manualVerify: manualVerify != 0,
        alpn: alpn,
        anchors: anchorCerts,
        hasAnchors: anchorCount > 0 || anchorsOnly != 0,
        anchorsOnly: anchorsOnly != 0
    )
    guard let id = gSessions.insert(session) else { return tlsErrNomem }
    oh.pointee = id
    return tlsOk
}

@_cdecl("aspf_ck_tls_destroy")
public func aspf_ck_tls_destroy(_ handle: UInt64) -> Int32 {
    guard let session = gSessions.remove(handle) else { return tlsErrHandle }
    session.wipe()
    return tlsOk
}

@_cdecl("aspf_ck_tls_live_count")
public func aspf_ck_tls_live_count() -> UInt32 {
    return gSessions.count()
}

@_cdecl("aspf_ck_tls_handshake")
public func aspf_ck_tls_handshake(
    _ handle: UInt64,
    _ inBuf: UnsafePointer<UInt8>?,
    _ inLen: UInt32,
    _ outConsumed: UnsafeMutablePointer<UInt32>?,
    _ outMissing: UnsafeMutablePointer<UInt32>?,
    _ outBuf: UnsafeMutablePointer<UInt8>?,
    _ outCap: UInt32,
    _ outLen: UnsafeMutablePointer<UInt32>?
) -> Int32 {
    if let c = outConsumed { c.pointee = 0 }
    if let m = outMissing { m.pointee = 0 }
    if let l = outLen { l.pointee = 0 }
    guard let oc = outConsumed, let om = outMissing, let ol = outLen,
          let input = copyIn(inBuf, inLen) else {
        return tlsErrInvalid
    }
    guard let session = gSessions.get(handle) else { return tlsErrHandle }
    return session.handshake(input: input, consumed: oc, missing: om, outBuf: outBuf, outCap: outCap, outLen: ol)
}

@_cdecl("aspf_ck_tls_shutdown")
public func aspf_ck_tls_shutdown(
    _ handle: UInt64,
    _ outBuf: UnsafeMutablePointer<UInt8>?,
    _ outCap: UInt32,
    _ outLen: UnsafeMutablePointer<UInt32>?
) -> Int32 {
    guard let ol = outLen else { return tlsErrInvalid }
    ol.pointee = 0
    guard let session = gSessions.get(handle) else { return tlsErrHandle }
    return session.shutdown(outBuf: outBuf, outCap: outCap, outLen: ol)
}

@_cdecl("aspf_ck_tls_encrypt")
public func aspf_ck_tls_encrypt(
    _ handle: UInt64,
    _ plain: UnsafePointer<UInt8>?,
    _ plainLen: UInt32,
    _ outBuf: UnsafeMutablePointer<UInt8>?,
    _ outCap: UInt32,
    _ outLen: UnsafeMutablePointer<UInt32>?
) -> Int32 {
    guard let ol = outLen else { return tlsErrInvalid }
    ol.pointee = 0
    guard plainLen <= 16384, let pt = copyIn(plain, plainLen) else { return tlsErrInvalid }
    guard let session = gSessions.get(handle) else { return tlsErrHandle }
    return session.encrypt(plain: pt, outBuf: outBuf, outCap: outCap, outLen: ol)
}

@_cdecl("aspf_ck_tls_decrypt")
public func aspf_ck_tls_decrypt(
    _ handle: UInt64,
    _ inBuf: UnsafePointer<UInt8>?,
    _ inLen: UInt32,
    _ outConsumed: UnsafeMutablePointer<UInt32>?,
    _ outMissing: UnsafeMutablePointer<UInt32>?,
    _ outBuf: UnsafeMutablePointer<UInt8>?,
    _ outCap: UInt32,
    _ outLen: UnsafeMutablePointer<UInt32>?
) -> Int32 {
    if let c = outConsumed { c.pointee = 0 }
    if let m = outMissing { m.pointee = 0 }
    if let l = outLen { l.pointee = 0 }
    guard let oc = outConsumed, let om = outMissing, let ol = outLen,
          let input = copyIn(inBuf, inLen) else {
        return tlsErrInvalid
    }
    guard let session = gSessions.get(handle) else { return tlsErrHandle }
    return session.decrypt(input: input, consumed: oc, missing: om, outBuf: outBuf, outCap: outCap, outLen: ol)
}

@_cdecl("aspf_ck_tls_get_info")
public func aspf_ck_tls_get_info(
    _ handle: UInt64,
    _ outProto: UnsafeMutablePointer<UInt32>?,
    _ outCipher: UnsafeMutablePointer<UInt32>?,
    _ outReady: UnsafeMutablePointer<UInt32>?
) -> Int32 {
    if let p = outProto { p.pointee = 0 }
    if let c = outCipher { c.pointee = 0 }
    if let r = outReady { r.pointee = 0 }
    guard let session = gSessions.get(handle) else { return tlsErrHandle }
    let (proto, cipher, ready) = session.info()
    if let r = outReady { r.pointee = ready ? 1 : 0 }
    if ready {
        if let p = outProto { p.pointee = proto }
        if let c = outCipher { c.pointee = cipher }
    }
    return tlsOk
}

@_cdecl("aspf_ck_tls_get_alpn")
public func aspf_ck_tls_get_alpn(
    _ handle: UInt64,
    _ outBuf: UnsafeMutablePointer<UInt8>?,
    _ outCap: UInt32,
    _ outLen: UnsafeMutablePointer<UInt32>?
) -> Int32 {
    guard let ol = outLen else { return c32ErrInvalid }
    ol.pointee = 0
    guard let session = gSessions.get(handle), let alpn = session.negotiatedAlpnValue() else {
        return c32ErrNotFound
    }
    return copyOut(alpn, outBuf, outCap, ol, c32ErrBufferTooSmall)
}

@_cdecl("aspf_ck_tls_copy_peer_cert")
public func aspf_ck_tls_copy_peer_cert(
    _ handle: UInt64,
    _ index: UInt32,
    _ outBuf: UnsafeMutablePointer<UInt8>?,
    _ outCap: UInt32,
    _ outLen: UnsafeMutablePointer<UInt32>?
) -> Int32 {
    guard let ol = outLen else { return c32ErrInvalid }
    ol.pointee = 0
    guard let session = gSessions.get(handle), let der = session.peerCert(at: Int(index)) else {
        return c32ErrNotFound
    }
    return copyOut(der, outBuf, outCap, ol, c32ErrBufferTooSmall)
}
