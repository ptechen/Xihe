use super::*;
use crate::Record;

fn encode(index: usize, value: &Value) -> Result<Value> {
    let mut detail = value.as_object().ok_or(Error::Corrupt)?.clone();
    let mut take = |key: &str| {
        detail
            .remove(key)
            .and_then(|v| v.as_str().map(str::to_owned))
            .ok_or(Error::Corrupt)
    };
    let model = take("model")?;
    let question = take("question")?;
    let answer = take("answer")?;
    let folded = format!("{}\0{}", question.to_lowercase(), answer.to_lowercase());
    let skills = detail.get("skill_uses").map(|uses| {
        json!({
            "skill_uses":uses,"skill_review":detail.get("skill_review"),
            "error":detail.get("error"),"model":model
        })
        .to_string()
    });
    Ok(json!([
        index,
        model,
        question,
        answer,
        folded,
        Value::Object(detail).to_string(),
        skills
    ]))
}

fn decode(r: &Record) -> Result<Value> {
    let mut value = parse(r.get(5)?)?;
    let detail = value.as_object_mut().ok_or(Error::Corrupt)?;
    for (idx, key) in ["model", "question", "answer"].iter().enumerate() {
        detail.insert(key.to_string(), Value::String(r.get(idx + 2)?));
    }
    Ok(value)
}

impl LibraryStore {
    pub(super) fn save_room(&self, change: &RoomChange<'_>) -> Result<usize> {
        let id = change.id;
        let mut count = match (self.counts.get(id), &change.header) {
            (Some(n), None) => *n,
            (None, Some(h)) if !id.is_empty() => {
                self.db.write(
                    "INSERT INTO rooms(id,agent,title,folded,task) VALUES(?,?,?,?,?)",
                    &params![
                        id,
                        h.agent,
                        h.title,
                        h.title.to_lowercase(),
                        h.task.as_ref().map(Value::to_string)
                    ],
                )?;
                0
            }
            _ => return Err(Error::Conflict),
        };
        let before = count;
        let mut last = None;
        for batch in change.turns.chunks(128) {
            let mut records = Vec::new();
            for (index, turn) in batch {
                if *index > count || last.is_some_and(|v| v >= *index) {
                    return Err(Error::Conflict);
                }
                if *index == count {
                    count += 1;
                }
                last = Some(*index);
                records.push(encode(*index, turn)?);
            }
            self.db.write(
                "INSERT INTO turns
                SELECT ?,value->>0,value->>1,value->>2,value->>3,value->>4,value->>5,value->>6
                FROM json_each(?) WHERE true
                ON CONFLICT(room_id,turn_index) DO UPDATE SET model=excluded.model,
                question=excluded.question,answer=excluded.answer,folded=excluded.folded,
                detail=excluded.detail,skills=excluded.skills",
                &params![id, Value::Array(records).to_string()],
            )?;
        }
        if before != count
            && self.db.write(
                "UPDATE rooms SET turn_count=? WHERE id=? AND turn_count=?",
                &params![count, id, before],
            )? != 1
        {
            return Err(Error::Conflict);
        }
        Ok(count)
    }

    /// Room metadata in display order, including the last turn's time and mode.
    pub fn summaries(&self) -> Result<Vec<Value>> {
        let rows = self.db.read(
            "SELECT r.id,r.agent,r.title,r.task,json_extract(t.detail,'$.sent_at'),
                    json_extract(t.detail,'$.mode')
             FROM rooms r LEFT JOIN turns t ON t.room_id=r.id AND t.turn_index=r.turn_count-1
             ORDER BY r.seq DESC",
            &[],
        )?;
        rows.iter()
            .map(|r| {
                let task = r.get::<Option<String>>(3)?.map(parse).transpose()?;
                Ok(json!({
                    "id": r.get::<String>(0)?,
                    "agent": r.get::<String>(1)?,
                    "title": r.get::<String>(2)?,
                    "task": task,
                    "last_sent_at": r.get::<Option<u64>>(4)?,
                    "last_mode": r.get::<Option<String>>(5)?,
                    "turns": [],
                }))
            })
            .collect()
    }

    /// Read only the requested transcripts and verify their sequence numbers.
    pub fn transcripts(&self, ids: &[&str]) -> Result<HashMap<String, Vec<Value>>> {
        let mut result = HashMap::<String, Vec<Value>>::new();
        if ids.is_empty() {
            return Ok(result);
        }
        for r in self.db.read(
            "SELECT room_id,turn_index,model,question,answer,detail FROM turns
            WHERE room_id IN (SELECT value FROM json_each(?)) ORDER BY room_id,turn_index",
            &params![json!(ids).to_string()],
        )? {
            let turns = result.entry(r.get(0)?).or_default();
            if r.get::<usize>(1)? != turns.len() {
                return Err(Error::Corrupt);
            }
            turns.push(decode(&r)?);
        }
        for id in ids {
            if result.get(*id).map_or(0, Vec::len)
                != self.counts.get(*id).copied().unwrap_or_default()
            {
                return Err(Error::Corrupt);
            }
        }
        Ok(result)
    }

    /// Recover the original incoming answer, excluding all desktop follow-ups.
    pub fn first_turn(&self, id: &str) -> Result<Option<Value>> {
        use crate::OptionalExtension;
        let query = "SELECT room_id,turn_index,model,question,answer,detail
                     FROM turns WHERE room_id=? AND turn_index=0";
        self.db.one(query, &params![id], decode).optional()
    }

    /// Literal, Unicode case-insensitive search, including unloaded rooms.
    pub fn search(&self, query: &str) -> Result<Vec<String>> {
        self.db
            .read(
                "SELECT id FROM rooms WHERE instr(folded,?1) OR EXISTS (
            SELECT 1 FROM turns WHERE room_id=rooms.id AND instr(folded,?1))
            ORDER BY seq DESC",
                &params![query.to_lowercase()],
            )?
            .iter()
            .map(|r| r.get(0))
            .collect()
    }

    /// Most recent eligible cross-room context for a single agent/model pair.
    pub fn history(&self, agent: &str, model: &str, room: &str) -> Result<Vec<(String, String)>> {
        self.db
            .read(
                "SELECT question,answer FROM rooms r JOIN turns t ON t.room_id=r.id
            WHERE agent=? AND model=? AND r.id!=? AND json_extract(detail,'$.error')=''
            AND json_extract(detail,'$.experience') IS NOT NULL
            ORDER BY r.seq DESC,t.turn_index DESC LIMIT 64",
                &params![agent, model, room],
            )?
            .iter()
            .map(|r| Ok((r.get(0)?, r.get(1)?)))
            .collect()
    }

    /// Only the skill fields needed for statistics. Omit answers and prompts.
    pub fn skill_usage(&self) -> Result<Vec<(String, Value)>> {
        let query = "SELECT agent,skills FROM turns JOIN rooms ON rooms.id=room_id
                     WHERE skills IS NOT NULL";
        self.db
            .read(query, &[])?
            .iter()
            .map(|r| Ok((r.get(0)?, parse(r.get(1)?)?)))
            .collect()
    }
}
