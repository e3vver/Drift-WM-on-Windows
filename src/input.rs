use crate::{
    desktop,
    space::{Point, Preferences},
};
use anyhow::{Result, ensure};
use std::{
    cell::Cell,
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering::*},
        mpsc,
    },
    thread,
};
use windows_sys::Win32::{
    Foundation::*,
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{
        Accessibility::*,
        Input::{KeyboardAndMouse::*, *},
        WindowsAndMessaging::*,
    },
};

pub const START: u32 = WM_APP + 1;
pub const MOTION: u32 = WM_APP + 2;
pub const END: u32 = WM_APP + 3;
pub const WHEEL: u32 = WM_APP + 4;
pub const FOCUS: u32 = WM_APP + 5;
pub const CHANGE: u32 = WM_APP + 6;
pub const COMMAND: u32 = WM_APP + 7;
static TARGET: AtomicU32 = AtomicU32::new(0);
static FLAGS: AtomicU32 = AtomicU32::new(0);
pub const BAR_SHOWN: u32 = WM_APP + 8;
pub const TASK_SWITCH: u32 = WM_APP + 9;
pub const INTERRUPT: u32 = WM_APP + 10;
const CLEAR_GESTURE: u32 = WM_APP + 11;
pub const DESKTOP_SWITCH: u32 = WM_APP + 12;
thread_local! {
    static GESTURE:Cell<Option<Gesture>>=const {Cell::new(None)};
}
#[derive(Clone, Copy)]
struct Gesture {
    left: bool,
    start: Point,
    cursor: Point,
    virtual_pos: Point,
    scale: f64,
    accel: bool,
    raw: bool,
    travel: Point,
    sample: Point,
    limits: crate::space::Area,
}
fn multiplier(speed: u32) -> f64 {
    match speed.clamp(1, 20) {
        1 => 1. / 32.,
        2 => 1. / 16.,
        n @ 3..=10 => (n - 2) as f64 / 8.,
        n => 1. + (n - 10) as f64 / 4.,
    }
}
impl Gesture {
    fn new(start: Point, left: bool) -> Self {
        let mut speed = 10u32;
        let mut mouse = [0i32; 3];
        unsafe {
            SystemParametersInfoW(SPI_GETMOUSESPEED, 0, (&mut speed as *mut u32).cast(), 0);
            SystemParametersInfoW(SPI_GETMOUSE, 0, mouse.as_mut_ptr().cast(), 0);
        }
        Self {
            left,
            start,
            cursor: start,
            virtual_pos: start,
            scale: multiplier(speed),
            accel: mouse[2] != 0,
            raw: false,
            travel: Point::ZERO,
            sample: start,
            limits: desktop::screen(),
        }
    }
    fn physical(&mut self, pos: Point) {
        self.cursor = pos;
        if !self.raw {
            self.virtual_pos = pos;
        }
    }
    fn relative(&mut self, delta: Point) {
        if delta == Point::ZERO {
            return;
        }
        if !self.raw {
            self.raw = true;
            self.virtual_pos = self.start;
        }
        if !self.accel {
            // Preserve fractional pixels across the entire drag.
            self.virtual_pos = self.virtual_pos + delta.scale(self.scale);
            return;
        }
        // With enhanced pointer precision use real Windows travel in the
        // interior, learning the recent gain for the clipped axis at an edge.
        let min = self.limits.pos;
        let max = min + self.limits.size - Point::new(1, 1);
        let p = self.cursor;
        let clipped_x = (p.x <= min.x && delta.x < 0.) || (p.x >= max.x && delta.x > 0.);
        let clipped_y = (p.y <= min.y && delta.y < 0.) || (p.y >= max.y && delta.y > 0.);
        self.travel = self.travel + delta;
        let observed = p - self.sample;
        let counts = self.travel.x.hypot(self.travel.y);
        if clipped_x || clipped_y || counts >= 24. {
            if !clipped_x && !clipped_y {
                let gain = observed.x.hypot(observed.y) / counts;
                if (0.02..=12.).contains(&gain) {
                    self.scale = 0.35 * self.scale + 0.65 * gain;
                }
            }
            self.sample = p;
            self.travel = Point::ZERO;
        }
        let last = self.start;
        let movement = p - last;
        self.start = p;
        self.virtual_pos = self.virtual_pos
            + Point {
                x: if clipped_x {
                    delta.x * self.scale
                } else {
                    movement.x
                },
                y: if clipped_y {
                    delta.y * self.scale
                } else {
                    movement.y
                },
            };
    }
    fn packed(&self) -> isize {
        let (x, y) = self.virtual_pos.pixels();
        pack(POINT { x, y })
    }
    fn publish(&self) {
        LAST.store(self.packed() as i64, Release);
        if !PENDING.swap(true, AcqRel) && !post(MOTION, self.left as usize, 0) {
            PENDING.store(false, Release);
        }
    }
}

