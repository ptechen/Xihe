//! Keep one baseline per run, shared by all observers of the room.
use super::*;
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Baseline {
    cursor: String,
    turn: Turn,
}

impl Baseline {
    pub(super) fn delta(&mut self, mut next: Turn, since: Option<&str>) -> Progress {
        let current = !self.cursor.is_empty() && since == Some(self.cursor.as_str());
        if !self.cursor.is_empty() && self.turn == next {
            return if current { Progress::Idle } else { self.full() };
        }
        let old_answer = std::mem::take(&mut self.turn.answer);
        let answer = std::mem::take(&mut next.answer);
        let suffix = if current && self.turn == next {
            answer.strip_prefix(&old_answer).map(str::to_owned)
        } else {
            None
        };
        next.answer = answer;
        self.turn = next;
        self.cursor = Uuid::new_v4().to_string();
        match suffix {
            Some(text) => Progress::Append {
                cursor: self.cursor.clone(),
                text,
            },
            None => self.full(),
        }
    }

    fn full(&self) -> Progress {
        Progress::Full {
            cursor: self.cursor.clone(),
            turn: Box::new(self.turn.clone()),
        }
    }
}

impl Session {
    pub(crate) fn observe(&mut self, since: Option<&str>) -> Progress {
        let next = self.progress();
        self.baseline.delta(next, since)
    }
}

#[test]
fn deltas_require_the_latest_cursor_and_unchanged_metadata() {
    let mut baseline = Baseline::default();
    let mut turn = Turn {
        answer: "第一".into(),
        ..Default::default()
    };
    let Progress::Full { cursor, .. } = baseline.delta(turn.clone(), None) else {
        panic!()
    };
    assert_eq!(baseline.delta(turn.clone(), Some(&cursor)), Progress::Idle);
    turn.answer.push('句');
    let Progress::Append {
        cursor: second,
        text,
    } = baseline.delta(turn.clone(), Some(&cursor))
    else {
        panic!()
    };
    assert_eq!(text, "句");
    assert!(matches!(
        baseline.delta(turn.clone(), Some(&cursor)),
        Progress::Full { .. }
    ));
    turn.progress = "tool".into();
    assert!(matches!(
        baseline.delta(turn, Some(&second)),
        Progress::Full { .. }
    ));
}
