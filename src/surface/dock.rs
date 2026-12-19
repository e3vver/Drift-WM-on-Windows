use super::*;
use crate::session::Key;
use image::{
    RgbaImage,
    imageops::{FilterType, resize},
};
use std::{collections::HashMap, time::Instant};
use windows_sys::Win32::{
    System::{SystemInformation::GetLocalTime, Threading::*},
    UI::HiDpi::GetDpiForWindow,
};

pub const TRAY: usize = usize::MAX;
pub const CLOCK: usize = TRAY - 1;
pub const MORE: usize = CLOCK - 1;
const ANIMATE: usize = 77;
const TIME: usize = 78;

fn dib(dc: HDC, w: i32, h: i32) -> Result<(HBITMAP, *mut u32)> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut data = null_mut();
    let bm = unsafe { CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut data, null_mut(), 0) };
    ensure!(!bm.is_null(), "Не удалось создать поверхность дока");
    Ok((bm, data.cast()))
}

// Cache premultiplied BGRA at source resolution. Never stretch ICON_SMALL2.
fn artwork(key: Key) -> Result<RgbaImage> {
    unsafe {
        let mut path = [0u16; 1024];
        let mut len = path.len() as u32 - 1;
        let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, key.pid);
        let mut owned = null_mut();
        if !proc.is_null() {
            let ok = QueryFullProcessImageNameW(proc, 0, path.as_mut_ptr(), &mut len);
            CloseHandle(proc);
            if ok != 0
                && PrivateExtractIconsW(path.as_ptr(), 0, 64, 64, &mut owned, null_mut(), 1, 0) != 1
            {
                owned = null_mut();
            }
        }
        let mut icon = owned;
        let mut n = 64;
        if icon.is_null() {
            n = 32;
            icon = GetClassLongPtrW(key.hwnd(), GCLP_HICON) as HICON;
            if icon.is_null() {
                let mut result = 0;
                SendMessageTimeoutW(
                    key.hwnd(),
                    WM_GETICON,
                    ICON_BIG as usize,
                    0,
                    SMTO_ABORTIFHUNG,
                    5,
                    &mut result,
                );
                icon = result as HICON;
            }
            if icon.is_null() {
                icon = LoadIconW(null_mut(), IDI_APPLICATION);
            }
        }
        let dc = CreateCompatibleDC(null_mut());
        let buffer = dib(dc, n, n);
        if let Ok((bitmap, data)) = buffer {
            SelectObject(dc, bitmap);
            std::ptr::write_bytes(data, 0, (n * n) as usize);
            DrawIconEx(dc, 0, 0, icon, n, n, 0, null_mut(), DI_NORMAL);
            GdiFlush();
            let mut pixels =
                std::slice::from_raw_parts(data.cast::<u8>(), (n * n * 4) as usize).to_vec();
            if pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
                for p in pixels.as_chunks_mut::<4>().0 {
                    if p[..3] != [0, 0, 0] {
                        p[3] = 255;
                    }
                }
            }
            DeleteDC(dc);
            DeleteObject(bitmap);
            if !owned.is_null() {
                DestroyIcon(owned);
            }
            return Ok(RgbaImage::from_raw(n as u32, n as u32, pixels).unwrap());
        }
        DeleteDC(dc);
        if !owned.is_null() {
            DestroyIcon(owned);
        }
        Err(buffer.unwrap_err())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Here,
    Minimized,
    Away,
}
fn state(id: usize) -> State {
    if id == 0 || id >= MORE {
        return State::Here;
    }
    if unsafe { IsIconic(id as HWND) } != 0 {
        return State::Minimized;
    }
    let display = crate::desktop::screen();
    if let Some(mut a) = crate::desktop::bounds(id as HWND) {
        a.pos = a.pos - display.pos;
        if !a.visible(display.size) {
            return State::Away;
        }
    }
    State::Here
}
struct Button {
    state: State,
    id: usize,
    left: i32,
    width: i32,
    hover: f32,
    press: f32,
}
struct Art {
    original: RgbaImage,
    frames: HashMap<u32, RgbaImage>,
}
pub struct Dock {
    pub tray: super::tray::Tray,
    pub surface: Surface,
    buttons: Vec<Button>,
    icons: HashMap<usize, Art>,
    compact: bool,
    scale: f32,
    pressed: Option<usize>,
    last: Instant,
    data: *mut u32,
    pos: POINT,
    minute: u16,
    order: Vec<Key>,
    page: usize,
    pages: usize,
}

