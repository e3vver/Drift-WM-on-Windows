use crate::{
    session::{Key, MOVE_FLAGS, Session},
    space::{Area, Point, View, native_position},
};
use anyhow::{Result, ensure};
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
fn eligible(h: HWND) -> bool {
    unsafe {
        if IsWindowVisible(h) == 0 || IsIconic(h) != 0 || !GetWindow(h, GW_OWNER).is_null() {
            return false;
        }
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        let style = GetWindowLongW(h, GWL_STYLE) as u32;
        if ex & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST) != 0
            || style & WS_CHILD != 0
            || (style & (WS_CAPTION | WS_THICKFRAME) == 0 && ex & WS_EX_APPWINDOW == 0)
        {
            return false;
        }
        let mut cloak = 0u32;
        DwmGetWindowAttribute(h, DWMWA_CLOAKED as u32, (&mut cloak as *mut u32).cast(), 4);
        cloak == 0
            && IsHungAppWindow(h) == 0
            && !matches!(
                class(h).as_str(),
                "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "Windows.UI.Core.CoreWindow"
                    | "ApplicationManager_DesktopShellWindow"
                    | "Windows.UI.Input.InputSite.WindowClass"
                    | "MultitaskingViewFrame"
            )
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
    if (!own || crate::panel::is_panel(h)) && eligible(h) && (own || !task_manager(h, key.pid)) {
        unsafe {
            (&mut *(p as *mut Vec<Key>)).push(key);
        }
    }
    1
}
// The task switcher and the movable canvas have different membership.
// In particular, an iconic window has no usable live canvas rectangle.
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
    cascade: usize,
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

fn cascade_position(work: Area, size: Point, slot: usize) -> Point {
    let axis = |room: f64| {
        let room = room.max(0.);
        let step = 32f64.min(room / 4.);
        (room * 0.5 + (slot as f64 - 2.) * step).round()
    };
    work.pos
        + Point {
            x: axis(work.size.x - size.x),
            y: axis(work.size.y - size.y),
        }
}

