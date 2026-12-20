# 星光输入法 · 汽水晴空（Starlight IME — Soda Sky）

> 纯原生 **Rust + Direct2D 1.1 + DirectWrite + DirectComposition** 打造的 Windows 中文输入法。  
> 现已提供 **Windows TSF 系统级输入法（x64）** 与独立桌面演练台，支持 **「汽水晴空 · Soda Sky」** 单主题（含日间「汽水晴空」与深夜「暮海极光」双色板）。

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

### 日间 · 汽水晴空

![汽水晴空 · 日间实机渲染](docs/images/soda_sky_light.png)

### 深夜 · 暮海极光

![暮海极光 · 深夜实机渲染](docs/images/twilight_aurora_dark.png)

---

## 工艺与交互亮点

| 维度 | 实现细节 |
| :--- | :--- |
| **Windows TSF 系统级输入** | `starlight_tsf.dll`（x64 TSF COM shim）与后台服务 `starlight-ime.exe --server` 通过零依赖二进制命名管道协议（`starlight-protocol`，`PROTO_VERSION = 2`）通信，可在 Win32 与 Electron/Chromium 等桌面应用中直接输入；注册 `GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT` 等 TIP 能力类别，并为管道配置 AppContainer 可访问 ACL。 |
| **连续棱镜流光边框** | 基于 256×256 连续角向预乘位图画刷（`ID2D1BitmapBrush1`）与 6 层闭合圆角矩形叠加，彻底消除传统分段短线的珠串/接缝伪影；四色棱镜光谱（青 → 紫 → 粉 → 琥珀金）平滑旋转，打字/选词时顺转加速，选词与切中英时触发约 0.55s 薄膜脉冲涟漪。 |
| **2 档底部光效 + 4 档高刷** | 托盘右键菜单可切换 **液态棱镜滑轨（17-stop 连续渐变零珠子）** 与 **纯净无底轨纤薄版（58 DIP 上下对称）** 两档底部风格，并支持 **60 / 120 / 180 / 240 FPS** 四档帧率切换（默认 180 FPS）；所有偏好原子持久化至 `%APPDATA%\StarlightIME\settings.ini`。 |
| **晶透亚克力立牌外壳** | 透明亚克力轮廓与破框猫猫独立缓存零接缝合成、原生圆角矩形渲染、斜切解析裁剪折射高光带；零每帧 `CreateLayer` / 布尔几何开销。 |
| **6 层液态果冻胶囊** | 彩色接触投影 + 海盐苏打/暮海极光渐变 + 底部焦散 + 顶高光弧 + 虹彩细边 + 滑动速度驱动体积守恒挤压（Squash & Stretch）。 |
| **薄膜虹彩猫爪吊卡** | 弹簧阻尼单摆（`PendulumCharm`），渐变轴角随实时摆角动态偏转并伴随扫光掠过。 |
| **真 180 FPS 零抖动管线** | 候选窗采用三缓冲固定大透明画布（`resize_count = 0`）+ 线程级渐变缓存 + 固定相位高分辨率定时器（`CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`）；所有静止态自动进入 `MsgWaitForMultipleObjects` 深度睡眠，**0% 空闲 CPU 占用**。 |
| **破框透明穿透 + 独立浮标** | 基于 `WS_EX_NOREDIRECTIONBITMAP` + `SetWindowRgn` + `WM_NCHITTEST` 精确命中快照实现透明区跨进程穿透；中英/标点切换 Mode Toast 拆分为独立分层穿透窗口，零黑框、不抢焦点（`WS_EX_NOACTIVATE`）。 |
| **中英切换与标点联动** | 轻按 `Shift` 切换中/英文并强制同步标点模式（英文 → 英文标点，回中文 → 中文全角标点），同时复位成对引号并显示 900ms 独立浮标；`Ctrl+.` 仅在中文模式下切换中文全角 / 英文半角标点（英文态自动放行）。 |
| **拼音与编辑体验** | 内置压缩词典 + Viterbi 分词（严守音节边界与自然同音词序，如 `fan'gan → 反感` / `fang'an → 方案` / `tuangou → 团购` / `biandile → 变低了`）；动态宽度感知分页；物理按压级空格确认保护（长按 auto-repeat 也不多出空格）。 |
| **托盘与设置** | 托盘左键切中英，右键菜单可切换主题、破框猫猫挂件、底部光效、目标帧率、显隐演练台或退出服务；设置原子写入 `%APPDATA%\StarlightIME\settings.ini`。 |

---

## 实测性能（Windows 11 x64 原生 Release 构建）

