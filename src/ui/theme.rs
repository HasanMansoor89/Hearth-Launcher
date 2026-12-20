//! Centralized Minecraft-themed dark UI tokens (`DESIGN.md` v2, FR-10).

use super::geometry::Color;

/// Design tokens shared across layout, widgets, and renderer.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    // Surfaces
    pub bg_canvas: Color,
    pub bg_titlebar: Color,
    pub bg_sidebar: Color,
    pub bg_sidebar_active: Color,
    pub bg_card: Color,
    pub card_inner: Color,
    pub outline: Color,
    pub bg_input: Color,
    pub input_inset: Color,
    pub chip_bg: Color,

    // Typography colors
    pub text_primary: Color,
    pub text_muted: Color,
    pub text_placeholder: Color,
    pub text_on_grass: Color,
    pub text_on_danger: Color,

    // Minecraft block palette
    pub grass: Color,
    pub grass_hover: Color,
    pub grass_hi: Color,
    pub grass_lo: Color,

    pub dirt: Color,

    pub stone: Color,
    pub stone_hover: Color,
    pub stone_hi: Color,
    pub stone_lo: Color,

    pub diamond: Color,
    pub emerald: Color,
    pub gold: Color,

    pub redstone: Color,
    pub redstone_hover: Color,
    pub redstone_hi: Color,
    pub redstone_lo: Color,

    pub lapis: Color,
    pub lapis_hi: Color,
    pub lapis_lo: Color,

    pub oak: Color,
    pub oak_hi: Color,
    pub oak_lo: Color,

    pub iron: Color,
    pub iron_hi: Color,
    pub iron_lo: Color,

    pub gold_hi: Color,
    pub gold_lo: Color,

    // Interactive & banner states
    pub disabled_fill: Color,
    pub disabled_text: Color,
    pub warn_bg: Color,
    pub update_bg: Color,
    pub modal_scrim: Color,

    // Pixel avatar
    pub avatar_skin: Color,
    pub avatar_eyes: Color,

    // Layout & spacing (logical pixels)
    pub titlebar_height: f32,
    pub sidebar_width: f32,
    pub compact_sidebar_width: f32,
    pub padding_outer: f32,
    pub padding_card: f32,
    pub gap_sm: f32,
    pub gap_md: f32,
    pub min_window_width: f32,
    pub min_window_height: f32,
}

impl Default for Theme {
    fn default() -> Self {
        Self::minecraft_dark()
    }
}

impl Theme {
    /// Minecraft-inspired dark gaming palette (`DESIGN.md` v2).
    pub const fn minecraft_dark() -> Self {
        Self {
            bg_canvas: Color::rgb(0x18, 0x18, 0x18),
            bg_titlebar: Color::rgb(0x0f, 0x0f, 0x0f),
            bg_sidebar: Color::rgb(0x2b, 0x2b, 0x2b),
            bg_sidebar_active: Color::rgb(0x3c, 0x3c, 0x3c),
            bg_card: Color::rgb(0x26, 0x26, 0x26),
            card_inner: Color::rgb(0x3a, 0x3a, 0x3a),
            outline: Color::rgb(0x0e, 0x0e, 0x0e),
            bg_input: Color::rgb(0x11, 0x11, 0x11),
            input_inset: Color::rgb(0x07, 0x07, 0x07),
            chip_bg: Color::rgb(0x1a, 0x1a, 0x1a),

            text_primary: Color::rgb(0xed, 0xed, 0xed),
            text_muted: Color::rgb(0xa9, 0xa9, 0xa9),
            text_placeholder: Color::rgb(0x8d, 0x8d, 0x8d),
            text_on_grass: Color::rgb(0x0d, 0x25, 0x04),
            text_on_danger: Color::rgb(0xff, 0xff, 0xff),

            grass: Color::rgb(0x6d, 0xb3, 0x3f),
            grass_hover: Color::rgb(0x7c, 0xc5, 0x4c),
            grass_hi: Color::rgb(0xa5, 0xe0, 0x6b),
            grass_lo: Color::rgb(0x3f, 0x7a, 0x22),

            dirt: Color::rgb(0x3b, 0x2a, 0x1d),

            stone: Color::rgb(0x5a, 0x5a, 0x5a),
            stone_hover: Color::rgb(0x6a, 0x6a, 0x6a),
            stone_hi: Color::rgb(0x8b, 0x8b, 0x8b),
            stone_lo: Color::rgb(0x37, 0x37, 0x37),

            diamond: Color::rgb(0x4a, 0xed, 0xd9),
            emerald: Color::rgb(0x17, 0xdd, 0x62),
            gold: Color::rgb(0xfc, 0xee, 0x4b),

            redstone: Color::rgb(0xa0, 0x2a, 0x2a),
            redstone_hover: Color::rgb(0xb8, 0x3a, 0x3a),
            redstone_hi: Color::rgb(0xcf, 0x59, 0x59),
            redstone_lo: Color::rgb(0x64, 0x17, 0x17),

            lapis: Color::rgb(0x34, 0x5e, 0xc3),
            lapis_hi: Color::rgb(0x5b, 0x84, 0xe2),
            lapis_lo: Color::rgb(0x1f, 0x3b, 0x80),

            oak: Color::rgb(0x9c, 0x71, 0x3c),
            oak_hi: Color::rgb(0xc2, 0x93, 0x56),
            oak_lo: Color::rgb(0x66, 0x47, 0x24),

            iron: Color::rgb(0xb8, 0xb8, 0xb8),
            iron_hi: Color::rgb(0xe0, 0xe0, 0xe0),
            iron_lo: Color::rgb(0x78, 0x78, 0x78),

            gold_hi: Color::rgb(0xff, 0xf6, 0x8f),
            gold_lo: Color::rgb(0xa8, 0x97, 0x1b),

            disabled_fill: Color::rgb(0x3a, 0x3a, 0x3a),
            disabled_text: Color::rgb(0x7a, 0x7a, 0x7a),
            warn_bg: Color::rgb(0x2e, 0x2a, 0x10),
            update_bg: Color::rgb(0x10, 0x26, 0x0c),
            modal_scrim: Color::rgba(0, 0, 0, 153),

            avatar_skin: Color::rgb(0xc6, 0x8b, 0x59),
            avatar_eyes: Color::rgb(0x2a, 0x1a, 0x3a),

            titlebar_height: 36.0,
            sidebar_width: 200.0,
            compact_sidebar_width: 56.0,
            padding_outer: 20.0,
            padding_card: 18.0,
            gap_sm: 10.0,
            gap_md: 14.0,
            min_window_width: 560.0,
            min_window_height: 440.0,
        }
    }
}