#[test]
fn cascade_on_left_monitor() {
    let work = Area {
        pos: Point::new(-1920, -120),
        size: Point::new(1920, 1040),
    };
    let size = Point::new(800, 600);
    let first = cascade_position(work, size, 0);
    assert_eq!(cascade_position(work, size, 1) - first, Point::new(32, 32));
    assert_eq!(cascade_position(work, Point::new(3000, 2000), 3), work.pos);
    for slot in 0..5 {
        let p = cascade_position(work, size, slot);
        assert!(work.contains(p) && work.contains(p + size));
        let view = View {
            origin: Point::new(98540, -72140),
            zoom: 0.1,
        };
        let center = p + size.scale(0.5) - work.pos;
        let pos = view.world(center) - size.scale(0.5);
        assert_eq!(view.project(Area { pos, size }).center(), center);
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
    pub fn scan(&mut self) {
        self.scan_active(true);
    }
    pub fn tracks(&self, h: HWND) -> bool {
        let key = Key::read(h);
        self.items
            .iter()
            .chain(&self.sleeping)
            .any(|e| e.key == key)
    }
    pub fn scan_active(&mut self, active: bool) {
        self.discover(active && self.ready);
        self.ready = active;
    }
    fn discover(&mut self, place: bool) {
        if self.session.isolated {
            return;
        }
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
        for key in all {
            let h = key.hwnd();
            let Some(mut raw) = bounds(h) else {
                continue;
            };
            if raw.size.x < 64. || raw.size.y < 40. {
                continue;
            }
            // GetWindowText on another thread in this process sends WM_GETTEXT
            // synchronously. Never wait for the Slint thread during shutdown.
            let text = if key.pid == std::process::id() {
                "EverWM".into()
            } else {
                title(h)
            };
            if text.is_empty() {
                continue;
            }
            let prev = self
                .sleeping
                .iter()
                .position(|it| it.key == key)
                .map(|i| self.sleeping.swap_remove(i));
            if prev.is_none()
                && !self.ignored_at_start.contains(&key)
                && place
                && unsafe { IsZoomed(h) == 0 }
            {
                let work = pointer_work_area();
                // Keep fullscreen applications and existing windows in place.
                if raw.size.x < work.size.x
                    || raw.size.y < work.size.y
                    || !(Area {
                        pos: raw.pos - work.pos,
                        size: raw.size,
                    })
                    .visible(work.size)
                {
                    let target = cascade_position(work, raw.size, self.cascade);
                    let (x, y) = target.pixels();
                    if unsafe { SetWindowPos(h, null_mut(), x, y, 0, 0, MOVE_FLAGS) } != 0 {
                        raw.pos = target;
                        self.cascade = (self.cascade + 1) % 5;
                    }
                }
            }
            let mut area = Area {
                pos: raw.pos - self.display.pos,
                size: raw.size,
            };
            if prev.is_none() && !area.visible(self.display.size) {
                if !place && !self.ignored_at_start.contains(&key) {
                    self.ignored_at_start.push(key);
                }
                continue;
            }
            // Only a user/app move changes the world position. A parked window
            // may represent coordinates many screens outside Win32's range.
            if let Some(old) = prev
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
                pinned: self.pinned.contains(&key),
            });
        }
        self.items = next;
    }

    // Keep edits and their cancellation snapshots paired by identity. A live
    // scan sees physical source HWNDs, which may be parked under the canvas.
    pub fn sync_preview(&mut self, view: View, original: &mut Vec<Entry>) -> bool {
        let previous = self.items.clone();
        let sleeping: Vec<_> = self.sleeping.iter().map(|it| it.key).collect();
        self.scan();
        let changed = !previous
            .iter()
            .map(|i| i.key)
            .eq(self.items.iter().map(|i| i.key));
        let mut saved = Vec::with_capacity(self.items.len());
        for it in &mut self.items {
            if let Some(i) = previous.iter().position(|e| e.key == it.key) {
                saved.push(original[i].clone());
                *it = previous[i].clone();
            } else {
                saved.push(it.clone());
                if !it.pinned && !sleeping.contains(&it.key) {
                    let physical = Point::new(it.last.0, it.last.1) - self.display.pos;
                    let half = it.area.size.scale(0.5);
                    it.area.pos = view.world(physical + half) - half;
                }
            }
        }
        *original = saved;
        changed
    }
    pub fn pin(&mut self, id: usize) -> Result<()> {
        if let Some(it) = self.items.iter_mut().find(|it| it.key.id == id) {
            if it.pinned {
                self.pinned.retain(|k| *k != it.key);
                it.area.pos =
                    Point::new(it.last.0, it.last.1) - self.display.pos + self.view.origin;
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
        self.scan();
        Ok(())
    }
    // Some applications only paint the portion intersecting a physical
    // monitor. Once the overview is stationary, align that portion with the
    // visible crop. Do not send moves per frame or touch maximized windows.
    pub fn expose_crop(&mut self, view: View) -> Result<()> {
        let mut changes = Vec::new();
        for it in &self.items {
            if it.pinned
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
            if raw.pos.pixels() != it.last {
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
                && it.last != before.last
                && it.key.alive()
                && unsafe { IsIconic(it.key.hwnd()) } == 0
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
            if item.pinned {
                continue;
            }
            let to = native_position(self.view.project(item.area), self.display);
            if (to != item.last || item.resized)
                && item.key.alive()
                && unsafe { IsIconic(item.key.hwnd()) } == 0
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
        self.session.protect(&mut self.moves)?;
        let mut failed = 0;
        // Maximized windows ignore position-only moves. First leave that
        // state without activating the app and preserve its pixel dimensions.
        // The session has already saved both normal and maximized placement.
        for &(key, _, to, _) in &self.moves {
            if unsafe { IsZoomed(key.hwnd()) } != 0 && !release_maximized(key, to) {
                failed += 1;
            }
        }
        let batched = apply_batch(&self.moves);
        for &(key, _, to, size) in &self.moves {
            let (w, h, flags) = geometry(size);
            if !batched
                && unsafe { SetWindowPos(key.hwnd(), null_mut(), to.0, to.1, w, h, flags) } == 0
            {
                failed += 1;
                continue;
            }
            if let Some(it) = self.items.iter_mut().find(|i| i.key == key) {
                if size.is_some() || it.last.0 < self.display.pos.x as i32 - it.area.size.x as i32 {
                    request_paint(key);
                }
                it.last = to;
                it.resized = false;
            }
        }
        ensure!(failed == 0, "Windows запретила перемещение окон ({failed})");
        Ok(())
    }

    pub fn positions_pending(&self) -> bool {
        self.moves.iter().any(|(key, _, target, size)| {
            bounds(key.hwnd()).is_some_and(|a| {
                a.pos.pixels() != *target || size.is_some_and(|s| s != a.size.pixels())
            })
        })
    }
    pub fn center(&mut self, id: usize, activate: bool) -> Result<()> {
        let Some(it) = self.items.iter().find(|i| i.key.id == id) else {
            return Ok(());
        };
        let key = it.key;
        if !key.alive() {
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
