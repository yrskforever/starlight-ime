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
            half_life: half_life.clamp(0.004, 0.032),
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
}
