//! DevPulse for Windows: GitHub PRs, Jira tickets and Claude Code sessions in the tray.
//! A port of the macOS menu bar app DevPulse (https://github.com/jiripisa/devpulse, MIT).

#![windows_subsystem = "windows"]

mod claude;
mod github;
mod jira;
mod jira_key;
mod model;
mod net;
mod notify;
mod platform;
mod settings;
mod store;

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use model::{SessionStatus, Snapshot};
use notify::{Event as Notice, Target};
use platform::secrets;
use serde_json::{Value, json};
use settings::Settings;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use store::{CoreEvent, CoreMsg};
use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{Window, WindowBuilder, WindowId};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use wry::{WebContext, WebView, WebViewBuilder};

const POPUP_HTML: &str = include_str!("../ui/popup.html");
const SETTINGS_HTML: &str = include_str!("../ui/settings.html");
const APP_ICON_PNG: &[u8] = include_bytes!("../assets/app-icon.png");
const POPUP_WIDTH: f64 = 520.0;
const POPUP_MAX_HEIGHT: f64 = 680.0;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Page {
    Popup,
    Settings,
}

enum UserEvent {
    Tray(TrayIconEvent),
    Menu(MenuEvent),
    Hotkey,
    Core(CoreEvent),
    Ipc(Page, String),
    OpenTarget(Target),
    /// The answer to Settings' repository list, as the JS argument.
    Repos(String),
    /// A rebase or merge finished: the JS argument for `actionDone`.
    PrActionDone(String),
}

struct Icons {
    normal: tray_icon::Icon,
    attention: tray_icon::Icon,
    window: tao::window::Icon,
}

