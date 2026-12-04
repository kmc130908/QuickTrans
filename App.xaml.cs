using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Threading;
using System.Windows;
using System.Windows.Interop;
using System.Windows.Media;
using QuickTrans.Models;
using QuickTrans.Services;
using QuickTrans.Views;
using static QuickTrans.Services.NativeMethods;
using Drawing = System.Drawing;
using WinForms = System.Windows.Forms;

namespace QuickTrans;

public partial class App : System.Windows.Application
{
    static App()
    {
        UiQualityHelper.ConfigureProcessRendering(Environment.GetCommandLineArgs());
    }

    private Mutex? _mutex;
    private bool _ownsMutex;
    private WinForms.NotifyIcon? _tray;
    private WinForms.ContextMenuStrip? _trayMenu;
    private FluentTrayMenuRenderer? _trayRenderer;
    private WinForms.ToolStripMenuItem? _translateItem;
    private WinForms.ToolStripMenuItem? _ocrItem;
    private WinForms.ToolStripMenuItem? _ocrCopyItem;
    private WinForms.ToolStripMenuItem? _replaceItem;
    private WinForms.ToolStripMenuItem? _inputItem;
    private WinForms.ToolStripMenuItem? _historyItem;
    private WinForms.ToolStripMenuItem? _versionItem;
    private WinForms.ToolStripMenuItem? _workModeMenu;
    private WinForms.ToolStripMenuItem? _modelMenu;
    private WinForms.ToolStripMenuItem? _ocrModelMenu;
    private WinForms.ToolStripMenuItem? _visionModelMenu;
    private WinForms.ToolStripMenuItem? _apiMenu;
    private WinForms.ToolStripMenuItem? _deviceMenu;
    private WinForms.ToolStripMenuItem? _exitItem;
    private HotkeyManager? _hotkey;
    private HotkeyManager? _ocrHotkey;
    private HotkeyManager? _ocrCopyHotkey;
    private HotkeyManager? _replaceHotkey;
    private ClipboardWatcher? _clipboardWatcher;
    private EngineManager? _engine;
    private AppIpcServer? _ipc;
    private Process? _settingsProc;
    private IntPtr _settingsChildHwnd;
    private Process? _inputProc;
    private IntPtr _inputChildHwnd;
    private Process? _popupProc;
    private IntPtr _popupChildHwnd;
    private string? _pendingTranslateJobJson;
    private Process? _componentProc;
    private IntPtr _componentChildHwnd;
    private Process? _historyProc;
    private IntPtr _historyChildHwnd;
    private AppConfig _config = null!;
    private PopupWindow? _popup;
    private SettingsWindow? _settingsWin;
    private SpeechService? _speech;
    private DownloadQueueService? _downloads;
    private WinForms.ToolStripMenuItem? _updateItem;
    private UpdateService.UpdateInfo? _pendingUpdate;
    private bool _checkingUpdate;
    private CancellationTokenSource? _cts;
    private System.Windows.Threading.DispatcherTimer? _idleTimer;
    private System.Windows.Threading.DispatcherTimer? _memTrimTimer;
    private int _activeTaskCount;
    private int _memTrimRunning;
    private DateTime? _lastTranslateUiClosedAt;
    private string _currentSource = "";
    private string _currentTarget = "";
    private string _currentMode = "translate";

    private static readonly string LogPath = Path.Combine(AppContext.BaseDirectory, "quicktrans.log");
    private static readonly object LogGate = new();

    public static void Log(string message)
    {
        try
        {
            lock (LogGate)
            {
                // 超过 1MB 就滚一份，避免长期使用后日志无限增长
                var fi = new FileInfo(LogPath);
                if (fi.Exists && fi.Length > 1_000_000)
                {
                    var old = LogPath + ".1";
                    try { if (File.Exists(old)) File.Delete(old); } catch { }
                    try { File.Move(LogPath, old); } catch { }
                }
                File.AppendAllText(LogPath, $"{DateTime.Now:HH:mm:ss.fff}  {message}{Environment.NewLine}");
            }
        }
        catch { /* 日志写不进不影响运行 */ }
    }

    protected override void OnStartup(StartupEventArgs e)
    {
        base.OnStartup(e);

        AppDomain.CurrentDomain.UnhandledException += (_, args) => Log("FATAL: " + args.ExceptionObject);
        DispatcherUnhandledException += (_, args) =>
        {
            Log("DISPATCHER: " + args.Exception);
            args.Handled = true;
        };
        TaskScheduler.UnobservedTaskException += (_, args) =>
        {
            Log("TASK: " + args.Exception);
            args.SetObserved();
        };

        // 子进程模式：设置页 / 首次引导 / 组件管理在独立短生命周期进程里运行。
        // 窗口关闭后进程直接退出，系统注入的输入法（IME）、D3D11 显卡驱动与语音库内存
        // 会 100% 归还操作系统，不污染常驻主进程。
        if (e.Args.Any(a => a.Equals("--settings-child", StringComparison.OrdinalIgnoreCase)))
        {
            RunSettingsChild();
            return;
        }
        if (e.Args.Any(a => a.Equals("--welcome-child", StringComparison.OrdinalIgnoreCase)))
        {
            RunWelcomeChild();
            return;
        }
        if (e.Args.Any(a => a.Equals("--components-child", StringComparison.OrdinalIgnoreCase)))
        {
            RunComponentsChild();
            return;
        }
        if (e.Args.Any(a => a.Equals("--input-child", StringComparison.OrdinalIgnoreCase)))
        {
            RunInputChild();
            return;
        }
        if (e.Args.Any(a => a.Equals("--translate-child", StringComparison.OrdinalIgnoreCase)))
        {
            RunPopupChild(ocrMode: false);
            return;
        }
        if (e.Args.Any(a => a.Equals("--ocr-child", StringComparison.OrdinalIgnoreCase)))
        {
            RunPopupChild(ocrMode: true);
            return;
        }
        if (e.Args.Any(a => a.Equals("--history-child", StringComparison.OrdinalIgnoreCase)))
        {
            RunHistoryChild();
            return;
        }

        Log("=== startup ===");

        _mutex = new Mutex(true, @"Local\QuickTrans_SingleInstance", out var isNew);
        if (!isNew)
        {
            var quickCfg = AppConfig.Load();
            I18n.Apply(quickCfg.UiLanguage);
            WinForms.MessageBox.Show(I18n.T("Str_AlreadyRunning"),
                "QuickTrans", WinForms.MessageBoxButtons.OK, WinForms.MessageBoxIcon.Information);
            Shutdown();
            return;
        }

        _ownsMutex = true;

        var isFirstConfig = !File.Exists(AppConfig.ConfigPath);
        _config = AppConfig.Load();
        var installLang = ParseInstallLangArg();
        if (!string.IsNullOrEmpty(installLang) && (isFirstConfig || !_config.WelcomeShown))
        {
            _config.UiLanguage = installLang;
            _config.TargetLanguage = I18n.DefaultTargetLanguageForUi(installLang);
            _config.SecondaryTargetLanguage = string.Equals(_config.TargetLanguage, "英语", StringComparison.Ordinal) ? "" : "英语";
            _config.AutoDirection = !string.IsNullOrEmpty(_config.SecondaryTargetLanguage);
            _config.QuickLanguages = I18n.DefaultQuickLanguagesForUi(installLang);
            _config.Save();
        }
        else if (isFirstConfig)
        {
            var osLang = I18n.ResolveLanguageCode("auto");
            _config.TargetLanguage = I18n.DefaultTargetLanguageForUi(osLang);
            _config.SecondaryTargetLanguage = string.Equals(_config.TargetLanguage, "英语", StringComparison.Ordinal) ? "" : "英语";
            _config.AutoDirection = !string.IsNullOrEmpty(_config.SecondaryTargetLanguage);
            _config.QuickLanguages = I18n.DefaultQuickLanguagesForUi(osLang);
            _config.Save();
        }

        I18n.Apply(_config.UiLanguage);
        Log($"config: hotkey={_config.Hotkey} ocr={_config.OcrHotkey} engine={_config.Engine} workMode={_config.LocalWorkMode} " +
            $"model={_config.ActiveLocalModelName} uiLang={_config.UiLanguage} target={_config.TargetLanguage} unload={_config.ActiveUnloadPolicy}/{_config.ActiveUnloadMinutes}min");

        // 上次被强杀/崩溃时可能留下占显存的 llama-server，启动先清一遍
        var orphans = EngineManager.KillOrphanServers();
        if (orphans > 0) Log($"cleaned {orphans} orphan llama-server process(es)");

        _engine = new EngineManager(AppContext.BaseDirectory, _config.EngineVariant);

        // 配置里要求自启就把注册表补上，取消勾选则清掉
        AutoStartService.Sync(_config.AutoStart);

        Log($"engine variant={_engine.EngineVariant} dir={_engine.EngineDir} " +
            $"gpu={_config.UseGpu} autostart={_config.AutoStart}");

        BuildTray();
        RegisterHotkeys();
        SetupIdleTimer();
        _downloads = new DownloadQueueService(AppContext.BaseDirectory);
        _downloads.ItemCompleted += _ => Dispatcher.BeginInvoke(new Action(() =>
        {
            ApplyReloadedConfig();
            NotifySettingsModelsRefresh();
            ScheduleIdleMemoryTrim();
        }));
        _ipc = new AppIpcServer(HandleIpcAsync);

        if (_config.PrewarmModel)
            _ = PrewarmAsync();

        if (e.Args.Any(a => a.Equals("--settings", StringComparison.OrdinalIgnoreCase)))
        {
            Dispatcher.BeginInvoke(new Action(OpenSettings),
                System.Windows.Threading.DispatcherPriority.Loaded);
        }

        Log("startup complete");

        // 后台检查新版本，失败静默
        UpdateService.CleanupOldExe();
        _ = CheckUpdateAsync();

        // 上次下载了新版本但没重启：提醒一句，更新入口在设置页
        if (UpdateService.HasPendingUpdate())
        {
            try
            {
                _tray?.ShowBalloonTip(8000, I18n.T("Str_PendingUpdateTitle"),
                    I18n.T("Str_PendingUpdateBody"),
                    WinForms.ToolTipIcon.Info);
            }
            catch { }
        }

        // 安装向导里勾选了要下载的组件时，程序带 --install-components 参数启动，
        // 这里直接打开组件窗口并自动开始下载，跳过欢迎页（安装时已经看过说明）。
        var autoComponents = ParseComponentArg();
        var interrupted = false;    // 已经弹过窗口的话，就不再弹设置页，避免叠在一起

        if (autoComponents.Length > 0)
        {
            interrupted = true;
            _config.WelcomeShown = true;
            _config.ComponentHintShown = true;
            _config.Save();
            Dispatcher.BeginInvoke(new Action(() => OpenComponentManager(autoComponents)),
                System.Windows.Threading.DispatcherPriority.ApplicationIdle);
        }
        // 首次使用引导：优先于其他弹窗，只出现一次（在独立子进程里运行，关掉后不留驻内存）
        else if (!_config.WelcomeShown)
        {
            interrupted = true;
            _config.WelcomeShown = true;
            _config.Save();
            var needGuideAfterWelcome = !_config.ComponentHintShown && _engine != null
                && _engine.ScanModels(_config.CustomModelPaths, _config.CustomVisionModels).Count == 0;
            if (needGuideAfterWelcome)
            {
                _config.ComponentHintShown = true;
                _config.Save();
            }

            Dispatcher.BeginInvoke(new Action(async () =>
            {
                await RunChildWindowAndWaitAsync("--welcome-child");
                OpenSettings();
                if (needGuideAfterWelcome) OpenComponentManager();
            }), System.Windows.Threading.DispatcherPriority.ApplicationIdle);
        }

        // 首次运行引导：一个模型都没有时引导下载本地模型（只提示一次）
        var guided = false;
        if (!interrupted && !_config.ComponentHintShown && _engine != null)
        {
            var needModel = _engine.ScanModels(_config.CustomModelPaths, _config.CustomVisionModels).Count == 0;
            if (needModel)
            {
                guided = true;
                _config.ComponentHintShown = true;
                _config.Save();
                Dispatcher.BeginInvoke(new Action(() => OpenComponentManager()),
                    System.Windows.Threading.DispatcherPriority.ApplicationIdle);
            }
        }

        // 手动启动（不是开机自启）时弹一下设置页，让用户确认软件确实起来了。
        // 如果刚弹过组件引导，就不重复弹，避免两个窗口叠在一起。
        if (!guided && !interrupted && !AutoStartService.IsAutoStartLaunch() && _config.ShowSettingsOnStartup)
        {
            Dispatcher.BeginInvoke(new Action(OpenSettings),
                System.Windows.Threading.DispatcherPriority.Loaded);
        }
    }

    private string EngineLabel()
    {
        if (string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase))
        {
            var tag = !string.IsNullOrWhiteSpace(_config.ActiveProfile)
                ? _config.ActiveProfile
                : !string.IsNullOrWhiteSpace(_config.ApiModel)
                    ? _config.ApiModel
                    : _config.ApiType switch
                    {
                        "baidu" => I18n.T("Str_ApiTypeBaidu"),
                        "youdao" => I18n.T("Str_ApiTypeYoudao"),
                        "google" => I18n.T("Str_ApiTypeGoogle"),
                        _ => "",
                    };
            return string.IsNullOrWhiteSpace(tag) ? I18n.T("Str_EngineOnline") : I18n.Format("Str_EngineOnlineFmt", tag);
        }

