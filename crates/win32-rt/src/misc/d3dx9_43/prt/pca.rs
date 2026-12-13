//! Deterministic clustered PCA. Use farthest-point initialization, Lloyd
//! refinement and a cyclic Jacobi diagonalization of each covariance.
//! Center and project in f64 to preserve small signals over large DC terms.

use super::compressed::{Compressed, Layout};
use super::{PrtResult, Shape, D3DERR_INVALIDCALL, E_OUTOFMEMORY};

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}
fn distance(sample: &[f32], center: &[f64]) -> f64 {
    sample
        .iter()
        .zip(center)
        .map(|(&x, &y)| (x as f64 - y).powi(2))
        .sum()
}

fn groups(
    samples: &[f32],
    n: usize,
    classes: usize,
    rounds: usize,
    step: &mut impl FnMut(usize) -> PrtResult,
) -> PrtResult<Vec<u32>> {
    let count = samples.len() / n;
    if classes == 1 {
        return Ok(vec![0; count]);
    }
    let mut ids = vec![u32::MAX; count];
    let mut centers = vec![0f64; classes * n];
    let mut distances = vec![f64::INFINITY; count];
    // The first point is deterministic. Ties keep the lowest input index.
    let mut chosen = 0;
    for center in centers.chunks_exact_mut(n) {
        for (x, &s) in center.iter_mut().zip(&samples[chosen * n..]) {
            *x = s as f64;
        }
        let mut largest = -1.;
        for (i, s) in samples.chunks_exact(n).enumerate() {
            distances[i] = distances[i].min(distance(s, center));
            if distances[i] > largest {
                largest = distances[i];
                chosen = i;
            }
        }
    }
    for pass in 0..rounds {
        let mut stable = true;
        let mut sizes = vec![0usize; classes];
        for (i, sample) in samples.chunks_exact(n).enumerate() {
            let mut best = 0;
            let mut error = f64::INFINITY;
            for (c, center) in centers.chunks_exact(n).enumerate() {
                let d = distance(sample, center);
                if d < error || (d == error && ids[i] == c as u32) {
                    best = c;
                    error = d;
                }
            }
            stable &= ids[i] == best as u32;
            sizes[best] += 1;
            ids[i] = best as u32;
            distances[i] = error;
        }
        // Reassign an observation from a populated cluster instead of
        // dividing by zero for coincident or rank-deficient input data.
        for c in 0..classes {
            if sizes[c] > 0 {
                continue;
            }
            let i = (0..count)
                .filter(|&i| sizes[ids[i] as usize] > 1)
                .max_by(|&a, &b| distances[a].total_cmp(&distances[b]))
                .ok_or(D3DERR_INVALIDCALL)?;
            sizes[ids[i] as usize] -= 1;
            sizes[c] = 1;
            ids[i] = c as u32;
            stable = false;
        }
        centers.fill(0.);
        for (&id, sample) in ids.iter().zip(samples.chunks_exact(n)) {
            for (x, &s) in centers[id as usize * n..].iter_mut().zip(sample) {
                *x += s as f64;
            }
        }
        for (center, count) in centers.chunks_exact_mut(n).zip(sizes) {
            for x in center {
                *x /= count as f64;
            }
        }
        step(5 + (pass + 1) * 35 / rounds)?;
        if stable {
            break;
        }
    }
    Ok(ids)
}

