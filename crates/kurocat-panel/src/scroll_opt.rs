//! Wayland HiDPI scroll normalization, physical-pixel snapping, and `iced_tiny_skia`
//! single-rectangle scroll damage coalescing wrapper (`ScrollOptWrapper`).
//!
//! Solves three coupled bottlenecks in `iced` 0.14 (`winit` Wayland + `iced_tiny_skia` + `softbuffer`):
//! 1. **Wayland `2.6667x` `ScrollDelta::Pixels` double-scaling**: `winit` multiplies Wayland
//!    logical `wl_pointer::axis` deltas by `scale_factor` (`to_physical(scale_factor)`), while
//!    `iced_winit` forwards `PixelDelta` directly as logical pixels without dividing by `scale_factor`.
//! 2. **Fractional sub-pixel glyph cache thrashing**: arbitrary fractional scroll offsets shift
//!    every CJK glyph's `cosmic-text` `SubpixelBin` on each frame, forcing uncached `swash`
//!    re-rasterization. Accumulating physical-pixel remainders and snapping steps to integer
//!    physical pixels keeps `SubpixelBin` invariant across scroll frames while preserving total
//!    scroll distance losslessly.
//! 3. **`iced_graphics::damage::group` shattering (`58–71` overlapping rects)**: during scroll,
//!    per-primitive `Layer::damage` produces dozens of disjoint rects that exceed `AREA_THRESHOLD`
//!    and force `renderer.draw()` to iterate and clip-mask all quads/text 60+ times per frame.
//!    Modulating the `scrollable` clip viewport height by `0.0 / -0.001 / -0.002` logical px
//!    (`scroll_epoch % 3`) ONLY on frames where scroll translation actually changes causes
//!    `Layer::damage` to short-circuit across `softbuffer` buffer ages `1` and `2` into **1**
//!    clean `scroll_body` bounding rectangle, while preserving fine-grained partial damage
//!    (`~4.4%` viewport) when hovering controls or dragging sliders.

use iced::advanced::layout::{self, Layout};
use iced::advanced::mouse;
use iced::advanced::overlay;
use iced::advanced::renderer;
use iced::advanced::widget::operation::{self, Operation};
use iced::advanced::widget::tree::{self, Tree};
use iced::advanced::{Clipboard, Shell, Widget};
use iced::event::Event;
use iced::window;
use iced::{Element, Length, Rectangle, Size, Vector};

/// Clamp an output or window scale factor to a valid finite value `>= 1.0`.
#[inline]
pub fn sanitize_scale_factor(scale_factor: f32) -> f32 {
    if scale_factor.is_finite() && scale_factor >= 1.0 {
        scale_factor
    } else {
        1.0
    }
}

/// Sub-pixel physical height epsilon (`0.0`, `0.001`, `0.002` logical px) cycled on active scroll
/// epochs so `iced_tiny_skia::Layer::damage` short-circuits `previous.bounds != current.bounds`
/// across both `age = 1` and `age = 2` `softbuffer` backbuffers into 1 bounding rectangle.
#[inline]
pub fn coalesced_scroll_viewport(base_visible: Rectangle, scroll_epoch: u64) -> Rectangle {
    let eps = match scroll_epoch % 3 {
        0 => 0.0_f32,
        1 => 0.001_f32,
        _ => 0.002_f32,
    };
    Rectangle {
        height: (base_visible.height - eps).max(1.0),
        ..base_visible
    }
}

