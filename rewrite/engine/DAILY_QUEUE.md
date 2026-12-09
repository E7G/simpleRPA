# 新版安全日常队列

导入当前的 .scripts.json，不要选历史 .bak 或 .scripts.json.backup-*。只启用经过预检的 daily_rewards_auto 动作。禁用条目不会作为自动回退。这个入口允许在已配置的 Windows 子会话或明确隔离的 Windows VM 中运行；不读取主桌面、不上传画面、不运行开放式 AI 指令。

## 现在能运行什么

当前版本仅移植有参考图和后续状态的路径：**首页 → 日常 → 元宝树 → 收获 → 检查浇水状态**。已经在日常或元宝树时可从能识别的页面接续；已经显示浇水状态时不再点击。每处点击需要连续两帧定位；点击后未识别到预期状态就停止，最多三次输入。不会购买、招募、使用道具、看广告、处理未知弹窗或回退到坐标脚本。

收获后的截图只能证明对应界面状态，不能代表所有日常奖励到账。签到、抽签、游戏圈、俸禄、战令和其他活动未纳入此执行入口；它的运行记录会明确显示「部分完成」或停止原因。新版的 ai_visual_task（例如开放式返回首页或招募脚本）会在启用或单独导入时明确拒绝，不会模拟成功。禁用条目不预检、不执行；启用其他旧条目不能与安全入口混跑。

保留脚本的 max_duration（1 到 600 秒，含等待启动与识别）；dry_run:true 只观察已打开的隔离窗口，不启动应用、不发输入。历史 keep_offscreen 不会复原窗口位置、任务栏或尺寸；带有 window_client_size 的普通坐标队列会校验实际客户区，不匹配就停止。安全视觉入口自身用参考图识别，不盲目按那个尺寸缩放坐标。

## 准备素材、校验和演练

1. 保存旧队列及同目录脚本；老 Windows 绝对路径会按本地同名文件查找。源文件保持原样。
2. 把已有原名参考图放入任务配置旁的 references/。该目录只需已验证首页、日常、元宝树可收获、元宝树浇水四帧；预检列出缺失的具体文件名。若原文件不在默认位置，CLI 可选 --daily-references DIRECTORY。不要用相似图假冒原始模板；截图与目标版本不符时应重做校准，而不是点击固定坐标。GitHub 源码和公开构建不含私人图。
3. 检查完整窗口标题。如果保留启动程序，必须在当前电脑重选过期的本地程序，逐项核对并批准。若目标已在隔离会话打开，可以明确使用 --skip-launch。保存新任务本身不会运行，也不会启用定时。
4. 可先使用 rehearse 传入按顺序观察的参考画面。结果的 input_sent 始终是 false。只有亲自检查 Windows 子会话和当前实际界面，才能验证设备上的真实效果。

~~~powershell
$bin = ".\simplerpa.exe"
$cfg = ".\config\local.json"
$queue = "C:\MyScripts\Daily.scripts.json"
$opt = @("--id","daily-safe","--skip-launch")
$review = & $bin --config $cfg import-legacy $queue @opt | ConvertFrom-Json
$review
if ($review.ready) {
  & $bin --config $cfg import-legacy $queue @opt --apply --expected-revision $review.revision
}
& $bin --config $cfg verify daily-safe
~~~

预检只读。如果原始队列或已验证的截图改变，先重新验证，不自动沿用旧批准。若旧版本的同名任务仍有定时，先关停旧任务，再决定是否启用新任务，以免重复。
