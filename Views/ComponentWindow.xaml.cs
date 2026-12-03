using System.IO;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using System.Windows.Threading;
using QuickTrans.Models;
using QuickTrans.Services;

namespace QuickTrans.Views;

/// <summary>
/// 模型与离线 OCR 下载管理：
/// 按「纯文本翻译」「离线 OCR」「视觉一体」三类标签展示，支持每页独立排序、同名多精度下拉切换、国内/国际双源与断点续传。
/// 非模态独立窗口，不阻塞设置页且互不干扰。
/// </summary>
public partial class ComponentWindow : Window
{
    private sealed class VariantEntry
    {
        public ComponentItem Item { get; init; } = null!;
        public string Label { get; init; } = "";
        public override string ToString() => Label;
    }

    private sealed class GroupCardVm
    {
        public string GroupKey { get; init; } = "";
        public string Category { get; init; } = "model";
        public string Title { get; init; } = "";
        public bool IsPinnedEngine => Variants.Count == 1 && string.Equals(Variants[0].Kind, "ocr-engine", StringComparison.OrdinalIgnoreCase);
        public List<ComponentItem> Variants { get; init; } = new();
        public ComponentItem Selected { get; set; } = null!;
        public TextBlock? SizeBadge { get; set; }
        public TextBlock? DescText { get; set; }
        public TextBlock? StateText { get; set; }
        public ProgressBar? ProgressBar { get; set; }
        public Button? ActionButton { get; set; }
        public Button? CancelButton { get; set; }
    }

    public event Action? ModelsChanged;

    private readonly ComponentManager _manager;
    private readonly ComponentManifest _manifest;
    private readonly List<string> _extraModelPaths;
    private readonly List<string> _extraVisionPaths = new();
    private readonly List<string> _extraOcrDirs;
    private ThemeManager.Palette _theme;
    private System.Windows.Interop.HwndSource? _hwndSource;
    private readonly SmoothScrollController _smoothScroll;
    private readonly Dictionary<string, DownloadTaskSnapshot> _liveTasks = new(StringComparer.OrdinalIgnoreCase);
    private readonly HashSet<string> _prevDownloadingIds = new(StringComparer.OrdinalIgnoreCase);
    private readonly DispatcherTimer _dlPollTimer;
    private string _queueSignature = "";
    private bool _pollBusy;
    private readonly List<GroupCardVm> _allGroups = new();

    private StackPanel _panelTrans = new();
    private StackPanel _panelOcr = new();
    private StackPanel _panelVision = new();
    private string _activeCategory = "model";
    public string ActiveCategory => _activeCategory;
    private string _downloadSource = "cn";
    private string _sortText = "recommended";
    private string _sortOcr = "recommended";
    private string _sortVision = "recommended";
    private bool _loading;

