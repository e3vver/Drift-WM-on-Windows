pub fn wheel_target(current: f64, step: f64, ticks: f64) -> f64 {
    // Keep partial wheel detents. Land exactly on 1:1 after an inverse step.
    let target = current * step.powf(ticks);
    if target >= 1. - 1e-9 {
        1.
    } else {
        target.max(MIN_ZOOM)
    }
}
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const ZERO: Self = Self { x: 0., y: 0. };
    pub fn new(x: i32, y: i32) -> Self {
        Self {
            x: x.into(),
            y: y.into(),
        }
    }
    pub fn scale(self, k: f64) -> Self {
        Self {
            x: self.x * k,
            y: self.y * k,
        }
    }
    pub fn pixels(self) -> (i32, i32) {
        (self.x.round() as i32, self.y.round() as i32)
    }
}
impl std::ops::Add for Point {
    type Output = Self;
    fn add(self, p: Self) -> Self {
        Self {
            x: self.x + p.x,
            y: self.y + p.y,
        }
    }
}
impl std::ops::Sub for Point {
    type Output = Self;
    fn sub(self, p: Self) -> Self {
        Self {
            x: self.x - p.x,
            y: self.y - p.y,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Area {
    pub pos: Point,
    pub size: Point,
}

impl Area {
    pub fn center(self) -> Point {
        self.pos + self.size.scale(0.5)
    }
    pub fn contains(self, p: Point) -> bool {
        let d = p - self.pos;
        d.x >= 0. && d.y >= 0. && d.x < self.size.x && d.y < self.size.y
    }
    pub fn union(self, other: Self) -> Self {
        let pos = Point {
            x: self.pos.x.min(other.pos.x),
            y: self.pos.y.min(other.pos.y),
        };
        let a = self.pos + self.size;
        let b = other.pos + other.size;
        Self {
            pos,
            size: Point {
                x: a.x.max(b.x),
                y: a.y.max(b.y),
            } - pos,
        }
    }
    pub fn visible(self, size: Point) -> bool {
        self.pos.x < size.x
            && self.pos.y < size.y
            && self.pos.x + self.size.x > 0.
            && self.pos.y + self.size.y > 0.
    }
}

pub const MIN_ZOOM: f64 = 0.05;
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub origin: Point,
    pub zoom: f64,
}

impl Default for View {
    fn default() -> Self {
        Self {
            origin: Point::ZERO,
            zoom: 1.,
        }
    }
}
impl View {
    pub fn world(self, pixel: Point) -> Point {
        self.origin + pixel.scale(1. / self.zoom)
    }
    pub fn project(self, area: Area) -> Area {
        Area {
            pos: (area.pos - self.origin).scale(self.zoom),
            size: area.size.scale(self.zoom),
        }
    }
    pub fn zoom_to(&mut self, anchor: Point, zoom: f64) {
        let focus = self.world(anchor);
        self.zoom = zoom.clamp(MIN_ZOOM, 1.);
        self.origin = focus - anchor.scale(1. / self.zoom);
    }
    pub fn pan(&mut self, delta: Point) {
        self.origin = self.origin - delta.scale(1. / self.zoom);
    }
    pub fn centered(center: Point, size: Point, zoom: f64) -> Self {
        Self {
            origin: center - size.scale(0.5 / zoom),
            zoom,
        }
    }
    pub fn fit(windows: impl Iterator<Item = Area>, size: Point, current: Self) -> Self {
        let bounds = windows.reduce(Area::union).unwrap_or(Area {
            pos: current.origin,
            size,
        });
        let k = (size.x / bounds.size.x).min(size.y / bounds.size.y);
        Self::centered(bounds.center(), size, (k * 0.83).clamp(MIN_ZOOM, 0.68))
    }
}

// Native window coordinates are bounded. Keep the full precision in the model,
// and share one parking position for all windows well outside the viewport.
pub fn native_position(area: Area, desktop: Area) -> (i32, i32) {
    let padding = Point::new(24, 24);
    let mut pos = area.pos;
    if !(Area {
        pos: pos + padding,
        size: area.size,
    })
    .visible(desktop.size + padding.scale(2.))
    {
        pos = Point::new(-area.size.x.ceil() as i32 - 64, 0);
    }
    (desktop.pos + pos).pixels()
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
pub struct Preferences {
    pub desktop_mouse: bool,
    pub alt_mouse: bool,
    pub smooth: bool,
    pub sensitivity: usize,
    pub pan_speed: usize,
    pub style: usize,
    pub taskbar: usize,
    pub dock: usize,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            desktop_mouse: true,
            alt_mouse: true,
            smooth: true,
            sensitivity: 1,
            pan_speed: 1,
            style: 0,
            taskbar: 1,
            dock: 0,
        }
    }
}
impl Preferences {
    pub fn system_bar(self) -> usize {
        if self.dock == 0 { self.taskbar } else { 2 }
    }
    pub fn pan_delta(self, delta: Point) -> Point {
        delta.scale([0.75, 1., 1.25, 1.5, 2., 3.][self.pan_speed.min(5)])
    }
    pub fn step(self) -> f64 {
        [1.06, 1.12, 1.18][self.sensitivity.min(2)]
    }
    pub fn normalize(&mut self) {
        self.sensitivity = self.sensitivity.min(2);
        self.pan_speed = self.pan_speed.min(5);
        self.style = self.style.min(3);
        self.taskbar = self.taskbar.min(2);
        self.dock = self.dock.min(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_dock_temporarily_overrides_taskbar() {
        for taskbar in 0..=2 {
            let mut p = Preferences {
                taskbar,
                ..Default::default()
            };
            for dock in [1, 2, 0] {
                p.dock = dock;
                assert_eq!(p.system_bar(), if dock == 0 { taskbar } else { 2 });
                assert_eq!(p.taskbar, taskbar);
            }
        }
    }
    #[test]
    fn cursor_anchor_is_invariant() {
        let p = Point::new(523, 912);
        let mut v = View {
            origin: Point::new(-920, 143),
            zoom: 1.,
        };
        let fixed = v.world(p);
        for z in [0.74, 0.03, 0.5, 0.998, 1.2] {
            v.zoom_to(p, z);
            assert!((v.world(p).x - fixed.x).abs() < 1e-8);
            assert!((v.world(p).y - fixed.y).abs() < 1e-8);
            assert!((MIN_ZOOM..=1.).contains(&v.zoom));
        }
    }
    #[test]
    fn pan_and_inverse_work_at_large_distances() {
        let mut v = View::default();
        v.zoom_to(Point::ZERO, 0.2);
        let a = Area {
            pos: Point::new(500, 150),
            size: Point::new(1240, 768),
        };
        let d = Point::new(1_000_000, -56_000_000);
        v.pan(d);
        assert_eq!(v.project(a).pos, Point::new(100, 30) + d);
        v.pan(d.scale(-1.));
        assert_eq!(v.world(v.project(a).pos), a.pos);
    }
    #[test]
    fn negative_monitor_and_parking() {
        let desktop = Area {
            pos: Point::new(-1920, 0),
            size: Point::new(3840, 1080),
        };
        let area = Area {
            pos: Point::new(-400, 500),
            size: Point::new(500, 500),
        };
        assert_eq!(native_position(area, desktop), (-2320, 500));
        for x in [-1_000_000, 2_000_000] {
            assert_eq!(
                native_position(
                    Area {
                        pos: Point::new(x, 520),
                        ..area
                    },
                    desktop
                ),
                (-2484, 0)
            );
        }
    }
    #[test]
    fn fit_and_hit_testing() {
        let screen = Point::new(1920, 1080);
        let windows = [
            Area {
                pos: Point::new(-3000, 300),
                size: screen,
            },
            Area {
                pos: Point::new(900, 18),
                size: screen,
            },
        ];
        let v = View::fit(windows.into_iter(), screen, View::default());
        for w in windows {
            let projected = v.project(w);
            assert!(projected.contains(projected.center()));
            assert!(projected.pos.x >= 0. && projected.pos.x + projected.size.x <= screen.x);
        }
    }
    #[test]
    fn smooth_wheel_roundtrip() {
        let mut z = 1.;
        for _ in 0..8 {
            z = wheel_target(z, 1.18, -0.125);
        }
        assert!((z - 1. / 1.18).abs() < 1e-9);
        assert_eq!(wheel_target(z, 1.18, 1.), 1.);
        let p: Preferences =
            serde_json::from_str(r#"{"auto_hide":false,"sensitivity":2}"#).unwrap();
        assert_eq!(p.taskbar, 1);
        assert_eq!(p.sensitivity, 2);
    }
    #[test]
    fn pan_speed_is_saved_and_independent_of_zoom() {
        let old: Preferences = serde_json::from_str("{}").unwrap();
        let p = Preferences {
            pan_speed: 3,
            ..old
        };
        let saved: Preferences = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(saved.step(), old.step());
        for zoom in [1., 0.5, 0.1] {
            let mut view = View {
                zoom,
                ..View::default()
            };
            view.pan(saved.pan_delta(Point::new(80, -40)));
            assert_eq!(view.origin.scale(zoom), Point::new(-120, 60));
        }
    }
    #[test]
    fn taskbar_defaults_to_native_auto_hide_and_respects_explicit_choice() {
        assert_eq!(Preferences::default().taskbar, 1);
        for mode in 0..=2 {
            let p: Preferences = serde_json::from_str(&format!(r#"{{"taskbar":{mode}}}"#)).unwrap();
            assert_eq!(p.taskbar, mode);
        }
    }
}
