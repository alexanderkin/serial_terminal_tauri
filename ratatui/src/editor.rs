use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_segmentation::UnicodeSegmentation;

pub struct Editor {
    text: String,
    cursor: usize,
    pub selected: bool,
}

impl Editor {
    pub fn new(text: String) -> Self {
        Self {
            cursor: text.len(),
            text,
            selected: false,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn parts(&self) -> (&str, &str) {
        self.text.split_at(self.cursor)
    }

    fn previous(&self) -> usize {
        self.text[..self.cursor]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(index, _)| index)
    }

    fn next(&self) -> usize {
        self.cursor
            + self.text[self.cursor..]
                .graphemes(true)
                .next()
                .map_or(0, str::len)
    }

    pub fn insert(&mut self, text: &str) {
        let text: String = text.chars().filter(|ch| !ch.is_control()).collect();
        if text.is_empty() {
            return;
        }
        if self.selected {
            self.clear();
        }
        self.text.insert_str(self.cursor, &text);
        self.cursor += text.len();
        // An inserted combining mark or ZWJ can join the adjacent grapheme.
        if self.cursor < self.text.len() {
            self.cursor = self
                .text
                .grapheme_indices(true)
                .find(|(index, _)| *index >= self.cursor)
                .map_or(self.text.len(), |(index, _)| index);
        }
    }

    fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.selected = false;
    }

    pub fn key(&mut self, event: KeyEvent) {
        let ctrl = event.modifiers.contains(KeyModifiers::CONTROL);
        match event.code {
            KeyCode::Char('a' | 'A') if ctrl => self.selected = true,
            KeyCode::Char('u' | 'U') if ctrl => self.clear(),
            KeyCode::Char('v' | 'V') if ctrl => {
                #[cfg(windows)]
                if let Ok(text) =
                    clipboard_win::get_clipboard::<String, _>(clipboard_win::formats::Unicode)
                {
                    self.insert(&text);
                }
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Home | KeyCode::End => {
                self.cursor = match event.code {
                    KeyCode::Left if !self.selected => self.previous(),
                    KeyCode::Right if !self.selected => self.next(),
                    KeyCode::Home | KeyCode::Left => 0,
                    _ => self.text.len(),
                };
                self.selected = false;
            }
            KeyCode::Backspace | KeyCode::Delete if self.selected => self.clear(),
            KeyCode::Backspace => {
                let previous = self.previous();
                self.text.drain(previous..self.cursor);
                self.cursor = previous;
            }
            KeyCode::Delete => {
                self.text.drain(self.cursor..self.next());
            }
            KeyCode::Char(ch) if !ctrl || event.modifiers.contains(KeyModifiers::ALT) => {
                self.insert(ch.encode_utf8(&mut [0; 4]));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_preserves_graphemes_and_paste_replaces_selection() {
        let mut editor = Editor::new("远e\u{301}程".into());
        editor.key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        editor.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        assert_eq!(editor.parts(), ("远", "程"));
        editor.insert("端");
        assert_eq!(editor.text(), "远端程");
        editor.key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        editor.insert("中文\r\n设备");
        assert_eq!(editor.text(), "中文设备");
    }
}
