//! Hardware-accelerated Direct2D + DirectWrite renderer for Stow's floating
//! Windows 11 Acrylic capsule.
//!
//! Features zero per-frame COM brush allocations (single cached solid brush +
//! UTF-16 text scratch buffer), smooth toggle & reveal animations, docked edge
//! tab rendering, drag-to-reorder insertion guide, missing-file indicators,
//! FR/EN localization, and automatic `D2DERR_RECREATE_TARGET` recovery.

use crate::ui::i18n::Strings;
use crate::ui::layout::{
    format_byte_size, HitZone, RectF, SettingsLayout, ToggleRowLayout, TuckEdge, UiLayout,
    ViewMode, CAPSULE_CORNER_RADIUS,
};
use crate::ui::theme::{StatusTone, UiPalette};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Arc;
use stow_core::actions::QuickAction;
use stow_core::config::AppConfig;
use stow_core::model::{ItemId, ItemKind, ShelfItem};
use stow_core::shake::ShakePreset;
use stow_platform::traits::{PlatformError, SystemTheme};
use stow_platform::windows::dwm::BackdropMode;
use stow_platform::windows::thumbnails::{ThumbnailImage, ThumbnailService};
use windows::core::{w, PCWSTR};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1SolidColorBrush,
    ID2D1StrokeStyle, D2D1_BITMAP_BRUSH_PROPERTIES, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    D2D1_BITMAP_PROPERTIES, D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_CUSTOM,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_LINE_JOIN_ROUND, D2D1_PRESENT_OPTIONS_NONE,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE,
    D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES, D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteFontCollection, IDWriteTextFormat,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

/// Smoothly interpolated micro-animation state (`0.0..=1.0`), driven on demand
/// and halted cleanly once settled so idle CPU stays `0.0%`.
#[derive(Debug, Clone, Copy)]
pub struct UiAnimations {
    pub reveal: f32,
    pub toggle_shake: f32,
    pub toggle_auto_hide: f32,
    pub toggle_startup: f32,
}

impl UiAnimations {
    pub fn settled_from_config(cfg: &AppConfig) -> Self {
        Self {
            reveal: 1.0,
            toggle_shake: if cfg.shake_enabled { 1.0 } else { 0.0 },
            toggle_auto_hide: if cfg.auto_hide_after_drag_out {
                1.0
            } else {
                0.0
            },
            toggle_startup: if cfg.launch_at_startup { 1.0 } else { 0.0 },
        }
    }

    /// Advances all active animations by one 16 ms frame; returns `true` if
    /// any animation is still in motion.
    pub fn step(&mut self, cfg: &AppConfig) -> bool {
        let mut active = false;
        active |= approach(&mut self.reveal, 1.0, 0.14);
        active |= approach(
            &mut self.toggle_shake,
            if cfg.shake_enabled { 1.0 } else { 0.0 },
            0.18,
        );
        active |= approach(
            &mut self.toggle_auto_hide,
            if cfg.auto_hide_after_drag_out {
                1.0
            } else {
                0.0
            },
            0.18,
        );
        active |= approach(
            &mut self.toggle_startup,
            if cfg.launch_at_startup { 1.0 } else { 0.0 },
            0.18,
        );
        active
    }
}

fn approach(val: &mut f32, target: f32, speed: f32) -> bool {
    let diff = target - *val;
    if diff.abs() <= 0.01 {
        *val = target;
        false
    } else {
        *val += diff * speed + diff.signum() * 0.02;
        if (target - *val).signum() != diff.signum() {
            *val = target;
            false
        } else {
            true
        }
    }
}

/// Snapshot of UI state consumed by [`D2dRenderer::render`].
#[derive(Debug)]
pub struct RenderFrame<'a> {
    pub theme: SystemTheme,
    pub backdrop: BackdropMode,
    pub dpi: u32,
    pub strings: &'static Strings,
    pub layout: &'a UiLayout,
    pub items: &'a [ShelfItem],
    pub missing_ids: &'a HashSet<ItemId>,
    pub config: &'a AppConfig,
    pub pinned: bool,
    pub hotkey_active: bool,
    pub recording_hotkey: bool,
    pub reorder_target: Option<usize>,
    pub hovered: HitZone,
    pub pressed: HitZone,
    pub drag_hover: bool,
    pub busy_action: Option<QuickAction>,
    pub progress_phase: f32,
    pub anim: UiAnimations,
    pub status_note: Option<(&'a str, StatusTone)>,
}

struct TextStyles {
    title: IDWriteTextFormat,
    body_medium: IDWriteTextFormat,
    body_center: IDWriteTextFormat,
    subtitle: IDWriteTextFormat,
    meta_center: IDWriteTextFormat,
    meta_left: IDWriteTextFormat,
    badge_center: IDWriteTextFormat,
    caption_center: IDWriteTextFormat,
}

/// Hardware Direct2D + DirectWrite renderer owning device-independent factories
/// and a lazily-recreated `ID2D1HwndRenderTarget` with cached solid brush and
/// bounded GPU thumbnail cache.
pub struct D2dRenderer {
    d2d_factory: ID2D1Factory,
    _dwrite_factory: IDWriteFactory,
    styles: TextStyles,
    dashed_stroke: Option<ID2D1StrokeStyle>,
    round_stroke: Option<ID2D1StrokeStyle>,
    render_target: Option<ID2D1HwndRenderTarget>,
    brush: Option<ID2D1SolidColorBrush>,
    gpu_thumbs: HashMap<PathBuf, ID2D1Bitmap>,
    text_scratch: Vec<u16>,
}

impl std::fmt::Debug for D2dRenderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("D2dRenderer")
            .field("has_render_target", &self.render_target.is_some())
            .field("gpu_thumbs", &self.gpu_thumbs.len())
            .finish()
    }
}

impl D2dRenderer {
    pub fn new() -> Result<Self, PlatformError> {
        // SAFETY: Standard single-threaded Direct2D & DirectWrite factory creation on UI STA.
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                    .map_err(|e| PlatformError::Os(format!("D2D1CreateFactory failed: {e}")))?;

            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| PlatformError::Os(format!("DWriteCreateFactory failed: {e}")))?;

            let font_family = select_ui_font_family(&dwrite_factory);
            let styles = TextStyles {
                title: make_text_format(
                    &dwrite_factory,
                    font_family,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    13.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                )?,
                body_medium: make_text_format(
                    &dwrite_factory,
                    font_family,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    12.2,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                )?,
                body_center: make_text_format(
                    &dwrite_factory,
                    font_family,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    12.3,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                )?,
                subtitle: make_text_format(
                    &dwrite_factory,
                    font_family,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    10.5,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                )?,
                meta_center: make_text_format(
                    &dwrite_factory,
                    font_family,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    11.0,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                )?,
                meta_left: make_text_format(
                    &dwrite_factory,
                    font_family,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    11.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                )?,
                badge_center: make_text_format(
                    &dwrite_factory,
                    font_family,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    9.3,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                )?,
                caption_center: make_text_format(
                    &dwrite_factory,
                    font_family,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    10.2,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                )?,
            };

