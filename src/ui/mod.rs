//! Custom GUI engine (`wgpu` + `glyphon` + project-owned layout/input/theme).

pub mod geometry;
pub mod input;
pub mod layout;
pub mod renderer;
pub mod theme;
pub mod widget;

use std::time::{Duration, Instant};

use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::CursorIcon;

use crate::core::{AppAction, AppState};

use self::geometry::{Point, Rect, Size};
use self::input::{InputState, ResizeEdge, WidgetId};
use self::layout::DashboardLayout;
use self::theme::Theme;
use self::widget::{PerfMetrics, SceneFrame, build_dashboard_scene};

/// Bounded transition animation that stops requesting redraws once settled.
#[derive(Debug)]
struct TransitionValue {
    current: f32,
    target: f32,
    last_tick: Instant,
    duration: Duration,
}

impl TransitionValue {
    fn new(duration: Duration) -> Self {
        Self {
            current: 0.0,
            target: 0.0,
            last_tick: Instant::now(),
            duration,
        }
    }

    fn set_target(&mut self, target: f32) -> bool {
        let clamped = target.clamp(0.0, 1.0);
        if (self.target - clamped).abs() > f32::EPSILON {
            self.target = clamped;
            self.last_tick = Instant::now();
            true
        } else {
            false
        }
    }

    fn advance(&mut self) -> bool {
        if (self.current - self.target).abs() <= 0.001 {
            self.current = self.target;
            return false;
        }
        let now = Instant::now();
        let dt = now.saturating_duration_since(self.last_tick).as_secs_f32();
        self.last_tick = now;

        let step = (dt / self.duration.as_secs_f32()).min(1.0);
        if self.current < self.target {
            self.current = (self.current + step).min(self.target);
        } else {
            self.current = (self.current - step).max(self.target);
        }
        (self.current - self.target).abs() > 0.001
    }
}

/// Result of pointer movement over the custom UI.
#[derive(Debug, Clone, Copy)]
pub struct PointerMoveOutcome {
    pub needs_redraw: bool,
    pub cursor_icon: CursorIcon,
}

/// Result of a primary mouse button press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerPressOutcome {
    None,
    StartResize(ResizeEdge),
    StartWindowDrag,
    Handled { needs_redraw: bool },
}

/// Coordinates custom UI state, layout, focus, and scene generation.
pub struct UiController {
    pub theme: Theme,
    pub input: InputState,
    cta_hover_anim: TransitionValue,
    scroll_target: f32,
    last_scroll_tick: Option<Instant>,
    dragging_scrollbar: bool,
    current_scene: Option<SceneFrame>,
}

impl Default for UiController {
    fn default() -> Self {
        Self::new()
    }
}

impl UiController {
    pub fn new() -> Self {
        Self {
            theme: Theme::default(),
            input: InputState::default(),
            cta_hover_anim: TransitionValue::new(Duration::from_millis(120)),
            scroll_target: 0.0,
            last_scroll_tick: None,
            dragging_scrollbar: false,
            current_scene: None,
        }
    }

    /// Recomputes layout and scene primitives for the current state and window size.
    pub fn build_scene(
        &mut self,
        state: &AppState,
        window_size: Size,
        is_maximized: bool,
        perf: PerfMetrics,
    ) -> &SceneFrame {
        let mode = state.effective_mode(window_size.width);
        let layout = DashboardLayout::compute(window_size, mode, state.active_screen, &self.theme);
        let mut scene = build_dashboard_scene(
            state,
            &self.input,
            &layout,
            &self.theme,
            is_maximized,
            self.cta_hover_anim.current,
            perf,
        );
        scene.max_scroll = scene.max_scroll.max(0.0);
        self.scroll_target = self.scroll_target.clamp(0.0, scene.max_scroll);
        self.input.scroll_offset = self.input.scroll_offset.clamp(0.0, scene.max_scroll);
        self.current_scene = Some(scene);
        self.current_scene.as_ref().expect("scene just populated")
    }

    /// Queues a smooth scroll delta toward `scroll_target` when content overflows.
    pub fn handle_mouse_wheel(&mut self, delta_y: f32) -> bool {
        let max_scroll = self
            .current_scene
            .as_ref()
            .map(|s| s.max_scroll)
            .unwrap_or(0.0);
        if max_scroll <= 0.0 {
            return false;
        }
        let next = (self.scroll_target - delta_y).clamp(0.0, max_scroll);
        let changed = (next - self.scroll_target).abs() > 0.1
            || (next - self.input.scroll_offset).abs() > 0.25;
        self.scroll_target = next;
        if changed {
            self.last_scroll_tick = Some(Instant::now());
        }
        changed
    }

