use crate::{
    desktop::{Entry, primary},
    space::{Area, View},
};
use anyhow::{Result, ensure};
use std::ptr::{null, null_mut};

use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
    core::{PCWSTR, w},
};

pub const CLASS: PCWSTR = w!("EverWM.Canvas.v1");
pub const SHOW_PANEL: u32 = WM_APP + 20;

unsafe extern "system" fn procedure(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_SYSCOMMAND if wp as u32 & 0xfff0 == SC_MINIMIZE => 0,
            WM_SIZE if wp as u32 == SIZE_MINIMIZED => {
                PostThreadMessageW(
                    windows_sys::Win32::System::Threading::GetCurrentThreadId(),
                    WM_APP + 22,
                    0,
                    0,
                );
                0
            }
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let out = BeginPaint(h, &mut ps);
                let src = GetWindowLongPtrW(h, GWLP_USERDATA) as HDC;
                if !src.is_null() {
                    let r = ps.rcPaint;
                    BitBlt(
                        out,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        src,
                        r.left,
                        r.top,
                        SRCCOPY,
                    );
                }
                EndPaint(h, &ps);
                0
            }
            WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
            WM_CLOSE | WM_DISPLAYCHANGE | SHOW_PANEL => {
                PostThreadMessageW(
                    windows_sys::Win32::System::Threading::GetCurrentThreadId(),
                    WM_APP + 21,
                    m as usize,
                    0,
                );
                0
            }
            _ => DefWindowProcW(h, m, wp, lp),
        }
    }
}

