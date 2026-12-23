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

// Compare mandatory integrity levels before managing a foreign HWND. Access
// denied or a process disappearing during enumeration must fail closed.
fn integrity(pid: u32) -> Option<u32> {
    use windows_sys::Win32::Security::*;
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let process = Process(handle);
        let mut token = null_mut();
        if OpenProcessToken(process.0, TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let token = Process(token);
        // Keep both the label and the SID it points at alive and pointer-aligned.
        let mut buf = [0usize; 16];
        let mut bytes = 0;
        if GetTokenInformation(
            token.0,
            TokenIntegrityLevel,
            buf.as_mut_ptr().cast(),
            size_of_val(&buf) as u32,
            &mut bytes,
        ) == 0
        {
            return None;
        }
        let sid = (*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        if IsValidSid(sid) == 0 {
            return None;
        }
        let last = (*GetSidSubAuthorityCount(sid)).checked_sub(1)?;
        Some(*GetSidSubAuthority(sid, last.into()))
    }
}

fn own_level() -> Option<u32> {
    static LEVEL: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *LEVEL.get_or_init(|| integrity(std::process::id()))
}
fn allowed(own: Option<u32>, other: Option<u32>) -> bool {
    matches!((own, other), (Some(a), Some(b)) if a >= b)
}
pub fn can_manage(pid: u32) -> bool {
    pid == std::process::id() || allowed(own_level(), integrity(pid))
}
pub fn elevated() -> bool {
    own_level().is_some_and(|level| level >= 0x3000) // SECURITY_MANDATORY_HIGH_RID
}

pub fn restart_elevated() -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let exe: Vec<_> = std::env::current_exe()?
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            w!("runas"),
            exe.as_ptr(),
            w!("--restart-elevated"),
            null(),
            SW_SHOWNORMAL,
        )
    };
    ensure!(
        result as usize > 32,
        "Перезапуск отменён или недоступен. EverWM продолжает работу."
    );
    Ok(())
}

#[test]
fn integrity_boundaries() {
    assert!(own_level().is_some());
    assert!(allowed(Some(0x3000), Some(0x3000)));
    assert!(allowed(Some(0x3000), Some(0x2000)));
    assert!(!allowed(Some(0x2000), Some(0x3000)));
    assert!(!allowed(Some(0x3000), None));
    assert!(!allowed(None, Some(0x2000)));
    assert!(!can_manage(0));
}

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
