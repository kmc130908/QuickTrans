using System.Diagnostics;
using System.Runtime.InteropServices;
using Drawing = System.Drawing;
using Drawing2D = System.Drawing.Drawing2D;
using DrawingImaging = System.Drawing.Imaging;
using DrawingText = System.Drawing.Text;
using WinForms = System.Windows.Forms;

namespace QuickTrans.Services;

/// <summary>
/// 极简半透明胶囊 Toast 通知（基于 WinForms + GDI+ UpdateLayeredWindow）：
/// 1. 不抢焦点、鼠标穿透、无常驻窗口，彻底释放 GDI+ 资源，不增加待机内存。
/// 2. 同类型（相同 category）原地刷新文案与倒计时；不同类型最多垂直堆叠 2 条，互不吞字。
/// </summary>
public static class ToastNotifier
{
    private const int MaxActiveToasts = 2;
    private const int FadeInMs = 120;
    private const int FadeOutMs = 180;
    private const int TimerIntervalMs = 16;

    private static readonly List<ToastForm> ActiveToasts = new();

    public static void Show(
        string text,
        double durationSeconds = 1.5,
        string? themeSetting = "system",
        bool isError = false,
        string category = "general")
    {
        if (string.IsNullOrWhiteSpace(text)) return;

        var app = System.Windows.Application.Current;
        var disp = app?.Dispatcher;
        if (disp == null || disp.HasShutdownStarted) return;

        if (!disp.CheckAccess())
        {
            disp.BeginInvoke(() => ShowOnUiThread(text, durationSeconds, themeSetting, isError, category));
            return;
        }

        ShowOnUiThread(text, durationSeconds, themeSetting, isError, category);
    }

    private static void ShowOnUiThread(
        string text,
        double durationSeconds,
        string? themeSetting,
        bool isError,
        string category)
    {
        if (isError)
            durationSeconds = Math.Max(2.0, durationSeconds);
        else
            durationSeconds = Math.Max(0.5, durationSeconds);

        var cat = string.IsNullOrWhiteSpace(category) ? "general" : category.Trim();
        var holdMs = (int)Math.Round(durationSeconds * 1000.0);

        // 1. 同类型原地更新文案、状态色与倒计时
        var existing = ActiveToasts.FirstOrDefault(t =>
            !t.IsDisposed && string.Equals(t.Category, cat, StringComparison.OrdinalIgnoreCase));
        if (existing != null)
        {
            existing.UpdateContent(text, holdMs, themeSetting, isError);
            RepositionAll();
            return;
        }

        // 2. 不同类型超出上限时，立即关闭最旧的一条
        while (ActiveToasts.Count >= MaxActiveToasts)
        {
            var oldest = ActiveToasts[^1];
            ActiveToasts.RemoveAt(ActiveToasts.Count - 1);
            oldest.ForceClose();
        }

        // 3. 新建胶囊并插入槽位 0，其余上移
        var toast = new ToastForm(cat, text, holdMs, themeSetting, isError, OnToastClosed);
        ActiveToasts.Insert(0, toast);
        RepositionAll();
        toast.StartShow();
    }

    private static void OnToastClosed(ToastForm toast)
    {
        if (ActiveToasts.Remove(toast))
            RepositionAll();
    }

    private static void RepositionAll()
    {
        var workArea = WinForms.Screen.PrimaryScreen?.WorkingArea
            ?? new Drawing.Rectangle(0, 0, 1920, 1040);

        float scale = GetDpiScale();
        int bottomMargin = (int)Math.Round(48 * scale);
        int stackGap = (int)Math.Round(10 * scale);

        int nextBottom = workArea.Bottom - bottomMargin;
        for (int i = 0; i < ActiveToasts.Count; i++)
        {
            var t = ActiveToasts[i];
            if (t.IsDisposed) continue;
            int x = workArea.Left + (workArea.Width - t.Width) / 2;
            int y = nextBottom - t.Height;
            t.SetPosition(x, y);
            nextBottom = y - stackGap;
        }
    }

    private static float GetDpiScale()
    {
        try
        {
            using var g = Drawing.Graphics.FromHwnd(IntPtr.Zero);
            return Math.Max(1.0f, g.DpiX / 96.0f);
        }
        catch
        {
            return 1.0f;
        }
    }

