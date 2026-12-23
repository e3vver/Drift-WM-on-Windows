use crate::{
    fullscreen::{self, Fullscreen},
    session::{Key, MOVE_FLAGS, Session},
    space::{Area, Point, View, free_position, native_position, reveal},
};
use anyhow::Result;
use std::ptr::null_mut;
use windows_sys::Win32::{Foundation::*, Graphics::Dwm::*, UI::WindowsAndMessaging::*};

pub fn screen() -> Area {
    unsafe {
        Area {
            pos: Point::new(
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
            ),
            size: Point::new(
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            ),
        }
    }
}
pub fn primary() -> Point {
    unsafe { Point::new(GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}
pub fn bounds(h: HWND) -> Option<Area> {
    let mut r = RECT::default();
    if unsafe { GetWindowRect(h, &mut r) } == 0 {
        return None;
    }
    Some(Area {
        pos: Point::new(r.left, r.top),
        size: Point::new(r.right - r.left, r.bottom - r.top),
    })
}
pub fn request_paint(key: Key) {
    if key.alive() && unsafe { IsIconic(key.hwnd()) } == 0 {
        unsafe {
            use windows_sys::Win32::Graphics::Gdi::*;
            RedrawWindow(
                key.hwnd(),
                std::ptr::null(),
                null_mut(),
                RDW_INVALIDATE | RDW_ALLCHILDREN,
            );
        }
    }
}
pub fn class(h: HWND) -> String {
    let mut name = [0u16; 128];
    let n = unsafe { GetClassNameW(h, name.as_mut_ptr(), name.len() as i32) };
    String::from_utf16_lossy(&name[..n as usize])
}
fn app_window(style: u32, ex: u32) -> bool {
    // Independent tasks may draw their own chrome. Only a topmost popup
    // needs extra app hints to distinguish it from notifications.
    const CONTROLS: u32 = WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX;
    ex & WS_EX_TOPMOST == 0
        || style & WS_POPUP == 0
        || style & CONTROLS != 0
        || ex & WS_EX_APPWINDOW != 0
}

#[test]
fn frameless_app_styles() {
    // Liner uses an overlapped Chromium window with custom controls.
    assert!(app_window(0x14030000, 0x00200000));
    assert!(app_window(WS_VISIBLE, 0));
    assert!(app_window(WS_VISIBLE | WS_POPUP | WS_MINIMIZEBOX, 0));
    assert!(app_window(WS_VISIBLE | WS_POPUP, WS_EX_APPWINDOW));
    assert!(app_window(WS_VISIBLE | WS_POPUP, 0));
    assert!(app_window(WS_VISIBLE | WS_OVERLAPPEDWINDOW, WS_EX_TOPMOST));
    assert!(!app_window(WS_VISIBLE | WS_POPUP, WS_EX_TOPMOST));
}

fn eligible(h: HWND, previous: Option<Fullscreen>) -> Option<Option<Fullscreen>> {
    unsafe {
        if IsWindowVisible(h) == 0 {
            return None;
        }
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        let style = GetWindowLongW(h, GWL_STYLE) as u32;
        const CLICK_THROUGH: u32 = WS_EX_LAYERED | WS_EX_TRANSPARENT;
        if ex & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) != 0
            || style & WS_CHILD != 0
            || ex & CLICK_THROUGH == CLICK_THROUGH
            || (ex & WS_EX_APPWINDOW == 0 && !GetWindow(h, GW_OWNER).is_null())
        {
            return None;
        }
        let full = fullscreen::read(h, previous);
        if full.is_none() && (IsIconic(h) != 0 || !app_window(style, ex)) {
            return None;
        }
        let mut cloak = 0u32;
        DwmGetWindowAttribute(h, DWMWA_CLOAKED as u32, (&mut cloak as *mut u32).cast(), 4);
        // IsHungAppWindow can stay set on a game that is presenting frames
        // and processing window messages. Keep its real surface, never the
        // shell's replacement window. Moves are dispatched asynchronously.
        (cloak == 0
            && !matches!(
                class(h).as_str(),
                "Ghost"
                    | "#32768"
                    | "tooltips_class32"
                    | "SysShadow"
                    | "ComboLBox"
                    | "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "Windows.UI.Core.CoreWindow"
                    | "ApplicationManager_DesktopShellWindow"
                    | "Windows.UI.Input.InputSite.WindowClass"
                    | "MultitaskingViewFrame"
                    | "XamlExplorerHostIslandWindow"
                    | "ForegroundStaging"
            ))
        .then_some(full)
    }
}

// Task Manager can run at higher integrity. Keep its HWND out of the
// compositor and out of the asynchronous move batch, including on Win10.
fn task_manager(h: HWND, pid: u32) -> bool {
    match class(h).as_str() {
        "TaskManagerWindow" => true,
        "#32770" | "Windows.UI.Window" => unsafe {
            use windows_sys::Win32::System::Threading::*;
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return false;
            }
            let mut path = [0u16; 512];
            let mut len = path.len() as u32;
            let ok = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len);
            CloseHandle(process);
            ok != 0
                && String::from_utf16_lossy(&path[..len as usize])
                    .to_ascii_lowercase()
                    .ends_with("\\taskmgr.exe")
        },
        _ => false,
    }
}
unsafe extern "system" fn collect(h: HWND, p: LPARAM) -> i32 {
    let key = Key::read(h);
    let own = key.pid == std::process::id();
    if !own || crate::panel::is_panel(h) {
        unsafe {
            (&mut *(p as *mut Vec<Key>)).push(key);
        }
    }
    1
}
// The task switcher and the movable canvas have different membership.
// Ordinary iconic windows have no usable canvas rectangle. Fullscreen
// tiles use their monitor's size even while the game is minimized.
pub fn task_windows() -> Vec<Key> {
    unsafe extern "system" fn collect_task(h: HWND, data: LPARAM) -> i32 {
        unsafe {
            if IsWindowVisible(h) == 0 {
                return 1;
            }
            let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            if ex & WS_EX_TOOLWINDOW != 0
                || (ex & WS_EX_APPWINDOW == 0
                    && (!GetWindow(h, GW_OWNER).is_null() || ex & WS_EX_NOACTIVATE != 0))
            {
                return 1;
            }
            let key = Key::read(h);
            if key.pid == std::process::id() {
                if !crate::panel::is_panel(h) {
                    return 1;
                }
            } else if matches!(
                class(h).as_str(),
                "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "Windows.UI.Core.CoreWindow"
                    | "MultitaskingViewFrame"
                    | "ApplicationManager_DesktopShellWindow"
            ) || (ex & WS_EX_APPWINDOW == 0 && title(h).is_empty())
            {
                return 1;
            }
            let mut cloaked = 0u32;
            DwmGetWindowAttribute(
                h,
                DWMWA_CLOAKED as u32,
                (&mut cloaked as *mut u32).cast(),
                4,
            );
            if cloaked == 0 {
                (&mut *(data as *mut Vec<Key>)).push(key);
            }
        }
        1
    }
    let mut tasks = Vec::new();
    unsafe {
        EnumWindows(Some(collect_task), (&mut tasks as *mut Vec<Key>) as isize);
    }
    tasks
}
pub fn title(h: HWND) -> String {
    let mut name = [0u16; 192];
    let n = unsafe { GetWindowTextW(h, name.as_mut_ptr(), name.len() as i32) };
    String::from_utf16_lossy(&name[..n as usize])
        .trim()
        .to_owned()
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub key: Key,
    pub title: String,
    pub area: Area,
    pub last: (i32, i32),
    pub pinned: bool,
    pub resized: bool,
    pub full: Option<Fullscreen>,
}

