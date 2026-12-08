using System.Diagnostics;
using System.IO.Pipes;
using System.Security.Cryptography;
using System.Security.Principal;
using System.Text;
using System.Text.Json;

namespace SimpleRpa.ChildSession;

internal sealed record Settings(string Config, string Runner, string Report, int Width, int Height)
{
    public string Key
    {
        get
        {
            using var identity = WindowsIdentity.GetCurrent();
            var input = Config.ToUpperInvariant() + "|" + identity.User?.Value;
            return Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(input)))[..24];
        }
    }

    public string PipeName => $"simpleRPA-child-{Key}";

    public void Write(string state, string detail, bool preview = false, uint? session = null, uint? parent = null)
    {
        var payload = JsonSerializer.Serialize(new {
            pid = Environment.ProcessId,
            updated_at = DateTimeOffset.UtcNow.ToUnixTimeSeconds(),
            state, detail, preview, session, parent,
        });
        var temp = Report + "." + Environment.ProcessId + ".tmp";
        try
        {
            File.WriteAllText(temp, payload);
            File.Move(temp, Report, true);
        }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
    }
}

internal static class Program
{
    [STAThread]
    private static int Main(string[] args)
    {
        if (args.Length != 7 || !int.TryParse(args[4], out var width) || !int.TryParse(args[5], out var height) ||
            width is < 640 or > 3840 || height is < 480 or > 2160)
            return 2;

        var settings = new Settings(args[1], args[2], args[3], width, height);
        var command = args[0];
        try
        {
            settings = settings with { Config = Native.LocalPath(args[1]), Runner = Native.LocalPath(args[2]), Report = Native.LocalPath(args[3]) };
            if (command is "enable" or "enable-elevated")
                return Enable(args, settings, command == "enable-elevated");

            var prompt = args[6] == "prompt";
            if (command is "preview" or "hide" or "disconnect")
                return ControlChannel.Send(settings.PipeName, command) ? 0 : 1;
            if (command != "connect")
                return 2;

            // Local namespace binds the controller to the current interactive Windows session.
            using var mutex = new Mutex(true, @"Local\simpleRPA-child-controller", out var acquired);
            if (!acquired)
            {
                if (ControlChannel.Send(settings.PipeName, prompt ? "login" : "connect"))
                    return 0;
                if (!File.Exists(settings.Report))
                    settings.Write("error", "当前 Windows 会话已有其它控制器，或控制器正在启动。");
                return 1;
            }

            var parent = Native.SessionForCurrentProcess();
            if (parent == 0 || Native.WTSGetActiveConsoleSessionId() != parent)
                throw new InvalidOperationException("请从本机物理控制台启动独立子会话控制器。");
            if (!Native.WTSIsChildSessionsEnabled(out var enabled) || !enabled)
                throw new InvalidOperationException("Windows 子会话尚未启用。");
            ApplicationConfiguration.Initialize();
            using var form = new SessionWindow(settings, parent, prompt);
            Application.Run(form);
            mutex.ReleaseMutex();
            return 0;
        }
        catch (Exception error)
        {
            settings.Write("error", error.Message);
            return 1;
        }
    }

    private static int Enable(string[] args, Settings settings, bool elevated)
    {
        if (!elevated)
        {
            var info = new ProcessStartInfo(Environment.ProcessPath!)
            {
                UseShellExecute = true,
                Verb = "runas",
            };
            foreach (var argument in new[] { "enable-elevated" }.Concat(args.Skip(1)))
                info.ArgumentList.Add(argument);
            using var process = Process.Start(info);
            process?.WaitForExit();
            return process?.ExitCode ?? 1;
        }
        if (!Native.WTSEnableChildSessions(true))
            throw new System.ComponentModel.Win32Exception();
        settings.Write("enabled", "Windows 已启用子会话，可以连接。");
        return 0;
    }
}

internal static class ControlChannel
{
    public static bool Send(string name, string command)
    {
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(3));
        try { return SendAsync(name, command, timeout.Token).GetAwaiter().GetResult(); }
        catch (Exception e) when (e is OperationCanceledException or IOException or UnauthorizedAccessException) { return false; }
    }

    private static async Task<bool> SendAsync(string name, string command, CancellationToken token)
    {
        await using var pipe = new NamedPipeClientStream(".", name, PipeDirection.InOut, PipeOptions.Asynchronous);
        await pipe.ConnectAsync(token);
        using var writer = new StreamWriter(pipe, new UTF8Encoding(false), leaveOpen: true) { AutoFlush = true };
        using var reader = new StreamReader(pipe, Encoding.UTF8, leaveOpen: true);
        await writer.WriteLineAsync(command.AsMemory(), token);
        return await reader.ReadLineAsync(token) == "ok";
    }

    public static async Task Listen(string name, Action<string> onCommand, CancellationToken stop)
    {
        try
        {
            while (!stop.IsCancellationRequested)
            {
                await using var pipe = new NamedPipeServerStream(name, PipeDirection.InOut, 1,
                    PipeTransmissionMode.Byte, PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
                await pipe.WaitForConnectionAsync(stop).ConfigureAwait(false);
                using var timeout = CancellationTokenSource.CreateLinkedTokenSource(stop);
                timeout.CancelAfter(TimeSpan.FromSeconds(3));
                try
                {
                    using var reader = new StreamReader(pipe, Encoding.UTF8, leaveOpen: true);
                    using var writer = new StreamWriter(pipe, new UTF8Encoding(false), leaveOpen: true) { AutoFlush = true };
                    var command = await reader.ReadLineAsync(timeout.Token).ConfigureAwait(false);
                    if (command is "connect" or "login" or "preview" or "hide" or "disconnect")
                    {
                        onCommand(command);
                        await writer.WriteLineAsync("ok".AsMemory(), timeout.Token).ConfigureAwait(false);
                    }
                }
                catch (IOException) { }
                catch (OperationCanceledException) when (!stop.IsCancellationRequested) { }
            }
        }
        catch (OperationCanceledException) when (stop.IsCancellationRequested) { }
    }
}
