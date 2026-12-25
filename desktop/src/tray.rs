use anyhow::Result;
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};
use tao::{event_loop::EventLoopProxy, window::Window};
use tray_icon::{
    MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};

pub enum Action {
    Reply(String),
    Open,
    Quit,
}

pub fn build(proxy: EventLoopProxy<Action>) -> Result<TrayIcon> {
    let (rgba, width, height) =
        super::pixels().ok_or_else(|| anyhow::anyhow!("Invalid tray icon"))?;
    let menu = Menu::new();
    menu.append(&MenuItem::with_id("open", "Open Locker", true, None))?;
    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&MenuItem::with_id("quit", "Quit Locker", true, None))?;
    let tray = TrayIconBuilder::new()
        .with_tooltip("Locker Desktop")
        .with_icon(tray_icon::Icon::from_rgba(rgba, width, height)?)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(cfg!(target_os = "macos"))
        .build()?;
    let click = proxy.clone();
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
        let action = match e.id.as_ref() {
            "open" => Action::Open,
            "quit" => Action::Quit,
            _ => return,
        };
        let _ = proxy.send_event(action);
    })));
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        if !cfg!(target_os = "macos")
            && matches!(
                e,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            )
        {
            let _ = click.send_event(Action::Open);
        }
    }));
    Ok(tray)
}

#[cfg(target_os = "linux")]
pub fn available() -> bool {
    use gtk::{gio, glib::variant::ToVariant};
    // A session bus alone doesn't mean the shell displays status icons.
    gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>)
        .and_then(|bus| {
            bus.call_sync(
                Some("org.kde.StatusNotifierWatcher"),
                "/StatusNotifierWatcher",
                "org.freedesktop.DBus.Properties",
                "Get",
                Some(
                    &(
                        "org.kde.StatusNotifierWatcher",
                        "IsStatusNotifierHostRegistered",
                    )
                        .to_variant(),
                ),
                None,
                gio::DBusCallFlags::NO_AUTO_START,
                350,
                None::<&gio::Cancellable>,
            )
        })
        .is_ok_and(|v| v.child_value(0).as_variant().and_then(|v| v.get::<bool>()) == Some(true))
}

#[cfg(not(target_os = "linux"))]
pub fn available() -> bool {
    true
}

pub fn show(window: &Window) {
    window.set_visible(true);
    window.set_minimized(false);
    window.set_focus();
}

// Relaunch from a shortcut raises the resident window, including after Explorer
// restarts. A locked file is the only signal. No local network port or commands.
pub struct Instance {
    _signal: fs::File,
    pub next: Instant,
}
impl Instance {
    pub fn acquire(dir: &Path) -> Result<Option<Self>> {
        let path = dir.join("desktop-instance");
        let signal = fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        match signal.try_lock() {
            Ok(()) => {
                signal.set_len(0)?;
                Ok(Some(Self {
                    _signal: signal,
                    next: Instant::now(),
                }))
            }
            Err(fs::TryLockError::WouldBlock) => {
                // Windows file locks prohibit writing from another process.
                fs::write(dir.join("show-window"), b"")?;
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }
    pub fn requested(&mut self, dir: &Path) -> bool {
        self.next = Instant::now() + Duration::from_secs(1);
        fs::remove_file(dir.join("show-window")).is_ok()
    }
}
