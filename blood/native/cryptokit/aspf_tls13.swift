// SPDX-License-Identifier: MIT OR Apache-2.0
// Minimal RFC 8446 TLS 1.3 synchronous memory-BIO server (Ed25519 identity) and
// client state machine backed strictly by public Apple `CryptoKit` (SHA-256/384,
// HKDF, HMAC, AES-GCM, ChaChaPoly, Curve25519, P256) and `Security.framework`
// (`SecRandomCopyBytes`, `SecKeyVerifySignature`, `SecTrustEvaluateWithError`).
// Zero hand-rolled cryptographic primitives; zero private SPI.

import CryptoKit
import Darwin
import Foundation
import Security

private let recCcs: UInt8 = 20
private let recAlert: UInt8 = 21
private let recHandshake: UInt8 = 22
private let recAppData: UInt8 = 23

private let hsClientHello: UInt8 = 1
private let hsServerHello: UInt8 = 2
private let hsNewSessionTicket: UInt8 = 4
private let hsEncryptedExtensions: UInt8 = 8
private let hsCertificate: UInt8 = 11
private let hsCertificateRequest: UInt8 = 13
private let hsCertificateVerify: UInt8 = 15
private let hsFinished: UInt8 = 20
private let hsKeyUpdate: UInt8 = 24
private let hsMessageHash: UInt8 = 254

private let extServerName: UInt16 = 0
private let extSupportedGroups: UInt16 = 10
private let extSigAlgs: UInt16 = 13
private let extAlpn: UInt16 = 16
private let extSupportedVersions: UInt16 = 43
private let extKeyShare: UInt16 = 51

private let grpX25519: UInt16 = 0x001D
private let grpP256: UInt16 = 0x0017

private let sigEcdsaP256Sha256: UInt16 = 0x0403
private let sigEcdsaP384Sha384: UInt16 = 0x0503
private let sigEcdsaP521Sha512: UInt16 = 0x0603
private let sigRsaPssSha256: UInt16 = 0x0804
private let sigRsaPssSha384: UInt16 = 0x0805
private let sigRsaPssSha512: UInt16 = 0x0806
private let sigEd25519: UInt16 = 0x0807

private let clientSigAlgs: [UInt16] = [
    sigEd25519, sigEcdsaP256Sha256, sigEcdsaP384Sha384, sigEcdsaP521Sha512,
    sigRsaPssSha256, sigRsaPssSha384, sigRsaPssSha512,
]

private let hrrRandom: [UInt8] = [
    0xCF, 0x21, 0xAD, 0x74, 0xE5, 0x9A, 0x61, 0x11,
    0xBE, 0x1D, 0x8C, 0x02, 0x1E, 0x65, 0xB8, 0x91,
    0xC2, 0xA2, 0x11, 0x16, 0x7A, 0xBB, 0x8C, 0x5E,
    0x07, 0x9E, 0x09, 0xE2, 0xC8, 0xA8, 0x33, 0x9C,
]

private enum CipherSuite: UInt16 {
    case aes128GcmSha256 = 0x1301
    case aes256GcmSha384 = 0x1302
    case chacha20Poly1305Sha256 = 0x1303

    var keyLen: Int { self == .aes128GcmSha256 ? 16 : 32 }
    var hashLen: Int { self == .aes256GcmSha384 ? 48 : 32 }
    var isSha384: Bool { self == .aes256GcmSha384 }

    func hash(_ data: Data) -> Data {
        isSha384 ? Data(SHA384.hash(data: data)) : Data(SHA256.hash(data: data))
    }

    func hkdfExtract(ikm: Data, salt: Data) -> Data {
        let sym = SymmetricKey(data: ikm)
        if isSha384 {
            return Data(HKDF<SHA384>.extract(inputKeyMaterial: sym, salt: salt))
        }
        return Data(HKDF<SHA256>.extract(inputKeyMaterial: sym, salt: salt))
    }

    func hkdfExpand(prk: Data, info: Data, len: Int) -> Data {
        let out: SymmetricKey
        if isSha384 {
            out = HKDF<SHA384>.expand(pseudoRandomKey: prk, info: info, outputByteCount: len)
        } else {
            out = HKDF<SHA256>.expand(pseudoRandomKey: prk, info: info, outputByteCount: len)
        }
        return out.withUnsafeBytes { Data($0) }
    }

    func expandLabel(secret: Data, label: String, context: Data, len: Int) -> Data {
        let full = Data("tls13 ".utf8) + Data(label.utf8)
        var info = Data()
        info.reserveCapacity(2 + 1 + full.count + 1 + context.count)
        appendU16(&info, UInt16(len))
        info.append(UInt8(full.count))
        info.append(full)
        info.append(UInt8(context.count))
        info.append(context)
        return hkdfExpand(prk: secret, info: info, len: len)
    }

    func deriveSecret(secret: Data, label: String, transcriptHash: Data) -> Data {
        expandLabel(secret: secret, label: label, context: transcriptHash, len: hashLen)
    }

    func hmac(key: Data, data: Data) -> Data {
        let sk = SymmetricKey(data: key)
        if isSha384 {
            return Data(HMAC<SHA384>.authenticationCode(for: data, using: sk))
        }
        return Data(HMAC<SHA256>.authenticationCode(for: data, using: sk))
    }

    func hmacVerify(code: Data, key: Data, data: Data) -> Bool {
        let sk = SymmetricKey(data: key)
        if isSha384 {
            return HMAC<SHA384>.isValidAuthenticationCode(code, authenticating: data, using: sk)
        }
        return HMAC<SHA256>.isValidAuthenticationCode(code, authenticating: data, using: sk)
    }

    func aeadSeal(key: Data, nonce: Data, aad: Data, plain: Data) -> Data? {
        let sk = SymmetricKey(data: key)
        if self == .chacha20Poly1305Sha256 {
            guard let nc = try? ChaChaPoly.Nonce(data: nonce),
                  let box = try? ChaChaPoly.seal(plain, using: sk, nonce: nc, authenticating: aad) else {
                return nil
            }
            return box.ciphertext + box.tag
        }
        guard let nc = try? AES.GCM.Nonce(data: nonce),
              let box = try? AES.GCM.seal(plain, using: sk, nonce: nc, authenticating: aad) else {
            return nil
        }
        return box.ciphertext + box.tag
    }

    func aeadOpen(key: Data, nonce: Data, aad: Data, ctAndTag: Data) -> Data? {
        guard ctAndTag.count >= 16 else { return nil }
        let split = ctAndTag.endIndex - 16
        let ct = ctAndTag[ctAndTag.startIndex..<split]
        let tag = ctAndTag[split..<ctAndTag.endIndex]
        let sk = SymmetricKey(data: key)
        if self == .chacha20Poly1305Sha256 {
            guard let nc = try? ChaChaPoly.Nonce(data: nonce),
                  let box = try? ChaChaPoly.SealedBox(nonce: nc, ciphertext: ct, tag: tag) else {
                return nil
            }
            return try? ChaChaPoly.open(box, using: sk, authenticating: aad)
        }
        guard let nc = try? AES.GCM.Nonce(data: nonce),
              let box = try? AES.GCM.SealedBox(nonce: nc, ciphertext: ct, tag: tag) else {
            return nil
        }
        return try? AES.GCM.open(box, using: sk, authenticating: aad)
    }
}

