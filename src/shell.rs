use anyhow::{Result, ensure};
use std::ptr::{null, null_mut};
use windows_sys::{
    Win32::{Foundation::*, System::Registry::*, UI::WindowsAndMessaging::*},
    core::w,
};
const RUN: windows_sys::core::PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const NAME: windows_sys::core::PCWSTR = w!("EverWM");
pub fn startup_enabled() -> bool {
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN,
            NAME,
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            null_mut(),
        ) == ERROR_SUCCESS
    }
}
pub fn init_startup() -> Result<()> {
    let file = crate::session::folder().join("startup.json");
    if !file.exists() {
        return startup(true);
    }
    // Only refresh an existing registration when the application moves.
    if startup_enabled() && std::fs::read(&file)? != serde_json::to_vec(&std::env::current_exe()?)?
    {
        startup(true)?;
    }
    Ok(())
}
pub fn startup(on: bool) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    crate::session::save("startup.json", &std::env::current_exe()?)?;
    unsafe {
        let result = if on {
            let mut value = vec![34u16];
            value.extend(std::env::current_exe()?.as_os_str().encode_wide());
            value.extend("\" --tray\0".encode_utf16());
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN,
                NAME,
                REG_SZ,
                value.as_ptr().cast(),
                (value.len() * 2) as u32,
            )
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME)
        };
        ensure!(
            result == ERROR_SUCCESS || (!on && result == ERROR_FILE_NOT_FOUND),
            "Не удалось изменить автозапуск ({result})"
        );
    }
    Ok(())
}

fn invoke_tray() -> Result<()> {
    use windows::Win32::{Foundation::HWND as Window, System::Com::*, UI::Accessibility::*};
    unsafe {
        let ui: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
        let taskbar = FindWindowW(w!("Shell_TrayWnd"), null());
        ensure!(!taskbar.is_null());
        // Hidden Shell_TrayWnd has no UIA descendants. Bind directly to
        // the XAML host, keeping the native taskbar hidden throughout.
        let bridge = FindWindowExW(
            taskbar,
            null_mut(),
            w!("Windows.UI.Composition.DesktopWindowContentBridge"),
            null(),
        );
        let root = ui.ElementFromHandle(Window(if bridge.is_null() { taskbar } else { bridge }))?;
        let controls = root.FindAll(TreeScope_Descendants, &ui.CreateTrueCondition()?)?;
        for i in 0..controls.Length()? {
            let el = controls.GetElement(i)?;
            let class = el.CurrentClassName()?.to_string();
            if !matches!(class.as_str(), "SystemTray.NormalButton" | "Button") {
                continue;
            }
            let name = el.CurrentName()?.to_string().to_lowercase();
            if name.contains("скрытые значки")
                || name.contains("hidden icons")
                || name.contains("hidden system tray")
            {
                return Ok(el
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)?
                    .Invoke()?);
            }
        }
        anyhow::bail!("No overflow button")
    }
}
pub fn open_tray() {
    // Explorer's UIA provider may block. Never call it on the compositor thread.
    std::thread::spawn(|| unsafe {
        use windows::Win32::System::Com::*;
        let init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        if !init || invoke_tray().is_err() {
            shortcut(b'B');
        }
        if init {
            CoUninitialize();
        }
    });
}
pub fn shortcut(key: u8) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
    unsafe {
        let mut keys = [INPUT::default(); 4];
        for (e, (vk, flags)) in keys.iter_mut().zip([
            (VK_LWIN, 0),
            (key as u16, 0),
            (key as u16, KEYEVENTF_KEYUP),
            (VK_LWIN, KEYEVENTF_KEYUP),
        ]) {
            e.r#type = INPUT_KEYBOARD;
            e.Anonymous.ki = KEYBDINPUT {
                wVk: vk,
                dwFlags: flags,
                ..Default::default()
            };
        }
        SendInput(4, keys.as_ptr(), size_of::<INPUT>() as i32);
    }
}

use crate::session::Key;
use windows_sys::Win32::System::Threading::*;

pub fn task_manager() -> Result<()> {
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buf = [0u16; 512];
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    ensure!(n > 0 && n < buf.len(), "Системная папка недоступна");
    let exe = std::path::PathBuf::from(String::from_utf16(&buf[..n])?).join("Taskmgr.exe");
    std::process::Command::new(exe).spawn()?;
    Ok(())
}

struct Process(HANDLE);
impl Drop for Process {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
pub fn end_task(key: Key) -> Result<()> {
    unsafe {
        ensure!(
            key.alive() && key.pid != std::process::id(),
            "Окно уже закрыто"
        );
        let raw = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
            0,
            key.pid,
        );
        ensure!(!raw.is_null(), "Windows не разрешила завершить процесс");
        let process = Process(raw);
        let mut critical = 1;
        ensure!(
            IsProcessCritical(process.0, &mut critical) != 0 && critical == 0,
            "Завершение системного процесса недоступно"
        );
        let mut path = [0u16; 1024];
        let mut n = path.len() as u32;
        ensure!(
            QueryFullProcessImageNameW(process.0, 0, path.as_mut_ptr(), &mut n) != 0,
            "Не удалось определить приложение"
        );
        let path = String::from_utf16_lossy(&path[..n as usize]);
        let name = path.rsplit('\\').next().unwrap_or_default();
        ensure!(
            !name.eq_ignore_ascii_case("explorer.exe")
                && !name.eq_ignore_ascii_case("ApplicationFrameHost.exe"),
            "Для этого окна доступно только обычное закрытие"
        );
        if key.alive() {
            ensure!(
                TerminateProcess(process.0, 1) != 0,
                "Не удалось завершить процесс"
            );
        }
    }
    Ok(())
}
