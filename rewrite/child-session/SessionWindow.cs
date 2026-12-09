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
    // Documented IMsTscAxEvents dispatch interface.
    private static readonly Guid EventIid = new("336d5562-efa8-482e-8cb3-c5c0fc7a7db6");
    private readonly List<(int Id, Delegate Callback)> callbacks = [];
    private object? source;

    internal object Client => GetOcx() ?? throw new InvalidOperationException();

    internal void On(int id, Delegate callback)
    {
        source ??= Client;
        ComEventsHelper.Combine(source, EventIid, id, callback);
        callbacks.Add((id, callback));
    }

    internal void Unsubscribe()
    {
        if (source is null)
            return;
        foreach (var (id, callback) in callbacks)
        {
            try { ComEventsHelper.Remove(source, EventIid, id, callback); }
            catch (Exception) { }
        }
        callbacks.Clear();
        source = null;
    }
}

internal sealed class SessionWindow : Form
{
    private readonly Settings settings;
    private readonly uint parent;
    private readonly bool promptOnStart;
    private readonly ScheduledAgent agent;
    private readonly CancellationTokenSource closing = new();
    private readonly System.Windows.Forms.Timer poller = new() { Interval = 500 };
    private readonly RetryBudget connection = new();
    private readonly RetryBudget worker = new();
    private RdpControl? rdpControl;
    private uint? child;
    private string? lease;
    private bool preview;
    private bool closeRequested;
    private long closeAt;
    private bool requested;
    private bool connectPending;
    private bool promptPending;
    private bool credentialPromptOpen;
    private bool loginComplete;
    private bool authenticating;
    private bool workerHasBeat;
    private long connectionDeadline;
    private long transportHealthyAt;
    private long workerDeadline;
    private Rectangle previewBounds;
    private string phase = "idle";
    private string reason = "starting";
    private int? nativeCode;
    private int? extendedCode;
    private Task? controlChannel;
    private string? lastReport;
    private long lastPublish;

    internal SessionWindow(Settings settings, uint parent, bool promptOnStart)
    {
        this.settings = settings;
        this.parent = parent;
        this.promptOnStart = promptOnStart;
        agent = new ScheduledAgent(settings);
        Text = "simpleRPA · 子会话预览";
        StartPosition = FormStartPosition.Manual;
        MinimumSize = new Size(300, 240);
        ShowInTaskbar = false; // Keep the native HWND stable across Park/ShowPreview.
        FormBorderStyle = FormBorderStyle.Sizable;
        var display = Screen.PrimaryScreen?.WorkingArea ?? new Rectangle(0, 0, 1280, 800);
        previewBounds = new Rectangle(display.X + 20, display.Y + 20,
            Math.Max(300, Math.Min(display.Width - 40, 1120)), Math.Max(240, Math.Min(display.Height - 40, 760)));
        Park();
        Shown += (_, _) =>
        {
            controlChannel = Task.Run(() => ControlChannel.Listen(settings.PipeName, Dispatch, closing.Token));
            RequestConnection(this.promptOnStart);
            poller.Start();
        };
        poller.Tick += (_, _) => Tick();
        Resize += (_, _) =>
        {
            if (WindowState == FormWindowState.Minimized)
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
            requested = false;
            child = null;
            lease = null;
            SetPhase("idle", closeRequested ? "user_disconnected" : "controller_stopped");
            DestroyTransport();
            closing.Dispose();
        };
    }

    protected override bool ShowWithoutActivation => !preview;

    private void Park()
    {
        if (preview && WindowState == FormWindowState.Normal)
            previewBounds = Bounds;
        preview = false;
        WindowState = FormWindowState.Normal;
        var screens = SystemInformation.VirtualScreen;
        Bounds = new Rectangle(screens.Right + 32, screens.Bottom + 32, previewBounds.Width, previewBounds.Height);
        Publish();
    }

    private void ShowPreview()
    {
        preview = true;
        Bounds = previewBounds;
        Show();
        Activate();
        Publish();
    }

    private Task<bool> Dispatch(string command)
    {
        var completion = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        try
        {
            BeginInvoke(() =>
            {
                try
                {
                    if (closeRequested)
                    {
                        completion.SetResult(command == "disconnect");
                        return;
                    }
                    switch (command)
                    {
                        case "connect": RequestConnection(false); break;
                        case "login": RequestConnection(true); break;
                        case "preview": ShowPreview(); break;
                        case "hide": Park(); break;
                        case "disconnect":
                            if (settings.ShouldConnect()) { completion.SetResult(false); return; }
                            BeginClose();
                            break;
                        default: completion.SetResult(false); return;
                    }
                    completion.SetResult(true);
                }
                catch (Exception) { completion.SetResult(false); }
            });
        }
        catch (InvalidOperationException) { completion.SetResult(false); }
        return completion.Task;
    }

