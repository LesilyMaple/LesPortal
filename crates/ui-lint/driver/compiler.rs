//! This executable is linked to the exact compiler selected by rust-toolchain.toml.
//! Run the checks on the same HIR that is passed to codegen, including expansions.
#![feature(rustc_private)]
extern crate rustc_driver;
extern crate rustc_hir;
extern crate rustc_interface;
extern crate rustc_middle;
extern crate rustc_span;

mod ownership;
mod semantic;

use rustc_driver::{Callbacks, Compilation};
use rustc_interface::interface;
use rustc_middle::ty::TyCtxt;
use std::{env, process::ExitCode};

#[derive(Default)]
struct Audit {
    analyzed: bool,
}

impl Callbacks for Audit {
    fn after_analysis<'tcx>(&mut self, _: &interface::Compiler, tcx: TyCtxt<'tcx>) -> Compilation {
        semantic::audit(tcx);
        tcx.dcx().abort_if_errors();
        self.analyzed = true;
        Compilation::Continue
    }
}

fn main() -> ExitCode {
    let mut args: Vec<_> = env::args().skip(1).collect();
    if args == ["--lesportal-stdin-args"] {
        let Ok(input) = std::io::read_to_string(std::io::stdin().lock()) else {
            return ExitCode::FAILURE;
        };
        args = input.split('\0').map(str::to_owned).collect();
    }
    if args.is_empty() || args.iter().any(|a| a.starts_with('@')) {
        return ExitCode::FAILURE;
    }
    if !args
        .iter()
        .any(|a| a == "--sysroot" || a.starts_with("--sysroot="))
    {
        args.extend(["--sysroot".into(), env!("UI_SYSROOT").into()]);
    }
    rustc_driver::catch_with_exit_code(|| {
        let mut audit = Audit::default();
        rustc_driver::run_compiler(&args, &mut audit);
        if audit.analyzed {
            ExitCode::SUCCESS
        } else {
            eprintln!("error[UI015] 编译器未完成 UI 语义检查");
            ExitCode::FAILURE
        }
    })
}