// The background is kept in a compatible bitmap for expose events. DWM paints
// application content separately. No screen capture or per-frame image readback.
pub struct Surface {
    pub h: HWND,
    dc: HDC,
    bitmap: HBITMAP,
    font: HFONT,
    pub width: i32,
    pub height: i32,
    pub shown: bool,
}
impl Surface {
    fn new(class: PCWSTR, cursor: PCWSTR) -> Result<Self> {
        unsafe {
            let instance = GetModuleHandleW(null());
            let wc = WNDCLASSW {
                hInstance: instance,
                lpfnWndProc: Some(procedure),
                hCursor: LoadCursorW(null_mut(), cursor),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassW(&wc);
            let h = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class,
                class,
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            ensure!(!h.is_null(), "Не удалось создать окно EverWM");
            let display = GetDC(h);
            let dc = CreateCompatibleDC(display);
            ReleaseDC(h, display);
            let font = CreateFontW(
                -15,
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
            SelectObject(dc, font);
            SelectObject(dc, GetStockObject(NULL_PEN));
            SetBkMode(dc, TRANSPARENT as i32);
            SetWindowLongPtrW(h, GWLP_USERDATA, dc as isize);
            Ok(Self {
                h,
                dc,
                font,
                bitmap: null_mut(),
                width: 0,
                height: 0,
                shown: false,
            })
        }
    }
    fn size(&mut self, w: i32, h: i32) -> Result<()> {
        if self.width == w && self.height == h {
            return Ok(());
        }
        unsafe {
            let display = GetDC(self.h);
            let bitmap = CreateCompatibleBitmap(display, w, h);
            ReleaseDC(self.h, display);
            ensure!(!bitmap.is_null(), "Недостаточно видеопамяти для обзора");
            SelectObject(self.dc, bitmap);
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
            self.bitmap = bitmap;
            self.width = w;
            self.height = h;
        }
        Ok(())
    }
    fn fill(&self, r: RECT, color: u32) {
        unsafe {
            SetDCBrushColor(self.dc, color);
            FillRect(self.dc, &r, GetStockObject(DC_BRUSH));
        }
    }
    fn text(&self, s: &str, mut r: RECT, color: u32) {
        let v: Vec<_> = s.encode_utf16().collect();
        unsafe {
            SetTextColor(self.dc, color);
            DrawTextW(
                self.dc,
                v.as_ptr(),
                v.len() as i32,
                &mut r,
                DT_END_ELLIPSIS | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
    }
    fn present(&mut self, x: i32, y: i32, bottom_inset: i32) {
        unsafe {
            if !self.shown {
                SetWindowPos(
                    self.h,
                    HWND_TOPMOST,
                    x,
                    y,
                    self.width,
                    self.height - bottom_inset,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                self.shown = true;
            }
            InvalidateRect(self.h, null(), 0);
            UpdateWindow(self.h);
        }
    }
    pub fn hide(&mut self) {
        if self.shown {
            unsafe {
                ShowWindow(self.h, SW_HIDE);
            }
            self.shown = false;
        }
    }
    pub fn keep_visible(&self) {
        if !self.shown {
            return;
        }
        unsafe {
            if IsIconic(self.h) != 0 {
                ShowWindow(self.h, SW_SHOWNOACTIVATE);
            }
            SetWindowPos(
                self.h,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
        }
    }
}
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.h);
            DeleteDC(self.dc);
            DeleteObject(self.font);
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
        }
    }
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}
struct Thumbnail {
    index: usize,
    handle: isize,
    size: SIZE,
    visible: bool,
}
// Explorer owns the wallpaper surface. On current Windows 11 the live
// wallpaper is a child of Progman, not an independent top-level window.
fn wallpaper_host() -> HWND {
    unsafe {
        let prog = FindWindowW(w!("Progman"), null());
        if !FindWindowExW(prog, null_mut(), w!("SHELLDLL_DefView"), null()).is_null() {
            return prog;
        }
        // Older Explorer builds host the wallpaper behind the icon worker.
        let mut worker = null_mut();
        loop {
            worker = FindWindowExW(null_mut(), worker, w!("WorkerW"), null());
            if worker.is_null() {
                break;
            }
            if IsWindowVisible(worker) != 0
                && !FindWindowExW(worker, null_mut(), w!("SHELLDLL_DefView"), null()).is_null()
            {
                let back = FindWindowExW(null_mut(), worker, w!("WorkerW"), null());
                if !back.is_null() && IsWindowVisible(back) != 0 {
                    return back;
                }
            }
        }
        prog
    }
}
fn attach_wallpaper(dest: HWND, width: i32, height: i32) -> Option<Thumbnail> {
    unsafe {
        let src = wallpaper_host();
        let mut handle = 0;
        if src.is_null() || DwmRegisterThumbnail(dest, src, &mut handle) < 0 {
            return None;
        }
        let mut layer = Thumbnail {
            index: usize::MAX,
            handle,
            size: SIZE::default(),
            visible: true,
        };
        if DwmQueryThumbnailSourceSize(handle, &mut layer.size) < 0
            || layer.size.cx <= 0
            || layer.size.cy <= 0
        {
            return None;
        }
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION
                | DWM_TNP_RECTSOURCE
                | DWM_TNP_VISIBLE
                | DWM_TNP_OPACITY,
            rcDestination: rect(0, 0, width, height),
            rcSource: rect(0, 0, layer.size.cx, layer.size.cy),
            opacity: 255,
            fVisible: 1,
            fSourceClientAreaOnly: 0,
        };
        (DwmUpdateThumbnailProperties(handle, &props) >= 0).then_some(layer)
    }
}
impl Thumbnail {
    fn disconnect(&mut self) {
        if self.handle != 0 {
            unsafe {
                DwmUnregisterThumbnail(self.handle);
            }
            self.handle = 0;
            self.visible = false;
        }
    }
    fn read_size(&mut self) -> bool {
        let mut size = SIZE::default();
        if self.handle == 0
            || unsafe { DwmQueryThumbnailSourceSize(self.handle, &mut size) } < 0
            || size.cx <= 0
            || size.cy <= 0
        {
            return false;
        }
        self.size = size;
        true
    }
}
impl Drop for Thumbnail {
    fn drop(&mut self) {
        self.disconnect();
    }
}

fn clipped(area: Area, size: SIZE, width: i32, height: i32) -> Option<(RECT, RECT)> {
    let (x, y) = area.pos.pixels();
    let (w, h) = area.size.pixels();
    if w <= 0
        || h <= 0
        || size.cx <= 0
        || size.cy <= 0
        || x >= width
        || y >= height
        || x.saturating_add(w) <= 0
        || y.saturating_add(h) <= 0
    {
        return None;
    }
    let dst = RECT {
        left: x.max(0),
        top: y.max(0),
        right: (x + w).min(width),
        bottom: (y + h).min(height),
    };
    let sx = |p| ((p - x) as f64 * size.cx as f64 / w as f64).round() as i32;
    let sy = |p| ((p - y) as f64 * size.cy as f64 / h as f64).round() as i32;
    // Even a one-pixel sliver must select a non-empty source rectangle.
    let left = sx(dst.left).min(size.cx - 1);
    let top = sy(dst.top).min(size.cy - 1);
    let src = RECT {
        left,
        top,
        right: sx(dst.right).max(left + 1),
        bottom: sy(dst.bottom).max(top + 1),
    };
    Some((dst, src))
}

pub struct Canvas {
    pub auto_hide: bool,
    pub surface: Surface,
    wallpaper: Option<Thumbnail>,
    sharp: Option<crate::sharp::Scene>,
    thumbs: Vec<Thumbnail>,
    brush: HBRUSH,
    tile: (i32, usize),
    pub updates: u64,
    pub failures: u64,
    redraw: bool,
}
impl Canvas {
    pub fn new() -> Result<Self> {
        Ok(Self {
            surface: Surface::new(CLASS, IDC_ARROW)?,
            auto_hide: false,
            wallpaper: None,
            sharp: None,
            thumbs: Vec::new(),
            brush: null_mut(),
            tile: (0, 0),
            updates: 0,
            failures: 0,
            redraw: true,
        })
    }
    pub fn prepare(&mut self, display: Area, items: &[Entry], style: usize) -> Result<()> {
        let (w, h) = display.size.pixels();
        self.surface.size(w, h)?;
        self.redraw = true;
        self.thumbs.clear();
        self.wallpaper = None;
        self.sharp = None;
        let scene = crate::sharp::Scene::new(
            self.surface.h,
            display.size,
            items,
            (style == 0).then(wallpaper_host),
        );
        #[cfg(test)]
        if let Err(ref e) = scene {
            println!("DirectComposition fallback: {e:#}");
        }
        self.sharp = scene.ok();
        if self.sharp.is_none() {
            self.standard(items, style);
        }
        Ok(())
    }
    fn standard(&mut self, items: &[Entry], style: usize) {
        let (w, h) = (self.surface.width, self.surface.height);
        self.wallpaper = if style == 0 {
            attach_wallpaper(self.surface.h, w, h)
        } else {
            None
        };
        for (index, entry) in items.iter().enumerate().rev().filter(|(_, e)| !e.pinned) {
            let mut thumb = Thumbnail {
                index,
                handle: 0,
                size: SIZE::default(),
                visible: false,
            };
            unsafe {
                if DwmRegisterThumbnail(self.surface.h, entry.key.hwnd(), &mut thumb.handle) < 0 {
                    thumb.handle = 0;
                }
            }
            if !thumb.read_size() {
                (thumb.size.cx, thumb.size.cy) = entry.area.size.pixels();
            }
            if thumb.handle == 0 {
                self.failures += 1;
            }
            self.thumbs.push(thumb);
        }
    }
    fn background(&mut self, style: usize) {
        let s = &self.surface;
        let bg = [0x121010, 0x121010, 0x201713, 0x101010][style];
        let dot = [0x383434, 0x383434, 0x514035, 0x101010][style];
        let step = 28;
        unsafe {
            if self.tile != (step, style) {
                if !self.brush.is_null() {
                    DeleteObject(self.brush);
                }
                let tile = CreateCompatibleBitmap(s.dc, step, step);
                let tmp = CreateCompatibleDC(s.dc);
                SelectObject(tmp, tile);
                SetDCBrushColor(tmp, bg);
                FillRect(tmp, &rect(0, 0, step, step), GetStockObject(DC_BRUSH));
                SetDCBrushColor(tmp, dot);
                FillRect(tmp, &rect(0, 0, 2, 2), GetStockObject(DC_BRUSH));
                DeleteDC(tmp);
                self.brush = CreatePatternBrush(tile);
                DeleteObject(tile);
                self.tile = (step, style);
            }
            FillRect(s.dc, &rect(0, 0, s.width, s.height), self.brush);
        }
    }
    pub fn render(&mut self, display: Area, view: View, items: &[Entry], style: usize) {
        let full = self.redraw || self.tile.1 != style || !self.surface.shown;
        if full {
            self.background(style);
        }
        self.redraw = false;
        if let Some(scene) = &mut self.sharp {
            match scene.render(display.size, view, items) {
                Ok(n) => self.updates += n as u64,
                Err(_) => {
                    self.sharp = None;
                    self.standard(items, style);
                }
            }
        }
        let s = &mut self.surface;
        for t in &mut self.thumbs {
            let Some(entry) = items.get(t.index) else {
                continue;
            };
            let area = view.project(entry.area);
            if let Some((dst, src)) = clipped(area, t.size, s.width, s.height) {
                if t.handle != 0 {
                    let p = DWM_THUMBNAIL_PROPERTIES {
                        dwFlags: DWM_TNP_RECTDESTINATION
                            | DWM_TNP_RECTSOURCE
                            | DWM_TNP_VISIBLE
                            | DWM_TNP_OPACITY,
                        rcDestination: dst,
                        rcSource: src,
                        opacity: 255,
                        fVisible: 1,
                        fSourceClientAreaOnly: 0,
                    };
                    if unsafe { DwmUpdateThumbnailProperties(t.handle, &p) } >= 0 {
                        self.updates += 1;
                        t.visible = true;
                        continue;
                    }
                    self.failures += 1;
                    t.disconnect();
                }
                // Explorer's DWM layer sits above our GDI fallback label.
                // Leave the failed tile identifiable and clickable until retry.
                self.wallpaper = None;
                self.redraw = true;
                s.fill(dst, 0x2b2929);
                s.text(&entry.title, dst, 0xf6f6f6);
            } else if t.visible {
                let props = DWM_THUMBNAIL_PROPERTIES {
                    dwFlags: DWM_TNP_VISIBLE,
                    ..Default::default()
                };
                unsafe {
                    DwmUpdateThumbnailProperties(t.handle, &props);
                }
                t.visible = false;
            }
        }
        if full || self.redraw {
            let (left, top) = display.pos.pixels();
            // Keep the Explorer reveal strip outside the topmost overlay.
            s.present(left, top, if self.auto_hide { 2 } else { 0 });
        }
    }
    pub fn refresh_visible(&mut self, display: Area, view: View, items: &[Entry], style: usize) {
        for it in items
            .iter()
            .filter(|e| !e.pinned && view.project(e.area).visible(display.size))
        {
            crate::desktop::request_paint(it.key);
        }
        if let Some(scene) = &mut self.sharp {
            scene.refresh(self.surface.h, items);
        } else if self.thumbs.iter_mut().any(|t| {
            items
                .get(t.index)
                .is_some_and(|it| view.project(it.area).visible(display.size) && !t.read_size())
        }) {
            // A mode change can invalidate a DWM registration without
            // destroying its HWND. Rebuild in Z order, only after motion stops.
            let _ = self.prepare(display, items, style);
        }
        self.render(display, view, items, style);
    }
    pub fn close(&mut self) {
        let was_visible = self.surface.shown;
        self.surface.hide();
        if was_visible {
            refresh_pointer();
        }
        self.sharp = None;
        self.thumbs.clear();
        self.wallpaper = None;
    }
    pub fn has_wallpaper(&self) -> bool {
        self.wallpaper.is_some() || self.sharp.as_ref().is_some_and(|s| s.has_wallpaper())
    }
    #[cfg(test)]
    pub fn high_quality(&self) -> bool {
        self.sharp.is_some()
    }
    #[cfg(test)]
    pub fn use_standard_for_test(&mut self, items: &[Entry]) {
        self.sharp = None;
        self.redraw = true;
        self.thumbs.clear();
        self.wallpaper = None;
        self.standard(items, 0);
    }
    #[cfg(test)]
    pub fn lose_thumbnail_for_test(&mut self, index: usize) {
        self.thumbs
            .iter_mut()
            .find(|t| t.index == index)
            .unwrap()
            .disconnect();
    }
}
// A stationary pointer does not necessarily generate another mouse move
// when the overlay disappears. Ask the new owner for its own client/edge cursor.
fn refresh_pointer() {
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt) == 0 {
            return;
        }
        let hit = WindowFromPoint(pt);
        if hit.is_null() {
            return;
        }
        let coords = ((pt.y as u16 as usize) << 16) | pt.x as u16 as usize;
        let mut zone = 0;
        if SendMessageTimeoutW(
            hit,
            WM_NCHITTEST,
            0,
            coords as isize,
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            10,
            &mut zone,
        ) == 0
            || (zone as isize) <= 0
        {
            return;
        }
        let mut now = POINT::default();
        if GetCursorPos(&mut now) != 0
            && now.x == pt.x
            && now.y == pt.y
            && WindowFromPoint(now) == hit
        {
            PostMessageW(
                hit,
                WM_SETCURSOR,
                hit as usize,
                ((WM_MOUSEMOVE << 16) | zone as u32) as isize,
            );
        }
    }
}
impl Drop for Canvas {
    fn drop(&mut self) {
        self.close();
        if !self.brush.is_null() {
            unsafe {
                DeleteObject(self.brush);
            }
        }
    }
}