- **查词延迟**：`~17 – 35 μs`
- **单帧渲染耗时**：RTX 5060 + 180Hz 主屏实测静止流光 **`2.24 ms`**（p95 `2.83 ms`）、打字 Morph **`2.56 ms`**（p95 `3.57 ms`），全程 `resize_count = 0`
- **真机实测帧率**：静止流光 **`179.56 FPS`** / 打字 Morph **`179.45 FPS`**（支持托盘 `60 / 120 / 180 / 240 FPS` 四档切换）
- **自动化验证**：全工作区 `115 / 115` 单元测试通过（主程序 76 + 协议 7 + TSF 32），`RUSTFLAGS="-D warnings"` 零告警
- **空闲占用**：无输入且动效停稳后进入深度睡眠，**0% 空闲 CPU**

---

## 快捷键一览

| 快捷键 | 功能 |
| :--- | :--- |
| `Shift`（轻按） | 中 / 英文模式切换，并联动标点模式与成对引号复位（900ms 浮标提示） |
| `Ctrl + .` | 中文模式下切换中文全角 / 英文半角标点（英文模式下忽略） |
| `Space` | 确认上屏当前高亮候选（零多余空格） |
| `1` – `5` / 鼠标点击 | 直接选词上屏 |
| `←` `→` `↑` `↓` `Tab` | 切换高亮候选（胶囊弹簧跟随） |
| `-` `=` / `PgUp` `PgDn` | 翻页 |
| `'` | 手动音节分隔符（组词态） |
| `Enter` | 上屏原始拼音串（去除隔音符） |
| `Esc` / `Backspace` | 取消当前组词 / 删除编码 |
| `F2` | 切换 **日间 · 汽水晴空** / **深夜 · 暮海极光** |
| `F3` | 开启 / 关闭破框猫猫挂件 |
| `F5` | 启动自动打字与日夜切换演示（演练台） |
| `/date` `/time` `/mode` `/kaomoji` | 斜杠快捷指令（插入日期/时间、切换主题、打开颜文字面板） |

> 说明：`F5` 自动演示仅用于桌面演练台；TSF 系统级模式下同样支持 `F2` / `F3` 与上述输入、选词、翻页、中英及标点快捷键。

---

## 系统兼容性与当前支持边界

### 当前已验证支持

- **Windows 10 / 11 x64 原生桌面应用**：包括 Win32 应用与 Electron/Chromium 类应用，可通过 x64 TSF 输入法获得原生中文输入体验。

### 当前架构限制（诚实说明）

1. **32 位（x86 / WOW64）宿主**：当前安装包仅构建并注册 x64 版 TSF DLL（`C:\Program Files\Starlight\x64\starlight_tsf.dll`），**32 位进程暂不支持原生 TSF 注入**。
2. **受限 AppContainer / UWP 沙箱应用**：虽然已声明 `GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT` 能力类别并为命名管道配置 ACL/AppContainer 访问权限，但尚未在全部高受限 AppContainer 环境中形成完整闭环验证；部分受限沙箱应用可能自动降级为英文直通。

---

## 本地构建与运行

### 环境要求

- Windows 10 / 11（x64）
- Rust 工具链（MSVC，2021 edition）
- 推荐安装 **Noto Sans SC** 与 **Cascadia Mono** 字体（未安装时自动平滑回退至系统字体）

### 工作区与构建命令

仓库已配置 Cargo 工作区，`[workspace]` 的 `default-members` 显式包含全部 3 个成员包：

```toml
default-members = [".", "crates/starlight-protocol", "crates/starlight-tsf"]
```

因此直接执行 `cargo test` / `cargo build --release` 也会默认覆盖 `starlight-protocol` 与 `starlight-tsf`，不会遗漏编译与单元测试；推荐显式使用 `--workspace` 命令以保持清晰：

```powershell
# 运行全量单元测试（工作区全部 3 个成员包：主程序 + 协议 + TSF shim）
cargo test --workspace --release

# 编译全部 Release 产物（target\release\starlight-ime.exe 与 starlight_tsf.dll）
cargo build --workspace --release

# 启动桌面演练台（非 TSF 系统模式）
.\target\release\starlight-ime.exe

# 可选：离线自动重拍实机 GPU 展示图
.\target\release\starlight-ime.exe --screenshot .\docs\images

# 可选：导出 2 档底部光效（液态滑轨 / 纯净无底轨）对比图
.\target\release\starlight-ime.exe --compare-accents .\docs\images\accents

# 可选：执行真机 GPU 帧率与单帧耗时压测
.\target\release\starlight-ime.exe --bench-fps .\bench_fps.txt
```

---

## 安装为 Windows 系统级 TSF 输入法

> 安装前请先执行 `cargo build --workspace --release`，确保 `target\release\starlight-ime.exe` 与 `starlight_tsf.dll` 来自同一次构建。

