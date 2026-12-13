use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{App, Global, Hsla, Pixels, px, rgb, rgba};

/// 3 套可实时对比的桌面 UI 视觉风格
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum StylePreset {
    /// 风格 A：Win11 Fluent 温润极简（微软蓝点缀、温和圆角、贴近 Windows 11 原生感）
    Win11Fluent,
    /// 风格 B：Shadcn 现代紧凑（极简黑白/靛蓝、清晰 1px 线框、高信息密度）
    ShadcnCompact,
    /// 风格 C：柔雾胶囊轻盈（大圆角大胶囊、柔和暖底/深海蓝、现代紫蓝点缀）
    SoftCapsule,
}

impl StylePreset {
    pub const ALL: [Self; 3] = [Self::Win11Fluent, Self::ShadcnCompact, Self::SoftCapsule];

    pub fn title(self) -> &'static str {
        match self {
            Self::Win11Fluent => "Win11 Fluent",
            Self::ShadcnCompact => "Shadcn 现代",
            Self::SoftCapsule => "柔雾胶囊",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Self::Win11Fluent => "温润浅灰底板与原生微软蓝，贴近 Windows 11 风格",
            Self::ShadcnCompact => "高对比清晰线框与利落小圆角，极简紧凑",
            Self::SoftCapsule => "大圆角胶囊控件与紫蓝强调色，轻盈柔和",
        }
    }
}

/// 每套风格 + 浅/深色组合生成的具体视觉 Token
#[derive(Copy, Clone, Debug)]
pub struct Palette {
    pub window_bg: Hsla,
    pub sidebar_bg: Hsla,
    pub card_bg: Hsla,
    pub card_elevated_bg: Hsla,
    pub border: Hsla,
    pub divider: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub accent: Hsla,
    pub accent_soft: Hsla,
    pub accent_fg: Hsla,
    pub pill_bg: Hsla,
    pub success: Hsla,
    pub card_radius: Pixels,
    pub pill_radius: Pixels,
    pub card_pad: Pixels,
    pub row_gap: Pixels,
    pub font_family: &'static str,
}

impl StylePreset {
    pub fn palette(self, dark: bool) -> Palette {
        match (self, dark) {
            // ---------- 风格 A: Win11 Fluent ----------
            (Self::Win11Fluent, false) => Palette {
                window_bg: rgb(0xF3F5F9).into(),
                sidebar_bg: rgb(0xEAEFF6).into(),
                card_bg: rgb(0xFFFFFF).into(),
                card_elevated_bg: rgb(0xF8FAFC).into(),
                border: rgba(0x0F172A2E).into(),
                divider: rgba(0x0F172A1C).into(),
                text_primary: rgb(0x181B20).into(),
                text_secondary: rgb(0x4B5563).into(),
                text_muted: rgb(0x7B8494).into(),
                accent: rgb(0x0067C0).into(),
                accent_soft: rgba(0x0067C01C).into(),
                accent_fg: rgb(0xFFFFFF).into(),
                pill_bg: rgb(0xE8EEF6).into(),
                success: rgb(0x0F7B0F).into(),
                card_radius: px(12.0),
                pill_radius: px(8.0),
                card_pad: px(16.0),
                row_gap: px(12.0),
                font_family: "Microsoft YaHei UI",
            },
            (Self::Win11Fluent, true) => Palette {
                window_bg: rgb(0x1C1F26).into(),
                sidebar_bg: rgb(0x171A20).into(),
                card_bg: rgb(0x252A34).into(),
                card_elevated_bg: rgb(0x2C323E).into(),
                border: rgba(0xFFFFFF2E).into(),
                divider: rgba(0xFFFFFF1A).into(),
                text_primary: rgb(0xF3F5F8).into(),
                text_secondary: rgb(0xB8C0CC).into(),
                text_muted: rgb(0x848E9E).into(),
                accent: rgb(0x60CDFF).into(),
                accent_soft: rgba(0x60CDFF24).into(),
                accent_fg: rgb(0x0B1520).into(),
                pill_bg: rgb(0x313846).into(),
                success: rgb(0x6CCB5F).into(),
                card_radius: px(12.0),
                pill_radius: px(8.0),
                card_pad: px(16.0),
                row_gap: px(12.0),
                font_family: "Microsoft YaHei UI",
            },

            // ---------- 风格 B: Shadcn 现代紧凑 ----------
            (Self::ShadcnCompact, false) => Palette {
                window_bg: rgb(0xFAFAFA).into(),
                sidebar_bg: rgb(0xF4F4F5).into(),
                card_bg: rgb(0xFFFFFF).into(),
                card_elevated_bg: rgb(0xF4F4F5).into(),
                border: rgb(0xD0D0D7).into(),
                divider: rgb(0xE2E2E7).into(),
                text_primary: rgb(0x09090B).into(),
                text_secondary: rgb(0x52525B).into(),
                text_muted: rgb(0x71717A).into(),
                accent: rgb(0x18181B).into(),
                accent_soft: rgba(0x18181B14).into(),
                accent_fg: rgb(0xFAFAFA).into(),
                pill_bg: rgb(0xF4F4F5).into(),
                success: rgb(0x16A34A).into(),
                card_radius: px(8.0),
                pill_radius: px(6.0),
                card_pad: px(16.0),
                row_gap: px(12.0),
                font_family: "Microsoft YaHei UI",
            },
            (Self::ShadcnCompact, true) => Palette {
                window_bg: rgb(0x09090B).into(),
                sidebar_bg: rgb(0x111114).into(),
                card_bg: rgb(0x141418).into(),
                card_elevated_bg: rgb(0x1C1C22).into(),
                border: rgb(0x3A3A44).into(),
                divider: rgb(0x2B2B33).into(),
                text_primary: rgb(0xFAFAFA).into(),
                text_secondary: rgb(0xA1A1AA).into(),
                text_muted: rgb(0x71717A).into(),
                accent: rgb(0xF4F4F5).into(),
                accent_soft: rgba(0xFFFFFF18).into(),
                accent_fg: rgb(0x09090B).into(),
                pill_bg: rgb(0x222228).into(),
                success: rgb(0x22C55E).into(),
                card_radius: px(8.0),
                pill_radius: px(6.0),
                card_pad: px(16.0),
                row_gap: px(12.0),
                font_family: "Microsoft YaHei UI",
            },

            // ---------- 风格 C: 柔雾胶囊轻盈 ----------
            (Self::SoftCapsule, false) => Palette {
                window_bg: rgb(0xF5F3FF).into(),
                sidebar_bg: rgb(0xEEEAFF).into(),
                card_bg: rgb(0xFFFFFF).into(),
                card_elevated_bg: rgb(0xFAF8FF).into(),
                border: rgba(0x5B46F636).into(),
                divider: rgba(0x5B46F61E).into(),
                text_primary: rgb(0x1E1B3A).into(),
                text_secondary: rgb(0x4E4A73).into(),
                text_muted: rgb(0x7D78A3).into(),
                accent: rgb(0x5B46F6).into(),
                accent_soft: rgba(0x5B46F61C).into(),
                accent_fg: rgb(0xFFFFFF).into(),
                pill_bg: rgb(0xEFEBFD).into(),
                success: rgb(0x10B981).into(),
                card_radius: px(16.0),
                pill_radius: px(999.0),
                card_pad: px(16.0),
                row_gap: px(12.0),
                font_family: "Microsoft YaHei UI",
            },
            (Self::SoftCapsule, true) => Palette {
                window_bg: rgb(0x111322).into(),
                sidebar_bg: rgb(0x0D0F1C).into(),
                card_bg: rgb(0x191D33).into(),
                card_elevated_bg: rgb(0x212642).into(),
                border: rgba(0xA78BFA3E).into(),
                divider: rgba(0xA78BFA24).into(),
                text_primary: rgb(0xF1F0FF).into(),
                text_secondary: rgb(0xB9B7DC).into(),
                text_muted: rgb(0x7E7DA6).into(),
                accent: rgb(0x8B7CFF).into(),
                accent_soft: rgba(0x8B7CFF26).into(),
                accent_fg: rgb(0x0D0F1C).into(),
                pill_bg: rgb(0x252B4A).into(),
                success: rgb(0x34D399).into(),
                card_radius: px(16.0),
                pill_radius: px(999.0),
                card_pad: px(16.0),
                row_gap: px(12.0),
                font_family: "Microsoft YaHei UI",
            },
        }
    }
}

