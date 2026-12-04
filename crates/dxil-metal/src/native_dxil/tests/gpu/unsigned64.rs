use super::*;

fn run(reference: bool) {
    let mut expected = Vec::new();
    for id in 0..256u64 {
        let bit = 1u64 << (id & 63);
        let x = bit.wrapping_add(0xffff_ffff) ^ (1 << 63);
        let y = id.wrapping_mul(0xd6e8_feb8_6659_fd93) | bit;
        let mut z = x.min(y).wrapping_sub(x.max(y));
        for i in 0..(id & 7) {
            z = (z >> 7).wrapping_add(z ^ bit.wrapping_sub(i));
        }
        let d = y | 1;
        let rem = x % d;
        let r = (z ^ (z >> (id & 63))) & 0xffff_fffe_dcba_9876;
        for pair in [x, z, r] {
            expected.extend([pair as u32, (pair >> 32) as u32]);
        }
        expected.extend([(x / d) as u32, (rem ^ (rem >> 32)) as u32]);
    }
    expected.extend([0xcdcd_cdcd; 7]);
    storage::checked_output(
        &Gpu::new(),
        include_bytes!("../../fixtures/unsigned64.dxil"),
        reference,
        [4, 1, 1],
        &expected,
    );
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn native() {
    run(false);
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn reference() {
    run(true);
}
