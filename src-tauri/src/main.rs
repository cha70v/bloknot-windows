// Bloknot — приложение Блокнота для Windows и macOS: окно с вашим Блокнотом на сервере,
// значок в трее (в строке меню на Mac), автозапуск и уведомления о новых версиях Блокнота на сервере.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::{Deserialize, Serialize};
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
#[cfg(windows)]
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
#[cfg(windows)]
use tauri::Listener;
#[cfg(windows)]
use tauri_plugin_frame::WebviewWindowExt;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_window_state::StateFlags;

/// Как часто спрашивать сервер о новой версии.
const CHECK_EVERY: Duration = Duration::from_secs(30 * 60);

/// Локальные страницы приложения (экран выбора сервера).
#[cfg(windows)]
const SETUP_URL: &str = "http://tauri.localhost/index.html";
#[cfg(not(windows))]
const SETUP_URL: &str = "tauri://localhost/index.html";

/// Ссылки на другие сайты открываются в обычном браузере, а не внутри окна Блокнота.
const LINK_SCRIPT: &str = r#"
(function () {
  function external(href) {
    try {
      var u = new URL(href, location.href);
      return u.origin !== location.origin && /^(https?|mailto):$/.test(u.protocol) ? u.href : null;
    } catch (e) {
      return null;
    }
  }
  document.addEventListener('click', function (e) {
    var a = e.target && e.target.closest ? e.target.closest('a[href]') : null;
    if (!a || a.closest('[contenteditable="true"]')) return;
    if (a.target === '_blank' || e.ctrlKey || e.shiftKey || e.metaKey) {
      var href = external(a.href);
      if (href) {
        e.preventDefault();
        location.href = href;
      }
    }
  }, true);
  var open = window.open;
  window.open = function (u) {
    var href = u ? external(String(u)) : null;
    if (href) {
      location.href = href;
      return null;
    }
    return open.apply(window, arguments);
  };
})();
"#;

#[cfg(target_os = "macos")]
const AUTOSTART_LABEL: &str = "Открывать при входе в систему";
#[cfg(not(target_os = "macos"))]
const AUTOSTART_LABEL: &str = "Запускать вместе с Windows";

#[cfg(target_os = "macos")]
const TRAY_HINT: (&str, &str) = (
    "Bloknot продолжает работать",
    "Окно закрыто, но Bloknot следит за обновлениями. Открыть — значок в Dock или в строке меню, выйти — ⌘Q.",
);
#[cfg(not(target_os = "macos"))]
const TRAY_HINT: (&str, &str) = (
    "Bloknot работает в трее",
    "Окно закрыто, но Bloknot продолжает следить за обновлениями. Выйти — правой кнопкой по значку в трее.",
);

#[derive(Default, Clone, Serialize, Deserialize)]
struct Config {
    /// Адрес Блокнота, например https://notes.example.ru/
    server: Option<String>,
    /// Версия Блокнота на сервере, о которой уже сообщили.
    last_version: Option<String>,
    /// Подсказку «Блокнот продолжает работать в трее» уже показывали.
    #[serde(default)]
    tray_hint_shown: bool,
}

struct AppState {
    config: Mutex<Config>,
}

#[derive(Deserialize)]
struct Health {
    version: Option<String>,
    #[serde(default)]
    notes: Vec<String>,
}

fn config_path(app: &AppHandle) -> Option<std::path::PathBuf> {
    app.path()
        .app_config_dir()
        .ok()
        .map(|d| d.join("config.json"))
}

