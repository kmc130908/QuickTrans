using System.IO;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using QuickTrans.Models;
using QuickTrans.Services;

namespace QuickTrans.Views;

/// <summary>
/// 模型与离线 OCR 下载管理：
/// 列出全部推荐翻译模型与外置离线 OCR 组件，支持国内源 / 国际源切换、断点续传与完整性校验。
/// </summary>
public partial class ComponentWindow : Window
{
    private readonly ComponentManager _manager;
    private readonly ComponentManifest _manifest;
    private readonly List<string> _extraModelPaths;
    private readonly List<string> _extraVisionPaths = new();
    private readonly List<string> _extraOcrDirs;
    private readonly ThemeManager.Palette _theme;
    private readonly Dictionary<string, ProgressBar> _bars = new();
    private readonly Dictionary<string, Button> _buttons = new();
    private readonly Dictionary<string, TextBlock> _states = new();
    private readonly SmoothScrollController _smoothScroll;
    private StackPanel _panelTrans = new();
    private StackPanel _panelVision = new();
    private StackPanel _panelOcr = new();
    private string _activeCategory = "model";
    public string ActiveCategory => _activeCategory;
    private string _downloadSource = "cn";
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

        _loading = true;
        DownloadSourceBox.SelectedIndex = _downloadSource == "global" ? 1 : 0;
        _loading = false;

        // 翻译推理引擎已随安装包/内置部署，无需向用户展示引擎下载项
        _manifest.Components.RemoveAll(c => string.Equals(c.Kind, "engine", StringComparison.OrdinalIgnoreCase));