/// The tray glyph: the radar disc of the app icon, cropped and scaled; with an amber dot when
/// a Claude Code session waits for the user.
fn make_icons() -> Icons {
    let image = image::load_from_memory(APP_ICON_PNG).expect("app icon").to_rgba8();
    let (w, h) = image.dimensions();
    // The disc spans about 62% of the artwork, centred.
    let side = (w.min(h) as f64 * 0.635) as u32;
    let disc = image::imageops::crop_imm(&image, (w - side) / 2, (h - side) / 2, side, side).to_image();
    let mut tray = image::imageops::resize(&disc, 32, 32, image::imageops::FilterType::Lanczos3);
    for (x, y, px) in tray.enumerate_pixels_mut() {
        let dx = x as f64 + 0.5 - 16.0;
        let dy = y as f64 + 0.5 - 16.0;
        let alpha = (16.0 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
        px[3] = (px[3] as f64 * alpha) as u8;
    }
    let mut attention = tray.clone();
    for (x, y, px) in attention.enumerate_pixels_mut() {
        let dx = x as f64 + 0.5 - 25.0;
        let dy = y as f64 + 0.5 - 25.0;
        let d = (dx * dx + dy * dy).sqrt();
        if d <= 5.5 {
            *px = image::Rgba([0xF5, 0xA6, 0x23, 0xFF]);
        } else if d <= 7.0 {
            *px = image::Rgba([0x14, 0x1B, 0x23, 0xFF]);
        }
    }
    let window = image::imageops::resize(&image, 64, 64, image::imageops::FilterType::Lanczos3);
    Icons {
        normal: tray_icon::Icon::from_rgba(tray.into_raw(), 32, 32).expect("tray icon"),
        attention: tray_icon::Icon::from_rgba(attention.into_raw(), 32, 32).expect("tray icon"),
        window: tao::window::Icon::from_rgba(window.into_raw(), 64, 64).expect("window icon"),
    }
}

/// `DevPulse.exe --diagnose`: checks each source once and prints what it found (never a token).
fn diagnose() {
    use std::io::Write;
    let settings = Settings::load();
    let mut out = std::io::stdout();
    let mut say = |line: String| {
        let _ = writeln!(out, "{line}");
        platform::log(format!("diagnose: {line}"));
    };
    say(format!("DevPulse {} — settings in {}", env!("CARGO_PKG_VERSION"), platform::data_dir().display()));
    let tokens = github::TokenProvider::new();
    match github::fetch(&tokens, settings.include_team_review_requests, &settings.tracked_repos, &settings.wsl_distro) {
        Ok(r) => {
            say(format!(
                "GitHub: OK as {} — {} open PRs, {} review requests",
                r.viewer_login,
                r.mine.len(),
                r.review_requests.len()
            ));
            for pr in r.mine.iter().chain(r.review_requests.iter()) {
                say(format!(
                    "  {}#{}: {} behind {}, {}, review {:?}{}",
                    pr.repo,
                    pr.number,
                    pr.behind_by.map(|n| n.to_string()).unwrap_or("?".into()),
                    pr.base_branch,
                    pr.mergeable,
                    pr.review_decision,
                    match (pr.changes_requested_at, pr.review_rerequested, pr.review_rerequested_at) {
                        (_, true, at) => format!(", review asked again {}", at.map(|d| d.to_rfc3339()).unwrap_or_default()),
                        (Some(at), false, _) => format!(", changes requested {}", at.to_rfc3339()),
                        _ => String::new(),
                    }
                ));
            }
        }
        Err(e) => say(format!("GitHub: {}", e.message())),
    }
    match github::list_repos(&tokens, &settings.wsl_distro) {
        Ok(repos) => say(format!(
            "GitHub repositories to choose from: {} (newest: {})",
            repos.len(),
            repos.iter().take(3).map(|r| r.name.as_str()).collect::<Vec<_>>().join(", ")
        )),
        Err(e) => say(format!("GitHub repositories: {}", e.message())),
    }
    if !settings.tracked_repos.is_empty() {
        say(format!("Tracking only: {}", settings.tracked_repos.join(", ")));
    }
    if settings.jira_site.is_empty() || settings.jira_email.is_empty() {
        say("Jira: not configured".into());
    } else if let Some(token) = secrets::read(secrets::JIRA) {
        let source = jira::JiraSource::new(jira::Credentials {
            site: settings.jira_site.clone(),
            email: settings.jira_email.clone(),
            token,
        });
        match source.fetch() {
            Ok(r) => say(format!("Jira: OK — {} open tickets", r.tickets.len())),
            Err(e) => say(format!("Jira: {}", e.message())),
        }
    } else {
        say("Jira: no API token saved".into());
    }
    match claude::Watcher::new().poll(&settings.wsl_distro) {
        Ok(sessions) => {
            say(format!("Claude Code: OK — {} running sessions", sessions.len()));
            for s in sessions {
                say(format!("  {:?} {} [{}, {}] ({})", s.status, s.display_name(), s.origin, s.name, s.display_cwd));
            }
        }
        Err(e) => say(format!("Claude Code: {e}")),
    }
}

fn main() {
    if std::env::args().any(|a| a == "--diagnose") {
        diagnose();
        return;
    }
    if std::env::args().any(|a| a == "--test-notification") {
        platform::register_app_id(APP_ICON_PNG);
        let result = tauri_winrt_notification::Toast::new(platform::APP_ID)
            .title("DevPulse notifications work")
            .text1("Review requests, comments, CI results and Claude Code show up like this.")
            .show();
        platform::log(format!("test notification: {result:?}"));
        std::thread::sleep(Duration::from_secs(1));
        return;
    }
    if !platform::claim_single_instance() {
        return;
    }
    std::panic::set_hook(Box::new(|info| platform::log(format!("panic: {info}"))));
    platform::log(format!("DevPulse {} starting", env!("CARGO_PKG_VERSION")));
    platform::register_app_id(APP_ICON_PNG);

    let settings = Settings::load();
    if !platform::data_dir().join("settings.json").exists() {
        settings.save();
    }
    platform::set_launch_at_login(settings.launch_at_login);
    let shared_settings = Arc::new(Mutex::new(settings.clone()));

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    {
        let p = Mutex::new(proxy.clone());
        TrayIconEvent::set_event_handler(Some(move |e| {
            let _ = p.lock().unwrap().send_event(UserEvent::Tray(e));
        }));
        let p = Mutex::new(proxy.clone());
        MenuEvent::set_event_handler(Some(move |e| {
            let _ = p.lock().unwrap().send_event(UserEvent::Menu(e));
        }));
        let p = Mutex::new(proxy.clone());
        GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
            if e.state == HotKeyState::Pressed {
                let _ = p.lock().unwrap().send_event(UserEvent::Hotkey);
            }
        }));
    }

    // The core thread and the Claude Code watcher.
    let (core_tx, core_rx) = std::sync::mpsc::channel::<CoreMsg>();
    {
        let p = Mutex::new(proxy.clone());
        let core = store::Core::new(
            settings.clone(),
            Box::new(move |e| {
                let _ = p.lock().unwrap().send_event(UserEvent::Core(e));
            }),
        );
        std::thread::spawn(move || core.run(core_rx));
    }
    store::spawn_claude_watcher(shared_settings.clone(), core_tx.clone());

    let mut app: Option<App> = None;
    event_loop.run(move |event, target, control_flow| {
        if *control_flow != ControlFlow::Exit {
            *control_flow = ControlFlow::Wait;
        }
        match event {
            Event::NewEvents(StartCause::Init) => {
                app = Some(App::new(target, proxy.clone(), core_tx.clone(), shared_settings.clone()));
            }
            Event::UserEvent(user) => {
                if let Some(app) = app.as_mut() {
                    app.handle(user, target, control_flow);
                }
            }
            Event::WindowEvent { window_id, event, .. } => {
                if let Some(app) = app.as_mut() {
                    app.window_event(window_id, event);
                }
            }
            _ => {}
        }
        if let Some(app) = app.as_mut() {
            app.watch_popup_focus(control_flow);
        }
    });
}