private struct TrafficKeys {
    var suite: CipherSuite
    var secret: Data
    var key: Data
    var iv: Data
    var seq: UInt64 = 0

    init(suite: CipherSuite, secret: Data) {
        self.suite = suite
        self.secret = secret
        self.key = suite.expandLabel(secret: secret, label: "key", context: Data(), len: suite.keyLen)
        self.iv = suite.expandLabel(secret: secret, label: "iv", context: Data(), len: 12)
    }

    private func makeNonce() -> Data {
        var n = iv
        var s = seq.bigEndian
        withUnsafeBytes(of: &s) { sb in
            for i in 0..<8 { n[4 + i] ^= sb[i] }
        }
        return n
    }

    mutating func sealRecord(innerType: UInt8, content: Data) -> Data? {
        guard seq != UInt64.max, content.count <= 16384 else { return nil }
        var inner = content
        inner.append(innerType)
        defer { secureZero(&inner) }
        let cipherLen = inner.count + 16
        var hdr = Data([recAppData, 0x03, 0x03])
        appendU16(&hdr, UInt16(cipherLen))
        guard let sealed = suite.aeadSeal(key: key, nonce: makeNonce(), aad: hdr, plain: inner) else {
            return nil
        }
        seq += 1
        return hdr + sealed
    }

    mutating func openRecord(outerHdr: Data, body: Data) -> (UInt8, Data)? {
        guard seq != UInt64.max, body.count >= 17, body.count <= 16384 + 256 else { return nil }
        guard var inner = suite.aeadOpen(key: key, nonce: makeNonce(), aad: outerHdr, ctAndTag: body) else {
            return nil
        }
        defer { secureZero(&inner) }
        seq += 1
        while let last = inner.last, last == 0 {
            inner.removeLast()
        }
        guard let contentType = inner.popLast() else { return nil }
        if inner.count > 16384 { return nil }
        return (contentType, Data(inner))
    }

    mutating func update() {
        let next = suite.expandLabel(secret: secret, label: "traffic upd", context: Data(), len: suite.hashLen)
        wipe()
        secret = next
        key = suite.expandLabel(secret: secret, label: "key", context: Data(), len: suite.keyLen)
        iv = suite.expandLabel(secret: secret, label: "iv", context: Data(), len: 12)
        seq = 0
    }

    mutating func wipe() {
        secureZero(&secret)
        secureZero(&key)
        secureZero(&iv)
    }
}

private enum KeySharePriv {
    case x25519(Curve25519.KeyAgreement.PrivateKey)
    case p256(P256.KeyAgreement.PrivateKey)

    var group: UInt16 {
        switch self {
        case .x25519: return grpX25519
        case .p256: return grpP256
        }
    }

    var pubBytes: Data {
        switch self {
        case .x25519(let k): return k.publicKey.rawRepresentation
        case .p256(let k): return k.publicKey.x963Representation
        }
    }

    func agree(peer: Data) -> Data? {
        switch self {
        case .x25519(let k):
            guard peer.count == 32,
                  let pk = try? Curve25519.KeyAgreement.PublicKey(rawRepresentation: peer),
                  let ss = try? k.sharedSecretFromKeyAgreement(with: pk) else { return nil }
            return ss.withUnsafeBytes { Data($0) }
        case .p256(let k):
            guard peer.count == 65, peer.first == 0x04,
                  let pk = try? P256.KeyAgreement.PublicKey(x963Representation: peer),
                  let ss = try? k.sharedSecretFromKeyAgreement(with: pk) else { return nil }
            return ss.withUnsafeBytes { Data($0) }
        }
    }
}

private enum State {
    case srvWaitCh
    case srvWaitCh2
    case srvWaitFinished
    case cliInit
    case cliWaitSh
    case cliWaitEe
    case cliWaitCert
    case cliWaitCv
    case cliWaitFinished
    case established
    case failed(Int32)
}

private func appendU16(_ d: inout Data, _ v: UInt16) {
    d.append(UInt8((v >> 8) & 0xFF))
    d.append(UInt8(v & 0xFF))
}

private func appendU24(_ d: inout Data, _ v: Int) {
    d.append(UInt8((v >> 16) & 0xFF))
    d.append(UInt8((v >> 8) & 0xFF))
    d.append(UInt8(v & 0xFF))
}

private func appendExt(_ d: inout Data, _ id: UInt16, _ body: Data) {
    appendU16(&d, id)
    appendU16(&d, UInt16(body.count))
    d.append(body)
}

private func wrapHandshake(_ typ: UInt8, _ body: Data) -> Data {
    var out = Data([typ])
    appendU24(&out, body.count)
    out.append(body)
    return out
}

private func wrapPlainRecord(_ typ: UInt8, _ verLo: UInt8, _ body: Data) -> Data {
    var out = Data([typ, 0x03, verLo])
    appendU16(&out, UInt16(body.count))
    out.append(body)
    return out
}

private func rdU16(_ b: [UInt8], _ p: inout Int) -> UInt16? {
    guard b.count - p >= 2 else { return nil }
    let v = (UInt16(b[p]) << 8) | UInt16(b[p + 1])
    p += 2
    return v
}

private func rdU24(_ b: [UInt8], _ p: inout Int) -> Int? {
    guard b.count - p >= 3 else { return nil }
    let v = (Int(b[p]) << 16) | (Int(b[p + 1]) << 8) | Int(b[p + 2])
    p += 3
    return v
}

private func rdBytes(_ b: [UInt8], _ p: inout Int, _ n: Int) -> [UInt8]? {
    guard n >= 0, b.count - p >= n else { return nil }
    let s = Array(b[p..<(p + n)])
    p += n
    return s
}

private func isIpLiteral(_ host: String) -> Bool {
    var v4 = in_addr()
    var v6 = in6_addr()
    return inet_pton(AF_INET, host, &v4) == 1 || inet_pton(AF_INET6, host, &v6) == 1
}

private func certVerifyTranscriptInput(_ hash: Data) -> Data {
    var d = Data(repeating: 0x20, count: 64)
    d.append(Data("TLS 1.3, server CertificateVerify".utf8))
    d.append(0x00)
    d.append(hash)
    return d
}

private func mapAlertToTlsErr(_ desc: UInt8) -> Int32 {
    switch desc {
    case 0: return tlsExpired
    case 20, 21, 51: return tlsErrDecrypt
    case 40, 70, 71: return tlsErrAlgo
    case 42, 43, 44, 46, 48: return tlsErrUntrusted
    case 45: return tlsErrExpiredCert
    case 112: return tlsErrHostname
    default: return tlsErrHandshake
    }
}

