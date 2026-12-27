//! Plans, calendar rules and change triggers.
use super::*;

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Plan {
    pub review_last: bool,
    pub execute_peers: bool,
    /// Shared by contributors. The final reviewer keeps its PASS protocol.
    #[serde(
        skip_serializing_if = "Option::is_none",
        alias = "outputSchema",
        alias = "result_schema",
        alias = "resultSchema"
    )]
    pub output_schema: Option<serde_json::Value>,
    pub text: String,
    pub peers: Vec<String>,
    pub deliver: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Calendar {
    pub hour: u8,
    pub minute: u8,
    pub weekdays: bool,
    #[serde(default)]
    pub timezone: String,
    #[serde(default)]
    pub cron: String,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Watch {
    pub source: String,
    pub contains: String,
    pub digest: String,
    pub seen: Vec<String>,
    pub failures: u8,
    pub ready: bool,
}

/// A plan with its execution trigger and last known status.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Schedule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<Watch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar: Option<Calendar>,
    #[serde(default)]
    pub destination: String,
    pub id: String,
    pub plan: Plan,
    pub minutes: u32,
    pub next: u64,
    pub enabled: bool,
    pub last_room: String,
    pub status: String,
}

impl Schedule {
    /// Whether the plan runs on a calendar or at a fixed interval.
    pub fn repeats(&self) -> bool {
        self.calendar.is_some() || self.minutes > 0
    }
}

/// Common eligibility rules for manually resuming a schedule.
pub trait ScheduleRecovery {
    /// Whether a stopped schedule may run again on demand.
    fn can_run_now(&self) -> bool;
}

impl ScheduleRecovery for Schedule {
    fn can_run_now(&self) -> bool {
        !self.enabled
            && self.watch.is_none()
            && self.status != "执行中"
            && (self.repeats() || self.status != "已完成")
    }
}
