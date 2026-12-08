//! Windows plumbing: hidden child processes, Credential Manager, the Run key, paths, logging.

use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// `%APPDATA%\DevPulse`, created on first use.
pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("DevPulse");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

static LOG_LOCK: Mutex<()> = Mutex::new(());

/// Appends a line to `%APPDATA%\DevPulse\devpulse.log` (kept under ~1 MB). Never logs secrets.
pub fn log(message: impl AsRef<str>) {
    let _guard = LOG_LOCK.lock();
    let path = data_dir().join("devpulse.log");
    if std::fs::metadata(&path).map(|m| m.len() > 1_000_000).unwrap_or(false) {
        let _ = std::fs::rename(&path, data_dir().join("devpulse.old.log"));
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(file, "{} {}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), message.as_ref());
    }
}

/// Output of a finished child process.
pub struct Output {
    pub success: bool,
    pub stdout: Vec<u8>,
}

/// Runs a program without a console window, feeding `stdin`, and kills it after `timeout`.
/// `None` when it could not start or timed out.
pub fn run_hidden(program: &str, args: &[&str], stdin: Option<&str>, timeout: Duration) -> Option<Output> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()?;
    if let Some(input) = stdin {
        if let Some(mut pipe) = child.stdin.take() {
            let _ = pipe.write_all(input.as_bytes());
        }
    }
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let stdout = reader.join().unwrap_or_default();
    Some(Output { success: status.success(), stdout })
}

/// Whether a program can be found on PATH (with `.exe`).
pub fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|dir| dir.join(name)).find(|candidate| candidate.is_file())
}

// MARK: Credential Manager

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub mod secrets {
    use super::wide;
    use windows::Win32::Security::Credentials::{
        CRED_FLAGS, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW,
        CredWriteW,
    };
    use windows::core::{PCWSTR, PWSTR};

    pub const JIRA: &str = "DevPulse/jira-api-token";
    pub const GITHUB: &str = "DevPulse/github-token";

    pub fn read(target: &str) -> Option<String> {
        let name = wide(target);
        let mut credential: *mut CREDENTIALW = std::ptr::null_mut();
        unsafe {
            CredReadW(PCWSTR(name.as_ptr()), CRED_TYPE_GENERIC, None, &mut credential).ok()?;
            let c = &*credential;
            let bytes = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec();
            CredFree(credential as *const _);
            String::from_utf8(bytes).ok().filter(|s| !s.is_empty())
        }
    }

    pub fn write(target: &str, user: &str, secret: &str) -> bool {
        let mut name = wide(target);
        let mut user = wide(user);
        let mut blob = secret.as_bytes().to_vec();
        let credential = CREDENTIALW {
            Flags: CRED_FLAGS(0),
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(name.as_mut_ptr()),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: PWSTR(user.as_mut_ptr()),
            ..Default::default()
        };
        unsafe { CredWriteW(&credential, 0).is_ok() }
    }

    pub fn delete(target: &str) {
        let name = wide(target);
        unsafe {
            let _ = CredDeleteW(PCWSTR(name.as_ptr()), CRED_TYPE_GENERIC, None);
        }
    }
}

// MARK: Shell