/// 全局共享的视觉状态（主设置窗与翻译浮窗实时同步）
#[derive(Clone, Debug)]
pub struct AppStyleState {
    pub preset: StylePreset,
    pub dark: bool,
    pub opacity: f32,
    pub font_scale: f32,
}

impl Global for AppStyleState {}

impl Default for AppStyleState {
    fn default() -> Self {
        Self {
            preset: StylePreset::Win11Fluent,
            dark: false,
            opacity: 0.96,
            font_scale: 1.0,
        }
    }
}

impl AppStyleState {
    pub fn palette(&self) -> Palette {
        self.preset.palette(self.dark)
    }

    pub fn apply_window_font_scale(&self, window: &mut gpui_kit::Window) {
        let scale = self.font_scale.clamp(0.85, 1.35);
        let target = px(16.0 * scale);
        let cur: f32 = window.rem_size().into();
        let tgt: f32 = target.into();
        if (cur - tgt).abs() > 0.01 {
            window.set_rem_size(target);
        }
    }

    pub fn apply_to_gpui_theme(preset: StylePreset, dark: bool, cx: &mut App) {
        let mode = if dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        Theme::change(mode, None, cx);
        let pal = preset.palette(dark);
        let font_scale = cx
            .try_global::<AppStyleState>()
            .map(|s| s.font_scale.clamp(0.85, 1.35))
            .unwrap_or(1.0);
        // 必须通过 Theme::update 修改，才能重建 Theme::tokens 并刷新全窗口；
        // gpui-component 0.13 的 Button::primary 读取的是 button_primary* 专用色槽而非 primary。
        Theme::update(cx, |theme| {
            theme.font_family = pal.font_family.into();
            theme.font_size = px(14.0 * font_scale);
            theme.colors.primary = pal.accent;
            theme.colors.primary_hover = pal.accent.opacity(0.90);
            theme.colors.primary_active = pal.accent.opacity(0.80);
            theme.colors.primary_foreground = pal.accent_fg;
            theme.colors.button_primary = pal.accent;
            theme.colors.button_primary_hover = pal.accent.opacity(0.90);
            theme.colors.button_primary_active = pal.accent.opacity(0.80);
            theme.colors.button_primary_foreground = pal.accent_fg;
            theme.colors.slider_bar = pal.accent;
            theme.colors.slider_thumb = pal.card_bg;
            theme.colors.border = pal.border;
            theme.colors.input = pal.border;
            theme.colors.ring = pal.accent;
        });
    }
}
