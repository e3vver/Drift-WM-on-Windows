use crate::space::Preferences;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::*,
        System::Threading::*,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};

pub fn folder() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("EverWM")
}
pub fn save(name: &str, value: &impl Serialize) -> Result<()> {
    let dir = folder();
    fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!("{name}.tmp"));
    fs::write(&tmp, serde_json::to_vec(value)?)?;
    fs::rename(tmp, dir.join(name))?;
    Ok(())
}
pub fn load_preferences() -> Preferences {
    let mut p: Preferences = fs::read(folder().join("settings.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    p.normalize();
    p
}

pub struct Instance(HANDLE);
impl Instance {
    pub fn acquire() -> Option<Self> {
        unsafe {
            let guard = CreateMutexW(null(), 0, w!("Local\\EverWM.Instance.v1"));
            if guard.is_null() {
                return None;
            }
            match WaitForSingleObject(guard, 0) {
                WAIT_OBJECT_0 | WAIT_ABANDONED => Some(Self(guard)),
                _ => {
                    CloseHandle(guard);
                    None
                }
            }
        }
    }
}
impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

pub const MOVE_FLAGS: u32 =
    SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOSIZE | SWP_ASYNCWINDOWPOS;

#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct Key {
    pub id: usize,
    pub pid: u32,
    pub thread: u32,
}
impl Key {
    pub fn read(h: HWND) -> Self {
        let mut pid = 0;
        let thread = unsafe { GetWindowThreadProcessId(h, &mut pid) };
        Self {
            id: h as usize,
            pid,
            thread,
        }
    }
    pub fn hwnd(self) -> HWND {
        self.id as HWND
    }
    pub fn alive(self) -> bool {
        self.thread != 0 && Self::read(self.hwnd()) == self
    }
}

fn created(pid: u32) -> Option<u64> {
    unsafe {
        let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if proc.is_null() {
            return None;
        }
        let (mut c, mut e, mut k, mut u) = Default::default();
        let ok = GetProcessTimes(proc, &mut c, &mut e, &mut k, &mut u);
        CloseHandle(proc);
        (ok != 0).then_some(((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64)
    }
}

#[derive(Serialize, Deserialize, Debug, Copy, Clone)]
pub struct Saved {
    key: Key,
    birth: u64,
    pos: (i32, i32),
    normal: (i32, i32),
    normal_end: (i32, i32),
    max_pos: (i32, i32),
    maximized: bool,
}
impl Saved {
    fn capture(key: Key, pos: (i32, i32)) -> Option<Self> {
        unsafe {
            let mut p = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            if !key.alive() || GetWindowPlacement(key.hwnd(), &mut p) == 0 {
                return None;
            }
            Some(Self {
                key,
                pos,
                birth: created(key.pid)?,
                normal: (p.rcNormalPosition.left, p.rcNormalPosition.top),
                normal_end: (p.rcNormalPosition.right, p.rcNormalPosition.bottom),
                max_pos: (p.ptMaxPosition.x, p.ptMaxPosition.y),
                maximized: IsZoomed(key.hwnd()) != 0,
            })
        }
    }
    fn restore(&self) {
        unsafe {
            if !self.key.alive()
                || created(self.key.pid) != Some(self.birth)
                || !crate::shell::can_manage(self.key.pid)
            {
                return;
            }
            let h = self.key.hwnd();
            // This application may have changed video mode since capture.
            // Its old windowed placement must not move a live swap chain.
            if crate::fullscreen::read(h, None).is_some() {
                return;
            }
            let minimized = IsIconic(h) != 0;
            if minimized || self.maximized {
                let mut p = WINDOWPLACEMENT {
                    length: size_of::<WINDOWPLACEMENT>() as u32,
                    ..Default::default()
                };
                if GetWindowPlacement(h, &mut p) != 0 {
                    let rc = &mut p.rcNormalPosition;
                    rc.right += self.normal.0 - rc.left;
                    rc.bottom += self.normal.1 - rc.top;
                    (rc.left, rc.top) = self.normal;
                    p.flags |= WPF_ASYNCWINDOWPLACEMENT;
                    if self.maximized {
                        (rc.right, rc.bottom) = self.normal_end;
                        (p.ptMaxPosition.x, p.ptMaxPosition.y) = self.max_pos;
                        if minimized {
                            p.flags |= WPF_RESTORETOMAXIMIZED;
                        }
                    }
                    p.showCmd = if minimized {
                        SW_SHOWMINNOACTIVE
                    } else {
                        SW_SHOWMAXIMIZED
                    } as u32;
                    SetWindowPlacement(h, &p);
                }
            } else {
                if IsZoomed(h) != 0 {
                    return;
                }
                let pos = self.pos;
                SetWindowPos(h, null_mut(), pos.0, pos.1, 0, 0, MOVE_FLAGS);
            }
        }
    }
}

pub fn taskbar_state() -> Result<u32> {
    unsafe {
        let h = FindWindowW(w!("Shell_TrayWnd"), null());
        ensure!(!h.is_null(), "Панель задач Windows недоступна");
        let mut data = APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            hWnd: h,
            ..Default::default()
        };
        Ok(SHAppBarMessage(ABM_GETSTATE, &mut data) as u32)
    }
}
fn set_hide(on: bool) -> Result<()> {
    let current = taskbar_state()?;
    if (current & ABS_AUTOHIDE != 0) == on {
        return Ok(());
    }
    unsafe {
        let mut data = APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            hWnd: FindWindowW(w!("Shell_TrayWnd"), null()),
            lParam: (current ^ ABS_AUTOHIDE) as isize,
            ..Default::default()
        };
        SHAppBarMessage(ABM_SETSTATE, &mut data);
    }
    ensure!(
        (taskbar_state()? & ABS_AUTOHIDE != 0) == on,
        "Windows не применила автоскрытие"
    );
    Ok(())
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct SnapBar {
    value: Option<u32>,
}
impl SnapBar {
    const PATH: windows_sys::core::PCWSTR =
        w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced");
    const NAME: windows_sys::core::PCWSTR = w!("EnableSnapBar");
    fn read() -> Result<Self> {
        use windows_sys::Win32::System::Registry::*;
        let mut value = 0u32;
        let mut size = 4;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                Self::PATH,
                Self::NAME,
                RRF_RT_REG_DWORD,
                null_mut(),
                (&mut value as *mut u32).cast(),
                &mut size,
            )
        };
        match status {
            ERROR_SUCCESS => Ok(Self { value: Some(value) }),
            ERROR_FILE_NOT_FOUND => Ok(Self { value: None }),
            _ => anyhow::bail!("Не удалось прочитать состояние панели макетов ({status})"),
        }
    }
    fn apply(self) -> Result<()> {
        use windows_sys::Win32::System::Registry::*;
        let status = unsafe {
            match self.value {
                Some(v) => RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    Self::PATH,
                    Self::NAME,
                    REG_DWORD,
                    (&v as *const u32).cast(),
                    4,
                ),
                None => RegDeleteKeyValueW(HKEY_CURRENT_USER, Self::PATH, Self::NAME),
            }
        };
        ensure!(
            status == ERROR_SUCCESS || (self.value.is_none() && status == ERROR_FILE_NOT_FOUND),
            "Не удалось изменить панель макетов ({status})"
        );
        unsafe {
            let bar = FindWindowW(w!("Shell_TrayWnd"), null());
            if !bar.is_null() {
                SendMessageTimeoutW(
                    bar,
                    WM_SETTINGCHANGE,
                    0,
                    Self::PATH as isize,
                    SMTO_ABORTIFHUNG,
                    120,
                    null_mut(),
                );
            }
        }
        Ok(())
    }
}

