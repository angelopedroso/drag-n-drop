use std::{
    cell::{Cell, RefCell},
    mem,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager};
use windows::{
    core::{w, Error, Result},
    Win32::{
        Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST},
        System::{
            LibraryLoader::GetModuleHandleW,
            Ole::{OleInitialize, OleUninitialize, RegisterDragDrop, RevokeDragDrop},
        },
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL,
                MOD_NOREPEAT, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON, VK_SPACE,
            },
            WindowsAndMessaging::*,
        },
    },
};

use super::{ole, publish, receive, ShelfState, QUICK, SHELF};

const TIMER: usize = 1;
const HOTKEY: i32 = 1;
const PRESS: u32 = WM_APP + 1;
const MOVED: u32 = WM_APP + 2;
const RELEASED: u32 = WM_APP + 3;
const DROP_GRACE: Duration = Duration::from_millis(230);
const QUICK_SIZE: (i32, i32) = (234, 80);
const SHELF_SIZE: (i32, i32) = (386, 438);

thread_local! {
    static REGISTRATION: RefCell<Option<Registration>> = const { RefCell::new(None) };
    static TRACKER: Cell<HookTracker> = const { Cell::new(HookTracker {
        receiver: HWND(std::ptr::null_mut()), origin: None, moved: false
    }) };
}

#[derive(Clone, Copy)]
struct HookTracker {
    receiver: HWND,
    origin: Option<POINT>,
    moved: bool,
}

#[derive(Clone, Copy)]
struct Press {
    origin: POINT,
    explorer: bool,
}

#[derive(Default)]
struct Gesture {
    press: Option<Press>,
    active: bool,
    released: Option<Instant>,
}

struct Receiver {
    app: AppHandle,
    hwnd: HWND,
    shelf: HWND,
    quick: HWND,
    hooked: Cell<bool>,
    gesture: RefCell<Gesture>,
}

struct OleApartment;

impl Drop for OleApartment {
    fn drop(&mut self) {
        unsafe { OleUninitialize() };
    }
}

struct Registration {
    receiver: Box<Receiver>,
    hotkey: bool,
    hook: HHOOK,
    _apartment: OleApartment,
}

impl Drop for Registration {
    fn drop(&mut self) {
        TRACKER.with(|tracker| {
            tracker.set(HookTracker {
                receiver: HWND::default(),
                origin: None,
                moved: false,
            })
        });
        let hwnd = self.receiver.hwnd;
        unsafe {
            if !self.hook.is_invalid() {
                let _ = UnhookWindowsHookEx(self.hook);
            }
            let _ = KillTimer(hwnd, TIMER);
            if self.hotkey {
                let _ = UnregisterHotKey(hwnd, HOTKEY);
            }
            let _ = RevokeDragDrop(hwnd);
            let _ = DestroyWindow(hwnd);
        }
    }
}

pub fn install(app: AppHandle) -> Result<bool> {
    unsafe { OleInitialize(None)? };
    let apartment = OleApartment;
    let shelf = window_handle(&app, SHELF)?;
    let quick = window_handle(&app, QUICK)?;
    let instance: HINSTANCE = unsafe { GetModuleHandleW(None) }?.into();
    let class = w!("DragNDrop.Tauri.DropReceiver");
    let definition = WNDCLASSW {
        hInstance: instance,
        lpfnWndProc: Some(window_proc),
        lpszClassName: class,
        ..Default::default()
    };
    if unsafe { RegisterClassW(&definition) } == 0 {
        return Err(Error::from_win32());
    }
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED,
            class,
            w!(""),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            instance,
            None,
        )?
    };
    let mut registration = Registration {
        receiver: Box::new(Receiver {
            app: app.clone(),
            hwnd,
            shelf,
            quick,
            hooked: Cell::new(false),
            gesture: RefCell::new(Gesture::default()),
        }),
        hotkey: false,
        hook: HHOOK::default(),
        _apartment: apartment,
    };
    unsafe {
        SetWindowLongPtrW(
            hwnd,
            GWLP_USERDATA,
            (&*registration.receiver as *const Receiver) as isize,
        );
        // An invisible alpha of one keeps the HWND hit-testable by OLE over WebView2.
        SetLayeredWindowAttributes(hwnd, COLORREF(0), 1, LWA_ALPHA)?;
    }
    let hover_app = app.clone();
    let drop_app = app.clone();
    let target = ole::target(
        ole::Formats::register(),
        ole::DropCallbacks {
            preview: Box::new(move |hovering| {
                let _ = hover_app.emit("shelf-hover", hovering);
            }),
            receive: Box::new(move |batch| receive(&drop_app, batch)),
            exporting: app.state::<ShelfState>().exporting.clone(),
        },
    );
    unsafe {
        RegisterDragDrop(hwnd, &target)?;
        if SetTimer(hwnd, TIMER, 16, None) == 0 {
            return Err(Error::from_win32());
        }
        registration.hotkey = RegisterHotKey(
            hwnd,
            HOTKEY,
            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            VK_SPACE.0.into(),
        )
        .is_ok();
        TRACKER.with(|tracker| {
            tracker.set(HookTracker {
                receiver: hwnd,
                origin: None,
                moved: false,
            })
        });
        if let Ok(hook) = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), instance, 0) {
            registration.hook = hook;
            registration.receiver.hooked.set(true);
        }
    }
    let hotkey = registration.hotkey;
    REGISTRATION.with(|slot| slot.replace(Some(registration)));
    Ok(hotkey)
}

