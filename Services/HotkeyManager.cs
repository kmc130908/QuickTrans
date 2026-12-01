using System.Runtime.InteropServices;
using WinForms = System.Windows.Forms;

namespace QuickTrans.Services;

/// <summary>
/// 全局热键。使用轻量 Win32 message-only 窗口（NativeWindow）接收 WM_HOTKEY，
/// 不触发 WPF HwndSource / D3D 渲染管线初始化，显著降低常驻待机内存。
/// </summary>
public sealed class HotkeyManager : IDisposable
{
    private const int WM_HOTKEY = 0x0312;
    private const int MOD_ALT = 0x0001;
    private const int MOD_CONTROL = 0x0002;
    private const int MOD_SHIFT = 0x0004;
    private const int MOD_WIN = 0x0008;
    private const int MOD_NOREPEAT = 0x4000;

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool RegisterHotKey(IntPtr hWnd, int id, int fsModifiers, int vk);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool UnregisterHotKey(IntPtr hWnd, int id);

    private sealed class MessageSink : WinForms.NativeWindow
    {
        private readonly Action<WinForms.Message> _onMessage;

        public MessageSink(Action<WinForms.Message> onMessage)
        {
            _onMessage = onMessage;
            CreateHandle(new WinForms.CreateParams
            {
                Caption = "QuickTransHotkeySink",
                Parent = new IntPtr(-3), // HWND_MESSAGE
            });
        }

        protected override void WndProc(ref WinForms.Message m)
        {
            _onMessage(m);
            base.WndProc(ref m);
        }
    }

    private readonly MessageSink _sink;
    private readonly int _id = 0x5154;
    private bool _registered;

    public event EventHandler? Pressed;

    public string? LastError { get; private set; }
    public string CurrentHotkey { get; private set; } = "";

    public HotkeyManager()
    {
        _sink = new MessageSink(OnMessage);
    }

    private void OnMessage(WinForms.Message m)
    {
        if (m.Msg == WM_HOTKEY && m.WParam.ToInt32() == _id)
            Pressed?.Invoke(this, EventArgs.Empty);
    }

    public bool Register(string hotkey)
    {
        Unregister();

        if (!TryParse(hotkey, out var mods, out var vk, out var parseError))
        {
            LastError = parseError;
            return false;
        }

        if (!RegisterHotKey(_sink.Handle, _id, mods | MOD_NOREPEAT, vk))
        {
            LastError = "热键被其他程序占用，换一个组合试试";
            return false;
        }

        _registered = true;
        CurrentHotkey = hotkey;
        LastError = null;
        return true;
    }

    public void Unregister()
    {
        if (!_registered) return;
        UnregisterHotKey(_sink.Handle, _id);
        _registered = false;
    }

    /// <summary>解析 "Ctrl+Shift+Q" 这类字符串。</summary>
    public static bool TryParse(string? hotkey, out int modifiers, out int vk, out string error)
    {
        modifiers = 0;
        vk = 0;
        error = "";

        if (string.IsNullOrWhiteSpace(hotkey))
        {
            error = "热键不能为空";
            return false;
        }

        var parts = hotkey.Split('+', StringSplitOptions.RemoveEmptyEntries);
        var hasKey = false;

        foreach (var raw in parts)
        {
            var p = raw.Trim();
            switch (p.ToLowerInvariant())
            {
                case "ctrl":
                case "control":
                    modifiers |= MOD_CONTROL;
                    break;
                case "alt":
                    modifiers |= MOD_ALT;
                    break;
                case "shift":
                    modifiers |= MOD_SHIFT;
                    break;
                case "win":
                case "windows":
                    modifiers |= MOD_WIN;
                    break;
                default:
                    if (hasKey)
                    {
                        error = "只能包含一个主键";
                        return false;
                    }
                    if (!Enum.TryParse<System.Windows.Forms.Keys>(p, true, out var key)
                        || key == System.Windows.Forms.Keys.None)
                    {
                        error = $"无法识别按键「{p}」";
                        return false;
                    }
                    vk = (int)key;
                    hasKey = true;
                    break;
            }
        }

        if (!hasKey)
        {
            error = "缺少主键，例如 Ctrl+Q 里的 Q";
            return false;
        }

        return true;
    }

