//! Focus-safe Win32 floating shelf application powered by hardware Direct2D +
//! DirectWrite + Windows 11 DWM Acrylic, asynchronous WIC/Shell thumbnails,
//! clipboard paste, drag-to-reorder, smooth micro-animations, screen-edge tuck,
//! quick open/context menu, missing-file detection, Undo Clear, live custom
//! hotkey recorder, FR/EN localization, System Tray, Startup integration, and
//! Named Pipe IPC.

use crate::ui::i18n::{resolve_strings, Strings};
use crate::ui::layout::{
    HitZone, TuckEdge, UiLayout, ViewMode, EDGE_TAB_HEIGHT, EDGE_TAB_WIDTH, LOGICAL_WIDTH,
    MAX_VISIBLE_ROWS,
};
use crate::ui::renderer::{D2dRenderer, RenderFrame, UiAnimations};
use crate::ui::theme::StatusTone;
use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::c_void;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use stow_actions::worker::{ActionEvent, ActionWorker};
use stow_core::actions::{available_actions, QuickAction};
use stow_core::config::{next_hotkey_preset, AppConfig};
use stow_core::ipc::IpcCommand;
use stow_core::model::{ItemId, ItemKind, ShelfItem, ShelfState};
use stow_core::temp::TempWorkspace;
use stow_platform::traits::{DragOutOutcome, DragPayload, PlatformError, ScreenPoint, SystemTheme};
use stow_platform::windows::clipboard;
use stow_platform::windows::dnd_source::{start_drag_out, DragGhostBitmap};
use stow_platform::windows::dnd_target::{DropTargetEvent, DropTargetGuard};
use stow_platform::windows::dwm::{
    apply_theme_attributes, configure_capsule_surface, trim_idle_working_set, BackdropMode,
};
use stow_platform::windows::hotkey::{poll_pressed_hotkey_combo, GlobalHotkey, HotkeyPollResult};
use stow_platform::windows::ipc_pipe::{IpcPipeServer, SingleInstanceGuard};
use stow_platform::windows::monitor::{
    compute_summon_rect, cursor_pos, dip_to_px, enable_per_monitor_dpi_v2, monitor_metrics_at,
    BASE_DPI,
};
use stow_platform::windows::raw_input::RawInputListener;
use stow_platform::windows::shell_ops::{
    self, detect_system_is_french, ItemContextAction, ItemContextLabels,
};
use stow_platform::windows::startup;
use stow_platform::windows::theme::{detect_system_theme, is_theme_setting_change};
use stow_platform::windows::thumbnails::ThumbnailService;
use stow_platform::windows::tray::{taskbar_created_message, TrayCommand, TrayIcon, TrayMenuState};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowRect, IsWindowVisible, KillTimer, LoadCursorW, PostMessageW,
    PostQuitMessage, RegisterClassW, SetCursor, SetTimer, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, TranslateMessage, CREATESTRUCTW, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA,
    HCURSOR, HWND_TOPMOST, IDC_ARROW, IDC_HAND, IDC_SIZEALL, MA_NOACTIVATE, MSG, SM_CXDRAG,
    SM_CYDRAG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE,
    WM_APP, WM_CAPTURECHANGED, WM_CONTEXTMENU, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_HOTKEY,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_SETTINGCHANGE, WM_SIZE,
    WM_TIMER, WNDCLASSW, WS_CLIPCHILDREN, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};

const CLASS_NAME: windows::core::PCWSTR = w!("StowFloatingShelfWnd");
const WM_APP_SUMMON_AT_CURSOR: u32 = WM_APP + 1;
const WM_APP_TRAY_ICON: u32 = WM_APP + 2;
const WM_APP_ACTION_EVENT: u32 = WM_APP + 3;
const WM_APP_IPC_READY: u32 = WM_APP + 4;
const WM_APP_THUMBNAIL_READY: u32 = WM_APP + 5;
const GLOBAL_HOTKEY_ID: i32 = 1;

const ANIM_TIMER_ID: usize = 1;
const ANIM_TIMER_MS: u32 = 16;
const TOAST_TIMER_ID: usize = 2;
const TOAST_DURATION_MS: u32 = 3400;
const HOTKEY_RECORD_TIMER_ID: usize = 3;
const HOTKEY_RECORD_POLL_MS: u32 = 30;
const HOTKEY_RECORD_MAX_TICKS: u32 = 260; // ~7.8 seconds timeout
const UNDO_TIMER_ID: usize = 4;
const UNDO_DURATION_MS: u32 = 9000;

/// Cached `TaskbarCreated` broadcast message ID (read lock-free in `shelf_wndproc`).
static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);

#[derive(Debug, Clone, Copy)]
enum PointerAction {
    WindowMove {
        start_cursor: ScreenPoint,
        start_win_x: i32,
        start_win_y: i32,
    },
    PendingDragOut {
        start_client: (i32, i32),
        item_id: Option<ItemId>, // None = entire stack
    },
    ReorderItem {
        from_index: usize,
        target_index: usize,
    },
}

struct Cursors {
    arrow: HCURSOR,
    hand: HCURSOR,
    move_all: HCURSOR,
}

struct AppState {
    hwnd: HWND,
    dpi: u32,
    theme: SystemTheme,
    backdrop: BackdropMode,
    system_is_french: bool,
    cursors: Cursors,
    config_path: PathBuf,
    temp_dir: PathBuf,
    config: AppConfig,
    shelf: ShelfState,
    missing_ids: HashSet<ItemId>,
    undo_buffer: Option<Vec<ShelfItem>>,
    view: ViewMode,
    pinned: bool,
    tucked: TuckEdge,
    scroll_offset: usize,
    hovered_zone: HitZone,
    pressed_zone: HitZone,
    tracking_mouse_leave: bool,
    drag_hover: bool,
    busy_action: Option<QuickAction>,
    progress_phase: f32,
    anim: UiAnimations,
    anim_timer_running: bool,
    recording_hotkey: bool,
    recording_ticks_left: u32,
    status_note: Option<(String, StatusTone)>,
    pointer: Option<PointerAction>,
    renderer: D2dRenderer,
    thumbnails: Option<ThumbnailService>,
    _instance_guard: SingleInstanceGuard,
    _temp_workspace: TempWorkspace,
    drop_target: Option<DropTargetGuard>,
    raw_input: Option<RawInputListener>,
    tray: Option<TrayIcon>,
    hotkey: Option<GlobalHotkey>,
    action_worker: Option<ActionWorker>,
    ipc_server: Option<IpcPipeServer>,
}

