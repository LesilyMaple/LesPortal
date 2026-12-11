#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod catalog;
mod desktop;
mod library;
mod library_ui;
mod main_style;
mod platform_log;
mod plugin_process;
mod portable;
mod private_data;
mod session;
mod single_instance;
mod ui;

use std::cell::RefCell;
use std::env;
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;

use gpui_kit::{
    App, Bounds, DisplayId, QuitMode, WindowBounds, WindowOptions, prelude::*, px, size,
};

use library::{Connection, LibraryService};
use library_ui::LibraryWindow;
use plugin_process::{PluginSupervisor, host_log};
use ui::{DevExample, MainWindow};

enum Launch {
    Development(DevExample),
    Platform(Connection),
}

#[cfg(windows)]
fn launch_display() -> Option<DisplayId> {
    use windows_sys::Win32::{
        Foundation::POINT,
        Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint},
        UI::WindowsAndMessaging::GetCursorPos,
    };

    let mut cursor = POINT::default();
    if unsafe { GetCursorPos(&mut cursor) } == 0 {
        return None;
    }
    let monitor = unsafe { MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST) };
    // GPUI's Windows backend identifies displays by their HMONITOR.
    (!monitor.is_null()).then(|| DisplayId::from(monitor as usize as u64))
}

#[cfg(not(windows))]
fn launch_display() -> Option<DisplayId> {
    None
}

fn main_window_options(cx: &App) -> WindowOptions {
    let preferred = size(px(1080.), px(720.));
    let display = launch_display()
        .and_then(|id| cx.find_display(id))
        .or_else(|| cx.primary_display());
    let bounds = display.as_ref().map_or_else(
        || WindowBounds::centered(preferred, cx),
        |display| {
            let work = display.visible_bounds();
            let limit = size(work.size.width * 0.9, work.size.height * 0.9);
            let center = work.center();
            // GPUI's Windows backend forwards the origin to WINDOWPLACEMENT. Its
            // coordinates exclude the top/left taskbar offset for normal windows.
            #[cfg(windows)]
            let center = center - (work.origin - display.bounds().origin);
            WindowBounds::Windowed(Bounds::centered_at(center, preferred.min(&limit)))
        },
    );

    WindowOptions {
        display_id: display.map(|display| display.id()),
        window_bounds: Some(bounds),
        window_min_size: Some(size(px(440.), px(320.))),
        ..Default::default()
    }
}

fn development_path() -> io::Result<Option<PathBuf>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => Ok(None),
        [flag, path] if flag == "--dev-plugin" && !path.is_empty() => Ok(Some(PathBuf::from(path))),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "用法：lesportal-host.exe [--dev-plugin <本地示例.exe 路径>]",
        )),
    }
}

fn run() -> io::Result<()> {
    let development = development_path()?;
    let portable = portable::Portable::current()?;
    let debug = development.is_none() && portable.debug;
    let Some(primary) = single_instance::acquire_or_activate(debug).inspect_err(|error| {
        lesportal_ui::show_startup_error(&format!(
            lesportal_ui::zh!("host.instance.startupError"),
            error
        ));
    })?
    else {
        return Ok(());
    };
    let activation_message = primary.activation_message;
    let (supervisor, library, launch) = match development {
        Some(path) => {
            let supervisor = PluginSupervisor::new()?;
            let example = DevExample {
                path,
                control: supervisor.control(),
            };
            (Some(supervisor), None, Launch::Development(example))
        }
        None => {
            let (library, connection) = if debug {
                LibraryService::open_debug(
                    portable.profile(),
                    portable.directory.join("plugin-updates"),
                )?
            } else {
                LibraryService::open(portable.profile())?
            };
            (None, Some(library), Launch::Platform(connection))
        }
    };
    let mode = if supervisor.is_some() {
        "development"
    } else if debug {
        "debug-portable"
    } else {
        "platform"
    };
    host_log(format_args!("event=host_started mode={mode}"));

    let window_error = Rc::new(RefCell::new(None));
    let startup_error = Rc::clone(&window_error);
    let (writes, worker) = library_ui::feedback::AppearanceWrites::start();
    let settings = writes.clone();
    let app = gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed);
    app.run(move |cx: &mut App| {
        gpui_kit::init(cx);
        gpui_kit::component::set_locale("zh-CN");
        library_ui::feedback::init_theme(settings, cx, move |cx| {
            let options = main_window_options(cx);
            let opened = match launch {
                Launch::Development(example) => lesportal_ui::open_window(
                    "LesPortal 开发模式",
                    options,
                    cx,
                    |window, cx| cx.new(|cx| MainWindow::new(Some(example), window, cx)),
                )
                .map(|(handle, _)| handle),
                Launch::Platform(connection) => {
                    let title = if debug {
                        "LesPortal Debug"
                    } else {
                        "LesPortal"
                    };
                    lesportal_ui::open_window(title, options, cx, |window, cx| {
                        cx.new(|cx| LibraryWindow::new(connection, title, window, cx))
                    })
                    .map(|(handle, _)| handle)
                }
            }
            .and_then(|handle| {
                Ok(handle.update(cx, |_, window, _| {
                    single_instance::attach(window, activation_message)
                })??)
            });
            match opened {
                Ok(_) => cx.activate(true),
                Err(error) => {
                    *startup_error.borrow_mut() =
                        Some(io::Error::other(format!("创建主窗口失败：{error:#}")));
                    cx.quit();
                }
            }
        });
    });
    writes.close();
    // GPUI 的 Windows 消息循环已经返回，进程回收不会阻塞窗口输入。
    if let Some(supervisor) = supervisor {
        supervisor.shutdown()?;
    }
    if let Some(library) = library {
        library.shutdown()?;
    }
    if let Some(worker) = worker {
        if desktop::system_ending() && !worker.is_finished() {
            host_log(format_args!("event=appearance_save_interrupted_by_logoff"));
        } else if worker.join().is_err() {
            host_log(format_args!("event=appearance_worker_stopped"));
        }
    }
    match window_error.take() {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn main() -> ExitCode {
    if let Some(result) = catalog::portable::prepare_command(env::args_os().skip(1)) {
        return result;
    }
    match run() {
        Ok(()) => {
            host_log(format_args!("event=host_exited exit_code=0"));
            ExitCode::SUCCESS
        }
        Err(error) => {
            host_log(format_args!("event=host_exited exit_code=1 error={error}"));
            ExitCode::FAILURE
        }
    }
}
