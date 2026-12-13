use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::*;

/// 页面/Tab 切换的统一柔和入场动画（140ms ease-out-quint）
pub fn tab_enter_animation() -> Animation {
    Animation::new(Duration::from_millis(140)).with_easing(ease_out_quint())
}

/// 面板/抽屉展开的轻量过渡动画（130ms ease-out-quint）
pub fn panel_reveal_animation() -> Animation {
    Animation::new(Duration::from_millis(130)).with_easing(ease_out_quint())
}

/// 对容器施加轻柔的淡入 + 轻微上移入场效果；动画结束后不残留多余 opacity/margin 样式层
pub fn apply_fade_slide<E: Styled>(el: E, delta: f32, slide_px: f32) -> E {
    let d = delta.clamp(0.0, 1.0);
    if d >= 0.999 {
        return el;
    }
    el.mt(px((1.0 - d) * slide_px)).opacity(0.28 + 0.72 * d)
}

// ============================================================================
// Chromium `cc::ScrollOffsetAnimationCurve` 平滑滚轮动画（借鉴 Argus smooth_scroll）
// ============================================================================

/// Chromium Windows 滚轮每行像素数（`kScrollbarPixelsPerLine`）：默认 3 行 = 100 px/格
pub const PIXELS_PER_LINE: f32 = 100.0 / 3.0;

/// 保持 `cubic-bezier(0.42, 0.42 * slope, 0.58, 1)` 单调不回弹的最大初始斜率（`0.42 * slope <= 1`）
const MAX_SLOPE: f32 = 1.0 / 0.42;

#[derive(Clone, Debug)]
struct Glide {
    from: Point<Pixels>,
    to: Point<Pixels>,
    start: Instant,
    /// 当前段时长（秒）；首帧按实际可滚动范围裁切后再定长
    duration: Option<f32>,
    /// 贝塞尔曲线初始斜率，用于连滚时无缝继承瞬时速度
    slope: f32,
    /// 本段起点沿主轴的初速度（px/s）
    velocity: f32,
    /// 上次由动画写入的偏移；若检测到外部改动（拖滚动条/代码跳转）则立即让权
    written: Point<Pixels>,
}

/// Chromium `kInverseDelta` 自适应段时长：
/// `<= 120 px` 用 200 ms（12 帧@60Hz），`>= 480 px` 线性缩短到 100 ms（6 帧@60Hz）。
fn segment_duration(distance: f32) -> f32 {
    const RAMP_START: f32 = 120.0;
    const RAMP_END: f32 = 480.0;
    const MIN_FRAMES: f32 = 6.0;
    const MAX_FRAMES: f32 = 12.0;
    let slope = (MIN_FRAMES - MAX_FRAMES) / (RAMP_END - RAMP_START);
    let frames = (MAX_FRAMES + (distance.abs() - RAMP_START) * slope).clamp(MIN_FRAMES, MAX_FRAMES);
    frames / 60.0
}

/// 取位移矢量绝对值更大的主轴分量并保留符号（Chromium `MaximumDimension`）
fn major_axis(delta: Point<Pixels>) -> f32 {
    let (x, y) = (f32::from(delta.x), f32::from(delta.y));
    if x.abs() > y.abs() { x } else { y }
}