#[derive(Default)]
pub struct Desktop {
    pub display: Area,
    pub view: View,
    // Z order, front to back. The HUD is never included.
    pub items: Vec<Entry>,
    pub session: Session,
    pinned: Vec<Key>,
    sleeping: Vec<Entry>,
    moves: Vec<Move>,
    ready: bool,
    fixed: Vec<Area>,
    pub restricted: bool,
    ignored_at_start: Vec<Key>,
}
fn pointer_work_area() -> Area {
    use windows_sys::Win32::Graphics::Gdi::*;
    unsafe {
        let mut p = POINT::default();
        GetCursorPos(&mut p);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST), &mut info) != 0 {
            let r = info.rcWork;
            return Area {
                pos: Point::new(r.left, r.top),
                size: Point::new(r.right - r.left, r.bottom - r.top),
            };
        }
    }
    Area {
        pos: Point::ZERO,
        size: primary(),
    }
}

pub type Move = (Key, (i32, i32), (i32, i32), Option<(i32, i32)>);
fn geometry(size: Option<(i32, i32)>) -> (i32, i32, u32) {
    match size {
        Some((w, h)) => (w, h, MOVE_FLAGS & !SWP_NOSIZE),
        None => (0, 0, MOVE_FLAGS),
    }
}

impl Desktop {
    pub fn new() -> Self {
        Self {
            display: screen(),
            ..Self::default()
        }
    }
    pub fn scan(&mut self) -> Result<()> {
        self.scan_active(true)
    }
    pub fn tracks(&self, h: HWND) -> bool {
        let key = Key::read(h);
        self.items
            .iter()
            .chain(&self.sleeping)
            .any(|e| e.key == key)
    }
    pub fn scan_active(&mut self, active: bool) -> Result<()> {
        let fresh = self.discover(active && self.ready);
        self.ready = active;
        self.place_new(&fresh)
    }

