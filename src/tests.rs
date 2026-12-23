use crate::{
    App,
    desktop::{self, Desktop, Entry},
    engine::Snapshot,
    panel,
    session::{Key, taskbar_state},
    space::{Area, Point, Preferences, View},
    surface::{Canvas, Dock},
};
use anyhow::{Result, ensure};
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*};
const TEST_COLOR: u32 = 0x382a1e;
use slint::{
    ComponentHandle, PhysicalSize,
    platform::{
        self, WindowAdapter,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    },
};
use std::{
    ptr::{null, null_mut},
    rc::Rc,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Graphics::Dwm::DwmFlush,
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::WindowsAndMessaging::*,
    },
    core::w,
};

struct Offscreen(Rc<MinimalSoftwareWindow>);
impl platform::Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}
#[test]
#[ignore = "Renders sample data, without reading the live desktop"]
fn screenshots() -> Result<()> {
    let win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(Offscreen(win.clone()))).unwrap();
    let u = App::new()?;
    win.set_size(PhysicalSize::new(1040, 662));
    u.show()?;
    panel::graphics(&u);
    u.set_startup(true);
    let mut model = panel::Model::default();
    let items = [
        ("EverEngine", 820, 72, 995, 825),
        ("EverHub", 52, 151, 730, 580),
        ("EverUnlocker", 1940, 170, 1100, 700),
    ];
    let snapshot = Snapshot {
        items: items
            .into_iter()
            .enumerate()
            .map(|(id, (title, x, y, w, h))| Entry {
                key: Key {
                    id: id + 1,
                    pid: 0,
                    thread: 0,
                },
                area: Area {
                    pos: Point::new(x, y),
                    size: Point::new(w, h),
                },
                title: title.to_string(),
                last: (x, y),
                pinned: false,
                resized: false,
                full: None,
            })
            .collect(),
        display: Area {
            pos: Point::ZERO,
            size: Point::new(1920, 1080),
        },
        view: View::default(),
        prefs: Preferences {
            dock: 1,
            ..Default::default()
        },
        active: true,
        status: String::new(),
    };
    model.display(&u, snapshot.clone());
    for (name, page) in [
        ("space", 0),
        ("windows", 1),
        ("taskbar", 2),
        ("controls", 3),
        ("about", 4),
        ("small", 3),
        ("empty", 0),
    ] {
        if name == "small" {
            win.set_size(PhysicalSize::new(924, 604));
        }
        if name == "empty" {
            model.display(
                &u,
                Snapshot {
                    items: Vec::new(),
                    ..snapshot.clone()
                },
            );
        }
        u.set_page(page);
        platform::update_timers_and_animations();
        let mut first =
            vec![slint::Rgb8Pixel::default(); (win.size().width * win.size().height) as usize];
        win.draw_if_needed(|r| {
            r.render(&mut first, win.size().width as usize);
        });
        thread::sleep(Duration::from_millis(125));
        platform::update_timers_and_animations();
        u.window().request_redraw();
        let size = win.size();
        let mut px = vec![slint::Rgb8Pixel::default(); (size.width * size.height) as usize];
        assert!(win.draw_if_needed(|r| {
            r.render(&mut px, size.width as usize);
        }));
        let file = std::fs::File::create(format!("target/{name}.png"))?;
        let mut encoder = png::Encoder::new(file, size.width, size.height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()?
            .write_image_data(&px.iter().flat_map(|p| [p.r, p.g, p.b]).collect::<Vec<_>>())?;
    }
    Ok(())
}

