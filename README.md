# 星光输入法 · 汽水晴空（Starlight IME）

> 一款专为 **Windows 10 / 11（64 位）** 打造的原生高刷中文拼音输入法。  
> 自带 **日间「汽水晴空」** 与 **深夜「暮海极光」** 两套通透外观，丝滑流光动效，全本地离线运行、不联网、不打字时零 CPU 占用。

![汽水晴空 · 日间实机效果](docs/images/soda_sky_light.png)

---

## 快速上手（3 步用起来）

> **关于安装文件**：本仓库目前提供源码，安装前请先在电脑上安装 [Rust 工具链（MSVC）](https://www.rust-lang.org/zh-CN/tools/install)，在项目文件夹打开终端运行下面这一行命令即可编译生成程序：
> ```powershell
> cargo build --workspace --release
> ```
> 编译完成后，按下面 3 步就能直接在全系统打字：

### 第 1 步：一键安装
双击项目根目录下的 **`Install_Starlight_IME.bat`**，在弹出的管理员权限窗口里点 **「是」**，等待黑框提示安装完成即可。

### 第 2 步：切换输入法开始打字
按键盘上的 **`Win + Space`**（Windows 键 + 空格），在屏幕右侧输入法列表里选择 **「星光输入法」**。  
现在打开浏览器、记事本、微信/QQ、VS Code 或任意常用软件，直接敲拼音就能输入中文啦！

### 第 3 步：按自己的喜好调节外观与帧率
装好后屏幕右下角任务栏会出现星光输入法的小图标：
- **左键点击**：快速切换中文 / 英文模式；
- **右键点击**：打开设置菜单，可以一键切换：
  - **日间「汽水晴空」 / 深夜「暮海极光」** 主题
  - **显示 / 隐藏** 趴在候选框上的破框小猫
  - **底部光效**：液态棱镜滑轨 / 纯净无底轨（纤薄版）
  - **刷新率档位**：`60 / 120 / 180 / 240 FPS`（默认 `180 FPS`）
  - **打开演练台** 或 **退出服务**

> **只想先试玩、不想安装到系统？**  
> 直接双击运行编译好的 `target\release\starlight-ime.exe`，会弹出一个独立的「桌面演练台」窗口。你可以在里面自由打字、切主题、看动效，关掉后不会在系统里留下任何安装项。

### 重启与卸载
- **重启输入法服务**：双击 **`Restart_Starlight_Server.bat`**（无需管理员权限，几秒完成热重启）。
- **彻底卸载**：双击 **`Uninstall_Starlight_IME.bat`**，一键移除系统输入法并清理安装目录。
- **升级小提示**：如果以后重新安装了新版本，原本已经开着的软件里可能还在用旧版，把那个软件关掉重开一下（或注销重新登录）就能立即生效。

---

## 日常快捷键

| 按键 | 作用 |
| :--- | :--- |
| **`Shift`**（轻按一下） | 切换 **中文 / 英文**，标点会自动跟着同步（屏幕旁弹出小提示） |
| **`Ctrl + .`** | 仅在中文模式下切换 **中文标点 / 英文标点** |
| **`Space`** / **`1`–`5`** / **鼠标左键** | 选中候选词上屏 |
| **`←` `→` `↑` `↓`** / **`Tab`** | 切换高亮的候选词 |
| **`-` `=`** / **`PgUp` `PgDn`** | 上一页 / 下一页 |
| **`Enter`** | 直接上屏当前输入的英文字母 |
| **`'`**（单引号） | 手动隔开容易粘连的拼音（例如打 `xi'an` 出「西安」） |
| **`Esc`** / **`Backspace`** | 取消本次输入 / 删除前一个字母 |
| **`F2`** | 随时一键切换 **日间 / 深夜** 主题 |
| **`F3`** | 随时 **显示 / 隐藏** 破框小猫 |

> 在「桌面演练台」窗口里，还可以按 **`F5`** 观看自动打字演示，或输入 `/date`、`/time`、`/mode`、`/kaomoji` 快速插入日期、时间、切换主题和颜文字。

---

## 外观展示

### 日间 · 汽水晴空
![汽水晴空 · 日间实机效果](docs/images/soda_sky_light.png)

### 深夜 · 暮海极光
![暮海极光 · 深夜实机效果](docs/images/twilight_aurora_dark.png)

---

## 核心亮点

- **通透好看，久看不累**：日间是清透的冰蓝与樱粉，深夜是柔和的靛蓝与极光薄荷，拒绝沉闷死黑，所有字色都通过高对比度校验，清晰耐读。
- **丝滑棱镜流光**：候选框外圈自带连续流转的四色棱镜流光，打字和切词时自然加速并触发涟漪；支持「液态滑轨」与「纯净纤薄」两种底部样式。
- **高刷跟手，不打字零占用**：原生 GPU 渲染，专为高刷屏优化（默认 `180 FPS`，可选 `60 / 120 / 180 / 240 FPS`）；停手后自动深度休眠，后台 **0% CPU 占用**。
- **省心的打字细节**：轻按 `Shift` 同步切中英和标点、自然分词不乱拆、自带本地个人词频记忆（越用越懂你）、透明边缘点击穿透不遮挡、独立模式浮标不抢窗口焦点。
- **纯本地、无打扰**：无广告、无遥测、当前关闭全部在线 AI 接口，所有设置与个人词库仅保存在本机 `%APPDATA%\StarlightIME\`。

---

## 使用前的小提醒

- **支持范围**：支持 Windows 10 / 11（64 位）下绝大多数常用桌面软件（浏览器、聊天软件、Office、VS Code、记事本等）。
- **暂不支持的场景**：目前仅提供 64 位版本，少数老旧 32 位软件或高受限 UWP 沙箱应用里会自动退回英文输入，不会卡死或影响正常使用。
- **推荐字体**：电脑安装了 **思源黑体（Noto Sans SC）** 与 **Cascadia Mono** 时排版效果最佳；没安装也会自动平滑使用系统自带字体。

---

## 开发者与进阶信息

<details>
<summary>展开查看：技术栈、实测性能、测试/压测命令与项目目录</summary>

### 技术栈与实测性能
- **技术实现**：纯原生 Rust + Direct3D 11 / Direct2D 1.1 / DirectWrite / DirectComposition；通过 x64 Windows TSF COM shim（`starlight_tsf.dll`）与后台服务进程（`starlight-ime.exe --server`）经零依赖二进制命名管道协议（`starlight-protocol`，`PROTO_VERSION = 2`）通信。
- **高刷管线**：连续 256×256 角向位图流光画刷 + 三缓冲固定透明画布（全程 `resize_count = 0`）+ 线程级渐变缓存 + 固定相位高分辨率定时器 + 独立分层穿透 Mode Toast 窗口。
- **真机实测数据（Windows 11 x64，RTX 5060 + 180Hz 屏）**：
  - 查词延迟：`~17 – 35 μs`
  - 静止流光：`179.56 FPS`，单帧平均 `2.24 ms`（p95 `2.83 ms`）
  - 打字 Morph：`179.45 FPS`，单帧平均 `2.56 ms`（p95 `3.57 ms`）
  - 工作区自动化测试：`115 / 115` 全部通过（主程序 76 + 协议 7 + TSF 32），`RUSTFLAGS="-D warnings"` 零告警。

### 常用开发命令
```powershell
# 运行全工作区单元测试（主程序 + 协议 + TSF）
cargo test --workspace --release

# 编译全部 Release 产物（starlight-ime.exe 与 starlight_tsf.dll）
cargo build --workspace --release

# 离线重拍日/夜实机展示图
.\target\release\starlight-ime.exe --screenshot .\docs\images

# 导出 2 档底部光效对比图
.\target\release\starlight-ime.exe --compare-accents .\docs\images\accents

# 执行真机 GPU 帧率与单帧耗时压测
.\target\release\starlight-ime.exe --bench-fps .\bench_fps.txt
```

### 项目结构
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

</details>

---

## License

**[MIT + NO CLAUDE License (MITNC-1.0)](LICENSE)**（`LicenseRef-MITNC-1.0`，Source-Available 源码可用许可）：除 Anthropic 及相关实体外，其他所有个人与组织均按 MIT 条款自由使用、修改与分发。
