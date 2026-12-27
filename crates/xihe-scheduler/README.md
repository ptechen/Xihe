# xihe-scheduler

计算日历、五段 Cron 和条件触发的状态变化。时间戳以 Unix 秒计。留空时区会使用本机时区。

`WatchCondition` 处理来源和变化，`ClaimSchedule` 更新计划。宿主验证事件来源、控制并发，并将认领后的状态与新任务一起持久化。

```rust
use xihe_protocol::Calendar;
use xihe_scheduler::CalendarTime;

fn main() -> Result<(), String> {
    let daily = Calendar {
        hour: 9, minute: 30, weekdays: false, timezone: "UTC".into(), cron: String::new(),
    };
    assert_eq!(daily.after(0)?, 9 * 3600 + 30 * 60);
    Ok(())
}
```

在仓库根目录执行 `cargo test --locked -p xihe-scheduler`，同时验证单元测试与上述示例。