/// Opens a URL in the default browser.
pub fn open_url(url: &str) {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::PCWSTR;
    let verb = wide("open");
    let target = wide(url);
    unsafe {
        ShellExecuteW(None, PCWSTR(verb.as_ptr()), PCWSTR(target.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

/// Brings Windows Terminal (where WSL sessions usually run) to the front. False when it is not
/// running.
pub fn focus_terminal() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow};
    use windows::core::PCWSTR;
    let class = wide("CASCADIA_HOSTING_WINDOW_CLASS");
    unsafe {
        let Ok(hwnd) = FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null()) else { return false };
        if hwnd.is_invalid() {
            return false;
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd).as_bool()
    }
}

/// Brings a VS Code window to the front: the one whose title names `folder` (VS Code puts the
/// open folder in its title), else any. False when VS Code has no window.
pub fn focus_vscode(folder: &str) -> bool {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, IsIconic, IsWindowVisible, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };
    use windows::core::BOOL;
    struct Search {
        folder: String,
        exact: Option<HWND>,
        any: Option<HWND>,
    }
    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
        let search = unsafe { &mut *(data.0 as *mut Search) };
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return BOOL(1);
        }
        let mut buf = [0u16; 512];
        let len = unsafe { GetWindowTextW(hwnd, &mut buf) } as usize;
        let title = String::from_utf16_lossy(&buf[..len]);
        if title.ends_with("Visual Studio Code") {
            if !search.folder.is_empty() && title.contains(&search.folder) && search.exact.is_none() {
                search.exact = Some(hwnd);
            }
            search.any.get_or_insert(hwnd);
        }
        BOOL(1)
    }
    let mut search = Search { folder: folder.to_string(), exact: None, any: None };
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(&mut search as *mut Search as isize));
        let Some(hwnd) = search.exact.or(search.any) else { return false };
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd).as_bool()
    }
}

// MARK: Launch at login

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "DevPulse";

pub fn set_launch_at_login(enabled: bool) {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};
    let Ok(key) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN_KEY, KEY_SET_VALUE) else { return };
    if enabled {
        if let Ok(exe) = std::env::current_exe() {
            let _ = key.set_value(RUN_VALUE, &format!("\"{}\"", exe.display()));
        }
    } else {
        let _ = key.delete_value(RUN_VALUE);
    }
}

// MARK: Notifications identity

pub const APP_ID: &str = "DevPulse.Windows";

/// Registers the AppUserModelID toasts are sent under, with a name and icon, so they read
/// "DevPulse" rather than PowerShell.
pub fn register_app_id(icon_png: &[u8]) {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    let icon_path = data_dir().join("icon.png");
    let _ = std::fs::write(&icon_path, icon_png);
    if let Ok((key, _)) =
        RegKey::predef(HKEY_CURRENT_USER).create_subkey(format!(r"Software\Classes\AppUserModelId\{APP_ID}"))
    {
        let _ = key.set_value("DisplayName", &"DevPulse");
        let _ = key.set_value("IconUri", &icon_path.display().to_string());
    }
    let id = wide(APP_ID);
    unsafe {
        let _ = windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(windows::core::PCWSTR(id.as_ptr()));
    }
}

/// Windows 11 puts a new tray icon in the overflow menu. Shows it on the taskbar instead, unless
/// the user already chose (then Windows has written `IsPromoted` and it is left alone).
pub fn promote_tray_icon() {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE};
    let Ok(exe) = std::env::current_exe() else { return };
    let exe = exe.display().to_string();
    let Ok(root) = RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Control Panel\NotifyIconSettings") else { return };
    for name in root.enum_keys().flatten() {
        let Ok(key) = root.open_subkey_with_flags(&name, KEY_READ | KEY_SET_VALUE) else { continue };
        let path: String = key.get_value("ExecutablePath").unwrap_or_default();
        if path.eq_ignore_ascii_case(&exe) && key.get_value::<u32, _>("IsPromoted").is_err() {
            let _ = key.set_value("IsPromoted", &1u32);
        }
    }
}

/// Holds the single-instance mutex for the life of the process; false when another DevPulse runs.
pub fn claim_single_instance() -> bool {
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::CreateMutexW;
    let name = wide("Local\\DevPulse.Windows.SingleInstance");
    unsafe {
        match CreateMutexW(None, true, windows::core::PCWSTR(name.as_ptr())) {
            Ok(handle) => {
                let already = GetLastError() == ERROR_ALREADY_EXISTS;
                let _ = handle; // kept open for the life of the process
                !already
            }
            Err(_) => true,
        }
    }
}

/// Whether Windows apps use the dark theme.
pub fn system_uses_dark_theme() -> bool {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|k| k.get_value::<u32, _>("AppsUseLightTheme"))
        .map(|v| v == 0)
        .unwrap_or(false)
}