fn mix(a: u32, b: u32, k: f32) -> u32 {
    let k = (k.clamp(0., 1.) * 256.) as u32;
    let blend = |m: u32| (((a & m) * (256 - k) + (b & m) * k) >> 8) & m;
    0xff000000u32 | blend(0xff00ff) | blend(0xff00)
}
struct Paint<'a> {
    p: &'a mut [u32],
    w: i32,
}
impl Paint<'_> {
    // Rounded rectangles sampled at physical pixel centers.
    fn shape(&mut self, r: RECT, radius: f32, top: u32, bottom: u32, opacity: f32) {
        for y in r.top..r.bottom {
            let v = (y - r.top) as f32 / (r.bottom - r.top) as f32;
            let color = mix(top, bottom, v);
            let dy = (radius - (y - r.top).min(r.bottom - y - 1) as f32 - 0.5).max(0.);
            let inset = radius - (radius * radius - dy * dy).max(0.).sqrt();
            let a = r.left + inset as i32;
            let b = r.right - inset as i32;
            for x in a..b {
                let k = opacity
                    * if x == a || x == b - 1 {
                        1. - inset.fract()
                    } else {
                        1.
                    };
                let dest = &mut self.p[(y * self.w + x) as usize];
                *dest = if *dest == 0 {
                    let c = mix(0, color, k);
                    (c & 0xffffff) | (((255. * k) as u32) << 24)
                } else {
                    mix(*dest, color, k)
                };
            }
        }
    }
    fn icon(&mut self, x: i32, y: i32, art: &RgbaImage, opacity: f32) {
        for (u, v, px) in art.enumerate_pixels() {
            let i = ((y + v as i32) * self.w + x + u as i32) as usize;
            let bg = mix(self.p[i], 0, px[3] as f32 / 255.);
            let mut c = bg.to_le_bytes();
            for j in 0..3 {
                c[j] = c[j].saturating_add(px[j]);
            }
            self.p[i] = mix(self.p[i], u32::from_le_bytes(c), opacity);
        }
    }
}

