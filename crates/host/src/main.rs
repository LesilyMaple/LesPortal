#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod catalog;
mod cloud;
mod desktop;
mod host_update;
mod installation;
mod library;
mod library_ui;
mod main_style;
mod official;
mod performance;
mod platform_log;
mod plugin_process;
mod private_data;
mod session;
mod single_instance;
mod ui;
mod wheel_icons;

use std::cell::RefCell;
use std::env;
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;

use gpui_kit::{App, QuitMode, WindowOptions, prelude::*, px, size};
use lesportal_ui::pointer_display as launch_display;
use windows_sys::Win32::Foundation::HWND;

use installation::Edition;
use library::{Connection, LibraryService};
use library_ui::LibraryWindow;
use plugin_process::{PluginSupervisor, host_log};
use ui::{DevExample, MainWindow};

fn fast_title() -> &'static str {
    if installation::tracing_import() {
        "LesPortal Import Trace"
    } else {
        "LesPortal Fast"
    }
}

enum Launch {
    Development(DevExample),
    Platform(Connection),
}

fn window_handle<V: 'static>(
    opening: gpui_kit::Task<gpui_kit::Result<(gpui_kit::AnyWindowHandle, gpui_kit::Entity<V>)>>,
    cx: &App,
) -> gpui_kit::Task<gpui_kit::Result<gpui_kit::AnyWindowHandle>> {
    cx.spawn(async move |_| opening.await.map(|(handle, _)| handle))
}

fn main_window_options(background: bool, cx: &App) -> WindowOptions {
    WindowOptions {
        show: !background,
        focus: !background,
        window_min_size: Some(size(px(440.), px(320.))),
        ..lesportal_ui::pointer_window_options(
            size(px(1280.), px(860.)),
            lesportal_ui::PointerPlacement::MainWindow,
            cx,
        )
    }
}

fn place_main_window(hwnd: HWND) {
    use windows_sys::Win32::{
        Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
        },
        UI::HiDpi::GetDpiForWindow,
        UI::WindowsAndMessaging::{SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos},
    };

    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as _,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        host_log(format_args!(
            "event=main_window_placement_failed step=monitor_info error={}",
            io::Error::last_os_error()
        ));
        return;
    }

    // The Host is per-monitor DPI aware. Place its custom outer frame in device
    // pixels, including on monitors with a left or top taskbar.
    let work = info.rcWork;
    let available_width = work.right - work.left;
    let available_height = work.bottom - work.top;
    let fit = |requested, available| {
        if requested <= available {
            requested
        } else {
            available * 9 / 10
        }
    };
    let width = fit(2362, available_width);
    let height = fit(1460, available_height);
    // Retain the previous physical fallback only if the window has no DPI yet.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let (width, height) = if dpi == 0 {
        (width, height)
    } else {
        let device_px = |dip: i32| (dip * dpi as i32 + 48) / 96;
        (
            fit(device_px(1280), available_width),
            fit(device_px(860), available_height),
        )
    };
    if unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            work.left + (available_width - width) / 2,
            work.top + (available_height - height) / 2,
            width,
            height,
            SWP_NOACTIVATE | SWP_NOZORDER,
        )
    } == 0
    {
        host_log(format_args!(
            "event=main_window_placement_failed step=position error={}",
            io::Error::last_os_error()
        ));
    }
}

pub(crate) fn background_start() -> bool {
    let mut args = env::args_os().skip(1);
    args.next().is_some_and(|arg| arg == "--background") && args.next().is_none()
}

fn development_path() -> io::Result<Option<PathBuf>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => Ok(None),
        [flag, path] if flag == "--dev-plugin" && !path.is_empty() => Ok(Some(PathBuf::from(path))),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "用法：LesPortal.exe [--background | --dev-plugin <本地示例.exe 路径>]",
        )),
    }
}