fn load_config(app: &AppHandle) -> Config {
    config_path(app)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_config(app: &AppHandle, c: &Config) {
    if let Some(p) = config_path(app) {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(s) = serde_json::to_string_pretty(c) {
            let _ = std::fs::write(p, s);
        }
    }
}

fn current_server(app: &AppHandle) -> Option<String> {
    app.state::<AppState>()
        .config
        .lock()
        .unwrap()
        .server
        .clone()
}

/// «notes.example.ru», «https://site.ru/notes/index.php#/p/5» → «https://…/notes/»
fn normalize_server(input: &str) -> Result<String, String> {
    let mut s = input.trim().to_string();
    if s.is_empty() {
        return Err("Укажите адрес Блокнота".into());
    }
    if !s.starts_with("http://") && !s.starts_with("https://") {
        s = format!("https://{s}");
    }
    let mut u = Url::parse(&s).map_err(|_| "Адрес выглядит неправильно".to_string())?;
    u.set_query(None);
    u.set_fragment(None);
    let mut path = u.path().to_string();
    for file in ["index.php", "api.php"] {
        if path.ends_with(file) {
            path.truncate(path.len() - file.len());
        }
    }
    if !path.ends_with('/') {
        path.push('/');
    }
    u.set_path(&path);
    Ok(u.to_string())
}

/// Версия Блокнота на сервере (открытый запрос api.php?a=health, вход не нужен).
fn health(server: &str) -> Result<Health, String> {
    let url = format!("{server}api.php?a=health");
    ureq::get(&url)
        .timeout(Duration::from_secs(15))
        .set("Cache-Control", "no-cache")
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(code, _) => format!("сервер ответил ошибкой {code}"),
            ureq::Error::Transport(t) => format!("нет связи с сервером ({t})"),
        })?
        .into_json::<Health>()
        .map_err(|_| "по этому адресу нет Блокнота".to_string())
}

fn notify(app: &AppHandle, title: &str, body: &str) {
    let _ = app.notification().builder().title(title).body(body).show();
}

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn open_setup(app: &AppHandle) {
    show_main(app);
    if let (Some(w), Ok(u)) = (app.get_webview_window("main"), Url::parse(SETUP_URL)) {
        let _ = w.navigate(u);
    }
}

/// Окно показывает только сам Блокнот и локальные страницы; остальное открывается в браузере.
fn allow_navigation(app: &AppHandle, _label: &str, url: &Url) -> bool {
    #[cfg(windows)]
    if url.host_str() == Some("bloknot-window.invalid") {
        if url.scheme() == "https" {
            window_command(app, _label, url.path());
        }
        return false;
    }
    let scheme = url.scheme();
    let host = url.host_str().unwrap_or("");
    if matches!(scheme, "tauri" | "about" | "data" | "blob") || host == "tauri.localhost" {
        return true;
    }
    if let Some(server) = current_server(app) {
        if let Ok(su) = Url::parse(&server) {
            if su.host_str() == url.host_str()
                && su.port_or_known_default() == url.port_or_known_default()
            {
                return true;
            }
        }
    }
    if matches!(scheme, "http" | "https" | "mailto") {
        let _ = app.opener().open_url(url.as_str(), None::<&str>);
    }
    false
}

#[cfg(windows)]
fn report_maximized(window: &tauri::WebviewWindow, maximized: bool) {
    let _ = window.eval(format!(
        "window.dispatchEvent(new CustomEvent('tetrad:window-maximized', {{detail: {maximized}}}))"
    ));
}

#[cfg(windows)]
fn after_window_callback(window: &tauri::WebviewWindow, action: impl FnOnce() + Send + 'static) {
    let window = window.clone();
    tauri::async_runtime::spawn(async move {
        let _ = window.run_on_main_thread(action);
    });
}

#[cfg(windows)]
fn track_maximized(window: &tauri::WebviewWindow) {
    let handle = window.app_handle().clone();
    let label = window.label().to_owned();
    let queued = Arc::new(AtomicBool::new(false));
    let previous = Arc::new(AtomicBool::new(false));
    window.on_window_event(move |event| {
        if !matches!(event, WindowEvent::Resized(_)) || queued.swap(true, Ordering::Relaxed) {
            return;
        }
        let queued = Arc::clone(&queued);
        let previous = Arc::clone(&previous);
        let handle = handle.clone();
        let label = label.clone();
        tauri::async_runtime::spawn(async move {
            let app = handle.clone();
            let _ = handle.run_on_main_thread(move || {
                queued.store(false, Ordering::Relaxed);
                if let Some(window) = app.get_webview_window(&label) {
                    if let Ok(maximized) = window.is_maximized() {
                        if previous.swap(maximized, Ordering::Relaxed) != maximized {
                            report_maximized(&window, maximized);
                        }
                    }
                }
            });
        });
    });
}

