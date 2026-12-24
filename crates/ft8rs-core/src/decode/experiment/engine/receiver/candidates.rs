//! Local B1.2 candidate grouping. Private peaks from the current audio only.
use super::Candidate;
// The protected main pass has already selected its 96 hypotheses.
#[derive(Default)]
pub(super) struct Peaks {
    pub(super) original: Vec<Candidate>,
    pub(super) other: Vec<Candidate>,
}

fn nearby(a: &Candidate, b: &Candidate) -> bool {
    (a.f - b.f).abs() < 4.0 && (a.dt - b.dt).abs() < 0.08
}
impl Peaks {
    pub(super) fn collect(&mut self, band: usize, f: f64, best: (f64, f64), scores: &[f64; 126]) {
        // Only local maxima compete, including the two clipped window edges.
        let mut local = Vec::new();
        for (i, &score) in scores.iter().enumerate() {
            if score <= 1.5
                || i > 0 && score <= scores[i - 1]
                || i + 1 < scores.len() && score < scores[i + 1]
            {
                continue;
            }
            let dt = (i as isize - 50) as f64 * 0.04 - 0.5;
            if (dt - best.1).abs() < 0.119 {
                continue;
            }
            local.push(Candidate { f, dt, score, band });
        }
        local.sort_by(|a, b| b.score.total_cmp(&a.score));
        let first = self.other.len();
        for c in local {
            if self.other[first..]
                .iter()
                .all(|x| (c.dt - x.dt).abs() >= 0.119)
            {
                self.other.push(c);
                if self.other.len() == first + 3 {
                    break;
                }
            }
        }
    }

    pub(super) fn queues(&self, main: &[Candidate], limits: [usize; 2]) -> [Vec<Candidate>; 2] {
        let mut late = Vec::new();
        for c in &self.original {
            if main.iter().chain(&late).any(|x| nearby(c, x)) {
                continue;
            }
            if late.len() == limits[0] {
                break;
            }
            late.push(c.clone());
        }
        // Use the observed spread of timing on this slot only. A bounded bonus
        // favours common lags without excluding asynchronous or clipped signals.
        let mut density = [0.0f64; 126];
        for (i, d) in density.iter_mut().enumerate() {
            let dt = (i as isize - 50) as f64 * 0.04 - 0.5;
            *d = main
                .iter()
                .map(|x| (1.0 - (x.dt - dt).abs() / 0.16).max(0.0))
                .sum();
        }
        let max = density.iter().copied().fold(1f64, f64::max);
        let merit = |c: &Candidate| {
            let k = ((c.dt + 2.5) / 0.04).round() as usize;
            c.score * (1.0 + 0.4 * density[k] / max)
        };
        let mut pool = self.other.iter().collect::<Vec<_>>();
        pool.sort_by(|a, b| merit(b).total_cmp(&merit(a)));
        let mut secondary = Vec::new();
        for c in pool {
            if secondary.len() == limits[1] {
                break;
            }
            if !main
                .iter()
                .chain(&late)
                .chain(&secondary)
                .any(|x| nearby(c, x))
            {
                secondary.push(c.clone());
            }
        }
        [late, secondary]
    }
}
