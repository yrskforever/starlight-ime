# 星光输入法 · 汽水晴空（Starlight IME — Soda Sky）

> 纯原生 **Rust + Direct2D 1.1 + DirectWrite + DirectComposition** 打造的轻量中文输入法视觉与交互原型。  
> 当前仓库首发并聚焦 **「汽水晴空 · Soda Sky」** 单主题（含日间「汽水晴空」与深夜「暮海极光」双色板）。

![汽水晴空 · 日间实机渲染](docs/images/soda_sky_light.png)

---

## 为什么做「汽水晴空 · Soda Sky」

大多数输入法皮肤容易落入两个极端：要么是沉闷发灰的大面积纯黑块，要么是过度花哨、缺乏克制的低饱和/高噪点贴图。  
**「汽水晴空」** 的目标是把**物理亚克力流沙立牌的通透光学层次**与**现代无衬线中文排版**结合起来，做到一眼清新、久看耐读、打字跟手：

- **线性空间光学渐变（零脏灰带）**：所有渐变色在 `sRGB → Linear` 精确解码后，经 Direct2D `SCRGB + 16BPC_FLOAT + PREMULTIPLIED` 管线插值，告别传统 sRGB 直插产生的暗浊灰带。
- **日夜双生，彻底告别沉闷死黑**：
  - **日间 · 汽水晴空（Soda Sky）**：海盐冰蓝 `#DDF4FF` → 雾白 `#F4FAFF` → 樱花冰粉 `#FFEAF4` 的高明度空气感渐变，搭配有色深墨字 `#14325C`，轻盈通透。
  - **深夜 · 暮海极光（Twilight Aurora）**：以通透的暮海靛蓝 `#1E3A58` 为卡芯底色（通过单测强制亮度下限 `lum >= 0.03`），叠加极光薄荷 `#7FF0D0` 与冰莓点缀，夜间依然清澈有呼吸感。
- **现代端正排版**：正文与候选词采用 **思源黑体（Noto Sans SC）**，拼音编码与状态栏遥测采用 **Cascadia Mono** 并启用 OpenType `tnum` 等宽数字，消除高速打字时的横向数字抖动。
- **全色板 WCAG 对比度守卫**：单元测试对所有文字与渐变最差色标（worst stop）的对比度进行自动校验（主文本 ≥ 7.0:1，次文本/禁用态/徽章 ≥ 4.5:1）。

---

## 实机展示

### 1. 深夜 · 暮海极光（液态果冻胶囊滑动）

![暮海极光 · 深夜实机渲染](docs/images/twilight_aurora_dark.png)

### 2. 就地润色面板（无切窗展开）

![暮海极光 · 就地润色展开](docs/images/twilight_aurora_inline.png)

### 3. 破框猫猫 × 独立聊天伴侣窗

![汽水晴空 · 独立猫猫聊天窗](docs/images/soda_sky_chat.png)

---

## 工艺与交互亮点

| 维度 | 实现细节 |
| :--- | :--- |
| **晶透流沙立牌外壳** | 透明亚克力轮廓与破框猫猫自动布尔融合模切（`CombineWithGeometry`），棱镜微色散描边 + 对角折射高光条 + 底部物理流沙亮片槽。 |
| **6 层液态果冻胶囊** | 彩色接触投影 + 海盐苏打/暮海极光渐变 + 底部焦散 + 顶高光弧 + 虹彩细边 + 滑动速度驱动体积守恒挤压（Squash & Stretch）。 |
| **薄膜虹彩猫爪吊卡** | 弹簧阻尼单摆（`PendulumCharm`），渐变轴角随实时摆角动态偏转并伴随扫光掠过。 |
| **物理连续性动效** | 临界阻尼弹簧驱动胶囊位宽与卡片形态平滑变形；所有静止态自动进入 `MsgWaitForMultipleObjects` 深度睡眠，**0% 空闲 CPU 占用**。 |
| **破框透明点击穿透** | 基于 `WS_EX_NOREDIRECTIONBITMAP` + `WM_NCHITTEST` 精确命中快照，非不透明边缘完全穿透底层窗口，不抢主窗焦点（`WS_EX_NOACTIVATE`）。 |
| **拼音与编辑体验** | 内置压缩词典 + Viterbi 分词（严守音节边界，如 `fan'gan → 反感` / `fang'an → 方案`）；动态宽度感知分页；物理按压级空格确认保护（长按 auto-repeat 也不多出空格）。 |