private func mapSecTrustErr(_ err: CFError?) -> Int32 {
    guard let e = err else { return tlsErrUntrusted }
    let code = OSStatus(clamping: CFErrorGetCode(e))
    switch code {
    case errSecHostNameMismatch, errSSLHostNameMismatch:
        return tlsErrHostname
    case errSecCertificateExpired, errSecCertificateNotValidYet:
        return tlsErrExpiredCert
    default:
        return tlsErrUntrusted
    }
}

final class Tls13Session {
    private let isServer: Bool
    private var state: State
    private let offeredAlpn: [Data]
    private var selectedAlpn: Data?
    private var suite: CipherSuite = .aes128GcmSha256
    private var transcript = Data()
    private var outWire = Data()
    private var hsRx = Data()
    private var postHsRx = Data()
    private var rdKeys: TrafficKeys?
    private var wrKeys: TrafficKeys?
    private var peerHsSecret = Data()
    private var localHsSecret = Data()
    private var cApSecret = Data()
    private var sApSecret = Data()
    private var closed = false
    private var peerClosed = false

    // Server-only state
    private var srvCertChain: [Data] = []
    private var srvKey: Curve25519.Signing.PrivateKey?
    private var srvHrrGroup: UInt16 = 0
    private var srvSessionId = Data()

    // Client-only state
    private var cliHost: String = ""
    private var cliManualVerify = false
    private var cliAnchors: [SecCertificate] = []
    private var cliHasAnchors = false
    private var cliAnchorsOnly = false
    private var cliSessionId = Data()
    private var cliKeyShare: KeySharePriv?
    private var cliGotHrr = false
    private var peerCerts: [Data] = []

    private init(isServer: Bool, state: State, alpn: [Data]) {
        self.isServer = isServer
        self.state = state
        self.offeredAlpn = alpn
    }

    static func makeServer(
        certChain: [Data],
        signingKey: Curve25519.Signing.PrivateKey,
        alpn: [Data]
    ) -> Tls13Session {
        let s = Tls13Session(isServer: true, state: .srvWaitCh, alpn: alpn)
        s.srvCertChain = certChain
        s.srvKey = signingKey
        return s
    }

    static func makeClient(
        serverName: String,
        manualVerify: Bool,
        alpn: [Data],
        anchors: [SecCertificate],
        hasAnchors: Bool,
        anchorsOnly: Bool
    ) -> Tls13Session {
        let s = Tls13Session(isServer: false, state: .cliInit, alpn: alpn)
        s.cliHost = serverName
        s.cliManualVerify = manualVerify
        s.cliAnchors = anchors
        s.cliHasAnchors = hasAnchors
        s.cliAnchorsOnly = anchorsOnly
        return s
    }

    func wipe() {
        rdKeys?.wipe(); rdKeys = nil
        wrKeys?.wipe(); wrKeys = nil
        secureZero(&peerHsSecret)
        secureZero(&localHsSecret)
        secureZero(&cApSecret)
        secureZero(&sApSecret)
        secureZero(&transcript)
        secureZero(&hsRx)
        secureZero(&postHsRx)
        secureZero(&outWire)
        srvKey = nil
        cliKeyShare = nil
    }

    deinit { wipe() }

    func info() -> (UInt32, UInt32, Bool) {
        if case .established = state {
            return (0x0304, UInt32(suite.rawValue), true)
        }
        return (0, 0, false)
    }

    func negotiatedAlpnValue() -> Data? {
        if case .established = state { return selectedAlpn }
        return nil
    }

    func peerCert(at index: Int) -> Data? {
        guard index >= 0 && index < peerCerts.count else { return nil }
        return peerCerts[index]
    }

    private func drainOut(
        _ outBuf: UnsafeMutablePointer<UInt8>?,
        _ outCap: UInt32,
        _ outLen: UnsafeMutablePointer<UInt32>
    ) -> Int32 {
        let rc = copyOut(outWire, outBuf, outCap, outLen, tlsErrBuffer)
        if rc == 0 { outWire.removeAll(keepingCapacity: true) }
        return rc
    }

    private func emitAlert(level: UInt8, desc: UInt8) {
        let body = Data([level, desc])
        if var wk = wrKeys {
            if let rec = wk.sealRecord(innerType: recAlert, content: body) {
                outWire.append(rec)
            }
            wrKeys = wk
        } else {
            outWire.append(wrapPlainRecord(recAlert, 0x03, body))
        }
    }

    private func fail(_ err: Int32, alert: UInt8? = nil) -> Int32 {
        if let desc = alert { emitAlert(level: 2, desc: desc) }
        state = .failed(err)
        return err
    }

    private func emitHandshakeEncrypted(_ msgs: [Data]) -> Bool {
        guard var wk = wrKeys else { return false }
        var joined = Data()
        for m in msgs { joined.append(m) }
        var off = 0
        while off < joined.count {
            let chunkEnd = min(off + 16384, joined.count)
            let chunk = Data(joined[off..<chunkEnd])
            guard let rec = wk.sealRecord(innerType: recHandshake, content: chunk) else { return false }
            outWire.append(rec)
            off = chunkEnd
        }
        wrKeys = wk
        return true
    }

    private func buildClientHello(ks: KeySharePriv, hrrRetry: Bool) -> Data? {
        guard let rand = randomBytes(32) else { return nil }
        var body = Data([0x03, 0x03])
        body.append(rand)
        body.append(UInt8(cliSessionId.count))
        body.append(cliSessionId)
        appendU16(&body, 6)
        appendU16(&body, CipherSuite.aes128GcmSha256.rawValue)
        appendU16(&body, CipherSuite.aes256GcmSha384.rawValue)
        appendU16(&body, CipherSuite.chacha20Poly1305Sha256.rawValue)
        body.append(contentsOf: [1, 0]) // legacy compression = null

        var exts = Data()
        if !cliHost.isEmpty && !isIpLiteral(cliHost) {
            let hb = Data(cliHost.utf8)
            var sni = Data()
            appendU16(&sni, UInt16(3 + hb.count))
            sni.append(0x00)
            appendU16(&sni, UInt16(hb.count))
            sni.append(hb)
            appendExt(&exts, extServerName, sni)
        }
        appendExt(&exts, extSupportedVersions, Data([0x02, 0x03, 0x04]))
        var grps = Data()
        appendU16(&grps, 4)
        appendU16(&grps, grpX25519)
        appendU16(&grps, grpP256)
        appendExt(&exts, extSupportedGroups, grps)

        var sa = Data()
        appendU16(&sa, UInt16(clientSigAlgs.count * 2))
        for a in clientSigAlgs { appendU16(&sa, a) }
        appendExt(&exts, extSigAlgs, sa)

        let pub = ks.pubBytes
        var kse = Data()
        appendU16(&kse, UInt16(4 + pub.count))
        appendU16(&kse, ks.group)
        appendU16(&kse, UInt16(pub.count))
        kse.append(pub)
        appendExt(&exts, extKeyShare, kse)

        if !offeredAlpn.isEmpty {
            var al = Data()
            let innerLen = offeredAlpn.reduce(0) { $0 + 1 + $1.count }
            appendU16(&al, UInt16(innerLen))
            for p in offeredAlpn {
                al.append(UInt8(p.count))
                al.append(p)
            }
            appendExt(&exts, extAlpn, al)
        }

        appendU16(&body, UInt16(exts.count))
        body.append(exts)
        let msg = wrapHandshake(hsClientHello, body)
        transcript.append(msg)
        outWire.append(wrapPlainRecord(recHandshake, hrrRetry ? 0x03 : 0x01, msg))
        return msg
    }

