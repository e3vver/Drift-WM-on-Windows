use super::*;
use std::time::Instant;

const POLL: usize = 91;
// Explorer keeps ownership of the icon grid and delivers left/right clicks,
// drag/reorder and tooltips directly to the registered applications.
fn popup() -> HWND {
    unsafe {
        for name in [
            w!("TopLevelWindowForOverflowXamlIsland"),
            w!("NotifyIconOverflowWindow"),
        ] {
            let h = FindWindowW(name, null());
            if !h.is_null() && IsWindowVisible(h) != 0 {
                return h;
            }
        }
        null_mut()
    }
}

pub struct Tray {
    pub surface: Surface,
    start: Option<Instant>,
    scale: f32,
    anchor: (i32, i32),
    hot: Option<usize>,
    actions: [RECT; 3],
    position: POINT,
}
impl Tray {
    pub fn new() -> Result<Self> {
        Ok(Self {
            surface: Surface::new(w!("EverWM.Tray.v1"), IDC_ARROW)?,
            start: None,
            scale: 1.,
            anchor: (0, 0),
            hot: None,
            actions: [RECT::default(); 3],
            position: POINT::default(),
        })
    }
    pub fn keep_visible(&self) {
        if !self.surface.shown {
            return;
        }
        let host = popup();
        if !host.is_null() {
            unsafe {
                let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_ASYNCWINDOWPOS;
                // Explorer processes its move asynchronously. Raise our own
                // frame first, then let the icon grid land on top of it.
                self.surface.keep_visible();
                SetWindowPos(host, HWND_TOPMOST, 0, 0, 0, 0, flags);
            }
        }
    }
    pub fn hide(&mut self) {
        unsafe {
            KillTimer(self.surface.h, POLL);
        }
        self.surface.hide();
        self.start = None;
        self.hot = None;
    }
    pub fn toggle(&mut self, x: i32, y: i32, k: f32) {
        if self.surface.shown {
            self.hide();
            if !popup().is_null() {
                crate::shell::open_tray();
            }
            return;
        }
        if self.start.is_some() {
            return;
        }
        self.anchor = (x, y);
        self.scale = k;
        self.start = Some(Instant::now());
        if popup().is_null() {
            crate::shell::open_tray();
        }
        unsafe {
            SetTimer(self.surface.h, POLL, 15, None);
        }
    }
    fn at(&self, x: i32, y: i32) -> Option<usize> {
        self.actions
            .iter()
            .position(|a| x >= a.left && x < a.right && y >= a.top && y < a.bottom)
    }
    pub fn event(&mut self, msg: &MSG) -> Result<bool> {
        let Some(start) = self.start else {
            return Ok(false);
        };
        if msg.message == WM_LBUTTONUP && self.surface.shown {
            let hit = self.at(msg.lParam as i16 as i32, (msg.lParam >> 16) as i16 as i32);
            if let Some(i) = hit {
                self.hide();
                if i == 2 {
                    return Ok(true);
                }
                crate::shell::shortcut(if i == 0 { b'A' } else { b'N' });
            }
            return Ok(false);
        }
        let host = popup();
        if host.is_null() {
            if self.surface.shown || start.elapsed().as_millis() > 1250 {
                self.hide();
            }
            return Ok(false);
        }
        let Some(area) = crate::desktop::bounds(host) else {
            return Ok(false);
        };
        let (gw, gh) = area.size.pixels();
        if gw < 16 || gh < 16 {
            return Ok(false);
        }
        let k = self.scale;
        let px = |n: i32| (n as f32 * k).round() as i32;
        let w = gw.max(px(324));
        let height = gh + px(94);
        let x = (self.anchor.0 - w / 2).clamp(0, (primary().x as i32 - w).max(0));
        let y = (self.anchor.1 - height - px(10)).max(0);
        let grid = (x + (w - gw) / 2, y + px(35));
        let moved = grid != area.pos.pixels();
        let mut p = POINT::default();
        unsafe {
            if moved {
                SetWindowPos(
                    host,
                    null_mut(),
                    grid.0,
                    grid.1,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER | SWP_ASYNCWINDOWPOS,
                );
            }
            GetCursorPos(&mut p);
        }
        let hot = self.at(p.x - x, p.y - y);
        let s = &mut self.surface;
        let resized = !s.shown
            || s.width != w
            || s.height != height
            || self.position.x != x
            || self.position.y != y;
        if !resized && !moved && hot == self.hot {
            return Ok(false);
        }
        self.position = POINT { x, y };
        self.hot = hot;
        s.size(w, height)?;
        unsafe {
            if resized {
                let region = CreateRoundRectRgn(0, 0, w + 1, height + 1, px(40), px(40));
                if SetWindowRgn(s.h, region, 0) == 0 {
                    DeleteObject(region);
                }
                SetTimer(s.h, POLL, 45, None);
            }
            s.fill(rect(0, 0, w, height), 0x544e4a);
            SelectObject(s.dc, GetStockObject(DC_BRUSH));
            SetDCBrushColor(s.dc, 0x1e1817);
            RoundRect(s.dc, 1, 1, w - 1, height - 1, px(39), px(39));
            let font = CreateFontW(
                -px(14),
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
            s.text(
                "Системный трей",
                rect(px(18), px(8), w - px(98), px(30)),
                0xfaf7f5,
            );
            let mut time = SYSTEMTIME::default();
            windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut time);
            s.text(
                &format!("{:02}.{:02}", time.wDay, time.wMonth),
                rect(w - px(56), px(8), px(49), px(30)),
                0xc9beb8,
            );
            let step = (w - px(22)) / 3;
            for (i, label) in ["Сеть и звук", "События", "EverWM"].iter().enumerate()
            {
                let mut r = rect(
                    px(14) + step * i as i32,
                    height - px(48),
                    step - px(6),
                    px(34),
                );
                self.actions[i] = r;
                SetDCBrushColor(
                    s.dc,
                    match (i == 2, hot == Some(i)) {
                        (true, true) => 0xffdfcf,
                        (true, false) => 0xffcbbb,
                        (false, true) => 0x514943,
                        _ => 0x37302c,
                    },
                );
                RoundRect(s.dc, r.left, r.top, r.right, r.bottom, px(21), px(21));
                SetTextColor(s.dc, if i == 2 { 0x271c17 } else { 0xfbf7f5 });
                let text: Vec<_> = label.encode_utf16().collect();
                DrawTextW(
                    s.dc,
                    text.as_ptr(),
                    text.len() as i32,
                    &mut r,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
            }
            SelectObject(s.dc, old);
            DeleteObject(font);
            if resized || moved {
                SetWindowPos(
                    s.h,
                    HWND_TOPMOST,
                    x,
                    y,
                    w,
                    height,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                SetWindowPos(
                    host,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_ASYNCWINDOWPOS,
                );
                s.shown = true;
            }
            InvalidateRect(s.h, null(), 0);
            UpdateWindow(s.h);
        }
        Ok(false)
    }
}