---

## 实测性能（Windows 11 原生 Release 构建）

- **查词延迟**：`~17 – 35 μs`
- **单帧 GPU 绘制**：`~4.6 – 6.9 ms`（静态舞台背景启用同 DPI 离屏位图缓存 `StageBgCache`，每帧仅 1 次 `DrawBitmap`）
- **交互帧率**：随显示器刷新率自适应（实测高刷屏可达 `200+ FPS`）
- **常驻内存**：`~58 – 63 MiB`（独立聊天窗按需懒加载，关闭即释放）

---

## 快捷键一览

| 快捷键 | 功能 |
| :--- | :--- |
| `Space` | 确认上屏当前高亮候选（零多余空格） |
| `1` – `5` / 鼠标点击 | 直接选词上屏 |
| `←` `→` `↑` `↓` `Tab` | 切换高亮候选（胶囊弹簧跟随） |
| `-` `=` / `PgUp` `PgDn` | 翻页 |
| `Enter` | 上屏原始拼音串 |
| `Shift`（轻按） | 中 / 英文模式切换 |
| `F2` | 切换 **日间 · 汽水晴空** / **深夜 · 暮海极光** |
| `F3` | 开启 / 关闭破框猫猫挂件 |
| `Ctrl + Space` / `Alt + Q` | 展开 / 收起就地润色、翻译、续写与颜文字面板 |
| `Alt + C` | 打开 / 关闭独立破框猫猫聊天窗（支持版本校验写回编辑区） |
| `F5` | 启动自动打字与日夜切换演示 |
| `/date` `/time` `/mode` `/chat` `/kaomoji` | 斜杠快捷指令 |

---

## 本地构建与运行

### 环境要求
- Windows 10 / 11（x64）
- Rust 工具链（MSVC，2021 edition）
- 推荐安装 **Noto Sans SC** 与 **Cascadia Mono** 字体（未安装时自动平滑回退至系统字体）

### 运行命令

```powershell
# 运行全量单元测试（拼音边界 / 弹簧无过冲 / 空格防重复 / 全色板 WCAG 对比度）
cargo test --release

# 编译 Release 可执行文件
cargo build --release

# 启动桌面原型
.\target\release\starlight-ime.exe

# 可选：离线自动重拍全部 4 张实机 GPU 展示图
.\target\release\starlight-ime.exe --screenshot .\docs\images
```

---

## 项目结构

```text
starlight-ime/
├── assets/                 # 压缩拼音词典 & 8 组猫猫表情贴图
├── docs/images/            # 实机 GPU 渲染展示图
├── src/
│   ├── main.rs             # Win32 消息循环、DComp 窗口生命周期与设备丢失热恢复
│   ├── theme.rs            # 「汽水晴空 / 暮海极光」色板与 WCAG 对比度单测
│   ├── dcomp.rs            # D3D11 / Direct2D 1.1 / DirectComposition 与线性空间渐变封装
│   ├── frame_geo.rs        # 亚克力模切外壳、6 层液态果冻胶囊与薄膜虹彩吊卡几何
│   ├── ui_draw.rs          # 主舞台、候选窗、就地润色与独立聊天窗绘制与动态分页
│   ├── charm_physics.rs    # 阻尼单摆吊卡与流沙亮片槽物理模拟
│   ├── spring.rs           # 临界阻尼弹簧
│   ├── ime_engine.rs       # 拼音切分、音节边界词典与斜杠指令引擎
│   ├── editor.rs           # 编辑器文档模型、撤销栈与安全剪贴板封装
│   └── assets.rs           # 内嵌资源解码与自动透明轮廓提取
└── Cargo.toml
```

---

## 说明与路线图

- 当前版本为聚焦视觉美学、物理动效与打字手感的桌面独立原型，**尚未注册为 Windows 系统级 TSF 输入法**。
- 后续规划：接入 Windows Text Services Framework (TSF) 实现全局应用内打字、开放用户自定义词库与主题扩展接口。

## License

[MIT](LICENSE)
