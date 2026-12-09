using System.Diagnostics;
using System.IO.Pipes;
using System.Security.Cryptography;
using System.Security.Principal;
using System.Text;
using System.Text.Json;

namespace SimpleRpa.ChildSession;

internal sealed record Settings(string Config, string Runner, string Report, int Width, int Height)
{
    internal string Key
    {
        get
        {
            using var identity = WindowsIdentity.GetCurrent();
            var input = Report.ToUpperInvariant() + "|" + identity.User?.Value;
            return Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(input)))[..24];
        }
    }

    internal string PipeName => $"simpleRPA-child-v2-{Key}-{Native.SessionForCurrentProcess()}";
    internal string IntentPath => Report + ".intent";

    internal bool ShouldConnect()
    {
        try
        {
            using var input = new FileStream(IntentPath, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            using var text = new StreamReader(input);
            return input.Length <= 32 && text.ReadToEnd().Trim() == "connect";
        }
        catch (IOException) { return false; }
        catch (UnauthorizedAccessException) { return false; }
    }

    private static readonly long Started = StartTime();

    private static long StartTime()
    {
        using var current = Process.GetCurrentProcess();
        return current.StartTime.ToFileTimeUtc();
    }

    internal void Write(string state, string reason, uint parent, bool desired = false, bool preview = false,
        uint? session = null, string? lease = null, int retry = 0, int? retryAfter = null, int? nativeCode = null,
        int? extendedCode = null)
    {
        var payload = JsonSerializer.Serialize(new
        {
            version = 2,
            pid = Environment.ProcessId,
            process_started = Started,
            updated_at = DateTimeOffset.UtcNow.ToUnixTimeSeconds(),
            state,
            reason_code = reason,
            detail = Recovery.Message(reason),
            desired_connected = desired,
            preview,
            session,
            parent,
            lease,
            retry_attempt = retry,
            retry_after_seconds = retryAfter,
            native_code = nativeCode,
            extended_code = extendedCode,
        });
        var temp = Report + "." + Environment.ProcessId + ".tmp";
        try
        {
            File.WriteAllText(temp, payload);
            File.Move(temp, Report, true);
        }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
        finally
        {
            try { File.Delete(temp); }
            catch (IOException) { }
            catch (UnauthorizedAccessException) { }
        }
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

        Settings? settings = null;
        var ownsController = false;
        uint parent = 0;
        try
        {
            settings = new Settings(Native.LocalPath(args[1]), Native.LocalPath(args[2]), Native.LocalPath(args[3]), width, height);
            var command = args[0];
            parent = Native.SessionForCurrentProcess();
            if (!Native.IsPhysicalConsole(parent))
                return 3;

            if (command is "enable" or "enable-elevated")
                return Enable(args, command == "enable-elevated");
            var prompt = args[6] == "prompt";
            if (command is "preview" or "hide" or "disconnect")
                return ControlChannel.Send(settings.PipeName, command) ? 0 : 4;
            if (command != "connect" || !settings.ShouldConnect())
                return 2;

            using var mutex = new Mutex(false, @"Local\simpleRPA-child-controller");
            ownsController = TryAcquire(mutex, 0);
            if (!ownsController)
            {
                if (ControlChannel.Send(settings.PipeName, prompt ? "login" : "connect"))
                    return 0;
                // A stopping controller may lose its pipe first. Don't start a second one.
                ownsController = TryAcquire(mutex, 1200);
                if (!ownsController)
                    return 5;
            }
            try
            {
                if (!settings.ShouldConnect())
                    return 2;
                if (!Native.WTSIsChildSessionsEnabled(out var enabled) || !enabled)
                {
                    settings.Write("disabled", "not_enabled", parent);
                    return 3;
                }
                settings.Write("connecting", "starting", parent, true);
                ApplicationConfiguration.Initialize();
                using var form = new SessionWindow(settings, parent, prompt);
                Application.Run(form);
                return 0;
            }
            catch (Exception)
            {
                settings.Write("error", "rdp_unavailable", parent);
                return 1;
            }
            finally { mutex.ReleaseMutex(); }
        }
        catch (Exception)
        {
            if (ownsController)
                settings?.Write("error", "rdp_unavailable", parent);
            return 1;
        }
    }

    private static bool TryAcquire(Mutex mutex, int waitMs)
    {
        try { return mutex.WaitOne(waitMs); }
        catch (AbandonedMutexException) { return true; }
    }

    private static int Enable(string[] args, bool elevated)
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
        return Native.WTSEnableChildSessions(true) ? 0 : 3;
    }
}

internal static class ControlChannel
{
    internal static bool Send(string name, string command)
    {
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(3));
        try { return SendAsync(name, command, timeout.Token).GetAwaiter().GetResult(); }
        catch (Exception e) when (e is OperationCanceledException or IOException or UnauthorizedAccessException) { return false; }
    }

    private static async Task<bool> SendAsync(string name, string command, CancellationToken token)
    {
        await using var pipe = new NamedPipeClientStream(".", name, PipeDirection.InOut,
            PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
        await pipe.ConnectAsync(token);
        await WriteFrame(pipe, command, token);
        return await ReadFrame(pipe, token) == "ok";
    }

    // Bounded command frames; no user-supplied command line or credential is sent here.
    private static async Task<string?> ReadFrame(Stream stream, CancellationToken token)
    {
        var data = new byte[32];
        for (var index = 0; index < data.Length; index++)
        {
            if (await stream.ReadAsync(data.AsMemory(index, 1), token).ConfigureAwait(false) != 1)
                return null;
            if (data[index] == (byte)'\n')
                return Encoding.ASCII.GetString(data, 0, index);
        }
        return null;
    }

    private static Task WriteFrame(Stream stream, string text, CancellationToken token) =>
        stream.WriteAsync(Encoding.ASCII.GetBytes(text + "\n").AsMemory(), token).AsTask();

    internal static async Task Listen(string name, Func<string, Task<bool>> onCommand, CancellationToken stop)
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
                    var command = await ReadFrame(pipe, timeout.Token).ConfigureAwait(false);
                    var recognized = command is "connect" or "login" or "preview" or "hide" or "disconnect";
                    var accepted = recognized && await onCommand(command!).WaitAsync(timeout.Token).ConfigureAwait(false);
                    await WriteFrame(pipe, accepted ? "ok" : "refused", timeout.Token).ConfigureAwait(false);
                }
                catch (IOException) { }
                catch (OperationCanceledException) when (!stop.IsCancellationRequested) { }
            }
        }
        catch (OperationCanceledException) when (stop.IsCancellationRequested) { }
    }
}