/// Normalize a Wayland `winit` `ScrollDelta::Pixels` `(raw_phys_x, raw_phys_y)` event (already
/// pre-multiplied by `scale_factor` inside `winit`'s Wayland pointer axis handler):
/// - Accumulates fractional physical pixels in `(rem_phys_x, rem_phys_y)` losslessly.
/// - Returns `None` when the accumulated step is `< 1` physical pixel on both axes so micro-jitter
///   triggers zero layout/draw work.
/// - Emits logical pixel deltas `(dx, dy)` aligned to exact integer physical-pixel boundaries
///   (`(dx * scale)` and resulting `translation * scale` land on exact integers).
pub fn normalize_wayland_pixel_scroll(
    raw_phys_x: f32,
    raw_phys_y: f32,
    rem_phys_x: &mut f32,
    rem_phys_y: &mut f32,
    scale_factor: f32,
    current_translation: Option<Vector>,
) -> Option<(f32, f32)> {
    let scale = sanitize_scale_factor(scale_factor);
    let rx = if raw_phys_x.is_finite() {
        raw_phys_x
    } else {
        0.0
    };
    let ry = if raw_phys_y.is_finite() {
        raw_phys_y
    } else {
        0.0
    };

    let acc_x = *rem_phys_x + rx;
    let acc_y = *rem_phys_y + ry;
    let phys_x = acc_x.trunc();
    let phys_y = acc_y.trunc();
    *rem_phys_x = acc_x - phys_x;
    *rem_phys_y = acc_y - phys_y;

    if phys_x == 0.0 && phys_y == 0.0 {
        return None;
    }

    if let Some(prev) = current_translation {
        let out_x = if phys_x == 0.0 {
            0.0
        } else {
            let target_phys_x = (prev.x * scale - phys_x).round();
            prev.x - target_phys_x / scale
        };
        let out_y = if phys_y == 0.0 {
            0.0
        } else {
            let target_phys_y = (prev.y * scale - phys_y).round();
            prev.y - target_phys_y / scale
        };
        if out_x == 0.0 && out_y == 0.0 {
            None
        } else {
            Some((out_x, out_y))
        }
    } else {
        Some((phys_x / scale, phys_y / scale))
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct ScrollOptState {
    rem_phys_x: f32,
    rem_phys_y: f32,
    runtime_scale_override: Option<f32>,
    scroll_epoch: u64,
}

impl ScrollOptState {
    #[inline]
    fn effective_scale(&self, configured_scale: f32) -> f32 {
        self.runtime_scale_override
            .map(sanitize_scale_factor)
            .unwrap_or_else(|| sanitize_scale_factor(configured_scale))
    }
}

/// Non-traversing O(1) `Operation` querying only the direct child `Scrollable`'s current
/// logical scroll `translation` without visiting any descendant content widgets.
#[derive(Default)]
struct QueryDirectScrollTranslation(Option<Vector>);

impl Operation<()> for QueryDirectScrollTranslation {
    fn scrollable(
        &mut self,
        _id: Option<&iced::widget::Id>,
        _bounds: Rectangle,
        _content_bounds: Rectangle,
        translation: Vector,
        _state: &mut dyn operation::Scrollable,
    ) {
        if self.0.is_none() {
            self.0 = Some(translation);
        }
    }

    fn traverse(&mut self, _operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
        // Intentionally do not traverse into scrollable content children (O(1)).
    }
}

fn query_direct_scroll_translation<Message, Theme, Renderer>(
    inner: &mut Element<'_, Message, Theme, Renderer>,
    inner_tree: &mut Tree,
    layout: Layout<'_>,
    renderer: &Renderer,
) -> Option<Vector>
where
    Renderer: iced::advanced::Renderer,
{
    let mut query = QueryDirectScrollTranslation::default();
    inner
        .as_widget_mut()
        .operate(inner_tree, layout, renderer, &mut query);
    query.0
}

/// Custom `iced::advanced::Widget` wrapper around `scrollable` normalizing Wayland HiDPI
/// touchpad `ScrollDelta::Pixels`, snapping scroll steps to physical pixels, and coalescing
/// scroll/thumb-drag `iced_tiny_skia` damage into 1 bounding rectangle.
pub struct ScrollOptWrapper<'a, Message, Theme = iced::Theme, Renderer = iced::Renderer> {
    inner: Element<'a, Message, Theme, Renderer>,
    scale_factor: f32,
}

impl<'a, Message, Theme, Renderer> ScrollOptWrapper<'a, Message, Theme, Renderer> {
    /// Wrap `inner` (typically `iced::widget::scrollable(...)`) with active `scale_factor`.
    pub fn new(inner: impl Into<Element<'a, Message, Theme, Renderer>>, scale_factor: f32) -> Self {
        Self {
            inner: inner.into(),
            scale_factor: sanitize_scale_factor(scale_factor),
        }
    }
}

/// Convenience helper wrapping `inner` in [`ScrollOptWrapper`].
pub fn scroll_opt<'a, Message, Theme, Renderer>(
    inner: impl Into<Element<'a, Message, Theme, Renderer>>,
    scale_factor: f32,
) -> ScrollOptWrapper<'a, Message, Theme, Renderer> {
    ScrollOptWrapper::new(inner, scale_factor)
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for ScrollOptWrapper<'_, Message, Theme, Renderer>
where
    Renderer: iced::advanced::Renderer,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<ScrollOptState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(ScrollOptState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.inner)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.inner));
    }

    fn size(&self) -> Size<Length> {
        self.inner.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.inner.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.inner
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.inner
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<ScrollOptState>();

        if let Event::Window(window::Event::Rescaled(new_scale)) = event {
            state.runtime_scale_override = Some(sanitize_scale_factor(*new_scale));
        }

        let prev_translation = query_direct_scroll_translation(
            &mut self.inner,
            &mut tree.children[0],
            layout,
            renderer,
        );

        let mut forwarded_wheel_on_non_scrollable = false;

        match event {
            Event::Mouse(mouse::Event::WheelScrolled {
                delta: mouse::ScrollDelta::Pixels { x, y },
            }) if cursor.is_over(layout.bounds()) => {
                let scale = state.effective_scale(self.scale_factor);
                let Some((dx, dy)) = normalize_wayland_pixel_scroll(
                    *x,
                    *y,
                    &mut state.rem_phys_x,
                    &mut state.rem_phys_y,
                    scale,
                    prev_translation,
                ) else {
                    shell.capture_event();
                    return;
                };

                let normalized_event = Event::Mouse(mouse::Event::WheelScrolled {
                    delta: mouse::ScrollDelta::Pixels { x: dx, y: dy },
                });
                forwarded_wheel_on_non_scrollable = prev_translation.is_none();
                self.inner.as_widget_mut().update(
                    &mut tree.children[0],
                    &normalized_event,
                    layout,
                    cursor,
                    renderer,
                    clipboard,
                    shell,
                    viewport,
                );
            }
            _ => {
                if matches!(event, Event::Mouse(mouse::Event::WheelScrolled { .. }))
                    && cursor.is_over(layout.bounds())
                {
                    forwarded_wheel_on_non_scrollable = prev_translation.is_none();
                }
                self.inner.as_widget_mut().update(
                    &mut tree.children[0],
                    event,
                    layout,
                    cursor,
                    renderer,
                    clipboard,
                    shell,
                    viewport,
                );
            }
        }

        let next_translation = query_direct_scroll_translation(
            &mut self.inner,
            &mut tree.children[0],
            layout,
            renderer,
        );

        if let (Some(prev), Some(next)) = (prev_translation, next_translation) {
            if (prev.x - next.x).abs() > 1e-5 || (prev.y - next.y).abs() > 1e-5 {
                state.scroll_epoch = state.scroll_epoch.wrapping_add(1);
            }
        } else if forwarded_wheel_on_non_scrollable {
            state.scroll_epoch = state.scroll_epoch.wrapping_add(1);
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<ScrollOptState>();
        let Some(base_visible) = layout.bounds().intersection(viewport) else {
            return;
        };
        let coalesced_bounds = coalesced_scroll_viewport(base_visible, state.scroll_epoch);

        self.inner.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            &coalesced_bounds,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.inner.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.inner.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, Message, Theme, Renderer> From<ScrollOptWrapper<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: 'a,
    Theme: 'a,
    Renderer: iced::advanced::Renderer + 'a,
{
    fn from(wrapper: ScrollOptWrapper<'a, Message, Theme, Renderer>) -> Self {
        Element::new(wrapper)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    use iced::advanced::clipboard;
    use iced::advanced::graphics::damage;
    use iced::advanced::Renderer as _;
    use iced::{Color, Font, Pixels, Point, Theme};

    use crate::state::{PanelMessage, PanelModel};
    use crate::ui::render_panel;
    use kurocat_core::ipc::{ConnectedOutput, DaemonSnapshot};

    #[test]
    fn normalize_wayland_pixel_scroll_divides_by_scale_snaps_to_physical_pixels_and_preserves_remainder(
    ) {
        let scale = 2.666_666_7_f32;
        let mut rem_x = 0.0_f32;
        let mut rem_y = 0.0_f32;

        // 1. Sub-pixel jitter (< 1.0 physical px) is swallowed cleanly while accumulating remainder
        assert_eq!(
            normalize_wayland_pixel_scroll(
                0.0,
                -0.4,
                &mut rem_x,
                &mut rem_y,
                scale,
                Some(Vector::ZERO)
            ),
            None
        );
        assert_eq!(
            normalize_wayland_pixel_scroll(
                0.0,
                -0.4,
                &mut rem_x,
                &mut rem_y,
                scale,
                Some(Vector::ZERO)
            ),
            None
        );
        assert!((rem_y - (-0.8)).abs() < 1e-6);

        // 3rd -0.4 physical px pushes accumulator to -1.2 -> emits -1.0 physical px (-1.0 / scale logical)
        // and retains -0.2 physical px remainder!
        let (_, dy1) = normalize_wayland_pixel_scroll(
            0.0,
            -0.4,
            &mut rem_x,
            &mut rem_y,
            scale,
            Some(Vector::ZERO),
        )
        .expect("crossed 1 physical pixel threshold");
        assert!((dy1 - (-1.0 / scale)).abs() < 1e-6);
        assert!((rem_y - (-0.2)).abs() < 1e-6);
        assert!(((dy1 * scale) - (-1.0)).abs() < 1e-5);

        // 2. Feed 60 fractional micro-events of -2.6666667 * 1.35 = -3.6 physical px each
        //    Total physical distance = -0.2 (existing rem) + 60 * (-3.6) = -216.2 physical px
        //    -> total emitted physical pixels must equal -216.0 (exact!), remainder = -0.2!
        let mut translation = Vector::new(0.0, -dy1); // scrollable moves by -dy
        let mut emitted_steps = 1usize;
        for _ in 0..60 {
            if let Some((_, dy)) = normalize_wayland_pixel_scroll(
                0.0,
                -3.6,
                &mut rem_x,
                &mut rem_y,
                scale,
                Some(translation),
            ) {
                emitted_steps += 1;
                // Scrollable applies `offset_y += -dy`
                translation.y -= dy;
                // Every single scroll position lands on an EXACT integer physical pixel!
                let phys_pos = translation.y * scale;
                assert!(
                    (phys_pos - phys_pos.round()).abs() < 1e-3,
                    "scroll translation must stay locked to integer physical pixels, got phys_pos={phys_pos}"
                );
            }
        }
        assert!(emitted_steps > 50);
        // 1 initial physical px + 216 physical px = 217 physical px total
        let final_phys = translation.y * scale;
        assert!(
            (final_phys - 217.0).abs() < 1e-3,
            "total scroll distance must be conserved losslessly: expected 217.0 phys px (`81.375` logical @ 2.6667x), got {final_phys}"
        );
        assert!((rem_y - (-0.2)).abs() < 1e-4);

        // 3. Direct winit -32.0 physical px (`-12.0 * 2.6666667`) normalizes to exact `-12.0` logical px (1.0x speed!)
        let mut rx = 0.0;
        let mut ry = 0.0;
        let (_, dy_12) =
            normalize_wayland_pixel_scroll(0.0, -32.0, &mut rx, &mut ry, scale, Some(Vector::ZERO))
                .expect("emit 32 physical px");
        assert!(
            (dy_12 - (-12.0)).abs() < 1e-5,
            "expected -32.0 winit physical px @ 2.6667x -> -12.0 logical px, got {dy_12}"
        );
    }

    #[derive(Default)]
    struct TestProbe {
        scrollable_bounds: Option<Rectangle>,
        scrollable_content: Option<Rectangle>,
        scrollable_translation: Option<Vector>,
        scale_label: Option<Rectangle>,
    }

    impl Operation<()> for TestProbe {
        fn scrollable(
            &mut self,
            _id: Option<&iced::widget::Id>,
            bounds: Rectangle,
            content_bounds: Rectangle,
            translation: Vector,
            _state: &mut dyn operation::Scrollable,
        ) {
            self.scrollable_bounds = Some(bounds);
            self.scrollable_content = Some(content_bounds);
            self.scrollable_translation = Some(translation);
        }

        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
            operate(self);
        }

        fn text(&mut self, _id: Option<&iced::widget::Id>, bounds: Rectangle, text: &str) {
            if text.contains("缩放大小 · Scale") {
                self.scale_label = Some(bounds);
            }
        }
    }

    /// Drive `render_panel` directly through `Widget::{layout, update, draw}` and `iced::Renderer`
    /// (`iced_tiny_skia`) to verify `scroll_epoch % 3` coalesces damage across `age = 1` AND
    /// `age = 2` to 1 bounding rect on scroll & thumb drag while preserving small partial damage
    /// on slider drag!
    #[test]
    fn scroll_epoch_coalesces_tiny_skia_damage_for_age_1_and_2_while_preserving_partial_slider_damage(
    ) {
        let scale = 2.666_666_7_f32;
        let logical_size = Size::new(702.0, 864.0);
        let viewport_rect = Rectangle::with_size(logical_size);
        let limits = layout::Limits::new(Size::ZERO, logical_size)
            .width(logical_size.width)
            .height(logical_size.height);
        let theme = Theme::Dark;
        let text_style = renderer::Style {
            text_color: Color::WHITE,
        };

        let mut snap = DaemonSnapshot::default();
        snap.connected_outputs.push(ConnectedOutput {
            name: "eDP-1".to_string(),
            description: None,
            logical_width: 1440,
            logical_height: 900,
            scale: f64::from(scale),
        });
        snap.active_output = Some("eDP-1".to_string());

        let mut model = PanelModel::from_snapshot(snap);
        let _ = model.update(PanelMessage::WindowOpened {
            width: logical_size.width,
            height: logical_size.height,
        });

        let mut renderer = iced::Renderer::new(Font::default(), Pixels(16.0));
        let mut null_clip = clipboard::Null;
        let mut element = render_panel(&model);
        let mut tree = Tree::new(&element);

        // Initial layout + warm frames (seed layer_stack for age=1 and age=2)
        let node = element
            .as_widget_mut()
            .layout(&mut tree, &renderer, &limits);
        let cursor_center = mouse::Cursor::Available(Point::new(
            logical_size.width * 0.5,
            logical_size.height * 0.5,
        ));
        let mut messages = Vec::new();
        {
            let mut shell = Shell::new(&mut messages);
            element.as_widget_mut().update(
                &mut tree,
                &Event::Window(window::Event::RedrawRequested(iced::time::Instant::now())),
                Layout::new(&node),
                cursor_center,
                &renderer,
                &mut null_clip,
                &mut shell,
                &viewport_rect,
            );
        }
        renderer.reset(viewport_rect);
        element.as_widget().draw(
            &tree,
            &mut renderer,
            &theme,
            &text_style,
            Layout::new(&node),
            cursor_center,
            &viewport_rect,
        );

        let initial_layers = renderer.layers().to_vec();
        let mut layer_stack = VecDeque::new();
        layer_stack.push_front(initial_layers.clone());
        layer_stack.push_front(initial_layers);

        // 1. Scroll 6 consecutive frames (`dy = -32.0` raw physical -> `-12.0` logical each)
        //    Verify BOTH age=1 and age=2 produce EXACTLY 1 coalesced damage rectangle!
        for step in 1..=6 {
            let node = element
                .as_widget_mut()
                .layout(&mut tree, &renderer, &limits);
            let mut shell = Shell::new(&mut messages);
            element.as_widget_mut().update(
                &mut tree,
                &Event::Mouse(mouse::Event::WheelScrolled {
                    delta: mouse::ScrollDelta::Pixels { x: 0.0, y: -32.0 },
                }),
                Layout::new(&node),
                cursor_center,
                &renderer,
                &mut null_clip,
                &mut shell,
                &viewport_rect,
            );
            element.as_widget_mut().update(
                &mut tree,
                &Event::Window(window::Event::RedrawRequested(iced::time::Instant::now())),
                Layout::new(&node),
                cursor_center,
                &renderer,
                &mut null_clip,
                &mut shell,
                &viewport_rect,
            );

            renderer.reset(viewport_rect);
            element.as_widget().draw(
                &tree,
                &mut renderer,
                &theme,
                &text_style,
                Layout::new(&node),
                cursor_center,
                &viewport_rect,
            );
            let curr = renderer.layers().to_vec();

            for age in [1usize, 2usize] {
                let prev = &layer_stack[age - 1];
                let raw = damage::diff(
                    prev,
                    &curr,
                    |l| vec![l.bounds],
                    |prev_layer, curr_layer| {
                        if prev_layer.bounds != curr_layer.bounds {
                            return vec![prev_layer.bounds, curr_layer.bounds];
                        }
                        let mut dmg = damage::list(
                            &prev_layer.quads,
                            &curr_layer.quads,
                            |(quad, _)| {
                                quad.bounds
                                    .expand(1.0)
                                    .intersection(&curr_layer.bounds)
                                    .into_iter()
                                    .collect()
                            },
                            |(qa, ba), (qb, bb)| qa == qb && ba == bb,
                        );
                        dmg.extend(damage::diff(
                            &prev_layer.text,
                            &curr_layer.text,
                            |item| {
                                item.as_slice()
                                    .iter()
                                    .filter_map(iced::advanced::graphics::Text::visible_bounds)
                                    .map(|b| b * item.transformation())
                                    .collect()
                            },
                            |ta, tb| {
                                damage::list(
                                    ta.as_slice(),
                                    tb.as_slice(),
                                    |t| {
                                        t.visible_bounds()
                                            .into_iter()
                                            .map(|b| b * ta.transformation())
                                            .collect()
                                    },
                                    |a, b| a == b,
                                )
                            },
                        ));
                        dmg
                    },
                );
                let grouped = damage::group(raw, viewport_rect);
                assert_eq!(
                    grouped.len(),
                    1,
                    "scroll step {step} (age={age}) must coalesce to EXACTLY 1 damage rect, got {}: {grouped:?}",
                    grouped.len()
                );
            }

            layer_stack.push_front(curr);
            layer_stack.truncate(3);
        }

        // Verify 6 steps of -32.0 physical px @ 2.6667x moved translation.y by exact 6 * 12.0 = 72.0 logical px!
        let mut probe = TestProbe::default();
        {
            let node = element
                .as_widget_mut()
                .layout(&mut tree, &renderer, &limits);
            element
                .as_widget_mut()
                .operate(&mut tree, Layout::new(&node), &renderer, &mut probe);
        }
        let trans_y = probe.scrollable_translation.expect("translation").y;
        assert!(
            (trans_y - 72.0).abs() < 1e-2,
            "expected 6 * 12.0 = 72.0 logical px (1.0x Wayland speed), got {trans_y}"
        );

        // 2. Scrollbar thumb drag ALSO increments scroll_epoch and coalesces to 1 damage rect!
        let sb = probe.scrollable_bounds.expect("scrollable bounds");
        let cb = probe.scrollable_content.expect("content bounds");
        let ratio = sb.height / cb.height;
        let thumb_h = (sb.height * ratio).max(2.0);
        let thumb_x = sb.x + sb.width - 6.0;
        let thumb_y0 = sb.y + (trans_y * ratio) + thumb_h * 0.5;
        let grab_pt = Point::new(thumb_x, thumb_y0);

        {
            let node = element
                .as_widget_mut()
                .layout(&mut tree, &renderer, &limits);
            let mut shell = Shell::new(&mut messages);
            for ev in [
                Event::Mouse(mouse::Event::CursorMoved { position: grab_pt }),
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            ] {
                element.as_widget_mut().update(
                    &mut tree,
                    &ev,
                    Layout::new(&node),
                    mouse::Cursor::Available(grab_pt),
                    &renderer,
                    &mut null_clip,
                    &mut shell,
                    &viewport_rect,
                );
            }
        }
        let drag_pt = Point::new(thumb_x - 25.0, thumb_y0 + 60.0);
        {
            let node = element
                .as_widget_mut()
                .layout(&mut tree, &renderer, &limits);
            let mut shell = Shell::new(&mut messages);
            for ev in [
                Event::Mouse(mouse::Event::CursorMoved { position: drag_pt }),
                Event::Window(window::Event::RedrawRequested(iced::time::Instant::now())),
            ] {
                element.as_widget_mut().update(
                    &mut tree,
                    &ev,
                    Layout::new(&node),
                    mouse::Cursor::Available(drag_pt),
                    &renderer,
                    &mut null_clip,
                    &mut shell,
                    &viewport_rect,
                );
            }
            renderer.reset(viewport_rect);
            element.as_widget().draw(
                &tree,
                &mut renderer,
                &theme,
                &text_style,
                Layout::new(&node),
                mouse::Cursor::Available(drag_pt),
                &viewport_rect,
            );
            let curr = renderer.layers().to_vec();
            let raw = damage::diff(
                &layer_stack[1],
                &curr,
                |l| vec![l.bounds],
                |a, b| {
                    if a.bounds != b.bounds {
                        vec![a.bounds, b.bounds]
                    } else {
                        vec![a.bounds]
                    }
                },
            );
            let grouped = damage::group(raw, viewport_rect);
            assert_eq!(
                grouped.len(),
                1,
                "scrollbar thumb drag must coalesce to 1 damage rect, got {grouped:?}"
            );
            assert_ne!(
                layer_stack[1][1].bounds, curr[1].bounds,
                "scrollbar thumb drag must increment scroll_epoch so content layer bounds differ"
            );
            layer_stack.push_front(curr);
            layer_stack.truncate(3);

            // Release thumb and settle both buffers at stationary scroll_epoch with cursor_center
            for ev in [
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
                Event::Mouse(mouse::Event::CursorMoved {
                    position: Point::new(logical_size.width * 0.5, logical_size.height * 0.5),
                }),
                Event::Window(window::Event::RedrawRequested(iced::time::Instant::now())),
            ] {
                element.as_widget_mut().update(
                    &mut tree,
                    &ev,
                    Layout::new(&node),
                    cursor_center,
                    &renderer,
                    &mut null_clip,
                    &mut shell,
                    &viewport_rect,
                );
            }
            renderer.reset(viewport_rect);
            element.as_widget().draw(
                &tree,
                &mut renderer,
                &theme,
                &text_style,
                Layout::new(&node),
                cursor_center,
                &viewport_rect,
            );
            let settled = renderer.layers().to_vec();
            layer_stack.push_front(settled.clone());
            layer_stack.push_front(settled);
            layer_stack.truncate(3);
        }

        // 3. Non-scrolling state change (ScaleChanged slider update) preserves fine-grained partial damage (< 15% viewport)!
        drop(element);
        let _ = model.update(PanelMessage::ScaleChanged(1.12));
        let mut element2 = render_panel(&model);
        element2.as_widget().diff(&mut tree);
        let node2 = element2
            .as_widget_mut()
            .layout(&mut tree, &renderer, &limits);
        {
            let mut shell = Shell::new(&mut messages);
            element2.as_widget_mut().update(
                &mut tree,
                &Event::Window(window::Event::RedrawRequested(iced::time::Instant::now())),
                Layout::new(&node2),
                cursor_center,
                &renderer,
                &mut null_clip,
                &mut shell,
                &viewport_rect,
            );
        }
        renderer.reset(viewport_rect);
        element2.as_widget().draw(
            &tree,
            &mut renderer,
            &theme,
            &text_style,
            Layout::new(&node2),
            cursor_center,
            &viewport_rect,
        );
        let slider_layers = renderer.layers().to_vec();
        assert_eq!(
            layer_stack[1][1].bounds, slider_layers[1].bounds,
            "non-scroll slider update must NOT increment scroll_epoch"
        );
        let raw_slider = damage::diff(
            &layer_stack[1],
            &slider_layers,
            |l| vec![l.bounds],
            |prev_layer, curr_layer| {
                if prev_layer.bounds != curr_layer.bounds {
                    return vec![prev_layer.bounds, curr_layer.bounds];
                }
                let mut dmg = damage::list(
                    &prev_layer.quads,
                    &curr_layer.quads,
                    |(quad, _)| {
                        quad.bounds
                            .expand(1.0)
                            .intersection(&curr_layer.bounds)
                            .into_iter()
                            .collect()
                    },
                    |(qa, ba), (qb, bb)| qa == qb && ba == bb,
                );
                dmg.extend(damage::diff(
                    &prev_layer.text,
                    &curr_layer.text,
                    |item| {
                        item.as_slice()
                            .iter()
                            .filter_map(iced::advanced::graphics::Text::visible_bounds)
                            .map(|b| b * item.transformation())
                            .collect()
                    },
                    |ta, tb| {
                        damage::list(
                            ta.as_slice(),
                            tb.as_slice(),
                            |t| {
                                t.visible_bounds()
                                    .into_iter()
                                    .map(|b| b * ta.transformation())
                                    .collect()
                            },
                            |a, b| a == b,
                        )
                    },
                ));
                dmg
            },
        );
        let grouped_slider = damage::group(raw_slider, viewport_rect);
        let slider_area: f32 = grouped_slider.iter().map(Rectangle::area).sum();
        let pct = (slider_area / viewport_rect.area()) * 100.0;
        assert_eq!(grouped_slider.len(), 1);
        assert!(
            pct > 0.1 && pct < 15.0,
            "non-scroll slider update must keep fine-grained partial damage (<15% viewport), got {pct:.2}% ({grouped_slider:?})"
        );
    }
}
