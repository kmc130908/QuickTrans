use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::select::{Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::{IndexPath, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::core::downloader::{DownloadSnapshot, DownloadStatus};
use crate::core::i18n;
use crate::core::manifest::{ComponentItem, default_components};
use crate::engine::ocr_worker;
use crate::state::{AppRuntime, GlobalRuntime};
use crate::styles::AppStyleState;
use crate::ui::motion;
use crate::win_bridge;

const TAB_KINDS: [&str; 3] = ["model", "ocr-model", "vision-model"];

fn tab_label(kind: &str) -> String {
    match kind {
        "model" => i18n::t("Str_P1SecModels"),
        "ocr-model" => i18n::t("Str_P1SecOcr"),
        "vision-model" => i18n::t("Str_P1SecVision"),
        _ => kind.to_string(),
    }
}

fn localized_comp_name(item: &ComponentItem) -> String {
    let key = format!("Str_CompName_{}", item.id);
    let v = i18n::t(&key);
    if v == key { item.name.clone() } else { v }
}

fn localized_comp_desc(item: &ComponentItem) -> String {
    let key = format!("Str_CompDesc_{}", item.id);
    let v = i18n::t(&key);
    if v == key { item.description.clone() } else { v }
}

fn localized_comp_var(item: &ComponentItem) -> String {
    let key = format!("Str_CompVar_{}", item.id);
    let v = i18n::t(&key);
    if v == key {
        if item.variant_label.is_empty() {
            item.size_text()
        } else {
            item.variant_label.clone()
        }
    } else {
        v
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CompSelectOption {
    label: SharedString,
    value: String,
}

impl SelectItem for CompSelectOption {
    type Value = String;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.value
    }
}

fn format_variant_option_label(item: &ComponentItem, installed: bool) -> String {
    let base = localized_comp_var(item);
    let has_size = base.contains("MB") || base.contains("GB") || base.contains("KB");
    let text = if has_size {
        base
    } else {
        format!("{base} ({})", item.size_text())
    };
    if installed {
        format!("{text} · 已安装")
    } else {
        text
    }
}

fn build_sort_options() -> Vec<CompSelectOption> {
    vec![
        CompSelectOption {
            label: i18n::t("Str_CompSortRecommended").into(),
            value: "recommended".into(),
        },
        CompSelectOption {
            label: "体积：小 → 大".into(),
            value: "size_asc".into(),
        },
        CompSelectOption {
            label: "体积：大 → 小".into(),
            value: "size_desc".into(),
        },
        CompSelectOption {
            label: "按名称排序".into(),
            value: "name_asc".into(),
        },
    ]
}

fn sort_index_for(order: &str) -> usize {
    match order {
        "size_asc" => 1,
        "size_desc" => 2,
        "name_asc" => 3,
        _ => 0,
    }
}

#[derive(Clone)]
struct DisplayGroup {
    group_key: String,
    variants: Vec<ComponentItem>,
    selected_idx: usize,
}

/// 非模态组件与模型下载中心（后台异步缓存安装状态、分组缓存、下拉精度与排序、高刷平滑滚动与过渡动画）
pub struct ComponentWindow {
    rt: Arc<AppRuntime>,
    active_tab: usize,
    items: Vec<ComponentItem>,
    snapshots: Vec<DownloadSnapshot>,
    installed_cache: HashMap<String, bool>,
    part_cache: HashMap<String, bool>,
    selected_variant: HashMap<String, String>,
    sort_select: Entity<SelectState<Vec<CompSelectOption>>>,
    variant_selects: HashMap<String, Entity<SelectState<Vec<CompSelectOption>>>>,
    variant_selects_dirty: bool,
    cached_groups: Vec<DisplayGroup>,
    cached_groups_key: (usize, String, u64),
    groups_ver: u64,
    tab_anim_gen: u64,
    confirm_uninstall_id: Option<String>,
    notice: Option<SharedString>,
    scroll_handle: motion::SmoothScroll,
    _subs: Vec<Subscription>,
}

impl ComponentWindow {
    pub fn new(initial_tab: usize, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let rt = cx.global::<GlobalRuntime>().0.clone();
        if let Some(hwnd) = win_bridge::extract_hwnd(window) {
            let dark = cx.global::<AppStyleState>().dark;
            win_bridge::register_aux_hwnd(hwnd);
            win_bridge::apply_window_icons(hwnd);
            win_bridge::apply_win11_dwm(hwnd, dark);
        }

        let active_tab = initial_tab.min(TAB_KINDS.len() - 1);
        let items = default_components();
        let cfg = rt.config_snapshot();
        let init_sort = Self::sort_order_for_tab(active_tab, &cfg);
        let sort_opts = build_sort_options();
        let sort_select = cx.new(|cx| {
            SelectState::new(
                sort_opts,
                Some(IndexPath::default().row(sort_index_for(init_sort))),
                window,
                cx,
            )
        });

        let mut subs = Vec::new();
        subs.push(cx.subscribe(
            &sort_select,
            |this, _, ev: &SelectEvent<Vec<CompSelectOption>>, cx| {
                if let SelectEvent::Confirm(Some(val)) = ev {
                    let k = val.clone();
                    let tab_k = TAB_KINDS[this.active_tab];
                    if let Err(e) = this.rt.update_config(|c| match tab_k {
                        "model" => c.comp_sort_text = k,
                        "ocr-model" => c.comp_sort_ocr = k,
                        "vision-model" => c.comp_sort_vision = k,
                        _ => {}
                    }) {
                        crate::core::logger::log(format!("save component sort order failed: {e}"));
                    }
                    cx.notify();
                }
            },
        ));

        // 为每个多精度/多规格分组预建原生 Select 下拉状态
        let mut group_variants: HashMap<String, Vec<ComponentItem>> = HashMap::new();
        for item in &items {
            if !item.group_id.trim().is_empty() {
                group_variants
                    .entry(format!("group:{}", item.group_id))
                    .or_default()
                    .push(item.clone());
            }
        }
        let mut variant_selects = HashMap::new();
        for (gkey, vars) in group_variants {
            if vars.len() <= 1 {
                continue;
            }
            let opts: Vec<CompSelectOption> = vars
                .iter()
                .map(|v| CompSelectOption {
                    label: format_variant_option_label(v, false).into(),
                    value: v.id.clone(),
                })
                .collect();
            let sel = cx.new(|cx| SelectState::new(opts, Some(IndexPath::default().row(0)), window, cx));
            let gk_for_sub = gkey.clone();
            subs.push(cx.subscribe(
                &sel,
                move |this, _, ev: &SelectEvent<Vec<CompSelectOption>>, cx| {
                    if let SelectEvent::Confirm(Some(vid)) = ev {
                        this.selected_variant.insert(gk_for_sub.clone(), vid.clone());
                        this.confirm_uninstall_id = None;
                        this.groups_ver = this.groups_ver.wrapping_add(1);
                        cx.notify();
                    }
                },
            ));
            variant_selects.insert(gkey, sel);
        }

        let mut this = Self {
            snapshots: rt.downloader.get_snapshots(),
            rt,
            active_tab,
            items,
            installed_cache: HashMap::new(),
            part_cache: HashMap::new(),
            selected_variant: HashMap::new(),
            sort_select,
            variant_selects,
            variant_selects_dirty: false,
            cached_groups: Vec::new(),
            cached_groups_key: (usize::MAX, String::new(), u64::MAX),
            groups_ver: 0,
            tab_anim_gen: 0,
            confirm_uninstall_id: None,
            notice: None,
            scroll_handle: motion::SmoothScroll::new(),
            _subs: subs,
        };

        this.refresh_install_cache_async(cx);

        // 每 500ms 仅读取内存态下载快照（零 UI 线程扫盘）；仅当状态变化或有活跃下载时重绘
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                let ok = this
                    .update(cx, |view, cx| {
                        let next = view.rt.downloader.get_snapshots();
                        let mut status_finished = next.len() < view.snapshots.len();
                        for n in &next {
                            let prev_status = view
                                .snapshots
                                .iter()
                                .find(|p| p.id == n.id)
                                .map(|p| p.status);
                            if prev_status != Some(n.status)
                                && matches!(
                                    n.status,
                                    DownloadStatus::Completed | DownloadStatus::Failed
                                )
                            {
                                status_finished = true;
                            }
                        }
                        let changed = next.len() != view.snapshots.len()
                            || next.iter().zip(view.snapshots.iter()).any(|(a, b)| {
                                a.id != b.id
                                    || a.status != b.status
                                    || a.downloaded_bytes != b.downloaded_bytes
                                    || a.total_bytes != b.total_bytes
                                    || a.message != b.message
                            });
                        if changed {
                            view.snapshots = next;
                            cx.notify();
                        }
                        if status_finished {
                            view.refresh_install_cache_async(cx);
                        }
                    })
                    .is_ok();
                if !ok {
                    return;
                }
            }
        })
        .detach();

        this
    }

    fn refresh_install_cache_async(&mut self, cx: &mut Context<Self>) {
        let items = self.items.clone();
        let base_dir = self.rt.base_dir.clone();
        let cfg = self.rt.config_snapshot();
        let downloader = self.rt.downloader.clone();

        cx.spawn(async move |this, cx| {
            let (inst_map, part_map) = cx
                .background_executor()
                .spawn(async move {
                    let mut inst = HashMap::with_capacity(items.len());
                    let mut parts = HashMap::with_capacity(items.len());
                    for item in &items {
                        inst.insert(
                            item.id.clone(),
                            item.is_installed_with_config(&base_dir, Some(&cfg)),
                        );
                        let has_part = if !item.files.is_empty() {
                            let dir = base_dir.join(&item.target);
                            (0..item.files.len()).any(|idx| {
                                dir.join(format!(".download-{}-{idx}.part", item.id))
                                    .is_file()
                            })
                        } else {
                            downloader.part_path(&item.id).is_file()
                        };
                        parts.insert(item.id.clone(), has_part);
                    }
                    (inst, parts)
                })
                .await;

            let _ = this.update(cx, |view, cx| {
                view.installed_cache = inst_map;
                view.part_cache = part_map;
                view.variant_selects_dirty = true;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn select_tab(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        let clamped = idx.min(TAB_KINDS.len() - 1);
        if clamped != self.active_tab {
            self.tab_anim_gen = self.tab_anim_gen.wrapping_add(1);
        }
        self.active_tab = clamped;
        self.confirm_uninstall_id = None;
        let cfg = self.rt.config_snapshot();
        let sort_val = Self::sort_order_for_tab(clamped, &cfg).to_string();
        self.sort_select.update(cx, |sel, cx| {
            sel.set_selected_value(&sort_val, window, cx);
        });
        self.scroll_handle.set_offset(point(px(0.0), px(0.0)));
        cx.notify();
    }

    fn sync_variant_select_labels(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut grouped: HashMap<String, Vec<&ComponentItem>> = HashMap::new();
        for item in &self.items {
            if !item.group_id.trim().is_empty() {
                grouped
                    .entry(format!("group:{}", item.group_id))
                    .or_default()
                    .push(item);
            }
        }
        for (gkey, vars) in grouped {
            if let Some(sel) = self.variant_selects.get(&gkey) {
                let opts: Vec<CompSelectOption> = vars
                    .iter()
                    .map(|v| CompSelectOption {
                        label: format_variant_option_label(v, self.is_installed_cached(&v.id))
                            .into(),
                        value: v.id.clone(),
                    })
                    .collect();
                let selected_id = self
                    .selected_variant
                    .get(&gkey)
                    .cloned()
                    .or_else(|| vars.first().map(|v| v.id.clone()));
                sel.update(cx, |s, cx| {
                    s.set_items(opts, window, cx);
                    if let Some(ref vid) = selected_id {
                        s.set_selected_value(vid, window, cx);
                    }
                });
            }
        }
    }

    fn snapshot_for(&self, id: &str) -> Option<&DownloadSnapshot> {
        self.snapshots.iter().find(|s| s.id == id)
    }

    fn is_installed_cached(&self, id: &str) -> bool {
        self.installed_cache.get(id).copied().unwrap_or(false)
    }

    fn has_part_cached(&self, id: &str) -> bool {
        self.part_cache.get(id).copied().unwrap_or(false)
    }

    fn sort_order_for_tab(
        tab_idx: usize,
        cfg: &crate::core::config::AppConfig,
    ) -> &str {
        match TAB_KINDS[tab_idx.min(TAB_KINDS.len() - 1)] {
            "model" => cfg.comp_sort_text.as_str(),
            "ocr-model" => cfg.comp_sort_ocr.as_str(),
            "vision-model" => cfg.comp_sort_vision.as_str(),
            _ => "recommended",
        }
    }

    fn current_sort_order<'a>(&self, cfg: &'a crate::core::config::AppConfig) -> &'a str {
        Self::sort_order_for_tab(self.active_tab, cfg)
    }

    fn build_display_groups(&self, tab_kind: &str, sort_order: &str) -> Vec<DisplayGroup> {
        let filtered: Vec<ComponentItem> = self
            .items
            .iter()
            .filter(|c| c.kind == tab_kind)
            .cloned()
            .collect();

        let mut groups: Vec<DisplayGroup> = Vec::new();
        let mut group_idx_map: HashMap<String, usize> = HashMap::new();

        for item in filtered {
            let key = if item.group_id.trim().is_empty() {
                format!("single:{}", item.id)
            } else {
                format!("group:{}", item.group_id)
            };
            if let Some(&gi) = group_idx_map.get(&key) {
                groups[gi].variants.push(item);
            } else {
                group_idx_map.insert(key.clone(), groups.len());
                groups.push(DisplayGroup {
                    group_key: key,
                    variants: vec![item],
                    selected_idx: 0,
                });
            }
        }

        for g in &mut groups {
            if let Some(sel_id) = self.selected_variant.get(&g.group_key)
                && let Some(pos) = g.variants.iter().position(|v| &v.id == sel_id)
            {
                g.selected_idx = pos;
            }
        }

        match sort_order {
            "size_asc" => groups.sort_by_key(|g| g.variants[g.selected_idx].size_bytes),
            "size_desc" => {
                groups.sort_by(|a, b| {
                    b.variants[b.selected_idx]
                        .size_bytes
                        .cmp(&a.variants[a.selected_idx].size_bytes)
                });
            }
            "name_asc" => {
                groups.sort_by(|a, b| {
                    a.variants[a.selected_idx]
                        .name
                        .to_ascii_lowercase()
                        .cmp(&b.variants[b.selected_idx].name.to_ascii_lowercase())
                });
            }
            _ => {}
        }

        groups
    }

    /// 下载模型时静默检查对应底层运行时是否缺失，缺失则后台顺带补下（不在 UI 暴露引擎页）
    fn ensure_runtime_for_kind(&self, kind: &str, src: &str) {
        let handle = self.rt.tokio.handle();
        if (kind == "model" || kind == "vision-model") && !self.rt.engine.engine_ready() {
            self.rt
                .downloader
                .start_or_resume("engine-vulkan", src, handle);
        } else if kind == "ocr-model" && !ocr_worker::is_worker_installed(&self.rt.base_dir) {
            self.rt
                .downloader
                .start_or_resume("ocr-engine", src, handle);
        }
    }

    fn uninstall_component(&mut self, item: ComponentItem, cx: &mut Context<Self>) {
        self.confirm_uninstall_id = None;
        let rt = self.rt.clone();
        let base_dir = rt.base_dir.clone();
        let kind = item.kind.clone();
        let name = item.name.clone();

        // 卸载前先释放可能占用文件的本地引擎或 OCR Worker
        if kind == "engine" || kind == "model" || kind == "vision-model" {
            rt.engine.unload_background();
        }
        if kind == "ocr-engine" || kind == "ocr-model" {
            rt.tokio.spawn(async {
                ocr_worker::shutdown_worker().await;
            });
        }

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { item.uninstall(&base_dir) })
                .await;
            let _ = this.update(cx, |view, cx| {
                match res {
                    Ok(()) => {
                        view.notice = Some(SharedString::from(format!("已卸载：{name}")));
                    }
                    Err(e) => {
                        view.notice = Some(SharedString::from(e));
                    }
                }
                view.refresh_install_cache_async(cx);
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for ComponentWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.scroll_handle.advance(cx.entity_id(), window);
        let style = cx.global::<AppStyleState>().clone();
        style.apply_window_font_scale(window);
        let pal = style.palette();
        let cfg = self.rt.config_snapshot();
        if let Some(hwnd) = win_bridge::extract_hwnd(window) {
            win_bridge::apply_win11_dwm(hwnd, style.dark);
        }

        if self.variant_selects_dirty {
            self.variant_selects_dirty = false;
            self.sync_variant_select_labels(window, cx);
        }

        let tab_kind = TAB_KINDS[self.active_tab];
        let sort_order = self.current_sort_order(&cfg).to_string();
        if self.cached_groups_key.0 != self.active_tab
            || self.cached_groups_key.1 != sort_order
            || self.cached_groups_key.2 != self.groups_ver
        {
            self.cached_groups = self.build_display_groups(tab_kind, &sort_order);
            self.cached_groups_key = (self.active_tab, sort_order.clone(), self.groups_ver);
        }
        let groups_len = self.cached_groups.len();
        let tab_gen = self.tab_anim_gen;
        let is_cn = cfg.download_source.eq_ignore_ascii_case("cn");

        // 底部队列汇总数据
        let active_snaps: Vec<DownloadSnapshot> = self
            .snapshots
            .iter()
            .filter(|s| {
                matches!(
                    s.status,
                    DownloadStatus::Downloading
                        | DownloadStatus::Extracting
                        | DownloadStatus::Paused
                )
            })
            .cloned()
            .collect();
        let queue_downloading = active_snaps
            .iter()
            .filter(|s| {
                matches!(
                    s.status,
                    DownloadStatus::Downloading | DownloadStatus::Extracting
                )
            })
            .count();
        let queue_paused = active_snaps
            .iter()
            .filter(|s| matches!(s.status, DownloadStatus::Paused))
            .count();
        let queue_total_bytes: u64 = active_snaps.iter().map(|s| s.total_bytes).sum();
        let queue_done_bytes: u64 = active_snaps.iter().map(|s| s.downloaded_bytes).sum();
        let queue_pct = if queue_total_bytes > 0 {
            (queue_done_bytes as f32 / queue_total_bytes as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(pal.window_bg)
            .text_color(pal.text_primary)
            .font_family(pal.font_family)
            // 顶部两行布局：第 1 行分类标签 + 刷新状态；第 2 行排序下拉 + 组数 + 下载源（默认宽度零裁切）
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .px_4()
                    .py_3()
                    .bg(pal.sidebar_bg)
                    .border_b_1()
                    .border_color(pal.divider)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_1p5()
                                    .min_w_0()
                                    .children(TAB_KINDS.iter().enumerate().map(|(idx, &kind)| {
                                        let active = idx == self.active_tab;
                                        let hover_bg = pal.accent_soft;
                                        let hover_fg = pal.accent;
                                        div()
                                            .id(("comp-tab", idx))
                                            .flex_shrink_0()
                                            .cursor_pointer()
                                            .px_3()
                                            .py_1p5()
                                            .rounded(pal.pill_radius)
                                            .border_1()
                                            .border_color(if active {
                                                pal.accent
                                            } else {
                                                pal.border
                                            })
                                            .text_sm()
                                            .font_weight(if active {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::MEDIUM
                                            })
                                            .bg(if active { pal.accent } else { pal.pill_bg })
                                            .text_color(if active {
                                                pal.accent_fg
                                            } else {
                                                pal.text_secondary
                                            })
                                            .when(!active, move |el| {
                                                el.hover(move |s| {
                                                    s.bg(hover_bg).text_color(hover_fg)
                                                })
                                            })
                                            .child(tab_label(kind))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.select_tab(idx, window, cx);
                                            }))
                                    })),
                            )
                            .child(
                                Button::new("comp-refresh")
                                    .small()
                                    .outline()
                                    .label("刷新状态")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.refresh_install_cache_async(cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .flex_wrap()
                            .gap_2()
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_xs()
                                            .text_color(pal.text_muted)
                                            .child(i18n::t("Str_P1SortLabel")),
                                    )
                                    .child(
                                        Select::new(&self.sort_select)
                                            .small()
                                            .w(px(155.0)),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_xs()
                                            .text_color(pal.text_muted)
                                            .child(format!("共 {groups_len} 组")),
                                    ),
                            )
                            .child(
                                Button::new("comp-src-toggle")
                                    .small()
                                    .outline()
                                    .label(if is_cn {
                                        i18n::t("Str_CompSourceCn")
                                    } else {
                                        i18n::t("Str_CompSourceGlobal")
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Err(e) = this.rt.update_config(|c| {
                                            c.download_source = if c.download_source == "cn" {
                                                "global".into()
                                            } else {
                                                "cn".into()
                                            };
                                        }) {
                                            crate::core::logger::log(format!(
                                                "save download_source failed: {e}"
                                            ));
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            // 组件列表（分组缓存 + Chromium 曲线平滑滚动 + 切 Tab 过渡）
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .vertical_scrollbar(self.scroll_handle.handle())
                    .child(
                        div()
                            .id("comp-list-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(self.scroll_handle.handle())
                            .child(
                                div()
                                    .w_full()
                                    .min_h_full()
                                    .min_w_0()
                                    .p_4()
                                    .flex()
                                    .flex_col()
                                    .gap(pal.row_gap)
                                    .on_scroll(self.scroll_handle.wheel_listener(cx.entity_id()))
                                    .when(tab_kind == "ocr-model", |el| {
                                        el.child(
                                            div()
                                                .flex_shrink_0()
                                                .w_full()
                                                .px_3()
                                                .py_2()
                                                .rounded(pal.card_radius)
                                                .bg(pal.accent_soft)
                                                .border_1()
                                                .border_color(pal.accent.opacity(0.32))
                                                .flex()
                                                .flex_col()
                                                .gap_0p5()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(pal.accent)
                                                        .child("为什么推荐离线 PP-OCR？"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(pal.text_secondary)
                                                        .line_height(relative(1.45))
                                                        .child("相比 Windows 自带 OCR：免装系统语言包，对游戏界面、漫画、艺术字及复杂背景识别更准，纯 CPU 秒出结果。选型建议：日常首选 Small（31MB），看日漫选日漫专精，高精度选 Medium。"),
                                                ),
                                        )
                                    })
                                    .children(self.cached_groups.iter().enumerate().map(|(idx, group)| {
                                        let item = group.variants[group.selected_idx].clone();
                                        let installed = self.is_installed_cached(&item.id);
                                        let installed_in_group = group
                                            .variants
                                            .iter()
                                            .filter(|v| self.is_installed_cached(&v.id))
                                            .count();
                                        let any_installed = installed_in_group > 0;
                                        let snap = self.snapshot_for(&item.id).cloned();
                                        let has_part = self.has_part_cached(&item.id);
                                        let confirm_uninst = self
                                            .confirm_uninstall_id
                                            .as_deref()
                                            == Some(item.id.as_str());
                                        let id_start = item.id.clone();
                                        let kind_start = item.kind.clone();
                                        let id_pause = item.id.clone();
                                        let id_cancel = item.id.clone();
                                        let id_uninst = item.id.clone();
                                        let item_for_uninst = item.clone();
                                        let has_variants = group.variants.len() > 1;
                                        let gkey = group.group_key.clone();
                                        let installed_badge_text = if has_variants {
                                            format!("已装 {installed_in_group} 项")
                                        } else {
                                            i18n::t("Str_CompExists")
                                        };

                                        div()
                                            .id(("comp-card", idx))
                                            .relative()
                                            .overflow_hidden()
                                            .flex_shrink_0()
                                            .w_full()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap_2()
                                            .p(pal.card_pad)
                                            .bg(pal.card_bg)
                                            .border_1()
                                            .border_color(if any_installed {
                                                pal.success.opacity(0.45)
                                            } else {
                                                pal.border
                                            })
                                            .rounded(pal.card_radius)
                                            .when(any_installed, |el| {
                                                el.child(
                                                    div()
                                                        .absolute()
                                                        .left_0()
                                                        .top_0()
                                                        .bottom_0()
                                                        .w(px(3.0))
                                                        .bg(pal.success),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap_3()
                                                    .min_w_0()
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .flex()
                                                            .flex_col()
                                                            .gap_0p5()
                                                            .child(
                                                                div()
                                                                    .flex()
                                                                    .items_center()
                                                                    .flex_wrap()
                                                                    .gap_2()
                                                                    .child(
                                                                        div()
                                                                            .text_sm()
                                                                            .font_weight(
                                                                                FontWeight::SEMIBOLD,
                                                                            )
                                                                            .child(localized_comp_name(&item)),
                                                                    )
                                                                    .child(
                                                                        div()
                                                                            .px_2()
                                                                            .py_0p5()
                                                                            .rounded(pal.pill_radius)
                                                                            .bg(pal.pill_bg)
                                                                            .text_xs()
                                                                            .text_color(
                                                                                pal.text_secondary,
                                                                            )
                                                                            .child(item.size_text()),
                                                                    )
                                                                    .when(any_installed, |el| {
                                                                        el.child(
                                                                            div()
                                                                                .px_2()
                                                                                .py_0p5()
                                                                                .rounded(
                                                                                    pal.pill_radius,
                                                                                )
                                                                                .bg(pal.success.opacity(0.16))
                                                                                .border_1()
                                                                                .border_color(pal.success.opacity(0.45))
                                                                                .text_xs()
                                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                                .text_color(
                                                                                    pal.success,
                                                                                )
                                                                                .child(installed_badge_text),
                                                                        )
                                                                    }),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(pal.text_muted)
                                                                    .whitespace_normal()
                                                                    .child(localized_comp_desc(&item)),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .flex()
                                                            .items_center()
                                                            .gap_1p5()
                                                            .child(match snap.as_ref().map(|s| s.status) {
                                                                Some(
                                                                    DownloadStatus::Downloading
                                                                    | DownloadStatus::Extracting,
                                                                ) => div()
                                                                    .flex()
                                                                    .gap_1()
                                                                    .child(
                                                                        Button::new((
                                                                            "comp-pause",
                                                                            idx,
                                                                        ))
                                                                        .small()
                                                                        .outline()
                                                                        .label("暂停")
                                                                        .on_click(cx.listener(
                                                                            move |this, _, _, cx| {
                                                                                this.rt
                                                                                    .downloader
                                                                                    .pause(&id_pause);
                                                                                cx.notify();
                                                                            },
                                                                        )),
                                                                    )
                                                                    .child(
                                                                        Button::new((
                                                                            "comp-cancel",
                                                                            idx,
                                                                        ))
                                                                        .small()
                                                                        .danger()
                                                                        .label(i18n::t("Str_Cancel"))
                                                                        .on_click(cx.listener(
                                                                            move |this, _, _, cx| {
                                                                                this.rt
                                                                                    .downloader
                                                                                    .cancel(
                                                                                        &id_cancel,
                                                                                    );
                                                                                cx.notify();
                                                                            },
                                                                        )),
                                                                    )
                                                                    .into_any_element(),
                                                                Some(DownloadStatus::Paused) => div()
                                                                    .flex()
                                                                    .gap_1()
                                                                    .child(
                                                                        Button::new((
                                                                            "comp-resume",
                                                                            idx,
                                                                        ))
                                                                        .small()
                                                                        .primary()
                                                                        .label("继续下载")
                                                                        .on_click(cx.listener(
                                                                            move |this, _, _, cx| {
                                                                                let src = this
                                                                                    .rt
                                                                                    .config_snapshot()
                                                                                    .download_source;
                                                                                this.rt
                                                                                    .downloader
                                                                                    .start_or_resume(
                                                                                        &id_start,
                                                                                        &src,
                                                                                        this.rt
                                                                                            .tokio
                                                                                            .handle(),
                                                                                    );
                                                                                cx.notify();
                                                                            },
                                                                        )),
                                                                    )
                                                                    .child(
                                                                        Button::new((
                                                                            "comp-cancel2",
                                                                            idx,
                                                                        ))
                                                                        .small()
                                                                        .ghost()
                                                                        .label(i18n::t("Str_Cancel"))
                                                                        .on_click(cx.listener(
                                                                            move |this, _, _, cx| {
                                                                                this.rt
                                                                                    .downloader
                                                                                    .cancel(
                                                                                        &id_cancel,
                                                                                    );
                                                                                cx.notify();
                                                                            },
                                                                        )),
                                                                    )
                                                                    .into_any_element(),
                                                                _ => div()
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap_1()
                                                                    .when(installed && !confirm_uninst, |row| {
                                                                        let id_u = id_uninst.clone();
                                                                        row.child(
                                                                            Button::new(("comp-uninst", idx))
                                                                                .small()
                                                                                .outline()
                                                                                .label(i18n::t("Str_Delete"))
                                                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                                                    this.confirm_uninstall_id = Some(id_u.clone());
                                                                                    cx.notify();
                                                                                })),
                                                                        )
                                                                    })
                                                                    .when(confirm_uninst, |row| {
                                                                        let it = item_for_uninst.clone();
                                                                        row.child(
                                                                            Button::new(("comp-uninst-ok", idx))
                                                                                .small()
                                                                                .danger()
                                                                                .label(i18n::t("Str_Confirm"))
                                                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                                                    this.uninstall_component(it.clone(), cx);
                                                                                })),
                                                                        )
                                                                        .child(
                                                                            Button::new(("comp-uninst-no", idx))
                                                                                .small()
                                                                                .ghost()
                                                                                .label(i18n::t("Str_Cancel"))
                                                                                .on_click(cx.listener(|this, _, _, cx| {
                                                                                    this.confirm_uninstall_id = None;
                                                                                    cx.notify();
                                                                                })),
                                                                        )
                                                                    })
                                                                    .child(
                                                                        Button::new(("comp-dl", idx))
                                                                            .small()
                                                                            .primary()
                                                                            .label(if installed {
                                                                                i18n::t("Str_BtnRetryDownload")
                                                                            } else if has_part {
                                                                                format!("{}…", i18n::t("Str_CompDownload"))
                                                                            } else {
                                                                                i18n::t("Str_CompDownload")
                                                                            })
                                                                            .on_click(cx.listener(
                                                                                move |this, _, _, cx| {
                                                                                    let src = this
                                                                                        .rt
                                                                                        .config_snapshot()
                                                                                        .download_source;
                                                                                    this.ensure_runtime_for_kind(
                                                                                        &kind_start,
                                                                                        &src,
                                                                                    );
                                                                                    this.rt
                                                                                        .downloader
                                                                                        .start_or_resume(
                                                                                            &id_start,
                                                                                            &src,
                                                                                            this.rt
                                                                                                .tokio
                                                                                                .handle(),
                                                                                        );
                                                                                    cx.notify();
                                                                                },
                                                                            )),
                                                                    )
                                                                    .into_any_element(),
                                                            }),
                                                    ),
                                            )
                                            // 精度 / 规格原生 Select 下拉选择栏
                                            .when(has_variants, |el| {
                                                let var_sel = self.variant_selects.get(&gkey).cloned();
                                                el.when_some(var_sel, |el, sel| {
                                                    el.child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap_2()
                                                            .child(
                                                                div()
                                                                    .flex_shrink_0()
                                                                    .text_xs()
                                                                    .text_color(pal.text_muted)
                                                                    .child(format!(
                                                                        "{}：",
                                                                        i18n::t("Str_CompVariantLabel")
                                                                    )),
                                                            )
                                                            .child(
                                                                Select::new(&sel)
                                                                    .small()
                                                                    .w(px(360.0)),
                                                            ),
                                                    )
                                                })
                                            })
                                            .when_some(snap, |el, s| {
                                                let pct = s.percent();
                                                el.child(
                                                    div()
                                                        .flex()
                                                        .flex_col()
                                                        .gap_1()
                                                        .child(
                                                            div()
                                                                .w_full()
                                                                .h(px(6.0))
                                                                .rounded_full()
                                                                .bg(pal.pill_bg)
                                                                .overflow_hidden()
                                                                .child(
                                                                    div()
                                                                        .h_full()
                                                                        .w(relative(
                                                                            (pct / 100.0)
                                                                                .clamp(0.0, 1.0),
                                                                        ))
                                                                        .bg(pal.accent),
                                                                ),
                                                        )
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .justify_between()
                                                                .text_xs()
                                                                .text_color(pal.text_muted)
                                                                .child(s.message)
                                                                .child(format!("{pct:.0}%")),
                                                        ),
                                                )
                                            })
                                    }))
                                    .with_animation(
                                        ("comp-tab-anim", tab_gen),
                                        motion::tab_enter_animation(),
                                        |el, delta| motion::apply_fade_slide(el, delta, 6.0),
                                    ),
                            ),
                    ),
            )
            // 底部下载队列汇总卡（P1-24）
            .when(!active_snaps.is_empty(), |el| {
                let ids_for_pause: Vec<String> = active_snaps.iter().map(|s| s.id.clone()).collect();
                let ids_for_cancel = ids_for_pause.clone();
                el.child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .px_4()
                        .py_2p5()
                        .bg(pal.sidebar_bg)
                        .border_t_1()
                        .border_color(pal.accent)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.text_primary)
                                        .child(format!(
                                            "下载队列：进行中 {queue_downloading} · 已暂停 {queue_paused} · 总进度 {:.0}%",
                                            queue_pct * 100.0
                                        )),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .child(
                                            Button::new("queue-pause-all")
                                                .xsmall()
                                                .outline()
                                                .label("全部暂停")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    for id in &ids_for_pause {
                                                        this.rt.downloader.pause(id);
                                                    }
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            Button::new("queue-cancel-all")
                                                .xsmall()
                                                .danger()
                                                .label("全部取消")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    for id in &ids_for_cancel {
                                                        this.rt.downloader.cancel(id);
                                                    }
                                                    cx.notify();
                                                })),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(5.0))
                                .rounded_full()
                                .bg(pal.pill_bg)
                                .overflow_hidden()
                                .child(div().h_full().w(relative(queue_pct)).bg(pal.accent)),
                        ),
                )
            })
            // 底部提示条
            .when_some(self.notice.clone(), |el, msg| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .px_4()
                        .py_1p5()
                        .bg(pal.sidebar_bg)
                        .border_t_1()
                        .border_color(pal.divider)
                        .text_xs()
                        .text_color(pal.accent)
                        .child(msg),
                )
            })
    }
}
