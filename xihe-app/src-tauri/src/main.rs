// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> ExitCode {
    if let Some(code) = xihe_studio::run_task_worker_if_requested() {
        return code;
    }

    let mut args = std::env::args_os().skip(1);
    if let Some(mode) = args.next()
        && (mode == "--xihe-backup" || mode == "--xihe-restore")
    {
        let (Some(from), Some(to), None) = (args.next(), args.next(), args.next()) else {
            eprintln!("xihe-app --xihe-backup|--xihe-restore SOURCE NEW_DIRECTORY");
            return ExitCode::from(2);
        };
        if let Err(e) = xihe_app_lib::maintain(from.into(), to.into(), mode == "--xihe-restore") {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }
    xihe_app_lib::run();
    ExitCode::SUCCESS
}
