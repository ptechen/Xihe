// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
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
