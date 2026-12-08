using System.Security.Principal;

namespace SimpleRpa.ChildSession;

internal sealed class ScheduledAgent(Settings settings) : IDisposable
{
    private readonly string name = "simpleRPA-Child-" + settings.Key;
    private dynamic? folder;
    private dynamic? registered;

    public bool Running => registered is not null && (int)registered.State == 4;

    public void Start(uint child, uint parent)
    {
        if (Running)
            return;
        var serviceType = Type.GetTypeFromProgID("Schedule.Service", throwOnError: true)!;
        dynamic service = Activator.CreateInstance(serviceType)!;
        service.Connect();
        folder = service.GetFolder(@"\");
        dynamic task = service.NewTask(0);
        using var identity = WindowsIdentity.GetCurrent();
        task.RegistrationInfo.Description = "simpleRPA isolated local child-session worker";
        task.Principal.UserId = identity.Name;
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
        });

        registered = folder.RegisterTaskDefinition(name, task, 6, identity.Name, null, 3, null);
        if (Native.ActiveChild(parent) != child)
            throw new InvalidOperationException("启动前子会话已变化，任务未运行。");
        registered.RunEx(null, 4, (int)child, null); // TASK_RUN_USE_SESSION_ID
    }

    public void Dispose()
    {
        if (registered is null) return;
        try { registered.Stop(0); }
        catch (System.Runtime.InteropServices.COMException) { }
        try { folder?.DeleteTask(name, 0); }
        catch (System.Runtime.InteropServices.COMException) { }
        registered = null;
        folder = null;
    }
}
