use crate::{DockPopup, session::Key, surface::SHOW_PANEL};
use slint::ComponentHandle;
use std::{
    cell::OnceCell,
    sync::atomic::{AtomicUsize, Ordering},
};
use windows_sys::Win32::{
    Foundation::*, Graphics::Gdi::*, System::Threading::*, UI::WindowsAndMessaging::*,
};

thread_local! {
    static MENU:OnceCell<DockPopup>=const{OnceCell::new()};
}
static HANDLE_ID: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn frameless(
    h: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    unsafe {
        match msg {
            WM_NCPAINT | WM_NCCALCSIZE => return 0,
            WM_NCACTIVATE => return 1,
            WM_STYLECHANGING if wp as i32 == GWL_STYLE && lp != 0 => {
                let flags = &mut *(lp as *mut STYLESTRUCT);
                flags.styleNew = (flags.styleNew
                    & !(WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX))
                    | WS_POPUP;
            }
            WM_NCDESTROY => {
                RemoveWindowSubclass(h, Some(frameless), id);
            }
            _ => {}
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}
pub fn dismiss_if_open() -> bool {
    if HANDLE_ID.load(Ordering::Acquire) == 0 {
        return false;
    }
    let _ = slint::invoke_from_event_loop(hide);
    true
}
pub fn init() -> anyhow::Result<()> {
    let menu = DockPopup::new()?;
    MENU.with(|c| {
        let _ = c.set(menu);
    });
    Ok(())
}
fn hide() {
    HANDLE_ID.store(0, Ordering::Release);
    MENU.with(|cell| {
        if let Some(menu) = cell.get() {
            menu.set_ready(false);
            let _ = menu.hide();
        }
    });
}

pub fn outside(p: POINT) {
    let id = HANDLE_ID.load(Ordering::Acquire);
    if id != 0 && unsafe { GetAncestor(WindowFromPoint(p), GA_ROOT) } as usize != id {
        let _ = slint::invoke_from_event_loop(move || {
            if HANDLE_ID.load(Ordering::Acquire) == id {
                hide();
            }
        });
    }
}

fn name(key: Key) -> String {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, key.pid);
        if !process.is_null() {
            let mut buf = [0u16; 1024];
            let mut n = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut n);
            CloseHandle(process);
            if ok != 0 {
                let path = String::from_utf16_lossy(&buf[..n as usize]);
                let base = path.rsplit('\\').next().unwrap_or_default();
                return base.strip_suffix(".exe").unwrap_or(base).to_owned();
            }
        }
        crate::desktop::title(key.hwnd())
    }
}

pub fn open(canvas: usize, key: Option<Key>, x: i32, top: i32) {
    let _ = slint::invoke_from_event_loop(move || {
        if HANDLE_ID.load(Ordering::Acquire) != 0 {
            hide();
        }
        let Some(menu) = MENU.with(|c| c.get().map(ComponentHandle::clone_strong)) else {
            return;
        };
        menu.set_chosen(-1);
        menu.set_confirm(false);
        menu.set_error_text("".into());
        let key = key.filter(|k| k.alive());
        let count = if let Some(k) = key {
            let minimized = unsafe { IsIconic(k.hwnd()) != 0 };
            let active = unsafe { GetForegroundWindow() == k.hwnd() };
            menu.set_app_minimized(minimized);
            let state = if minimized {
                "Свёрнуто"
            } else if active {
                "Активно"
            } else {
                "Открыто"
            };
            menu.set_detail(format!("{state}   ·   PID {}", k.pid).into());
            menu.set_name(name(k).into());
            menu.set_logo(crate::panel::icon(k));
            if k.pid == std::process::id() { 3 } else { 4 }
        } else {
            menu.set_logo(crate::panel::icon(Key {
                id: 0,
                pid: 0,
                thread: 0,
            }));
            menu.set_name("EverWM".into());
            menu.set_detail("Панель задач".into());
            2
        };
        menu.set_count(count);
        let weak = menu.as_weak();
        menu.on_dismiss(hide);
        menu.on_select(move |action| {
            let Some(u) = weak.upgrade() else { return };
            match action {
                0 | 1 => {
                    hide();
                    unsafe {
                        PostMessageW(
                            canvas as HWND,
                            SHOW_PANEL,
                            if action == 0 { 4 } else { 0 },
                            0,
                        );
                    }
                }
                2..=4 => {
                    let Some(k) = key.filter(|k| k.alive()) else {
                        hide();
                        return;
                    };
                    if action == 3 {
                        u.set_confirm(true);
                        return;
                    }
                    if action == 4 {
                        if !u.get_confirm() {
                            return;
                        }
                        if let Err(e) = crate::shell::end_task(k) {
                            u.set_error_text(e.to_string().into());
                            return;
                        }
                    } else if unsafe { PostMessageW(k.hwnd(), WM_CLOSE, 0, 0) } == 0 {
                        u.set_error_text("Windows не разрешила закрыть окно".into());
                        return;
                    }
                    hide();
                }
                _ => {}
            }
        });
        menu.window().on_close_requested(|| {
            let _ = slint::invoke_from_event_loop(hide);
            slint::CloseRequestResponse::HideWindow
        });
        let position = |scale: f32| {
            let w = (278. * scale).round() as i32;
            let h = (match count {
                4 => 253.,
                3 => 211.,
                _ => 157.,
            } * scale)
                .round() as i32;
            let left = (x - w / 2).clamp(4, (crate::desktop::primary().x as i32 - w - 4).max(4));
            (left, (top - h - (9. * scale) as i32).max(4), w, h)
        };
        let (left, y, _, _) = position(1.);
        menu.window()
            .set_position(slint::PhysicalPosition::new(left, y));
        if menu.show().is_err() {
            return;
        }
        let scale = menu.window().scale_factor();
        let (left, y, width, height) = position(scale);
        menu.window()
            .set_position(slint::PhysicalPosition::new(left, y));
        unsafe {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            let native = menu.window().window_handle();
            let Ok(RawWindowHandle::Win32(win)) = native.window_handle().map(|w| w.as_raw()) else {
                return;
            };
            let h = win.hwnd.get() as HWND;
            windows_sys::Win32::UI::Shell::SetWindowSubclass(h, Some(frameless), 0xefa, 0);
            // A frameless winit window can retain WS_CAPTION and draw a
            // classic title bar over our header on the next activation.
            let style = GetWindowLongW(h, GWL_STYLE) as u32;
            SetWindowLongW(
                h,
                GWL_STYLE,
                ((style
                    & !(WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX))
                    | WS_POPUP) as i32,
            );
            let flags = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            SetWindowLongW(
                h,
                GWL_EXSTYLE,
                ((flags & !(WS_EX_APPWINDOW | WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE))
                    | WS_EX_TOOLWINDOW) as i32,
            );
            let d = (32. * scale).round() as i32;
            let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, d, d);
            if SetWindowRgn(h, region, 1) == 0 {
                DeleteObject(region);
            }
            SetWindowPos(
                h,
                HWND_TOPMOST,
                left,
                y,
                width,
                height,
                SWP_SHOWWINDOW | SWP_FRAMECHANGED,
            );
            SetForegroundWindow(h);
            HANDLE_ID.store(h as usize, Ordering::Release);
        }
        menu.set_ready(true);
    });
}
