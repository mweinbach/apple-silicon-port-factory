//! Vorbis floor1 synthesis: the lewton fork in `codec::lewton` must stay
//! bit-identical to upstream `lewton` 0.10.2 in `FloorSynthesis::Libvorbis`
//! mode (pinned below as exact channel/sample counts and SHA-256 digests of the
//! IEEE-754 little-endian `f32` PCM output verified against upstream `lewton`
//! 0.10.2), and the AK (Wwise AVX2) floor must differ from it only by a small,
//! floor-shaped relative amount. Real game data; skips without the install.

use wwise_audio::bnk::Bank;
use wwise_audio::codec::vorbis::{FloorSynthesis, WwiseVorbisDecoder};
use wwise_audio::data::{game_dir, GameAudio};
use wwise_audio::wem::Wem;

fn game() -> Option<GameAudio> {
    if game_dir().is_none() {
        eprintln!("skipping: Alan Wake 2 install not found (set AW2_GAME_DIR)");
        return None;
    }
    Some(GameAudio::open().expect("mount game VFS"))
}

fn media(ga: &GameAudio) -> Vec<(String, Vec<u8>)> {
    let buf = ga.read("data_pc/audio/events/Global.bnk").expect("read bank");
    let b = Bank::parse(&buf).expect("parse bank");
    let m = b.media(&buf, 39952857).expect("DIDX entry 39952857").to_vec();
    let s = ga.read("data_pc/audio/media/999877740.wem").unwrap();
    vec![("39952857 (1 ch, embedded)".into(), m), ("999877740 (2 ch, streamed)".into(), s)]
}

fn decode(buf: &[u8], floor: FloorSynthesis) -> Vec<Vec<f32>> {
    let wem = Wem::parse(buf).unwrap();
    let mut d = WwiseVorbisDecoder::new(buf, &wem).unwrap();
    d.floor = floor;
    let mut out = vec![Vec::new(); wem.channels as usize];
    while let Some(p) = d.decode_packet() {
        for (o, c) in out.iter_mut().zip(p.unwrap()) {
            o.extend(c);
        }
    }
    out
}

const UPSTREAM_LEWTON_0_10_2: &[(&str, usize, usize, &str)] = &[
    (
        "39952857 (1 ch, embedded)",
        1,
        22_496,
        "d5ee4669250339148b7fa0b161c3d3f57a2e77c563c4a7dff82a03f9c9efecd4",
    ),
    (
        "999877740 (2 ch, streamed)",
        2,
        404_156,
        "4674181641a39dfcc7d2966eb2b225a0b158910c5c823b94009dc17b114e0384",
    ),
];

fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut padded = data.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, b) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g; g = f; f = e; e = d.wrapping_add(t1);
            d = c; c = b; b = a; a = t1.wrapping_add(t2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut out = [0u8; 32];
    for (dst, word) in out.chunks_exact_mut(4).zip(h) {
        dst.copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn pcm_digest(channels: &[Vec<f32>]) -> String {
    let total: usize = channels.iter().map(|c| c.len() * 4).sum();
    let mut raw = Vec::with_capacity(total);
    for ch in channels {
        for s in ch {
            raw.extend_from_slice(&s.to_bits().to_le_bytes());
        }
    }
    sha256(&raw).iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn fork_libvorbis_mode_is_bit_identical_to_upstream_lewton() {
    assert_eq!(
        sha256(b"abc").iter().map(|b| format!("{b:02x}")).collect::<String>(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let Some(ga) = game() else { return };
    for ((name, buf), &(expected_name, expected_ch, expected_samples, expected_sha)) in
        media(&ga).into_iter().zip(UPSTREAM_LEWTON_0_10_2)
    {
        assert_eq!(name, expected_name);
        let a = decode(&buf, FloorSynthesis::Libvorbis);
        assert_eq!(a.len(), expected_ch, "{name}");
        for (idx, ch) in a.iter().enumerate() {
            assert_eq!(ch.len(), expected_samples, "{name} ch {idx}");
        }
        assert_eq!(pcm_digest(&a), expected_sha, "{name}");
    }
}

#[test]
fn ak_floor_differs_from_libvorbis_by_a_small_relative_amount() {
    let Some(ga) = game() else { return };
    for (name, buf) in media(&ga) {
        let a = decode(&buf, FloorSynthesis::Libvorbis);
        let k = decode(&buf, FloorSynthesis::AkAvx2);
        let (mut e_sig, mut e_diff) = (0f64, 0f64);
        for (ca, ck) in a.iter().zip(&k) {
            assert_eq!(ca.len(), ck.len());
            for (x, y) in ca.iter().zip(ck) {
                e_sig += (*x as f64).powi(2);
                e_diff += (*x as f64 - *y as f64).powi(2);
            }
        }
        let rel_db = 10.0 * (e_diff / e_sig.max(1e-30)).log10();
        eprintln!("{name}: AK floor vs libvorbis floor: {rel_db:.1} dB relative");
        // A few-percent per-bin gain difference: well below the signal, well above float noise.
        assert!(rel_db < -20.0 && rel_db > -80.0, "{name}: {rel_db:.1} dB");
    }
}
