namespace SimpleRpa.ChildSession;

internal enum DisconnectKind { Transport, Credentials, Policy, Stopped, Unknown }

internal static class Recovery
{
    // Only documented transport reasons are eligible for automatic retry.
    // Unknown initial failures must not repeatedly submit credentials.
    internal static DisconnectKind Classify(int reason, int extended) => (reason, extended) switch
    {
        (_, 7 or 8 or 9) or (1030 or 1286 or 1542 or 1798 or 2056 or 2310 or 2566 or 2822 or 2823 or 3079 or 3335 or 3591 or 5639 or 5895 or 6919 or 7175 or 8711, _) => DisconnectKind.Policy,
        (_, 10) or (2055 or 2567 or 3847 or 4615 or 8455, _) => DisconnectKind.Credentials,
        (_, 1 or 2 or 3 or 5 or 11 or 12) or (1 or 2, 0) => DisconnectKind.Stopped,
        (260 or 264 or 516 or 772 or 1028 or 1796, 0) => DisconnectKind.Transport,
        _ => DisconnectKind.Unknown,
    };

    internal static bool IsLogonFailure(int reason) => reason is -1 or 0 or 1 or 2
        or unchecked((int)0xc000006d) or unchecked((int)0xc000006e) or unchecked((int)0xc0000224);

    internal static DisconnectKind LogonFailure(int reason) =>
        reason is -1 or unchecked((int)0xc000006e) ? DisconnectKind.Policy : DisconnectKind.Credentials;

    internal static string Message(string code) => code switch
    {
        "starting" => "正在启动 Windows 子会话控制器。",
        "transport_connect" => "正在通过 Windows 创建本机独立桌面。",
        "waiting_for_activation" => "等待 Windows 登录及确认子会话身份。",
        "connected" => "已验证独立 Windows 桌面，正在检查执行器。",
        "worker_retry" => "执行器尚未启动，稍后重试；不会在主桌面运行。",
        "worker_unavailable" => "Windows 未能在子会话中启动执行器。请检查任务计划程序后重连。",
        "transport_retry" => "本机 RDP 连接暂时中断，将自动尝试恢复。",
        "retry_exhausted" => "连接重试已达到上限，请检查 Windows 连接后手动重连。",
        "credentials_required" => "Windows 要求认证。请使用当前 Windows 账户重新连接。",
        "credential_dialog" => "等待 Windows 凭据窗口确认。",
        "credentials_cancelled" => "已取消认证，未自动重试。",
        "authentication_warning" => "Windows 正在检查认证。请打开预览查看系统提示。",
        "policy_denied" => "Windows 策略、服务器认证或账户权限阻止了连接。未自动重试。",
        "remote_closed" => "Windows 会话已断开或注销，未自动重连。",
        "user_disconnected" => "已主动断开，未自动重连。",
        "disconnecting" => "正在停止子会话执行器并断开连接。",
        "not_console" => "只能从本机物理控制台启动子会话。",
        "not_enabled" => "Windows 子会话尚未启用。",
        "controller_conflict" => "本机已有另一个子会话控制器，未启动第二个。",
        "account_mismatch" => "无法确认子会话使用同一 Windows 账户，未启动执行器。",
        "control_channel_unavailable" => "子会话本地控制通道不可用，已停止派发。",
        "worker_policy_denied" => "Windows 任务计划程序拒绝了执行器请求，未自动重试。",
        "controller_stopped" => "控制器已退出，任务不会切到主桌面。",
        "rdp_unavailable" => "Windows RDP 控件不可用，未启动执行器。",
        "connection_unconfirmed" => "Windows 未确认子会话就绪。请打开预览或使用 Windows 凭据重连。",
        _ => "Windows 子会话未就绪，没有在主桌面运行。",
    };
}

internal sealed class RetryBudget
{
    private static readonly int[] DelaySeconds = [2, 5, 12, 25, 45];
    internal int Attempt { get; private set; }
    internal long DueAt { get; private set; }
    internal int? Remaining(long now) => DueAt == 0 ? null : (int)Math.Max(0, (DueAt - now + 999) / 1000);
    internal bool CanRun(long now) => DueAt != 0 && now >= DueAt;

    internal bool Schedule(long now)
    {
        if (Attempt == DelaySeconds.Length)
            return false;
        DueAt = now + (long)DelaySeconds[Attempt++] * 1000;
        return true;
    }

    internal void ClearDue() => DueAt = 0;
    internal void Reset() { Attempt = 0; DueAt = 0; }
}
