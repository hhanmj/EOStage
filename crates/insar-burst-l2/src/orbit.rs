use insar_s1_safe::types::UtcTimestamp;
use serde::{Deserialize, Serialize};

use crate::error::BurstL2Error;

/// Number of orbit state vectors in the barycentric Lagrange interpolation stencil.
pub const ORBIT_INTERP_ORDER: usize = 8;

/// ECEF orbit state vector at a UTC timestamp (meters and meters/second).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct OrbitStateVector {
    pub time: UtcTimestamp,
    pub pos: [f64; 3],
    pub vel: [f64; 3],
}

/// Interpolated ECEF position, velocity, and acceleration at a query epoch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OrbitSample {
    pub pos: [f64; 3],
    pub vel: [f64; 3],
    pub acc: [f64; 3],
}

/// 8-point time-normalized barycentric Lagrange ECEF orbit interpolator.
#[derive(Debug, Clone)]
pub struct OrbitInterpolator {
    vectors: Vec<OrbitStateVector>,
    source: String,
}

impl OrbitInterpolator {
    /// Builds an orbit interpolator after verifying count, strict time ordering, and finiteness.
    pub fn new(
        mut vectors: Vec<OrbitStateVector>,
        source: impl Into<String>,
    ) -> Result<Self, BurstL2Error> {
        if vectors.len() < ORBIT_INTERP_ORDER {
            return Err(BurstL2Error::OrbitCoverageInsufficient {
                reason: format!(
                    "expected at least {ORBIT_INTERP_ORDER} state vectors, got {}",
                    vectors.len()
                ),
            });
        }
        vectors.sort_by_key(|v| v.time);
        for sv in &vectors {
            if !sv.pos.iter().all(|x| x.is_finite()) || !sv.vel.iter().all(|x| x.is_finite()) {
                return Err(BurstL2Error::OrbitCoverageInsufficient {
                    reason: format!("non-finite orbit state vector at {}", sv.time),
                });
            }
        }
        for pair in vectors.windows(2) {
            if pair[1].time <= pair[0].time {
                return Err(BurstL2Error::OrbitCoverageInsufficient {
                    reason: format!(
                        "orbit state vectors are not strictly increasing at {}",
                        pair[1].time
                    ),
                });
            }
        }
        Ok(Self {
            vectors,
            source: source.into(),
        })
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn vectors(&self) -> &[OrbitStateVector] {
        &self.vectors
    }

    pub fn start_time(&self) -> UtcTimestamp {
        self.vectors[0].time
    }

    pub fn stop_time(&self) -> UtcTimestamp {
        self.vectors[self.vectors.len() - 1].time
    }

    pub fn covers(&self, t: UtcTimestamp) -> bool {
        t >= self.start_time() && t <= self.stop_time()
    }

    /// Evaluates interpolated position, velocity, and acceleration at `t`.
    /// Never extrapolates outside `[start_time, stop_time]`.
    pub fn evaluate(&self, t: UtcTimestamp) -> Result<OrbitSample, BurstL2Error> {
        if !self.covers(t) {
            return Err(BurstL2Error::OrbitCoverageInsufficient {
                reason: format!(
                    "query time {} outside orbit coverage [{}, {}]",
                    t,
                    self.start_time(),
                    self.stop_time()
                ),
            });
        }

        let n = self.vectors.len();
        let idx = self.vectors.partition_point(|sv| sv.time <= t);
        let half = ORBIT_INTERP_ORDER / 2;
        let start = if idx <= half {
            0
        } else if idx + half >= n {
            n - ORBIT_INTERP_ORDER
        } else {
            idx - half
        };
        let win = &self.vectors[start..start + ORBIT_INTERP_ORDER];

        // Compute all time offsets relative to the window start in microseconds before f64.
        let t0 = win[0].time;
        let mut dt = [0.0f64; ORBIT_INTERP_ORDER];
        for (k, sv) in win.iter().enumerate() {
            dt[k] = sv.time.seconds_since(t0);
        }
        let dt_q = t.seconds_since(t0);
        self.eval_window(win, &dt, dt_q)
    }

    /// Evaluates at `anchor + offset_secs` without integer microsecond rounding.
    pub fn evaluate_offset(
        &self,
        anchor: UtcTimestamp,
        offset_secs: f64,
    ) -> Result<OrbitSample, BurstL2Error> {
        if !offset_secs.is_finite() {
            return Err(BurstL2Error::OrbitCoverageInsufficient {
                reason: "non-finite orbit query offset".to_string(),
            });
        }
        let t_min = self.start_time().seconds_since(anchor);
        let t_max = self.stop_time().seconds_since(anchor);
        if offset_secs < t_min || offset_secs > t_max {
            return Err(BurstL2Error::OrbitCoverageInsufficient {
                reason: format!(
                    "query offset {offset_secs:.6}s outside orbit coverage [{t_min:.6}, {t_max:.6}]s"
                ),
            });
        }

        let n = self.vectors.len();
        let idx = self
            .vectors
            .partition_point(|sv| sv.time.seconds_since(anchor) <= offset_secs);
        let half = ORBIT_INTERP_ORDER / 2;
        let start = if idx <= half {
            0
        } else if idx + half >= n {
            n - ORBIT_INTERP_ORDER
        } else {
            idx - half
        };
        let win = &self.vectors[start..start + ORBIT_INTERP_ORDER];

        let t0 = win[0].time;
        let mut dt = [0.0f64; ORBIT_INTERP_ORDER];
        for (k, sv) in win.iter().enumerate() {
            dt[k] = sv.time.seconds_since(t0);
        }
        let dt_q = offset_secs - t0.seconds_since(anchor);
        self.eval_window(win, &dt, dt_q)
    }

    fn eval_window(
        &self,
        win: &[OrbitStateVector],
        dt: &[f64; ORBIT_INTERP_ORDER],
        dt_q: f64,
    ) -> Result<OrbitSample, BurstL2Error> {
        let dt_ref = 0.5 * (dt[3] + dt[4]);
        let scale = 0.5 * (dt[ORBIT_INTERP_ORDER - 1] - dt[0]);
        if !scale.is_finite() || scale <= 0.0 {
            return Err(BurstL2Error::OrbitCoverageInsufficient {
                reason: "degenerate orbit time window".to_string(),
            });
        }

        let mut u_nodes = [0.0f64; ORBIT_INTERP_ORDER];
        for k in 0..ORBIT_INTERP_ORDER {
            u_nodes[k] = (dt[k] - dt_ref) / scale;
        }
        let u = (dt_q - dt_ref) / scale;

        let mut w = [1.0f64; ORBIT_INTERP_ORDER];
        for k in 0..ORBIT_INTERP_ORDER {
            let mut denom = 1.0f64;
            for j in 0..ORBIT_INTERP_ORDER {
                if j != k {
                    denom *= u_nodes[k] - u_nodes[j];
                }
            }
            w[k] = 1.0 / denom;
        }

        // Exact node hit: avoid 0/0 and use exact barycentric derivative formula.
        for k in 0..ORBIT_INTERP_ORDER {
            if (u - u_nodes[k]).abs() < 1e-14 {
                let mut dv_du = [0.0f64; 3];
                for j in 0..ORBIT_INTERP_ORDER {
                    if j != k {
                        let coeff = (w[j] / w[k]) / (u_nodes[k] - u_nodes[j]);
                        for (c, dv) in dv_du.iter_mut().enumerate() {
                            *dv += coeff * (win[j].vel[c] - win[k].vel[c]);
                        }
                    }
                }
                // Barycentric node derivative: L_j'(u_k) = (w_j / w_k) / (u_k - u_j).
                let acc = [dv_du[0] / scale, dv_du[1] / scale, dv_du[2] / scale];
                return Ok(OrbitSample {
                    pos: win[k].pos,
                    vel: win[k].vel,
                    acc,
                });
            }
        }

        let mut c_weights = [0.0f64; ORBIT_INTERP_ORDER];
        let mut sum_c = 0.0f64;
        let mut pos = [0.0f64; 3];
        let mut vel = [0.0f64; 3];
        for k in 0..ORBIT_INTERP_ORDER {
            let ck = w[k] / (u - u_nodes[k]);
            c_weights[k] = ck;
            sum_c += ck;
            for c in 0..3 {
                pos[c] += ck * win[k].pos[c];
                vel[c] += ck * win[k].vel[c];
            }
        }
        let inv_sum = 1.0 / sum_c;
        for c in 0..3 {
            pos[c] *= inv_sum;
            vel[c] *= inv_sum;
        }

        // Barycentric first derivative of velocity:
        // v'(u) = (sum_k (c_k / (u - u_k)) * (v(u) - v_k)) / sum_k c_k
        let mut dv_du = [0.0f64; 3];
        for k in 0..ORBIT_INTERP_ORDER {
            let factor = c_weights[k] / (u - u_nodes[k]);
            for c in 0..3 {
                dv_du[c] += factor * (vel[c] - win[k].vel[c]);
            }
        }
        let acc = [
            dv_du[0] * inv_sum / scale,
            dv_du[1] * inv_sum / scale,
            dv_du[2] * inv_sum / scale,
        ];

        Ok(OrbitSample { pos, vel, acc })
    }
}
