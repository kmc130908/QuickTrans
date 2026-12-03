using System.Windows;
using System.Windows.Controls;
using System.Windows.Interop;
using QuickTrans.Models;
using QuickTrans.Services;

namespace QuickTrans.Views;

public partial class HistoryWindow : Window
{
    private ThemeManager.Palette _theme;
    private double _fontScale = 1.0;
    private int _activeTab = 0; // 0 = 翻译历史, 1 = OCR 历史
    private List<HistoryItem> _all = new();
    private List<OcrHistoryItem> _allOcr = new();
    private HwndSource? _hwndSource;

    public HistoryWindow(string? themeSetting = "system")
    {
        InitializeComponent();
        UiQualityHelper.AttachWindowQuality(this);
        UiQualityHelper.AttachSmoothScroll(HistoryScroll);
        var cfg = AppConfig.Load();
        I18n.Apply(cfg.UiLanguage, Resources);
        _fontScale = cfg.UiFontScale;
        ThemeManager.ApplyFontScale(Resources, _fontScale);
        UiQualityHelper.ApplyWindowIcon(this, cfg.TrayIconStyle);
        _theme = ThemeManager.Resolve(themeSetting);
        ApplyTheme(themeSetting);

        Loaded += (_, _) => Dispatcher.BeginInvoke(
            new Action(Reload),
            System.Windows.Threading.DispatcherPriority.Background);

        SourceInitialized += (_, _) =>
        {
            var hwnd = new WindowInteropHelper(this).Handle;
            _hwndSource = HwndSource.FromHwnd(hwnd);
            _hwndSource?.AddHook(WndProc);
        };
        Closed += (_, _) =>
        {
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
            string theme;
            if (code < 0)
            {
                var cfg = AppConfig.Load();
                I18n.Apply(cfg.UiLanguage, Resources);
                theme = cfg.Theme;
                _fontScale = cfg.UiFontScale;
                ThemeManager.ApplyFontScale(Resources, _fontScale);
                UiQualityHelper.ApplyWindowIcon(this, cfg.TrayIconStyle);
            }
            else
            {
                theme = ThemeManager.FromCode(code);
            }
            ApplyTheme(theme);
            Render();
            handled = true;
        }
        return IntPtr.Zero;
    }

    public void ApplyTheme(string? themeSetting)
    {
        _theme = ThemeManager.Resolve(themeSetting);
        Resources["BrushBorder"] = ThemeManager.Brush(_theme.Border);
        Resources["BrushTextMuted"] = ThemeManager.Brush(_theme.TextMuted);
        Resources["BrushAccent"] = ThemeManager.Brush(_theme.Accent);
        ThemeManager.ApplyPopupSurfaceBrushes(Resources, _theme);
        Background = ThemeManager.Brush(_theme.WindowBg);
        UiQualityHelper.ApplyDwmTheme(this, _theme.IsDark, _theme.WindowBg);
        SearchBorder.Background = ThemeManager.Brush(_theme.InputBg);
        SearchIcon.SetValue(System.Windows.Documents.TextElement.ForegroundProperty, ThemeManager.Brush(_theme.TextMuted));
        SearchBox.Foreground = ThemeManager.Brush(_theme.TextPrimary);
        SearchBox.CaretBrush = ThemeManager.Brush(_theme.TextPrimary);
        SearchPlaceholder.Foreground = ThemeManager.Brush(_theme.TextMuted);

        ClearAllButton.Background = ThemeManager.Brush(_theme.PillBg);
        ClearAllButton.Foreground = ThemeManager.Brush(_theme.TextSecondary);
        CloseBtn.Background = ThemeManager.Brush(_theme.PillBg);
        CloseBtn.Foreground = ThemeManager.Brush(_theme.TextPrimary);
        StatusText.Foreground = ThemeManager.Brush(_theme.TextMuted);
        UpdateTabVisuals();
    }