    private void Publish()
    {
        var now = Environment.TickCount64;
        var budget = phase == "connected" ? worker : connection;
        var signature = $"{phase}|{reason}|{requested}|{preview}|{child}|{lease}|{budget.Attempt}|{nativeCode}|{extendedCode}";
        if (signature == lastReport && now - lastPublish < 1500)
            return;
        lastReport = signature;
        lastPublish = now;
        settings.Write(phase, reason, parent, requested && !closeRequested, preview, child, lease,
            budget.Attempt, budget.Remaining(now), nativeCode, extendedCode);
    }

    private void SetPhase(string next, string cause)
    {
        phase = next;
        reason = cause;
        Publish();
    }

    private void BeginClose()
    {
        if (closeRequested)
            return;
        closeRequested = true;
        requested = false;
        child = null;
        lease = null;
        closeAt = Environment.TickCount64 + 500; // Give the pipe its accepted ack before closing.
        SetPhase("disconnecting", "disconnecting");
        agent.Dispose();
    }

    private void RequestConnection(bool prompt)
    {
        if (!settings.ShouldConnect() || credentialPromptOpen || lease is not null ||
            (requested && !prompt))
            return;
        connectPending = true;
        promptPending = prompt;
        requested = true;
        nativeCode = extendedCode = null;
        connection.Reset();
        worker.Reset();
        SetPhase("connecting", "transport_connect");
    }

    private void DestroyTransport()
    {
        var transport = rdpControl;
        rdpControl = null;
        loginComplete = false;
        authenticating = false;
        connectionDeadline = 0;
        agent.Dispose();
        if (transport is null)
            return;
        transport.Unsubscribe();
        try { if ((short)((dynamic)transport.Client).Connected != 0) ((dynamic)transport.Client).Disconnect(); }
        catch (Exception) { }
        Controls.Remove(transport);
        try { transport.Dispose(); }
        catch (Exception) { }
    }

    private void Lost(DisconnectKind kind, int? code = null, int? extended = null)
    {
        if (closeRequested)
            return;
        var wasActive = lease is not null;
        child = null;
        lease = null;
        nativeCode = code;
        extendedCode = extended;
        worker.Reset();
        workerDeadline = 0;
        workerHasBeat = false;
        if (kind == DisconnectKind.Transport && requested && connection.Schedule(Environment.TickCount64))
            SetPhase("reconnecting", "transport_retry");
        else
        {
            requested = false;
            connection.ClearDue();
            SetPhase(
                kind == DisconnectKind.Stopped ? "idle" :
                kind == DisconnectKind.Credentials || (kind == DisconnectKind.Unknown && !wasActive) ? "auth_required" : "error",
                kind switch
                {
                    DisconnectKind.Transport => "retry_exhausted",
                    DisconnectKind.Credentials => "credentials_required",
                    DisconnectKind.Policy => "policy_denied",
                    DisconnectKind.Stopped => "remote_closed",
                    _ => "connection_unconfirmed",
                });
        }
        DestroyTransport();
    }

    private void Tick()
    {
        try
        {
            var now = Environment.TickCount64;
            if (!settings.ShouldConnect() && !closeRequested)
                BeginClose();
            if (closeRequested)
            {
                if (!credentialPromptOpen && now >= closeAt)
                    Close();
                return;
            }
            if (credentialPromptOpen)
            {
                Publish();
                return;
            }
            if (controlChannel?.IsFaulted == true)
            {
                Abort("control_channel_unavailable");
                return;
            }
            if (!Native.IsPhysicalConsole(parent))
            {
                Abort("not_console");
                return;
            }
            if (connectPending || (requested && connection.CanRun(now)))
            {
                var prompt = promptPending;
                connectPending = promptPending = false;
                connection.ClearDue();
                DestroyTransport();
                StartTransport(prompt);
                return;
            }
            if (!requested || rdpControl is null)
            {
                Publish();
                return;
            }

            var connected = (short)((dynamic)rdpControl.Client).Connected;
            if (connected == 1 && loginComplete && Native.ActiveChild(parent) is uint active)
            {
                if (child != active)
                {
                    // Never reuse an old worker lease when Windows changes the child identity.
                    lease = null;
                    child = null;
                    SetPhase("connecting", "waiting_for_activation");
                    agent.Dispose();
                    child = active;
                    lease = Guid.NewGuid().ToString("N");
                    transportHealthyAt = now;
                    workerDeadline = 0;
                    workerHasBeat = false;
                    worker.Reset();
                    SetPhase("connected", "connected");
                }
                if (now - transportHealthyAt >= 15_000)
                    connection.Reset();
                CheckWorker(active, now);
                Publish();
                return;
            }
            if (lease is not null)
            {
                Lost(DisconnectKind.Transport);
                return;
            }
            if (authenticating)
            {
                SetPhase("auth_required", "authentication_warning");
                return;
            }
            if (connectionDeadline > 0 && now >= connectionDeadline)
            {
                Lost(DisconnectKind.Unknown);
                return;
            }
            if (connected == 1)
                SetPhase("connecting", "waiting_for_activation");
            else
                Publish();
        }
        catch (Native.ChildAccountMismatchException) { Abort("account_mismatch"); }
        catch (Exception) { Abort("rdp_unavailable"); }
    }