    private func deriveHandshakeKeys(sharedSecret: Data) {
        let zeros = Data(count: suite.hashLen)
        let early = suite.hkdfExtract(ikm: zeros, salt: zeros)
        let emptyHash = suite.hash(Data())
        let d1 = suite.deriveSecret(secret: early, label: "derived", transcriptHash: emptyHash)
        var hsSecret = suite.hkdfExtract(ikm: sharedSecret, salt: d1)
        let th = suite.hash(transcript)
        let cHs = suite.deriveSecret(secret: hsSecret, label: "c hs traffic", transcriptHash: th)
        let sHs = suite.deriveSecret(secret: hsSecret, label: "s hs traffic", transcriptHash: th)
        let d2 = suite.deriveSecret(secret: hsSecret, label: "derived", transcriptHash: emptyHash)
        var master = suite.hkdfExtract(ikm: zeros, salt: d2)
        secureZero(&hsSecret)
        if isServer {
            wrKeys = TrafficKeys(suite: suite, secret: sHs)
            rdKeys = TrafficKeys(suite: suite, secret: cHs)
            localHsSecret = sHs
            peerHsSecret = cHs
        } else {
            wrKeys = TrafficKeys(suite: suite, secret: cHs)
            rdKeys = TrafficKeys(suite: suite, secret: sHs)
            localHsSecret = cHs
            peerHsSecret = sHs
        }
        // Stash master secret temporarily in cApSecret until ServerFinished.
        cApSecret = master
        secureZero(&master)
    }

    private func deriveAppSecretsAfterServerFinished() {
        var master = cApSecret
        defer { secureZero(&master) }
        let th = suite.hash(transcript)
        cApSecret = suite.deriveSecret(secret: master, label: "c ap traffic", transcriptHash: th)
        sApSecret = suite.deriveSecret(secret: master, label: "s ap traffic", transcriptHash: th)
    }