fn window_handle(app: &AppHandle, label: &str) -> Result<HWND> {
    app.get_webview_window(label)
        .and_then(|window| window.hwnd().ok())
        .map(|handle| HWND(handle.0))
        .ok_or_else(Error::from_win32)
}

pub fn shutdown() {
    REGISTRATION.with(|slot| drop(slot.replace(None)));
}

pub fn open_shelf() {
    REGISTRATION.with_borrow(|slot| {
        if let Some(registration) = slot {
            registration.receiver.open();
        }
    });
}

pub fn hide_shelf() {
    REGISTRATION.with_borrow(|slot| {
        if let Some(registration) = slot {
            registration.receiver.hide();
        }
    });
}

impl Receiver {
    fn open(&self) {
        hide_window(self.quick);
        if !visible(self.shelf) {
            dock(self.shelf, cursor().unwrap_or_default(), SHELF_SIZE);
        }
        let _ = unsafe { SetForegroundWindow(self.shelf) };
        publish(&self.app);
        if self.gesture.borrow().active {
            self.position_receiver(self.shelf);
        }
    }

    fn hide(&self) {
        hide_window(self.shelf);
        self.finish_gesture();
    }

    fn press(&self, point: POINT) {
        if self.gesture.borrow().released.is_some() {
            self.finish_gesture();
        }
        let under = unsafe { WindowFromPoint(point) };
        let root = unsafe { GetAncestor(under, GA_ROOT) };
        let mut gesture = self.gesture.borrow_mut();
        if ![self.hwnd, self.shelf, self.quick].contains(&root) {
            gesture.press = Some(Press {
                origin: point,
                explorer: explorer_surface(under, root),
            });
        }
    }

    fn release(&self) {
        let mut gesture = self.gesture.borrow_mut();
        gesture.press = None;
        if gesture.active {
            gesture.released.get_or_insert_with(Instant::now);
        }
    }

    fn finish_gesture(&self) {
        *self.gesture.borrow_mut() = Gesture::default();
        hide_window(self.hwnd);
        hide_window(self.quick);
        let _ = self.app.emit("shelf-hover", false);
    }

    fn observe(&self, point: POINT) {
        if self
            .app
            .state::<ShelfState>()
            .exporting
            .load(Ordering::Acquire)
        {
            return;
        }
        if self
            .gesture
            .borrow()
            .released
            .is_some_and(|instant| instant.elapsed() >= DROP_GRACE)
        {
            self.finish_gesture();
        }
        let escape = unsafe { GetAsyncKeyState(i32::from(VK_ESCAPE.0)) } < 0;
        if escape {
            if self.gesture.borrow().active {
                self.finish_gesture();
            }
            return;
        }
        if !self.hooked.get() {
            if primary_down() {
                if self.gesture.borrow().press.is_none() {
                    self.press(point);
                }
            } else {
                self.release();
                return;
            }
        }
        let gesture = self.gesture.borrow();
        let Some(press) = gesture.press else { return };
        if gesture.active || !moved(press.origin, point) || !has_drag_signal(press.explorer) {
            return;
        }
        drop(gesture);
        let target = if visible(self.shelf) {
            self.shelf
        } else if self
            .app
            .state::<ShelfState>()
            .automatic
            .load(Ordering::Relaxed)
        {
            dock(self.quick, point, QUICK_SIZE);
            self.quick
        } else {
            return;
        };
        self.gesture.borrow_mut().active = true;
        self.position_receiver(target);
    }