fn raw_packet(handle: HRAWINPUT) {
    let Some(mut g) = GESTURE.get() else {
        return;
    };
    let mut data = RAWINPUT::default();
    let mut len = size_of::<RAWINPUT>() as u32;
    unsafe {
        let n = GetRawInputData(
            handle,
            RID_INPUT,
            (&mut data as *mut RAWINPUT).cast(),
            &mut len,
            size_of::<RAWINPUTHEADER>() as u32,
        );
        if n != size_of::<RAWINPUT>() as u32 || data.header.dwType != RIM_TYPEMOUSE {
            return;
        }
        let mouse = data.data.mouse;
        // A higher-integrity foreground window may interrupt the hook.
        // Finish on raw release too, even for packets with no movement.
        let up = if g.left {
            RI_MOUSE_LEFT_BUTTON_UP
        } else {
            RI_MOUSE_MIDDLE_BUTTON_UP
        };
        if mouse.Anonymous.Anonymous.usButtonFlags as u32 & up != 0 {
            GESTURE.set(None);
            post(END, g.left as usize, g.packed());
            return;
        }
        if mouse.usFlags & MOUSE_MOVE_ABSOLUTE != 0 || (mouse.lLastX == 0 && mouse.lLastY == 0) {
            return;
        }
        if g.accel {
            let mut p = POINT::default();
            if GetCursorPos(&mut p) != 0 {
                g.cursor = Point::new(p.x, p.y);
            }
        }
        g.relative(Point::new(mouse.lLastX, mouse.lLastY));
    }
    GESTURE.set(Some(g));
    g.publish();
}
fn raw_sink() -> HWND {
    unsafe {
        let sink = CreateWindowExW(
            0,
            windows_sys::core::w!("STATIC"),
            null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            null_mut(),
            null(),
        );
        if sink.is_null() {
            return sink;
        }
        let rid = RAWINPUTDEVICE {
            usUsagePage: 1,
            usUsage: 2,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: sink,
        };
        if RegisterRawInputDevices(&rid, 1, size_of::<RAWINPUTDEVICE>() as u32) == 0 {
            DestroyWindow(sink);
            return null_mut();
        }
        sink
    }
}
static PENDING: AtomicBool = AtomicBool::new(false);
static LAST: AtomicI64 = AtomicI64::new(0);
const DESKTOP: u32 = 1;
const ALT: u32 = 2;
const OVERVIEW: u32 = 4;
pub fn configure(active: bool, p: Preferences, overview: bool) {
    let flags = ((p.desktop_mouse as u32) * DESKTOP)
        | ((p.alt_mouse as u32) * ALT)
        | ((overview as u32) * OVERVIEW);
    FLAGS.store(if active { flags } else { 0 }, Release);
}
pub fn current() -> Point {
    PENDING.store(false, Release);
    position(LAST.load(Acquire) as isize)
}
fn pack(p: POINT) -> isize {
    ((p.y as i64) << 32 | p.x as u32 as i64) as isize
}
pub fn position(p: isize) -> Point {
    Point::new(p as i32, (p >> 32) as i32)
}
fn down(key: u16) -> bool {
    unsafe { GetAsyncKeyState(key as i32) < 0 }
}
fn post(msg: u32, w: usize, l: isize) -> bool {
    unsafe { PostThreadMessageW(TARGET.load(Relaxed), msg, w, l) != 0 }
}
static CHANGE_PENDING: AtomicBool = AtomicBool::new(false);
pub fn panel_changed() {
    if !CHANGE_PENDING.swap(true, AcqRel) && !post(CHANGE, 0, 0) {
        CHANGE_PENDING.store(false, Release);
    }
}
pub fn scanned() {
    CHANGE_PENDING.store(false, Release);
}
fn wanted(p: POINT, flags: u32) -> bool {
    if flags & OVERVIEW != 0 {
        return unsafe {
            desktop::class(WindowFromPoint(p)) == "EverWM.Canvas.v1"
                || GESTURE.get().is_some()
                || (flags & ALT != 0 && down(VK_MENU))
        };
    }
    if flags == 0 || down(VK_CONTROL) || down(VK_SHIFT) || down(VK_LWIN) || down(VK_RWIN) {
        return false;
    }
    if down(VK_MENU) {
        return flags & ALT != 0;
    }
    if flags & DESKTOP == 0 {
        return false;
    }
    unsafe {
        let hit = WindowFromPoint(p);
        let root = GetAncestor(hit, GA_ROOT);
        if root.is_null() {
            return false;
        }
        matches!(desktop::class(root).as_str(), "Progman" | "WorkerW")
            && matches!(
                desktop::class(hit).as_str(),
                "SysListView32" | "SHELLDLL_DefView" | "Progman" | "WorkerW"
            )
    }
}
// Button-up may be lost on the secure desktop or when another process takes
// capture. A fresh press of the same button cannot continue the old gesture.
fn interrupted(left: bool, msg: u32) -> bool {
    msg == if left { WM_LBUTTONDOWN } else { WM_MBUTTONDOWN }
}