    private func handleServerClientHello(_ body: [UInt8], rawMsg: Data, isRetry: Bool) -> Int32 {
        var p = 0
        guard let legacyVer = rdU16(body, &p), legacyVer == 0x0303 else {
            return fail(tlsErrAlgo, alert: 70)
        }
        guard rdBytes(body, &p, 32) != nil else { return fail(tlsErrToken, alert: 50) }
        guard let sidB = rdBytes(body, &p, 1) else { return fail(tlsErrToken, alert: 50) }
        let sidLen = Int(sidB[0])
        guard sidLen <= 32, let sid = rdBytes(body, &p, sidLen) else {
            return fail(tlsErrToken, alert: 50)
        }
        if isRetry && Data(sid) != srvSessionId {
            return fail(tlsErrHandshake, alert: 47)
        }
        guard let csLen = rdU16(body, &p), csLen >= 2, csLen % 2 == 0,
              let csRaw = rdBytes(body, &p, Int(csLen)) else {
            return fail(tlsErrToken, alert: 50)
        }
        var offeredSuites: [UInt16] = []
        var cp = 0
        while let c = rdU16(csRaw, &cp) { offeredSuites.append(c) }
        guard let cmB = rdBytes(body, &p, 1), cmB[0] >= 1,
              let cm = rdBytes(body, &p, Int(cmB[0])), cm.contains(0) else {
            return fail(tlsErrToken, alert: 50)
        }
        guard let extLen = rdU16(body, &p),
              let extRaw = rdBytes(body, &p, Int(extLen)), p == body.count else {
            return fail(tlsErrToken, alert: 50)
        }

        var hasTls13 = false
        var hasEd25519 = false
        var groups: [UInt16] = []
        var keyShares: [(UInt16, Data)] = []
        var cliAlpn: [Data] = []
        var seenExts: Set<UInt16> = []
        var ep = 0
        while ep < extRaw.count {
            guard let et = rdU16(extRaw, &ep), let el = rdU16(extRaw, &ep),
                  let eb = rdBytes(extRaw, &ep, Int(el)) else {
                return fail(tlsErrToken, alert: 50)
            }
            if !seenExts.insert(et).inserted { return fail(tlsErrToken, alert: 47) }
            var xp = 0
            switch et {
            case extSupportedVersions:
                guard let vlB = rdBytes(eb, &xp, 1), vlB[0] >= 2, vlB[0] % 2 == 0,
                      xp + Int(vlB[0]) == eb.count else { return fail(tlsErrToken, alert: 50) }
                while let v = rdU16(eb, &xp) { if v == 0x0304 { hasTls13 = true } }
            case extSigAlgs:
                guard let sl = rdU16(eb, &xp), sl >= 2, sl % 2 == 0,
                      xp + Int(sl) == eb.count else { return fail(tlsErrToken, alert: 50) }
                while let a = rdU16(eb, &xp) { if a == sigEd25519 { hasEd25519 = true } }
            case extSupportedGroups:
                guard let gl = rdU16(eb, &xp), gl >= 2, gl % 2 == 0,
                      xp + Int(gl) == eb.count else { return fail(tlsErrToken, alert: 50) }
                while let g = rdU16(eb, &xp) { groups.append(g) }
            case extKeyShare:
                guard let kl = rdU16(eb, &xp), xp + Int(kl) == eb.count else {
                    return fail(tlsErrToken, alert: 50)
                }
                while xp < eb.count {
                    guard let g = rdU16(eb, &xp), let len = rdU16(eb, &xp),
                          let kd = rdBytes(eb, &xp, Int(len)) else {
                        return fail(tlsErrToken, alert: 50)
                    }
                    keyShares.append((g, Data(kd)))
                }
            case extAlpn:
                guard let al = rdU16(eb, &xp), xp + Int(al) == eb.count,
                      let parsed = parseAlpnWire(Data(eb[xp...])) else {
                    return fail(tlsErrToken, alert: 50)
                }
                cliAlpn = parsed
            default:
                break
            }
        }

        guard hasTls13 else { return fail(tlsErrAlgo, alert: 70) }
        guard hasEd25519 else { return fail(tlsErrAlgo, alert: 40) }
        let preferredSuites: [CipherSuite] = [.aes128GcmSha256, .aes256GcmSha384, .chacha20Poly1305Sha256]
        guard let chosenSuite = preferredSuites.first(where: { offeredSuites.contains($0.rawValue) }) else {
            return fail(tlsErrAlgo, alert: 40)
        }
        if isRetry && chosenSuite != suite { return fail(tlsErrHandshake, alert: 47) }
        suite = chosenSuite
        srvSessionId = Data(sid)

        if !offeredAlpn.isEmpty && !cliAlpn.isEmpty {
            selectedAlpn = offeredAlpn.first(where: { cliAlpn.contains($0) })
        }

        let chosenShare: (UInt16, Data)? =
            keyShares.first(where: { $0.0 == grpX25519 && groups.contains(grpX25519) })
            ?? keyShares.first(where: { $0.0 == grpP256 && groups.contains(grpP256) })

        if chosenShare == nil {
            if isRetry { return fail(tlsErrAlgo, alert: 47) }
            let wantGroup: UInt16
            if groups.contains(grpX25519) { wantGroup = grpX25519 }
            else if groups.contains(grpP256) { wantGroup = grpP256 }
            else { return fail(tlsErrAlgo, alert: 40) }
            srvHrrGroup = wantGroup
            let ch1Hash = suite.hash(rawMsg)
            transcript = wrapHandshake(hsMessageHash, ch1Hash)
            var hrr = Data([0x03, 0x03])
            hrr.append(contentsOf: hrrRandom)
            hrr.append(UInt8(srvSessionId.count))
            hrr.append(srvSessionId)
            appendU16(&hrr, suite.rawValue)
            hrr.append(0x00)
            var hexts = Data()
            appendExt(&hexts, extSupportedVersions, Data([0x03, 0x04]))
            var sg = Data(); appendU16(&sg, wantGroup)
            appendExt(&hexts, extKeyShare, sg)
            appendU16(&hrr, UInt16(hexts.count))
            hrr.append(hexts)
            let hrrMsg = wrapHandshake(hsServerHello, hrr)
            transcript.append(hrrMsg)
            outWire.append(wrapPlainRecord(recHandshake, 0x03, hrrMsg))
            if !srvSessionId.isEmpty {
                outWire.append(wrapPlainRecord(recCcs, 0x03, Data([0x01])))
            }
            state = .srvWaitCh2
            return tlsContinue
        }

        let (group, peerPub) = chosenShare!
        if isRetry && group != srvHrrGroup { return fail(tlsErrHandshake, alert: 47) }
        let srvKs: KeySharePriv = (group == grpX25519)
            ? .x25519(Curve25519.KeyAgreement.PrivateKey())
            : .p256(P256.KeyAgreement.PrivateKey())
        guard var shared = srvKs.agree(peer: peerPub) else { return fail(tlsErrHandshake, alert: 47) }
        defer { secureZero(&shared) }
        guard let rand = randomBytes(32), let signingKey = srvKey else {
            return fail(tlsErrHandshake, alert: 80)
        }

        transcript.append(rawMsg)
        var sh = Data([0x03, 0x03])
        sh.append(rand)
        sh.append(UInt8(srvSessionId.count))
        sh.append(srvSessionId)
        appendU16(&sh, suite.rawValue)
        sh.append(0x00)
        var shexts = Data()
        appendExt(&shexts, extSupportedVersions, Data([0x03, 0x04]))
        var sks = Data()
        appendU16(&sks, group)
        let spub = srvKs.pubBytes
        appendU16(&sks, UInt16(spub.count))
        sks.append(spub)
        appendExt(&shexts, extKeyShare, sks)
        appendU16(&sh, UInt16(shexts.count))
        sh.append(shexts)
        let shMsg = wrapHandshake(hsServerHello, sh)
        transcript.append(shMsg)
        outWire.append(wrapPlainRecord(recHandshake, 0x03, shMsg))
        if !isRetry && !srvSessionId.isEmpty {
            outWire.append(wrapPlainRecord(recCcs, 0x03, Data([0x01])))
        }

        deriveHandshakeKeys(sharedSecret: shared)

        // EncryptedExtensions
        var eeExts = Data()
        if let alpn = selectedAlpn {
            var ab = Data()
            appendU16(&ab, UInt16(1 + alpn.count))
            ab.append(UInt8(alpn.count))
            ab.append(alpn)
            appendExt(&eeExts, extAlpn, ab)
        }
        var eeBody = Data()
        appendU16(&eeBody, UInt16(eeExts.count))
        eeBody.append(eeExts)
        let eeMsg = wrapHandshake(hsEncryptedExtensions, eeBody)
        transcript.append(eeMsg)

        // Certificate
        var certEntries = Data()
        for der in srvCertChain {
            appendU24(&certEntries, der.count)
            certEntries.append(der)
            appendU16(&certEntries, 0)
        }
        var certBody = Data([0x00]) // empty request context
        appendU24(&certBody, certEntries.count)
        certBody.append(certEntries)
        let certMsg = wrapHandshake(hsCertificate, certBody)
        transcript.append(certMsg)

        // CertificateVerify (Ed25519 over RFC 8446 section 4.4.3 content)
        let cvInput = certVerifyTranscriptInput(suite.hash(transcript))
        guard let sig = try? signingKey.signature(for: cvInput) else {
            return fail(tlsErrHandshake, alert: 80)
        }
        var cvBody = Data()
        appendU16(&cvBody, sigEd25519)
        appendU16(&cvBody, UInt16(sig.count))
        cvBody.append(sig)
        let cvMsg = wrapHandshake(hsCertificateVerify, cvBody)
        transcript.append(cvMsg)

        // Server Finished
        var sFinKey = suite.expandLabel(secret: localHsSecret, label: "finished", context: Data(), len: suite.hashLen)
        let sVerify = suite.hmac(key: sFinKey, data: suite.hash(transcript))
        secureZero(&sFinKey)
        let sfMsg = wrapHandshake(hsFinished, sVerify)
        transcript.append(sfMsg)

        guard emitHandshakeEncrypted([eeMsg, certMsg, cvMsg, sfMsg]) else {
            return fail(tlsErrHandshake, alert: 80)
        }

        deriveAppSecretsAfterServerFinished()
        wrKeys?.wipe()
        wrKeys = TrafficKeys(suite: suite, secret: sApSecret)
        state = .srvWaitFinished
        return tlsContinue
    }

    private func handleServerFinishedMsg(_ body: [UInt8]) -> Int32 {
        guard body.count == suite.hashLen else { return fail(tlsErrToken, alert: 50) }
        var cFinKey = suite.expandLabel(secret: peerHsSecret, label: "finished", context: Data(), len: suite.hashLen)
        let ok = suite.hmacVerify(code: Data(body), key: cFinKey, data: suite.hash(transcript))
        secureZero(&cFinKey)
        guard ok else { return fail(tlsErrDecrypt, alert: 51) }
        rdKeys?.wipe()
        rdKeys = TrafficKeys(suite: suite, secret: cApSecret)
        secureZero(&peerHsSecret)
        secureZero(&localHsSecret)
        state = .established
        return tlsOk
    }

