//! Big Star Editor for the desktop. It can run the host in its own process or connect to a remote one; the window is
//! the same `bigstar-ui-egui` frontend the browser build shows.
// A release build on Windows is a window program: without this, a console opens beside it.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod accent;
mod services;
mod sound;
#[cfg(test)]
mod tests;
#[cfg(target_os = "linux")]
mod toplevel_icon;

use std::path::PathBuf;

use bigstar_ui_egui::{BigStarApp, EMBEDDED_ROOT_KEY, Services};
use eframe::Renderer;
use services::NativeServices;

/// The setting that holds the renderer: `glow` once wgpu has failed on this computer, after which it is not tried again.
const RENDERER_KEY: &str = "renderer";

/// Frames drawn before a start on wgpu counts as one that went through.
const FRAMES_TO_START: u32 = 3;

struct Shell {
    app: BigStarApp,
    frames: u32,
    /// [`services::start_marker`], taken away once the first frames are drawn.
    marker: Option<PathBuf>,
}

impl eframe::App for Shell {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.app.ui(ui);
        if self.frames < FRAMES_TO_START {
            self.frames += 1;
        } else if let Some(marker) = self.marker.take() {
            let _ = std::fs::remove_file(marker);
        }
    }
}

fn main() -> eframe::Result {
    env_logger_init();
    // `bigstar <workspace>` opens the folder named on the command line the next time the connect screen shows.
    let root = std::env::args().nth(1);
    let renderer = renderer();
    let mut ran = run(renderer, root.as_deref());
    // A graphics driver wgpu cannot start on (an old one on Windows 10, say) may still run OpenGL.
    if let Err(eframe::Error::Wgpu(error)) = &ran {
        log::warn!("wgpu could not start, so OpenGL is used from now on: {error}");
        NativeServices::load().store(RENDERER_KEY, "glow");
        ran = run(Renderer::Glow, root.as_deref());
    }
    // The host is not wound down on the way out, so the ROM's folder, when it is mounted, would be left dead.
    bigstar_host::unmount_virtual_roms();
    if let Err(error) = &ran {
        show_error(error);
    }
    ran
}

/// wgpu, unless `BIGSTAR_RENDERER=glow` asks for OpenGL or wgpu has failed here before. A failure that takes the whole
/// process down, as a crash in the graphics driver does, leaves the start marker behind and counts as one.
fn renderer() -> Renderer {
    let services = NativeServices::load();
    if let Some(marker) = services::start_marker()
        && marker.exists()
    {
        log::warn!("the last start on wgpu did not get to draw, so OpenGL is used from now on");
        services.store(RENDERER_KEY, "glow");
        let _ = std::fs::remove_file(marker);
    }
    let chosen = std::env::var("BIGSTAR_RENDERER").ok().or_else(|| services.load(RENDERER_KEY));
    if chosen.as_deref() == Some("glow") { Renderer::Glow } else { Renderer::Wgpu }
}

fn run(renderer: Renderer, root: Option<&str>) -> eframe::Result {
    let services = NativeServices::load();
    if let Some(root) = root {
        services.store(EMBEDDED_ROOT_KEY, root);
    }
    let marker = if renderer == Renderer::Wgpu { mark_start() } else { None };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Big Star Editor")
            .with_app_id("bigstar")
            .with_icon(icon())
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([640.0, 400.0]),
        renderer,
        wgpu_options: wgpu_options(),
        ..Default::default()
    };
    let shell_marker = marker.clone();
    let ran = eframe::run_native(
        "Big Star Editor",
        options,
        Box::new(move |cc| {
            #[cfg(target_os = "linux")]
            if let Some(window) = cc.winit_window() {
                toplevel_icon::set(window, &icon());
            }
            services.wake(cc.egui_ctx.clone());
            Ok(Box::new(Shell { app: BigStarApp::new(Box::new(services)), frames: 0, marker: shell_marker }))
        }),
    );
    // An error that came back, rather than a crash, is dealt with by the caller.
    if let Some(marker) = marker {
        let _ = std::fs::remove_file(marker);
    }
    ran
}

/// On Windows, DX12 only, unless `WGPU_BACKEND` says otherwise; where it fails, `main` turns to glow. Asking for Vulkan
/// or OpenGL as well loads those drivers just to list their adapters, and some, such as Intel's Vulkan driver
/// igvk64.dll, crash the process doing it. eframe fills in the display handle itself.
fn wgpu_options() -> eframe::egui_wgpu::WgpuConfiguration {
    let mut setup = eframe::egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    if cfg!(windows) {
        setup.instance_descriptor.backends = eframe::wgpu::Backends::from_env().unwrap_or(eframe::wgpu::Backends::DX12);
    }
    eframe::egui_wgpu::WgpuConfiguration { wgpu_setup: setup.into(), ..Default::default() }
}

/// Writes the start marker, and says where, if it could.
fn mark_start() -> Option<PathBuf> {
    let marker = services::start_marker()?;
    marker.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&marker, b"")).ok()?;
    Some(marker)
}

/// A release build on Windows has no terminal to say why it stopped, so it says so in a dialog.
fn show_error(error: &eframe::Error) {
    let _ = rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Big Star Editor")
        .set_description(format!("Big Star Editor could not start.\n\n{error}\n\nUpdating the graphics driver may help."))
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

/// The window's icon. On Wayland winit drops it and the compositor looks for
/// the desktop entry named by the app id; `toplevel_icon` hands it over too.
fn icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../../../packaging/bigstar.png")).unwrap_or_default()
}

/// Where a log record goes: what the Output panel shows goes to the terminal the app was started from, its errors
/// and warnings on the error stream and the rest on the output stream, so it can be piped apart. Anything else is a
/// library's, shown from a warning up on the error stream. `None` is not shown.
fn stream_of(target: &str, level: log::Level) -> Option<bool> {
    let output = target == bigstar_ui_egui::OUTPUT_LOG;
    (output || level <= log::Level::Warn).then_some(output && level > log::Level::Warn)
}

/// On Windows a release build is a window program with no console: this joins the console of the terminal it was
/// started from, when there is one, and opens none of its own, so nothing shows when started from the desktop.
#[cfg(windows)]
#[allow(unsafe_code)]
fn attach_console() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process: u32) -> i32;
    }
    // The parent's console, or nothing: a failure leaves the streams closed, where writes are dropped.
    unsafe { AttachConsole(u32::MAX) };
}
#[cfg(not(windows))]
fn attach_console() {}

/// Logging goes to the terminal: there is no logger crate in the tree, so a minimal one. Without a terminal the
/// streams lead nowhere, or to the file they were sent to.
fn env_logger_init() {
    use std::io::Write;
    struct Terminal;
    impl log::Log for Terminal {
        fn enabled(&self, metadata: &log::Metadata) -> bool {
            stream_of(metadata.target(), metadata.level()).is_some()
        }
        fn log(&self, record: &log::Record) {
            // A closed stream is no reason to stop: `println!` would panic on one.
            match stream_of(record.target(), record.level()) {
                Some(true) => drop(writeln!(std::io::stdout(), "{}", record.args())),
                Some(false) => drop(writeln!(std::io::stderr(), "[{}] {}", record.level(), record.args())),
                None => {}
            }
        }
        fn flush(&self) {}
    }
    attach_console();
    static LOGGER: Terminal = Terminal;
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}