    fn position_receiver(&self, target: HWND) {
        let mut rectangle = RECT::default();
        if unsafe { GetWindowRect(target, &mut rectangle) }.is_ok() {
            show_at(
                self.hwnd,
                rectangle.left,
                rectangle.top,
                rectangle.right - rectangle.left,
                rectangle.bottom - rectangle.top,
            );
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let Some(receiver) = (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Receiver).as_ref()
    else {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    };
    match message {
        WM_TIMER if wparam.0 == TIMER => {
            if let Some(point) = cursor() {
                receiver.observe(point);
            }
        }
        PRESS => receiver.press(msg_point(wparam, lparam)),
        MOVED => receiver.observe(msg_point(wparam, lparam)),
        RELEASED => receiver.release(),
        WM_HOTKEY if wparam.0 == HOTKEY as usize => {
            if visible(receiver.shelf) {
                receiver.hide();
            } else {
                receiver.open();
            }
        }
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => return LRESULT(HTCLIENT as isize),
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            return DefWindowProcW(hwnd, message, wparam, lparam);
        }
        _ => return DefWindowProcW(hwnd, message, wparam, lparam),
    }
    LRESULT(0)
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let point = (*(lparam.0 as *const MSLLHOOKSTRUCT)).pt;
        let message = wparam.0 as u32;
        let (down, up) = if GetSystemMetrics(SM_SWAPBUTTON) == 0 {
            (WM_LBUTTONDOWN, WM_LBUTTONUP)
        } else {
            (WM_RBUTTONDOWN, WM_RBUTTONUP)
        };
        TRACKER.with(|tracker| {
            let mut state = tracker.get();
            let signal = match message {
                msg if msg == down => {
                    state.origin = Some(point);
                    state.moved = false;
                    PRESS
                }
                msg if msg == up => {
                    state.origin = None;
                    state.moved = false;
                    RELEASED
                }
                WM_MOUSEMOVE
                    if !state.moved && state.origin.is_some_and(|origin| moved(origin, point)) =>
                {
                    state.moved = true;
                    MOVED
                }
                _ => return,
            };
            tracker.set(state);
            let _ = PostMessageW(
                state.receiver,
                signal,
                WPARAM(point.x as usize),
                LPARAM(point.y as isize),
            );
        });
    }
    CallNextHookEx(None, code, wparam, lparam)
}

fn msg_point(wparam: WPARAM, lparam: LPARAM) -> POINT {
    POINT {
        x: wparam.0 as i32,
        y: lparam.0 as i32,
    }
}

pub fn primary_down() -> bool {
    let button = if unsafe { GetSystemMetrics(SM_SWAPBUTTON) } == 0 {
        VK_LBUTTON
    } else {
        VK_RBUTTON
    };
    unsafe { GetAsyncKeyState(i32::from(button.0)) < 0 }
}

fn visible(hwnd: HWND) -> bool {
    unsafe { IsWindowVisible(hwnd).as_bool() }
}

fn hide_window(hwnd: HWND) {
    let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
}

fn show_at(window: HWND, x: i32, y: i32, width: i32, height: i32) {
    let _ = unsafe {
        SetWindowPos(
            window,
            HWND_TOPMOST,
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )
    };
}

fn dock(window: HWND, point: POINT, size: (i32, i32)) {
    let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(monitor, &mut info).as_bool() } {
        return;
    }
    let (mut dpi, mut vertical) = (96, 96);
    let _ = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut vertical) };
    let scale = |value| (value * dpi as i32 + 48) / 96;
    let (width, height, margin) = (scale(size.0), scale(size.1), scale(12));
    show_at(
        window,
        (info.rcWork.right - width - margin).max(info.rcWork.left),
        (info.rcWork.bottom - height - margin).max(info.rcWork.top),
        width,
        height,
    );
}

fn cursor() -> Option<POINT> {
    let mut point = POINT::default();
    unsafe { GetCursorPos(&mut point).ok()? };
    Some(point)
}

fn moved(from: POINT, to: POINT) -> bool {
    from.x.abs_diff(to.x) >= 7 || from.y.abs_diff(to.y) >= 7
}

fn class_name(window: HWND) -> String {
    if window.is_invalid() {
        return String::new();
    }
    let mut name = [0u16; 96];
    let length = unsafe { GetClassNameW(window, &mut name) }.max(0) as usize;
    String::from_utf16_lossy(&name[..length])
}

fn explorer_surface(mut child: HWND, root: HWND) -> bool {
    if !matches!(
        class_name(root).as_str(),
        "CabinetWClass" | "ExploreWClass" | "Progman" | "WorkerW"
    ) {
        return false;
    }
    for _ in 0..10 {
        if child.is_invalid() || child == root {
            break;
        }
        if matches!(
            class_name(child).as_str(),
            "SHELLDLL_DefView" | "SysListView32" | "DirectUIHWND"
        ) {
            return true;
        }
        child = unsafe { GetParent(child) }.unwrap_or_default();
    }
    false
}

fn has_drag_signal(explorer: bool) -> bool {
    if unsafe { FindWindowW(w!("SysDragImage"), None) }.is_ok_and(visible) {
        return true;
    }
    let mut gui = GUITHREADINFO {
        cbSize: mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetGUIThreadInfo(0, &mut gui) }.is_err() {
        return explorer;
    }
    let capture = class_name(gui.hwndCapture).to_ascii_lowercase();
    if capture.contains("dragdrop")
        || capture.contains("oledrag")
        || capture == "olemainthreadwndclass"
    {
        return true;
    }
    let other_operation = GUI_INMOVESIZE | GUI_INMENUMODE | GUI_SYSTEMMENUMODE | GUI_POPUPMENUMODE;
    explorer && gui.flags.0 & other_operation.0 == 0
}