    fn place_new(&mut self, fresh: &[usize]) -> Result<()> {
        if !fresh.is_empty() {
            let mut view = self.view;
            self.arrange_new(fresh, &mut view);
            self.view = view;
            self.commit()?;
        }
        Ok(())
    }

    fn arrange_new(&mut self, fresh: &[usize], view: &mut View) {
        if fresh.is_empty() {
            return;
        }
        let work = pointer_work_area();
        let mut occupied: Vec<_> = self
            .items
            .iter()
            .enumerate()
            .filter(|(index, it)| !it.pinned && !fresh.contains(index))
            .map(|(_, it)| it.area)
            .collect();
        let mut fixed = self.fixed.clone();
        fixed.extend(self.items.iter().filter(|it| it.pinned).map(|it| Area {
            pos: Point::new(it.last.0, it.last.1),
            size: it.area.size,
        }));
        // Enumeration is front to back. Give the foreground window the last
        // pan when several applications become visible in the same scan.
        for &index in fresh.iter().rev() {
            let world = |area: Area| Area {
                pos: view.world(area.pos - self.display.pos),
                size: area.size.scale(1. / view.zoom),
            };
            let viewport = world(work);
            let count = occupied.len();
            occupied.extend(fixed.iter().copied().map(world));
            let it = &mut self.items[index];
            it.area.pos = free_position(viewport, it.area.size, &occupied);
            let shift = reveal(viewport, it.area);
            if view.zoom == 1. && unsafe { IsZoomed(it.key.hwnd()) != 0 } {
                // Keep a newly maximized window on its monitor and move the
                // camera to its free tile instead of unmaximizing on launch.
                view.origin = it.area.pos - (Point::new(it.last.0, it.last.1) - self.display.pos);
            } else if shift != Point::ZERO && !fixed.is_empty() {
                // Pinned windows do not move with the camera.
                let anchor = free_position(viewport, it.area.size, &occupied[count..]);
                if reveal(
                    viewport,
                    Area {
                        pos: anchor,
                        size: it.area.size,
                    },
                ) == Point::ZERO
                {
                    view.origin = view.origin + (it.area.pos - anchor);
                } else {
                    view.origin = view.origin + shift;
                }
            } else {
                view.origin = view.origin + shift;
            }
            occupied.truncate(count);
            occupied.push(it.area);
        }
    }