    private sealed class ToastForm : WinForms.Form
    {
        private const int WS_EX_TRANSPARENT = 0x00000020;
        private const int WS_EX_TOOLWINDOW = 0x00000080;
        private const int WS_EX_TOPMOST = 0x00000008;
        private const int WS_EX_NOACTIVATE = 0x08000000;
        private const int WS_EX_LAYERED = 0x00080000;

        private const int ULW_ALPHA = 0x02;
        private const byte AC_SRC_OVER = 0x00;
        private const byte AC_SRC_ALPHA = 0x01;

        private enum AnimPhase { FadeIn, Hold, FadeOut, Done }

        private readonly Action<ToastForm> _onClosedCallback;
        private readonly WinForms.Timer _timer;
        private Drawing.Bitmap? _bitmap;
        private AnimPhase _phase = AnimPhase.FadeIn;
        private long _phaseStartTick;
        private int _holdMs;
        private byte _currentAlpha;
        private bool _forceClosed;

        public string Category { get; }

        protected override bool ShowWithoutActivation => true;

        protected override WinForms.CreateParams CreateParams
        {
            get
            {
                var cp = base.CreateParams;
                cp.ExStyle |= WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
                return cp;
            }
        }

        public ToastForm(
            string category,
            string text,
            int holdMs,
            string? themeSetting,
            bool isError,
            Action<ToastForm> onClosedCallback)
        {
            Category = category;
            _holdMs = holdMs;
            _onClosedCallback = onClosedCallback;

            FormBorderStyle = WinForms.FormBorderStyle.None;
            ShowInTaskbar = false;
            StartPosition = WinForms.FormStartPosition.Manual;
            TopMost = true;

            RenderBitmap(text, themeSetting, isError);

            _timer = new WinForms.Timer { Interval = TimerIntervalMs };
            _timer.Tick += OnTimerTick;
        }

        public void StartShow()
        {
            _phase = AnimPhase.FadeIn;
            _phaseStartTick = Environment.TickCount64;
            _currentAlpha = 0;
            Show();
            ApplyLayeredBitmap(0);
            _timer.Start();
        }

        public void UpdateContent(string text, int holdMs, string? themeSetting, bool isError)
        {
            _holdMs = holdMs;
            RenderBitmap(text, themeSetting, isError);

            if (_phase == AnimPhase.FadeOut || _phase == AnimPhase.Done)
            {
                _phase = AnimPhase.FadeIn;
                _phaseStartTick = Environment.TickCount64;
            }
            else if (_phase == AnimPhase.Hold)
            {
                _phaseStartTick = Environment.TickCount64;
                _currentAlpha = 255;
            }

            ApplyLayeredBitmap(_currentAlpha);
            if (!_timer.Enabled)
                _timer.Start();
        }

        public void SetPosition(int x, int y)
        {
            if (IsDisposed) return;
            Location = new Drawing.Point(x, y);
            if (IsHandleCreated)
                ApplyLayeredBitmap(_currentAlpha);
        }

        public void ForceClose()
        {
            if (_forceClosed || IsDisposed) return;
            _forceClosed = true;
            _timer.Stop();
            _timer.Dispose();
            _bitmap?.Dispose();
            _bitmap = null;
            Close();
            Dispose();
        }

        private void OnTimerTick(object? sender, EventArgs e)
        {
            if (IsDisposed) return;
            long elapsed = Environment.TickCount64 - _phaseStartTick;

            switch (_phase)
            {
                case AnimPhase.FadeIn:
                    if (elapsed >= FadeInMs)
                    {
                        _currentAlpha = 255;
                        _phase = AnimPhase.Hold;
                        _phaseStartTick = Environment.TickCount64;
                    }
                    else
                    {
                        _currentAlpha = (byte)Math.Clamp((int)(255.0 * elapsed / FadeInMs), 0, 255);
                    }
                    ApplyLayeredBitmap(_currentAlpha);
                    break;

                case AnimPhase.Hold:
                    if (elapsed >= _holdMs)
                    {
                        _phase = AnimPhase.FadeOut;
                        _phaseStartTick = Environment.TickCount64;
                    }
                    break;

                case AnimPhase.FadeOut:
                    if (elapsed >= FadeOutMs)
                    {
                        _currentAlpha = 0;
                        _phase = AnimPhase.Done;
                        _timer.Stop();
                        FinishAndDispose();
                    }
                    else
                    {
                        _currentAlpha = (byte)Math.Clamp((int)(255.0 * (1.0 - (double)elapsed / FadeOutMs)), 0, 255);
                        ApplyLayeredBitmap(_currentAlpha);
                    }
                    break;
            }
        }