#[cfg(windows)]
fn window_command(app: &AppHandle, label: &str, action: &str) {
    let Some(window) = app.get_webview_window(label) else { return };
    match action {
        "/new" => {
            static NEXT_WINDOW: AtomicU64 = AtomicU64::new(1);
            let handle = app.clone();
            // WebView2 completes initialization on the UI thread. Creating the
            // window from its navigation callback or the UI thread can block it.
            std::thread::spawn(move || {
                let Some(server) = current_server(&handle).and_then(|url| Url::parse(&url).ok()) else {
                    return;
                };
                let url = window.url().ok().filter(|url| url.origin() == server.origin()).unwrap_or(server);
                let label = format!("notebook-{}", NEXT_WINDOW.fetch_add(1, Ordering::Relaxed));
                if let Err(error) = build_window(&handle, &label, WebviewUrl::External(url), true) {
                    eprintln!("Не удалось открыть окно Блокнота: {error}");
                }
            });
        }
        "/drag" => {
            let _ = app.run_on_main_thread(move || {
                let _ = window.start_dragging();
            });
        }
        "/minimize" => { let _ = window.minimize(); }
        "/maximize" => {
            let target = window.clone();
            after_window_callback(&window, move || {
                let _ = match target.is_maximized() {
                    Ok(true) => target.unmaximize(),
                    Ok(false) => target.maximize(),
                    Err(_) => return,
                };
            });
        }
        "/close" => { let _ = window.close(); }
        "/status" => {
            let target = window.clone();
            after_window_callback(&window, move || {
                if let Ok(maximized) = target.is_maximized() {
                    report_maximized(&target, maximized);
                }
            });
        }
        _ => {}
    }
}

fn build_window(
    app: &AppHandle,
    label: &str,
    start: WebviewUrl,
    visible: bool,
) -> tauri::Result<tauri::WebviewWindow> {
    let handle = app.clone();
    let navigation_label = label.to_owned();
    #[cfg(windows)]
    let script = format!("{LINK_SCRIPT}\n{}", include_str!("titlebar.js"));
    #[cfg(not(windows))]
    let script = LINK_SCRIPT;
    #[cfg(windows)]
    let (start, destination) = (
        WebviewUrl::External(Url::parse("about:blank").unwrap()),
        match start {
            WebviewUrl::External(url) => url,
            _ => Url::parse(SETUP_URL).unwrap(),
        },
    );
    let window = WebviewWindowBuilder::new(app, label, start)
        .title("Bloknot")
        .decorations(!cfg!(windows))
        .inner_size(1200.0, 820.0)
        .min_inner_size(420.0, 320.0)
        .visible(visible)
        .initialization_script(script)
        // Перетаскивание файлов и текста обрабатывает сам Блокнот.
        .disable_drag_drop_handler()
        .on_navigation(move |url| allow_navigation(&handle, &navigation_label, url))
        .build()?;
    #[cfg(windows)]
    {
        track_maximized(&window);
        install_caption_controls(&window);
        let target_window = window.clone();
        window.with_webview(move |webview| {
            if let Err(error) = enable_native_drag(&webview) {
                eprintln!("Не удалось включить нативное перетаскивание: {error}");
            }
            // WebView2 applies the setting on the next top-level navigation.
            if let Err(error) = target_window.navigate(destination) {
                eprintln!("Не удалось загрузить окно Блокнота: {error}");
            }
        })?;
    }
    Ok(window)
}

#[cfg(windows)]
fn enable_native_drag(webview: &tauri::webview::PlatformWebview) -> windows_core::Result<()> {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings9;
    use windows_core::Interface;

    // The controller is accessed on WebView2's UI thread via with_webview.
    unsafe {
        let settings: ICoreWebView2Settings9 =
            webview.controller().CoreWebView2()?.Settings()?.cast()?;
        settings.SetIsNonClientRegionSupportEnabled(true)
    }
}

