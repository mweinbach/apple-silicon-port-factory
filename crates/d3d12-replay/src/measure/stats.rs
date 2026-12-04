//! Randomized complete blocks and statistics across trial blocks only.

use serde::Serialize;

/// Each block draws a permutation. Its partner reverses that permutation so
/// every pair runs in both orders. An odd last block is independently shuffled.
pub(super) struct Order(u64);

impl Order {
    pub(super) fn new(seed: u64) -> Self {
        Self(seed)
    }

    // SplitMix64 with rejection for a uniform index, independent of platform
    // and of any changes to a system or library random number generator.
    fn index(&mut self, bound: u64) -> usize {
        loop {
            self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
            let mut x = self.0;
            x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
            x ^= x >> 31;
            if x >= bound.wrapping_neg() % bound {
                return (x % bound) as usize;
            }
        }
    }

    pub(super) fn arrange<T>(&mut self, block: usize, order: &mut [T]) {
        if block % 2 == 1 {
            order.reverse();
        } else {
            for i in (1..order.len()).rev() {
                order.swap(i, self.index(i as u64 + 1));
            }
        }
    }
}

/// Linear-interpolated quantiles, unscaled median absolute deviation, and
/// the conservative two-sided sign interval for the population median.
#[derive(Debug, Serialize)]
pub struct Distribution {
    pub n: usize,
    pub p05: f64,
    pub p50: f64,
    pub p95: f64,
    pub mad: f64,
    pub median_ci95: Option<[f64; 2]>,
}

fn quantile(sorted: &[f64], p: f64) -> f64 {
    let at = p * (sorted.len() - 1) as f64;
    let lo = sorted[at.floor() as usize];
    lo + at.fract() * (sorted[at.ceil() as usize] - lo)
}

// If P(Binomial(n, 1/2) <= k) <= .025, dropping k observations from
// either end still covers the median with >= 95% probability under
// independent sampling. Log probabilities avoid underflow for large n.
// No finite two-sided interval is available with fewer than six pairs.
fn interval(sorted: &[f64]) -> Option<[f64; 2]> {
    let n = sorted.len();
    let mut log_p = -(n as f64) * std::f64::consts::LN_2;
    let mut tail = 0.;
    let mut result = None;
    for k in 0..n / 2 {
        tail += log_p.exp();
        if tail > 0.025 {
            break;
        }
        result = Some([sorted[k], sorted[n - k - 1]]);
        log_p += ((n - k) as f64 / (k + 1) as f64).ln();
    }
    result
}

impl Distribution {
    pub(super) fn of(mut values: Vec<f64>) -> Self {
        values.sort_by(f64::total_cmp);
        let p50 = quantile(&values, 0.5);
        let mut deviations = values.iter().map(|v| (v - p50).abs()).collect::<Vec<_>>();
        deviations.sort_by(f64::total_cmp);
        Self {
            n: values.len(),
            p05: quantile(&values, 0.05),
            p50,
            p95: quantile(&values, 0.95),
            mad: quantile(&deviations, 0.5),
            median_ci95: interval(&values),
        }
    }
}

/// Positive savings mean the candidate's isolated commit took less GPU
/// time. Pair within the same randomized block before taking any quantiles.
#[derive(Debug, Serialize)]
pub struct Pair {
    pub baseline: &'static str,
    pub candidate: &'static str,
    pub saved_ns: Distribution,
    pub saved_percent: Distribution,
    pub same_metallib: bool,
}

impl Pair {
    pub(super) fn new(
        baseline: &'static str,
        candidate: &'static str,
        a: &[f64],
        b: &[f64],
        same_metallib: bool,
    ) -> Self {
        assert_eq!(a.len(), b.len());
        Self {
            baseline,
            candidate,
            saved_ns: Distribution::of(a.iter().zip(b).map(|(a, b)| a - b).collect()),
            saved_percent: Distribution::of(a.iter().zip(b).map(|(a, b)| 100. * (a - b) / a).collect()),
            same_metallib,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_repeats_by_seed_and_balances_each_pair() {
        let orders = |seed| {
            let mut rng = Order::new(seed);
            let mut slots = [0, 1, 2, 3, 4, 5];
            (0..20)
                .map(|i| {
                    rng.arrange(i, &mut slots);
                    slots
                })
                .collect::<Vec<_>>()
        };
        let a = orders(0);
        assert_eq!(a, orders(0));
        assert_ne!(a, orders(1));
        for blocks in a.chunks_exact(2) {
            let mut sorted = blocks[0];
            sorted.sort();
            assert_eq!(sorted, [0, 1, 2, 3, 4, 5]);
            assert!(blocks[0].iter().eq(blocks[1].iter().rev()));
        }
    }

    #[test]
    fn spread_and_exact_median_interval_keep_outliers() {
        let d = Distribution::of(vec![10., 2., 3., 4., 5., 6., 7., 8., 9., 1000.]);
        assert_eq!(d.n, 10);
        assert_eq!(d.p50, 6.5);
        assert_eq!(d.mad, 2.5);
        assert_eq!(d.median_ci95, Some([3., 10.]));
        assert!(d.p95 > 500.);
        assert_eq!(interval(&[0.; 5]), None);
        assert_eq!(interval(&[2.; 6]), Some([2., 2.]));
        let big = (0..2000).map(f64::from).collect::<Vec<_>>();
        assert_eq!(interval(&big), Some([955., 1044.]));
    }

    #[test]
    fn savings_use_the_paired_observations() {
        let pair = Pair::new("a", "b", &[1., 10., 100.], &[9., 8., 98.], false);
        assert_eq!(pair.saved_ns.p50, 2.);
        assert_eq!(pair.saved_percent.p50, 2.);
        assert_eq!(pair.saved_ns.median_ci95, None);
    }
}