// Rows of the result are the eigenvectors, in order of descending variance.
fn axes(mut cov: Vec<f64>, n: usize, sweeps: usize) -> Vec<f64> {
    let mut vectors = vec![0.; n * n];
    for j in 0..n {
        vectors[j * n + j] = 1.;
    }
    let tolerance = (0..n).map(|j| cov[j * n + j]).sum::<f64>() * 1e-13;
    for _ in 0..sweeps {
        let mut moved = false;
        for a in 0..n {
            for b in a + 1..n {
                let cross = cov[a * n + b];
                if cross.abs() <= tolerance {
                    continue;
                }
                moved = true;
                let diff = (cov[b * n + b] - cov[a * n + a]) / (2. * cross);
                let t = diff.signum() / (diff.abs() + diff.hypot(1.));
                let c = 1. / t.hypot(1.);
                let s = t * c;
                cov[a * n + a] -= t * cross;
                cov[b * n + b] += t * cross;
                cov[a * n + b] = 0.;
                cov[b * n + a] = 0.;
                for j in 0..n {
                    if j != a && j != b {
                        let (x, y) = (cov[a * n + j], cov[b * n + j]);
                        cov[a * n + j] = c * x - s * y;
                        cov[b * n + j] = s * x + c * y;
                        cov[j * n + a] = cov[a * n + j];
                        cov[j * n + b] = cov[b * n + j];
                    }
                    let (x, y) = (vectors[a * n + j], vectors[b * n + j]);
                    vectors[a * n + j] = c * x - s * y;
                    vectors[b * n + j] = s * x + c * y;
                }
            }
        }
        if !moved {
            break;
        }
    }
    let mut order: Vec<_> = (0..n).collect();
    order.sort_by(|&a, &b| cov[b * n + b].total_cmp(&cov[a * n + a]));
    let mut sorted = Vec::with_capacity(n * n);
    for index in order {
        sorted.extend_from_slice(&vectors[index * n..(index + 1) * n]);
    }
    sorted
}

pub(super) fn compress(
    shape: Shape,
    samples: &[f32],
    quality: u32,
    classes: u32,
    pca: u32,
    mut step: impl FnMut(usize) -> PrtResult,
) -> PrtResult<Compressed> {
    let layout = Layout::new(shape, classes, pca)?;
    let (rounds, sweeps) = match quality {
        1 => (6, 5),
        2 => (24, 20),
        _ => return Err(D3DERR_INVALIDCALL),
    };
    let (n, c, k, count) = (
        shape.stride(),
        classes as usize,
        pca as usize,
        shape.samples as usize,
    );
    if samples.len() != count * n || samples.iter().any(|v| !v.is_finite()) {
        return Err(D3DERR_INVALIDCALL);
    }
    // Bound work before entering the iterative solver, separately from
    // the byte budget used by the lossless on-disk codec.
    let work = count as u128 * n as u128 * ((rounds + 1) * c + n) as u128
        + sweeps as u128 * c as u128 * (n as u128).pow(3);
    if n > 256 || work > 500_000_000 {
        return Err(E_OUTOFMEMORY);
    }
    step(0)?;
    let ids = groups(samples, n, c, rounds, &mut step)?;
    step(40)?;
    let mut members = vec![Vec::new(); c];
    for (i, &id) in ids.iter().enumerate() {
        members[id as usize].push(i);
    }
    let mut basis = Vec::with_capacity(layout.basis_len());
    let mut weights = vec![0f32; layout.weights_len()];
    let mut centered = vec![0.; n];
    let mut last = 40;
    for (cluster, indices) in members.iter().enumerate() {
        let mut mean = vec![0.; n];
        for &i in indices {
            for (x, &s) in mean.iter_mut().zip(&samples[i * n..]) {
                *x += s as f64;
            }
        }
        for x in &mut mean {
            *x /= indices.len() as f64;
        }
        basis.extend(mean.iter().map(|&x| x as f32));
        let mut cov = vec![0.; n * n];
        for &i in indices {
            for j in 0..n {
                centered[j] = samples[i * n + j] as f64 - mean[j];
            }
            for r in 0..n {
                for col in 0..=r {
                    cov[r * n + col] += centered[r] * centered[col];
                }
            }
        }
        for r in 0..n {
            for col in 0..r {
                cov[col * n + r] = cov[r * n + col];
            }
        }
        let directions = axes(cov, n, sweeps);
        basis.extend(directions[..n * k].iter().map(|&x| x as f32));
        for &i in indices {
            for j in 0..n {
                centered[j] = samples[i * n + j] as f64 - mean[j];
            }
            for (j, axis) in directions.chunks_exact(n).take(k).enumerate() {
                let weight = dot(&centered, axis) as f32;
                if !weight.is_finite() {
                    return Err(D3DERR_INVALIDCALL);
                }
                weights[i * k + j] = weight;
            }
        }
        let progress = 40 + (cluster + 1) * 60 / c;
        if progress > last {
            step(progress)?;
            last = progress;
        }
    }
    Ok(Compressed {
        layout,
        basis,
        weights,
        ids,
    })
}
