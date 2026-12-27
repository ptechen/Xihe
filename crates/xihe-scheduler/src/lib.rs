//! Schedule state transitions. The host persists changes and controls task concurrency.
mod conditions;
pub use conditions::{ScheduleCondition, Source, WatchCondition};
use xihe_protocol::{Calendar, Schedule};
type Result<T> = std::result::Result<T, String>;

/// Find run times without changing the calendar.
pub trait CalendarTime {
    /// Next wall-clock run in the supplied zone, skipping missing local times.
    fn after_in(&self, time: u64, zone: &impl chrono::TimeZone) -> Option<u64>;
    /// Next run in the configured IANA zone or the host timezone, including cron rules.
    fn after(&self, time: u64) -> Result<u64>;
}

impl CalendarTime for Calendar {
    fn after_in(&self, time: u64, zone: &impl chrono::TimeZone) -> Option<u64> {
        use chrono::{Datelike, Days};
        let day = zone
            .timestamp_opt(time.try_into().ok()?, 0)
            .single()?
            .date_naive();
        for offset in 0..8 {
            let date = day.checked_add_days(Days::new(offset))?;
            if self.weekdays && date.weekday().number_from_monday() > 5 {
                continue;
            }
            let local = date.and_hms_opt(self.hour.into(), self.minute.into(), 0)?;
            // Skip missing wall times and run once on the first occurrence of a repeated hour.
            if let Some(next) = zone.from_local_datetime(&local).earliest()
                && next.timestamp() > time as i64
            {
                return Some(next.timestamp() as u64);
            }
        }
        None
    }

    fn after(&self, time: u64) -> Result<u64> {
        let zone = if self.timezone.trim().is_empty() {
            None
        } else {
            Some(
                self.timezone
                    .trim()
                    .parse::<chrono_tz::Tz>()
                    .map_err(|_| "时区无效，请使用 Asia/Shanghai 等 IANA 名称")?,
            )
        };
        if !self.cron.is_empty() {
            if self.cron.len() > 128 || self.cron.split_whitespace().count() != 5 {
                return Err("请填写五段 Cron 表达式".into());
            }
            let schedule = format!("0 {}", self.cron.trim())
                .parse::<cron::Schedule>()
                .map_err(|_| "Cron 表达式无效")?;
            let utc = chrono::DateTime::from_timestamp(time.try_into().map_err(|_| "时间超限")?, 0)
                .ok_or("时间超限")?;
            return match zone {
                Some(tz) => schedule
                    .after(&utc.with_timezone(&tz))
                    .next()
                    .map(|d| d.timestamp() as u64),
                None => schedule
                    .after(&utc.with_timezone(&chrono::Local))
                    .next()
                    .map(|d| d.timestamp() as u64),
            }
            .filter(|v| *v > time)
            .ok_or_else(|| "未找到下一次运行时间".into());
        }
        match zone {
            Some(tz) => self.after_in(time, &tz),
            None => self.after_in(time, &chrono::Local),
        }
        .ok_or_else(|| "计划时间无效".into())
    }
}

#[test]
fn calendar_uses_wall_time_and_skips_weekends() {
    use chrono::{TimeZone, Utc};
    let at = |d, h, m| {
        Utc.with_ymd_and_hms(2025, 1, d, h, m, 0)
            .unwrap()
            .timestamp() as u64
    };
    let mut rule = Calendar {
        hour: 9,
        minute: 30,
        weekdays: true,
        timezone: String::new(),
        cron: String::new(),
    };
    assert_eq!(rule.after_in(at(3, 9, 29), &Utc), Some(at(3, 9, 30)));
    assert_eq!(rule.after_in(at(3, 9, 30), &Utc), Some(at(6, 9, 30)));
    rule.weekdays = false;
    assert_eq!(rule.after_in(at(3, 10, 0), &Utc), Some(at(4, 9, 30)));
    rule.cron = "30 9 * * MON".into();
    rule.timezone = "Asia/Shanghai".into();
    assert_eq!(rule.after(at(3, 9, 30)).unwrap(), at(6, 1, 30));
    assert_eq!(rule.after(at(6, 1, 30)).unwrap(), at(13, 1, 30));
    rule.timezone = "Bad".into();
    assert!(rule.after(0).is_err());
    rule.minute = 60;
    assert_eq!(rule.after_in(at(3, 10, 0), &Utc), None);
}

/// Update a schedule as part of the transaction that starts a run.
pub trait ClaimSchedule {
    /// Advance to the next occurrence and associate the active conversation.
    fn claim(&mut self, room: &str, time: u64) -> Result<()>;
}

impl ClaimSchedule for Schedule {
    fn claim(&mut self, room: &str, time: u64) -> Result<()> {
        self.next = match &self.calendar {
            Some(rule) => rule.after(time)?,
            None => time
                .checked_add(60 * u64::from(self.minutes))
                .ok_or("时间超限")?,
        };
        self.enabled = self.repeats();
        if let Some(w) = &mut self.watch {
            w.ready = false;
        }
        self.last_room = room.into();
        self.status = "执行中".into();
        Ok(())
    }
}
