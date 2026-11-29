using System.IO;
using System.Windows;
using System.Windows.Controls;
using QuickTrans.Models;
using QuickTrans.Services;

namespace QuickTrans.Views;

/// <summary>
/// 首次使用的四页引导：核心触发 / 词典与效率功能 / 主题与免打扰 / 模型与接口。
/// 只在第一次启动时出现，看完或跳过都算已读；也可在设置页随时重新打开。
/// </summary>
public partial class WelcomeWindow : Window
{
    private const int PageCount = 4;
    private int _page;
    private readonly ThemeManager.Palette _theme;

    public WelcomeWindow(string? themeSetting = null)
    {
        InitializeComponent();
        UiQualityHelper.AttachWindowQuality(this);
        var cfg = AppConfig.Load();
        I18n.Apply(cfg.UiLanguage, Resources);
        ThemeManager.ApplyFontScale(Resources, cfg.UiFontScale);
        UiQualityHelper.ApplyWindowIcon(this, cfg.TrayIconStyle);
        _theme = ThemeManager.Resolve(themeSetting ?? cfg.Theme);
        ApplyTheme();
        ApplyEngineHint();
        BuildDots();
        ShowPage(0);
    }

    private void ApplyTheme()
    {
        Resources["BrushWindowBg"] = ThemeManager.Brush(_theme.WindowBg);
        Resources["BrushCardBg"] = ThemeManager.Brush(_theme.CardBg);
        Resources["BrushBorder"] = ThemeManager.Brush(_theme.Border);
        Resources["BrushTextPrimary"] = ThemeManager.Brush(_theme.TextPrimary);
        Resources["BrushTextSecondary"] = ThemeManager.Brush(_theme.TextSecondary);
        Resources["BrushTextMuted"] = ThemeManager.Brush(_theme.TextMuted);
        Resources["BrushAccent"] = ThemeManager.Brush(_theme.Accent);
        Resources["BrushAccentSoft"] = ThemeManager.Brush(_theme.AccentSoftBg);
        Resources["BrushPillBg"] = ThemeManager.Brush(_theme.PillBg);
        ThemeManager.ApplyPopupSurfaceBrushes(Resources, _theme);
        UiQualityHelper.ApplyDwmTheme(this, _theme.IsDark, _theme.WindowBg);
    }

    /// <summary>根据当前内置引擎类型（Vulkan / CUDA / CPU）动态展示加速说明。</summary>
    private void ApplyEngineHint()
    {
        var backend = EngineManager.GetGpuBackendKind(Path.Combine(AppContext.BaseDirectory, "engine"));
        if (string.Equals(backend, "Vulkan", StringComparison.OrdinalIgnoreCase))
        {
            AccelTitle.Text = I18n.T("Str_WelP4AccelVulkanTitle");
            AccelDesc.Text = I18n.T("Str_WelP4AccelVulkanDesc");
        }
        else if (string.Equals(backend, "CUDA", StringComparison.OrdinalIgnoreCase))
        {
            AccelTitle.Text = I18n.T("Str_WelP4AccelCudaTitle");
            AccelDesc.Text = I18n.T("Str_WelP4AccelCudaDesc");
        }
        else
        {
            AccelTitle.Text = I18n.T("Str_WelP4AccelCpuTitle");
            AccelDesc.Text = I18n.T("Str_WelP4AccelCpuDesc");
        }
    }

    private void BuildDots()
    {
        DotPanel.Children.Clear();
        for (var i = 0; i < PageCount; i++)
        {
            DotPanel.Children.Add(new Border
            {
                Width = 7,
                Height = 7,
                CornerRadius = new CornerRadius(4),
                Margin = new Thickness(0, 0, 6, 0),
                Background = ThemeManager.Brush(_theme.Border),
            });
        }
    }

    private void ShowPage(int index)
    {
        _page = index;

        Page1.Visibility = index == 0 ? Visibility.Visible : Visibility.Collapsed;
        Page2.Visibility = index == 1 ? Visibility.Visible : Visibility.Collapsed;
        Page3.Visibility = index == 2 ? Visibility.Visible : Visibility.Collapsed;
        Page4.Visibility = index == 3 ? Visibility.Visible : Visibility.Collapsed;

        PrevButton.Visibility = index == 0 ? Visibility.Collapsed : Visibility.Visible;
        SkipButton.Visibility = index == PageCount - 1 ? Visibility.Collapsed : Visibility.Visible;
        NextButton.Content = index == PageCount - 1 ? I18n.T("Str_WelStart") : I18n.T("Str_WelNext");

        for (var i = 0; i < DotPanel.Children.Count; i++)
        {
            if (DotPanel.Children[i] is Border dot)
            {
                var active = i == index;
                dot.Width = active ? 18 : 7;
                dot.Background = active
                    ? ThemeManager.Brush(_theme.Accent)
                    : ThemeManager.Brush(_theme.Border);
            }
        }
    }

    private void OnPrevClick(object sender, RoutedEventArgs e) => ShowPage(Math.Max(0, _page - 1));

    private void OnNextClick(object sender, RoutedEventArgs e)
    {
        if (_page >= PageCount - 1)
        {
            Close();
            return;
        }
        ShowPage(_page + 1);
    }

    private void OnSkipClick(object sender, RoutedEventArgs e) => Close();
}
