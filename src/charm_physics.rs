//! V7 动态物理引擎（挂饰阻尼双级摆 + 流沙/樱贝砂/萤火物理，停稳后自动休眠 0 FPS！）

/// 阻尼单摆 + 二级滞后关节（方案 C 猫爪亚克力吊卡 / 方案 A 金铃与红丝穗）
#[derive(Clone, Debug)]
pub struct PendulumCharm {
    /// 主摆角（弧度），限幅 ±26°
    pub angle: f64,
    /// 主摆角速度
    pub omega: f64,
    /// 二级关节角（红丝穗/铃舌滞后摆动），限幅 ±34°
    pub sub_angle: f64,
    pub sub_omega: f64,
    settled_time: f64,
}

impl PendulumCharm {
    pub fn new() -> Self {
        Self {
            angle: 0.0,
            omega: 0.0,
            sub_angle: 0.0,
            sub_omega: 0.0,
            settled_time: 1.0,
        }
    }

    /// 敲键/选词/翻页驱动：主摆与二级关节获得清脆的联动甩动冲量
    pub fn kick(&mut self, impulse: f64) {
        self.omega = (self.omega + impulse * 1.2).clamp(-8.5, 8.5);
        self.sub_omega = (self.sub_omega - impulse * 0.8).clamp(-10.0, 10.0);
        self.settled_time = 0.0;
    }

    pub fn is_active(&self) -> bool {
        self.settled_time < 0.15
    }

    /// 固定 1/240s 子步半隐式欧拉推进，返回 true 表示仍在摆动
    pub fn step(&mut self, dt: f64) -> bool {
        if !self.is_active() {
            return false;
        }
        let max_rad = 26.0_f64.to_radians();
        let sub_max_rad = 34.0_f64.to_radians();
        let dt_clamped = dt.clamp(0.0, 0.05);
        let sub_dt = 1.0 / 240.0;
        let steps = ((dt_clamped / sub_dt).ceil() as usize).clamp(1, 14);
        let h = dt_clamped / steps as f64;

        let k_main = 44.0_f64;
        let c_main = 5.2_f64; // ζ ≈ 0.39：灵动清脆且在 2.5s 内优雅停稳
        let k_sub = 64.0_f64;
        let c_sub = 6.8_f64;

        for _ in 0..steps {
            let acc = -k_main * self.angle.sin() - c_main * self.omega;
            self.omega += acc * h;
            self.angle += self.omega * h;
            if self.angle > max_rad {
                self.angle = max_rad;
                self.omega *= -0.35;
            } else if self.angle < -max_rad {
                self.angle = -max_rad;
                self.omega *= -0.35;
            }

            let rel = self.sub_angle - self.angle * 0.65;
            let sub_acc = -k_sub * rel - c_sub * self.sub_omega - acc * 0.35;
            self.sub_omega += sub_acc * h;
            self.sub_angle += self.sub_omega * h;
            if self.sub_angle > sub_max_rad {
                self.sub_angle = sub_max_rad;
                self.sub_omega *= -0.3;
            } else if self.sub_angle < -sub_max_rad {
                self.sub_angle = -sub_max_rad;
                self.sub_omega *= -0.3;
            }
        }

        let quiet = self.angle.abs() < 0.005
            && self.omega.abs() < 0.04
            && self.sub_angle.abs() < 0.007
            && self.sub_omega.abs() < 0.06;
        if quiet {
            self.settled_time += dt_clamped;
            if self.settled_time >= 0.15 {
                self.angle = 0.0;
                self.omega = 0.0;
                self.sub_angle = 0.0;
                self.sub_omega = 0.0;
                return false;
            }
        } else {
            self.settled_time = 0.0;
        }
        true
    }
}