        ApplyTheme();
        BuildList();
        SelectCategory(string.IsNullOrWhiteSpace(initialCategory) ? "model" : initialCategory);
    }

    /// <summary>
    /// 安装向导里勾选了要下载的模型时，由 App 带参数启动本窗口，显示后自动开始下载。
    /// </summary>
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

                SelectCategory(CategoryForItem(item));
                await ToggleAsync(item);
            }
        };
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
        HintText.Foreground = ThemeManager.Brush(_theme.TextSecondary);
        FooterBorder.Background = ThemeManager.Brush(_theme.WindowBg);
        StatusText.Foreground = ThemeManager.Brush(_theme.TextMuted);
        CloseBtn.Background = ThemeManager.Brush(_theme.PillBg);
        CloseBtn.Foreground = ThemeManager.Brush(_theme.TextPrimary);
        CategoryTabBar.Background = ThemeManager.Brush(_theme.CardBg);
        CategoryTabBar.BorderBrush = ThemeManager.Brush(_theme.Border);
    }

    private void OnCategoryTabClick(object sender, RoutedEventArgs e)
    {
        if (sender is Button btn && btn.Tag is string cat)
            SelectCategory(cat);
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
        _panelVision.Visibility = norm == "vision" ? Visibility.Visible : Visibility.Collapsed;
        _panelOcr.Visibility = norm == "ocr" ? Visibility.Visible : Visibility.Collapsed;

        var activeBg = ThemeManager.Brush(_theme.AccentSoftBg);
        var activeFg = ThemeManager.Brush(_theme.Accent);
        var idleBg = Brushes.Transparent;
        var idleFg = ThemeManager.Brush(_theme.TextSecondary);

        (Button Btn, string Key)[] tabs =
        {
            (TabTransBtn, "model"),
            (TabVisionBtn, "vision"),
            (TabOcrBtn, "ocr"),
        };
        foreach (var (btn, key) in tabs)
        {
            var on = key == norm;
            btn.Background = on ? activeBg : idleBg;
            btn.Foreground = on ? activeFg : idleFg;
            btn.FontWeight = on ? FontWeights.SemiBold : FontWeights.Normal;
        }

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

    private void BuildList()
    {
        ListPanel.Children.Clear();
        _bars.Clear();
        _buttons.Clear();
        _states.Clear();

        var translationModels = _manifest.Components
            .Where(c => string.Equals(c.Kind, "model", StringComparison.OrdinalIgnoreCase))
            .ToList();
        var visionModels = _manifest.Components
            .Where(c => string.Equals(c.Kind, "vision-model", StringComparison.OrdinalIgnoreCase))
            .ToList();
        var ocrComponents = _manifest.Components
            .Where(c => string.Equals(c.Kind, "ocr-engine", StringComparison.OrdinalIgnoreCase)
                     || string.Equals(c.Kind, "ocr-model", StringComparison.OrdinalIgnoreCase))
            .ToList();

        TabTransBtn.Content = I18n.Format("Str_CompTabTransFmt", translationModels.Count);
        TabVisionBtn.Content = I18n.Format("Str_CompTabVisionFmt", visionModels.Count);
        TabOcrBtn.Content = I18n.Format("Str_CompTabOcrFmt", ocrComponents.Count);

        _panelTrans = new StackPanel();
        AddSectionHeader(_panelTrans, I18n.T("Str_CompSecTrans"));
        foreach (var item in translationModels)
            _panelTrans.Children.Add(BuildCard(item));

        _panelVision = new StackPanel();
        AddSectionHeader(_panelVision, I18n.T("Str_CompSecVision"));
        foreach (var item in visionModels)
            _panelVision.Children.Add(BuildCard(item));

        _panelOcr = new StackPanel();
        AddSectionHeader(_panelOcr, I18n.T("Str_CompSecOcr"));
        foreach (var item in ocrComponents)
            _panelOcr.Children.Add(BuildCard(item));

        ListPanel.Children.Add(_panelTrans);
        ListPanel.Children.Add(_panelVision);
        ListPanel.Children.Add(_panelOcr);

        RefreshStates();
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

    private Border BuildCard(ComponentItem item)
    {
        var grid = new Grid();
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var left = new StackPanel();
        var nameRow = new StackPanel { Orientation = Orientation.Horizontal };
        nameRow.Children.Add(new TextBlock
        {
            Text = LocalizedName(item),
            FontSize = 13.5,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeManager.Brush(_theme.TextPrimary),
            VerticalAlignment = VerticalAlignment.Center,
        });
        nameRow.Children.Add(new TextBlock
        {
            Text = item.SizeText,
            FontSize = 11,
            Foreground = ThemeManager.Brush(_theme.TextMuted),
            Margin = new Thickness(8, 0, 0, 0),
            VerticalAlignment = VerticalAlignment.Center,
        });
        left.Children.Add(nameRow);

        left.Children.Add(new TextBlock
        {
            Text = LocalizedDesc(item),
            FontSize = 11.5,
            Foreground = ThemeManager.Brush(_theme.TextSecondary),
            Margin = new Thickness(0, 5, 0, 0),
            TextWrapping = TextWrapping.Wrap,
        });

        var state = new TextBlock
        {
            FontSize = 11,
            Foreground = ThemeManager.Brush(_theme.TextMuted),
            Margin = new Thickness(0, 6, 0, 0),
            TextWrapping = TextWrapping.Wrap,
        };
        left.Children.Add(state);
        _states[item.Id] = state;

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
        _bars[item.Id] = bar;

        Grid.SetColumn(left, 0);
        grid.Children.Add(left);

        var button = new Button
        {
            Content = I18n.T("Str_CompDownload"),
            Style = (Style)FindResource("PillBtn"),
            Padding = new Thickness(16, 6, 16, 6),
            FontSize = 12,
            Background = ThemeManager.Brush(_theme.Accent),
            Foreground = Brushes.White,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(14, 0, 0, 0),
        };
        button.Click += async (_, _) => await ToggleAsync(item);
        _buttons[item.Id] = button;

        Grid.SetColumn(button, 1);
        grid.Children.Add(button);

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

    private void RefreshStates()
    {
        foreach (var item in _manifest.Components)
        {
            var matched = _manager.FindInstalledFile(item, ExtraPathsFor(item));
            var installed = matched != null;
            var insideManaged = matched != null && _manager.IsManagedInstall(item, matched);

            if (_buttons.TryGetValue(item.Id, out var button))
            {
                if (installed && insideManaged)
                {
                    button.Content = I18n.T("Str_Delete");
                    button.IsEnabled = true;
                    button.Background = ThemeManager.Brush(_theme.PillBg);
                    button.Foreground = ThemeManager.Brush(_theme.TextPrimary);
                }
                else if (installed)
                {
                    button.Content = I18n.T("Str_CompExists");
                    button.IsEnabled = false;
                    button.Background = ThemeManager.Brush(_theme.PillBg);
                    button.Foreground = ThemeManager.Brush(_theme.TextMuted);
                }
                else
                {
                    button.Content = I18n.T("Str_CompDownload");
                    button.IsEnabled = true;
                    button.Background = ThemeManager.Brush(_theme.Accent);
                    button.Foreground = Brushes.White;
                }
            }

            if (_states.TryGetValue(item.Id, out var state))
            {
                if (!installed)
                {
                    state.Text = I18n.T("Str_CompNotInstalled");
                    state.Foreground = ThemeManager.Brush(_theme.TextMuted);
                }
                else if (string.Equals(item.Kind, "ocr-engine", StringComparison.OrdinalIgnoreCase))
                {
                    state.Text = I18n.T("Str_CompInstalledEngine");
                    state.Foreground = ThemeManager.Brush(_theme.Accent);
                }
                else if (string.Equals(item.Kind, "ocr-model", StringComparison.OrdinalIgnoreCase))
                {
                    var folderName = Path.GetFileName(Path.GetDirectoryName(matched!) ?? item.Target);
                    state.Text = insideManaged
                        ? I18n.Format("Str_CompInstalledOcr", folderName)
                        : I18n.Format("Str_CompExternalOcr", folderName);
                    state.Foreground = ThemeManager.Brush(_theme.Accent);
                }
                else
                {
                    var fileName = Path.GetFileName(matched!);
                    state.Text = insideManaged
                        ? (string.Equals(fileName, item.CheckFile, StringComparison.OrdinalIgnoreCase)
                            ? I18n.T("Str_CompInstalledModels")
                            : I18n.Format("Str_CompInstalledMatched", fileName))
                        : I18n.Format("Str_CompExternalModel", fileName);
                    state.Foreground = ThemeManager.Brush(_theme.Accent);
                }
            }
        }
    }

    private async Task ToggleAsync(ComponentItem item)
    {
        var matched = _manager.FindInstalledFile(item, ExtraPathsFor(item));
        if (matched != null)
        {
            if (!_manager.IsManagedInstall(item, matched)) return;

            var label = string.Equals(item.Kind, "ocr-model", StringComparison.OrdinalIgnoreCase)
                ? $"ocr-models\\{Path.GetFileName(Path.GetDirectoryName(matched) ?? "")}"
                : string.Equals(item.Kind, "vision-model", StringComparison.OrdinalIgnoreCase)
                    ? $"models\\{Path.GetFileName(Path.GetDirectoryName(matched) ?? "")}"
                    : string.Equals(item.Kind, "ocr-engine", StringComparison.OrdinalIgnoreCase)
                        ? "ocr-engine"
                        : $"models\\{Path.GetFileName(matched)}";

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
            }
            catch (Exception ex)
            {
                StatusText.Text = I18n.Format("Str_CompDelFail", ex.Message);
            }
            RefreshStates();
            return;
        }

        if (!_buttons.TryGetValue(item.Id, out var button)) return;
        var bar = _bars[item.Id];
        var stateText = _states[item.Id];

        button.IsEnabled = false;
        button.Content = I18n.T("Str_CompDownloading");
        bar.Visibility = Visibility.Visible;
        bar.Value = 0;

        var progress = new Progress<DownloadProgress>(p =>
        {
            bar.Value = p.Percent;
            stateText.Text = p.Total > 0
                ? $"{p.Phase}  {p.Received / 1024.0 / 1024:F1} / {p.Total / 1024.0 / 1024:F1} MB ({p.Percent:F0}%)"
                : p.Phase;
        });

        try
        {
            await _manager.DownloadAsync(item, progress, _downloadSource);
            StatusText.Text = I18n.Format("Str_CompDone", LocalizedName(item));
        }
        catch (OperationCanceledException)
        {
            StatusText.Text = I18n.T("Str_CompCancelled");
        }
        catch (Exception ex)
        {
            StatusText.Text = I18n.Format("Str_CompFail", ex.Message);
        }
        finally
        {
            button.IsEnabled = true;
            bar.Visibility = Visibility.Collapsed;
            RefreshStates();
        }
    }

    private void OnCloseClick(object sender, RoutedEventArgs e) => Close();
}
