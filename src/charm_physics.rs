//! V7 动态物理引擎（挂饰阻尼双级摆 + 流沙/樱贝砂/萤火物理，停稳后自动休眠 0 FPS！）

/// 阻尼单摆 + 二级滞后关节（方案 C 猫爪亚克力吊卡 / 方案 A 金铃与红丝穗）
#[derive(Clone, Debug)]
pub struct PendulumCharm {
    pub angle: f64,       // 主摆角（弧度），限幅 ±18°
    pub omega: f64,       // 主摆角速度
    pub sub_angle: f64,   // 二级关节角（红丝穗/铃舌滞后摆动）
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

    pub fn kick(&mut self, impulse: f64) {
        self.omega = (self.omega + impulse).clamp(-7.5, 7.5);
        self.sub_omega = (self.sub_omega - impulse * 0.45).clamp(-8.5, 8.5);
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
        let max_rad = 18.0_f64.to_radians();
        let sub_max_rad = 24.0_f64.to_radians();
        let dt_clamped = dt.clamp(0.0, 0.05);
        let sub_dt = 1.0 / 240.0;
        let steps = ((dt_clamped / sub_dt).ceil() as usize).clamp(1, 14);
        let h = dt_clamped / steps as f64;

        let k_main = 38.0_f64;
        let c_main = 2.6_f64; // ζ ≈ 0.21，灵动而不乱甩
        let k_sub = 56.0_f64;
        let c_sub = 3.2_f64;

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
            self.sub_angle = self.sub_angle.clamp(-sub_max_rad, sub_max_rad);
        }

        let quiet = self.angle.abs() < 0.0035
            && self.omega.abs() < 0.03
            && self.sub_angle.abs() < 0.005
            && self.sub_omega.abs() < 0.04;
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SequinShape {
    Dot,
    Heart,
    MiniPaw,
}

#[derive(Clone, Debug)]
pub struct Sequin {
    /// 归一化横向位置 [0.04, 0.96]（与仓宽解耦，缩放窗口不越界）
    pub nx: f32,
    /// 仓内相对纵向位置 [0.18, 0.84]（0=顶，1=底）
    pub ny: f32,
    pub vx: f32,
    pub vy: f32,
    pub rot: f32,
    pub vrot: f32,
    pub size: f32,
    pub shape: SequinShape,
    /// 指向 ThemeTokens::sand[0..5] 的色板索引（实时随汽水晴空/暮海极光/樱贝砂/夏夜萤火主题无缝切换！）
    pub palette_idx: usize,
}

/// 底部 10.5px 物理流沙水晶槽 / 樱贝砂槽（16 颗晶粒实时晃动，停稳自动休眠 0 FPS）
#[derive(Clone, Debug)]
pub struct QuicksandChamber {
    pub sequins: Vec<Sequin>,
    settled_time: f64,
}

impl QuicksandChamber {
    pub fn new() -> Self {
        let mut sequins = Vec::with_capacity(16);
        for i in 0..16 {
            let fi = i as f32;
            let shape = match i % 3 {
                0 => SequinShape::Heart,
                1 => SequinShape::Dot,
                _ => SequinShape::MiniPaw,
            };
            sequins.push(Sequin {
                nx: 0.05 + (fi / 15.5) * 0.90,
                ny: 0.54 + ((i * 7) % 5) as f32 * 0.075,
                vx: 0.0,
                vy: 0.0,
                rot: ((i as f32) * 29.0) % 360.0,
                vrot: 0.0,
                size: match shape {
                    SequinShape::Dot => 2.1 + (i % 2) as f32 * 0.55,
                    SequinShape::Heart => 2.9,
                    SequinShape::MiniPaw => 3.0,
                },
                shape,
                palette_idx: i % 5,
            });
        }
        Self {
            sequins,
            settled_time: 1.0,
        }
    }

    pub fn shake(&mut self, dir_x: f32, strength: f32) {
        for (i, s) in self.sequins.iter_mut().enumerate() {
            let phase = ((i as f32) * 1.73).sin();
            s.vx = (s.vx + dir_x * strength * (0.28 + 0.14 * phase.abs())).clamp(-1.4, 1.4);
            s.vy = (s.vy - strength * (0.85 + 0.35 * ((i % 4) as f32 * 0.25))).clamp(-2.8, 2.0);
            s.vrot = (s.vrot + dir_x * (90.0 + (i % 5) as f32 * 35.0)).clamp(-360.0, 360.0);
        }
        self.settled_time = 0.0;
    }

    pub fn is_active(&self) -> bool {
        self.settled_time < 0.15
    }

    pub fn step(&mut self, dt: f64) -> bool {
        if !self.is_active() {
            return false;
        }
        let dt_f = dt.clamp(0.0, 0.05) as f32;
        let mut any_moving = false;
        let drag_x = (-3.6 * dt_f).exp();
        let drag_y = (-2.8 * dt_f).exp();
        let drag_r = (-3.2 * dt_f).exp();

        for (i, s) in self.sequins.iter_mut().enumerate() {
            // 柔和液体重力（让亮片缓缓沉回仓底不同高度，形成漂亮错落）
            let rest_y = 0.62 + ((i * 5) % 4) as f32 * 0.065;
            if s.ny < rest_y {
                s.vy += 2.6 * dt_f;
            }
            s.vx *= drag_x;
            s.vy *= drag_y;
            s.vrot *= drag_r;

            s.nx += s.vx * dt_f;
            s.ny += s.vy * dt_f;
            s.rot = (s.rot + s.vrot * dt_f) % 360.0;

            if s.nx < 0.035 {
                s.nx = 0.035;
                s.vx = s.vx.abs() * 0.45;
            } else if s.nx > 0.965 {
                s.nx = 0.965;
                s.vx = -s.vx.abs() * 0.45;
            }
            if s.ny < 0.18 {
                s.ny = 0.18;
                s.vy = s.vy.abs() * 0.35;
            } else if s.ny > rest_y {
                s.ny = rest_y;
                if s.vy > 0.0 {
                    s.vy *= -0.18;
                }
            }
            if s.vx.abs() > 0.012 || s.vy.abs() > 0.02 || (s.ny - rest_y).abs() > 0.015 {
                any_moving = true;
            }
        }

        if any_moving {
            self.settled_time = 0.0;
            true
        } else {
            self.settled_time += dt;
            self.settled_time < 0.15
        }
    }
}