    public ComponentWindow(
        ComponentManager manager,
        IEnumerable<string>? extraModelPaths = null,
        string? themeSetting = null,
        IEnumerable<string>? extraOcrDirs = null,
        string? initialCategory = null)
    {
        InitializeComponent();
        UiQualityHelper.AttachWindowQuality(this);
        _smoothScroll = UiQualityHelper.AttachSmoothScroll(ComponentScroll);
        _manager = manager;
        _manifest = DefaultManifest.Create();

        var cfg = AppConfig.Load();
        I18n.Apply(cfg.UiLanguage, Resources);
        ThemeManager.ApplyFontScale(Resources, cfg.UiFontScale);
        UiQualityHelper.ApplyWindowIcon(this, cfg.TrayIconStyle);
        _extraModelPaths = (extraModelPaths ?? cfg.CustomModelPaths ?? new List<string>()).ToList();
        if (cfg.CustomVisionModels != null)
        {
            foreach (var v in cfg.CustomVisionModels)
            {
                if (!string.IsNullOrWhiteSpace(v.ModelPath)
                    && !_extraVisionPaths.Contains(v.ModelPath, StringComparer.OrdinalIgnoreCase))
                {
                    _extraVisionPaths.Add(v.ModelPath);
                }
            }
        }
        _extraOcrDirs = (extraOcrDirs ?? cfg.CustomOcrModelDirs ?? new List<string>()).ToList();
        _theme = ThemeManager.Resolve(themeSetting ?? cfg.Theme);
        _downloadSource = string.Equals(cfg.DownloadSource, "global", StringComparison.OrdinalIgnoreCase)
            ? "global" : "cn";
        _sortText = string.IsNullOrWhiteSpace(cfg.CompSortText) ? "recommended" : cfg.CompSortText;
        _sortOcr = string.IsNullOrWhiteSpace(cfg.CompSortOcr) ? "recommended" : cfg.CompSortOcr;
        _sortVision = string.IsNullOrWhiteSpace(cfg.CompSortVision) ? "recommended" : cfg.CompSortVision;

        _loading = true;
        DownloadSourceBox.SelectedIndex = _downloadSource == "global" ? 1 : 0;
        _loading = false;

        // 翻译推理引擎已随安装包内置部署
        _manifest.Components.RemoveAll(c => string.Equals(c.Kind, "engine", StringComparison.OrdinalIgnoreCase));

        ApplyTheme();
        BuildGroups();
        BuildAllCategoryPanels();
        SelectCategory(string.IsNullOrWhiteSpace(initialCategory) ? "model" : initialCategory);

        _dlPollTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(400) };
        _dlPollTimer.Tick += async (_, _) => await PollDownloadQueueAsync();
        _dlPollTimer.Start();
        Loaded += async (_, _) => await PollDownloadQueueAsync();
        SourceInitialized += (_, _) =>
        {
            var hwnd = new System.Windows.Interop.WindowInteropHelper(this).Handle;
            _hwndSource = System.Windows.Interop.HwndSource.FromHwnd(hwnd);
            _hwndSource?.AddHook(WndProc);
        };
        Closed += (_, _) =>
        {
            _dlPollTimer.Stop();
            if (_hwndSource != null)
            {
                _hwndSource.RemoveHook(WndProc);
                _hwndSource = null;
            }
        };
    }

    private IntPtr WndProc(IntPtr hwnd, int msg, IntPtr wParam, IntPtr lParam, ref bool handled)
    {
        if (msg == ThemeManager.WM_QT_REFRESH_THEME)
        {
            var code = wParam.ToInt32();
            if (code < 0)
            {
                var cfg = AppConfig.Load();
                I18n.Apply(cfg.UiLanguage, Resources);
                ThemeManager.ApplyFontScale(Resources, cfg.UiFontScale);
                UiQualityHelper.ApplyWindowIcon(this, cfg.TrayIconStyle);
                _theme = ThemeManager.Resolve(cfg.Theme);
                ApplyTheme();

                var prevSelected = _allGroups.ToDictionary(g => g.GroupKey, g => g.Selected.Id, StringComparer.OrdinalIgnoreCase);
                BuildGroups();
                foreach (var grp in _allGroups)
                {
                    if (prevSelected.TryGetValue(grp.GroupKey, out var selId))
                    {
                        var matched = grp.Variants.FirstOrDefault(v => string.Equals(v.Id, selId, StringComparison.OrdinalIgnoreCase));
                        if (matched != null) grp.Selected = matched;
                    }
                }
                BuildAllCategoryPanels();
                SelectCategory(_activeCategory);
                _queueSignature = "";
                _ = PollDownloadQueueAsync();
            }
            else
            {
                _theme = ThemeManager.Resolve(ThemeManager.FromCode(code));
                ApplyTheme();
                BuildAllCategoryPanels();
                SelectCategory(_activeCategory);
                _queueSignature = "";
                _ = PollDownloadQueueAsync();
            }
            handled = true;
        }
        return IntPtr.Zero;
    }

    public ComponentWindow(
        ComponentManager manager,
        string[] autoStartIds,
        IEnumerable<string>? extraModelPaths = null,
        string? themeSetting = null)
        : this(manager, extraModelPaths, themeSetting)
    {
        if (autoStartIds.Length == 0) return;

        var firstItem = _manifest.Components.FirstOrDefault(c =>
            string.Equals(c.Id, autoStartIds[0], StringComparison.OrdinalIgnoreCase));
        if (firstItem != null)
            SelectCategory(CategoryForItem(firstItem));

        Loaded += async (_, _) =>
        {
            foreach (var id in autoStartIds)
            {
                var item = _manifest.Components.FirstOrDefault(c =>
                    string.Equals(c.Id, id, StringComparison.OrdinalIgnoreCase));
                if (item == null || _manager.IsInstalled(item, ExtraPathsFor(item))) continue;

                SelectVariantForItem(item);
                SelectCategory(CategoryForItem(item));
                await DownloadByItemAsync(item);
            }
        };
    }

    private void SelectVariantForItem(ComponentItem item)
    {
        var grp = _allGroups.FirstOrDefault(g => g.Variants.Any(v => v.Id == item.Id));
        if (grp != null)
            grp.Selected = item;
    }

    private IEnumerable<string> ExtraPathsFor(ComponentItem item) => item.Kind.ToLowerInvariant() switch
    {
        "ocr-model" => _extraOcrDirs,
        "vision-model" => _extraVisionPaths,
        _ => _extraModelPaths,
    };

    private static string CategoryForItem(ComponentItem item) => item.Kind.ToLowerInvariant() switch
    {
        "vision-model" => "vision",
        "ocr-engine" or "ocr-model" => "ocr",
        _ => "model",
    };

    private void ApplyTheme()
    {
        Resources["BrushCardBg"] = ThemeManager.Brush(_theme.CardBg);
        Resources["BrushInputBg"] = ThemeManager.Brush(_theme.InputBg);
        Resources["BrushBorder"] = ThemeManager.Brush(_theme.Border);
        Resources["BrushTextPrimary"] = ThemeManager.Brush(_theme.TextPrimary);
        Resources["BrushTextMuted"] = ThemeManager.Brush(_theme.TextMuted);
        Resources["BrushAccent"] = ThemeManager.Brush(_theme.Accent);
        Resources["BrushAccentSoft"] = ThemeManager.Brush(_theme.AccentSoftBg);
        Resources["BrushPillHover"] = ThemeManager.Brush(_theme.PillHoverBg);
        ThemeManager.ApplyPopupSurfaceBrushes(Resources, _theme);

        Background = ThemeManager.Brush(_theme.WindowBg);
        UiQualityHelper.ApplyDwmTheme(this, _theme.IsDark, _theme.WindowBg);
        HeaderIconBadge.Background = ThemeManager.Brush(_theme.AccentSoftBg);
        HeaderIcon.SetValue(System.Windows.Documents.TextElement.ForegroundProperty, ThemeManager.Brush(_theme.Accent));
        TitleText.Foreground = ThemeManager.Brush(_theme.TextPrimary);
        SourceLabel.Foreground = ThemeManager.Brush(_theme.TextSecondary);
        SortLabel.Foreground = ThemeManager.Brush(_theme.TextSecondary);
        HintText.Foreground = ThemeManager.Brush(_theme.TextSecondary);
        FooterBorder.Background = ThemeManager.Brush(_theme.WindowBg);
        StatusText.Foreground = ThemeManager.Brush(_theme.TextMuted);
        CloseBtn.Background = ThemeManager.Brush(_theme.PillBg);
        CloseBtn.Foreground = ThemeManager.Brush(_theme.TextPrimary);
        CategoryTabBar.Background = ThemeManager.Brush(_theme.CardBg);
        CategoryTabBar.BorderBrush = ThemeManager.Brush(_theme.Border);
        ActiveDownloadsCard.Background = ThemeManager.Brush(_theme.CardBg);
        ActiveDownloadsCard.BorderBrush = ThemeManager.Brush(_theme.Border);
        ActiveDownloadsHeaderText.Foreground = ThemeManager.Brush(_theme.TextPrimary);
        ActiveDownloadsBgNote.Foreground = ThemeManager.Brush(_theme.TextMuted);
    }

    private void OnCategoryTabClick(object sender, RoutedEventArgs e)
    {
        if (sender is Button btn && btn.Tag is string cat)
            SelectCategory(cat);
    }

    private string CurrentSortForCategory(string category) => category switch
    {
        "ocr" => _sortOcr,
        "vision" => _sortVision,
        _ => _sortText,
    };

    private void SetSortForCategory(string category, string sortKey)
    {
        if (category == "ocr") _sortOcr = sortKey;
        else if (category == "vision") _sortVision = sortKey;
        else _sortText = sortKey;

        AppConfig.Update(c =>
        {
            if (category == "ocr") c.CompSortOcr = sortKey;
            else if (category == "vision") c.CompSortVision = sortKey;
            else c.CompSortText = sortKey;
        });
    }

    public void SelectCategory(string? category)
    {
        var norm = category?.ToLowerInvariant() switch
        {
            "vision" or "vision-model" => "vision",
            "ocr" or "ocr-model" or "ocr-engine" => "ocr",
            _ => "model",
        };
        _activeCategory = norm;

        _panelTrans.Visibility = norm == "model" ? Visibility.Visible : Visibility.Collapsed;
        _panelOcr.Visibility = norm == "ocr" ? Visibility.Visible : Visibility.Collapsed;
        _panelVision.Visibility = norm == "vision" ? Visibility.Visible : Visibility.Collapsed;

        var activeBg = ThemeManager.Brush(_theme.AccentSoftBg);
        var activeFg = ThemeManager.Brush(_theme.Accent);
        var idleBg = Brushes.Transparent;
        var idleFg = ThemeManager.Brush(_theme.TextSecondary);

        (Button Btn, string Key)[] tabs =
        {
            (TabTransBtn, "model"),
            (TabOcrBtn, "ocr"),
            (TabVisionBtn, "vision"),
        };
        foreach (var (btn, key) in tabs)
        {
            var on = key == norm;
            btn.Background = on ? activeBg : idleBg;
            btn.Foreground = on ? activeFg : idleFg;
            btn.FontWeight = on ? FontWeights.SemiBold : FontWeights.Normal;
        }

        var sortKey = CurrentSortForCategory(norm);
        _loading = true;
        var idx = sortKey switch
        {
            "size_asc" => 1,
            "size_desc" => 2,
            "name_asc" => 3,
            _ => 0,
        };
        CategorySortBox.SelectedIndex = idx;
        _loading = false;

        _smoothScroll?.JumpToTop();
    }

    private void OnDownloadSourceChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_loading) return;
        _downloadSource = DownloadSourceBox.SelectedIndex == 1 ? "global" : "cn";
        AppConfig.Update(c => c.DownloadSource = _downloadSource);
        StatusText.Text = _downloadSource == "global"
            ? I18n.T("Str_CompSwitchedGlobal")
            : I18n.T("Str_CompSwitchedCn");
    }

    private void OnCategorySortChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_loading || CategorySortBox.SelectedItem is not ComboBoxItem item) return;
        var sortKey = item.Tag?.ToString() ?? "recommended";
        SetSortForCategory(_activeCategory, sortKey);
        RebuildCategoryPanel(_activeCategory);
        RefreshAllStates();
    }

    private void BuildGroups()
    {
        _allGroups.Clear();
        var map = new Dictionary<string, GroupCardVm>(StringComparer.OrdinalIgnoreCase);

        foreach (var item in _manifest.Components)
        {
            var gKey = string.IsNullOrWhiteSpace(item.GroupId) ? item.Id : item.GroupId;
            if (!map.TryGetValue(gKey, out var grp))
            {
                var cat = CategoryForItem(item);
                grp = new GroupCardVm
                {
                    GroupKey = gKey,
                    Category = cat,
                    Title = LocalizedGroupTitle(gKey, item),
                    Selected = item,
                };
                map[gKey] = grp;
                _allGroups.Add(grp);
            }
            grp.Variants.Add(item);
        }

        // 若该分组已有已安装的变体，默认优先选中已安装的变体
        foreach (var grp in _allGroups)
        {
            var installed = grp.Variants.FirstOrDefault(v => _manager.IsInstalled(v, ExtraPathsFor(v)));
            if (installed != null)
                grp.Selected = installed;
        }
    }

    private void BuildAllCategoryPanels()
    {
        ListPanel.Children.Clear();
        _panelTrans = new StackPanel();
        _panelOcr = new StackPanel();
        _panelVision = new StackPanel();

        RebuildCategoryPanel("model");
        RebuildCategoryPanel("ocr");
        RebuildCategoryPanel("vision");

        TabTransBtn.Content = I18n.Format("Str_CompTabTransFmt", _allGroups.Count(g => g.Category == "model"));
        TabOcrBtn.Content = I18n.Format("Str_CompTabOcrFmt", _allGroups.Count(g => g.Category == "ocr"));
        TabVisionBtn.Content = I18n.Format("Str_CompTabVisionFmt", _allGroups.Count(g => g.Category == "vision"));

        ListPanel.Children.Add(_panelTrans);
        ListPanel.Children.Add(_panelOcr);
        ListPanel.Children.Add(_panelVision);

        RefreshAllStates();
    }

    private void RebuildCategoryPanel(string category)
    {
        var panel = category switch
        {
            "ocr" => _panelOcr,
            "vision" => _panelVision,
            _ => _panelTrans,
        };
        var secKey = category switch
        {
            "ocr" => "Str_CompSecOcr",
            "vision" => "Str_CompSecVision",
            _ => "Str_CompSecTrans",
        };
        var sort = CurrentSortForCategory(category);

        panel.Children.Clear();
        AddSectionHeader(panel, I18n.T(secKey));

        var raw = _allGroups.Where(g => g.Category == category).ToList();
        IEnumerable<GroupCardVm> ordered = sort switch
        {
            "size_asc" => raw.OrderBy(g => g.IsPinnedEngine ? 0 : 1)
                             .ThenBy(g => g.Selected.SizeBytes)
                             .ThenBy(g => g.Title, StringComparer.OrdinalIgnoreCase),
            "size_desc" => raw.OrderBy(g => g.IsPinnedEngine ? 0 : 1)
                              .ThenByDescending(g => g.Selected.SizeBytes)
                              .ThenBy(g => g.Title, StringComparer.OrdinalIgnoreCase),
            "name_asc" => raw.OrderBy(g => g.IsPinnedEngine ? 0 : 1)
                             .ThenBy(g => g.Title, StringComparer.OrdinalIgnoreCase),
            _ => raw,
        };

        foreach (var grp in ordered)
            panel.Children.Add(BuildGroupCard(grp));
    }

    private static string LocalizedGroupTitle(string groupKey, ComponentItem firstItem)
    {
        var k = "Str_CompGroup_" + groupKey;
        var v = I18n.T(k);
        if (!string.Equals(v, k, StringComparison.Ordinal)) return v;
        return LocalizedName(firstItem);
    }

    private static string LocalizedVariantLabel(ComponentItem item)
    {
        var k = "Str_CompVar_" + item.Id;
        var v = I18n.T(k);
        if (!string.Equals(v, k, StringComparison.Ordinal)) return v;
        return string.IsNullOrWhiteSpace(item.VariantLabel) ? LocalizedName(item) : item.VariantLabel;
    }

    private static string LocalizedName(ComponentItem item)
    {
        var k = "Str_CompName_" + item.Id;
        var v = I18n.T(k);
        return string.Equals(v, k, StringComparison.Ordinal) ? item.Name : v;
    }

    private static string LocalizedDesc(ComponentItem item)
    {
        var k = "Str_CompDesc_" + item.Id;
        var v = I18n.T(k);
        return string.Equals(v, k, StringComparison.Ordinal) ? item.Description : v;
    }

    private void AddSectionHeader(StackPanel targetPanel, string title, double topMargin = 2)
    {
        targetPanel.Children.Add(new TextBlock
        {
            Text = title,
            FontSize = 13,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeManager.Brush(_theme.TextSecondary),
            Margin = new Thickness(2, topMargin, 0, 8),
        });
    }

    private Border BuildGroupCard(GroupCardVm grp)
    {
        var grid = new Grid();
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var left = new StackPanel();
        var nameRow = new StackPanel { Orientation = Orientation.Horizontal };
        nameRow.Children.Add(new TextBlock
        {
            Text = grp.Title,
            FontSize = 13.5,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeManager.Brush(_theme.TextPrimary),
            VerticalAlignment = VerticalAlignment.Center,
        });

        var sizeBadge = new TextBlock
        {
            Text = grp.Selected.SizeText,
            FontSize = 11,
            Foreground = ThemeManager.Brush(_theme.TextMuted),
            Margin = new Thickness(8, 0, 0, 0),
            VerticalAlignment = VerticalAlignment.Center,
        };
        nameRow.Children.Add(sizeBadge);
        grp.SizeBadge = sizeBadge;
        left.Children.Add(nameRow);

        if (grp.Variants.Count > 1)
        {
            var variantRow = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Margin = new Thickness(0, 7, 0, 2),
            };
            variantRow.Children.Add(new TextBlock
            {
                Text = I18n.T("Str_CompVariantLabel"),
                FontSize = 11.5,
                Foreground = ThemeManager.Brush(_theme.TextSecondary),
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(0, 0, 8, 0),
            });

            var combo = new ComboBox
            {
                MinWidth = 270,
                MaxWidth = 420,
                MinHeight = 28,
                FontSize = 12,
                VerticalAlignment = VerticalAlignment.Center,
            };
            System.Windows.Automation.AutomationProperties.SetName(combo, $"{grp.Title} - {I18n.T("Str_CompVariantLabel")}");
            var entries = grp.Variants.Select(v => new VariantEntry { Item = v, Label = LocalizedVariantLabel(v) }).ToList();
            combo.ItemsSource = entries;
            combo.SelectedIndex = Math.Max(0, grp.Variants.IndexOf(grp.Selected));
            combo.SelectionChanged += (_, _) =>
            {
                if (combo.SelectedItem is not VariantEntry chosen) return;
                grp.Selected = chosen.Item;
                RefreshGroupCard(grp);
            };
            variantRow.Children.Add(combo);
            left.Children.Add(variantRow);
        }

        var descText = new TextBlock
        {
            Text = LocalizedDesc(grp.Selected),
            FontSize = 11.5,
            Foreground = ThemeManager.Brush(_theme.TextSecondary),
            Margin = new Thickness(0, 5, 0, 0),
            TextWrapping = TextWrapping.Wrap,
        };
        left.Children.Add(descText);
        grp.DescText = descText;

        var stateText = new TextBlock
        {
            FontSize = 11,
            Foreground = ThemeManager.Brush(_theme.TextMuted),
            Margin = new Thickness(0, 6, 0, 0),
            TextWrapping = TextWrapping.Wrap,
        };
        left.Children.Add(stateText);
        grp.StateText = stateText;

        var bar = new ProgressBar
        {
            Height = 3,
            Margin = new Thickness(0, 8, 0, 0),
            Minimum = 0,
            Maximum = 100,
            Visibility = Visibility.Collapsed,
            Background = ThemeManager.Brush(_theme.Border),
            Foreground = ThemeManager.Brush(_theme.Accent),
        };
        left.Children.Add(bar);
        grp.ProgressBar = bar;

        Grid.SetColumn(left, 0);
        grid.Children.Add(left);

        var btnStack = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(14, 0, 0, 0),
        };

        var cancelBtn = new Button
        {
            Content = I18n.T("Str_Cancel"),
            Style = (Style)FindResource("PillBtn"),
            Padding = new Thickness(12, 6, 12, 6),
            FontSize = 12,
            Background = ThemeManager.Brush(_theme.PillBg),
            Foreground = ThemeManager.Brush(_theme.TextSecondary),
            Margin = new Thickness(0, 0, 6, 0),
            Visibility = Visibility.Collapsed,
        };
        cancelBtn.Click += async (_, _) =>
        {
            await DownloadQueueService.CancelAsync(AppContext.BaseDirectory, grp.Selected.Id);
            await PollDownloadQueueAsync();
            StatusText.Text = I18n.T("Str_CompCancelled");
        };
        grp.CancelButton = cancelBtn;
        btnStack.Children.Add(cancelBtn);

        var button = new Button
        {
            Content = I18n.T("Str_CompDownload"),
            Style = (Style)FindResource("PillBtn"),
            Padding = new Thickness(16, 6, 16, 6),
            FontSize = 12,
            Background = ThemeManager.Brush(_theme.Accent),
            Foreground = Brushes.White,
            VerticalAlignment = VerticalAlignment.Center,
        };
        button.Click += async (_, _) => await ToggleGroupAsync(grp);
        grp.ActionButton = button;
        btnStack.Children.Add(button);

        Grid.SetColumn(btnStack, 1);
        grid.Children.Add(btnStack);

        return new Border
        {
            Background = ThemeManager.Brush(_theme.CardBg),
            BorderBrush = ThemeManager.Brush(_theme.Border),
            BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(10),
            Padding = new Thickness(14, 12, 14, 12),
            Margin = new Thickness(0, 0, 0, 10),
            Child = grid,
        };
    }

    private async Task PollDownloadQueueAsync()
    {
        if (_pollBusy) return;
        _pollBusy = true;
        try
        {
            var list = await DownloadQueueService.FetchSnapshotsAsync(AppContext.BaseDirectory);
            var hadCompleted = false;
            var currentDownloading = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            _liveTasks.Clear();
            foreach (var t in list)
            {
                _liveTasks[t.Id] = t;
                if (string.Equals(t.Status, "downloading", StringComparison.OrdinalIgnoreCase))
                    currentDownloading.Add(t.Id);
            }

            foreach (var prevId in _prevDownloadingIds)
            {
                if (!_liveTasks.ContainsKey(prevId))
                    hadCompleted = true;
            }
            _prevDownloadingIds.Clear();
            foreach (var id in currentDownloading)
                _prevDownloadingIds.Add(id);

            RenderActiveDownloadsCard(list);
            RefreshAllStates();

            if (hadCompleted)
                NotifyModelsChanged();
        }
        finally
        {
            _pollBusy = false;
        }
    }

    private void RenderActiveDownloadsCard(List<DownloadTaskSnapshot> tasks)
    {
        if (tasks.Count == 0)
        {
            if (ActiveDownloadsCard.Visibility != Visibility.Collapsed)
            {
                ActiveDownloadsCard.Visibility = Visibility.Collapsed;
                ActiveDownloadsPanel.Children.Clear();
                _queueSignature = "";
            }
            return;
        }

        ActiveDownloadsCard.Visibility = Visibility.Visible;
        ActiveDownloadsHeaderText.Text = I18n.Format("Str_DlQueueTitleFmt", tasks.Count);

        var sig = string.Join("|", tasks.Select(t =>
            $"{t.Id}:{t.Status}:{t.Percent:F1}:{t.ReceivedBytes}:{t.SpeedBytesPerSec:F0}:{t.Phase}"));
        if (sig == _queueSignature) return;
        _queueSignature = sig;

        ActiveDownloadsPanel.Children.Clear();
        for (var i = 0; i < tasks.Count; i++)
        {
            var t = tasks[i];
            var row = new Grid { Margin = i > 0 ? new Thickness(0, 8, 0, 0) : new Thickness(0) };
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            var left = new StackPanel();
            var title = string.IsNullOrWhiteSpace(t.VariantLabel) ? t.Name : $"{t.Name}  ·  {t.VariantLabel}";
            left.Children.Add(new TextBlock
            {
                Text = title,
                FontSize = 12,
                FontWeight = FontWeights.SemiBold,
                Foreground = ThemeManager.Brush(_theme.TextPrimary),
                TextTrimming = TextTrimming.CharacterEllipsis,
            });

            var detail = FormatTaskDetail(t);
            left.Children.Add(new TextBlock
            {
                Text = detail,
                FontSize = 11,
                Foreground = string.Equals(t.Status, "failed", StringComparison.OrdinalIgnoreCase)
                    ? Brushes.IndianRed
                    : ThemeManager.Brush(_theme.TextSecondary),
                Margin = new Thickness(0, 2, 0, 4),
                TextTrimming = TextTrimming.CharacterEllipsis,
            });

            left.Children.Add(new ProgressBar
            {
                Height = 3,
                Minimum = 0,
                Maximum = 100,
                Value = t.Percent,
                Background = ThemeManager.Brush(_theme.Border),
                Foreground = ThemeManager.Brush(_theme.Accent),
            });
            Grid.SetColumn(left, 0);
            row.Children.Add(left);

            var btns = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(12, 0, 0, 0),
            };

            var isDownloading = string.Equals(t.Status, "downloading", StringComparison.OrdinalIgnoreCase);
            var isFailed = string.Equals(t.Status, "failed", StringComparison.OrdinalIgnoreCase);
            var toggleBtn = new Button
            {
                Content = isDownloading ? I18n.T("Str_DlPause") : (isFailed ? I18n.T("Str_DlRetry") : I18n.T("Str_DlResume")),
                Style = (Style)FindResource("PillBtn"),
                Padding = new Thickness(11, 4.5, 11, 4.5),
                FontSize = 11.5,
                Background = isDownloading ? ThemeManager.Brush(_theme.PillBg) : ThemeManager.Brush(_theme.Accent),
                Foreground = isDownloading ? ThemeManager.Brush(_theme.TextPrimary) : Brushes.White,
                Margin = new Thickness(0, 0, 6, 0),
            };
            var capId = t.Id;
            var capSrc = string.IsNullOrWhiteSpace(t.DownloadSource) ? _downloadSource : t.DownloadSource;
            toggleBtn.Click += async (_, _) =>
            {
                if (isDownloading)
                    await DownloadQueueService.PauseAsync(AppContext.BaseDirectory, capId);
                else
                    await DownloadQueueService.StartAsync(AppContext.BaseDirectory, capId, capSrc);
                await PollDownloadQueueAsync();
            };
            btns.Children.Add(toggleBtn);

            var cancelBtn = new Button
            {
                Content = I18n.T("Str_Cancel"),
                Style = (Style)FindResource("PillBtn"),
                Padding = new Thickness(11, 4.5, 11, 4.5),
                FontSize = 11.5,
                Background = ThemeManager.Brush(_theme.PillBg),
                Foreground = ThemeManager.Brush(_theme.TextSecondary),
            };
            cancelBtn.Click += async (_, _) =>
            {
                await DownloadQueueService.CancelAsync(AppContext.BaseDirectory, capId);
                await PollDownloadQueueAsync();
            };
            btns.Children.Add(cancelBtn);

            Grid.SetColumn(btns, 1);
            row.Children.Add(btns);
            ActiveDownloadsPanel.Children.Add(row);
        }
    }

    private static string FormatTaskDetail(DownloadTaskSnapshot t)
    {
        var pctText = $"{t.Percent:F0}%";
        var sizePart = t.TotalBytes > 0
            ? $"{DownloadQueueService.FormatBytes(t.ReceivedBytes)} / {DownloadQueueService.FormatBytes(t.TotalBytes)} ({pctText})"
            : pctText;
        var spd = DownloadQueueService.FormatSpeed(t.SpeedBytesPerSec);
        if (string.Equals(t.Status, "downloading", StringComparison.OrdinalIgnoreCase))
            return string.IsNullOrEmpty(spd) ? $"{t.Phase} · {sizePart}" : $"{t.Phase} · {sizePart} · {spd}";
        if (string.Equals(t.Status, "paused", StringComparison.OrdinalIgnoreCase))
            return $"{I18n.T("Str_DlPaused")} · {sizePart}";
        return $"{I18n.T("Str_DlFailed")}：{t.Phase}";
    }

    private void RefreshAllStates()
    {
        foreach (var grp in _allGroups)
            RefreshGroupCard(grp);
    }

    private void RefreshGroupCard(GroupCardVm grp)
    {
        var item = grp.Selected;
        if (grp.SizeBadge != null) grp.SizeBadge.Text = item.SizeText;
        if (grp.DescText != null) grp.DescText.Text = LocalizedDesc(item);

        if (_liveTasks.TryGetValue(item.Id, out var task))
        {
            var isDownloading = string.Equals(task.Status, "downloading", StringComparison.OrdinalIgnoreCase);
            var isFailed = string.Equals(task.Status, "failed", StringComparison.OrdinalIgnoreCase);

            if (grp.CancelButton != null)
                grp.CancelButton.Visibility = Visibility.Visible;

            if (grp.ActionButton != null)
            {
                grp.ActionButton.Content = isDownloading
                    ? I18n.T("Str_DlPause")
                    : (isFailed ? I18n.T("Str_DlRetry") : I18n.T("Str_DlResume"));
                grp.ActionButton.IsEnabled = true;
                grp.ActionButton.Background = isDownloading
                    ? ThemeManager.Brush(_theme.PillBg)
                    : ThemeManager.Brush(_theme.Accent);
                grp.ActionButton.Foreground = isDownloading
                    ? ThemeManager.Brush(_theme.TextPrimary)
                    : Brushes.White;
            }
            if (grp.ProgressBar != null)
            {
                grp.ProgressBar.Visibility = Visibility.Visible;
                grp.ProgressBar.Value = task.Percent;
            }
            if (grp.StateText != null)
            {
                grp.StateText.Text = FormatTaskDetail(task);
                grp.StateText.Foreground = isFailed
                    ? Brushes.IndianRed
                    : ThemeManager.Brush(_theme.Accent);
            }
            return;
        }

        if (grp.CancelButton != null)
            grp.CancelButton.Visibility = Visibility.Collapsed;

        if (grp.ProgressBar != null)
            grp.ProgressBar.Visibility = Visibility.Collapsed;

        var matched = _manager.FindInstalledFile(item, ExtraPathsFor(item));
        var installed = matched != null;
        var insideManaged = matched != null && _manager.IsManagedInstall(item, matched);

        if (grp.ActionButton != null)
        {
            if (installed && insideManaged)
            {
                grp.ActionButton.Content = I18n.T("Str_Delete");
                grp.ActionButton.IsEnabled = true;
                grp.ActionButton.Background = ThemeManager.Brush(_theme.PillBg);
                grp.ActionButton.Foreground = ThemeManager.Brush(_theme.TextPrimary);
            }
            else if (installed)
            {
                grp.ActionButton.Content = I18n.T("Str_CompExists");
                grp.ActionButton.IsEnabled = false;
                grp.ActionButton.Background = ThemeManager.Brush(_theme.PillBg);
                grp.ActionButton.Foreground = ThemeManager.Brush(_theme.TextMuted);
            }
            else
            {
                grp.ActionButton.Content = I18n.T("Str_CompDownload");
                grp.ActionButton.IsEnabled = true;
                grp.ActionButton.Background = ThemeManager.Brush(_theme.Accent);
                grp.ActionButton.Foreground = Brushes.White;
            }
        }

        if (grp.StateText != null)
        {
            if (!installed)
            {
                grp.StateText.Text = I18n.T("Str_CompNotInstalled");
                grp.StateText.Foreground = ThemeManager.Brush(_theme.TextMuted);
            }
            else if (string.Equals(item.Kind, "ocr-engine", StringComparison.OrdinalIgnoreCase))
            {
                grp.StateText.Text = I18n.T("Str_CompInstalledEngine");
                grp.StateText.Foreground = ThemeManager.Brush(_theme.Accent);
            }
            else if (string.Equals(item.Kind, "ocr-model", StringComparison.OrdinalIgnoreCase))
            {
                var folderName = Path.GetFileName(Path.GetDirectoryName(matched!) ?? item.Target);
                grp.StateText.Text = insideManaged
                    ? I18n.Format("Str_CompInstalledOcr", folderName)
                    : I18n.Format("Str_CompExternalOcr", folderName);
                grp.StateText.Foreground = ThemeManager.Brush(_theme.Accent);
            }
            else
            {
                var fileName = Path.GetFileName(matched!);
                grp.StateText.Text = insideManaged
                    ? (string.Equals(fileName, item.CheckFile, StringComparison.OrdinalIgnoreCase)
                        ? I18n.T("Str_CompInstalledModels")
                        : I18n.Format("Str_CompInstalledMatched", fileName))
                    : I18n.Format("Str_CompExternalModel", fileName);
                grp.StateText.Foreground = ThemeManager.Brush(_theme.Accent);
            }
        }
    }

    private Task ToggleGroupAsync(GroupCardVm grp) => DownloadByItemAsync(grp.Selected);

    private async Task DownloadByItemAsync(ComponentItem item)
    {
        var grp = _allGroups.FirstOrDefault(g => g.Variants.Any(v => v.Id == item.Id));

        if (_liveTasks.TryGetValue(item.Id, out var task))
        {
            if (string.Equals(task.Status, "downloading", StringComparison.OrdinalIgnoreCase))
            {
                await DownloadQueueService.PauseAsync(AppContext.BaseDirectory, item.Id);
                StatusText.Text = I18n.T("Str_DlPaused");
            }
            else
            {
                await DownloadQueueService.StartAsync(AppContext.BaseDirectory, item.Id, _downloadSource);
                StatusText.Text = I18n.T("Str_CompDownloading");
            }
            await PollDownloadQueueAsync();
            return;
        }

        var matched = _manager.FindInstalledFile(item, ExtraPathsFor(item));
        if (matched != null)
        {
            if (!_manager.IsManagedInstall(item, matched)) return;

            var label = string.Equals(item.Kind, "ocr-model", StringComparison.OrdinalIgnoreCase)
                ? $"ocr-models\\{Path.GetFileName(Path.GetDirectoryName(matched) ?? "")}"
                : string.Equals(item.Kind, "vision-model", StringComparison.OrdinalIgnoreCase)
                    ? $"vision-models\\{Path.GetFileName(Path.GetDirectoryName(matched) ?? "")}"
                    : string.Equals(item.Kind, "ocr-engine", StringComparison.OrdinalIgnoreCase)
                        ? "ocr-engine"
                        : $"text-models\\{Path.GetFileName(matched)}";

            var ok = MessageBox.Show(this,
                I18n.Format("Str_CompDelBody", label),
                I18n.T("Str_CompDelTitle"), MessageBoxButton.OKCancel, MessageBoxImage.Question);
            if (ok != MessageBoxResult.OK) return;

            try
            {
                if (string.Equals(item.Kind, "ocr-engine", StringComparison.OrdinalIgnoreCase)
                    || string.Equals(item.Kind, "ocr-model", StringComparison.OrdinalIgnoreCase))
                {
                    await OfflineOcrClient.ShutdownWorkerAsync();
                }

                _manager.Remove(item);
                StatusText.Text = I18n.Format("Str_CompDeleted", label);
                NotifyModelsChanged();
            }
            catch (Exception ex)
            {
                StatusText.Text = I18n.Format("Str_CompDelFail", ex.Message);
            }
            if (grp != null) RefreshGroupCard(grp);
            return;
        }

        await DownloadQueueService.StartAsync(AppContext.BaseDirectory, item.Id, _downloadSource);
        StatusText.Text = $"{LocalizedName(item)} · {I18n.T("Str_DlBgHint")}";
        await PollDownloadQueueAsync();
    }

    private void NotifyModelsChanged()
    {
        try { ModelsChanged?.Invoke(); } catch { }
        _ = AppIpcClient.SendAsync("NOTIFY_MODELS_CHANGED");
    }

    private void OnCloseClick(object sender, RoutedEventArgs e) => Close();
}