/// 求解 `cubic-bezier(0.42, 0.42 * slope, 0.58, 1.0)` 在 `x` 处的进度 `y` 与导数 `dy/dx`
fn ease_bezier(slope: f32, x: f32) -> (f32, f32) {
    let x = x.clamp(0.0, 1.0);
    let (x1, y1, x2, y2) = (0.42f32, 0.42 * slope, 0.58f32, 1.0f32);
    let (cx, cy) = (3.0 * x1, 3.0 * y1);
    let (bx, by) = (3.0 * (x2 - x1) - cx, 3.0 * (y2 - y1) - cy);
    let (ax, ay) = (1.0 - cx - bx, 1.0 - cy - by);
    let curve_x = |t: f32| ((ax * t + bx) * t + cx) * t;
    let speed_x = |t: f32| (3.0 * ax * t + 2.0 * bx) * t + cx;
    let mut t = x;
    for _ in 0..8 {
        let error = curve_x(t) - x;
        let speed = speed_x(t);
        if error.abs() < 1e-6 || speed.abs() < 1e-6 {
            break;
        }
        t = (t - error / speed).clamp(0.0, 1.0);
    }
    if (curve_x(t) - x).abs() > 1e-4 {
        let (mut low, mut high) = (0.0f32, 1.0f32);
        for _ in 0..32 {
            t = (low + high) * 0.5;
            if curve_x(t) < x {
                low = t;
            } else {
                high = t;
            }
        }
    }
    let y = ((ay * t + by) * t + cy) * t;
    let dy = (3.0 * ay * t + 2.0 * by) * t + cy;
    let dx = speed_x(t);
    (y, if dx.abs() < 1e-6 { 0.0 } else { dy / dx })
}

/// 将逻辑像素偏移对齐到整数物理设备像素，避免高 DPI 滚动时文字/细线发虚抖动
fn snap_to_device_pixel(p: Point<Pixels>, scale_factor: f32) -> Point<Pixels> {
    let sf = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    point(
        px((f32::from(p.x) * sf).round() / sf),
        px((f32::from(p.y) * sf).round() / sf),
    )
}

impl Glide {
    fn progress(&self, now: Instant) -> f32 {
        match self.duration {
            Some(duration) if duration > 0.0 => {
                (now.saturating_duration_since(self.start).as_secs_f32() / duration).min(1.0)
            }
            _ => 0.0,
        }
    }

    fn value(&self, now: Instant) -> Point<Pixels> {
        let (y, _) = ease_bezier(self.slope, self.progress(now));
        self.from + (self.to - self.from) * y
    }

    /// 沿当前段主轴的瞬时速度（px/s）
    fn velocity(&self, now: Instant) -> f32 {
        match self.duration {
            Some(duration) if duration > 0.0 => {
                let x = self.progress(now);
                if x >= 1.0 {
                    return 0.0;
                }
                ease_bezier(self.slope, x).1 * major_axis(self.to - self.from) / duration
            }
            _ => self.velocity,
        }
    }
}

/// 绑定到单个 `ScrollHandle` 的平滑滚动控制器（按窗口 VSync 逐帧推进，随 View 自动释放）。
#[derive(Clone)]
pub struct SmoothScroll {
    handle: ScrollHandle,
    glide: Rc<RefCell<Option<Glide>>>,
}

impl Default for SmoothScroll {
    fn default() -> Self {
        Self::new()
    }
}

impl SmoothScroll {
    pub fn new() -> Self {
        Self {
            handle: ScrollHandle::new(),
            glide: Rc::new(RefCell::new(None)),
        }
    }

    /// 底层 GPUI `ScrollHandle`（用于 `.track_scroll(...)` 与 `.vertical_scrollbar(...)`）
    pub fn handle(&self) -> &ScrollHandle {
        &self.handle
    }

    /// 取消当前滑行动画
    pub fn cancel(&self) {
        *self.glide.borrow_mut() = None;
    }

    /// 代码跳转偏移量（立即终止进行中的滑行动画）
    pub fn set_offset(&self, offset: Point<Pixels>) {
        self.cancel();
        self.handle.set_offset(offset);
    }

    /// 滚动到底部（立即终止进行中的滑行动画）
    pub fn scroll_to_bottom(&self) {
        self.cancel();
        self.handle.scroll_to_bottom();
    }

    fn target(&self, current: Point<Pixels>) -> Point<Pixels> {
        match self.glide.borrow().as_ref() {
            Some(glide) if glide.written == current => glide.to,
            _ => current,
        }
    }