    fn discover(&mut self, place: bool) -> Vec<usize> {
        let mut fresh = Vec::new();
        if self.session.isolated {
            return fresh;
        }
        self.fixed.clear();
        self.restricted = false;
        let mut access = std::collections::HashMap::new();
        let mut all = Vec::<Key>::new();
        unsafe {
            EnumWindows(Some(collect), (&mut all as *mut Vec<Key>) as isize);
        }
        self.pinned.retain(|k| k.alive());
        self.ignored_at_start.retain(|k| k.alive());
        // Win+D and Alt+Tab can take all managed HWNDs out of the visible set
        // at once. Keep their world coordinates until Explorer restores them.
        self.sleeping.retain(|it| it.key.alive());
        self.sleeping
            .extend(self.items.drain(..).filter(|it| it.key.alive()));
        let mut next = Vec::with_capacity(all.len());
        let mut new_games = Vec::new();
        for key in all {
            let h = key.hwnd();
            let previous = self.sleeping.iter().position(|it| it.key == key);
            let prior_full = previous.and_then(|i| self.sleeping[i].full);
            let Some(full) = eligible(h, prior_full) else {
                continue;
            };
            let Some(raw) = bounds(h) else {
                continue;
            };
            if full.is_none() && (raw.size.x < 64. || raw.size.y < 40.) {
                continue;
            }
            let excluded = task_manager(h, key.pid);
            if excluded
                || !*access
                    .entry(key.pid)
                    .or_insert_with(|| crate::shell::can_manage(key.pid))
            {
                if unsafe { IsIconic(h) == 0 } {
                    self.fixed.push(raw);
                    self.restricted |= !excluded;
                }
                continue;
            }
            // GetWindowText on another thread in this process sends WM_GETTEXT
            // synchronously. Never wait for the Slint thread during shutdown.
            let mut text = if key.pid == std::process::id() {
                "EverWM".into()
            } else {
                title(h)
            };
            if text.is_empty()
                && unsafe { GetWindowLongW(h, GWL_EXSTYLE) as u32 } & WS_EX_APPWINDOW != 0
            {
                text = class(h);
            }
            if text.is_empty() {
                continue;
            }
            let prev = previous.map(|i| self.sleeping.swap_remove(i));
            if let Some(game) = full {
                if prior_full.is_none() {
                    new_games.push(next.len());
                }
                let pos = prev.as_ref().map_or(self.view.origin, |it| it.area.pos);
                next.push(Entry {
                    key,
                    title: text,
                    full,
                    area: Area {
                        pos,
                        size: game.monitor.size,
                    },
                    last: if game.minimized {
                        prev.as_ref()
                            .map_or(game.monitor.pos.pixels(), |it| it.last)
                    } else {
                        raw.pos.pixels()
                    },
                    resized: false,
                    pinned: self.pinned.contains(&key),
                });
                continue;
            }
            let new_window = place
                && prev.is_none()
                && !self.ignored_at_start.contains(&key)
                && key.pid != std::process::id()
                && unsafe { GetWindow(h, GW_OWNER).is_null() }
                && class(h) != "#32770";
            if new_window {
                fresh.push(next.len());
            }
            let mut area = Area {
                pos: raw.pos - self.display.pos,
                size: raw.size,
            };
            if !new_window && prev.is_none() && !area.visible(self.display.size) {
                if !place && !self.ignored_at_start.contains(&key) {
                    self.ignored_at_start.push(key);
                }
                continue;
            }
            // Only a user/app move changes the world position. A parked window
            // may represent coordinates many screens outside Win32's range.
            if let Some(old) = prev
                && old.full.is_none()
                && (old.last == raw.pos.pixels() || !area.visible(self.display.size))
            {
                area.pos = old.area.pos;
            } else {
                area.pos = area.pos + self.view.origin;
            }
            next.push(Entry {
                key,
                title: text,
                area,
                last: raw.pos.pixels(),
                resized: false,
                full: None,
                pinned: self.pinned.contains(&key),
            });
        }
        // Do not cover the applications behind a game. Leave a gap so its
        // tile stays reachable even if Windows drops it to the bottom of Z order.
        for index in new_games {
            let size = next[index].area.size;
            let mut pos = self.view.origin + Point::new(self.display.size.x as i32 + 48, 0);
            while let Some(other) = next.iter().find(|it| {
                !it.pinned
                    && it.key != next[index].key
                    && Area {
                        pos: it.area.pos - pos,
                        size: it.area.size,
                    }
                    .visible(size)
            }) {
                // Moving past one window can land on another, regardless of Z order.
                pos.x = other.area.pos.x + other.area.size.x + 48.;
            }
            next[index].area.pos = pos;
        }
        self.items = next;
        fresh
    }

