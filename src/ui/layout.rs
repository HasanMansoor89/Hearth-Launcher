//! Deterministic layout computation for Standard and Compact Minecraft-themed modes (`DESIGN.md` v2).

use crate::core::{DashboardMode, PrimaryScreen};

use super::geometry::{Rect, Size};
use super::theme::Theme;

/// Computed logical rectangles for the launcher dashboard shell.
#[derive(Debug, Clone)]
pub struct DashboardLayout {
    pub window: Rect,
    pub mode: DashboardMode,
    pub screen: PrimaryScreen,
    pub titlebar: Rect,
    pub title_drag_area: Rect,
    pub btn_layout_toggle: Rect,
    pub btn_minimize: Rect,
    pub btn_maximize: Rect,
    pub btn_close: Rect,
    pub nav_container: Rect,
    pub nav_items: Vec<(PrimaryScreen, Rect)>,
    pub content_area: Rect,
    pub content_inner: Rect,
    pub hero_card: Rect,
    pub hero_cap: Rect,
    pub hero_cap_shadow: Rect,
    pub hero_body: Rect,
    pub primary_action_btn: Rect,
    pub body_region: Rect,
    pub status_bar: Rect,
}

impl DashboardLayout {
    /// Computes the full dashboard layout for a logical window size, mode, and active screen.
    pub fn compute(
        window_size: Size,
        mode: DashboardMode,
        screen: PrimaryScreen,
        theme: &Theme,
    ) -> Self {
        let width = window_size.width.max(theme.min_window_width);
        let height = window_size.height.max(theme.min_window_height);
        let window = Rect::new(0.0, 0.0, width, height);

        // Title bar (36px) with 36x30 bevel window controls (2px gap) on the right
        let titlebar = Rect::new(0.0, 0.0, width, theme.titlebar_height);
        let win_btn_w = 36.0;
        let win_btn_h = 30.0;
        let win_btn_y = (theme.titlebar_height - win_btn_h) * 0.5;
        let win_gap = 2.0;
        let right_margin = 6.0;

        let close_x = width - right_margin - win_btn_w;
        let max_x = close_x - win_gap - win_btn_w;
        let min_x = max_x - win_gap - win_btn_w;

        let toggle_w = 104.0;
        let toggle_h = 26.0;
        let toggle_x = (min_x - toggle_w - 10.0).max(160.0);
        let toggle_y = (theme.titlebar_height - toggle_h) * 0.5;

        let btn_layout_toggle = Rect::new(toggle_x, toggle_y, toggle_w, toggle_h);
        let btn_minimize = Rect::new(min_x, win_btn_y, win_btn_w, win_btn_h);
        let btn_maximize = Rect::new(max_x, win_btn_y, win_btn_w, win_btn_h);
        let btn_close = Rect::new(close_x, win_btn_y, win_btn_w, win_btn_h);
        let title_drag_area =
            Rect::new(0.0, 0.0, (toggle_x - 8.0).max(80.0), theme.titlebar_height);

        let body_top = theme.titlebar_height;
        let body_height = (height - body_top).max(100.0);

        // Sidebar: 200px in Standard, 56px icon strip in Compact
        let sidebar_w = match mode {
            DashboardMode::Standard => theme.sidebar_width,
            DashboardMode::Compact => theme.compact_sidebar_width,
        };
        let nav_container = Rect::new(0.0, body_top, sidebar_w, body_height);
        let mut nav_items = Vec::with_capacity(PrimaryScreen::ALL.len());
        let item_h = 44.0;
        let item_gap = 2.0;
        let mut y = body_top + 14.0;
        for nav_screen in PrimaryScreen::ALL {
            nav_items.push((nav_screen, Rect::new(0.0, y, sidebar_w, item_h)));
            y += item_h + item_gap;
        }

        let content_area = Rect::new(
            sidebar_w,
            body_top,
            (width - sidebar_w).max(200.0),
            body_height,
        );

        let outer_pad = theme.padding_outer;
        let gap = theme.gap_md;
        let content_inner = content_area.inset(outer_pad);

        // Hero card: 12px grass + 4px grass_lo cap + dirt body
        let cap_h = 12.0;
        let cap_shadow_h = 4.0;
        let cap_total = cap_h + cap_shadow_h;

        let is_home = screen == PrimaryScreen::Home;
        let (hero_h, primary_action_btn) = match mode {
            DashboardMode::Standard => {
                let h = if is_home { 176.0 } else { 104.0 };
                let (btn_w, btn_h) = if is_home {
                    (230.0, 68.0)
                } else {
                    (160.0, 52.0)
                };
                let dirt_top = content_inner.y + cap_total;
                let dirt_h = h - cap_total;
                let btn = Rect::new(
                    content_inner.right() - theme.padding_card - btn_w,
                    dirt_top + (dirt_h - btn_h) * 0.5,
                    btn_w,
                    btn_h,
                );
                (h, btn)
            }
            DashboardMode::Compact => {
                let h = if is_home { 206.0 } else { 148.0 };
                let btn_h = 48.0;
                let btn_w = (content_inner.width - theme.padding_card * 2.0).max(120.0);
                let btn = Rect::new(
                    content_inner.x + theme.padding_card,
                    content_inner.y + h - 14.0 - btn_h,
                    btn_w,
                    btn_h,
                );
                (h, btn)
            }
        };

        let hero_card = Rect::new(
            content_inner.x,
            content_inner.y,
            content_inner.width,
            hero_h,
        );
        let hero_cap = Rect::new(
            hero_card.x + 2.0,
            hero_card.y + 2.0,
            hero_card.width - 4.0,
            cap_h,
        );
        let hero_cap_shadow = Rect::new(
            hero_card.x + 2.0,
            hero_cap.bottom(),
            hero_card.width - 4.0,
            cap_shadow_h,
        );
        let hero_body = Rect::new(
            hero_card.x + 2.0,
            hero_cap_shadow.bottom(),
            hero_card.width - 4.0,
            (hero_card.bottom() - 2.0 - hero_cap_shadow.bottom()).max(20.0),
        );

        let status_bar_h = 26.0;
        let status_bar = Rect::new(
            content_inner.x,
            content_area.bottom() - status_bar_h - 8.0,
            content_inner.width,
            status_bar_h,
        );

        let body_y = hero_card.bottom() + gap;
        let body_bottom = (status_bar.y - 10.0).max(body_y + 100.0);
        let body_region = Rect::new(
            content_inner.x,
            body_y,
            content_inner.width,
            (body_bottom - body_y).max(100.0),
        );

        Self {
            window,
            mode,
            screen,
            titlebar,
            title_drag_area,
            btn_layout_toggle,
            btn_minimize,
            btn_maximize,
            btn_close,
            nav_container,
            nav_items,
            content_area,
            content_inner,
            hero_card,
            hero_cap,
            hero_cap_shadow,
            hero_body,
            primary_action_btn,
            body_region,
            status_bar,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_mode_collapses_sidebar_to_56px_and_stacks_play_button() {
        let theme = Theme::default();
        let layout = DashboardLayout::compute(
            Size::new(theme.min_window_width, theme.min_window_height),
            DashboardMode::Compact,
            PrimaryScreen::Home,
            &theme,
        );

        assert_eq!(layout.nav_container.width, 56.0);
        assert_eq!(layout.primary_action_btn.height, 48.0);
        assert!(layout.hero_card.bottom() <= layout.body_region.y);
        assert!(layout.body_region.bottom() <= layout.status_bar.y);
        assert!(layout.title_drag_area.right() <= layout.btn_layout_toggle.x);
        assert!(layout.btn_layout_toggle.right() <= layout.btn_minimize.x);
        assert!(layout.btn_close.right() <= layout.window.right());
    }

    #[test]
    fn standard_mode_matches_design_dimensions() {
        let theme = Theme::default();
        let home = DashboardLayout::compute(
            Size::new(1080.0, 680.0),
            DashboardMode::Standard,
            PrimaryScreen::Home,
            &theme,
        );
        assert_eq!(home.titlebar.height, 36.0);
        assert_eq!(home.nav_container.width, 200.0);
        assert_eq!(home.primary_action_btn.width, 230.0);
        assert_eq!(home.primary_action_btn.height, 68.0);

        let instances = DashboardLayout::compute(
            Size::new(1080.0, 680.0),
            DashboardMode::Standard,
            PrimaryScreen::Instances,
            &theme,
        );
        assert_eq!(instances.primary_action_btn.width, 160.0);
        assert_eq!(instances.primary_action_btn.height, 52.0);
    }
}
