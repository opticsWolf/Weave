//! `weave-gpui [--connect HOST:PORT] [--session FILE]`
//!
//! Without `--connect`, a native document in this process (the native
//! kernels); with it, whatever Weave serves the control API there -- a
//! headless one (`python -m weave.control serve --tcp 127.0.0.1:7341`) or
//! a Qt canvas serving TCP. `--session` loads a saved session first.

use std::time::Duration;

use gpui_kit::{px, size, App, AppContext, Bounds, WindowBounds, WindowOptions};
use serde_json::json;
use weave_gpui::WeaveWindow;
use weave_view::{Client, LineClient, Local};

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut connect, mut session) = (None, None);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--connect" => connect = args.next(),
            "--session" => session = args.next(),
            "-h" | "--help" => {
                println!("weave-gpui [--connect HOST:PORT] [--session FILE]");
                return;
            }
            other => {
                eprintln!("weave-gpui: unknown argument {other:?}");
                std::process::exit(2);
            }
        }
    }
    let mut client: Box<dyn Client> = match connect {
        Some(addr) => Box::new(LineClient::connect(&addr).unwrap_or_else(|e| {
            eprintln!("weave-gpui: cannot connect to {addr}: {e}");
            std::process::exit(1)
        })),
        None => Box::new(Local::native()),
    };
    if let Some(path) = session {
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| {
            eprintln!("weave-gpui: cannot read {path}: {e}");
            std::process::exit(1)
        });
        if let Err(e) = client.call("session.load", json!({"text": text})) {
            eprintln!("weave-gpui: {path}: {e}");
            std::process::exit(1);
        }
    }
    let _ = client.call("events.subscribe", json!({"since": 0}));
    let window = WeaveWindow::open(client).unwrap_or_else(|e| {
        eprintln!("weave-gpui: {e}");
        std::process::exit(1)
    });
    gpui_kit::application().run(move |cx: &mut App| {
        gpui_kit::init(cx);
        let bounds = Bounds::centered(None, size(px(1280.0), px(800.0)), cx);
        // GPUI Kit's window: its Root holds the kit's overlays (dialogs,
        // notifications, menus) above the Weave window.
        gpui_kit::open_window(
            WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() },
            cx,
            move |_, cx| {
                cx.new(move |cx| {
                    window.start_polling(Duration::from_millis(50), cx);
                    window
                })
            },
        )
        .expect("a window");
        cx.activate(true);
    });
}