    pub fn reset_scroll(&mut self) {
        self.input.scroll_offset = 0.0;
        self.scroll_target = 0.0;
        self.last_scroll_tick = None;
        self.dragging_scrollbar = false;
    }

    /// Advances bounded CTA and damped scroll animations; returns `true` if another frame is needed.
    pub fn tick_animations(&mut self) -> bool {
        let cta_active = self.cta_hover_anim.advance();
        let diff = self.scroll_target - self.input.scroll_offset;
        let scroll_active = if diff.abs() <= 0.25 {
            self.input.scroll_offset = self.scroll_target;
            self.last_scroll_tick = None;
            false
        } else {
            let now = Instant::now();
            let dt = self
                .last_scroll_tick
                .map(|t| now.saturating_duration_since(t).as_secs_f32())
                .unwrap_or(1.0 / 60.0)
                .clamp(0.001, 0.05);
            self.last_scroll_tick = Some(now);
            let factor = 1.0 - (-22.0 * dt).exp();
            self.input.scroll_offset += diff * factor;
            (self.scroll_target - self.input.scroll_offset).abs() > 0.25
        };
        cta_active || scroll_active
    }

    fn apply_scrollbar_drag(&mut self, y: f32) -> bool {
        let Some(scene) = &self.current_scene else {
            return false;
        };
        let Some(track) = scene.scrollbar_track else {
            return false;
        };
        let max_scroll = scene.max_scroll;
        if max_scroll <= 0.5 || track.height <= 24.0 {
            return false;
        }
        let total_h = track.height + max_scroll;
        let thumb_h = ((track.height / total_h) * track.height).clamp(24.0, track.height);
        let travel = (track.height - thumb_h).max(1.0);
        let progress = ((y - track.y - thumb_h * 0.5) / travel).clamp(0.0, 1.0);
        let next = progress * max_scroll;
        let changed = (next - self.input.scroll_offset).abs() > 0.25;
        self.input.scroll_offset = next;
        self.scroll_target = next;
        self.last_scroll_tick = None;
        changed
    }

    pub fn handle_pointer_move(
        &mut self,
        pos: Point,
        window_size: Size,
        is_maximized: bool,
    ) -> PointerMoveOutcome {
        self.input.cursor_pos = Some(pos);

        if self.dragging_scrollbar {
            let needs_redraw = self.apply_scrollbar_drag(pos.y);
            return PointerMoveOutcome {
                needs_redraw,
                cursor_icon: CursorIcon::Default,
            };
        }

        if !is_maximized && let Some(edge) = ResizeEdge::detect(pos, window_size) {
            let hovered_changed = self.input.hovered.take().is_some();
            let anim_changed = self.cta_hover_anim.set_target(0.0);
            return PointerMoveOutcome {
                needs_redraw: hovered_changed || anim_changed,
                cursor_icon: edge.cursor_icon(),
            };
        }

        let hit = self
            .current_scene
            .as_ref()
            .and_then(|scene| scene.hit_test(pos));
        let new_hover = hit.map(|target| target.id);
        let is_text = hit.is_some_and(|target| target.is_text_input);

        let hovered_changed = self.input.hovered != new_hover;
        self.input.hovered = new_hover;

        let cta_target = if new_hover == Some(WidgetId::PrimaryActionButton) {
            1.0
        } else {
            0.0
        };
        let anim_changed = self.cta_hover_anim.set_target(cta_target);

        let cursor_icon = if is_text {
            CursorIcon::Text
        } else if new_hover.is_some() {
            CursorIcon::Pointer
        } else {
            CursorIcon::Default
        };

        PointerMoveOutcome {
            needs_redraw: hovered_changed || anim_changed,
            cursor_icon,
        }
    }

    pub fn handle_pointer_leave(&mut self) -> bool {
        self.input.cursor_pos = None;
        self.dragging_scrollbar = false;
        let hovered_changed = self.input.hovered.take().is_some();
        let pressed_changed = self.input.pressed.take().is_some();
        let anim_changed = self.cta_hover_anim.set_target(0.0);
        hovered_changed || pressed_changed || anim_changed
    }