            let dashed_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                dashStyle: D2D1_DASH_STYLE_CUSTOM,
                ..Default::default()
            };
            let dashed_stroke = d2d_factory
                .CreateStrokeStyle(&dashed_props, Some(&[4.0, 4.0]))
                .ok();

            let round_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                ..Default::default()
            };
            let round_stroke = d2d_factory.CreateStrokeStyle(&round_props, None).ok();

            Ok(Self {
                d2d_factory,
                _dwrite_factory: dwrite_factory,
                styles,
                dashed_stroke,
                round_stroke,
                render_target: None,
                brush: None,
                gpu_thumbs: HashMap::new(),
                text_scratch: Vec::with_capacity(128),
            })
        }
    }

    pub fn resize(&mut self, width_px: u32, height_px: u32, dpi: u32) {
        if let Some(rt) = &self.render_target {
            let size = D2D_SIZE_U {
                width: width_px.max(1),
                height: height_px.max(1),
            };
            // SAFETY: Resizing and updating DPI on our live render target.
            unsafe {
                if rt.Resize(&size).is_err() {
                    self.discard_device_resources();
                    return;
                }
                rt.SetDpi(dpi as f32, dpi as f32);
            }
        }
    }

    pub fn discard_device_resources(&mut self) {
        self.gpu_thumbs.clear();
        self.brush = None;
        self.render_target = None;
    }

    fn ensure_render_target(
        &mut self,
        hwnd: HWND,
        dpi: u32,
        backdrop: BackdropMode,
    ) -> Result<(ID2D1HwndRenderTarget, ID2D1SolidColorBrush), PlatformError> {
        let mut rc = RECT::default();
        // SAFETY: Valid owned HWND.
        unsafe {
            let _ = GetClientRect(hwnd, &mut rc);
        }
        let width_px = (rc.right - rc.left).max(1) as u32;
        let height_px = (rc.bottom - rc.top).max(1) as u32;

        if let Some(rt) = &self.render_target {
            // SAFETY: Keep pixel size synchronized with client rect.
            unsafe {
                let cur = rt.GetPixelSize();
                if (cur.width != width_px || cur.height != height_px)
                    && rt
                        .Resize(&D2D_SIZE_U {
                            width: width_px,
                            height: height_px,
                        })
                        .is_err()
                {
                    self.discard_device_resources();
                }
            }
        }

        if let (Some(rt), Some(brush)) = (&self.render_target, &self.brush) {
            // SAFETY: Keep DPI and text antialias mode synchronized.
            unsafe {
                rt.SetDpi(dpi as f32, dpi as f32);
                rt.SetTextAntialiasMode(if backdrop == BackdropMode::Acrylic {
                    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE
                } else {
                    D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE
                });
            }
            return Ok((rt.clone(), brush.clone()));
        }

        let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi as f32,
            dpiY: dpi as f32,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: D2D_SIZE_U {
                width: width_px,
                height: height_px,
            },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };

        // SAFETY: Creates hardware-accelerated `ID2D1HwndRenderTarget` and one reusable brush.
        let (rt, brush) = unsafe {
            let created = self
                .d2d_factory
                .CreateHwndRenderTarget(&rt_props, &hwnd_props)
                .map_err(|e| PlatformError::Os(format!("CreateHwndRenderTarget failed: {e}")))?;
            created.SetTextAntialiasMode(if backdrop == BackdropMode::Acrylic {
                D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE
            } else {
                D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE
            });
            let init_color = D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 1.0,
            };
            let brush = created
                .CreateSolidColorBrush(&init_color, None)
                .map_err(|e| PlatformError::Os(format!("CreateSolidColorBrush failed: {e}")))?;
            (created, brush)
        };

        self.render_target = Some(rt.clone());
        self.brush = Some(brush.clone());
        Ok((rt, brush))
    }

    fn get_or_upload_bitmap(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        path: &PathBuf,
        image: &Arc<ThumbnailImage>,
    ) -> Option<ID2D1Bitmap> {
        if let Some(existing) = self.gpu_thumbs.get(path) {
            return Some(existing.clone());
        }
        if self.gpu_thumbs.len() >= 64 {
            self.gpu_thumbs.clear();
        }
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let size = D2D_SIZE_U {
            width: image.width,
            height: image.height,
        };
        let pitch = image.width.checked_mul(4)?;
        // SAFETY: `image.bgra_premul` holds `pitch * height` premultiplied BGRA bytes.
        let bmp = unsafe {
            rt.CreateBitmap(
                size,
                Some(image.bgra_premul.as_ptr() as *const c_void),
                pitch,
                &props,
            )
            .ok()?
        };
        self.gpu_thumbs.insert(path.clone(), bmp.clone());
        Some(bmp)
    }

    pub fn render(
        &mut self,
        hwnd: HWND,
        frame: &RenderFrame<'_>,
        thumbs: &mut ThumbnailService,
    ) -> Result<(), PlatformError> {
        for attempt in 0..2 {
            let (rt, brush) = self.ensure_render_target(hwnd, frame.dpi, frame.backdrop)?;
            match self.draw_frame(&rt, &brush, frame, thumbs) {
                Ok(()) => return Ok(()),
                Err(code) if code == D2DERR_RECREATE_TARGET && attempt == 0 => {
                    tracing::info!("Direct2D device lost (D2DERR_RECREATE_TARGET); recreating");
                    self.discard_device_resources();
                }
                Err(code) => {
                    return Err(PlatformError::Os(format!(
                        "Direct2D EndDraw failed: 0x{:08X}",
                        code.0 as u32
                    )));
                }
            }
        }
        Ok(())
    }

    fn draw_frame(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        frame: &RenderFrame<'_>,
        thumbs: &mut ThumbnailService,
    ) -> Result<(), windows::core::HRESULT> {
        let palette = UiPalette::for_theme(frame.theme, frame.backdrop);
        let layout = frame.layout;
        let full_rect = RectF::new(0.0, 0.0, layout.width, layout.height);

        // Edge-tucked tab view
        if layout.tucked != TuckEdge::None {
            // SAFETY: Standard Direct2D BeginDraw..EndDraw pass.
            unsafe {
                rt.BeginDraw();
                rt.Clear(Some(&palette.clear_color));
                self.draw_edge_tab(rt, brush, frame, full_rect, &palette);
                return rt.EndDraw(None, None).map_err(|e| e.code());
            }
        }

        // Pre-resolve/upload visible thumbnails before BeginDraw.
        let mut row_bitmaps: Vec<Option<ID2D1Bitmap>> = Vec::with_capacity(layout.item_rows.len());
        for row in &layout.item_rows {
            let bmp = frame.items.get(row.item_index).and_then(|item| {
                let path = item.path.as_ref()?;
                let img = thumbs.get_or_request(path, &item.kind)?;
                self.get_or_upload_bitmap(rt, path, &img)
            });
            row_bitmaps.push(bmp);
        }

        let reveal = frame.anim.reveal.clamp(0.15, 1.0);

        // SAFETY: Standard Direct2D BeginDraw..EndDraw pass on our live render target.
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&palette.clear_color));

            // 1. Frosted capsule surface + DragOver inner halo (scaled smoothly by entrance reveal)
            let surface_rr = rounded(full_rect, CAPSULE_CORNER_RADIUS);
            set_color(brush, scale_alpha(palette.surface_tint, reveal));
            rt.FillRoundedRectangle(&surface_rr, brush);

            if frame.drag_hover {
                set_color(brush, palette.drag_glow);
                rt.FillRoundedRectangle(&surface_rr, brush);
            }

            // 2. Top-edge glass specular highlight
            set_color(brush, scale_alpha(palette.specular_top, reveal));
            rt.DrawLine(
                D2D_POINT_2F {
                    x: CAPSULE_CORNER_RADIUS + 1.0,
                    y: 1.0,
                },
                D2D_POINT_2F {
                    x: layout.width - CAPSULE_CORNER_RADIUS - 1.0,
                    y: 1.0,
                },
                brush,
                1.0,
                None,
            );

            // 3. Header
            self.draw_header(rt, brush, frame, &palette);

            // 4. Header hairline divider
            set_color(brush, palette.divider);
            rt.DrawLine(
                D2D_POINT_2F {
                    x: 12.0,
                    y: layout.header_rect.bottom - 0.5,
                },
                D2D_POINT_2F {
                    x: layout.width - 12.0,
                    y: layout.header_rect.bottom - 0.5,
                },
                brush,
                1.0,
                None,
            );

            // 5. Active view body
            match layout.view {
                ViewMode::Settings => {
                    if let Some(settings) = &layout.settings {
                        self.draw_settings_view(rt, brush, frame, settings, &palette);
                    }
                }
                ViewMode::Shelf => {
                    if let Some(drop_zone) = layout.drop_zone {
                        self.draw_empty_state(rt, brush, frame, drop_zone, &palette);
                    } else {
                        self.draw_shelf_items(rt, brush, frame, &row_bitmaps, &palette);
                        self.draw_action_bar(rt, brush, frame, &palette);
                        self.draw_footer(rt, brush, frame, &palette);
                    }
                }
            }

            // 5b. Clear hover tooltip for header icon buttons
            if !frame.drag_hover {
                self.draw_header_tooltip(rt, brush, frame, &palette);
            }

            // 6. Crisp 1 DIP capsule hairline border (or 2 DIP accent halo on DragOver)
            let border_color = if frame.drag_hover {
                palette.border_drag_hover
            } else {
                scale_alpha(palette.border, reveal)
            };
            let border_width = if frame.drag_hover { 2.0 } else { 1.0 };
            let half_stroke = border_width * 0.5;
            let border_rr = rounded(
                full_rect.inset(half_stroke, half_stroke),
                (CAPSULE_CORNER_RADIUS - half_stroke).max(0.0),
            );
            set_color(brush, border_color);
            rt.DrawRoundedRectangle(&border_rr, brush, border_width, None);

            rt.EndDraw(None, None).map_err(|e| e.code())
        }
    }

    // SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
    unsafe fn draw_edge_tab(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        frame: &RenderFrame<'_>,
        rc: RectF,
        palette: &UiPalette,
    ) {
        let rr = rounded(rc, 7.0);
        let accent = if frame.drag_hover || !frame.items.is_empty() {
            palette.brand_active
        } else if frame.config.shake_enabled {
            palette.text_secondary
        } else {
            palette.brand_paused
        };
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            set_color(brush, palette.surface_tint);
            rt.FillRoundedRectangle(&rr, brush);

            set_color(
                brush,
                if frame.drag_hover {
                    palette.border_drag_hover
                } else {
                    palette.border
                },
            );
            rt.DrawRoundedRectangle(&rounded(rc.inset(0.5, 0.5), 6.5), brush, 1.0, None);

            // Luminous vertical handle pill
            let cx = (rc.left + rc.right) * 0.5;
            let pill = RectF::new(cx - 2.0, rc.top + 18.0, cx + 2.0, rc.bottom - 34.0);
            set_color(brush, accent);
            rt.FillRoundedRectangle(&rounded(pill, 2.0), brush);

            if !frame.items.is_empty() {
                let count_str = frame.items.len().to_string();
                let count_rc = RectF::new(rc.left, rc.bottom - 28.0, rc.right, rc.bottom - 8.0);
                let fmt = self.styles.badge_center.clone();
                self.draw_text_cached(rt, brush, &count_str, &fmt, count_rc, palette.text_primary);
            }
        }
    }

    // SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
    unsafe fn draw_text_cached(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        text: &str,
        format: &IDWriteTextFormat,
        rect: RectF,
        color: D2D1_COLOR_F,
    ) {
        self.text_scratch.clear();
        self.text_scratch.extend(text.encode_utf16());
        let d2d_rect = rect.to_d2d();
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            set_color(brush, color);
            rt.DrawText(
                &self.text_scratch,
                format,
                &d2d_rect,
                brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    // SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
    unsafe fn draw_header(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        frame: &RenderFrame<'_>,
        palette: &UiPalette,
    ) {
        let layout = frame.layout;
        let s = frame.strings;
        let cy = layout.header_rect.height() * 0.5;

        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            self.draw_brand_emblem(
                rt,
                brush,
                12.0,
                cy - 8.0,
                frame.config.shake_enabled,
                palette,
            );
        }

        let title = match layout.view {
            ViewMode::Settings => s.settings_title.to_owned(),
            ViewMode::Shelf => {
                if frame.items.is_empty() {
                    if frame.config.shake_enabled {
                        "Stow".to_owned()
                    } else {
                        format!("Stow · {}", s.paused_suffix)
                    }
                } else {
                    format!("Stow · {}", frame.items.len())
                }
            }
        };
        let fmt_title = self.styles.title.clone();
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            self.draw_text_cached(
                rt,
                brush,
                &title,
                &fmt_title,
                layout.title_rect,
                palette.text_primary,
            );
        }

        // Optional Clear button or accented Undo button (after a quick action)
        if let Some(undo_rc) = layout
            .undo_btn
            .filter(|r| r.bottom <= layout.header_rect.bottom)
        {
            let zone = HitZone::UndoButton;
            let bg = if frame.pressed == zone {
                palette.icon_btn_pressed
            } else if frame.hovered == zone {
                palette.icon_btn_active
            } else {
                palette.pill_bg
            };
            let border = if frame.hovered == zone {
                palette.border_drag_hover
            } else {
                palette.pill_border
            };
            let fmt_meta = self.styles.meta_center.clone();
            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                set_color(brush, bg);
                rt.FillRoundedRectangle(&rounded(undo_rc, 6.0), brush);
                set_color(brush, border);
                rt.DrawRoundedRectangle(&rounded(undo_rc.inset(0.5, 0.5), 5.5), brush, 1.0, None);
                self.draw_text_cached(
                    rt,
                    brush,
                    s.undo_clear,
                    &fmt_meta,
                    undo_rc,
                    palette.brand_active,
                );
            }
        } else if let Some(clear_rc) = layout.clear_btn {
            let zone = HitZone::ClearButton;
            if let Some(color) = button_bg(zone, frame.hovered, frame.pressed, palette) {
                // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
                unsafe {
                    set_color(brush, color);
                    rt.FillRoundedRectangle(&rounded(clear_rc, 6.0), brush);
                }
            }
            let fg = if frame.hovered == zone {
                palette.text_primary
            } else {
                palette.text_secondary
            };
            let fmt_meta = self.styles.meta_center.clone();
            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                self.draw_text_cached(rt, brush, s.clear, &fmt_meta, clear_rc, fg);
            }
        }

        // Paste button (1-click paste screenshot/files/text from clipboard)
        if let Some(paste_rc) = layout.paste_btn {
            let zone = HitZone::PasteButton;
            if let Some(color) = button_bg(zone, frame.hovered, frame.pressed, palette) {
                // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
                unsafe {
                    set_color(brush, color);
                    rt.FillRoundedRectangle(&rounded(paste_rc, 6.0), brush);
                }
            }
            let fg = if frame.hovered == zone {
                palette.text_primary
            } else {
                palette.text_secondary
            };
            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                self.draw_paste_icon(rt, brush, paste_rc, fg);
            }
        }

        // Pin button (stays highlighted when pinned)
        if let Some(pin_rc) = layout.pin_btn {
            let zone = HitZone::PinButton;
            let bg = if frame.pinned {
                Some(if frame.pressed == zone {
                    palette.icon_btn_pressed
                } else {
                    palette.icon_btn_active
                })
            } else {
                button_bg(zone, frame.hovered, frame.pressed, palette)
            };
            if let Some(color) = bg {
                // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
                unsafe {
                    set_color(brush, color);
                    rt.FillRoundedRectangle(&rounded(pin_rc, 6.0), brush);
                }
            }
            let fg = if frame.pinned {
                palette.brand_active
            } else if frame.hovered == zone {
                palette.text_primary
            } else {
                palette.text_secondary
            };
            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                self.draw_pin_icon(rt, brush, pin_rc, frame.pinned, fg);
            }
        }

        // Settings gear / Back button
        let settings_zone = HitZone::SettingsButton;
        let settings_bg = if layout.view == ViewMode::Settings {
            Some(if frame.pressed == settings_zone {
                palette.icon_btn_pressed
            } else {
                palette.icon_btn_active
            })
        } else {
            button_bg(settings_zone, frame.hovered, frame.pressed, palette)
        };
        if let Some(color) = settings_bg {
            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                set_color(brush, color);
                rt.FillRoundedRectangle(&rounded(layout.settings_btn, 6.0), brush);
            }
        }
        let settings_fg = if layout.view == ViewMode::Settings {
            palette.brand_active
        } else if frame.hovered == settings_zone {
            palette.text_primary
        } else {
            palette.text_secondary
        };
        if layout.view == ViewMode::Settings {
            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                self.draw_back_arrow(rt, brush, layout.settings_btn, settings_fg);
            }
        } else {
            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                self.draw_gear_icon(rt, brush, layout.settings_btn, settings_fg);
            }
        }

        // Hide button
        let hide_zone = HitZone::HideButton;
        if let Some(color) = button_bg(hide_zone, frame.hovered, frame.pressed, palette) {
            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                set_color(brush, color);
                rt.FillRoundedRectangle(&rounded(layout.hide_btn, 6.0), brush);
            }
        }
        let hide_fg = if frame.hovered == hide_zone {
            palette.text_primary
        } else {
            palette.text_secondary
        };
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            self.draw_close_x(rt, brush, layout.hide_btn, 4.0, hide_fg);
        }
    }

    // SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
    unsafe fn draw_brand_emblem(
        &self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        x: f32,
        y: f32,
        shake_active: bool,
        palette: &UiPalette,
    ) {
        let accent = if shake_active {
            palette.brand_active
        } else {
            palette.brand_paused
        };
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            // Option D — Pocket Dock miniature header emblem (16x16 logical px):
            // 1. Peeking coral back file tab
            set_color(
                brush,
                if shake_active {
                    D2D1_COLOR_F {
                        r: 1.0,
                        g: 0.42,
                        b: 0.20,
                        a: 1.0,
                    }
                } else {
                    palette.text_muted
                },
            );
            rt.FillRoundedRectangle(
                &rounded(RectF::new(x + 3.0, y + 1.0, x + 13.0, y + 6.5), 1.6),
                brush,
            );
            // 2. Peeking crisp front file card
            set_color(brush, palette.text_primary);
            rt.FillRoundedRectangle(
                &rounded(RectF::new(x + 1.8, y + 3.5, x + 14.2, y + 9.5), 1.8),
                brush,
            );
            // 3. Electric-blue front pocket body
            set_color(brush, accent);
            rt.FillRoundedRectangle(
                &rounded(RectF::new(x, y + 6.8, x + 16.0, y + 15.2), 2.8),
                brush,
            );
            // 4. Subtle grip pill inside pocket
            set_color(
                brush,
                D2D1_COLOR_F {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 0.52,
                },
            );
            rt.FillRoundedRectangle(
                &rounded(RectF::new(x + 5.2, y + 11.2, x + 10.8, y + 12.6), 0.7),
                brush,
            );
        }
    }

    // SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
    unsafe fn draw_empty_state(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        frame: &RenderFrame<'_>,
        zone: RectF,
        palette: &UiPalette,
    ) {
        let s = frame.strings;
        let card_bg = if frame.drag_hover {
            palette.card_bg_hover
        } else {
            palette.card_bg
        };
        let border_col = if frame.drag_hover {
            palette.border_drag_hover
        } else {
            palette.card_border
        };

        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            set_color(brush, card_bg);
            rt.FillRoundedRectangle(&rounded(zone, 10.0), brush);

            set_color(brush, border_col);
            let stroke = if frame.drag_hover {
                None
            } else {
                self.dashed_stroke.as_ref()
            };
            rt.DrawRoundedRectangle(
                &rounded(zone.inset(0.5, 0.5), 9.5),
                brush,
                if frame.drag_hover { 1.6 } else { 1.0 },
                stroke,
            );
        }

        let cx = (zone.left + zone.right) * 0.5;
        let icon_cy = zone.top + 31.0;
        let icon_color = if frame.drag_hover {
            palette.border_drag_hover
        } else {
            palette.text_secondary
        };
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            self.draw_drop_tray_icon(rt, brush, cx, icon_cy, icon_color);
        }

        let primary_msg = if frame.drag_hover {
            s.release_to_stow
        } else {
            s.drop_prompt
        };
        let primary_rc = RectF::new(
            zone.left + 12.0,
            zone.top + 52.0,
            zone.right - 12.0,
            zone.top + 72.0,
        );
        let fmt_body = self.styles.body_center.clone();
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            self.draw_text_cached(
                rt,
                brush,
                primary_msg,
                &fmt_body,
                primary_rc,
                palette.text_primary,
            );
        }

        // Priority: Undo Clear button > transient status toast > onboarding hint pills
        if let Some(undo_rc) = frame.layout.undo_btn {
            let uzone = HitZone::UndoButton;
            let bg = if frame.pressed == uzone {
                palette.pill_bg_pressed
            } else if frame.hovered == uzone {
                palette.pill_bg_hover
            } else {
                palette.icon_btn_active
            };
            let border = if frame.hovered == uzone {
                palette.brand_active
            } else {
                palette.pill_border
            };
            let fmt_meta = self.styles.meta_center.clone();
            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                set_color(brush, bg);
                rt.FillRoundedRectangle(&rounded(undo_rc, 7.0), brush);
                set_color(brush, border);
                rt.DrawRoundedRectangle(&rounded(undo_rc.inset(0.5, 0.5), 6.5), brush, 1.0, None);
                self.draw_text_cached(
                    rt,
                    brush,
                    s.undo_clear,
                    &fmt_meta,
                    undo_rc,
                    palette.text_primary,
                );
            }
        } else if let Some((note, tone)) = frame.status_note {
            let note_rc = RectF::new(
                zone.left + 16.0,
                zone.top + 84.0,
                zone.right - 16.0,
                zone.top + 106.0,
            );
            let tone_color = status_tone_color(tone, palette);
            let fmt_cap = self.styles.caption_center.clone();
            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                self.draw_text_cached(rt, brush, note, &fmt_cap, note_rc, tone_color);
            }
        } else {
            let pill_y = zone.top + 88.0;
            let pill_h = 22.0;
            let left_pill = RectF::new(zone.left + 16.0, pill_y, cx + 22.0, pill_y + pill_h);
            let right_pill = RectF::new(cx + 28.0, pill_y, zone.right - 16.0, pill_y + pill_h);
            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                set_color(brush, palette.hint_pill_bg);
                rt.FillRoundedRectangle(&rounded(left_pill, 6.0), brush);
                rt.FillRoundedRectangle(&rounded(right_pill, 6.0), brush);
                set_color(brush, palette.hint_pill_border);
                rt.DrawRoundedRectangle(&rounded(left_pill.inset(0.5, 0.5), 5.5), brush, 1.0, None);
                rt.DrawRoundedRectangle(
                    &rounded(right_pill.inset(0.5, 0.5), 5.5),
                    brush,
                    1.0,
                    None,
                );
            }
            let fmt_cap = self.styles.caption_center.clone();
            let shake_hint = if frame.config.shake_enabled {
                s.shake_while_dragging
            } else {
                s.shake_paused_hint
            };
            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                self.draw_text_cached(
                    rt,
                    brush,
                    shake_hint,
                    &fmt_cap,
                    left_pill,
                    palette.text_muted,
                );
                self.draw_text_cached(
                    rt,
                    brush,
                    &frame.config.hotkey,
                    &fmt_cap,
                    right_pill,
                    if frame.hotkey_active {
                        palette.text_secondary
                    } else {
                        palette.text_muted
                    },
                );
            }
        }
    }

    // SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
    unsafe fn draw_shelf_items(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        frame: &RenderFrame<'_>,
        row_bitmaps: &[Option<ID2D1Bitmap>],
        palette: &UiPalette,
    ) {
        let layout = frame.layout;
        let s = frame.strings;
        let fmt_badge = self.styles.badge_center.clone();
        let fmt_body = self.styles.body_medium.clone();
        let fmt_sub = self.styles.subtitle.clone();
        let can_reorder = frame.items.len() > 1;

        for (slot, row) in layout.item_rows.iter().enumerate() {
            let Some(item) = frame.items.get(row.item_index) else {
                continue;
            };
            let is_missing = frame.missing_ids.contains(&item.id);
            let row_zone = HitZone::ItemRow(row.item_id);
            let grip_zone = HitZone::ItemGrip(row.item_id);
            let rm_zone = HitZone::ItemRemove(row.item_id);
            let is_hovered =
                frame.hovered == row_zone || frame.hovered == grip_zone || frame.hovered == rm_zone;
            let is_pressed = frame.pressed == row_zone || frame.pressed == grip_zone;

            let bg = if is_pressed {
                palette.card_bg_pressed
            } else if is_hovered {
                palette.card_bg_hover
            } else {
                palette.card_bg
            };
            let border = if is_missing {
                palette.status_warning
            } else if is_hovered {
                palette.card_border_hover
            } else {
                palette.card_border
            };

            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                set_color(brush, bg);
                rt.FillRoundedRectangle(&rounded(row.card_rect, 8.0), brush);
                set_color(brush, border);
                rt.DrawRoundedRectangle(
                    &rounded(row.card_rect.inset(0.5, 0.5), 7.5),
                    brush,
                    1.0,
                    None,
                );
            }

            // 6-dot tactile drag-to-reorder grip (subtle always if >1 item, bright on hover)
            if can_reorder || is_hovered {
                let dot_alpha = if frame.hovered == grip_zone || frame.pressed == grip_zone {
                    0.95
                } else if is_hovered {
                    0.75
                } else {
                    0.35
                };
                // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
                unsafe {
                    set_color(brush, scale_alpha(palette.grip_dot, dot_alpha));
                    let gx = row.card_rect.left + 5.0;
                    let mid_y = (row.card_rect.top + row.card_rect.bottom) * 0.5;
                    for dy in [-4.0f32, 0.0, 4.0] {
                        for dx in [0.0f32, 3.2] {
                            rt.FillEllipse(
                                &D2D1_ELLIPSE {
                                    point: D2D_POINT_2F {
                                        x: gx + dx,
                                        y: mid_y + dy,
                                    },
                                    radiusX: 0.9,
                                    radiusY: 0.9,
                                },
                                brush,
                            );
                        }
                    }
                }
            }

            // Rounded thumbnail or crisp color-coded type badge fallback
            if let Some(Some(bmp)) = row_bitmaps.get(slot) {
                // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
                unsafe {
                    draw_rounded_bitmap(rt, bmp, row.thumb_rect, 6.0);
                    set_color(brush, palette.thumb_ring);
                    rt.DrawRoundedRectangle(
                        &rounded(row.thumb_rect.inset(0.5, 0.5), 5.5),
                        brush,
                        1.0,
                        None,
                    );
                }
            } else {
                let (tag, badge_bg) = match item.kind {
                    ItemKind::Folder => ("DIR", palette.badge_dir),
                    ItemKind::Image => ("IMG", palette.badge_img),
                    ItemKind::Pdf => ("PDF", palette.badge_pdf),
                    ItemKind::TextSnippet => ("TXT", palette.badge_txt),
                    ItemKind::File => ("FILE", palette.badge_file),
                };
                // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
                unsafe {
                    set_color(brush, badge_bg);
                    rt.FillRoundedRectangle(&rounded(row.thumb_rect, 6.0), brush);
                    self.draw_text_cached(
                        rt,
                        brush,
                        tag,
                        &fmt_badge,
                        row.thumb_rect,
                        palette.text_primary,
                    );
                }
            }

            // Primary label & subtitle (highlights missing files clearly)
            let subtitle = if is_missing {
                s.missing_on_disk.to_owned()
            } else {
                item_subtitle(item, s)
            };
            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                self.draw_text_cached(
                    rt,
                    brush,
                    &item.label,
                    &fmt_body,
                    row.title_rect,
                    if is_missing {
                        palette.text_secondary
                    } else {
                        palette.text_primary
                    },
                );
                self.draw_text_cached(
                    rt,
                    brush,
                    &subtitle,
                    &fmt_sub,
                    row.subtitle_rect,
                    if is_missing {
                        palette.status_warning
                    } else {
                        palette.text_muted
                    },
                );
            }

            // Remove button
            let rm_hovered = frame.hovered == rm_zone;
            if rm_hovered {
                // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
                unsafe {
                    set_color(brush, palette.danger_hover_bg);
                    rt.FillRoundedRectangle(&rounded(row.remove_rect, 5.0), brush);
                }
            }
            let rm_fg = if rm_hovered {
                palette.danger_fg
            } else if is_hovered {
                palette.text_secondary
            } else {
                palette.text_muted
            };
            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                self.draw_close_x(rt, brush, row.remove_rect, 3.4, rm_fg);
            }
        }

        // Luminous blue insertion indicator line while reordering items
        if let Some(target_idx) = frame.reorder_target {
            if let Some(target_row) = layout
                .item_rows
                .iter()
                .find(|r| r.item_index == target_idx)
                .or_else(|| layout.item_rows.last())
            {
                let y = if target_idx <= target_row.item_index {
                    target_row.card_rect.top - 2.5
                } else {
                    target_row.card_rect.bottom + 2.5
                };
                let left = target_row.card_rect.left + 4.0;
                let right = target_row.card_rect.right - 4.0;
                // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
                unsafe {
                    set_color(brush, palette.brand_active);
                    rt.DrawLine(
                        D2D_POINT_2F { x: left, y },
                        D2D_POINT_2F { x: right, y },
                        brush,
                        2.0,
                        self.round_stroke.as_ref(),
                    );
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F { x: left, y },
                            radiusX: 3.0,
                            radiusY: 3.0,
                        },
                        brush,
                    );
                }
            }
        }

        // Floating scrollbar + position caption when > MAX_VISIBLE_ROWS
        if let (Some(track), Some(thumb)) = (layout.scrollbar_track, layout.scrollbar_thumb) {
            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                set_color(brush, palette.scrollbar_track);
                rt.FillRoundedRectangle(&rounded(track, 1.75), brush);
                set_color(brush, palette.scrollbar_thumb);
                rt.FillRoundedRectangle(&rounded(thumb, 1.75), brush);
            }
        }
        if let Some(rc) = layout.scroll_caption {
            let start = layout.scroll_offset + 1;
            let end = (layout.scroll_offset + layout.item_rows.len()).min(frame.items.len());
            let msg = format!(
                "{start}–{end} {} {} · {}",
                s.scroll_hint_of,
                frame.items.len(),
                s.scroll_hint_wheel
            );
            let fmt_cap = self.styles.caption_center.clone();
            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                self.draw_text_cached(rt, brush, &msg, &fmt_cap, rc, palette.text_muted);
            }
        }
    }

    // SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
    unsafe fn draw_action_bar(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        frame: &RenderFrame<'_>,
        palette: &UiPalette,
    ) {
        let layout = frame.layout;
        let s = frame.strings;
        if layout.action_pills.is_empty() {
            return;
        }
        let fmt_meta = self.styles.meta_center.clone();
        let fmt_left = self.styles.meta_left.clone();

        for &(action, rc) in &layout.action_pills {
            let zone = HitZone::ActionPill(action);
            let is_busy_this = frame.busy_action == Some(action);
            let is_disabled = frame.busy_action.is_some() && !is_busy_this;

            let bg = if is_busy_this {
                palette.icon_btn_active
            } else if !is_disabled && frame.pressed == zone {
                palette.pill_bg_pressed
            } else if !is_disabled && frame.hovered == zone {
                palette.pill_bg_hover
            } else {
                palette.pill_bg
            };
            let border = if is_busy_this {
                palette.brand_active
            } else if !is_disabled && frame.hovered == zone {
                palette.pill_border_hover
            } else {
                palette.pill_border
            };

            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                set_color(brush, bg);
                rt.FillRoundedRectangle(&rounded(rc, 7.0), brush);
                set_color(brush, border);
                rt.DrawRoundedRectangle(&rounded(rc.inset(0.5, 0.5), 6.5), brush, 1.0, None);
            }

            let label = if is_busy_this {
                s.working
            } else {
                s.short_action(action)
            };
            let fg = if is_disabled {
                palette.text_muted
            } else {
                palette.text_primary
            };

            if !is_busy_this && rc.width() >= 72.0 {
                let icon_cx = rc.left + 13.0;
                let icon_cy = (rc.top + rc.bottom) * 0.5;
                let text_rc = RectF::new(rc.left + 23.0, rc.top, rc.right - 5.0, rc.bottom);
                // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
                unsafe {
                    self.draw_action_mini_icon(rt, brush, action, icon_cx, icon_cy, fg);
                    self.draw_text_cached(rt, brush, label, &fmt_left, text_rc, fg);
                }
            } else {
                // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
                unsafe {
                    self.draw_text_cached(rt, brush, label, &fmt_meta, rc, fg);
                }
            }
        }

        if frame.busy_action.is_some() {
            if let Some(track) = layout.progress_bar_rect {
                let radius = track.height() * 0.5;
                let total_w = track.width();
                let seg_w = (total_w * 0.34).max(24.0);
                let t = (frame.progress_phase * std::f32::consts::TAU).cos() * -0.5 + 0.5;
                let left = track.left + (total_w - seg_w) * t;
                let bar = RectF::new(left, track.top, left + seg_w, track.bottom);
                // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
                unsafe {
                    set_color(brush, palette.progress_track);
                    rt.FillRoundedRectangle(&rounded(track, radius), brush);
                    set_color(brush, palette.progress_fill);
                    rt.FillRoundedRectangle(&rounded(bar, radius), brush);
                }
            }
        }
    }

    // SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
    unsafe fn draw_footer(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        frame: &RenderFrame<'_>,
        palette: &UiPalette,
    ) {
        let layout = frame.layout;
        let s = frame.strings;
        let fmt_title = self.styles.title.clone();
        let fmt_left = self.styles.meta_left.clone();

        if let Some(drag_rc) = layout.drag_all_pill {
            let zone = HitZone::DragAllPill;
            let bg = if frame.pressed == zone {
                palette.accent_bg_pressed
            } else if frame.hovered == zone {
                palette.accent_bg_hover
            } else {
                palette.accent_bg
            };
            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                set_color(brush, bg);
                rt.FillRoundedRectangle(&rounded(drag_rc, 8.0), brush);
            }

            if let Some((note, tone)) = frame.status_note {
                let dot_col = status_tone_color(tone, palette);
                let cy = (drag_rc.top + drag_rc.bottom) * 0.5;
                // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
                unsafe {
                    set_color(brush, dot_col);
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F {
                                x: drag_rc.left + 13.0,
                                y: cy,
                            },
                            radiusX: 3.5,
                            radiusY: 3.5,
                        },
                        brush,
                    );
                }
                let text_rc = RectF::new(
                    drag_rc.left + 22.0,
                    drag_rc.top,
                    drag_rc.right - 10.0,
                    drag_rc.bottom,
                );
                // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
                unsafe {
                    self.draw_text_cached(rt, brush, note, &fmt_title, text_rc, palette.accent_fg);
                }
            } else {
                let total_bytes: u64 = frame.items.iter().map(|i| i.byte_size).sum();
                let drag_label = if total_bytes > 0 {
                    format!(
                        "{} ({} · {}) →",
                        s.drag_stack_prefix,
                        frame.items.len(),
                        format_byte_size(total_bytes)
                    )
                } else {
                    format!("{} ({}) →", s.drag_stack_prefix, frame.items.len())
                };
                let text_rc = drag_rc.inset(12.0, 0.0);
                // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
                unsafe {
                    self.draw_text_cached(
                        rt,
                        brush,
                        &drag_label,
                        &fmt_title,
                        text_rc,
                        palette.accent_fg,
                    );
                }
            }
        }

        if let Some(copy_rc) = layout.copy_btn {
            let zone = HitZone::CopyButton;
            let bg = if frame.pressed == zone {
                palette.pill_bg_pressed
            } else if frame.hovered == zone {
                palette.pill_bg_hover
            } else {
                palette.pill_bg
            };
            let border = if frame.hovered == zone {
                palette.pill_border_hover
            } else {
                palette.pill_border
            };
            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                set_color(brush, bg);
                rt.FillRoundedRectangle(&rounded(copy_rc, 8.0), brush);
                set_color(brush, border);
                rt.DrawRoundedRectangle(&rounded(copy_rc.inset(0.5, 0.5), 7.5), brush, 1.0, None);

                let icon_cx = copy_rc.left + 15.0;
                let icon_cy = (copy_rc.top + copy_rc.bottom) * 0.5;
                self.draw_action_mini_icon(
                    rt,
                    brush,
                    QuickAction::CopyToClipboard,
                    icon_cx,
                    icon_cy,
                    palette.text_primary,
                );
                let text_rc = RectF::new(
                    copy_rc.left + 25.0,
                    copy_rc.top,
                    copy_rc.right - 5.0,
                    copy_rc.bottom,
                );
                self.draw_text_cached(rt, brush, s.copy, &fmt_left, text_rc, palette.text_primary);
            }
        }
    }

    // SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
    unsafe fn draw_settings_view(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        frame: &RenderFrame<'_>,
        settings: &SettingsLayout,
        palette: &UiPalette,
    ) {
        let s = frame.strings;

        // 1. Shake to summon toggle (smoothly animated knob)
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            self.draw_toggle_row(
                rt,
                brush,
                &settings.shake_toggle,
                HitZone::ToggleShake,
                s.shake_to_summon,
                Some(s.shake_to_summon_sub),
                frame.anim.toggle_shake,
                frame.hovered,
                frame.pressed,
                palette,
            );
        }

        // 2. Shake sensitivity segmented control
        let fmt_sub = self.styles.subtitle.clone();
        let fmt_meta = self.styles.meta_center.clone();
        let fmt_body = self.styles.body_medium.clone();
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            set_color(brush, palette.card_bg);
            rt.FillRoundedRectangle(&rounded(settings.sensitivity_card, 8.0), brush);
            set_color(brush, palette.card_border);
            rt.DrawRoundedRectangle(
                &rounded(settings.sensitivity_card.inset(0.5, 0.5), 7.5),
                brush,
                1.0,
                None,
            );
            self.draw_text_cached(
                rt,
                brush,
                s.shake_sensitivity,
                &fmt_sub,
                settings.sensitivity_label,
                palette.text_secondary,
            );
            set_color(brush, palette.segment_track);
            rt.FillRoundedRectangle(&rounded(settings.segment_track, 6.0), brush);
        }
        let active_preset = ShakePreset::from_config(&frame.config.shake);
        for (preset, rc) in settings.preset_rects {
            let zone = HitZone::ShakePresetButton(preset);
            let is_active = preset == active_preset;
            if is_active {
                // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
                unsafe {
                    set_color(brush, palette.segment_active_bg);
                    rt.FillRoundedRectangle(&rounded(rc, 5.0), brush);
                    set_color(brush, palette.segment_active_border);
                    rt.DrawRoundedRectangle(&rounded(rc.inset(0.5, 0.5), 4.5), brush, 1.0, None);
                }
            } else if frame.hovered == zone {
                // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
                unsafe {
                    set_color(brush, palette.icon_btn_hover);
                    rt.FillRoundedRectangle(&rounded(rc, 5.0), brush);
                }
            }
            let fg = if is_active || frame.hovered == zone {
                palette.text_primary
            } else {
                palette.text_muted
            };
            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                self.draw_text_cached(rt, brush, s.preset_label(preset), &fmt_meta, rc, fg);
            }
        }

        // 3. Auto-hide toggle
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            self.draw_toggle_row(
                rt,
                brush,
                &settings.auto_hide_toggle,
                HitZone::ToggleAutoHide,
                s.auto_hide,
                None,
                frame.anim.toggle_auto_hide,
                frame.hovered,
                frame.pressed,
                palette,
            );
        }

        // 4. Launch at startup toggle
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            self.draw_toggle_row(
                rt,
                brush,
                &settings.startup_toggle,
                HitZone::ToggleStartup,
                s.launch_startup,
                None,
                frame.anim.toggle_startup,
                frame.hovered,
                frame.pressed,
                palette,
            );
        }

        // 5. Interactive Global shortcut recorder + preset cycle row
        let rec_hovered = frame.hovered == HitZone::HotkeyRecord;
        let cyc_hovered = frame.hovered == HitZone::HotkeyCycle;
        let hk_bg = if frame.recording_hotkey {
            palette.icon_btn_active
        } else if rec_hovered || cyc_hovered {
            palette.card_bg_hover
        } else {
            palette.card_bg
        };
        let hk_border = if frame.recording_hotkey {
            palette.brand_active
        } else if rec_hovered || cyc_hovered {
            palette.card_border_hover
        } else {
            palette.card_border
        };
        let (hk_sub_text, hk_sub_color) = if frame.recording_hotkey {
            (s.shortcut_recording_sub, palette.brand_active)
        } else if frame.hotkey_active {
            (s.shortcut_active_sub, palette.status_success)
        } else {
            (s.shortcut_conflict_sub, palette.status_warning)
        };
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            set_color(brush, hk_bg);
            rt.FillRoundedRectangle(&rounded(settings.hotkey_card, 8.0), brush);
            set_color(brush, hk_border);
            rt.DrawRoundedRectangle(
                &rounded(settings.hotkey_card.inset(0.5, 0.5), 7.5),
                brush,
                1.0,
                None,
            );
            self.draw_text_cached(
                rt,
                brush,
                s.global_shortcut,
                &fmt_body,
                settings.hotkey_label,
                palette.text_primary,
            );
            self.draw_text_cached(
                rt,
                brush,
                hk_sub_text,
                &fmt_sub,
                settings.hotkey_sub,
                hk_sub_color,
            );

            // Shortcut badge (click to record custom keys)
            set_color(
                brush,
                if frame.recording_hotkey {
                    palette.icon_btn_active
                } else {
                    palette.pill_bg
                },
            );
            rt.FillRoundedRectangle(&rounded(settings.hotkey_badge, 6.0), brush);
            set_color(
                brush,
                if frame.recording_hotkey {
                    palette.brand_active
                } else if frame.hotkey_active {
                    palette.pill_border
                } else {
                    palette.status_warning
                },
            );
            rt.DrawRoundedRectangle(
                &rounded(settings.hotkey_badge.inset(0.5, 0.5), 5.5),
                brush,
                1.0,
                None,
            );
            let badge_text = if frame.recording_hotkey {
                s.shortcut_press_keys
            } else {
                &frame.config.hotkey
            };
            self.draw_text_cached(
                rt,
                brush,
                badge_text,
                &fmt_meta,
                settings.hotkey_badge,
                palette.text_primary,
            );

            // Cycle presets mini button
            let cyc_bg = if frame.pressed == HitZone::HotkeyCycle {
                palette.pill_bg_pressed
            } else if cyc_hovered {
                palette.pill_bg_hover
            } else {
                palette.pill_bg
            };
            set_color(brush, cyc_bg);
            rt.FillRoundedRectangle(&rounded(settings.hotkey_cycle_btn, 6.0), brush);
            set_color(
                brush,
                if cyc_hovered {
                    palette.pill_border_hover
                } else {
                    palette.pill_border
                },
            );
            rt.DrawRoundedRectangle(
                &rounded(settings.hotkey_cycle_btn.inset(0.5, 0.5), 5.5),
                brush,
                1.0,
                None,
            );
            self.draw_cycle_icon(
                rt,
                brush,
                settings.hotkey_cycle_btn,
                if cyc_hovered {
                    palette.text_primary
                } else {
                    palette.text_secondary
                },
            );
        }

        // 6. Language selector row (Auto / EN / FR)
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            set_color(brush, palette.card_bg);
            rt.FillRoundedRectangle(&rounded(settings.language_card, 8.0), brush);
            set_color(brush, palette.card_border);
            rt.DrawRoundedRectangle(
                &rounded(settings.language_card.inset(0.5, 0.5), 7.5),
                brush,
                1.0,
                None,
            );
            self.draw_text_cached(
                rt,
                brush,
                s.language_label,
                &fmt_body,
                settings.language_label,
                palette.text_primary,
            );
            set_color(brush, palette.segment_track);
            rt.FillRoundedRectangle(&rounded(settings.language_track, 6.0), brush);
        }
        for (lang, rc) in settings.language_rects {
            let zone = HitZone::LanguageButton(lang);
            let is_active = frame.config.language == lang;
            if is_active {
                // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
                unsafe {
                    set_color(brush, palette.segment_active_bg);
                    rt.FillRoundedRectangle(&rounded(rc, 5.0), brush);
                    set_color(brush, palette.segment_active_border);
                    rt.DrawRoundedRectangle(&rounded(rc.inset(0.5, 0.5), 4.5), brush, 1.0, None);
                }
            } else if frame.hovered == zone {
                // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
                unsafe {
                    set_color(brush, palette.icon_btn_hover);
                    rt.FillRoundedRectangle(&rounded(rc, 5.0), brush);
                }
            }
            let fg = if is_active || frame.hovered == zone {
                palette.text_primary
            } else {
                palette.text_muted
            };
            // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
            unsafe {
                self.draw_text_cached(rt, brush, lang.short_label(), &fmt_meta, rc, fg);
            }
        }

        // 7. Footer caption / feedback
        let fmt_cap = self.styles.caption_center.clone();
        let (caption, cap_color) = match frame.status_note {
            Some((note, tone)) => (note, status_tone_color(tone, palette)),
            None => (s.settings_footer, palette.text_muted),
        };
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            self.draw_text_cached(
                rt,
                brush,
                caption,
                &fmt_cap,
                settings.footer_caption,
                cap_color,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    // SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
    unsafe fn draw_toggle_row(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        row: &ToggleRowLayout,
        zone: HitZone,
        label: &str,
        subtitle: Option<&str>,
        anim_t: f32,
        hovered: HitZone,
        pressed: HitZone,
        palette: &UiPalette,
    ) {
        let bg = if pressed == zone {
            palette.card_bg_pressed
        } else if hovered == zone {
            palette.card_bg_hover
        } else {
            palette.card_bg
        };
        let border = if hovered == zone {
            palette.card_border_hover
        } else {
            palette.card_border
        };

        let fmt_body = self.styles.body_medium.clone();
        let fmt_sub = self.styles.subtitle.clone();
        let t = anim_t.clamp(0.0, 1.0);

        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            set_color(brush, bg);
            rt.FillRoundedRectangle(&rounded(row.row_rect, 8.0), brush);
            set_color(brush, border);
            rt.DrawRoundedRectangle(
                &rounded(row.row_rect.inset(0.5, 0.5), 7.5),
                brush,
                1.0,
                None,
            );

            self.draw_text_cached(
                rt,
                brush,
                label,
                &fmt_body,
                row.label_rect,
                palette.text_primary,
            );
            if let Some(sub) = subtitle {
                self.draw_text_cached(rt, brush, sub, &fmt_sub, row.sub_rect, palette.text_muted);
            }

            let sw = row.switch_rect;
            let radius = sw.height() * 0.5;
            set_color(
                brush,
                lerp_color(palette.toggle_off_track, palette.toggle_on_track, t),
            );
            rt.FillRoundedRectangle(&rounded(sw, radius), brush);

            let knob_r = (sw.height() - 6.0) * 0.5;
            let left_x = sw.left + 3.0 + knob_r;
            let right_x = sw.right - 3.0 - knob_r;
            let knob_x = left_x + (right_x - left_x) * t;
            let knob_y = (sw.top + sw.bottom) * 0.5;
            set_color(brush, palette.toggle_knob);
            rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: knob_x,
                        y: knob_y,
                    },
                    radiusX: knob_r,
                    radiusY: knob_r,
                },
                brush,
            );
        }
    }

    // SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
    unsafe fn draw_paste_icon(
        &self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        rc: RectF,
        color: D2D1_COLOR_F,
    ) {
        let cx = (rc.left + rc.right) * 0.5;
        let cy = (rc.top + rc.bottom) * 0.5;
        let stroke = self.round_stroke.as_ref();
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            set_color(brush, color);
            // Clipboard board
            rt.DrawRoundedRectangle(
                &rounded(RectF::new(cx - 4.5, cy - 4.0, cx + 4.5, cy + 5.2), 1.4),
                brush,
                1.25,
                stroke,
            );
            // Top clip
            rt.FillRoundedRectangle(
                &rounded(RectF::new(cx - 2.3, cy - 5.5, cx + 2.3, cy - 3.0), 0.9),
                brush,
            );
            // Downward paste arrow inside clipboard
            rt.DrawLine(
                D2D_POINT_2F { x: cx, y: cy - 1.2 },
                D2D_POINT_2F { x: cx, y: cy + 3.0 },
                brush,
                1.2,
                stroke,
            );
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx - 2.0,
                    y: cy + 1.1,
                },
                D2D_POINT_2F { x: cx, y: cy + 3.1 },
                brush,
                1.2,
                stroke,
            );
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx + 2.0,
                    y: cy + 1.1,
                },
                D2D_POINT_2F { x: cx, y: cy + 3.1 },
                brush,
                1.2,
                stroke,
            );
        }
    }

    // SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
    unsafe fn draw_pin_icon(
        &self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        rc: RectF,
        pinned: bool,
        color: D2D1_COLOR_F,
    ) {
        let cx = (rc.left + rc.right) * 0.5;
        let cy = (rc.top + rc.bottom) * 0.5;
        let stroke = self.round_stroke.as_ref();
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            set_color(brush, color);
            // Pushpin head
            let head = rounded(RectF::new(cx - 3.4, cy - 4.8, cx + 3.4, cy - 0.5), 1.4);
            if pinned {
                rt.FillRoundedRectangle(&head, brush);
            } else {
                rt.DrawRoundedRectangle(&head, brush, 1.25, stroke);
            }
            // Pin flange
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx - 4.5,
                    y: cy + 0.8,
                },
                D2D_POINT_2F {
                    x: cx + 4.5,
                    y: cy + 0.8,
                },
                brush,
                1.3,
                stroke,
            );
            // Pin needle
            rt.DrawLine(
                D2D_POINT_2F { x: cx, y: cy + 0.8 },
                D2D_POINT_2F { x: cx, y: cy + 5.2 },
                brush,
                1.35,
                stroke,
            );
        }
    }

    // SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
    unsafe fn draw_cycle_icon(
        &self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        rc: RectF,
        color: D2D1_COLOR_F,
    ) {
        let cx = (rc.left + rc.right) * 0.5;
        let cy = (rc.top + rc.bottom) * 0.5;
        let stroke = self.round_stroke.as_ref();
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            set_color(brush, color);
            rt.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: 4.0,
                    radiusY: 4.0,
                },
                brush,
                1.25,
                stroke,
            );
            // Tiny directional arrowhead on top-right
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx + 1.5,
                    y: cy - 4.5,
                },
                D2D_POINT_2F {
                    x: cx + 4.6,
                    y: cy - 3.8,
                },
                brush,
                1.3,
                stroke,
            );
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx + 4.6,
                    y: cy - 3.8,
                },
                D2D_POINT_2F {
                    x: cx + 3.8,
                    y: cy - 0.8,
                },
                brush,
                1.3,
                stroke,
            );
        }
    }

    // SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
    unsafe fn draw_action_mini_icon(
        &self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        action: QuickAction,
        cx: f32,
        cy: f32,
        color: D2D1_COLOR_F,
    ) {
        let stroke = self.round_stroke.as_ref();
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            set_color(brush, color);
            match action {
                QuickAction::CompressZip => {
                    rt.DrawRoundedRectangle(
                        &rounded(RectF::new(cx - 4.5, cy - 4.2, cx + 4.5, cy + 4.2), 1.5),
                        brush,
                        1.2,
                        stroke,
                    );
                    rt.DrawLine(
                        D2D_POINT_2F {
                            x: cx - 4.5,
                            y: cy - 1.2,
                        },
                        D2D_POINT_2F {
                            x: cx + 4.5,
                            y: cy - 1.2,
                        },
                        brush,
                        1.1,
                        stroke,
                    );
                    rt.DrawLine(
                        D2D_POINT_2F { x: cx, y: cy - 1.2 },
                        D2D_POINT_2F { x: cx, y: cy + 2.2 },
                        brush,
                        1.3,
                        stroke,
                    );
                }
                QuickAction::CompressImages => {
                    // Two inward-pointing compression arrows (><)
                    rt.DrawLine(
                        D2D_POINT_2F { x: cx - 5.0, y: cy },
                        D2D_POINT_2F { x: cx - 1.2, y: cy },
                        brush,
                        1.25,
                        stroke,
                    );
                    rt.DrawLine(
                        D2D_POINT_2F {
                            x: cx - 3.0,
                            y: cy - 2.0,
                        },
                        D2D_POINT_2F { x: cx - 1.0, y: cy },
                        brush,
                        1.25,
                        stroke,
                    );
                    rt.DrawLine(
                        D2D_POINT_2F {
                            x: cx - 3.0,
                            y: cy + 2.0,
                        },
                        D2D_POINT_2F { x: cx - 1.0, y: cy },
                        brush,
                        1.25,
                        stroke,
                    );
                    rt.DrawLine(
                        D2D_POINT_2F { x: cx + 5.0, y: cy },
                        D2D_POINT_2F { x: cx + 1.2, y: cy },
                        brush,
                        1.25,
                        stroke,
                    );
                    rt.DrawLine(
                        D2D_POINT_2F {
                            x: cx + 3.0,
                            y: cy - 2.0,
                        },
                        D2D_POINT_2F { x: cx + 1.0, y: cy },
                        brush,
                        1.25,
                        stroke,
                    );
                    rt.DrawLine(
                        D2D_POINT_2F {
                            x: cx + 3.0,
                            y: cy + 2.0,
                        },
                        D2D_POINT_2F { x: cx + 1.0, y: cy },
                        brush,
                        1.25,
                        stroke,
                    );
                }
                QuickAction::ImagesToPdf => {
                    // Crisp document page icon
                    rt.DrawRoundedRectangle(
                        &rounded(RectF::new(cx - 3.8, cy - 4.6, cx + 3.8, cy + 4.6), 1.3),
                        brush,
                        1.2,
                        stroke,
                    );
                    rt.DrawLine(
                        D2D_POINT_2F {
                            x: cx - 1.8,
                            y: cy - 1.2,
                        },
                        D2D_POINT_2F {
                            x: cx + 1.8,
                            y: cy - 1.2,
                        },
                        brush,
                        1.1,
                        stroke,
                    );
                    rt.DrawLine(
                        D2D_POINT_2F {
                            x: cx - 1.8,
                            y: cy + 1.5,
                        },
                        D2D_POINT_2F {
                            x: cx + 1.2,
                            y: cy + 1.5,
                        },
                        brush,
                        1.1,
                        stroke,
                    );
                }
                QuickAction::ConvertToWebp | QuickAction::ConvertToPng => {
                    rt.DrawRoundedRectangle(
                        &rounded(RectF::new(cx - 4.8, cy - 4.0, cx + 4.8, cy + 4.0), 1.5),
                        brush,
                        1.2,
                        stroke,
                    );
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F {
                                x: cx - 1.8,
                                y: cy - 1.4,
                            },
                            radiusX: 1.0,
                            radiusY: 1.0,
                        },
                        brush,
                    );
                    rt.DrawLine(
                        D2D_POINT_2F {
                            x: cx - 3.5,
                            y: cy + 3.0,
                        },
                        D2D_POINT_2F {
                            x: cx + 0.5,
                            y: cy - 0.5,
                        },
                        brush,
                        1.1,
                        stroke,
                    );
                    rt.DrawLine(
                        D2D_POINT_2F {
                            x: cx + 0.5,
                            y: cy - 0.5,
                        },
                        D2D_POINT_2F {
                            x: cx + 3.5,
                            y: cy + 2.6,
                        },
                        brush,
                        1.1,
                        stroke,
                    );
                }
                QuickAction::StripExif => {
                    rt.DrawLine(
                        D2D_POINT_2F { x: cx, y: cy - 4.6 },
                        D2D_POINT_2F {
                            x: cx + 4.0,
                            y: cy - 2.6,
                        },
                        brush,
                        1.25,
                        stroke,
                    );
                    rt.DrawLine(
                        D2D_POINT_2F {
                            x: cx + 4.0,
                            y: cy - 2.6,
                        },
                        D2D_POINT_2F {
                            x: cx + 3.2,
                            y: cy + 1.8,
                        },
                        brush,
                        1.25,
                        stroke,
                    );
                    rt.DrawLine(
                        D2D_POINT_2F {
                            x: cx + 3.2,
                            y: cy + 1.8,
                        },
                        D2D_POINT_2F { x: cx, y: cy + 4.6 },
                        brush,
                        1.25,
                        stroke,
                    );
                    rt.DrawLine(
                        D2D_POINT_2F { x: cx, y: cy + 4.6 },
                        D2D_POINT_2F {
                            x: cx - 3.2,
                            y: cy + 1.8,
                        },
                        brush,
                        1.25,
                        stroke,
                    );
                    rt.DrawLine(
                        D2D_POINT_2F {
                            x: cx - 3.2,
                            y: cy + 1.8,
                        },
                        D2D_POINT_2F {
                            x: cx - 4.0,
                            y: cy - 2.6,
                        },
                        brush,
                        1.25,
                        stroke,
                    );
                    rt.DrawLine(
                        D2D_POINT_2F {
                            x: cx - 4.0,
                            y: cy - 2.6,
                        },
                        D2D_POINT_2F { x: cx, y: cy - 4.6 },
                        brush,
                        1.25,
                        stroke,
                    );
                }
                QuickAction::MergePdfs => {
                    rt.DrawRoundedRectangle(
                        &rounded(RectF::new(cx - 4.5, cy - 4.4, cx + 2.0, cy + 2.4), 1.2),
                        brush,
                        1.15,
                        stroke,
                    );
                    rt.DrawRoundedRectangle(
                        &rounded(RectF::new(cx - 2.0, cy - 2.0, cx + 4.5, cy + 4.4), 1.2),
                        brush,
                        1.15,
                        stroke,
                    );
                }
                QuickAction::CopyToClipboard => {
                    rt.DrawRoundedRectangle(
                        &rounded(RectF::new(cx - 2.0, cy - 4.2, cx + 4.2, cy + 2.4), 1.2),
                        brush,
                        1.2,
                        stroke,
                    );
                    rt.DrawLine(
                        D2D_POINT_2F {
                            x: cx - 4.2,
                            y: cy - 1.5,
                        },
                        D2D_POINT_2F {
                            x: cx - 4.2,
                            y: cy + 4.2,
                        },
                        brush,
                        1.2,
                        stroke,
                    );
                    rt.DrawLine(
                        D2D_POINT_2F {
                            x: cx - 4.2,
                            y: cy + 4.2,
                        },
                        D2D_POINT_2F {
                            x: cx + 1.6,
                            y: cy + 4.2,
                        },
                        brush,
                        1.2,
                        stroke,
                    );
                }
            }
        }
    }

    // SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
    unsafe fn draw_close_x(
        &self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        rc: RectF,
        half_len: f32,
        color: D2D1_COLOR_F,
    ) {
        let cx = (rc.left + rc.right) * 0.5;
        let cy = (rc.top + rc.bottom) * 0.5;
        let stroke = self.round_stroke.as_ref();
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            set_color(brush, color);
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx - half_len,
                    y: cy - half_len,
                },
                D2D_POINT_2F {
                    x: cx + half_len,
                    y: cy + half_len,
                },
                brush,
                1.4,
                stroke,
            );
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx + half_len,
                    y: cy - half_len,
                },
                D2D_POINT_2F {
                    x: cx - half_len,
                    y: cy + half_len,
                },
                brush,
                1.4,
                stroke,
            );
        }
    }

    // SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
    unsafe fn draw_header_tooltip(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        frame: &RenderFrame<'_>,
        palette: &UiPalette,
    ) {
        let layout = frame.layout;
        let s = frame.strings;
        let (anchor, text) = match frame.hovered {
            HitZone::PasteButton => match layout.paste_btn {
                Some(rc) => (rc, s.tip_paste),
                None => return,
            },
            HitZone::PinButton => match layout.pin_btn {
                Some(rc) => (rc, if frame.pinned { s.tip_unpin } else { s.tip_pin }),
                None => return,
            },
            HitZone::SettingsButton => (
                layout.settings_btn,
                if layout.view == ViewMode::Settings {
                    s.tip_back
                } else {
                    s.tip_settings
                },
            ),
            HitZone::HideButton => (layout.hide_btn, s.tip_hide),
            HitZone::ClearButton => match layout.clear_btn {
                Some(rc) => (rc, s.tip_clear),
                None => return,
            },
            HitZone::UndoButton => match layout
                .undo_btn
                .filter(|r| r.bottom <= layout.header_rect.bottom)
            {
                Some(rc) => (rc, s.tip_undo),
                None => return,
            },
            _ => return,
        };

        // Estimate pill width from character count with comfortable padding.
        let est_w = ((text.chars().count() as f32) * 6.2 + 18.0).clamp(64.0, layout.width - 20.0);
        let tip_h = 22.0;
        let anchor_cx = (anchor.left + anchor.right) * 0.5;
        let left = (anchor_cx - est_w * 0.5).clamp(10.0, (layout.width - 10.0 - est_w).max(10.0));
        let top = layout.header_rect.bottom + 4.0;
        let tip_rc = RectF::new(left, top, left + est_w, top + tip_h);

        let bg = D2D1_COLOR_F {
            r: 0.08,
            g: 0.09,
            b: 0.13,
            a: 0.96,
        };
        let border = D2D1_COLOR_F {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 0.22,
        };
        let fg = D2D1_COLOR_F {
            r: 0.96,
            g: 0.97,
            b: 0.99,
            a: 1.0,
        };
        let _ = palette;
        let fmt = self.styles.badge_center.clone();

        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            set_color(brush, bg);
            rt.FillRoundedRectangle(&rounded(tip_rc, 6.0), brush);
            set_color(brush, border);
            rt.DrawRoundedRectangle(&rounded(tip_rc.inset(0.5, 0.5), 5.5), brush, 1.0, None);
            self.draw_text_cached(rt, brush, text, &fmt, tip_rc, fg);
        }
    }

    // SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
    unsafe fn draw_gear_icon(
        &self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        rc: RectF,
        color: D2D1_COLOR_F,
    ) {
        let cx = (rc.left + rc.right) * 0.5;
        let cy = (rc.top + rc.bottom) * 0.5;
        // Mechanical cogwheel: thick solid ring + 8 stubby connected teeth + clear axle hole.
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            set_color(brush, color);
            // Outer gear body ring (leaves a crisp hollow center hole)
            rt.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: 3.6,
                    radiusY: 3.6,
                },
                brush,
                2.0,
                None,
            );
            // 8 chunky cog teeth directly attached to the ring (no detached sun rays)
            for i in 0..8 {
                let angle = (i as f32) * std::f32::consts::FRAC_PI_4;
                let (s, c) = angle.sin_cos();
                rt.DrawLine(
                    D2D_POINT_2F {
                        x: cx + c * 4.2,
                        y: cy + s * 4.2,
                    },
                    D2D_POINT_2F {
                        x: cx + c * 6.1,
                        y: cy + s * 6.1,
                    },
                    brush,
                    2.15,
                    None,
                );
            }
        }
    }

    // SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
    unsafe fn draw_back_arrow(
        &self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        rc: RectF,
        color: D2D1_COLOR_F,
    ) {
        let cx = (rc.left + rc.right) * 0.5;
        let cy = (rc.top + rc.bottom) * 0.5;
        let stroke = self.round_stroke.as_ref();
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            set_color(brush, color);
            rt.DrawLine(
                D2D_POINT_2F { x: cx - 4.5, y: cy },
                D2D_POINT_2F { x: cx + 4.5, y: cy },
                brush,
                1.5,
                stroke,
            );
            rt.DrawLine(
                D2D_POINT_2F { x: cx - 4.5, y: cy },
                D2D_POINT_2F {
                    x: cx - 0.8,
                    y: cy - 3.6,
                },
                brush,
                1.5,
                stroke,
            );
            rt.DrawLine(
                D2D_POINT_2F { x: cx - 4.5, y: cy },
                D2D_POINT_2F {
                    x: cx - 0.8,
                    y: cy + 3.6,
                },
                brush,
                1.5,
                stroke,
            );
        }
    }

    // SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
    unsafe fn draw_drop_tray_icon(
        &self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        cx: f32,
        cy: f32,
        color: D2D1_COLOR_F,
    ) {
        let stroke = self.round_stroke.as_ref();
        // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
        unsafe {
            set_color(brush, color);
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx,
                    y: cy - 10.0,
                },
                D2D_POINT_2F { x: cx, y: cy + 2.0 },
                brush,
                1.6,
                stroke,
            );
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx - 4.0,
                    y: cy - 2.0,
                },
                D2D_POINT_2F { x: cx, y: cy + 2.2 },
                brush,
                1.6,
                stroke,
            );
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx + 4.0,
                    y: cy - 2.0,
                },
                D2D_POINT_2F { x: cx, y: cy + 2.2 },
                brush,
                1.6,
                stroke,
            );
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx - 10.0,
                    y: cy + 4.0,
                },
                D2D_POINT_2F {
                    x: cx - 10.0,
                    y: cy + 9.0,
                },
                brush,
                1.6,
                stroke,
            );
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx - 10.0,
                    y: cy + 9.0,
                },
                D2D_POINT_2F {
                    x: cx + 10.0,
                    y: cy + 9.0,
                },
                brush,
                1.6,
                stroke,
            );
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx + 10.0,
                    y: cy + 4.0,
                },
                D2D_POINT_2F {
                    x: cx + 10.0,
                    y: cy + 9.0,
                },
                brush,
                1.6,
                stroke,
            );
        }
    }
}