#[cfg(windows)]
fn install_caption_controls(window: &tauri::WebviewWindow) {
    let handle = window.app_handle().clone();
    let label = window.label().to_owned();
    window.listen("tauri-frame://snap/click", move |_| {
        let app = handle.clone();
        let label = label.clone();
        let _ = handle.run_on_main_thread(move || window_command(&app, &label, "/maximize"));
    });
    for (event, hovered) in [
        ("tauri-frame://snap/mouseenter", true),
        ("tauri-frame://snap/mouseleave", false),
    ] {
        let handle = window.app_handle().clone();
        let label = window.label().to_owned();
        window.listen(event, move |_| {
            if let Some(window) = handle.get_webview_window(&label) {
                let _ = window.eval(format!(
                    "document.getElementById('bloknot-desktop-titlebar')?.toggleAttribute('data-maximize-hover', {hovered})"
                ));
            }
        });
    }
    if let Err(error) = window.create_overlay_titlebar() {
        eprintln!("Не удалось подключить меню размещения окон: {error}");
    }
}

/// Сравнивает версию на сервере с той, о которой уже сообщали; при новой — системное уведомление.
fn check_updates(app: &AppHandle, manual: bool) {
    let Some(server) = current_server(app) else {
        if manual {
            notify(app, "Bloknot", "Сначала укажите адрес Блокнота.");
        }
        return;
    };
    let h = match health(&server) {
        Ok(h) => h,
        Err(e) => {
            if manual {
                notify(app, "Не удалось проверить обновления", &e);
            }
            return;
        }
    };
    let Some(version) = h.version else { return };
    let previous = {
        let state = app.state::<AppState>();
        let mut c = state.config.lock().unwrap();
        let p = c.last_version.clone();
        if p.as_deref() != Some(version.as_str()) {
            c.last_version = Some(version.clone());
            save_config(app, &c);
        }
        p
    };
    match previous {
        Some(p) if p != version => {
            let body = if h.notes.is_empty() {
                "Откройте Bloknot, чтобы увидеть изменения.".to_string()
            } else {
                h.notes
                    .iter()
                    .take(3)
                    .map(|n| format!("• {n}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            notify(app, &format!("Блокнот обновлён до версии {version}"), &body);
            if let Some(w) = app.get_webview_window("main") {
                if w.is_visible().unwrap_or(false) {
                    // в открытом окне Блокнот сам предложит «Обновить»
                    let _ = w.eval("document.dispatchEvent(new Event('visibilitychange'))");
                } else {
                    // окно спрятано в трей — тихо загружаем новую версию
                    let _ = w.eval("location.reload()");
                }
            }
        }
        _ if manual => notify(
            app,
            "Обновлений нет",
            &format!("У вас последняя версия Блокнота — {version}."),
        ),
        _ => {}
    }
}

fn start_update_checks(app: AppHandle) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(20));
        loop {
            check_updates(&app, false);
            std::thread::sleep(CHECK_EVERY);
        }
    });
}

#[tauri::command]
fn get_server(app: AppHandle) -> Option<String> {
    current_server(&app)
}

/// Экран первого запуска: проверяет адрес и открывает Блокнот.
#[tauri::command]
async fn set_server(app: AppHandle, url: String) -> Result<String, String> {
    let server = normalize_server(&url)?;
    let probe = server.clone();
    let h = tauri::async_runtime::spawn_blocking(move || health(&probe))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("Не удалось открыть Блокнот по этому адресу: {e}"))?;
    {
        let state = app.state::<AppState>();
        let mut c = state.config.lock().unwrap();
        if c.server.as_deref() != Some(server.as_str()) {
            c.last_version = h.version.clone();
        }
        c.server = Some(server.clone());
        save_config(&app, &c);
    }
    if let Some(w) = app.get_webview_window("main") {
        let u = Url::parse(&server).map_err(|e| e.to_string())?;
        w.navigate(u).map_err(|e| e.to_string())?;
    }
    Ok(server)
}