    private void Abort(string cause)
    {
        requested = false;
        child = null;
        lease = null;
        connection.ClearDue();
        SetPhase("error", cause);
        DestroyTransport();
    }

    private void CheckWorker(uint active, long now)
    {
        if (lease is null)
            return;
        if (agent.HasLiveBeat(active, lease))
        {
            workerHasBeat = true;
            worker.Reset();
            workerDeadline = now + 6000; // Allow a normal 3-second telemetry gap.
            reason = "connected";
            return;
        }
        if (workerDeadline > now)
            return;
        if (workerDeadline != 0 || workerHasBeat)
        {
            workerDeadline = 0;
            workerHasBeat = false;
            agent.Dispose();
            // Retire every stale worker launch, even if Task Scheduler still reports RUNNING.
            lease = Guid.NewGuid().ToString("N");
            if (!worker.Schedule(now))
            {
                Abort("worker_unavailable");
                return;
            }
            reason = "worker_retry";
            return;
        }
        if (worker.Attempt != 0 && !worker.CanRun(now))
            return;

        worker.ClearDue();
        Publish(); // Rust verifies the new lease before starting.
        workerDeadline = now + 15_000;
        try { agent.Start(active, parent, lease); }
        catch (COMException error) when ((uint)error.HResult == 0x80070005)
        {
            workerDeadline = 0;
            Abort("worker_policy_denied");
        }
        catch (Native.ChildAccountMismatchException) { Abort("account_mismatch"); }
        catch (Exception)
        {
            workerDeadline = 0;
            agent.Dispose();
            lease = Guid.NewGuid().ToString("N");
            if (!worker.Schedule(now))
                Abort("worker_unavailable");
            else
                reason = "worker_retry";
        }
    }

    private void Defer(RdpControl source, Action action)
    {
        // An event from a disposed/replaced ActiveX control must not affect a new attempt.
        BeginInvoke(() =>
        {
            if (ReferenceEquals(source, rdpControl) && !closeRequested)
                action();
        });
    }

    private void StartTransport(bool prompt)
    {
        (string User, string Password)? credential = null;
        if (prompt)
        {
            ShowPreview();
            credentialPromptOpen = true;
            SetPhase("auth_required", "credential_dialog");
            try { credential = Native.Prompt(Handle); }
            finally { credentialPromptOpen = false; }
            if (closeRequested || !settings.ShouldConnect())
                return;
            if (credential is null)
            {
                requested = false;
                SetPhase("idle", "credentials_cancelled");
                return;
            }
            if (!Native.IsCurrentUser(credential.Value.User))
            {
                Abort("account_mismatch");
                return;
            }
        }

        var control = new RdpControl { Dock = DockStyle.Fill };
        rdpControl = control;
        ((ISupportInitialize)control).BeginInit();
        Controls.Add(control);
        ((ISupportInitialize)control).EndInit();
        control.CreateControl();

        control.On(3, new Action(() => Defer(control, () => { loginComplete = true; authenticating = false; })));
        control.On(4, new Action<int>(code => Defer(control, () =>
        {
            int extended;
            try { extended = (int)((dynamic)control.Client).ExtendedDisconnectReason; }
            catch (Exception) { extended = 0; }
            Lost(Recovery.Classify(code, extended), code, extended);
        })));
        control.On(10, new Action<int>(code => Defer(control, () => Lost(DisconnectKind.Unknown, code))));
        control.On(18, new Action(() => Defer(control, () => authenticating = true)));
        control.On(19, new Action(() => Defer(control, () => authenticating = false)));
        control.On(22, new Action<int>(code => Defer(control, () =>
        {
            if (Recovery.IsLogonFailure(code))
                Lost(Recovery.LogonFailure(code), code);
        })));

        var instance = control.Client;
        object childMode = true;
        ((IRdpExtendedSettings)instance).SetProperty("ConnectToChildSession", ref childMode);
        dynamic rdp = instance;
        rdp.Server = "localhost";
        rdp.DesktopWidth = settings.Width;
        rdp.DesktopHeight = settings.Height;
        rdp.ColorDepth = 32;
        dynamic advanced = rdp.AdvancedSettings9;
        advanced.EnableCredSspSupport = true;
        advanced.EnableAutoReconnect = false; // One controller owns retries, not both ActiveX and this app.
        advanced.AuthenticationLevel = 2u; // Keep Windows' standard server-authentication warning.
        advanced.SmartSizing = true;
        advanced.RedirectClipboard = false;
        advanced.RedirectDrives = false;
        advanced.RedirectPrinters = false;
        advanced.RedirectPorts = false;
        advanced.RedirectSmartCards = false;
        advanced.AudioRedirectionMode = 2u;
        if (credential is not null)
        {
            var (user, password) = credential.Value;
            var parts = user.Split('\\', 2);
            if (parts.Length == 2)
                rdp.Domain = parts[0];
            rdp.UserName = parts[^1];
            rdp.AdvancedSettings2.ClearTextPassword = password;
        }
        connectionDeadline = Environment.TickCount64 + (prompt ? 120_000 : 35_000);
        SetPhase("connecting", "transport_connect");
        rdp.Connect();
    }
}