    private func handleClientServerHello(_ body: [UInt8], rawMsg: Data) -> Int32 {
        var p = 0
        guard let legacyVer = rdU16(body, &p), legacyVer == 0x0303 else {
            return fail(tlsErrAlgo, alert: 70)
        }
        guard let rand = rdBytes(body, &p, 32) else { return fail(tlsErrToken, alert: 50) }
        guard let sidB = rdBytes(body, &p, 1) else { return fail(tlsErrToken, alert: 50) }
        guard let sid = rdBytes(body, &p, Int(sidB[0])), Data(sid) == cliSessionId else {
            return fail(tlsErrHandshake, alert: 47)
        }
        guard let csRaw = rdU16(body, &p), let cs = CipherSuite(rawValue: csRaw) else {
            return fail(tlsErrAlgo, alert: 47)
        }
        guard let cm = rdBytes(body, &p, 1), cm[0] == 0 else { return fail(tlsErrToken, alert: 47) }
        guard let extLen = rdU16(body, &p),
              let extRaw = rdBytes(body, &p, Int(extLen)), p == body.count else {
            return fail(tlsErrToken, alert: 50)
        }

        let isHrr = (rand == hrrRandom)
        var ver: UInt16 = 0
        var ksGroup: UInt16 = 0
        var ksPeer = Data()
        var ep = 0
        while ep < extRaw.count {
            guard let et = rdU16(extRaw, &ep), let el = rdU16(extRaw, &ep),
                  let eb = rdBytes(extRaw, &ep, Int(el)) else {
                return fail(tlsErrToken, alert: 50)
            }
            var xp = 0
            switch et {
            case extSupportedVersions:
                guard el == 2, let v = rdU16(eb, &xp) else { return fail(tlsErrToken, alert: 50) }
                ver = v
            case extKeyShare:
                if isHrr {
                    guard el == 2, let g = rdU16(eb, &xp) else { return fail(tlsErrToken, alert: 50) }
                    ksGroup = g
                } else {
                    guard let g = rdU16(eb, &xp), let kl = rdU16(eb, &xp),
                          let kd = rdBytes(eb, &xp, Int(kl)), xp == eb.count else {
                        return fail(tlsErrToken, alert: 50)
                    }
                    ksGroup = g
                    ksPeer = Data(kd)
                }
            default:
                return fail(tlsErrHandshake, alert: 110)
            }
        }
        guard ver == 0x0304 else { return fail(tlsErrAlgo, alert: 70) }
        if isHrr {
            if cliGotHrr { return fail(tlsErrHandshake, alert: 10) }
            guard ksGroup == grpP256 || ksGroup == grpX25519 else {
                return fail(tlsErrAlgo, alert: 47)
            }
            if let cur = cliKeyShare, cur.group == ksGroup {
                return fail(tlsErrHandshake, alert: 47)
            }
            cliGotHrr = true
            suite = cs
            let ch1Hash = suite.hash(transcript)
            transcript = wrapHandshake(hsMessageHash, ch1Hash)
            transcript.append(rawMsg)
            let nextKs: KeySharePriv = (ksGroup == grpP256)
                ? .p256(P256.KeyAgreement.PrivateKey())
                : .x25519(Curve25519.KeyAgreement.PrivateKey())
            cliKeyShare = nextKs
            guard buildClientHello(ks: nextKs, hrrRetry: true) != nil else {
                return fail(tlsErrHandshake, alert: 80)
            }
            return tlsContinue
        }

        if cliGotHrr && cs != suite { return fail(tlsErrHandshake, alert: 47) }
        suite = cs
        guard let myKs = cliKeyShare, myKs.group == ksGroup,
              var shared = myKs.agree(peer: ksPeer) else {
            return fail(tlsErrHandshake, alert: 47)
        }
        defer { secureZero(&shared) }
        transcript.append(rawMsg)
        deriveHandshakeKeys(sharedSecret: shared)
        state = .cliWaitEe
        return tlsContinue
    }

    private func handleClientEncryptedExtensions(_ body: [UInt8], rawMsg: Data) -> Int32 {
        var p = 0
        guard let extLen = rdU16(body, &p),
              let extRaw = rdBytes(body, &p, Int(extLen)), p == body.count else {
            return fail(tlsErrToken, alert: 50)
        }
        var ep = 0
        while ep < extRaw.count {
            guard let et = rdU16(extRaw, &ep), let el = rdU16(extRaw, &ep),
                  let eb = rdBytes(extRaw, &ep, Int(el)) else {
                return fail(tlsErrToken, alert: 50)
            }
            if et == extAlpn {
                var xp = 0
                guard let al = rdU16(eb, &xp), xp + Int(al) == eb.count,
                      let parsed = parseAlpnWire(Data(eb[xp...])), parsed.count == 1,
                      offeredAlpn.contains(parsed[0]) else {
                    return fail(tlsErrHandshake, alert: 47)
                }
                selectedAlpn = parsed[0]
            }
        }
        transcript.append(rawMsg)
        state = .cliWaitCert
        return tlsContinue
    }

    private func handleClientCertificate(_ body: [UInt8], rawMsg: Data) -> Int32 {
        var p = 0
        guard let ctxB = rdBytes(body, &p, 1), ctxB[0] == 0 else {
            return fail(tlsErrToken, alert: 47)
        }
        guard let listLen = rdU24(body, &p),
              let listRaw = rdBytes(body, &p, listLen), p == body.count else {
            return fail(tlsErrToken, alert: 50)
        }
        var lp = 0
        var certs: [Data] = []
        while lp < listRaw.count {
            guard let cl = rdU24(listRaw, &lp), cl > 0, certs.count < 64,
                  let der = rdBytes(listRaw, &lp, cl),
                  let el = rdU16(listRaw, &lp),
                  rdBytes(listRaw, &lp, Int(el)) != nil else {
                return fail(tlsErrToken, alert: 50)
            }
            let d = Data(der)
            guard SecCertificateCreateWithData(nil, d as CFData) != nil else {
                return fail(tlsErrUntrusted, alert: 42)
            }
            certs.append(d)
        }
        guard !certs.isEmpty else { return fail(tlsErrUntrusted, alert: 50) }
        peerCerts = certs
        transcript.append(rawMsg)
        state = .cliWaitCv
        return tlsContinue
    }

    private func verifyServerSignature(alg: UInt16, sig: Data, leafDer: Data, message: Data) -> Bool {
        if alg == sigEd25519 {
            guard sig.count == 64,
                  let pubRaw = extractEd25519PublicKey(certDer: leafDer),
                  let pub = try? Curve25519.Signing.PublicKey(rawRepresentation: pubRaw) else {
                return false
            }
            return pub.isValidSignature(sig, for: message)
        }
        let secAlg: SecKeyAlgorithm
        switch alg {
        case sigEcdsaP256Sha256: secAlg = .ecdsaSignatureMessageX962SHA256
        case sigEcdsaP384Sha384: secAlg = .ecdsaSignatureMessageX962SHA384
        case sigEcdsaP521Sha512: secAlg = .ecdsaSignatureMessageX962SHA512
        case sigRsaPssSha256: secAlg = .rsaSignatureMessagePSSSHA256
        case sigRsaPssSha384: secAlg = .rsaSignatureMessagePSSSHA384
        case sigRsaPssSha512: secAlg = .rsaSignatureMessagePSSSHA512
        default: return false
        }
        guard let cert = SecCertificateCreateWithData(nil, leafDer as CFData),
              let key = SecCertificateCopyKey(cert) else {
            return false
        }
        return SecKeyVerifySignature(key, secAlg, message as CFData, sig as CFData, nil)
    }

