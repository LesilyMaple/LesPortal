#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod catalog;
mod desktop;
mod library;
mod library_ui;
mod plugin_process;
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

use gpui_kit::{App, QuitMode, WindowBounds, WindowOptions, prelude::*, px, size};

use library::{Connection, LibraryService};
use library_ui::LibraryWindow;
use plugin_process::{PluginSupervisor, host_log};
use ui::{DevExample, MainWindow};

enum Launch {
    Development(DevExample),
    Platform(Connection),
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
    let Some(primary) = single_instance::acquire_or_activate().inspect_err(|error| {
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
            let exe = env::current_exe()?;
            let root = exe
                .parent()
                .ok_or_else(|| io::Error::other("找不到便携目录"))?;
            let (library, connection) = LibraryService::open(root.to_owned())?;
            (None, Some(library), Launch::Platform(connection))
        }
    };
    let mode = if supervisor.is_some() {
        "development"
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
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(size(px(800.), px(600.)), cx)),
                window_min_size: Some(size(px(440.), px(320.))),
                ..Default::default()
            };
            let opened = match launch {
                Launch::Development(example) => lesportal_ui::open_window(
                    "LesPortal 开发模式",
                    options,
                    cx,
                    |window, cx| cx.new(|cx| MainWindow::new(Some(example), window, cx)),
                )
                .map(|(handle, _)| handle),
                Launch::Platform(connection) => {
                    lesportal_ui::open_window("LesPortal", options, cx, |window, cx| {
                        cx.new(|cx| LibraryWindow::new(connection, window, cx))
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