    pub fn handle_pointer_press(
        &mut self,
        pos: Point,
        window_size: Size,
        is_maximized: bool,
    ) -> PointerPressOutcome {
        self.input.cursor_pos = Some(pos);

        if !is_maximized && let Some(edge) = ResizeEdge::detect(pos, window_size) {
            return PointerPressOutcome::StartResize(edge);
        }

        if let Some(scene) = &self.current_scene {
            if let Some(track) = scene.scrollbar_track {
                let hit_track = Rect::new(track.x - 4.0, track.y, track.width + 4.0, track.height);
                if hit_track.contains(pos) {
                    self.dragging_scrollbar = true;
                    let needs_redraw = self.apply_scrollbar_drag(pos.y);
                    return PointerPressOutcome::Handled { needs_redraw };
                }
            }
            if let Some(hit) = scene.hit_test(pos) {
                let id = hit.id;
                let prev_focused = self.input.focused;
                let prev_pressed = self.input.pressed;
                self.input.pressed = Some(id);
                self.input.focused = if hit.focusable { Some(id) } else { None };
                self.input.keyboard_focus_visible = hit.is_text_input;
                let needs_redraw =
                    prev_pressed != self.input.pressed || prev_focused != self.input.focused;
                return PointerPressOutcome::Handled { needs_redraw };
            }
            if scene.drag_area.contains(pos) {
                self.input.focused = None;
                self.input.keyboard_focus_visible = false;
                return PointerPressOutcome::StartWindowDrag;
            }
        }

        let cleared_focus = self.input.focused.take().is_some();
        self.input.keyboard_focus_visible = false;
        PointerPressOutcome::Handled {
            needs_redraw: cleared_focus,
        }
    }

    pub fn handle_pointer_release(&mut self, pos: Point) -> (Option<AppAction>, bool) {
        if self.dragging_scrollbar {
            self.dragging_scrollbar = false;
            return (None, true);
        }
        let Some(pressed_id) = self.input.pressed.take() else {
            return (None, false);
        };

        let action = self.current_scene.as_ref().and_then(|scene| {
            let hit = scene.hit_test(pos)?;
            if hit.id == pressed_id {
                hit.action.clone()
            } else {
                None
            }
        });

        (action, true)
    }

