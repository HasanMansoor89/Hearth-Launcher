//! Scene graph builder for the Minecraft-themed custom GPU UI (`DESIGN.md` v2).

use crate::accounts::Account;
use crate::core::{
    ActivityFilter, AppAction, AppState, DashboardMode, InstanceEditorState, LoaderKind,
    PrimaryScreen, SetupItemStatus, SetupWizardState, TextFieldId, VersionFilter,
};
use crate::instances::ImportStrategy;
use crate::java::select_best_runtime;
use crate::mods::ModSource;
use crate::versions::load_cached_version_metadata;
use tracing::Level;

use super::geometry::{Color, Point, Rect};
use super::input::{InputState, WidgetId};
use super::layout::DashboardLayout;
use super::theme::Theme;

/// Font family selector passed to `glyphon` via `DrawText`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontFamily {
    Pixel,
    Sans,
    Mono,
}

/// Font weight selector passed to `glyphon` via `DrawText`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontWeight {
    Regular,
    SemiBold,
    Bold,
}

/// Text alignment inside a target layout box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
}

/// Draw primitive for a sharp or rounded rectangle with optional border and clipping.
#[derive(Debug, Clone, Copy)]
pub struct DrawRect {
    pub rect: Rect,
    pub clip: Rect,
    pub fill: Color,
    pub border_color: Color,
    pub border_width: f32,
    pub corner_radius: f32,
}

/// Draw primitive for a styled text run inside a clipped rectangle.
#[derive(Debug, Clone)]
pub struct DrawText {
    pub rect: Rect,
    pub clip: Rect,
    pub text: String,
    pub font_size: f32,
    pub line_height: f32,
    pub color: Color,
    pub font: FontFamily,
    pub weight: FontWeight,
    pub align: TextAlign,
    pub wrap: bool,
    pub vertical_center: bool,
}

/// Interactive region in the scene frame for hit-testing and focus order.
#[derive(Debug, Clone)]
pub struct HitTarget {
    pub id: WidgetId,
    pub rect: Rect,
    pub action: Option<AppAction>,
    pub focusable: bool,
    pub is_text_input: bool,
}

/// Diagnostic metrics displayed in the Home footer.
#[derive(Debug, Clone, Copy)]
pub struct PerfMetrics {
    pub init_ms: f64,
    pub last_frame_ms: f64,
    pub render_count: u64,
    pub scale_factor: f64,
}

/// Complete declarative frame produced by the UI composition layer.
#[derive(Debug, Clone)]
pub struct SceneFrame {
    pub rects: Vec<DrawRect>,
    pub texts: Vec<DrawText>,
    pub overlay_rects: Vec<DrawRect>,
    pub overlay_texts: Vec<DrawText>,
    pub hit_targets: Vec<HitTarget>,
    pub focus_order: Vec<WidgetId>,
    pub drag_area: Rect,
    pub scrollbar_track: Option<Rect>,
    pub max_scroll: f32,
}

fn row_visible(row: Rect, body: Rect) -> bool {
    row.bottom() >= body.y && row.y <= body.bottom()
}

impl SceneFrame {
    pub fn hit_test(&self, point: Point) -> Option<&HitTarget> {
        self.hit_targets
            .iter()
            .rev()
            .find(|target| target.rect.contains(point))
    }

    pub fn action_for(&self, id: WidgetId) -> Option<&AppAction> {
        self.hit_targets
            .iter()
            .find(|target| target.id == id)
            .and_then(|target| target.action.as_ref())
    }
}

#[derive(Debug, Clone, Copy)]
enum ButtonStyle {
    Primary,
    Secondary,
    Danger,
    Disabled,
}

struct SceneBuilder<'a> {
    rects: Vec<DrawRect>,
    texts: Vec<DrawText>,
    overlay_rects: Vec<DrawRect>,
    overlay_texts: Vec<DrawText>,
    hit_targets: Vec<HitTarget>,
    focus_order: Vec<WidgetId>,
    input: &'a InputState,
    theme: &'a Theme,
    modal_open: bool,
    text_cursor_state: (TextFieldId, usize, bool),
}

impl<'a> SceneBuilder<'a> {
    fn new(
        input: &'a InputState,
        theme: &'a Theme,
        modal_open: bool,
        text_cursor_state: (TextFieldId, usize, bool),
    ) -> Self {
        Self {
            rects: Vec::with_capacity(192),
            texts: Vec::with_capacity(96),
            overlay_rects: Vec::new(),
            overlay_texts: Vec::new(),
            hit_targets: Vec::with_capacity(48),
            focus_order: Vec::with_capacity(48),
            input,
            theme,
            modal_open,
            text_cursor_state,
        }
    }

    fn push_solid(&mut self, rect: Rect, clip: Rect, fill: Color) {
        if rect.width <= 0.0 || rect.height <= 0.0 {
            return;
        }
        self.rects.push(DrawRect {
            rect,
            clip,
            fill,
            border_color: Color::TRANSPARENT,
            border_width: 0.0,
            corner_radius: 0.0,
        });
    }

