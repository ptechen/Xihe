use super::*;

pub(super) trait BrowseHistory {
    fn browse_history(self, event: &web_sys::KeyboardEvent, direction: Direction);
}

#[derive(Default)]
pub(super) struct History {
    index: Option<usize>,
    draft: String,
    caret: u32,
}

pub(super) enum Direction {
    Older,
    Newer,
}

impl BrowseHistory for Ui {
    fn browse_history(self, event: &web_sys::KeyboardEvent, direction: Direction) {
        if event.shift_key()
            || event.ctrl_key()
            || event.alt_key()
            || event.meta_key()
            || self.menu.get_untracked() != Menu::Closed
            || self.pending.get_untracked()
            || untrack(|| self.sending())
        {
            return;
        }
        let input = event_target::<web_sys::HtmlTextAreaElement>(event);
        let Some(caret) = input.selection_start().ok().flatten() else {
            return;
        };
        if input.selection_end().ok().flatten() != Some(caret) {
            return;
        }
        let id = self.session.room.get_untracked();
        let state = self.state.read_untracked();
        let Some(room) = state.data.rooms.iter().find(|room| room.id == id) else {
            return;
        };
        if state.archived.contains(&id) {
            return;
        }
        let live = self.session.live.read_untracked();
        let current = live.as_ref().filter(|_| state.busy.contains(&id));
        let next = self.composer.history.write_value().step(
            direction,
            &room.turns,
            current,
            &self.composer.text.read_untracked(),
            caret,
        );
        if let Some((value, position)) = next {
            event.prevent_default();
            input.set_value(&value);
            let _ = input.set_selection_range(position, position);
            self.edited();
            self.composer.text.set(value);
        }
    }
}

impl History {
    fn step(
        &mut self,
        direction: Direction,
        turns: &[Turn],
        live: Option<&Turn>,
        draft: &str,
        caret: u32,
    ) -> Option<(String, u32)> {
        // Textarea selection offsets count UTF-16 code units.
        let caret_offset = caret as usize;
        let text = draft.encode_utf16();
        let newline = b'\n' as u16;
        let within_lines = match direction {
            Direction::Older => text.take(caret_offset).any(|c| c == newline),
            Direction::Newer => text.skip(caret_offset).any(|c| c == newline),
        };
        if within_lines {
            return None;
        }

        // A running turn keeps the same index when the backend saves its reply.
        let count = turns.len() + usize::from(live.is_some());
        let question = |i| {
            turns
                .iter()
                .chain(live)
                .nth(i)
                .map(|turn| turn.question.as_str())
        };
        // Dictation, attachments and retry can change the draft without an input event.
        if self.index.is_some_and(|i| question(i) != Some(draft)) {
            *self = Self::default();
        }
        let index = match direction {
            Direction::Older => self.index.unwrap_or(count).checked_sub(1)?,
            Direction::Newer => self.index? + 1,
        };
        if index == count {
            let saved = std::mem::take(self);
            return Some((saved.draft, saved.caret));
        }
        let value = question(index)?;
        if self.index.is_none() {
            self.draft = draft.to_owned();
            self.caret = caret;
        }
        self.index = Some(index);
        Some((value.to_owned(), value.encode_utf16().count() as u32))
    }
}

#[cfg(test)]
mod tests {
    use super::{Direction::*, History, Turn};

    fn turn(question: &str) -> Turn {
        Turn {
            question: question.into(),
            ..Default::default()
        }
    }

    #[test]
    fn repeated_questions_keep_their_position_when_a_reply_finishes() {
        let mut history = History::default();
        let turns = [turn("一"), turn("二"), turn("二")];
        let live = Some(&turns[2]);
        assert_eq!(
            history.step(Older, &turns[..2], live, "草稿", 1),
            Some(("二".into(), 1))
        );
        assert_eq!(
            history.step(Older, &turns, None, "二", 1),
            Some(("二".into(), 1))
        );
        assert_eq!(
            history.step(Older, &turns, None, "二", 1),
            Some(("一".into(), 1))
        );
        assert_eq!(history.step(Older, &turns, None, "一", 1), None);
    }

    #[test]
    fn external_edits_become_the_new_draft() {
        let mut history = History::default();
        let turns = [turn("🌙\n旧消息")];
        let edited = "🌙\n旧消息和附件";
        assert_eq!(
            history.step(Older, &turns, None, "草稿", 1),
            Some(("🌙\n旧消息".into(), 6))
        );
        assert_eq!(history.step(Newer, &turns, None, "🌙\n旧消息", 2), None);
        assert_eq!(history.step(Newer, &turns, None, edited, 9), None);
        assert_eq!(
            history.step(Older, &turns, None, edited, 2),
            Some(("🌙\n旧消息".into(), 6))
        );
        assert_eq!(
            history.step(Newer, &turns, None, "🌙\n旧消息", 6),
            Some((edited.into(), 2))
        );
    }
}