mod dock;
mod tray;
pub use dock::{CLOCK, Dock, MORE, TRAY};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::space::Point;
    #[test]
    fn cropped_thumbnail_preserves_scale() {
        let a = Area {
            pos: Point::new(-100, -40),
            size: Point::new(500, 300),
        };
        let (dst, src) = clipped(a, SIZE { cx: 1000, cy: 600 }, 320, 200).unwrap();
        assert_eq!((dst.left, dst.top, dst.right, dst.bottom), (0, 0, 320, 200));
        assert_eq!(
            (src.left, src.top, src.right, src.bottom),
            (200, 80, 840, 480)
        );
        assert!(
            clipped(
                Area {
                    pos: Point::new(1000, 0),
                    ..a
                },
                SIZE::default(),
                320,
                200
            )
            .is_none()
        );
    }
    #[test]
    fn partial_pixel_at_the_screen_edge() {
        let a = Area {
            pos: Point::new(-8191, -2047),
            size: Point::new(8192, 2048),
        };
        let (dst, src) = clipped(a, SIZE { cx: 320, cy: 240 }, 1920, 1080).unwrap();
        assert_eq!((dst.right, dst.bottom), (1, 1));
        assert_eq!(
            (src.left, src.top, src.right, src.bottom),
            (319, 239, 320, 240)
        );
        assert!(clipped(a, SIZE::default(), 1920, 1080).is_none());
    }
}