fn select_ui_font_family(dwrite: &IDWriteFactory) -> PCWSTR {
    // SAFETY: Querying system font collection for Windows 11 Segoe UI Variable.
    unsafe {
        let mut coll: Option<IDWriteFontCollection> = None;
        if dwrite.GetSystemFontCollection(&mut coll, false).is_ok() {
            if let Some(collection) = coll {
                let mut idx = 0u32;
                let mut exists = windows::Win32::Foundation::BOOL(0);
                if collection
                    .FindFamilyName(w!("Segoe UI Variable Text"), &mut idx, &mut exists)
                    .is_ok()
                    && exists.as_bool()
                {
                    return w!("Segoe UI Variable Text");
                }
            }
        }
    }
    w!("Segoe UI")
}

// SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
unsafe fn make_text_format(
    dwrite: &IDWriteFactory,
    family: PCWSTR,
    weight: DWRITE_FONT_WEIGHT,
    size_dip: f32,
    align: DWRITE_TEXT_ALIGNMENT,
) -> Result<IDWriteTextFormat, PlatformError> {
    // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
    let fmt = unsafe {
        dwrite.CreateTextFormat(
            family,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size_dip,
            w!(""),
        )
    }
    .map_err(|e| PlatformError::Os(format!("CreateTextFormat failed: {e}")))?;

    // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
    unsafe {
        let _ = fmt.SetTextAlignment(align);
        let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        if let Ok(ellipsis) = dwrite.CreateEllipsisTrimmingSign(&fmt) {
            let trimming = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };
            let _ = fmt.SetTrimming(&trimming, &ellipsis);
        }
    }
    Ok(fmt)
}