    private void UpdateTabVisuals()
    {
        TabBarBorder.Background = ThemeManager.Brush(_theme.SubPanelBg);
        TabBarBorder.BorderBrush = ThemeManager.Brush(_theme.Border);

        var activeBg = ThemeManager.Brush(_theme.AccentSoftBg);
        var activeFg = ThemeManager.Brush(_theme.Accent);
        var inactiveBg = System.Windows.Media.Brushes.Transparent;
        var inactiveFg = ThemeManager.Brush(_theme.TextSecondary);

        TabTranslateBtn.Background = _activeTab == 0 ? activeBg : inactiveBg;
        TabTranslateBtn.Foreground = _activeTab == 0 ? activeFg : inactiveFg;
        TabTranslateBtn.FontWeight = _activeTab == 0 ? FontWeights.SemiBold : FontWeights.Normal;

        TabOcrBtn.Background = _activeTab == 1 ? activeBg : inactiveBg;
        TabOcrBtn.Foreground = _activeTab == 1 ? activeFg : inactiveFg;
        TabOcrBtn.FontWeight = _activeTab == 1 ? FontWeights.SemiBold : FontWeights.Normal;
    }

    private void OnTabClick(object sender, RoutedEventArgs e)
    {
        if (sender is Button btn && int.TryParse(btn.Tag?.ToString(), out var tab) && tab != _activeTab)
        {
            _activeTab = tab;
            UpdateTabVisuals();
            Render();
        }
    }

    private void Reload()
    {
        _all = HistoryService.Load();
        _allOcr = HistoryService.LoadOcr();
        Render();
    }

    private void Render()
    {
        ListPanel.Children.Clear();
        var kw = SearchBox.Text?.Trim() ?? "";
        SearchPlaceholder.Visibility = string.IsNullOrEmpty(kw) ? Visibility.Visible : Visibility.Collapsed;

        if (_activeTab == 1)
        {
            RenderOcr(kw);
            return;
        }

        var filtered = string.IsNullOrEmpty(kw)
            ? _all
            : _all.Where(x =>
                x.Source.Contains(kw, StringComparison.OrdinalIgnoreCase)
                || x.Result.Contains(kw, StringComparison.OrdinalIgnoreCase)).ToList();

        StatusText.Text = string.IsNullOrEmpty(kw)
            ? I18n.Format("Str_HistoryCountFmt", _all.Count)
            : I18n.Format("Str_HistoryMatchFmt", filtered.Count, _all.Count);

        if (filtered.Count == 0)
        {
            ListPanel.Children.Add(BuildEmptyHint(_all.Count == 0 ? I18n.T("Str_HistoryEmpty") : I18n.T("Str_HistoryNoMatch")));
            return;
        }

        foreach (var item in filtered)
            ListPanel.Children.Add(BuildCard(item));
    }

    private void RenderOcr(string kw)
    {
        var filtered = string.IsNullOrEmpty(kw)
            ? _allOcr
            : _allOcr.Where(x => x.Text.Contains(kw, StringComparison.OrdinalIgnoreCase)).ToList();

        StatusText.Text = string.IsNullOrEmpty(kw)
            ? I18n.Format("Str_OcrHistoryCountFmt", _allOcr.Count)
            : I18n.Format("Str_OcrHistoryMatchFmt", filtered.Count, _allOcr.Count);

        if (filtered.Count == 0)
        {
            ListPanel.Children.Add(BuildEmptyHint(_allOcr.Count == 0 ? I18n.T("Str_OcrHistoryEmpty") : I18n.T("Str_HistoryNoMatch")));
            return;
        }

        foreach (var item in filtered)
            ListPanel.Children.Add(BuildOcrCard(item));
    }

    private TextBlock BuildEmptyHint(string text) => new()
    {
        Text = text,
        FontSize = 13,
        Foreground = ThemeManager.Brush(_theme.TextMuted),
        HorizontalAlignment = HorizontalAlignment.Center,
        Margin = new Thickness(0, 60, 0, 0),
    };

    private Border BuildCard(HistoryItem item)
    {
        var stack = new StackPanel();

        // 顶部元信息 + 操作
        var top = new Grid();
        var meta = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };

        var modeText = item.Mode switch
        {
            "dict" => I18n.T("Str_HistoryModeDict"),
            "polish" => I18n.T("Str_HistoryModePolish"),
            "explain" => I18n.T("Str_HistoryModeExplain"),
            _ => I18n.LangDisplayName(item.Target),
        };
        meta.Children.Add(new Border
        {
            Background = ThemeManager.Brush(_theme.AccentSoftBg),
            CornerRadius = new CornerRadius(5),
            Padding = new Thickness(7, 2, 7, 2),
            Child = new TextBlock
            {
                Text = modeText,
                FontSize = 10.5,
                Foreground = ThemeManager.Brush(_theme.Accent),
            },
        });
        meta.Children.Add(new TextBlock
        {
            Text = $"{item.Time:MM-dd HH:mm}  ·  {item.Engine}",
            FontFamily = (System.Windows.Media.FontFamily)FindResource("MonoFont"),
            FontSize = 10.5,
            Foreground = ThemeManager.Brush(_theme.TextMuted),
            Margin = new Thickness(8, 0, 0, 0),
            VerticalAlignment = VerticalAlignment.Center,
        });
        top.Children.Add(meta);

        var actions = new StackPanel { Orientation = Orientation.Horizontal, HorizontalAlignment = HorizontalAlignment.Right };
        var copyRes = MakeMiniBtn(I18n.T("Str_HistoryCopyRes"));
        copyRes.Click += (_, _) =>
        {
            ClipboardWatcher.SuppressFor(700);
            if (TextGrabber.TrySetClipboardText(item.Result))
                StatusText.Text = I18n.T("Str_HistoryCopiedRes");
        };
        var copySrc = MakeMiniBtn(I18n.T("Str_HistoryCopySrc"));
        copySrc.Margin = new Thickness(6, 0, 0, 0);
        copySrc.Click += (_, _) =>
        {
            ClipboardWatcher.SuppressFor(700);
            if (TextGrabber.TrySetClipboardText(item.Source))
                StatusText.Text = I18n.T("Str_HistoryCopiedSrc");
        };
        var del = MakeMiniBtn(I18n.T("Str_Delete"));
        del.Margin = new Thickness(6, 0, 0, 0);
        del.Click += (_, _) =>
        {
            HistoryService.Delete(item.Id);
            Reload();
        };

        actions.Children.Add(copyRes);
        actions.Children.Add(copySrc);
        actions.Children.Add(del);
        top.Children.Add(actions);
        stack.Children.Add(top);

        // 原文
        stack.Children.Add(new TextBlock
        {
            Text = item.Source,
            FontSize = Math.Round(12.5 * _fontScale, 1),
            Foreground = ThemeManager.Brush(_theme.TextSecondary),
            TextWrapping = TextWrapping.Wrap,
            MaxHeight = 58,
            TextTrimming = TextTrimming.CharacterEllipsis,
            Margin = new Thickness(0, 8, 0, 0),
        });

        // 分隔线
        stack.Children.Add(new Border
        {
            Height = 1,
            Background = ThemeManager.Brush(_theme.Divider),
            Margin = new Thickness(0, 7, 0, 7),
        });

        // 译文
        stack.Children.Add(new TextBlock
        {
            Text = item.Result,
            FontSize = Math.Round(14.5 * _fontScale, 1),
            Foreground = ThemeManager.Brush(_theme.TextPrimary),
            TextWrapping = TextWrapping.Wrap,
            LineHeight = Math.Round(22.5 * _fontScale, 1),
        });