fn interrupt() {
    if GESTURE.take().is_some() {
        post(INTERRUPT, 0, 0);
    }
}

// On this thread never perform window moves, DWM calls, I/O or synchronous
// messages to the renderer. At most one unprocessed move is queued.
unsafe extern "system" fn mouse(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if code >= 0 {
            let msg = wp as u32;
            let e = &*(lp as *const MSLLHOOKSTRUCT);
            let flags = FLAGS.load(Acquire);
            let pos = Point::new(e.pt.x, e.pt.y);
            if GESTURE.get().is_some_and(|g| interrupted(g.left, msg)) {
                interrupt();
            }
            if matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN) {
                crate::popup::outside(e.pt);
            }
            match msg {
                WM_MOUSEMOVE => {
                    if let Some(mut g) = GESTURE.get() {
                        g.physical(pos);
                        GESTURE.set(Some(g));
                        // Absolute devices and synthetic input may not emit raw packets.
                        if !g.raw {
                            g.publish();
                        }
                    }
                }
                WM_MBUTTONUP | WM_LBUTTONUP => {
                    if let Some(mut g) = GESTURE.get()
                        && g.left == (msg == WM_LBUTTONUP)
                    {
                        g.physical(pos);
                        GESTURE.set(None);
                        post(END, g.left as usize, g.packed());
                        return 1;
                    }
                }
                WM_MBUTTONDOWN | WM_LBUTTONDOWN if GESTURE.get().is_none() => {
                    let left = msg == WM_LBUTTONDOWN;
                    let accept = if left {
                        flags & OVERVIEW != 0
                            && desktop::class(WindowFromPoint(e.pt)) == "EverWM.Canvas.v1"
                    } else {
                        wanted(e.pt, flags)
                    };
                    if accept && post(START, left as usize, pack(e.pt)) {
                        GESTURE.set(Some(Gesture::new(pos, left)));
                        return 1;
                    }
                }
                WM_MOUSEWHEEL
                    if wanted(e.pt, flags)
                        && post(WHEEL, (e.mouseData >> 16) as usize, pack(e.pt)) =>
                {
                    return 1;
                }
                _ => {}
            }
        }
        CallNextHookEx(null_mut(), code, wp, lp)
    }
}