| 脚本 | 作用 |
| :--- | :--- |
| `Install_Starlight_IME.bat`（调用 `scripts\install_tsf.ps1`） | **一键安装**：自动请求管理员权限，复制 x64 产物到 `C:\Program Files\Starlight`，授予 `ALL APPLICATION PACKAGES` 读取/执行权限，`regsvr32` 注册 x64 TSF COM，在当前用户语言栏注册输入法，并以 `--server --replace` 启动后台服务。支持 `-NoStart` 仅注册不启动。 |
| `Restart_Starlight_Server.bat`（调用 `scripts\restart_server.ps1`） | **一键热重启后台服务**：无需管理员权限、不动系统 DLL；默认优先启动已安装版（传入 `-Dev` 可强制使用仓库开发版），通过命名管道 Hello 握手校验新服务 PID 与协议版本后完成切换。 |
| `Uninstall_Starlight_IME.bat`（调用 `scripts\uninstall_tsf.ps1`） | **一键卸载**：从当前用户语言栏移除条目、停止服务、注销 TSF COM 并清理安装目录。 |

### 热升级与旧 DLL 提示说明

- 升级 DLL 时，安装脚本会将正在被占用的旧版 `starlight_tsf.dll` 重命名为带时间戳的 `starlight_tsf.*.old` 备份后再复制新文件。
- 安装与热重启脚本结束前都会扫描当前进程：若检测到仍有宿主应用映射着旧版 `starlight_tsf*.old` DLL，会列出对应进程并提示**重启这些应用（或注销重新登录）**，新 DLL 才会完全生效；受保护/高权限进程无权检查时也会明确给出警告。
- 若协议版本（`PROTO_VERSION`）发生升级，仅热重启后台服务不足以更新系统 DLL，必须重新运行 `install_tsf.ps1` 安装新 DLL；否则旧 DLL 与新 Server 版本不匹配会立即断开连接并自动降级为直通输入。

---

## 项目结构

```text
starlight-ime/
├── crates/
│   ├── starlight-protocol/  # 零依赖二进制 IPC 协议（帧编解码、CLSID/Profile、PROTO_VERSION）
│   └── starlight-tsf/       # 轻量 Windows TSF COM shim（cdylib: starlight_tsf.dll）
├── scripts/                 # 一键安装 / 热重启 / 卸载 PowerShell 脚本
├── assets/                  # 压缩拼音词典 & 8 组猫猫表情贴图
├── docs/images/             # 实机 GPU 渲染展示图
├── src/
│   ├── main.rs              # Win32 消息循环、服务/演练台入口与设备丢失热恢复
│   ├── app_state.rs         # 应用状态、中英标点联动、底部光效切换与设置持久化入口
│   ├── win32_host.rs        # 主舞台/候选窗/独立分层 Mode Toast 窗口注册与托盘回调
│   ├── stage_input.rs       # 演练台键鼠输入与候选交互
│   ├── tsf_bridge.rs        # 后台管道服务与多 TSF 客户端会话桥接
│   ├── tsf_dispatch.rs      # TSF 按键事件分发、中英/标点/翻页/选词逻辑
│   ├── server_pipe.rs       # 命名管道服务端与 AppContainer ACL 配置
│   ├── input_guard.rs       # 空格确认防重复守卫、中英标点联动状态机
│   ├── settings.rs          # %APPDATA%\StarlightIME\settings.ini 原子读写（含帧率/底轨档位）
│   ├── tray.rs              # 托盘图标与右键菜单（主题/猫猫/底轨/帧率/演练台/退出）
│   ├── renderer.rs          # 固定相位高刷帧调度、后台休眠、窗口区域裁剪与设备丢失热恢复
│   ├── theme.rs             # 「汽水晴空 / 暮海极光」色板与 WCAG 对比度单测
│   ├── dcomp.rs             # D3D11 / Direct2D 1.1 / DirectComposition 三缓冲与线程级渐变缓存
│   ├── frame_geo.rs         # 亚克力外壳、液态果冻胶囊、连续角向棱镜流光与液态滑轨绘制
│   ├── charm_physics.rs     # 阻尼单摆吊卡、棱镜流光与两档底部光效状态机
│   ├── ui_draw.rs           # 主舞台与候选窗绘制、动态分页
│   ├── spring.rs            # 临界阻尼弹簧
│   ├── ime_engine.rs        # 拼音切分、音节边界词典、个人词库与斜杠指令引擎
│   ├── editor.rs            # 编辑器文档模型、撤销栈与安全剪贴板封装
│   ├── assets.rs            # 内嵌资源解码与自动透明轮廓提取
│   └── demo_capture.rs      # 离线 GPU 截图、底轨对比与真机 FPS 压测
├── Install_Starlight_IME.bat
├── Restart_Starlight_Server.bat
├── Uninstall_Starlight_IME.bat
└── Cargo.toml
```

---

## 说明与路线图

- 当前版本已提供 **x64 Windows TSF 系统级输入法**（安装/热重启/卸载脚本）以及用于视觉与交互演示的独立桌面演练台。
- **AI 能力接口当前处于关闭状态**：仓库不包含在线润色、续写或聊天功能，相关旧入口与斜杠指令已移除（仅保留 `/date` `/time` `/mode` `/kaomoji`）。
- 后续规划：完善高受限 AppContainer 沙箱兼容性验证、用户自定义词库与主题扩展接口。

## License

[MIT](LICENSE)
