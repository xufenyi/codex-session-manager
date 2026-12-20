#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod input;
mod ui;

use gpui::{
    App, AppContext, Bounds, QuitMode, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};

const APP_ID: &str = "io.github.codex_session_manager";
const APP_NAME: &str = "Codex Session Manager";

fn main() {
    let directory = std::env::args_os().nth(1).map(std::path::PathBuf::from);
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            cx.set_app_identity(APP_ID, APP_NAME);
            set_platform_icon();
            input::bind_keys(cx);
            let bounds = Bounds::centered(None, size(px(1184.), px(782.)), cx);
            let window = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(880.), px(580.))),
                    titlebar: Some(TitlebarOptions {
                        title: Some(APP_NAME.into()),
                        ..Default::default()
                    }),
                    app_id: Some(APP_ID.into()),
                    ..Default::default()
                },
                move |_window, cx| {
                    #[cfg(target_os = "linux")]
                    if let Err(error) = set_x11_icon(_window) {
                        eprintln!("Could not set the X11 window icon: {error:#}");
                    }
                    cx.new(|cx| ui::Manager::new(directory, cx))
                },
            );
            cx.spawn(async move |cx| {
                let result = window.await;
                cx.update(|cx| match result {
                    Ok(_) => cx.activate(true),
                    Err(error) => {
                        eprintln!("Could not open the Codex Session Manager window: {error:#}");
                        cx.quit();
                    }
                });
            })
            .detach();
        });
}

#[cfg(target_os = "macos")]
fn set_platform_icon() {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    if let Some(main) = MainThreadMarker::new() {
        let app = NSApplication::sharedApplication(main);
        let bytes = NSData::with_bytes(include_bytes!("../assets/icon.png"));
        if let Some(image) = NSImage::initWithData(NSImage::alloc(), &bytes) {
            // Called with the main-thread marker and an AppKit-owned image for this process.
            unsafe { app.setApplicationIconImage(Some(&image)) };
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn set_platform_icon() {}

#[cfg(target_os = "linux")]
fn set_x11_icon(window: &gpui::Window) -> anyhow::Result<()> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use x11rb::{
        protocol::xproto::{AtomEnum, ConnectionExt, PropMode},
        wrapper::ConnectionExt as _,
    };

    // Call the trait explicitly: gpui::Window's inherent window_handle()
    // returns gpui's own AnyWindowHandle, not a raw window handle. HandleError
    // only implements std::error::Error with raw-window-handle's "std"
    // feature, so convert it to anyhow manually.
    let handle = HasWindowHandle::window_handle(window)
        .map_err(|error| anyhow::anyhow!("Could not get the X11 window handle: {error}"))?;
    let xid = match handle.as_raw() {
        RawWindowHandle::Xcb(handle) => handle.window.get(),
        RawWindowHandle::Xlib(handle) => handle.window as u32,
        // Wayland shells associate the app ID with the installed desktop entry.
        _ => return Ok(()),
    };
    let (connection, _) = x11rb::connect(None)?;
    let atom = connection
        .intern_atom(false, b"_NET_WM_ICON")?
        .reply()?
        .atom;
    let icon = image::load_from_memory(include_bytes!("../assets/icon.png"))?.into_rgba8();
    let square = icon.width().max(icon.height());
    let mut base = image::RgbaImage::new(square, square);
    image::imageops::overlay(
        &mut base,
        &icon,
        ((square - icon.width()) / 2).into(),
        ((square - icon.height()) / 2).into(),
    );
    let mut data = Vec::new();
    for size in [16, 32, 48, 64, 128] {
        let image =
            image::imageops::resize(&base, size, size, image::imageops::FilterType::Lanczos3);
        data.extend([size, size]);
        data.extend(image.pixels().map(|pixel| {
            let [r, g, b, a] = pixel.0;
            u32::from_be_bytes([a, r, g, b])
        }));
    }
    connection
        .change_property32(PropMode::REPLACE, xid, atom, AtomEnum::CARDINAL, &data)?
        .check()?;
    Ok(())
}
