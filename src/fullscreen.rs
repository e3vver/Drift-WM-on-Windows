//! A game owns its swap chain and native placement. Only its tile moves.
use crate::space::{Area, Point, View};
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fullscreen {
    pub monitor: Area,
    pub minimized: bool,
}
fn covers(client: Area, screen: Area) -> bool {
    // Some borderless engines extend their client two pixels past rcMonitor.
    // Check both boundaries so a large ordinary window isn't mistaken for one.
    let first = client.pos - screen.pos;
    let end = first + client.size - screen.size;
    [first.x, first.y, end.x, end.y]
        .iter()
        .all(|d| d.abs() <= 3.)
}

pub fn read(h: HWND, previous: Option<Fullscreen>) -> Option<Fullscreen> {
    unsafe {
        let minimized = IsIconic(h) != 0;
        let style = GetWindowLongW(h, GWL_STYLE) as u32;
        if minimized && let Some(old) = previous {
            return Some(Fullscreen {
                minimized: true,
                ..old
            });
        }
        if style & WS_CHILD != 0 || style & WS_CAPTION == WS_CAPTION {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut info) == 0 {
            return None;
        }
        let area = |r: RECT| Area {
            pos: Point::new(r.left, r.top),
            size: Point::new(r.right - r.left, r.bottom - r.top),
        };
        let monitor = area(info.rcMonitor);
        let client = if minimized {
            let mut placement = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            if GetWindowPlacement(h, &mut placement) == 0 {
                return None;
            }
            let mut normal = area(placement.rcNormalPosition);
            normal.pos = normal.pos + area(info.rcWork).pos - monitor.pos;
            normal
        } else {
            let mut rect = RECT::default();
            let mut origin = POINT::default();
            if GetClientRect(h, &mut rect) == 0 || ClientToScreen(h, &mut origin) == 0 {
                return None;
            }
            // SW_RESTORE clears WS_MINIMIZE before the engine receives
            // its final client size. Do not turn that transient icon into
            // an ordinary window and lose the user's tile position.
            if rect.right <= 0 || rect.bottom <= 0 || (origin.x <= -31000 && origin.y <= -31000) {
                return previous;
            }
            Area {
                pos: Point::new(origin.x, origin.y),
                size: area(rect).size,
            }
        };
        covers(client, monitor).then_some(Fullscreen { monitor, minimized })
    }
}

pub fn presenting(h: HWND) -> bool {
    read(h, None).is_some_and(|f| !f.minimized)
}

impl Fullscreen {
    pub fn view(self, tile: Area, display: Area) -> View {
        View {
            origin: tile.pos - (self.monitor.pos - display.pos),
            zoom: 1.,
        }
    }
}

#[test]
fn recognize_borderless_overscan_only_at_monitor_edges() {
    let screen = Area {
        pos: Point::new(-1920, 25),
        size: Point::new(1920, 1080),
    };
    assert!(covers(
        Area {
            size: Point::new(1920, 1082),
            ..screen
        },
        screen
    ));
    assert!(!covers(
        Area {
            size: Point::new(1920, 1040),
            ..screen
        },
        screen
    ));
    assert!(!covers(
        Area {
            pos: Point::new(-1900, 25),
            ..screen
        },
        screen
    ));
    assert!(!covers(
        Area {
            size: Point::new(8192, 2048),
            ..screen
        },
        screen
    ));
    let tile = Area {
        pos: Point::new(9350, -4300),
        ..screen
    };
    let display = Area {
        pos: Point::new(-1920, 0),
        size: Point::new(3840, 1105),
    };
    let game = Fullscreen {
        monitor: screen,
        minimized: false,
    };
    assert_eq!(
        game.view(tile, display).project(tile).pos,
        Point::new(0, 25)
    );
}
