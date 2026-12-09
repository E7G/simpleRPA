# 导入旧版脚本、队列和启动命令

新版的「旧脚本导入」支持逐项核对旧版 .rpa.json 与 .scripts.json。选择原文件后可调整顺序、启用状态、单项延时与重复、整队速度、循环次数，并修正过期的脚本路径。建议先把旧素材保存在当前 Windows 机器：模板可嵌在原脚本、放在其同目录或 .images/。缺少原模板时，执行器会指出路径并停止；不会换用相似图，也不会把缺失动作当成已完成。

1. 先连接 Windows 子会话。在导入页选择脚本或队列；若没有可靠标题，填子会话中目标的**完整窗口标题**。必须只匹配一个窗口。旧 HWND 不能跨会话复用，旧启动命令的标题片段也不用于实际输入。新版不会隐藏任务栏或占用主桌面。
2. 如需启动程序，在同一页核对队列保存的命令或选取旧版 launch_commands.json（通常在旧用户目录的 .simpleRPA/ 下）。仅有 ID 的队列可以从该文件找回对应命令。可用格式必须是本机原生 .exe 与独立参数；过期路径重新选择安装好的程序。Shell、批处理、系统协议、调试器、挂接、注入和提升权限不受支持。选定本地 exe、参数和工作目录后再批准。也可明确不迁移启动，让用户自己在子会话打开目标。
3. 点「验证」直到就绪后保存为新任务。原文件不会被修改，配置的其他任务及设置也不被覆盖。计划刚保存不会自动运行，定时默认关闭。之后可在该任务上手动入队，或明确设置定时。执行器空闲时读入新配置，不需为此重连已就绪的子会话。
4. 执行之前会再次验证已保存的脚本和模板。改变任一相关脚本或模板后，必须重新验证并用新任务 ID 导入。启动文件更新后要重新确认，不能静默启动替换的程序。选择新 ID 也避免继承该 ID 的历史队列或定时。

运行时先检查精确窗口。若已经打开，不重复启动；否则最多尝试一次已批准的直接程序，等待旧版设置的启动后延时及窗口就绪，再按已保存顺序执行。不会等待游戏进程退出才开始。受管任务结束时可能回收该任务启动的进程，不保证游戏跨任务常驻。执行器不能保证真实目标应用接受了窗口消息，因此旧脚本成功投递输入记录为「已发送，待验证」，不是奖励到账。启动后窗口未出现或动作中断需要人工核对，不会自动重放可能已产生的动作。旧版无限循环要明确改为有限次数。

## 旧动作支持范围

| 动作 | 运行条件 |
|---|---|
| 相对单击、图片定位/检查/等待点击、动作组、延时、有限重复 | 保留脚本语义；图片和总计划需通过预检。 |
| 鼠标单击/双击/右击、移动、拖动、滚轮 | 必须有明确的客户区相对坐标。窗口必须支持标准后台消息。没有坐标、旧版屏幕绝对坐标和依赖物理光标的动作不会回退到主桌面。 |
| 普通单键、Unicode 文本 | 由目标程序接收后台消息。仅支持已列入的普通键；快捷键只支持单键形式，不模拟 Ctrl、Alt 等组合键和系统键。 |
| 截图 | 仅目标窗口，不是桌面；执行器环境需设置 SIMPLERPA_SCREENSHOT_DIR 为已有本机目录，脚本使用简单 PNG 文件名。不会覆盖已有文件或重复写同一路径；图片导入页并不替你创建目录。 |

Windows 后台扩展动作不能用原版离线演练模拟。官方自动化测试仅在明确启用的 GitHub Windows 虚拟机中用合成目标窗口检查；不会操作你的桌面或游戏。

## CLI（PowerShell）

以下操作均由用户在自用 Windows 安装中执行。预览不会写配置、开数据库或连接 Windows 会话。

~~~powershell
$exe = '.\simplerpa.exe'
$cfg = '.\config\local.json'
$q = 'C:\MyScripts\Daily.scripts.json'
$reg = "$HOME\.simpleRPA\launch_commands.json"
& $exe --config $cfg legacy-commands $reg

$opt = @('--id','daily-v1','--title','精确窗口标题',
  '--legacy-command-file',$reg,'--legacy-command-id','原命令ID',
  '--launch-exe','C:\Program Files\Example\Example.exe','--launch-arg=--ordinary-flag',
  '--approve-launch')
$review = & $exe --config $cfg import-legacy $q @opt | ConvertFrom-Json
$review
# Compare the proposal to your intention before applying it.
if ($review.ready) {
  & $exe --config $cfg import-legacy $q @opt --apply --expected-revision $review.revision
}
& $exe --config $cfg verify daily-v1
& $exe --config $cfg enqueue daily-v1 --require-location child-session
~~~

单脚本可省略队列命令参数。选择不运行旧启动命令时用 --skip-launch。要重排或改参数，可传 --draft path.json：entries 数组通过原序号 index（从零开始）重排，可覆写 enabled、repeat、delay_before 和 path；未列项保持顺序附在末尾。可设置 speed、repeat 和 infinite:false。启动后的延时沿用旧命令的 delay_after_launch（可用 --launch-delay 显式调整）。只有用户自己配置并启动的独立 Windows 虚拟机才使用 --location host --isolated-vm 和 serve --isolated-worker；Windows 主桌面不应使用这一组合。

实际 Windows 子会话、各应用对后台窗口消息的支持，以及游戏更新后的画面，须在对应环境验收。预检、模拟截图或单独导出的启动登记都不等于真实动作运行。

新版仅启用安全日常入口的队列，另见 [新版安全日常队列](DAILY_QUEUE.md)。
