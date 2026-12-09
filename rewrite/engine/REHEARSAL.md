# 离线演练旧版脚本

给执行器真实的 `.rpa.json` 或 `.scripts.json` 和准备好的观察帧，它会走与正式执行相同的动作、嵌套组、条件和重复逻辑，输出**将要发送的点击**。演练不连接设备或会话，不运行启动器，不写入任务队列，也不等待配置的动作延时。它不能证明游戏实际接收了点击。

从 `rewrite/engine` 试一个完全独立的例子：

```sh
cargo run --locked -- --config examples/rehearsal/config.json rehearse offline-demo
```

结果中 `input_sent` 应为 `false`，`trace.clicks` 应只有 `(12,18)` 左键、`(54,30)` 右键两项，`simulated_wait_seconds` 应为 5。示例不会创建配置里的数据库。

试自己的脚本时，在配置里定义类型为 `legacy` 的任务，然后运行：

```powershell
.\simplerpa.exe --config .\config\local.json verify my-job
.\simplerpa.exe --config .\config\local.json rehearse my-job --frames .\screen-before.png --frames .\screen-after.png
```

- 每个**实际走到**的 `image_check`、`image_click` 或 `image_wait_click` 按顺序消耗一张目标客户区截图。GUI 中反复观察等待的过程在离线时简化为一张最终观察帧；切勿把待验证的游戏画面替换成模板本身来证明成功。
- 条件跳过的步骤不消耗截图。截图不足、过多、损坏，或需要点击的模板未匹配时，命令返回非零，不会偷偷重复上一张图。单纯检查未匹配时，变量为假，可验证正确跳过的分支。
- 老记录里的绝对路径按本地脚本目录重定位。模板可放在脚本自带的 `embedded_images`、脚本目录或其 `.images/` 子目录。不要用随意选择的相似图片冒充缺失模板。
- 预检限制嵌套和展开后的动作总量（每个计划不超过十万步）、文件大小（32 MiB）和图像尺寸（不超过 8,388,608 像素）；被拒绝时请拆分计划或裁小参考图，而不要绕开检查。