fn run() -> io::Result<()> {
    let background = background_start();
    let development = if background {
        // The daily installer checks support before restarting a specific binary.
        std::hint::black_box(b"LesPortal.Host.Background.v1");
        None
    } else {
        development_path()?
    };
    let show_error = |error: &io::Error| {
        if env::var_os("LESPORTAL_UPDATE_HEALTH").is_some() {
            return;
        }
        lesportal_ui::show_startup_error(&format!(
            lesportal_ui::zh!("host.instance.startupError"),
            error
        ));
    };
    let report_startup = |error: &io::Error| {
        if !background {
            show_error(error);
        }
    };
    let original = installation::edition().inspect_err(report_startup)?;
    let edition = if development.is_some() && original == Edition::DebugPortable {
        Edition::Portable
    } else {
        original
    };
    let debug = edition == Edition::DebugPortable;
    let Some(primary) =
        single_instance::acquire_or_activate(edition).inspect_err(report_startup)?
    else {
        return Ok(());
    };
    let platform = development.is_none() && !debug;
    if platform && host_update::interrupted().inspect_err(report_startup)? {
        return Ok(());
    }
    let installation = if background {
        // Leave any interactive profile recovery to the next ordinary launch.
        installation::current()?
    } else {
        let Some(installation) = installation::startup().inspect_err(show_error)? else {
            return Ok(());
        };
        installation
    };
    if platform {
        host_update::guard_profile(installation).inspect_err(report_startup)?;
    }
    let profile_guards = installation::switchable()
        .then(|| catalog::pin_installed_profile(&installation.profile))
        .transpose()
        .inspect_err(report_startup)?;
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
                    installation.profile.clone(),
                    installation.directory.join("plugin-updates"),
                )?
            } else {
                LibraryService::open(installation.profile.clone())?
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
            let options = main_window_options(background, cx);
            let needs_placement = options.display_id.is_none();
            let opening = match launch {
                Launch::Development(example) => window_handle(
                    lesportal_ui::open_window(
                        "LesPortal 开发模式",
                        options,
                        cx,
                        move |window, cx| {
                            main_style::install(window, cx);
                            cx.new(|cx| MainWindow::new(Some(example), window, cx))
                        },
                    ),
                    cx,
                ),
                Launch::Platform(connection) => {
                    let title = if installation::is_fast() {
                        fast_title()
                    } else if debug {
                        "LesPortal Debug"
                    } else {
                        "LesPortal"
                    };
                    window_handle(
                        lesportal_ui::open_window_with_caption(
                            title,
                            options,
                            cx,
                            LibraryWindow::caption,
                            move |window, cx| {
                                main_style::install(window, cx);
                                cx.new(|cx| LibraryWindow::new(connection, title, window, cx))
                            },
                        ),
                        cx,
                    )
                }
            };
            cx.spawn(async move |cx| {
                let opened = opening.await;
                cx.update(|cx| {
                    let opened = opened.and_then(|handle| {
                        let hwnd = handle.update(cx, |_, window, _| {
                            single_instance::attach(window, activation_message)
                        })??;
                        // Only a failed display lookup needs the native fallback.
                        // WM_SIZE must run outside GPUI's window borrow.
                        if needs_placement {
                            cx.foreground_executor()
                                .spawn(async move {
                                    if single_instance::is_main_window(hwnd, activation_message) {
                                        place_main_window(hwnd);
                                    }
                                })
                                .detach();
                        }
                        Ok(())
                    });
                    match opened {
                        Ok(_) => {
                            host_update::health(true);
                            if !background {
                                cx.activate(true);
                            }
                        }
                        Err(error) => {
                            *startup_error.borrow_mut() =
                                Some(io::Error::other(format!("创建主窗口失败：{error:#}")));
                            cx.quit();
                        }
                    }
                });
            })
            .detach();
        });
    });
    host_update::stop();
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
    if let Some(error) = window_error.take() {
        return Err(error);
    }
    drop(profile_guards);
    if platform && !desktop::system_ending() {
        // Hold the original single-instance mutex until all profile handles
        // have been released and any data copy is committed.
        let restart = match installation::finish_switch() {
            Ok(true) => true,
            Ok(false) => match host_update::finish(installation) {
                Ok(_) => false,
                Err(error) => {
                    show_error(&io::Error::other(format!(
                        "无法启动更新程序，请手动更新。{error}"
                    )));
                    true
                }
            },
            Err(error) => {
                show_error(&io::Error::other(format!(
                    "未能切换数据目录，继续使用原目录。{error}"
                )));
                true
            }
        };
        if restart {
            drop(primary);
            std::process::Command::new(env::current_exe()?)
                .current_dir(&installation.directory)
                .env_remove("LESPORTAL_UPDATE_HEALTH")
                .spawn()
                .inspect_err(show_error)?;
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    performance::start();
    if let Err(error) = installation::init_runtime() {
        host_log(format_args!(
            "event=runtime_environment_failed error={error}"
        ));
        if env::args_os().len() == 1 {
            lesportal_ui::show_startup_error(&format!(
                lesportal_ui::zh!("host.instance.startupError"),
                error
            ));
        }
        return ExitCode::FAILURE;
    }
    if let Some(result) = desktop::wheel_helper() {
        return result;
    }
    if let Some(result) = host_update::command() {
        return result;
    }
    if let Some(result) = official::verify_command(env::args_os().skip(1)) {
        return result;
    }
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