        var activeName = _config.ActiveLocalModelName;
        var name = string.IsNullOrWhiteSpace(activeName) ? I18n.T("Str_EngineLocal") : activeName;
        if (name.Length > 26) name = name[..26] + "…";
        return I18n.Format("Str_EngineLocalFmt", name);
    }

    // ---------- 托盘 ----------

    private void BuildTray()
    {
        _tray = new WinForms.NotifyIcon
        {
            Icon = CreateTrayIcon(_config.TrayIconStyle),
            Text = I18n.T("Str_TrayTooltip"),
            Visible = true,
        };

        var themePalette = ThemeManager.Resolve(_config.Theme);
        _trayRenderer = new FluentTrayMenuRenderer(themePalette);
        _trayMenu = new WinForms.ContextMenuStrip();
        _trayMenu.Opening += (_, _) => RefreshTrayMenuTheme();

        _translateItem = new WinForms.ToolStripMenuItem(I18n.T("Str_TrayTranslate"))
        {
            ShortcutKeyDisplayString = _config.Hotkey,
            Tag = new TrayMenuItemTag(TrayIconKind.Translate),
        };
        _translateItem.Click += async (_, _) => await TranslateSelectionAsync();

        _ocrItem = new WinForms.ToolStripMenuItem(I18n.T("Str_TrayOcr"))
        {
            ShortcutKeyDisplayString = _config.OcrHotkey,
            Tag = new TrayMenuItemTag(TrayIconKind.Ocr),
        };
        _ocrItem.Click += async (_, _) => await StartOcrAsync();

        _ocrCopyItem = new WinForms.ToolStripMenuItem(I18n.T("Str_TrayOcrCopy"))
        {
            ShortcutKeyDisplayString = _config.OcrCopyHotkey,
            Tag = new TrayMenuItemTag(TrayIconKind.Ocr),
        };
        _ocrCopyItem.Click += async (_, _) => await StartOcrCopyAsync();

        var repKey = string.IsNullOrWhiteSpace(_config.ReplaceHotkey) ? "Alt+R" : _config.ReplaceHotkey;
        _replaceItem = new WinForms.ToolStripMenuItem(I18n.T("Str_TrayReplace"))
        {
            ShortcutKeyDisplayString = repKey,
            Tag = new TrayMenuItemTag(TrayIconKind.Replace),
        };
        _replaceItem.Click += async (_, _) => await ReplaceSelectionAsync();

        _inputItem = new WinForms.ToolStripMenuItem(I18n.T("Str_TrayInput"))
        {
            Tag = new TrayMenuItemTag(TrayIconKind.Input),
        };
        _inputItem.Click += (_, _) => OpenInputPopup();

        _historyItem = new WinForms.ToolStripMenuItem(I18n.T("Str_TrayHistory"))
        {
            Tag = new TrayMenuItemTag(TrayIconKind.History),
        };
        _historyItem.Click += (_, _) => OpenHistory();

        var verBadge = UpdateService.IsLiteBuild
            ? $"v{UpdateService.CurrentVersion}{I18n.T("Str_LiteSuffix")}"
            : $"v{UpdateService.CurrentVersion}";
        _versionItem = new WinForms.ToolStripMenuItem(I18n.T("Str_TrayVersion"))
        {
            ShortcutKeyDisplayString = verBadge,
            Enabled = false,
            Tag = new TrayMenuItemTag(TrayIconKind.Version),
        };

        var hasPending = UpdateService.HasPendingUpdate();
        _updateItem = new WinForms.ToolStripMenuItem(hasPending ? I18n.T("Str_TrayRestartUpdate") : I18n.T("Str_TrayCheckUpdate"))
        {
            Tag = new TrayMenuItemTag(TrayIconKind.Update, IsAccent: hasPending),
        };
        _updateItem.Click += async (_, _) => await OnTrayUpdateClickAsync();

        _workModeMenu = new WinForms.ToolStripMenuItem(I18n.T("Str_TrayWorkMode"))
        {
            Tag = new TrayMenuItemTag(TrayIconKind.Device),
        };
        _workModeMenu.DropDownItems.Add(new WinForms.ToolStripMenuItem("…"));
        _workModeMenu.DropDownOpening += (_, _) => FillWorkModeMenu(_workModeMenu);

        _modelMenu = new WinForms.ToolStripMenuItem(I18n.T("Str_TrayModel"))
        {
            Tag = new TrayMenuItemTag(TrayIconKind.Model),
        };
        _modelMenu.DropDownItems.Add(new WinForms.ToolStripMenuItem("…"));
        _modelMenu.DropDownOpening += (_, _) => FillModelMenu(_modelMenu);

        _ocrModelMenu = new WinForms.ToolStripMenuItem(I18n.T("Str_TrayOcrModel"))
        {
            Tag = new TrayMenuItemTag(TrayIconKind.Ocr),
        };
        _ocrModelMenu.DropDownItems.Add(new WinForms.ToolStripMenuItem("…"));
        _ocrModelMenu.DropDownOpening += (_, _) => FillOcrModelMenu(_ocrModelMenu);

        _visionModelMenu = new WinForms.ToolStripMenuItem(I18n.T("Str_TrayVisionModel"))
        {
            Tag = new TrayMenuItemTag(TrayIconKind.Model),
        };
        _visionModelMenu.DropDownItems.Add(new WinForms.ToolStripMenuItem("…"));
        _visionModelMenu.DropDownOpening += (_, _) => FillVisionModelMenu(_visionModelMenu);

        _apiMenu = new WinForms.ToolStripMenuItem(I18n.T("Str_TrayApi"))
        {
            Tag = new TrayMenuItemTag(TrayIconKind.Api),
        };
        _apiMenu.DropDownItems.Add(new WinForms.ToolStripMenuItem("…"));
        _apiMenu.DropDownOpening += (_, _) => FillApiMenu(_apiMenu);

        _deviceMenu = new WinForms.ToolStripMenuItem(I18n.T("Str_TrayDevice"))
        {
            Tag = new TrayMenuItemTag(TrayIconKind.Device),
        };
        _deviceMenu.DropDownItems.Add(new WinForms.ToolStripMenuItem("…"));
        _deviceMenu.DropDownOpening += (_, _) => FillDeviceMenu(_deviceMenu);

        _exitItem = new WinForms.ToolStripMenuItem(I18n.T("Str_TrayExit"))
        {
            Tag = new TrayMenuItemTag(TrayIconKind.Exit, IsDanger: true),
        };
        _exitItem.Click += (_, _) => ExitApp();

        _trayMenu.Items.Add(_translateItem);
        _trayMenu.Items.Add(_ocrItem);
        _trayMenu.Items.Add(_ocrCopyItem);
        _trayMenu.Items.Add(_replaceItem);
        _trayMenu.Items.Add(_inputItem);
        _trayMenu.Items.Add(_historyItem);
        _trayMenu.Items.Add(new WinForms.ToolStripSeparator());
        _trayMenu.Items.Add(_workModeMenu);
        _trayMenu.Items.Add(_modelMenu);
        _trayMenu.Items.Add(_ocrModelMenu);
        _trayMenu.Items.Add(_visionModelMenu);
        _trayMenu.Items.Add(_apiMenu);
        _trayMenu.Items.Add(_deviceMenu);
        _trayMenu.Items.Add(new WinForms.ToolStripSeparator());
        _trayMenu.Items.Add(_versionItem);
        _trayMenu.Items.Add(_updateItem);
        _trayMenu.Items.Add(new WinForms.ToolStripSeparator());
        _trayMenu.Items.Add(_exitItem);

        RefreshTrayMenuTheme();

        _tray.ContextMenuStrip = _trayMenu;
        _tray.MouseClick += (_, e) =>
        {
            if (e.Button == WinForms.MouseButtons.Left) OpenSettings();
        };
    }

    private void RefreshTrayMenuTexts()
    {
        if (_tray != null) _tray.Text = I18n.T("Str_TrayTooltip");
        if (_translateItem != null) _translateItem.Text = I18n.T("Str_TrayTranslate");
        if (_ocrItem != null) _ocrItem.Text = I18n.T("Str_TrayOcr");
        if (_ocrCopyItem != null) _ocrCopyItem.Text = I18n.T("Str_TrayOcrCopy");
        if (_replaceItem != null) _replaceItem.Text = I18n.T("Str_TrayReplace");
        if (_inputItem != null) _inputItem.Text = I18n.T("Str_TrayInput");
        if (_historyItem != null) _historyItem.Text = I18n.T("Str_TrayHistory");
        if (_workModeMenu != null) _workModeMenu.Text = I18n.T("Str_TrayWorkMode");
        if (_modelMenu != null) _modelMenu.Text = I18n.T("Str_TrayModel");
        if (_ocrModelMenu != null) _ocrModelMenu.Text = I18n.T("Str_TrayOcrModel");
        if (_visionModelMenu != null) _visionModelMenu.Text = I18n.T("Str_TrayVisionModel");
        if (_apiMenu != null) _apiMenu.Text = I18n.T("Str_TrayApi");
        if (_deviceMenu != null) _deviceMenu.Text = I18n.T("Str_TrayDevice");
        if (_versionItem != null)
        {
            _versionItem.Text = I18n.T("Str_TrayVersion");
            _versionItem.ShortcutKeyDisplayString = UpdateService.IsLiteBuild
                ? $"v{UpdateService.CurrentVersion}{I18n.T("Str_LiteSuffix")}"
                : $"v{UpdateService.CurrentVersion}";
        }
        if (_updateItem != null && !_checkingUpdate)
        {
            if (UpdateService.HasPendingUpdate())
                _updateItem.Text = I18n.T("Str_TrayRestartUpdate");
            else if (_pendingUpdate != null)
                _updateItem.Text = I18n.Format("Str_UpdateFoundTray", _pendingUpdate.Version);
            else
                _updateItem.Text = I18n.T("Str_TrayCheckUpdate");
        }
        if (_exitItem != null) _exitItem.Text = I18n.T("Str_TrayExit");
    }

    private void RefreshTrayMenuTheme()
    {
        if (_trayMenu == null || _trayRenderer == null) return;

        var palette = ThemeManager.Resolve(_config.Theme);
        _trayRenderer.UpdatePalette(palette);
        RefreshTrayMenuTexts();

        if (_translateItem != null) _translateItem.ShortcutKeyDisplayString = _config.Hotkey;
        if (_ocrItem != null) _ocrItem.ShortcutKeyDisplayString = _config.OcrHotkey;
        if (_ocrCopyItem != null) _ocrCopyItem.ShortcutKeyDisplayString = _config.OcrCopyHotkey;
        if (_replaceItem != null)
            _replaceItem.ShortcutKeyDisplayString = string.IsNullOrWhiteSpace(_config.ReplaceHotkey)
                ? "Alt+R"
                : _config.ReplaceHotkey;

        var visionMode = _config.IsVisionWorkMode;
        var isApiEngine = string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase);
        if (_modelMenu != null) _modelMenu.Visible = !visionMode;
        if (_ocrModelMenu != null) _ocrModelMenu.Visible = !visionMode || isApiEngine;
        if (_visionModelMenu != null) _visionModelMenu.Visible = visionMode;

        TrayMenuStyler.StyleMenu(_trayMenu, _trayRenderer, palette, _config.UiFontScale);
        if (_workModeMenu != null)
            TrayMenuStyler.StyleMenu(_workModeMenu.DropDown, _trayRenderer, palette, _config.UiFontScale);
        if (_modelMenu != null)
            TrayMenuStyler.StyleMenu(_modelMenu.DropDown, _trayRenderer, palette, _config.UiFontScale);
        if (_ocrModelMenu != null)
        {
            _ocrModelMenu.Enabled = true;
            _ocrModelMenu.ShortcutKeyDisplayString = "";
            if (_ocrModelMenu.DropDownItems.Count == 0)
                _ocrModelMenu.DropDownItems.Add(new WinForms.ToolStripMenuItem("…"));
            TrayMenuStyler.StyleMenu(_ocrModelMenu.DropDown, _trayRenderer, palette, _config.UiFontScale);
        }
        if (_visionModelMenu != null)
            TrayMenuStyler.StyleMenu(_visionModelMenu.DropDown, _trayRenderer, palette, _config.UiFontScale);
        if (_apiMenu != null)
            TrayMenuStyler.StyleMenu(_apiMenu.DropDown, _trayRenderer, palette, _config.UiFontScale);
        if (_deviceMenu != null)
            TrayMenuStyler.StyleMenu(_deviceMenu.DropDown, _trayRenderer, palette, _config.UiFontScale);
    }

    private void FillWorkModeMenu(WinForms.ToolStripMenuItem parent)
    {
        parent.DropDownItems.Clear();
        var visionMode = _config.IsVisionWorkMode;

        var textOcrItem = new WinForms.ToolStripMenuItem(I18n.T("Str_TrayWorkModeTextOcr"))
        {
            Checked = !visionMode,
        };
        textOcrItem.Click += (_, _) => SwitchWorkModeFromTray("text_ocr");

        var visionItem = new WinForms.ToolStripMenuItem(I18n.T("Str_TrayWorkModeVision"))
        {
            Checked = visionMode,
        };
        visionItem.Click += (_, _) => SwitchWorkModeFromTray("vision");

        parent.DropDownItems.Add(textOcrItem);
        parent.DropDownItems.Add(visionItem);

        TrayMenuStyler.StyleItems(parent.DropDownItems);
        TrayMenuStyler.ApplyDwm(parent.DropDown, ThemeManager.Resolve(_config.Theme));
    }

    private void SwitchWorkModeFromTray(string mode)
    {
        var normalized = string.Equals(mode, "vision", StringComparison.OrdinalIgnoreCase) ? "vision" : "text_ocr";
        _config.LocalWorkMode = normalized;
        _config.Engine = "local";
        AppConfig.Update(c =>
        {
            c.LocalWorkMode = normalized;
            c.Engine = "local";
        });
        _popup?.ConfigureMode(_currentMode, TranslationService.SupportsPromptModes(_config));

        if (string.Equals(normalized, "vision", StringComparison.OrdinalIgnoreCase))
            _ = OfflineOcrClient.ShutdownWorkerAsync();

        var resolved = _engine?.ResolveSelectedModel(_config);
        if (_engine is { IsRunning: true }
            && (resolved == null
                || !string.Equals(_engine.LoadedModelPath ?? "", resolved.FilePath, StringComparison.OrdinalIgnoreCase)
                || !string.Equals(_engine.LoadedMmprojPath ?? "", resolved.MmprojPath ?? "", StringComparison.OrdinalIgnoreCase)))
        {
            Log($"tray work mode switch ({normalized}): unload {_engine.LoadedModelPath ?? "(none)"}");
            _engine.Unload();
        }

        RefreshTrayMenuTheme();
        NotifySettingsModelsRefresh();
    }

    private void NotifySettingsModelsRefresh()
    {
        if (_settingsChildHwnd != IntPtr.Zero)
            PostMessage(_settingsChildHwnd, ThemeManager.WM_QT_REFRESH_MODELS, IntPtr.Zero, IntPtr.Zero);
        if (_settingsWin is { IsVisible: true })
        {
            var hw = new WindowInteropHelper(_settingsWin).Handle;
            if (hw != IntPtr.Zero)
                PostMessage(hw, ThemeManager.WM_QT_REFRESH_MODELS, IntPtr.Zero, IntPtr.Zero);
        }
    }

    private static List<ModelInfo> SortLocalModels(IEnumerable<ModelInfo> models, string? order) =>
        (order?.ToLowerInvariant() switch
        {
            "size_asc" => models.OrderBy(m => m.SizeBytes).ThenBy(m => m.DisplayName, StringComparer.OrdinalIgnoreCase),
            "name_asc" => models.OrderBy(m => m.DisplayName, StringComparer.OrdinalIgnoreCase),
            "name_desc" => models.OrderByDescending(m => m.DisplayName, StringComparer.OrdinalIgnoreCase),
            _ => models.OrderByDescending(m => m.SizeBytes).ThenBy(m => m.DisplayName, StringComparer.OrdinalIgnoreCase),
        }).ToList();

    private void FillModelMenu(WinForms.ToolStripMenuItem parent)
    {
        parent.DropDownItems.Clear();
        var scanned = _engine?.ScanTextModels(_config.CustomModelPaths, _config.HiddenTextModels) ?? new List<ModelInfo>();
        var models = SortLocalModels(scanned, _config.ModelSortOrder);

        if (models.Count == 0)
        {
            parent.DropDownItems.Add(new WinForms.ToolStripMenuItem(I18n.T("Str_TrayNoModel")) { Enabled = false });
            TrayMenuStyler.StyleItems(parent.DropDownItems);
            TrayMenuStyler.ApplyDwm(parent.DropDown, ThemeManager.Resolve(_config.Theme));
            return;
        }

        var isLocal = !string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase);
        foreach (var m in models)
        {
            var suffix = m.IsCustomPath ? I18n.T("Str_TrayExternalTag") : "";
            var item = new WinForms.ToolStripMenuItem($"{m.DisplayName}  ·  {m.SizeText}{suffix}")
            {
                Checked = isLocal
                          && !_config.IsVisionWorkMode
                          && string.Equals(m.DisplayName, _config.SelectedModel, StringComparison.OrdinalIgnoreCase),
            };
            var captured = m;
            item.Click += (_, _) =>
            {
                _config.SelectedModel = captured.DisplayName;
                _config.Engine = "local";
                _config.LocalWorkMode = "text_ocr";
                // 只回写相关字段，避免把设置页刚保存的其它选项用旧配置盖掉
                AppConfig.Update(c =>
                {
                    c.SelectedModel = captured.DisplayName;
                    c.Engine = "local";
                    c.LocalWorkMode = "text_ocr";
                });
                _popup?.ConfigureMode(_currentMode, TranslationService.SupportsPromptModes(_config));

                // 切换模型时只卸载不兼容的旧模型，等到下次实际翻译时再按需加载
                if (_engine is { IsRunning: true }
                    && (!string.Equals(_engine.LoadedModelPath ?? "", captured.FilePath, StringComparison.OrdinalIgnoreCase)
                        || !string.Equals(_engine.LoadedMmprojPath ?? "", captured.MmprojPath ?? "", StringComparison.OrdinalIgnoreCase)))
                {
                    Log($"tray model switch: unload {_engine.LoadedModelPath ?? "(none)"} -> {captured.FilePath} (lazy load)");
                    _engine.Unload();
                }

                RefreshTrayMenuTheme();
            };
            parent.DropDownItems.Add(item);
        }

        TrayMenuStyler.StyleItems(parent.DropDownItems);
        TrayMenuStyler.ApplyDwm(parent.DropDown, ThemeManager.Resolve(_config.Theme));
    }

    private void FillVisionModelMenu(WinForms.ToolStripMenuItem parent)
    {
        parent.DropDownItems.Clear();
        var scanned = _engine?.ScanVisionModels(_config.CustomVisionModels, _config.HiddenVisionModels) ?? new List<ModelInfo>();
        var models = SortLocalModels(scanned, _config.VisionModelSortOrder);

        if (models.Count == 0)
        {
            parent.DropDownItems.Add(new WinForms.ToolStripMenuItem(I18n.T("Str_TrayNoVisionModel")) { Enabled = false });
            TrayMenuStyler.StyleItems(parent.DropDownItems);
            TrayMenuStyler.ApplyDwm(parent.DropDown, ThemeManager.Resolve(_config.Theme));
            return;
        }

        var isLocal = !string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase);
        foreach (var m in models)
        {
            var suffix = m.IsCustomPath ? I18n.T("Str_TrayExternalTag") : "";
            var item = new WinForms.ToolStripMenuItem($"{m.DisplayName}  ·  {m.SizeText}{suffix}")
            {
                Checked = isLocal
                          && _config.IsVisionWorkMode
                          && string.Equals(m.DisplayName, _config.SelectedVisionModel, StringComparison.OrdinalIgnoreCase),
            };
            var captured = m;
            item.Click += (_, _) =>
            {
                _config.SelectedVisionModel = captured.DisplayName;
                _config.Engine = "local";
                _config.LocalWorkMode = "vision";
                AppConfig.Update(c =>
                {
                    c.SelectedVisionModel = captured.DisplayName;
                    c.Engine = "local";
                    c.LocalWorkMode = "vision";
                });
                _popup?.ConfigureMode(_currentMode, TranslationService.SupportsPromptModes(_config));
                _ = OfflineOcrClient.ShutdownWorkerAsync();

                if (_engine is { IsRunning: true }
                    && (!string.Equals(_engine.LoadedModelPath ?? "", captured.FilePath, StringComparison.OrdinalIgnoreCase)
                        || !string.Equals(_engine.LoadedMmprojPath ?? "", captured.MmprojPath ?? "", StringComparison.OrdinalIgnoreCase)))
                {
                    Log($"tray vision model switch: unload {_engine.LoadedModelPath ?? "(none)"} -> {captured.FilePath} (lazy load)");
                    _engine.Unload();
                }

                RefreshTrayMenuTheme();
            };
            parent.DropDownItems.Add(item);
        }

        TrayMenuStyler.StyleItems(parent.DropDownItems);
        TrayMenuStyler.ApplyDwm(parent.DropDown, ThemeManager.Resolve(_config.Theme));
    }

    private void FillOcrModelMenu(WinForms.ToolStripMenuItem parent)
    {
        parent.DropDownItems.Clear();

        var scanned = OfflineOcrClient.ScanOcrModels(AppContext.BaseDirectory, _config.CustomOcrModelDirs, _config.HiddenOcrModels);
        var list = (_config.OcrModelSortOrder?.ToLowerInvariant() switch
        {
            "size_asc" => scanned.OrderBy(m => m.TotalBytes).ThenBy(m => m.DisplayName, StringComparer.OrdinalIgnoreCase),
            "name_asc" => scanned.OrderBy(m => m.DisplayName, StringComparer.OrdinalIgnoreCase),
            "name_desc" => scanned.OrderByDescending(m => m.DisplayName, StringComparer.OrdinalIgnoreCase),
            _ => scanned.OrderByDescending(m => m.TotalBytes).ThenBy(m => m.DisplayName, StringComparer.OrdinalIgnoreCase),
        }).ToList();

        if (list.Count == 0)
        {
            parent.DropDownItems.Add(new WinForms.ToolStripMenuItem(I18n.T("Str_TrayNoOcrModel")) { Enabled = false });
            TrayMenuStyler.StyleItems(parent.DropDownItems);
            TrayMenuStyler.ApplyDwm(parent.DropDown, ThemeManager.Resolve(_config.Theme));
            return;
        }

        var active = string.IsNullOrWhiteSpace(_config.SelectedOcrModel) ? list[0].DisplayName : _config.SelectedOcrModel;
        foreach (var m in list)
        {
            var suffix = m.IsExternal ? I18n.T("Str_TrayExternalTag") : "";
            var item = new WinForms.ToolStripMenuItem($"{m.DisplayName}  ·  {m.SizeText}{suffix}")
            {
                Checked = string.Equals(m.DisplayName, active, StringComparison.OrdinalIgnoreCase)
                          || string.Equals(m.DirPath, active, StringComparison.OrdinalIgnoreCase)
                          || string.Equals(Path.GetFileName(m.DirPath), active, StringComparison.OrdinalIgnoreCase),
            };
            var captured = m;
            item.Click += (_, _) =>
            {
                _config.SelectedOcrModel = captured.DisplayName;
                if (string.Equals(_config.OcrEngineMode, "system", StringComparison.OrdinalIgnoreCase))
                    _config.OcrEngineMode = "smart";

                AppConfig.Update(c =>
                {
                    c.SelectedOcrModel = captured.DisplayName;
                    if (string.Equals(c.OcrEngineMode, "system", StringComparison.OrdinalIgnoreCase))
                        c.OcrEngineMode = "smart";
                });
                _ = OfflineOcrClient.ShutdownWorkerAsync();
                Log($"tray switched ocr model: {captured.DisplayName} (mode={_config.OcrEngineMode})");
            };
            parent.DropDownItems.Add(item);
        }

        TrayMenuStyler.StyleItems(parent.DropDownItems);
        TrayMenuStyler.ApplyDwm(parent.DropDown, ThemeManager.Resolve(_config.Theme));
    }

    private void FillApiMenu(WinForms.ToolStripMenuItem parent)
    {
        parent.DropDownItems.Clear();
        var profiles = _config.ApiProfiles ?? new List<ApiProfile>();

        if (profiles.Count == 0)
        {
            parent.DropDownItems.Add(new WinForms.ToolStripMenuItem(I18n.T("Str_TrayNoApi")) { Enabled = false });
            TrayMenuStyler.StyleItems(parent.DropDownItems);
            TrayMenuStyler.ApplyDwm(parent.DropDown, ThemeManager.Resolve(_config.Theme));
            return;
        }

        var isApi = string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase);
        foreach (var p in profiles)
        {
            var typeLabel = p.Type?.ToLowerInvariant() switch
            {
                "baidu" => I18n.T("Str_ApiTypeBaiduShort"),
                "youdao" => I18n.T("Str_ApiTypeYoudaoShort"),
                "google" => I18n.T("Str_ApiTypeGoogleShort"),
                _ => "OpenAI",
            };
            var item = new WinForms.ToolStripMenuItem($"{p.Name}  ·  {typeLabel}")
            {
                Checked = isApi && string.Equals(p.Name, _config.ActiveProfile, StringComparison.Ordinal),
            };
            var captured = p;
            item.Click += (_, _) =>
            {
                var type = string.IsNullOrWhiteSpace(captured.Type) ? "openai" : captured.Type;
                var baseUrl = captured.BaseUrl ?? "";
                var apiKey = captured.ApiKey ?? "";
                var apiModel = captured.Model ?? "";

                _config.Engine = "api";
                _config.ActiveProfile = captured.Name;
                _config.ApiType = type;
                _config.ApiBaseUrl = baseUrl;
                _config.ApiKey = apiKey;
                _config.ApiModel = apiModel;

                // 只回写接口相关字段，保留设置页里其它刚改过的选项
                AppConfig.Update(c =>
                {
                    c.Engine = "api";
                    c.ActiveProfile = captured.Name;
                    c.ApiType = type;
                    c.ApiBaseUrl = baseUrl;
                    c.ApiKey = apiKey;
                    c.ApiModel = apiModel;
                });
                _popup?.ConfigureMode(_currentMode, TranslationService.SupportsPromptModes(_config));
                if (_engine is { IsRunning: true })
                {
                    Log($"tray switched api profile ({captured.Name}): unload {_engine.LoadedModelPath ?? "(none)"}");
                    _engine.Unload();
                }
                RefreshTrayMenuTheme();
                Log($"tray switched api profile: {captured.Name} ({captured.Type})");
            };
            parent.DropDownItems.Add(item);
        }

        TrayMenuStyler.StyleItems(parent.DropDownItems);
        TrayMenuStyler.ApplyDwm(parent.DropDown, ThemeManager.Resolve(_config.Theme));
    }

    private void FillDeviceMenu(WinForms.ToolStripMenuItem parent)
    {
        parent.DropDownItems.Clear();

        var gpuOk = _engine?.SupportsGpu == true;
        var usingGpu = _config.UseGpu && gpuOk;

        var gpuItem = new WinForms.ToolStripMenuItem(gpuOk ? I18n.T("Str_TrayGpuOk") : I18n.T("Str_TrayGpuNone"))
        {
            Enabled = gpuOk,
            Checked = usingGpu,
        };
        gpuItem.Click += (_, _) =>
        {
            if (_config.UseGpu) return;
            _config.UseGpu = true;
            AppConfig.Update(c => c.UseGpu = true);
            if (_engine is { IsRunning: true }) _engine.Unload();
            Log("tray switched local device -> GPU");
        };

        var cpuItem = new WinForms.ToolStripMenuItem(I18n.T("Str_TrayCpu"))
        {
            Checked = !usingGpu,
        };
        cpuItem.Click += (_, _) =>
        {
            if (!_config.UseGpu) return;
            _config.UseGpu = false;
            AppConfig.Update(c => c.UseGpu = false);
            if (_engine is { IsRunning: true }) _engine.Unload();
            Log("tray switched local device -> CPU");
        };

        parent.DropDownItems.Add(gpuItem);
        parent.DropDownItems.Add(cpuItem);
        TrayMenuStyler.StyleItems(parent.DropDownItems);
        TrayMenuStyler.ApplyDwm(parent.DropDown, ThemeManager.Resolve(_config.Theme));
    }

    private static Drawing.Icon CreateTrayIcon(int style)
    {
        // 优先用打包进资源的图标，换样式只要换编号
        try
        {
            using var stream = UiQualityHelper.OpenBrandIconStream(style);
            if (stream != null)
                return new Drawing.Icon(stream, WinForms.SystemInformation.SmallIconSize);
        }
        catch
        {
            // 资源缺失时退回下面手绘的图标
        }

        using var bmp = new Drawing.Bitmap(32, 32);
        using (var g = Drawing.Graphics.FromImage(bmp))
        {
            g.SmoothingMode = Drawing.Drawing2D.SmoothingMode.AntiAlias;
            g.TextRenderingHint = System.Drawing.Text.TextRenderingHint.AntiAliasGridFit;
            g.Clear(Drawing.Color.Transparent);
            using var brush = new Drawing.SolidBrush(Drawing.Color.FromArgb(43, 89, 195));
            using var path = new Drawing.Drawing2D.GraphicsPath();
            path.AddArc(1, 1, 10, 10, 180, 90);
            path.AddArc(21, 1, 10, 10, 270, 90);
            path.AddArc(21, 21, 10, 10, 0, 90);
            path.AddArc(1, 21, 10, 10, 90, 90);
            path.CloseFigure();
            g.FillPath(brush, path);
            using var font = new Drawing.Font("Microsoft YaHei UI", 16, Drawing.FontStyle.Bold, Drawing.GraphicsUnit.Pixel);
            using var fmt = new Drawing.StringFormat
            {
                Alignment = Drawing.StringAlignment.Center,
                LineAlignment = Drawing.StringAlignment.Center,
            };
            g.DrawString("译", font, Drawing.Brushes.White, new Drawing.RectangleF(0, 1, 32, 32), fmt);
        }

        var handle = bmp.GetHicon();
        try
        {
            using var tmp = Drawing.Icon.FromHandle(handle);
            return (Drawing.Icon)tmp.Clone();
        }
        finally
        {
            // GetHicon 创建的句柄归调用方释放；Clone 已经复制了一份，原句柄不销毁就会泄漏
            DestroyIcon(handle);
        }
    }

    [System.Runtime.InteropServices.DllImport("user32.dll", SetLastError = true)]
    private static extern bool DestroyIcon(IntPtr hIcon);

    // ---------- 热键 ----------

    private void RegisterHotkeys()
    {
        _hotkey ??= new HotkeyManager();
        _hotkey.Pressed -= OnTranslateHotkey;
        _hotkey.Pressed += OnTranslateHotkey;
        if (!_hotkey.Register(_config.Hotkey))
        {
            Log("translate hotkey FAILED: " + _hotkey.LastError);
            _tray?.ShowBalloonTip(4000, I18n.T("Str_HotkeyFailTranslate"),
                I18n.Format("Str_HotkeyOccupied", _config.Hotkey), WinForms.ToolTipIcon.Warning);
        }
        else Log("translate hotkey: " + _config.Hotkey);

        _ocrHotkey ??= new HotkeyManager();
        _ocrHotkey.Pressed -= OnOcrHotkey;
        _ocrHotkey.Pressed += OnOcrHotkey;
        if (!_ocrHotkey.Register(_config.OcrHotkey))
        {
            Log("ocr hotkey FAILED: " + _ocrHotkey.LastError);
            _tray?.ShowBalloonTip(4000, I18n.T("Str_HotkeyFailOcr"),
                I18n.Format("Str_HotkeyOccupied", _config.OcrHotkey), WinForms.ToolTipIcon.Warning);
        }
        else Log("ocr hotkey: " + _config.OcrHotkey);

        _ocrCopyHotkey ??= new HotkeyManager();
        _ocrCopyHotkey.Pressed -= OnOcrCopyHotkey;
        _ocrCopyHotkey.Pressed += OnOcrCopyHotkey;
        if (string.IsNullOrWhiteSpace(_config.OcrCopyHotkey))
        {
            _ocrCopyHotkey.Unregister();
            Log("ocr copy hotkey: disabled");
        }
        else if (!_ocrCopyHotkey.Register(_config.OcrCopyHotkey))
        {
            Log("ocr copy hotkey FAILED: " + _ocrCopyHotkey.LastError);
            _tray?.ShowBalloonTip(4000, I18n.T("Str_HotkeyFailOcr"),
                I18n.Format("Str_HotkeyOccupied", _config.OcrCopyHotkey), WinForms.ToolTipIcon.Warning);
        }
        else Log("ocr copy hotkey: " + _config.OcrCopyHotkey);

        var repKey = string.IsNullOrWhiteSpace(_config.ReplaceHotkey) ? "Alt+R" : _config.ReplaceHotkey;
        _replaceHotkey ??= new HotkeyManager();
        _replaceHotkey.Pressed -= OnReplaceHotkey;
        _replaceHotkey.Pressed += OnReplaceHotkey;
        if (!_replaceHotkey.Register(repKey))
        {
            Log("replace hotkey FAILED: " + _replaceHotkey.LastError);
            _tray?.ShowBalloonTip(4000, I18n.T("Str_HotkeyFailReplace"),
                I18n.Format("Str_HotkeyOccupied", repKey), WinForms.ToolTipIcon.Warning);
        }
        else Log("replace hotkey: " + repKey);

        _clipboardWatcher ??= new ClipboardWatcher();
        _clipboardWatcher.DoubleCopyDetected -= OnDoubleCopyDetected;
        _clipboardWatcher.DoubleCopyDetected += OnDoubleCopyDetected;
        _clipboardWatcher.SetEnabled(_config.DoubleCtrlCEnabled);
    }

    private async void OnDoubleCopyDetected(string text, IntPtr sourceHwnd)
    {
        try
        {
            if (DndService.ShouldBlock(_config, out var reason))
            {
                Log("dnd blocked (double Ctrl+C): " + reason);
                return;
            }
            Log($"double Ctrl+C detected: len={text.Length} hwnd={sourceHwnd}");
            if (_config.SmartJoinLines) text = TextGrabber.CleanLineBreaks(text);
            if (string.IsNullOrWhiteSpace(text)) return;

            if (_config.PopupIsolateProcess && !string.IsNullOrWhiteSpace(Environment.ProcessPath))
            {
                if (_popup is { IsVisible: true }) { _popup.Close(); _popup = null; }
                if (_popupProc is { HasExited: false }) ClosePopupChild();
                if (!string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase)
                    && _engine != null && !_engine.IsReady)
                    _ = PrewarmAsync();
                LaunchTranslateChild(text, sourceHwnd, null);
                return;
            }

            ResetCts();
            _popup?.Close();
            _popup = CreatePopup();
            _popup.Show();
            _popup.SetSourceWindow(sourceHwnd);
            _popup.SetAnchor(null);
            await TranslateTextAsync(text);
        }
        catch (Exception ex)
        {
            Log($"OnDoubleCopyDetected unhandled: {ex.Message}");
        }
    }

    private async void OnReplaceHotkey(object? sender, EventArgs e)
    {
        try
        {
            if (DndService.ShouldBlock(_config, out var reason))
            {
                Log("dnd blocked (replace): " + reason);
                return;
            }
            Log("replace hotkey pressed");
            await ReplaceSelectionAsync();
        }
        catch (Exception ex)
        {
            Log($"OnReplaceHotkey unhandled: {ex.Message}");
        }
    }

    /// <summary>
    /// 一键替换翻译（快捷键触发）：取当前选中文本 → 翻译 → 直接粘贴替换原窗口选区。
    /// 若翻译完成前用户已切走窗口，则把译文写入剪贴板并气泡提示，不误贴到其它窗口。
    /// </summary>
    private async Task ReplaceSelectionAsync()
    {
        BeginTrackedActivity();
        try
        {
            string? text;
            IntPtr sourceHwnd;
            try
            {
                text = TextGrabber.Grab(_config.GrabMode);
                sourceHwnd = TextGrabber.LastSourceHwnd;
            }
            catch (Exception ex)
            {
                Log("replace grab failed: " + ex.Message);
                return;
            }

            if (string.IsNullOrWhiteSpace(text)) return;
            if (_config.SmartJoinLines) text = TextGrabber.CleanLineBreaks(text);

            var target = TranslationService.ResolveTarget(text, _config);
            using var cts = new CancellationTokenSource(TimeSpan.FromSeconds(45));
            var ct = cts.Token;

            try
            {
                var baseUrl = "";
                if (!string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase))
                {
                    var ready = await EnsureEngineAsync(ct);
                    if (!ready.Ok)
                    {
                        try { _tray?.ShowBalloonTip(3500, I18n.T("Str_ReplaceFailTitle"), ready.Message, WinForms.ToolTipIcon.Warning); } catch { }
                        return;
                    }
                    baseUrl = _engine!.BaseUrl;
                }

                var sb = new System.Text.StringBuilder();
                var localEngine = !string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase);
                if (localEngine) _engine?.BeginTranslateLease();
                try
                {
                    await Task.Run(async () =>
                    {
                        await foreach (var piece in TranslationService.TranslateAsync(text, _config, baseUrl, target, ct))
                            sb.Append(piece);
                    }, ct);
                }
                finally
                {
                    if (localEngine) _engine?.EndTranslateLease();
                }

                _engine?.MarkUsed();

                var translated = PopupWindow.StripPreamble(
                    System.Text.RegularExpressions.Regex.Replace(sb.ToString(), @"/nt/n|/n(?![A-Za-z0-9_])", "\n")).Trim();
                if (string.IsNullOrWhiteSpace(translated)) return;

                if (_config.HistoryEnabled)
                    HistoryService.Add(text, translated, target, "translate", EngineLabel());

                var pasted = await Task.Run(() => TextGrabber.PasteToWindow(sourceHwnd, translated));
                Log($"replace done: pasted={pasted} len={translated.Length}");
                if (!pasted)
                {
                    try
                    {
                        ClipboardWatcher.SuppressFor(700);
                        TextGrabber.TrySetClipboardText(translated);
                        _tray?.ShowBalloonTip(3000, I18n.T("Str_ReplaceCopiedTitle"), I18n.T("Str_ReplaceCopiedBody"), WinForms.ToolTipIcon.Info);
                    }
                    catch { }
                }
            }
            catch (Exception ex)
            {
                Log("replace translate failed: " + ex.Message);
                try { _tray?.ShowBalloonTip(3500, I18n.T("Str_ReplaceFailTitle"), ex.Message, WinForms.ToolTipIcon.Warning); } catch { }
            }
            finally
            {
                if (!IsAnyTranslateUiOpen())
                    _lastTranslateUiClosedAt = DateTime.Now;
            }
        }
        finally
        {
            EndTrackedActivity();
        }
    }

    private async void OnTranslateHotkey(object? sender, EventArgs e)
    {
        try
        {
            Log("translate hotkey pressed");
            if (_inputProc is { HasExited: false })
            {
                CloseInputChild();
                return;
            }
            if (_popupProc is { HasExited: false })
            {
                ClosePopupChild();
                return;
            }
            if (_popup is { IsVisible: true })
            {
                _popup.Close();
                _popup = null;
                CancelCts();
                return;
            }
            if (DndService.ShouldBlock(_config, out var reason))
            {
                Log("dnd blocked (translate): " + reason);
                return;
            }
            await TranslateSelectionAsync();
        }
        catch (Exception ex)
        {
            Log($"OnTranslateHotkey unhandled: {ex.Message}");
        }
    }

    private async void OnOcrHotkey(object? sender, EventArgs e)
    {
        try
        {
            if (DndService.ShouldBlock(_config, out var reason))
            {
                Log("dnd blocked (ocr): " + reason);
                return;
            }
            Log("ocr hotkey pressed");
            await StartOcrAsync();
        }
        catch (Exception ex)
        {
            Log($"OnOcrHotkey unhandled: {ex.Message}");
        }
    }

    private async void OnOcrCopyHotkey(object? sender, EventArgs e)
    {
        try
        {
            if (DndService.ShouldBlock(_config, out var reason))
            {
                Log("dnd blocked (ocr copy): " + reason);
                return;
            }
            Log("ocr copy hotkey pressed");
            await StartOcrCopyAsync();
        }
        catch (Exception ex)
        {
            Log($"OnOcrCopyHotkey unhandled: {ex.Message}");
        }
    }

    // ---------- 卸载策略 ----------

    private void SetupIdleTimer()
    {
        _idleTimer = new System.Windows.Threading.DispatcherTimer
        {
            Interval = TimeSpan.FromSeconds(15),
        };
        _idleTimer.Tick += (_, _) => CheckIdleUnload();
        _idleTimer.Start();
    }

    // ---------- 60 秒单次防抖空闲内存回收（仅主进程） ----------

    private void BeginTrackedActivity()
    {
        if (!_ownsMutex) return;
        Interlocked.Increment(ref _activeTaskCount);
        if (Dispatcher.CheckAccess())
            _memTrimTimer?.Stop();
        else
            _ = Dispatcher.BeginInvoke(new Action(() => _memTrimTimer?.Stop()));
    }

    private void EndTrackedActivity()
    {
        if (!_ownsMutex) return;
        if (Interlocked.Decrement(ref _activeTaskCount) <= 0)
        {
            Interlocked.Exchange(ref _activeTaskCount, 0);
            ScheduleIdleMemoryTrim();
        }
    }

    private void ScheduleIdleMemoryTrim()
    {
        if (!_ownsMutex) return;
        void ResetTimer()
        {
            if (_memTrimTimer == null)
            {
                _memTrimTimer = new System.Windows.Threading.DispatcherTimer
                {
                    Interval = TimeSpan.FromSeconds(60),
                };
                _memTrimTimer.Tick += OnIdleMemoryTrimTick;
            }
            _memTrimTimer.Stop();
            _memTrimTimer.Start();
        }
        if (Dispatcher.CheckAccess())
            ResetTimer();
        else
            _ = Dispatcher.BeginInvoke(new Action(ResetTimer));
    }

    private void OnIdleMemoryTrimTick(object? sender, EventArgs e)
    {
        _memTrimTimer?.Stop();
        if (!_ownsMutex) return;
        if (Volatile.Read(ref _activeTaskCount) > 0) return;
        if (_popup is { IsVisible: true }) return;
        if (_settingsWin is { IsVisible: true }) return;
        if (_popupProc is { HasExited: false }
            || _inputProc is { HasExited: false }
            || _settingsProc is { HasExited: false }
            || _componentProc is { HasExited: false }
            || _historyProc is { HasExited: false })
            return;
        if (_downloads is { HasActiveDownloads: true }) return;
        if (Interlocked.CompareExchange(ref _memTrimRunning, 1, 0) != 0) return;

        _ = Task.Run(() =>
        {
            try
            {
                using var proc = Process.GetCurrentProcess();
                var beforeMb = proc.WorkingSet64 / (1024.0 * 1024.0);
                System.Runtime.GCSettings.LargeObjectHeapCompactionMode =
                    System.Runtime.GCLargeObjectHeapCompactionMode.CompactOnce;
                GC.Collect(GC.MaxGeneration, GCCollectionMode.Aggressive, blocking: true, compacting: true);
                GC.WaitForPendingFinalizers();
                GC.Collect(GC.MaxGeneration, GCCollectionMode.Optimized, blocking: false);
                NativeMethods.SetProcessWorkingSetSizeEx(proc.Handle, (IntPtr)(-1), (IntPtr)(-1), 0);
                proc.Refresh();
                var afterMb = proc.WorkingSet64 / (1024.0 * 1024.0);
                Log($"idle memory trim: {beforeMb:F1}MB -> {afterMb:F1}MB");
            }
            catch (Exception ex)
            {
                Log("idle memory trim failed: " + ex.Message);
            }
            finally
            {
                Interlocked.Exchange(ref _memTrimRunning, 0);
            }
        });
    }

    private bool IsAnyTranslateUiOpen() =>
        (_popup is { IsVisible: true })
        || (_popupProc is { HasExited: false })
        || (_inputProc is { HasExited: false });

    private void CheckIdleUnload()
    {
        if (_config.PrewarmModel) return;
        if (_engine == null || !_engine.IsRunning || _engine.IsBusy) return;
        if (IsAnyTranslateUiOpen()) return;
        if (!string.Equals(_config.ActiveUnloadPolicy, "afterMinutes", StringComparison.OrdinalIgnoreCase)) return;

        var since = _lastTranslateUiClosedAt ?? _engine.LastUsedAt;
        if (!since.HasValue) return;

        var idle = DateTime.Now - since.Value;
        var limit = TimeSpan.FromMinutes(Math.Max(0.5, _config.ActiveUnloadMinutes));
        if (idle < limit) return;

        Log($"idle unload (after popup closed): {idle.TotalMinutes:F1} min >= {limit.TotalMinutes:F1} min");
        UnloadEngineWithToast();
    }

    private void OnPopupClosed()
    {
        if (IsAnyTranslateUiOpen()) return;
        _lastTranslateUiClosedAt = DateTime.Now;
        if (_config.PrewarmModel) return;
        if (string.Equals(_config.ActiveUnloadPolicy, "onPopupClose", StringComparison.OrdinalIgnoreCase))
        {
            if (_engine is { IsRunning: true })
            {
                Log("unload on popup close");
                UnloadEngineWithToast();
            }
        }
    }

    /// <summary>仅用于定时/关闭策略自动卸载本地大模型，并在启用时弹出胶囊通知（不用于手动切换/退出）。</summary>
    private void UnloadEngineWithToast()
    {
        if (_engine == null) return;
        var unloadedName = Path.GetFileNameWithoutExtension(_engine.LoadedModelPath ?? "");
        var wasVision = !string.IsNullOrEmpty(_engine.LoadedMmprojPath);

        _engine.Unload();

        if (_config.ModelUnloadToastEnabled)
        {
            var key = wasVision ? "Str_ToastUnloadVisionFmt" : "Str_ToastUnloadTextFmt";
            var msg = I18n.Format(key, string.IsNullOrWhiteSpace(unloadedName) ? "Model" : unloadedName);
            ToastNotifier.Show(msg, _config.ModelUnloadToastSeconds, _config.Theme, isError: false, category: "model_unload");
        }
        ScheduleIdleMemoryTrim();
    }

    // ---------- 主流程 ----------

    private PopupWindow CreatePopup()
    {
        // 把自动关闭设置传给浮窗（静态属性，构造时读）
        PopupWindow.AutoCloseEnabled = _config.PopupAutoClose;
        PopupWindow.AutoCloseSeconds = _config.PopupAutoCloseSeconds;
        PopupWindow.AutoClosePauseOnHover = _config.PopupAutoClosePauseOnHover;
        PopupWindow.TimedCloseEnabled = _config.PopupTimedCloseEnabled;
        PopupWindow.TimedCloseSeconds = _config.PopupTimedCloseSeconds;

        var popup = new PopupWindow();
        popup.ApplyTheme(_config.Theme, _config.PopupOpacity);
        popup.ApplyLayoutAndFont(_config);
        popup.ConfigureMode(_currentMode, TranslationService.SupportsPromptModes(_config));

        popup.LanguageRequested += async lang => await OnLanguageRequestedAsync(lang);
        popup.ModeRequested += async mode => await OnModeRequestedAsync(mode);
        popup.HistoryRequested += () => OpenHistory();
        popup.ManualTextSubmitted += async text => await OnManualSubmitAsync(text);
        popup.SourceEditSubmitted += async text =>
        {
            _currentSource = text;
            var target = TranslationService.ResolveTarget(text, _config, _currentTarget);
            await RetranslateAsync(target);
        };
        popup.OcrRequested += async () => await StartOcrAsync();

        popup.SettingsRequested += () =>
        {
            Log("SettingsRequested fired");
            try
            {
                OpenSettings();
                Log("OpenSettings returned");
            }
            catch (Exception ex)
            {
                Log("open settings failed: " + ex);
            }
        };

        AttachPopupSpeechHandler(popup, "speak");

        popup.QuickLanguagesChanged += langs =>
        {
            _config.QuickLanguages = langs;
            // 只回写快捷语言，避免把别处刚保存的设置整份覆盖
            AppConfig.Update(c => c.QuickLanguages = new List<string>(langs));
            Log("quick languages updated: " + string.Join(",", langs));
        };

        popup.Closed += (_, _) =>
        {
            // 关闭浮窗就停止朗读，否则声音会一直响
            try { _speech?.Stop(); } catch { }

            if (ReferenceEquals(_popup, popup))
            {
                // 浮窗被关掉（手动关、自动关闭、Esc）就没人接收译文了，
                // 终止还在后台跑的翻译，别白白占用 CPU/GPU 直到译完。
                CancelCts();
                _popup = null;
                OnPopupClosed();
                ScheduleIdleMemoryTrim();
            }
        };

        popup.ApplyTtsVisibility(_config.TtsEnabled);
        popup.ApplyHotkeyHints(_config.OcrHotkey, _config.ReplaceHotkey);
        popup.ReplaceRequested += (translated, sourceHwnd) =>
        {
            popup.Close();
            _ = Task.Run(() => TextGrabber.PasteToWindow(sourceHwnd, translated));
        };
        return popup;
    }

    private async Task TranslateSelectionAsync()
    {
        BeginTrackedActivity();
        try
        {
            await TranslateSelectionCoreAsync();
        }
        finally
        {
            EndTrackedActivity();
        }
    }

    private async Task TranslateSelectionCoreAsync()
    {
        ResetCts();

        // 极低待机内存模式：取词后把浮窗、流式渲染与朗读放进独立短生命周期子进程，
        // 关窗即退出进程，WPF 渲染缓存与系统组件内存 100% 归还系统，主程序稳在 ~20MB。
        if (_config.PopupIsolateProcess && !string.IsNullOrWhiteSpace(Environment.ProcessPath))
        {
            if (_popup is { IsVisible: true })
            {
                _popup.Close();
                _popup = null;
            }
            if (_popupProc is { HasExited: false }) ClosePopupChild();

            string? isolatedText;
            try
            {
                Log("grab start, mode=" + _config.GrabMode);
                isolatedText = TextGrabber.Grab(_config.GrabMode);
                Log($"grab done: via={TextGrabber.LastMethod} len={isolatedText?.Length ?? 0}");
            }
            catch (Exception ex)
            {
                Log("grab threw: " + ex);
                isolatedText = null;
            }

            if (string.IsNullOrWhiteSpace(isolatedText))
            {
                OpenInputPopup(I18n.T("Str_InputPromptNoSel"));
                return;
            }
            if (_config.SmartJoinLines) isolatedText = TextGrabber.CleanLineBreaks(isolatedText);

            // 模型若未就绪，与拉起浮窗子进程并行预加载，减少冷启动总等待时间
            if (!string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase)
                && _engine != null && !_engine.IsReady)
            {
                _ = PrewarmAsync();
            }

            LaunchTranslateChild(isolatedText, TextGrabber.LastSourceHwnd, TextGrabber.LastSelectionRect);
            return;
        }

        _popup?.Close();
        _popup = CreatePopup();
        _popup.Show();
        _popup.ShowSource(I18n.T("Str_GrabReading"), EngineLabel());

        string? text;
        try
        {
            Log("grab start, mode=" + _config.GrabMode);
            text = TextGrabber.Grab(_config.GrabMode);
            Log($"grab done: via={TextGrabber.LastMethod} len={text?.Length ?? 0}");
        }
        catch (Exception ex)
        {
            Log("grab threw: " + ex);
            _popup.ShowError(I18n.Format("Str_GrabError", ex.Message));
            return;
        }

        if (string.IsNullOrWhiteSpace(text))
        {
            // 没取到就转成手动输入（在独立子进程里运行，输入法与语音库关闭即彻底释放，不污染主进程）
            _popup.Close();
            _popup = null;
            OpenInputPopup(I18n.T("Str_InputPromptNoSel"));
            return;
        }
        if (_config.SmartJoinLines) text = TextGrabber.CleanLineBreaks(text);

        // 记录取字来源窗口：前台窗口切走它才启动自动关闭倒计时
        _popup.SetSourceWindow(TextGrabber.LastSourceHwnd);

        // 有选区矩形就把浮窗贴到选中文字旁边，比跟着鼠标准
        var anchor = TextGrabber.LastSelectionRect;
        if (anchor.HasValue && anchor.Value.Width > 4 && anchor.Value.Height > 4)
        {
            Log($"anchor ok: {anchor.Value.X},{anchor.Value.Y} {anchor.Value.Width}x{anchor.Value.Height}");
            _popup.SetAnchor(anchor);
        }
        else
        {
            Log($"anchor missing: {(anchor.HasValue
                ? $"{anchor.Value.X},{anchor.Value.Y} {anchor.Value.Width}x{anchor.Value.Height}"
                : "null")} -> 退回跟随光标");
            _popup.SetAnchor(null);
        }

        await TranslateTextAsync(text);
    }

    private void OpenInputPopup(string? hint = null)
    {
        hint ??= I18n.T("Str_InputPromptDefault");
        if (_popup is { IsVisible: true })
        {
            CancelCts();
            _popup.Close();
            _popup = null;
        }

        if (_inputProc is { HasExited: false })
        {
            if (_inputChildHwnd != IntPtr.Zero)
            {
                ShowWindow(_inputChildHwnd, SW_RESTORE);
                SetForegroundWindow(_inputChildHwnd);
            }
            else
            {
                BringProcessWindowToFront(_inputProc);
            }
            return;
        }

        var exe = Environment.ProcessPath;
        if (string.IsNullOrWhiteSpace(exe))
        {
            // 拿不到自身路径时退回同进程模式
            _popup = CreatePopup();
            _popup.Show();
            _currentSource = "";
            _currentTarget = _config.TargetLanguage;
            _popup.ConfigureLanguages(_config.QuickLanguages, _currentTarget);
            _popup.EnterInputMode(hint);
            return;
        }

        try
        {
            var hintB64 = Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(hint));
            var proc = Process.Start(new ProcessStartInfo(exe, $"--input-child --input-hint={hintB64}")
            {
                UseShellExecute = false,
                WorkingDirectory = AppContext.BaseDirectory,
            });
            if (proc == null) return;

            _inputProc = proc;
            _inputChildHwnd = IntPtr.Zero;
            Log($"OpenInputPopup: child pid={proc.Id}");

            _ = proc.WaitForExitAsync().ContinueWith(_ =>
            {
                Dispatcher.BeginInvoke(new Action(() =>
                {
                    if (ReferenceEquals(_inputProc, proc))
                    {
                        _inputProc = null;
                        _inputChildHwnd = IntPtr.Zero;
                    }
                    try { proc.Dispose(); } catch { }
                    OnPopupClosed();
                    ScheduleIdleMemoryTrim();
                }));
            });
        }
        catch (Exception ex)
        {
            Log("open input child failed: " + ex.Message);
        }
    }

    private void CloseInputChild()
    {
        if (_inputChildHwnd != IntPtr.Zero)
        {
            PostMessage(_inputChildHwnd, WM_CLOSE, IntPtr.Zero, IntPtr.Zero);
            return;
        }
        try { if (_inputProc is { HasExited: false }) _inputProc.Kill(); } catch { }
    }

    private async Task OnManualSubmitAsync(string text)
    {
        if (_popup == null) return;
        // 输入框保持可见可编辑，改完可以再提交；沿用用户在浮窗上选的目标语言
        var target = string.IsNullOrWhiteSpace(_currentTarget) ? null : _currentTarget;
        await TranslateTextAsync(text, forcedTarget: target, fromInput: true);
    }

    private static string FormatModeStatus(string mode, string target, bool isDict) =>
        isDict ? I18n.T("Str_StatusDictQuery")
        : string.Equals(mode, "polish", StringComparison.OrdinalIgnoreCase) ? I18n.T("Str_StatusPolishing")
        : string.Equals(mode, "explain", StringComparison.OrdinalIgnoreCase) ? I18n.T("Str_StatusExplaining")
        : I18n.Format("Str_StatusTranslatingTo", I18n.LangDisplayName(target));

    /// <summary>翻译一段确定的文本。forcedTarget 为空时按自动方向决定。</summary>
    private async Task TranslateTextAsync(string source, string? forcedTarget = null, bool fromInput = false)
    {
        BeginTrackedActivity();
        try
        {
            await TranslateTextCoreAsync(source, forcedTarget, fromInput);
        }
        finally
        {
            EndTrackedActivity();
        }
    }

    private async Task TranslateTextCoreAsync(string source, string? forcedTarget = null, bool fromInput = false)
    {
        if (_popup == null)
        {
            _popup = CreatePopup();
            _popup.Show();
        }

        _currentSource = source;
        if (!fromInput) _currentMode = "translate";

        var ct = ResetCts();

        var target = TranslationService.ResolveTarget(source, _config, forcedTarget);
        _currentTarget = target;

        var supportsModes = TranslationService.SupportsPromptModes(_config);
        var effectiveMode = supportsModes ? _currentMode : "translate";
        var isDict = _config.WordDictEnabled
                     && supportsModes
                     && string.Equals(effectiveMode, "translate", StringComparison.OrdinalIgnoreCase)
                     && TranslationService.IsSingleEnglishWord(source);

        // 全程用局部变量引用“这一次”的浮窗：后台线程和 await 之后再读 _popup 字段，
        // 可能已经被关掉置空（空引用），或换成了下一次翻译的新浮窗（旧译文串进新窗口）。
        var popup = _popup;

        popup.ConfigureLanguages(_config.QuickLanguages, target);
        popup.ConfigureMode(effectiveMode, supportsModes);

        if (fromInput) popup.StartManualTranslate(EngineLabel(), I18n.LangDisplayName(target));
        else popup.ShowSource(source, EngineLabel());

        popup.SetStatus(FormatModeStatus(effectiveMode, target, isDict));

        try
        {
            if (!string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase))
            {
                var ready = await EnsureEngineAsync(ct);
                if (!ready.Ok)
                {
                    if (!ct.IsCancellationRequested) popup.ShowError(ready.Message);
                    return;
                }
            }

            Log($"translate start -> {target} mode={effectiveMode} dict={isDict}");
            popup.StartStreaming();

            // 把翻译数据的接收放到后台线程：await foreach 在后台消费 token，
            // 只往浮窗的线程安全缓冲区塞文字，不碰任何 UI 控件。
            // UI 线程由浮窗自己的 DispatcherTimer 每 100ms 刷一次，
            // 这样鼠标拖动、点击按钮全程零卡顿。
            var baseUrl = _engine!.BaseUrl;
            var localEngine = !string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase);
            if (localEngine) _engine?.BeginTranslateLease();
            try
            {
                await Task.Run(async () =>
                {
                    await foreach (var piece in TranslationService.TranslateAsync(
                        source, _config, baseUrl, target, ct, effectiveMode, isDict))
                    {
                        popup.AppendChunk(piece);
                    }
                }, ct);
            }
            finally
            {
                if (localEngine) _engine?.EndTranslateLease();
            }

            Log("translate done");
            _engine?.MarkUsed();

            // 回 UI 线程收尾
            if (!ct.IsCancellationRequested)
            {
                popup.Finish(isDict);
                if (_config.HistoryEnabled && !string.IsNullOrWhiteSpace(popup.CurrentResult))
                    HistoryService.Add(source, popup.CurrentResult, target, isDict ? "dict" : effectiveMode, EngineLabel());
            }
        }
        catch (OperationCanceledException)
        {
            // 被新的翻译取代或浮窗已关闭：忽略。
            // 但如果不是我们主动取消的，那就是在线接口超时——不提示的话浮窗会一直停在“翻译中…”
            if (!ct.IsCancellationRequested) popup.ShowError(I18n.T("Str_ErrTranslateTimeout"));
        }
        catch (Exception ex)
        {
            Log("translate failed: " + ex.Message);
            if (!ct.IsCancellationRequested) popup.ShowError(I18n.Format("Str_ErrTranslateFail", ex.Message));
        }
    }

    private async Task OnModeRequestedAsync(string mode)
    {
        _currentMode = mode;
        if (string.IsNullOrWhiteSpace(_currentSource))
        {
            _popup?.SetStatus(mode switch
            {
                "polish" => I18n.T("Str_StatusModePolishWait"),
                "explain" => I18n.T("Str_StatusModeExplainWait"),
                _ => I18n.Format("Str_StatusModeTransWait", I18n.LangDisplayName(_currentTarget)),
            });
            return;
        }
        await RetranslateAsync(_currentTarget);
    }

    /// <summary>
    /// 用户点了浮窗上的语言按钮。已经有译文就重译；
    /// 手动输入模式下还没提交，就只记下目标语言，等用户打完字再用。
    /// </summary>
    private async Task OnLanguageRequestedAsync(string target)
    {
        if (string.IsNullOrWhiteSpace(_currentSource))
        {
            _currentTarget = target;
            _popup?.ConfigureLanguages(_config.QuickLanguages, target);
            _popup?.SetStatus(I18n.Format("Str_StatusModeTransWaitEnter", I18n.LangDisplayName(target)));
            return;
        }

        await RetranslateAsync(target);
    }

    private async Task RetranslateAsync(string target)
    {
        BeginTrackedActivity();
        try
        {
            await RetranslateCoreAsync(target);
        }
        finally
        {
            EndTrackedActivity();
        }
    }

    private async Task RetranslateCoreAsync(string target)
    {
        if (string.IsNullOrWhiteSpace(_currentSource)) return;

        // 语言按钮只是临时切换，不改默认设置，避免把默认目标语言带偏
        _currentTarget = target;

        var popup = _popup;
        if (popup == null) return;

        var source = _currentSource;
        var supportsModes = TranslationService.SupportsPromptModes(_config);
        var effectiveMode = supportsModes ? _currentMode : "translate";
        var isDict = _config.WordDictEnabled
                     && supportsModes
                     && string.Equals(effectiveMode, "translate", StringComparison.OrdinalIgnoreCase)
                     && TranslationService.IsSingleEnglishWord(source);

        popup.ConfigureLanguages(_config.QuickLanguages, target);
        popup.ConfigureMode(effectiveMode, supportsModes);
        popup.StartTranslate(I18n.LangDisplayName(target));
        popup.SetStatus(FormatModeStatus(effectiveMode, target, isDict));

        var ct = ResetCts();

        try
        {
            if (!string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase))
            {
                var ready = await EnsureEngineAsync(ct);
                if (!ready.Ok)
                {
                    if (!ct.IsCancellationRequested) popup.ShowError(ready.Message);
                    return;
                }
            }

            popup.StartStreaming();

            var baseUrl = _engine!.BaseUrl;
            var localEngine = !string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase);
            if (localEngine) _engine?.BeginTranslateLease();
            try
            {
                await Task.Run(async () =>
                {
                    await foreach (var piece in TranslationService.TranslateAsync(
                        source, _config, baseUrl, target, ct, effectiveMode, isDict))
                    {
                        popup.AppendChunk(piece);
                    }
                }, ct);
            }
            finally
            {
                if (localEngine) _engine?.EndTranslateLease();
            }

            _engine?.MarkUsed();
            if (!ct.IsCancellationRequested)
            {
                popup.Finish(isDict);
                if (_config.HistoryEnabled && !string.IsNullOrWhiteSpace(popup.CurrentResult))
                    HistoryService.Add(source, popup.CurrentResult, target, isDict ? "dict" : effectiveMode, EngineLabel());
            }
        }
        catch (OperationCanceledException)
        {
            if (!ct.IsCancellationRequested) popup.ShowError(I18n.T("Str_ErrTranslateTimeout"));
        }
        catch (Exception ex)
        {
            if (!ct.IsCancellationRequested) popup.ShowError(I18n.Format("Str_ErrTranslateFail", ex.Message));
        }
    }

    private async Task StartOcrAsync()
    {
        BeginTrackedActivity();
        try
        {
            await StartOcrCoreAsync();
        }
        finally
        {
            EndTrackedActivity();
        }
    }

    private async Task StartOcrCoreAsync()
    {
        // 先抓取用户当前正在浏览的外部窗口句柄，再关闭旧浮窗或弹框选器
        var ocrSourceHwnd = CaptureExternalForegroundWindow();

        // 极低待机内存模式：截图框选、WinRT OCR 与译文浮窗全部在独立子进程里执行，
        // 关窗后 OCR 语言包、位图与 WPF 缓存立即彻底释放。
        if (_config.PopupIsolateProcess && !string.IsNullOrWhiteSpace(Environment.ProcessPath))
        {
            if (_popup is { IsVisible: true })
            {
                CancelCts();
                _popup.Close();
                _popup = null;
            }
            if (_popupProc is { HasExited: false }) ClosePopupChild();
            if (_inputProc is { HasExited: false }) CloseInputChild();

            LaunchPopupChildProcess($"--ocr-child --ocr-source={ocrSourceHwnd.ToInt64()}");
            return;
        }

        // 选择区域时先把浮窗收起来，免得挡住要识别的内容
        var previousSource = _currentSource;
        if (_popup is { IsVisible: true })
        {
            CancelCts();   // 旧浮窗上还在进行的翻译不再有人接收，别让它继续往后写
            _popup.Close();
            _popup = null;
        }
        _currentSource = previousSource;

        Log("showing selector");
        var selector = new ScreenSelector();
        selector.ShowDialog();
        var region = selector.SelectedRegion;
        Log($"selector returned: {(region.HasValue ? $"{region.Value.Width}x{region.Value.Height}" : "null")}");

        if (region == null)
        {
            Log("ocr cancelled");
            return;
        }

        var (captured, captureErr) = await CaptureRegionAfterSelectorAsync(region.Value);
        _popup = CreatePopup();
        if (ocrSourceHwnd != IntPtr.Zero) _popup.SetSourceWindow(ocrSourceHwnd);
        _popup.SetAnchor(region.Value);
        _popup.ShowSource(I18n.T("Str_OcrRecognizing"), "OCR");
        _popup.Show();

        if (captured == null)
        {
            _popup.ShowError(captureErr ?? I18n.T("Str_OcrRegionTooSmall"));
            return;
        }

        await ExecuteOcrCaptureAsync(_popup, captured, async recognized =>
        {
            Log($"ocr ok, {recognized.Length} chars");
            if (_config.SmartJoinLines) recognized = TextGrabber.CleanLineBreaks(recognized);
            await TranslateTextAsync(recognized);
        });
    }

    private async Task StartOcrCopyAsync()
    {
        BeginTrackedActivity();
        try
        {
            await StartOcrCopyCoreAsync();
        }
        finally
        {
            EndTrackedActivity();
        }
    }

    private async Task StartOcrCopyCoreAsync()
    {
        Log("showing selector (ocr copy)");
        var selector = new ScreenSelector();
        selector.ShowDialog();
        var region = selector.SelectedRegion;
        if (region == null)
        {
            Log("ocr copy cancelled");
            return;
        }

        var (captured, captureErr) = await CaptureRegionAfterSelectorAsync(region.Value);
        if (captured == null)
        {
            if (_config.OcrCopyToastEnabled)
                ToastNotifier.Show(captureErr ?? I18n.T("Str_OcrRegionTooSmall"),
                    _config.OcrCopyToastSeconds, _config.Theme, isError: true, category: "ocr_copy");
            return;
        }

        bool ok;
        string text;
        string engineLabel;
        string err;
        using (captured)
        {
            (ok, text, engineLabel, err) = await OcrService.RecognizeBitmapFastAsync(captured, _config, CancellationToken.None);
        }

        if (!ok || string.IsNullOrWhiteSpace(text))
        {
            var errMsg = !ok && !string.IsNullOrWhiteSpace(err)
                ? err
                : (ok ? I18n.T("Str_OcrCopyToastEmpty") : I18n.T("Str_OcrCopyToastFail"));
            Log($"ocr copy empty/fail: {errMsg}");
            if (_config.OcrCopyToastEnabled)
                ToastNotifier.Show(errMsg, _config.OcrCopyToastSeconds, _config.Theme, isError: true, category: "ocr_copy");
            return;
        }

        if (_config.OcrCopyJoinLines)
            text = TextGrabber.CleanLineBreaks(text);

        ClipboardWatcher.SuppressFor(1200);
        var copied = TextGrabber.TrySetClipboardText(text, excludeFromHistory: false);
        if (copied && _config.OcrCopyHistoryEnabled)
            HistoryService.AddOcr(text, engineLabel);

        Log($"ocr copy {(copied ? "ok" : "clipboard fail")}, {text.Length} chars ({engineLabel})");
        if (_config.OcrCopyToastEnabled)
        {
            var msg = copied ? I18n.Format("Str_OcrCopyToastOk", text.Length) : I18n.T("Str_OcrCopyToastFail");
            ToastNotifier.Show(msg, _config.OcrCopyToastSeconds, _config.Theme, isError: !copied, category: "ocr_copy");
        }
    }

    private static async Task<(System.Drawing.Bitmap? Bitmap, string? Error)> CaptureRegionAfterSelectorAsync(Int32Rect region)
    {
        if (region.Width < 4 || region.Height < 4)
            return (null, I18n.T("Str_OcrRegionTooSmall"));

        Log($"ocr region: {region.X},{region.Y} {region.Width}x{region.Height}");
        try
        {
            // 等待 DWM 合成完 ScreenSelector 遮罩关窗并避免在 UI 线程同步 GDI 截屏
            await Task.Delay(30);
            var bmp = await Task.Run(() => OcrService.CaptureRegionBitmap(region.X, region.Y, region.Width, region.Height));
            return (bmp, null);
        }
        catch (Exception ex)
        {
            return (null, I18n.Format("Str_OcrCaptureFail", ex.Message));
        }
    }

    private ModelInfo? ResolveActiveLocalModel()
    {
        var mgr = _engine ?? new EngineManager(AppContext.BaseDirectory, _config.EngineVariant);
        return mgr.ResolveSelectedModel(_config);
    }

    private bool IsLocalVisionActive(out ModelInfo? visionModel)
    {
        visionModel = null;
        if (!string.Equals(_config.Engine, "local", StringComparison.OrdinalIgnoreCase))
            return false;
        if (!_config.IsVisionWorkMode)
            return false;
        var m = ResolveActiveLocalModel();
        if (m == null || !m.HasVision) return false;
        visionModel = m;
        return true;
    }

    private async Task ExecuteOcrCaptureAsync(
        PopupWindow popup,
        System.Drawing.Bitmap captured,
        Func<string, Task> onRecognized,
        bool childMode = false)
    {
        BeginTrackedActivity();
        try
        {
            await ExecuteOcrCaptureCoreAsync(popup, captured, onRecognized, childMode);
        }
        finally
        {
            EndTrackedActivity();
        }
    }

    private async Task ExecuteOcrCaptureCoreAsync(
        PopupWindow popup,
        System.Drawing.Bitmap captured,
        Func<string, Task> onRecognized,
        bool childMode = false)
    {
        var bmpGate = new object();
        var disposed = false;

        System.Drawing.Bitmap? TryCloneCaptured()
        {
            lock (bmpGate)
            {
                if (disposed) return null;
                try { return (System.Drawing.Bitmap)captured.Clone(); }
                catch { return null; }
            }
        }

        popup.Closed += (_, _) =>
        {
            lock (bmpGate)
            {
                if (disposed) return;
                disposed = true;
                try { captured.Dispose(); } catch { }
            }
            CancelCts();
        };

        // 在后台线程检测当前是否为视觉模型（避免冷启动扫描 GGUF 元数据卡住 UI 拖动）
        var visionModel = await Task.Run(() => IsLocalVisionActive(out var vm) ? vm : null);
        if (disposed) return;

        // 当前选中的本地模型带有视觉编码器（.gguf + mmproj）：
        // 直接单次流式请求全包「识别 + 翻译」，自动跳过独立 OCR 避免双份显存/内存冲突。
        if (visionModel != null)
        {
            await ExecuteVisionCaptureAsync(popup, TryCloneCaptured, visionModel, childMode, () => disposed);
            return;
        }

        popup.ShowSource(I18n.T("Str_OcrRecognizing"), "OCR");

        popup.HighPrecisionOcrRequested += async () =>
        {
            if (disposed) return;
            popup.ShowSource(I18n.T("Str_OcrRecognizingHp"), "PP-OCR");
            using var hpBmp = TryCloneCaptured();
            if (hpBmp == null) return;
            var off = await OcrService.RecognizeBitmapWithPolicyAsync(hpBmp, _config, forceOffline: true);
            if (disposed) return;

            if (!off.Ok)
            {
                popup.ShowError(off.Error);
                return;
            }
            popup.SetReOcrAvailable(false);
            await onRecognized(off.Text);
        };

        using var initialBmp = TryCloneCaptured();
        if (initialBmp == null) return;
        var (ok, text, error, usedOffline) = await OcrService.RecognizeBitmapWithPolicyAsync(initialBmp, _config, forceOffline: false);
        if (disposed) return;

        popup.SetReOcrAvailable(!usedOffline && OfflineOcrClient.IsReady(AppContext.BaseDirectory, _config));
        if (!ok)
        {
            Log("ocr failed: " + error);
            popup.ShowError(error);
            return;
        }

        await onRecognized(text);
    }

    private async Task ExecuteVisionCaptureAsync(
        PopupWindow popup,
        Func<System.Drawing.Bitmap?> tryCloneCaptured,
        ModelInfo visionModel,
        bool childMode,
        Func<bool> isDisposed)
    {
        BeginTrackedActivity();
        try
        {
            await ExecuteVisionCaptureCoreAsync(popup, tryCloneCaptured, visionModel, childMode, isDisposed);
        }
        finally
        {
            EndTrackedActivity();
        }
    }

    private async Task ExecuteVisionCaptureCoreAsync(
        PopupWindow popup,
        Func<System.Drawing.Bitmap?> tryCloneCaptured,
        ModelInfo visionModel,
        bool childMode,
        Func<bool> isDisposed)
    {
        var ct = ResetCts();

        _currentMode = "translate";
        _currentSource = "";
        _currentTarget = _config.TargetLanguage;

        popup.SetReOcrAvailable(false);
        popup.ConfigureLanguages(_config.QuickLanguages, _currentTarget);
        popup.ConfigureMode("translate", true);
        popup.ShowSource(I18n.T("Str_VisionOcrReading"), EngineLabel());
        popup.UpdateStreamSource(I18n.T("Str_VisionOcrReading"), revealEditButton: false);

        try
        {
            string baseUrl;
            if (childMode)
            {
                popup.SetStatus(I18n.T("Str_StatusPreparingLocal"));
                var reply = await AppIpcClient.SendAsync("ENSURE_ENGINE", connectTimeoutMs: 2000, ct);
                if (reply == null || !reply.StartsWith("OK\t", StringComparison.Ordinal))
                {
                    var msg = reply != null && reply.StartsWith("ERR\t", StringComparison.Ordinal)
                        ? reply[4..]
                        : I18n.T("Str_ErrMainIpc");
                    if (!ct.IsCancellationRequested && !isDisposed()) popup.ShowError(msg);
                    return;
                }
                baseUrl = reply[3..];
            }
            else
            {
                var ready = await EnsureEngineAsync(ct);
                if (!ready.Ok)
                {
                    if (!ct.IsCancellationRequested && !isDisposed()) popup.ShowError(ready.Message);
                    return;
                }
                baseUrl = _engine!.BaseUrl;
            }

            if (isDisposed() || ct.IsCancellationRequested) return;

            popup.SetStatus(I18n.T("Str_VisionOcrTranslating"));
            popup.StartStreaming();

            if (childMode) _ = AppIpcClient.SendAsync("TRANSLATE_ACTIVE");
            else _engine?.BeginTranslateLease();

            var imageDataUrl = await Task.Run(() =>
            {
                using var work = tryCloneCaptured();
                return work == null ? null : OcrService.EncodeBitmapToPngDataUrl(work);
            }, ct);
            if (string.IsNullOrEmpty(imageDataUrl) || isDisposed() || ct.IsCancellationRequested)
            {
                if (childMode) _ = AppIpcClient.SendAsync("TRANSLATE_IDLE");
                else _engine?.EndTranslateLease();
                return;
            }
            var srcSb = new System.Text.StringBuilder();
            var capturedSource = "";
            try
            {
                // Stage 1：用纯逐字 OCR 提示提取图片可见文字（同一本地引擎实例，绝不把原文当成译文回显）
                await Task.Run(async () =>
                {
                    await foreach (var piece in TranslationService.StreamVisionOcrAsync(imageDataUrl, _config, baseUrl, ct))
                    {
                        srcSb.Append(piece);
                        if (isDisposed() || ct.IsCancellationRequested) break;
                        var partial = srcSb.ToString();
                        _ = Dispatcher.BeginInvoke(new Action(() =>
                        {
                            if (!isDisposed()) popup.UpdateStreamSource(partial, revealEditButton: false);
                        }));
                    }
                }, ct);

                if (isDisposed() || ct.IsCancellationRequested) return;

                var rawSrc = TranslationService.CleanVisionSegment(srcSb.ToString());
                var finalSrc = _config.SmartJoinLines && !string.IsNullOrWhiteSpace(rawSrc)
                    ? TextGrabber.CleanLineBreaks(rawSrc)
                    : rawSrc;
                capturedSource = finalSrc;

                if (string.IsNullOrWhiteSpace(finalSrc))
                {
                    popup.ShowError(I18n.T("Str_OcrEmpty"));
                    return;
                }

                _currentSource = finalSrc;
                _currentTarget = TranslationService.ResolveTarget(finalSrc, _config, null);
                popup.UpdateStreamSource(finalSrc, revealEditButton: true);
                popup.ConfigureLanguages(_config.QuickLanguages, _currentTarget);
                popup.SetStatus(FormatModeStatus("translate", _currentTarget, isDict: false));

                // Stage 2：C# 已精确决定唯一目标语言后再流式翻译（通用 VLM 走纯文本翻译，HunyuanOCR 走单向看图直译）
                var useDirectVision = TranslationService.IsHunyuanOcrModel(visionModel.DisplayName);
                await Task.Run(async () =>
                {
                    var stream = useDirectVision
                        ? TranslationService.StreamVisionDirectTranslateAsync(imageDataUrl, _currentTarget, _config, baseUrl, ct)
                        : TranslationService.TranslateAsync(finalSrc, _config, baseUrl, _currentTarget, ct);
                    await foreach (var piece in stream)
                    {
                        popup.AppendChunk(piece);
                    }
                }, ct);
            }
            finally
            {
                if (childMode) _ = AppIpcClient.SendAsync("TRANSLATE_IDLE");
                else _engine?.EndTranslateLease();
            }

            if (childMode) _ = AppIpcClient.SendAsync("MARK_USED");
            else _engine?.MarkUsed();

            if (!ct.IsCancellationRequested && !isDisposed())
            {
                popup.Finish(isDict: false);
                if (_config.HistoryEnabled && !string.IsNullOrWhiteSpace(popup.CurrentResult))
                {
                    var histSrc = string.IsNullOrWhiteSpace(capturedSource)
                        ? I18n.T("Str_VisionOcrHistFallback")
                        : capturedSource;
                    HistoryService.Add(histSrc, popup.CurrentResult, _currentTarget, "translate", EngineLabel());
                }
            }
        }
        catch (OperationCanceledException)
        {
            if (!ct.IsCancellationRequested && !isDisposed())
                popup.ShowError(I18n.T("Str_ErrTranslateTimeout"));
        }
        catch (Exception ex)
        {
            if (!ct.IsCancellationRequested && !isDisposed())
                popup.ShowError(I18n.Format("Str_ErrTranslateFail", ex.Message));
        }
    }

    private async Task<(bool Ok, string Message)> EnsureEngineAsync(CancellationToken ct)
    {
        if (_engine == null) return (false, I18n.T("Str_ErrEngineNotInit"));

        var model = _engine.ResolveSelectedModel(_config);
        if (model == null)
            return (false, I18n.T("Str_ErrNoLocalModel"));

        if (_config.IsVisionWorkMode)
        {
            if (!string.Equals(model.DisplayName, _config.SelectedVisionModel, StringComparison.OrdinalIgnoreCase))
            {
                _config.SelectedVisionModel = model.DisplayName;
                AppConfig.Update(c => c.SelectedVisionModel = model.DisplayName);
            }
        }
        else if (!string.Equals(model.DisplayName, _config.SelectedModel, StringComparison.OrdinalIgnoreCase))
        {
            _config.SelectedModel = model.DisplayName;
            // 只回写模型名，避免覆盖设置页刚保存的其它配置
            AppConfig.Update(c => c.SelectedModel = model.DisplayName);
        }

        if (model.HasVision)
            _ = OfflineOcrClient.ShutdownWorkerAsync();

        // 仅当当前已就绪的 llama-server 恰好加载着目标模型和 mmproj 时才直接复用
        if (_engine.IsReady
            && string.Equals(_engine.LoadedModelPath ?? "", model.FilePath, StringComparison.OrdinalIgnoreCase)
            && string.Equals(_engine.LoadedMmprojPath ?? "", model.MmprojPath ?? "", StringComparison.OrdinalIgnoreCase))
        {
            _engine.MarkUsed();
            return (true, "就绪");
        }

        _popup?.SetStatus(I18n.Format("Str_StatusLoadingModel", model.DisplayName));
        var useGpu = _config.UseGpu;
        if (useGpu && !_engine.SupportsGpu)
        {
            // 精简版引擎没有 GPU 后端，或系统未检测到可用 GPU，这里直接说明白并切回 CPU
            Log("配置要求 GPU，但当前引擎未检测到可用 GPU（CUDA/Vulkan），自动改用 CPU");
            useGpu = false;
        }

        var layers = useGpu ? Math.Max(1, _config.GpuLayers) : 0;
        return await _engine.LoadAsync(model.FilePath, layers, _config.ContextSize, ct, mmprojPath: model.MmprojPath);
    }

    private async Task PrewarmAsync()
    {
        try
        {
            var isVision = IsLocalVisionActive(out _);
            if (isVision)
                _ = OfflineOcrClient.ShutdownWorkerAsync();

            if (string.Equals(_config.Engine, "local", StringComparison.OrdinalIgnoreCase))
            {
                var result = await EnsureEngineAsync(CancellationToken.None);
                Log(result.Ok ? "prewarm ok" : "prewarm failed: " + result.Message);
            }

            if (!isVision
                && !string.Equals(_config.OcrEngineMode, "system", StringComparison.OrdinalIgnoreCase)
                && (_config.PrewarmModel || _config.OcrIdleUnloadSeconds != 0)
                && OfflineOcrClient.IsReady(AppContext.BaseDirectory, _config))
            {
                var ocrRes = await OfflineOcrClient.PrewarmWorkerAsync(AppContext.BaseDirectory, _config);
                Log(ocrRes.Ok ? "ocr prewarm ok" : "ocr prewarm failed: " + ocrRes.Message);
            }
        }
        catch (Exception ex)
        {
            Log("prewarm threw: " + ex.Message);
        }
    }

    // ---------- 设置 ----------

    /// <summary>启动后延迟检查新版本，有更新就点亮托盘菜单项。</summary>
    private async Task CheckUpdateAsync()
    {
        try
        {
            await Task.Delay(6000);

            var info = await new UpdateService().CheckAsync();
            if (info == null) return;

            _pendingUpdate = info;
            if (_updateItem != null)
            {
                _updateItem.Text = I18n.Format("Str_UpdateFoundTray", info.Version);
                _updateItem.Tag = new TrayMenuItemTag(TrayIconKind.Update, IsAccent: true);
            }

            try
            {
                _tray?.ShowBalloonTip(6000, I18n.T("Str_UpdateBalloonTitle"),
                    I18n.Format("Str_UpdateBalloonBody", UpdateService.CurrentVersion, info.Version),
                    WinForms.ToolTipIcon.Info);
            }
            catch { /* 气泡提示失败不影响主流程 */ }

            Log($"update available: {UpdateService.CurrentVersion} -> {info.Version}");
        }
        catch
        {
            // 检查失败静默忽略，不能因为更新检查影响正常使用
        }
    }

    /// <summary>托盘右键「检查更新」：已有新版本或待重启更新时打开设置页，否则联网检查并气泡提示。</summary>
    private async Task OnTrayUpdateClickAsync()
    {
        if (UpdateService.HasPendingUpdate() || _pendingUpdate != null)
        {
            OpenSettings();
            return;
        }
        if (_checkingUpdate) return;

        _checkingUpdate = true;
        if (_updateItem != null)
        {
            _updateItem.Text = I18n.T("Str_TrayChecking");
            _updateItem.Enabled = false;
        }

        try
        {
            var info = await new UpdateService().CheckAsync();
            if (info != null)
            {
                _pendingUpdate = info;
                if (_updateItem != null)
                {
                    _updateItem.Text = I18n.Format("Str_UpdateFoundTray", info.Version);
                    _updateItem.Tag = new TrayMenuItemTag(TrayIconKind.Update, IsAccent: true);
                }
                try
                {
                    _tray?.ShowBalloonTip(6000, I18n.T("Str_UpdateBalloonTitle"),
                        I18n.Format("Str_UpdateBalloonBody", UpdateService.CurrentVersion, info.Version),
                        WinForms.ToolTipIcon.Info);
                }
                catch { }
                Log($"manual check update available: {UpdateService.CurrentVersion} -> {info.Version}");
            }
            else
            {
                if (_updateItem != null) _updateItem.Text = I18n.T("Str_TrayCheckUpdate");
                try
                {
                    _tray?.ShowBalloonTip(4000, I18n.T("Str_UpToDateTitle"),
                        I18n.Format("Str_UpToDateBody", UpdateService.CurrentVersion),
                        WinForms.ToolTipIcon.Info);
                }
                catch { }
            }
        }
        catch (Exception ex)
        {
            if (_updateItem != null) _updateItem.Text = I18n.T("Str_TrayCheckUpdate");
            try
            {
                _tray?.ShowBalloonTip(4000, I18n.T("Str_UpdateFailTitle"),
                    I18n.T("Str_UpdateFailBody"),
                    WinForms.ToolTipIcon.Warning);
            }
            catch { }
            Log("manual check update failed: " + ex.Message);
        }
        finally
        {
            _checkingUpdate = false;
            if (_updateItem != null) _updateItem.Enabled = true;
        }
    }

    /// <summary>解析安装向导传入的 --install-lang=<lang> 参数。</summary>
    private static string? ParseInstallLangArg()
    {
        const string prefix = "--install-lang=";
        try
        {
            foreach (var arg in Environment.GetCommandLineArgs())
            {
                if (arg.StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
                {
                    var raw = arg[prefix.Length..].Trim();
                    if (!string.IsNullOrEmpty(raw))
                        return I18n.ResolveLanguageCode(raw);
                }
            }
        }
        catch { }
        return null;
    }

    /// <summary>解析安装向导传入的 --install-components=a,b 参数。</summary>
    private static string[] ParseComponentArg()
    {
        const string prefix = "--install-components=";
        try
        {
            foreach (var arg in Environment.GetCommandLineArgs())
            {
                if (arg.StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
                {
                    return arg[prefix.Length..]
                        .Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
                }
            }
        }
        catch { /* 参数异常按没传处理 */ }

        return Array.Empty<string>();
    }

    private static string? ParseCategoryArg()
    {
        const string prefix = "--category=";
        try
        {
            foreach (var arg in Environment.GetCommandLineArgs())
            {
                if (arg.StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
                    return arg[prefix.Length..].Trim();
            }
        }
        catch { }

        return null;
    }

    // ---------- 子进程窗口与跨进程同步 ----------

    private static IntPtr CaptureExternalForegroundWindow()
    {
        try
        {
            var fg = GetForegroundWindow();
            if (fg == IntPtr.Zero) return IntPtr.Zero;
            _ = GetWindowThreadProcessId(fg, out var pid);
            if (pid != 0)
            {
                using var proc = Process.GetProcessById((int)pid);
                if (string.Equals(proc.ProcessName, "QuickTrans", StringComparison.OrdinalIgnoreCase))
                    return IntPtr.Zero;
            }
            return fg;
        }
        catch
        {
            return IntPtr.Zero;
        }
    }

    private const int SW_RESTORE = 9;
    private const uint WM_CLOSE = 0x0010;

    private async void RunSettingsChild()
    {
        try
        {
            var cfg = AppConfig.Load();
            I18n.Apply(cfg.UiLanguage);
            var engine = new EngineManager(AppContext.BaseDirectory, cfg.EngineVariant);

            // 合并一次 IPC 查询已加载模型路径 + 已有窗口矩形，减少冷启动串行握手耗时
            string? loadedPath = null;
            var avoidRects = new List<Int32Rect>();
            var initReply = await AppIpcClient.SendAsync("GET_SETTINGS_INIT", connectTimeoutMs: 700);
            if (initReply != null && initReply.StartsWith("OK\t", StringComparison.Ordinal))
            {
                var parts = initReply.Split('\t');
                if (parts.Length >= 2 && !string.IsNullOrWhiteSpace(parts[1]))
                    loadedPath = parts[1];
                if (parts.Length >= 3)
                    avoidRects = WindowPlacer.ParseRects(parts[2]);
            }

            var win = new SettingsWindow(cfg, engine, childMode: true, loadedModelPath: loadedPath);
            WindowPlacer.PlaceAvoiding(win, avoidRects);
            MainWindow = win;
            win.Closed += (_, _) =>
            {
                engine.Dispose();
                Shutdown();
            };
            WindowPlacer.SurfaceWindow(win);

            // 把精确的设置窗口句柄上报主进程（避免 Process.MainWindowHandle 误拿到输入法隐藏窗）
            var hwnd = new WindowInteropHelper(win).Handle;
            if (hwnd != IntPtr.Zero)
                _ = AppIpcClient.SendAsync($"SETTINGS_HWND\t{hwnd.ToInt64()}");
        }
        catch (Exception ex)
        {
            Log("settings-child failed: " + ex);
            Shutdown();
        }
    }

    private void RunWelcomeChild()
    {
        try
        {
            var cfg = AppConfig.Load();
            I18n.Apply(cfg.UiLanguage);
            var win = new WelcomeWindow(cfg.Theme);
            win.Closed += (_, _) => Shutdown();
            WindowPlacer.SurfaceWindow(win);
        }
        catch
        {
            Shutdown();
        }
    }

    private void RunComponentsChild()
    {
        try
        {
            var cfg = AppConfig.Load();
            I18n.Apply(cfg.UiLanguage);
            var auto = ParseComponentArg();
            var category = ParseCategoryArg();
            var mgr = new ComponentManager(AppContext.BaseDirectory);
            var win = auto.Length > 0
                ? new ComponentWindow(mgr, auto, cfg.CustomModelPaths, cfg.Theme)
                : new ComponentWindow(mgr, cfg.CustomModelPaths, cfg.Theme, cfg.CustomOcrModelDirs, category);
            MainWindow = win;
            win.Closed += (_, _) => Shutdown();
            WindowPlacer.SurfaceWindow(win);

            var hwnd = new WindowInteropHelper(win).Handle;
            if (hwnd != IntPtr.Zero)
                _ = AppIpcClient.SendAsync($"COMPONENTS_HWND\t{hwnd.ToInt64()}");
        }
        catch
        {
            Shutdown();
        }
    }

    private async void RunHistoryChild()
    {
        try
        {
            var cfg = AppConfig.Load();
            I18n.Apply(cfg.UiLanguage);
            var rectsReply = await AppIpcClient.SendAsync("GET_WINDOW_RECTS\thistory", connectTimeoutMs: 600);
            var avoidRects = rectsReply != null && rectsReply.StartsWith("OK\t", StringComparison.Ordinal)
                ? WindowPlacer.ParseRects(rectsReply[3..])
                : new List<Int32Rect>();

            var win = new HistoryWindow(cfg.Theme);
            WindowPlacer.PlaceAvoiding(win, avoidRects);
            MainWindow = win;
            win.Closed += (_, _) => Shutdown();
            WindowPlacer.SurfaceWindow(win);

            var hwnd = new WindowInteropHelper(win).Handle;
            if (hwnd != IntPtr.Zero)
                _ = AppIpcClient.SendAsync($"HISTORY_HWND\t{hwnd.ToInt64()}");
        }
        catch (Exception ex)
        {
            Log("history-child failed: " + ex);
            Shutdown();
        }
    }

    /// <summary>
    /// 手动输入模式子进程：承载带键盘焦点的输入浮窗，输入法与朗读语音库只加载在本进程内；
    /// 关闭浮窗即退出进程，100% 释放输入法与显卡驱动内存，同时复用主进程持有的本地模型。
    /// </summary>
    private void RunInputChild()
    {
        try
        {
            _config = AppConfig.Load();
            I18n.Apply(_config.UiLanguage);
            _currentSource = "";
            _currentTarget = _config.TargetLanguage;
            _currentMode = "translate";

            var hint = I18n.T("Str_InputPromptDefault");
            const string prefix = "--input-hint=";
            foreach (var arg in Environment.GetCommandLineArgs())
            {
                if (arg.StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
                {
                    try
                    {
                        hint = System.Text.Encoding.UTF8.GetString(Convert.FromBase64String(arg[prefix.Length..]));
                    }
                    catch { }
                    break;
                }
            }

            PopupWindow.AutoCloseEnabled = false;
            PopupWindow.TimedCloseEnabled = false;

            var popup = new PopupWindow();
            MainWindow = popup;
            popup.ApplyTheme(_config.Theme, _config.PopupOpacity);
            popup.ApplyLayoutAndFont(_config);
            popup.ApplyTtsVisibility(_config.TtsEnabled);
            popup.ApplyHotkeyHints(_config.OcrHotkey, _config.ReplaceHotkey);
            popup.ConfigureLanguages(_config.QuickLanguages, _currentTarget);
            popup.ConfigureMode(_currentMode, TranslationService.SupportsPromptModes(_config));

            async Task RunTranslateAsync(string source, string? forcedTarget)
            {
                // 每次翻译前重读一次配置，保证在设置页刚改完的接口/模型立即生效
                _config = AppConfig.Load();
                I18n.Apply(_config.UiLanguage, popup.Resources);
                popup.ApplyTheme(_config.Theme, _config.PopupOpacity);
                popup.ApplyLayoutAndFont(_config);
                popup.ApplyTtsVisibility(_config.TtsEnabled);

                _currentSource = source;
                var ct = ResetCts();

                var target = TranslationService.ResolveTarget(source, _config, forcedTarget);
                _currentTarget = target;

                var supportsModes = TranslationService.SupportsPromptModes(_config);
                var effectiveMode = supportsModes ? _currentMode : "translate";
                var isDict = _config.WordDictEnabled
                             && supportsModes
                             && string.Equals(effectiveMode, "translate", StringComparison.OrdinalIgnoreCase)
                             && TranslationService.IsSingleEnglishWord(source);

                popup.ConfigureLanguages(_config.QuickLanguages, target);
                popup.ConfigureMode(effectiveMode, supportsModes);
                popup.StartManualTranslate(EngineLabel(), I18n.LangDisplayName(target));

                try
                {
                    var baseUrl = "";
                    if (!string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase))
                    {
                        popup.SetStatus(I18n.T("Str_StatusPreparingLocal"));
                        var reply = await AppIpcClient.SendAsync("ENSURE_ENGINE", connectTimeoutMs: 2000, ct);
                        if (reply != null && reply.StartsWith("OK\t", StringComparison.Ordinal))
                        {
                            baseUrl = reply[3..];
                        }
                        else
                        {
                            var msg = reply != null && reply.StartsWith("ERR\t", StringComparison.Ordinal)
                                ? reply[4..]
                                : I18n.T("Str_ErrMainIpc");
                            if (!ct.IsCancellationRequested) popup.ShowError(msg);
                            return;
                        }
                    }

                    popup.SetStatus(FormatModeStatus(effectiveMode, target, isDict));
                    popup.StartStreaming();

                    // 告诉主进程“正在翻译”，避免长文本翻到一半被闲置卸载杀掉引擎。
                    // 结束/异常都会解除；子进程被强杀时租约也会自动过期。
                    var localEngine = !string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase);
                    if (localEngine) _ = AppIpcClient.SendAsync("TRANSLATE_ACTIVE");
                    try
                    {
                        await Task.Run(async () =>
                        {
                            await foreach (var piece in TranslationService.TranslateAsync(
                                source, _config, baseUrl, target, ct, effectiveMode, isDict))
                            {
                                popup.AppendChunk(piece);
                            }
                        }, ct);
                    }
                    finally
                    {
                        if (localEngine) _ = AppIpcClient.SendAsync("TRANSLATE_IDLE");
                    }

                    if (!string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase))
                        _ = AppIpcClient.SendAsync("MARK_USED");

                    if (!ct.IsCancellationRequested)
                    {
                        popup.Finish(isDict);
                        if (_config.HistoryEnabled && !string.IsNullOrWhiteSpace(popup.CurrentResult))
                            HistoryService.Add(source, popup.CurrentResult, target, isDict ? "dict" : effectiveMode, EngineLabel());
                    }
                }
                catch (OperationCanceledException)
                {
                    if (!ct.IsCancellationRequested) popup.ShowError(I18n.T("Str_ErrTranslateTimeout"));
                }
                catch (Exception ex)
                {
                    if (!ct.IsCancellationRequested) popup.ShowError(I18n.Format("Str_ErrTranslateFail", ex.Message));
                }
            }

            popup.ManualTextSubmitted += async text =>
            {
                var target = string.IsNullOrWhiteSpace(_currentTarget) ? null : _currentTarget;
                await RunTranslateAsync(text, target);
            };

            popup.SourceEditSubmitted += async text =>
            {
                var target = string.IsNullOrWhiteSpace(_currentTarget)
                    ? null
                    : TranslationService.ResolveTarget(text, _config, _currentTarget);
                await RunTranslateAsync(text, target);
            };

            popup.LanguageRequested += async lang =>
            {
                if (string.IsNullOrWhiteSpace(_currentSource))
                {
                    _currentTarget = lang;
                    popup.ConfigureLanguages(_config.QuickLanguages, lang);
                    popup.SetStatus(I18n.Format("Str_StatusModeTransWait", I18n.LangDisplayName(lang)));
                    return;
                }
                await RunTranslateAsync(_currentSource, lang);
            };

            popup.ModeRequested += async mode =>
            {
                _currentMode = mode;
                if (string.IsNullOrWhiteSpace(_currentSource))
                {
                    popup.SetStatus(mode switch
                    {
                        "polish" => I18n.T("Str_StatusModePolishWait"),
                        "explain" => I18n.T("Str_StatusModeExplainWait"),
                        _ => I18n.Format("Str_StatusModeTransWait", I18n.LangDisplayName(_currentTarget)),
                    });
                    return;
                }
                await RunTranslateAsync(_currentSource, _currentTarget);
            };

            popup.HistoryRequested += () =>
            {
                popup.BeginOpeningAuxWindow();
                _ = AppIpcClient.SendAsync("OPEN_HISTORY");
            };

            AttachPopupSpeechHandler(popup, "input-child speak");

            popup.QuickLanguagesChanged += langs =>
            {
                _config.QuickLanguages = langs;
                // 子进程内存里的配置可能已过期，只回写快捷语言，别整份覆盖
                AppConfig.Update(c => c.QuickLanguages = new List<string>(langs));
                _ = AppIpcClient.SendAsync("RELOAD_CONFIG");
            };

            popup.SettingsRequested += () =>
            {
                popup.BeginOpeningAuxWindow();
                _ = AppIpcClient.SendAsync("OPEN_SETTINGS");
            };

            popup.OcrRequested += () =>
            {
                _ = AppIpcClient.SendAsync("START_OCR");
                popup.Close();
            };

            popup.Closed += async (_, _) =>
            {
                CancelCts();
                try { _speech?.Stop(); } catch { }
                try { _speech?.Dispose(); } catch { }
                try { await AppIpcClient.SendAsync("INPUT_CLOSED", connectTimeoutMs: 400); } catch { }
                Shutdown();
            };

            popup.Show();
            popup.EnterInputMode(hint);

            var hwnd = new WindowInteropHelper(popup).Handle;
            if (hwnd != IntPtr.Zero)
                _ = AppIpcClient.SendAsync($"INPUT_HWND\t{hwnd.ToInt64()}");
        }
        catch (Exception ex)
        {
            Log("input-child failed: " + ex);
            Shutdown();
        }
    }

    private sealed record TranslateJobPayload(
        string Text, long SourceHwnd, bool HasAnchor, int AnchorX, int AnchorY, int AnchorW, int AnchorH);

    private void LaunchTranslateChild(string text, IntPtr sourceHwnd, Int32Rect? anchor)
    {
        var hasAnchor = anchor.HasValue && anchor.Value.Width > 4 && anchor.Value.Height > 4;
        var payload = new TranslateJobPayload(
            text,
            sourceHwnd.ToInt64(),
            hasAnchor,
            hasAnchor ? anchor!.Value.X : 0,
            hasAnchor ? anchor!.Value.Y : 0,
            hasAnchor ? anchor!.Value.Width : 0,
            hasAnchor ? anchor!.Value.Height : 0);

        _pendingTranslateJobJson = System.Text.Json.JsonSerializer.Serialize(payload);
        LaunchPopupChildProcess("--translate-child");
    }

    private void LaunchPopupChildProcess(string args)
    {
        var exe = Environment.ProcessPath;
        if (string.IsNullOrWhiteSpace(exe)) return;

        try
        {
            var proc = Process.Start(new ProcessStartInfo(exe, args)
            {
                UseShellExecute = false,
                WorkingDirectory = AppContext.BaseDirectory,
            });
            if (proc == null) return;

            _popupProc = proc;
            _popupChildHwnd = IntPtr.Zero;
            Log($"LaunchPopupChild({args}): pid={proc.Id}");

            _ = proc.WaitForExitAsync().ContinueWith(_ =>
            {
                Dispatcher.BeginInvoke(new Action(() =>
                {
                    if (ReferenceEquals(_popupProc, proc))
                    {
                        _popupProc = null;
                        _popupChildHwnd = IntPtr.Zero;
                        _pendingTranslateJobJson = null;
                    }
                    try { proc.Dispose(); } catch { }
                    OnPopupClosed();
                    ScheduleIdleMemoryTrim();
                }));
            });
        }
        catch (Exception ex)
        {
            _pendingTranslateJobJson = null;
            Log($"launch popup child ({args}) failed: " + ex.Message);
        }
    }

    private void ClosePopupChild()
    {
        if (_popupChildHwnd != IntPtr.Zero)
        {
            PostMessage(_popupChildHwnd, WM_CLOSE, IntPtr.Zero, IntPtr.Zero);
            return;
        }
        try { if (_popupProc is { HasExited: false }) _popupProc.Kill(); } catch { }
    }

    /// <summary>
    /// 独立子进程模式下的划词翻译 / 截图 OCR 浮窗：
    /// 完整复刻主进程的浮窗体验，关窗即退出进程释放全部 WPF/OCR/朗读内存，
    /// 并通过本地 IPC 复用主进程持有的本地模型。
    /// </summary>
    private async void RunPopupChild(bool ocrMode)
    {
        try
        {
            _config = AppConfig.Load();
            I18n.Apply(_config.UiLanguage);
            _currentSource = "";
            _currentTarget = _config.TargetLanguage;

            Int32Rect? ocrRegion = null;
            System.Drawing.Bitmap? ocrCaptured = null;
            string? ocrCaptureErr = null;
            var ocrSourceHwnd = IntPtr.Zero;
            TranslateJobPayload? job = null;

            if (ocrMode)
            {
                foreach (var a in Environment.GetCommandLineArgs())
                {
                    if (a.StartsWith("--ocr-source=", StringComparison.OrdinalIgnoreCase)
                        && long.TryParse(a["--ocr-source=".Length..], out var rawHwnd)
                        && rawHwnd != 0)
                    {
                        ocrSourceHwnd = new IntPtr(rawHwnd);
                        break;
                    }
                }
                if (ocrSourceHwnd == IntPtr.Zero)
                    ocrSourceHwnd = CaptureExternalForegroundWindow();

                var selector = new ScreenSelector();
                selector.ShowDialog();
                ocrRegion = selector.SelectedRegion;
                if (ocrRegion == null)
                {
                    Shutdown();
                    return;
                }
                (ocrCaptured, ocrCaptureErr) = await CaptureRegionAfterSelectorAsync(ocrRegion.Value);
            }
            else
            {
                var raw = await AppIpcClient.SendAsync("FETCH_TRANSLATE_JOB", connectTimeoutMs: 2000);
                if (string.IsNullOrWhiteSpace(raw) || !raw.StartsWith("OK\t", StringComparison.Ordinal))
                {
                    Shutdown();
                    return;
                }
                job = System.Text.Json.JsonSerializer.Deserialize<TranslateJobPayload>(raw[3..]);
                if (job == null || string.IsNullOrWhiteSpace(job.Text))
                {
                    Shutdown();
                    return;
                }
            }

            PopupWindow.AutoCloseEnabled = _config.PopupAutoClose;
            PopupWindow.AutoCloseSeconds = _config.PopupAutoCloseSeconds;
            PopupWindow.AutoClosePauseOnHover = _config.PopupAutoClosePauseOnHover;
            PopupWindow.TimedCloseEnabled = _config.PopupTimedCloseEnabled;
            PopupWindow.TimedCloseSeconds = _config.PopupTimedCloseSeconds;

            var popup = new PopupWindow();
            MainWindow = popup;
            _currentMode = "translate";
            popup.ApplyTheme(_config.Theme, _config.PopupOpacity);
            popup.ApplyLayoutAndFont(_config);
            popup.ApplyTtsVisibility(_config.TtsEnabled);
            popup.ApplyHotkeyHints(_config.OcrHotkey, _config.ReplaceHotkey);
            popup.ConfigureMode(_currentMode, TranslationService.SupportsPromptModes(_config));
            popup.ReplaceRequested += (translated, sourceHwnd) =>
            {
                // 子进程关窗后再同步粘贴，确保原窗口重新接管粘贴事件后进程才退出
                popup.Hide();
                _ = Task.Run(() =>
                {
                    TextGrabber.PasteToWindow(sourceHwnd, translated);
                    Dispatcher.BeginInvoke(new Action(() => popup.Close()));
                });
            };

            async Task RunTranslateAsync(string source, string? forcedTarget, bool isRetranslate)
            {
                _config = AppConfig.Load();
                I18n.Apply(_config.UiLanguage, popup.Resources);
                popup.ApplyTheme(_config.Theme, _config.PopupOpacity);
                popup.ApplyLayoutAndFont(_config);
                popup.ApplyTtsVisibility(_config.TtsEnabled);

                _currentSource = source;
                if (!isRetranslate) _currentMode = "translate";
                var ct = ResetCts();

                var target = TranslationService.ResolveTarget(source, _config, forcedTarget);
                _currentTarget = target;

                var supportsModes = TranslationService.SupportsPromptModes(_config);
                var effectiveMode = supportsModes ? _currentMode : "translate";
                var isDict = _config.WordDictEnabled
                             && supportsModes
                             && string.Equals(effectiveMode, "translate", StringComparison.OrdinalIgnoreCase)
                             && TranslationService.IsSingleEnglishWord(source);

                popup.ConfigureLanguages(_config.QuickLanguages, target);
                popup.ConfigureMode(effectiveMode, supportsModes);
                if (isRetranslate) popup.StartTranslate(I18n.LangDisplayName(target));
                else popup.ShowSource(source, EngineLabel());

                try
                {
                    var baseUrl = "";
                    if (!string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase))
                    {
                        popup.SetStatus(I18n.T("Str_StatusPreparingLocal"));
                        var reply = await AppIpcClient.SendAsync("ENSURE_ENGINE", connectTimeoutMs: 2000, ct);
                        if (reply != null && reply.StartsWith("OK\t", StringComparison.Ordinal))
                        {
                            baseUrl = reply[3..];
                        }
                        else
                        {
                            var msg = reply != null && reply.StartsWith("ERR\t", StringComparison.Ordinal)
                                ? reply[4..]
                                : I18n.T("Str_ErrMainIpc");
                            if (!ct.IsCancellationRequested) popup.ShowError(msg);
                            return;
                        }
                    }

                    popup.SetStatus(FormatModeStatus(effectiveMode, target, isDict));
                    popup.StartStreaming();

                    // 告诉主进程“正在翻译”，避免长文本翻到一半被闲置卸载杀掉引擎。
                    // 结束/异常都会解除；子进程被强杀时租约也会自动过期。
                    var localEngine = !string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase);
                    if (localEngine) _ = AppIpcClient.SendAsync("TRANSLATE_ACTIVE");
                    try
                    {
                        await Task.Run(async () =>
                        {
                            await foreach (var piece in TranslationService.TranslateAsync(
                                source, _config, baseUrl, target, ct, effectiveMode, isDict))
                            {
                                popup.AppendChunk(piece);
                            }
                        }, ct);
                    }
                    finally
                    {
                        if (localEngine) _ = AppIpcClient.SendAsync("TRANSLATE_IDLE");
                    }

                    if (!string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase))
                        _ = AppIpcClient.SendAsync("MARK_USED");

                    if (!ct.IsCancellationRequested)
                    {
                        popup.Finish(isDict);
                        if (_config.HistoryEnabled && !string.IsNullOrWhiteSpace(popup.CurrentResult))
                            HistoryService.Add(source, popup.CurrentResult, target, isDict ? "dict" : effectiveMode, EngineLabel());
                    }
                }
                catch (OperationCanceledException)
                {
                    if (!ct.IsCancellationRequested) popup.ShowError(I18n.T("Str_ErrTranslateTimeout"));
                }
                catch (Exception ex)
                {
                    if (!ct.IsCancellationRequested) popup.ShowError(I18n.Format("Str_ErrTranslateFail", ex.Message));
                }
            }

            popup.LanguageRequested += async lang =>
            {
                if (string.IsNullOrWhiteSpace(_currentSource)) return;
                await RunTranslateAsync(_currentSource, lang, isRetranslate: true);
            };

            popup.ModeRequested += async mode =>
            {
                _currentMode = mode;
                if (string.IsNullOrWhiteSpace(_currentSource)) return;
                await RunTranslateAsync(_currentSource, _currentTarget, isRetranslate: true);
            };

            popup.SourceEditSubmitted += async text =>
            {
                _currentSource = text;
                var target = string.IsNullOrWhiteSpace(_currentTarget)
                    ? null
                    : TranslationService.ResolveTarget(text, _config, _currentTarget);
                await RunTranslateAsync(text, target, isRetranslate: true);
            };

            popup.HistoryRequested += () =>
            {
                popup.BeginOpeningAuxWindow();
                _ = AppIpcClient.SendAsync("OPEN_HISTORY");
            };

            AttachPopupSpeechHandler(popup, "popup-child speak");

            popup.QuickLanguagesChanged += langs =>
            {
                _config.QuickLanguages = langs;
                // 子进程内存里的配置可能已过期，只回写快捷语言，别整份覆盖
                AppConfig.Update(c => c.QuickLanguages = new List<string>(langs));
                _ = AppIpcClient.SendAsync("RELOAD_CONFIG");
            };

            popup.SettingsRequested += () =>
            {
                popup.BeginOpeningAuxWindow();
                _ = AppIpcClient.SendAsync("OPEN_SETTINGS");
            };

            popup.OcrRequested += () =>
            {
                _ = AppIpcClient.SendAsync("START_OCR");
                popup.Close();
            };

            popup.Closed += async (_, _) =>
            {
                CancelCts();
                try { _speech?.Stop(); } catch { }
                try { _speech?.Dispose(); } catch { }
                try { await AppIpcClient.SendAsync("POPUP_CLOSED", connectTimeoutMs: 400); } catch { }
                Shutdown();
            };

            if (ocrMode && ocrRegion.HasValue)
            {
                if (ocrSourceHwnd != IntPtr.Zero) popup.SetSourceWindow(ocrSourceHwnd);
                popup.SetAnchor(ocrRegion.Value);
                popup.ShowSource(I18n.T("Str_OcrRecognizing"), "OCR");
            }

            popup.Show();
            var hwnd = new WindowInteropHelper(popup).Handle;
            if (hwnd != IntPtr.Zero)
                // 带上自己的 pid：主进程据此丢弃上一个正在退出的子进程晚到的句柄
                _ = AppIpcClient.SendAsync($"POPUP_HWND\t{hwnd.ToInt64()}\t{Environment.ProcessId}");

            if (ocrMode && ocrRegion.HasValue)
            {
                if (ocrCaptured == null)
                {
                    popup.ShowError(ocrCaptureErr ?? I18n.T("Str_OcrRegionTooSmall"));
                    return;
                }
                await ExecuteOcrCaptureAsync(popup, ocrCaptured, async recognized =>
                {
                    if (_config.SmartJoinLines) recognized = TextGrabber.CleanLineBreaks(recognized);
                    await RunTranslateAsync(recognized, null, isRetranslate: false);
                }, childMode: true);
            }
            else if (job != null)
            {
                if (job.SourceHwnd != 0) popup.SetSourceWindow(new IntPtr(job.SourceHwnd));
                if (job.HasAnchor) popup.SetAnchor(new Int32Rect(job.AnchorX, job.AnchorY, job.AnchorW, job.AnchorH));
                else popup.SetAnchor(null);
                await RunTranslateAsync(job.Text, null, isRetranslate: false);
            }
        }
        catch (Exception ex)
        {
            Log("popup-child failed: " + ex);
            Shutdown();
        }
    }

    private static async Task RunChildWindowAndWaitAsync(string args)
    {
        var exe = Environment.ProcessPath;
        if (string.IsNullOrWhiteSpace(exe)) return;
        try
        {
            using var proc = Process.Start(new ProcessStartInfo(exe, args)
            {
                UseShellExecute = false,
                WorkingDirectory = AppContext.BaseDirectory,
            });
            if (proc != null) await proc.WaitForExitAsync();
        }
        catch { }
    }

    private async Task<string> HandleIpcAsync(string command)
    {
        if (command == "GET_STATUS")
            return "OK\t" + (_engine?.LoadedModelPath ?? "");

        if (command == "GET_SETTINGS_INIT")
        {
            var loaded = _engine?.LoadedModelPath ?? "";
            return await Dispatcher.InvokeAsync(() =>
            {
                var rects = CollectOpenWindowRects("settings");
                return "OK\t" + loaded + "\t" + WindowPlacer.SerializeRects(rects);
            });
        }

        if (command.StartsWith("SETTINGS_HWND\t", StringComparison.Ordinal))
        {
            if (long.TryParse(command["SETTINGS_HWND\t".Length..], out var raw))
            {
                var hwnd = new IntPtr(raw);
                await Dispatcher.InvokeAsync(() =>
                {
                    _settingsChildHwnd = hwnd;
                    NotifyPopupAuxHwnd(1, hwnd);
                });
            }
            return "OK";
        }

        if (command.StartsWith("INPUT_HWND\t", StringComparison.Ordinal))
        {
            if (long.TryParse(command["INPUT_HWND\t".Length..], out var raw))
            {
                var hwnd = new IntPtr(raw);
                await Dispatcher.InvokeAsync(() =>
                {
                    _inputChildHwnd = hwnd;
                    if (_settingsChildHwnd != IntPtr.Zero)
                        PostMessage(hwnd, ThemeManager.WM_QT_SET_AUX_HWND, new IntPtr(1), _settingsChildHwnd);
                    if (_historyChildHwnd != IntPtr.Zero)
                        PostMessage(hwnd, ThemeManager.WM_QT_SET_AUX_HWND, new IntPtr(2), _historyChildHwnd);
                });
            }
            return "OK";
        }

        if (command.StartsWith("POPUP_HWND\t", StringComparison.Ordinal))
        {
            var parts = command.Split('\t');
            if (parts.Length >= 2 && long.TryParse(parts[1], out var raw))
            {
                var hwnd = new IntPtr(raw);
                var senderPid = parts.Length >= 3 && int.TryParse(parts[2], out var sp) ? sp : 0;
                await Dispatcher.InvokeAsync(() =>
                {
                    // 只接受“当前浮窗子进程”报上来的句柄。连续快速触发时，
                    // 上一个正在退出的子进程可能晚到，把新浮窗的句柄覆盖掉，
                    // 导致之后按 Ctrl+Q 关不掉浮窗。
                    if (senderPid != 0 && _popupProc is { HasExited: false } && _popupProc.Id != senderPid)
                    {
                        Log($"ignore stale POPUP_HWND from pid={senderPid}");
                        return;
                    }

                    _popupChildHwnd = hwnd;
                    if (_settingsChildHwnd != IntPtr.Zero)
                        PostMessage(hwnd, ThemeManager.WM_QT_SET_AUX_HWND, new IntPtr(1), _settingsChildHwnd);
                    if (_historyChildHwnd != IntPtr.Zero)
                        PostMessage(hwnd, ThemeManager.WM_QT_SET_AUX_HWND, new IntPtr(2), _historyChildHwnd);
                });
            }
            return "OK";
        }

        if (command.StartsWith("HISTORY_HWND\t", StringComparison.Ordinal))
        {
            if (long.TryParse(command["HISTORY_HWND\t".Length..], out var raw))
            {
                var hwnd = new IntPtr(raw);
                await Dispatcher.InvokeAsync(() =>
                {
                    _historyChildHwnd = hwnd;
                    NotifyPopupAuxHwnd(2, hwnd);
                });
            }
            return "OK";
        }

        if (command.StartsWith("COMPONENTS_HWND\t", StringComparison.Ordinal))
        {
            if (long.TryParse(command["COMPONENTS_HWND\t".Length..], out var raw))
            {
                var hwnd = new IntPtr(raw);
                await Dispatcher.InvokeAsync(() => _componentChildHwnd = hwnd);
            }
            return "OK";
        }

        if (command.StartsWith("PREVIEW_THEME\t", StringComparison.Ordinal))
        {
            var parts = command.Split('\t');
            if (parts.Length >= 3
                && double.TryParse(parts[2], System.Globalization.NumberStyles.Float,
                    System.Globalization.CultureInfo.InvariantCulture, out var op))
            {
                var theme = parts[1];
                await Dispatcher.InvokeAsync(() => BroadcastThemePreviewToWindows(theme, op));
            }
            return "OK";
        }

        if (command == "FETCH_TRANSLATE_JOB")
        {
            var json = Interlocked.Exchange(ref _pendingTranslateJobJson, null);
            return string.IsNullOrEmpty(json) ? "ERR" : "OK\t" + json;
        }

        if (command == "GET_SETTINGS_HWND")
            return "OK\t" + _settingsChildHwnd.ToInt64();

        if (command.StartsWith("GET_WINDOW_RECTS\t", StringComparison.Ordinal))
        {
            var caller = command["GET_WINDOW_RECTS\t".Length..].Trim().ToLowerInvariant();
            return await Dispatcher.InvokeAsync(() =>
            {
                var rects = CollectOpenWindowRects(caller);
                return "OK\t" + WindowPlacer.SerializeRects(rects);
            });
        }

        if (command == "POPUP_CLOSED")
        {
            await Dispatcher.InvokeAsync(OnPopupClosed);
            return "OK";
        }

        if (command == "ENSURE_ENGINE")
        {
            return await Dispatcher.InvokeAsync(async () =>
            {
                var ready = await EnsureEngineAsync(CancellationToken.None);
                return ready.Ok ? "OK\t" + _engine!.BaseUrl : "ERR\t" + ready.Message;
            }).Task.Unwrap();
        }

        if (command == "MARK_USED")
        {
            _engine?.MarkUsed();
            return "OK";
        }

        // 子进程开始/结束一次翻译：期间禁止闲置卸载，但不影响翻译结束后正常卸载
        if (command == "TRANSLATE_ACTIVE")
        {
            _engine?.BeginTranslateLease();
            return "OK";
        }

        if (command == "TRANSLATE_IDLE")
        {
            _engine?.EndTranslateLease();
            return "OK";
        }

        // 子进程写剪贴板（复制译文/替换粘贴）时让主进程跳过连按两次 Ctrl+C 的判定
        if (command.StartsWith("SUPPRESS_CLIPBOARD\t", StringComparison.Ordinal))
        {
            if (int.TryParse(command["SUPPRESS_CLIPBOARD\t".Length..], out var ms))
                ClipboardWatcher.SuppressFor(Math.Clamp(ms, 100, 15000));
            return "OK";
        }

        if (command == "INPUT_CLOSED")
        {
            await Dispatcher.InvokeAsync(OnPopupClosed);
            return "OK";
        }

        if (command == "OPEN_SETTINGS")
        {
            await Dispatcher.InvokeAsync(OpenSettings);
            return "OK";
        }

        if (command == "OPEN_HISTORY")
        {
            await Dispatcher.InvokeAsync(OpenHistory);
            return "OK";
        }

        if (command == "START_OCR")
        {
            await Dispatcher.InvokeAsync(() => _ = StartOcrAsync());
            return "OK";
        }

        if (command == "RELOAD_CONFIG")
        {
            await Dispatcher.InvokeAsync(ApplyReloadedConfig);
            return "OK";
        }

        if (command.StartsWith("LOAD_MODEL\t", StringComparison.Ordinal))
        {
            var rest = command["LOAD_MODEL\t".Length..];
            var tab = rest.IndexOf('\t');
            var filePath = tab >= 0 ? rest[..tab] : rest;
            var mmprojPath = tab >= 0 ? rest[(tab + 1)..] : null;
            return await Dispatcher.InvokeAsync(async () =>
            {
                ApplyReloadedConfig();
                if (_engine == null) return "ERR\t引擎未初始化";

                if (!string.IsNullOrWhiteSpace(mmprojPath))
                    _ = OfflineOcrClient.ShutdownWorkerAsync();

                var useGpu = _config.UseGpu && _engine.SupportsGpu;
                var layers = useGpu ? Math.Max(1, _config.GpuLayers) : 0;
                var (ok, msg) = await _engine.LoadAsync(filePath, layers, _config.ContextSize, mmprojPath: mmprojPath);
                return ok ? "OK\t" + filePath : "ERR\t" + msg;
            }).Task.Unwrap();
        }

        if (command == "OPEN_COMPONENTS" || command.StartsWith("OPEN_COMPONENTS\t", StringComparison.Ordinal))
        {
            var cat = command.Contains('\t') ? command[(command.IndexOf('\t') + 1)..].Trim() : null;
            await Dispatcher.InvokeAsync(() => OpenComponentManager(category: cat));
            return "OK";
        }

        if (command == "NOTIFY_MODELS_CHANGED")
        {
            await Dispatcher.InvokeAsync(() =>
            {
                ApplyReloadedConfig();
                NotifySettingsModelsRefresh();
            });
            return "OK";
        }

        if (command == "DL_LIST")
            return "OK\t" + (_downloads?.GetSnapshotsJson() ?? "[]");

        if (command.StartsWith("DL_START\t", StringComparison.Ordinal))
        {
            var rest = command["DL_START\t".Length..];
            var tab = rest.IndexOf('\t');
            var id = tab >= 0 ? rest[..tab] : rest;
            var source = tab >= 0 ? rest[(tab + 1)..] : "cn";
            return _downloads != null && _downloads.StartOrResume(id, source) ? "OK" : "ERR";
        }

        if (command.StartsWith("DL_PAUSE\t", StringComparison.Ordinal))
        {
            var id = command["DL_PAUSE\t".Length..].Trim();
            _downloads?.Pause(id);
            return "OK";
        }

        if (command.StartsWith("DL_CANCEL\t", StringComparison.Ordinal))
        {
            var id = command["DL_CANCEL\t".Length..].Trim();
            if (_downloads != null) await _downloads.CancelAsync(id);
            return "OK";
        }

        if (command.StartsWith("DL_DISMISS\t", StringComparison.Ordinal))
        {
            var id = command["DL_DISMISS\t".Length..].Trim();
            _downloads?.Dismiss(id);
            return "OK";
        }

        if (command == "APPLY_UPDATE")
        {
            return await Dispatcher.InvokeAsync(() =>
            {
                if (!UpdateService.ApplyAndRestart()) return "ERR";
                Dispatcher.BeginInvoke(new Action(ExitApp),
                    System.Windows.Threading.DispatcherPriority.Background);
                return "OK";
            });
        }

        return "ERR\tunknown";
    }

    /// <summary>设置子进程写盘后，由主进程重载 config.json 并让所有改动立即生效。</summary>
    private void ApplyReloadedConfig()
    {
        var oldStyle = _config.TrayIconStyle;
        var oldVariant = _config.EngineVariant;
        var oldUseGpu = _config.UseGpu;
        var oldHotkey = _config.Hotkey;
        var oldOcrHotkey = _config.OcrHotkey;
        var oldReplaceHotkey = _config.ReplaceHotkey;
        var oldDoubleCtrlC = _config.DoubleCtrlCEnabled;
        var oldOcrMode = _config.OcrEngineMode;
        var oldOcrIdle = _config.OcrIdleUnloadSeconds;
        var oldOcrCls = _config.OcrUseCls;
        var oldOcrModel = _config.SelectedOcrModel;
        var oldPrewarm = _config.PrewarmModel;

        _config.CopyFrom(AppConfig.Load());
        I18n.Apply(_config.UiLanguage);

        // 同步浮窗静态与实例参数
        var visionActive = IsLocalVisionActive(out _);
        if (visionActive
            || string.Equals(_config.OcrEngineMode, "system", StringComparison.OrdinalIgnoreCase)
            || OfflineOcrClient.EffectiveIdleSeconds(_config) == 0
            || !string.Equals(_config.OcrEngineMode, oldOcrMode, StringComparison.OrdinalIgnoreCase)
            || _config.OcrIdleUnloadSeconds != oldOcrIdle
            || _config.PrewarmModel != oldPrewarm
            || _config.OcrUseCls != oldOcrCls
            || !string.Equals(_config.SelectedOcrModel, oldOcrModel, StringComparison.OrdinalIgnoreCase))
        {
            _ = OfflineOcrClient.ShutdownWorkerAsync();
        }
        if (_config.PrewarmModel && !oldPrewarm)
            _ = PrewarmAsync();
        PopupWindow.AutoCloseEnabled = _config.PopupAutoClose;
        PopupWindow.AutoCloseSeconds = _config.PopupAutoCloseSeconds;
        PopupWindow.AutoClosePauseOnHover = _config.PopupAutoClosePauseOnHover;
        PopupWindow.TimedCloseEnabled = _config.PopupTimedCloseEnabled;
        PopupWindow.TimedCloseSeconds = _config.PopupTimedCloseSeconds;
        if (_popup != null)
        {
            I18n.Apply(_config.UiLanguage, _popup.Resources);
            UiQualityHelper.ApplyWindowIcon(_popup, _config.TrayIconStyle);
            _popup.ConfigureLanguages(_config.QuickLanguages, _currentTarget);
            _popup.ApplyTheme(_config.Theme, _config.PopupOpacity);
            _popup.ApplyLayoutAndFont(_config);
            _popup.ApplyTtsVisibility(_config.TtsEnabled);
            _popup.ApplyHotkeyHints(_config.OcrHotkey, _config.ReplaceHotkey);
            _popup.ConfigureMode(_currentMode, TranslationService.SupportsPromptModes(_config));
        }
        BroadcastConfigReloadToChildren();
        RefreshTrayMenuTheme();

        if (!string.Equals(_config.Hotkey, oldHotkey, StringComparison.OrdinalIgnoreCase)
            || !string.Equals(_config.OcrHotkey, oldOcrHotkey, StringComparison.OrdinalIgnoreCase)
            || !string.Equals(_config.ReplaceHotkey, oldReplaceHotkey, StringComparison.OrdinalIgnoreCase)
            || _config.DoubleCtrlCEnabled != oldDoubleCtrlC)
        {
            RegisterHotkeys();
        }

        if (_config.TrayIconStyle != oldStyle && _tray != null)
        {
            var previous = _tray.Icon;
            _tray.Icon = CreateTrayIcon(_config.TrayIconStyle);
            try { previous?.Dispose(); } catch { }
        }

        if (!string.Equals(_config.EngineVariant, oldVariant, StringComparison.OrdinalIgnoreCase))
        {
            Log($"engine variant -> {_config.EngineVariant}");
            _engine?.Unload();
            _engine?.SwitchEngine(_config.EngineVariant);
            Log($"engine dir now {_engine?.EngineDir}");
        }
        else if (_engine is { IsRunning: true })
        {
            var isApi = string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase);
            var activeModel = isApi ? null : _engine.ResolveSelectedModel(_config);
            if (_config.UseGpu != oldUseGpu
                || isApi
                || activeModel == null
                || !string.Equals(_engine.LoadedModelPath ?? "", activeModel.FilePath, StringComparison.OrdinalIgnoreCase)
                || !string.Equals(_engine.LoadedMmprojPath ?? "", activeModel.MmprojPath ?? "", StringComparison.OrdinalIgnoreCase))
            {
                Log($"config reload: unload running model {_engine.LoadedModelPath ?? "(none)"} (engine={_config.Engine}, workMode={_config.LocalWorkMode}, selected={_config.ActiveLocalModelName})");
                _engine.Unload();
            }
        }

        AutoStartService.Sync(_config.AutoStart);
    }

    private static void BringProcessWindowToFront(Process proc)
    {
        try
        {
            proc.Refresh();
            var hwnd = proc.MainWindowHandle;
            if (hwnd != IntPtr.Zero)
                WindowPlacer.BringHwndToFront(hwnd);
        }
        catch { }
    }

    private List<Int32Rect> CollectOpenWindowRects(string excludeKind)
    {
        var list = new List<Int32Rect>();

        // 优先放浮窗矩形，作为显示器选择与避让的首选锚点
        if (excludeKind != "popup")
        {
            if (_popup is { IsVisible: true })
            {
                var r = WindowPlacer.TryGetRectPx(new WindowInteropHelper(_popup).Handle);
                if (r.HasValue) list.Add(r.Value);
            }
            if (_popupChildHwnd != IntPtr.Zero)
            {
                var r = WindowPlacer.TryGetRectPx(_popupChildHwnd);
                if (r.HasValue) list.Add(r.Value);
            }
            if (_inputChildHwnd != IntPtr.Zero)
            {
                var r = WindowPlacer.TryGetRectPx(_inputChildHwnd);
                if (r.HasValue) list.Add(r.Value);
            }
        }

        if (excludeKind != "settings")
        {
            if (_settingsWin is { IsVisible: true })
            {
                var r = WindowPlacer.TryGetRectPx(new WindowInteropHelper(_settingsWin).Handle);
                if (r.HasValue) list.Add(r.Value);
            }
            if (_settingsChildHwnd != IntPtr.Zero)
            {
                var r = WindowPlacer.TryGetRectPx(_settingsChildHwnd);
                if (r.HasValue) list.Add(r.Value);
            }
        }

        if (excludeKind != "history" && _historyChildHwnd != IntPtr.Zero)
        {
            var r = WindowPlacer.TryGetRectPx(_historyChildHwnd);
            if (r.HasValue) list.Add(r.Value);
        }

        return list;
    }

    /// <summary>向已打开的浮窗和历史窗实时推送主题与透明度预览（无需等下次打开）。</summary>
    private void BroadcastThemePreviewToWindows(string theme, double opacity)
    {
        var op = Math.Clamp(opacity, 0.3, 1.0);
        _popup?.ApplyTheme(theme, op);

        var wParam = new IntPtr(ThemeManager.ToCode(theme));
        var lParam = new IntPtr((int)Math.Round(op * 100));
        if (_popupChildHwnd != IntPtr.Zero) PostMessage(_popupChildHwnd, ThemeManager.WM_QT_REFRESH_THEME, wParam, lParam);
        if (_inputChildHwnd != IntPtr.Zero) PostMessage(_inputChildHwnd, ThemeManager.WM_QT_REFRESH_THEME, wParam, lParam);
        if (_historyChildHwnd != IntPtr.Zero) PostMessage(_historyChildHwnd, ThemeManager.WM_QT_REFRESH_THEME, wParam, lParam);
        if (_componentChildHwnd != IntPtr.Zero) PostMessage(_componentChildHwnd, ThemeManager.WM_QT_REFRESH_THEME, wParam, lParam);
    }

    /// <summary>通知所有已打开的子进程窗口按最新 config.json 重载主题/透明度/热键提示。</summary>
    private void BroadcastConfigReloadToChildren()
    {
        var reloadFlag = new IntPtr(-1);
        if (_popupChildHwnd != IntPtr.Zero) PostMessage(_popupChildHwnd, ThemeManager.WM_QT_REFRESH_THEME, reloadFlag, IntPtr.Zero);
        if (_inputChildHwnd != IntPtr.Zero) PostMessage(_inputChildHwnd, ThemeManager.WM_QT_REFRESH_THEME, reloadFlag, IntPtr.Zero);
        if (_historyChildHwnd != IntPtr.Zero) PostMessage(_historyChildHwnd, ThemeManager.WM_QT_REFRESH_THEME, reloadFlag, IntPtr.Zero);
        if (_componentChildHwnd != IntPtr.Zero) PostMessage(_componentChildHwnd, ThemeManager.WM_QT_REFRESH_THEME, reloadFlag, IntPtr.Zero);
    }

    /// <summary>同步设置页（kind=1）或历史窗（kind=2）句柄到所有已打开的翻译浮窗，统一覆盖与防自动关闭逻辑。</summary>
    private void NotifyPopupAuxHwnd(int kind, IntPtr hwnd)
    {
        if (kind == 1) _popup?.SetSettingsWindow(hwnd);
        else if (kind == 2) _popup?.SetHistoryWindow(hwnd);

        var kindPtr = new IntPtr(kind);
        if (_popupChildHwnd != IntPtr.Zero) PostMessage(_popupChildHwnd, ThemeManager.WM_QT_SET_AUX_HWND, kindPtr, hwnd);
        if (_inputChildHwnd != IntPtr.Zero) PostMessage(_inputChildHwnd, ThemeManager.WM_QT_SET_AUX_HWND, kindPtr, hwnd);
    }

    private bool TryActivateChildWindow(Process? proc, IntPtr hwnd, int? popupAuxSlot = null)
    {
        if (proc is not { HasExited: false }) return false;
        try { AllowSetForegroundWindow(proc.Id); } catch { }
        if (hwnd != IntPtr.Zero)
        {
            if (popupAuxSlot.HasValue) NotifyPopupAuxHwnd(popupAuxSlot.Value, hwnd);
            WindowPlacer.BringHwndToFront(hwnd);
        }
        else
        {
            BringProcessWindowToFront(proc);
        }
        return true;
    }

    /// <summary>打开翻译历史窗口（独立子进程运行，关闭后不留驻内存）。</summary>
    private void OpenHistory()
    {
        if (TryActivateChildWindow(_historyProc, _historyChildHwnd, popupAuxSlot: 2))
            return;

        var exe = Environment.ProcessPath;
        if (string.IsNullOrWhiteSpace(exe))
        {
            _popup?.BeginOpeningAuxWindow();
            var win = new HistoryWindow(_config.Theme);
            WindowPlacer.PlaceAvoiding(win, CollectOpenWindowRects("history"));
            win.Closed += (_, _) => NotifyPopupAuxHwnd(2, IntPtr.Zero);
            WindowPlacer.SurfaceWindow(win);
            var hw = new WindowInteropHelper(win).Handle;
            if (hw != IntPtr.Zero) NotifyPopupAuxHwnd(2, hw);
            return;
        }

        _popup?.BeginOpeningAuxWindow();

        try
        {
            var proc = Process.Start(new ProcessStartInfo(exe, "--history-child")
            {
                UseShellExecute = false,
                WorkingDirectory = AppContext.BaseDirectory,
            });
            if (proc == null)
            {
                NotifyPopupAuxHwnd(2, IntPtr.Zero);
                return;
            }

            try { AllowSetForegroundWindow(proc.Id); } catch { }
            _historyProc = proc;
            _historyChildHwnd = IntPtr.Zero;
            Log($"OpenHistory: child pid={proc.Id}");

            _ = proc.WaitForExitAsync().ContinueWith(_ =>
            {
                Dispatcher.BeginInvoke(new Action(() =>
                {
                    if (ReferenceEquals(_historyProc, proc))
                    {
                        _historyProc = null;
                        _historyChildHwnd = IntPtr.Zero;
                    }
                    try { proc.Dispose(); } catch { }
                    NotifyPopupAuxHwnd(2, IntPtr.Zero);
                    ScheduleIdleMemoryTrim();
                }));
            });
        }
        catch (Exception ex)
        {
            Log("open history child failed: " + ex.Message);
            NotifyPopupAuxHwnd(2, IntPtr.Zero);
        }
    }

    /// <summary>打开组件管理窗口（独立子进程运行，关闭后不留驻内存）。</summary>
    private void OpenComponentManager(string[]? autoIds = null, string? category = null)
    {
        if (TryActivateChildWindow(_componentProc, _componentChildHwnd))
            return;
        _componentChildHwnd = IntPtr.Zero;

        var exe = Environment.ProcessPath;
        if (string.IsNullOrWhiteSpace(exe))
        {
            var win = autoIds is { Length: > 0 }
                ? new ComponentWindow(new ComponentManager(AppContext.BaseDirectory), autoIds, _config.CustomModelPaths, _config.Theme)
                : new ComponentWindow(new ComponentManager(AppContext.BaseDirectory), _config.CustomModelPaths, _config.Theme, _config.CustomOcrModelDirs, category);
            win.Closed += (_, _) => _engine?.MarkUsed();
            win.Show();
            return;
        }

        var args = "--components-child";
        if (autoIds is { Length: > 0 })
            args += " --install-components=" + string.Join(",", autoIds);
        if (!string.IsNullOrWhiteSpace(category))
            args += " --category=" + category;

        try
        {
            var proc = Process.Start(new ProcessStartInfo(exe, args)
            {
                UseShellExecute = false,
                WorkingDirectory = AppContext.BaseDirectory,
            });
            _componentProc = proc;
            if (proc != null)
            {
                try { AllowSetForegroundWindow(proc.Id); } catch { }
                _ = proc.WaitForExitAsync().ContinueWith(_ =>
                {
                    Dispatcher.BeginInvoke(new Action(() =>
                    {
                        if (ReferenceEquals(_componentProc, proc))
                        {
                            _componentProc = null;
                            _componentChildHwnd = IntPtr.Zero;
                        }
                        try { proc.Dispose(); } catch { }
                        _engine?.MarkUsed();
                        NotifySettingsModelsRefresh();
                        ScheduleIdleMemoryTrim();
                    }));
                });
            }
        }
        catch (Exception ex)
        {
            Log("open components child failed: " + ex.Message);
        }
    }

    private void OpenSettings()
    {
        Log("OpenSettings enter");

        // 已经在独立子进程里开着就拉到前面，别开第二个
        if (TryActivateChildWindow(_settingsProc, _settingsChildHwnd, popupAuxSlot: 1))
        {
            Log("OpenSettings: child already open, activate");
            return;
        }

        var exe = Environment.ProcessPath;
        if (string.IsNullOrWhiteSpace(exe))
        {
            OpenSettingsInProcessFallback();
            return;
        }

        _popup?.BeginOpeningAuxWindow();

        try
        {
            var proc = Process.Start(new ProcessStartInfo(exe, "--settings-child")
            {
                UseShellExecute = false,
                WorkingDirectory = AppContext.BaseDirectory,
            });
            if (proc == null)
            {
                NotifyPopupAuxHwnd(1, IntPtr.Zero);
                return;
            }

            try { AllowSetForegroundWindow(proc.Id); } catch { }
            _settingsProc = proc;
            _settingsChildHwnd = IntPtr.Zero;
            Log($"OpenSettings: child pid={proc.Id}");

            _ = proc.WaitForExitAsync().ContinueWith(_ =>
            {
                Dispatcher.BeginInvoke(new Action(() =>
                {
                    if (ReferenceEquals(_settingsProc, proc))
                    {
                        _settingsProc = null;
                        _settingsChildHwnd = IntPtr.Zero;
                    }
                    try { proc.Dispose(); } catch { }

                    NotifyPopupAuxHwnd(1, IntPtr.Zero);
                    ApplyReloadedConfig();
                    ScheduleIdleMemoryTrim();
                }));
            });
        }
        catch (Exception ex)
        {
            Log("OpenSettings child failed, fallback in-process: " + ex.Message);
            NotifyPopupAuxHwnd(1, IntPtr.Zero);
            OpenSettingsInProcessFallback();
        }
    }

    private void OpenSettingsInProcessFallback()
    {
        if (_settingsWin is { IsVisible: true })
        {
            _settingsWin.Activate();
            return;
        }

        _popup?.BeginOpeningAuxWindow();

        var win = new SettingsWindow(_config, _engine!)
        {
            Owner = null,
        };
        WindowPlacer.PlaceAvoiding(win, CollectOpenWindowRects("settings"));
        win.ThemePreviewRequested += BroadcastThemePreviewToWindows;
        _settingsWin = win;

        win.Closed += (_, _) =>
        {
            _settingsWin = null;
            NotifyPopupAuxHwnd(1, IntPtr.Zero);
            ApplyReloadedConfig();
            ScheduleIdleMemoryTrim();
        };

        WindowPlacer.SurfaceWindow(win);
        var settingsHwnd = new WindowInteropHelper(win).Handle;
        NotifyPopupAuxHwnd(1, settingsHwnd);
    }

    private Action? _speechStoppedCb;
    private Action<string>? _speechFailedCb;

    /// <summary>绑定浮窗朗读动作，每次点击动态读取最新 TTS 配置并处理在线音色超时提示。</summary>
    private void AttachPopupSpeechHandler(PopupWindow popup, string logTag)
    {
        popup.SpeakRequested += async text =>
        {
            try
            {
                if (_speech is { IsSpeaking: true })
                {
                    _speech.Stop();
                    return;
                }

                var latest = AppConfig.Load();
                _config.TtsEnabled = latest.TtsEnabled;
                _config.TtsRatePercent = latest.TtsRatePercent;
                _config.TtsVoicesByLang = new Dictionary<string, string>(latest.TtsVoicesByLang, StringComparer.OrdinalIgnoreCase);
                _config.SyncTtsVoices();

                var lang = SpeechService.ResolveSpeechLangForText(text, _currentTarget);
                var speech = _speech ??= new SpeechService();
                if (_speechStoppedCb != null) speech.Stopped -= _speechStoppedCb;
                if (_speechFailedCb != null) speech.SpeakFailed -= _speechFailedCb;

                _speechStoppedCb = () =>
                {
                    try
                    {
                        if (Dispatcher.CheckAccess()) popup.SetSpeaking(false);
                        else Dispatcher.BeginInvoke(new Action(() => { try { popup.SetSpeaking(false); } catch { } }));
                    }
                    catch { }
                };
                _speechFailedCb = msg =>
                {
                    try
                    {
                        void Show()
                        {
                            try
                            {
                                popup.SetSpeaking(false);
                                popup.ShowTransientNotice(msg);
                            }
                            catch { }
                        }
                        if (Dispatcher.CheckAccess()) Show();
                        else Dispatcher.BeginInvoke(new Action(Show));
                    }
                    catch { }
                };

                speech.Stopped += _speechStoppedCb;
                speech.SpeakFailed += _speechFailedCb;
                popup.SetSpeaking(true);
                await speech.SpeakAsync(text, lang, latest);
            }
            catch (Exception ex)
            {
                Log($"{logTag} failed: {ex.Message}");
                popup.SetSpeaking(false);
                popup.ShowTransientNotice(string.IsNullOrWhiteSpace(ex.Message)
                    ? I18n.T("Str_TtsOnlineTimeout")
                    : ex.Message);
            }
        };
    }

    /// <summary>释放所有共享资源，退出和正常清理都走这里，避免遗漏或重复。</summary>
    private void CleanupResources()
    {
        _idleTimer?.Stop();
        _memTrimTimer?.Stop();
        try { _downloads?.PauseAllForShutdown(); } catch { }
        try { _ipc?.Dispose(); } catch { }
        _ipc = null;
        try { if (_settingsProc is { HasExited: false }) _settingsProc.Kill(); } catch { }
        try { _settingsProc?.Dispose(); } catch { }
        _settingsProc = null;
        try { if (_inputProc is { HasExited: false }) _inputProc.Kill(); } catch { }
        try { _inputProc?.Dispose(); } catch { }
        _inputProc = null;
        try { if (_popupProc is { HasExited: false }) _popupProc.Kill(); } catch { }
        try { _popupProc?.Dispose(); } catch { }
        _popupProc = null;
        try { if (_componentProc is { HasExited: false }) _componentProc.Kill(); } catch { }
        try { _componentProc?.Dispose(); } catch { }
        _componentProc = null;
        try { if (_historyProc is { HasExited: false }) _historyProc.Kill(); } catch { }
        try { _historyProc?.Dispose(); } catch { }
        _historyProc = null;
        try { _speech?.Stop(); } catch { }
        try { _speech?.Dispose(); } catch { }
        _engine?.Dispose();
        _hotkey?.Dispose();
        _ocrHotkey?.Dispose();
        _ocrCopyHotkey?.Dispose();
        _replaceHotkey?.Dispose();
        _clipboardWatcher?.Dispose();
    }

    private void CancelCts()
    {
        var old = Interlocked.Exchange(ref _cts, null);
        if (old == null) return;
        try { old.Cancel(); } catch { }
        try { old.Dispose(); } catch { }
    }

    private CancellationToken ResetCts()
    {
        var next = new CancellationTokenSource();
        var old = Interlocked.Exchange(ref _cts, next);
        if (old != null)
        {
            try { old.Cancel(); } catch { }
            try { old.Dispose(); } catch { }
        }
        return next.Token;
    }

    private void ExitApp()
    {
        CancelCts();
        CleanupResources();

        if (_tray != null)
        {
            _tray.Visible = false;
            _tray.Dispose();
            _tray = null;
        }

        Shutdown();
    }

    protected override void OnExit(ExitEventArgs e)
    {
        CancelCts();
        CleanupResources();
        _tray?.Dispose();

        // 只有真正持有互斥体的实例才能释放，否则会抛 ApplicationException
        if (_ownsMutex)
        {
            try { Task.Run(() => OfflineOcrClient.ShutdownWorkerAsync()).Wait(300); } catch { }
            try { _mutex?.ReleaseMutex(); } catch { /* 已释放或非持有者 */ }
        }

        base.OnExit(e);
    }
}
