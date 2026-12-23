#![windows_subsystem = "windows"]
#![cfg_attr(not(target_os = "windows"), allow(unused))]
#[cfg(not(target_os = "windows"))]
compile_error!("EverWM requires Windows x64.");
mod desktop;
mod engine;
mod fullscreen;
mod input;
mod panel;
mod popup;
mod session;
mod sharp;
mod shell;
mod sky;
mod space;
mod surface;
#[cfg(test)]
mod tests;

use anyhow::Result;
use engine::{Command, Worker};
use slint::ComponentHandle;
use std::{cell::RefCell, ptr::null_mut, rc::Rc};
use tray_icon::{
    TrayIconBuilder, TrayIconEvent,
    menu::{CheckMenuItem, Menu, MenuEvent, MenuItem},
};
use windows_sys::{Win32::UI::WindowsAndMessaging::*, core::w};

slint::slint! {#[edition = "1.19"] export {App,Tile,DockPopup} from "src/ui.slint";}

fn show(u: &App) {
    u.set_awake(true);
    let _ = u.show();
    u.window().set_minimized(false);
    panel::watch_panel();
    slint::Timer::single_shot(std::time::Duration::from_millis(40), panel::watch_panel);
    u.invoke_act("scan".into(), 0);
}
fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|s| s == "--guard") {
        if let Some(pid) = args.get(1).and_then(|s| s.parse().ok()) {
            session::guard(pid);
        }
        return Ok(());
    }
    let action = args.first().map(String::as_str).unwrap_or_default();
    let restarting = action == "--restart-elevated" && shell::elevated();
    let start = std::time::Instant::now();
    let mut instance = session::Instance::acquire();
    // The old instance restores the desktop only after UAC was accepted.
    while restarting && instance.is_none() && start.elapsed().as_secs() < 10 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        instance = session::Instance::acquire();
    }
    let Some(_instance) = instance else {
        if args.iter().any(|s| s == "--tray") {
            return Ok(());
        }
        return engine::raise_existing(action);
    };
    session::Session::recover()?;
    if matches!(action, "--restore" | "--quit") {
        return Ok(());
    }
    let ui = App::new()?;
    popup::init()?;
    panel::graphics(&ui);
    if let Err(e) = shell::init_startup() {
        ui.set_alert(e.to_string().into());
    }
    ui.set_startup(shell::startup_enabled());
    let weak = ui.as_weak();
    let worker = Worker::start(session::load_preferences(), move || {
        let _ = weak.upgrade_in_event_loop(|u| show(&u));
    })?;
    let model = Rc::new(RefCell::new(panel::Model::default()));
    let ctrl = worker.control.clone();
    let state = model.clone();
    let weak = ui.as_weak();
    let startup = CheckMenuItem::new(
        "Запускать в трее при входе в Windows",
        true,
        ui.get_startup(),
        None,
    );
    let startup_check = startup.clone();
    ui.on_act(move |s, v| {
        if let Some(u) = weak.upgrade() {
            state.borrow_mut().act(&u, &ctrl, &s, v);
            if s == "startup" {
                startup_check.set_checked(u.get_startup());
            }
        }
    });
    let ctrl = worker.control.clone();
    let weak = ui.as_weak();
    ui.on_tick(move || {
        if let Some(u) = weak.upgrade()
            && let Some(snapshot) = ctrl.latest()
        {
            model.borrow_mut().display(&u, snapshot);
        }
    });
    ui.invoke_tick();
    let weak = ui.as_weak();
    ui.window().on_close_requested(move || {
        if let Some(u) = weak.upgrade() {
            u.set_awake(false);
        }
        slint::CloseRequestResponse::HideWindow
    });

    let menu = Menu::new();
    let open = MenuItem::new("Открыть EverWM", true, None);
    let overview = MenuItem::new("Обзор окон", true, None);
    let home = MenuItem::new("Вернуть все окна", true, None);
    let pause = MenuItem::new("Пауза / продолжить", true, None);
    let quit = MenuItem::new("Выход", true, None);
    let admin = MenuItem::new("Перезапустить от имени администратора", true, None);
    menu.append_items(&[&open, &overview, &home, &pause, &startup])?;
    if !shell::elevated() {
        menu.append(&admin)?;
    }
    menu.append(&quit)?;
    let _tray = TrayIconBuilder::new()
        .with_tooltip("EverWM")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_icon(tray_icon::Icon::from_rgba(
            include_bytes!("icons/ever.rgba").to_vec(),
            32,
            32,
        )?)
        .build()?;
    let ids = [
        overview.id().clone(),
        home.id().clone(),
        pause.id().clone(),
        quit.id().clone(),
        startup.id().clone(),
        admin.id().clone(),
    ];
    let weak = ui.as_weak();
    let ctrl = worker.control.clone();
    MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
        match ids.iter().position(|id| *id == e.id) {
            Some(0) => ctrl.send(Command::Overview),
            Some(1) => ctrl.send(Command::Home),
            Some(2) => ctrl.send(Command::Toggle),
            Some(3) => {
                let _ = slint::quit_event_loop();
            }
            Some(4) => {
                let _ = weak.upgrade_in_event_loop(|u| {
                    u.invoke_act("startup".into(), i32::from(!u.get_startup()))
                });
            }
            Some(5) => {
                let _ = weak.upgrade_in_event_loop(|u| match shell::restart_elevated() {
                    Ok(()) => {
                        let _ = slint::quit_event_loop();
                    }
                    Err(e) => {
                        show(&u);
                        u.set_alert(e.to_string().into());
                    }
                });
            }
            _ => {
                let _ = weak.upgrade_in_event_loop(|u| show(&u));
            }
        }
    }));
    let weak = ui.as_weak();
    TrayIconEvent::set_event_handler(Some(move |e| {
        if matches!(
            e,
            TrayIconEvent::Click {
                button: tray_icon::MouseButton::Left,
                button_state: tray_icon::MouseButtonState::Up,
                ..
            }
        ) {
            let _ = weak.upgrade_in_event_loop(|u| show(&u));
        }
    }));
    if action == "--overview" {
        worker.control.send(Command::Overview);
    } else if action != "--tray" {
        show(&ui);
    }
    slint::run_event_loop_until_quit()?;
    drop(worker);
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        let msg: Vec<u16> = format!("{e:#}\0").encode_utf16().collect();
        unsafe {
            MessageBoxW(null_mut(), msg.as_ptr(), w!("EverWM"), MB_OK | MB_ICONERROR);
        }
    }
}