    fn step_from(&self, current: Point<Pixels>, delta: Point<Pixels>) -> Point<Pixels> {
        match self.glide.borrow().as_ref() {
            Some(glide) if glide.written == current => {
                let travel = glide.to - glide.from;
                let axis = |at: Pixels, to: Pixels, tr: Pixels, step: Pixels| {
                    if f32::from(tr) * f32::from(step) < 0.0 {
                        at
                    } else {
                        to
                    }
                };
                point(
                    axis(current.x, glide.to.x, travel.x, delta.x),
                    axis(current.y, glide.to.y, travel.y, delta.y),
                )
            }
            _ => current,
        }
    }

    fn glide_to(&self, current: Point<Pixels>, to: Point<Pixels>) {
        let now = Instant::now();
        let mut slot = self.glide.borrow_mut();
        let (from, velocity) = match slot.as_ref() {
            Some(glide) if glide.written == current => {
                let pos = glide.value(now);
                let axis = |pos: Pixels, at: Pixels, dst: Pixels| pos.clamp(at.min(dst), at.max(dst));
                let from = point(axis(pos.x, current.x, to.x), axis(pos.y, current.y, to.y));
                let vel = glide.velocity(now);
                let dist = major_axis(to - from);
                let vel = if vel * dist > 0.0 { vel } else { 0.0 };
                (from, vel)
            }
            _ => (current, 0.0),
        };
        *slot = Some(Glide {
            from,
            to,
            start: now,
            duration: None,
            slope: 0.0,
            velocity,
            written: current,
        });
    }

    /// 在 View 的 `render()` 顶部调用：推进当前帧偏移，并在动画未结束时按 VSync 预约下一帧。
    pub fn advance(&self, entity_id: EntityId, window: &mut Window) {
        let mut slot = self.glide.borrow_mut();
        let Some(glide) = slot.as_mut() else {
            return;
        };

        let current = self.handle.offset();
        if current != glide.written {
            // 外部已改动偏移（如拖动滚动条、代码 scroll_to_bottom），立即交权
            *slot = None;
            return;
        }

        let max = self.handle.max_offset();
        let clamp = |p: Point<Pixels>| {
            point(
                p.x.clamp(-max.x, px(0.0)),
                p.y.clamp(-max.y, px(0.0)),
            )
        };
        let to = clamp(glide.to);

        if glide.duration.is_none() || to != glide.to {
            if glide.duration.is_some() {
                let now = Instant::now();
                glide.velocity = glide.velocity(now);
                glide.from = clamp(glide.value(now));
                glide.start = now;
            } else {
                glide.from = clamp(glide.from);
            }
            glide.to = to;
            let distance = major_axis(to - glide.from);
            if distance.abs() < 0.01 {
                self.handle.set_offset(to);
                *slot = None;
                return;
            }
            let duration = segment_duration(distance);
            glide.duration = Some(duration);
            glide.slope = if glide.velocity * distance > 0.0 {
                (glide.velocity * duration / distance).clamp(0.0, MAX_SLOPE)
            } else {
                0.0
            };
        }

        let now = Instant::now();
        let sf = window.scale_factor();
        if glide.progress(now) >= 1.0 {
            let snapped = clamp(snap_to_device_pixel(to, sf));
            let landed = point(
                if to.x == -max.x || to.x == px(0.0) {
                    to.x
                } else {
                    snapped.x
                },
                if to.y == -max.y || to.y == px(0.0) {
                    to.y
                } else {
                    snapped.y
                },
            );
            self.handle.set_offset(landed);
            *slot = None;
        } else {
            let next_offset = clamp(snap_to_device_pixel(clamp(glide.value(now)), sf));
            self.handle.set_offset(next_offset);
            glide.written = next_offset;
        }

        // 含落地后补绘 1 帧，确保滚动条滑块与最终位置完全对齐
        window.on_next_frame(move |_, cx| cx.notify(entity_id));
    }