impl AppState {
    fn strings(&self) -> &'static Strings {
        resolve_strings(self.config.language, self.system_is_french)
    }

    fn contextual_bar_actions(&self) -> Vec<QuickAction> {
        available_actions(self.shelf.items())
            .into_iter()
            .filter(|a| *a != QuickAction::CopyToClipboard)
            .collect()
    }

    fn clamp_scroll(&mut self) {
        let max_scroll = self.shelf.len().saturating_sub(MAX_VISIBLE_ROWS);
        if self.scroll_offset > max_scroll {
            self.scroll_offset = max_scroll;
        }
    }

    fn refresh_missing_flags(&mut self) {
        self.missing_ids.clear();
        for item in self.shelf.items() {
            if let Some(path) = &item.path {
                if !path.exists() {
                    self.missing_ids.insert(item.id);
                }
            }
        }
    }

    fn current_layout(&self) -> UiLayout {
        let actions = self.contextual_bar_actions();
        UiLayout::compute(
            self.view,
            self.shelf.items(),
            &actions,
            self.scroll_offset,
            self.undo_buffer.is_some(),
            self.tucked,
        )
    }

    fn px(&self, dip: i32) -> i32 {
        dip_to_px(dip, self.dpi)
    }

    fn px_to_dip(&self, px_x: i32, px_y: i32) -> (f32, f32) {
        let scale = BASE_DPI as f32 / self.dpi.max(BASE_DPI) as f32;
        (px_x as f32 * scale, px_y as f32 * scale)
    }

    fn is_visible(&self) -> bool {
        // SAFETY: Read-only window visibility query on our owned HWND.
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }

    fn start_anim_timer(&mut self) {
        if !self.anim_timer_running && !self.hwnd.0.is_null() {
            // SAFETY: Lightweight 60Hz timer automatically stopped once animations settle.
            unsafe {
                let _ = SetTimer(self.hwnd, ANIM_TIMER_ID, ANIM_TIMER_MS, None);
            }
            self.anim_timer_running = true;
        }
    }

    fn stop_anim_timer(&mut self) {
        if self.anim_timer_running && !self.hwnd.0.is_null() {
            // SAFETY: Stops animation timer so idle CPU usage returns strictly to 0%.
            unsafe {
                let _ = KillTimer(self.hwnd, ANIM_TIMER_ID);
            }
            self.anim_timer_running = false;
        }
    }

    fn trigger_reveal_anim(&mut self) {
        self.anim.reveal = 0.20;
        self.start_anim_timer();
    }

    fn resize_to_fit(&mut self) {
        self.clamp_scroll();
        let mut rc = RECT::default();
        // SAFETY: Valid HWND and out-pointer.
        if unsafe { GetWindowRect(self.hwnd, &mut rc) }.is_err() {
            return;
        }
        let layout = self.current_layout();
        let w = self.px(layout.logical_width_i32());
        let h = self.px(layout.logical_height_i32());
        // SAFETY: Resizing without activating or stealing focus.
        let _ = unsafe {
            SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                rc.left,
                rc.top,
                w,
                h,
                SWP_NOACTIVATE | SWP_NOMOVE,
            )
        };
        self.renderer
            .resize(w.max(1) as u32, h.max(1) as u32, self.dpi);
        self.invalidate();
    }

    fn tuck_to_edge(&mut self, edge: TuckEdge) {
        if edge == TuckEdge::None {
            return;
        }
        let mut rc = RECT::default();
        // SAFETY: Valid HWND.
        if unsafe { GetWindowRect(self.hwnd, &mut rc) }.is_err() {
            return;
        }
        let center = ScreenPoint {
            x: (rc.left + rc.right) / 2,
            y: (rc.top + rc.bottom) / 2,
        };
        let (work, dpi) = monitor_metrics_at(center);
        self.dpi = dpi;
        self.tucked = edge;
        self.hovered_zone = HitZone::None;
        self.pressed_zone = HitZone::None;

        let tab_w = dip_to_px(EDGE_TAB_WIDTH as i32, dpi);
        let tab_h = dip_to_px(EDGE_TAB_HEIGHT as i32, dpi);
        let x = match edge {
            TuckEdge::Left => work.left,
            TuckEdge::Right => work.right - tab_w,
            TuckEdge::None => rc.left,
        };
        let y = rc
            .top
            .clamp(work.top + 8, (work.bottom - tab_h - 8).max(work.top));
        // SAFETY: Dock window to screen edge without stealing focus.
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                x,
                y,
                tab_w,
                tab_h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        self.renderer
            .resize(tab_w.max(1) as u32, tab_h.max(1) as u32, dpi);
        self.invalidate();
    }

    fn untuck_in_place(&mut self) {
        if self.tucked == TuckEdge::None {
            return;
        }
        let prev_edge = self.tucked;
        let mut rc = RECT::default();
        // SAFETY: Valid HWND.
        if unsafe { GetWindowRect(self.hwnd, &mut rc) }.is_err() {
            self.tucked = TuckEdge::None;
            return;
        }
        let anchor = ScreenPoint {
            x: (rc.left + rc.right) / 2,
            y: (rc.top + rc.bottom) / 2,
        };
        let (work, dpi) = monitor_metrics_at(anchor);
        self.dpi = dpi;
        self.tucked = TuckEdge::None;
        self.refresh_missing_flags();

        let layout = self.current_layout();
        let w = dip_to_px(layout.logical_width_i32(), dpi);
        let h = dip_to_px(layout.logical_height_i32(), dpi);
        let margin = dip_to_px(10, dpi);
        let x = match prev_edge {
            TuckEdge::Left => work.left + margin,
            TuckEdge::Right => (work.right - margin - w).max(work.left + margin),
            TuckEdge::None => rc.left,
        };
        let y = rc.top.clamp(
            work.top + margin,
            (work.bottom - margin - h).max(work.top + margin),
        );
        // SAFETY: Expand docked edge tab smoothly without activating.
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        self.renderer.resize(w.max(1) as u32, h.max(1) as u32, dpi);
        self.trigger_reveal_anim();
        self.invalidate();
    }

    fn summon_at_cursor(&mut self) {
        let Some(pt) = cursor_pos() else {
            return;
        };
        self.tucked = TuckEdge::None;
        self.refresh_missing_flags();
        self.clamp_scroll();
        let layout = self.current_layout();
        let (rect, dpi) =
            compute_summon_rect(pt, LOGICAL_WIDTH as i32, layout.logical_height_i32());
        self.dpi = dpi;
        let w = (rect.right - rect.left).max(1);
        let h = (rect.bottom - rect.top).max(1);
        // SAFETY: Positioning topmost window near cursor without activating.
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                rect.left,
                rect.top,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
        self.renderer.resize(w as u32, h as u32, self.dpi);
        self.trigger_reveal_anim();
        self.invalidate();
    }

    fn toggle_visibility(&mut self) {
        if self.is_visible() {
            if self.tucked != TuckEdge::None {
                self.untuck_in_place();
            } else {
                self.hide();
            }
        } else {
            self.summon_at_cursor();
        }
    }

    fn show_or_resize(&mut self) {
        if self.tucked != TuckEdge::None {
            self.untuck_in_place();
        } else if self.is_visible() {
            self.resize_to_fit();
        } else {
            self.summon_at_cursor();
        }
    }

    fn hide(&mut self) {
        self.stop_hotkey_recording(false);
        self.stop_anim_timer();
        self.tucked = TuckEdge::None;
        self.hovered_zone = HitZone::None;
        self.pressed_zone = HitZone::None;
        self.tracking_mouse_leave = false;
        // SAFETY: Hides our owned window.
        let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
        // Release GPU swapchain/textures and hint Windows to trim idle pages.
        self.renderer.discard_device_resources();
        trim_idle_working_set();
    }

    fn invalidate(&self) {
        // SAFETY: Requests repaint of our owned window.
        let _ = unsafe { InvalidateRect(self.hwnd, None, false) };
    }

    fn set_status_note(&mut self, msg: impl Into<String>, tone: StatusTone, auto_clear: bool) {
        self.status_note = Some((msg.into(), tone));
        if auto_clear && !self.hwnd.0.is_null() {
            // SAFETY: One-shot toast timer cleared on fire.
            unsafe {
                let _ = SetTimer(self.hwnd, TOAST_TIMER_ID, TOAST_DURATION_MS, None);
            }
        }
    }

    fn clear_status_note(&mut self) {
        self.status_note = None;
        if !self.hwnd.0.is_null() {
            // SAFETY: Stops toast timer cleanly.
            unsafe {
                let _ = KillTimer(self.hwnd, TOAST_TIMER_ID);
            }
        }
    }

    fn stash_undo_clear(&mut self, cleared: Vec<ShelfItem>) {
        if cleared.is_empty() {
            return;
        }
        self.undo_buffer = Some(cleared);
        if !self.hwnd.0.is_null() {
            // SAFETY: One-shot timer expiring the Undo Clear offer cleanly.
            unsafe {
                let _ = SetTimer(self.hwnd, UNDO_TIMER_ID, UNDO_DURATION_MS, None);
            }
        }
    }

    fn expire_undo_buffer(&mut self) {
        self.undo_buffer = None;
        if !self.hwnd.0.is_null() {
            // SAFETY: Cancels Undo timer cleanly.
            unsafe {
                let _ = KillTimer(self.hwnd, UNDO_TIMER_ID);
            }
        }
    }

    fn perform_clear_with_undo(&mut self) {
        let cleared = self.shelf.clear();
        self.missing_ids.clear();
        self.scroll_offset = 0;
        self.clear_status_note();
        self.stash_undo_clear(cleared);
        self.resize_to_fit();
    }

    fn perform_undo_clear(&mut self) {
        let Some(items) = self.undo_buffer.take() else {
            return;
        };
        self.expire_undo_buffer();
        self.shelf.clear();
        self.shelf.restore_items(items);
        self.refresh_missing_flags();
        let msg = self.strings().restored_items;
        self.set_status_note(msg, StatusTone::Success, true);
        self.resize_to_fit();
    }

    fn paste_from_clipboard(&mut self) {
        match clipboard::read_clipboard_payload(Some(self.hwnd), &self.temp_dir) {
            Ok(Some((payload, is_temp))) => {
                self.expire_undo_buffer();
                match payload {
                    DragPayload::Paths(paths) => {
                        for p in paths {
                            self.shelf.add_path(p, is_temp);
                        }
                    }
                    DragPayload::Text(text) => {
                        self.shelf.add_text(text);
                    }
                }
                self.view = ViewMode::Shelf;
                self.refresh_missing_flags();
                let msg = self.strings().pasted_from_clipboard;
                self.set_status_note(msg, StatusTone::Success, true);
                self.show_or_resize();
            }
            Ok(None) => {
                let msg = self.strings().clipboard_empty;
                self.set_status_note(msg, StatusTone::Warning, true);
                self.invalidate();
            }
            Err(err) => {
                tracing::warn!("Clipboard paste failed: {err}");
                let msg = self.strings().clipboard_empty;
                self.set_status_note(msg, StatusTone::Warning, true);
                self.invalidate();
            }
        }
    }

    fn set_busy_action(&mut self, action: Option<QuickAction>) {
        let is_busy = action.is_some();
        self.busy_action = action;
        if is_busy {
            self.progress_phase = 0.0;
            self.start_anim_timer();
        } else {
            self.progress_phase = 0.0;
        }
    }

    fn save_config(&self) {
        if let Err(err) = self.config.save(&self.config_path) {
            tracing::warn!("Failed to persist config: {err}");
        }
    }

    fn start_hotkey_recording(&mut self) {
        if self.recording_hotkey {
            self.stop_hotkey_recording(true);
            return;
        }
        // Release current global registration briefly so pressing it won't toggle Stow.
        self.hotkey = None;
        self.recording_hotkey = true;
        self.recording_ticks_left = HOTKEY_RECORD_MAX_TICKS;
        self.clear_status_note();
        // SAFETY: Lightweight 30ms polling timer active ONLY while recording a shortcut.
        unsafe {
            let _ = SetTimer(
                self.hwnd,
                HOTKEY_RECORD_TIMER_ID,
                HOTKEY_RECORD_POLL_MS,
                None,
            );
        }
        self.invalidate();
    }

    fn stop_hotkey_recording(&mut self, restore_current: bool) {
        if !self.recording_hotkey {
            return;
        }
        self.recording_hotkey = false;
        self.recording_ticks_left = 0;
        if !self.hwnd.0.is_null() {
            // SAFETY: Always stops the recorder timer cleanly.
            unsafe {
                let _ = KillTimer(self.hwnd, HOTKEY_RECORD_TIMER_ID);
            }
        }
        if restore_current {
            self.hotkey =
                GlobalHotkey::register_str(self.hwnd, GLOBAL_HOTKEY_ID, &self.config.hotkey).ok();
        }
    }

    fn apply_new_hotkey(&mut self, shortcut: String) {
        self.stop_hotkey_recording(false);
        self.hotkey = None;
        self.config.hotkey = shortcut.clone();
        self.save_config();

        match GlobalHotkey::register_str(self.hwnd, GLOBAL_HOTKEY_ID, &shortcut) {
            Ok(hk) => {
                self.hotkey = Some(hk);
                let msg = if self.strings().is_french {
                    format!("Raccourci actif : {shortcut}")
                } else {
                    format!("Shortcut active: {shortcut}")
                };
                self.set_status_note(msg, StatusTone::Success, true);
            }
            Err(err) => {
                tracing::warn!("Failed to register global hotkey '{shortcut}': {err}");
                let msg = if self.strings().is_french {
                    format!("{shortcut} déjà utilisé")
                } else {
                    format!("{shortcut} is in use")
                };
                self.set_status_note(msg, StatusTone::Warning, true);
            }
        }
        self.invalidate();
    }

    fn cycle_global_hotkey(&mut self) {
        let next = next_hotkey_preset(&self.config.hotkey).to_owned();
        self.apply_new_hotkey(next);
    }

    fn build_drag_payload_and_ghost(
        &mut self,
        item_id: Option<ItemId>,
    ) -> Option<(DragPayload, Option<DragGhostBitmap>)> {
        self.refresh_missing_flags();
        if let Some(id) = item_id {
            let item = self.shelf.items().iter().find(|i| i.id == id)?.clone();
            if self.missing_ids.contains(&item.id) {
                let msg = self.strings().missing_on_disk;
                self.set_status_note(msg, StatusTone::Warning, true);
                self.invalidate();
                return None;
            }
            let payload = item_to_payload(&item)?;
            let ghost = item.path.as_deref().and_then(|p| {
                self.thumbnails
                    .as_mut()
                    .and_then(|t| t.get_cached(p))
                    .and_then(|img| img.to_drag_ghost_bitmap())
            });
            return Some((payload, ghost));
        }

        let paths: Vec<_> = self
            .shelf
            .items()
            .iter()
            .filter(|i| !self.missing_ids.contains(&i.id))
            .filter_map(|i| i.path.clone())
            .collect();
        if !paths.is_empty() {
            let ghost = paths.first().and_then(|p| {
                self.thumbnails
                    .as_mut()
                    .and_then(|t| t.get_cached(p))
                    .and_then(|img| img.to_drag_ghost_bitmap())
            });
            return Some((DragPayload::Paths(paths), ghost));
        }
        let texts: Vec<_> = self
            .shelf
            .items()
            .iter()
            .filter_map(|i| i.text_content.as_deref())
            .collect();
        if !texts.is_empty() {
            return Some((DragPayload::Text(texts.join("\r\n")), None));
        }
        None
    }

    fn build_clipboard_text(&self) -> Option<String> {
        if self.shelf.is_empty() {
            return None;
        }
        let mut lines = Vec::new();
        for item in self.shelf.items() {
            if let Some(path) = &item.path {
                lines.push(path.display().to_string());
            } else if let Some(text) = &item.text_content {
                lines.push(text.clone());
            }
        }
        if lines.is_empty() {
            None
        } else {
            Some(lines.join("\r\n"))
        }
    }

    fn apply_ipc_command(&mut self, cmd: IpcCommand) {
        match cmd {
            IpcCommand::AddPaths { paths } => {
                let mut added = 0usize;
                for path in paths {
                    self.shelf.add_path(path, false);
                    added += 1;
                }
                if added > 0 {
                    self.expire_undo_buffer();
                    self.view = ViewMode::Shelf;
                    self.refresh_missing_flags();
                    self.clear_status_note();
                    self.show_or_resize();
                }
            }
            IpcCommand::AddText { content } => {
                self.expire_undo_buffer();
                self.shelf.add_text(content);
                self.view = ViewMode::Shelf;
                self.clear_status_note();
                self.show_or_resize();
            }
            IpcCommand::Toggle => {
                self.toggle_visibility();
            }
            IpcCommand::Clear => {
                self.perform_clear_with_undo();
            }
        }
    }

    fn apply_action_outputs(
        &mut self,
        action: QuickAction,
        outputs: Vec<PathBuf>,
        summary: String,
    ) {
        // Snapshot the previous shelf so the user can Undo any quick action in 1 click.
        let previous_items = self.shelf.items().to_vec();

        let ids_to_remove: Vec<ItemId> = self
            .shelf
            .items()
            .iter()
            .filter(|item| match action {
                QuickAction::CompressZip => item.path.is_some(),
                QuickAction::CompressImages
                | QuickAction::ImagesToPdf
                | QuickAction::ConvertToWebp
                | QuickAction::ConvertToPng
                | QuickAction::StripExif => item.kind == ItemKind::Image,
                QuickAction::MergePdfs => item.kind == ItemKind::Pdf,
                QuickAction::CopyToClipboard => false,
            })
            .map(|item| item.id)
            .collect();

        let input_bytes: u64 = self
            .shelf
            .items()
            .iter()
            .filter(|item| ids_to_remove.contains(&item.id))
            .map(|item| item.byte_size)
            .sum();

        for id in ids_to_remove {
            self.shelf.remove(id);
        }
        let mut output_bytes: u64 = 0;
        for path in outputs {
            output_bytes += std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            self.shelf.add_path(path, true);
        }
        self.stash_undo_clear(previous_items);
        self.refresh_missing_flags();

        let final_note = if matches!(
            action,
            QuickAction::CompressZip | QuickAction::CompressImages
        ) && input_bytes > 0
            && output_bytes > 0
            && output_bytes < input_bytes
        {
            let pct = ((input_bytes - output_bytes) * 100) / input_bytes;
            format!(
                "{} → {} (-{pct}%)",
                format_compact_bytes(input_bytes),
                format_compact_bytes(output_bytes)
            )
        } else {
            summary
        };
        self.set_status_note(final_note, StatusTone::Success, true);
        self.resize_to_fit();
    }
}

