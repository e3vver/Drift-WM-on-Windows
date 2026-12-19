use crate::{
    App, Tile,
    engine::{Command, Control, Snapshot},
    session::Key,
    space::{Area, Preferences},
};
use slint::{ComponentHandle, Image, ModelRc, SharedPixelBuffer, VecModel};
use std::{collections::HashMap, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::*,
    System::{SystemInformation::GetTickCount64, Threading::GetCurrentThreadId},
    UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, VK_D, VK_LWIN, VK_RWIN},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
    },
};
use windows_sys::Win32::{Graphics::Gdi::*, UI::WindowsAndMessaging::*};

// Show Desktop is handled by Explorer. Observe only our own window's
// minimize/deactivation messages, without owning or suppressing Win+D.
const PANEL: windows_sys::core::PCWSTR = windows_sys::core::w!("EverWM.Settings");
pub fn is_panel(h: HWND) -> bool {
    unsafe { !GetPropW(h, PANEL).is_null() }
}
const CHECK_DESKTOP: usize = 0xE73;
const WIN_D: windows_sys::core::PCWSTR = windows_sys::core::w!("EverWM.ShowDesktop");
unsafe extern "system" fn watch(
    h: HWND,
    m: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        if matches!(
            m,
            WM_ACTIVATE | WM_KILLFOCUS | WM_SYSCOMMAND | WM_SIZE | WM_WINDOWPOSCHANGING
        ) && (GetAsyncKeyState(VK_LWIN as i32) < 0 || GetAsyncKeyState(VK_RWIN as i32) < 0)
            && GetAsyncKeyState(VK_D as i32) < 0
        {
            SetPropW(h, WIN_D, GetTickCount64() as HANDLE);
            SetTimer(h, CHECK_DESKTOP, 180, None);
        }
        let recent = GetPropW(h, WIN_D) as u64;
        if m == WM_SYSCOMMAND
            && wp as u32 & 0xfff0 == SC_MINIMIZE
            && recent != 0
            && GetTickCount64().saturating_sub(recent) < 500
        {
            return 0;
        }
        if m == WM_SIZE && wp as u32 == SIZE_MINIMIZED {
            // Explorer can deliver SIZE_MINIMIZED after both keys are up.
            SetTimer(h, CHECK_DESKTOP, 185, None);
        }
        if m == WM_TIMER && wp == CHECK_DESKTOP {
            KillTimer(h, CHECK_DESKTOP);
            RemovePropW(h, WIN_D);
            let desktop = matches!(
                crate::desktop::class(GetForegroundWindow()).as_str(),
                "Progman" | "WorkerW" | "SHELLDLL_DefView" | "SysListView32"
            );
            if IsWindowVisible(h) != 0 && (recent != 0 || desktop) {
                if IsIconic(h) != 0 {
                    ShowWindow(h, SW_SHOWNOACTIVATE);
                }
                SetWindowPos(
                    h,
                    HWND_TOP,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                );
            }
            return 0;
        }
        if matches!(m, WM_EXITSIZEMOVE | WM_SHOWWINDOW | WM_ACTIVATE | WM_SIZE) {
            crate::input::panel_changed();
        }
        if m == WM_NCDESTROY {
            RemovePropW(h, PANEL);
            RemovePropW(h, WIN_D);
            RemoveWindowSubclass(h, Some(watch), id);
        }
        DefSubclassProc(h, m, wp, lp)
    }
}
pub fn watch_panel() {
    unsafe extern "system" fn find(h: HWND, _: LPARAM) -> i32 {
        if crate::desktop::title(h) == "EverWM" {
            unsafe {
                SetWindowSubclass(h, Some(watch), CHECK_DESKTOP, 0);
                SetPropW(h, PANEL, h);
                // An explicit tray/hotkey request must recover parked settings.
                if let Some(area) = crate::desktop::bounds(h) {
                    let screen = crate::desktop::screen();
                    if !(Area {
                        pos: area.pos - screen.pos,
                        size: area.size,
                    })
                    .visible(screen.size)
                    {
                        let (x, y) = (crate::desktop::primary() - area.size).scale(0.5).pixels();
                        SetWindowPos(
                            h,
                            HWND_TOP,
                            x.max(0),
                            y.max(0),
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                }
                crate::input::panel_changed();
            }
            return 0;
        }
        1
    }
    unsafe {
        EnumThreadWindows(GetCurrentThreadId(), Some(find), 0);
    }
}

pub fn icon(key: Key) -> Image {
    if key.pid == 0 || key.pid == std::process::id() {
        let icon = SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
            include_bytes!("icons/ever.rgba"),
            32,
            32,
        );
        return Image::from_rgba8(icon);
    }
    unsafe {
        let mut ico = GetClassLongPtrW(key.hwnd(), GCLP_HICON) as HICON;
        if ico.is_null() && key.alive() {
            let mut ptr = 0;
            SendMessageTimeoutW(
                key.hwnd(),
                WM_GETICON,
                ICON_BIG as usize,
                0,
                SMTO_ABORTIFHUNG,
                10,
                &mut ptr,
            );
            ico = ptr as HICON;
        }
        if ico.is_null() {
            ico = LoadIconW(null_mut(), IDI_APPLICATION);
        }
        let dc = CreateCompatibleDC(null_mut());
        let mut pixels = null_mut();
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: 32,
                biHeight: -32,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0);
        if bitmap.is_null() {
            DeleteDC(dc);
            return Image::default();
        }
        SelectObject(dc, bitmap);
        std::ptr::write_bytes(pixels.cast::<u8>(), 0, 32 * 32 * 4);
        DrawIconEx(dc, 0, 0, ico, 32, 32, 0, null_mut(), DI_NORMAL);
        GdiFlush();
        let mut out = SharedPixelBuffer::<slint::Rgba8Pixel>::new(32, 32);
        for (px, p) in out.make_mut_slice().iter_mut().zip(
            std::slice::from_raw_parts(pixels.cast::<u8>(), 4096)
                .as_chunks::<4>()
                .0,
        ) {
            *px = slint::Rgba8Pixel::new(p[2], p[1], p[0], p[3]);
        }
        DeleteDC(dc);
        DeleteObject(bitmap);
        Image::from_rgba8_premultiplied(out)
    }
}

