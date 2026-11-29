using System.Collections.ObjectModel;
using System.ComponentModel;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Runtime.CompilerServices;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using System.Windows.Media.Animation;
using System.Windows.Media.Imaging;
using QuickTrans.Models;
using QuickTrans.Services;

namespace QuickTrans.Views;

public sealed class ModelRow
{
    public string DisplayName { get; init; } = "";
    public string Subtitle { get; init; } = "";
    public string Badge { get; init; } = "";
    public Visibility BadgeVisibility { get; init; } = Visibility.Collapsed;
    public Visibility RemoveVisibility { get; init; } = Visibility.Collapsed;
    public Visibility UseVisibility { get; init; } = Visibility.Visible;
    public string UseText { get; init; } = "使用";
    public bool UseEnabled { get; init; } = true;
    public bool IsCustomPath { get; init; }
    public string FilePath { get; init; } = "";
    public string MmprojPath { get; init; } = "";
    public bool IsVision => !string.IsNullOrEmpty(MmprojPath);
}

public sealed class ApiProfileRow
{
    public string Name { get; init; } = "";
    public string Subtitle { get; init; } = "";
    public string Badge { get; init; } = "";
    public Visibility BadgeVisibility { get; init; } = Visibility.Collapsed;
    public string UseText { get; init; } = "";
    public bool UseEnabled { get; init; } = true;
}

public sealed class OcrModelRow
{
    public string DisplayName { get; init; } = "";
    public string Subtitle { get; init; } = "";
    public string Badge { get; init; } = "";
    public Visibility BadgeVisibility { get; init; } = Visibility.Collapsed;
    public Visibility RemoveVisibility { get; init; } = Visibility.Collapsed;
    public Visibility UseVisibility { get; init; } = Visibility.Visible;
    public string UseText { get; init; } = "";
    public bool UseEnabled { get; init; } = true;
    public bool IsExternal { get; init; }
    public string DirPath { get; init; } = "";
}

public sealed class LangOption : INotifyPropertyChanged
{
    private string _displayName = "";
    private bool _isSelected;

    public string Name { get; set; } = "";

    public string DisplayName
    {
        get => _displayName;
        set
        {
            if (string.Equals(_displayName, value, StringComparison.Ordinal)) return;
            _displayName = value;
            OnPropertyChanged();
        }
    }

    public bool IsSelected
    {
        get => _isSelected;
        set
        {
            if (_isSelected == value) return;
            _isSelected = value;
            OnPropertyChanged();
        }
    }

    public event PropertyChangedEventHandler? PropertyChanged;

    private void OnPropertyChanged([CallerMemberName] string? name = null) =>
        PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(name));
}

public sealed class LocalizedOption : INotifyPropertyChanged
{
    private string _displayName = "";
    public string Key { get; init; } = "";
    public bool IsLangName { get; init; }

    public string DisplayName
    {
        get => _displayName;
        set
        {
            if (string.Equals(_displayName, value, StringComparison.Ordinal)) return;
            _displayName = value;
            PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(nameof(DisplayName)));
        }
    }

    public event PropertyChangedEventHandler? PropertyChanged;

    public override string ToString() => DisplayName;
}

public partial class SettingsWindow : Window
{
    private readonly AppConfig _config;
    private readonly EngineManager _engine;
    private readonly bool _childMode;
    private readonly ObservableCollection<ModelRow> _rows = new();
    private readonly ObservableCollection<OcrModelRow> _ocrRows = new();
    private readonly ObservableCollection<ApiProfileRow> _profileRows = new();
    private readonly List<LangOption> _langOptions = new();
    private readonly List<string> _blacklist = new();
    private bool _gpuOk;
    private (bool Ok, string Backend, string DeviceName)? _lastGpuProbe;
    private bool _tabModelDirty;
    private bool _tabApiDirty;
    private bool _tabDndDirty;
    private bool _comboModelDirty;
    private bool _comboApiDirty;
    private bool _comboPopupDirty;
    private bool _combosInitialized;
    private ThemeManager.Palette _theme = ThemeManager.Light;
    private int _activeTab;
    private string? _editingProfileName;
    private bool _creatingNewProfile;
    private SmoothScrollController? _smoothScroll;

    private static readonly string[] UiLanguageKeys = { "auto", "zh-CN", "zh-TW", "en", "ja", "ko" };

    private static readonly string[] Languages =
    {
        "简体中文", "繁体中文", "英语", "日语", "韩语", "法语", "德语",
        "西班牙语", "俄语", "葡萄牙语", "意大利语", "阿拉伯语", "泰语", "越南语",
    };

    private static readonly (string Value, string Key)[] GrabModes =
    {
        ("auto", "Str_GrabAuto"),
        ("uia", "Str_GrabUia"),
        ("clipboard", "Str_GrabClip"),
    };

    private static readonly (string Value, string Key)[] OcrModes =
    {
        ("system", "Str_OcrModeSystem"),
        ("smart", "Str_OcrModeSmart"),
        ("offline", "Str_OcrModeOffline"),
    };

    private static readonly (string Policy, double Minutes, string Key)[] TranslateUnloadOptions =
    {
        ("onPopupClose", 0.0, "Str_TransUnload_Close"),
        ("afterMinutes", 0.5, "Str_TransUnload_05"),
        ("afterMinutes", 1.0, "Str_TransUnload_1"),
        ("afterMinutes", 2.0, "Str_TransUnload_2"),
        ("afterMinutes", 3.0, "Str_TransUnload_3"),
        ("afterMinutes", 5.0, "Str_TransUnload_5"),
        ("afterMinutes", 10.0, "Str_TransUnload_10"),
        ("never", 0.0, "Str_TransUnload_Never"),
    };

    private static readonly (int Seconds, string Key)[] OcrIdleOptions =
    {
        (0, "Str_OcrIdle_0"),
        (5, "Str_OcrIdle_5"),
        (10, "Str_OcrIdle_10"),
        (20, "Str_OcrIdle_20"),
        (30, "Str_OcrIdle_30"),
        (60, "Str_OcrIdle_60"),
        (120, "Str_OcrIdle_120"),
        (300, "Str_OcrIdle_300"),
        (600, "Str_OcrIdle_600"),
        (-1, "Str_OcrIdle_Keep"),
    };

    private static readonly (string Key, string StrKey)[] ModelSortOptions =
    {
        ("size_desc", "Str_SortSizeDesc"),
        ("size_asc", "Str_SortSizeAsc"),
        ("name_asc", "Str_SortNameAsc"),
        ("name_desc", "Str_SortNameDesc"),
    };

    private readonly List<LocalizedOption> _uiLangOpts = new();
    private readonly List<LocalizedOption> _langOpts = new();
    private readonly List<LocalizedOption> _grabOpts = new();
    private readonly List<LocalizedOption> _varOpts = new();
    private readonly List<LocalizedOption> _transUnloadOpts = new();
    private readonly List<LocalizedOption> _ocrIdleOpts = new();
    private readonly List<LocalizedOption> _ocrModeOpts = new();
    private readonly List<LocalizedOption> _sortOpts = new();
    private readonly List<LocalizedOption> _apiTypeOpts = new();
    private readonly List<LocalizedOption> _themeOpts = new();
    private readonly List<LocalizedOption> _iconOpts = new();

    private string CurrentUiLangValue() =>
        UiLanguageBox != null && UiLanguageBox.SelectedIndex >= 0 && UiLanguageBox.SelectedIndex < UiLanguageKeys.Length
            ? UiLanguageKeys[UiLanguageBox.SelectedIndex]
            : _config.UiLanguage;

    private static void InitComboOptions(ComboBox box, List<LocalizedOption> store, IEnumerable<(string Key, bool IsLang)> specs)
    {
        store.Clear();
        foreach (var (key, isLang) in specs)
            store.Add(new LocalizedOption { Key = key, IsLangName = isLang });
        box.DisplayMemberPath = nameof(LocalizedOption.DisplayName);
        box.ItemsSource = store;
    }

    private static void RefreshComboLabels(List<LocalizedOption> store)
    {
        foreach (var opt in store)
            opt.DisplayName = opt.IsLangName ? I18n.LangDisplayName(opt.Key) : I18n.T(opt.Key);
    }

    private void InitializeLocalizedComboBoxes()
    {
        if (_combosInitialized) return;
        _combosInitialized = true;

        InitComboOptions(UiLanguageBox, _uiLangOpts, new[]
        {
            ("Str_UiLang_Auto", false),
            ("Str_UiLang_ZhCn", false),
            ("Str_UiLang_ZhTw", false),
            ("Str_UiLang_En", false),
            ("Str_UiLang_Ja", false),
            ("Str_UiLang_Ko", false),
        });
        InitComboOptions(LanguageBox, _langOpts, Languages.Select(l => (l, true)));
        InitComboOptions(GrabModeBox, _grabOpts, GrabModes.Select(g => (g.Key, false)));
        InitComboOptions(EngineVariantBox, _varOpts, new[] { ("Str_P1VarGpu", false), ("Str_P1VarCpu", false) });
        InitComboOptions(TranslateUnloadBox, _transUnloadOpts, TranslateUnloadOptions.Select(o => (o.Key, false)));
        InitComboOptions(OcrIdleSecondsBox, _ocrIdleOpts, OcrIdleOptions.Select(o => (o.Key, false)));
        InitComboOptions(OcrEngineModeBox, _ocrModeOpts, OcrModes.Select(m => (m.Key, false)));

        _sortOpts.Clear();
        foreach (var o in ModelSortOptions)
            _sortOpts.Add(new LocalizedOption { Key = o.StrKey });
        ModelSortBox.DisplayMemberPath = nameof(LocalizedOption.DisplayName);
        ModelSortBox.ItemsSource = _sortOpts;
        OcrModelSortBox.DisplayMemberPath = nameof(LocalizedOption.DisplayName);
        OcrModelSortBox.ItemsSource = _sortOpts;

        InitComboOptions(ApiTypeBox, _apiTypeOpts, new[]
        {
            ("Str_P2TypeOpenAi", false),
            ("Str_P2TypeBaidu", false),
            ("Str_P2TypeYoudao", false),
            ("Str_P2TypeGoogle", false),
        });
        InitComboOptions(ThemeBox, _themeOpts, new[]
        {
            ("Str_P3ThemeSys", false),
            ("Str_P3ThemeLight", false),
            ("Str_P3ThemeDark", false),
        });
        InitComboOptions(IconStyleBox, _iconOpts, new[]
        {
            ("Str_P3Icon1", false),
            ("Str_P3Icon2", false),
            ("Str_P3Icon3", false),
            ("Str_P3Icon4", false),
        });
    }

    private void PopulateLocalizedComboBoxes(bool onlyActiveTab = false)
    {
        InitializeLocalizedComboBoxes();

        RefreshComboLabels(_uiLangOpts);
        RefreshComboLabels(_langOpts);
        RefreshComboLabels(_grabOpts);

        if (!onlyActiveTab || _activeTab == 1)
        {
            RefreshComboLabels(_varOpts);
            RefreshComboLabels(_transUnloadOpts);
            RefreshComboLabels(_ocrIdleOpts);
            RefreshComboLabels(_ocrModeOpts);
            RefreshComboLabels(_sortOpts);
            _comboModelDirty = false;
        }
        else
        {
            _comboModelDirty = true;
        }

        if (!onlyActiveTab || _activeTab == 2)
        {
            RefreshComboLabels(_apiTypeOpts);
            _comboApiDirty = false;
        }
        else
        {
            _comboApiDirty = true;
        }

        if (!onlyActiveTab || _activeTab == 3)
        {
            RefreshComboLabels(_themeOpts);
            RefreshComboLabels(_iconOpts);
            _comboPopupDirty = false;
        }
        else
        {
            _comboPopupDirty = true;
        }
    }