fn format_compact_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn item_to_payload(item: &ShelfItem) -> Option<DragPayload> {
    if let Some(path) = &item.path {
        Some(DragPayload::Paths(vec![path.clone()]))
    } else {
        item.text_content.clone().map(DragPayload::Text)
    }
}

/// Runs the native Windows Stow floating shelf application on an OLE STA thread.
pub fn run(
    instance_guard: SingleInstanceGuard,
    initial_command: Option<IpcCommand>,
) -> Result<(), PlatformError> {
    enable_per_monitor_dpi_v2();

    // SAFETY: Required on the UI STA thread for `RegisterDragDrop` and `DoDragDrop`.
    unsafe { OleInitialize(None) }
        .map_err(|e| PlatformError::Os(format!("OleInitialize failed: {e}")))?;

    let result = run_inner(instance_guard, initial_command);

    // SAFETY: Matches `OleInitialize`.
    unsafe { OleUninitialize() };
    result
}

fn run_inner(
    instance_guard: SingleInstanceGuard,
    initial_command: Option<IpcCommand>,
) -> Result<(), PlatformError> {
    let config_path = AppConfig::default_path();
    let mut config = AppConfig::load_or_default(&config_path).unwrap_or_else(|err| {
        tracing::warn!("Failed to load config ({err}); using defaults");
        AppConfig::default()
    });

    if let Ok(actual_startup) = startup::is_launch_at_startup_enabled() {
        config.launch_at_startup = actual_startup;
    }

    let temp_workspace = TempWorkspace::new_system()
        .map_err(|e| PlatformError::Os(format!("TempWorkspace init failed: {e}")))?;
    let _ = temp_workspace.sweep_stale(std::time::Duration::from_secs(24 * 3600));
    let temp_dir = temp_workspace.session_dir().to_path_buf();

    let system_theme = detect_system_theme();
    let system_is_french = detect_system_is_french();
    let taskbar_msg = taskbar_created_message();
    TASKBAR_CREATED_MSG.store(taskbar_msg, Ordering::Relaxed);
    let renderer = D2dRenderer::new()?;

    // SAFETY: Pre-load standard shared system cursors once.
    let cursors = unsafe {
        Cursors {
            arrow: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hand: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
            move_all: LoadCursorW(None, IDC_SIZEALL).unwrap_or_default(),
        }
    };

    let initial_layout = UiLayout::compute(ViewMode::Shelf, &[], &[], 0, false, TuckEdge::None);
    let initial_anim = UiAnimations::settled_from_config(&config);

    let state = Rc::new(RefCell::new(AppState {
        hwnd: HWND::default(),
        dpi: BASE_DPI,
        theme: system_theme,
        backdrop: BackdropMode::SolidFallback,
        system_is_french,
        cursors,
        config_path,
        temp_dir: temp_dir.clone(),
        config: config.clone(),
        shelf: ShelfState::new(),
        missing_ids: HashSet::new(),
        undo_buffer: None,
        view: ViewMode::Shelf,
        pinned: false,
        tucked: TuckEdge::None,
        scroll_offset: 0,
        hovered_zone: HitZone::None,
        pressed_zone: HitZone::None,
        tracking_mouse_leave: false,
        drag_hover: false,
        busy_action: None,
        progress_phase: 0.0,
        anim: initial_anim,
        anim_timer_running: false,
        recording_hotkey: false,
        recording_ticks_left: 0,
        status_note: None,
        pointer: None,
        renderer,
        thumbnails: None,
        _instance_guard: instance_guard,
        _temp_workspace: temp_workspace,
        drop_target: None,
        raw_input: None,
        tray: None,
        hotkey: None,
        action_worker: None,
        ipc_server: None,
    }));

    // SAFETY: Registers window class (`CS_DBLCLKS` enabled for quick-open) and creates window.
    let hwnd = unsafe {
        let hinstance = GetModuleHandleW(None)
            .map_err(|e| PlatformError::Os(format!("GetModuleHandleW failed: {e}")))?;
        let cursor = state.borrow().cursors.arrow;

        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(shelf_wndproc),
            hInstance: hinstance.into(),
            hCursor: cursor,
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let initial_cursor = cursor_pos().unwrap_or(ScreenPoint { x: 400, y: 260 });
        let (rect, dpi) = compute_summon_rect(
            initial_cursor,
            LOGICAL_WIDTH as i32,
            initial_layout.logical_height_i32(),
        );
        state.borrow_mut().dpi = dpi;

        let state_ptr = Rc::into_raw(Rc::clone(&state)) as *const c_void;
        let created = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            CLASS_NAME,
            w!("Stow"),
            WS_POPUP | WS_CLIPCHILDREN,
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            None,
            None,
            hinstance,
            Some(state_ptr),
        );
        match created {
            Ok(hwnd) => hwnd,
            Err(e) => {
                let _ = Rc::from_raw(state_ptr as *const RefCell<AppState>);
                return Err(PlatformError::Os(format!("CreateWindowExW failed: {e}")));
            }
        }
    };

    let backdrop = configure_capsule_surface(hwnd, system_theme);
    let thumbnails = ThumbnailService::new(hwnd, WM_APP_THUMBNAIL_READY);

    // Register real COM `IDropTarget`.
    let state_for_drop = Rc::clone(&state);
    let drop_guard = DropTargetGuard::register(hwnd, temp_dir.clone(), move |event| {
        let mut st = state_for_drop.borrow_mut();
        match event {
            DropTargetEvent::HoverChanged(hovering) => {
                st.drag_hover = hovering;
                if hovering && st.tucked != TuckEdge::None {
                    st.untuck_in_place();
                } else if hovering && st.view == ViewMode::Settings {
                    st.stop_hotkey_recording(true);
                    st.view = ViewMode::Shelf;
                    st.resize_to_fit();
                } else {
                    st.invalidate();
                }
            }
            DropTargetEvent::Dropped { payload, is_temp } => {
                st.expire_undo_buffer();
                match payload {
                    DragPayload::Paths(paths) => {
                        for p in paths {
                            st.shelf.add_path(p, is_temp);
                        }
                    }
                    DragPayload::Text(text) => {
                        st.shelf.add_text(text);
                    }
                }
                st.view = ViewMode::Shelf;
                st.refresh_missing_flags();
                st.clear_status_note();
                st.resize_to_fit();
            }
        }
    })?;

    let raw_input = RawInputListener::new(
        hwnd,
        WM_APP_SUMMON_AT_CURSOR,
        config.shake,
        config.shake_enabled,
    )?;

    let tray = match TrayIcon::new(hwnd, WM_APP_TRAY_ICON) {
        Ok(icon) => Some(icon),
        Err(err) => {
            tracing::warn!("Failed to initialize System Tray icon: {err}");
            None
        }
    };

    let hotkey = match GlobalHotkey::register_str(hwnd, GLOBAL_HOTKEY_ID, &config.hotkey) {
        Ok(hk) => Some(hk),
        Err(err) => {
            tracing::warn!(
                "Failed to register global hotkey '{}': {err}",
                config.hotkey
            );
            None
        }
    };

    let raw_hwnd = hwnd.0 as isize;
    let action_worker = ActionWorker::spawn(temp_dir, move || {
        let target = HWND(raw_hwnd as *mut c_void);
        // SAFETY: Posting custom `WM_APP_ACTION_EVENT` to our live shelf HWND.
        let _ = unsafe { PostMessageW(target, WM_APP_ACTION_EVENT, WPARAM(0), LPARAM(0)) };
    })
    .map_err(|e| PlatformError::Os(format!("ActionWorker spawn failed: {e}")))?;

    let ipc_server = match IpcPipeServer::start_for_hwnd(hwnd, WM_APP_IPC_READY) {
        Ok(srv) => Some(srv),
        Err(err) => {
            tracing::warn!("Failed to start Named Pipe IPC server: {err}");
            None
        }
    };

    {
        let mut st = state.borrow_mut();
        st.hwnd = hwnd;
        st.backdrop = backdrop;
        st.thumbnails = Some(thumbnails);
        st.drop_target = Some(drop_guard);
        st.raw_input = Some(raw_input);
        st.tray = tray;
        st.hotkey = hotkey;
        st.action_worker = Some(action_worker);
        st.ipc_server = ipc_server;
    }

    if let Some(cmd) = initial_command {
        state.borrow_mut().apply_ipc_command(cmd);
    } else {
        // Drop borrow before `ShowWindow` so synchronous Win32 notifications never re-enter.
        // SAFETY: `SW_SHOWNOACTIVATE` guarantees zero focus theft.
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        state.borrow_mut().trigger_reveal_anim();
    }

    tracing::info!(
        "Stow running (backdrop={backdrop:?}) — shake while dragging or press {} to summon",
        config.hotkey
    );

    let mut msg = MSG::default();
    // SAFETY: Standard Win32 STA message loop.
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    let mut st = state.borrow_mut();
    st.stop_hotkey_recording(false);
    st.stop_anim_timer();
    st.clear_status_note();
    st.expire_undo_buffer();
    st.renderer.discard_device_resources();
    st.thumbnails = None;
    st.ipc_server = None;
    st.action_worker = None;
    st.hotkey = None;
    st.tray = None;
    st.raw_input = None;
    st.drop_target = None;
    Ok(())
}

