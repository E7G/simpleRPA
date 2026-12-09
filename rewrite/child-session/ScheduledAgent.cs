using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Text.Json;

namespace SimpleRpa.ChildSession;

internal sealed class ScheduledAgent(Settings settings) : IDisposable
{
    private readonly string name = "simpleRPA-Child-v2-" + settings.Key;
    private dynamic? folder;
    private dynamic? registered;

    internal void Start(uint child, uint parent, string lease)
    {
        if (Native.ActiveChild(parent) != child)
            throw new InvalidOperationException();
        var serviceType = Type.GetTypeFromProgID("Schedule.Service", throwOnError: true)!;
        dynamic service = Activator.CreateInstance(serviceType)!;
        service.Connect();
        folder = service.GetFolder(@"\");
        StopRegistered();
        dynamic task = service.NewTask(0);
        using var identity = WindowsIdentity.GetCurrent();
        task.RegistrationInfo.Description = "simpleRPA v2 isolated local child-session worker";
        task.Principal.UserId = identity.User?.Value ?? throw new InvalidOperationException();
        task.Principal.LogonType = 3; // TASK_LOGON_INTERACTIVE_TOKEN
        task.Principal.RunLevel = 0; // TASK_RUNLEVEL_LUA
        task.Settings.AllowDemandStart = true;
        task.Settings.DisallowStartIfOnBatteries = false;
        task.Settings.StopIfGoingOnBatteries = false;
        task.Settings.ExecutionTimeLimit = "PT0S";
        task.Settings.MultipleInstances = 2; // TASK_INSTANCES_IGNORE_NEW
        dynamic action = task.Actions.Create(0); // TASK_ACTION_EXEC
        action.Path = settings.Runner;
        action.WorkingDirectory = Path.GetDirectoryName(settings.Config);
        action.Arguments = string.Join(' ', new[] {
            "--config", Native.Quote(settings.Config), "serve",
            "--child-session", child.ToString(), "--parent-session", parent.ToString(),
            "--child-lease", lease,
        });
        registered = folder.RegisterTaskDefinition(name, task, 6, identity.User.Value, null, 3, null);
        if (Native.ActiveChild(parent) != child)
            throw new InvalidOperationException();
        registered.RunEx(null, 4, (int)child, null); // TASK_RUN_USE_SESSION_ID; never fall back to a local process.
    }

    internal bool HasLiveBeat(uint child, string lease)
    {
        try
        {
            using var file = new FileStream(settings.Report + ".worker", FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            if (file.Length is <= 0 or > 2048)
                return false;
            using var doc = JsonDocument.Parse(file);
            var root = doc.RootElement;
            if (root.GetProperty("session").GetUInt32() != child || root.GetProperty("lease").GetString() != lease)
                return false;
            var seen = root.GetProperty("seen_at").GetInt64();
            var now = DateTimeOffset.UtcNow.ToUnixTimeSeconds();
            if (seen > now || seen < now - 12)
                return false;
            using var process = Process.GetProcessById(root.GetProperty("pid").GetInt32());
            return !process.HasExited && process.SessionId == child
                && process.StartTime.ToFileTimeUtc() == root.GetProperty("process_started").GetInt64();
        }
        catch (Exception) { return false; }
    }

    private void StopRegistered()
    {
        if (folder is null)
            return;
        try
        {
            registered ??= folder.GetTask(name);
            // Do not stop a same-named task whose executable is not ours.
            dynamic action = registered.Definition.Actions.Item(1);
            if (!StringComparer.OrdinalIgnoreCase.Equals((string)action.Path, settings.Runner))
                throw new InvalidOperationException();
            registered.Stop(0);
        }
        catch (COMException error) when ((uint)error.HResult is 0x80070002 or 0x8004130b) { }
        finally { registered = null; }
    }

    public void Dispose()
    {
        if (folder is null)
            return;
        try
        {
            StopRegistered();
            folder.DeleteTask(name, 0);
        }
        catch (COMException) { }
        catch (InvalidOperationException) { }
        finally { registered = null; folder = null; }
    }
}
