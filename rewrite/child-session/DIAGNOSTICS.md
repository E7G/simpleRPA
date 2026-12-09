# Windows 子会话状态与排查

请从本机物理控制台运行。使用同一试用包里的 Flutter、Rust 执行器和子会话控制器；更新前先退出旧控制器。新执行器不会接受旧控制器的会话凭证文件。此模式只连接本机，不能代替远程桌面或 Windows 登录系统。

- **预检**：`simplerpa.exe --config config/local.json session preflight` 显示功能是否启用、控制器是否就绪、是否在物理控制台、队列与执行设备。不会启动子会话、弹出认证窗口、创建新队列或改动原有任务。已有队列用只读方式查看；无法读取时会报告错误。
- **连接**：等待「子会话可运行」。仅 RDP 建立、窗口显示或任务计划程序返回成功都不表示执行器已就绪。控制器要先确认 [WTS 返回的是当前控制台的子会话](https://learn.microsoft.com/windows/win32/api/wtsapi32/nf-wtsapi32-wtsgetchildsessionid)，再结合 Windows 账户 SID、活跃 RDP 会话、当前连接标识和执行器心跳。失败不会转到主桌面。
- **预览**：打开、最小化、关闭预览窗口都不主动断开。隐藏预览时保持同一个 Windows 窗体和 RDP 控件，不把控件最小化。Windows 锁定、注销、版本行为或组策略仍可能结束连接。
- **重连与安全**：只对已知的短暂传输错误退避（2、5、12、25、45 秒）；手动断开、注销、权限/认证错误和不明错误不自动重试。认证失败时使用当前 Windows 账户与系统凭据窗口。不在许可中保存密码，也不在自动重连中再次送出手输密码。若 Windows 显示认证或证书策略提示，请按系统要求处理，不要关闭认证。
- **主动断开**：执行器正在准备检查或运行时会拒绝断开。确认后断开会持续停止自动连接，直到显式重新连接；排队任务保留。异常中断时，下一次启动执行器会把未确认的运行转入「待核对」，不会直接重放。这不等于取消已经被目标程序接收的操作。
- **仍然显示等待执行器**：检查 Windows 的任务计划程序能否在此账户的指定子会话中创建按需任务。不要把任务改为主桌面、管理员或其他用户运行。可以检查 `session preflight` 的 `reason_code`、`native_code`、`extended_code` 和两个心跳时间；其中的时间为 Unix 秒。诊断不会输出账户名称或密码。
- **旧版试用包和新版混用**：先在旧版里通过「断开」关闭旧控制器，再用新版完整 ZIP。不要复制旧版执行器或旧版辅助程序到新版目录。

## 测试范围

`dotnet run --project rewrite/child-session/tests/RecoveryTests.csproj -c Release` 测试退避、权限/认证区分、注销、未知故障。Rust 测试模拟错误 Windows 会话、旧运行标识、过期心跳和并发断开。环境具备真实 Windows 控制台时，可用便携包的「子会话试跑」验证登录、隐藏和重连。这些离线测试不能替代真实 Windows RDP 或目标应用测试。

实现参考：Microsoft 的 [RDP ActiveX 事件](https://learn.microsoft.com/windows/win32/termserv/imstscaxevents-interface)、[断开原因](https://learn.microsoft.com/windows/win32/termserv/imstscaxevents-ondisconnected)和 [任务计划程序的指定会话启动](https://learn.microsoft.com/windows/win32/api/taskschd/nf-taskschd-iregisteredtask-runex)。
