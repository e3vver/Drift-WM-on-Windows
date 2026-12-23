use crate::{
    desktop::{Desktop, Entry, screen},
    input::{self, Input},
    session,
    space::{Area, Point, Preferences, View},
    surface::{Canvas, Dock, SHOW_PANEL},
};
use anyhow::{Result, ensure};
use std::{
    ptr::null_mut,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Instant,
};
use windows_sys::Win32::{
    Graphics::Dwm::DwmFlush,
    System::Threading::GetCurrentThreadId,
    UI::{
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, ReleaseCapture, SetCapture, VK_LBUTTON, VK_MENU, VK_RBUTTON,
        },
        WindowsAndMessaging::*,
    },
};

#[derive(Clone, Copy)]
pub enum Command {
    Toggle,
    Home,
    Overview,
    Focus(usize),
    Pin(usize),
    Configure(Preferences),
    Scan,
    Quit,
}
#[derive(Clone)]
pub struct Snapshot {
    pub items: Vec<Entry>,
    pub view: View,
    pub display: Area,
    pub active: bool,
    pub status: String,
    pub prefs: Preferences,
}
type Output = Arc<Mutex<Option<Snapshot>>>;
#[derive(Clone)]
pub struct Control {
    id: u32,
    tx: mpsc::Sender<Command>,
    out: Output,
}
impl Control {
    pub fn send(&self, cmd: Command) {
        if self.tx.send(cmd).is_ok() {
            unsafe {
                PostThreadMessageW(self.id, input::COMMAND, 0, 0);
            }
        }
    }
    pub fn latest(&self) -> Option<Snapshot> {
        self.out.lock().ok()?.take()
    }
}
pub struct Worker {
    pub control: Control,
    join: Option<thread::JoinHandle<()>>,
}
impl Worker {
    pub fn start(p: Preferences, show: impl Fn() + Send + 'static) -> Result<Self> {
        let (ready, init) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let out = Output::default();
        let send = out.clone();
        let join = thread::Builder::new()
            .name("EverWM desktop".into())
            .spawn(move || match Engine::new(p, send) {
                Ok(mut engine) => {
                    let _ = ready.send(Ok(unsafe { GetCurrentThreadId() }));
                    engine.run(rx, show);
                }
                Err(e) => {
                    let _ = ready.send(Err(e));
                }
            })?;
        let id = init.recv()??;
        Ok(Self {
            control: Control { id, tx, out },
            join: Some(join),
        })
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.control.send(Command::Quit);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

struct Preview {
    original: Vec<Entry>,
    arrivals: Vec<session::Key>,
    view: View,
    inspect: Option<View>,
    target: f64,
    anchor: Point,
    enter_game: Option<session::Key>,
    from_game: Option<session::Key>,
    last: Instant,
}
#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Edges(i8, i8);
impl Edges {
    fn hit(a: Area, p: Point) -> Self {
        let axis = |x: f64, n: f64| {
            let edge = (n * 0.18).min(10.);
            if x <= edge {
                -1
            } else if x >= n - edge {
                1
            } else {
                0
            }
        };
        let d = p - a.pos;
        Self(axis(d.x, a.size.x), axis(d.y, a.size.y))
    }
    fn cursor(self) {
        let id = match self {
            Self(0, 0) => IDC_ARROW,
            Self(_, 0) => IDC_SIZEWE,
            Self(0, _) => IDC_SIZENS,
            Self(x, y) if x == y => IDC_SIZENWSE,
            _ => IDC_SIZENESW,
        };
        unsafe {
            SetCursor(LoadCursorW(null_mut(), id));
        }
    }
    fn apply(self, mut area: Area, delta: Point, min: Point) -> Area {
        // Budget native backing surfaces, not world coordinates. Preserve
        // the opposite edge, including when a drag hits the pixel budget.
        const SIDE: f64 = 15360.;
        const PIXELS: f64 = 32. * 1024. * 1024.;
        let before = area;
        let axis = |side: i8, origin: &mut f64, n: &mut f64, d: f64, limit: f64| {
            if side != 0 {
                let next = (*n + d * side as f64)
                    .round()
                    .clamp(limit.min(*n).min(SIDE), SIDE);
                if side < 0 {
                    *origin += *n - next;
                }
                *n = next;
            }
        };
        axis(self.0, &mut area.pos.x, &mut area.size.x, delta.x, min.x);
        axis(self.1, &mut area.pos.y, &mut area.size.y, delta.y, min.y);
        if area.size.x * area.size.y > PIXELS {
            let max_x = if self.1 == 0 {
                (PIXELS / area.size.y).floor()
            } else {
                area.size.x
            };
            let max_y = if self.0 == 0 {
                (PIXELS / area.size.x).floor()
            } else {
                area.size.y
            };
            if self.0 != 0 && self.1 != 0 {
                let k = (PIXELS / (area.size.x * area.size.y)).sqrt();
                area.size = Point::new((area.size.x * k) as i32, (area.size.y * k) as i32);
            } else {
                area.size = Point { x: max_x, y: max_y };
            }
            if self.0 < 0 {
                area.pos.x = before.pos.x + before.size.x - area.size.x;
            }
            if self.1 < 0 {
                area.pos.y = before.pos.y + before.size.y - area.size.y;
            }
        }
        area
    }
}
fn resize_minimum(key: session::Key) -> Point {
    let mut info = MINMAXINFO::default();
    let mut result = 0;
    unsafe {
        SendMessageTimeoutW(
            key.hwnd(),
            WM_GETMINMAXINFO,
            0,
            (&mut info as *mut MINMAXINFO) as isize,
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            12,
            &mut result,
        );
    }
    Point::new(info.ptMinTrackSize.x.max(96), info.ptMinTrackSize.y.max(48))
}
struct Drag {
    edges: Edges,
    original: Area,
    minimum: Point,
    left: bool,
    last: Point,
    start: Point,
    item: Option<usize>,
    moved: bool,
}
struct Engine {
    input: Input,
    desk: Desktop,
    canvas: Canvas,
    dock: Dock,
    prefs: Preferences,
    preview: Option<Preview>,
    handoff: Option<(Instant, Option<session::Key>)>,
    switching: Option<(Instant, bool)>,
    last_game: Option<session::Key>,
    bar_since: Option<Instant>,
    restoring: Option<(session::Key, Instant)>,
    drag: Option<Drag>,
    active: bool,
    dirty: bool,
    refresh: bool,
    status: String,
    out: Output,
}
impl Engine {
    fn new(prefs: Preferences, out: Output) -> Result<Self> {
        Self::with_desktop(prefs, out, Desktop::new(), Input::start()?)
    }
    fn with_desktop(prefs: Preferences, out: Output, desk: Desktop, input: Input) -> Result<Self> {
        let canvas = Canvas::new()?;
        let dock = Dock::new()?;
        let mut this = Self {
            input,
            desk,
            canvas,
            dock,
            prefs,
            out,
            preview: None,
            handoff: None,
            switching: None,
            last_game: None,
            bar_since: None,
            restoring: None,
            drag: None,
            active: true,
            dirty: false,
            refresh: true,
            status: String::new(),
        };
        input::configure(true, prefs, false);
        this.shortcuts();
        if let Err(e) = this.desk.session.manage_snap(true) {
            this.status = e.to_string();
        }
        if let Err(e) = this.desk.session.taskbar(prefs.system_bar()) {
            this.status = e.to_string();
        }
        unsafe {
            SetTimer(this.canvas.surface.h, 34, 200, None);
        }
        this.desk.scan()?;
        this.sync_dock()?;
        this.publish();
        Ok(this)
    }
    fn shortcuts(&mut self) {
        let names = [
            "Ctrl + Alt + O",
            "Ctrl + Alt + Home",
            "Ctrl + Alt + 0",
            "←",
            "→",
            "↑",
            "↓",
        ];
        let busy: Vec<_> = names
            .into_iter()
            .enumerate()
            .filter(|(i, _)| {
                !self
                    .input
                    .shortcuts
                    .iter()
                    .any(|(k, _)| *k == *i as i32 + 1)
            })
            .map(|(_, n)| n)
            .collect();
        if !busy.is_empty() {
            self.status = format!("Сочетание занято — {}", busy.join(", "));
        }
    }
    fn publish(&mut self) {
        let v = self
            .preview
            .as_ref()
            .map(|p| p.view)
            .unwrap_or_else(|| self.desk.current_view());
        if let Ok(mut guard) = self.out.lock() {
            *guard = Some(Snapshot {
                items: self.desk.items.clone(),
                view: v,
                display: self.desk.display,
                active: self.active,
                status: if self.status.is_empty()
                    && self.active
                    && self.desk.restricted
                    && !crate::shell::elevated()
                {
                    "Часть окон недоступна. Для программ с правами администратора перезапустите EverWM через трей.".into()
                } else {
                    self.status.clone()
                },
                prefs: self.prefs,
            });
        }
        self.refresh = false;
    }
    fn schedule_scan(&self) {
        unsafe {
            SetTimer(self.canvas.surface.h, 33, 50, None);
        }
    }
    fn sync_dock(&mut self) -> Result<()> {
        let playing = self.desk.active_game().map(|it| it.key);
        if self.active
            && let Some(key) = playing
        {
            self.last_game = Some(key);
        }
        let show = self.active && (playing.is_none() || self.preview.is_some());
        self.dock
            .show(if show { self.prefs.dock } else { 0 }, &self.desk.items)
    }
    fn leave_game(&mut self, selected: Option<usize>) {
        if let Some(game) = self.last_game.take()
            && selected != Some(game.id)
        {
            self.desk.park_game(game);
        }
    }
    fn scan(&mut self) -> Result<()> {
        if self.drag.as_ref().is_some_and(|d| d.item.is_some()) || self.handoff.is_some() {
            return Ok(());
        }
        if let Some(p) = &mut self.preview {
            if self
                .desk
                .sync_preview(&mut p.view, &mut p.original, &mut p.arrivals)
            {
                self.canvas
                    .prepare(self.desk.display, &self.desk.items, self.prefs.style)?;
                self.dirty = true;
                self.refresh = true;
            }
        } else {
            self.desk.scan_active(self.active)?;
            if let Some((key, started)) = self.restoring.take()
                && key.alive()
                && started.elapsed().as_secs_f32() < 1.5
            {
                if unsafe { IsIconic(key.hwnd()) } != 0 {
                    self.restoring = Some((key, started));
                    self.schedule_scan();
                } else if self.desk.items.iter().any(|i| {
                    i.key == key
                        && !i.pinned
                        && !self
                            .desk
                            .view
                            .project(i.area)
                            .visible(self.desk.display.size)
                }) {
                    self.desk.center(key.id, true)?;
                }
            }
            self.refresh = true;
        }
        self.sync_dock()
    }
    fn open(&mut self, fit: bool) -> Result<()> {
        self.restoring = None;
        self.finish_handoff();
        if self.preview.is_some() {
            return Ok(());
        }
        self.drag = None;
        self.desk.scan()?;
        self.canvas.auto_hide = self.prefs.system_bar() == 1;
        self.canvas
            .prepare(self.desk.display, &self.desk.items, self.prefs.style)?;
        if self.prefs.style == 0 && !self.canvas.has_wallpaper() {
            self.status = "Слой обоев недоступен. Включён графитовый фон.".into();
        }
        let size = self.desk.display.size;
        let from_game = self.desk.active_game().map(|it| it.key);
        let view = if fit {
            View::fit(
                self.desk.items.iter().filter(|i| !i.pinned).map(|i| i.area),
                size,
                self.desk.view,
            )
        } else {
            self.desk.current_view()
        };
        self.preview = Some(Preview {
            original: self.desk.items.clone(),
            arrivals: Vec::new(),
            view,
            inspect: None,
            target: view.zoom,
            anchor: Point::ZERO,
            enter_game: None,
            from_game,
            last: Instant::now(),
        });
        if !input::escape(true) {
            self.status = "Esc занята. Для отмены нажмите ПКМ на фоне".into();
        }
        input::configure(true, self.prefs, true);
        if from_game.is_some() {
            self.sync_dock()?;
        }
        self.dirty = true;
        Ok(())
    }
    fn close(&mut self, commit: bool, focus: Option<usize>) -> Result<()> {
        let Some(p) = self.preview.take() else {
            return Ok(());
        };
        if self.drag.take().is_some() {
            self.input.clear_gesture();
        }
        unsafe {
            KillTimer(self.canvas.surface.h, 35);
            KillTimer(self.canvas.surface.h, 36);
            ReleaseCapture();
        }
        input::escape(false);
        input::configure(self.active, self.prefs, false);
        let result = if commit {
            self.leave_game(focus);
            if let Some(id) = focus {
                self.desk.center(id, true)
            } else {
                self.desk.view = p.view;
                self.desk.view.zoom_to(p.anchor, 1.);
                self.desk.commit()
            }
        } else {
            self.desk.undo_crop(&p.original);
            self.desk.items = p.original.clone();
            if self.active
                && let Some(key) = p.from_game
                && key.alive()
                && self
                    .desk
                    .items
                    .iter()
                    .any(|it| it.key == key && it.full.is_some())
                && unsafe { GetForegroundWindow() } == self.canvas.surface.h
            {
                self.desk.center(key.id, true)
            } else if self.active && !p.arrivals.is_empty() {
                self.desk.place_arrivals(&p.arrivals)
            } else {
                Ok(())
            }
        };
        if result.is_err() {
            self.desk.undo_crop(&p.original);
        }
        // A restored game can briefly have neither an iconic flag nor
        // its full client rectangle. Cover the transition with its own
        // aligned preview, without blocking the window or input threads.
        let game = self.desk.items.iter().find_map(|it| {
            let full = it.full?;
            (Some(it.key.id) == focus && !it.pinned)
                .then(|| (it.key, full.view(it.area, self.desk.display)))
        });
        if commit
            && result.is_ok()
            && self.canvas.surface.shown
            && (self.desk.positions_pending()
                || game.is_some_and(|(k, _)| !crate::fullscreen::presenting(k.hwnd())))
        {
            self.canvas.render(
                self.desk.display,
                game.map_or(self.desk.view, |(_, view)| view),
                &self.desk.items,
                self.prefs.style,
            );
            self.handoff = Some((Instant::now(), game.map(|(k, _)| k)));
            self.dirty = true;
        } else {
            self.canvas.close();
            self.dirty = false;
        }
        self.refresh = true;
        self.schedule_scan();
        result
    }
    fn finish_handoff(&mut self) {
        if self.handoff.take().is_some() {
            self.canvas.close();
            self.dirty = false;
            self.schedule_scan();
        }
    }
    fn reset(&mut self) -> Result<()> {
        self.last_game = None;
        self.switching = None;
        self.restoring = None;
        self.finish_handoff();
        self.close(false, None)?;
        self.drag = None;
        self.dirty = false;
        self.desk.reset()?;
        self.schedule_scan();
        self.refresh = true;
        Ok(())
    }
    fn select_task(&mut self, id: usize) -> Result<()> {
        if self.preview.is_some() {
            if self.desk.items.iter().any(|i| i.key.id == id && !i.pinned) {
                return self.close(true, Some(id));
            }
            self.close(true, None)?;
        }
        let key = session::Key::read(id as _);
        self.restoring = None;
        if !key.alive() {
            return self.scan();
        }
        if self
            .desk
            .items
            .iter()
            .any(|i| i.key == key && i.full.is_some())
            && unsafe { GetForegroundWindow() } != key.hwnd()
        {
            return self.command(Command::Focus(id));
        }
        if unsafe { IsIconic(key.hwnd()) } != 0 {
            unsafe {
                ShowWindowAsync(key.hwnd(), SW_RESTORE);
                SetForegroundWindow(key.hwnd());
            }
            self.restoring = Some((key, Instant::now()));
        } else if unsafe { GetForegroundWindow() } == key.hwnd() {
            unsafe {
                ShowWindowAsync(key.hwnd(), SW_MINIMIZE);
            }
        } else if self.desk.items.iter().any(|it| {
            it.key == key
                && !it.pinned
                && !self
                    .desk
                    .view
                    .project(it.area)
                    .visible(self.desk.display.size)
        }) {
            return self.command(Command::Focus(id));
        } else {
            unsafe {
                SetForegroundWindow(key.hwnd());
            }
        }
        self.schedule_scan();
        Ok(())
    }
    fn command(&mut self, cmd: Command) -> Result<()> {
        self.refresh = true;
        self.status.clear();
        match cmd {
            Command::Toggle => {
                self.active = !self.active;
                if let Err(e) = self.desk.session.manage_snap(self.active) {
                    self.status = e.to_string();
                }
                self.input.keys(self.active);
                input::configure(self.active, self.prefs, false);
                if self.active {
                    self.shortcuts();
                } else {
                    self.reset()?;
                }
                self.desk.session.taskbar(if self.active {
                    self.prefs.system_bar()
                } else {
                    0
                })?;
                self.scan()?;
            }
            Command::Home => self.reset()?,
            Command::Overview if self.active => {
                if self.preview.is_some() {
                    self.close(false, None)?;
                } else {
                    self.open(true)?;
                }
            }
            Command::Focus(id) if self.active => {
                self.close(false, None)?;
                self.desk.scan()?;
                self.leave_game(Some(id));
                self.desk.center(id, true)?;
                self.schedule_scan();
            }
            Command::Pin(id) if self.active => {
                self.close(false, None)?;
                self.desk.pin(id)?;
                self.schedule_scan();
            }
            Command::Configure(mut p) => {
                p.normalize();
                let prior = self.prefs;
                self.desk
                    .session
                    .taskbar(if self.active { p.system_bar() } else { 0 })?;
                if let Err(error) = session::save("settings.json", &p) {
                    self.desk
                        .session
                        .taskbar(if self.active { prior.system_bar() } else { 0 })?;
                    return Err(error);
                }
                self.prefs = p;
                input::configure(self.active, p, self.preview.is_some());
                self.scan()?;
                self.schedule_scan();
            }
            Command::Scan => self.scan()?,
            _ => {}
        }
        Ok(())
    }
    fn zoom(&mut self, at: Point, ticks: f64) -> Result<()> {
        if self.drag.as_ref().is_some_and(|d| d.item.is_some())
            || self.preview.as_ref().is_some_and(|p| p.inspect.is_some())
            || (ticks >= 0. && self.preview.is_none())
        {
            return Ok(());
        }
        self.open(false)?;
        let game = self.pick(at).and_then(|(i, _)| {
            let item = &self.desk.items[i];
            item.full.map(|_| item.key)
        });
        if let Some(p) = &mut self.preview {
            if p.target == p.view.zoom {
                p.last = Instant::now();
            }
            p.target = crate::space::wheel_target(p.target, self.prefs.step(), ticks);
            p.enter_game = game.filter(|_| ticks > 0. && p.target >= 1.);
            p.anchor = at;
            self.dirty = true;
        }
        Ok(())
    }
    fn pick(&self, at: Point) -> Option<(usize, Edges)> {
        let view = self.preview.as_ref()?.view;
        for (i, it) in self
            .desk
            .items
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.pinned)
        {
            let a = view.project(it.area);
            let pad = Point::new(3, 3);
            if !(Area {
                pos: a.pos - pad,
                size: a.size + pad.scale(2.),
            })
            .contains(at)
            {
                continue;
            }
            let edge = Edges::hit(a, at);
            if it.full.is_none()
                && edge != Edges::default()
                && unsafe { GetWindowLongW(it.key.hwnd(), GWL_STYLE) } as u32 & WS_THICKFRAME != 0
            {
                return Some((i, edge));
            }
            if a.contains(at) {
                return Some((i, Edges::default()));
            }
        }
        None
    }
    fn interrupt_drag(&mut self) {
        if let Some(drag) = self.drag.take() {
            if drag.left {
                unsafe {
                    ReleaseCapture();
                }
            }
            self.dirty = self.preview.is_some();
            self.refresh = true;
            self.schedule_scan();
        }
    }
    fn start(&mut self, at: Point, left: bool) -> Result<()> {
        self.interrupt_drag();
        // At 1:1 move compositor visuals while dragging. Sending every mouse
        // packet to a browser's HWND creates a backlog on its UI thread.
        if self.preview.is_none() {
            if left {
                return Ok(());
            }
            self.open(false)?;
        }
        let hit = if left { self.pick(at) } else { None };
        let item = hit.map(|x| x.0);
        let edges = hit.map(|x| x.1).unwrap_or_default();
        let original = item.map(|i| self.desk.items[i].area).unwrap_or_default();
        let minimum = match item {
            Some(i) if edges != Edges::default() => resize_minimum(self.desk.items[i].key),
            _ => Point::ZERO,
        };
        if let Some(p) = &mut self.preview {
            if p.inspect.is_some() {
                return Ok(());
            }
            if left {
                p.target = p.view.zoom;
                edges.cursor();
                unsafe {
                    SetCapture(self.canvas.surface.h);
                }
            }
        }
        self.drag = Some(Drag {
            edges,
            original,
            minimum,
            left,
            last: at,
            start: at,
            item,
            moved: false,
        });
        Ok(())
    }
    fn inspect(&mut self, at: Point, begin: bool) -> Result<()> {
        if self.drag.is_some() {
            return Ok(());
        }
        let Some(p) = &mut self.preview else {
            return Ok(());
        };
        if begin {
            if !self
                .desk
                .items
                .iter()
                .any(|it| !it.pinned && it.area.contains(p.view.world(at)))
            {
                return self.close(false, None);
            }
            unsafe {
                SetCapture(self.canvas.surface.h);
            }
        } else if p.inspect.is_none() {
            return Ok(());
        }
        let mut exact = p.view;
        exact.zoom_to(at, 1.);
        p.inspect = Some(exact);
        self.dirty = true;
        Ok(())
    }
    fn end_inspect(&mut self) {
        if let Some(p) = &mut self.preview
            && p.inspect.take().is_some()
        {
            unsafe {
                ReleaseCapture();
            }
            p.last = Instant::now();
            self.dirty = true;
        }
    }
    fn motion(&mut self, at: Point, left: bool) {
        let Some(drag) = &mut self.drag else {
            return;
        };
        if left != drag.left {
            return;
        }
        let d = at - drag.start;
        if !drag.moved && d.x.abs().max(d.y.abs()) < 3. {
            return;
        }
        let delta = at - drag.last;
        if delta == Point::ZERO {
            return;
        }
        drag.last = at;
        drag.moved = true;
        if let Some(p) = &mut self.preview {
            p.enter_game = None;
            if let Some(i) = drag.item {
                let item = &mut self.desk.items[i];
                if drag.edges != Edges::default() {
                    item.area =
                        drag.edges
                            .apply(drag.original, d.scale(1. / p.view.zoom), drag.minimum);
                    item.resized = true;
                } else {
                    item.area.pos = item.area.pos + delta.scale(1. / p.view.zoom);
                }
            } else {
                p.view.pan(self.prefs.pan_delta(delta));
            }
        } else {
            self.desk.view.pan(self.prefs.pan_delta(delta));
        }
        self.dirty = true;
    }
    fn end(&mut self, at: Point, left: bool) -> Result<()> {
        self.motion(at, left);
        if self.drag.as_ref().is_none_or(|d| d.left != left) {
            return Ok(());
        }
        let Some(d) = self.drag.take() else {
            return Ok(());
        };
        if left {
            unsafe {
                ReleaseCapture();
            }
            if !d.moved && d.edges == Edges::default() {
                if let Some(p) = &mut self.preview
                    && d.item.is_none()
                {
                    let size = self.desk.display.size;
                    p.view = View::centered(p.view.world(at), size, 1.);
                }
                self.close(true, d.item.map(|i| self.desk.items[i].key.id))?;
            }
        }
        if self.preview.is_some() {
            self.dirty = true;
        }
        self.refresh = true;
        self.schedule_scan();
        Ok(())
    }
    fn hotkey(&mut self, key: usize) -> Result<()> {
        if !self.active {
            return Ok(());
        }
        match key {
            1 => self.command(Command::Overview)?,
            2 => self.command(Command::Home)?,
            3 => {
                if let Some(p) = &mut self.preview {
                    p.anchor = self.desk.display.size.scale(0.5);
                    self.close(true, None)?;
                }
            }
            4..=7 => {
                let size = self.desk.display.size;
                let delta = match key {
                    4 => Point {
                        x: size.x * 0.8,
                        y: 0.,
                    },
                    5 => Point {
                        x: -size.x * 0.8,
                        y: 0.,
                    },
                    6 => Point {
                        x: 0.,
                        y: size.y * 0.8,
                    },
                    _ => Point {
                        x: 0.,
                        y: -size.y * 0.8,
                    },
                };
                if let Some(p) = &mut self.preview {
                    p.view.pan(delta);
                } else {
                    self.desk.scan()?;
                    self.desk.view = self.desk.current_view();
                    self.leave_game(None);
                    self.desk.view.pan(delta);
                }
                self.dirty = true;
                self.refresh = true;
            }
            9 => self.close(false, None)?,
            _ => {}
        }
        Ok(())
    }
    fn frame(&mut self) -> Result<()> {
        if let Some((start, game)) = self.handoff {
            let elapsed = start.elapsed().as_millis();
            let waiting = if let Some(key) = game {
                elapsed < 180 && key.alive() && !crate::fullscreen::presenting(key.hwnd())
            } else {
                elapsed < 55 && self.desk.positions_pending()
            };
            if !waiting {
                self.finish_handoff();
            }
            return Ok(());
        }
        let opening = !self.canvas.surface.shown;
        self.dirty = false;
        if let Some(p) = &mut self.preview {
            if let Some(view) = p.inspect {
                self.canvas
                    .render(self.desk.display, view, &self.desk.items, self.prefs.style);
                return Ok(());
            }
            let now = Instant::now();
            let dt = (now - p.last).as_secs_f64().clamp(0.006, 0.05);
            p.last = now;
            let diff = (p.view.zoom / p.target).ln();
            let zoom = if !self.prefs.smooth || diff.abs() < 0.001 {
                p.target
            } else {
                p.target * (diff * (-dt * 49.).exp()).exp()
            };
            if p.view.zoom != zoom {
                p.view.zoom_to(p.anchor, zoom);
            }
            if p.view.zoom >= 1. && p.target >= 1. && self.drag.is_none() {
                let focus = p.enter_game.filter(|&key| {
                    self.desk.items.iter().any(|it| {
                        it.key == key
                            && it.full.is_some()
                            && !it.pinned
                            && it.key.alive()
                            && it.area.contains(p.view.world(p.anchor))
                    })
                });
                return self.close(true, focus.map(|key| key.id));
            }
            self.dirty = p.view.zoom != p.target;
            self.canvas.render(
                self.desk.display,
                p.view,
                &self.desk.items,
                self.prefs.style,
            );
        } else {
            self.desk.commit()?;
        }
        // Debounce on movement, not on button release. Holding MMB at the
        // destination must still let parked applications resume drawing.
        if !self.dirty
            && self.drag.as_ref().is_none_or(|d| d.item.is_none())
            && self.preview.is_some()
        {
            unsafe {
                KillTimer(self.canvas.surface.h, 36);
                SetTimer(self.canvas.surface.h, 35, 90, None);
            }
        }
        if self.canvas.surface.shown && self.preview.is_some() {
            self.update_pointer();
        }
        if opening && self.canvas.surface.shown {
            if self.preview.as_ref().is_some_and(|p| p.from_game.is_some()) {
                // A game can own raw input or confine the pointer. Let it
                // release capture normally when the user opens the overview.
                unsafe {
                    SetForegroundWindow(self.canvas.surface.h);
                }
            }
            self.dock.surface.keep_visible();
            self.dock.tray.keep_visible();
        }
        if !self.dirty && self.drag.is_none() {
            self.refresh = true;
        }
        Ok(())
    }
    fn expect_switch(&mut self) {
        if self.active {
            self.switching = Some((Instant::now(), false));
            unsafe {
                SetTimer(self.canvas.surface.h, 37, 24, None);
            }
        }
    }
    fn finish_switch(&mut self) -> Result<()> {
        let Some((since, restore_sent)) = self.switching else {
            return Ok(());
        };
        if !self.active || self.drag.is_some() || since.elapsed().as_millis() > 1200 {
            self.switching = None;
            return Ok(());
        }
        let h = unsafe { GetForegroundWindow() };
        if h.is_null()
            || unsafe { GetAsyncKeyState(VK_MENU as i32) < 0 }
            || matches!(
                crate::desktop::class(h).as_str(),
                "ForegroundStaging"
                    | "XamlExplorerHostIslandWindow"
                    | "MultitaskingViewFrame"
                    | "TaskSwitcherWnd"
            )
        {
            // Releasing Alt and restoring a minimized window are asynchronous.
            // Only Windows chooses the target. Never register Alt+Tab ourselves.
            unsafe {
                SetTimer(self.canvas.surface.h, 37, 32, None);
            }
            return Ok(());
        }
        let owner = unsafe { GetAncestor(h, GA_ROOTOWNER) };
        // The shell may foreground a minimized target before restoring it.
        // Its -32000 sentinel is not a position on the canvas.
        if unsafe { IsIconic(h) != 0 } {
            if !restore_sent && self.desk.tracks(h) && unsafe { GetForegroundWindow() } == h {
                unsafe {
                    ShowWindowAsync(h, SW_RESTORE);
                }
                self.switching = Some((since, true));
            }
            unsafe {
                SetTimer(self.canvas.surface.h, 37, 30, None);
            }
            return Ok(());
        }
        self.finish_handoff();
        self.scan()?;
        let Some(item) = self
            .desk
            .items
            .iter()
            .find(|it| it.key.hwnd() == h || it.key.hwnd() == owner)
        else {
            if since.elapsed().as_millis() < 360 {
                unsafe {
                    SetTimer(self.canvas.surface.h, 37, 40, None);
                }
            } else {
                self.switching = None;
            }
            return Ok(());
        };
        self.switching = None;
        if item.pinned || unsafe { GetForegroundWindow() } != h {
            return Ok(());
        }
        let key = item.key;
        self.restoring = None;
        if self.preview.is_some() {
            self.close(true, Some(key.id))?;
        } else {
            self.leave_game(Some(key.id));
            self.desk.center(key.id, false)?;
            self.refresh = true;
            self.schedule_scan();
        }
        crate::desktop::request_paint(key);
        Ok(())
    }
    fn handle(&mut self, m: &MSG, rx: &mpsc::Receiver<Command>, show: &impl Fn()) -> Result<bool> {
        if m.message == WM_QUIT {
            return Ok(false);
        }
        const WM_MOUSELEAVE: u32 = 0x02a3;
        let wp = m.wParam;
        let lp = m.lParam;
        let pos = || input::position(lp) - self.desk.display.pos;
        let local = || Point::new(lp as i16 as i32, (lp >> 16) as i16 as i32);
        let on_canvas = m.hwnd == self.canvas.surface.h;
        match m.message {
            SHOW_PANEL if on_canvas => match wp {
                4 => {
                    self.close(false, None)?;
                    crate::shell::task_manager()?;
                }
                1 => self.command(Command::Overview)?,
                2 => self.command(Command::Home)?,
                3 => {
                    let _ = slint::quit_event_loop();
                }
                _ => {
                    self.close(false, None)?;
                    show();
                }
            },
            input::COMMAND => {
                if let Ok(cmd) = rx.try_recv() {
                    if matches!(cmd, Command::Quit) {
                        return Ok(false);
                    }
                    self.command(cmd)?;
                }
            }
            input::INTERRUPT => self.interrupt_drag(),
            input::DESKTOP_SWITCH => {
                self.input.clear_gesture();
                self.interrupt_drag();
                self.end_inspect();
            }
            input::START if self.active => self.start(pos(), wp != 0)?,
            input::MOTION if self.active => {
                self.motion(input::current() - self.desk.display.pos, wp != 0)
            }
            input::END => self.end(pos(), wp != 0)?,
            input::WHEEL if self.active => self.zoom(pos(), (wp as i16) as f64 / 120.)?,
            input::CHANGE => {
                if self.drag.as_ref().is_none_or(|d| d.item.is_none()) {
                    self.schedule_scan();
                } else {
                    input::scanned();
                }
            }
            input::TASK_SWITCH => self.expect_switch(),
            WM_TIMER if on_canvas && wp == 37 => {
                unsafe {
                    KillTimer(self.canvas.surface.h, 37);
                }
                self.finish_switch()?;
            }
            input::FOCUS => {
                // Windows 11 may skip SWITCHSTART/END. Quick Alt+Tab reports
                // ForegroundStaging without ever displaying the switcher.
                let class = crate::desktop::class(wp as _);
                if (class == "ForegroundStaging"
                    && unsafe { GetAsyncKeyState(VK_LBUTTON as i32) >= 0 })
                    || matches!(class.as_str(), "MultitaskingViewFrame" | "TaskSwitcherWnd")
                    || (class == "XamlExplorerHostIslandWindow"
                        && (unsafe { GetAsyncKeyState(VK_MENU as i32) < 0 }
                            || matches!(
                                crate::desktop::title(wp as _).as_str(),
                                "Переключение задач" | "Task Switching" | "Task Switcher"
                            )))
                {
                    self.expect_switch();
                    return Ok(true);
                }
                if matches!(class.as_str(), "Progman" | "WorkerW" | "SHELLDLL_DefView") {
                    self.canvas.surface.keep_visible();
                    self.dock.surface.keep_visible();
                    self.dock.tray.keep_visible();
                }
                if self.active
                    && self.switching.is_none()
                    && self.preview.is_none()
                    && self.drag.is_none()
                    && self.desk.items.iter().any(|it| {
                        it.key.id == wp
                            && !it.pinned
                            && !self
                                .desk
                                .view
                                .project(it.area)
                                .visible(self.desk.display.size)
                    })
                {
                    self.desk.center(wp, false)?;
                    self.refresh = true;
                }
                self.schedule_scan();
            }
            WM_TIMER if on_canvas && wp == 35 => {
                unsafe {
                    KillTimer(self.canvas.surface.h, 35);
                }
                if !self.dirty
                    && self.drag.as_ref().is_none_or(|d| d.item.is_none())
                    && let Some(p) = &self.preview
                    && p.inspect.is_none()
                {
                    self.desk.expose_crop(p.view)?;
                    unsafe {
                        SetTimer(self.canvas.surface.h, 36, 50, None);
                    }
                }
            }
            WM_TIMER if on_canvas && wp == 36 => {
                unsafe {
                    KillTimer(self.canvas.surface.h, 36);
                }
                if !self.dirty
                    && let Some(p) = &self.preview
                    && p.inspect.is_none()
                    && self.drag.as_ref().is_none_or(|d| d.item.is_none())
                {
                    self.canvas.refresh_visible(
                        self.desk.display,
                        p.view,
                        &self.desk.items,
                        self.prefs.style,
                    );
                }
            }
            WM_TIMER if on_canvas && wp == 34 => {
                // A missing right-button release otherwise disables zoom indefinitely.
                if self.preview.as_ref().is_some_and(|p| p.inspect.is_some())
                    && unsafe { GetAsyncKeyState(VK_RBUTTON as i32) >= 0 }
                {
                    self.end_inspect();
                }
                if self.active && self.drag.is_none() && !self.dirty && self.desk.mode_changed() {
                    self.scan()?;
                }
                if self.drag.is_none()
                    && !self.dirty
                    && let Some(p) = &mut self.preview
                {
                    // During a preview other applications may recreate their
                    // window surface or finish an earlier asynchronous resize.
                    let mut changed = false;
                    for (it, original) in self.desk.items.iter_mut().zip(&mut p.original) {
                        if it.pinned || it.full.is_some() || !it.key.alive() {
                            continue;
                        }
                        let Some(bounds) = crate::desktop::bounds(it.key.hwnd()) else {
                            continue;
                        };
                        if bounds.size.x > 0.
                            && bounds.size.y > 0.
                            && bounds.size != original.area.size
                            && unsafe { IsIconic(it.key.hwnd()) } == 0
                        {
                            original.area.size = bounds.size;
                            if !it.resized {
                                it.area.size = bounds.size;
                            }
                            changed = true;
                        }
                    }
                    if changed {
                        self.canvas.prepare(
                            self.desk.display,
                            &self.desk.items,
                            self.prefs.style,
                        )?;
                        self.dirty = true;
                    }
                }
                if self.active && self.prefs.system_bar() == 1 && self.drag.is_none() {
                    let hidden = self.desk.session.check_edge(&mut self.bar_since)?;
                    unsafe {
                        SetTimer(
                            self.canvas.surface.h,
                            34,
                            if hidden { 45 } else { 200 },
                            None,
                        );
                    }
                } else {
                    self.bar_since = None;
                    if self.active && self.prefs.system_bar() == 2 {
                        self.desk.session.hide_bars()?;
                    }
                    unsafe {
                        SetTimer(self.canvas.surface.h, 34, 200, None);
                    }
                }
            }
            WM_TIMER if on_canvas && wp == 33 => {
                unsafe {
                    KillTimer(self.canvas.surface.h, 33);
                    input::scanned();
                }
                self.scan()?;
            }
            input::BAR_SHOWN if self.active && self.prefs.system_bar() == 2 => {
                self.desk.session.hide_bars()?
            }
            WM_HOTKEY if wp == 9 && crate::popup::dismiss_if_open() => {}
            WM_HOTKEY if wp == 10 => {
                self.close(false, None)?;
                show();
            }
            WM_HOTKEY => self.hotkey(wp)?,

            WM_MOUSEMOVE if on_canvas => {
                if self.preview.is_some() && self.canvas.surface.shown {
                    self.update_pointer();
                    self.inspect(local(), false)?;
                }
                // The input worker supplies the unbounded drag coordinates.
            }

            WM_RBUTTONUP if m.hwnd == self.dock.surface.h && self.drag.is_none() => {
                let (x, y) = local().pixels();
                let key = self.dock.context_target(x, y);
                let dock = self.dock.surface.h;
                if let Some(area) = crate::desktop::bounds(dock) {
                    crate::popup::open(
                        self.canvas.surface.h as usize,
                        key,
                        area.pos.x as i32 + x,
                        area.pos.y as i32,
                    );
                }
            }
            WM_RBUTTONDOWN if on_canvas => self.inspect(local(), true)?,
            WM_RBUTTONUP if on_canvas => self.end_inspect(),
            WM_TIMER | WM_LBUTTONUP if m.hwnd == self.dock.tray.surface.h => {
                if self.dock.tray.event(m)? {
                    self.close(false, None)?;
                    show();
                }
            }
            WM_MOUSEWHEEL if m.hwnd == self.dock.surface.h => {
                self.dock.turn_page(((wp >> 16) as i16) < 0);
                self.dock.show(self.prefs.dock, &self.desk.items)?;
            }
            WM_TIMER | WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONUP
                if m.hwnd == self.dock.surface.h =>
            {
                match self.dock.event(m)? {
                    Some(0) => self.command(Command::Overview)?,
                    Some(crate::surface::TRAY) => {
                        self.dock.toggle_tray();
                    }
                    Some(crate::surface::CLOCK) => crate::shell::shortcut(b'N'),
                    Some(crate::surface::MORE) => {
                        self.dock.turn_page(true);
                        self.dock.show(self.prefs.dock, &self.desk.items)?;
                    }
                    Some(id) => self.select_task(id)?,
                    None => {}
                }
            }
            n if n == WM_APP + 22 => {
                self.canvas.surface.keep_visible();
                self.dock.surface.keep_visible();
                self.dock.tray.keep_visible();
            }
            n if n == WM_APP + 21 => match wp as u32 {
                WM_DISPLAYCHANGE => {
                    let next = screen();
                    if self.desk.display != next {
                        self.close(false, None)?;
                        self.desk.view.origin =
                            self.desk.view.origin + next.pos - self.desk.display.pos;
                        self.desk.display = next;
                    }
                    self.scan()?;
                }
                SHOW_PANEL => {
                    self.close(false, None)?;
                    show();
                }
                _ => self.close(false, None)?,
            },
            _ => unsafe {
                TranslateMessage(m);
                DispatchMessageW(m);
            },
        }
        Ok(true)
    }
    fn update_pointer(&self) {
        unsafe {
            let mut pt = Default::default();
            if GetCursorPos(&mut pt) == 0 || WindowFromPoint(pt) != self.canvas.surface.h {
                return;
            }
            let at = Point::new(pt.x, pt.y) - self.desk.display.pos;
            let edges = if let Some(d) = &self.drag {
                d.edges
            } else {
                self.pick(at).map(|x| x.1).unwrap_or_default()
            };
            edges.cursor();
        }
    }
    fn run(&mut self, rx: mpsc::Receiver<Command>, show: impl Fn()) {
        let mut msg = MSG::default();
        'pump: loop {
            // Sleep when idle. During gestures submit at most one batch per DWM refresh.
            for _ in 0..80 {
                if self.dirty {
                    if unsafe { PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) } == 0 {
                        break;
                    }
                } else if unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } <= 0 {
                    break 'pump;
                }
                match self.handle(&msg, &rx, &show) {
                    Ok(false) => break 'pump,
                    Err(e) => {
                        self.status = e.to_string();
                        self.refresh = true;
                    }
                    _ => {}
                }
                if !self.dirty {
                    break;
                }
            }
            if self.dirty {
                if let Err(e) = self.frame() {
                    self.status = e.to_string();
                    self.refresh = true;
                    self.dirty = false;
                }
                if self.dirty || self.drag.is_some() {
                    unsafe {
                        DwmFlush();
                    }
                }
            }
            if self.refresh {
                self.publish();
            }
        }
        self.active = false;
        input::configure(false, self.prefs, false);
        let _ = self.close(false, None);
        self.dock.hide();
        let _ = self.desk.session.manage_snap(false);
        let _ = self.desk.session.taskbar(0);
        let _ = self.desk.session.reset();
    }
}