        private void FinishAndDispose()
        {
            if (_forceClosed || IsDisposed) return;
            _forceClosed = true;
            _timer.Dispose();
            _bitmap?.Dispose();
            _bitmap = null;
            _onClosedCallback(this);
            Close();
            Dispose();
        }

        private void RenderBitmap(string text, string? themeSetting, bool isError)
        {
            float scale = GetDpiScale();
            int maxWidth = (int)Math.Round(440 * scale);
            int padX = (int)Math.Round(16 * scale);
            int padY = (int)Math.Round(9 * scale);
            int dotSize = (int)Math.Round(8 * scale);
            int dotGap = (int)Math.Round(9 * scale);
            float fontSizePx = 13.5f * scale;

            var palette = ThemeManager.Resolve(themeSetting);
            var cleanText = text.Replace("\r", " ").Replace("\n", " ").Trim();

            using var font = new Drawing.Font("Microsoft YaHei UI", fontSizePx, Drawing.FontStyle.Regular, Drawing.GraphicsUnit.Pixel);
            using var sf = new Drawing.StringFormat(Drawing.StringFormatFlags.NoWrap)
            {
                Trimming = Drawing.StringTrimming.EllipsisCharacter,
                LineAlignment = Drawing.StringAlignment.Center,
            };

            int maxTextWidth = Math.Max(60, maxWidth - padX * 2 - dotSize - dotGap);
            Drawing.SizeF textSize;
            using (var gMeasure = Drawing.Graphics.FromHwnd(IntPtr.Zero))
            {
                gMeasure.TextRenderingHint = DrawingText.TextRenderingHint.AntiAliasGridFit;
                textSize = gMeasure.MeasureString(cleanText, font, maxTextWidth, sf);
            }

            int width = Math.Min(maxWidth, padX * 2 + dotSize + dotGap + (int)Math.Ceiling(textSize.Width) + 2);
            int height = Math.Max((int)Math.Round(34 * scale), padY * 2 + (int)Math.Ceiling(textSize.Height));
            // 留出 2px 边缘防抗锯齿裁切
            width += 2;
            height += 2;

            var bmp = new Drawing.Bitmap(width, height, DrawingImaging.PixelFormat.Format32bppArgb);
            using (var g = Drawing.Graphics.FromImage(bmp))
            {
                g.SmoothingMode = Drawing2D.SmoothingMode.AntiAlias;
                g.TextRenderingHint = DrawingText.TextRenderingHint.AntiAliasGridFit;
                g.Clear(Drawing.Color.Transparent);

                var rect = new Drawing.RectangleF(1f, 1f, width - 3f, height - 3f);
                float radius = rect.Height / 2f;
                using var path = CreateCapsulePath(rect, radius);

                var bgColor = palette.IsDark
                    ? Drawing.Color.FromArgb(234, 28, 31, 40)
                    : Drawing.Color.FromArgb(240, 250, 251, 254);
                var borderColor = palette.IsDark
                    ? Drawing.Color.FromArgb(145, 76, 84, 104)
                    : Drawing.Color.FromArgb(180, palette.Border.R, palette.Border.G, palette.Border.B);
                var textColor = Drawing.Color.FromArgb(255, palette.TextPrimary.R, palette.TextPrimary.G, palette.TextPrimary.B);
                var dotColor = isError
                    ? Drawing.Color.IndianRed
                    : Drawing.Color.FromArgb(255, 76, 195, 138);

                using (var bgBrush = new Drawing.SolidBrush(bgColor))
                    g.FillPath(bgBrush, path);
                using (var borderPen = new Drawing.Pen(borderColor, Math.Max(1f, scale)))
                    g.DrawPath(borderPen, path);

                float dotX = 1f + padX;
                float dotY = 1f + (rect.Height - dotSize) / 2f;
                using (var dotBrush = new Drawing.SolidBrush(dotColor))
                    g.FillEllipse(dotBrush, dotX, dotY, dotSize, dotSize);

                var textRect = new Drawing.RectangleF(
                    dotX + dotSize + dotGap,
                    1f,
                    rect.Width - padX * 2 - dotSize - dotGap + 2f,
                    rect.Height);
                using (var textBrush = new Drawing.SolidBrush(textColor))
                    g.DrawString(cleanText, font, textBrush, textRect, sf);
            }

            _bitmap?.Dispose();
            _bitmap = bmp;
            Size = new Drawing.Size(width, height);
        }

