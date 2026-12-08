using System.ComponentModel;
using System.Runtime.InteropServices;

namespace SimpleRpa.ChildSession;

[ComImport]
[Guid("302D8188-0052-4807-806A-362B628F9AC5")]
[InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
internal interface IRdpExtendedSettings
{
    void SetProperty([MarshalAs(UnmanagedType.BStr)] string name, [In, MarshalAs(UnmanagedType.Struct)] ref object value);
}

internal sealed class RdpControl() : AxHost("A0C63C30-F08D-4AB4-907C-34905D770C7D")
{
    public object Client => GetOcx() ?? throw new InvalidOperationException("Windows RDP 控件未初始化。");
}

internal sealed class SessionWindow : Form
{
    private readonly Settings settings;
    private readonly uint parent;
    private readonly bool promptOnStart;
    private readonly RdpControl control = new() { Dock = DockStyle.Fill };
    private readonly ScheduledAgent agent;
    private readonly CancellationTokenSource closing = new();
    private readonly System.Windows.Forms.Timer poller = new() { Interval = 1000 };
    private uint? child;
    private bool preview;
    private bool closeRequested;
    private bool requested;
    private bool connecting;
    private int attempts;
    private DateTimeOffset reconnectAt;
    private DateTimeOffset launchAt;
    private bool promptQueued;
    private bool credentialPromptOpen;
    private Rectangle previewBounds;
    private string error = "";

    public SessionWindow(Settings settings, uint parent, bool promptOnStart)
    {
        this.settings = settings;
        this.parent = parent;
        this.promptOnStart = promptOnStart;
        agent = new ScheduledAgent(settings);
        Text = "simpleRPA · 子会话预览";
        StartPosition = FormStartPosition.Manual;
        MinimumSize = new Size(640, 440);
        var display = Screen.PrimaryScreen!.WorkingArea;
        previewBounds = new Rectangle(display.X + 28, display.Y + 28, Math.Min(display.Width - 56, 1120), Math.Min(display.Height - 56, 760));
        ((ISupportInitialize)control).BeginInit();
        Controls.Add(control);
        ((ISupportInitialize)control).EndInit();
        Park();
        Shown += (_, _) =>
        {
            _ = Task.Run(() => ControlChannel.Listen(settings.PipeName, command => BeginInvoke(() => HandleCommand(command)), closing.Token));
            poller.Start();
            RequestConnection(this.promptOnStart);
        };
        poller.Tick += (_, _) => Tick();
        Resize += (_, _) =>
        {
            if (preview && WindowState == FormWindowState.Minimized)
                Park();
        };
        FormClosing += (_, eventArgs) =>
        {
            if (!closeRequested && eventArgs.CloseReason == CloseReason.UserClosing)
            {
                eventArgs.Cancel = true;
                Park();
            }
        };
        FormClosed += (_, _) =>
        {
            poller.Stop();
            poller.Dispose();
            closing.Cancel();
            agent.Dispose();
            try { if (Connected != 0) ((dynamic)control.Client).Disconnect(); }
            catch (Exception) { }
            settings.Write("disconnected", "子会话控制器已退出。");
        };
    }

    protected override bool ShowWithoutActivation => !preview;

    private short Connected => (short)((dynamic)control.Client).Connected;

    private void Park()
    {
        if (preview && WindowState == FormWindowState.Normal)
            previewBounds = Bounds;
        preview = false;
        WindowState = FormWindowState.Normal;
        ShowInTaskbar = false;
        Opacity = 0.01;
        FormBorderStyle = FormBorderStyle.None;
        var screens = SystemInformation.VirtualScreen;
        Bounds = new Rectangle(screens.Right + 32, screens.Bottom + 32, Math.Max(640, previewBounds.Width), Math.Max(440, previewBounds.Height));
    }

    private void ShowPreview()
    {
        preview = true;
        Opacity = 1;
        FormBorderStyle = FormBorderStyle.Sizable;
        Bounds = previewBounds;
        ShowInTaskbar = true;
        Show();
        Activate();
    }

    private void HandleCommand(string command)
    {
        switch (command)
        {
            case "connect": RequestConnection(false); break;
            case "login": RequestConnection(true); break;
            case "preview": ShowPreview(); break;
            case "hide": Park(); break;
            case "disconnect": closeRequested = true; Close(); break;
        }
    }

    private void RequestConnection(bool prompt)
    {
        if (child.HasValue || credentialPromptOpen)
            return;
        if (connecting)
        {
            if (!prompt)
                return;
            try { if (Connected != 0) ((dynamic)control.Client).Disconnect(); }
            catch (COMException) { }
        }
        requested = true;
        attempts = 0;
        reconnectAt = DateTimeOffset.MinValue;
        promptQueued = prompt;
        error = "";
        Tick();
    }

    private void Tick()
    {
        if (credentialPromptOpen)
            return;
        if (!requested)
        {
            settings.Write(error == "" ? "disconnected" : "error", error, preview);
            return;
        }
        var now = DateTimeOffset.UtcNow;
        try
        {
            control.CreateControl();
            var connected = Connected;
            if (connected == 1)
            {
                var active = Native.ActiveChild(parent);
                if (active.HasValue)
                {
                    connecting = false;
                    attempts = 0;
                    if (child != active)
                    {
                        agent.Dispose();
                        child = active;
                        launchAt = now;
                    }
                    settings.Write("connected", "独立 Windows 桌面已连接。", preview, active, parent);
                    if (now >= launchAt && !agent.Running)
                    {
                        launchAt = now.AddSeconds(10);
                        agent.Start(active.Value, parent);
                    }
                    error = "";
                    return;
                }
                if (now < reconnectAt)
                {
                    settings.Write("connecting", "等待 Windows 创建并激活子会话。", preview);
                    return;
                }
                ((dynamic)control.Client).Disconnect();
            }

            if (child.HasValue)
            {
                agent.Dispose();
                child = null;
                reconnectAt = now.AddSeconds(5);
            }
            if (now < reconnectAt)
            {
                settings.Write("connecting", error == "" ? "正在连接或等待重连。" : error, preview);
                return;
            }
            if (attempts >= 5)
                throw new InvalidOperationException("多次尝试后子会话仍未就绪，请检查 Windows 凭据和连接提示。");
            if (connected == 2)
                ((dynamic)control.Client).Disconnect();
            attempts++;
            connecting = true;
            reconnectAt = now.AddSeconds(25);
            var prompt = promptQueued;
            promptQueued = false;
            if (!BeginConnection(prompt))
            {
                requested = false;
                connecting = false;
                settings.Write("disconnected", "已取消 Windows 凭据提示。", preview);
                return;
            }
            settings.Write("connecting", "正在创建本机 RDP 子会话。", preview);
        }
        catch (Exception failure)
        {
            error = failure.Message;
            if (child.HasValue)
            {
                settings.Write("agent_error", error, preview, child, parent);
                return; // Retry starting the worker on the next launch interval.
            }
            connecting = false;
            requested = false;
            settings.Write("error", error, preview);
        }
    }

    private bool BeginConnection(bool prompt)
    {
        var instance = control.Client;
        object enabled = true;
        ((IRdpExtendedSettings)instance).SetProperty("ConnectToChildSession", ref enabled);
        dynamic rdp = instance;
        rdp.Server = "localhost";
        rdp.DesktopWidth = settings.Width;
        rdp.DesktopHeight = settings.Height;
        rdp.ColorDepth = 32;
        dynamic advanced = rdp.AdvancedSettings9;
        advanced.EnableCredSspSupport = true;
        advanced.AuthenticationLevel = 2u; // Warn when server authentication fails.
        advanced.SmartSizing = true;
        advanced.RedirectClipboard = false;
        advanced.RedirectDrives = false;
        advanced.RedirectPrinters = false;
        advanced.RedirectPorts = false;
        advanced.RedirectSmartCards = false;
        advanced.AudioRedirectionMode = 2u;
        if (prompt)
        {
            // Keep the authentication surface visible for a user-initiated login.
            ShowPreview();
            (string User, string Password)? credential;
            credentialPromptOpen = true;
            try { credential = Native.Prompt(Handle); }
            finally { credentialPromptOpen = false; }
            if (credential is null)
                return false;
            var (user, password) = credential.Value;
            if (!Native.IsCurrentUser(user))
                throw new InvalidOperationException("只能连接当前 Windows 账户的子会话。");
            var parts = user.Split('\\', 2);
            if (parts.Length == 2)
                rdp.Domain = parts[0];
            rdp.UserName = parts[^1];
            rdp.AdvancedSettings2.ClearTextPassword = password;
        }
        rdp.Connect();
        return true;
    }
}