    private func evaluateServerTrust() -> Int32 {
        if cliManualVerify { return tlsOk }
        var secCerts: [SecCertificate] = []
        for der in peerCerts {
            guard let sc = SecCertificateCreateWithData(nil, der as CFData) else {
                return tlsErrUntrusted
            }
            secCerts.append(sc)
        }
        let hostCf: CFString? = cliHost.isEmpty ? nil : (cliHost as CFString)
        let pol = SecPolicyCreateSSL(true, hostCf)
        var trustRef: SecTrust?
        let st = SecTrustCreateWithCertificates(secCerts as CFArray, pol, &trustRef)
        guard st == errSecSuccess, let trust = trustRef else { return tlsErrUntrusted }
        if cliHasAnchors {
            SecTrustSetAnchorCertificates(trust, cliAnchors as CFArray)
            SecTrustSetAnchorCertificatesOnly(trust, cliAnchorsOnly)
        }
        var cfErr: CFError?
        if SecTrustEvaluateWithError(trust, &cfErr) {
            return tlsOk
        }
        return mapSecTrustErr(cfErr)
    }

    private func handleClientCertificateVerify(_ body: [UInt8], rawMsg: Data) -> Int32 {
        var p = 0
        guard let alg = rdU16(body, &p), let sl = rdU16(body, &p),
              let sig = rdBytes(body, &p, Int(sl)), p == body.count else {
            return fail(tlsErrToken, alert: 50)
        }
        guard clientSigAlgs.contains(alg), let leaf = peerCerts.first else {
            return fail(tlsErrAlgo, alert: 47)
        }
        let msg = certVerifyTranscriptInput(suite.hash(transcript))
        guard verifyServerSignature(alg: alg, sig: Data(sig), leafDer: leaf, message: msg) else {
            return fail(tlsErrDecrypt, alert: 51)
        }
        transcript.append(rawMsg)
        state = .cliWaitFinished
        return tlsContinue
    }

    private func handleClientServerFinished(_ body: [UInt8], rawMsg: Data) -> Int32 {
        guard body.count == suite.hashLen else { return fail(tlsErrToken, alert: 50) }
        var sFinKey = suite.expandLabel(secret: peerHsSecret, label: "finished", context: Data(), len: suite.hashLen)
        let ok = suite.hmacVerify(code: Data(body), key: sFinKey, data: suite.hash(transcript))
        secureZero(&sFinKey)
        guard ok else { return fail(tlsErrDecrypt, alert: 51) }
        let trustRc = evaluateServerTrust()
        if trustRc != tlsOk {
            let alert: UInt8 = (trustRc == tlsErrExpiredCert) ? 45 : 48
            return fail(trustRc, alert: alert)
        }
        transcript.append(rawMsg)
        deriveAppSecretsAfterServerFinished()

        var cFinKey = suite.expandLabel(secret: localHsSecret, label: "finished", context: Data(), len: suite.hashLen)
        let cVerify = suite.hmac(key: cFinKey, data: suite.hash(transcript))
        secureZero(&cFinKey)
        let cfMsg = wrapHandshake(hsFinished, cVerify)
        guard emitHandshakeEncrypted([cfMsg]) else {
            return fail(tlsErrHandshake, alert: 80)
        }
        rdKeys?.wipe()
        wrKeys?.wipe()
        rdKeys = TrafficKeys(suite: suite, secret: sApSecret)
        wrKeys = TrafficKeys(suite: suite, secret: cApSecret)
        secureZero(&peerHsSecret)
        secureZero(&localHsSecret)
        cliKeyShare = nil
        state = .established
        return tlsOk
    }

    private func processHandshakeMessages(encrypted: Bool) -> Int32 {
        while hsRx.count >= 4 {
            let b = [UInt8](hsRx)
            let typ = b[0]
            let mlen = (Int(b[1]) << 16) | (Int(b[2]) << 8) | Int(b[3])
            if mlen > 262144 { return fail(tlsErrToken, alert: 50) }
            if b.count < 4 + mlen { return tlsContinue }
            let rawMsg = Data(b[0..<(4 + mlen)])
            let body = Array(b[4..<(4 + mlen)])
            hsRx.removeFirst(4 + mlen)

            switch (state, encrypted, typ) {
            case (.srvWaitCh, false, hsClientHello):
                if !hsRx.isEmpty { return fail(tlsErrToken, alert: 10) }
                return handleServerClientHello(body, rawMsg: rawMsg, isRetry: false)
            case (.srvWaitCh2, false, hsClientHello):
                if !hsRx.isEmpty { return fail(tlsErrToken, alert: 10) }
                return handleServerClientHello(body, rawMsg: rawMsg, isRetry: true)
            case (.srvWaitFinished, true, hsFinished):
                if !hsRx.isEmpty { return fail(tlsErrToken, alert: 10) }
                return handleServerFinishedMsg(body)
            case (.cliWaitSh, false, hsServerHello):
                if !hsRx.isEmpty { return fail(tlsErrToken, alert: 10) }
                let rc = handleClientServerHello(body, rawMsg: rawMsg)
                if rc != tlsContinue { return rc }
            case (.cliWaitEe, true, hsEncryptedExtensions):
                let rc = handleClientEncryptedExtensions(body, rawMsg: rawMsg)
                if rc != tlsContinue { return rc }
            case (.cliWaitCert, true, hsCertificateRequest):
                return fail(tlsErrAlgo, alert: 40) // client mTLS unsupported in CK bridge
            case (.cliWaitCert, true, hsCertificate):
                let rc = handleClientCertificate(body, rawMsg: rawMsg)
                if rc != tlsContinue { return rc }
            case (.cliWaitCv, true, hsCertificateVerify):
                let rc = handleClientCertificateVerify(body, rawMsg: rawMsg)
                if rc != tlsContinue { return rc }
            case (.cliWaitFinished, true, hsFinished):
                if !hsRx.isEmpty { return fail(tlsErrToken, alert: 10) }
                return handleClientServerFinished(body, rawMsg: rawMsg)
            default:
                return fail(tlsErrHandshake, alert: 10)
            }
        }
        return tlsContinue
    }