// No titles or application content are written to the recovery file.
const JOURNAL: &str = "session.json";
#[derive(Default, Serialize, Deserialize)]
pub struct Session {
    windows: Vec<Saved>,
    changed_bar: bool,
    #[serde(default)]
    restore_snap: bool,
    #[serde(default)]
    snap_bar: Option<SnapBar>,
    #[serde(default)]
    hidden: Vec<Key>,
    #[serde(skip)]
    watched: bool,
    #[serde(skip)]
    pub isolated: bool,
}
impl Session {
    fn persist(&mut self) -> Result<()> {
        if self.isolated {
            return Ok(());
        }
        if self.windows.is_empty()
            && !self.changed_bar
            && self.hidden.is_empty()
            && !self.restore_snap
            && self.snap_bar.is_none()
        {
            let file = folder().join(JOURNAL);
            if file.exists() {
                fs::remove_file(file)?;
            }
            return Ok(());
        }
        if !self.watched {
            Command::new(std::env::current_exe()?)
                .arg("--guard")
                .arg(std::process::id().to_string())
                .spawn()
                .context("Не удалось запустить восстановление")?;
            self.watched = true;
        }
        save(JOURNAL, self).context("Не удалось сохранить исходные позиции")
    }
    pub fn protect(&mut self, changes: &mut Vec<crate::desktop::Move>) -> Result<()> {
        let old = self.windows.len();
        changes.retain(|(key, from, _, _)| {
            if !key.alive() || !crate::shell::can_manage(key.pid) {
                return false;
            }
            if self.windows.iter().any(|w| w.key == *key) {
                return true;
            }
            if let Some(s) = Saved::capture(*key, *from) {
                self.windows.push(s);
                true
            } else {
                false
            }
        });
        if self.windows.len() != old
            && let Err(e) = self.persist()
        {
            self.windows.truncate(old);
            return Err(e);
        }
        Ok(())
    }
    pub fn manage_snap(&mut self, active: bool) -> Result<()> {
        if self.isolated {
            return Ok(());
        }
        let bar = self.manage_snap_bar(active);
        let snap = self.arrange(active);
        bar.and(snap)
    }
    fn manage_snap_bar(&mut self, active: bool) -> Result<()> {
        if active {
            if self.snap_bar.is_none() {
                let original = SnapBar::read()?;
                if original.value == Some(0) {
                    return Ok(());
                }
                self.snap_bar = Some(original);
                if let Err(e) = self.persist() {
                    self.snap_bar = None;
                    return Err(e);
                }
            }
            SnapBar { value: Some(0) }.apply()?;
        } else if let Some(original) = self.snap_bar {
            original.apply()?;
            self.snap_bar = None;
            self.persist()?;
        }
        Ok(())
    }
    fn arrange(&mut self, active: bool) -> Result<()> {
        if self.isolated || (!active && !self.restore_snap) {
            return Ok(());
        }
        let get = || -> Result<bool> {
            let mut enabled = 0i32;
            ensure!(
                unsafe {
                    SystemParametersInfoW(
                        SPI_GETWINARRANGING,
                        0,
                        (&mut enabled as *mut i32).cast(),
                        0,
                    )
                } != 0,
                "Не удалось проверить привязку окон"
            );
            Ok(enabled != 0)
        };
        let enabled = get()?;
        if active && !enabled {
            return Ok(());
        }
        if active && !self.restore_snap {
            self.restore_snap = true;
            if let Err(e) = self.persist() {
                self.restore_snap = false;
                return Err(e);
            }
        }
        // This Windows build reads uiParam, even when pvParam is true.
        // Match both, then verify the live value without changing the profile.
        if active == enabled {
            ensure!(
                unsafe {
                    SystemParametersInfoW(
                        SPI_SETWINARRANGING,
                        u32::from(!active),
                        usize::from(!active) as *mut _,
                        SPIF_SENDCHANGE,
                    )
                } != 0
                    && get()? != active,
                "Windows не применила настройку привязки окон"
            );
        }
        if !active {
            self.restore_snap = false;
            self.persist()?;
        }
        Ok(())
    }
    pub fn taskbar(&mut self, mode: usize) -> Result<()> {
        if self.isolated {
            return Ok(());
        }
        if mode != 2 && !self.hidden.is_empty() {
            for key in self.hidden.drain(..) {
                if key.alive() {
                    unsafe {
                        ShowWindowAsync(key.hwnd(), SW_SHOWNOACTIVATE);
                    }
                }
            }
            self.persist()?;
        }
        self.autohide(mode != 0)?;
        if mode == 2 {
            self.hide_bars()?;
        }
        Ok(())
    }
    pub fn hide_bars(&mut self) -> Result<()> {
        if self.isolated {
            return Ok(());
        }
        let mut bars = Vec::new();
        unsafe {
            for name in [w!("Shell_TrayWnd"), w!("Shell_SecondaryTrayWnd")] {
                let mut h = null_mut();
                loop {
                    h = FindWindowExW(null_mut(), h, name, null());
                    if h.is_null() {
                        break;
                    }
                    if IsWindowVisible(h) != 0 {
                        bars.push(Key::read(h));
                    }
                }
            }
        }
        self.hide_selected(bars)
    }
    fn hide_selected(&mut self, bars: Vec<Key>) -> Result<()> {
        let old = self.hidden.len();
        for &key in &bars {
            if !self.hidden.contains(&key) {
                self.hidden.push(key);
            }
        }
        if self.hidden.len() != old
            && let Err(e) = self.persist()
        {
            self.hidden.truncate(old);
            return Err(e);
        }
        for key in bars {
            if key.alive() {
                unsafe {
                    ShowWindowAsync(key.hwnd(), SW_HIDE);
                }
            }
        }
        Ok(())
    }
    // Native auto-hide normally handles both transitions. Only intervene
    // when Explorer leaves the bar expanded well after pointer exit.
    pub fn check_edge(&mut self, since: &mut Option<std::time::Instant>) -> Result<bool> {
        unsafe {
            let h = FindWindowW(w!("Shell_TrayWnd"), null());
            let mut p = POINT::default();
            let mut r = RECT::default();
            if h.is_null() || GetCursorPos(&mut p) == 0 || GetWindowRect(h, &mut r) == 0 {
                return Ok(false);
            }
            let bottom = GetSystemMetrics(SM_CYSCREEN);
            let key = Key::read(h);
            let foreground = GetForegroundWindow();
            let shell = matches!(
                crate::desktop::class(foreground).as_str(),
                "#32768"
                    | "NotifyIconOverflowWindow"
                    | "TopLevelWindowForOverflowXamlIsland"
                    | "Windows.UI.Core.CoreWindow"
                    | "XamlExplorerHostIslandWindow"
                    | "ControlCenterWindow"
            ) || !FindWindowW(w!("#32768"), null()).is_null();
            let edge = p.y >= bottom - 2 && p.y < bottom && p.x >= r.left && p.x < r.right;
            if self.hidden.contains(&key) && (edge || shell) {
                self.taskbar(1)?;
                *since = None;
                return Ok(false);
            }
            let over = p.x >= r.left && p.x < r.right && p.y >= r.top - 3 && p.y < r.bottom;
            if shell
                || over
                || r.top >= bottom - 4
                || r.bottom < bottom - 4
                || IsWindowVisible(h) == 0
            {
                *since = None;
            } else if since
                .get_or_insert_with(std::time::Instant::now)
                .elapsed()
                .as_millis()
                >= 1200
            {
                self.hide_selected(vec![key])?;
                *since = None;
            }
            Ok(!self.hidden.is_empty())
        }
    }
    fn autohide(&mut self, on: bool) -> Result<()> {
        if self.isolated {
            return Ok(());
        }
        if on {
            if taskbar_state()? & ABS_AUTOHIDE != 0 {
                return Ok(());
            }
            self.changed_bar = true;
            if let Err(e) = self.persist() {
                self.changed_bar = false;
                return Err(e);
            }
            set_hide(true)?;
        } else if self.changed_bar {
            set_hide(false)?;
            self.changed_bar = false;
            self.persist()?;
        }
        Ok(())
    }
    pub fn reset(&mut self) -> Result<()> {
        for win in self.windows.drain(..) {
            win.restore();
        }
        self.persist()
    }
    pub fn release(&mut self, key: Key) -> Result<()> {
        if let Some(i) = self.windows.iter().position(|w| w.key == key) {
            self.windows.swap_remove(i).restore();
            self.persist()?;
        }
        Ok(())
    }
    pub fn recover() -> Result<()> {
        let path = folder().join(JOURNAL);
        if !path.exists() {
            return Ok(());
        }
        let mut s: Self = serde_json::from_slice(&fs::read(path)?)?;
        s.watched = true;
        s.manage_snap(false)?;
        s.reset()?;
        s.taskbar(0)
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.manage_snap(false);
        if !self.windows.is_empty() {
            let _ = self.reset();
        }
        if self.changed_bar || !self.hidden.is_empty() {
            let _ = self.taskbar(0);
        }
    }
}
pub fn guard(pid: u32) {
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if !h.is_null() {
            WaitForSingleObject(h, INFINITE);
            CloseHandle(h);
        }
    }
    if let Some(_instance) = Instance::acquire() {
        let _ = Session::recover();
    }
}