#[inline]
// SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
unsafe fn set_color(brush: &ID2D1SolidColorBrush, color: D2D1_COLOR_F) {
    unsafe {
        brush.SetColor(&color);
    }
}

fn scale_alpha(mut c: D2D1_COLOR_F, factor: f32) -> D2D1_COLOR_F {
    c.a = (c.a * factor).clamp(0.0, 1.0);
    c
}

fn lerp_color(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

fn rounded(rc: RectF, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: rc.to_d2d(),
        radiusX: radius,
        radiusY: radius,
    }
}

fn status_tone_color(tone: StatusTone, palette: &UiPalette) -> D2D1_COLOR_F {
    match tone {
        StatusTone::Info => palette.brand_active,
        StatusTone::Success => palette.status_success,
        StatusTone::Warning => palette.status_warning,
    }
}

// SAFETY: Caller invokes within an active STA Direct2D/DirectWrite frame with valid COM interfaces.
unsafe fn draw_rounded_bitmap(
    rt: &ID2D1HwndRenderTarget,
    bitmap: &ID2D1Bitmap,
    dst: RectF,
    radius: f32,
) {
    // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
    let src_sz = unsafe { bitmap.GetSize() };
    if src_sz.width <= 0.0 || src_sz.height <= 0.0 || dst.width() <= 0.0 || dst.height() <= 0.0 {
        return;
    }

    let props = D2D1_BITMAP_BRUSH_PROPERTIES {
        extendModeX: D2D1_EXTEND_MODE_CLAMP,
        extendModeY: D2D1_EXTEND_MODE_CLAMP,
        interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    };
    // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
    let Ok(brush) = (unsafe { rt.CreateBitmapBrush(bitmap, Some(&props), None) }) else {
        return;
    };

    let transform = Matrix3x2 {
        M11: dst.width() / src_sz.width,
        M12: 0.0,
        M21: 0.0,
        M22: dst.height() / src_sz.height,
        M31: dst.left,
        M32: dst.top,
    };
    // SAFETY: Valid Direct2D/DirectWrite COM interfaces on the UI STA thread.
    unsafe {
        brush.SetTransform(&transform);
        rt.FillRoundedRectangle(&rounded(dst, radius), &brush);
    }
}