    pub fn handle_key_event(
        &mut self,
        event: &KeyEvent,
        modifiers: ModifiersState,
    ) -> (Option<AppAction>, bool) {
        if event.state != ElementState::Pressed {
            return (None, false);
        }

        match &event.logical_key {
            Key::Named(NamedKey::Tab) => {
                let order = self
                    .current_scene
                    .as_ref()
                    .map(|scene| scene.focus_order.as_slice())
                    .unwrap_or(&[]);
                let changed = self.input.cycle_focus(order, modifiers.shift_key());
                let field_action = self
                    .input
                    .focused_text_field()
                    .map(AppAction::FocusTextField);
                (field_action, changed)
            }
            Key::Named(NamedKey::Escape) => {
                if let Some(cancel_action) = self.current_scene.as_ref().and_then(|s| {
                    s.action_for(WidgetId::ImportModalCancelButton)
                        .or_else(|| s.action_for(WidgetId::InstanceEditCancelButton))
                        .or_else(|| s.action_for(WidgetId::SetupWizardSkipButton))
                        .cloned()
                }) {
                    return (Some(cancel_action), false);
                }
                let had_focus =
                    self.input.focused.take().is_some() || self.input.keyboard_focus_visible;
                self.input.keyboard_focus_visible = false;
                (None, had_focus)
            }
            Key::Named(NamedKey::Enter) => {
                if let Some(focused) = self.input.focused {
                    if self.input.is_text_input_focused() {
                        return (Some(AppAction::SubmitActiveInput), false);
                    }
                    let action = self
                        .current_scene
                        .as_ref()
                        .and_then(|scene| scene.action_for(focused).cloned());
                    return (action, false);
                }
                (None, false)
            }
            Key::Named(NamedKey::Space) => {
                if self.input.is_text_input_focused() {
                    return (Some(AppAction::AppendInputText(String::from(" "))), false);
                }
                if let Some(focused) = self.input.focused {
                    let action = self
                        .current_scene
                        .as_ref()
                        .and_then(|scene| scene.action_for(focused).cloned());
                    return (action, false);
                }
                (None, false)
            }
            Key::Named(NamedKey::Backspace) => {
                if self.input.is_text_input_focused() {
                    return (Some(AppAction::BackspaceInput), false);
                }
                (None, false)
            }
            Key::Named(NamedKey::Delete) => {
                if self.input.is_text_input_focused() {
                    return (Some(AppAction::DeleteForwardInput), false);
                }
                (None, false)
            }
            Key::Named(NamedKey::ArrowLeft) => {
                if self.input.is_text_input_focused() {
                    return (
                        Some(AppAction::MoveTextCursor {
                            delta: -1,
                            home: false,
                            end: false,
                        }),
                        false,
                    );
                }
                (None, false)
            }
            Key::Named(NamedKey::ArrowRight) => {
                if self.input.is_text_input_focused() {
                    return (
                        Some(AppAction::MoveTextCursor {
                            delta: 1,
                            home: false,
                            end: false,
                        }),
                        false,
                    );
                }
                (None, false)
            }
            Key::Named(NamedKey::Home) => {
                if self.input.is_text_input_focused() {
                    return (
                        Some(AppAction::MoveTextCursor {
                            delta: 0,
                            home: true,
                            end: false,
                        }),
                        false,
                    );
                }
                (None, false)
            }
            Key::Named(NamedKey::End) => {
                if self.input.is_text_input_focused() {
                    return (
                        Some(AppAction::MoveTextCursor {
                            delta: 0,
                            home: false,
                            end: true,
                        }),
                        false,
                    );
                }
                (None, false)
            }
            Key::Character(ch) if modifiers.control_key() && ch.eq_ignore_ascii_case("a") => {
                if self.input.is_text_input_focused() {
                    return (Some(AppAction::SelectAllInput), false);
                }
                (None, false)
            }
            Key::Character(ch) if modifiers.control_key() && ch.eq_ignore_ascii_case("c") => {
                if self.input.is_text_input_focused() {
                    return (Some(AppAction::CopyActiveInput), false);
                }
                (None, false)
            }
            Key::Character(ch) if modifiers.control_key() && ch.eq_ignore_ascii_case("x") => {
                if self.input.is_text_input_focused() {
                    return (Some(AppAction::CutActiveInput), false);
                }
                (None, false)
            }
            Key::Character(ch) if modifiers.control_key() && ch.eq_ignore_ascii_case("v") => {
                if self.input.is_text_input_focused()
                    && let Some(clip) = crate::app::platform::read_clipboard_text()
                {
                    let clean: String = clip.chars().filter(|c| !c.is_control()).collect();
                    if !clean.is_empty() {
                        return (Some(AppAction::AppendInputText(clean)), false);
                    }
                }
                (None, false)
            }
            other_key => {
                if self.input.is_text_input_focused()
                    && !modifiers.control_key()
                    && !modifiers.alt_key()
                {
                    let raw = event.text.as_deref().or_else(|| match other_key {
                        Key::Character(s) => Some(s.as_str()),
                        _ => None,
                    });
                    if let Some(text) = raw {
                        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
                        if !clean.is_empty() {
                            return (Some(AppAction::AppendInputText(clean)), false);
                        }
                    }
                }
                (None, false)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::widget::PerfMetrics;

    #[test]
    fn pointer_press_and_release_dispatches_button_action() {
        let state = AppState::default();
        let mut ui = UiController::new();
        let size = Size::new(1080.0, 680.0);
        let perf = PerfMetrics {
            init_ms: 10.0,
            last_frame_ms: 1.0,
            render_count: 1,
            scale_factor: 1.0,
        };
        let scene = ui.build_scene(&state, size, false, perf);
        let btn_rect = scene
            .hit_targets
            .iter()
            .find(|t| t.id == WidgetId::PrimaryActionButton)
            .expect("primary button exists")
            .rect;
        let center = Point::new(
            btn_rect.x + btn_rect.width * 0.5,
            btn_rect.y + btn_rect.height * 0.5,
        );

        let press = ui.handle_pointer_press(center, size, false);
        assert!(matches!(press, PointerPressOutcome::Handled { .. }));
        let (action, redraw) = ui.handle_pointer_release(center);
        assert!(redraw);
        assert_eq!(action, Some(AppAction::PrimaryAction));
    }

    #[test]
    fn hover_animation_settles_without_infinite_redraws() {
        let mut anim = TransitionValue::new(Duration::from_millis(1));
        assert!(anim.set_target(1.0));
        std::thread::sleep(Duration::from_millis(5));
        assert!(!anim.advance());
        assert!((anim.current - 1.0).abs() <= 0.001);
    }

    #[test]
    fn smooth_scroll_interpolates_and_settles_to_zero_idle_redraws() {
        let mut state = AppState::default();
        state.active_screen = crate::core::PrimaryScreen::Mods;
        for i in 0..15 {
            state.mod_search_results.push(crate::mods::RemoteModResult {
                source: crate::mods::ModSource::Modrinth,
                id: format!("mod_{i}"),
                title: format!("Mod {i}"),
                summary: String::from("Smooth scroll test mod entry"),
                author: String::from("Tester"),
                distribution_allowed: true,
            });
        }
        let mut ui = UiController::new();
        let size = Size::new(1080.0, 680.0);
        let perf = PerfMetrics {
            init_ms: 10.0,
            last_frame_ms: 1.0,
            render_count: 1,
            scale_factor: 1.0,
        };
        let scene = ui.build_scene(&state, size, false, perf);
        assert!(scene.max_scroll > 50.0);

        assert!(ui.handle_mouse_wheel(-56.0));
        assert!((ui.scroll_target - 56.0).abs() < 0.1);
        for _ in 0..200 {
            ui.last_scroll_tick = Some(Instant::now() - Duration::from_millis(16));
            if !ui.tick_animations() {
                break;
            }
        }
        assert!(!ui.tick_animations());
        assert!((ui.input.scroll_offset - 56.0).abs() <= 0.3);
    }
}
