# simpleRPA Rust + Flutter 重写目标

把简单 RPA 的动作、定时调度和桌面界面迁移到 Rust 与 Flutter。兼容目标是 simpleRPAexample 的动作与队列，同时支持三国杀小程序基于当前画面的任务，以及统一管理游戏脚本。执行期间保留主桌面的鼠标和键盘。项目目录与执行位置的设计参考 [OK 脚本管家](https://github.com/ok-oldking/ok-manager)。

## Windows x64 便携试用包

在本分支的 GitHub Actions 中打开最近一次成功的「Windows portable trial」，下载同一次运行的 `simpleRPA-Windows-x64-Preview` 并完整解压。不要把旧版 Python Releases 当作此便携包。

**打开新版和迁移游戏启动命令是两件事：**`Start-simpleRPA.cmd` 与便携包内的 `run.bat` 都只打开新版界面，不需要 Python/Pixi；带 `--check-launch` 只检查包的文件。若已有 Python，试用包内的 `python main.py` 也会打开同一新版。源码目录可沿用 `python main.py`、`pixi run start` 或 `run.bat`，找到完整新版时优先打开新版；原版录制、流程编辑与 Python 导出仍要用 `python main.py --legacy`、`pixi run start-legacy` 或源码的 `run.bat --legacy`。详见[源码入口说明](../README.md)。

- **不连接任何设备：**双击 `Rehearse-Demo.cmd`。合成示例会列出两次计划点击，并输出 `input_sent: false`。它不发输入、不启动第三方程序、不写队列。
- **试 Windows 子会话：**双击 `Start-simpleRPA.cmd`，打开「子会话」并连接，等到就绪后在任务页运行「子会话试跑」。该任务只读执行器版本，定时默认关闭。它能检查会话启动，不代替游戏动作验收。 包内 `DIAGNOSTICS.md` 说明只读预检、就绪判断、重连失败与待核对处理。
- **验证手头的参考截图：**查看试用包的 `config/VISUAL_CHECKS.md`。已随包附上可手动启用的子会话视觉配置和只读检查脚本，不包含参考截图。

## 启动

1. 安装 Rust、Flutter 和对应的桌面编译工具，在 `rewrite` 目录运行下面的命令。
2. 将 `config/local.example.json` 复制为 `config/local.json`，填入窗口标题、脚本路径和参考截图目录。示例的定时默认关闭。参考截图保留本地原文件名，可放在 `config/references`。
3. 在适合的运行机上启动 Rust 执行器。在 Windows 上用 `simplerpa.exe` 和对应路径。

```sh
cargo build --release --manifest-path engine/Cargo.toml
engine/target/release/simplerpa --config config/local.json verify tree-harvest
engine/target/release/simplerpa --config config/local.json serve
```

Flutter 与执行器使用同一份配置与 SQLite 数据库。设置绝对路径后运行 Flutter，可在顶部启动主执行器。纯 Rust 执行器可在 Flutter 关闭后继续运行。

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

## Windows 本机子会话

子会话通过 Windows 的 RDP ActiveX 控件连接本机的独立桌面。Flutter 管理连接、预览和任务位置。控制器在当前账户下通过任务计划程序把 Rust 执行器启动到 Windows 返回的具体子会话；任务开始前再次核对会话 ID、控制器心跳、RDP 连接和物理控制台 ID。子会话任务与主执行器任务可以并行排队，两个执行器各自领取对应位置的任务。

在 Windows 10/11 的本机物理控制台使用。需要系统提供子会话 API、RDP ActiveX 以及当前账户可创建按需计划任务。构建时需要 Rust、Flutter Windows 工具链与 .NET 8 SDK。

```powershell
# 在 rewrite 目录
cargo build --release --manifest-path engine/Cargo.toml
dotnet publish child-session/SimpleRpa.ChildSession.csproj -c Release -r win-x64 --self-contained true
if (-not (Test-Path config/local.json)) { Copy-Item config/local.child-session.example.json config/local.json }
```

已有 `config/local.json` 时，可将示例的 `child_session` 段合入现有配置。编辑任务目标后，按上面的 Windows Flutter 命令启动。ARM64 Windows 将构建参数和 `helper` 路径一并改为 `win-arm64`。子会话的界面操作如下。

1. 打开「子会话」。仅在系统功能关闭时，点击「启用 Windows 子会话」并在 Windows 授权提示中确认。
2. 点击「连接子会话」。如果 Windows 要求凭据，选择「使用 Windows 凭据登录」。初次可打开预览处理 RDP 连接提示。显式输入的密码仅用于该控制器的连接，由 Windows 凭据窗口输入。
3. 等到显示「子会话已就绪」再安排任务。任务卡片菜单的「移到 Windows 子会话」会保存位置。若该任务在排队或运行，位置锁定到此次运行结束。
4. 点击「隐藏预览」，RDP 控制器和子会话执行器继续运行。预览窗口的关闭按钮也执行隐藏。要结束连接，使用「断开连接」。关闭 Flutter 控制台后，后台控制器仍可保持会话。Windows 注销会结束该登录会话。

配置 `child_session.auto_connect: true` 后，在物理控制台启动主执行器时会请求连接。主执行器可配置为 Windows 登录时启动；Windows 登录和 RDP 认证条件仍由系统提供。临时断开时控制器会尝试重连。断开前已经运行的记录保留为「需要确认」，等待中的任务只由子会话领取，并遵循原有补跑和重试期限。子会话功能集中在项目内，Windows 的证书、远程登录策略和防火墙由系统管理。

可以用下面的命令进行同样的控制。CLI 的任务位置参数使用短横线，配置 JSON 使用下划线。

```powershell
$runner = ".\engine\target\release\simplerpa.exe"
& $runner --config config/local.json session connect
& $runner --config config/local.json location home-to-tree child-session
& $runner --config config/local.json enqueue home-to-tree
& $runner --config config/local.json status
```

「子会话可运行」须同时满足独立 Windows 会话验明和当前执行器心跳，连接 RDP 或显示预览不等于就绪。临时传输故障按上限自动重连；主动断开、注销、认证或权限失败不会重放任务。系统细节和只读 CLI 预检见[子会话排查](child-session/DIAGNOSTICS.md)。

## 运行位置

| 目标 | 运行方式 |
| --- | --- |
| Windows 子会话 | 本机独立 RDP 桌面，可在子会话运行窗口动作、项目启动器和自定义脚本。 |
| Windows 窗口 | 用精确且唯一的窗口标题定位。通过 PrintWindow 读客户区，通过窗口消息发点击。空白截图、多个同名窗口和不支持后台渲染的程序会报错。 |
| 安卓设备或模拟器 | 使用 `{"backend":"adb","adb":"adb","serial":"设备序列号"}`。截图和按键发往指定设备。主桌面可继续使用。 |
| 第三方游戏脚本与自定义程序 | 也可部署在独立的虚拟机或专用运行机，然后加 `--isolated-worker` 启动。此参数声明部署位置，虚拟机本身由部署环境提供。 |

## 旧版迁移和三国杀截图优化

在 Flutter 打开「旧脚本导入」，选自己的 `.rpa.json` 或 `.scripts.json`。导入页可重排、启停、修正过期路径、调节队列速度和有限循环。导入前先验证；确认后创建新的子会话任务，原文件与其他配置不变，定时关闭。保存不运行。已就绪的子会话可手动排队；需要每天运行时，再指定时间和时区。

旧「启动命令」登记（通常为用户目录的 `.simpleRPA/launch_commands.json`）在同一页单独选取和核对，仅迁移用户批准的本机原生程序和独立参数，不重放原始 Shell、批处理、协议、调试或注入命令。也可以跳过启动，在子会话自行打开目标。旧 HWND、模糊标题和隐藏任务栏设置不会复用。模板可嵌在脚本、同目录或 `.images/` 中；缺失模板不会用相似图代替。旧鼠标扩展动作只处理明确的窗口相对坐标；普通单键、Unicode 文本和目标窗口截图有额外条件。系统快捷键、依赖前台输入的旧脚本和整屏截图不运行，也不会退回控制主桌面。实际动作支持边界、等待窗口与重新确认文件变化见[旧版导入说明](engine/LEGACY_IMPORT.md)。

可先用 `verify` 检查脚本与模板是否齐全，再用 `rehearse` 在本地截图上重走旧版动作路径。它会列出计划点击，输入缺失或不匹配就报告，不猜测按钮位置；不连接游戏、不发送输入。示例和参数见[离线演练说明](engine/REHEARSAL.md)。

新版安全日常动作只移植经过验证的首页、日常、元宝树收获及浇水状态。它不会代跑尚未验证的签到、抽签或其他领奖；结束记录明确区分「部分完成」、计划演练与需核对。素材准备、隔离要求及预检入口见[安全日常队列](engine/DAILY_QUEUE.md)（便携包内 `DAILY_QUEUE.md`）。公开包不包含用户原始队列或参考截图。

视觉任务先确认页面和对应区域，再找按钮，并在两帧稳定匹配后单击。元宝树只匹配「收获」，并确认转为浇水状态，已处于该状态时不重复点。商城和礼包入口仅识别各自槽位的「免费」标签，不把铜币店、价格按钮或仅露出部分文字的按钮当成替代。首日七日礼只识别截图明确展示的日次和「可领取」状态。

首页到日常、从日常进入元宝树、七日礼与抽签，以及元宝树的收获完成态均有相应的结果画面用于验证。其它领取入口没有结果画面，发送后记录为「已发送，待验证」，不能保证到账。入口可独立配置，也可通过 `then` 顺序编排；`home-to-tree`、`home-to-sign`、`home-to-fortune` 使用首页为起点，独立领取任务需先位于相应页面。

视觉截图带微信外框或只截取游戏内容时可按比例适配。视口外还有其它界面时，配置运行截图中的像素区域 `viewport: [x, y, width, height]`。下列命令只读指定截图，输出页面匹配、候选点击坐标和是否识别到完成态。

```sh
engine/target/release/simplerpa --config config/local.json preview tree-harvest /path/to/frame.webp
```

17 张参考图和 21 项视觉任务共做了 357 次离线检查：21 个计划点击均落在预期按钮内，其他 336 个组合均未给出点击候选，5 项任务的 6 个完成态结果符合预期。这个结果只覆盖提供的参考画面，不代表真实游戏已点击或奖励已领取。[独立复验方法](config/VISUAL_CHECKS.md)不需要将截图纳入仓库。

旧示例的有效执行路径至少缺少 `capture_1772218897.png`、`capture_1772224598.png` 和 `capture_1774119935.png`。另外，招募脚本的一项未走到的组定义引用了缺失的 `capture_1773804092.png`。完整的旧版队列在开始前会报告缺少的模板。截图配置是另一条可独立测试的运行路径，参考截图本体没有收入公开仓库。

## 定时、断网和版本更新

定时、运行和维护状态保存于 SQLite。每日时间按任务的 IANA 时区解释。关闭 Flutter 不停调度；手动改任务文件后需重启执行器，从界面编辑每日时间则即时写入数据库。

- 每日任务先在 `catch_up_seconds` 内获得执行资格（最少预留 30 秒给轮询）。第一次开始准备检查后，再独立计时 `retry_window_seconds`。重启或反复检查不会延长窗口。过期任务不补点，也不追赶超出补跑窗口的历史日期。
- 端口不可达、就绪文件未写好或就绪探测未通过时，后台每 5、10、20、40 秒再检查，之后最多每 60 秒一次，直至原截止时间。这些检查不消耗动作的 `retry_limit`。执行后只有被归类为安全的临时失败才使用原先的有限次数重试。网络探测只验证 TCP 可连接，不能说明账号已登录或游戏页面已就绪。
- 使用 `ready_file` 时，更新开始前移除标记，成功后原子写入内容 `ready`。兼容 UTF-8 与带 BOM 的 UTF-16 PowerShell 标记。可选 `update_probe` 必须是可信本地、可重复的就绪查询；实际更新仍由游戏自身的启动器负责。未实现远程下载安装或自动回滚。
- 整机升级前执行 `simplerpa --config PATH maintenance pause`。只有返回 `drained: true` 时，才表示本数据库的新版调度器已没有检查中或运行中的任务。若为 false，轮询 `maintenance status`，不要强关运行中的任务。暂停跨重启持续，已到期的任务仍会过期。更新完成并确认可用后执行 `maintenance resume`。升级旧程序前应先关闭旧执行器（旧执行器不识别维护锁）。
- 准备检查时重启会重新检查；执行中中断或结果不明确会标为待核对，并挡住该任务的后续运行，其他任务不受影响。检查目标设备上的实际结果后，执行 `resolve JOB SLOT --outcome done` 或 `--outcome skipped`。两者都不会重放这条记录；确有必要时另行入队。
- `status` 报告 `attempts`（动作执行尝试）、`preflight_waits`（准备未通过次数）、`available_at`（下次可查时间）和 `deadline`（当前阶段截止时间，Unix 秒）。`history [JOB]` 查看最近 100 次状态变化。历史按约一万条轮替；安装此版本之前的旧队列行会保留，但不能回溯生成旧状态转移。

外部适配器只有显式设置 `retry_safe: true` 且返回 75 时，才会在动作已启动后自动重试。界面的「维护与更新」支持暂停领取、查看在途任务和恢复；人工核对使用「完成」或「跳过」，不自动重放。维护锁只约束读取同一数据库的新版执行器，不会停止操作系统或游戏更新。

## 项目目录

Flutter 支持按游戏或项目名称搜索 22 个上游项目，按启动预设筛选。目录会生成本地配置草稿，不会下载、安装或自动启动第三方项目；请先核对路径，再手动加入本地配置。9 个项目附有根据上游队列配置整理出的 Windows 启动预设，可用：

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

设置 `"wmpf": {"enabled": true, "cdp_port": 62666}` 后，Flutter 会显示现有 [WMPF Rust 调试器](https://github.com/E7G/wmpf-debugger-rust) 本机端口的可达状态。此入口默认关闭；关闭时不探测。开启后只读本机回环 TCP 端口，区分未检测、不可达与可达。端口可达不等于确认了服务身份或调试器已附加。本程序不会启动或附加调试器，也不向其他进程注入代码。WMPF 状态不参与自动化输入和调度。

## 验收范围

- Windows 试用包自检两种无 Python/Pixi 入口、文件选择插件和实际打包 CLI。用隔离的合成配置验证旧命令登记、只读导入预览、按修订号保存、无输入演练、每天定时持久化与仅子会话入队；不启动会话、工作进程或目标应用。
- 命令行集成测试启动实际执行器，用回环端口与本地就绪文件模拟断网和更新，用无副作用的版本检查验证恢复后只执行一次；也覆盖持久维护暂停、重启、人工核对以及离线脚本演练。
- Rust 单元测试覆盖时区和夏令时补跑、SQLite 去重、组循环、图片匹配、Windows 会话身份校验和按位置领任务。Flutter 测试覆盖子会话导航、预览命令和窄窗口布局。截图预览可以在离线环境验证正例和相邻付费按钮的反例。
- GitHub Windows 构建另在受控虚拟机中启用自有合成窗口测试，验证批准的原生程序启动、复用已有窗口，以及向目标投递单击消息；这不是真实游戏或 RDP 子会话测试。
- 交互实测需在 Windows 本地登录后验证独立桌面、会话 ID、任务实际进程位置与断线重连；游戏动作还需 Windows 微信小程序或指定 ADB 实例。缺失的旧版模板、游戏更新导致的 UI 漂移，以及第三方项目安装后的运行均需在对应环境验收。