struct App {
    proxy: EventLoopProxy<UserEvent>,
    core: Sender<CoreMsg>,
    settings: Arc<Mutex<Settings>>,
    icons: Icons,
    tray: TrayIcon,
    popup: Window,
    popup_view: WebView,
    popup_height: f64,
    /// Where the popup was last anchored: the tray icon's centre, physical pixels.
    anchor: Option<(f64, f64)>,
    shown_at: Option<Instant>,
    hidden_at: Instant,
    settings_window: Option<(Window, WebView)>,
    snapshot: Option<Snapshot>,
    refreshing: bool,
    attention: bool,
    hotkeys: Option<GlobalHotKeyManager>,
    hotkey: HotKey,
    /// WebView2's profile, in `%APPDATA%\DevPulse\WebView2` rather than next to the exe.
    web_context: WebContext,
    /// `--keep-open`: the popup stays when it loses focus (for screenshots and debugging).
    debug_keep_open: bool,
    /// The user moved the pinned popup since it was shown; `pinned_position` follows it.
    dragged: bool,
    /// Where the user put the pinned popup (top-left, physical pixels); it opens there again.
    pinned_position: Option<PhysicalPosition<i32>>,
}

fn webview(window: &Window, html: &str, page: Page, proxy: &EventLoopProxy<UserEvent>, context: &mut WebContext) -> WebView {
    let p = proxy.clone();
    let background = if platform::system_uses_dark_theme() { (0x1B, 0x23, 0x2D, 0xFF) } else { (0xFF, 0xFF, 0xFF, 0xFF) };
    WebViewBuilder::new_with_web_context(context)
        .with_html(html)
        .with_background_color(background)
        .with_devtools(cfg!(debug_assertions))
        .with_ipc_handler(move |request| {
            let _ = p.send_event(UserEvent::Ipc(page, request.body().clone()));
        })
        // Links never navigate inside the app.
        .with_navigation_handler(|url| url.starts_with("about:") || url.starts_with("data:"))
        .build(window)
        .expect("WebView2 is required")
}

/// Rounded corners for an undecorated window on Windows 11.
fn round_corners(window: &Window) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute};
    let hwnd = HWND(window.hwnd() as *mut _);
    let preference = DWMWCP_ROUND;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &preference as *const _ as *const _,
            std::mem::size_of_val(&preference) as u32,
        );
    }
}

/// The work area (screen minus taskbar) of the monitor nearest a point, physical pixels.
fn work_area(x: i32, y: i32) -> (i32, i32, i32, i32) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let r = info.rcWork;
            return (r.left, r.top, r.right, r.bottom);
        }
    }
    (0, 0, 1920, 1040)
}

fn cursor_position() -> (i32, i32) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p.x, p.y)
}