/// `02 Prism Prompt` 同款三层薄膜流光状态机
#[derive(Clone, Debug)]
pub struct HaloRimState {
    pub angle: f32,          // 当前旋转角（弧度，[0, TAU)）
    pub speed: f32,          // 基础慢转速：TAU / 5.6 ≈ 1.122 rad/s
    pub boost_vel: f32,      // 打字/选词瞬时顺转加速（指数衰减）
    pub intensity: f32,      // 光效激活强度 [0.35..=1.0]
    pub ripple: Option<f32>, // 选词/切中英薄膜脉冲涟漪进度 0.0..=1.0
}

impl Default for HaloRimState {
    fn default() -> Self {
        Self::new()
    }
}

impl HaloRimState {
    const BASE_INTENSITY: f32 = 0.35;
    const RIPPLE_DURATION: f32 = 0.55;

    pub fn new() -> Self {
        Self {
            angle: 0.0,
            speed: std::f32::consts::TAU / 5.6,
            boost_vel: 0.0,
            intensity: Self::BASE_INTENSITY,
            ripple: None,
        }
    }

    /// 打字/选词时提升顺转加速与光效强度
    pub fn kick_typing(&mut self, strength: f32) {
        let s = strength.clamp(0.0, 2.0);
        self.boost_vel = (self.boost_vel + s * 2.4).min(5.5);
        self.intensity = (self.intensity + s * 0.45).clamp(Self::BASE_INTENSITY, 1.0);
    }

    /// 触发选词/切中英薄膜脉冲涟漪（约 0.55s 完成并归 None）
    pub fn trigger_ripple(&mut self) {
        self.ripple = Some(0.0);
        self.boost_vel = (self.boost_vel + 1.8).min(5.5);
        self.intensity = 1.0;
    }

    /// 推进流光动画；`visible == false` 且无活跃涟漪时返回 `false`，确保隐藏窗口 0% 空闲 CPU
    pub fn step(&mut self, dt: f64, visible: bool) -> bool {
        let dt_f = dt.clamp(0.0, 0.05) as f32;

        if let Some(progress) = self.ripple {
            let next = progress + dt_f / Self::RIPPLE_DURATION;
            if next >= 1.0 {
                self.ripple = None;
            } else {
                self.ripple = Some(next);
            }
        }

        if !visible && self.ripple.is_none() {
            self.boost_vel = 0.0;
            self.intensity = Self::BASE_INTENSITY;
            return false;
        }

        let boost_decay = (-3.2 * dt_f).exp();
        self.boost_vel *= boost_decay;
        if self.boost_vel < 0.005 {
            self.boost_vel = 0.0;
        }
        let intensity_decay = (-2.6 * dt_f).exp();
        self.intensity = Self::BASE_INTENSITY
            + (self.intensity - Self::BASE_INTENSITY) * intensity_decay;
        if self.intensity - Self::BASE_INTENSITY < 0.004 {
            self.intensity = Self::BASE_INTENSITY;
        }

        self.angle = (self.angle + (self.speed + self.boost_vel) * dt_f)
            .rem_euclid(std::f32::consts::TAU);
        visible || self.ripple.is_some()
    }
}

/// 底部高级光学动效样式（可并排对比）
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BottomAccentStyle {
    SpectrumRail,
    Off,
}

/// 零堆分配光学底部动效物理状态机（弹簧光核追踪 + 拨弦琴弦波 + 行波脉冲，停稳 ≤ 2.0s 自动休眠 0% 空闲 CPU）
#[derive(Clone, Debug)]
pub struct OpticalAccentState {
    pub focus_nx: f32,     // 光核当前归一化横向位置 [0.06..=0.94]
    pub focus_target: f32, // 目标位置（对应当前选中候选词中心）
    pub focus_vel: f32,    // 欠阻尼弹簧速度（用于拉出彗尾和微回弹）
    pub wave_amp: f32,     // 拨弦琴弦波瞬时振幅 [0.0..=1.0]
    pub wave_phase: f32,   // 行波相位（弧度）
    pub wave_dir: f32,     // 波传播方向 (+1.0 打字向右, -1.0 删字向左)
    pub pulse_x: f32,      // 光学脉冲波包中心 [0.0..=1.0]
    pub pulse_amp: f32,    // 脉冲波包强度 [0.0..=1.0]
    pub energy: f32,       // 打字整体能量充盈度 [0.0..=1.0]
    settled_time: f64,
}

