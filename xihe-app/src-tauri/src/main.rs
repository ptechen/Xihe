// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let mut args = std::env::args_os().skip(1);
    if let Some(mode) = args.next()
        && (mode == "--xihe-backup" || mode == "--xihe-restore")
    {
        let (Some(from), Some(to), None) = (args.next(), args.next(), args.next()) else {
            eprintln!("xihe-app --xihe-backup|--xihe-restore SOURCE NEW_DIRECTORY");
            std::process::exit(2)
        };
        if let Err(e) = xihe_app_lib::maintain(from.into(), to.into(), mode == "--xihe-restore") {
            eprintln!("{e}");
            std::process::exit(1)
        }
        return;
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--xihe-worker")
    {
        if xihe_ecs_agent::agent_tasks::run_task_worker().is_err() {
            std::process::exit(1);
        }
        return;
    }
    xihe_app_lib::run()
}
