//! Non-blocking mouse Raw Input listener (`RIDEV_INPUTSINK`).
//!
//! Unlike `WH_MOUSE_LL`, Raw Input is completely asynchronous and never sits in
//! the synchronous OS input path — cursor stutter is impossible and no low-level
//! system hook is installed (avoiding anti-cheat interference).

use crate::traits::PlatformError;
use crate::windows::fullscreen::is_fullscreen_app_active;
use std::cell::RefCell;
use std::mem::size_of;
use std::rc::Rc;
use std::time::Instant;
use stow_core::shake::{ShakeConfig, ShakeDetector};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, HRAWINPUT, MOUSE_MOVE_ABSOLUTE, RAWINPUT,
    RAWINPUTDEVICE, RAWINPUTHEADER, RIDEV_INPUTSINK, RIDEV_REMOVE, RID_INPUT, RIM_TYPEMOUSE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, GetWindowLongPtrW,
    PostMessageW, RegisterClassW, SetWindowLongPtrW, CREATESTRUCTW, GWLP_USERDATA, HWND_MESSAGE,
    RI_MOUSE_LEFT_BUTTON_DOWN, RI_MOUSE_LEFT_BUTTON_UP, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_INPUT, WM_NCCREATE, WM_NCDESTROY, WNDCLASSW,
};

const HID_USAGE_PAGE_GENERIC: u16 = 0x01;
const HID_USAGE_GENERIC_MOUSE: u16 = 0x02;
const CLASS_NAME: windows::core::PCWSTR = w!("StowRawInputSink");

struct RawInputState {
    target_hwnd: HWND,
    summon_msg: u32,
    enabled: bool,
    detector: ShakeDetector,
    epoch: Instant,
    last_abs: Option<(i32, i32)>,
}

/// Owns a hidden `HWND_MESSAGE` window receiving asynchronous `WM_INPUT` mouse
/// packets and posting `summon_msg` to `target_hwnd` when a valid drag-shake
/// occurs outside of fullscreen games.
pub struct RawInputListener {
    hwnd: HWND,
    state: Rc<RefCell<RawInputState>>,
}

impl std::fmt::Debug for RawInputListener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RawInputListener")
            .field("hwnd", &self.hwnd)
            .finish()
    }
}

impl RawInputListener {
    /// Registers a `RIDEV_INPUTSINK` mouse listener on the current thread's
    /// Win32 message loop.
    pub fn new(
        target_hwnd: HWND,
        summon_msg: u32,
        config: ShakeConfig,
        enabled: bool,
    ) -> Result<Self, PlatformError> {
        let state = Rc::new(RefCell::new(RawInputState {
            target_hwnd,
            summon_msg,
            enabled,
            detector: ShakeDetector::new(config),
            epoch: Instant::now(),
            last_abs: None,
        }));

        // SAFETY: Standard Win32 message-only window class registration and
        // creation; `state_ptr` is transferred to `WM_NCCREATE` and reclaimed
        // in `WM_NCDESTROY`.
        let hwnd = unsafe {
            let hinstance = GetModuleHandleW(None)
                .map_err(|e| PlatformError::Os(format!("GetModuleHandleW failed: {e}")))?;

            let wc = WNDCLASSW {
                lpfnWndProc: Some(raw_input_wndproc),
                hInstance: hinstance.into(),
                lpszClassName: CLASS_NAME,
                ..Default::default()
            };
            // Ignore ERROR_CLASS_ALREADY_EXISTS if registered previously.
            let _ = RegisterClassW(&wc);

            let state_ptr = Rc::into_raw(Rc::clone(&state)) as *const std::ffi::c_void;
            let created = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                CLASS_NAME,
                w!(""),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                None,
                hinstance,
                Some(state_ptr),
            );
            match created {
                Ok(hwnd) => hwnd,
                Err(e) => {
                    // Reclaim the Rc clone since WM_NCDESTROY won't run if creation failed.
                    let _ = Rc::from_raw(state_ptr as *const RefCell<RawInputState>);
                    return Err(PlatformError::Os(format!(
                        "CreateWindowExW(HWND_MESSAGE) failed: {e}"
                    )));
                }
            }
        };

        let device = RAWINPUTDEVICE {
            usUsagePage: HID_USAGE_PAGE_GENERIC,
            usUsage: HID_USAGE_GENERIC_MOUSE,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: hwnd,
        };

        // SAFETY: `device` is a valid `RAWINPUTDEVICE` targeting our `HWND_MESSAGE`.
        if let Err(e) =
            unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) }
        {
            // SAFETY: Clean up the window if registration fails.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return Err(PlatformError::Os(format!(
                "RegisterRawInputDevices failed: {e}"
            )));
        }

        Ok(Self { hwnd, state })
    }

    pub fn set_enabled(&self, enabled: bool) {
        let mut st = self.state.borrow_mut();
        st.enabled = enabled;
        if !enabled {
            st.detector.on_drag_end();
        }
    }

    pub fn set_config(&self, config: ShakeConfig) {
        self.state.borrow_mut().detector.set_config(config);
    }
}

