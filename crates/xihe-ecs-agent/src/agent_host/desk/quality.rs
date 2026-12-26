//! Local grading and conservative adjustment of workflow suggestions.
use super::*;

/// The same deliverable is graded, shown to the user and supplied to dependent tasks.
pub trait TaskOutput {
    /// Prefer a nonblank artifact, preserving whitespace in the selected text.
    fn task_output(&self) -> Option<&str>;
}

impl TaskOutput for Value {
    fn task_output(&self) -> Option<&str> {
        self["artifact"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| self["answer"].as_str())
    }
}

/// A private reference used by the host. Never serialized into worker input.
pub struct Expected {
    pub(super) mode: String,
    pub(super) answer: String,
}

impl Expected {
    /// Exact text, all nonempty lines as substrings, or structural JSON equality.
    pub fn new(mode: &str, answer: &str) -> Result<Self> {
        let answer = answer.trim();
        if answer.is_empty()
            || answer.len() > 4096
            || !matches!(mode, "exact" | "contains" | "json")
            || (mode == "json" && serde_json::from_str::<Value>(answer).is_err())
        {
            return Err("invalid reference".into());
        }
        Ok(Self {
            mode: mode.into(),
            answer: answer.into(),
        })
    }

    /// Compare the actual deliverable, without making a second model request.
    pub fn passes(&self, actual: &str) -> bool {
        match self.mode.as_str() {
            "exact" => actual.trim() == self.answer,
            "contains" => self
                .answer
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .all(|s| actual.contains(s)),
            "json" => {
                matches!((serde_json::from_str::<Value>(&self.answer),serde_json::from_str::<Value>(actual)),(Ok(a),Ok(b)) if a==b)
            }
            _ => false,
        }
    }
}

pub(super) fn grade(db: &Connection, key: &str, message: &mut Value) -> Result<()> {
    let check: Option<(String, String, bool)> = db
        .query_row(
            "SELECT mode,answer,paused FROM quality WHERE task=?",
            [key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    if let Some((mode, answer, paused)) = check {
        if paused {
            message["suggestions_paused"] = json!(true)
        }
        if !mode.is_empty() {
            let expected = Expected::new(&mode, &answer)?;
            let output = message.task_output().unwrap_or("");
            message["check"] = json!({"rule":mode,"passed":expected.passes(output)});
        }
    }
    Ok(())
}

impl Host {
    // Same provider, profile fingerprint and authority boundary as the actual training input.
    pub(super) fn pause_suggestions(&self, scope: &str, channel: &str) -> Result<bool> {
        if self.connection.is_none() {
            return Ok(false);
        }
        let recent = self
            .db
            .prepare(
                "SELECT state='accepted',json_type(detail,'$.advice')='object'
            FROM training JOIN tasks ON tasks.id=training.task WHERE scope=?1
            AND (channel=?2 OR (channel NOT LIKE 'remote/%' AND ?2 NOT LIKE 'remote/%'))
            ORDER BY seq DESC LIMIT 8",
            )?
            .query_map([scope, channel], |r| {
                Ok((
                    r.get::<_, bool>(0)?,
                    r.get::<_, Option<bool>>(1)?.unwrap_or_default(),
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(needs_recovery(&recent))
    }
}

fn needs_recovery(recent: &[(bool, bool)]) -> bool {
    recent
        .iter()
        .filter(|&&(pass, guided)| guided && !pass)
        .count()
        >= 2
        && recent.iter().take_while(|(pass, _)| *pass).count() < 4
}

#[derive(Default, Serialize)]
struct Stats {
    reviewed: u64,
    accepted: u64,
    tokens: u64,
    checked: u64,
    matched: u64,
    paused: u64,
}

impl Desk {
    /// Aggregate on demand, independently of the task list display limit.
    /// Return no questions, answers, credentials or channel identifiers.
    pub fn growth(&self) -> Result<Value> {
        let host = self.lock()?;
        let mut groups = [Stats::default(), Stats::default()];
        let mut windows = [Stats::default(), Stats::default()];
        let mut query=host.db.prepare("SELECT state='accepted',coalesce(json_type(detail,'$.advice')='object',0),
            coalesce(json_extract(detail,'$.spend.input_tokens'),0),coalesce(json_extract(detail,'$.spend.output_tokens'),0),
            json_extract(detail,'$.check.passed'),coalesce(json_extract(detail,'$.suggestions_paused'),0)
            FROM tasks LEFT JOIN decisions d ON d.task=tasks.id AND d.action IN ('accept','reject')
            WHERE state IN ('accepted','rejected') ORDER BY ifnull(d.at,created) DESC, d.rowid DESC, tasks.rowid DESC")?;
        let mut rows = query.query([])?;
        let mut reviewed = 0;
        while let Some(r) = rows.next()? {
            let guided: bool = r.get(1)?;
            let check: Option<bool> = r.get(4)?;
            let window = windows.get_mut(reviewed / 20);
            for g in std::iter::once(&mut groups[usize::from(guided)]).chain(window) {
                g.reviewed += 1;
                g.accepted += r.get::<_, u64>(0)?;
                g.tokens = g.tokens.saturating_add(r.get(2)?).saturating_add(r.get(3)?);
                g.checked += u64::from(check.is_some());
                g.matched += u64::from(check == Some(true));
                g.paused += r.get::<_, u64>(5)?;
            }
            reviewed += 1;
        }
        let unresolved: u64 = host.db.query_row(
            "SELECT count(*) FROM tasks WHERE state IN ('interrupted','blocked','suspended')",
            [],
            |r| r.get(0),
        )?;
        Ok(json!({"groups":groups,"windows":windows,"unresolved":unresolved}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compares_only_supplied_references() {
        assert!(
            Expected::new("contains", "one\ntwo")
                .unwrap()
                .passes("two and one")
        );
        assert!(
            !Expected::new("contains", "one\ntwo")
                .unwrap()
                .passes("only one")
        );
        assert!(
            Expected::new("json", r#"{"b":2,"a":1}"#)
                .unwrap()
                .passes(r#"{"a":1, "b":2}"#)
        );
        assert!(Expected::new("json", "abc").is_err());
        assert!(!Expected::new("exact", "a").unwrap().passes("ab"));
    }
    #[test]
    fn two_guided_setbacks_need_four_clean_samples() {
        let loss = (false, true);
        let ok = (true, false);
        assert!(!needs_recovery(&[loss, (false, false)]));
        assert!(needs_recovery(&[ok, ok, ok, loss, ok, loss]));
        assert!(!needs_recovery(&[ok, ok, ok, ok, loss, ok, loss]));
    }
}

#[test]
fn recovery_removes_only_finished_references() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(include_str!("schema.sql"))?;
    db.execute_batch(
        "
        INSERT INTO tasks VALUES ('started',0,'web','','running','{}',0),
          ('parked',0,'web','','review','{}',0), ('queued',0,'web','','waiting','{}',0),
          ('previous',0,'web','','blocked','{}',0);
        INSERT INTO inputs(task,checkpoint) VALUES('parked','{}');
        INSERT INTO quality SELECT id,'exact','private',0 FROM tasks;",
    )?;
    db.execute_batch(include_str!("schema.sql"))?;
    let retained = db
        .prepare("SELECT task FROM quality ORDER BY task")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(retained, ["parked", "queued"]);
    let status: String = db.query_row("SELECT state FROM tasks WHERE id='started'", [], |row| {
        row.get(0)
    })?;
    assert_eq!(status, "interrupted");
    Ok(())
}
