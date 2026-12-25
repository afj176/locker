#![cfg_attr(windows, windows_subsystem = "windows")]

mod bridge;
mod tray;
use anyhow::{Context, Result};
use std::{borrow::Cow, fs, io::Cursor, sync::mpsc};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::{Icon, WindowBuilder},
};
use tray::Action;
use wry::{WebContext, WebViewBuilder, http::Response};

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

fn pixels() -> Option<(Vec<u8>, u32, u32)> {
    let mut decoder = png::Decoder::new(Cursor::new(include_bytes!("../ui/assets/peek.png")))
        .read_info()
        .ok()?;
    let mut rgba = vec![0; decoder.output_buffer_size()?];
    let frame = decoder.next_frame(&mut rgba).ok()?;
    Some((rgba, frame.width, frame.height))
}

fn main() {
    if let Err(error) = run() {
        rfd::MessageDialog::new()
            .set_title("Locker Desktop")
            .set_description(format!("{error:#}"))
            .set_level(rfd::MessageLevel::Error)
            .show();
    }
}

fn run() -> Result<()> {
    let dirs = directories::ProjectDirs::from("wiki", "Locker", "Locker Desktop")
        .context("Could not locate your local profile")?;
    let data = dirs.data_local_dir().to_owned();
    #[cfg(feature = "development")]
    let data = data.join("development");
    fs::create_dir_all(&data)?;
    let mut instance = if std::env::args_os().len() == 1 {
        let Some(owner) = tray::Instance::acquire(&data)? else {
            return Ok(());
        };
        Some(owner)
    } else {
        None
    };
    let mut bridge = bridge::Bridge::new(&data)?;
    let events = EventLoopBuilder::<Action>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title(if cfg!(feature = "development") {
            "Locker Desktop · Development"
        } else {
            "Locker Desktop"
        })
        .with_window_icon(pixels().and_then(|(rgba, w, h)| Icon::from_rgba(rgba, w, h).ok()))
        .with_inner_size(LogicalSize::new(1160., 812.))
        .with_min_inner_size(LogicalSize::new(800., 510.))
        .build(&events)?;

    // One worker serializes CLI operations so reads never race user edits here.
    let proxy = events.create_proxy();
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut next = std::time::Instant::now();
        loop {
            if std::time::Instant::now() >= next {
                bridge.maintain();
                next = std::time::Instant::now() + std::time::Duration::from_secs(60);
            }
            let raw =
                match rx.recv_timeout(next.saturating_duration_since(std::time::Instant::now())) {
                    Ok(raw) => raw,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(_) => break,
                };
            let reply = bridge.handle(&raw);
            if proxy.send_event(Action::Reply(reply)).is_err() {
                break;
            }
        }
    });

    let mut context = WebContext::new(Some(data.join("webview")));
    let quit = events.create_proxy();
    let builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_custom_protocol("locker".into(), |_, request| {
            let path = request.uri().path();
            let asset = asset(if path == "/" { "/index.html" } else { path });
            let (mime, body) = asset.unwrap_or(("text/plain", b"Missing resource"));
            Response::builder()
                .status(if asset.is_some() { 200 } else { 404 })
                .header("Content-Type", mime)
                .header("Cache-Control", "no-store")
                .header("X-Content-Type-Options", "nosniff")
                .body(Cow::Borrowed(body))
                .unwrap()
        })
        .with_url("locker://localhost/")
        .with_navigation_handler(|url| {
            matches!(
                url.as_str(),
                "locker://localhost/" | "http://locker.localhost/" | "https://locker.localhost/"
            )
        })
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
        .with_devtools(false)
        .with_ipc_handler(move |req| {
            if req.body() == "quit-desktop" {
                let _ = quit.send_event(Action::Quit);
            } else if req.body().len() <= 8192 {
                let _ = tx.send(req.into_body());
            }
        });
    #[cfg(target_os = "linux")]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        builder.build_gtk(window.default_vbox().context("No GTK container")?)?
    };
    #[cfg(not(target_os = "linux"))]
    let webview = builder.build(&window)?;
    let mut tray_icon = None;
    let notifier = events.create_proxy();
    events.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        if let Some(owner) = instance.as_mut() {
            if std::time::Instant::now() >= owner.next && owner.requested(&data) {
                tray::show(&window);
            }
            *flow = ControlFlow::WaitUntil(owner.next);
        }
        match event {
            Event::NewEvents(tao::event::StartCause::Init) => {
                tray_icon = tray::build(notifier.clone()).ok();
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if tray_icon.is_some() && tray::available() {
                    window.set_visible(false);
                } else {
                    window.set_minimized(true);
                }
            }
            Event::Reopen { .. } | Event::UserEvent(Action::Open) => tray::show(&window),
            Event::UserEvent(Action::Quit) => *flow = ControlFlow::Exit,
            Event::UserEvent(Action::Reply(message)) => {
                let _ = webview.evaluate_script(&format!("window.reply({message})"));
            }
            _ => {
                let _ = &window;
            }
        }
    })
}