unsafe extern "system" fn event(
    _: HWINEVENTHOOK,
    ev: u32,
    h: HWND,
    obj: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if ev == EVENT_SYSTEM_DESKTOPSWITCH {
        post(DESKTOP_SWITCH, 0, 0);
        return;
    }
    if matches!(ev, EVENT_SYSTEM_SWITCHSTART | EVENT_SYSTEM_SWITCHEND) {
        post(TASK_SWITCH, 0, 0);
        return;
    }
    if h.is_null() || obj != OBJID_WINDOW || child != 0 {
        return;
    }
    if ev == EVENT_OBJECT_NAMECHANGE
        && unsafe { GetAncestor(h, GA_ROOT) != h || IsWindowVisible(h) == 0 }
    {
        return;
    }
    if ev == EVENT_OBJECT_SHOW
        && matches!(
            desktop::class(h).as_str(),
            "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
        )
    {
        post(BAR_SHOWN, 0, 0);
    }
    if ev == EVENT_SYSTEM_FOREGROUND {
        post(FOCUS, h as usize, 0);
    } else {
        panel_changed();
    }
}
pub struct Input {
    id: u32,
    thread: Option<thread::JoinHandle<()>>,
    events: Vec<HWINEVENTHOOK>,
    pub shortcuts: Vec<(i32, u32)>,
}
impl Input {
    #[cfg(test)]
    pub fn detached() -> Self {
        Self {
            id: 0,
            thread: None,
            events: Vec::new(),
            shortcuts: Vec::new(),
        }
    }
    pub fn start() -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        TARGET.store(unsafe { GetCurrentThreadId() }, Release);
        let thread = thread::Builder::new()
            .name("EverWM mouse".into())
            .spawn(move || unsafe {
                let mut msg = MSG::default();
                PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
                let token = SetWindowsHookExW(
                    WH_MOUSE_LL,
                    Some(mouse),
                    GetModuleHandleW(std::ptr::null()),
                    0,
                );
                if token.is_null() {
                    let _ = tx.send(0);
                    return;
                }
                let sink = raw_sink();
                if sink.is_null() {
                    UnhookWindowsHookEx(token);
                    let _ = tx.send(0);
                    return;
                }
                let _ = tx.send(GetCurrentThreadId());
                while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                    if msg.message == CLEAR_GESTURE && msg.hwnd.is_null() {
                        GESTURE.set(None);
                        continue;
                    }
                    if msg.message == WM_INPUT && msg.hwnd == sink {
                        raw_packet(msg.lParam as HRAWINPUT);
                    }
                    DispatchMessageW(&msg);
                }
                DestroyWindow(sink);
                UnhookWindowsHookEx(token);
            })?;
        let id = rx.recv()?;
        ensure!(id != 0, "Windows не разрешила обработку мыши");
        let mut events = Vec::new();
        for (first, last) in [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_DESKTOPSWITCH),
            (EVENT_SYSTEM_SWITCHSTART, EVENT_SYSTEM_SWITCHEND),
            (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
            (EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE),
        ] {
            let hook = unsafe {
                SetWinEventHook(
                    first,
                    last,
                    null_mut(),
                    Some(event),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
            if !hook.is_null() {
                events.push(hook);
            }
        }
        let mut this = Self {
            id,
            thread: Some(thread),
            events,
            shortcuts: Vec::new(),
        };
        if unsafe {
            RegisterHotKey(
                null_mut(),
                10,
                MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                VK_F10 as u32,
            )
        } == 0
        {
            eprintln!("Ctrl+Alt+F10 unavailable");
        }
        this.keys(true);
        Ok(this)
    }
    pub fn clear_gesture(&self) {
        if self.id != 0 {
            unsafe {
                PostThreadMessageW(self.id, CLEAR_GESTURE, 0, 0);
            }
        }
    }
    pub fn keys(&mut self, active: bool) {
        for (i, _) in self.shortcuts.drain(..) {
            unsafe {
                UnregisterHotKey(null_mut(), i);
            }
        }
        if !active {
            return;
        }
        // Keep Ctrl+Alt+Space available to voice chat even during overview.
        for (idx, key) in [VK_O, VK_HOME, VK_0, VK_LEFT, VK_RIGHT, VK_UP, VK_DOWN]
            .into_iter()
            .enumerate()
        {
            let mods = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT | if idx >= 3 { MOD_SHIFT } else { 0 };
            if unsafe { RegisterHotKey(null_mut(), idx as i32 + 1, mods, key.into()) } != 0 {
                self.shortcuts.push((idx as i32 + 1, key as u32));
            }
        }
    }
}
pub fn escape(on: bool) -> bool {
    unsafe {
        if on {
            RegisterHotKey(null_mut(), 9, MOD_NOREPEAT, VK_ESCAPE as u32) != 0
        } else {
            UnregisterHotKey(null_mut(), 9);
            true
        }
    }
}
impl Drop for Input {
    fn drop(&mut self) {
        FLAGS.store(0, Release);
        self.keys(false);
        escape(false);
        unsafe {
            UnregisterHotKey(null_mut(), 10);
            for hook in self.events.drain(..) {
                UnhookWinEvent(hook);
            }
            if self.id != 0 {
                PostThreadMessageW(self.id, WM_QUIT, 0, 0);
            }
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lost_button_up_can_restart_a_drag() {
        assert!(interrupted(false, WM_MBUTTONDOWN));
        assert!(interrupted(true, WM_LBUTTONDOWN));
        assert!(!interrupted(false, WM_MOUSEMOVE));
        assert!(!interrupted(true, WM_MOUSEWHEEL));
        assert!(!interrupted(false, WM_LBUTTONDOWN));
    }
    #[test]
    fn signed_pointer_round_trip() {
        for (x, y) in [(-3840, 120), (-202, -490), (135, 22), (0, 0)] {
            assert_eq!(position(pack(POINT { x, y })), Point::new(x, y));
        }
    }
    #[test]
    fn speed_and_unbounded_drag() {
        let start = Point::new(1916, 100);
        let mut g = Gesture::new(start, false);
        println!("Windows gain {}, acceleration {}", g.scale, g.accel);
        g.scale = multiplier(5);
        g.accel = false;
        for _ in 0..800 {
            g.physical(Point::new(1919, 100));
            g.relative(Point::new(1, 0));
        }
        assert_eq!(position(g.packed()), Point::new(2216, 100));
        g.relative(Point::new(-8, 0));
        g.physical(Point::new(1916, 100));
        assert_eq!(position(g.packed()), Point::new(2213, 100));
        for speed in 1..=20 {
            let mut g = Gesture::new(Point::ZERO, true);
            g.accel = false;
            g.scale = multiplier(speed);
            for _ in 0..320 {
                g.relative(Point::new(-1, -1));
            }
            assert_eq!(
                g.virtual_pos,
                Point::new(-320, -320).scale(multiplier(speed))
            );
        }
    }
    #[test]
    fn accelerated_edge_reverses_without_dead_zone() {
        let mut g = Gesture::new(Point::new(1919, 1), false);
        g.limits = crate::space::Area {
            pos: Point::ZERO,
            size: Point::new(1920, 1080),
        };
        g.accel = true;
        g.scale = 1.;
        g.relative(Point::new(400, 0));
        assert_eq!(g.virtual_pos.x, 2319.);
        g.physical(Point::new(1917, 1));
        g.relative(Point::new(-2, 0));
        assert_eq!(g.virtual_pos.x, 2317.);
    }
}
