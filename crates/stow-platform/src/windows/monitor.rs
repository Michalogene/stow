//! Multi-monitor, mixed-DPI positioning and PerMonitorV2 awareness helpers.

use crate::traits::{ScreenPoint, ScreenRect};
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

/// Standard Windows baseline DPI (100% scale).
pub const BASE_DPI: u32 = 96;

/// Ensures the process runs with `PerMonitorV2` DPI awareness.
/// Safe to call even if the embedded manifest has already set it.
pub fn enable_per_monitor_dpi_v2() {
    // SAFETY: Process-wide DPI context call with a documented constant handle.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// Returns the current cursor position in physical screen pixels.
pub fn cursor_pos() -> Option<ScreenPoint> {
    let mut pt = POINT::default();
    // SAFETY: `pt` is a valid out-pointer.
    unsafe { GetCursorPos(&mut pt) }
        .ok()
        .map(|()| ScreenPoint { x: pt.x, y: pt.y })
}

/// Returns `(work_area, effective_dpi)` for the monitor nearest to `pt`.
pub fn monitor_metrics_at(pt: ScreenPoint) -> (ScreenRect, u32) {
    let win_pt = POINT { x: pt.x, y: pt.y };
    // SAFETY: Win32 monitor queries with valid structs and default fallbacks.
    unsafe {
        let hmon = MonitorFromPoint(win_pt, MONITOR_DEFAULTTONEAREST);
        let mut mon_info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let work = if !hmon.is_invalid() && GetMonitorInfoW(hmon, &mut mon_info).as_bool() {
            let r = mon_info.rcWork;
            ScreenRect {
                left: r.left,
                top: r.top,
                right: r.right,
                bottom: r.bottom,
            }
        } else {
            ScreenRect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            }
        };

        let mut dpi_x = BASE_DPI;
        let mut dpi_y = BASE_DPI;
        if !hmon.is_invalid()
            && GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_err()
        {
            dpi_x = BASE_DPI;
        }
        (work, dpi_x.max(BASE_DPI))
    }
}

/// Scales a logical DIP value to physical pixels for `dpi`.
pub fn dip_to_px(dip: i32, dpi: u32) -> i32 {
    ((dip as i64 * dpi as i64) + (BASE_DPI as i64 / 2)) as i32 / BASE_DPI as i32
}

/// Computes the physical screen rectangle to summon a floating capsule near
/// `cursor`, scaled to the monitor's DPI and strictly clamped within `rcWork`.
pub fn compute_summon_rect(
    cursor: ScreenPoint,
    logical_w: i32,
    logical_h: i32,
) -> (ScreenRect, u32) {
    let (work, dpi) = monitor_metrics_at(cursor);
    let width = dip_to_px(logical_w, dpi);
    let height = dip_to_px(logical_h, dpi);
    let offset = dip_to_px(24, dpi);
    let margin = dip_to_px(10, dpi);
    let rect = clamp_summon_rect(cursor, work, width, height, offset, margin);
    (rect, dpi)
}

/// Pure positioning geometry: places a `(width x height)` window offset from
/// `cursor` (preferring right-and-slightly-above/aligned so the drop zone is
/// immediately reachable without covering the cursor), flipping when near a
/// screen edge and clamping strictly inside `work`.
pub fn clamp_summon_rect(
    cursor: ScreenPoint,
    work: ScreenRect,
    width: i32,
    height: i32,
    offset: i32,
    margin: i32,
) -> ScreenRect {
    let min_x = work.left + margin;
    let max_x = (work.right - margin - width).max(min_x);
    let min_y = work.top + margin;
    let max_y = (work.bottom - margin - height).max(min_y);

    // Prefer placing to the right of the cursor; flip left if it would overflow.
    let preferred_x = if cursor.x + offset + width <= work.right - margin {
        cursor.x + offset
    } else {
        cursor.x - offset - width
    };
    let preferred_y = cursor.y - height / 3;

    let left = preferred_x.clamp(min_x, max_x);
    let top = preferred_y.clamp(min_y, max_y);

    ScreenRect {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summon_rect_flips_and_clamps_near_bottom_right_edge() {
        let work = ScreenRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let rect = clamp_summon_rect(ScreenPoint { x: 1890, y: 1010 }, work, 300, 220, 24, 10);
        assert!(rect.right <= work.right - 10);
        assert!(rect.bottom <= work.bottom - 10);
        assert!(rect.left >= work.left + 10);
        assert!(rect.top >= work.top + 10);
        // Should have flipped to the left of the cursor
        assert!(rect.right < 1890);
    }

    #[test]
    fn summon_rect_handles_negative_secondary_monitor_coords() {
        let work = ScreenRect {
            left: -2560,
            top: 0,
            right: 0,
            bottom: 1400,
        };
        let rect = clamp_summon_rect(ScreenPoint { x: -1200, y: 700 }, work, 360, 260, 30, 12);
        assert_eq!(rect.right - rect.left, 360);
        assert_eq!(rect.bottom - rect.top, 260);
        assert!(rect.left >= work.left + 12);
        assert!(rect.right <= work.right - 12);
    }

    #[test]
    fn dip_scaling_is_accurate_across_common_dpi() {
        assert_eq!(dip_to_px(280, 96), 280);
        assert_eq!(dip_to_px(280, 144), 420);
        assert_eq!(dip_to_px(280, 192), 560);
    }
}