impl Default for OpticalAccentState {
    fn default() -> Self {
        Self::new()
    }
}

impl OpticalAccentState {
    const MIN_NX: f32 = 0.06;
    const MAX_NX: f32 = 0.94;
    const SETTLE_HOLD: f64 = 0.15;

    pub fn new() -> Self {
        Self {
            focus_nx: 0.16,
            focus_target: 0.16,
            focus_vel: 0.0,
            wave_amp: 0.0,
            wave_phase: 0.0,
            wave_dir: 1.0,
            pulse_x: 0.16,
            pulse_amp: 0.0,
            energy: 0.0,
            settled_time: 1.0,
        }
    }

    /// 选词切换时平滑追踪选中词中心
    pub fn set_focus_target(&mut self, nx: f32, snap: bool) {
        let target = nx.clamp(Self::MIN_NX, Self::MAX_NX);
        if snap {
            self.focus_nx = target;
            self.focus_target = target;
            self.focus_vel = 0.0;
            return;
        }
        if (self.focus_target - target).abs() > 1e-4 || (self.focus_nx - target).abs() > 1e-4 {
            self.focus_target = target;
            self.settled_time = 0.0;
        }
    }

    /// 打字/删字/翻页时激发琴弦波与行波脉冲并提升整体能量
    pub fn pluck(&mut self, dir_x: f32, strength: f32) {
        let s = strength.clamp(0.0, 1.5);
        let dir = if dir_x >= 0.0 { 1.0 } else { -1.0 };
        self.wave_dir = dir;
        self.wave_amp = (self.wave_amp + s * 0.72).min(1.0);
        self.pulse_x = self.focus_nx.clamp(0.0, 1.0);
        self.pulse_amp = (self.pulse_amp + s * 0.85).min(1.0);
        self.energy = (self.energy + s * 0.65).min(1.0);
        self.settled_time = 0.0;
    }

    /// 切中英时中心向外柔和闪耀一束琴弦波
    pub fn pulse_mode_switch(&mut self) {
        self.wave_dir = 1.0;
        self.wave_amp = 1.0;
        self.pulse_x = 0.5;
        self.pulse_amp = 1.0;
        self.energy = 1.0;
        self.settled_time = 0.0;
    }

    pub fn is_active(&self) -> bool {
        self.settled_time < Self::SETTLE_HOLD
    }

