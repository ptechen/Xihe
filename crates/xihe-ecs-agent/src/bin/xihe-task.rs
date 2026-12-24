//! Headless entry for the shared task worker.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    xihe_ecs_agent::agent_tasks::run_task_worker()
}
