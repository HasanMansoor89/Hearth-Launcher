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

use self::geometry::{Point, Size};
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
        self.input.scroll_offset = self.input.scroll_offset.clamp(0.0, scene.max_scroll);
        scene.max_scroll = scene.max_scroll.max(0.0);
        self.current_scene = Some(scene);
        self.current_scene.as_ref().expect("scene just populated")
    }

    /// Scrolls the active screen body vertically when scrollable content overflows.
    pub fn handle_mouse_wheel(&mut self, delta_y: f32) -> bool {
        let max_scroll = self
            .current_scene
            .as_ref()
            .map(|s| s.max_scroll)
            .unwrap_or(0.0);
        if max_scroll <= 0.0 {
            return false;
        }
        let next = (self.input.scroll_offset - delta_y).clamp(0.0, max_scroll);
        let changed = (next - self.input.scroll_offset).abs() > 0.5;
        self.input.scroll_offset = next;
        changed
    }

    pub fn reset_scroll(&mut self) {
        self.input.scroll_offset = 0.0;
    }

    /// Advances any active bounded animations; returns `true` if another frame is needed.
    pub fn tick_animations(&mut self) -> bool {
        self.cta_hover_anim.advance()
    }

    pub fn handle_pointer_move(
        &mut self,
        pos: Point,
        window_size: Size,
        is_maximized: bool,
    ) -> PointerMoveOutcome {
        self.input.cursor_pos = Some(pos);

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
                (None, changed)
            }
            Key::Named(NamedKey::Escape) => {
                if let Some(cancel_action) = self
                    .current_scene
                    .as_ref()
                    .and_then(|s| s.action_for(WidgetId::ImportModalCancelButton).cloned())
                {
                    return (Some(cancel_action), false);
                }
                let had_focus =
                    self.input.focused.take().is_some() || self.input.keyboard_focus_visible;
                self.input.keyboard_focus_visible = false;
                (None, had_focus)
            }
            Key::Named(NamedKey::Enter) => {
                if let Some(focused) = self.input.focused {
                    if focused == WidgetId::FilterInput {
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
}