// SAFETY: Standard Win32 window procedure registered via `RegisterClassExW`;
// OS supplies valid message arguments on the UI STA thread.
unsafe extern "system" fn shelf_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let tb_msg = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
    if tb_msg != 0 && msg == tb_msg {
        if let Some(cell) = get_state(hwnd) {
            if let Ok(st) = cell.try_borrow() {
                if let Some(tray) = &st.tray {
                    let _ = tray.recreate();
                }
            }
        }
        return LRESULT(0);
    }

    match msg {
        WM_NCCREATE => {
            // SAFETY: `lparam` points to `CREATESTRUCTW` during `WM_NCCREATE`.
            let cs = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
            // SAFETY: Stores our `Rc` pointer in `GWLP_USERDATA`.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            }
            // SAFETY: Forward `WM_NCCREATE` to default window procedure.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_MOUSEACTIVATE => {
            // Non-negotiable: never steal focus from the user's active application!
            LRESULT(MA_NOACTIVATE as isize)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SETCURSOR => {
            let hit_code = (lparam.0 & 0xFFFF) as u16;
            if hit_code == 1 {
                if let Some(cell) = get_state(hwnd) {
                    if let Ok(st) = cell.try_borrow() {
                        let cursor = if st.hovered_zone.is_clickable() {
                            st.cursors.hand
                        } else if st.hovered_zone.is_move_handle() {
                            st.cursors.move_all
                        } else {
                            st.cursors.arrow
                        };
                        // SAFETY: Sets preloaded system cursor for the client area.
                        unsafe {
                            SetCursor(cursor);
                        }
                        return LRESULT(1);
                    }
                }
            }
            // SAFETY: Delegate non-client cursor updates to default window procedure.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_SIZE => {
            if let Some(cell) = get_state(hwnd) {
                let w = (lparam.0 & 0xFFFF) as u32;
                let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
                if let Ok(mut st) = cell.try_borrow_mut() {
                    let dpi = st.dpi;
                    st.renderer.resize(w, h, dpi);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            if let Some(cell) = get_state(hwnd) {
                let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
                let mut st = cell.borrow_mut();
                let max_scroll = st.current_layout().max_scroll;
                if max_scroll > 0 {
                    let prev = st.scroll_offset;
                    if delta < 0 {
                        st.scroll_offset = (st.scroll_offset + 1).min(max_scroll);
                    } else if delta > 0 {
                        st.scroll_offset = st.scroll_offset.saturating_sub(1);
                    }
                    if st.scroll_offset != prev {
                        st.invalidate();
                    }
                }
            }
            LRESULT(0)
        }
        WM_APP_SUMMON_AT_CURSOR => {
            if let Some(cell) = get_state(hwnd) {
                cell.borrow_mut().summon_at_cursor();
            }
            LRESULT(0)
        }
        WM_APP_TRAY_ICON => {
            if let Some(cell) = get_state(hwnd) {
                handle_tray_event(cell, lparam);
            }
            LRESULT(0)
        }
        WM_APP_ACTION_EVENT => {
            if let Some(cell) = get_state(hwnd) {
                handle_action_events(cell);
            }
            LRESULT(0)
        }
        WM_APP_IPC_READY => {
            if let Some(cell) = get_state(hwnd) {
                handle_ipc_commands(cell);
            }
            LRESULT(0)
        }
        WM_APP_THUMBNAIL_READY => {
            if let Some(cell) = get_state(hwnd) {
                let mut st = cell.borrow_mut();
                let arrived = st
                    .thumbnails
                    .as_mut()
                    .map(ThumbnailService::drain_ready)
                    .unwrap_or(0);
                if arrived > 0 {
                    st.invalidate();
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if let Some(cell) = get_state(hwnd) {
                handle_timer(cell, wparam.0);
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            if wparam.0 as i32 == GLOBAL_HOTKEY_ID {
                if let Some(cell) = get_state(hwnd) {
                    cell.borrow_mut().toggle_visibility();
                }
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            if is_theme_setting_change(lparam) {
                if let Some(cell) = get_state(hwnd) {
                    let new_theme = detect_system_theme();
                    let mut st = cell.borrow_mut();
                    if st.theme != new_theme {
                        st.theme = new_theme;
                        apply_theme_attributes(hwnd, new_theme);
                        st.invalidate();
                    }
                }
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            if let Some(cell) = get_state(hwnd) {
                let new_dpi = (wparam.0 & 0xFFFF) as u32;
                let mut st = cell.borrow_mut();
                st.dpi = new_dpi.max(BASE_DPI);
                st.resize_to_fit();
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            if let Some(cell) = get_state(hwnd) {
                let (x, y) = unpack_lparam_xy(lparam);
                handle_lbutton_dblclk(hwnd, cell, x, y);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if let Some(cell) = get_state(hwnd) {
                let (x, y) = unpack_lparam_xy(lparam);
                handle_lbutton_down(hwnd, cell, x, y);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if let Some(cell) = get_state(hwnd) {
                let (x, y) = unpack_lparam_xy(lparam);
                handle_mouse_move(hwnd, cell, x, y);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if let Some(cell) = get_state(hwnd) {
                let mut st = cell.borrow_mut();
                st.tracking_mouse_leave = false;
                if st.hovered_zone != HitZone::None {
                    st.hovered_zone = HitZone::None;
                    st.invalidate();
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if let Some(cell) = get_state(hwnd) {
                let (x, y) = unpack_lparam_xy(lparam);
                handle_lbutton_up(hwnd, cell, x, y);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            if let Some(cell) = get_state(hwnd) {
                let (x, y) = unpack_lparam_xy(lparam);
                handle_rbutton_up(hwnd, cell, x, y);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if let Some(cell) = get_state(hwnd) {
                if let Ok(mut st) = cell.try_borrow_mut() {
                    let changed = st.pointer.take().is_some() || st.pressed_zone != HitZone::None;
                    st.pressed_zone = HitZone::None;
                    if changed {
                        st.invalidate();
                    }
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            if let Some(cell) = get_state(hwnd) {
                paint_shelf_d2d(hwnd, cell);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: Ends message loop when window is destroyed.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        WM_NCDESTROY => {
            // SAFETY: Retrieves our `Rc` pointer stored during `WM_NCCREATE`.
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<AppState>;
            if !ptr.is_null() {
                // SAFETY: Clears `GWLP_USERDATA` and reclaims the `Rc` created for this window.
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Rc::from_raw(ptr));
                }
            }
            // SAFETY: Forward `WM_NCDESTROY` to default window procedure.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        // SAFETY: Forward unhandled messages to default window procedure.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn get_state<'a>(hwnd: HWND) -> Option<&'a RefCell<AppState>> {
    // SAFETY: `GWLP_USERDATA` holds our `Rc<RefCell<AppState>>` from `WM_NCCREATE` to `WM_NCDESTROY`.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<AppState>;
    if ptr.is_null() {
        None
    } else {
        // SAFETY: `ptr` is non-null and valid until `WM_NCDESTROY` drops the `Rc`.
        Some(unsafe { &*ptr })
    }
}

fn unpack_lparam_xy(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

fn handle_timer(cell: &RefCell<AppState>, timer_id: usize) {
    match timer_id {
        ANIM_TIMER_ID => {
            let mut st = cell.borrow_mut();
            let cfg = st.config.clone();
            let anim_active = st.anim.step(&cfg);
            let busy = st.busy_action.is_some();
            if busy {
                st.progress_phase = (st.progress_phase + 0.022) % 1.0;
            }
            if !anim_active && !busy {
                st.stop_anim_timer();
            }
            st.invalidate();
        }
        TOAST_TIMER_ID => {
            let mut st = cell.borrow_mut();
            st.clear_status_note();
            st.invalidate();
        }
        UNDO_TIMER_ID => {
            let mut st = cell.borrow_mut();
            st.expire_undo_buffer();
            st.invalidate();
        }
        HOTKEY_RECORD_TIMER_ID => {
            let mut st = cell.borrow_mut();
            if !st.recording_hotkey {
                return;
            }
            match poll_pressed_hotkey_combo() {
                HotkeyPollResult::Captured(combo) => {
                    st.apply_new_hotkey(combo);
                }
                HotkeyPollResult::Cancelled => {
                    st.stop_hotkey_recording(true);
                    let msg = st.strings().shortcut_cancelled;
                    st.set_status_note(msg, StatusTone::Info, true);
                    st.invalidate();
                }
                HotkeyPollResult::Waiting => {
                    st.recording_ticks_left = st.recording_ticks_left.saturating_sub(1);
                    if st.recording_ticks_left == 0 {
                        st.stop_hotkey_recording(true);
                        let msg = st.strings().shortcut_cancelled;
                        st.set_status_note(msg, StatusTone::Info, true);
                        st.invalidate();
                    }
                }
            }
        }
        _ => {}
    }
}

fn handle_tray_event(cell: &RefCell<AppState>, lparam: LPARAM) {
    let event = (lparam.0 & 0xFFFF) as u32;
    match event {
        WM_LBUTTONUP => {
            cell.borrow_mut().toggle_visibility();
        }
        WM_RBUTTONUP | WM_CONTEXTMENU => {
            let menu_state = {
                let st = cell.borrow();
                TrayMenuState {
                    is_visible: st.is_visible(),
                    shake_paused: !st.config.shake_enabled,
                    has_items: !st.shelf.is_empty(),
                    launch_at_startup: st.config.launch_at_startup,
                    french: st.strings().is_french,
                }
            };
            let chosen = {
                let st = cell.borrow();
                st.tray
                    .as_ref()
                    .and_then(|tray| tray.show_context_menu(menu_state))
            };
            if let Some(cmd) = chosen {
                handle_tray_command(cell, cmd);
            }
        }
        _ => {}
    }
}

fn handle_tray_command(cell: &RefCell<AppState>, cmd: TrayCommand) {
    match cmd {
        TrayCommand::ToggleVisibility => {
            cell.borrow_mut().toggle_visibility();
        }
        TrayCommand::PasteClipboard => {
            cell.borrow_mut().paste_from_clipboard();
        }
        TrayCommand::TogglePauseShake => {
            let mut st = cell.borrow_mut();
            st.config.shake_enabled = !st.config.shake_enabled;
            if let Some(raw_input) = &st.raw_input {
                raw_input.set_enabled(st.config.shake_enabled);
            }
            st.save_config();
            st.start_anim_timer();
            let s = st.strings();
            if st.config.shake_enabled {
                st.set_status_note(s.shake_active_note, StatusTone::Success, true);
            } else {
                st.set_status_note(s.shake_paused_note, StatusTone::Warning, true);
            }
            st.invalidate();
        }
        TrayCommand::ClearShelf => {
            cell.borrow_mut().perform_clear_with_undo();
        }
        TrayCommand::ToggleLaunchAtStartup => {
            let mut st = cell.borrow_mut();
            let desired = !st.config.launch_at_startup;
            match startup::set_launch_at_startup(desired) {
                Ok(()) => {
                    st.config.launch_at_startup = desired;
                    st.save_config();
                    st.start_anim_timer();
                    st.invalidate();
                }
                Err(err) => {
                    tracing::error!("Failed to toggle launch at startup: {err}");
                    let msg = st.strings().startup_failed_note;
                    st.set_status_note(msg, StatusTone::Warning, true);
                    st.invalidate();
                }
            }
        }
        TrayCommand::Quit => {
            // SAFETY: Cleanly exits the STA message loop.
            unsafe { PostQuitMessage(0) };
        }
    }
}

fn handle_action_events(cell: &RefCell<AppState>) {
    let events = {
        let st = cell.borrow();
        st.action_worker
            .as_ref()
            .map(ActionWorker::drain_events)
            .unwrap_or_default()
    };

    if events.is_empty() {
        return;
    }

    let mut st = cell.borrow_mut();
    for event in events {
        match event {
            ActionEvent::Started { action, .. } => {
                st.set_busy_action(Some(action));
                st.set_status_note(format!("{}…", action.label()), StatusTone::Info, false);
                st.invalidate();
            }
            ActionEvent::Completed {
                action,
                outputs,
                summary,
                ..
            } => {
                st.set_busy_action(None);
                st.apply_action_outputs(action, outputs, summary);
            }
            ActionEvent::Failed { error, .. } => {
                st.set_busy_action(None);
                tracing::warn!("Quick action failed: {error}");
                st.set_status_note(format!("Failed: {error}"), StatusTone::Warning, true);
                st.invalidate();
            }
        }
    }
}

fn handle_ipc_commands(cell: &RefCell<AppState>) {
    let commands = {
        let st = cell.borrow();
        st.ipc_server
            .as_ref()
            .map(IpcPipeServer::drain_commands)
            .unwrap_or_default()
    };

    if commands.is_empty() {
        return;
    }

    let mut st = cell.borrow_mut();
    for cmd in commands {
        st.apply_ipc_command(cmd);
    }
}

fn handle_lbutton_dblclk(hwnd: HWND, cell: &RefCell<AppState>, x: i32, y: i32) {
    let zone = {
        let st = cell.borrow();
        let (dx, dy) = st.px_to_dip(x, y);
        st.current_layout().hit_test(dx, dy)
    };
    let HitZone::ItemRow(id) = zone else {
        return;
    };

    let item_opt = cell
        .borrow()
        .shelf
        .items()
        .iter()
        .find(|i| i.id == id)
        .cloned();
    let Some(item) = item_opt else {
        return;
    };

    if let Some(path) = &item.path {
        if !path.exists() {
            let mut st = cell.borrow_mut();
            st.refresh_missing_flags();
            let msg = st.strings().missing_on_disk;
            st.set_status_note(msg, StatusTone::Warning, true);
            st.invalidate();
            return;
        }
        if shell_ops::open_path_default(path).is_err() {
            let mut st = cell.borrow_mut();
            let msg = st.strings().open_failed_note;
            st.set_status_note(msg, StatusTone::Warning, true);
            st.invalidate();
        }
    } else if let Some(text) = &item.text_content {
        if clipboard::copy_unicode_text(Some(hwnd), text).is_ok() {
            let mut st = cell.borrow_mut();
            let msg = st.strings().copied_to_clipboard;
            st.set_status_note(msg, StatusTone::Success, true);
            st.invalidate();
        }
    }
}

fn handle_rbutton_up(hwnd: HWND, cell: &RefCell<AppState>, x: i32, y: i32) {
    let zone = {
        let st = cell.borrow();
        let (dx, dy) = st.px_to_dip(x, y);
        st.current_layout().hit_test(dx, dy)
    };
    let id = match zone {
        HitZone::ItemRow(id) | HitZone::ItemGrip(id) => id,
        _ => return,
    };

    // Snapshot item & localized labels before entering modal `TrackPopupMenuEx`.
    let (item, s) = {
        let st = cell.borrow();
        let Some(item) = st.shelf.items().iter().find(|i| i.id == id).cloned() else {
            return;
        };
        (item, st.strings())
    };

    let is_fs = item.path.is_some();
    let exists = item.path.as_deref().map(|p| p.exists()).unwrap_or(false);
    let labels = ItemContextLabels {
        open: s.ctx_open,
        reveal: s.ctx_reveal,
        save_as: s.ctx_save_as,
        copy: if is_fs {
            s.ctx_copy_path
        } else {
            s.ctx_copy_text
        },
        remove: s.ctx_remove,
    };

    let Some(action) = shell_ops::show_item_context_menu(hwnd, is_fs, exists, labels) else {
        return;
    };

    match action {
        ItemContextAction::Open => {
            if let Some(path) = &item.path {
                if shell_ops::open_path_default(path).is_err() {
                    let mut st = cell.borrow_mut();
                    let msg = st.strings().open_failed_note;
                    st.set_status_note(msg, StatusTone::Warning, true);
                    st.invalidate();
                }
            }
        }
        ItemContextAction::RevealInExplorer => {
            if let Some(path) = &item.path {
                let _ = shell_ops::reveal_in_explorer(path);
            }
        }
        ItemContextAction::SaveAs => {
            let default_name = if let Some(path) = &item.path {
                path.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("stow-file")
                    .to_owned()
            } else {
                "snippet.txt".to_owned()
            };
            if let Ok(Some(dest)) = shell_ops::show_save_as_dialog(hwnd, &default_name) {
                let write_res = if let Some(src) = &item.path {
                    std::fs::copy(src, &dest).map(|_| ())
                } else if let Some(text) = &item.text_content {
                    std::fs::write(&dest, text.as_bytes())
                } else {
                    Ok(())
                };
                let mut st = cell.borrow_mut();
                match write_res {
                    Ok(()) => {
                        let msg = st.strings().saved_to_disk;
                        st.set_status_note(msg, StatusTone::Success, true);
                    }
                    Err(err) => {
                        tracing::warn!("Save As failed: {err}");
                        let msg = st.strings().save_failed_note;
                        st.set_status_note(msg, StatusTone::Warning, true);
                    }
                }
                st.invalidate();
            }
        }
        ItemContextAction::Copy => {
            let payload = if let Some(path) = &item.path {
                Some(path.display().to_string())
            } else {
                item.text_content.clone()
            };
            if let Some(text) = payload {
                if clipboard::copy_unicode_text(Some(hwnd), &text).is_ok() {
                    let mut st = cell.borrow_mut();
                    let msg = st.strings().copied_to_clipboard;
                    st.set_status_note(msg, StatusTone::Success, true);
                    st.invalidate();
                }
            }
        }
        ItemContextAction::Remove => {
            let mut st = cell.borrow_mut();
            st.shelf.remove(id);
            st.refresh_missing_flags();
            st.clear_status_note();
            st.resize_to_fit();
        }
    }
}

fn handle_lbutton_down(hwnd: HWND, cell: &RefCell<AppState>, x: i32, y: i32) {
    let (zone, from_idx_opt) = {
        let st = cell.borrow();
        let (dx, dy) = st.px_to_dip(x, y);
        let layout = st.current_layout();
        let z = layout.hit_test(dx, dy);
        let idx = if let HitZone::ItemGrip(id) = z {
            layout
                .item_rows
                .iter()
                .find(|r| r.item_id == id)
                .map(|r| r.item_index)
        } else {
            None
        };
        (z, idx)
    };

    match zone {
        HitZone::EdgeTab => {
            cell.borrow_mut().untuck_in_place();
        }
        HitZone::TitleDrag => {
            let Some(cur) = cursor_pos() else {
                return;
            };
            let mut rc = RECT::default();
            // SAFETY: Reading current window position.
            if unsafe { GetWindowRect(hwnd, &mut rc) }.is_ok() {
                let mut st = cell.borrow_mut();
                st.pressed_zone = HitZone::TitleDrag;
                st.pointer = Some(PointerAction::WindowMove {
                    start_cursor: cur,
                    start_win_x: rc.left,
                    start_win_y: rc.top,
                });
                // SAFETY: Captures mouse for smooth borderless window dragging.
                unsafe { SetCapture(hwnd) };
            }
        }
        HitZone::ItemGrip(id) => {
            if let Some(from_index) = from_idx_opt {
                let mut st = cell.borrow_mut();
                st.pressed_zone = HitZone::ItemGrip(id);
                st.pointer = Some(PointerAction::ReorderItem {
                    from_index,
                    target_index: from_index,
                });
                st.invalidate();
                // SAFETY: Captures mouse while reordering card vertically.
                unsafe { SetCapture(hwnd) };
            }
        }
        HitZone::DragAllPill => {
            let mut st = cell.borrow_mut();
            st.pressed_zone = HitZone::DragAllPill;
            st.pointer = Some(PointerAction::PendingDragOut {
                start_client: (x, y),
                item_id: None,
            });
            st.invalidate();
            // SAFETY: Captures mouse until drag threshold is crossed.
            unsafe { SetCapture(hwnd) };
        }
        HitZone::ItemRow(id) => {
            let mut st = cell.borrow_mut();
            st.pressed_zone = HitZone::ItemRow(id);
            st.pointer = Some(PointerAction::PendingDragOut {
                start_client: (x, y),
                item_id: Some(id),
            });
            st.invalidate();
            // SAFETY: Captures mouse until drag threshold is crossed.
            unsafe { SetCapture(hwnd) };
        }
        HitZone::None => {}
        interactive => {
            let mut st = cell.borrow_mut();
            st.pressed_zone = interactive;
            st.invalidate();
            // SAFETY: Tracks button press until mouse-up.
            unsafe { SetCapture(hwnd) };
        }
    }
}

fn handle_lbutton_up(hwnd: HWND, cell: &RefCell<AppState>, x: i32, y: i32) {
    let (prev_pointer, released_zone, hit_now, had_capture) = {
        let mut st = cell.borrow_mut();
        let prev_ptr = st.pointer.take();
        let had_cap = prev_ptr.is_some() || st.pressed_zone != HitZone::None;
        let pressed = std::mem::replace(&mut st.pressed_zone, HitZone::None);
        let (dx, dy) = st.px_to_dip(x, y);
        let current = st.current_layout().hit_test(dx, dy);
        st.hovered_zone = current;
        (prev_ptr, pressed, current, had_cap)
    };

    if had_capture {
        // SAFETY: Matches `SetCapture` in `WM_LBUTTONDOWN`.
        let _ = unsafe { ReleaseCapture() };
    }

    // Complete internal drag-to-reorder if active.
    if let Some(PointerAction::ReorderItem {
        from_index,
        target_index,
    }) = prev_pointer
    {
        let mut st = cell.borrow_mut();
        st.shelf.move_item(from_index, target_index);
        st.invalidate();
        return;
    }

    // Check screen-edge tuck after releasing a header window move (if not pinned).
    if let Some(PointerAction::WindowMove { .. }) = prev_pointer {
        let mut rc = RECT::default();
        // SAFETY: Reading post-move window rectangle.
        if unsafe { GetWindowRect(hwnd, &mut rc) }.is_ok() {
            let center = ScreenPoint {
                x: (rc.left + rc.right) / 2,
                y: (rc.top + rc.bottom) / 2,
            };
            let (work, _) = monitor_metrics_at(center);
            let mut st = cell.borrow_mut();
            if !st.pinned {
                if rc.left <= work.left + 8 {
                    st.tuck_to_edge(TuckEdge::Left);
                    return;
                } else if rc.right >= work.right - 8 {
                    st.tuck_to_edge(TuckEdge::Right);
                    return;
                }
            }
        }
        cell.borrow().invalidate();
        return;
    }

    if released_zone == HitZone::None || released_zone != hit_now {
        cell.borrow().invalidate();
        return;
    }

    match released_zone {
        HitZone::HideButton => {
            cell.borrow_mut().hide();
        }
        HitZone::PasteButton => {
            cell.borrow_mut().paste_from_clipboard();
        }
        HitZone::PinButton => {
            let mut st = cell.borrow_mut();
            st.pinned = !st.pinned;
            let s = st.strings();
            let msg = if st.pinned {
                s.pinned_note
            } else {
                s.unpinned_note
            };
            st.set_status_note(msg, StatusTone::Info, true);
            st.invalidate();
        }
        HitZone::SettingsButton => {
            let mut st = cell.borrow_mut();
            st.stop_hotkey_recording(true);
            st.view = match st.view {
                ViewMode::Shelf => ViewMode::Settings,
                ViewMode::Settings => ViewMode::Shelf,
            };
            st.clear_status_note();
            st.hovered_zone = HitZone::None;
            st.resize_to_fit();
        }
        HitZone::ClearButton => {
            cell.borrow_mut().perform_clear_with_undo();
        }
        HitZone::UndoButton => {
            cell.borrow_mut().perform_undo_clear();
        }
        HitZone::CopyButton => {
            let mut st = cell.borrow_mut();
            if let Some(text) = st.build_clipboard_text() {
                if clipboard::copy_unicode_text(Some(hwnd), &text).is_ok() {
                    let msg = st.strings().copied_to_clipboard;
                    st.set_status_note(msg, StatusTone::Success, true);
                    st.invalidate();
                }
            }
        }
        HitZone::ActionPill(action) => {
            let mut st = cell.borrow_mut();
            if st.busy_action.is_some() {
                st.invalidate();
                return;
            }
            st.refresh_missing_flags();
            let items: Vec<_> = st
                .shelf
                .items()
                .iter()
                .filter(|i| !st.missing_ids.contains(&i.id))
                .cloned()
                .collect();
            let submit_res = st.action_worker.as_ref().map(|w| w.submit(action, &items));
            match submit_res {
                Some(Ok(_)) => {
                    st.set_busy_action(Some(action));
                    st.set_status_note(format!("{}…", action.label()), StatusTone::Info, false);
                    st.invalidate();
                }
                Some(Err(err)) => {
                    st.set_status_note(format!("Action error: {err}"), StatusTone::Warning, true);
                    st.invalidate();
                }
                None => {}
            }
        }
        HitZone::ItemRemove(id) => {
            let mut st = cell.borrow_mut();
            st.shelf.remove(id);
            st.refresh_missing_flags();
            st.clear_status_note();
            st.resize_to_fit();
        }
        HitZone::ToggleShake => {
            let mut st = cell.borrow_mut();
            st.config.shake_enabled = !st.config.shake_enabled;
            if let Some(raw_input) = &st.raw_input {
                raw_input.set_enabled(st.config.shake_enabled);
            }
            st.save_config();
            st.clear_status_note();
            st.start_anim_timer();
            st.invalidate();
        }
        HitZone::ShakePresetButton(preset) => {
            let mut st = cell.borrow_mut();
            let new_cfg = preset.to_config();
            st.config.shake = new_cfg;
            if let Some(raw_input) = &st.raw_input {
                raw_input.set_config(new_cfg);
            }
            st.save_config();
            let label = st.strings().preset_label(preset);
            let msg = if st.strings().is_french {
                format!("Sensibilité : {label}")
            } else {
                format!("Sensitivity set to {label}")
            };
            st.set_status_note(msg, StatusTone::Success, true);
            st.invalidate();
        }
        HitZone::ToggleAutoHide => {
            let mut st = cell.borrow_mut();
            st.config.auto_hide_after_drag_out = !st.config.auto_hide_after_drag_out;
            st.save_config();
            st.clear_status_note();
            st.start_anim_timer();
            st.invalidate();
        }
        HitZone::ToggleStartup => {
            let mut st = cell.borrow_mut();
            let desired = !st.config.launch_at_startup;
            match startup::set_launch_at_startup(desired) {
                Ok(()) => {
                    st.config.launch_at_startup = desired;
                    st.save_config();
                    st.clear_status_note();
                    st.start_anim_timer();
                }
                Err(err) => {
                    tracing::error!("Failed to toggle launch at startup: {err}");
                    let msg = st.strings().startup_failed_note;
                    st.set_status_note(msg, StatusTone::Warning, true);
                }
            }
            st.invalidate();
        }
        HitZone::HotkeyRecord => {
            cell.borrow_mut().start_hotkey_recording();
        }
        HitZone::HotkeyCycle => {
            cell.borrow_mut().cycle_global_hotkey();
        }
        HitZone::LanguageButton(lang) => {
            let mut st = cell.borrow_mut();
            if st.config.language != lang {
                st.config.language = lang;
                st.save_config();
                st.clear_status_note();
                st.invalidate();
            }
        }
        HitZone::EdgeTab
        | HitZone::TitleDrag
        | HitZone::DragAllPill
        | HitZone::ItemGrip(_)
        | HitZone::ItemRow(_)
        | HitZone::None => {
            cell.borrow().invalidate();
        }
    }
}

fn handle_mouse_move(hwnd: HWND, cell: &RefCell<AppState>, x: i32, y: i32) {
    // Untuck immediately on hover when docked to the screen edge!
    {
        let mut st = cell.borrow_mut();
        if st.tucked != TuckEdge::None {
            st.untuck_in_place();
            return;
        }
        if !st.tracking_mouse_leave {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            // SAFETY: Valid `TRACKMOUSEEVENT` for our owned HWND.
            if unsafe { TrackMouseEvent(&mut tme) }.is_ok() {
                st.tracking_mouse_leave = true;
            }
        }
    }

    let action = cell.borrow().pointer;
    match action {
        Some(PointerAction::WindowMove {
            start_cursor,
            start_win_x,
            start_win_y,
        }) => {
            if let Some(cur) = cursor_pos() {
                let nx = start_win_x + (cur.x - start_cursor.x);
                let ny = start_win_y + (cur.y - start_cursor.y);
                // SAFETY: Moves window without activating or changing size.
                let _ = unsafe {
                    SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        nx,
                        ny,
                        0,
                        0,
                        SWP_NOACTIVATE | SWP_NOSIZE,
                    )
                };
            }
        }
        Some(PointerAction::ReorderItem {
            from_index,
            target_index,
        }) => {
            let mut st = cell.borrow_mut();
            let (_, dy) = st.px_to_dip(x, y);
            if let Some(next_target) = st.current_layout().reorder_target_index(dy) {
                if next_target != target_index {
                    st.pointer = Some(PointerAction::ReorderItem {
                        from_index,
                        target_index: next_target,
                    });
                    st.invalidate();
                }
            }
        }
        Some(PointerAction::PendingDragOut {
            start_client,
            item_id,
        }) => {
            // SAFETY: System drag thresholds (typically 4px).
            let (dx_thresh, dy_thresh) = unsafe {
                (
                    GetSystemMetrics(SM_CXDRAG).max(4),
                    GetSystemMetrics(SM_CYDRAG).max(4),
                )
            };
            if (x - start_client.0).abs() >= dx_thresh || (y - start_client.1).abs() >= dy_thresh {
                let drag_bundle = {
                    let mut st = cell.borrow_mut();
                    st.pointer = None;
                    st.pressed_zone = HitZone::None;
                    st.hovered_zone = HitZone::None;
                    st.invalidate();
                    st.build_drag_payload_and_ghost(item_id)
                };
                // SAFETY: Must release capture before `DoDragDrop`.
                let _ = unsafe { ReleaseCapture() };

                if let Some((payload, ghost)) = drag_bundle {
                    if let Some(dt) = &cell.borrow().drop_target {
                        dt.set_self_dragging(true);
                    }
                    let outcome = start_drag_out(hwnd, payload, ghost);
                    if let Some(dt) = &cell.borrow().drop_target {
                        dt.set_self_dragging(false);
                    }
                    match outcome {
                        Ok(
                            DragOutOutcome::Copied | DragOutOutcome::Moved | DragOutOutcome::Linked,
                        ) => {
                            let mut st = cell.borrow_mut();
                            let dragged_all = item_id.is_none() || st.shelf.len() <= 1;
                            if let Some(id) = item_id {
                                st.shelf.remove(id);
                            } else {
                                st.shelf.clear();
                                st.scroll_offset = 0;
                            }
                            st.refresh_missing_flags();
                            if dragged_all && st.config.auto_hide_after_drag_out && !st.pinned {
                                st.resize_to_fit();
                                st.hide();
                            } else {
                                st.resize_to_fit();
                            }
                        }
                        Ok(DragOutOutcome::Cancelled) => {}
                        Err(err) => {
                            tracing::error!("Drag-out failed: {err}");
                        }
                    }
                }
            }
        }
        None => {
            let mut st = cell.borrow_mut();
            let (dx, dy) = st.px_to_dip(x, y);
            let hit = st.current_layout().hit_test(dx, dy);
            if hit != st.hovered_zone {
                st.hovered_zone = hit;
                st.invalidate();
            }
        }
    }
}

fn paint_shelf_d2d(hwnd: HWND, cell: &RefCell<AppState>) {
    let mut ps = PAINTSTRUCT::default();
    // SAFETY: Standard Win32 `BeginPaint`/`EndPaint` pair validating the update region.
    unsafe {
        let _hdc = BeginPaint(hwnd, &mut ps);
    }

    if let Ok(mut st) = cell.try_borrow_mut() {
        let layout = st.current_layout();
        let strings = st.strings();
        let reorder_target = match st.pointer {
            Some(PointerAction::ReorderItem { target_index, .. }) => Some(target_index),
            _ => None,
        };
        let st_ref = &mut *st;
        let status_note = st_ref
            .status_note
            .as_ref()
            .map(|(msg, tone)| (msg.as_str(), *tone));
        let frame = RenderFrame {
            theme: st_ref.theme,
            backdrop: st_ref.backdrop,
            dpi: st_ref.dpi,
            strings,
            layout: &layout,
            items: st_ref.shelf.items(),
            missing_ids: &st_ref.missing_ids,
            config: &st_ref.config,
            pinned: st_ref.pinned,
            hotkey_active: st_ref.hotkey.is_some(),
            recording_hotkey: st_ref.recording_hotkey,
            reorder_target,
            hovered: st_ref.hovered_zone,
            pressed: st_ref.pressed_zone,
            drag_hover: st_ref.drag_hover,
            busy_action: st_ref.busy_action,
            progress_phase: st_ref.progress_phase,
            anim: st_ref.anim,
            status_note,
        };

        if let Some(thumbs) = &mut st_ref.thumbnails {
            if let Err(err) = st_ref.renderer.render(hwnd, &frame, thumbs) {
                tracing::warn!("Direct2D render error: {err}");
            }
        }
    }

    // SAFETY: Matches `BeginPaint`.
    unsafe {
        let _ = EndPaint(hwnd, &ps);
    }
}