impl Dock {
    pub fn new() -> Result<Self> {
        let surface = Surface::new(w!("EverWM.Dock.v1"), IDC_HAND)?;
        unsafe {
            let style = GetWindowLongW(surface.h, GWL_EXSTYLE);
            SetWindowLongW(surface.h, GWL_EXSTYLE, style | WS_EX_LAYERED as i32);
        }
        Ok(Self {
            surface,
            tray: super::tray::Tray::new()?,
            buttons: Vec::new(),
            icons: HashMap::new(),
            scale: 1.,
            compact: false,
            pressed: None,
            last: Instant::now(),
            data: null_mut(),
            pos: POINT::default(),
            minute: 60,
            order: Vec::new(),
            page: 0,
            pages: 1,
        })
    }
    fn target(&self, x: i32, y: i32) -> Option<usize> {
        if y < 0 || y >= self.surface.height {
            return None;
        }
        self.buttons
            .iter()
            .find(|b| x >= b.left && x < b.left + b.width)
            .map(|b| b.id)
    }
    pub fn context_target(&self, x: i32, y: i32) -> Option<Key> {
        let id = self.target(x, y)?;
        self.order.iter().copied().find(|k| k.id == id && k.alive())
    }
    pub fn toggle_tray(&mut self) {
        let Some(b) = self.buttons.iter().find(|b| b.id == TRAY) else {
            return;
        };
        self.tray
            .toggle(self.pos.x + b.left + b.width / 2, self.pos.y, self.scale);
    }
    pub fn hide(&mut self) {
        self.tray.hide();
        self.pressed = None;
        unsafe {
            KillTimer(self.surface.h, ANIMATE);
            KillTimer(self.surface.h, TIME);
        }
        self.surface.hide();
    }
    pub fn turn_page(&mut self, forward: bool) {
        self.page = (self.page + if forward { 1 } else { self.pages - 1 }) % self.pages;
    }
    pub fn show(&mut self, mode: usize, items: &[Entry]) -> Result<()> {
        if mode == 0 {
            self.hide();
            return Ok(());
        }
        let (width, height) = primary().pixels();
        let mut work = RECT::default();
        unsafe {
            SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0);
            self.scale = (GetDpiForWindow(self.surface.h) as f32 / 96.).clamp(1., 4.);
        }
        self.compact = mode == 2;
        let compact = self.compact;
        let k = self.scale;
        let px = |a: i32| (a as f32 * k).round() as i32;
        let cell = px(if compact { 44 } else { 58 });
        let height_px = px(if compact { 52 } else { 68 });
        let pad = px(8);
        let clock = px(if compact { 60 } else { 76 });
        let tray = px(if compact { 32 } else { 40 });
        let max = ((width - 2 * pad - clock - tray - cell - px(44)) / cell).max(0) as usize;
        let mut tasks = crate::desktop::task_windows();
        for item in items {
            if !tasks.contains(&item.key) {
                tasks.push(item.key);
            }
        }
        self.order.retain(|key| tasks.contains(key));
        for key in tasks {
            if !self.order.contains(&key) {
                self.icons.remove(&key.id);
                self.order.push(key);
            }
        }
        let span = if self.order.len() > max {
            max.saturating_sub(1)
        } else {
            max
        }
        .max(1);
        self.pages = self.order.len().div_ceil(span).max(1);
        self.page = self.page.min(self.pages - 1);
        let mut ids = vec![0];
        ids.extend(
            self.order
                .iter()
                .skip(self.page * span)
                .take(span)
                .map(|key| key.id),
        );
        if self.pages > 1 {
            ids.push(MORE);
        }
        ids.extend([TRAY, CLOCK]);
        self.icons.retain(|id, _| ids.contains(id));
        for &id in ids.iter().filter(|&&id| id < MORE) {
            if let std::collections::hash_map::Entry::Vacant(v) = self.icons.entry(id) {
                let key = if id == 0 {
                    Key::read(self.surface.h)
                } else {
                    Key::read(id as HWND)
                };
                v.insert(Art {
                    original: artwork(key)?,
                    frames: HashMap::new(),
                });
            }
        }
        let mut left = pad;
        let mut buttons = Vec::new();
        for id in ids {
            let w = match id {
                CLOCK => clock,
                TRAY => tray,
                _ => cell,
            };
            if id == TRAY {
                left += pad;
            }
            let old = self.buttons.iter().find(|b| b.id == id);
            buttons.push(Button {
                state: state(id),
                id,
                left,
                width: w,
                hover: old.map_or(0., |b| b.hover),
                press: old.map_or(0., |b| b.press),
            });
            left += w;
            if id == 0 {
                left += pad;
            }
        }
        self.buttons = buttons;
        let w = left + pad;
        let s = &mut self.surface;
        unsafe {
            if (s.width, s.height) != (w, height_px) {
                let (bm, data) = dib(s.dc, w, height_px)?;
                SelectObject(s.dc, bm);
                if !s.bitmap.is_null() {
                    DeleteObject(s.bitmap);
                }
                s.bitmap = bm;
                self.data = data;
                s.width = w;
                s.height = height_px;
            }
            let bottom = if work.bottom > 0 {
                work.bottom.min(height)
            } else {
                height
            };
            self.pos = POINT {
                x: (width - w) / 2,
                y: bottom - height_px - px(12),
            };
            SetTimer(s.h, TIME, 1000, None);
        }
        self.paint()?;
        if !self.surface.shown {
            unsafe {
                ShowWindow(self.surface.h, SW_SHOWNOACTIVATE);
            }
            self.surface.shown = true;
        }
        Ok(())
    }

    pub fn event(&mut self, msg: &MSG) -> Result<Option<usize>> {
        if !self.surface.shown {
            return Ok(None);
        }
        let x = msg.lParam as i16 as i32;
        let y = (msg.lParam >> 16) as i16 as i32;
        let mut action = None;
        unsafe {
            match msg.message {
                WM_LBUTTONDOWN => {
                    self.pressed = self.target(x, y);
                    if self.pressed.is_some() {
                        windows_sys::Win32::UI::Input::KeyboardAndMouse::SetCapture(self.surface.h);
                    }
                    for b in &mut self.buttons {
                        if Some(b.id) == self.pressed {
                            b.press = 0.65;
                        }
                    }
                }
                WM_LBUTTONUP => {
                    if let Some(id) = self.pressed.take()
                        && self.target(x, y) == Some(id)
                    {
                        action = Some(id);
                    }
                    windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
                }
                WM_TIMER if msg.wParam == TIME => {
                    let mut t = SYSTEMTIME::default();
                    GetLocalTime(&mut t);
                    if self.minute == t.wMinute {
                        return Ok(None);
                    }
                }
                WM_MOUSEMOVE => {
                    if self.pressed.is_some() && msg.wParam & 1 == 0 {
                        self.pressed = None;
                    }
                    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
                    let mut tr = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: self.surface.h,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tr);
                    let id = self.target(x, y);
                    if self
                        .buttons
                        .iter()
                        .all(|b| b.hover == if Some(b.id) == id { 1. } else { 0. })
                        || self.last.elapsed().as_millis() < 9
                    {
                        SetTimer(self.surface.h, ANIMATE, 12, None);
                        return Ok(None);
                    }
                }
                _ => {}
            }
        }
        self.paint()?;
        Ok(action)
    }
    fn paint(&mut self) -> Result<()> {
        let s = &self.surface;
        let mut cursor = POINT::default();
        let mut time = SYSTEMTIME::default();
        unsafe {
            GetCursorPos(&mut cursor);
            GetLocalTime(&mut time);
            GdiFlush();
        }
        self.minute = time.wMinute;
        let hot = if unsafe { WindowFromPoint(cursor) } == s.h {
            self.target(cursor.x - self.pos.x, cursor.y - self.pos.y)
        } else {
            None
        };
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32().clamp(0.005, 0.025);
        self.last = now;
        let mut moving = false;
        let animate = |n: &mut f32, on: bool, speed: f32| {
            let target = if on { 1. } else { 0. };
            *n += (target - *n) * (1. - (-speed * dt).exp());
            if (*n - target).abs() < 0.01 {
                *n = target;
            }
            *n != target
        };
        let (w, h) = (s.width, s.height);
        let k = self.scale;
        let px = |n: i32| (n as f32 * k).round() as i32;
        let compact = self.compact;
        let active = unsafe { GetForegroundWindow() } as usize;
        let pixels = unsafe { std::slice::from_raw_parts_mut(self.data, (w * h) as usize) };
        pixels.fill(0);
        let mut f = Paint { p: pixels, w };
        let radius = if compact { h as f32 / 2. } else { 22. * k };
        f.shape(rect(0, 0, w, h), radius, 0x62636e, 0x343541, 1.);
        f.shape(
            rect(1, 1, w - 2, h - 2),
            radius - 1.,
            if compact { 0x262834 } else { 0x22232d },
            0x101116,
            1.,
        );
        let mut clock_x = 0;
        for b in &mut self.buttons {
            moving |= animate(&mut b.hover, hot == Some(b.id), 26.);
            moving |= animate(&mut b.press, self.pressed == Some(b.id), 36.);
            let cx = b.left + b.width / 2;
            let cy = h / 2;
            let lift =
                (k * (b.hover * if compact { 2. } else { 4. } - b.press * 2.)).round() as i32;
            if b.id == 0 || b.id == TRAY {
                let x = if b.id == 0 {
                    b.left + b.width + px(4)
                } else {
                    b.left - px(4)
                };
                f.shape(rect(x, h / 4, px(1), h / 2), 0., 0x454652, 0x393942, 1.);
            }
            let focused = active == b.id && b.id != 0;
            let a = b.hover * 0.82 + b.press * 0.18;
            if a > 0. || focused || b.id == 0 {
                let edge = px(if compact { 6 } else { 8 });
                let base = if b.id == 0 {
                    0x393945
                } else if focused {
                    0x30313d
                } else {
                    0x1d1e26
                };
                f.shape(
                    rect(b.left + px(2), edge, b.width - px(4), h - 2 * edge),
                    k * if compact { 13. } else { 16. },
                    mix(base, 0x515363, a),
                    mix(0x1c1c24, 0x30313d, a),
                    1.,
                );
            }
            match b.id {
                TRAY => {
                    for i in -px(6)..=px(6) {
                        let y = cy - px(3) + (i.abs() * 5 / 6) - lift;
                        f.shape(rect(cx + i, y, 1, px(2)), 0., 0xe0e3f6, 0xc3c6d7, 1.);
                    }
                }
                MORE => {
                    for i in [-1, 0, 1] {
                        f.shape(
                            rect(cx + i * px(7) - px(2), cy - px(2) - lift, px(4), px(4)),
                            2. * k,
                            0xeeeeff,
                            0xc4c6d2,
                            1.,
                        );
                    }
                }
                CLOCK => clock_x = cx,
                _ => {
                    let size = if compact { 24. } else { 32. };
                    let n = (k * size * (1. + b.hover * 0.25 - b.press * 0.19)).round() as u32;
                    let art = self.icons.get_mut(&b.id).unwrap();
                    let img = art
                        .frames
                        .entry(n)
                        .or_insert_with(|| resize(&art.original, n, n, FilterType::Lanczos3));
                    let dim = b.state == State::Minimized;
                    f.icon(
                        cx - n as i32 / 2,
                        cy - n as i32 / 2 - lift,
                        img,
                        if dim { 0.48 + 0.52 * b.hover } else { 1. },
                    );
                    if dim {
                        f.shape(
                            rect(cx - px(2), h - px(7), px(4), px(4)),
                            2. * k,
                            0xbdbed0,
                            0xa1a3b5,
                            1.,
                        );
                    } else if b.state == State::Away {
                        let x = cx + px(if compact { 10 } else { 14 });
                        let y = cy + px(if compact { 10 } else { 13 }) - lift;
                        f.shape(
                            rect(x - px(7), y - px(7), px(14), px(14)),
                            7. * k,
                            0xb4c6ff,
                            0x8299ed,
                            1.,
                        );
                        for i in 0..px(6) {
                            f.shape(
                                rect(x + px(2) - i, y - px(3) + i, px(2), px(2)),
                                0.,
                                0x16182a,
                                0x16182a,
                                1.,
                            );
                        }
                        f.shape(
                            rect(x - px(2), y - px(3), px(6), px(2)),
                            0.,
                            0x16182a,
                            0x16182a,
                            1.,
                        );
                        f.shape(
                            rect(x + px(2), y - px(3), px(2), px(6)),
                            0.,
                            0x16182a,
                            0x16182a,
                            1.,
                        );
                    }
                    if focused {
                        let len = px(if compact { 12 } else { 18 });
                        f.shape(
                            rect(cx - len / 2, h - px(6), len, px(3)),
                            1.5 * k,
                            0xc1caff,
                            0x94a5ff,
                            1.,
                        );
                    }
                }
            }
        }
        let text = |label: String, y: i32, height: i32, color: u32| {
            let chars: Vec<u16> = label.encode_utf16().collect();
            let mut r = rect(clock_x - px(29), y - px(10), px(58), px(20));
            unsafe {
                let font = CreateFontW(
                    -px(height),
                    0,
                    0,
                    0,
                    FW_SEMIBOLD as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET as u32,
                    0,
                    0,
                    CLEARTYPE_QUALITY as u32,
                    0,
                    w!("Segoe UI"),
                );
                let old = SelectObject(s.dc, font);
                SetTextColor(s.dc, color);
                DrawTextW(
                    s.dc,
                    chars.as_ptr(),
                    chars.len() as i32,
                    &mut r,
                    DT_SINGLELINE | DT_CENTER | DT_VCENTER,
                );
                SelectObject(s.dc, old);
                DeleteObject(font);
            }
        };
        text(
            format!("{:02}:{:02}", time.wHour, time.wMinute),
            h / 2 - if compact { 0 } else { px(8) },
            if compact { 15 } else { 17 },
            0xfff7f5,
        );
        if !compact {
            text(
                format!("{:02}.{:02}", time.wDay, time.wMonth),
                h / 2 + px(10),
                12,
                0xc4b8b3,
            );
        }
        unsafe {
            GdiFlush();
            for row in pixels
                .chunks_exact_mut(w as usize)
                .skip(px(7) as usize)
                .take((h - 2 * px(7)) as usize)
            {
                for c in &mut row[(clock_x - px(27)) as usize..(clock_x + px(27)) as usize] {
                    *c |= 0xff000000;
                }
            }
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            ensure!(
                UpdateLayeredWindow(
                    s.h,
                    null_mut(),
                    &self.pos,
                    &SIZE { cx: w, cy: h },
                    s.dc,
                    &POINT::default(),
                    0,
                    &blend,
                    ULW_ALPHA
                ) != 0,
                "Ошибка отрисовки дока"
            );
            if moving {
                SetTimer(s.h, ANIMATE, 12, None);
            } else {
                KillTimer(s.h, ANIMATE);
            }
        }
        Ok(())
    }
}