/// Whether the foreground window is `window` (or one it owns).
fn is_foreground(window: &Window) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOTOWNER, GetAncestor, GetForegroundWindow};
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return false;
        }
        let root = GetAncestor(fg, GA_ROOTOWNER);
        fg.0 as isize == window.hwnd() || root.0 as isize == window.hwnd()
    }
}

impl App {
    fn new(
        target: &EventLoopWindowTarget<UserEvent>,
        proxy: EventLoopProxy<UserEvent>,
        core: Sender<CoreMsg>,
        settings: Arc<Mutex<Settings>>,
    ) -> App {
        let icons = make_icons();
        let popup = WindowBuilder::new()
            .with_title("DevPulse")
            .with_decorations(false)
            .with_resizable(false)
            .with_always_on_top(true)
            .with_visible(false)
            .with_skip_taskbar(true)
            .with_undecorated_shadow(true)
            .with_inner_size(LogicalSize::new(POPUP_WIDTH, 420.0))
            .with_window_icon(Some(icons.window.clone()))
            .build(target)
            .expect("popup window");
        round_corners(&popup);
        let mut web_context = WebContext::new(Some(platform::data_dir().join("WebView2")));
        let popup_view = webview(&popup, POPUP_HTML, Page::Popup, &proxy, &mut web_context);

        let menu = Menu::new();
        let _ = menu.append_items(&[
            &MenuItem::with_id("open", "Open DevPulse", true, None),
            &MenuItem::with_id("refresh", "Refresh now", true, None),
            &MenuItem::with_id("settings", "Settings…", true, None),
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id("quit", "Quit DevPulse", true, None),
        ]);
        let tray = TrayIconBuilder::new()
            .with_icon(icons.normal.clone())
            .with_tooltip("DevPulse")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()
            .expect("tray icon");

        // Explorer registers the icon a moment after it appears.
        std::thread::spawn(|| {
            for _ in 0..3 {
                std::thread::sleep(Duration::from_secs(3));
                platform::promote_tray_icon();
            }
        });

        let hotkey = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyD);
        let mut app = App {
            proxy,
            core,
            settings,
            icons,
            tray,
            popup,
            popup_view,
            popup_height: 420.0,
            anchor: None,
            shown_at: None,
            hidden_at: Instant::now() - Duration::from_secs(10),
            settings_window: None,
            snapshot: None,
            refreshing: false,
            attention: false,
            hotkeys: GlobalHotKeyManager::new().ok(),
            hotkey,
            web_context,
            debug_keep_open: std::env::args().any(|a| a == "--keep-open"),
            dragged: false,
            pinned_position: None,
        };
        let enabled = app.settings.lock().unwrap().hotkey_enabled;
        app.set_hotkey(enabled);
        if std::env::args().any(|a| a == "--show") {
            app.show_popup();
        }
        if std::env::args().any(|a| a == "--settings" || a.starts_with("--settings=")) {
            app.open_settings(target);
        }
        app
    }

    fn set_hotkey(&mut self, enabled: bool) {
        if let Some(manager) = &self.hotkeys {
            let _ = manager.unregister(self.hotkey);
            if enabled {
                if let Err(e) = manager.register(self.hotkey) {
                    platform::log(format!("Hotkey Ctrl+Alt+D not available: {e}"));
                }
            }
        }
    }

    fn handle(&mut self, event: UserEvent, target: &EventLoopWindowTarget<UserEvent>, control_flow: &mut ControlFlow) {
        match event {
            UserEvent::Tray(TrayIconEvent::Click {
                button: MouseButton::Left, button_state: MouseButtonState::Up, rect, ..
            }) => {
                self.anchor = Some((
                    rect.position.x + rect.size.width as f64 / 2.0,
                    rect.position.y + rect.size.height as f64 / 2.0,
                ));
                // A click on the icon while the popup is open first takes focus away, which hides it.
                if self.popup.is_visible() {
                    self.hide_popup();
                } else if self.hidden_at.elapsed() > Duration::from_millis(300) {
                    self.show_popup();
                }
            }
            UserEvent::Tray(_) => {}
            UserEvent::Menu(e) => match e.id.0.as_str() {
                "open" => {
                    self.anchor = None;
                    self.show_popup();
                }
                "refresh" => {
                    let _ = self.core.send(CoreMsg::Refresh);
                }
                "settings" => self.open_settings(target),
                "quit" => *control_flow = ControlFlow::Exit,
                _ => {}
            },
            UserEvent::Hotkey => {
                if self.popup.is_visible() {
                    self.hide_popup();
                } else {
                    self.anchor = None;
                    self.show_popup();
                }
            }
            UserEvent::Core(CoreEvent::Snapshot(snapshot)) => {
                self.update_tray(&snapshot);
                self.snapshot = Some(*snapshot);
                self.push_snapshot();
            }
            UserEvent::Core(CoreEvent::Refreshing(value)) => {
                self.refreshing = value;
                let _ = self.popup_view.evaluate_script(&format!("window.devpulse && window.devpulse.refreshing({value})"));
            }
            UserEvent::Core(CoreEvent::Notify(events)) => self.notify(events),
            UserEvent::Ipc(page, body) => self.ipc(page, &body, target, control_flow),
            UserEvent::OpenTarget(Target::Url(url)) => {
                if url.is_empty() {
                    self.anchor = None;
                    self.show_popup();
                } else {
                    platform::open_url(&url);
                }
            }
            UserEvent::PrActionDone(payload) => {
                let _ = self.popup_view.evaluate_script(&format!("window.devpulse.actionDone({payload})"));
            }
            UserEvent::Repos(payload) => {
                if let Some((_, view)) = &self.settings_window {
                    let _ = view.evaluate_script(&format!("window.devpulse.repos({payload})"));
                }
            }
            UserEvent::OpenTarget(Target::Session) => {
                platform::focus_terminal();
            }
        }
    }

    fn window_event(&mut self, id: WindowId, event: WindowEvent) {
        if id == self.popup.id() {
            if let WindowEvent::Focused(false) = event {
                if !self.keeps_open() && !is_foreground(&self.popup) {
                    self.hide_popup();
                }
            }
            return;
        }
        if let Some((window, _)) = &self.settings_window {
            if id == window.id() && matches!(event, WindowEvent::CloseRequested) {
                self.settings_window = None;
            }
        }
    }

    /// While the popup is open, checks a few times a second that it is still in front; it closes
    /// as soon as another window is.
    fn watch_popup_focus(&mut self, control_flow: &mut ControlFlow) {
        if *control_flow == ControlFlow::Exit {
            return;
        }
        let Some(shown_at) = self.shown_at else { return };
        if self.keeps_open() {
            return;
        }
        if shown_at.elapsed() > Duration::from_millis(500) && !is_foreground(&self.popup) {
            self.hide_popup();
            return;
        }
        *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(250));
    }

    fn update_tray(&mut self, snapshot: &Snapshot) {
        let waiting = snapshot.sessions.iter().filter(|s| s.status == SessionStatus::Waiting).count();
        let reviews = snapshot.review_requests.len();
        let attention = waiting > 0;
        if attention != self.attention {
            self.attention = attention;
            let icon = if attention { self.icons.attention.clone() } else { self.icons.normal.clone() };
            let _ = self.tray.set_icon(Some(icon));
        }
        let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
        let mut parts = vec![];
        if !snapshot.my_pull_requests.is_empty() {
            parts.push(plural(snapshot.my_pull_requests.len(), "PR"));
        }
        if reviews > 0 {
            parts.push(format!("{reviews} to review"));
        }
        if !snapshot.tickets.is_empty() {
            parts.push(plural(snapshot.tickets.len(), "ticket"));
        }
        if waiting > 0 {
            parts.push(format!("{waiting} Claude waiting"));
        }
        let tip = if parts.is_empty() { "DevPulse".to_string() } else { format!("DevPulse — {}", parts.join(" · ")) };
        let _ = self.tray.set_tooltip(Some(tip));
    }

    fn push_snapshot(&self) {
        if let Some(snapshot) = &self.snapshot {
            if let Ok(json) = serde_json::to_string(snapshot) {
                let _ = self.popup_view.evaluate_script(&format!("window.devpulse && window.devpulse.update({json})"));
            }
        }
    }

    fn notify(&self, events: Vec<Notice>) {
        // A burst (the first sync after a long sleep) is summarised rather than flooding the screen.
        let events: Vec<Notice> = if events.len() > 4 {
            let mut first: Vec<Notice> = events.iter().take(3).cloned().collect();
            first.push(Notice {
                trigger: events[3].trigger,
                title: format!("{} more updates", events.len() - 3),
                body: "Open DevPulse to see them".into(),
                target: Target::Url(String::new()),
            });
            first
        } else {
            events
        };
        for event in events {
            let proxy = Mutex::new(self.proxy.clone());
            let target = event.target.clone();
            let result = tauri_winrt_notification::Toast::new(platform::APP_ID)
                .title(&event.title)
                .text1(&event.body)
                .sound(Some(tauri_winrt_notification::Sound::Default))
                .on_activated(move |_| {
                    let _ = proxy.lock().unwrap().send_event(UserEvent::OpenTarget(target.clone()));
                    Ok(())
                })
                .show();
            if let Err(e) = result {
                platform::log(format!("Notification failed: {e:?}"));
            }
        }
    }

    // MARK: Popup

    /// Whether the popup stays open until closed: the setting (or `--keep-open`).
    fn keeps_open(&self) -> bool {
        self.debug_keep_open || self.settings.lock().unwrap().keep_open
    }

    /// Closes the popup after a click on a row, unless it is pinned open.
    fn dismiss_popup(&mut self) {
        if !self.keeps_open() {
            self.hide_popup();
        }
    }

    fn place_popup(&mut self) {
        let scale = self.popup.scale_factor();
        let w = (POPUP_WIDTH * scale).round() as i32;
        let h = (self.popup_height.min(POPUP_MAX_HEIGHT) * scale).round() as i32;
        if self.dragged {
            self.pinned_position = self.popup.outer_position().ok();
        }
        // A pinned popup the user moved stays where they put it; only its height follows the lists.
        if let (true, Some(at)) = (self.keeps_open(), self.pinned_position) {
            let (left, top, right, bottom) = work_area(at.x + w / 2, at.y);
            let x = at.x.clamp(left, (right - w).max(left));
            let y = at.y.clamp(top, (bottom - h).max(top));
            self.popup.set_inner_size(PhysicalSize::new(w as u32, h as u32));
            self.popup.set_outer_position(PhysicalPosition::new(x, y));
            return;
        }
        let (ax, ay) = match self.anchor {
            Some((x, y)) => (x as i32, y as i32),
            None => cursor_position(),
        };
        let (left, top, right, bottom) = work_area(ax, ay);
        let margin = (12.0 * scale) as i32;
        let clamp_x = |x: i32| x.clamp(left + margin, (right - w - margin).max(left + margin));
        let clamp_y = |y: i32| y.clamp(top + margin, (bottom - h - margin).max(top + margin));
        let (x, y) = if self.anchor.is_none() {
            (right - w - margin, bottom - h - margin)
        } else if ay >= bottom {
            (clamp_x(ax - w / 2), bottom - h - margin)
        } else if ay <= top {
            (clamp_x(ax - w / 2), top + margin)
        } else if ax <= left {
            (left + margin, clamp_y(ay - h / 2))
        } else {
            (right - w - margin, clamp_y(ay - h / 2))
        };
        self.popup.set_inner_size(PhysicalSize::new(w as u32, h as u32));
        self.popup.set_outer_position(PhysicalPosition::new(x, y));
    }

    fn show_popup(&mut self) {
        self.place_popup();
        self.popup.set_visible(true);
        self.popup.set_focus();
        let _ = self.popup_view.focus();
        self.shown_at = Some(Instant::now());
        self.push_snapshot();
        let refreshing = self.refreshing;
        let _ = self.popup_view.evaluate_script(&format!("window.devpulse && window.devpulse.refreshing({refreshing})"));
        self.push_pinned();
    }

    fn push_pinned(&self) {
        let pinned = self.keeps_open();
        let _ = self.popup_view.evaluate_script(&format!("window.devpulse && window.devpulse.setPinned({pinned})"));
    }

    /// The popup's pin button: the same setting as Settings › General.
    fn set_keep_open(&mut self, keep_open: bool) {
        let next = {
            let mut settings = self.settings.lock().unwrap();
            settings.keep_open = keep_open;
            settings.clone()
        };
        next.save();
        let _ = self.core.send(CoreMsg::Settings(next));
        self.push_pinned();
        self.send_settings();
    }

    fn hide_popup(&mut self) {
        if self.dragged {
            self.pinned_position = self.popup.outer_position().ok();
            self.dragged = false;
        }
        if self.popup.is_visible() {
            self.popup.set_visible(false);
            self.hidden_at = Instant::now();
        }
        self.shown_at = None;
    }

    // MARK: Settings window

    fn open_settings(&mut self, target: &EventLoopWindowTarget<UserEvent>) {
        self.dismiss_popup();
        if let Some((window, view)) = &self.settings_window {
            window.set_visible(true);
            window.set_minimized(false);
            window.set_focus();
            let _ = view.focus();
            return;
        }
        let window = WindowBuilder::new()
            .with_title("DevPulse Settings")
            .with_inner_size(LogicalSize::new(720.0, 600.0))
            .with_min_inner_size(LogicalSize::new(600.0, 480.0))
            .with_window_icon(Some(self.icons.window.clone()))
            .build(target)
            .expect("settings window");
        let view = webview(&window, SETTINGS_HTML, Page::Settings, &self.proxy, &mut self.web_context);
        window.set_focus();
        self.settings_window = Some((window, view));
    }

    fn send_settings(&self) {
        let Some((_, view)) = &self.settings_window else { return };
        let settings = self.settings.lock().unwrap().clone();
        let payload = json!({
            "settings": settings,
            "hasJiraToken": secrets::read(secrets::JIRA).is_some(),
            "hasGithubToken": secrets::read(secrets::GITHUB).is_some(),
        });
        let _ = view.evaluate_script(&format!("window.devpulse.load({payload})"));
    }

    fn save_settings(&mut self, message: &Value) {
        let Ok(next) = serde_json::from_value::<Settings>(message["settings"].clone()) else {
            self.settings_reply(false, "Could not read the settings");
            return;
        };
        let next = next.cleaned();
        if !message["settings"]["jiraSite"].as_str().unwrap_or("").trim().is_empty() && next.jira_site.is_empty() {
            self.settings_reply(false, "The Jira site is not a valid address");
            return;
        }
        let mut secrets_changed = false;
        if let Some(token) = message["jiraToken"].as_str().filter(|t| !t.is_empty()) {
            secrets_changed |= secrets::write(secrets::JIRA, &next.jira_email, token);
        }
        if message["clearGithubToken"].as_bool() == Some(true) {
            secrets::delete(secrets::GITHUB);
            secrets_changed = true;
        }
        if let Some(token) = message["githubToken"].as_str().filter(|t| !t.is_empty()) {
            secrets_changed |= secrets::write(secrets::GITHUB, "github", token);
        }
        next.save();
        let previous = std::mem::replace(&mut *self.settings.lock().unwrap(), next.clone());
        if previous.launch_at_login != next.launch_at_login {
            platform::set_launch_at_login(next.launch_at_login);
        }
        if previous.hotkey_enabled != next.hotkey_enabled {
            self.set_hotkey(next.hotkey_enabled);
        }
        if previous.keep_open != next.keep_open {
            self.push_pinned();
        }
        if secrets_changed {
            let _ = self.core.send(CoreMsg::SecretsChanged);
        }
        let _ = self.core.send(CoreMsg::Settings(next));
        self.send_settings();
        self.settings_reply(true, "Saved");
    }

    fn settings_reply(&self, ok: bool, text: &str) {
        if let Some((_, view)) = &self.settings_window {
            let _ = view.evaluate_script(&format!("window.devpulse.saved({ok}, {})", json!(text)));
        }
    }

    /// Rebases or merges a PR in the background; the popup hears back through `actionDone`, and
    /// the lists refresh once GitHub has had a moment.
    fn pr_action(&self, message: &Value) {
        let (Some(id), Some(oid), Some(kind)) =
            (message["id"].as_str(), message["headOid"].as_str(), message["action"].as_str())
        else {
            return;
        };
        let action = match kind {
            "rebase" => github::Action::Rebase,
            "merge" => github::Action::MergeRebase,
            _ => return,
        };
        let (id, oid, kind) = (id.to_string(), oid.to_string(), kind.to_string());
        let distro = self.settings.lock().unwrap().wsl_distro.clone();
        let proxy = Mutex::new(self.proxy.clone());
        let core = self.core.clone();
        std::thread::spawn(move || {
            let result = github::run_action(action, &id, &oid, &distro);
            let payload = match &result {
                Ok(()) => json!({ "id": id, "action": kind, "ok": true }),
                Err(e) => {
                    platform::log(format!("PR {kind} failed: {}", e.message()));
                    json!({ "id": id, "action": kind, "ok": false, "error": e.message() })
                }
            };
            let _ = proxy.lock().unwrap().send_event(UserEvent::PrActionDone(payload.to_string()));
            if result.is_ok() {
                // A merged PR leaves the lists at once; the refreshes catch up with GitHub.
                if kind == "merge" {
                    let _ = core.send(CoreMsg::Merged(id.clone()));
                }
                // A rebase runs on GitHub after the call returns; look again twice.
                let delays: &[u64] = if kind == "rebase" { &[4, 12] } else { &[1, 5] };
                for delay in delays {
                    std::thread::sleep(Duration::from_secs(*delay));
                    let _ = core.send(CoreMsg::Refresh);
                }
            }
        });
    }

    // MARK: Messages from the pages

    fn ipc(&mut self, page: Page, body: &str, target: &EventLoopWindowTarget<UserEvent>, control_flow: &mut ControlFlow) {
        let Ok(message) = serde_json::from_str::<Value>(body) else { return };
        let cmd = message["cmd"].as_str().unwrap_or_default();
        match (page, cmd) {
            (_, "open") => {
                if let Some(url) = message["url"].as_str() {
                    platform::open_url(url);
                }
                if page == Page::Popup {
                    self.dismiss_popup();
                }
            }
            (Page::Popup, "ready") => {
                self.push_snapshot();
                self.push_pinned();
            }
            (Page::Popup, "session") => {
                self.dismiss_popup();
                let folder = message["folder"].as_str().unwrap_or_default();
                let focused = message["origin"] == "vscode" && platform::focus_vscode(folder);
                if !focused {
                    platform::focus_terminal();
                }
            }
            (Page::Popup, "pin") => self.set_keep_open(message["value"].as_bool() == Some(true)),
            (Page::Popup, "drag") => {
                if self.keeps_open() {
                    self.dragged = true;
                    let _ = self.popup.drag_window();
                }
            }
            (Page::Popup, "refresh") => {
                let _ = self.core.send(CoreMsg::Refresh);
            }
            (Page::Popup, "settings") => self.open_settings(target),
            (Page::Popup, "quit") => *control_flow = ControlFlow::Exit,
            (Page::Popup, "hide") => self.hide_popup(),
            (Page::Popup, "prAction") => self.pr_action(&message),
            (Page::Popup, "height") => {
                if let Some(h) = message["value"].as_f64() {
                    let h = h.clamp(160.0, POPUP_MAX_HEIGHT);
                    if (h - self.popup_height).abs() >= 1.0 {
                        self.popup_height = h;
                        if self.popup.is_visible() {
                            self.place_popup();
                        }
                    }
                }
            }
            (Page::Settings, "ready") => {
                self.send_settings();
                // `--settings=<pane>` opens Settings on that pane.
                let pane = std::env::args().find_map(|a| a.strip_prefix("--settings=").map(String::from));
                if let (Some(pane), Some((_, view))) = (pane, &self.settings_window) {
                    let _ = view.evaluate_script(&format!("document.querySelector('[data-pane={}]')?.click()", json!(pane)));
                }
            }
            (Page::Settings, "save") => self.save_settings(&message),
            (Page::Settings, "listRepos") => {
                let distro = self.settings.lock().unwrap().wsl_distro.clone();
                let proxy = Mutex::new(self.proxy.clone());
                std::thread::spawn(move || {
                    let payload = match github::list_repos(&github::TokenProvider::new(), &distro) {
                        Ok(repos) => json!({ "ok": true, "repos": repos }),
                        Err(e) => {
                            platform::log(format!("Repository list: {}", e.message()));
                            json!({ "ok": false, "error": e.message() })
                        }
                    };
                    let _ = proxy.lock().unwrap().send_event(UserEvent::Repos(payload.to_string()));
                });
            }
            (Page::Settings, "close") => self.settings_window = None,
            _ => {}
        }
    }
}