    /// 固定 1/240s 子步推进弹簧与行波衰减；无新输入后 ≤ 2.0s 精确归位并休眠
    pub fn step(&mut self, dt: f64) -> bool {
        if !self.is_active() {
            return false;
        }
        let dt_clamped = dt.clamp(0.0, 0.05);
        let dt_f = dt_clamped as f32;

        // 欠阻尼弹簧：k=190, c=15 → ζ≈0.544（轻盈微回弹，包络衰减率 c/2=7.5/s）
        let sub_dt = 1.0 / 240.0_f32;
        let steps = ((dt_f / sub_dt).ceil() as usize).clamp(1, 14);
        let h = dt_f / steps as f32;
        let k = 190.0_f32;
        let c = 15.0_f32;

        for _ in 0..steps {
            let disp = self.focus_nx - self.focus_target;
            let acc = -k * disp - c * self.focus_vel;
            self.focus_vel += acc * h;
            self.focus_nx += self.focus_vel * h;
            if self.focus_nx < Self::MIN_NX {
                self.focus_nx = Self::MIN_NX;
                self.focus_vel = self.focus_vel.abs() * 0.25;
            } else if self.focus_nx > Self::MAX_NX {
                self.focus_nx = Self::MAX_NX;
                self.focus_vel = -self.focus_vel.abs() * 0.25;
            }
        }

        // 指数衰减：确保满幅激发后 ≤ 1.35s 落入静止阈值，加 0.15s hold 稳稳 ≤ 2.0s 休眠
        self.wave_amp *= (-4.0 * dt_f).exp();
        self.pulse_amp *= (-4.2 * dt_f).exp();
        self.energy *= (-3.8 * dt_f).exp();

        if self.wave_amp < 0.004 {
            self.wave_amp = 0.0;
        }
        if self.pulse_amp < 0.004 {
            self.pulse_amp = 0.0;
        }
        if self.energy < 0.004 {
            self.energy = 0.0;
        }

        self.wave_phase = (self.wave_phase + self.wave_dir * (10.5 + 8.0 * self.energy) * dt_f)
            .rem_euclid(std::f32::consts::TAU);
        self.pulse_x = (self.pulse_x + self.wave_dir * 1.15 * dt_f).clamp(0.0, 1.0);

        let quiet = (self.focus_nx - self.focus_target).abs() < 0.0025
            && self.focus_vel.abs() < 0.015
            && self.wave_amp < 0.008
            && self.pulse_amp < 0.008
            && self.energy < 0.008;

        if quiet {
            self.settled_time += dt_clamped;
            if self.settled_time >= Self::SETTLE_HOLD {
                self.focus_nx = self.focus_target;
                self.focus_vel = 0.0;
                self.wave_amp = 0.0;
                self.pulse_amp = 0.0;
                self.energy = 0.0;
                return false;
            }
        } else {
            self.settled_time = 0.0;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f64 = 1.0 / 60.0;

    #[test]
    fn test_halo_rim_rotation_boost_and_hidden_idle() {
        let mut h = HaloRimState::new();
        assert!((h.speed - std::f32::consts::TAU / 5.6).abs() < 1e-5);
        assert!((h.intensity - 0.35).abs() < 1e-5);

        // 可见状态下持续慢转
        for _ in 0..60 {
            assert!(h.step(DT, true));
        }
        assert!(
            (h.angle - h.speed).abs() < 0.02,
            "expected ~1s base rotation, got {}",
            h.angle
        );

        // 打字加速并提升光效强度，随后平滑衰减
        let before = h.angle;
        h.kick_typing(1.0);
        assert!(h.boost_vel > 1.5);
        assert!(h.intensity > 0.7);
        assert!(h.step(DT, true));
        let delta = (h.angle - before).rem_euclid(std::f32::consts::TAU);
        assert!(delta > h.speed * (DT as f32) * 2.0);
        for _ in 0..180 {
            assert!(h.step(DT, true));
        }
        assert!(h.boost_vel == 0.0);
        assert!((h.intensity - 0.35).abs() < 1e-4);
        assert!((0.0..std::f32::consts::TAU).contains(&h.angle));

        // 隐藏且无涟漪立即返回 false（0% 空闲 CPU）
        assert!(!h.step(DT, false));
    }

    #[test]
    fn test_halo_rim_ripple_completes_and_sleeps_when_hidden() {
        let mut h = HaloRimState::new();
        h.trigger_ripple();
        assert_eq!(h.ripple, Some(0.0));
        assert!((h.intensity - 1.0).abs() < 1e-6);

        let mut finished_frame = None;
        for frame in 1..=60 {
            let active = h.step(DT, false);
            if !active {
                finished_frame = Some(frame);
                break;
            }
        }
        assert!(finished_frame.is_some(), "ripple should finish and sleep");
        assert!(h.ripple.is_none());
        let f = finished_frame.unwrap();
        assert!((25..=45).contains(&f), "expected ~0.55s ripple, got {f} frames");
    }

    #[test]
    fn test_charm_settles_within_2_5s() {
        let mut c = PendulumCharm::new();
        c.kick(4.0);

        let mut c_settled_frame = None;
        for frame in 1..=150 {
            let c_moving = c.step(DT);
            if !c_moving && c_settled_frame.is_none() {
                c_settled_frame = Some(frame);
            }
        }
        assert!(
            c_settled_frame.is_some() && !c.is_active(),
            "charm failed to settle within 2.5s"
        );
    }

    #[test]
    fn test_optical_accent_focus_spring_smooth_and_snap() {
        let mut a = OpticalAccentState::new();
        assert!((a.focus_nx - 0.16).abs() < 1e-6);
        assert!((a.focus_target - 0.16).abs() < 1e-6);
        assert!(!a.is_active());

        a.set_focus_target(0.84, false);
        assert!(a.is_active());

        let mut max_nx = a.focus_nx;
        let mut settled_frame = None;
        for frame in 1..=120 {
            let active = a.step(DT);
            if a.focus_nx > max_nx {
                max_nx = a.focus_nx;
            }
            if frame == 3 {
                assert!(a.focus_nx > 0.16 && a.focus_nx < 0.84, "should smoothly interpolate");
                assert!(a.focus_vel > 0.0, "spring velocity should point rightward");
            }
            if !active {
                settled_frame = Some(frame);
                break;
            }
        }
        assert!(max_nx > 0.84, "underdamped spring should subtly overshoot: max_nx={max_nx}");
        assert!(
            settled_frame.is_some() && !a.is_active(),
            "focus spring failed to settle within 2.0s"
        );
        assert!((a.focus_nx - 0.84).abs() < 1e-6);
        assert_eq!(a.focus_vel, 0.0);

        a.set_focus_target(0.25, true);
        assert!((a.focus_nx - 0.25).abs() < 1e-6);
        assert!((a.focus_target - 0.25).abs() < 1e-6);
        assert_eq!(a.focus_vel, 0.0);
        assert!(!a.is_active());
    }

    #[test]
    fn test_optical_accent_pluck_and_settle_within_2s() {
        let mut a = OpticalAccentState::new();
        a.set_focus_target(0.45, true);
        a.pluck(1.0, 1.0);
        assert!(a.is_active());
        assert_eq!(a.wave_dir, 1.0);
        assert!((a.pulse_x - 0.45).abs() < 1e-6);
        assert!(a.wave_amp > 0.6 && a.pulse_amp > 0.7 && a.energy > 0.5);

        let phase0 = a.wave_phase;
        let pulse0 = a.pulse_x;
        assert!(a.step(DT));
        assert!(a.wave_phase != phase0, "wave_phase should advance");
        assert!(a.pulse_x > pulse0, "pulse_x should propagate rightward");

        // 反向删字拨弦
        a.pluck(-1.0, 1.2);
        assert_eq!(a.wave_dir, -1.0);
        let pulse_rev0 = a.pulse_x;
        assert!(a.step(DT));
        assert!(a.pulse_x < pulse_rev0, "pulse_x should propagate leftward");

        let mut settled_frame = None;
        for frame in 1..=120 {
            if !a.step(DT) {
                settled_frame = Some(frame);
                break;
            }
        }
        assert!(
            settled_frame.is_some() && !a.is_active(),
            "plucked optical accent failed to settle within 2.0s"
        );
        assert_eq!(a.wave_amp, 0.0);
        assert_eq!(a.pulse_amp, 0.0);
        assert_eq!(a.energy, 0.0);
    }

    #[test]
    fn test_optical_accent_mode_switch_pulse_and_settle() {
        let mut a = OpticalAccentState::new();
        a.pulse_mode_switch();
        assert!(a.is_active());
        assert!((a.pulse_x - 0.5).abs() < 1e-6);
        assert_eq!(a.wave_amp, 1.0);
        assert_eq!(a.pulse_amp, 1.0);
        assert_eq!(a.energy, 1.0);

        let mut settled_frame = None;
        for frame in 1..=120 {
            if !a.step(DT) {
                settled_frame = Some(frame);
                break;
            }
        }
        assert!(
            settled_frame.is_some() && !a.is_active(),
            "mode switch pulse failed to settle within 2.0s"
        );
    }
}