    /// 挂在 `.overflow_y_scroll()` 容器的**内层子容器** `.on_scroll(...)` 上，
    /// 拦截离散鼠标滚轮事件驱动平滑滑行，同时放行高精度触控板连续像素流。
    pub fn wheel_listener(
        &self,
        entity_id: EntityId,
    ) -> impl Fn(&ScrollEvent, &mut Window, &mut App) + 'static {
        let this = self.clone();
        move |event: &ScrollEvent, _window: &mut Window, cx: &mut App| {
            this.on_wheel_y(event, entity_id, cx);
        }
    }

    fn on_wheel_y(&self, event: &ScrollEvent, entity_id: EntityId, cx: &mut App) {
        // 精准触控板像素流：取消滑行并放行给 GPUI 原生 1:1 滚动
        if event.delta.precise() || event.touch_phase != TouchPhase::Moved {
            self.cancel();
            return;
        }

        let delta = event.delta.pixel_delta(px(PIXELS_PER_LINE));
        let delta_y = delta.y;
        if delta_y.is_zero() {
            return;
        }

        let current = self.handle.offset();
        let max = self.handle.max_offset();
        let clamp = |p: Point<Pixels>| {
            point(
                p.x.clamp(-max.x, px(0.0)),
                p.y.clamp(-max.y, px(0.0)),
            )
        };
        let step = point(px(0.0), delta_y);
        let target = self.target(current);
        let base = clamp(self.step_from(current, step));
        let next = clamp(base + step);

        // 拦截冒泡，阻止 GPUI 内置 overflow_y_scroll 单帧硬跳（也保持内嵌列表滚轮隔离）
        cx.stop_propagation();
        if next != clamp(target) {
            self.glide_to(current, next);
            cx.notify(entity_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_SLOPE, ease_bezier, segment_duration, snap_to_device_pixel};
    use gpui_kit::{point, px};

    #[test]
    fn durations_follow_chromium_inverse_delta() {
        assert!((segment_duration(100.0) - 0.2).abs() < 1e-6);
        assert!((segment_duration(-120.0) - 0.2).abs() < 1e-6);
        assert!((segment_duration(300.0) - 0.15).abs() < 1e-6);
        assert!((segment_duration(900.0) - 0.1).abs() < 1e-6);
    }

    #[test]
    fn ease_in_out_matches_css_and_carries_slope() {
        let (half, slope) = ease_bezier(0.0, 0.5);
        assert!((half - 0.5).abs() < 1e-4);
        assert!(slope > 1.5);
        assert!(ease_bezier(0.0, 0.0).1.abs() < 1e-4);
        assert!((ease_bezier(2.0, 0.0).1 - 2.0).abs() < 1e-3);
        assert!((ease_bezier(0.0, 1.0).0 - 1.0).abs() < 1e-5);
    }

    #[test]
    fn clamped_slope_keeps_bezier_strictly_monotonic() {
        for k in 0..=24 {
            let slope = MAX_SLOPE * (k as f32 / 24.0);
            let mut prev = 0.0f32;
            for step in 0..=100 {
                let x = step as f32 / 100.0;
                let (y, dy_dx) = ease_bezier(slope, x);
                assert!(
                    y + 1e-5 >= prev && y <= 1.0 + 1e-5,
                    "non-monotonic y={y} after {prev} at x={x}, slope={slope}"
                );
                assert!(
                    dy_dx >= -1e-4,
                    "negative derivative {dy_dx} at x={x}, slope={slope}"
                );
                prev = y;
            }
        }
    }

    #[test]
    fn device_pixel_snap_aligns_fractional_dpi() {
        let snapped = snap_to_device_pixel(point(px(0.0), px(-10.3)), 1.5);
        // -10.3 * 1.5 = -15.45 -> round = -15 -> -15 / 1.5 = -10.0
        assert!((f32::from(snapped.y) - (-10.0)).abs() < 1e-4);
    }
}