unsafe extern "system" fn fixture_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if m == WM_GETMINMAXINFO {
            let result = DefWindowProcW(h, m, w, l);
            let limits = &mut *(l as *mut MINMAXINFO);
            limits.ptMaxTrackSize = POINT { x: 15360, y: 15360 };
            return result;
        }
        if m != WM_PAINT {
            return DefWindowProcW(h, m, w, l);
        }
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(h, &mut ps);
        let frame = GetPropW(h, w!("EverWM.TestFrame")) as usize;
        if frame != 0 {
            let brush = CreateSolidBrush(if frame == 2 { 0x38694f } else { TEST_COLOR });
            FillRect(dc, &ps.rcPaint, brush);
            GdiFlush();
            DeleteObject(brush);
        }
        if frame != 0 {
            EndPaint(h, &ps);
            return 0;
        }
        SetTextColor(dc, 0xffffff);
        SetBkMode(dc, TRANSPARENT as i32);
        for (y, height) in [(8, 22), (35, 17), (56, 14), (128, 12)] {
            let font = CreateFontW(
                -height,
                0,
                0,
                0,
                500,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                w!("Segoe UI"),
            );
            let prev = SelectObject(dc, font);
            let mut r = RECT {
                left: 17,
                top: y,
                right: 300,
                bottom: y + 30,
            };
            DrawTextW(
                dc,
                w!("EverWM   Мелкий текст   12345"),
                -1,
                &mut r,
                DT_SINGLELINE,
            );
            SelectObject(dc, prev);
            DeleteObject(font);
        }
        EndPaint(h, &ps);
        0
    }
}
// Only the interior of our synthetic text fixture is sampled.
fn quality_sample(area: Area, name: &str) -> Result<(f64, u32)> {
    let (x, y) = area.pos.pixels();
    let (width, height) = area.size.pixels();
    let (width, height) = (width - 22, height - 26);
    unsafe {
        let dc = GetDC(null_mut());
        let mem = CreateCompatibleDC(dc);
        let mut pixels = null_mut();
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0);
        ensure!(!bitmap.is_null());
        SelectObject(mem, bitmap);
        BitBlt(mem, 0, 0, width, height, dc, x + 11, y + 15, SRCCOPY);
        GdiFlush();
        let patch: Vec<u8> =
            std::slice::from_raw_parts(pixels.cast::<u8>(), (width * height * 4) as usize)
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|p| [p[2], p[1], p[0]])
                .collect();
        DeleteDC(mem);
        DeleteObject(bitmap);
        ReleaseDC(null_mut(), dc);
        let file = std::fs::File::create(format!("target/{name}.png"))?;
        let mut encoder = png::Encoder::new(file, width as u32, height as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header()?.write_image_data(&patch)?;
        let rows = patch.as_chunks::<3>().0.chunks(width as usize);
        let mut score = 0.;
        for row in rows.skip(24).take((height / 3) as usize) {
            for pair in row.windows(2) {
                score += (pair[1][1] as f64 - pair[0][1] as f64).powi(2);
            }
        }
        // The sampled patch begins 11 pixels right and 15 below the tile.
        let (cx, cy) = area.center().pixels();
        let mid = ((cy - y - 15) * width + (cx - x - 11)) as usize * 3;
        let color = u32::from_le_bytes([patch[mid], patch[mid + 1], patch[mid + 2], 0]);
        Ok((score, color))
    }
}
struct Fixtures {
    keys: Vec<Key>,
    thread: u32,
    join: Option<thread::JoinHandle<()>>,
}
impl Fixtures {
    fn create(n: usize) -> Self {
        let (tx, rx) = mpsc::channel();
        let join = thread::spawn(move || unsafe {
            let mut windows = Vec::new();
            let name = w!("EverWM.IsolatedFixture");
            let instance = GetModuleHandleW(null());
            let brush = CreateSolidBrush(TEST_COLOR);
            RegisterClassW(&WNDCLASSW {
                hInstance: instance,
                lpfnWndProc: Some(fixture_proc),
                lpszClassName: name,
                hbrBackground: brush,
                ..Default::default()
            });
            for i in 0..n {
                let h = CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    name,
                    w!("EverWM • Проверка"),
                    WS_OVERLAPPEDWINDOW,
                    40 + (i % 4) as i32 * 370,
                    90 + (i / 4) as i32 * 365,
                    330,
                    245,
                    null_mut(),
                    null_mut(),
                    instance,
                    null(),
                );
                assert!(!h.is_null());
                ShowWindow(h, SW_SHOWNOACTIVATE);
                windows.push(Key::read(h));
            }
            tx.send((windows.clone(), GetCurrentThreadId())).unwrap();
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                DispatchMessageW(&msg);
            }
            for k in windows {
                DestroyWindow(k.hwnd());
            }
            UnregisterClassW(name, instance);
            DeleteObject(brush);
        });
        let (keys, thread) = rx.recv().unwrap();
        Self {
            keys,
            thread,
            join: Some(join),
        }
    }
}
impl Drop for Fixtures {
    fn drop(&mut self) {
        unsafe {
            PostThreadMessageW(self.thread, WM_QUIT, 0, 0);
        }
        if let Some(j) = self.join.take() {
            j.join().unwrap();
        }
    }
}
fn verify(items: &[Entry]) -> Result<()> {
    let start = Instant::now();
    loop {
        let mismatch = items
            .iter()
            .find(|it| desktop::bounds(it.key.hwnd()).unwrap().pos.pixels() != it.last);
        let Some(win) = mismatch else {
            return Ok(());
        };
        ensure!(
            start.elapsed() < Duration::from_millis(550),
            "Expected {:?}, got {:?}",
            win.last,
            desktop::bounds(win.key.hwnd())
        );
        thread::sleep(Duration::from_millis(1));
    }
}
fn summary(name: &str, mut samples: Vec<f64>) {
    samples.sort_by(f64::total_cmp);
    let n = samples.len();
    println!(
        "{name}   n={n}   mean={:.3} ms   p50={:.3} ms   p95={:.3} ms   max={:.3} ms",
        samples.iter().sum::<f64>() / n as f64,
        samples[n / 2],
        samples[n * 95 / 100],
        samples[n - 1]
    );
}

