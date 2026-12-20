/// Codex 审定修正版：临界阻尼解析弹簧（单调无过冲，即使快速连续重定向也零越界）
/// 静止起步衰减到 50% 位移的精确无量纲解：(1 + x) * e^(-x) = 0.5 => x ≈ 1.6783469900166605
pub const CRIT_HALF_LIFE_K: f64 = 1.678_346_990_016_660_5;

#[derive(Clone, Debug)]
pub struct Spring {
    pub pos: f64,
    pub vel: f64,
    pub target: f64,
    pub half_life: f64,
    pub pos_eps: f64,
    pub vel_eps: f64,
}

impl Spring {
    pub fn position(initial: f64, half_life: f64) -> Self {
        Self {
            pos: initial,
            vel: 0.0,
            target: initial,
            half_life: half_life.clamp(0.004, 0.085),
            pos_eps: 0.25,
            vel_eps: 5.0,
        }
    }

    pub fn snap(&mut self, value: f64) {
        self.pos = value;
        self.target = value;
        self.vel = 0.0;
    }

    /// 随时可打断并重定向，但限制会导致过冲的速度分量（修复 P2-06）
    pub fn retarget(&mut self, new_target: f64) {
        self.target = new_target;
        let omega = CRIT_HALF_LIFE_K / self.half_life;
        let delta = self.target - self.pos;
        if delta.abs() <= self.pos_eps {
            self.pos = self.target;
            self.vel = 0.0;
            return;
        }
        // 反向速度直接清零，避免先倒退；同向速度限制在临界无过冲上限 |v| <= omega * |delta|
        if self.vel * delta < 0.0 {
            self.vel = 0.0;
        } else {
            let max_v = omega * delta.abs();
            self.vel = self.vel.clamp(-max_v, max_v);
        }
    }

    pub fn is_settled(&self) -> bool {
        (self.pos - self.target).abs() <= self.pos_eps && self.vel.abs() <= self.vel_eps
    }

    /// 推进一步，返回 true 表示仍在运动，false 表示已精确归位静止
    pub fn step(&mut self, dt: f64) -> bool {
        if self.is_settled() {
            self.pos = self.target;
            self.vel = 0.0;
            return false;
        }
        let dt = dt.clamp(0.0, 0.05);
        let prev_sign = (self.target - self.pos).signum();
        let omega = CRIT_HALF_LIFE_K / self.half_life;
        let d = self.pos - self.target;
        let rate = self.vel + omega * d;
        let decay = (-omega * dt).exp();

        let next_pos = self.target + (d + rate * dt) * decay;
        let next_vel = (self.vel - omega * rate * dt) * decay;

        // 兜底单调钳停：绝不跨过目标产生过冲
        if (self.target - next_pos) * prev_sign < 0.0 {
            self.pos = self.target;
            self.vel = 0.0;
            return false;
        }
        self.pos = next_pos;
        self.vel = next_vel;

        if self.is_settled() {
            self.pos = self.target;
            self.vel = 0.0;
            false
        } else {
            true
        }
    }

    /// 给弹簧施加瞬时速度冲量（用于灵动按压/果冻回弹）
    pub fn impulse(&mut self, dv: f64) {
        self.vel += dv;
    }

    /// 欠阻尼灵动弹簧（线性常系数 ODE 闭式解析解）：`damping_ratio` 典型 0.72..0.82，
    /// 产生约 2%–8% 轻盈可控过冲并快速精确归位静止。返回 true 表示仍在运动。
    pub fn step_bouncy(&mut self, dt: f64, damping_ratio: f64) -> bool {
        if self.is_settled() {
            self.pos = self.target;
            self.vel = 0.0;
            return false;
        }
        let dt = dt.clamp(0.0, 0.05);
        if dt <= 0.0 {
            return true;
        }
        let zeta = damping_ratio.clamp(0.05, 0.999);
        if zeta >= 0.995 {
            return self.step(dt);
        }
        let omega_n = CRIT_HALF_LIFE_K / self.half_life;
        let omega_d = omega_n * (1.0 - zeta * zeta).sqrt();
        let decay_rate = zeta * omega_n;
        let h = dt;
        let d = self.pos - self.target;
        let v = self.vel;
        let e = (-decay_rate * h).exp();
        let cos = (omega_d * h).cos();
        let sin = (omega_d * h).sin();
        let d_next = e * (d * cos + ((v + decay_rate * d) / omega_d) * sin);
        let v_next =
            e * (v * cos - ((decay_rate * v + omega_n * omega_n * d) / omega_d) * sin);
        self.pos = self.target + d_next;
        self.vel = v_next;

        if self.is_settled() {
            self.pos = self.target;
            self.vel = 0.0;
            false
        } else {
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retarget_never_overshoots() {
        let mut s = Spring::position(0.0, 0.028);
        s.retarget(400.0);
        for _ in 0..3 {
            s.step(0.008);
        }
        // 正在高速向右运动时，突然改目标为稍前方 10px 处
        let near_target = s.pos + 10.0;
        s.retarget(near_target);
        for _ in 0..120 {
            s.step(0.004);
            assert!(
                s.pos <= near_target + 1e-6,
                "spring overshot: pos={} target={}",
                s.pos,
                near_target
            );
        }
        assert!((s.pos - near_target).abs() < 1e-3);
    }

    #[test]
    fn step_bouncy_has_light_overshoot_and_settles() {
        let mut s = Spring::position(0.0, 0.032);
        s.retarget(100.0);
        let mut max_pos = f64::NEG_INFINITY;
        let mut frames = 0usize;
        for _ in 0..960 {
            let moving = s.step_bouncy(1.0 / 240.0, 0.72);
            max_pos = max_pos.max(s.pos);
            frames += 1;
            if !moving {
                break;
            }
        }
        let overshoot = (max_pos - 100.0) / 100.0;
        assert!(
            overshoot >= 0.01 && overshoot <= 0.10,
            "bouncy overshoot out of 1%..10% range: {:.4}",
            overshoot
        );
        assert!(s.is_settled(), "bouncy spring did not settle");
        assert_eq!(s.pos, s.target);
        assert_eq!(s.vel, 0.0);
        assert!(frames < 960, "bouncy spring took too long to settle");
    }

    #[test]
    fn impulse_excites_bouncy_spring_and_returns_to_rest() {
        let mut s = Spring::position(50.0, 0.032);
        s.impulse(800.0);
        let mut max_pos = f64::NEG_INFINITY;
        for _ in 0..2400 {
            max_pos = max_pos.max(s.pos);
            if !s.step_bouncy(1.0 / 240.0, 0.78) {
                break;
            }
        }
        assert!(s.is_settled(), "impulsed spring did not settle");
        assert_eq!(s.pos, 50.0);
        assert_eq!(s.vel, 0.0);
        assert!(
            max_pos - 50.0 >= 1.0,
            "impulse should visibly displace spring: {}",
            max_pos - 50.0
        );
    }
}