    private void OnUiLanguageChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!IsLoaded || _suppressDirty) return;
        var uiLang = CurrentUiLangValue();
        I18n.Apply(uiLang, Resources);
        PopulateLocalizedComboBoxes(onlyActiveTab: true);

        foreach (var opt in _langOptions)
            opt.DisplayName = I18n.LangDisplayName(opt.Name);

        if (_activeTab == 1)
        {
            RefreshModels();
            RefreshOcrModels();
            UpdateEngineStatusText();
            _tabModelDirty = false;
        }
        else
        {
            _tabModelDirty = true;
        }

        if (_activeTab == 2)
        {
            ApplyApiTypeLayout();
            RefreshProfileList(_editingProfileName);
            _tabApiDirty = false;
        }
        else
        {
            _tabApiDirty = true;
        }

        if (_activeTab == 4)
        {
            RenderBlacklistTags();
            _tabDndDirty = false;
        }
        else
        {
            _tabDndDirty = true;
        }

        UpdateTtsRateLabel();
        VersionText.Text = UpdateService.IsLiteBuild
            ? I18n.Format("Str_P5VerLiteFmt", UpdateService.CurrentVersion)
            : UpdateService.CurrentVersion;
        if (_updateDownloaded)
            CheckUpdateButton.Content = I18n.T("Str_BtnRestartUpdate");
        else if (_pendingUpdate != null)
            CheckUpdateButton.Content = I18n.T("Str_BtnDownloadUpdate");
        else
            CheckUpdateButton.Content = I18n.T("Str_TrayCheckUpdate");
    }

    private void OnPrewarmChanged(object sender, RoutedEventArgs e) => UpdatePrewarmPolicyState();

    private void UpdatePrewarmPolicyState() => UpdateOcrAvailabilityState();

    private void UpdateOcrAvailabilityState()
    {
        if (PrewarmModelBox == null || TranslateUnloadBox == null || OcrIdleSecondsBox == null) return;

        var prewarm = PrewarmModelBox.IsChecked == true;
        var activeModel = _engine.ResolveSelectedModel(_config);
        var visionActive = !string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase)
                           && activeModel is { HasVision: true };

        TranslateUnloadBox.IsEnabled = !prewarm;
        if (TranslateUnloadLabel != null) TranslateUnloadLabel.Opacity = prewarm ? 0.5 : 1.0;

        OcrIdleSecondsBox.IsEnabled = !prewarm && !visionActive;
        if (OcrIdleLabel != null) OcrIdleLabel.Opacity = (prewarm || visionActive) ? 0.5 : 1.0;

        if (OcrVisionOverrideNotice != null)
            OcrVisionOverrideNotice.Visibility = visionActive ? Visibility.Visible : Visibility.Collapsed;
        if (OcrCardBody != null)
        {
            OcrCardBody.IsEnabled = !visionActive;
            OcrCardBody.Opacity = visionActive ? 0.48 : 1.0;
        }
        if (OcrHeaderButtons != null)
        {
            OcrHeaderButtons.IsEnabled = !visionActive;
            OcrHeaderButtons.Opacity = visionActive ? 0.48 : 1.0;
        }
    }

    public SettingsWindow(AppConfig config, EngineManager engine, bool childMode = false, string? loadedModelPath = null)
    {
        InitializeComponent();
        UiQualityHelper.AttachWindowQuality(this);
        _smoothScroll = UiQualityHelper.AttachSmoothScroll(MainScroll);
        MainScroll.ScrollChanged += (_, ev) =>
        {
            if (ReferenceEquals(ev.OriginalSource, MainScroll) && Math.Abs(ev.VerticalChange) > 0.1)
                CloseOpenComboBoxes();
        };
        LocationChanged += (_, _) => CloseOpenComboBoxes();

        _config = config;
        _engine = engine;
        _childMode = childMode;
        _ = loadedModelPath;

        I18n.Apply(_config.UiLanguage, Resources);
        PopulateLocalizedComboBoxes(onlyActiveTab: false);

        ModelList.ItemsSource = _rows;
        OcrModelList.ItemsSource = _ocrRows;
        ApiProfileList.ItemsSource = _profileRows;

        LoadUi();
        RefreshModels();
        RefreshOcrModels();

        // 初始化完成后再挂监听，否则 LoadUi 赋值会被当成用户改动
        SelectTab(0);
        HookDirtyTracking();
        SetDirty(false);

        // 记录打开设置时的配置状态，点取消时用它还原
        _snapshot = _config.Clone();

        Dispatcher.BeginInvoke(new Action(() =>
        {
            AttachAllKnownComboBoxes();
            AttachWheelHandlers(PageGeneral);

            // 初始化过程中的假改动一并清掉
            SetDirty(false);
        }), System.Windows.Threading.DispatcherPriority.Loaded);

        CheckEngineAsync();

        // 布局和数据绑定完成前会产生一些假改动事件（Slider 微调、列表自动选中），
        // 等界面彻底稳定后再把"有修改"状态清零。
        Loaded += (_, _) =>
        {
            Dispatcher.BeginInvoke(new Action(() =>
            {
                SetDirty(false);
                SaveHint.Text = "";
                I18n.PrewarmAllTablesAsync();
                PrewarmRemainingLanguageDicts();
            }), System.Windows.Threading.DispatcherPriority.ContextIdle);
        };
    }

    private void PrewarmRemainingLanguageDicts()
    {
        var remaining = I18n.SupportedCodes
            .Where(c => !string.Equals(c, I18n.CurrentCode, StringComparison.OrdinalIgnoreCase))
            .ToArray();
        void ScheduleNext(int idx)
        {
            if (idx >= remaining.Length) return;
            Dispatcher.BeginInvoke(new Action(() =>
            {
                if (!IsLoaded) return;
                I18n.PrewarmDictionaryOnUiThread(remaining[idx]);
                ScheduleNext(idx + 1);
            }), System.Windows.Threading.DispatcherPriority.ApplicationIdle);
        }
        ScheduleNext(0);
    }

    // ---------- 左侧导航分栏 ----------

    private readonly HashSet<UIElement> _wheelAttached = new();
    private readonly HashSet<ScrollViewer> _innerSmoothAttached = new();
    private readonly HashSet<ComboBox> _comboBehaviorAttached = new();
    private readonly Dictionary<ComboBox, (ScrollViewer ScrollViewer, SmoothScrollController Controller)> _comboPopupScrollers = new();

    private void OnNavClick(object sender, RoutedEventArgs e)
    {
        if (sender is Button btn && int.TryParse(btn.Tag?.ToString(), out var idx))
            SelectTab(idx);
    }

    private void CloseOpenComboBoxes()
    {
        ComboBox?[] boxes =
        {
            UiLanguageBox, LanguageBox, GrabModeBox, EngineVariantBox, TranslateUnloadBox,
            ModelSortBox, OcrEngineModeBox, OcrIdleSecondsBox, OcrModelSortBox,
            ApiTypeBox, ThemeBox, IconStyleBox, TtsVoiceZhBox, TtsVoiceEnBox,
        };
        foreach (var cb in boxes)
        {
            if (cb is { IsDropDownOpen: true })
                cb.IsDropDownOpen = false;
        }
    }

    private void SelectTab(int index)
    {
        CloseOpenComboBoxes();
        _activeTab = index;
        var pages = new FrameworkElement[] { PageGeneral, PageModel, PageApi, PagePopup, PageDnd, PageAbout };
        var navs = new Button[] { NavGeneral, NavModel, NavApi, NavPopup, NavDnd, NavAbout };

        var activeBg = ThemeManager.Brush(_theme.AccentSoftBg);
        var activeFg = ThemeManager.Brush(_theme.Accent);
        var idleFg = ThemeManager.Brush(_theme.TextSecondary);

        for (var i = 0; i < pages.Length; i++)
        {
            var on = i == index;
            pages[i].Visibility = on ? Visibility.Visible : Visibility.Collapsed;
            navs[i].Background = on ? activeBg : System.Windows.Media.Brushes.Transparent;
            navs[i].Foreground = on ? activeFg : idleFg;
            navs[i].BorderBrush = on ? activeFg : System.Windows.Media.Brushes.Transparent;
            navs[i].FontWeight = on ? FontWeights.SemiBold : FontWeights.Normal;
        }

        if (index == 1)
        {
            if (_comboModelDirty)
            {
                _comboModelDirty = false;
                RefreshComboLabels(_varOpts);
                RefreshComboLabels(_transUnloadOpts);
                RefreshComboLabels(_ocrIdleOpts);
                RefreshComboLabels(_ocrModeOpts);
                RefreshComboLabels(_sortOpts);
            }
            if (_tabModelDirty)
            {
                _tabModelDirty = false;
                RefreshModels();
                RefreshOcrModels();
                UpdateEngineStatusText();
            }
        }
        else if (index == 2)
        {
            if (_comboApiDirty)
            {
                _comboApiDirty = false;
                RefreshComboLabels(_apiTypeOpts);
            }
            if (_tabApiDirty)
            {
                _tabApiDirty = false;
                ApplyApiTypeLayout();
                RefreshProfileList(_editingProfileName);
            }
        }
        else if (index == 3 && _comboPopupDirty)
        {
            _comboPopupDirty = false;
            RefreshComboLabels(_themeOpts);
            RefreshComboLabels(_iconOpts);
        }
        else if (index == 4)
        {
            if (_tabDndDirty)
            {
                _tabDndDirty = false;
                RenderBlacklistTags();
            }
            RefreshRunningApps();
        }

        _smoothScroll?.JumpToTop();
        if (index >= 0 && index < pages.Length)
        {
            var page = pages[index];
            if (IsLoaded) AnimatePageEnter(page);
            Dispatcher.BeginInvoke(new Action(() =>
            {
                AttachWheelHandlers(page);
                AttachInnerSmoothScroll(page);
            }), System.Windows.Threading.DispatcherPriority.Loaded);
        }
    }

    private static void AnimatePageEnter(FrameworkElement page)
    {
        var tt = page.RenderTransform as TranslateTransform;
        if (tt == null)
        {
            tt = new TranslateTransform();
            page.RenderTransform = tt;
        }

        page.Opacity = 1.0;
        tt.Y = 0.0;

        var dur = TimeSpan.FromMilliseconds(210);
        var ease = new ExponentialEase { Exponent = 4.5, EasingMode = EasingMode.EaseOut };

        var fade = new DoubleAnimation(0.38, 1.0, dur)
        {
            EasingFunction = ease,
            FillBehavior = FillBehavior.Stop,
        };
        var slide = new DoubleAnimation(10.0, 0.0, dur)
        {
            EasingFunction = ease,
            FillBehavior = FillBehavior.Stop,
        };
        page.BeginAnimation(OpacityProperty, fade);
        tt.BeginAnimation(TranslateTransform.YProperty, slide);
    }

    private string SelectedThemeValue() => ThemeBox.SelectedIndex switch
    {
        1 => "light",
        2 => "dark",
        _ => "system",
    };

    private void ApplyTheme(string? themeSetting)
    {
        _theme = ThemeManager.Resolve(themeSetting);
        Resources["BrushWindowBg"] = ThemeManager.Brush(_theme.WindowBg);
        Resources["BrushSidebarBg"] = ThemeManager.Brush(_theme.SidebarBg);
        Resources["BrushCardBg"] = ThemeManager.Brush(_theme.CardBg);
        Resources["BrushSubPanelBg"] = ThemeManager.Brush(_theme.SubPanelBg);
        Resources["BrushBorder"] = ThemeManager.Brush(_theme.Border);
        Resources["BrushTextPrimary"] = ThemeManager.Brush(_theme.TextPrimary);
        Resources["BrushTextSecondary"] = ThemeManager.Brush(_theme.TextSecondary);
        Resources["BrushTextMuted"] = ThemeManager.Brush(_theme.TextMuted);
        Resources["BrushAccent"] = ThemeManager.Brush(_theme.Accent);
        Resources["BrushAccentSoft"] = ThemeManager.Brush(_theme.AccentSoftBg);
        Resources["BrushPillBg"] = ThemeManager.Brush(_theme.PillBg);
        Resources["BrushPillHover"] = ThemeManager.Brush(_theme.PillHoverBg);
        Resources["BrushInputBg"] = ThemeManager.Brush(_theme.InputBg);
        Resources["BrushDivider"] = ThemeManager.Brush(_theme.Divider);
        ThemeManager.ApplyPopupSurfaceBrushes(Resources, _theme);

        UiQualityHelper.ApplyDwmTheme(this, _theme.IsDark, _theme.WindowBg);

        if (NavGeneral != null)
        {
            var navs = new Button[] { NavGeneral, NavModel, NavApi, NavPopup, NavDnd, NavAbout };
            var activeBg = ThemeManager.Brush(_theme.AccentSoftBg);
            var activeFg = ThemeManager.Brush(_theme.Accent);
            var idleFg = ThemeManager.Brush(_theme.TextSecondary);
            for (var i = 0; i < navs.Length; i++)
            {
                var on = i == _activeTab;
                navs[i].Background = on ? activeBg : System.Windows.Media.Brushes.Transparent;
                navs[i].Foreground = on ? activeFg : idleFg;
                navs[i].BorderBrush = on ? activeFg : System.Windows.Media.Brushes.Transparent;
            }
        }
    }

    // ---------- 免打扰与黑名单 ----------

    private void RefreshRunningApps()
    {
        if (RunningAppsPanel == null) return;
        RunningAppsPanel.Children.Clear();

        var apps = DndService.GetRunningApps();
        if (apps.Count == 0)
        {
            RunningAppsPanel.Children.Add(new TextBlock
            {
                Text = I18n.T("Str_P4NoOtherApps"),
                FontSize = 11.5,
                Foreground = (System.Windows.Media.Brush)FindResource("BrushTextMuted"),
            });
            return;
        }

        foreach (var app in apps)
        {
            var proc = app.ProcessName;
            var isBlocked = _blacklist.Any(x => string.Equals(x, proc, StringComparison.OrdinalIgnoreCase));
            var cb = new CheckBox
            {
                Content = app.DisplayLabel,
                IsChecked = isBlocked,
                FontSize = 12,
                Margin = new Thickness(0, 0, 0, 6),
                Tag = proc,
            };
            cb.Checked += (_, _) =>
            {
                AddBlacklistEntry(proc, refreshRunning: false);
            };
            cb.Unchecked += (_, _) =>
            {
                RemoveBlacklistEntry(proc, refreshRunning: false);
            };
            RunningAppsPanel.Children.Add(cb);
        }
    }

    private void RenderBlacklistTags()
    {
        if (BlacklistTagsPanel == null || BlacklistSummaryText == null) return;
        BlacklistTagsPanel.Children.Clear();

        BlacklistSummaryText.Text = _blacklist.Count == 0
            ? I18n.T("Str_P4BlacklistEmpty")
            : I18n.Format("Str_P4BlacklistCountFmt", _blacklist.Count);

        var mono = (System.Windows.Media.FontFamily)FindResource("MonoFont");
        foreach (var proc in _blacklist)
        {
            var captured = proc;
            var btn = new Button
            {
                Content = $"{proc}.exe  ×",
                Style = (Style)FindResource("FlatButton"),
                FontFamily = mono,
                Padding = new Thickness(10, 4, 10, 4),
                Margin = new Thickness(0, 0, 6, 6),
                FontSize = 11.5,
                ToolTip = I18n.Format("Str_P4BlacklistRemoveTip", proc),
            };
            btn.Click += (_, _) => RemoveBlacklistEntry(captured, refreshRunning: true);
            BlacklistTagsPanel.Children.Add(btn);
        }
    }

    private void AddBlacklistEntry(string raw, bool refreshRunning)
    {
        var norm = DndService.NormalizeProcessName(raw);
        if (string.IsNullOrEmpty(norm)) return;
        if (string.Equals(norm, "quicktrans", StringComparison.OrdinalIgnoreCase))
        {
            SaveHint.Text = I18n.T("Str_MsgBlacklistSelf");
            return;
        }

        if (!_blacklist.Any(x => string.Equals(x, norm, StringComparison.OrdinalIgnoreCase)))
        {
            _blacklist.Add(norm);
            RenderBlacklistTags();
            if (refreshRunning) RefreshRunningApps();
            SetDirty(true);
        }
    }

    private void RemoveBlacklistEntry(string proc, bool refreshRunning)
    {
        var removed = _blacklist.RemoveAll(x => string.Equals(x, proc, StringComparison.OrdinalIgnoreCase));
        if (removed > 0)
        {
            RenderBlacklistTags();
            if (refreshRunning) RefreshRunningApps();
            SetDirty(true);
        }
    }

    private void OnRefreshRunningAppsClick(object sender, RoutedEventArgs e)
    {
        RefreshRunningApps();
        SaveHint.Text = I18n.T("Str_MsgAppsRefreshed");
    }

    private void OnAddBlacklistClick(object sender, RoutedEventArgs e)
    {
        var raw = BlacklistInputBox.Text?.Trim() ?? "";
        if (string.IsNullOrEmpty(raw)) return;
        AddBlacklistEntry(raw, refreshRunning: true);
        BlacklistInputBox.Text = "";
    }

    private void OnBlacklistInputKeyDown(object sender, System.Windows.Input.KeyEventArgs e)
    {
        if (e.Key == System.Windows.Input.Key.Enter)
        {
            e.Handled = true;
            OnAddBlacklistClick(sender, e);
        }
    }

    /// <summary>同进程回退模式下用于实时预览主题/透明度。</summary>
    public event Action<string, double>? ThemePreviewRequested;

    private void OnThemeChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!IsLoaded || _suppressDirty) return;
        var theme = SelectedThemeValue();
        ApplyTheme(theme);
        BroadcastThemePreview(theme, OpacitySlider?.Value ?? _config.PopupOpacity);
    }

    private void BroadcastThemePreview(string theme, double opacity)
    {
        if (_suppressDirty) return;
        var op = Math.Clamp(opacity, 0.3, 1.0);
        if (_childMode)
        {
            _ = AppIpcClient.SendAsync($"PREVIEW_THEME\t{theme}\t{op.ToString("0.00", CultureInfo.InvariantCulture)}");
        }
        else
        {
            ThemePreviewRequested?.Invoke(theme, op);
        }
    }

    private void AttachWheelHandlers(DependencyObject root)
    {
        foreach (var element in FindAllScrollWheelSensitive(root))
        {
            if (element is ComboBox cb)
                AttachComboBoxBehavior(cb);

            if (_wheelAttached.Add(element))
            {
                element.AddHandler(UIElement.PreviewMouseWheelEvent,
                    new System.Windows.Input.MouseWheelEventHandler(OnComboWheel), true);
            }
        }
    }

    private void AttachAllKnownComboBoxes()
    {
        ComboBox?[] boxes =
        {
            UiLanguageBox, LanguageBox, GrabModeBox, EngineVariantBox, TranslateUnloadBox,
            ModelSortBox, OcrEngineModeBox, OcrIdleSecondsBox, OcrModelSortBox,
            ApiTypeBox, ThemeBox, IconStyleBox, TtsVoiceZhBox, TtsVoiceEnBox,
        };
        foreach (var cb in boxes)
        {
            if (cb != null)
                AttachComboBoxBehavior(cb);
        }
    }

    private void AttachComboBoxBehavior(ComboBox cb)
    {
        if (!_comboBehaviorAttached.Add(cb)) return;
        cb.RequestBringIntoView += (_, ev) => ev.Handled = true;
        cb.DropDownOpened += OnComboDropDownOpened;
    }

    private void OnComboDropDownOpened(object? sender, EventArgs e)
    {
        if (sender is ComboBox cb)
            EnsureComboPopupScroller(cb);
    }

    private (ScrollViewer ScrollViewer, SmoothScrollController Controller)? EnsureComboPopupScroller(ComboBox cb)
    {
        var popup = cb.Template?.FindName("PART_Popup", cb) as System.Windows.Controls.Primitives.Popup;
        var dropBorder = popup?.Child as FrameworkElement;
        if (dropBorder != null && _wheelAttached.Add(dropBorder))
        {
            dropBorder.AddHandler(UIElement.MouseWheelEvent,
                new System.Windows.Input.MouseWheelEventHandler((_, ev) => ev.Handled = true), true);
        }

        if (_comboPopupScrollers.TryGetValue(cb, out var existing))
            return existing;

        var popupSv = cb.Template?.FindName("PART_DropDownScrollViewer", cb) as ScrollViewer
                      ?? (dropBorder != null ? FindAllVisualChildren<ScrollViewer>(dropBorder).FirstOrDefault() : null);
        if (popupSv == null) return null;

        popupSv.RequestBringIntoView += (_, ev) => ev.Handled = true;
        var ctrl = UiQualityHelper.AttachSmoothScroll(popupSv, absorbAtBoundary: true, wheelFactor: 0.78);
        var pair = (popupSv, ctrl);
        _comboPopupScrollers[cb] = pair;
        return pair;
    }

    private void AttachInnerSmoothScroll(DependencyObject root)
    {
        if (RunningAppsScroll != null && _innerSmoothAttached.Add(RunningAppsScroll))
            UiQualityHelper.AttachSmoothScroll(RunningAppsScroll);

        foreach (var sv in FindAllVisualChildren<ScrollViewer>(root))
        {
            if (ReferenceEquals(sv, MainScroll)) continue;
            if (_innerSmoothAttached.Add(sv))
                UiQualityHelper.AttachSmoothScroll(sv);
        }
    }

    private static IEnumerable<T> FindAllVisualChildren<T>(DependencyObject root) where T : DependencyObject
    {
        var count = VisualTreeHelper.GetChildrenCount(root);
        for (var i = 0; i < count; i++)
        {
            var child = VisualTreeHelper.GetChild(root, i);
            if (child is T match) yield return match;
            foreach (var nested in FindAllVisualChildren<T>(child))
                yield return nested;
        }
    }

    /// <summary>按接口类型调整表单与指引。</summary>
    private void ApplyApiTypeLayout()
    {
        if (ApiUrlLabel == null || ApiHint == null) return;

        var idx = ApiTypeBox.SelectedIndex;
        var needsUrl = idx == 0;      // 只有 OpenAI 兼容需要 Base URL
        var needsKey = idx != 3;      // 谷歌免费端点不需要密钥
        var needsModel = idx == 0;

        ApiUrlLabel.Visibility = needsUrl ? Visibility.Visible : Visibility.Collapsed;
        ApiUrlBox.Visibility = needsUrl ? Visibility.Visible : Visibility.Collapsed;
        ApiModelLabel.Visibility = needsModel ? Visibility.Visible : Visibility.Collapsed;
        ApiModelBox.Visibility = needsModel ? Visibility.Visible : Visibility.Collapsed;
        ApiKeyLabel.Visibility = needsKey ? Visibility.Visible : Visibility.Collapsed;
        ApiKeyBox.Visibility = needsKey ? Visibility.Visible : Visibility.Collapsed;
        ApiKeyHelpLink.Visibility = needsKey ? Visibility.Visible : Visibility.Collapsed;

        ApiKeyLabel.Text = idx switch
        {
            1 => "appid:密钥",
            2 => "appKey:appSecret",
            _ => "API Key",
        };

        ApiKeyBox.ToolTip = idx switch
        {
            1 => I18n.T("Str_P2KeyBaiduTip"),
            2 => I18n.T("Str_P2KeyYoudaoTip"),
            _ => I18n.T("Str_P2KeyOpenAiTip"),
        };

        ApiKeyHelpLink.Text = idx switch
        {
            1 => I18n.T("Str_P2HelpBaidu"),
            2 => I18n.T("Str_P2HelpYoudao"),
            _ => I18n.T("Str_P2HelpOpenAi"),
        };

        ApiHint.Text = idx switch
        {
            1 => I18n.T("Str_P2HintBaidu"),
            2 => I18n.T("Str_P2HintYoudao"),
            3 => I18n.T("Str_P2HintGoogle"),
            _ => I18n.T("Str_P2HintOpenAi"),
        };
    }

    private void OnApiTypeChanged(object sender, SelectionChangedEventArgs e) => ApplyApiTypeLayout();

    private void OnAutoCloseChanged(object sender, RoutedEventArgs e) => ApplyAutoCloseState();

    /// <summary>关掉自动消失后，秒数输入框就失去意义了，一并置灰。</summary>
    private void ApplyAutoCloseState()
    {
        if (AutoCloseSecondsBox == null) return;

        var on = AutoClosePopupBox.IsChecked == true;
        AutoCloseSecondsBox.IsEnabled = on;
        AutoCloseSecondsBox.Opacity = on ? 1.0 : 0.45;
    }

    /// <summary>根据当前下拉框选中的接口类型，打开对应的密钥申请页。</summary>
    private void OnApiKeyHelpClick(object sender, System.Windows.Input.MouseButtonEventArgs e)
    {
        var url = ApiTypeBox.SelectedIndex switch
        {
            1 => "https://fanyi-api.baidu.com/product/11",
            2 => "https://ai.youdao.com/console/#/service-singleton/text-translation",
            3 => "",
            _ => "https://platform.openai.com/api-keys",
        };

        if (string.IsNullOrWhiteSpace(url)) return;

        try
        {
            System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo(url)
            {
                UseShellExecute = true,
            });
        }
        catch { /* 打不开浏览器就算了 */ }
    }

    /// <summary>切换引擎版本时同步设备选项：CPU 引擎没有 CUDA，只能跑 CPU。</summary>
    private void OnEngineVariantChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!IsLoaded || _suppressDirty) return;
        ApplyEngineVariantState();
    }

    /// <summary>CPU 引擎时禁用 GPU 单选，并强制选回 CPU。</summary>
    private void ApplyEngineVariantState()
    {
        var isCpuEngine = EngineVariantBox.SelectedIndex == 1;
        GpuRadio.IsEnabled = !isCpuEngine;

        if (isCpuEngine && GpuRadio.IsChecked == true)
            CpuRadio.IsChecked = true;
    }

    private UpdateService.UpdateInfo? _pendingUpdate;
    private bool _updateDownloaded;

    /// <summary>
    /// 更新按钮的三态：检查 → 有新版则下载 → 下载完则重启更新。
    /// </summary>
    private async void OnCheckUpdateClick(object sender, RoutedEventArgs e)
    {
        // 状态三：已经下载好了，重启完成更新
        if (_updateDownloaded)
        {
            var ok = MessageBox.Show(this,
                I18n.T("Str_UpdateRestartBody"),
                I18n.T("Str_UpdateRestartTitle"), MessageBoxButton.OKCancel, MessageBoxImage.Question);

            if (ok != MessageBoxResult.OK) return;

            if (_childMode)
            {
                // 子进程模式下由主进程发起替换并退出，避免主进程仍占着 QuickTrans.exe 导致替换失败
                var reply = await AppIpcClient.SendAsync("APPLY_UPDATE");
                if (string.Equals(reply, "OK", StringComparison.Ordinal))
                {
                    Close();
                }
                else
                {
                    UpdateHint.Text = I18n.T("Str_UpdateStartFail");
                }
                return;
            }

            if (UpdateService.ApplyAndRestart())
            {
                Application.Current.Shutdown();
            }
            else
            {
                UpdateHint.Text = I18n.T("Str_UpdateStartFail");
            }
            return;
        }

        // 状态二：已发现新版，开始下载
        if (_pendingUpdate != null)
        {
            await DownloadUpdateAsync(_pendingUpdate);
            return;
        }

        // 状态一：检查
        CheckUpdateButton.IsEnabled = false;
        CheckUpdateButton.Content = I18n.T("Str_BtnChecking");
        UpdateHint.Text = "";

        try
        {
            var info = await new UpdateService().CheckAsync();
            if (info == null)
            {
                UpdateHint.Text = I18n.Format("Str_UpdateLatest", UpdateService.CurrentVersion);
                CheckUpdateButton.Content = I18n.T("Str_TrayCheckUpdate");
            }
            else
            {
                _pendingUpdate = info;
                UpdateHint.Text = I18n.Format("Str_UpdateFoundNotes", info.Version, info.Notes);
                CheckUpdateButton.Content = I18n.T("Str_BtnDownloadUpdate");
            }
        }
        catch (Exception ex)
        {
            UpdateHint.Text = I18n.Format("Str_UpdateCheckErr", ex.Message);
            CheckUpdateButton.Content = I18n.T("Str_TrayCheckUpdate");
        }
        finally
        {
            CheckUpdateButton.IsEnabled = true;
        }
    }

    /// <summary>下载新版本的 exe，下载完按钮变成「重启并更新」。</summary>
    private async Task DownloadUpdateAsync(UpdateService.UpdateInfo info)
    {
        CheckUpdateButton.IsEnabled = false;
        CheckUpdateButton.Content = I18n.T("Str_BtnDownloading");

        var progress = new Progress<(long Received, long Total)>(p =>
        {
            UpdateHint.Text = p.Total > 0
                ? I18n.Format("Str_UpdateDlProgressTotal", info.Version, p.Received / 1024.0 / 1024, p.Total / 1024.0 / 1024)
                : I18n.Format("Str_UpdateDlProgress", info.Version, p.Received / 1024.0 / 1024);
        });

        try
        {
            await new UpdateService().DownloadAsync(info, progress);
            _updateDownloaded = true;
            UpdateHint.Text = I18n.Format("Str_UpdateReadyHint", info.Version);
            CheckUpdateButton.Content = I18n.T("Str_BtnRestartUpdate");
        }
        catch (Exception ex)
        {
            UpdateHint.Text = I18n.Format("Str_UpdateDlFail", ex.Message);
            CheckUpdateButton.Content = I18n.T("Str_BtnRetryDownload");
        }
        finally
        {
            CheckUpdateButton.IsEnabled = true;
        }
    }

    /// <summary>打开模型下载与管理窗口。</summary>
    private void OnOpenComponentsClick(object sender, RoutedEventArgs e)
    {
        var category = (sender as Button)?.Tag?.ToString();
        var win = new ComponentWindow(
            new ComponentManager(AppContext.BaseDirectory),
            _config.CustomModelPaths,
            SelectedThemeValue(),
            _config.CustomOcrModelDirs,
            category)
        {
            Owner = this,
        };
        win.ShowDialog();
        RefreshModels();
        RefreshOcrModels();
    }

    /// <summary>重新打开首次使用引导教程。</summary>
    private void OnOpenWelcomeClick(object sender, RoutedEventArgs e)
    {
        var win = new WelcomeWindow(SelectedThemeValue())
        {
            Owner = this,
        };
        win.ShowDialog();
    }

    /// <summary>打开翻译历史记录窗口。</summary>
    private void OnOpenHistoryClick(object sender, RoutedEventArgs e)
    {
        if (_childMode)
        {
            _ = AppIpcClient.SendAsync("OPEN_HISTORY");
            return;
        }

        var win = new HistoryWindow(SelectedThemeValue())
        {
            Owner = this,
        };
        win.ShowDialog();
    }

    private void OnTtsRateChanged(object sender, RoutedPropertyChangedEventArgs<double> e) => UpdateTtsRateLabel();

    private void UpdateTtsRateLabel()
    {
        if (TtsRateLabel == null) return;

        var v = (int)Math.Round(TtsRateSlider.Value);
        TtsRateLabel.Text = v switch
        {
            0 => I18n.T("Str_P5RateNormal"),
            < -25 => I18n.Format("Str_P5RateVerySlow", v),
            < 0 => I18n.Format("Str_P5RateSlow", v),
            > 50 => I18n.Format("Str_P5RateVeryFast", v),
            _ => I18n.Format("Str_P5RateFast", v),
        };
    }

    // ---------- 多套接口配置（可视化列表 + 草稿新建，不保存不落盘） ----------

    private bool _loadingProfiles;

    private static string FormatApiTypeLabel(string? type) => type?.ToLowerInvariant() switch
    {
        "baidu" => I18n.T("Str_ApiTypeBaidu"),
        "youdao" => I18n.T("Str_ApiTypeYoudao"),
        "google" => I18n.T("Str_ApiTypeGoogle"),
        _ => I18n.T("Str_ApiTypeOpenAi"),
    };

    private static string BuildProfileSubtitle(ApiProfile p)
    {
        var label = FormatApiTypeLabel(p.Type);
        if (string.Equals(p.Type, "openai", StringComparison.OrdinalIgnoreCase))
        {
            var extra = !string.IsNullOrWhiteSpace(p.Model) ? p.Model : p.BaseUrl;
            return string.IsNullOrWhiteSpace(extra) ? label : $"{label} · {extra}";
        }
        return label;
    }

    private void RefreshProfileList(string? selectName = null)
    {
        _loadingProfiles = true;
        _profileRows.Clear();

        var isApi = string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase);
        foreach (var p in _config.ApiProfiles)
        {
            var isActive = isApi && string.Equals(p.Name, _config.ActiveProfile, StringComparison.Ordinal);
            _profileRows.Add(new ApiProfileRow
            {
                Name = p.Name,
                Subtitle = BuildProfileSubtitle(p),
                Badge = isActive ? I18n.T("Str_BadgeInUse") : "",
                BadgeVisibility = isActive ? Visibility.Visible : Visibility.Collapsed,
                UseText = isActive ? I18n.T("Str_BtnInUse") : I18n.T("Str_BtnUse"),
                UseEnabled = !isActive,
            });
        }

        ApiProfileEmptyHint.Visibility = _profileRows.Count == 0 ? Visibility.Visible : Visibility.Collapsed;

        var target = selectName ?? (_creatingNewProfile ? null : _editingProfileName ?? _config.ActiveProfile);
        var match = !string.IsNullOrEmpty(target)
            ? _profileRows.FirstOrDefault(r => string.Equals(r.Name, target, StringComparison.Ordinal))
            : null;
        ApiProfileList.SelectedItem = match;

        if (!_creatingNewProfile)
        {
            if (match != null)
            {
                _editingProfileName = match.Name;
                ApiEditorTitle.Text = I18n.Format("Str_P2EditorEditFmt", match.Name);
            }
            else if (_config.ApiProfiles.Count == 0)
            {
                _editingProfileName = null;
                ApiEditorTitle.Text = I18n.T("Str_P2EditorNew");
            }
            else
            {
                _editingProfileName = null;
                ApiEditorTitle.Text = I18n.T("Str_P2EditorTitle");
            }
        }

        _loadingProfiles = false;
    }

    private void LoadProfileIntoForm(ApiProfile p)
    {
        _loadingProfiles = true;
        _suppressDirty = true;
        try
        {
            ApiTypeBox.SelectedIndex = p.Type switch
            {
                "baidu" => 1,
                "youdao" => 2,
                "google" => 3,
                _ => 0,
            };
            ApiUrlBox.Text = p.BaseUrl;
            ApiKeyBox.Text = p.ApiKey;
            ApiModelBox.Text = p.Model;
            ProfileNameBox.Text = p.Name;
            ApplyApiTypeLayout();
        }
        finally
        {
            _suppressDirty = false;
            _loadingProfiles = false;
        }
    }

    private string CurrentFormApiType() => ApiTypeBox.SelectedIndex switch
    {
        1 => "baidu",
        2 => "youdao",
        3 => "google",
        _ => "openai",
    };

    /// <summary>把表单内容写回配置字段（不含 profiles 列表本身）。</summary>
    private void ApplyFormToConfig()
    {
        _config.ApiType = CurrentFormApiType();
        _config.ApiBaseUrl = ApiUrlBox.Text.Trim();
        _config.ApiKey = ApiKeyBox.Text.Trim();
        _config.ApiModel = ApiModelBox.Text.Trim();
    }

    private void OnProfileListSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_loadingProfiles || _suppressDirty) return;
        if (ApiProfileList.SelectedItem is not ApiProfileRow row) return;

        var p = _config.ApiProfiles.FirstOrDefault(x => string.Equals(x.Name, row.Name, StringComparison.Ordinal));
        if (p == null) return;

        // 选中已保存接口：放弃未保存的新建草稿，加载该接口到编辑区
        _creatingNewProfile = false;
        _editingProfileName = p.Name;
        ApiEditorTitle.Text = I18n.Format("Str_P2EditorEditFmt", p.Name);
        LoadProfileIntoForm(p);
    }

    private void OnUseProfileRowClick(object sender, RoutedEventArgs e)
    {
        if (sender is not Button btn || btn.Tag is not ApiProfileRow row) return;
        var p = _config.ApiProfiles.FirstOrDefault(x => string.Equals(x.Name, row.Name, StringComparison.Ordinal));
        if (p == null) return;

        _creatingNewProfile = false;
        _editingProfileName = p.Name;
        LoadProfileIntoForm(p);

        _config.Engine = "api";
        _config.ActiveProfile = p.Name;
        _config.ApiType = p.Type;
        _config.ApiBaseUrl = p.BaseUrl;
        _config.ApiKey = p.ApiKey;
        _config.ApiModel = p.Model;
        _suppressDirty = true;
        try { ApiRadio.IsChecked = true; }
        finally { _suppressDirty = false; }

        _config.Save();
        NotifyMainReload();
        RefreshProfileList(p.Name);
        RefreshModels();

        SetDirty(false);
        SaveHint.Text = I18n.Format("Str_MsgSwitchedApi", p.Name);
        SaveHint.Foreground = new System.Windows.Media.SolidColorBrush(
            System.Windows.Media.Color.FromRgb(0x2E, 0x8B, 0x57));
        _snapshot = _config.Clone();
    }

    private void OnDeleteProfileRowClick(object sender, RoutedEventArgs e)
    {
        if (sender is not Button btn || btn.Tag is not ApiProfileRow row) return;
        var p = _config.ApiProfiles.FirstOrDefault(x => string.Equals(x.Name, row.Name, StringComparison.Ordinal));
        if (p == null) return;

        _config.ApiProfiles.Remove(p);
        if (string.Equals(_config.ActiveProfile, p.Name, StringComparison.Ordinal))
            _config.ActiveProfile = _config.ApiProfiles.FirstOrDefault()?.Name ?? "";

        // 删掉最后一套接口后，顶层 ApiType/ApiKey 仍留着已删除的地址和密钥，
        // 界面显示空白、翻译却还在用旧配置。这里一并清干净。
        if (string.IsNullOrWhiteSpace(_config.ActiveProfile))
        {
            _config.ApiType = "openai";
            _config.ApiBaseUrl = "";
            _config.ApiKey = "";
            _config.ApiModel = "";
        }
        if (string.Equals(_editingProfileName, p.Name, StringComparison.Ordinal))
            _editingProfileName = null;

        _config.Save();
        NotifyMainReload();

        RefreshProfileList();
        if (_config.ApiProfiles.Count > 0)
        {
            var next = _config.ApiProfiles.FirstOrDefault(x => x.Name == _config.ActiveProfile) ?? _config.ApiProfiles[0];
            _editingProfileName = next.Name;
            LoadProfileIntoForm(next);
            RefreshProfileList(next.Name);
        }
        else
        {
            ClearApiEditorForm("");
        }

        SetDirty(false);
        SaveHint.Text = I18n.Format("Str_MsgDeletedProfile", row.Name);
        _snapshot = _config.Clone();
    }

    private void ClearApiEditorForm(string suggestedName)
    {
        _loadingProfiles = true;
        _suppressDirty = true;
        try
        {
            ProfileNameBox.Text = suggestedName;
            ApiTypeBox.SelectedIndex = 0;
            ApiUrlBox.Text = "";
            ApiKeyBox.Text = "";
            ApiModelBox.Text = "";
            ApplyApiTypeLayout();
        }
        finally
        {
            _suppressDirty = false;
            _loadingProfiles = false;
        }
    }

    /// <summary>
    /// 进入新建接口草稿状态：绝不提前写入配置列表或落盘，只有用户填完并点「保存」后才真正加入列表。
    /// </summary>
    private void OnNewProfileClick(object sender, RoutedEventArgs e)
    {
        var n = 1;
        while (_config.ApiProfiles.Any(p => p.Name == I18n.Format("Str_P2NewPrefix", n))) n++;

        _creatingNewProfile = true;
        _editingProfileName = null;

        _loadingProfiles = true;
        ApiProfileList.SelectedItem = null;
        _loadingProfiles = false;

        ClearApiEditorForm(I18n.Format("Str_P2NewPrefix", n));
        ApiEditorTitle.Text = I18n.T("Str_P2EditorNew");
        SaveHint.Text = I18n.T("Str_MsgDraftingProfile");
        SaveHint.Foreground = ThemeManager.Brush(_theme.TextMuted);
        ProfileNameBox.Focus();
        ProfileNameBox.SelectAll();
    }

    private bool _dirty;

    /// <summary>回滚时重新填充控件会触发各种变更事件，这期间不标记为"有改动"。</summary>
    private bool _suppressDirty;

    /// <summary>打开设置页那一刻的配置快照，点取消时回滚到这里。</summary>
    private AppConfig? _snapshot;
    private void SetDirty(bool dirty)
    {
        if (_suppressDirty) return;

        _dirty = dirty;
        SaveButton.IsEnabled = dirty;

        if (dirty)
        {
            SaveHint.Text = I18n.T("Str_MsgUnsaved");
            SaveHint.Foreground = new System.Windows.Media.SolidColorBrush(
                System.Windows.Media.Color.FromRgb(0x8A, 0x8A, 0x93));
        }
        else if (SaveHint.Text == I18n.T("Str_MsgUnsaved"))
        {
            SaveHint.Text = "";
        }
    }

    /// <summary>
    /// 在窗口层挂路由事件，捕获子控件改动。
    /// 注意要按事件源过滤：ListBox 的选中项变化也会冒泡 Selector.SelectionChanged，
    /// 不清掉的话初始化和列表刷新都会被误判成"用户改了设置"。
    /// </summary>
    private void HookDirtyTracking()
    {
        // ComboBox 内部也有个 TextBox，布局测量时会触发 TextChanged；
        // SelectableTextStyle 只读文本框只在我们主动改文字时变化，均需排除，否则滚动或切语言会误判脏标记。
        AddHandler(System.Windows.Controls.TextBox.TextChangedEvent,
            new TextChangedEventHandler((_, e) =>
            {
                if (ReferenceEquals(e.OriginalSource, BlacklistInputBox)) return;
                if (e.OriginalSource is TextBox tb && (tb.IsReadOnly || FindAncestor<ComboBox>(tb) != null)) return;
                SetDirty(true);
            }), true);

        AddHandler(System.Windows.Controls.Primitives.Selector.SelectionChangedEvent,
            new SelectionChangedEventHandler((_, e) =>
            {
                if (e.OriginalSource is ComboBox cb && !ReferenceEquals(cb, ModelSortBox) && !ReferenceEquals(cb, OcrModelSortBox))
                    SetDirty(true);
            }), true);

        AddHandler(System.Windows.Controls.Primitives.ToggleButton.CheckedEvent,
            new RoutedEventHandler((_, e) =>
            {
                if (e.OriginalSource is CheckBox or RadioButton) SetDirty(true);
            }), true);

        AddHandler(System.Windows.Controls.Primitives.ToggleButton.UncheckedEvent,
            new RoutedEventHandler((_, e) =>
            {
                if (e.OriginalSource is CheckBox or RadioButton) SetDirty(true);
            }), true);

        // 滑块：滚轮经过、布局重算都会改 Value，只有用户按住拖动才是真的想改。
        AddHandler(System.Windows.Controls.Primitives.RangeBase.ValueChangedEvent,
            new RoutedPropertyChangedEventHandler<double>((_, e) =>
            {
                if (e.OriginalSource is Slider
                    && System.Windows.Input.Mouse.LeftButton == System.Windows.Input.MouseButtonState.Pressed)
                {
                    SetDirty(true);
                }
            }), true);
    }

    private static IEnumerable<UIElement> FindAllScrollWheelSensitive(DependencyObject root)
    {
        var count = System.Windows.Media.VisualTreeHelper.GetChildrenCount(root);
        for (var i = 0; i < count; i++)
        {
            var child = System.Windows.Media.VisualTreeHelper.GetChild(root, i);

            if (child is ComboBox or Slider)
                yield return (UIElement)child;

            foreach (var nested in FindAllScrollWheelSensitive(child))
                yield return nested;
        }
    }

    /// <summary>
    /// 下拉框（收起时）和滑块都会响应滚轮改值，用户只是想翻页却把设置改了。
    /// 收起时截住并转给平滑滚动；展开时若滚轮在下拉菜单内则放行，否则先收起下拉菜单再翻页（避免下拉悬浮框脱离原框）。
    /// </summary>
    private void OnComboWheel(object sender, System.Windows.Input.MouseWheelEventArgs e)
    {
        if (sender is ComboBox cb && cb.IsDropDownOpen)
        {
            var popup = cb.Template?.FindName("PART_Popup", cb) as System.Windows.Controls.Primitives.Popup;
            if (UiQualityHelper.IsDescendantOf(e.OriginalSource as DependencyObject, popup?.Child)
                || UiQualityHelper.IsCursorPhysicallyInside(popup?.Child as FrameworkElement))
            {
                var pair = EnsureComboPopupScroller(cb);
                if (pair != null && pair.Value.ScrollViewer.ScrollableHeight > 0.5)
                    pair.Value.Controller.ScrollBy(-e.Delta * 0.78);
                e.Handled = true;
                return;
            }

            if (UiQualityHelper.IsCursorPhysicallyInside(cb))
            {
                e.Handled = true;
                return;
            }

            cb.IsDropDownOpen = false;
        }

        e.Handled = true;
        _smoothScroll?.ScrollBy(-e.Delta * 1.05);
    }

    private static T? FindAncestor<T>(DependencyObject? node) where T : DependencyObject
    {
        while (node != null)
        {
            if (node is T match) return match;

            DependencyObject? parent;
            try
            {
                parent = System.Windows.Media.VisualTreeHelper.GetParent(node);
            }
            catch
            {
                parent = null;
            }

            if (parent == null && node is System.Windows.FrameworkContentElement fce)
                parent = fce.Parent;

            if (parent == null && node is System.Windows.ContentElement ce)
                parent = System.Windows.ContentOperations.GetParent(ce);

            node = parent;
        }

        return null;
    }

    private void LoadUi()
    {
        LocalRadio.IsChecked = !string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase);
        ApiRadio.IsChecked = string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase);

        ApiTypeBox.SelectedIndex = string.Equals(_config.ApiType, "baidu", StringComparison.OrdinalIgnoreCase) ? 1
            : string.Equals(_config.ApiType, "youdao", StringComparison.OrdinalIgnoreCase) ? 2
            : string.Equals(_config.ApiType, "google", StringComparison.OrdinalIgnoreCase) ? 3
            : 0;
        ApiUrlBox.Text = _config.ApiBaseUrl;
        ApiKeyBox.Text = _config.ApiKey;
        ApiModelBox.Text = _config.ApiModel;

        // 老版本只存了一组配置，第一次运行时把它转成一条 profile
        if (_config.ApiProfiles.Count == 0 &&
            (!string.IsNullOrWhiteSpace(_config.ApiBaseUrl) || !string.IsNullOrWhiteSpace(_config.ApiKey)))
        {
            var defName = I18n.T("Str_P2DefaultProfileName");
            _config.ApiProfiles.Add(new ApiProfile
            {
                Name = defName,
                Type = _config.ApiType,
                BaseUrl = _config.ApiBaseUrl,
                ApiKey = _config.ApiKey,
                Model = _config.ApiModel,
            });
            _config.ActiveProfile = defName;
            _config.Save();
        }

        _creatingNewProfile = false;
        if (_config.ApiProfiles.Count > 0)
        {
            var initial = _config.ApiProfiles.FirstOrDefault(p => p.Name == _config.ActiveProfile)
                          ?? _config.ApiProfiles[0];
            _editingProfileName = initial.Name;
            LoadProfileIntoForm(initial);
            RefreshProfileList(initial.Name);
        }
        else
        {
            _editingProfileName = null;
            RefreshProfileList();
            ApplyApiTypeLayout();
        }

        // 语音朗读
        TtsEnabledBox.IsChecked = _config.TtsEnabled;

        var voices = SpeechService.GetSystemVoices();
        var zhVoiceNames = voices.Where(v => v.Language.StartsWith("zh", StringComparison.OrdinalIgnoreCase))
                                 .Select(v => v.Name).ToList();
        var enVoiceNames = voices.Where(v => v.Language.StartsWith("en", StringComparison.OrdinalIgnoreCase))
                                 .Select(v => v.Name).ToList();

        TtsVoiceZhBox.ItemsSource = zhVoiceNames;
        TtsVoiceZhBox.SelectedItem = zhVoiceNames.FirstOrDefault(n => n == _config.TtsVoiceZh)
                                     ?? zhVoiceNames.FirstOrDefault();

        TtsVoiceEnBox.ItemsSource = enVoiceNames;
        TtsVoiceEnBox.SelectedItem = enVoiceNames.FirstOrDefault(n => n == _config.TtsVoiceEn)
                                     ?? enVoiceNames.FirstOrDefault();

        if (zhVoiceNames.Count == 0)
        {
            TtsHint.Text = I18n.T("Str_P5TtsNoZh");
            TtsHint.Visibility = Visibility.Visible;
            TtsVoiceZhBox.IsEnabled = false;
        }
        else
        {
            TtsHint.Text = "";
            TtsHint.Visibility = Visibility.Collapsed;
            TtsVoiceZhBox.IsEnabled = true;
        }

        TtsRateSlider.Value = Math.Clamp(_config.TtsRatePercent, -50, 100);
        UpdateTtsRateLabel();

        // 关于与更新
        VersionText.Text = UpdateService.IsLiteBuild
            ? I18n.Format("Str_P5VerLiteFmt", UpdateService.CurrentVersion)
            : UpdateService.CurrentVersion;
        ShowSettingsOnStartupBox.IsChecked = _config.ShowSettingsOnStartup;

        if (UpdateService.HasPendingUpdate())
        {
            _updateDownloaded = true;
            CheckUpdateButton.Content = I18n.T("Str_BtnRestartUpdate");
            UpdateHint.Text = I18n.T("Str_UpdatePendingHint");
        }
        else
        {
            _updateDownloaded = false;
            CheckUpdateButton.Content = I18n.T("Str_TrayCheckUpdate");
            UpdateHint.Text = "";
        }

        HotkeyBox.Text = _config.Hotkey;
        OcrHotkeyBox.Text = _config.OcrHotkey;
        ReplaceHotkeyBox.Text = string.IsNullOrWhiteSpace(_config.ReplaceHotkey) ? "Alt+R" : _config.ReplaceHotkey;
        DoubleCtrlCBox.IsChecked = _config.DoubleCtrlCEnabled;
        SmartJoinLinesBox.IsChecked = _config.SmartJoinLines;
        WordDictBox.IsChecked = _config.WordDictEnabled;
        HistoryEnabledBox.IsChecked = _config.HistoryEnabled;

        ThemeBox.SelectedIndex = string.Equals(_config.Theme, "light", StringComparison.OrdinalIgnoreCase) ? 1
            : string.Equals(_config.Theme, "dark", StringComparison.OrdinalIgnoreCase) ? 2
            : 0;
        ApplyTheme(_config.Theme);

        var uiIdx = Array.FindIndex(UiLanguageKeys, k => string.Equals(k, _config.UiLanguage, StringComparison.OrdinalIgnoreCase));
        UiLanguageBox.SelectedIndex = uiIdx >= 0 ? uiIdx : 0;

        var langIdx = Array.IndexOf(Languages, _config.TargetLanguage);
        LanguageBox.SelectedIndex = langIdx >= 0 ? langIdx : 0;

        var idx = Array.FindIndex(GrabModes, g => g.Value == _config.GrabMode);
        GrabModeBox.SelectedIndex = idx >= 0 ? idx : 0;

        AutoDirectionBox.IsChecked = _config.AutoDirection;

        GpuRadio.IsChecked = _config.UseGpu;
        CpuRadio.IsChecked = !_config.UseGpu;

        AutoStartBox.IsChecked = AutoStartService.IsEnabled();
        PrewarmModelBox.IsChecked = _config.PrewarmModel;
        EngineVariantBox.SelectedIndex = string.Equals(_config.EngineVariant, "cpu", StringComparison.OrdinalIgnoreCase) ? 1 : 0;
        ApplyEngineVariantState();

        // 翻译模型卸载策略
        TranslateUnloadBox.SelectedIndex = ResolveTranslateUnloadIndex(_config.UnloadPolicy, _config.UnloadMinutes);

        // 离线 OCR 设置
        var ocrModeIdx = Array.FindIndex(OcrModes, m => string.Equals(m.Value, _config.OcrEngineMode, StringComparison.OrdinalIgnoreCase));
        OcrEngineModeBox.SelectedIndex = ocrModeIdx >= 0 ? ocrModeIdx : 0;

        var idleIdx = Array.FindIndex(OcrIdleOptions, o => o.Seconds == _config.OcrIdleUnloadSeconds);
        OcrIdleSecondsBox.SelectedIndex = idleIdx >= 0 ? idleIdx : 4; // 默认 30 秒

        OcrUseClsBox.IsChecked = _config.OcrUseCls;
        UpdatePrewarmPolicyState();

        // 模型列表与 OCR 模型列表排序方式
        var sortIdx = Array.FindIndex(ModelSortOptions, o => string.Equals(o.Key, _config.ModelSortOrder, StringComparison.OrdinalIgnoreCase));
        ModelSortBox.SelectedIndex = sortIdx >= 0 ? sortIdx : 0;

        var ocrSortIdx = Array.FindIndex(ModelSortOptions, o => string.Equals(o.Key, _config.OcrModelSortOrder, StringComparison.OrdinalIgnoreCase));
        OcrModelSortBox.SelectedIndex = ocrSortIdx >= 0 ? ocrSortIdx : 0;

        OpacitySlider.Value = Math.Clamp(_config.PopupOpacity, 0.3, 1.0);
        OpacityLabel.Text = $"{OpacitySlider.Value * 100:F0}%";

        var fontScale = Math.Clamp(_config.UiFontScale <= 0 ? 1.0 : _config.UiFontScale, 0.85, 1.35);
        FontScaleSlider.Value = fontScale;
        FontScaleLabel.Text = $"{fontScale * 100:F0}%";
        ThemeManager.ApplyFontScale(Resources, fontScale);
        ApplySixItemDropdownHeights(fontScale);

        var popW = _config.PopupWidth < 460 ? 580 : Math.Clamp(_config.PopupWidth, 460, 840);
        PopupWidthSlider.Value = popW;
        PopupWidthLabel.Text = $"{popW:F0} px";

        var srcH = _config.PopupSourceMaxHeight <= 0 ? 96 : Math.Clamp(_config.PopupSourceMaxHeight, 60, 240);
        PopupSourceHeightSlider.Value = srcH;
        PopupSourceHeightLabel.Text = $"{srcH:F0} px";

        var resH = _config.PopupResultMaxHeight <= 0 ? 400 : Math.Clamp(_config.PopupResultMaxHeight, 220, 680);
        PopupResultHeightSlider.Value = resH;
        PopupResultHeightLabel.Text = $"{resH:F0} px";

        IconStyleBox.SelectedIndex = Math.Clamp(_config.TrayIconStyle - 1, 0, 3);
        ApplyBrandIcon(_config.TrayIconStyle);

        AutoClosePopupBox.IsChecked = _config.PopupAutoClose;
        AutoCloseSecondsBox.Text = _config.PopupAutoCloseSeconds.ToString();
        AutoCloseHoverBox.IsChecked = _config.PopupAutoClosePauseOnHover;
        TimedCloseBox.IsChecked = _config.PopupTimedCloseEnabled;
        TimedCloseSecondsBox.Text = _config.PopupTimedCloseSeconds.ToString();
        PopupIsolateBox.IsChecked = _config.PopupIsolateProcess;
        ApplyAutoCloseState();

        // 免打扰与黑名单
        DndGameBox.IsChecked = _config.DndFullscreenGame;
        DndVideoBox.IsChecked = _config.DndFullscreenVideo;
        DndBlacklistEnabledBox.IsChecked = _config.DndBlacklistEnabled;
        _blacklist.Clear();
        if (_config.DndBlacklistProcesses != null)
        {
            foreach (var p in _config.DndBlacklistProcesses)
            {
                var norm = DndService.NormalizeProcessName(p);
                if (!string.IsNullOrEmpty(norm) && !_blacklist.Any(x => string.Equals(x, norm, StringComparison.OrdinalIgnoreCase)))
                    _blacklist.Add(norm);
            }
        }
        RenderBlacklistTags();
        RefreshRunningApps();

        // 常用语言
        _langOptions.Clear();
        foreach (var lang in Languages)
        {
            _langOptions.Add(new LangOption
            {
                Name = lang,
                DisplayName = I18n.LangDisplayName(lang),
                IsSelected = _config.QuickLanguages.Contains(lang),
            });
        }
        LangCheckList.ItemsSource = null;
        LangCheckList.ItemsSource = _langOptions;
    }

    private async void CheckEngineAsync()
    {
        if (!_engine.EngineReady)
        {
            EngineStatus.Text = I18n.Format("Str_EngineMissing", _engine.EngineDir);
            EngineStatus.Foreground = System.Windows.Media.Brushes.Firebrick;
            return;
        }

        // 每次都重新检测：引擎版本（gpu/cpu）切换后 GPU 能力会变（底层按引擎目录和文件版本缓存）。
        EngineStatus.Text = I18n.T("Str_EngineProbingGpu");
        var probe = await Task.Run(() => EngineManager.DetectGpuInfo(_engine.EngineDir));
        _lastGpuProbe = probe;
        _gpuOk = probe.Ok;
        ApplyGpuProbeToUi(probe.Ok, probe.Backend, probe.DeviceName);
    }

    private void UpdateEngineStatusText()
    {
        if (!_engine.EngineReady)
        {
            EngineStatus.Text = I18n.Format("Str_EngineMissing", _engine.EngineDir);
            EngineStatus.Foreground = System.Windows.Media.Brushes.Firebrick;
            return;
        }
        if (_lastGpuProbe is { } probe)
            ApplyGpuProbeToUi(probe.Ok, probe.Backend, probe.DeviceName);
    }

    private void ApplyGpuProbeToUi(bool gpuOk, string backend, string deviceName)
    {
        _gpuOk = gpuOk;
        // 只有一套引擎时不提供切换；引擎没有可用 GPU 时不提供设备选择
        var (hasGpuEngine, hasCpuEngine) = EngineManager.DetectVariants(_engine.BaseDir);
        var canSwitch = hasGpuEngine && hasCpuEngine;
        EngineVariantPanel.Visibility = canSwitch ? Visibility.Visible : Visibility.Collapsed;

        // GPU 能力决定设备选择是否可见：不管之前是什么状态，都按当前结果重设，
        // 避免「切到 CPU 引擎隐藏了设备选择、切回 GPU 引擎却不恢复」的问题。
        DevicePanel.Visibility = _gpuOk ? Visibility.Visible : Visibility.Collapsed;
        GpuRadio.IsEnabled = _gpuOk;
        if (!_gpuOk)
        {
            // 这是程序自己切回 CPU，不是用户改动：不要因此把设置页标成“有未保存的修改”。
            var prev = _suppressDirty;
            _suppressDirty = true;
            try
            {
                CpuRadio.IsChecked = true;
            }
            finally { _suppressDirty = prev; }
        }

        // 纯 CPU 精简版：引擎目录里本来就没有 GPU 后端，不是"检测不到显卡"
        if (!_gpuOk && !EngineManager.HasGpuBackend(_engine.EngineDir))
        {
            EngineStatus.Text = I18n.Format("Str_EngineReadyCpuOnly", _engine.ModelsDir);
            EngineStatus.Foreground = System.Windows.Media.Brushes.SeaGreen;
            return;
        }

        if (_gpuOk)
        {
            var gpuLabel = string.IsNullOrWhiteSpace(deviceName)
                ? $"{backend} GPU"
                : $"{backend} GPU: {deviceName}";
            EngineStatus.Text = I18n.Format("Str_EngineReadyGpu", gpuLabel, _engine.ModelsDir);
            EngineStatus.Foreground = System.Windows.Media.Brushes.SeaGreen;
        }
        else
        {
            EngineStatus.Text = I18n.Format("Str_EngineFallbackCpu", backend, _engine.ModelsDir);
            EngineStatus.Foreground = System.Windows.Media.Brushes.DarkOrange;
        }
    }

    private static int ResolveTranslateUnloadIndex(string? policy, double minutes)
    {
        if (string.Equals(policy, "onPopupClose", StringComparison.OrdinalIgnoreCase)) return 0;
        if (string.Equals(policy, "afterMinutes", StringComparison.OrdinalIgnoreCase))
        {
            var clamped = Math.Clamp(minutes <= 0 ? 5.0 : minutes, 0.5, 10.0);
            var bestIdx = 5;
            var bestDiff = double.MaxValue;
            for (var i = 1; i <= 6; i++)
            {
                var diff = Math.Abs(TranslateUnloadOptions[i].Minutes - clamped);
                if (diff < bestDiff)
                {
                    bestDiff = diff;
                    bestIdx = i;
                }
            }
            return bestIdx;
        }
        return TranslateUnloadOptions.Length - 1;
    }

    private static IEnumerable<T> SortModelItems<T>(
        IEnumerable<T> items, string? sortOrder, Func<T, long> getSize, Func<T, string> getName) =>
        (sortOrder?.ToLowerInvariant()) switch
        {
            "size_asc" => items.OrderBy(getSize).ThenBy(getName, StringComparer.OrdinalIgnoreCase),
            "name_asc" => items.OrderBy(getName, StringComparer.OrdinalIgnoreCase),
            "name_desc" => items.OrderByDescending(getName, StringComparer.OrdinalIgnoreCase),
            _ => items.OrderByDescending(getSize).ThenBy(getName, StringComparer.OrdinalIgnoreCase),
        };

    private void OnModelSortChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!IsLoaded || _suppressDirty || ModelSortBox.SelectedIndex < 0 || ModelSortBox.SelectedIndex >= ModelSortOptions.Length) return;
        var key = ModelSortOptions[ModelSortBox.SelectedIndex].Key;
        if (string.Equals(_config.ModelSortOrder, key, StringComparison.OrdinalIgnoreCase)) return;

        _config.ModelSortOrder = key;
        if (_snapshot != null) _snapshot.ModelSortOrder = key;
        AppConfig.Update(c => c.ModelSortOrder = key);
        NotifyMainReload();
        RefreshModels();
    }

    private void OnOcrModelSortChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!IsLoaded || _suppressDirty || OcrModelSortBox.SelectedIndex < 0 || OcrModelSortBox.SelectedIndex >= ModelSortOptions.Length) return;
        var key = ModelSortOptions[OcrModelSortBox.SelectedIndex].Key;
        if (string.Equals(_config.OcrModelSortOrder, key, StringComparison.OrdinalIgnoreCase)) return;

        _config.OcrModelSortOrder = key;
        if (_snapshot != null) _snapshot.OcrModelSortOrder = key;
        AppConfig.Update(c => c.OcrModelSortOrder = key);
        NotifyMainReload();
        RefreshOcrModels();
    }

    private void RefreshModels(string? highlight = null)
    {
        var current = highlight ?? _config.SelectedModel;
        var models = SortModelItems(
            _engine.ScanModels(_config.CustomModelPaths, _config.CustomVisionModels),
            _config.ModelSortOrder,
            m => m.SizeBytes,
            m => m.DisplayName).ToList();
        var isLocal = !string.Equals(_config.Engine, "api", StringComparison.OrdinalIgnoreCase);

        _rows.Clear();
        foreach (var m in models)
        {
            var isCurrent = string.Equals(m.DisplayName, current, StringComparison.OrdinalIgnoreCase);
            var isActive = isLocal && isCurrent;

            var badge = isActive ? I18n.T("Str_BadgeInUse") : "";

            var visionTag = m.HasVision
                ? " · " + I18n.Format("Str_ModelVisionTagFmt", m.MmprojFileName)
                : "";

            var note = (m.DisplayName.Contains("2Bit", StringComparison.OrdinalIgnoreCase)
                        || m.DisplayName.Contains("1.25", StringComparison.OrdinalIgnoreCase))
                ? I18n.T("Str_ModelNoteTencent")
                : "";

            var loc = m.IsCustomPath
                ? I18n.Format("Str_ModelExternalTag", Path.GetDirectoryName(m.FilePath) ?? "")
                : "";

            _rows.Add(new ModelRow
            {
                DisplayName = m.DisplayName,
                Subtitle = $"{m.SizeText} · {m.Quant}{visionTag}{loc}{note}",
                Badge = badge,
                BadgeVisibility = isActive ? Visibility.Visible : Visibility.Collapsed,
                RemoveVisibility = m.IsCustomPath ? Visibility.Visible : Visibility.Collapsed,
                UseVisibility = Visibility.Visible,
                UseText = isActive ? I18n.T("Str_BtnInUse") : I18n.T("Str_BtnUse"),
                UseEnabled = !isActive,
                IsCustomPath = m.IsCustomPath,
                FilePath = m.FilePath,
                MmprojPath = m.MmprojPath ?? "",
            });
        }

        if (_rows.Count == 0)
        {
            _rows.Add(new ModelRow
            {
                DisplayName = I18n.T("Str_ModelEmptyTitle"),
                Subtitle = I18n.T("Str_ModelEmptySub"),
                UseVisibility = Visibility.Collapsed,
            });
        }

        UpdateOcrAvailabilityState();
    }

    private void OnRefreshClick(object sender, RoutedEventArgs e)
    {
        RefreshModels();
        SaveHint.Text = I18n.Format("Str_MsgModelsScannedFmt", _engine.ScanModels(_config.CustomModelPaths, _config.CustomVisionModels).Count);
    }

    private void OnAddModelMenuClick(object sender, RoutedEventArgs e)
    {
        if (sender is not Button btn) return;
        var menu = new ContextMenu
        {
            Style = (Style)FindResource("ModernContextMenu"),
            PlacementTarget = btn,
            Placement = System.Windows.Controls.Primitives.PlacementMode.Bottom,
        };

        var textItem = new MenuItem { Header = I18n.T("Str_MenuAddTextModel") };
        textItem.Click += OnAddCustomModelClick;
        var visionItem = new MenuItem { Header = I18n.T("Str_MenuAddVisionModel") };
        visionItem.Click += OnAddCustomVisionModelClick;

        menu.Items.Add(textItem);
        menu.Items.Add(visionItem);
        menu.IsOpen = true;
    }

    /// <summary>手动选择视觉大模型主文件 (.gguf) 与对应的 mmproj*.gguf 配对添加到本地模型列表。</summary>
    private void OnAddCustomVisionModelClick(object sender, RoutedEventArgs e)
    {
        var mainDlg = new Microsoft.Win32.OpenFileDialog
        {
            Title = I18n.T("Str_DlgSelectVlmMainTitle"),
            Filter = I18n.T("Str_DlgSelectGgufFilter"),
            Multiselect = false,
            CheckFileExists = true,
        };
        if (mainDlg.ShowDialog(this) != true || string.IsNullOrWhiteSpace(mainDlg.FileName)) return;

        var mainPath = Path.GetFullPath(mainDlg.FileName);
        if (EngineManager.IsMmprojFile(mainPath))
        {
            SaveHint.Text = I18n.T("Str_MsgMainNotMmproj");
            SaveHint.Foreground = new System.Windows.Media.SolidColorBrush(System.Windows.Media.Color.FromRgb(0xC0, 0x39, 0x2B));
            return;
        }
        var mainCheck = EngineManager.ValidateGgufHeader(mainPath);
        if (!mainCheck.Ok)
        {
            SaveHint.Text = I18n.Format("Str_MsgAddFailFmt", mainCheck.Reason);
            SaveHint.Foreground = new System.Windows.Media.SolidColorBrush(System.Windows.Media.Color.FromRgb(0xC0, 0x39, 0x2B));
            return;
        }

        var dir = Path.GetDirectoryName(mainPath) ?? "";
        var candidates = EngineManager.FindMmprojCandidates(dir);
        var autoMatch = EngineManager.FindBestMatchingMmproj(mainPath, candidates, allowSinglePairFallback: candidates.Count == 1);

        var mmDlg = new Microsoft.Win32.OpenFileDialog
        {
            Title = I18n.T("Str_DlgSelectVlmMmprojTitle"),
            Filter = I18n.T("Str_DlgSelectMmprojFilter"),
            InitialDirectory = dir,
            FileName = autoMatch != null ? Path.GetFileName(autoMatch) : "",
            Multiselect = false,
            CheckFileExists = true,
        };
        if (mmDlg.ShowDialog(this) != true || string.IsNullOrWhiteSpace(mmDlg.FileName)) return;
        var mmprojPath = Path.GetFullPath(mmDlg.FileName);

        var mmCheck = EngineManager.ValidateGgufHeader(mmprojPath);
        if (!mmCheck.Ok)
        {
            SaveHint.Text = I18n.Format("Str_MsgAddFailFmt", mmCheck.Reason);
            SaveHint.Foreground = new System.Windows.Media.SolidColorBrush(System.Windows.Media.Color.FromRgb(0xC0, 0x39, 0x2B));
            return;
        }
        if (!EngineManager.IsCompatibleMmproj(mainPath, mmprojPath, out var compatErr))
        {
            SaveHint.Text = I18n.Format("Str_MsgMmprojIncompatibleFmt", compatErr ?? "");
            SaveHint.Foreground = new System.Windows.Media.SolidColorBrush(System.Windows.Media.Color.FromRgb(0xC0, 0x39, 0x2B));
            return;
        }

        var display = Path.GetFileNameWithoutExtension(mainPath);
        var existingIdx = _config.CustomVisionModels.FindIndex(v =>
            string.Equals(Path.GetFullPath(v.ModelPath), mainPath, StringComparison.OrdinalIgnoreCase));

        var entry = new VisionModelEntry
        {
            ModelPath = mainPath,
            MmprojPath = mmprojPath,
            DisplayName = display,
        };
        if (existingIdx >= 0) _config.CustomVisionModels[existingIdx] = entry;
        else _config.CustomVisionModels.Add(entry);

        // 若同一主模型曾在纯文本列表里，移除重复项以免列表中重复显示
        _config.CustomModelPaths.RemoveAll(p => string.Equals(Path.GetFullPath(p), mainPath, StringComparison.OrdinalIgnoreCase));

        AppConfig.Update(c =>
        {
            c.CustomModelPaths = new List<string>(_config.CustomModelPaths);
            c.CustomVisionModels = _config.CustomVisionModels.Select(v => v.Clone()).ToList();
        });
        NotifyMainReload();
        RefreshModels();
        _snapshot = _config.Clone();

        SaveHint.Text = I18n.Format("Str_MsgVlmAddedPairFmt", display, Path.GetFileName(mmprojPath));
        SaveHint.Foreground = new System.Windows.Media.SolidColorBrush(System.Windows.Media.Color.FromRgb(0x2E, 0x8B, 0x57));
    }

    /// <summary>手动选择电脑内任意位置的 .gguf 模型文件，加入自定义模型列表（不复制、不移动原文件）。</summary>
    private void OnAddCustomModelClick(object sender, RoutedEventArgs e)
    {
        var dlg = new Microsoft.Win32.OpenFileDialog
        {
            Title = I18n.T("Str_DlgSelectGgufTitle"),
            Filter = I18n.T("Str_DlgSelectGgufFilter"),
            Multiselect = true,
            CheckFileExists = true,
        };
        if (dlg.ShowDialog(this) != true || dlg.FileNames.Length == 0) return;

        var added = 0;
        string? lastErr = null;
        var modelsDirFull = Path.GetFullPath(_engine.ModelsDir).TrimEnd(Path.DirectorySeparatorChar) + Path.DirectorySeparatorChar;

        foreach (var raw in dlg.FileNames)
        {
            var full = Path.GetFullPath(raw);
            if (EngineManager.IsMmprojFile(full))
            {
                lastErr = $"{Path.GetFileName(full)}: {I18n.T("Str_MsgMmprojNotTranslateModel")}";
                continue;
            }
            var check = EngineManager.ValidateGgufHeader(full);
            if (!check.Ok)
            {
                lastErr = $"{Path.GetFileName(full)}: {check.Reason}";
                continue;
            }

            // 已经在默认 models 目录下的无需重复添加
            if (full.StartsWith(modelsDirFull, StringComparison.OrdinalIgnoreCase))
            {
                added++;
                continue;
            }

            if (!_config.CustomModelPaths.Any(p => string.Equals(Path.GetFullPath(p), full, StringComparison.OrdinalIgnoreCase)))
            {
                _config.CustomModelPaths.Add(full);
                added++;
            }
        }

        if (added > 0)
        {
            AppConfig.Update(c => c.CustomModelPaths = new List<string>(_config.CustomModelPaths));
            NotifyMainReload();
            RefreshModels();
            _snapshot = _config.Clone();
            SaveHint.Text = lastErr == null
                ? I18n.Format("Str_MsgModelAddedFmt", added)
                : I18n.Format("Str_MsgModelAddedPartialFmt", added, lastErr);
            SaveHint.Foreground = new System.Windows.Media.SolidColorBrush(
                System.Windows.Media.Color.FromRgb(0x2E, 0x8B, 0x57));
        }
        else if (lastErr != null)
        {
            SaveHint.Text = I18n.Format("Str_MsgAddFailFmt", lastErr);
            SaveHint.Foreground = new System.Windows.Media.SolidColorBrush(
                System.Windows.Media.Color.FromRgb(0xC0, 0x39, 0x2B));
        }
        else
        {
            SaveHint.Text = I18n.T("Str_MsgModelAlreadyListed");
        }
    }

    /// <summary>按需扫描常见模型目录（LM Studio / GPT4All / 下载文件夹 / 缓存），零常驻占用。</summary>
    private async void OnAutoScanModelsClick(object sender, RoutedEventArgs e)
    {
        AutoScanModelsButton.IsEnabled = false;
        SaveHint.Text = I18n.T("Str_MsgScanningModels");
        try
        {
            var modelsDir = _engine.ModelsDir;
            var existing = _config.CustomModelPaths
                .Concat(_config.CustomVisionModels.Select(v => v.ModelPath))
                .ToList();
            var found = await Task.Run(() => EngineManager.DiscoverCommonModels(modelsDir, existing));

            if (found.Count == 0)
            {
                SaveHint.Text = I18n.T("Str_MsgScanModelsNone");
                SaveHint.Foreground = ThemeManager.Brush(_theme.TextMuted);
                return;
            }

            foreach (var p in found)
            {
                var full = Path.GetFullPath(p);
                var mmCandidates = EngineManager.FindMmprojCandidates(Path.GetDirectoryName(full) ?? "");
                if (mmCandidates.Count == 1)
                {
                    if (!_config.CustomVisionModels.Any(x => string.Equals(Path.GetFullPath(x.ModelPath), full, StringComparison.OrdinalIgnoreCase)))
                    {
                        _config.CustomVisionModels.Add(new VisionModelEntry
                        {
                            ModelPath = full,
                            MmprojPath = mmCandidates[0],
                            DisplayName = Path.GetFileNameWithoutExtension(full),
                        });
                    }
                }
                else if (!_config.CustomModelPaths.Any(x => string.Equals(Path.GetFullPath(x), full, StringComparison.OrdinalIgnoreCase)))
                {
                    _config.CustomModelPaths.Add(full);
                }
            }

            AppConfig.Update(c =>
            {
                c.CustomModelPaths = new List<string>(_config.CustomModelPaths);
                c.CustomVisionModels = _config.CustomVisionModels.Select(v => v.Clone()).ToList();
            });
            NotifyMainReload();
            RefreshModels();
            _snapshot = _config.Clone();

            SaveHint.Text = I18n.Format("Str_MsgScanModelsOkFmt", found.Count);
            SaveHint.Foreground = new System.Windows.Media.SolidColorBrush(
                System.Windows.Media.Color.FromRgb(0x2E, 0x8B, 0x57));
        }
        catch (Exception ex)
        {
            SaveHint.Text = I18n.Format("Str_MsgScanErrFmt", ex.Message);
        }
        finally
        {
            AutoScanModelsButton.IsEnabled = true;
        }
    }

    /// <summary>仅从自定义列表中移除外部模型记录，不删除硬盘上的模型文件。</summary>
    private void OnRemoveCustomModelClick(object sender, RoutedEventArgs e)
    {
        if (sender is not Button btn || btn.Tag is not ModelRow row || !row.IsCustomPath) return;

        var removed = _config.CustomModelPaths.RemoveAll(p =>
            string.Equals(Path.GetFullPath(p), Path.GetFullPath(row.FilePath), StringComparison.OrdinalIgnoreCase));
        removed += _config.CustomVisionModels.RemoveAll(v =>
            string.Equals(Path.GetFullPath(v.ModelPath), Path.GetFullPath(row.FilePath), StringComparison.OrdinalIgnoreCase));
        if (removed > 0)
        {
            AppConfig.Update(c =>
            {
                c.CustomModelPaths = new List<string>(_config.CustomModelPaths);
                c.CustomVisionModels = _config.CustomVisionModels.Select(v => v.Clone()).ToList();
            });
            NotifyMainReload();
            RefreshModels();
            _snapshot = _config.Clone();
            SaveHint.Text = I18n.Format("Str_MsgRemovedModelFmt", row.DisplayName);
        }
    }

    private void OnOpenModelsFolder(object sender, RoutedEventArgs e)
    {
        try
        {
            Directory.CreateDirectory(_engine.ModelsDir);
            Process.Start(new ProcessStartInfo("explorer.exe", $"\"{_engine.ModelsDir}\"") { UseShellExecute = true });
        }
        catch (Exception ex)
        {
            SaveHint.Text = I18n.Format("Str_MsgOpenDirFailFmt", ex.Message);
        }
    }

    private void OnUseModelClick(object sender, RoutedEventArgs e)
    {
        if (sender is not Button btn || btn.Tag is not ModelRow row) return;
        if (string.IsNullOrEmpty(row.FilePath)) return;

        var prevSuppress = _suppressDirty;
        _suppressDirty = true;
        try
        {
            _config.SelectedModel = row.DisplayName;
            _config.Engine = "local";
            LocalRadio.IsChecked = true;
        }
        finally
        {
            _suppressDirty = prevSuppress;
        }

        AppConfig.Update(c =>
        {
            c.SelectedModel = row.DisplayName;
            c.Engine = "local";
        });
        if (_snapshot != null)
        {
            _snapshot.SelectedModel = row.DisplayName;
            _snapshot.Engine = "local";
        }

        if (_childMode)
        {
            NotifyMainReload();
        }
        else
        {
            if (row.IsVision) _ = OfflineOcrClient.ShutdownWorkerAsync();
            if (_engine.IsRunning
                && (!string.Equals(_engine.LoadedModelPath ?? "", row.FilePath, StringComparison.OrdinalIgnoreCase)
                    || !string.Equals(_engine.LoadedMmprojPath ?? "", row.MmprojPath ?? "", StringComparison.OrdinalIgnoreCase)))
            {
                _engine.Unload();
            }
        }

        RefreshModels(row.DisplayName);
        RefreshProfileList(_editingProfileName);
        SaveHint.Text = I18n.Format("Str_MsgModelSwitchedFmt", row.DisplayName);
        SaveHint.Foreground = new System.Windows.Media.SolidColorBrush(
            System.Windows.Media.Color.FromRgb(0x2E, 0x8B, 0x57));
    }

    private void OnEngineChanged(object sender, RoutedEventArgs e)
    {
        if (!IsLoaded || _suppressDirty) return;
        _config.Engine = ApiRadio.IsChecked == true ? "api" : "local";
        RefreshModels();
        RefreshProfileList(_editingProfileName);
    }

    private void OnOpacityChanged(object sender, RoutedPropertyChangedEventArgs<double> e)
    {
        if (OpacityLabel != null)
            OpacityLabel.Text = $"{e.NewValue * 100:F0}%";
        if (IsLoaded && !_suppressDirty)
            BroadcastThemePreview(SelectedThemeValue(), e.NewValue);
    }

    private void OnIconStyleChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!IsLoaded || _suppressDirty || IconStyleBox.SelectedIndex < 0) return;
        ApplyBrandIcon(IconStyleBox.SelectedIndex + 1);
    }

    private void ApplyBrandIcon(int style)
    {
        UiQualityHelper.ApplyWindowIcon(this, style);
        var bmp = UiQualityHelper.LoadBrandIconBitmap(style, 64);
        if (bmp != null) BrandLogoImage.Source = bmp;
    }

    private void ApplySixItemDropdownHeights(double fontScale)
    {
        // 每个 ComboBoxItem: UiFont 行高(~16.7 * fontScale) + 内外边距(~16) -> 6 项约 206px;
        // 外层 Border 上下内边距+边框=10px。
        var dropHeight = Math.Round(6.0 * (16.7 * fontScale + 16.0) + 10.0);
        if (UiLanguageBox != null) UiLanguageBox.MaxDropDownHeight = dropHeight;
        if (LanguageBox != null) LanguageBox.MaxDropDownHeight = dropHeight;
        if (TranslateUnloadBox != null) TranslateUnloadBox.MaxDropDownHeight = dropHeight;
        if (OcrIdleSecondsBox != null) OcrIdleSecondsBox.MaxDropDownHeight = dropHeight;
        if (TtsVoiceZhBox != null) TtsVoiceZhBox.MaxDropDownHeight = dropHeight;
        if (TtsVoiceEnBox != null) TtsVoiceEnBox.MaxDropDownHeight = dropHeight;
    }

    private void RefreshOcrModels(string? highlight = null)
    {
        if (OcrModelList == null || OcrEngineStatus == null) return;

        var baseDir = _engine.BaseDir;
        var workerReady = OfflineOcrClient.IsWorkerInstalled(baseDir);
        var list = SortModelItems(
            OfflineOcrClient.ScanOcrModels(baseDir, _config.CustomOcrModelDirs),
            _config.OcrModelSortOrder,
            m => m.TotalBytes,
            m => m.DisplayName).ToList();
        var selected = string.IsNullOrWhiteSpace(highlight) ? _config.SelectedOcrModel : highlight;
        var active = string.IsNullOrWhiteSpace(selected) && list.Count > 0 ? list[0].DisplayName : selected;

        _ocrRows.Clear();
        foreach (var m in list)
        {
            var isCurrent = string.Equals(m.DisplayName, active, StringComparison.OrdinalIgnoreCase)
                            || string.Equals(m.DirPath, active, StringComparison.OrdinalIgnoreCase)
                            || string.Equals(Path.GetFileName(m.DirPath), active, StringComparison.OrdinalIgnoreCase);
            var clsTag = m.HasCls ? I18n.T("Str_OcrClsYes") : I18n.T("Str_OcrClsNo");
            var extTag = m.IsExternal ? I18n.Format("Str_ModelExternalTag", m.DirPath) : "";

            _ocrRows.Add(new OcrModelRow
            {
                DisplayName = m.DisplayName,
                Subtitle = $"{m.SizeText} · {clsTag}{extTag}",
                Badge = isCurrent ? I18n.T("Str_BadgeInUse") : "",
                BadgeVisibility = isCurrent ? Visibility.Visible : Visibility.Collapsed,
                RemoveVisibility = m.IsExternal ? Visibility.Visible : Visibility.Collapsed,
                UseVisibility = Visibility.Visible,
                UseText = isCurrent ? I18n.T("Str_BtnInUse") : I18n.T("Str_BtnUse"),
                UseEnabled = !isCurrent,
                IsExternal = m.IsExternal,
                DirPath = m.DirPath,
            });
        }

        if (_ocrRows.Count == 0)
        {
            _ocrRows.Add(new OcrModelRow
            {
                DisplayName = I18n.T("Str_OcrEmptyTitle"),
                Subtitle = I18n.T("Str_OcrEmptySub"),
                UseVisibility = Visibility.Collapsed,
            });
        }

        if (!workerReady && list.Count == 0)
        {
            OcrEngineStatus.Text = I18n.T("Str_OcrStatusNone");
            OcrEngineStatus.Foreground = ThemeManager.Brush(_theme.TextMuted);
        }
        else if (!workerReady)
        {
            OcrEngineStatus.Text = I18n.Format("Str_OcrStatusNoWorker", list.Count);
            OcrEngineStatus.Foreground = System.Windows.Media.Brushes.DarkOrange;
        }
        else if (list.Count == 0)
        {
            OcrEngineStatus.Text = I18n.T("Str_OcrStatusNoModels");
            OcrEngineStatus.Foreground = System.Windows.Media.Brushes.DarkOrange;
        }
        else
        {
            OcrEngineStatus.Text = I18n.Format("Str_OcrStatusReady", list.Count);
            OcrEngineStatus.Foreground = System.Windows.Media.Brushes.SeaGreen;
        }
    }

    private void OnUseOcrModelClick(object sender, RoutedEventArgs e)
    {
        if (sender is not Button btn || btn.Tag is not OcrModelRow row || string.IsNullOrEmpty(row.DirPath)) return;

        _config.SelectedOcrModel = row.DisplayName;
        if (OcrEngineModeBox.SelectedIndex == 0)
            OcrEngineModeBox.SelectedIndex = 1; // 默认切到智能模式方便立刻体验

        AppConfig.Update(c =>
        {
            c.SelectedOcrModel = row.DisplayName;
            if (string.Equals(c.OcrEngineMode, "system", StringComparison.OrdinalIgnoreCase))
                c.OcrEngineMode = "smart";
        });
        NotifyMainReload();
        RefreshOcrModels(row.DisplayName);
        _snapshot = _config.Clone();
        SaveHint.Text = I18n.Format("Str_MsgOcrUsedFmt", row.DisplayName);
        SaveHint.Foreground = new System.Windows.Media.SolidColorBrush(System.Windows.Media.Color.FromRgb(0x2E, 0x8B, 0x57));
    }

    private void OnAddCustomOcrDirClick(object sender, RoutedEventArgs e)
    {
        var dlg = new Microsoft.Win32.OpenFolderDialog
        {
            Title = I18n.T("Str_DlgSelectOcrDir"),
            Multiselect = false,
        };
        if (dlg.ShowDialog(this) != true || string.IsNullOrWhiteSpace(dlg.FolderName)) return;

        var full = Path.GetFullPath(dlg.FolderName).TrimEnd(Path.DirectorySeparatorChar);
        var info = OfflineOcrClient.InspectOcrModelDir(full, isExternal: true);
        if (info == null)
        {
            SaveHint.Text = I18n.T("Str_MsgInvalidOcrDir");
            SaveHint.Foreground = new System.Windows.Media.SolidColorBrush(System.Windows.Media.Color.FromRgb(0xC0, 0x39, 0x2B));
            return;
        }

        var internalRoot = Path.GetFullPath(OfflineOcrClient.OcrModelsRoot(_engine.BaseDir)).TrimEnd(Path.DirectorySeparatorChar) + Path.DirectorySeparatorChar;
        if (!full.StartsWith(internalRoot, StringComparison.OrdinalIgnoreCase)
            && !_config.CustomOcrModelDirs.Any(d => string.Equals(Path.GetFullPath(d).TrimEnd(Path.DirectorySeparatorChar), full, StringComparison.OrdinalIgnoreCase)))
        {
            _config.CustomOcrModelDirs.Add(full);
            AppConfig.Update(c => c.CustomOcrModelDirs = new List<string>(_config.CustomOcrModelDirs));
            NotifyMainReload();
            _snapshot = _config.Clone();
        }

        RefreshOcrModels();
        SaveHint.Text = I18n.Format("Str_MsgOcrAddedFmt", info.DisplayName);
        SaveHint.Foreground = new System.Windows.Media.SolidColorBrush(System.Windows.Media.Color.FromRgb(0x2E, 0x8B, 0x57));
    }

    private async void OnAutoScanOcrDirsClick(object sender, RoutedEventArgs e)
    {
        AutoScanOcrButton.IsEnabled = false;
        SaveHint.Text = I18n.T("Str_MsgScanningOcr");
        try
        {
            var internalRoot = OfflineOcrClient.OcrModelsRoot(_engine.BaseDir);
            var existing = _config.CustomOcrModelDirs.ToList();
            var found = await Task.Run(() => OfflineOcrClient.AutoScanExternalOcrDirs(internalRoot, existing));

            if (found.Count == 0)
            {
                SaveHint.Text = I18n.T("Str_MsgScanOcrNone");
                SaveHint.Foreground = ThemeManager.Brush(_theme.TextMuted);
                return;
            }

            foreach (var dir in found)
            {
                if (!_config.CustomOcrModelDirs.Any(x => string.Equals(Path.GetFullPath(x), Path.GetFullPath(dir), StringComparison.OrdinalIgnoreCase)))
                    _config.CustomOcrModelDirs.Add(dir);
            }

            AppConfig.Update(c => c.CustomOcrModelDirs = new List<string>(_config.CustomOcrModelDirs));
            NotifyMainReload();
            RefreshOcrModels();
            _snapshot = _config.Clone();

            SaveHint.Text = I18n.Format("Str_MsgScanOcrOkFmt", found.Count);
            SaveHint.Foreground = new System.Windows.Media.SolidColorBrush(System.Windows.Media.Color.FromRgb(0x2E, 0x8B, 0x57));
        }
        catch (Exception ex)
        {
            SaveHint.Text = I18n.Format("Str_MsgScanErrFmt", ex.Message);
        }
        finally
        {
            AutoScanOcrButton.IsEnabled = true;
        }
    }

    private void OnRemoveCustomOcrDirClick(object sender, RoutedEventArgs e)
    {
        if (sender is not Button btn || btn.Tag is not OcrModelRow row || !row.IsExternal) return;

        var removed = _config.CustomOcrModelDirs.RemoveAll(d =>
            string.Equals(Path.GetFullPath(d).TrimEnd(Path.DirectorySeparatorChar),
                          Path.GetFullPath(row.DirPath).TrimEnd(Path.DirectorySeparatorChar),
                          StringComparison.OrdinalIgnoreCase));
        if (removed > 0)
        {
            AppConfig.Update(c => c.CustomOcrModelDirs = new List<string>(_config.CustomOcrModelDirs));
            NotifyMainReload();
            RefreshOcrModels();
            _snapshot = _config.Clone();
            SaveHint.Text = I18n.Format("Str_MsgRemovedOcrFmt", row.DisplayName);
        }
    }

    private void OnRefreshOcrClick(object sender, RoutedEventArgs e)
    {
        RefreshOcrModels();
        var count = OfflineOcrClient.ScanOcrModels(_engine.BaseDir, _config.CustomOcrModelDirs).Count;
        SaveHint.Text = I18n.Format("Str_MsgOcrScannedFmt", count);
    }

    private void OnOpenOcrModelsFolder(object sender, RoutedEventArgs e)
    {
        try
        {
            var dir = OfflineOcrClient.OcrModelsRoot(_engine.BaseDir);
            Directory.CreateDirectory(dir);
            Process.Start(new ProcessStartInfo("explorer.exe", $"\"{dir}\"") { UseShellExecute = true });
        }
        catch (Exception ex)
        {
            SaveHint.Text = I18n.Format("Str_MsgOpenDirFailFmt", ex.Message);
        }
    }

    private void OnFontScaleChanged(object sender, RoutedPropertyChangedEventArgs<double> e)
    {
        var s = Math.Clamp(e.NewValue, 0.85, 1.35);
        if (FontScaleLabel != null)
            FontScaleLabel.Text = $"{s * 100:F0}%";
        if (IsLoaded && !_suppressDirty)
        {
            ThemeManager.ApplyFontScale(Resources, s);
            ApplySixItemDropdownHeights(s);
        }
    }

    private void OnPopupWidthChanged(object sender, RoutedPropertyChangedEventArgs<double> e)
    {
        if (PopupWidthLabel != null)
            PopupWidthLabel.Text = $"{e.NewValue:F0} px";
    }

    private void OnPopupSourceHeightChanged(object sender, RoutedPropertyChangedEventArgs<double> e)
    {
        if (PopupSourceHeightLabel != null)
            PopupSourceHeightLabel.Text = $"{e.NewValue:F0} px";
    }

    private void OnPopupResultHeightChanged(object sender, RoutedPropertyChangedEventArgs<double> e)
    {
        if (PopupResultHeightLabel != null)
            PopupResultHeightLabel.Text = $"{e.NewValue:F0} px";
    }

    private void OnHotkeyKeyDown(object sender, System.Windows.Input.KeyEventArgs e)
    {
        e.Handled = true;

        if (sender is not TextBox box) return;

        var key = e.Key == System.Windows.Input.Key.System ? e.SystemKey : e.Key;
        if (key is System.Windows.Input.Key.LeftCtrl or System.Windows.Input.Key.RightCtrl
            or System.Windows.Input.Key.LeftAlt or System.Windows.Input.Key.RightAlt
            or System.Windows.Input.Key.LeftShift or System.Windows.Input.Key.RightShift
            or System.Windows.Input.Key.LWin or System.Windows.Input.Key.RWin
            or System.Windows.Input.Key.None)
            return;

        var parts = new List<string>();
        var mods = System.Windows.Input.Keyboard.Modifiers;
        if (mods.HasFlag(System.Windows.Input.ModifierKeys.Control)) parts.Add("Ctrl");
        if (mods.HasFlag(System.Windows.Input.ModifierKeys.Alt)) parts.Add("Alt");
        if (mods.HasFlag(System.Windows.Input.ModifierKeys.Shift)) parts.Add("Shift");
        if (mods.HasFlag(System.Windows.Input.ModifierKeys.Windows)) parts.Add("Win");

        if (parts.Count == 0)
        {
            SaveHint.Text = I18n.T("Str_MsgNeedModifier");
            return;
        }

        parts.Add(key.ToString());
        box.Text = string.Join("+", parts);
        SaveHint.Text = "";
    }

    private void OnSaveClick(object sender, RoutedEventArgs e)
    {
        // 判断当前接口表单是在编辑已有配置，还是提交新建草稿
        var nameInput = ProfileNameBox.Text?.Trim() ?? "";
        var formType = CurrentFormApiType();
        var formUrl = ApiUrlBox.Text.Trim();
        var formKey = ApiKeyBox.Text.Trim();
        var formModel = ApiModelBox.Text.Trim();
        var formHasContent = formType == "google"
            ? (!string.IsNullOrWhiteSpace(nameInput) && (_creatingNewProfile || _activeTab == 2))
            : (!string.IsNullOrWhiteSpace(formUrl) || !string.IsNullOrWhiteSpace(formKey));

        var shouldCreateProfile = (_creatingNewProfile || _editingProfileName == null) && formHasContent;

        // 名称查重放在最前面，免得后面写了一半才发现冲突
        if (shouldCreateProfile)
        {
            if (string.IsNullOrWhiteSpace(nameInput))
            {
                var n = 1;
                while (_config.ApiProfiles.Any(p => p.Name == I18n.Format("Str_P2NewPrefix", n))) n++;
                nameInput = I18n.Format("Str_P2NewPrefix", n);
            }
            var duplicated = _config.ApiProfiles
                .Any(p => string.Equals(p.Name, nameInput, StringComparison.Ordinal));
            if (duplicated)
            {
                SaveHint.Text = I18n.Format("Str_MsgDupName", nameInput);
                SaveHint.Foreground = new System.Windows.Media.SolidColorBrush(
                    System.Windows.Media.Color.FromRgb(0xC0, 0x39, 0x2B));
                return;
            }
        }
        else if (_editingProfileName != null && !string.IsNullOrEmpty(nameInput))
        {
            var duplicated = _config.ApiProfiles
                .Any(p => !string.Equals(p.Name, _editingProfileName, StringComparison.Ordinal)
                          && string.Equals(p.Name, nameInput, StringComparison.Ordinal));
            if (duplicated)
            {
                SaveHint.Text = I18n.Format("Str_MsgDupName", nameInput);
                SaveHint.Foreground = new System.Windows.Media.SolidColorBrush(
                    System.Windows.Media.Color.FromRgb(0xC0, 0x39, 0x2B));
                return;
            }
        }

        var hotkey = HotkeyBox.Text?.Trim() ?? "";
        if (!HotkeyManager.TryParse(hotkey, out _, out _, out var err))
        {
            SaveHint.Text = I18n.Format("Str_MsgBadHotkey", err);
            return;
        }

        var ocrHotkey = OcrHotkeyBox.Text?.Trim() ?? "";
        if (!HotkeyManager.TryParse(ocrHotkey, out _, out _, out var ocrErr))
        {
            SaveHint.Text = I18n.Format("Str_MsgBadOcrKey", ocrErr);
            return;
        }

        var replaceHotkey = ReplaceHotkeyBox.Text?.Trim() ?? "";
        if (!HotkeyManager.TryParse(replaceHotkey, out _, out _, out var repErr))
        {
            SaveHint.Text = I18n.Format("Str_MsgBadReplaceKey", repErr);
            return;
        }

        if (string.Equals(hotkey, ocrHotkey, StringComparison.OrdinalIgnoreCase)
            || string.Equals(hotkey, replaceHotkey, StringComparison.OrdinalIgnoreCase)
            || string.Equals(ocrHotkey, replaceHotkey, StringComparison.OrdinalIgnoreCase))
        {
            SaveHint.Text = I18n.T("Str_MsgDupHotkeys");
            return;
        }

        _config.Hotkey = hotkey;
        _config.OcrHotkey = ocrHotkey;
        _config.ReplaceHotkey = replaceHotkey;
        _config.DoubleCtrlCEnabled = DoubleCtrlCBox.IsChecked == true;
        _config.SmartJoinLines = SmartJoinLinesBox.IsChecked == true;
        _config.WordDictEnabled = WordDictBox.IsChecked == true;
        _config.HistoryEnabled = HistoryEnabledBox.IsChecked == true;
        _config.Theme = SelectedThemeValue();
        _config.Engine = ApiRadio.IsChecked == true ? "api" : "local";
        _config.UiLanguage = CurrentUiLangValue();

        if (shouldCreateProfile)
        {
            var created = new ApiProfile
            {
                Name = nameInput,
                Type = formType,
                BaseUrl = formUrl,
                ApiKey = formKey,
                Model = formModel,
            };
            _config.ApiProfiles.Add(created);
            _config.ActiveProfile = created.Name;
            ApplyFormToConfig();
            _creatingNewProfile = false;
            _editingProfileName = created.Name;
            RefreshProfileList(created.Name);
        }
        else if (_editingProfileName != null)
        {
            var active = _config.ApiProfiles.FirstOrDefault(p => p.Name == _editingProfileName);
            if (active != null)
            {
                active.Type = formType;
                active.BaseUrl = formUrl;
                active.ApiKey = formKey;
                active.Model = formModel;

                var renamed = !string.IsNullOrEmpty(nameInput)
                              && !string.Equals(active.Name, nameInput, StringComparison.Ordinal);
                if (renamed) active.Name = nameInput;

                if (string.Equals(_config.ActiveProfile, _editingProfileName, StringComparison.Ordinal)
                    || string.IsNullOrWhiteSpace(_config.ActiveProfile))
                {
                    _config.ActiveProfile = active.Name;
                    ApplyFormToConfig();
                }

                _editingProfileName = active.Name;
                RefreshProfileList(active.Name);
            }
        }
        else if (_creatingNewProfile)
        {
            // 点了新建但没填任何内容：自动放弃空白草稿，不污染已保存接口列表
            _creatingNewProfile = false;
            RefreshProfileList();
        }

        var li = LanguageBox.SelectedIndex;
        _config.TargetLanguage = li >= 0 && li < Languages.Length ? Languages[li] : Languages[0];
        _config.AutoDirection = AutoDirectionBox.IsChecked == true;
        _config.PopupOpacity = Math.Clamp(OpacitySlider.Value, 0.3, 1.0);
        _config.UiFontScale = Math.Round(Math.Clamp(FontScaleSlider.Value, 0.85, 1.35), 2);
        _config.PopupWidth = Math.Round(Math.Clamp(PopupWidthSlider.Value, 460, 840));
        _config.PopupSourceMaxHeight = Math.Round(Math.Clamp(PopupSourceHeightSlider.Value, 60, 240));
        _config.PopupResultMaxHeight = Math.Round(Math.Clamp(PopupResultHeightSlider.Value, 220, 680));
        _config.TrayIconStyle = IconStyleBox.SelectedIndex + 1;
        _config.PopupAutoClose = AutoClosePopupBox.IsChecked == true;
        _config.PopupAutoCloseSeconds = int.TryParse(AutoCloseSecondsBox.Text.Trim(), out var sec)
            ? Math.Clamp(sec, 0, 600)
            : 5;
        _config.PopupAutoClosePauseOnHover = AutoCloseHoverBox.IsChecked == true;
        _config.PopupTimedCloseEnabled = TimedCloseBox.IsChecked == true;
        _config.PopupTimedCloseSeconds = int.TryParse(TimedCloseSecondsBox.Text.Trim(), out var tsec)
            ? Math.Clamp(tsec, 1, 3600)
            : 30;
        _config.PopupIsolateProcess = PopupIsolateBox.IsChecked == true;
        _config.AutoStart = AutoStartBox.IsChecked == true;
        _config.PrewarmModel = PrewarmModelBox.IsChecked == true;

        // 语音朗读
        _config.TtsEnabled = TtsEnabledBox.IsChecked == true;
        _config.ShowSettingsOnStartup = ShowSettingsOnStartupBox.IsChecked == true;
        _config.TtsRatePercent = (int)Math.Round(TtsRateSlider.Value);

        if (TtsVoiceZhBox.SelectedItem is string zhVoice) _config.TtsVoiceZh = zhVoice;
        if (TtsVoiceEnBox.SelectedItem is string enVoice) _config.TtsVoiceEn = enVoice;

        // 面板被隐藏时（只有一套引擎）不去动原有选择
        if (EngineVariantPanel.Visibility == Visibility.Visible)
            _config.EngineVariant = EngineVariantBox.SelectedIndex == 1 ? "cpu" : "gpu";

        var oldUseGpu = _config.UseGpu;
        if (DevicePanel.Visibility == Visibility.Visible)
        {
            _config.UseGpu = GpuRadio.IsChecked == true;
        }
        else if (!EngineManager.HasGpuBackend(_engine.EngineDir))
        {
            // 纯 CPU 引擎：确实没有 GPU 可用
            _config.UseGpu = false;
        }
        // 其它情况（引擎带 GPU 后端、只是本次探测失败/超时）保留原值，
        // 避免一次探测失败就把 GPU 永久关掉。

        var deviceChanged = _config.UseGpu != oldUseGpu;

        var gi = GrabModeBox.SelectedIndex;
        _config.GrabMode = gi >= 0 && gi < GrabModes.Length ? GrabModes[gi].Value : "auto";

        // 翻译模型卸载策略
        var tui = TranslateUnloadBox.SelectedIndex;
        if (tui >= 0 && tui < TranslateUnloadOptions.Length)
        {
            _config.UnloadPolicy = TranslateUnloadOptions[tui].Policy;
            if (TranslateUnloadOptions[tui].Minutes > 0)
                _config.UnloadMinutes = TranslateUnloadOptions[tui].Minutes;
        }
        else
        {
            _config.UnloadPolicy = "never";
        }

        // 免打扰与黑名单
        _config.DndFullscreenGame = DndGameBox.IsChecked == true;
        _config.DndFullscreenVideo = DndVideoBox.IsChecked == true;
        _config.DndBlacklistEnabled = DndBlacklistEnabledBox.IsChecked == true;
        _config.DndBlacklistProcesses = _blacklist.ToList();

        // 离线 OCR 设置
        var omi = OcrEngineModeBox.SelectedIndex;
        _config.OcrEngineMode = omi >= 0 && omi < OcrModes.Length ? OcrModes[omi].Value : "system";
        var oii = OcrIdleSecondsBox.SelectedIndex;
        _config.OcrIdleUnloadSeconds = oii >= 0 && oii < OcrIdleOptions.Length ? OcrIdleOptions[oii].Seconds : 30;
        _config.OcrUseCls = OcrUseClsBox.IsChecked == true;
        if (OcrModelSortBox.SelectedIndex >= 0 && OcrModelSortBox.SelectedIndex < ModelSortOptions.Length)
            _config.OcrModelSortOrder = ModelSortOptions[OcrModelSortBox.SelectedIndex].Key;
        _ = OfflineOcrClient.ShutdownWorkerAsync();

        // 常用语言
        var selected = _langOptions.Where(o => o.IsSelected).Select(o => o.Name).ToList();
        if (selected.Count == 0) selected.Add(_config.TargetLanguage);
        _config.QuickLanguages = selected;

        I18n.Apply(_config.UiLanguage, Resources);
        _config.Save();

        if (_childMode)
        {
            // 通知主进程立刻重载 config.json（同步热键、托盘图标、浮窗参数、推理设备等）
            NotifyMainReload();
        }
        else
        {
            // 浮窗的自动关闭参数是静态属性，创建浮窗时才读一次。
            // 保存设置后立刻同步，让已显示的浮窗也立即生效。
            QuickTrans.Views.PopupWindow.AutoCloseEnabled = _config.PopupAutoClose;
            QuickTrans.Views.PopupWindow.AutoCloseSeconds = _config.PopupAutoCloseSeconds;
            QuickTrans.Views.PopupWindow.AutoClosePauseOnHover = _config.PopupAutoClosePauseOnHover;
            QuickTrans.Views.PopupWindow.TimedCloseEnabled = _config.PopupTimedCloseEnabled;
            QuickTrans.Views.PopupWindow.TimedCloseSeconds = _config.PopupTimedCloseSeconds;

            // 换了推理设备就先把当前模型卸掉，下次翻译会用新设备重新加载
            if (deviceChanged && _engine.IsRunning) _engine.Unload();
        }

        SetDirty(false);
        SaveHint.Text = I18n.T("Str_MsgSaved");
        SaveHint.Foreground = new System.Windows.Media.SolidColorBrush(
            System.Windows.Media.Color.FromRgb(0x2E, 0x8B, 0x57));

        // 保存后把快照也刷新，之后点取消撤回的是这次保存之后的变化
        _snapshot = _config.Clone();
    }

    private void NotifyMainReload()
    {
        if (_childMode) _ = AppIpcClient.SendAsync("RELOAD_CONFIG");
    }

    private void OnCancelClick(object sender, RoutedEventArgs e)
    {
        // 有未保存的改动：先撤回，窗口留着；再点一次才关。
        if (_dirty)
        {
            UndoChanges();
            return;
        }

        try { DialogResult = false; } catch { /* 非模态 Show() 打开时不能设 DialogResult */ }
        Close();
    }

    /// <summary>把配置和界面一起回滚到打开设置时的状态。</summary>
    private void UndoChanges()
    {
        if (_snapshot == null)
        {
            try { DialogResult = false; } catch { }
            Close();
            return;
        }

        _config.CopyFrom(_snapshot);
        _config.Save();
        NotifyMainReload();

        // 重新填充控件，让界面显示回滚后的值
        _suppressDirty = true;
        try
        {
            I18n.Apply(_config.UiLanguage, Resources);
            PopulateLocalizedComboBoxes(onlyActiveTab: false);
            LoadUi();
            RefreshModels();
            RefreshOcrModels();
            CheckEngineAsync();
        }
        finally
        {
            _suppressDirty = false;
        }

        SetDirty(false);
        SaveHint.Text = I18n.T("Str_MsgUndone");
        SaveHint.Foreground = new System.Windows.Media.SolidColorBrush(
            System.Windows.Media.Color.FromRgb(0x8A, 0x8A, 0x93));
    }
}