        return new Border
        {
            Background = ThemeManager.Brush(_theme.CardBg),
            BorderBrush = ThemeManager.Brush(_theme.Border),
            BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(10),
            Padding = new Thickness(14, 11, 14, 12),
            Margin = new Thickness(0, 0, 0, 10),
            Child = stack,
        };
    }

    private Border BuildOcrCard(OcrHistoryItem item)
    {
        var stack = new StackPanel();

        var top = new Grid();
        var meta = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
        if (!string.IsNullOrWhiteSpace(item.Engine))
        {
            meta.Children.Add(new Border
            {
                Background = ThemeManager.Brush(_theme.AccentSoftBg),
                CornerRadius = new CornerRadius(5),
                Padding = new Thickness(7, 2, 7, 2),
                Child = new TextBlock
                {
                    Text = item.Engine,
                    FontSize = 10.5,
                    Foreground = ThemeManager.Brush(_theme.Accent),
                },
            });
        }
        meta.Children.Add(new TextBlock
        {
            Text = $"{item.Time:MM-dd HH:mm}",
            FontFamily = (System.Windows.Media.FontFamily)FindResource("MonoFont"),
            FontSize = 10.5,
            Foreground = ThemeManager.Brush(_theme.TextMuted),
            Margin = new Thickness(string.IsNullOrWhiteSpace(item.Engine) ? 0 : 8, 0, 0, 0),
            VerticalAlignment = VerticalAlignment.Center,
        });
        top.Children.Add(meta);

        var actions = new StackPanel { Orientation = Orientation.Horizontal, HorizontalAlignment = HorizontalAlignment.Right };
        var copyBtn = MakeMiniBtn(I18n.T("Str_PopupCopy"));
        copyBtn.Click += async (_, _) =>
        {
            try
            {
                ClipboardWatcher.SuppressFor(1200);
                try { await AppIpcClient.SendAsync("SUPPRESS_CLIPBOARD\t1200", connectTimeoutMs: 400); } catch { }
                if (TextGrabber.TrySetClipboardText(item.Text))
                    StatusText.Text = I18n.T("Str_HistoryCopiedSrc");
            }
            catch { }
        };
        var del = MakeMiniBtn(I18n.T("Str_Delete"));
        del.Margin = new Thickness(6, 0, 0, 0);
        del.Click += (_, _) =>
        {
            HistoryService.DeleteOcr(item.Id);
            Reload();
        };

        actions.Children.Add(copyBtn);
        actions.Children.Add(del);
        top.Children.Add(actions);
        stack.Children.Add(top);

        stack.Children.Add(new TextBlock
        {
            Text = item.Text,
            FontSize = Math.Round(13.5 * _fontScale, 1),
            Foreground = ThemeManager.Brush(_theme.TextPrimary),
            TextWrapping = TextWrapping.Wrap,
            LineHeight = Math.Round(21.5 * _fontScale, 1),
            Margin = new Thickness(0, 8, 0, 0),
        });

        return new Border
        {
            Background = ThemeManager.Brush(_theme.CardBg),
            BorderBrush = ThemeManager.Brush(_theme.Border),
            BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(10),
            Padding = new Thickness(14, 11, 14, 12),
            Margin = new Thickness(0, 0, 0, 10),
            Child = stack,
        };
    }

    private Button MakeMiniBtn(string text) => new()
    {
        Content = text,
        Style = (Style)FindResource("PillBtn"),
        Background = ThemeManager.Brush(_theme.PillBg),
        Foreground = ThemeManager.Brush(_theme.TextSecondary),
        Padding = new Thickness(8, 3, 8, 3),
        FontSize = 11,
    };

    private void OnSearchChanged(object sender, TextChangedEventArgs e) => Render();

    private void OnClearAllClick(object sender, RoutedEventArgs e)
    {
        if (_activeTab == 1)
        {
            if (_allOcr.Count == 0) return;
            var okOcr = MessageBox.Show(this, I18n.T("Str_OcrHistoryClearConfirm"), I18n.T("Str_HistoryClearAll"),
                MessageBoxButton.OKCancel, MessageBoxImage.Question);
            if (okOcr != MessageBoxResult.OK) return;
            HistoryService.ClearOcr();
            Reload();
            return;
        }

        if (_all.Count == 0) return;
        var ok = MessageBox.Show(this, I18n.T("Str_HistoryClearConfirm"), I18n.T("Str_HistoryClearAll"),
            MessageBoxButton.OKCancel, MessageBoxImage.Question);
        if (ok != MessageBoxResult.OK) return;
        HistoryService.Clear();
        Reload();
    }

    private void OnCloseClick(object sender, RoutedEventArgs e) => Close();
}