    // Keep edits and their cancellation snapshots paired by identity. A live
    // scan sees physical source HWNDs, which may be parked under the canvas.
    pub fn sync_preview(
        &mut self,
        view: &mut View,
        original: &mut Vec<Entry>,
        arrivals: &mut Vec<Key>,
    ) -> bool {
        let previous = self.items.clone();
        let fresh = self.discover(self.ready);
        let changed = !previous
            .iter()
            .map(|i| (i.key, i.full))
            .eq(self.items.iter().map(|i| (i.key, i.full)));
        let mut saved = Vec::with_capacity(self.items.len());
        for it in &mut self.items {
            if let Some(i) = previous.iter().position(|e| e.key == it.key) {
                if it.full.is_some() != previous[i].full.is_some() {
                    saved.push(it.clone());
                    continue;
                }
                if it.full.is_some() {
                    let mut snapshot = it.clone();
                    snapshot.area.pos = original[i].area.pos;
                    saved.push(snapshot);
                    it.area.pos = previous[i].area.pos;
                    continue;
                }
                saved.push(original[i].clone());
                *it = previous[i].clone();
            } else {
                saved.push(it.clone());
            }
        }
        arrivals.extend(fresh.iter().map(|&i| self.items[i].key));
        self.arrange_new(&fresh, view);
        *original = saved;
        changed
    }
    pub fn place_arrivals(&mut self, arrivals: &[Key]) -> Result<()> {
        let fresh: Vec<_> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| it.full.is_none() && !it.pinned && arrivals.contains(&it.key))
            .map(|(i, _)| i)
            .collect();
        self.place_new(&fresh)
    }
    pub fn pin(&mut self, id: usize) -> Result<()> {
        if let Some(it) = self.items.iter_mut().find(|it| it.key.id == id) {
            if it.pinned {
                self.pinned.retain(|k| *k != it.key);
                if it.full.is_none() {
                    it.area.pos =
                        Point::new(it.last.0, it.last.1) - self.display.pos + self.view.origin;
                }
            } else {
                self.session.release(it.key)?;
                self.pinned.push(it.key);
            }
            it.pinned = !it.pinned;
        }
        Ok(())
    }
    pub fn reset(&mut self) -> Result<()> {
        self.session.reset()?;
        self.items.clear();
        self.sleeping.clear();
        self.ready = false;
        self.ignored_at_start.clear();
        self.view = View::default();
        self.scan()
    }
    // Some applications only paint the portion intersecting a physical
    // monitor. Once the overview is stationary, align that portion with the
    // visible crop. Do not send moves per frame or touch maximized windows.
    pub fn expose_crop(&mut self, view: View) -> Result<()> {
        let mut changes = Vec::new();
        for it in &self.items {
            if it.pinned
                || it.full.is_some()
                || !it.key.alive()
                || unsafe { IsIconic(it.key.hwnd()) != 0 || IsZoomed(it.key.hwnd()) != 0 }
            {
                continue;
            }
            let a = view.project(it.area);
            if !a.visible(self.display.size) {
                continue;
            }
            let Some(raw) = bounds(it.key.hwnd()) else {
                continue;
            };
            if raw.pos.pixels() != it.last
                || raw.size.x <= 0.
                || raw.size.y <= 0.
                || fullscreen::read(it.key.hwnd(), None).is_some()
            {
                continue;
            }
            let axis = |start: f64, len: f64, actual: f64, current: f64, n: f64| {
                let lo = (-start / len).max(0.) * actual;
                let hi = ((n - start) / len).min(1.) * actual;
                let mid = (lo + hi) * 0.5;
                let half = ((hi - lo) * 0.5).min(n * 0.5);
                if current + mid - half >= -1. && current + mid + half <= n + 1. {
                    return current;
                }
                if actual <= n {
                    (0.5 * (n - actual)).round()
                } else {
                    (n * 0.5 - mid).round().clamp(n - actual, 0.)
                }
            };
            let d = self.display;
            let current = raw.pos - d.pos;
            let target = (d.pos
                + Point {
                    x: axis(a.pos.x, a.size.x, raw.size.x, current.x, d.size.x),
                    y: axis(a.pos.y, a.size.y, raw.size.y, current.y, d.size.y),
                })
            .pixels();
            if target != it.last {
                changes.push((it.key, it.last, target, None));
            }
        }
        if changes.is_empty() {
            return Ok(());
        }
        self.session.protect(&mut changes)?;
        for (key, _, to, _) in changes {
            if unsafe { SetWindowPos(key.hwnd(), null_mut(), to.0, to.1, 0, 0, MOVE_FLAGS) } != 0
                && let Some(it) = self.items.iter_mut().find(|it| it.key == key)
            {
                it.last = to;
                request_paint(key);
            }
        }
        Ok(())
    }
    pub fn undo_crop(&self, original: &[Entry]) {
        for (it, before) in self.items.iter().zip(original) {
            if it.key == before.key
                && it.full.is_none()
                && before.full.is_none()
                && it.last != before.last
                && it.key.alive()
                && unsafe { IsIconic(it.key.hwnd()) } == 0
                && fullscreen::read(it.key.hwnd(), None).is_none()
            {
                unsafe {
                    SetWindowPos(
                        it.key.hwnd(),
                        null_mut(),
                        before.last.0,
                        before.last.1,
                        0,
                        0,
                        MOVE_FLAGS,
                    );
                }
                request_paint(it.key);
            }
        }
    }
    pub fn commit(&mut self) -> Result<()> {
        self.moves.clear();
        for item in &self.items {
            if item.pinned || item.full.is_some() {
                continue;
            }
            let to = native_position(self.view.project(item.area), self.display);
            if (to != item.last || item.resized)
                && item.key.alive()
                && unsafe { IsIconic(item.key.hwnd()) } == 0
                && fullscreen::read(item.key.hwnd(), None).is_none()
            {
                self.moves.push((
                    item.key,
                    item.last,
                    to,
                    item.resized.then(|| item.area.size.pixels()),
                ));
            }
        }
        if self.moves.is_empty() {
            return Ok(());
        }
        let requested = self.moves.len();
        self.session.protect(&mut self.moves)?;
        // A disappearing, locked or maximized window must not roll back
        // successful moves or poison the handoff for unrelated applications.
        self.moves.retain(|&(key, _, to, _)| {
            key.alive() && (unsafe { IsZoomed(key.hwnd()) } == 0 || release_maximized(key, to))
        });
        let batched = apply_batch(&self.moves);
        self.moves.retain(|&(key, _, to, size)| {
            let (w, h, flags) = geometry(size);
            if !key.alive()
                || (!batched
                    && unsafe { SetWindowPos(key.hwnd(), null_mut(), to.0, to.1, w, h, flags) }
                        == 0)
            {
                return false;
            }
            if let Some(it) = self.items.iter_mut().find(|i| i.key == key) {
                if size.is_some() || it.last.0 < self.display.pos.x as i32 - it.area.size.x as i32 {
                    request_paint(key);
                }
                it.last = to;
                it.resized = false;
            }
            true
        });
        if self.moves.len() != requested {
            // Discard only the uncommitted geometry, including any rejected resize.
            for it in &mut self.items {
                if !it.pinned
                    && it.full.is_none()
                    && (it.resized
                        || native_position(self.view.project(it.area), self.display) != it.last)
                    && it.key.alive()
                    && unsafe { IsIconic(it.key.hwnd()) == 0 }
                    && let Some(raw) = bounds(it.key.hwnd())
                {
                    it.area = Area {
                        pos: self.view.world(raw.pos - self.display.pos),
                        size: raw.size,
                    };
                    it.last = raw.pos.pixels();
                    it.resized = false;
                }
            }
        }
        Ok(())
    }

    pub fn positions_pending(&self) -> bool {
        self.moves.iter().any(|(key, _, target, size)| {
            bounds(key.hwnd()).is_some_and(|a| {
                a.pos.pixels() != *target || size.is_some_and(|s| s != a.size.pixels())
            })
        })
    }
    pub fn active_game(&self) -> Option<&Entry> {
        let fg = unsafe { GetForegroundWindow() };
        self.items
            .iter()
            .find(|i| i.key.hwnd() == fg && !i.pinned && i.full.is_some_and(|f| !f.minimized))
    }
    // Some engines change styles and client size without creating a new HWND
    // or emitting a move/size-end event. Inspect just the foreground and games
    // on the idle timer, never on a mouse event.
    pub fn mode_changed(&self) -> bool {
        let fg = unsafe { GetForegroundWindow() };
        self.items.iter().any(|it| {
            (it.full.is_some() || it.key.hwnd() == fg)
                && (!it.key.alive() || fullscreen::read(it.key.hwnd(), it.full) != it.full)
        })
    }
    pub fn current_view(&self) -> View {
        self.active_game()
            .and_then(|i| i.full.map(|f| f.view(i.area, self.display)))
            .unwrap_or(self.view)
    }
    // A borderless window left behind the selected app would still cover
    // the entire desktop. Let Windows park it without changing its styles.
    pub fn park_game(&self, key: Key) {
        if self
            .items
            .iter()
            .any(|i| i.key == key && i.full.is_some() && !i.pinned)
            && key.alive()
            && fullscreen::read(key.hwnd(), None).is_some_and(|f| !f.minimized)
        {
            unsafe {
                ShowWindowAsync(key.hwnd(), SW_SHOWMINNOACTIVE);
            }
        }
    }
    pub fn center(&mut self, id: usize, activate: bool) -> Result<()> {
        let Some(it) = self.items.iter().find(|i| i.key.id == id) else {
            return Ok(());
        };
        let key = it.key;
        if !key.alive() {
            return Ok(());
        }
        if it.full.is_some() {
            // The presentation view is virtual. Keep the underlying desktop
            // camera intact so closing a game can't leave every app parked.
            self.commit()?;
            if activate {
                unsafe {
                    if IsIconic(key.hwnd()) != 0 {
                        ShowWindowAsync(key.hwnd(), SW_RESTORE);
                    }
                    SetForegroundWindow(key.hwnd());
                }
            }
            return Ok(());
        }
        if !it.pinned {
            let focus = it.area.center();
            let mut work = RECT::default();
            let mut center = primary().scale(0.5);
            if unsafe {
                SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0)
            } != 0
            {
                center = Point::new(work.left + work.right, work.top + work.bottom).scale(0.5);
            }
            let mut origin = focus - center + self.display.pos;
            let top = work.top as f64 - 8.;
            origin.y = origin.y.min(it.area.pos.y + self.display.pos.y - top);
            self.view = View { origin, zoom: 1. };
            self.commit()?;
        }
        if activate && unsafe { GetAncestor(GetForegroundWindow(), GA_ROOTOWNER) } != key.hwnd() {
            unsafe {
                SetForegroundWindow(key.hwnd());
            }
        }
        Ok(())
    }
}
fn release_maximized(key: Key, to: (i32, i32)) -> bool {
    unsafe {
        let h = key.hwnd();
        let mut p = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        let Some(raw) = bounds(h) else { return false };
        if GetWindowPlacement(h, &mut p) == 0 {
            return false;
        }
        p.flags = WPF_ASYNCWINDOWPLACEMENT;
        p.showCmd = SW_SHOWNOACTIVATE as u32;
        let (w, hgt) = raw.size.pixels();
        SetWindowPlacement(h, &p) != 0
            && SetWindowPos(h, null_mut(), to.0, to.1, w, hgt, MOVE_FLAGS & !SWP_NOSIZE) != 0
    }
}
fn apply_batch(changes: &[Move]) -> bool {
    if changes.is_empty() {
        return true;
    }
    unsafe {
        let mut batch = BeginDeferWindowPos(changes.len() as i32);
        if batch.is_null() {
            return false;
        }
        for &(key, _, (x, y), size) in changes {
            let (w, h, flags) = geometry(size);
            batch = DeferWindowPos(batch, key.hwnd(), null_mut(), x, y, w, h, flags);
            if batch.is_null() {
                return false;
            }
        }
        EndDeferWindowPos(batch) != 0
    }
}