fn build_tray(app: &tauri::App) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Открыть Bloknot", true, None::<&str>)?;
    let check = MenuItem::with_id(app, "check", "Проверить обновления", true, None::<&str>)?;
    let autostart_on = app.autolaunch().is_enabled().unwrap_or(false);
    let autostart = CheckMenuItem::with_id(
        app,
        "autostart",
        AUTOSTART_LABEL,
        true,
        autostart_on,
        None::<&str>,
    )?;
    let server = MenuItem::with_id(app, "server", "Сменить адрес Блокнота…", true, None::<&str>)?;
    let browser = MenuItem::with_id(app, "browser", "Открыть в браузере", true, None::<&str>)?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", "Выйти", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &open, &check, &sep1, &autostart, &server, &browser, &sep2, &quit,
        ],
    )?;
    let autostart_item = autostart.clone();
    let mut tray = TrayIconBuilder::with_id("main")
        .tooltip("Bloknot")
        .menu(&menu)
        // Windows: левый щелчок открывает окно, правый — меню; Mac: меню по щелчку, как у всех значков строки меню
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_menu_event(move |app, event| match event.id.as_ref() {
            "open" => show_main(app),
            "check" => {
                let a = app.clone();
                std::thread::spawn(move || check_updates(&a, true));
            }
            "autostart" => {
                let al = app.autolaunch();
                let was = al.is_enabled().unwrap_or(false);
                let _ = if was { al.disable() } else { al.enable() };
                let _ = autostart_item.set_checked(al.is_enabled().unwrap_or(!was));
            }
            "server" => open_setup(app),
            "browser" => {
                if let Some(s) = current_server(app) {
                    let _ = app.opener().open_url(s, None::<&str>);
                }
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if cfg!(target_os = "macos") {
                return;
            }
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

/// Mac: щелчок по значку в Dock снова показывает спрятанное окно.
#[cfg(target_os = "macos")]
fn on_run_event(app: &AppHandle, event: tauri::RunEvent) {
    if let tauri::RunEvent::Reopen { .. } = event {
        show_main(app);
    }
}

#[cfg(not(target_os = "macos"))]
fn on_run_event(_app: &AppHandle, _event: tauri::RunEvent) {}

fn main() {
    // автозапуск при входе в систему: сразу в трей, без окна
    let hidden = std::env::args().any(|a| a == "--hidden");
    let builder = tauri::Builder::default();
    #[cfg(windows)]
    let builder = builder.plugin(tauri_plugin_frame::init());
    builder
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main(app)
        }))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec!["--hidden"]),
        ))
        .plugin(
            tauri_plugin_window_state::Builder::default()
                // The window builder owns decorations, including after an upgrade.
                .with_state_flags(StateFlags::all() & !(StateFlags::VISIBLE | StateFlags::DECORATIONS))
                .build(),
        )
        .invoke_handler(tauri::generate_handler![get_server, set_server])
        .setup(move |app| {
            let config = load_config(app.handle());
            let start = match config.server.as_deref().and_then(|s| Url::parse(s).ok()) {
                Some(u) => WebviewUrl::External(u),
                None => WebviewUrl::App("index.html".into()),
            };
            app.manage(AppState {
                config: Mutex::new(config),
            });
            build_window(app.handle(), "main", start, !hidden)?;
            build_tray(app)?;
            start_update_checks(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| {
            // крестик прячет окно в трей: Блокнот продолжает следить за обновлениями
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    let _ = window.hide();
                    api.prevent_close();
                    let app = window.app_handle();
                    let state = app.state::<AppState>();
                    let mut c = state.config.lock().unwrap();
                    if !c.tray_hint_shown {
                        c.tray_hint_shown = true;
                        save_config(app, &c);
                        notify(app, TRAY_HINT.0, TRAY_HINT.1);
                    }
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("Не удалось запустить Bloknot")
        .run(on_run_event);
}