#[test]
#[ignore = "Creates only temporary test windows on the interactive desktop"]
fn native_motion() -> Result<()> {
    let bar = taskbar_state()?;
    let fixtures = Fixtures::create(8);
    let mut desktop = Desktop::new();
    desktop.session.isolated = true;
    let display = desktop.display;
    desktop.items = fixtures
        .keys
        .iter()
        .map(|&key| {
            let raw = desktop::bounds(key.hwnd()).unwrap();
            Entry {
                key,
                title: "EverWM".into(),
                last: raw.pos.pixels(),
                area: Area {
                    pos: raw.pos - display.pos,
                    size: raw.size,
                },
                pinned: false,
                resized: false,
                full: None,
            }
        })
        .collect();
    let initial = desktop.items.clone();
    let mut canvas = Canvas::new()?;
    canvas.prepare(display, &desktop.items, 0)?;
    println!("DirectComposition high quality = {}", canvas.high_quality());
    ensure!(
        canvas.high_quality(),
        "DirectComposition not available on this machine"
    );
    ensure!(canvas.has_wallpaper(), "Missing desktop wallpaper layer");
    let mut cpu = Vec::new();
    let mut paced = Vec::new();
    let mut pan = Vec::new();
    let mut batch = Vec::new();
    let mut thumbnail_calls = 0;
    for n in 0..130 {
        let view = View::centered(
            display.size.scale(0.5),
            display.size,
            0.70 + (n as f64 * 0.06).cos() * 0.25,
        );
        let start = Instant::now();
        canvas.render(display, view, &desktop.items, 0);
        let submit = start.elapsed().as_secs_f64() * 1e3;
        ensure!(unsafe { DwmFlush() } >= 0);
        if n >= 10 {
            cpu.push(submit);
            paced.push(start.elapsed().as_secs_f64() * 1e3);
        }
        thumbnail_calls += desktop.items.len() as u64;
    }
    ensure!(
        canvas.updates == thumbnail_calls && canvas.failures == 0,
        "DWM updates={} failures={}",
        canvas.updates,
        canvas.failures
    );
    unsafe {
        let view = View::centered(display.size.scale(0.5), display.size, 0.55);
        canvas.render(display, view, &desktop.items, 0);
        DwmFlush();
        DwmFlush();
        let (x, y) = (view.project(desktop.items[0].area).center() + display.pos).pixels();
        // Read the center pixel from the same DIB as the text measurements.
        let mut tile = view.project(desktop.items[0].area);
        tile.pos = tile.pos + display.pos;
        let (_, px) = quality_sample(tile, "thumbnail")?;
        println!(
            "Thumbnail color {px:X}, expected {TEST_COLOR:X}; mode {}",
            canvas.high_quality()
        );
        ensure!(
            [0, 8, 16]
                .iter()
                .all(|bit| ((px >> bit) & 255u32).abs_diff((TEST_COLOR >> bit) & 255u32) <= 8),
            "Thumbnail behind wallpaper or not drawn at ({x}, {y})"
        );
        SendMessageW(canvas.surface.h, WM_SYSCOMMAND, SC_MINIMIZE as usize, 0);
        ensure!(
            IsWindowVisible(canvas.surface.h) != 0 && IsIconic(canvas.surface.h) == 0,
            "Canvas hidden by minimize"
        );
    }
    println!(
        "DWM {} successful thumbnail updates | {} failures | {:.0} x {:.0}",
        canvas.updates, canvas.failures, display.size.x, display.size.y
    );
    summary("Zoom submit", cpu);
    summary("Zoom + DwmFlush", paced);
    let mut scores = [0.; 2];
    for (i, name) in ["hq", "standard"].into_iter().enumerate() {
        if i == 1 {
            canvas.use_standard_for_test(&desktop.items);
        }
        for zoom in [60, 75, 90, 100] {
            let view = View::centered(display.size.scale(0.5), display.size, zoom as f64 / 100.);
            canvas.render(display, view, &desktop.items, 0);
            unsafe {
                DwmFlush();
                DwmFlush();
                DwmFlush();
            }
            let mut area = view.project(desktop.items[0].area);
            area.pos = area.pos + display.pos;
            let (score, _) = quality_sample(area, &format!("{name}{zoom}"))?;
            println!("Text edge energy at {zoom}% {name}: {score}");
            scores[i] += score;
        }
    }
    println!("Overall text edge ratio {:.3}", scores[0] / scores[1]);
    ensure!(
        scores[0] > scores[1],
        "Expected more fine detail with high quality resampling"
    );
    canvas.close();
    for n in 0..130 {
        desktop.view.origin = Point::new(-n, -n / 2);
        let start = Instant::now();
        desktop.commit()?;
        let submit = start.elapsed().as_secs_f64() * 1e3;
        verify(&desktop.items)?;
        if n >= 10 {
            pan.push(start.elapsed().as_secs_f64() * 1e3);
            batch.push(submit);
        }
        unsafe {
            DwmFlush();
        }
    }
    summary("Pan submit", batch);
    summary("Pan + GetWindowRect confirmation", pan);
    desktop.view.origin = Point::new(1_000_000, -700_000);
    desktop.commit()?;
    verify(&desktop.items)?;
    assert!(
        desktop
            .items
            .iter()
            .all(|it| it.last.0 < display.pos.x as i32)
    );
    desktop.pin(initial[0].key.id)?;
    verify(&initial[..1])?;
    desktop.view = View::default();
    desktop.commit()?;
    verify(&initial)?;
    desktop.view.pan(Point::new(50, 20));
    desktop.commit()?;
    verify(&desktop.items[1..])?;
    desktop.session.reset()?;
    verify(&initial)?;
    let mut dock = Dock::new()?;
    for style in [1, 2, 0] {
        dock.show(style, &desktop.items)?;
        assert_eq!(dock.surface.shown, style != 0);
    }
    let key = initial[1].key;
    let h = key.hwnd();
    let original = desktop::bounds(h).unwrap();
    let await_zoomed = |state: bool| -> Result<()> {
        let start = Instant::now();
        while (unsafe { IsZoomed(h) } != 0) != state {
            ensure!(
                start.elapsed() < Duration::from_millis(900),
                "Unexpected maximized state"
            );
            thread::sleep(Duration::from_millis(4));
        }
        unsafe {
            DwmFlush();
        }
        Ok(())
    };
    unsafe {
        ShowWindowAsync(h, SW_SHOWMAXIMIZED);
    }
    await_zoomed(true)?;
    let full = desktop::bounds(h).unwrap();
    desktop.items = vec![Entry {
        area: Area {
            pos: full.pos - display.pos,
            size: full.size,
        },
        last: full.pos.pixels(),
        ..initial[1].clone()
    }];
    desktop.view.origin = Point::new(440, 210);
    desktop.commit()?;
    await_zoomed(false)?;
    verify(&desktop.items)?;
    ensure!(
        desktop::bounds(h).unwrap().size == full.size,
        "Size changed when panning maximized window"
    );
    desktop.session.reset()?;
    await_zoomed(true)?;
    unsafe {
        ShowWindowAsync(h, SW_RESTORE);
    }
    await_zoomed(false)?;
    ensure!(
        desktop::bounds(h) == Some(original),
        "Unexpected normal window placement"
    );
    println!("Maximized window moved at native size and restored.");
    ensure!(bar == taskbar_state()?, "Изменился режим системной панели");
    Ok(())
}

