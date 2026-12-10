//! Average-linkage agglomerative clustering of speaker embeddings on cosine distance (FR-5.4).
//!
//! Uses the nearest-neighbour-chain algorithm: O(n²) time and memory, and exact for average
//! linkage (a reducible linkage), so cutting the sorted merges reproduces scipy's
//! `fcluster(linkage(X, "average", "cosine"), t, "distance" | "maxclust")`.

/// How to cut the dendrogram.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cut {
    /// Merge while the average cosine distance is at most this.
    Distance(f32),
    /// Exactly this many clusters (or fewer if there are fewer items): the speaker-count hint.
    Count(usize),
}

/// Default distance cut, measured on the prototype (see docs/ARCHITECTURE_NOTES.md §7).
pub const DEFAULT_DISTANCE: f32 = 0.6;

/// One merge of the dendrogram: clusters `a` and `b` (indices of their first item) at `distance`.
#[derive(Debug, Clone, Copy)]
struct Merge {
    a: usize,
    b: usize,
    distance: f32,
}

/// Cluster labels `0..k` for L2-normalised `embeddings`, numbered by first appearance.
pub fn cluster(embeddings: &[Vec<f32>], cut: Cut) -> Vec<usize> {
    let n = embeddings.len();
    if n == 0 {
        return Vec::new();
    }
    let mut merges = linkage(embeddings);
    merges.sort_by(|x, y| x.distance.total_cmp(&y.distance));
    let take = match cut {
        Cut::Distance(t) => merges.iter().take_while(|m| m.distance <= t).count(),
        Cut::Count(k) => n.saturating_sub(k.max(1)),
    };
    let mut uf = UnionFind::new(n);
    for m in &merges[..take] {
        uf.union(m.a, m.b);
    }
    relabel(&(0..n).map(|i| uf.find(i)).collect::<Vec<_>>())
}

/// Numbers labels by first appearance.
pub fn relabel(raw: &[usize]) -> Vec<usize> {
    let mut map = std::collections::HashMap::new();
    raw.iter()
        .map(|r| {
            let next = map.len();
            *map.entry(*r).or_insert(next)
        })
        .collect()
}

pub fn cosine_distance(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let na: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let nb: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if na == 0.0 || nb == 0.0 {
        return 1.0;
    }
    1.0 - dot / (na * nb)
}

/// L2-normalised mean of the given vectors.
pub fn centroid<'a>(vectors: impl IntoIterator<Item = &'a Vec<f32>>) -> Vec<f32> {
    let mut sum: Vec<f32> = Vec::new();
    for v in vectors {
        if sum.is_empty() {
            sum = vec![0.0; v.len()];
        }
        sum.iter_mut().zip(v).for_each(|(s, x)| *s += x);
    }
    let norm = sum.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        sum.iter_mut().for_each(|x| *x /= norm);
    }
    sum
}

/// Nearest-neighbour-chain average linkage. Returns n-1 merges (unsorted).
fn linkage(embeddings: &[Vec<f32>]) -> Vec<Merge> {
    let n = embeddings.len();
    // Condensed upper-triangular distance matrix, f32 (n=3000 → 18 MB).
    let idx = |i: usize, j: usize| -> usize {
        let (i, j) = if i < j { (i, j) } else { (j, i) };
        i * n - i * (i + 1) / 2 + (j - i - 1)
    };
    let mut dist = vec![0f32; n * (n.saturating_sub(1)) / 2];
    for i in 0..n {
        for j in i + 1..n {
            dist[idx(i, j)] = cosine_distance(&embeddings[i], &embeddings[j]);
        }
    }
    let mut size = vec![1usize; n];
    let mut active = vec![true; n];
    let mut merges = Vec::with_capacity(n.saturating_sub(1));
    let mut chain: Vec<usize> = Vec::with_capacity(n);
    let mut remaining = n;

    while remaining > 1 {
        if chain.is_empty() {
            chain.push(active.iter().position(|a| *a).unwrap());
        }
        loop {
            let x = *chain.last().unwrap();
            let prev = chain.len().checked_sub(2).map(|k| chain[k]);
            // Nearest active neighbour of x; ties prefer the previous chain element (needed for termination).
            let mut best = prev;
            let mut best_d = prev.map_or(f32::INFINITY, |p| dist[idx(x, p)]);
            for y in 0..n {
                if y != x && active[y] {
                    let d = dist[idx(x, y)];
                    if d < best_d {
                        best_d = d;
                        best = Some(y);
                    }
                }
            }
            let y = best.unwrap();
            if Some(y) == prev {
                chain.pop();
                chain.pop();
                // Merge y into x (keep x's slot), Lance–Williams update for average linkage.
                let (sx, sy) = (size[x] as f32, size[y] as f32);
                for k in 0..n {
                    if k != x && k != y && active[k] {
                        dist[idx(x, k)] = (sx * dist[idx(x, k)] + sy * dist[idx(y, k)]) / (sx + sy);
                    }
                }
                size[x] += size[y];
                active[y] = false;
                remaining -= 1;
                merges.push(Merge { a: x, b: y, distance: best_d });
                break;
            }
            chain.push(y);
        }
    }
    merges
}

struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self { parent: (0..n).collect() }
    }
    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }
    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            self.parent[rb] = ra;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(v: &[f32]) -> Vec<f32> {
        let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        v.iter().map(|x| x / n).collect()
    }

    /// Deterministic pseudo-random embeddings around `k` centres.
    fn blobs(k: usize, per: usize, dim: usize, spread: f32) -> (Vec<Vec<f32>>, Vec<usize>) {
        let mut state = 7u64;
        let mut rnd = move || {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((state >> 33) as f32 / (1u64 << 31) as f32) - 0.5
        };
        let centres: Vec<Vec<f32>> = (0..k).map(|_| unit(&(0..dim).map(|_| rnd()).collect::<Vec<_>>())).collect();
        let mut x = Vec::new();
        let mut truth = Vec::new();
        for i in 0..per * k {
            let c = i % k;
            x.push(unit(&centres[c].iter().map(|v| v + spread * rnd()).collect::<Vec<_>>()));
            truth.push(c);
        }
        (x, truth)
    }

    #[test]
    fn separates_well_separated_speakers() {
        let (x, truth) = blobs(4, 25, 64, 0.05);
        let labels = cluster(&x, Cut::Distance(DEFAULT_DISTANCE));
        assert_eq!(labels, relabel(&truth));
    }

    #[test]
    fn count_hint_gives_exactly_that_many_clusters() {
        let (x, _) = blobs(4, 10, 32, 0.05);
        for k in 1..=6 {
            let labels = cluster(&x, Cut::Count(k));
            assert_eq!(labels.iter().max().unwrap() + 1, k);
        }
        assert_eq!(cluster(&x[..3], Cut::Count(10)), vec![0, 1, 2]);
    }

    #[test]
    fn edge_cases() {
        assert!(cluster(&[], Cut::Distance(0.5)).is_empty());
        assert_eq!(cluster(&[vec![1.0, 0.0]], Cut::Distance(0.5)), vec![0]);
        assert_eq!(cluster(&[vec![1.0, 0.0], vec![0.0, 1.0]], Cut::Distance(0.5)), vec![0, 1]);
        assert_eq!(cluster(&[vec![1.0, 0.0], vec![0.0, 1.0]], Cut::Distance(1.0)), vec![0, 0]);
    }

    /// Against scipy: `fcluster(linkage(X, "average", "cosine"), t, "distance" | "maxclust")`.
    #[test]
    fn matches_scipy_average_linkage() {
        let x: Vec<Vec<f32>> = [
            [1.0, 0.0, 0.0], [0.9, 0.1, 0.0], [0.0, 1.0, 0.0], [0.1, 0.9, 0.1],
            [0.0, 0.0, 1.0], [0.5, 0.5, 0.0], [0.0, 0.2, 0.9], [0.7, 0.0, 0.7],
        ]
        .iter()
        .map(|v| unit(v))
        .collect();
        // scipy 1.x output (1-based labels, relabelled here by first appearance).
        assert_eq!(cluster(&x, Cut::Distance(0.1)), relabel(&[4, 4, 3, 3, 1, 5, 1, 2]));
        assert_eq!(cluster(&x, Cut::Distance(0.3)), relabel(&[4, 4, 3, 3, 1, 4, 1, 2]));
        assert_eq!(cluster(&x, Cut::Distance(0.6)), relabel(&[3, 3, 2, 2, 1, 3, 1, 1]));
        assert_eq!(cluster(&x, Cut::Count(2)), relabel(&[2, 2, 2, 2, 1, 2, 1, 1]));
        assert_eq!(cluster(&x, Cut::Count(3)), relabel(&[3, 3, 2, 2, 1, 3, 1, 1]));
    }

    #[test]
    fn centroid_is_unit_mean() {
        let c = centroid(&[vec![1.0, 0.0], vec![0.0, 1.0]]);
        assert!((c[0] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6 && (c[1] - c[0]).abs() < 1e-6);
    }
}
