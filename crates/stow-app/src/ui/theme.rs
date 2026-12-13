//! Minimalist high-contrast Dark & Light Direct2D color palettes adapting
//! seamlessly between Windows 11 DWM Acrylic glass and Windows 10 solid fallback.

use stow_platform::traits::SystemTheme;
use stow_platform::windows::dwm::BackdropMode;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

const fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

/// Semantic tone for transient status feedback in the capsule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusTone {
    Info,
    Success,
    Warning,
}

/// Complete Direct2D color token set for the floating capsule UI.
#[derive(Debug, Clone, Copy)]
pub struct UiPalette {
    pub clear_color: D2D1_COLOR_F,
    pub surface_tint: D2D1_COLOR_F,
    pub specular_top: D2D1_COLOR_F,
    pub border: D2D1_COLOR_F,
    pub border_drag_hover: D2D1_COLOR_F,
    pub drag_glow: D2D1_COLOR_F,
    pub divider: D2D1_COLOR_F,
    pub card_bg: D2D1_COLOR_F,
    pub card_bg_hover: D2D1_COLOR_F,
    pub card_bg_pressed: D2D1_COLOR_F,
    pub card_border: D2D1_COLOR_F,
    pub card_border_hover: D2D1_COLOR_F,
    pub thumb_ring: D2D1_COLOR_F,
    pub grip_dot: D2D1_COLOR_F,
    pub scrollbar_track: D2D1_COLOR_F,
    pub scrollbar_thumb: D2D1_COLOR_F,
    pub icon_btn_hover: D2D1_COLOR_F,
    pub icon_btn_pressed: D2D1_COLOR_F,
    pub icon_btn_active: D2D1_COLOR_F,
    pub text_primary: D2D1_COLOR_F,
    pub text_secondary: D2D1_COLOR_F,
    pub text_muted: D2D1_COLOR_F,
    pub accent_bg: D2D1_COLOR_F,
    pub accent_bg_hover: D2D1_COLOR_F,
    pub accent_bg_pressed: D2D1_COLOR_F,
    pub accent_fg: D2D1_COLOR_F,
    pub pill_bg: D2D1_COLOR_F,
    pub pill_bg_hover: D2D1_COLOR_F,
    pub pill_bg_pressed: D2D1_COLOR_F,
    pub pill_border: D2D1_COLOR_F,
    pub pill_border_hover: D2D1_COLOR_F,
    pub hint_pill_bg: D2D1_COLOR_F,
    pub hint_pill_border: D2D1_COLOR_F,
    pub brand_active: D2D1_COLOR_F,
    pub brand_paused: D2D1_COLOR_F,
    pub status_success: D2D1_COLOR_F,
    pub status_warning: D2D1_COLOR_F,
    pub progress_track: D2D1_COLOR_F,
    pub progress_fill: D2D1_COLOR_F,
    pub toggle_off_track: D2D1_COLOR_F,
    pub toggle_on_track: D2D1_COLOR_F,
    pub toggle_knob: D2D1_COLOR_F,
    pub segment_track: D2D1_COLOR_F,
    pub segment_active_bg: D2D1_COLOR_F,
    pub segment_active_border: D2D1_COLOR_F,
    pub danger_hover_bg: D2D1_COLOR_F,
    pub danger_fg: D2D1_COLOR_F,
    pub badge_dir: D2D1_COLOR_F,
    pub badge_img: D2D1_COLOR_F,
    pub badge_pdf: D2D1_COLOR_F,
    pub badge_txt: D2D1_COLOR_F,
    pub badge_file: D2D1_COLOR_F,
}