fn button_bg(
    zone: HitZone,
    hovered: HitZone,
    pressed: HitZone,
    palette: &UiPalette,
) -> Option<D2D1_COLOR_F> {
    if pressed == zone {
        Some(palette.icon_btn_pressed)
    } else if hovered == zone {
        Some(palette.icon_btn_hover)
    } else {
        None
    }
}

fn item_subtitle(item: &ShelfItem, s: &Strings) -> String {
    let kind_label = match item.kind {
        ItemKind::Folder => s.kind_folder,
        ItemKind::Image => s.kind_image,
        ItemKind::Pdf => s.kind_pdf,
        ItemKind::TextSnippet => s.kind_text,
        ItemKind::File => s.kind_file,
    };

    let base = match item.kind {
        ItemKind::Folder => kind_label.to_owned(),
        ItemKind::TextSnippet => {
            let chars = item
                .text_content
                .as_deref()
                .map(|t| t.chars().count())
                .unwrap_or(0);
            format!("{kind_label} · {chars} {}", s.chars_unit)
        }
        _ => {
            if item.byte_size > 0 {
                format!("{kind_label} · {}", format_byte_size(item.byte_size))
            } else {
                kind_label.to_owned()
            }
        }
    };

    if item.is_temp {
        format!("{base} · {}", s.temp_tag)
    } else {
        base
    }
}
