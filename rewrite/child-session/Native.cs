using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Text;

namespace SimpleRpa.ChildSession;

internal static class Native
{
    [DllImport("wtsapi32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static extern bool WTSGetChildSessionId(out uint id);

    [DllImport("wtsapi32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static extern bool WTSIsChildSessionsEnabled([MarshalAs(UnmanagedType.Bool)] out bool enabled);

    [DllImport("wtsapi32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static extern bool WTSEnableChildSessions([MarshalAs(UnmanagedType.Bool)] bool enabled);

    [DllImport("kernel32.dll")]
    internal static extern uint WTSGetActiveConsoleSessionId();

    [DllImport("wtsapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool WTSQuerySessionInformationW(IntPtr server, uint session, int field, out IntPtr data, out uint bytes);

    [DllImport("wtsapi32.dll")]
    private static extern void WTSFreeMemory(IntPtr buffer);

    internal static string LocalPath(string path)
    {
        var full = Path.GetFullPath(path);
        if (full.StartsWith(@"\\?\", StringComparison.Ordinal))
            full = full[4..];
        if (full.Length < 3 || full[1] != ':' || full[2] != '\\' ||
            new DriveInfo(full[..3]).DriveType is not (DriveType.Fixed or DriveType.Removable))
            throw new InvalidOperationException("子会话控制器需要本机磁盘上的配置和可执行文件。");
        return full;
    }

    internal static uint SessionForCurrentProcess()
    {
        using var current = Process.GetCurrentProcess();
        return (uint)current.SessionId;
    }

    internal static bool IsPhysicalConsole(uint parent) =>
        parent is > 0 and < uint.MaxValue && WTSGetActiveConsoleSessionId() == parent
        && Query(parent, 16, 2, Marshal.ReadInt16, (short)-1) == 0;

    internal sealed class ChildAccountMismatchException : InvalidOperationException { }

    internal static uint? ActiveChild(uint parent)
    {
        var console = WTSGetActiveConsoleSessionId();
        if (!IsPhysicalConsole(parent) || !WTSGetChildSessionId(out var id) ||
            id == 0 || id == uint.MaxValue || id == parent || id == console)
            return null;
        if (Query(id, 8, 4, Marshal.ReadInt32, -1) != 0 || Query(id, 16, 2, Marshal.ReadInt16, (short)-1) != 2)
            return null;
        var user = Query(id, 5, 2, p => Marshal.PtrToStringUni(p) ?? "", "");
        var domain = Query(id, 7, 2, p => Marshal.PtrToStringUni(p) ?? "", "");
        if (user.Length == 0)
            return null; // Active can briefly precede a usable Windows account record.
        if (!IsCurrentUser(domain.Length == 0 ? user : domain + "\\" + user))
            throw new ChildAccountMismatchException();
        return id;
    }

    private static T Query<T>(uint session, int field, int minimum, Func<IntPtr, T> extract, T fallback)
    {
        if (!WTSQuerySessionInformationW(IntPtr.Zero, session, field, out var buffer, out var size))
            return fallback;
        try { return buffer == IntPtr.Zero || size < minimum ? fallback : extract(buffer); }
        finally { WTSFreeMemory(buffer); }
    }

    internal static bool IsCurrentUser(string account)
    {
        using var current = WindowsIdentity.GetCurrent();
        try { return current.User is { } expected && new NTAccount(account).Translate(typeof(SecurityIdentifier)).Equals(expected); }
        catch (IdentityNotMappedException) { return false; }
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct CredUiInfo
    {
        public int Size;
        public IntPtr Parent;
        public string Message;
        public string Caption;
        public IntPtr Banner;
    }

    [DllImport("credui.dll", CharSet = CharSet.Unicode)]
    private static extern int CredUIPromptForCredentialsW(ref CredUiInfo info, string target, IntPtr reserved, int error,
        StringBuilder name, int maxName, StringBuilder password, int maxPassword,
        [MarshalAs(UnmanagedType.Bool)] ref bool save, uint flags);

    internal static (string User, string Password)? Prompt(IntPtr owner)
    {
        using var identity = WindowsIdentity.GetCurrent();
        var name = new StringBuilder(identity.Name, 514);
        var password = new StringBuilder(257);
        var info = new CredUiInfo
        {
            Size = Marshal.SizeOf<CredUiInfo>(),
            Parent = owner,
            Caption = "simpleRPA · Windows 子会话",
            Message = "使用当前 Windows 账户登录本机子会话。请填写账户密码。",
        };
        var save = false;
        const uint flags = 0x40000 | 0x80 | 0x2 | 0x100000;
        var result = CredUIPromptForCredentialsW(ref info, "TERMSRV/localhost", IntPtr.Zero, 0,
            name, name.Capacity, password, password.Capacity, ref save, flags);
        try
        {
            if (result == 1223)
                return null;
            if (result != 0)
                throw new System.ComponentModel.Win32Exception(result);
            return (name.ToString(), password.ToString());
        }
        finally
        {
            for (var i = 0; i < password.Length; i++) password[i] = '\0';
            password.Clear();
        }
    }

    // Standard Windows command-line quoting; arguments are sent to an executable directly by Task Scheduler.
    internal static string Quote(string value)
    {
        var text = new StringBuilder("\"");
        var slash = 0;
        foreach (var ch in value)
        {
            if (ch == '\\')
            {
                slash++;
                continue;
            }
            text.Append('\\', ch == '"' ? slash * 2 + 1 : slash).Append(ch);
            slash = 0;
        }
        return text.Append('\\', slash * 2).Append('"').ToString();
    }
}