#[test]
#[ignore = "Interactive desktop, toggles only a temporary game-style fixture"]
fn fullscreen_roundtrip() -> Result<()> {
    let f = Fixtures::create(1);
    let key = f.keys[0];
    let h = key.hwnd();
    let (width, height) = desktop::primary().pixels();
    let wait = |condition: &dyn Fn() -> bool| -> Result<()> {
        let start = Instant::now();
        while !condition() {
            ensure!(
                start.elapsed() < Duration::from_secs(2),
                "Timed out at {:?}",
                desktop::bounds(h)
            );
            thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    };
    unsafe {
        SetPropW(h, w!("EverWM.Settings"), h);
        SetWindowLongW(h, GWL_EXSTYLE, WS_EX_APPWINDOW as i32);
    }
    let mut desk = Desktop::new();
    let scan = |desk: &mut Desktop| -> Result<()> {
        desk.session.isolated = false;
        desk.scan_active(false)?;
        desk.session.isolated = true;
        desk.items.retain(|e| e.key == key);
        ensure!(desk.items.len() == 1, "Game disappeared from the canvas");
        Ok(())
    };
    scan(&mut desk)?;
    let framed = unsafe { GetWindowLongW(h, GWL_STYLE) };
    let set_mode = |flags: i32, w: i32, ht: i32| -> Result<()> {
        unsafe {
            SetWindowLongW(h, GWL_STYLE, flags);
            SetWindowPos(
                h,
                null_mut(),
                0,
                0,
                w,
                ht,
                SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOZORDER | SWP_ASYNCWINDOWPOS,
            );
        }
        wait(&|| desktop::bounds(h).is_some_and(|r| r.size.pixels() == (w, ht)))
    };
    set_mode((WS_POPUP | WS_VISIBLE) as i32, width, height + 2)?;
    scan(&mut desk)?;
    let native = desktop::bounds(h);
    let saved = Point::new(9700, -3880);
    desk.items[0].area.pos = saved;
    desk.commit()?;
    thread::sleep(Duration::from_millis(65));
    ensure!(
        desktop::bounds(h) == native,
        "Moving the tile moved the fullscreen HWND"
    );
    unsafe {
        ShowWindowAsync(h, SW_SHOWMINNOACTIVE);
    }
    wait(&|| unsafe { IsIconic(h) != 0 })?;
    scan(&mut desk)?;
    ensure!(desk.items[0].area.pos == saved && desk.items[0].area.size == desktop::primary());
    desk = crate::engine::exercise_game(desk)?;
    let moved = desk.items[0].area.pos;
    ensure!(moved != saved);
    wait(&|| unsafe { IsIconic(h) == 0 })?;
    scan(&mut desk)?;
    ensure!(desk.items[0].area.pos == moved && desktop::bounds(h) == native);
    set_mode(framed, 660, 430)?;
    scan(&mut desk)?;
    desk.items[0].area.pos = Point::new(123, 95) - desk.display.pos;
    desk.items[0].area.size = Point::new(820, 540);
    desk.items[0].resized = true;
    desk.commit()?;
    wait(&|| {
        desktop::bounds(h)
            .is_some_and(|b| b.pos.pixels() == (123, 95) && b.size.pixels() == (820, 540))
    })?;
    ensure!(unsafe { GetWindowLongW(h, GWL_STYLE) } as u32 & WS_THICKFRAME != 0);
    Ok(())
}

#[test]
#[ignore = "Optional dedicated Godot test instance, never attach to a user's play session"]
fn game_motion() -> Result<()> {
    let pid = std::env::var("EVERWM_TEST_GAME_PID")?.parse::<u32>()?;
    let full = std::env::var("EVERWM_TEST_GAME_MODE")? == "fullscreen";
    let mut desk = Desktop::new();
    desk.scan_active(false)?;
    desk.items
        .retain(|it| it.key.pid == pid && desktop::class(it.key.hwnd()) == "Engine");
    desk.session.isolated = true;
    ensure!(desk.items.len() == 1, "Need one temporary game instance");
    let key = desk.items[0].key;
    let h = key.hwnd();
    let start = desktop::bounds(h);
    ensure!(
        desk.items[0].full.is_some() == full,
        "Wrong initial mode: {start:?}"
    );
    desk = crate::engine::exercise_game(desk)?;
    if full {
        ensure!(desktop::bounds(h) == start);
        desk.park_game(key);
        let since = Instant::now();
        while unsafe { IsIconic(h) == 0 } {
            ensure!(since.elapsed() < Duration::from_secs(2));
            thread::sleep(Duration::from_millis(10));
        }
        thread::sleep(Duration::from_millis(210));
        let pos = desk.items[0].area.pos;
        desk.session.isolated = false;
        desk.scan_active(false)?;
        desk.items.retain(|it| it.key == key);
        desk.session.isolated = true;
        ensure!(desk.items.len() == 1 && desk.items[0].area.pos == pos);
        desk = crate::engine::exercise_game(desk)?;
        ensure!(desktop::bounds(h) == start);
    } else {
        let size = desk.items[0].area.size;
        desk.items[0].area.size = size + Point::new(30, 24);
        desk.items[0].resized = true;
        desk.commit()?;
        verify(&desk.items)?;
        let since = Instant::now();
        while desktop::bounds(h).is_none_or(|r| r.size != size + Point::new(30, 24)) {
            ensure!(
                since.elapsed() < Duration::from_secs(2),
                "Windowed resize failed"
            );
            thread::sleep(Duration::from_millis(10));
        }
        desk.items[0].area.size = size;
        desk.items[0].resized = true;
        desk.commit()?;
    }
    desk.session.reset()?;
    let mut response = 0;
    ensure!(
        unsafe { SendMessageTimeoutW(h, WM_NULL, 0, 0, SMTO_BLOCK, 1500, &mut response) } != 0,
        "Game did not process a window message"
    );
    Ok(())
}

#[test]
#[ignore = "Interactive desktop with Task Manager open, only moves own fixture"]
fn panel_and_taskmgr() -> Result<()> {
    let task = unsafe { FindWindowW(w!("TaskManagerWindow"), null()) };
    ensure!(!task.is_null(), "Open Task Manager before this test");
    let initial = desktop::bounds(task);
    let fixtures = Fixtures::create(2);
    let key = fixtures.keys[0];
    let h = key.hwnd();
    unsafe {
        for k in &fixtures.keys {
            SetWindowLongW(k.hwnd(), GWL_EXSTYLE, WS_EX_APPWINDOW as i32);
        }
        SetPropW(h, w!("EverWM.Settings"), h);
    }
    let mut desk = Desktop::new();
    desk.scan()?;
    ensure!(desk.items.iter().any(|i| i.key == key), "Missing own panel");
    ensure!(
        !desk
            .items
            .iter()
            .any(|i| i.key == fixtures.keys[1] || i.key.hwnd() == task)
    );
    let mut canvas = Canvas::new()?;
    canvas.prepare(desk.display, &desk.items, 0)?;
    let mut times = Vec::new();
    for i in 0..130 {
        let start = Instant::now();
        let v = View {
            origin: Point::new(i - 65, 0),
            zoom: 1.,
        };
        canvas.render(desk.display, v, &desk.items, 0);
        unsafe {
            DwmFlush();
        }
        if i >= 10 {
            times.push(start.elapsed().as_secs_f64() * 1e3);
        }
    }
    println!("HQ={} layers={}", canvas.high_quality(), desk.items.len());
    summary("Pan with Task Manager + DwmFlush", times);
    canvas.close();
    desk.session.isolated = true;
    desk.items.retain(|i| i.key == key);
    let old = desk.items[0].last;
    desk.items[0].area.pos = desk.items[0].area.pos + Point::new(110, 60);
    desk.commit()?;
    verify(&desk.items)?;
    ensure!(desk.items[0].last == (old.0 + 110, old.1 + 60));
    let wanted = desk.items[0].area.size + Point::new(125, 0);
    desk.items[0].area.size = wanted;
    desk.items[0].resized = true;
    desk.commit()?;
    let limit = Instant::now();
    while desktop::bounds(h).is_none_or(|r| r.size != wanted) {
        ensure!(
            limit.elapsed() < Duration::from_secs(1),
            "Right edge resize failed"
        );
        thread::sleep(Duration::from_millis(4));
    }
    ensure!(unsafe { GetWindowLongW(h, GWL_STYLE) } as u32 & WS_THICKFRAME != 0);
    println!("Right edge resize +125px, native frame retained");
    ensure!(initial == desktop::bounds(task));
    unsafe {
        ShowWindowAsync(h, SW_MINIMIZE);
    }
    let start = Instant::now();
    while unsafe { IsIconic(h) } == 0 {
        ensure!(start.elapsed() < Duration::from_secs(1));
        thread::sleep(Duration::from_millis(5));
    }
    let tasks = desktop::task_windows();
    ensure!(tasks.contains(&key) && !tasks.contains(&fixtures.keys[1]));
    println!("Minimized panel remains in the switcher");
    desk.session.reset()?;
    Ok(())
}

#[test]
#[ignore = "Interactive desktop, checks a wide synthetic window at extreme zoom"]
fn oversized_live_window() -> Result<()> {
    let fixtures = Fixtures::create(1);
    let key = fixtures.keys[0];
    let display = desktop::screen();
    unsafe {
        SetWindowPos(
            key.hwnd(),
            null_mut(),
            20,
            20,
            8192,
            1024,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        );
    }
    let start = Instant::now();
    let raw = loop {
        if let Some(b) = desktop::bounds(key.hwnd())
            && b.size.x >= 8192.
        {
            break b;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(1),
            "Wide fixture failed {:?}",
            desktop::bounds(key.hwnd())
        );
        thread::sleep(Duration::from_millis(5));
    };
    let items = [Entry {
        key,
        title: "Wide".into(),
        area: Area {
            pos: raw.pos - display.pos,
            size: raw.size,
        },
        last: raw.pos.pixels(),
        resized: false,
        full: None,
        pinned: false,
    }];
    let mut canvas = Canvas::new()?;
    canvas.prepare(display, &items, 1)?;
    ensure!(canvas.high_quality());
    let mut desk = Desktop::new();
    desk.session.isolated = true;
    desk.items = items.to_vec();
    let center = items[0].area.center();
    let wide = View::centered(center, display.size, 0.05);
    canvas.render(display, wide, &items, 1);
    desk.expose_crop(wide)?;
    verify(&desk.items)?;
    ensure!(desk.items[0].last != items[0].last);
    for (frame, z) in [0.05, 0.12, 0.20, 0.5, 1., 0.05].into_iter().enumerate() {
        let expected: u32 = if frame % 2 == 1 { 0x38694f } else { TEST_COLOR };
        unsafe {
            SetPropW(
                key.hwnd(),
                w!("EverWM.TestFrame"),
                (frame % 2 + 1) as HANDLE,
            );
            RedrawWindow(
                key.hwnd(),
                null(),
                null_mut(),
                RDW_ERASE | RDW_INVALIDATE | RDW_UPDATENOW,
            );
        }
        let center = items[0].area.center();
        let v = View::centered(center, display.size, z);
        canvas.render(display, v, &items, 1);
        let submitted = Instant::now();
        loop {
            unsafe {
                DwmFlush();
                let dc = GetDC(null_mut());
                let (cx, cy) = (display.pos + display.size.scale(0.5)).pixels();
                let colors: Vec<_> = (-6..=6).map(|n| GetPixel(dc, cx + n * 7, cy)).collect();
                ReleaseDC(null_mut(), dc);
                if colors.iter().all(|&px| {
                    [0, 8, 16].iter().all(|bit| {
                        ((px >> bit) & 255u32).abs_diff((expected >> bit) & 255u32) <= 10
                    })
                }) {
                    println!("Zoom {z}: new color in {:?}", submitted.elapsed());
                    break;
                }
                ensure!(
                    submitted.elapsed() < Duration::from_millis(350),
                    "Zoom {z} strip mismatch {colors:X?}"
                );
            }
        }
    }
    desk.undo_crop(&items);
    verify(&items)?;
    println!("8192 x 1024, 78 center-line samples at 5–100% passed");
    Ok(())
}

#[test]
#[ignore = "Interactive test of live content after travel in overview"]
fn travel_refresh() -> Result<()> {
    let windows = Fixtures::create(2);
    let mut desk = Desktop::new();
    desk.session.isolated = true;
    let display = desk.display;
    let (width, _) = display.size.pixels();
    let mut canvas = Canvas::new()?;
    for (i, &key) in windows.keys.iter().enumerate() {
        let raw = desktop::bounds(key.hwnd()).unwrap();
        let area = Area {
            pos: Point::new(i as i32 * 9000, 0),
            size: raw.size,
        };
        let last = if i == 0 {
            raw.pos.pixels()
        } else {
            (width - 6, 100)
        };
        if i != 0 {
            unsafe {
                SetWindowPos(
                    key.hwnd(),
                    null_mut(),
                    last.0,
                    last.1,
                    0,
                    0,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE | SWP_ASYNCWINDOWPOS,
                );
            }
        }
        desk.items.push(Entry {
            key,
            area,
            last,
            pinned: false,
            resized: false,
            full: None,
            title: "Travel".into(),
        });
    }
    verify(&desk.items)?;
    let original = desk.items.clone();
    canvas.prepare(display, &desk.items, 1)?;
    for (index, color, lose_source) in [
        (0, TEST_COLOR, false),
        (1, 0x38694f, false),
        (0, 0x38694f, false),
        (1, TEST_COLOR, false),
        (0, TEST_COLOR, true),
    ] {
        let key = desk.items[index].key;
        let view = View::centered(desk.items[index].area.center(), display.size, 0.6);
        if lose_source {
            canvas.use_standard_for_test(&desk.items);
            canvas.lose_thumbnail_for_test(index);
        }
        canvas.render(display, view, &desk.items, 1);
        desk.expose_crop(view)?;
        verify(&desk.items)?;
        // Change the pending frame without invalidating it. The production
        // overview refresh must initiate painting, even on a repeat visit.
        unsafe {
            let tag = if color == TEST_COLOR { 1 } else { 2 };
            SetPropW(key.hwnd(), w!("EverWM.TestFrame"), tag as HANDLE);
        }
        canvas.refresh_visible(display, view, &desk.items, 1);
        unsafe {
            let now = Instant::now();
            loop {
                DwmFlush();
                let dc = GetDC(null_mut());
                let p = GetPixel(dc, width / 2, display.size.y as i32 / 2 + 16);
                ReleaseDC(null_mut(), dc);
                if [0, 8, 16]
                    .iter()
                    .all(|b| ((p >> b) & 255u32).abs_diff((color >> b) & 255u32) < 10)
                {
                    break;
                }
                ensure!(
                    now.elapsed() < Duration::from_millis(600),
                    "Index {index} frozen {p:X} expected {color:X}"
                );
            }
        }
    }
    desk.undo_crop(&original);
    verify(&original)?;
    println!("Fresh pixels after four visits 9000 px apart and a lost DWM thumbnail");
    Ok(())
}

#[test]
#[ignore = "Run explicitly from an elevated terminal with EverWM closed"]
fn elevated_fixture() -> Result<()> {
    ensure!(crate::shell::elevated(), "This fixture requires UAC");
    let fixture = Fixtures::create(1);
    let key = fixture.keys[0];
    unsafe {
        SetWindowLongW(key.hwnd(), GWL_EXSTYLE, WS_EX_APPWINDOW as i32);
        SetWindowTextW(key.hwnd(), w!("EverWM integrity test"));
    }
    // Leave time for the unelevated test to try a mixed batch first.
    thread::sleep(Duration::from_secs(5));
    let before = desktop::bounds(key.hwnd());
    let status = std::process::Command::new(std::env::current_exe()?)
        .env("EVERWM_TEST_BROWSER_PID", key.pid.to_string())
        .env("EVERWM_TEST_WINDOW_HANDLE", key.id.to_string())
        .args([
            "--ignored",
            "--exact",
            "engine::browser_motion",
            "--nocapture",
        ])
        .status()?;
    ensure!(status.success() && desktop::bounds(key.hwnd()) == before);
    Ok(())
}

#[test]
#[ignore = "Run unelevated while elevated_fixture is visible"]
fn restricted_fixture() -> Result<()> {
    let h = unsafe { FindWindowW(w!("EverWM.IsolatedFixture"), w!("EverWM integrity test")) };
    ensure!(!h.is_null() && !crate::shell::elevated());
    let high = Key::read(h);
    let before = desktop::bounds(h).unwrap();
    ensure!(!crate::shell::can_manage(high.pid));
    let mut desk = Desktop::new();
    desk.scan_active(false)?;
    ensure!(desk.restricted && !desk.tracks(h));
    desk.session.isolated = true;
    desk.items.clear();
    let normal = Fixtures::create(1);
    let local = normal.keys[0];
    for key in [high, local] {
        let raw = desktop::bounds(key.hwnd()).unwrap();
        desk.items.push(Entry {
            key,
            title: "Test".into(),
            area: Area {
                pos: raw.pos - desk.display.pos + Point::new(54, 28),
                size: raw.size,
            },
            last: raw.pos.pixels(),
            pinned: false,
            resized: false,
            full: None,
        });
    }
    let old = desk.items[1].last;
    desk.commit()?;
    verify(&desk.items)?;
    ensure!(desktop::bounds(h) == Some(before));
    ensure!(desk.items[1].last == (old.0 + 54, old.1 + 28));
    Ok(())
}