impl Drop for RawInputListener {
    fn drop(&mut self) {
        let remove = RAWINPUTDEVICE {
            usUsagePage: HID_USAGE_PAGE_GENERIC,
            usUsage: HID_USAGE_GENERIC_MOUSE,
            dwFlags: RIDEV_REMOVE,
            hwndTarget: HWND::default(),
        };
        // SAFETY: Unregistering raw input and destroying our owned message window.
        unsafe {
            let _ = RegisterRawInputDevices(&[remove], size_of::<RAWINPUTDEVICE>() as u32);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

// SAFETY: Standard Win32 window procedure registered with `RegisterClassExW`;
// `hwnd`, `msg`, `wparam`, and `lparam` are supplied by the OS dispatcher.
unsafe extern "system" fn raw_input_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            // SAFETY: `lparam` points to `CREATESTRUCTW` during `WM_NCCREATE`.
            let cs = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
            // SAFETY: Storing our `Rc` pointer in `GWLP_USERDATA`.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            }
            // SAFETY: Forward to default proc.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_INPUT => {
            // SAFETY: Retrieving the state pointer stored in `WM_NCCREATE`.
            let ptr =
                unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<RawInputState>;
            if !ptr.is_null() {
                // SAFETY: Valid for the lifetime of the window until `WM_NCDESTROY`.
                let cell = unsafe { &*ptr };
                handle_raw_input(cell, lparam);
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            // SAFETY: Reclaim the `Rc` stored in `GWLP_USERDATA` exactly once.
            let ptr =
                unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<RawInputState>;
            if !ptr.is_null() {
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Rc::from_raw(ptr));
                }
            }
            // SAFETY: Forward to default proc.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        _ => {
            // SAFETY: Standard Win32 default handling.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

fn handle_raw_input(cell: &RefCell<RawInputState>, lparam: LPARAM) {
    // Zero-allocation stack buffer for mouse RAWINPUT packets.
    let mut raw = RAWINPUT::default();
    let mut size = size_of::<RAWINPUT>() as u32;

    // SAFETY: `raw` is properly aligned and sized for `RAWINPUT`.
    let read = unsafe {
        GetRawInputData(
            HRAWINPUT(lparam.0 as *mut std::ffi::c_void),
            RID_INPUT,
            Some(&mut raw as *mut RAWINPUT as *mut std::ffi::c_void),
            &mut size,
            size_of::<RAWINPUTHEADER>() as u32,
        )
    };
    if read == u32::MAX || raw.header.dwType != RIM_TYPEMOUSE.0 {
        return;
    }

    // SAFETY: We verified `dwType == RIM_TYPEMOUSE`.
    let mouse = unsafe { raw.data.mouse };
    // SAFETY: Accessing the standard Win32 union variant for mouse button flags.
    let button_flags = unsafe { mouse.Anonymous.Anonymous.usButtonFlags } as u32;
    let flags = mouse.usFlags.0;

    let mut st = cell.borrow_mut();
    if !st.enabled {
        return;
    }

    let now_ms = st.epoch.elapsed().as_millis() as u64;

    if (button_flags & RI_MOUSE_LEFT_BUTTON_DOWN) != 0 {
        // Short-circuit immediately during fullscreen games to keep CPU near zero.
        if !is_fullscreen_app_active() {
            st.detector.on_drag_start(now_ms);
            st.last_abs = None;
        }
    }
    if (button_flags & RI_MOUSE_LEFT_BUTTON_UP) != 0 {
        st.detector.on_drag_end();
        st.last_abs = None;
        return;
    }

    if !st.detector.is_dragging() {
        // Fallback for Precision Touchpad tap-and-drag or drags started across
        // focus/UAC transitions where `RI_MOUSE_LEFT_BUTTON_DOWN` was not observed.
        // SAFETY: Read-only key state query.
        let lbutton_down = unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 };
        if lbutton_down && !is_fullscreen_app_active() {
            st.detector.on_drag_start(now_ms);
            st.last_abs = None;
        } else {
            return;
        }
    }

    let (dx, dy) = if (flags & MOUSE_MOVE_ABSOLUTE.0) != 0 {
        let cur = (mouse.lLastX, mouse.lLastY);
        let delta = if let Some(prev) = st.last_abs {
            // SAFETY: Read-only virtual screen dimensions.
            let (vw, vh) = unsafe {
                (
                    GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1) as f32,
                    GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1) as f32,
                )
            };
            (
                (cur.0 - prev.0) as f32 * vw / 65535.0,
                (cur.1 - prev.1) as f32 * vh / 65535.0,
            )
        } else {
            (0.0, 0.0)
        };
        st.last_abs = Some(cur);
        delta
    } else {
        (mouse.lLastX as f32, mouse.lLastY as f32)
    };

    if st.detector.push_delta(dx, dy, now_ms) {
        // Double-check the button is still physically held (guards against a missed
        // button-up during UAC/lockscreen transitions) and no fullscreen game started.
        // SAFETY: Read-only key state query.
        let lbutton_down = unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 };
        if !lbutton_down {
            st.detector.on_drag_end();
            return;
        }
        if is_fullscreen_app_active() {
            return;
        }

        let target = st.target_hwnd;
        let msg = st.summon_msg;
        drop(st);
        // SAFETY: Posting our custom summon message asynchronously to the shelf HWND.
        let _ = unsafe { PostMessageW(target, msg, WPARAM(0), LPARAM(0)) };
    }
}