    fn push_overlay_solid(&mut self, rect: Rect, clip: Rect, fill: Color) {
        if rect.width <= 0.0 || rect.height <= 0.0 {
            return;
        }
        self.overlay_rects.push(DrawRect {
            rect,
            clip,
            fill,
            border_color: Color::TRANSPARENT,
            border_width: 0.0,
            corner_radius: 0.0,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn push_text(
        &mut self,
        rect: Rect,
        clip: Rect,
        text: impl Into<String>,
        font_size: f32,
        line_height: f32,
        color: Color,
        font: FontFamily,
        weight: FontWeight,
        align: TextAlign,
        wrap: bool,
        vertical_center: bool,
    ) {
        self.texts.push(DrawText {
            rect,
            clip,
            text: text.into(),
            font_size,
            line_height,
            color,
            font,
            weight,
            align,
            wrap,
            vertical_center,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn push_overlay_text(
        &mut self,
        rect: Rect,
        clip: Rect,
        text: impl Into<String>,
        font_size: f32,
        line_height: f32,
        color: Color,
        font: FontFamily,
        weight: FontWeight,
        align: TextAlign,
        wrap: bool,
        vertical_center: bool,
    ) {
        self.overlay_texts.push(DrawText {
            rect,
            clip,
            text: text.into(),
            font_size,
            line_height,
            color,
            font,
            weight,
            align,
            wrap,
            vertical_center,
        });
    }

    /// Card with 2px outer outline (`#0e0e0e`), 2px inner stroke, and flat body fill.
    fn push_card(&mut self, rect: Rect, clip: Rect, fill: Color, inner_stroke: Color) {
        self.push_solid(rect, clip, self.theme.outline);
        let inner = rect.inset(2.0);
        self.push_solid(inner, clip, inner_stroke);
        self.push_solid(inner.inset(2.0), clip, fill);
    }

    fn push_overlay_card(&mut self, rect: Rect, clip: Rect, fill: Color, inner_stroke: Color) {
        self.push_overlay_solid(rect, clip, self.theme.outline);
        let inner = rect.inset(2.0);
        self.push_overlay_solid(inner, clip, inner_stroke);
        self.push_overlay_solid(inner.inset(2.0), clip, fill);
    }

    /// 3px beveled block icon or bar thumb inside a 2px `#0e0e0e` outline.
    fn push_bevel_block(
        &mut self,
        rect: Rect,
        clip: Rect,
        base: Color,
        hi: Color,
        lo: Color,
        bevel: f32,
    ) {
        self.push_solid(rect, clip, self.theme.outline);
        let inner = rect.inset(2.0);
        self.push_solid(inner, clip, base);
        if bevel > 0.0 && inner.width > bevel * 2.0 && inner.height > bevel * 2.0 {
            // Top and left highlight
            self.push_solid(Rect::new(inner.x, inner.y, inner.width, bevel), clip, hi);
            self.push_solid(Rect::new(inner.x, inner.y, bevel, inner.height), clip, hi);
            // Bottom and right shadow
            self.push_solid(
                Rect::new(inner.x, inner.bottom() - bevel, inner.width, bevel),
                clip,
                lo,
            );
            self.push_solid(
                Rect::new(inner.right() - bevel, inner.y, bevel, inner.height),
                clip,
                lo,
            );
        }
    }

    fn push_avatar(&mut self, rect: Rect, clip: Rect) {
        self.push_solid(rect, clip, self.theme.outline);
        let inner = rect.inset(2.0);
        self.push_solid(inner, clip, self.theme.avatar_skin);
        let eye_size = (inner.width * 0.18).max(3.0).round();
        let eye_y = inner.y + (inner.height * 0.38).round();
        let left_x = inner.x + (inner.width * 0.22).round();
        let right_x = inner.right() - (inner.width * 0.22).round() - eye_size;
        self.push_solid(
            Rect::new(left_x, eye_y, eye_size, eye_size),
            clip,
            self.theme.avatar_eyes,
        );
        self.push_solid(
            Rect::new(right_x, eye_y, eye_size, eye_size),
            clip,
            self.theme.avatar_eyes,
        );
    }

    fn push_focus_ring(&mut self, rect: Rect, clip: Rect, overlay: bool) {
        let ring = Rect::new(
            rect.x - 4.0,
            rect.y - 4.0,
            rect.width + 8.0,
            rect.height + 8.0,
        );
        let t = 2.0;
        let parts = [
            Rect::new(ring.x, ring.y, ring.width, t),
            Rect::new(ring.x, ring.bottom() - t, ring.width, t),
            Rect::new(ring.x, ring.y, t, ring.height),
            Rect::new(ring.right() - t, ring.y, t, ring.height),
        ];
        for part in parts {
            if overlay {
                self.push_overlay_solid(part, clip, self.theme.diamond);
            } else {
                self.push_solid(part, clip, self.theme.diamond);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_button_impl(
        &mut self,
        id: WidgetId,
        rect: Rect,
        clip: Rect,
        label: &str,
        font: FontFamily,
        weight: FontWeight,
        font_size: f32,
        style: ButtonStyle,
        action: Option<AppAction>,
        overlay: bool,
    ) {
        let disabled = matches!(style, ButtonStyle::Disabled);
        let inter = if disabled {
            Default::default()
        } else {
            self.input.interaction_for(id)
        };

        let (fill, hi, lo, text_color) = match style {
            ButtonStyle::Primary => (
                if inter.hovered && !inter.pressed {
                    self.theme.grass_hover
                } else {
                    self.theme.grass
                },
                self.theme.grass_hi,
                self.theme.grass_lo,
                self.theme.text_on_grass,
            ),
            ButtonStyle::Secondary => (
                if inter.hovered && !inter.pressed {
                    self.theme.stone_hover
                } else {
                    self.theme.stone
                },
                self.theme.stone_hi,
                self.theme.stone_lo,
                self.theme.text_primary,
            ),
            ButtonStyle::Danger => (
                if inter.hovered && !inter.pressed {
                    self.theme.redstone_hover
                } else {
                    self.theme.redstone
                },
                self.theme.redstone_hi,
                self.theme.redstone_lo,
                self.theme.text_on_danger,
            ),
            ButtonStyle::Disabled => (
                self.theme.disabled_fill,
                self.theme.disabled_fill,
                self.theme.disabled_fill,
                self.theme.disabled_text,
            ),
        };

        let (top_left, bottom_right, text_y_offset) = if inter.pressed && !disabled {
            (lo, hi, 1.0)
        } else {
            (hi, lo, 0.0)
        };

        let push_r = |b: &mut Self, r: Rect, c: Color| {
            if overlay {
                b.push_overlay_solid(r, clip, c);
            } else {
                b.push_solid(r, clip, c);
            }
        };

        push_r(self, rect, self.theme.outline);
        let inner = rect.inset(2.0);
        push_r(self, inner, fill);

        if !disabled {
            let bevel = 3.0;
            if inner.width > bevel * 2.0 && inner.height > bevel * 2.0 {
                push_r(
                    self,
                    Rect::new(inner.x, inner.y, inner.width, bevel),
                    top_left,
                );
                push_r(
                    self,
                    Rect::new(inner.x, inner.y, bevel, inner.height),
                    top_left,
                );
                push_r(
                    self,
                    Rect::new(inner.x, inner.bottom() - bevel, inner.width, bevel),
                    bottom_right,
                );
                push_r(
                    self,
                    Rect::new(inner.right() - bevel, inner.y, bevel, inner.height),
                    bottom_right,
                );
            }
        }

        if inter.focused {
            self.push_focus_ring(rect, clip, overlay);
        }

        let text_rect = Rect::new(
            rect.x + 6.0,
            rect.y + text_y_offset,
            (rect.width - 12.0).max(1.0),
            rect.height,
        );
        let text_clip = rect.intersect(clip);
        let line_h = (font_size * 1.25).ceil();
        if overlay {
            self.push_overlay_text(
                text_rect,
                text_clip,
                label,
                font_size,
                line_h,
                text_color,
                font,
                weight,
                TextAlign::Center,
                false,
                true,
            );
        } else {
            self.push_text(
                text_rect,
                text_clip,
                label,
                font_size,
                line_h,
                text_color,
                font,
                weight,
                TextAlign::Center,
                false,
                true,
            );
        }

        if !disabled && (!self.modal_open || overlay) {
            self.focus_order.push(id);
            let hit_rect = rect.intersect(clip);
            if hit_rect.width > 0.0 && hit_rect.height > 0.0 {
                self.hit_targets.push(HitTarget {
                    id,
                    rect: hit_rect,
                    action,
                    focusable: true,
                    is_text_input: false,
                });
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_button(
        &mut self,
        id: WidgetId,
        rect: Rect,
        clip: Rect,
        label: &str,
        font_size: f32,
        style: ButtonStyle,
        action: Option<AppAction>,
    ) {
        self.push_button_impl(
            id,
            rect,
            clip,
            label,
            FontFamily::Sans,
            FontWeight::SemiBold,
            font_size,
            style,
            action,
            false,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn push_overlay_button(
        &mut self,
        id: WidgetId,
        rect: Rect,
        clip: Rect,
        label: &str,
        font_size: f32,
        style: ButtonStyle,
        action: Option<AppAction>,
    ) {
        self.push_button_impl(
            id,
            rect,
            clip,
            label,
            FontFamily::Sans,
            FontWeight::SemiBold,
            font_size,
            style,
            action,
            true,
        );
    }

    fn push_chip(&mut self, x: f32, y: f32, clip: Rect, label: &str, text_color: Color) -> f32 {
        let w = (label.chars().count() as f32 * 6.8 + 18.0).max(46.0);
        let h = 22.0;
        let rect = Rect::new(x, y, w, h);
        self.push_solid(rect, clip, self.theme.outline);
        self.push_solid(rect.inset(2.0), clip, self.theme.chip_bg);
        self.push_text(
            rect.inset(2.0),
            rect.intersect(clip),
            label,
            11.0,
            14.0,
            text_color,
            FontFamily::Sans,
            FontWeight::SemiBold,
            TextAlign::Center,
            false,
            true,
        );
        w
    }

    fn push_text_input(&mut self, rect: Rect, clip: Rect, value: &str, placeholder: &str) {
        self.push_text_input_for(
            WidgetId::FilterInput,
            TextFieldId::ScreenPrimary,
            rect,
            clip,
            value,
            placeholder,
            false,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn push_text_input_for(
        &mut self,
        id: WidgetId,
        field: TextFieldId,
        rect: Rect,
        clip: Rect,
        value: &str,
        placeholder: &str,
        overlay: bool,
    ) {
        let active = self.input.focused == Some(id);
        let inter = self.input.interaction_for(id);

        let push_r = |s: &mut Self, r: Rect, fill: Color| {
            if overlay {
                s.push_overlay_solid(r, clip, fill);
            } else {
                s.push_solid(r, clip, fill);
            }
        };

        push_r(self, rect, self.theme.outline);
        let inner = rect.inset(2.0);
        push_r(self, inner, self.theme.bg_input);
        push_r(
            self,
            Rect::new(inner.x, inner.y, inner.width, 3.0),
            self.theme.input_inset,
        );
        push_r(
            self,
            Rect::new(inner.x, inner.y, 3.0, inner.height),
            self.theme.input_inset,
        );

        if active && inter.focused {
            self.push_focus_ring(rect, clip, overlay);
        } else if active {
            let parts = [
                Rect::new(rect.x, rect.y, rect.width, 2.0),
                Rect::new(rect.x, rect.bottom() - 2.0, rect.width, 2.0),
                Rect::new(rect.x, rect.y, 2.0, rect.height),
                Rect::new(rect.right() - 2.0, rect.y, 2.0, rect.height),
            ];
            for p in parts {
                push_r(self, p, self.theme.diamond);
            }
        }

        let char_len = value.chars().count();
        let cursor_pos = if active && self.text_cursor_state.0 == field {
            self.text_cursor_state.1.min(char_len)
        } else {
            char_len
        };
        let select_all = active && self.text_cursor_state.0 == field && self.text_cursor_state.2;

        let text_rect = Rect::new(
            rect.x + 12.0,
            rect.y,
            (rect.width - 24.0).max(20.0),
            rect.height,
        );
        if select_all && !value.is_empty() {
            let sel_w = ((char_len as f32) * 7.4).clamp(16.0, text_rect.width);
            push_r(
                self,
                Rect::new(
                    text_rect.x,
                    text_rect.y + 8.0,
                    sel_w,
                    text_rect.height - 16.0,
                ),
                Color::rgba(0x3a, 0xa8, 0xc1, 0x45),
            );
        }

        let (disp, col) = if value.is_empty() {
            (
                if active {
                    format!("|{placeholder}")
                } else {
                    placeholder.to_string()
                },
                self.theme.text_placeholder,
            )
        } else if active {
            let mut with_caret = String::with_capacity(value.len() + 1);
            let byte_idx = value
                .char_indices()
                .nth(cursor_pos)
                .map(|(b, _)| b)
                .unwrap_or(value.len());
            with_caret.push_str(&value[..byte_idx]);
            with_caret.push('|');
            with_caret.push_str(&value[byte_idx..]);
            (with_caret, self.theme.text_primary)
        } else {
            (value.to_string(), self.theme.text_primary)
        };

        if overlay {
            self.push_overlay_text(
                text_rect,
                rect.intersect(clip),
                disp,
                13.0,
                17.0,
                col,
                FontFamily::Sans,
                FontWeight::Regular,
                TextAlign::Left,
                false,
                true,
            );
        } else {
            self.push_text(
                text_rect,
                rect.intersect(clip),
                disp,
                13.0,
                17.0,
                col,
                FontFamily::Sans,
                FontWeight::Regular,
                TextAlign::Left,
                false,
                true,
            );
        }

        if !self.modal_open || overlay {
            self.focus_order.push(id);
            let hit = rect.intersect(clip);
            if hit.width > 0.0 && hit.height > 0.0 {
                self.hit_targets.push(HitTarget {
                    id,
                    rect: hit,
                    action: Some(AppAction::FocusTextField(field)),
                    focusable: true,
                    is_text_input: true,
                });
            }
        }
    }

    fn push_scrollbar(&mut self, body: Rect, max_scroll: f32, scroll_offset: f32) -> Option<Rect> {
        if max_scroll <= 0.5 || body.height <= 24.0 {
            return None;
        }
        let track = Rect::new(body.right() - 8.0, body.y, 8.0, body.height);
        self.push_solid(track, body, self.theme.bg_input);

        let total_h = body.height + max_scroll;
        let thumb_h = ((body.height / total_h) * body.height).clamp(24.0, body.height);
        let progress = (scroll_offset / max_scroll).clamp(0.0, 1.0);
        let thumb_y = body.y + (body.height - thumb_h) * progress;
        let thumb = Rect::new(track.x, thumb_y, track.width, thumb_h);

        self.push_solid(thumb, body, self.theme.stone);
        self.push_solid(
            Rect::new(thumb.x, thumb.y, thumb.width, 2.0),
            body,
            self.theme.stone_hi,
        );
        self.push_solid(
            Rect::new(thumb.x, thumb.y, 2.0, thumb.height),
            body,
            self.theme.stone_hi,
        );
        self.push_solid(
            Rect::new(thumb.x, thumb.bottom() - 2.0, thumb.width, 2.0),
            body,
            self.theme.stone_lo,
        );
        self.push_solid(
            Rect::new(thumb.right() - 2.0, thumb.y, 2.0, thumb.height),
            body,
            self.theme.stone_lo,
        );
        Some(track)
    }

    fn push_tooltip(&mut self, anchor: Rect, win_clip: Rect, label: &str) {
        let w = (label.chars().count() as f32 * 7.4 + 22.0).max(74.0);
        let h = 30.0;
        let rect = Rect::new(
            anchor.right() + 8.0,
            anchor.y + (anchor.height - h) * 0.5,
            w,
            h,
        );
        self.push_overlay_card(rect, win_clip, self.theme.chip_bg, self.theme.card_inner);
        self.push_overlay_text(
            rect.inset(4.0),
            win_clip,
            label,
            12.0,
            16.0,
            self.theme.text_primary,
            FontFamily::Sans,
            FontWeight::SemiBold,
            TextAlign::Center,
            false,
            true,
        );
    }
}

fn screen_block_colors(screen: PrimaryScreen, theme: &Theme) -> (Color, Color, Color) {
    match screen {
        PrimaryScreen::Home => (theme.grass, theme.grass_hi, theme.grass_lo),
        PrimaryScreen::Instances => (theme.oak, theme.oak_hi, theme.oak_lo),
        PrimaryScreen::Versions => (theme.stone, theme.stone_hi, theme.stone_lo),
        PrimaryScreen::Mods => (theme.redstone, theme.redstone_hi, theme.redstone_lo),
        PrimaryScreen::Accounts => (theme.gold, theme.gold_hi, theme.gold_lo),
        PrimaryScreen::Settings => (theme.iron, theme.iron_hi, theme.iron_lo),
        PrimaryScreen::Activity => (theme.lapis, theme.lapis_hi, theme.lapis_lo),
    }
}

/// Flow-wraps fixed-size buttons within `max_width`, returning the total height consumed.
fn layout_button_row(
    start_x: f32,
    start_y: f32,
    max_width: f32,
    gap: f32,
    btn_h: f32,
    widths: &[f32],
) -> (Vec<Rect>, f32) {
    let mut rects = Vec::with_capacity(widths.len());
    let mut x = start_x;
    let mut y = start_y;
    let limit = start_x + max_width;

    for &w in widths {
        if x > start_x && x + w > limit {
            x = start_x;
            y += btn_h + 8.0;
        }
        rects.push(Rect::new(x, y, w.min(max_width), btn_h));
        x += w + gap;
    }

    let bottom = if widths.is_empty() {
        start_y
    } else {
        y + btn_h
    };
    (rects, bottom - start_y)
}

/// Builds the custom Minecraft-themed dashboard scene from `AppState`, `InputState`, and `DashboardLayout`.
#[allow(clippy::too_many_arguments)]
pub fn build_dashboard_scene(
    state: &AppState,
    input: &InputState,
    layout: &DashboardLayout,
    theme: &Theme,
    is_maximized: bool,
    _cta_hover_t: f32,
    perf: PerfMetrics,
) -> SceneFrame {
    let modal_open = state.import_preview.is_some()
        || state.instance_editor.is_some()
        || state.setup_wizard.is_some();
    let mut b = SceneBuilder::new(
        input,
        theme,
        modal_open,
        (
            state.active_text_field,
            state.text_cursor,
            state.text_select_all,
        ),
    );
    let win_clip = layout.window;

    // 1. Shell backgrounds
    b.push_solid(layout.window, win_clip, theme.bg_canvas);
    b.push_solid(layout.titlebar, win_clip, theme.bg_titlebar);
    b.push_solid(
        Rect::new(
            0.0,
            layout.titlebar.bottom() - 1.0,
            layout.window.width,
            1.0,
        ),
        win_clip,
        theme.outline,
    );
    b.push_solid(layout.nav_container, win_clip, theme.bg_sidebar);
    b.push_solid(
        Rect::new(
            layout.nav_container.right() - 1.0,
            layout.nav_container.y,
            1.0,
            layout.nav_container.height,
        ),
        win_clip,
        theme.outline,
    );

    // 2. Title bar brand + mode chip + 36x30 bevel window controls
    b.push_text(
        Rect::new(14.0, 0.0, 170.0, layout.titlebar.height),
        layout.title_drag_area,
        "HEARTH LAUNCHER",
        11.0,
        14.0,
        theme.grass,
        FontFamily::Pixel,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );
    b.push_text(
        Rect::new(184.0, 0.0, 20.0, layout.titlebar.height),
        layout.title_drag_area,
        "•",
        11.0,
        14.0,
        theme.text_muted,
        FontFamily::Sans,
        FontWeight::Bold,
        TextAlign::Center,
        false,
        true,
    );
    b.push_text(
        Rect::new(
            206.0,
            0.0,
            (layout.title_drag_area.width - 210.0).max(20.0),
            layout.titlebar.height,
        ),
        layout.title_drag_area,
        "JAVA",
        11.0,
        14.0,
        theme.text_primary,
        FontFamily::Pixel,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );

    let mode_label = format!("Mode: {}", state.mode_preference.label());
    let mode_inter = input.interaction_for(WidgetId::TitleToggleMode);
    b.push_solid(layout.btn_layout_toggle, win_clip, theme.outline);
    b.push_solid(
        layout.btn_layout_toggle.inset(2.0),
        win_clip,
        if mode_inter.hovered {
            theme.card_inner
        } else {
            theme.chip_bg
        },
    );
    if mode_inter.focused {
        b.push_focus_ring(layout.btn_layout_toggle, win_clip, false);
    }
    b.push_text(
        layout.btn_layout_toggle.inset(2.0),
        layout.btn_layout_toggle,
        mode_label,
        11.5,
        15.0,
        theme.text_primary,
        FontFamily::Sans,
        FontWeight::SemiBold,
        TextAlign::Center,
        false,
        true,
    );
    if !modal_open {
        b.focus_order.push(WidgetId::TitleToggleMode);
        b.hit_targets.push(HitTarget {
            id: WidgetId::TitleToggleMode,
            rect: layout.btn_layout_toggle,
            action: Some(AppAction::CycleLayoutMode),
            focusable: true,
            is_text_input: false,
        });
    }

    b.push_button(
        WidgetId::TitleMinimize,
        layout.btn_minimize,
        win_clip,
        "_",
        12.0,
        ButtonStyle::Secondary,
        Some(AppAction::WindowMinimize),
    );
    b.push_button(
        WidgetId::TitleMaximize,
        layout.btn_maximize,
        win_clip,
        if is_maximized { "][" } else { "[ ]" },
        11.0,
        ButtonStyle::Secondary,
        Some(AppAction::WindowMaximizeToggle),
    );
    b.push_button(
        WidgetId::TitleClose,
        layout.btn_close,
        win_clip,
        "X",
        12.0,
        ButtonStyle::Danger,
        Some(AppAction::WindowClose),
    );

    // 3. Sidebar items (44px high, 14x14 bevel block icon, active = #3c3c3c + 4px grass bar left)
    let compact_nav = layout.mode == DashboardMode::Compact;
    for &(screen, rect) in &layout.nav_items {
        let id = WidgetId::NavItem(screen);
        let active = state.active_screen == screen;
        let inter = input.interaction_for(id);

        if active {
            b.push_solid(rect, layout.nav_container, theme.bg_sidebar_active);
            b.push_solid(
                Rect::new(rect.x, rect.y, 4.0, rect.height),
                layout.nav_container,
                theme.grass,
            );
        } else if inter.hovered {
            b.push_solid(rect, layout.nav_container, Color::rgb(0x33, 0x33, 0x33));
        }

        if inter.focused {
            b.push_focus_ring(rect.inset(2.0), layout.nav_container, false);
        }

        let icon_x = if compact_nav {
            rect.x + (rect.width - 14.0) * 0.5
        } else {
            rect.x + 14.0
        };
        let icon_rect = Rect::new(icon_x, rect.y + (rect.height - 14.0) * 0.5, 14.0, 14.0);
        let (base, hi, lo) = screen_block_colors(screen, theme);
        b.push_bevel_block(icon_rect, layout.nav_container, base, hi, lo, 2.0);

        if !compact_nav {
            b.push_text(
                Rect::new(
                    icon_rect.right() + 12.0,
                    rect.y,
                    rect.width - 48.0,
                    rect.height,
                ),
                rect,
                screen.label(),
                13.5,
                18.0,
                if active {
                    theme.text_primary
                } else {
                    theme.text_muted
                },
                FontFamily::Sans,
                if active {
                    FontWeight::SemiBold
                } else {
                    FontWeight::Regular
                },
                TextAlign::Left,
                false,
                true,
            );
        } else if inter.hovered && !modal_open {
            b.push_tooltip(rect, win_clip, screen.label());
        }

        if !modal_open {
            b.focus_order.push(id);
            b.hit_targets.push(HitTarget {
                id,
                rect,
                action: Some(AppAction::SelectScreen(screen)),
                focusable: true,
                is_text_input: false,
            });
        }
    }

    // 4. Hero card (12px grass + 4px grass_lo cap + dirt body)
    build_hero_card(&mut b, state, layout);

    // 5. Screen body
    let body = layout.body_region;
    let body_clip = if body.width > 12.0 {
        Rect::new(body.x, body.y, body.width, body.height)
    } else {
        body
    };
    let max_scroll = match state.active_screen {
        PrimaryScreen::Home => build_home_body(&mut b, state, layout, perf),
        PrimaryScreen::Instances => build_instances_body(&mut b, state, layout, input),
        PrimaryScreen::Versions => build_versions_body(&mut b, state, layout, input),
        PrimaryScreen::Mods => build_mods_body(&mut b, state, layout, input),
        PrimaryScreen::Accounts => build_accounts_body(&mut b, state, layout, input),
        PrimaryScreen::Settings => build_settings_body(&mut b, state, layout, input),
        PrimaryScreen::Activity => build_activity_body(&mut b, state, layout, input),
    };
    let scrollbar_track = b.push_scrollbar(body_clip, max_scroll, input.scroll_offset);

    // 6. Footer (Home shows dev stats + status; other screens show status once)
    build_footer(&mut b, state, layout, perf);

    // 7. Import Preview, Instance Settings, or First-Run Setup Modal
    if let Some(preview) = &state.import_preview {
        build_import_modal(&mut b, state, layout, preview);
    } else if let Some(editor) = &state.instance_editor {
        build_instance_editor_modal(&mut b, state, layout, editor);
    } else if let Some(wizard) = &state.setup_wizard {
        build_setup_wizard_modal(&mut b, state, layout, wizard);
    }

    SceneFrame {
        rects: b.rects,
        texts: b.texts,
        overlay_rects: b.overlay_rects,
        overlay_texts: b.overlay_texts,
        hit_targets: b.hit_targets,
        focus_order: b.focus_order,
        drag_area: layout.title_drag_area,
        scrollbar_track,
        max_scroll,
    }
}

fn build_hero_card(b: &mut SceneBuilder<'_>, state: &AppState, layout: &DashboardLayout) {
    let theme = b.theme;
    let hero = layout.hero_card;
    b.push_solid(hero, layout.content_area, theme.outline);
    b.push_solid(layout.hero_cap, layout.content_area, theme.grass);
    b.push_solid(layout.hero_cap_shadow, layout.content_area, theme.grass_lo);
    b.push_solid(layout.hero_body, layout.content_area, theme.dirt);

    let pad = theme.padding_card;
    let text_w = match layout.mode {
        DashboardMode::Standard => {
            (hero.width - layout.primary_action_btn.width - pad * 3.0).max(140.0)
        }
        DashboardMode::Compact => (hero.width - pad * 2.0).max(140.0),
    };

    if layout.screen == PrimaryScreen::Home {
        let top_y = layout.hero_body.y + 14.0;
        b.push_text(
            Rect::new(hero.x + pad, top_y, text_w, 14.0),
            layout.hero_body,
            "READY TO PLAY",
            9.5,
            12.0,
            theme.gold,
            FontFamily::Pixel,
            FontWeight::Regular,
            TextAlign::Left,
            false,
            true,
        );

        let inst_name = state
            .active_instance()
            .map(|i| i.name.as_str())
            .unwrap_or("No instance");
        b.push_text(
            Rect::new(hero.x + pad, top_y + 20.0, text_w, 28.0),
            layout.hero_body,
            inst_name,
            20.0,
            24.0,
            theme.text_primary,
            FontFamily::Pixel,
            FontWeight::Regular,
            TextAlign::Left,
            false,
            true,
        );

        if let Some(inst) = state.active_instance() {
            let chip_y = top_y + 54.0;
            let mut cx = hero.x + pad;
            let w1 = b.push_chip(
                cx,
                chip_y,
                layout.hero_body,
                &inst.minecraft_version,
                theme.text_primary,
            );
            cx += w1 + 6.0;
            let w2 = b.push_chip(
                cx,
                chip_y,
                layout.hero_body,
                inst.loader.label(),
                theme.text_primary,
            );
            cx += w2 + 6.0;
            let w3 = b.push_chip(
                cx,
                chip_y,
                layout.hero_body,
                inst.storage_mode.badge(),
                if inst.storage_mode.is_external() {
                    theme.diamond
                } else {
                    theme.text_primary
                },
            );
            cx += w3 + 6.0;
            let running_n = state.running_instance_count();
            if running_n > 0 {
                let run_lbl = if running_n == 1 {
                    String::from("1 Running")
                } else {
                    format!("{running_n} Running")
                };
                b.push_chip(cx, chip_y, layout.hero_body, &run_lbl, theme.emerald);
            }
        }

        let av_y = top_y + 88.0;
        let av_rect = Rect::new(hero.x + pad, av_y, 28.0, 28.0);
        b.push_avatar(av_rect, layout.hero_body);

        let (acc_name, acc_badge, badge_col) = match state.active_account() {
            None => ("No account", "Required", theme.diamond),
            Some(Account::Microsoft(ms)) => (ms.username.as_str(), "Microsoft", theme.emerald),
            Some(Account::Offline(off)) => (off.player_name.as_str(), "Offline", theme.gold),
        };
        let name_w = (acc_name.chars().count() as f32 * 8.0 + 8.0).min(180.0);
        b.push_text(
            Rect::new(av_rect.right() + 10.0, av_y, name_w, 28.0),
            layout.hero_body,
            acc_name,
            13.5,
            18.0,
            theme.text_primary,
            FontFamily::Sans,
            FontWeight::SemiBold,
            TextAlign::Left,
            false,
            true,
        );
        b.push_chip(
            av_rect.right() + 10.0 + name_w + 8.0,
            av_y + 3.0,
            layout.hero_body,
            acc_badge,
            badge_col,
        );
    } else {
        let title_y = layout.hero_body.y + 18.0;
        let subtitle = match layout.screen {
            PrimaryScreen::Mods => match state.active_instance() {
                Some(inst) => format!(
                    "Loaders plus Modrinth and CurseForge mods for {} ({}).",
                    inst.name, inst.minecraft_version
                ),
                None => String::from("Select an instance to manage mod loaders and mods."),
            },
            _ => layout.screen.summary().to_string(),
        };
        b.push_text(
            Rect::new(hero.x + pad, title_y, text_w, 24.0),
            layout.hero_body,
            layout.screen.label().to_uppercase(),
            17.0,
            20.0,
            theme.text_primary,
            FontFamily::Pixel,
            FontWeight::Regular,
            TextAlign::Left,
            false,
            true,
        );
        b.push_text(
            Rect::new(hero.x + pad, title_y + 30.0, text_w, 22.0),
            layout.hero_body,
            subtitle,
            13.0,
            17.0,
            theme.text_muted,
            FontFamily::Sans,
            FontWeight::Regular,
            TextAlign::Left,
            false,
            true,
        );
    }

    // Play CTA (Inter 700 18px)
    let play_label = if state.is_active_instance_running() {
        "RUNNING..."
    } else {
        "PLAY"
    };
    b.push_button_impl(
        WidgetId::PrimaryActionButton,
        layout.primary_action_btn,
        layout.hero_card,
        play_label,
        FontFamily::Sans,
        FontWeight::Bold,
        18.0,
        ButtonStyle::Primary,
        Some(AppAction::PrimaryAction),
        false,
    );
}

fn build_footer(
    b: &mut SceneBuilder<'_>,
    state: &AppState,
    layout: &DashboardLayout,
    perf: PerfMetrics,
) {
    let theme = b.theme;
    let status = state
        .last_error
        .as_deref()
        .unwrap_or(state.status_message.as_str());
    let text = if layout.screen == PrimaryScreen::Home {
        format!(
            "Init {:.0} ms · Frame {:.2} ms · {} redraws · Scale {:.2}x · {}",
            perf.init_ms, perf.last_frame_ms, perf.render_count, perf.scale_factor, status
        )
    } else {
        status.to_string()
    };
    let color = if state.last_error.is_some() {
        theme.redstone_hi
    } else {
        theme.text_muted
    };

    b.push_text(
        layout.status_bar,
        layout.status_bar,
        text,
        11.0,
        15.0,
        color,
        FontFamily::Sans,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );
}

fn build_home_body(
    b: &mut SceneBuilder<'_>,
    state: &AppState,
    layout: &DashboardLayout,
    _perf: PerfMetrics,
) -> f32 {
    let theme = b.theme;
    let body = layout.body_region;
    let pad = theme.padding_card;
    let scroll = b.input.scroll_offset;
    let mut y = body.y - scroll;

    // Staged update banner (FR-11, DESIGN.md Flows)
    if let Some(staged) = &state.staged_update {
        let h = if layout.mode == DashboardMode::Compact {
            102.0
        } else {
            58.0
        };
        let upd_rect = Rect::new(body.x, y, body.width, h);
        b.push_card(upd_rect, body, theme.update_bg, theme.grass);
        let msg = format!(
            "Verified update v{} is staged and ready. Confirm restart to apply.",
            staged.version
        );
        if layout.mode == DashboardMode::Compact {
            b.push_text(
                Rect::new(
                    upd_rect.x + 14.0,
                    upd_rect.y + 10.0,
                    upd_rect.width - 28.0,
                    32.0,
                ),
                upd_rect.intersect(body),
                msg,
                12.5,
                16.0,
                theme.grass_hi,
                FontFamily::Sans,
                FontWeight::SemiBold,
                TextAlign::Left,
                true,
                false,
            );
            b.push_button(
                WidgetId::ApplyUpdateConfirmButton,
                Rect::new(upd_rect.x + 14.0, upd_rect.bottom() - 46.0, 156.0, 36.0),
                body,
                "Restart to update",
                12.0,
                ButtonStyle::Primary,
                Some(AppAction::ConfirmAndRestartUpdate),
            );
            b.push_button(
                WidgetId::DismissUpdateButton,
                Rect::new(upd_rect.x + 178.0, upd_rect.bottom() - 46.0, 82.0, 36.0),
                body,
                "Later",
                12.0,
                ButtonStyle::Secondary,
                Some(AppAction::DismissStagedUpdate),
            );
        } else {
            b.push_text(
                Rect::new(
                    upd_rect.x + 14.0,
                    upd_rect.y,
                    (upd_rect.width - 280.0).max(120.0),
                    upd_rect.height,
                ),
                upd_rect.intersect(body),
                msg,
                12.5,
                16.0,
                theme.grass_hi,
                FontFamily::Sans,
                FontWeight::SemiBold,
                TextAlign::Left,
                false,
                true,
            );
            b.push_button(
                WidgetId::DismissUpdateButton,
                Rect::new(upd_rect.right() - 94.0, upd_rect.y + 11.0, 80.0, 36.0),
                body,
                "Later",
                12.0,
                ButtonStyle::Secondary,
                Some(AppAction::DismissStagedUpdate),
            );
            b.push_button(
                WidgetId::ApplyUpdateConfirmButton,
                Rect::new(upd_rect.right() - 258.0, upd_rect.y + 11.0, 156.0, 36.0),
                body,
                "Restart to update",
                12.0,
                ButtonStyle::Primary,
                Some(AppAction::ConfirmAndRestartUpdate),
            );
        }
        y += h + theme.gap_md;
    }

    // Offline warning banner (Home.png)
    if let Some(warning) = state.active_account_warning() {
        let h = if layout.mode == DashboardMode::Compact {
            92.0
        } else {
            52.0
        };
        let warn_rect = Rect::new(body.x, y, body.width, h);
        b.push_card(warn_rect, body, theme.warn_bg, theme.gold);

        b.push_text(
            Rect::new(warn_rect.x + 14.0, warn_rect.y + 8.0, 16.0, 36.0),
            warn_rect.intersect(body),
            "!",
            13.0,
            16.0,
            theme.gold,
            FontFamily::Pixel,
            FontWeight::Regular,
            TextAlign::Center,
            false,
            true,
        );

        let text_w = if layout.mode == DashboardMode::Compact {
            (warn_rect.width - 48.0).max(120.0)
        } else {
            (warn_rect.width - 230.0).max(120.0)
        };
        b.push_text(
            Rect::new(warn_rect.x + 36.0, warn_rect.y + 6.0, text_w, 40.0),
            warn_rect.intersect(body),
            warning,
            13.0,
            17.0,
            theme.gold,
            FontFamily::Sans,
            FontWeight::SemiBold,
            TextAlign::Left,
            layout.mode == DashboardMode::Compact,
            layout.mode != DashboardMode::Compact,
        );

        let btn_rect = if layout.mode == DashboardMode::Compact {
            Rect::new(warn_rect.x + 14.0, warn_rect.bottom() - 46.0, 178.0, 36.0)
        } else {
            Rect::new(warn_rect.right() - 190.0, warn_rect.y + 8.0, 176.0, 36.0)
        };
        b.push_button(
            WidgetId::GoToAccountsButton,
            btn_rect,
            body,
            "Sign in with Microsoft",
            12.0,
            ButtonStyle::Secondary,
            Some(AppAction::SelectScreen(PrimaryScreen::Accounts)),
        );
        y += h + theme.gap_md;
    }

    // Lower grid: LAUNCH CHECK (flex 3) + MEMORY (flex 2), or 1-col in Compact
    let (check_rect, mem_rect) = if layout.mode == DashboardMode::Compact {
        let ch = Rect::new(body.x, y, body.width, 250.0);
        let mem = Rect::new(body.x, ch.bottom() + theme.gap_md, body.width, 224.0);
        (ch, mem)
    } else {
        let avail_h = (body.bottom() - y).max(230.0);
        let usable_w = (body.width - theme.gap_md).max(240.0);
        let left_w = (usable_w * 0.60).floor();
        let right_w = usable_w - left_w;
        (
            Rect::new(body.x, y, left_w, avail_h),
            Rect::new(body.x + left_w + theme.gap_md, y, right_w, avail_h),
        )
    };

    // Left card: LAUNCH CHECK
    b.push_card(check_rect, body, theme.bg_card, theme.card_inner);
    b.push_text(
        Rect::new(
            check_rect.x + pad,
            check_rect.y + 18.0,
            check_rect.width - pad * 2.0,
            18.0,
        ),
        check_rect.intersect(body),
        "LAUNCH CHECK",
        11.0,
        14.0,
        theme.text_primary,
        FontFamily::Pixel,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );

    let (ready_col, ready_line) = match &state.offline_report {
        Some(r) if r.ready => (
            theme.emerald,
            String::from("Offline ready: all cached dependencies verified"),
        ),
        Some(r) => (
            theme.gold,
            format!(
                "Missing {} item(s): {}",
                r.missing_items.len(),
                r.missing_items.first().map(String::as_str).unwrap_or("")
            ),
        ),
        None => (
            theme.emerald,
            String::from("Offline check not run yet. Click Check offline."),
        ),
    };
    b.push_solid(
        Rect::new(check_rect.x + pad, check_rect.y + 50.0, 12.0, 12.0),
        check_rect.intersect(body),
        ready_col,
    );
    b.push_text(
        Rect::new(
            check_rect.x + pad + 22.0,
            check_rect.y + 46.0,
            check_rect.width - pad * 2.0 - 24.0,
            20.0,
        ),
        check_rect.intersect(body),
        ready_line,
        13.0,
        17.0,
        theme.text_primary,
        FontFamily::Sans,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );

    let mc_ver = state
        .active_instance()
        .map(|i| i.minecraft_version.as_str())
        .or(state.selected_version_id.as_deref())
        .unwrap_or("1.21.4");
    let req_java = state
        .active_instance()
        .and_then(|inst| {
            let pid = inst.loader.profile_version_id(&inst.minecraft_version);
            load_cached_version_metadata(&state.paths.versions_dir(), &pid).ok()
        })
        .map(|meta| meta.required_java_major())
        .unwrap_or(21);
    let best_java = select_best_runtime(&state.java_runtimes, req_java).ok();
    let (java_col, java_line) = if let Some(rt) = &best_java {
        (
            theme.grass,
            format!("Java {} selected for {}", rt.major_version, mc_ver),
        )
    } else if state.java_runtimes.is_empty() {
        (theme.gold, String::from("Scanning for Java runtimes..."))
    } else {
        (
            theme.gold,
            format!("No compatible Java runtime found for {mc_ver}"),
        )
    };
    b.push_solid(
        Rect::new(check_rect.x + pad, check_rect.y + 78.0, 12.0, 12.0),
        check_rect.intersect(body),
        java_col,
    );
    b.push_text(
        Rect::new(
            check_rect.x + pad + 22.0,
            check_rect.y + 74.0,
            check_rect.width - pad * 2.0 - 24.0,
            20.0,
        ),
        check_rect.intersect(body),
        java_line,
        13.0,
        17.0,
        theme.text_primary,
        FontFamily::Sans,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );

    b.push_text(
        Rect::new(
            check_rect.x + pad,
            check_rect.y + 106.0,
            check_rect.width - pad * 2.0,
            16.0,
        ),
        check_rect.intersect(body),
        "Detected runtimes",
        11.5,
        15.0,
        theme.text_muted,
        FontFamily::Sans,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );

    let mut rx = check_rect.x + pad;
    let ry = check_rect.y + 130.0;
    for rt in state.java_runtimes.iter().take(5) {
        let lbl = format!("Java {}", rt.major_version);
        let is_best = best_java
            .as_ref()
            .is_some_and(|b_rt| b_rt.executable == rt.executable);
        let w = lbl.chars().count() as f32 * 6.8 + 18.0;
        if rx + w <= check_rect.right() - pad {
            let cw = b.push_chip(
                rx,
                ry,
                check_rect.intersect(body),
                &lbl,
                if is_best {
                    theme.diamond
                } else {
                    theme.text_primary
                },
            );
            rx += cw + 8.0;
        }
    }

    let check_btn_y = check_rect.bottom() - pad - 44.0;
    b.push_button(
        WidgetId::CheckOfflineButton,
        Rect::new(check_rect.x + pad, check_btn_y, 132.0, 44.0),
        body,
        "Check offline",
        13.0,
        ButtonStyle::Secondary,
        Some(AppAction::CheckOfflineReadiness),
    );
    if crate::process::locate_mc_pregen_exe(
        state.settings.rust_accel_dir.as_deref(),
        &state.paths.data_dir,
    )
    .is_some()
    {
        b.push_button(
            WidgetId::OptimizeWorldsButton,
            Rect::new(check_rect.x + pad + 142.0, check_btn_y, 154.0, 44.0),
            body,
            "Optimize worlds",
            13.0,
            ButtonStyle::Secondary,
            Some(AppAction::OptimizeInstanceWorlds),
        );
    }

    // Right card: MEMORY
    b.push_card(mem_rect, body, theme.bg_card, theme.card_inner);
    b.push_text(
        Rect::new(
            mem_rect.x + pad,
            mem_rect.y + 18.0,
            mem_rect.width - pad * 2.0,
            18.0,
        ),
        mem_rect.intersect(body),
        "MEMORY",
        11.0,
        14.0,
        theme.text_primary,
        FontFamily::Pixel,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );
    b.push_text(
        Rect::new(
            mem_rect.x + pad,
            mem_rect.y + 46.0,
            mem_rect.width - pad * 2.0,
            26.0,
        ),
        mem_rect.intersect(body),
        format!("{} MB", state.settings.default_memory_mb),
        16.0,
        20.0,
        theme.diamond,
        FontFamily::Pixel,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );

    // 14px Memory bar (grass fill with 3px grass_hi top)
    let bar_track = Rect::new(
        mem_rect.x + pad,
        mem_rect.y + 82.0,
        (mem_rect.width - pad * 2.0).max(40.0),
        14.0,
    );
    b.push_solid(bar_track, mem_rect.intersect(body), theme.outline);
    let bar_inner = bar_track.inset(2.0);
    b.push_solid(bar_inner, mem_rect.intersect(body), theme.bg_input);
    let ratio = (state.settings.default_memory_mb as f32 / 16_384.0).clamp(0.05, 1.0);
    let fill_w = (bar_inner.width * ratio).round().max(4.0);
    let bar_fill = Rect::new(bar_inner.x, bar_inner.y, fill_w, bar_inner.height);
    b.push_solid(bar_fill, mem_rect.intersect(body), theme.grass);
    b.push_solid(
        Rect::new(bar_fill.x, bar_fill.y, bar_fill.width, 3.0),
        mem_rect.intersect(body),
        theme.grass_hi,
    );

    b.push_text(
        Rect::new(
            mem_rect.x + pad,
            mem_rect.y + 108.0,
            mem_rect.width - pad * 2.0,
            20.0,
        ),
        mem_rect.intersect(body),
        "Allocated to the JVM. Adjust in Settings.",
        12.0,
        16.0,
        theme.text_muted,
        FontFamily::Sans,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );

    b.push_button(
        WidgetId::GoToSettingsButton,
        Rect::new(
            mem_rect.x + pad,
            mem_rect.bottom() - pad - 44.0,
            (mem_rect.width - pad * 2.0).max(80.0),
            44.0,
        ),
        body,
        "Open Settings",
        13.0,
        ButtonStyle::Secondary,
        Some(AppAction::SelectScreen(PrimaryScreen::Settings)),
    );

    let bottom = mem_rect.bottom() + scroll;
    (bottom - body.bottom()).max(0.0)
}

fn build_instances_body(
    b: &mut SceneBuilder<'_>,
    state: &AppState,
    layout: &DashboardLayout,
    input: &InputState,
) -> f32 {
    let theme = b.theme;
    let body = layout.body_region;
    let pad = theme.padding_card;
    let scroll = input.scroll_offset;
    let mut y = body.y - scroll;
    let compact = layout.mode == DashboardMode::Compact;

    // NEW OR IMPORT card
    let inner_w = (body.width - pad * 2.0).max(120.0);
    let buttons_w = 132.0 + 96.0 + 136.0 + 16.0;
    let inline_form = !compact && inner_w >= 540.0;
    let top_h = if inline_form {
        112.0
    } else {
        let (_, btns_h) =
            layout_button_row(body.x + pad, 0.0, inner_w, 8.0, 44.0, &[132.0, 96.0, 136.0]);
        104.0 + btns_h
    };
    let top_card = Rect::new(body.x, y, body.width, top_h);
    b.push_card(top_card, body, theme.bg_card, theme.card_inner);
    b.push_text(
        Rect::new(top_card.x + pad, top_card.y + 16.0, inner_w, 18.0),
        top_card.intersect(body),
        "NEW OR IMPORT",
        11.0,
        14.0,
        theme.text_primary,
        FontFamily::Pixel,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );

    let row_y = top_card.y + 48.0;
    if inline_form {
        let input_w = (inner_w - buttons_w - 10.0).max(140.0);
        let input_rect = Rect::new(top_card.x + pad, row_y, input_w, 44.0);
        let create_r = Rect::new(input_rect.right() + 10.0, row_y, 132.0, 44.0);
        let browse_r = Rect::new(create_r.right() + 8.0, row_y, 96.0, 44.0);
        let preview_r = Rect::new(browse_r.right() + 8.0, row_y, 136.0, 44.0);

        b.push_text_input(
            input_rect,
            body,
            &state.instance_input,
            "Name (optional) or folder path...",
        );
        b.push_button(
            WidgetId::CreateInstanceButton,
            create_r,
            body,
            "New instance",
            13.0,
            ButtonStyle::Primary,
            Some(AppAction::CreateInstance),
        );
        b.push_button(
            WidgetId::BrowseImportButton,
            browse_r,
            body,
            "Browse",
            13.0,
            ButtonStyle::Secondary,
            Some(AppAction::BrowseImportFolder),
        );
        b.push_button(
            WidgetId::PreviewImportButton,
            preview_r,
            body,
            "Preview import",
            13.0,
            ButtonStyle::Secondary,
            Some(AppAction::PreviewImport),
        );
    } else {
        let input_rect = Rect::new(top_card.x + pad, row_y, inner_w, 44.0);
        b.push_text_input(
            input_rect,
            body,
            &state.instance_input,
            "Name (optional) or folder path...",
        );
        let (btn_rects, _) = layout_button_row(
            top_card.x + pad,
            input_rect.bottom() + 10.0,
            inner_w,
            8.0,
            44.0,
            &[132.0, 96.0, 136.0],
        );
        b.push_button(
            WidgetId::CreateInstanceButton,
            btn_rects[0],
            body,
            "New instance",
            13.0,
            ButtonStyle::Primary,
            Some(AppAction::CreateInstance),
        );
        b.push_button(
            WidgetId::BrowseImportButton,
            btn_rects[1],
            body,
            "Browse",
            13.0,
            ButtonStyle::Secondary,
            Some(AppAction::BrowseImportFolder),
        );
        b.push_button(
            WidgetId::PreviewImportButton,
            btn_rects[2],
            body,
            "Preview import",
            13.0,
            ButtonStyle::Secondary,
            Some(AppAction::PreviewImport),
        );
    }

    y += top_h + theme.gap_md;

    let row_h = if compact { 120.0 } else { 76.0 };
    let est_bottom = y + scroll + state.instances.instances.len() as f32 * (row_h + 12.0);
    let row_w = if est_bottom > body.bottom() + 0.5 {
        (body.width - 14.0).max(160.0)
    } else {
        body.width
    };

    for (idx, inst) in state.instances.instances.iter().enumerate() {
        let is_active = state.instances.active_instance_id.as_deref() == Some(inst.id.as_str());
        let row = Rect::new(body.x, y, row_w, row_h);
        if !row_visible(row, body) {
            y += row_h + 12.0;
            continue;
        }
        let card_inter = b.input.interaction_for(WidgetId::InstanceSelect(idx));
        let row_clip = row.intersect(body);
        b.push_card(
            row,
            body,
            theme.bg_card,
            if is_active {
                theme.grass
            } else if card_inter.hovered || card_inter.pressed {
                theme.diamond
            } else {
                theme.card_inner
            },
        );
        if card_inter.focused && !is_active {
            b.push_focus_ring(row, body, false);
        }
        if !b.modal_open && row_clip.width > 0.0 && row_clip.height > 0.0 {
            if !is_active {
                b.focus_order.push(WidgetId::InstanceSelect(idx));
            }
            b.hit_targets.push(HitTarget {
                id: WidgetId::InstanceSelect(idx),
                rect: row_clip,
                action: (!is_active).then(|| AppAction::SelectInstance(inst.id.clone())),
                focusable: !is_active,
                is_text_input: false,
            });
        }

        let icon = Rect::new(row.x + 16.0, row.y + 18.0, 36.0, 36.0);
        b.push_bevel_block(
            icon,
            row_clip,
            theme.grass,
            theme.grass_hi,
            theme.grass_lo,
            3.0,
        );

        let is_shared = inst.uses_shared_data();
        let btns_w = 424.0;
        let info_x = icon.right() + 14.0;
        let info_w = if compact {
            (row.right() - info_x - 16.0).max(100.0)
        } else {
            (row.right() - btns_w - info_x - 16.0).max(100.0)
        };

        let name_w = (inst.name.chars().count() as f32 * 8.2 + 8.0).min(info_w * 0.45);
        b.push_text(
            Rect::new(info_x, row.y + 14.0, name_w, 22.0),
            row.intersect(body),
            &inst.name,
            14.5,
            18.0,
            theme.text_primary,
            FontFamily::Sans,
            FontWeight::SemiBold,
            TextAlign::Left,
            false,
            true,
        );

        let mut cx = info_x + name_w + 8.0;
        let cy = row.y + 14.0;
        let row_clip = row.intersect(body);
        for (chip_lbl, chip_col) in [
            (inst.minecraft_version.as_str(), theme.text_primary),
            (inst.loader.label(), theme.text_primary),
            (
                inst.storage_mode.badge(),
                if inst.storage_mode.is_external() {
                    theme.diamond
                } else {
                    theme.text_primary
                },
            ),
            (
                if is_shared { "Shared" } else { "Isolated" },
                if is_shared {
                    theme.emerald
                } else {
                    theme.text_muted
                },
            ),
        ] {
            if cx + 60.0 <= info_x + info_w {
                let cw = b.push_chip(cx, cy, row_clip, chip_lbl, chip_col);
                cx += cw + 6.0;
            }
        }
        if is_active && cx + 56.0 <= info_x + info_w {
            let cw = b.push_chip(cx, cy, row_clip, "Active", theme.emerald);
            cx += cw + 6.0;
        }
        if state.is_instance_running(&inst.id) && cx + 64.0 <= info_x + info_w {
            b.push_chip(cx, cy, row_clip, "Running", theme.gold);
        }

        b.push_text(
            Rect::new(info_x, row.y + 42.0, info_w, 18.0),
            row_clip,
            inst.game_dir.display().to_string(),
            12.0,
            16.0,
            theme.text_muted,
            FontFamily::Sans,
            FontWeight::Regular,
            TextAlign::Left,
            false,
            true,
        );

        let btn_y = if compact {
            row.bottom() - 48.0
        } else {
            row.y + 20.0
        };
        let del_r = Rect::new(row.right() - 88.0, btn_y, 72.0, 36.0);
        let dir_r = Rect::new(del_r.x - 78.0, btn_y, 70.0, 36.0);
        let dup_r = Rect::new(dir_r.x - 94.0, btn_y, 86.0, 36.0);
        let share_r = Rect::new(dup_r.x - 102.0, btn_y, 94.0, 36.0);
        let edit_r = Rect::new(share_r.x - 62.0, btn_y, 54.0, 36.0);

        b.push_button(
            WidgetId::InstanceEditButton(idx),
            edit_r,
            body,
            "Edit",
            12.0,
            ButtonStyle::Secondary,
            Some(AppAction::OpenInstanceEditor(inst.id.clone())),
        );
        b.push_button(
            WidgetId::InstanceToggleShared(idx),
            share_r,
            body,
            if is_shared {
                "Shared: ON"
            } else {
                "Shared: OFF"
            },
            12.0,
            ButtonStyle::Secondary,
            Some(AppAction::ToggleInstanceShared(inst.id.clone())),
        );
        b.push_button(
            WidgetId::InstanceDuplicate(idx),
            dup_r,
            body,
            "Duplicate",
            12.5,
            ButtonStyle::Secondary,
            Some(AppAction::DuplicateInstance(inst.id.clone())),
        );
        b.push_button(
            WidgetId::InstanceOpenDir(idx),
            dir_r,
            body,
            "Folder",
            12.5,
            ButtonStyle::Secondary,
            Some(AppAction::OpenInstanceDirectory(inst.id.clone())),
        );
        if state.is_instance_running(&inst.id) {
            b.push_button(
                WidgetId::InstanceStopButton(idx),
                del_r,
                body,
                "Stop",
                12.5,
                ButtonStyle::Danger,
                Some(AppAction::StopInstance(inst.id.clone())),
            );
        } else {
            b.push_button(
                WidgetId::InstanceDelete(idx),
                del_r,
                body,
                "Delete",
                12.5,
                ButtonStyle::Danger,
                Some(AppAction::DeleteInstance(inst.id.clone())),
            );
        }

        y += row_h + 12.0;
    }

    let content_bottom = y + scroll;
    (content_bottom - body.bottom()).max(0.0)
}

fn build_versions_body(
    b: &mut SceneBuilder<'_>,
    state: &AppState,
    layout: &DashboardLayout,
    input: &InputState,
) -> f32 {
    let theme = b.theme;
    let body = layout.body_region;
    let pad = theme.padding_card;
    let scroll = input.scroll_offset;
    let mut y = body.y - scroll;
    let compact = layout.mode == DashboardMode::Compact;

    // Filter + Refresh toolbar card
    let toolbar_h = if compact { 104.0 } else { 72.0 };
    let toolbar = Rect::new(body.x, y, body.width, toolbar_h);
    b.push_card(toolbar, body, theme.bg_card, theme.card_inner);

    let rel_r = Rect::new(toolbar.x + pad, toolbar.y + 14.0, 96.0, 44.0);
    let inst_r = Rect::new(rel_r.right() + 8.0, toolbar.y + 14.0, 96.0, 44.0);
    b.push_button(
        WidgetId::VersionFilterRelease,
        rel_r,
        body,
        "Release",
        13.0,
        if state.version_filter == VersionFilter::Release {
            ButtonStyle::Primary
        } else {
            ButtonStyle::Secondary
        },
        Some(AppAction::SetVersionFilter(VersionFilter::Release)),
    );
    b.push_button(
        WidgetId::VersionFilterInstalled,
        inst_r,
        body,
        "Installed",
        13.0,
        if state.version_filter == VersionFilter::Installed {
            ButtonStyle::Primary
        } else {
            ButtonStyle::Secondary
        },
        Some(AppAction::SetVersionFilter(VersionFilter::Installed)),
    );

    let right_btn_y = if compact {
        toolbar.bottom() - 46.0
    } else {
        toolbar.y + 14.0
    };
    let refresh_r = Rect::new(toolbar.right() - pad - 92.0, right_btn_y, 92.0, 44.0);
    b.push_button(
        WidgetId::RefreshManifestButton,
        refresh_r,
        body,
        "Refresh",
        13.0,
        ButtonStyle::Secondary,
        Some(AppAction::RefreshManifest),
    );

    let mut summary_right = refresh_r.x - 12.0;
    if state.install_cancel.is_some() {
        let cancel_r = Rect::new(refresh_r.x - 98.0, right_btn_y, 90.0, 44.0);
        b.push_button(
            WidgetId::CancelInstallButton,
            cancel_r,
            body,
            "Cancel",
            13.0,
            ButtonStyle::Danger,
            Some(AppAction::CancelInstall),
        );
        summary_right = cancel_r.x - 12.0;
    }

    let status_lbl = if let Some(prog) = &state.install_progress {
        format!("{} ({}/{})", prog.label, prog.completed, prog.total)
    } else if let Some(m) = &state.manifest {
        format!(
            "Latest {} · {} installed",
            m.latest.release,
            state.installed_versions.len()
        )
    } else {
        format!(
            "{} installed · Click Refresh",
            state.installed_versions.len()
        )
    };
    if !compact {
        let lbl_x = inst_r.right() + 14.0;
        let lbl_w = (summary_right - lbl_x).max(40.0);
        b.push_text(
            Rect::new(lbl_x, toolbar.y, lbl_w, toolbar.height),
            toolbar.intersect(body),
            status_lbl,
            12.5,
            16.0,
            theme.text_muted,
            FontFamily::Sans,
            FontWeight::Regular,
            TextAlign::Left,
            false,
            true,
        );
    }

    y += toolbar_h + theme.gap_md;

    let latest_id = state
        .manifest
        .as_ref()
        .map(|m| m.latest.release.as_str())
        .unwrap_or("");

    let rows: Vec<(String, bool, bool)> = match state.version_filter {
        VersionFilter::Installed => state
            .installed_versions
            .iter()
            .map(|id| (id.clone(), true, id == latest_id))
            .collect(),
        VersionFilter::Release => {
            if let Some(m) = &state.manifest {
                m.versions
                    .iter()
                    .filter(|v| v.kind == "release")
                    .take(24)
                    .map(|v| {
                        let inst = state.installed_versions.iter().any(|id| id == &v.id);
                        (v.id.clone(), inst, v.id == m.latest.release)
                    })
                    .collect()
            } else {
                state
                    .installed_versions
                    .iter()
                    .map(|id| (id.clone(), true, false))
                    .collect()
            }
        }
    };

    if rows.is_empty() {
        let empty = Rect::new(body.x, y, body.width, 96.0);
        b.push_card(empty, body, theme.bg_card, theme.card_inner);
        b.push_text(
            empty.inset(16.0),
            empty.intersect(body),
            "No versions match this filter. Click Refresh to load official releases.",
            13.0,
            18.0,
            theme.text_muted,
            FontFamily::Sans,
            FontWeight::Regular,
            TextAlign::Center,
            true,
            true,
        );
        y += 108.0;
    } else {
        let est_bottom = y + scroll + rows.len() as f32 * 70.0;
        let row_w = if est_bottom > body.bottom() + 0.5 {
            (body.width - 14.0).max(160.0)
        } else {
            body.width
        };
        for (idx, (ver_id, installed, is_latest)) in rows.iter().enumerate() {
            let row = Rect::new(body.x, y, row_w, 60.0);
            if !row_visible(row, body) {
                y += 70.0;
                continue;
            }
            let selected = state.selected_version_id.as_deref() == Some(ver_id.as_str());
            b.push_card(
                row,
                body,
                theme.bg_card,
                if selected {
                    theme.grass
                } else {
                    theme.card_inner
                },
            );

            let icon = Rect::new(row.x + 16.0, row.y + 21.0, 18.0, 18.0);
            b.push_bevel_block(
                icon,
                row.intersect(body),
                theme.stone,
                theme.stone_hi,
                theme.stone_lo,
                2.0,
            );

            let btn_w = 96.0;
            let info_w = (row.width - 170.0).max(80.0);
            b.push_text(
                Rect::new(icon.right() + 14.0, row.y, info_w, row.height),
                row.intersect(body),
                format!("Minecraft {ver_id}"),
                14.0,
                18.0,
                theme.text_primary,
                FontFamily::Sans,
                FontWeight::SemiBold,
                TextAlign::Left,
                false,
                true,
            );

            let btn_r = Rect::new(row.right() - pad - btn_w, row.y + 12.0, btn_w, 36.0);
            let mut chip_right = btn_r.x - 10.0;
            if *installed {
                let cw = 72.0;
                chip_right -= cw;
                b.push_chip(
                    chip_right,
                    row.y + 19.0,
                    row.intersect(body),
                    "Installed",
                    theme.emerald,
                );
                chip_right -= 8.0;
            }
            if *is_latest {
                let cw = 58.0;
                chip_right -= cw;
                b.push_chip(
                    chip_right,
                    row.y + 19.0,
                    row.intersect(body),
                    "Latest",
                    theme.gold,
                );
            }

            let (lbl, style, action) = if *installed {
                (
                    if selected { "Selected" } else { "Select" },
                    if selected {
                        ButtonStyle::Primary
                    } else {
                        ButtonStyle::Secondary
                    },
                    AppAction::SelectVersion(ver_id.clone()),
                )
            } else {
                (
                    "Install",
                    ButtonStyle::Secondary,
                    AppAction::InstallVersion(ver_id.clone()),
                )
            };

            b.push_button(
                WidgetId::VersionAction(idx),
                btn_r,
                body,
                lbl,
                12.5,
                style,
                Some(action),
            );

            y += 70.0;
        }
    }

    let content_bottom = y + scroll;
    (content_bottom - body.bottom()).max(0.0)
}

fn build_mods_body(
    b: &mut SceneBuilder<'_>,
    state: &AppState,
    layout: &DashboardLayout,
    input: &InputState,
) -> f32 {
    let theme = b.theme;
    let body = layout.body_region;
    let pad = theme.padding_card;
    let scroll = input.scroll_offset;
    let mut y = body.y - scroll;
    let inner_w = (body.width - pad * 2.0).max(120.0);

    // 1. MOD LOADER card
    let loader_widths = [124.0, 118.0, 142.0, 156.0];
    let (_, loader_btns_h) =
        layout_button_row(body.x + pad, 0.0, inner_w, 8.0, 44.0, &loader_widths);
    let loader_h = 92.0 + loader_btns_h;
    let loader_card = Rect::new(body.x, y, body.width, loader_h);
    b.push_card(loader_card, body, theme.bg_card, theme.card_inner);
    b.push_text(
        Rect::new(loader_card.x + pad, loader_card.y + 16.0, inner_w, 18.0),
        loader_card.intersect(body),
        "MOD LOADER",
        11.0,
        14.0,
        theme.text_primary,
        FontFamily::Pixel,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );

    let (loader_txt, target_kind) = match state.active_instance() {
        Some(inst) => {
            let k = match &inst.loader {
                crate::instances::LoaderSpec::Forge { .. } => LoaderKind::Forge,
                crate::instances::LoaderSpec::NeoForge { .. } => LoaderKind::NeoForge,
                _ => LoaderKind::Fabric,
            };
            (
                format!(
                    "Current: {} ({})",
                    inst.loader.label(),
                    inst.minecraft_version
                ),
                k,
            )
        }
        None => (
            String::from("No active instance selected"),
            LoaderKind::Fabric,
        ),
    };
    let effective_kind = state
        .available_loader_versions
        .as_ref()
        .zip(state.active_instance())
        .filter(|((mc, _, _, _), inst)| mc == &inst.minecraft_version)
        .map(|((_, k, _, _), _)| *k)
        .unwrap_or(target_kind);
    let build_btn_lbl = match &state.available_loader_versions {
        Some((mc, k, vers, idx))
            if state
                .active_instance()
                .is_some_and(|i| &i.minecraft_version == mc)
                && *k == effective_kind
                && !vers.is_empty() =>
        {
            format!("{} build: {}", k.label(), vers[*idx])
        }
        _ => format!("{} builds", effective_kind.label()),
    };

    b.push_text(
        Rect::new(loader_card.x + pad, loader_card.y + 42.0, inner_w, 22.0),
        loader_card.intersect(body),
        loader_txt,
        13.5,
        18.0,
        theme.text_primary,
        FontFamily::Sans,
        FontWeight::SemiBold,
        TextAlign::Left,
        false,
        true,
    );
    let (rects, _) = layout_button_row(
        loader_card.x + pad,
        loader_card.y + 72.0,
        inner_w,
        8.0,
        44.0,
        &loader_widths,
    );
    b.push_button(
        WidgetId::InstallFabricButton,
        rects[0],
        body,
        "Install Fabric",
        12.5,
        ButtonStyle::Primary,
        Some(AppAction::InstallLoader(LoaderKind::Fabric)),
    );
    b.push_button(
        WidgetId::InstallForgeButton,
        rects[1],
        body,
        "Install Forge",
        12.5,
        ButtonStyle::Secondary,
        Some(AppAction::InstallLoader(LoaderKind::Forge)),
    );
    b.push_button(
        WidgetId::InstallNeoForgeButton,
        rects[2],
        body,
        "Install NeoForge",
        12.5,
        ButtonStyle::Secondary,
        Some(AppAction::InstallLoader(LoaderKind::NeoForge)),
    );
    b.push_button(
        WidgetId::LoaderBuildCycleButton,
        rects[3],
        body,
        &build_btn_lbl,
        12.0,
        ButtonStyle::Secondary,
        Some(AppAction::CycleLoaderBuild(effective_kind)),
    );
    y += loader_h + theme.gap_md;

    // 2. FIND MODS card
    let find_widths = [138.0, 148.0, 132.0, 114.0];
    let (_, find_btns_h) = layout_button_row(body.x + pad, 0.0, inner_w, 8.0, 44.0, &find_widths);
    let find_h = 114.0 + find_btns_h;
    let search_card = Rect::new(body.x, y, body.width, find_h);
    b.push_card(search_card, body, theme.bg_card, theme.card_inner);
    b.push_text(
        Rect::new(search_card.x + pad, search_card.y + 16.0, inner_w, 18.0),
        search_card.intersect(body),
        "FIND MODS (OR DROP .JAR FILES ONTO WINDOW)",
        11.0,
        14.0,
        theme.text_primary,
        FontFamily::Pixel,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );
    let input_rect = Rect::new(search_card.x + pad, search_card.y + 44.0, inner_w, 44.0);
    b.push_text_input(
        input_rect,
        body,
        &state.mod_input,
        "Search mods, local .jar path or CurseForge API key...",
    );

    let (btn_rects, _) = layout_button_row(
        search_card.x + pad,
        input_rect.bottom() + 10.0,
        inner_w,
        8.0,
        44.0,
        &find_widths,
    );
    b.push_button(
        WidgetId::SearchModrinthButton,
        btn_rects[0],
        body,
        "Modrinth search",
        12.5,
        ButtonStyle::Primary,
        Some(AppAction::SearchMods(ModSource::Modrinth)),
    );
    b.push_button(
        WidgetId::SearchCurseForgeButton,
        btn_rects[1],
        body,
        "CurseForge search",
        12.5,
        ButtonStyle::Secondary,
        Some(AppAction::SearchMods(ModSource::CurseForge)),
    );
    b.push_button(
        WidgetId::InstallLocalModButton,
        btn_rects[2],
        body,
        "Install local .jar",
        12.5,
        ButtonStyle::Secondary,
        Some(AppAction::InstallLocalMod),
    );
    b.push_button(
        WidgetId::SaveCurseForgeKeyButton,
        btn_rects[3],
        body,
        "Save CF key",
        12.5,
        ButtonStyle::Secondary,
        Some(AppAction::SaveCurseForgeApiKey),
    );
    y += find_h + theme.gap_md;

    // 3. Search results & installed mods, or 40px beveled redstone empty state
    let installed = &state.installed_mods;

    if state.mod_search_results.is_empty() && installed.is_empty() {
        let empty = Rect::new(body.x, y, body.width, 136.0);
        b.push_card(empty, body, theme.bg_card, theme.card_inner);
        let block = Rect::new(
            empty.x + (empty.width - 40.0) * 0.5,
            empty.y + 18.0,
            40.0,
            40.0,
        );
        b.push_bevel_block(
            block,
            empty.intersect(body),
            theme.redstone,
            theme.redstone_hi,
            theme.redstone_lo,
            4.0,
        );
        b.push_text(
            Rect::new(empty.x + pad, block.bottom() + 12.0, inner_w, 22.0),
            empty.intersect(body),
            "No mods yet",
            14.5,
            18.0,
            theme.text_primary,
            FontFamily::Sans,
            FontWeight::SemiBold,
            TextAlign::Center,
            false,
            true,
        );
        b.push_text(
            Rect::new(empty.x + pad, block.bottom() + 38.0, inner_w, 18.0),
            empty.intersect(body),
            "Install a loader, then search to add mods.",
            12.5,
            16.0,
            theme.text_muted,
            FontFamily::Sans,
            FontWeight::Regular,
            TextAlign::Center,
            false,
            true,
        );
        y += 148.0;
    } else {
        let est_bottom = y
            + scroll
            + state.mod_search_results.len() as f32 * 78.0
            + installed.len() as f32 * 70.0;
        let row_w = if est_bottom > body.bottom() + 0.5 {
            (body.width - 14.0).max(160.0)
        } else {
            body.width
        };
        for (idx, item) in state.mod_search_results.iter().enumerate() {
            let row = Rect::new(body.x, y, row_w, 68.0);
            if !row_visible(row, body) {
                y += 78.0;
                continue;
            }
            b.push_card(row, body, theme.bg_card, theme.card_inner);
            let info_w = (row.width - 148.0).max(100.0);
            b.push_text(
                Rect::new(row.x + 16.0, row.y + 12.0, info_w, 20.0),
                row.intersect(body),
                format!(
                    "{}  [{} by {}]",
                    item.title,
                    item.source.label(),
                    item.author
                ),
                13.5,
                17.0,
                theme.text_primary,
                FontFamily::Sans,
                FontWeight::SemiBold,
                TextAlign::Left,
                false,
                true,
            );
            b.push_text(
                Rect::new(row.x + 16.0, row.y + 36.0, info_w, 18.0),
                row.intersect(body),
                if item.distribution_allowed {
                    item.summary.as_str()
                } else {
                    "Third-party API distribution disabled by author (download manually)."
                },
                12.0,
                16.0,
                if item.distribution_allowed {
                    theme.text_muted
                } else {
                    theme.gold
                },
                FontFamily::Sans,
                FontWeight::Regular,
                TextAlign::Left,
                false,
                true,
            );

            b.push_button(
                WidgetId::RemoteModDownload(idx),
                Rect::new(row.right() - 114.0, row.y + 16.0, 98.0, 36.0),
                body,
                if item.distribution_allowed {
                    "Download"
                } else {
                    "Blocked"
                },
                12.5,
                if item.distribution_allowed {
                    ButtonStyle::Primary
                } else {
                    ButtonStyle::Disabled
                },
                Some(AppAction::DownloadRemoteMod(idx)),
            );
            y += 78.0;
        }

        for (idx, m) in installed.iter().enumerate() {
            let row = Rect::new(body.x, y, row_w, 60.0);
            if !row_visible(row, body) {
                y += 70.0;
                continue;
            }
            b.push_card(row, body, theme.bg_card, theme.card_inner);
            let info_w = (row.width - 196.0).max(100.0);
            b.push_text(
                Rect::new(row.x + 16.0, row.y, info_w, row.height),
                row.intersect(body),
                format!(
                    "{}  [{} · {} KB]",
                    m.file_name,
                    if m.enabled { "Enabled" } else { "Disabled" },
                    (m.size_bytes / 1024).max(1)
                ),
                13.0,
                17.0,
                if m.enabled {
                    theme.text_primary
                } else {
                    theme.text_muted
                },
                FontFamily::Sans,
                FontWeight::Regular,
                TextAlign::Left,
                false,
                true,
            );
            let del_r = Rect::new(row.right() - 86.0, row.y + 12.0, 70.0, 36.0);
            let tog_r = Rect::new(del_r.x - 88.0, row.y + 12.0, 80.0, 36.0);
            b.push_button(
                WidgetId::ModToggle(idx),
                tog_r,
                body,
                if m.enabled { "Disable" } else { "Enable" },
                12.0,
                ButtonStyle::Secondary,
                Some(AppAction::ToggleMod(m.file_name.clone())),
            );
            b.push_button(
                WidgetId::ModDelete(idx),
                del_r,
                body,
                "Delete",
                12.0,
                ButtonStyle::Danger,
                Some(AppAction::RemoveMod(m.file_name.clone())),
            );
            y += 70.0;
        }
    }

    let content_bottom = y + scroll;
    (content_bottom - body.bottom()).max(0.0)
}

fn build_accounts_body(
    b: &mut SceneBuilder<'_>,
    state: &AppState,
    layout: &DashboardLayout,
    input: &InputState,
) -> f32 {
    let theme = b.theme;
    let body = layout.body_region;
    let pad = theme.padding_card;
    let scroll = input.scroll_offset;
    let mut y = body.y - scroll;
    let compact = layout.mode == DashboardMode::Compact;
    let inner_w = (body.width - pad * 2.0).max(120.0);

    // 1. MICROSOFT card
    let ms_h = if compact { 142.0 } else { 102.0 };
    let ms_card = Rect::new(body.x, y, body.width, ms_h);
    b.push_card(ms_card, body, theme.bg_card, theme.card_inner);
    b.push_text(
        Rect::new(ms_card.x + pad, ms_card.y + 16.0, inner_w, 18.0),
        ms_card.intersect(body),
        "MICROSOFT",
        11.0,
        14.0,
        theme.text_primary,
        FontFamily::Pixel,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );

    let ms_msg = if let Some(prompt) = &state.device_code_prompt {
        format!(
            "Code: {} — Open {}",
            prompt.user_code, prompt.verification_uri
        )
    } else {
        String::from("Microsoft OAuth + Xbox + Minecraft entitlement verification ready.")
    };

    let msg_w = if compact {
        inner_w
    } else {
        (inner_w - 174.0).max(120.0)
    };
    b.push_text(
        Rect::new(ms_card.x + pad, ms_card.y + 44.0, msg_w, 44.0),
        ms_card.intersect(body),
        ms_msg,
        13.0,
        17.0,
        theme.text_primary,
        FontFamily::Sans,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );

    let ms_btn_y = if compact {
        ms_card.bottom() - 58.0
    } else {
        ms_card.y + 42.0
    };
    let sign_r = Rect::new(ms_card.right() - pad - 150.0, ms_btn_y, 150.0, 44.0);
    b.push_button(
        WidgetId::MicrosoftSignInButton,
        sign_r,
        body,
        "Microsoft sign-in",
        12.5,
        ButtonStyle::Primary,
        Some(AppAction::StartMicrosoftSignIn),
    );
    y += ms_h + theme.gap_md;

    // 2. OFFLINE PROFILE card
    let inline_off = !compact && inner_w >= 480.0;
    let create_h = if inline_off { 108.0 } else { 162.0 };
    let create_card = Rect::new(body.x, y, body.width, create_h);
    b.push_card(create_card, body, theme.bg_card, theme.card_inner);
    b.push_text(
        Rect::new(create_card.x + pad, create_card.y + 16.0, inner_w, 18.0),
        create_card.intersect(body),
        "OFFLINE PROFILE",
        11.0,
        14.0,
        theme.text_primary,
        FontFamily::Pixel,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );

    if inline_off {
        let row_y = create_card.y + 46.0;
        let input_w = (inner_w - 130.0 - 76.0 - 18.0).max(120.0);
        let input_r = Rect::new(create_card.x + pad, row_y, input_w, 44.0);
        let create_r = Rect::new(input_r.right() + 10.0, row_y, 130.0, 44.0);
        let clear_r = Rect::new(create_r.right() + 8.0, row_y, 76.0, 44.0);

        b.push_text_input(
            input_r,
            body,
            &state.offline_name_input,
            "Player name: 3-16 letters, numbers or _",
        );
        b.push_button(
            WidgetId::CreateOfflineButton,
            create_r,
            body,
            "Create offline",
            12.5,
            ButtonStyle::Primary,
            Some(AppAction::CreateOfflineProfile),
        );
        b.push_button(
            WidgetId::ClearInputButton,
            clear_r,
            body,
            "Clear",
            12.5,
            ButtonStyle::Secondary,
            Some(AppAction::ResetDemoInput),
        );
    } else {
        let input_r = Rect::new(create_card.x + pad, create_card.y + 46.0, inner_w, 44.0);
        b.push_text_input(
            input_r,
            body,
            &state.offline_name_input,
            "Player name: 3-16 letters, numbers or _",
        );
        let by = input_r.bottom() + 10.0;
        b.push_button(
            WidgetId::CreateOfflineButton,
            Rect::new(create_card.x + pad, by, 130.0, 44.0),
            body,
            "Create offline",
            12.5,
            ButtonStyle::Primary,
            Some(AppAction::CreateOfflineProfile),
        );
        b.push_button(
            WidgetId::ClearInputButton,
            Rect::new(create_card.x + pad + 138.0, by, 76.0, 44.0),
            body,
            "Clear",
            12.5,
            ButtonStyle::Secondary,
            Some(AppAction::ResetDemoInput),
        );
    }
    y += create_h + theme.gap_md;

    // 3. Account rows
    let acc_row_h = if compact { 116.0 } else { 76.0 };
    let est_bottom = y + scroll + state.accounts.accounts.len() as f32 * (acc_row_h + 12.0);
    let row_w = if est_bottom > body.bottom() + 0.5 {
        (body.width - 14.0).max(160.0)
    } else {
        body.width
    };
    for (idx, account) in state.accounts.accounts.iter().enumerate() {
        let is_active = state.accounts.active_account_id.as_deref() == Some(account.id());
        let row_h = acc_row_h;
        let row = Rect::new(body.x, y, row_w, row_h);
        if !row_visible(row, body) {
            y += row_h + 12.0;
            continue;
        }
        let border_col = if is_active {
            if account.is_offline() {
                theme.gold
            } else {
                theme.grass
            }
        } else {
            theme.card_inner
        };
        b.push_card(row, body, theme.bg_card, border_col);

        let av = Rect::new(row.x + 16.0, row.y + 18.0, 36.0, 36.0);
        b.push_avatar(av, row.intersect(body));

        let info_x = av.right() + 14.0;
        let btns_w = if is_active { 88.0 } else { 174.0 };
        let info_w = if compact {
            (row.right() - info_x - 16.0).max(100.0)
        } else {
            (row.right() - btns_w - info_x - 16.0).max(100.0)
        };

        let disp = account.display_name();
        let name_w = (disp.chars().count() as f32 * 8.2 + 8.0).min(info_w * 0.5);
        b.push_text(
            Rect::new(info_x, row.y + 14.0, name_w, 22.0),
            row.intersect(body),
            disp,
            14.5,
            18.0,
            theme.text_primary,
            FontFamily::Sans,
            FontWeight::SemiBold,
            TextAlign::Left,
            false,
            true,
        );
        let mut cx = info_x + name_w + 8.0;
        let cw = b.push_chip(
            cx,
            row.y + 14.0,
            row.intersect(body),
            account.badge(),
            if account.is_offline() {
                theme.gold
            } else {
                theme.emerald
            },
        );
        cx += cw + 6.0;
        if is_active && cx + 54.0 <= info_x + info_w {
            b.push_chip(
                cx,
                row.y + 14.0,
                row.intersect(body),
                "Active",
                theme.emerald,
            );
        }

        b.push_text(
            Rect::new(info_x, row.y + 42.0, info_w, 18.0),
            row.intersect(body),
            format!("UUID {}", account.uuid_str()),
            12.0,
            16.0,
            theme.text_muted,
            FontFamily::Sans,
            FontWeight::Regular,
            TextAlign::Left,
            false,
            true,
        );

        let btn_y = if compact {
            row.bottom() - 46.0
        } else {
            row.y + 20.0
        };
        let del_r = Rect::new(row.right() - pad - 72.0, btn_y, 72.0, 36.0);
        if !is_active {
            let sel_r = Rect::new(del_r.x - 80.0, btn_y, 72.0, 36.0);
            b.push_button(
                WidgetId::AccountSelect(idx),
                sel_r,
                body,
                "Select",
                12.5,
                ButtonStyle::Secondary,
                Some(AppAction::SelectAccount(account.id().to_string())),
            );
        }
        b.push_button(
            WidgetId::AccountDelete(idx),
            del_r,
            body,
            "Delete",
            12.5,
            ButtonStyle::Danger,
            Some(AppAction::DeleteAccount(account.id().to_string())),
        );

        y += row_h + 12.0;
    }

    let content_bottom = y + scroll;
    (content_bottom - body.bottom()).max(0.0)
}

fn build_settings_body(
    b: &mut SceneBuilder<'_>,
    state: &AppState,
    layout: &DashboardLayout,
    input: &InputState,
) -> f32 {
    let theme = b.theme;
    let body = layout.body_region;
    let pad = theme.padding_card;
    let scroll = input.scroll_offset;
    let mut y = body.y - scroll;
    let compact = layout.mode == DashboardMode::Compact;
    let inner_w = (body.width - pad * 2.0).max(120.0);

    // 1. MEMORY card
    let mem_h = if compact { 126.0 } else { 94.0 };
    let mem_card = Rect::new(body.x, y, body.width, mem_h);
    b.push_card(mem_card, body, theme.bg_card, theme.card_inner);
    b.push_text(
        Rect::new(mem_card.x + pad, mem_card.y + 16.0, inner_w, 18.0),
        mem_card.intersect(body),
        "MEMORY",
        11.0,
        14.0,
        theme.text_primary,
        FontFamily::Pixel,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );
    b.push_text(
        Rect::new(
            mem_card.x + pad,
            mem_card.y + 44.0,
            (inner_w - 280.0).max(120.0),
            30.0,
        ),
        mem_card.intersect(body),
        "Default JVM memory",
        13.5,
        18.0,
        theme.text_muted,
        FontFamily::Sans,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );

    let ctrl_y = if compact {
        mem_card.bottom() - 56.0
    } else {
        mem_card.y + 34.0
    };
    let inc_r = Rect::new(mem_card.right() - pad - 68.0, ctrl_y, 68.0, 44.0);
    let val_r = Rect::new(inc_r.x - 126.0, ctrl_y, 120.0, 44.0);
    let dec_r = Rect::new(val_r.x - 74.0, ctrl_y, 68.0, 44.0);

    b.push_button(
        WidgetId::MemoryDecreaseButton,
        dec_r,
        body,
        "-512",
        13.0,
        ButtonStyle::Secondary,
        Some(AppAction::AdjustMemoryMb(-512)),
    );
    b.push_text(
        val_r,
        mem_card.intersect(body),
        format!("{} MB", state.settings.default_memory_mb),
        13.0,
        18.0,
        theme.diamond,
        FontFamily::Pixel,
        FontWeight::Regular,
        TextAlign::Center,
        false,
        true,
    );
    b.push_button(
        WidgetId::MemoryIncreaseButton,
        inc_r,
        body,
        "+512",
        13.0,
        ButtonStyle::Secondary,
        Some(AppAction::AdjustMemoryMb(512)),
    );
    y += mem_h + theme.gap_md;

    // 2. JAVA AND STORAGE card
    let r1_widths = [110.0, 140.0, 134.0];
    let r2_widths = [212.0, 210.0];
    let r3_widths = [204.0, 174.0, 178.0];
    let r4_widths = [138.0, 138.0, 132.0, 134.0];
    let (_, r1_h) = layout_button_row(body.x + pad, 0.0, inner_w, 8.0, 44.0, &r1_widths);
    let (_, r2_h) = layout_button_row(body.x + pad, 0.0, inner_w, 8.0, 44.0, &r2_widths);
    let (_, r3_h) = layout_button_row(body.x + pad, 0.0, inner_w, 8.0, 44.0, &r3_widths);
    let (_, r4_h) = layout_button_row(body.x + pad, 0.0, inner_w, 8.0, 44.0, &r4_widths);
    let storage_h = 118.0 + r1_h + r2_h + r3_h + r4_h;
    let storage_card = Rect::new(body.x, y, body.width, storage_h);
    b.push_card(storage_card, body, theme.bg_card, theme.card_inner);

    b.push_text(
        Rect::new(storage_card.x + pad, storage_card.y + 16.0, inner_w, 18.0),
        storage_card.intersect(body),
        "JAVA AND STORAGE",
        11.0,
        14.0,
        theme.text_primary,
        FontFamily::Pixel,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );
    b.push_text(
        Rect::new(storage_card.x + pad, storage_card.y + 42.0, inner_w, 20.0),
        storage_card.intersect(body),
        format!(
            "Data dir: {} · {} Java runtimes{}",
            state.paths.data_dir.display(),
            state.java_runtimes.len(),
            crate::app::platform::total_physical_memory_mb()
                .map(|mb| format!(" · {:.1} GB RAM", mb as f64 / 1024.0))
                .unwrap_or_default(),
        ),
        12.5,
        17.0,
        theme.text_muted,
        FontFamily::Sans,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );

    let (r1_rects, _) = layout_button_row(
        storage_card.x + pad,
        storage_card.y + 72.0,
        inner_w,
        8.0,
        44.0,
        &r1_widths,
    );
    b.push_button(
        WidgetId::ScanJavaButton,
        r1_rects[0],
        body,
        "Scan Java",
        12.5,
        ButtonStyle::Secondary,
        Some(AppAction::ScanJavaRuntimes),
    );
    b.push_button(
        WidgetId::CheckUpdatesButton,
        r1_rects[1],
        body,
        "Check updates",
        12.5,
        ButtonStyle::Secondary,
        Some(AppAction::CheckForUpdates),
    );
    b.push_button(
        WidgetId::OpenDataDirButton,
        r1_rects[2],
        body,
        "Open data dir",
        12.5,
        ButtonStyle::Secondary,
        Some(AppAction::OpenDataDirectory),
    );

    let (r2_rects, _) = layout_button_row(
        storage_card.x + pad,
        storage_card.y + 72.0 + r1_h + 10.0,
        inner_w,
        8.0,
        44.0,
        &r2_widths,
    );
    let has_rust_accel = crate::process::locate_rust_accel_artifacts(
        state.settings.rust_accel_dir.as_deref(),
        &state.paths.data_dir,
    )
    .is_some();
    b.push_button(
        WidgetId::ToggleRustAccelButton,
        r2_rects[0],
        body,
        if !has_rust_accel {
            "Rust accel: Not installed"
        } else if state.settings.enable_rust_chunk_accel {
            "Rust chunk accel: ON"
        } else {
            "Rust chunk accel: OFF"
        },
        12.0,
        if !has_rust_accel {
            ButtonStyle::Disabled
        } else if state.settings.enable_rust_chunk_accel {
            ButtonStyle::Primary
        } else {
            ButtonStyle::Secondary
        },
        has_rust_accel.then_some(AppAction::ToggleRustChunkAccel),
    );
    b.push_button(
        WidgetId::ToggleZgcButton,
        r2_rects[1],
        body,
        if state.settings.enable_generational_zgc {
            "Generational ZGC: ON"
        } else {
            "Generational ZGC: OFF"
        },
        12.5,
        if state.settings.enable_generational_zgc {
            ButtonStyle::Primary
        } else {
            ButtonStyle::Secondary
        },
        Some(AppAction::ToggleGenerationalZgc),
    );

    let (r3_rects, _) = layout_button_row(
        storage_card.x + pad,
        storage_card.y + 72.0 + r1_h + 10.0 + r2_h + 10.0,
        inner_w,
        8.0,
        44.0,
        &r3_widths,
    );
    b.push_button(
        WidgetId::ToggleMultiInstanceOptButton,
        r3_rects[0],
        body,
        if state.settings.multi_instance_optimize {
            "Multi-Inst Tune: ON"
        } else {
            "Multi-Inst Tune: OFF"
        },
        12.5,
        if state.settings.multi_instance_optimize {
            ButtonStyle::Primary
        } else {
            ButtonStyle::Secondary
        },
        Some(AppAction::ToggleMultiInstanceOptimize),
    );
    b.push_button(
        WidgetId::ToggleBackgroundThrottleButton,
        r3_rects[1],
        body,
        if state.settings.throttle_background_instances {
            "BG Throttle: ON"
        } else {
            "BG Throttle: OFF"
        },
        12.5,
        if state.settings.throttle_background_instances {
            ButtonStyle::Primary
        } else {
            ButtonStyle::Secondary
        },
        Some(AppAction::ToggleBackgroundThrottle),
    );
    b.push_button(
        WidgetId::ToggleMinimizeOnLaunchButton,
        r3_rects[2],
        body,
        if state.settings.minimize_on_launch {
            "Auto-Minimize: ON"
        } else {
            "Auto-Minimize: OFF"
        },
        12.5,
        if state.settings.minimize_on_launch {
            ButtonStyle::Primary
        } else {
            ButtonStyle::Secondary
        },
        Some(AppAction::ToggleMinimizeOnLaunch),
    );

    let (r4_rects, _) = layout_button_row(
        storage_card.x + pad,
        storage_card.y + 72.0 + r1_h + 10.0 + r2_h + 10.0 + r3_h + 10.0,
        inner_w,
        8.0,
        44.0,
        &r4_widths,
    );
    b.push_button(
        WidgetId::InstallJava21Button,
        r4_rects[0],
        body,
        "Install Java 21",
        12.5,
        ButtonStyle::Secondary,
        Some(AppAction::InstallJavaRuntime(21)),
    );
    b.push_button(
        WidgetId::InstallJava17Button,
        r4_rects[1],
        body,
        "Install Java 17",
        12.5,
        ButtonStyle::Secondary,
        Some(AppAction::InstallJavaRuntime(17)),
    );
    b.push_button(
        WidgetId::InstallJava8Button,
        r4_rects[2],
        body,
        "Install Java 8",
        12.5,
        ButtonStyle::Secondary,
        Some(AppAction::InstallJavaRuntime(8)),
    );
    b.push_button(
        WidgetId::OpenSetupWizardButton,
        r4_rects[3],
        body,
        "Setup Wizard",
        12.5,
        ButtonStyle::Secondary,
        Some(AppAction::OpenSetupWizard),
    );

    y += storage_h + theme.gap_md;
    let content_bottom = y + scroll;
    (content_bottom - body.bottom()).max(0.0)
}

fn build_activity_body(
    b: &mut SceneBuilder<'_>,
    state: &AppState,
    layout: &DashboardLayout,
    input: &InputState,
) -> f32 {
    let theme = b.theme;
    let body = layout.body_region;
    let pad = theme.padding_card;
    let scroll = input.scroll_offset;
    let inner_w = (body.width - pad * 2.0).max(120.0);

    let all_logs = state.recent_logs(80);
    let filtered: Vec<_> = all_logs
        .iter()
        .rev()
        .filter(|entry| match state.activity_filter {
            ActivityFilter::All => true,
            ActivityFilter::Game => {
                entry.target.starts_with("minecraft::")
                    || entry.target.contains("process")
                    || entry.message.contains("Launch")
            }
            ActivityFilter::Downloads => {
                entry.target.contains("downloads")
                    || entry.target.contains("versions")
                    || entry.target.contains("mods")
                    || entry.target.contains("updater")
            }
            ActivityFilter::Errors => entry.level == Level::ERROR || entry.level == Level::WARN,
        })
        .collect();

    let filter_widths = [54.0, 74.0, 108.0, 76.0];
    let (filter_rects, filters_h) = layout_button_row(
        body.x + pad,
        body.y + pad,
        inner_w,
        8.0,
        44.0,
        &filter_widths,
    );

    let list_top = body.y + pad + filters_h + 14.0;
    let min_card_h = (filtered.len() as f32 * 24.0 + (list_top - body.y) + 18.0).max(body.height);
    let card = Rect::new(body.x, body.y, body.width, min_card_h);
    b.push_card(card, body, theme.bg_card, theme.card_inner);

    let filters = [
        (WidgetId::ActivityFilterAll, "All", ActivityFilter::All),
        (WidgetId::ActivityFilterGame, "Game", ActivityFilter::Game),
        (
            WidgetId::ActivityFilterDownloads,
            "Downloads",
            ActivityFilter::Downloads,
        ),
        (
            WidgetId::ActivityFilterErrors,
            "Errors",
            ActivityFilter::Errors,
        ),
    ];
    for (i, (id, lbl, f)) in filters.into_iter().enumerate() {
        b.push_button(
            id,
            filter_rects[i],
            body,
            lbl,
            12.5,
            if state.activity_filter == f {
                ButtonStyle::Primary
            } else {
                ButtonStyle::Secondary
            },
            Some(AppAction::SetActivityFilter(f)),
        );
    }

    let list_clip = Rect::new(
        body.x + pad,
        list_top,
        (inner_w - 10.0).max(40.0),
        (body.bottom() - list_top - 10.0).max(24.0),
    );
    let mut y = list_top - scroll;

    for entry in filtered {
        if y + 24.0 >= list_clip.y && y <= list_clip.bottom() {
            let level_str = match entry.level {
                Level::ERROR => "ERROR",
                Level::WARN => "WARN",
                Level::INFO => "INFO",
                Level::DEBUG => "DEBUG",
                Level::TRACE => "TRACE",
            };
            let level_col = match entry.level {
                Level::ERROR => theme.redstone_hi,
                Level::WARN => theme.gold,
                _ => theme.emerald,
            };
            let short_target = entry
                .target
                .rsplit("::")
                .next()
                .unwrap_or(entry.target.as_str());

            let lvl_w = 48.0;
            let tgt_w = 78.0;
            let msg_x = list_clip.x + lvl_w + tgt_w + 16.0;
            let msg_w = (list_clip.right() - msg_x).max(40.0);

            b.push_text(
                Rect::new(list_clip.x, y, lvl_w, 24.0),
                list_clip,
                level_str,
                12.0,
                16.0,
                level_col,
                FontFamily::Mono,
                FontWeight::SemiBold,
                TextAlign::Left,
                false,
                true,
            );
            b.push_text(
                Rect::new(list_clip.x + lvl_w + 8.0, y, tgt_w, 24.0),
                list_clip,
                short_target,
                12.0,
                16.0,
                theme.diamond,
                FontFamily::Mono,
                FontWeight::Regular,
                TextAlign::Left,
                false,
                true,
            );
            b.push_text(
                Rect::new(msg_x, y, msg_w, 24.0),
                list_clip,
                &entry.message,
                12.0,
                16.0,
                theme.text_primary,
                FontFamily::Mono,
                FontWeight::Regular,
                TextAlign::Left,
                false,
                true,
            );
        }
        y += 24.0;
    }

    let content_bottom = y + scroll + 14.0;
    (content_bottom - body.bottom()).max(0.0)
}

fn build_import_modal(
    b: &mut SceneBuilder<'_>,
    state: &AppState,
    layout: &DashboardLayout,
    preview: &crate::instances::ImportPreview,
) {
    let theme = b.theme;
    let win = layout.window;

    // Scrim rgba(0,0,0,.6) blocks pointer hits behind the modal
    b.push_overlay_solid(win, win, theme.modal_scrim);
    b.hit_targets.push(HitTarget {
        id: WidgetId::ModalScrim,
        rect: win,
        action: None,
        focusable: false,
        is_text_input: false,
    });

    let modal_w = 520.0_f32.min((win.width - 32.0).max(280.0));
    let modal_h = 372.0_f32.min((win.height - 32.0).max(260.0));
    let modal = Rect::new(
        (win.width - modal_w) * 0.5,
        (win.height - modal_h) * 0.5,
        modal_w,
        modal_h,
    );

    b.push_overlay_solid(modal, win, theme.outline);
    let cap = Rect::new(modal.x + 2.0, modal.y + 2.0, modal.width - 4.0, 12.0);
    let cap_lo = Rect::new(modal.x + 2.0, cap.bottom(), modal.width - 4.0, 4.0);
    let header_body = Rect::new(modal.x + 2.0, cap_lo.bottom(), modal.width - 4.0, 52.0);
    let body_rect = Rect::new(
        modal.x + 2.0,
        header_body.bottom(),
        modal.width - 4.0,
        (modal.bottom() - 2.0 - header_body.bottom()).max(100.0),
    );
    b.push_overlay_solid(cap, win, theme.grass);
    b.push_overlay_solid(cap_lo, win, theme.grass_lo);
    b.push_overlay_solid(header_body, win, theme.dirt);
    b.push_overlay_solid(body_rect, win, theme.bg_card);

    let pad = 18.0;
    let inner_w = modal.width - pad * 2.0;
    b.push_overlay_text(
        Rect::new(modal.x + pad, header_body.y + 6.0, inner_w, 22.0),
        win,
        "IMPORT PREVIEW",
        13.0,
        16.0,
        theme.text_primary,
        FontFamily::Pixel,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );
    b.push_overlay_text(
        Rect::new(modal.x + pad, header_body.y + 28.0, inner_w, 18.0),
        win,
        preview.source_dir.display().to_string(),
        12.0,
        16.0,
        theme.text_muted,
        FontFamily::Sans,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );

    let summary_y = body_rect.y + 14.0;
    let ver_hint = preview
        .detected_version_hint
        .as_deref()
        .unwrap_or("unknown");
    let opts_lbl = if preview.has_options_txt {
        "options.txt found"
    } else {
        "no options.txt"
    };
    b.push_overlay_text(
        Rect::new(modal.x + pad, summary_y, inner_w, 36.0),
        win,
        format!(
            "Detected '{}': {} world(s), {} mod(s), {} resource pack(s), {} (version {}). Source files are never modified.",
            preview.suggested_name,
            preview.world_count,
            preview.mod_count,
            preview.resourcepack_count,
            opts_lbl,
            ver_hint
        ),
        12.5,
        17.0,
        theme.text_primary,
        FontFamily::Sans,
        FontWeight::Regular,
        TextAlign::Left,
        true,
        false,
    );

    let row1 = Rect::new(modal.x + pad, summary_y + 48.0, inner_w, 64.0);
    let row2 = Rect::new(modal.x + pad, row1.bottom() + 10.0, inner_w, 64.0);

    let strategies = [
        (
            WidgetId::ImportCopyButton,
            row1,
            ImportStrategy::CopyToManagedStorage,
            "Copy into managed storage",
            "Duplicates worlds, mods and configs into launcher storage.",
        ),
        (
            WidgetId::ImportReferenceButton,
            row2,
            ImportStrategy::ReferenceInPlace,
            "Reference directory in place",
            "Keeps all files at their original location without copying.",
        ),
    ];

    for (id, rect, strat, title, desc) in strategies {
        let chosen = state.import_strategy == Some(strat);
        let inter = b.input.interaction_for(id);
        let stroke = if chosen {
            theme.grass
        } else if inter.hovered {
            theme.stone_hi
        } else {
            theme.card_inner
        };
        let fill = if chosen {
            theme.update_bg
        } else {
            theme.bg_sidebar
        };
        b.push_overlay_card(rect, win, fill, stroke);
        if inter.focused {
            b.push_focus_ring(rect, win, true);
        }
        b.push_overlay_text(
            Rect::new(rect.x + 14.0, rect.y + 10.0, rect.width - 28.0, 20.0),
            win,
            title,
            13.5,
            17.0,
            if chosen {
                theme.grass_hi
            } else {
                theme.text_primary
            },
            FontFamily::Sans,
            FontWeight::SemiBold,
            TextAlign::Left,
            false,
            true,
        );
        b.push_overlay_text(
            Rect::new(rect.x + 14.0, rect.y + 34.0, rect.width - 28.0, 18.0),
            win,
            desc,
            12.0,
            16.0,
            theme.text_muted,
            FontFamily::Sans,
            FontWeight::Regular,
            TextAlign::Left,
            false,
            true,
        );
        b.focus_order.push(id);
        b.hit_targets.push(HitTarget {
            id,
            rect,
            action: Some(AppAction::SelectImportStrategy(strat)),
            focusable: true,
            is_text_input: false,
        });
    }

    let footer_y = modal.bottom() - pad - 44.0;
    let cancel_r = Rect::new(modal.right() - pad - 210.0, footer_y, 96.0, 44.0);
    let import_r = Rect::new(modal.right() - pad - 104.0, footer_y, 104.0, 44.0);

    b.push_overlay_button(
        WidgetId::ImportModalCancelButton,
        cancel_r,
        win,
        "Cancel",
        13.0,
        ButtonStyle::Secondary,
        Some(AppAction::CancelImportPreview),
    );
    b.push_overlay_button(
        WidgetId::ImportModalConfirmButton,
        import_r,
        win,
        "Import",
        13.0,
        if state.import_strategy.is_some() {
            ButtonStyle::Primary
        } else {
            ButtonStyle::Disabled
        },
        state.import_strategy.map(AppAction::ConfirmImport),
    );
}

fn build_instance_editor_modal(
    b: &mut SceneBuilder<'_>,
    state: &AppState,
    layout: &DashboardLayout,
    editor: &InstanceEditorState,
) {
    let theme = b.theme;
    let win = layout.window;

    b.push_overlay_solid(win, win, theme.modal_scrim);
    b.hit_targets.push(HitTarget {
        id: WidgetId::ModalScrim,
        rect: win,
        action: None,
        focusable: false,
        is_text_input: false,
    });

    let modal_w = 540.0_f32.min((win.width - 32.0).max(300.0));
    let modal_h = 432.0_f32.min((win.height - 32.0).max(320.0));
    let modal = Rect::new(
        (win.width - modal_w) * 0.5,
        (win.height - modal_h) * 0.5,
        modal_w,
        modal_h,
    );

    b.push_overlay_solid(modal, win, theme.outline);
    let cap = Rect::new(modal.x + 2.0, modal.y + 2.0, modal.width - 4.0, 12.0);
    let cap_lo = Rect::new(modal.x + 2.0, cap.bottom(), modal.width - 4.0, 4.0);
    let header_body = Rect::new(modal.x + 2.0, cap_lo.bottom(), modal.width - 4.0, 52.0);
    let body_rect = Rect::new(
        modal.x + 2.0,
        header_body.bottom(),
        modal.width - 4.0,
        (modal.bottom() - 2.0 - header_body.bottom()).max(100.0),
    );
    b.push_overlay_solid(cap, win, theme.grass);
    b.push_overlay_solid(cap_lo, win, theme.grass_lo);
    b.push_overlay_solid(header_body, win, theme.dirt);
    b.push_overlay_solid(body_rect, win, theme.bg_card);

    let pad = 18.0;
    let inner_w = modal.width - pad * 2.0;
    b.push_overlay_text(
        Rect::new(modal.x + pad, header_body.y + 6.0, inner_w, 22.0),
        win,
        "INSTANCE SETTINGS",
        13.0,
        16.0,
        theme.text_primary,
        FontFamily::Pixel,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );
    b.push_overlay_text(
        Rect::new(modal.x + pad, header_body.y + 28.0, inner_w, 18.0),
        win,
        format!(
            "Minecraft {} · {}",
            editor.minecraft_version, editor.loader_label
        ),
        12.0,
        16.0,
        theme.text_muted,
        FontFamily::Sans,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );

    let mut cy = body_rect.y + 14.0;
    b.push_overlay_text(
        Rect::new(modal.x + pad, cy, inner_w, 18.0),
        win,
        "INSTANCE NAME",
        10.5,
        14.0,
        theme.text_muted,
        FontFamily::Pixel,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );
    cy += 20.0;
    b.push_text_input_for(
        WidgetId::InstanceEditNameInput,
        TextFieldId::InstanceEditorName,
        Rect::new(modal.x + pad, cy, inner_w, 42.0),
        win,
        &editor.name_input,
        "Instance name...",
        true,
    );
    cy += 52.0;

    b.push_overlay_text(
        Rect::new(modal.x + pad, cy, inner_w, 18.0),
        win,
        "JVM MEMORY ALLOCATION",
        10.5,
        14.0,
        theme.text_muted,
        FontFamily::Pixel,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );
    cy += 20.0;
    let auto_r = Rect::new(modal.x + pad, cy, 74.0, 38.0);
    let dec_r = Rect::new(auto_r.right() + 8.0, cy, 62.0, 38.0);
    let inc_r = Rect::new(modal.x + pad + inner_w - 62.0, cy, 62.0, 38.0);
    let val_r = Rect::new(
        dec_r.right() + 8.0,
        cy,
        (inc_r.x - dec_r.right() - 16.0).max(80.0),
        38.0,
    );
    b.push_overlay_button(
        WidgetId::InstanceEditMemAutoButton,
        auto_r,
        win,
        "Auto",
        12.0,
        if editor.memory_mb.is_none() {
            ButtonStyle::Primary
        } else {
            ButtonStyle::Secondary
        },
        Some(AppAction::AdjustInstanceEditorMemory(None)),
    );
    b.push_overlay_button(
        WidgetId::InstanceEditMemDecButton,
        dec_r,
        win,
        "-512",
        12.5,
        ButtonStyle::Secondary,
        Some(AppAction::AdjustInstanceEditorMemory(Some(-512))),
    );
    let mem_label = match editor.memory_mb {
        Some(mb) => format!("{mb} MB"),
        None => format!("Global ({} MB)", state.settings.default_memory_mb),
    };
    b.push_overlay_text(
        val_r,
        win,
        mem_label,
        13.0,
        17.0,
        theme.diamond,
        FontFamily::Sans,
        FontWeight::SemiBold,
        TextAlign::Center,
        false,
        true,
    );
    b.push_overlay_button(
        WidgetId::InstanceEditMemIncButton,
        inc_r,
        win,
        "+512",
        12.5,
        ButtonStyle::Secondary,
        Some(AppAction::AdjustInstanceEditorMemory(Some(512))),
    );
    cy += 48.0;

    b.push_overlay_text(
        Rect::new(modal.x + pad, cy, inner_w, 18.0),
        win,
        "JAVA RUNTIME",
        10.5,
        14.0,
        theme.text_muted,
        FontFamily::Pixel,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );
    cy += 20.0;
    let java_label = match &editor.java_executable {
        None => format!(
            "Auto (best of {} detected runtimes)",
            state.java_runtimes.len()
        ),
        Some(exe) => state
            .java_runtimes
            .iter()
            .find(|r| &r.executable == exe)
            .map(|r| {
                format!(
                    "Java {} ({}) · {}",
                    r.major_version, r.version_string, r.source_label
                )
            })
            .unwrap_or_else(|| format!("Custom: {}", exe.display())),
    };
    b.push_overlay_button(
        WidgetId::InstanceEditJavaCycleButton,
        Rect::new(modal.x + pad, cy, inner_w, 38.0),
        win,
        &java_label,
        12.0,
        ButtonStyle::Secondary,
        Some(AppAction::CycleInstanceEditorJava),
    );
    cy += 48.0;

    b.push_overlay_text(
        Rect::new(modal.x + pad, cy, inner_w, 18.0),
        win,
        "CUSTOM JVM ARGUMENTS (OPTIONAL)",
        10.5,
        14.0,
        theme.text_muted,
        FontFamily::Pixel,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );
    cy += 20.0;
    b.push_text_input_for(
        WidgetId::InstanceEditJvmArgsInput,
        TextFieldId::InstanceEditorJvmArgs,
        Rect::new(modal.x + pad, cy, inner_w, 42.0),
        win,
        &editor.jvm_args_input,
        "Inherit global or e.g. -XX:+UseG1GC",
        true,
    );

    let btn_y = modal.bottom() - 56.0;
    let cancel_r = Rect::new(modal.right() - pad - 224.0, btn_y, 96.0, 40.0);
    let save_r = Rect::new(modal.right() - pad - 120.0, btn_y, 120.0, 40.0);
    b.push_overlay_button(
        WidgetId::InstanceEditCancelButton,
        cancel_r,
        win,
        "Cancel",
        13.0,
        ButtonStyle::Secondary,
        Some(AppAction::CloseInstanceEditor),
    );
    b.push_overlay_button(
        WidgetId::InstanceEditSaveButton,
        save_r,
        win,
        "Save settings",
        13.0,
        ButtonStyle::Primary,
        Some(AppAction::SaveInstanceEditor),
    );
}

fn build_setup_wizard_modal(
    b: &mut SceneBuilder<'_>,
    state: &AppState,
    layout: &DashboardLayout,
    wizard: &SetupWizardState,
) {
    let theme = b.theme;
    let win = layout.window;

    b.push_overlay_solid(win, win, theme.modal_scrim);
    b.hit_targets.push(HitTarget {
        id: WidgetId::ModalScrim,
        rect: win,
        action: None,
        focusable: false,
        is_text_input: false,
    });

    let modal_w = 580.0_f32.min((win.width - 32.0).max(320.0));
    let item_count = 1 + wizard.java_targets.len();
    let modal_h = (224.0 + item_count as f32 * 48.0).min((win.height - 28.0).max(340.0));
    let modal = Rect::new(
        (win.width - modal_w) * 0.5,
        (win.height - modal_h) * 0.5,
        modal_w,
        modal_h,
    );

    b.push_overlay_solid(modal, win, theme.outline);
    let cap = Rect::new(modal.x + 2.0, modal.y + 2.0, modal.width - 4.0, 12.0);
    let cap_lo = Rect::new(modal.x + 2.0, cap.bottom(), modal.width - 4.0, 4.0);
    let header_body = Rect::new(modal.x + 2.0, cap_lo.bottom(), modal.width - 4.0, 52.0);
    let body_rect = Rect::new(
        modal.x + 2.0,
        header_body.bottom(),
        modal.width - 4.0,
        (modal.bottom() - 2.0 - header_body.bottom()).max(120.0),
    );
    b.push_overlay_solid(cap, win, theme.grass);
    b.push_overlay_solid(cap_lo, win, theme.grass_lo);
    b.push_overlay_solid(header_body, win, theme.dirt);
    b.push_overlay_solid(body_rect, win, theme.bg_card);

    let pad = 18.0;
    let inner_w = modal.width - pad * 2.0;
    b.push_overlay_text(
        Rect::new(modal.x + pad, header_body.y + 6.0, inner_w, 22.0),
        win,
        "HEARTH LAUNCHER SETUP",
        13.0,
        16.0,
        theme.text_primary,
        FontFamily::Pixel,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );
    b.push_overlay_text(
        Rect::new(modal.x + pad, header_body.y + 28.0, inner_w, 18.0),
        win,
        format!("Data folder: {}", state.paths.data_dir.display()),
        12.0,
        16.0,
        theme.text_muted,
        FontFamily::Sans,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );

    let mut cy = body_rect.y + 12.0;
    b.push_overlay_text(
        Rect::new(modal.x + pad, cy, inner_w, 20.0),
        win,
        &wizard.current_step,
        12.5,
        16.0,
        if wizard.running {
            theme.diamond
        } else {
            theme.text_primary
        },
        FontFamily::Sans,
        FontWeight::Regular,
        TextAlign::Left,
        false,
        true,
    );
    cy += 26.0;

    let status_badge = |status: &SetupItemStatus| -> (&str, Color) {
        match status {
            SetupItemStatus::DetectedOnPc => ("Detected (Skip)", theme.emerald),
            SetupItemStatus::Selected => ("Will Install", theme.diamond),
            SetupItemStatus::Skipped => ("Skipped", theme.text_muted),
            SetupItemStatus::Installing => ("Installing...", theme.gold),
            SetupItemStatus::Installed => ("Installed", theme.emerald),
            SetupItemStatus::Failed(_) => ("Failed (Retry)", theme.redstone),
        }
    };

    // Row 0: Official Mojang Version Manifest
    let man_row = Rect::new(modal.x + pad, cy, inner_w, 40.0);
    let (man_lbl, man_col) = status_badge(&wizard.manifest_status);
    let man_fill = if wizard.manifest_status == SetupItemStatus::Selected {
        theme.update_bg
    } else {
        theme.bg_sidebar
    };
    b.push_overlay_card(man_row, win, man_fill, theme.card_inner);
    b.push_overlay_text(
        Rect::new(man_row.x + 12.0, man_row.y, inner_w - 150.0, 40.0),
        win,
        "Official Mojang Version Manifest",
        13.0,
        17.0,
        theme.text_primary,
        FontFamily::Sans,
        FontWeight::SemiBold,
        TextAlign::Left,
        false,
        true,
    );
    b.push_overlay_text(
        Rect::new(man_row.right() - 140.0, man_row.y, 128.0, 40.0),
        win,
        man_lbl,
        12.0,
        16.0,
        man_col,
        FontFamily::Sans,
        FontWeight::SemiBold,
        TextAlign::Center,
        false,
        true,
    );
    if !wizard.running {
        b.focus_order.push(WidgetId::SetupWizardToggleManifest);
        b.hit_targets.push(HitTarget {
            id: WidgetId::SetupWizardToggleManifest,
            rect: man_row,
            action: Some(AppAction::SetupWizardToggleManifest),
            focusable: true,
            is_text_input: false,
        });
    }
    cy += 48.0;

    // Java Runtime Rows (8, 17, 21, Latest)
    for (idx, item) in wizard.java_targets.iter().enumerate() {
        let j_row = Rect::new(modal.x + pad, cy, inner_w, 40.0);
        let (badge_lbl, badge_col) = status_badge(&item.status);
        let fill = if item.status == SetupItemStatus::Selected {
            theme.update_bg
        } else {
            theme.bg_sidebar
        };
        b.push_overlay_card(j_row, win, fill, theme.card_inner);
        b.push_overlay_text(
            Rect::new(j_row.x + 12.0, j_row.y, inner_w - 150.0, 40.0),
            win,
            &item.label,
            13.0,
            17.0,
            theme.text_primary,
            FontFamily::Sans,
            FontWeight::SemiBold,
            TextAlign::Left,
            false,
            true,
        );
        b.push_overlay_text(
            Rect::new(j_row.right() - 140.0, j_row.y, 128.0, 40.0),
            win,
            badge_lbl,
            12.0,
            16.0,
            badge_col,
            FontFamily::Sans,
            FontWeight::SemiBold,
            TextAlign::Center,
            false,
            true,
        );
        if !wizard.running {
            let wid = WidgetId::SetupWizardToggleJava(idx);
            b.focus_order.push(wid);
            b.hit_targets.push(HitTarget {
                id: wid,
                rect: j_row,
                action: Some(AppAction::SetupWizardToggleJava(idx)),
                focusable: true,
                is_text_input: false,
            });
        }
        cy += 48.0;
    }

    if wizard.running && wizard.total_steps > 0 {
        let bar_bg = Rect::new(modal.x + pad, cy + 2.0, inner_w, 12.0);
        b.push_overlay_solid(bar_bg, win, theme.bg_input);
        let frac = (wizard.completed_steps as f32 / wizard.total_steps as f32).clamp(0.08, 1.0);
        b.push_overlay_solid(
            Rect::new(bar_bg.x, bar_bg.y, bar_bg.width * frac, bar_bg.height),
            win,
            theme.grass,
        );
    }

    let selected_count =
        usize::from(wizard.include_manifest && wizard.manifest_status == SetupItemStatus::Selected)
            + wizard
                .java_targets
                .iter()
                .filter(|j| j.status == SetupItemStatus::Selected)
                .count();

    let btn_y = modal.bottom() - 56.0;
    let skip_r = Rect::new(modal.right() - pad - 278.0, btn_y, 110.0, 40.0);
    let start_r = Rect::new(modal.right() - pad - 160.0, btn_y, 160.0, 40.0);

    b.push_overlay_button(
        WidgetId::SetupWizardSkipButton,
        skip_r,
        win,
        if wizard.running { "Cancel" } else { "Skip" },
        13.0,
        if wizard.running {
            ButtonStyle::Danger
        } else {
            ButtonStyle::Secondary
        },
        Some(AppAction::SkipSetupWizard),
    );
    let start_lbl = if wizard.running {
        String::from("Installing...")
    } else if selected_count == 0 {
        String::from("Finish Setup")
    } else {
        format!("Install Selected ({selected_count})")
    };
    b.push_overlay_button(
        WidgetId::SetupWizardStartButton,
        start_r,
        win,
        &start_lbl,
        13.0,
        if wizard.running {
            ButtonStyle::Disabled
        } else {
            ButtonStyle::Primary
        },
        (!wizard.running).then_some(AppAction::StartSetupWizard),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_hit_testing_and_focus_order_are_populated() {
        let state = AppState::default();
        let input = InputState::default();
        let theme = Theme::default();
        let layout = DashboardLayout::compute(
            super::super::geometry::Size::new(1080.0, 680.0),
            DashboardMode::Standard,
            PrimaryScreen::Home,
            &theme,
        );
        let perf = PerfMetrics {
            init_ms: 12.0,
            last_frame_ms: 1.5,
            render_count: 1,
            scale_factor: 1.0,
        };

        let scene = build_dashboard_scene(&state, &input, &layout, &theme, false, 0.0, perf);
        assert!(!scene.focus_order.is_empty());

        let center = Point::new(
            layout.primary_action_btn.x + layout.primary_action_btn.width * 0.5,
            layout.primary_action_btn.y + layout.primary_action_btn.height * 0.5,
        );
        let hit = scene.hit_test(center).expect("button should hit-test");
        assert_eq!(hit.id, WidgetId::PrimaryActionButton);
        assert_eq!(hit.action, Some(AppAction::PrimaryAction));
    }

    #[test]
    fn import_modal_keeps_confirm_disabled_until_strategy_is_chosen() {
        let mut state = AppState::default();
        state.active_screen = PrimaryScreen::Instances;
        state.import_preview = Some(crate::instances::ImportPreview {
            source_dir: std::path::PathBuf::from("C:/Games/MC"),
            suggested_name: String::from("MC"),
            world_count: 2,
            mod_count: 5,
            resourcepack_count: 1,
            has_options_txt: true,
            detected_version_hint: Some(String::from("1.21.4")),
            warnings: Vec::new(),
        });

        let input = InputState::default();
        let theme = Theme::default();
        let layout = DashboardLayout::compute(
            super::super::geometry::Size::new(1080.0, 680.0),
            DashboardMode::Standard,
            PrimaryScreen::Instances,
            &theme,
        );
        let perf = PerfMetrics {
            init_ms: 10.0,
            last_frame_ms: 1.0,
            render_count: 1,
            scale_factor: 1.0,
        };

        let scene = build_dashboard_scene(&state, &input, &layout, &theme, false, 0.0, perf);
        assert!(!scene.overlay_rects.is_empty());
        assert!(
            scene
                .action_for(WidgetId::ImportModalConfirmButton)
                .is_none()
        );

        state.apply(AppAction::SelectImportStrategy(
            ImportStrategy::CopyToManagedStorage,
        ));
        let scene2 = build_dashboard_scene(&state, &input, &layout, &theme, false, 0.0, perf);
        assert_eq!(
            scene2.action_for(WidgetId::ImportModalConfirmButton),
            Some(&AppAction::ConfirmImport(
                ImportStrategy::CopyToManagedStorage
            ))
        );
    }

    #[test]
    fn home_footer_includes_dev_stats_and_other_screens_do_not() {
        let mut state = AppState::default();
        state.status_message = String::from("Switched view to Home.");
        let input = InputState::default();
        let theme = Theme::default();
        let perf = PerfMetrics {
            init_ms: 100.0,
            last_frame_ms: 2.0,
            render_count: 5,
            scale_factor: 1.0,
        };

        let home_layout = DashboardLayout::compute(
            super::super::geometry::Size::new(1080.0, 680.0),
            DashboardMode::Standard,
            PrimaryScreen::Home,
            &theme,
        );
        let home_scene =
            build_dashboard_scene(&state, &input, &home_layout, &theme, false, 0.0, perf);
        assert!(
            home_scene.texts.iter().any(
                |t| t.text.contains("Init 100 ms") && t.text.contains("Switched view to Home.")
            )
        );

        state.active_screen = PrimaryScreen::Instances;
        state.status_message = String::from("Switched view to Instances.");
        let inst_layout = DashboardLayout::compute(
            super::super::geometry::Size::new(1080.0, 680.0),
            DashboardMode::Standard,
            PrimaryScreen::Instances,
            &theme,
        );
        let inst_scene =
            build_dashboard_scene(&state, &input, &inst_layout, &theme, false, 0.0, perf);
        assert!(
            !inst_scene
                .texts
                .iter()
                .any(|t| t.text.contains("Init 100 ms"))
        );
        assert!(
            inst_scene
                .texts
                .iter()
                .any(|t| t.text == "Switched view to Instances.")
        );
    }

    #[test]
    fn clicking_instance_card_selects_instance_while_buttons_win_priority() {
        let mut state = AppState::default();
        state.active_screen = PrimaryScreen::Instances;
        state.apply(AppAction::AppendInputText(String::from("FirstPack")));
        state.apply(AppAction::CreateInstance);
        let first_id = state.active_instance().unwrap().id.clone();

        state.apply(AppAction::AppendInputText(String::from("SecondPack")));
        state.apply(AppAction::CreateInstance);
        let second_id = state.active_instance().unwrap().id.clone();
        assert_ne!(first_id, second_id);

        let input = InputState::default();
        let theme = Theme::default();
        let layout = DashboardLayout::compute(
            super::super::geometry::Size::new(1080.0, 680.0),
            DashboardMode::Standard,
            PrimaryScreen::Instances,
            &theme,
        );
        let perf = PerfMetrics {
            init_ms: 10.0,
            last_frame_ms: 1.0,
            render_count: 1,
            scale_factor: 1.0,
        };
        let scene = build_dashboard_scene(&state, &input, &layout, &theme, false, 0.0, perf);

        // Card 0 (FirstPack) is inactive: clicking its left/body area selects FirstPack.
        let card0 = scene
            .hit_targets
            .iter()
            .find(|t| t.id == WidgetId::InstanceSelect(0))
            .unwrap();
        let body_click = Point::new(card0.rect.x + 24.0, card0.rect.y + 24.0);
        let hit_card = scene.hit_test(body_click).unwrap();
        assert_eq!(hit_card.id, WidgetId::InstanceSelect(0));
        assert_eq!(hit_card.action, Some(AppAction::SelectInstance(first_id)));

        // Action buttons drawn on top of card 0 still win hit-testing.
        let del0 = scene
            .hit_targets
            .iter()
            .find(|t| t.id == WidgetId::InstanceDelete(0))
            .unwrap();
        let del_hit = scene
            .hit_test(Point::new(del0.rect.x + 8.0, del0.rect.y + 8.0))
            .unwrap();
        assert_eq!(del_hit.id, WidgetId::InstanceDelete(0));
    }

    #[test]
    fn running_instance_card_shows_stop_button_and_editor_modal_renders() {
        let mut state = AppState::default();
        state.active_screen = PrimaryScreen::Instances;
        state.apply(AppAction::AppendInputText(String::from("LivePack")));
        state.apply(AppAction::CreateInstance);
        let id = state.active_instance().unwrap().id.clone();
        state.running_instances.insert(id.clone(), Some(9999));

        let input = InputState::default();
        let theme = Theme::default();
        let layout = DashboardLayout::compute(
            super::super::geometry::Size::new(1080.0, 680.0),
            DashboardMode::Standard,
            PrimaryScreen::Instances,
            &theme,
        );
        let perf = PerfMetrics {
            init_ms: 10.0,
            last_frame_ms: 1.0,
            render_count: 1,
            scale_factor: 1.0,
        };
        let scene = build_dashboard_scene(&state, &input, &layout, &theme, false, 0.0, perf);
        assert!(
            scene
                .action_for(WidgetId::InstanceStopButton(0))
                .is_some_and(|a| *a == AppAction::StopInstance(id.clone()))
        );
        assert!(scene.action_for(WidgetId::InstanceDelete(0)).is_none());

        state.apply(AppAction::OpenInstanceEditor(id));
        let modal_scene = build_dashboard_scene(&state, &input, &layout, &theme, false, 0.0, perf);
        assert!(
            modal_scene
                .action_for(WidgetId::InstanceEditSaveButton)
                .is_some()
        );
        assert!(
            modal_scene
                .action_for(WidgetId::InstanceEditNameInput)
                .is_some()
        );

        state.apply(AppAction::CloseInstanceEditor);
        state.apply(AppAction::OpenSetupWizard);
        let wizard_scene = build_dashboard_scene(&state, &input, &layout, &theme, false, 0.0, perf);
        assert!(
            wizard_scene
                .action_for(WidgetId::SetupWizardStartButton)
                .is_some()
        );
        assert!(
            wizard_scene
                .action_for(WidgetId::SetupWizardSkipButton)
                .is_some()
        );
    }
}