    func handshake(
        input: Data,
        consumed: UnsafeMutablePointer<UInt32>,
        missing: UnsafeMutablePointer<UInt32>,
        outBuf: UnsafeMutablePointer<UInt8>?,
        outCap: UInt32,
        outLen: UnsafeMutablePointer<UInt32>
    ) -> Int32 {
        if !outWire.isEmpty {
            let drc = drainOut(outBuf, outCap, outLen)
            if drc != 0 { return drc }
            if case .established = state { return tlsOk }
            if case .failed(let e) = state { return e }
            return tlsContinue
        }
        if case .established = state { return tlsOk }
        if case .failed(let e) = state { return e }

        if case .cliInit = state {
            if !input.isEmpty { return tlsErrToken }
            cliSessionId = randomBytes(32) ?? Data()
            let ks = KeySharePriv.x25519(Curve25519.KeyAgreement.PrivateKey())
            cliKeyShare = ks
            guard buildClientHello(ks: ks, hrrRetry: false) != nil else {
                return fail(tlsErrHandshake)
            }
            state = .cliWaitSh
            let drc = drainOut(outBuf, outCap, outLen)
            return drc != 0 ? drc : tlsContinue
        }

        if input.isEmpty {
            missing.pointee = 5
            return tlsIncomplete
        }

        let raw = [UInt8](input)
        var off = 0
        var lastRc = tlsContinue
        while off < raw.count {
            if raw.count - off < 5 {
                missing.pointee = UInt32(5 - (raw.count - off))
                break
            }
            let rtype = raw[off]
            let rlen = (Int(raw[off + 3]) << 8) | Int(raw[off + 4])
            if rtype < 20 || rtype > 23 || rlen > 16384 + 2048 {
                if off == 0 { return tlsErrToken }
                break
            }
            if raw.count - off < 5 + rlen {
                missing.pointee = UInt32((5 + rlen) - (raw.count - off))
                break
            }
            let hdr = Data(raw[off..<(off + 5)])
            let body = Data(raw[(off + 5)..<(off + 5 + rlen)])
            off += 5 + rlen

            if rtype == recCcs {
                if body.count == 1 && body[0] == 1 { continue }
                lastRc = fail(tlsErrToken, alert: 10)
                break
            }
            if rtype == recAlert {
                if body.count == 2 {
                    lastRc = fail(mapAlertToTlsErr(body[1]))
                } else {
                    lastRc = fail(tlsErrToken)
                }
                break
            }
            if rtype == recHandshake {
                if rdKeys != nil || rlen > 16384 {
                    lastRc = fail(tlsErrToken, alert: 10)
                    break
                }
                hsRx.append(body)
                lastRc = processHandshakeMessages(encrypted: false)
                if lastRc != tlsContinue { break }
            } else if rtype == recAppData {
                guard var rk = rdKeys, let (innerType, inner) = rk.openRecord(outerHdr: hdr, body: body) else {
                    lastRc = fail(tlsErrDecrypt, alert: 20)
                    break
                }
                rdKeys = rk
                if innerType == recAlert {
                    lastRc = (inner.count == 2) ? fail(mapAlertToTlsErr(inner[1])) : fail(tlsErrToken)
                    break
                }
                guard innerType == recHandshake else {
                    lastRc = fail(tlsErrHandshake, alert: 10)
                    break
                }
                hsRx.append(inner)
                lastRc = processHandshakeMessages(encrypted: true)
                if lastRc != tlsContinue { break }
                if case .established = state { break }
            }
        }
        consumed.pointee = UInt32(off)
        if off == 0 {
            if missing.pointee == 0 { missing.pointee = 1 }
            return tlsIncomplete
        }
        if lastRc < 0 {
            if !outWire.isEmpty && outBuf != nil && Int(outCap) >= outWire.count {
                _ = drainOut(outBuf, outCap, outLen)
            }
            return lastRc
        }
        let drc = drainOut(outBuf, outCap, outLen)
        if drc != 0 { return drc }
        return lastRc
    }

    func shutdown(
        outBuf: UnsafeMutablePointer<UInt8>?,
        outCap: UInt32,
        outLen: UnsafeMutablePointer<UInt32>
    ) -> Int32 {
        if !closed {
            closed = true
            if case .established = state {
                emitAlert(level: 1, desc: 0) // close_notify
            }
        }
        return drainOut(outBuf, outCap, outLen)
    }

    func encrypt(
        plain: Data,
        outBuf: UnsafeMutablePointer<UInt8>?,
        outCap: UInt32,
        outLen: UnsafeMutablePointer<UInt32>
    ) -> Int32 {
        guard case .established = state, !closed else { return tlsErrHandshake }
        if !outWire.isEmpty { return drainOut(outBuf, outCap, outLen) }
        if plain.isEmpty { return tlsOk }
        guard var wk = wrKeys, let rec = wk.sealRecord(innerType: recAppData, content: plain) else {
            return tlsErrHandshake
        }
        wrKeys = wk
        outWire.append(rec)
        return drainOut(outBuf, outCap, outLen)
    }

    func decrypt(
        input: Data,
        consumed: UnsafeMutablePointer<UInt32>,
        missing: UnsafeMutablePointer<UInt32>,
        outBuf: UnsafeMutablePointer<UInt8>?,
        outCap: UInt32,
        outLen: UnsafeMutablePointer<UInt32>
    ) -> Int32 {
        guard case .established = state else { return tlsErrHandshake }
        if peerClosed { return tlsExpired }
        if input.count < 5 {
            missing.pointee = UInt32(5 - input.count)
            return tlsIncomplete
        }
        let raw = [UInt8](input)
        let rtype = raw[0]
        let rlen = (Int(raw[3]) << 8) | Int(raw[4])
        if rtype < 20 || rtype > 23 || rlen > 16384 + 2048 { return tlsErrToken }
        let total = 5 + rlen
        if raw.count < total {
            missing.pointee = UInt32(total - raw.count)
            return tlsIncomplete
        }
        if rlen > 0 && (outBuf == nil || Int(outCap) < rlen) {
            outLen.pointee = UInt32(rlen)
            return tlsErrBuffer
        }
        consumed.pointee = UInt32(total)
        let hdr = Data(raw[0..<5])
        let body = Data(raw[5..<total])
        if rtype == recAlert && body.count == 2 {
            if body[1] == 0 { peerClosed = true; return tlsExpired }
            return mapAlertToTlsErr(body[1])
        }
        guard rtype == recAppData, var rk = rdKeys,
              let (innerType, inner) = rk.openRecord(outerHdr: hdr, body: body) else {
            return tlsErrDecrypt
        }
        rdKeys = rk
        switch innerType {
        case recAppData:
            return copyOut(inner, outBuf, outCap, outLen, tlsErrBuffer)
        case recAlert:
            guard inner.count == 2 else { return tlsErrToken }
            if inner[1] == 0 { peerClosed = true; return tlsExpired }
            return mapAlertToTlsErr(inner[1])
        case recHandshake:
            postHsRx.append(inner)
            while postHsRx.count >= 4 {
                let pb = [UInt8](postHsRx)
                let typ = pb[0]
                let mlen = (Int(pb[1]) << 16) | (Int(pb[2]) << 8) | Int(pb[3])
                if mlen > 65536 { return tlsErrToken }
                if pb.count < 4 + mlen { break }
                let msgBody = Array(pb[4..<(4 + mlen)])
                postHsRx.removeFirst(4 + mlen)
                if typ == hsNewSessionTicket && !isServer {
                    continue
                } else if typ == hsKeyUpdate && msgBody.count == 1 && (msgBody[0] == 0 || msgBody[0] == 1) {
                    if !postHsRx.isEmpty { return tlsErrToken }
                    rk.update()
                    rdKeys = rk
                    if msgBody[0] == 1 {
                        let resp = wrapHandshake(hsKeyUpdate, Data([0]))
                        if emitHandshakeEncrypted([resp]) {
                            wrKeys?.update()
                        }
                    }
                } else {
                    return tlsErrHandshake
                }
            }
            outLen.pointee = 0
            return tlsOk
        default:
            return tlsErrToken
        }
    }
}