impl UiPalette {
    /// Returns the palette matching the active Windows theme and DWM backdrop mode.
    pub fn for_theme(theme: SystemTheme, backdrop: BackdropMode) -> Self {
        let is_acrylic = backdrop == BackdropMode::Acrylic;
        match theme {
            SystemTheme::Dark => Self {
                clear_color: if is_acrylic {
                    rgba(0, 0, 0, 0.0)
                } else {
                    rgba(18, 19, 24, 1.0)
                },
                surface_tint: if is_acrylic {
                    rgba(16, 17, 22, 0.72)
                } else {
                    rgba(18, 19, 24, 1.0)
                },
                specular_top: rgba(255, 255, 255, 0.18),
                border: rgba(255, 255, 255, 0.14),
                border_drag_hover: rgba(96, 165, 250, 0.96),
                drag_glow: rgba(96, 165, 250, 0.14),
                divider: rgba(255, 255, 255, 0.08),
                card_bg: rgba(255, 255, 255, 0.055),
                card_bg_hover: rgba(255, 255, 255, 0.105),
                card_bg_pressed: rgba(255, 255, 255, 0.04),
                card_border: rgba(255, 255, 255, 0.085),
                card_border_hover: rgba(255, 255, 255, 0.22),
                thumb_ring: rgba(255, 255, 255, 0.12),
                grip_dot: rgba(255, 255, 255, 0.34),
                scrollbar_track: rgba(255, 255, 255, 0.06),
                scrollbar_thumb: rgba(255, 255, 255, 0.26),
                icon_btn_hover: rgba(255, 255, 255, 0.11),
                icon_btn_pressed: rgba(255, 255, 255, 0.06),
                icon_btn_active: rgba(96, 165, 250, 0.22),
                text_primary: rgba(248, 249, 252, 0.98),
                text_secondary: rgba(188, 192, 204, 0.92),
                text_muted: rgba(134, 140, 156, 0.86),
                accent_bg: rgba(245, 246, 250, 0.96),
                accent_bg_hover: rgba(255, 255, 255, 1.0),
                accent_bg_pressed: rgba(218, 222, 232, 0.92),
                accent_fg: rgba(16, 17, 22, 1.0),
                pill_bg: rgba(255, 255, 255, 0.075),
                pill_bg_hover: rgba(255, 255, 255, 0.145),
                pill_bg_pressed: rgba(255, 255, 255, 0.05),
                pill_border: rgba(255, 255, 255, 0.12),
                pill_border_hover: rgba(255, 255, 255, 0.28),
                hint_pill_bg: rgba(255, 255, 255, 0.06),
                hint_pill_border: rgba(255, 255, 255, 0.11),
                brand_active: rgba(96, 165, 250, 1.0),
                brand_paused: rgba(245, 158, 11, 0.95),
                status_success: rgba(52, 211, 153, 0.96),
                status_warning: rgba(251, 191, 36, 0.96),
                progress_track: rgba(255, 255, 255, 0.10),
                progress_fill: rgba(96, 165, 250, 0.95),
                toggle_off_track: rgba(255, 255, 255, 0.17),
                toggle_on_track: rgba(96, 165, 250, 0.92),
                toggle_knob: rgba(255, 255, 255, 0.98),
                segment_track: rgba(0, 0, 0, 0.24),
                segment_active_bg: rgba(255, 255, 255, 0.15),
                segment_active_border: rgba(255, 255, 255, 0.24),
                danger_hover_bg: rgba(239, 68, 68, 0.22),
                danger_fg: rgba(248, 113, 113, 0.98),
                badge_dir: rgba(251, 191, 36, 0.22),
                badge_img: rgba(56, 189, 248, 0.22),
                badge_pdf: rgba(248, 113, 113, 0.22),
                badge_txt: rgba(167, 139, 250, 0.24),
                badge_file: rgba(148, 163, 184, 0.20),
            },
            SystemTheme::Light => Self {
                clear_color: if is_acrylic {
                    rgba(0, 0, 0, 0.0)
                } else {
                    rgba(248, 249, 252, 1.0)
                },
                surface_tint: if is_acrylic {
                    rgba(250, 251, 254, 0.76)
                } else {
                    rgba(248, 249, 252, 1.0)
                },
                specular_top: rgba(255, 255, 255, 0.85),
                border: rgba(15, 23, 42, 0.14),
                border_drag_hover: rgba(37, 99, 235, 0.95),
                drag_glow: rgba(37, 99, 235, 0.09),
                divider: rgba(15, 23, 42, 0.08),
                card_bg: rgba(15, 23, 42, 0.042),
                card_bg_hover: rgba(15, 23, 42, 0.085),
                card_bg_pressed: rgba(15, 23, 42, 0.12),
                card_border: rgba(15, 23, 42, 0.085),
                card_border_hover: rgba(15, 23, 42, 0.21),
                thumb_ring: rgba(15, 23, 42, 0.10),
                grip_dot: rgba(15, 23, 42, 0.30),
                scrollbar_track: rgba(15, 23, 42, 0.06),
                scrollbar_thumb: rgba(15, 23, 42, 0.26),
                icon_btn_hover: rgba(15, 23, 42, 0.08),
                icon_btn_pressed: rgba(15, 23, 42, 0.13),
                icon_btn_active: rgba(37, 99, 235, 0.14),
                text_primary: rgba(18, 20, 26, 0.98),
                text_secondary: rgba(68, 75, 92, 0.92),
                text_muted: rgba(108, 116, 134, 0.88),
                accent_bg: rgba(20, 22, 28, 0.95),
                accent_bg_hover: rgba(38, 41, 50, 0.98),
                accent_bg_pressed: rgba(10, 12, 16, 1.0),
                accent_fg: rgba(250, 250, 252, 1.0),
                pill_bg: rgba(15, 23, 42, 0.055),
                pill_bg_hover: rgba(15, 23, 42, 0.105),
                pill_bg_pressed: rgba(15, 23, 42, 0.145),
                pill_border: rgba(15, 23, 42, 0.12),
                pill_border_hover: rgba(15, 23, 42, 0.25),
                hint_pill_bg: rgba(15, 23, 42, 0.045),
                hint_pill_border: rgba(15, 23, 42, 0.10),
                brand_active: rgba(37, 99, 235, 1.0),
                brand_paused: rgba(217, 119, 6, 0.95),
                status_success: rgba(5, 150, 105, 0.96),
                status_warning: rgba(217, 119, 6, 0.96),
                progress_track: rgba(15, 23, 42, 0.10),
                progress_fill: rgba(37, 99, 235, 0.95),
                toggle_off_track: rgba(15, 23, 42, 0.20),
                toggle_on_track: rgba(37, 99, 235, 0.92),
                toggle_knob: rgba(255, 255, 255, 0.98),
                segment_track: rgba(15, 23, 42, 0.06),
                segment_active_bg: rgba(255, 255, 255, 0.94),
                segment_active_border: rgba(15, 23, 42, 0.15),
                danger_hover_bg: rgba(220, 38, 38, 0.13),
                danger_fg: rgba(220, 38, 38, 0.96),
                badge_dir: rgba(217, 119, 6, 0.15),
                badge_img: rgba(2, 132, 199, 0.15),
                badge_pdf: rgba(220, 38, 38, 0.14),
                badge_txt: rgba(124, 58, 237, 0.14),
                badge_file: rgba(71, 85, 105, 0.14),
            },
        }
    }
}