        private static Drawing2D.GraphicsPath CreateCapsulePath(Drawing.RectangleF rect, float radius)
        {
            float d = radius * 2f;
            var path = new Drawing2D.GraphicsPath();
            path.AddArc(rect.X, rect.Y, d, d, 180, 90);
            path.AddArc(rect.Right - d, rect.Y, d, d, 270, 90);
            path.AddArc(rect.Right - d, rect.Bottom - d, d, d, 0, 90);
            path.AddArc(rect.X, rect.Bottom - d, d, d, 90, 90);
            path.CloseFigure();
            return path;
        }

        private void ApplyLayeredBitmap(byte alpha)
        {
            if (_bitmap == null || !IsHandleCreated || IsDisposed) return;

            IntPtr screenDc = GetDC(IntPtr.Zero);
            IntPtr memDc = CreateCompatibleDC(screenDc);
            IntPtr hBitmap = IntPtr.Zero;
            IntPtr oldBitmap = IntPtr.Zero;

            try
            {
                hBitmap = _bitmap.GetHbitmap(Drawing.Color.FromArgb(0));
                oldBitmap = SelectObject(memDc, hBitmap);

                var size = new SIZE { cx = _bitmap.Width, cy = _bitmap.Height };
                var srcPt = new POINT { x = 0, y = 0 };
                var dstPt = new POINT { x = Left, y = Top };
                var blend = new BLENDFUNCTION
                {
                    BlendOp = AC_SRC_OVER,
                    BlendFlags = 0,
                    SourceConstantAlpha = alpha,
                    AlphaFormat = AC_SRC_ALPHA,
                };

                UpdateLayeredWindow(Handle, screenDc, ref dstPt, ref size, memDc, ref srcPt, 0, ref blend, ULW_ALPHA);
            }
            catch (Exception ex)
            {
                Debug.WriteLine($"ToastNotifier UpdateLayeredWindow failed: {ex.Message}");
            }
            finally
            {
                if (oldBitmap != IntPtr.Zero) SelectObject(memDc, oldBitmap);
                if (hBitmap != IntPtr.Zero) DeleteObject(hBitmap);
                DeleteDC(memDc);
                ReleaseDC(IntPtr.Zero, screenDc);
            }
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct POINT { public int x; public int y; }

        [StructLayout(LayoutKind.Sequential)]
        private struct SIZE { public int cx; public int cy; }

        [StructLayout(LayoutKind.Sequential, Pack = 1)]
        private struct BLENDFUNCTION
        {
            public byte BlendOp;
            public byte BlendFlags;
            public byte SourceConstantAlpha;
            public byte AlphaFormat;
        }

        [DllImport("user32.dll", SetLastError = true)]
        private static extern bool UpdateLayeredWindow(
            IntPtr hwnd, IntPtr hdcDst, ref POINT pptDst, ref SIZE psize,
            IntPtr hdcSrc, ref POINT pprSrc, int crKey, ref BLENDFUNCTION pblend, int dwFlags);

        [DllImport("user32.dll")]
        private static extern IntPtr GetDC(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern int ReleaseDC(IntPtr hWnd, IntPtr hDC);

        [DllImport("gdi32.dll")]
        private static extern IntPtr CreateCompatibleDC(IntPtr hDC);

        [DllImport("gdi32.dll")]
        private static extern bool DeleteDC(IntPtr hDC);

        [DllImport("gdi32.dll")]
        private static extern IntPtr SelectObject(IntPtr hDC, IntPtr hObject);

        [DllImport("gdi32.dll")]
        private static extern bool DeleteObject(IntPtr hObject);
    }
}