pub fn raise_existing(action: &str) -> Result<()> {
    unsafe {
        let h = FindWindowW(crate::surface::CLASS, std::ptr::null());
        let id = match action {
            "--overview" => 1,
            "--restore" => 2,
            "--quit" => 3,
            _ => 0,
        };
        ensure!(
            !h.is_null() && PostMessageW(h, SHOW_PANEL, id, 0) != 0,
            "EverWM уже запускается"
        );
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn exercise_game(desk: Desktop) -> Result<Desktop> {
    use crate::desktop::bounds;
    use std::{collections::HashSet, time::Duration};
    use windows_sys::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
    ensure!(desk.session.isolated && desk.items.len() == 1);
    let key = desk.items[0].key;
    let h = key.hwnd();
    let full = desk.items[0].full.is_some();
    let before = bounds(h).unwrap();
    let old = desk.items[0].area;
    let mut e = Engine::with_desktop(
        Preferences {
            smooth: true,
            style: 1,
            ..Default::default()
        },
        Output::default(),
        desk,
        Input::detached(),
    )?;
    e.open(true)?;
    e.frame()?;
    let view = e.preview.as_ref().unwrap().view;
    let screen = e.desk.display;
    let src = view.project(old);
    let anchor = src.center();
    let sample = |a: Area| {
        let mut colors = HashSet::new();
        unsafe {
            DwmFlush();
            DwmFlush();
            let dc = GetDC(null_mut());
            for i in 1..16 {
                for j in 1..10 {
                    let (x, y) = (screen.pos
                        + a.pos
                        + Point {
                            x: a.size.x * i as f64 / 16.,
                            y: a.size.y * j as f64 / 10.,
                        })
                    .pixels();
                    colors.insert(GetPixel(dc, x, y));
                }
            }
            ReleaseDC(null_mut(), dc);
        }
        colors.len()
    };
    let colors = sample(src);
    println!(
        "game full={full}, iconic={}, HQ={}, colors={colors}, visible={:?}",
        unsafe { IsIconic(h) },
        e.canvas.high_quality(),
        src
    );
    ensure!(
        e.canvas.updates > 0 && e.canvas.failures == 0,
        "Missing source"
    );
    ensure!(colors > 1, "No visible game frame");
    ensure!(e.pick(anchor).is_some());
    let delta = Point::new(56, 38);
    e.start(anchor, true)?;
    e.motion(anchor + delta, true);
    e.frame()?;
    e.end(anchor + delta, true)?;
    e.frame()?;
    let moved = view.project(e.desk.items[0].area);
    ensure!((moved.pos - src.pos).pixels() == delta.pixels());
    ensure!(
        bounds(h) == Some(before),
        "Native window moved during preview"
    );
    let pos = e.desk.items[0].area.pos;
    e.zoom(moved.center(), 40.)?;
    let zooming = Instant::now();
    while e.preview.is_some() {
        e.frame()?;
        ensure!(
            zooming.elapsed() < Duration::from_secs(2),
            "Zoom did not finish"
        );
        unsafe {
            DwmFlush();
        }
    }
    let start = Instant::now();
    while unsafe { IsIconic(h) != 0 }
        || (full && !crate::fullscreen::presenting(h))
        || e.desk.positions_pending()
        || e.handoff.is_some()
    {
        if e.handoff.is_some() {
            e.frame()?;
        }
        ensure!(start.elapsed() < Duration::from_secs(3), "Restore timeout");
        thread::sleep(Duration::from_millis(5));
    }
    ensure!(e.desk.items[0].area.pos == pos && !e.canvas.surface.shown);
    if full {
        ensure!(crate::fullscreen::read(h, None).is_some_and(|f| !f.minimized));
    } else {
        ensure!(bounds(h).is_some_and(|r| r.size == before.size));
    }
    println!(
        "native after zoom: {:?}, tile={:?}, foreground={}",
        bounds(h),
        pos,
        unsafe { GetForegroundWindow() == h }
    );
    Ok(e.desk)
}

#[cfg(test)]
#[test]
#[ignore = "Temporary browser fixture or explicitly selected test window"]
fn browser_motion() -> Result<()> {
    use crate::desktop::{bounds, class};
    use std::time::Duration;
    let pid = std::env::var("EVERWM_TEST_BROWSER_PID")?.parse::<u32>()?;
    let mut desk = Desktop::new();
    desk.scan_active(false)?;
    desk.session.isolated = true;
    let selected = std::env::var("EVERWM_TEST_WINDOW_HANDLE")
        .ok()
        .map(|s| s.parse::<usize>())
        .transpose()?;
    desk.items.retain(|i| {
        i.key.pid == pid
            && i.full.is_none()
            && selected.map_or_else(
                || i.title.contains("EverWM-Test-Canvas"),
                |id| i.key.id == id,
            )
    });
    ensure!(desk.items.len() == 1, "Need one temporary browser fixture");
    let mut e = Engine::with_desktop(
        Preferences::default(),
        Output::default(),
        desk,
        Input::detached(),
    )?;
    let key = e.desk.items[0].key;
    let h = key.hwnd();
    let original = bounds(h).unwrap();
    struct Restore(session::Key, Point);
    impl Drop for Restore {
        fn drop(&mut self) {
            let Self(key, pos) = *self;
            if key.alive()
                && bounds(key.hwnd()).is_some_and(|a| a.pos != pos)
                && unsafe { IsIconic(key.hwnd()) == 0 }
                && !crate::fullscreen::presenting(key.hwnd())
            {
                let (x, y) = pos.pixels();
                unsafe {
                    SetWindowPos(key.hwnd(), null_mut(), x, y, 0, 0, session::MOVE_FLAGS);
                }
            }
        }
    }
    let _restore = Restore(key, original.pos);
    println!("Browser {:?} initial {:?}", class(h), original);
    // Exercise zoom and middle-button panning after an interrupted gesture.
    let anchor = Point::new(280, 180);
    e.prefs.smooth = false;
    e.start(anchor, false)?;
    e.motion(anchor + Point::new(30, 25), false);
    e.interrupt_drag();
    e.start(anchor, false)?;
    e.end(anchor - Point::new(30, 25), false)?;
    e.zoom(anchor, -3.)?;
    e.frame()?;
    ensure!(e.preview.as_ref().is_some_and(|p| p.view.zoom < 0.9));
    e.zoom(anchor, 3.)?;
    e.frame()?;
    ensure!(e.preview.is_none() && e.drag.is_none() && bounds(h) == Some(original));
    e.finish_handoff();
    let mut frames = Vec::new();
    let mut ack = Vec::new();
    let start = Point::new(520, 320);
    for sign in [1, -1, 1, -1] {
        let before = bounds(h).unwrap();
        e.start(start, false)?;
        for i in 1..=45 {
            let now = Instant::now();
            e.motion(start + Point::new(sign * 2 * i, sign * i), false);
            e.frame()?;
            unsafe {
                DwmFlush();
            }
            frames.push(now.elapsed().as_secs_f64() * 1e3);
            ensure!(
                bounds(h) == Some(before),
                "Browser received a move during drag"
            );
        }
        ensure!(e.canvas.high_quality());
        let now = Instant::now();
        e.end(start + Point::new(sign * 90, sign * 45), false)?;
        e.frame()?;
        let expected = before.pos + Point::new(sign * 90, sign * 45);
        while bounds(h).is_none_or(|a| a.pos != expected) {
            ensure!(
                now.elapsed() < Duration::from_millis(900),
                "Position mismatch {:?} {:?}",
                bounds(h),
                expected
            );
            thread::sleep(Duration::from_millis(1));
        }
        ack.push(now.elapsed().as_secs_f64() * 1e3);
        if e.handoff.is_some() {
            e.frame()?;
        }
        ensure!(!e.canvas.surface.shown);
        let mut result = 0;
        ensure!(
            unsafe { SendMessageTimeoutW(h, WM_NULL, 0, 0, SMTO_ABORTIFHUNG, 500, &mut result) }
                != 0,
            "Browser unresponsive"
        );
    }
    frames.sort_by(f64::total_cmp);
    println!(
        "180 frames, p50={:.2}, p95={:.2}, release ack ms {:?}, restored={}",
        frames[90],
        frames[171],
        ack,
        bounds(h) == Some(original)
    );
    ensure!(bounds(h) == Some(original));
    Ok(())
}

#[test]
fn resize_at_zoom_anchors_opposite_corner() {
    let original = Area {
        pos: Point::new(100, 200),
        size: Point::new(800, 600),
    };
    let view = View {
        origin: Point::ZERO,
        zoom: 0.5,
    };
    let corner = Edges::hit(view.project(original), Point::new(52, 102));
    assert_eq!(corner, Edges(-1, -1));
    let resized = corner.apply(
        original,
        Point::new(-60, 20).scale(1. / view.zoom),
        Point::new(400, 300),
    );
    assert_eq!(resized.size, Point::new(920, 560));
    assert_eq!(resized.pos + resized.size, original.pos + original.size);
    let right = Edges::hit(view.project(original), Point::new(449, 260));
    assert_eq!(right, Edges(1, 0));
    let limited = right.apply(original, Point::new(-1100, 250), Point::new(400, 300));
    assert_eq!(limited.pos, original.pos);
    assert_eq!(limited.size, Point::new(400, 600));
}

#[test]
fn huge_resize_respects_budget_and_opposite_edge() {
    let area = Area {
        pos: Point::new(100, 200),
        size: Point::new(1100, 800),
    };
    let min = Point::new(100, 100);
    let wide = Edges(1, 0).apply(area, Point::new(30000, 0), min);
    assert_eq!(wide.size, Point::new(15360, 800));
    let big = Edges(-1, -1).apply(area, Point::new(-18000, -18000), min);
    assert!(big.size.x * big.size.y <= 32. * 1024. * 1024.);
    assert_eq!(big.pos + big.size, area.pos + area.size);
    assert!(big.size.x >= 5000.);
}