pub fn graphics(ui: &App) {
    ui.set_sky(crate::sky::background(0.65));
    let mut grid = SharedPixelBuffer::<slint::Rgba8Pixel>::new(960, 460);
    for y in (10..460).step_by(22) {
        for x in (14..960).step_by(22) {
            for j in [0, 1, 960, 961] {
                grid.make_mut_slice()[y * 960 + x + j] = slint::Rgba8Pixel::new(255, 255, 255, 42);
            }
        }
    }
    ui.set_dots(Image::from_rgba8(grid));
}
#[derive(Default)]
pub struct Model {
    ids: Vec<usize>,
    icons: HashMap<usize, Image>,
    prefs: Preferences,
}
impl Model {
    pub fn display(&mut self, u: &App, state: Snapshot) {
        let p = state.prefs;
        self.prefs = p;
        u.set_taskbar(p.taskbar as i32);
        u.set_alt(p.alt_mouse);
        u.set_desktop(p.desktop_mouse);
        u.set_smooth(p.smooth);
        u.set_speed(p.sensitivity as i32);
        u.set_pan_speed(p.pan_speed as i32);
        u.set_style(p.style as i32);
        u.set_dock(p.dock as i32);
        u.set_running(state.active);
        u.set_alert(state.status.into());
        let v = state.view;
        let (x, y) = v.origin.pixels();
        u.set_coords(format!("X   {x}        Y   {y}          {:.0}%", v.zoom * 100.).into());
        let visible = Area {
            pos: v.origin,
            size: state.display.size.scale(1. / v.zoom),
        };
        let bounds = state
            .items
            .iter()
            .filter(|e| !e.pinned)
            .fold(visible, |a, i| a.union(i.area));
        u.set_ex(bounds.size.x as f32);
        u.set_ey(bounds.size.y as f32);
        let tile = |a: Area| {
            let rel = a.pos - bounds.pos;
            Tile {
                px: (rel.x / bounds.size.x) as f32,
                py: (rel.y / bounds.size.y) as f32,
                w: (a.size.x / bounds.size.x) as f32,
                h: (a.size.y / bounds.size.y) as f32,
                ..Default::default()
            }
        };
        u.set_viewport(tile(visible));
        self.ids = state.items.iter().map(|e| e.key.id).collect();
        self.icons.retain(|id, _| self.ids.contains(id));
        let windows: Vec<_> = state
            .items
            .into_iter()
            .enumerate()
            .map(|(idx, it)| {
                let image = self.icons.entry(it.key.id).or_insert_with(|| icon(it.key));
                Tile {
                    index: idx as i32,
                    icon: image.clone(),
                    title: it.title.into(),
                    pinned: it.pinned,
                    ..tile(it.area)
                }
            })
            .collect();
        let tiles = windows
            .iter()
            .rev()
            .filter(|t| !t.pinned)
            .cloned()
            .collect::<Vec<_>>();
        u.set_tiles(ModelRc::new(VecModel::from(tiles)));
        u.set_windows(ModelRc::new(VecModel::from(windows)));
    }
    pub fn act(&mut self, u: &App, ctrl: &Control, action: &str, value: i32) {
        let flag = value != 0;
        let idx = value as usize;
        let cmd = match action {
            "startup" => {
                if let Err(e) = crate::shell::startup(flag) {
                    u.set_alert(e.to_string().into());
                }
                u.set_startup(crate::shell::startup_enabled());
                return;
            }
            "tray" => {
                u.set_awake(false);
                let _ = u.hide();
                return;
            }
            "quit" => {
                let _ = slint::quit_event_loop();
                return;
            }
            "toggle" => Command::Toggle,
            "scan" => Command::Scan,
            "overview" => Command::Overview,
            "home" => Command::Home,
            "focus" | "pin" => {
                let Some(&id) = self.ids.get(idx) else {
                    return;
                };
                if action == "pin" {
                    Command::Pin(id)
                } else {
                    if !is_panel(id as HWND) {
                        u.set_awake(false);
                        let _ = u.hide();
                    }
                    Command::Focus(id)
                }
            }
            _ => {
                let p = &mut self.prefs;
                match action {
                    "hide" => p.taskbar = idx,
                    "alt" => p.alt_mouse = flag,
                    "desktop" => p.desktop_mouse = flag,
                    "smooth" => p.smooth = flag,
                    "style" => p.style = idx,
                    "speed" => p.sensitivity = idx,
                    "pan" => p.pan_speed = idx,
                    "dock" => p.dock = idx,
                    _ => return,
                }
                Command::Configure(*p)
            }
        };
        ctrl.send(cmd);
    }
}
