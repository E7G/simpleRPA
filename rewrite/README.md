# simpleRPA Rust + Flutter 重写目标

把简单 RPA 的动作、定时调度和桌面界面迁移到 Rust 与 Flutter。兼容目标是 simpleRPAexample 的动作与队列，同时支持三国杀小程序基于当前画面的任务，以及统一管理游戏脚本。执行期间保留主桌面的鼠标和键盘。项目目录与执行位置的设计参考 [OK 脚本管家](https://github.com/ok-oldking/ok-manager)。

## 启动

1. 安装 Rust、Flutter 和对应的桌面编译工具，在 `rewrite` 目录运行下面的命令。
2. 将 `config/local.example.json` 复制为 `config/local.json`，填入窗口标题、脚本路径和参考截图目录。示例的定时默认关闭。参考截图保留本地原文件名，可放在 `config/references`。
3. 在适合的运行机上启动 Rust 执行器。在 Windows 上用 `simplerpa.exe` 和对应路径。

```sh
cargo build --release --manifest-path engine/Cargo.toml
engine/target/release/simplerpa --config config/local.json verify tree-harvest
engine/target/release/simplerpa --config config/local.json serve
```

Flutter 与执行器在同一运行机上使用同一份配置与 SQLite 数据库。打开另一个终端，先设置绝对路径，再运行 Flutter。纯 Rust 执行器可在 Flutter 关闭后继续运行。

```sh
export SIMPLERPA_ENGINE="$PWD/engine/target/release/simplerpa"
export SIMPLERPA_CONFIG="$PWD/config/local.json"
cd app
flutter run -d linux
```

Windows PowerShell 从 `rewrite` 目录运行：

```powershell
$env:SIMPLERPA_ENGINE = "$PWD\engine\target\release\simplerpa.exe"
$env:SIMPLERPA_CONFIG = "$PWD\config\local.json"
Set-Location app
flutter run -d windows
```

使用系统的服务管理器启动 `serve` 并设定失败重启。Windows 窗口截图需要任务所在 Windows 用户会话处于可绘制状态。在独立 Windows 虚拟机中可由任务计划程序按该用户登录触发，运行 `simplerpa.exe --config C:\path\local.json serve --isolated-worker`。ADB 服务可由 Linux 的 systemd 运行。执行器离线时，后续启动会按配置处理补跑窗口内的任务。

## 运行位置

| 目标 | 运行方式 |
| --- | --- |
| Windows 窗口 | 用精确且唯一的窗口标题定位。通过 PrintWindow 读客户区，通过窗口消息发点击。空白截图、多个同名窗口和不支持后台渲染的程序会报错。 |
| 安卓设备或模拟器 | 使用 `{"backend":"adb","adb":"adb","serial":"设备序列号"}`。截图和按键发往指定设备。主桌面可继续使用。 |
| 第三方游戏脚本与自定义程序 | 部署在独立的虚拟机或专用运行机，然后加 `--isolated-worker` 启动。此参数声明部署位置，虚拟机本身由部署环境提供。 |

## 旧版迁移和三国杀截图优化

兼容旧版 `.rpa.json` 的窗口相对点击、图片识别和点击、图片条件变量、嵌套动作组、延时、重复次数，以及 `.scripts.json` 的有序执行、启用项、速度和有限重复。导出的旧绝对路径可按同目录文件名迁移，图片也可放入该目录下的 `.images`，或从脚本嵌入图片读取。旧队列里的微信启动命令只作导入元数据。可通过受信任的 `launch` 助手显式设置启动流程，助手应在独立运行机上使用。

新视觉任务把页面与按钮分别识别。它用页面锚点门控、限定按钮搜索区域，并在两帧稳定匹配后单击。元宝树只匹配「收获」，并确认转为浇水状态，已经处于该状态时视为完成。商城和招募区的免费项限定在对应商品或礼包区域，铜币店和付费按钮不属于这些视觉任务。首日签到、幸运签、游戏圈领取、桌面礼包、新旧福利都提供了独立入口。首页进入日常与元宝树收获支持检查点击后的页面。其它入口目前记录为「已发送，待验证」。入口可独立调度，也可通过 `then` 顺序编排。示例 `home-to-tree` 从首页进入日常，再进入元宝树并收获。其它独立领取入口需要任务启动时已经在相应页面。

视觉截图带微信外框或只截取游戏内容时可按比例适配。视口外还有其它界面时，配置运行截图中的像素区域 `viewport: [x, y, width, height]`。下列命令只读指定截图，输出页面匹配、候选点击坐标和是否识别到完成态。

```sh
engine/target/release/simplerpa --config config/local.json preview tree-harvest /path/to/frame.webp
```

旧示例的有效执行路径至少缺少 `capture_1772218897.png`、`capture_1772224598.png` 和 `capture_1774119935.png`。另外，招募脚本的一项未走到的组定义引用了缺失的 `capture_1773804092.png`。完整的旧版队列在开始前会报告缺少的模板。截图配置是另一条可独立测试的运行路径，参考截图本体没有收入公开仓库。

## 定时、断网和版本更新

- SQLite 持久化队列、历史和定时修改。每天按指定 IANA 时区执行一次，处理夏令时。补跑窗口与重试窗口独立配置。窗口上限由 `catch_up_seconds` 和 `retry_window_seconds` 决定。
- `network` 可设为目标服务的 IP 和端口，如 `"10.0.0.8:443"`。端口不可达或指定设备未就绪时，任务按指数退避重试。
- `ready_file` 指向启动器的就绪标记。更新期间由启动器删除标记，完成后原子写入 `ready`。独立运行机也可配置 `update_probe`，由本机已安装的启动器或适配器负责更新，返回码 0 表示可运行。两者都配置时须同时满足。
- 超时、重启时尚在执行的任务、发送点击后未能确认的任务进入「需要确认」。重放前可检查实际页面和历史。外部适配器只有显式声明 `retry_safe: true` 且返回 75 时，才会在任务已启动后自动重试。
- 关闭 Flutter 不停止调度。更改任务配置文件后重启执行器，Flutter 修改每日时间会直接写入 SQLite 并生效。

## 项目目录

Flutter 列出所要求的 22 个上游项目。9 个附有根据上游队列配置整理出的 Windows 启动预设，可用：

```json
{
  "kind": "catalog",
  "project": "BetterGI",
  "install": "C:/automation/BetterGI"
}
```

其它项目可使用本地适配器。预设依赖本地已安装的软件和所选版本，升级后应核对上游参数。返回 0 表示适配器报告任务完成。适配器应等待真正完成才退出。

```json
{
  "kind": "project",
  "command": {
    "program": "./adapters/run-dailies",
    "args": ["daily"],
    "cwd": "./adapters"
  },
  "retry_safe": false
}
```

## WMPF 可选入口

设置 `"wmpf": {"enabled": true, "cdp_port": 62666}` 后，Flutter 会显示现有 [WMPF Rust 调试器](https://github.com/E7G/wmpf-debugger-rust) 本机端口的可达状态。此入口默认关闭，只做回环端口探测。WMPF 不参与自动化输入和调度。

## 验收范围

- Rust 单元测试覆盖时区和夏令时补跑、SQLite 去重、组循环、图片匹配。截图预览可以在离线环境验证正例和相邻付费按钮的反例。
- 真机实测仍需 Windows 微信小程序或指定 ADB 实例。缺失的旧版模板、游戏更新导致的 UI 漂移，以及第三方项目安装后的运行均需在对应环境验收。