    /// <summary>
    /// 使用一次性 message-only 句柄即时探测系统热键是否可用（注册后立刻注销，不常驻任何内存）。
    /// </summary>
    public static bool TryProbeSystemAvailable(string spec, out string error)
    {
        if (!TryParse(spec, out var modifiers, out var vk, out error))
            return false;

        var sink = new MessageSink(_ => { });
        try
        {
            if (sink.Handle == IntPtr.Zero)
            {
                error = "";
                return true;
            }

            const int probeId = 0x7E01;
            if (!RegisterHotKey(sink.Handle, probeId, modifiers | MOD_NOREPEAT, vk))
            {
                error = "system_occupied";
                return false;
            }
            UnregisterHotKey(sink.Handle, probeId);
            error = "";
            return true;
        }
        finally
        {
            if (sink.Handle != IntPtr.Zero) sink.DestroyHandle();
        }
    }

    /// <summary>返回常见 Windows / 办公 / 截图热键冲突提示；无已知高频冲突则返回 null。</summary>
    public static string? GetCommonConflictLabel(string? spec)
    {
        if (string.IsNullOrWhiteSpace(spec) || !TryParse(spec, out var mod, out var vk, out _))
            return null;

        var key = (WinForms.Keys)vk;
        var hasCtrl = (mod & MOD_CONTROL) != 0;
        var hasAlt = (mod & MOD_ALT) != 0;
        var hasShift = (mod & MOD_SHIFT) != 0;
        var hasWin = (mod & MOD_WIN) != 0;

        if (hasWin)
        {
            return (hasShift, key) switch
            {
                (true, WinForms.Keys.S) => "Windows 截图",
                (false, WinForms.Keys.V) => "Windows 剪贴板",
                (false, WinForms.Keys.L) => "Windows 锁屏",
                (false, WinForms.Keys.D) => "Windows 桌面",
                (false, WinForms.Keys.E) => "文件资源管理器",
                (false, WinForms.Keys.R) => "Windows 运行",
                (false, WinForms.Keys.S) => "Windows 搜索",
                _ => "Windows 系统键",
            };
        }

        if (hasCtrl && !hasAlt && !hasShift)
        {
            return key switch
            {
                WinForms.Keys.C => "系统复制 (Ctrl+C)",
                WinForms.Keys.V => "系统粘贴 (Ctrl+V)",
                WinForms.Keys.X => "系统剪切 (Ctrl+X)",
                WinForms.Keys.Z => "系统撤销 (Ctrl+Z)",
                WinForms.Keys.Y => "系统重做 (Ctrl+Y)",
                WinForms.Keys.A => "全选 (Ctrl+A)",
                WinForms.Keys.S => "保存 (Ctrl+S)",
                WinForms.Keys.F => "查找 (Ctrl+F)",
                WinForms.Keys.P => "打印 (Ctrl+P)",
                WinForms.Keys.W => "关闭标签/窗口 (Ctrl+W)",
                WinForms.Keys.T => "新建标签 (Ctrl+T)",
                WinForms.Keys.N => "新建窗口 (Ctrl+N)",
                _ => null,
            };
        }

        if (hasCtrl && hasAlt && !hasShift)
        {
            return key switch
            {
                WinForms.Keys.A => "QQ/微信截图",
                WinForms.Keys.W => "微信唤醒",
                WinForms.Keys.Z => "QQ 提取消息",
                WinForms.Keys.Delete => "Windows 安全选项",
                _ => null,
            };
        }

        if (!hasCtrl && hasAlt && !hasShift)
        {
            return key switch
            {
                WinForms.Keys.A => "微信截图",
                WinForms.Keys.F4 => "关闭窗口 (Alt+F4)",
                WinForms.Keys.Tab => "切换窗口 (Alt+Tab)",
                WinForms.Keys.Space => "窗口菜单 (Alt+Space)",
                _ => null,
            };
        }

        if (hasCtrl && !hasAlt && hasShift)
        {
            return key switch
            {
                WinForms.Keys.Escape => "任务管理器",
                WinForms.Keys.S => "浏览器网页截图 / 另存为",
                WinForms.Keys.A => "浏览器标签搜索 / 截图",
                _ => null,
            };
        }

        return null;
    }

    public void Dispose()
    {
        Unregister();
        if (_sink.Handle != IntPtr.Zero) _sink.DestroyHandle();
    }
}
