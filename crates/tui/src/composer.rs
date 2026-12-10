//! Multi-line text buffer behind the chat composer. The cursor is a char
//! index, so editing never splits a UTF-8 sequence.

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Composer {
    text: String,
    cursor: usize,
}

impl Composer {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_blank(&self) -> bool {
        self.text.trim().is_empty()
    }

    pub fn insert_char(&mut self, c: char) {
        let at = self.byte_index(self.cursor);
        self.text.insert(at, c);
        self.cursor += 1;
    }

    /// Inserts pasted text, normalizing `\r\n` and `\r` to `\n`.
    pub fn insert_str(&mut self, text: &str) {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let at = self.byte_index(self.cursor);
        self.text.insert_str(at, &normalized);
        self.cursor += normalized.chars().count();
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        self.cursor -= 1;
        let at = self.byte_index(self.cursor);
        self.text.remove(at);
    }

    pub fn delete(&mut self) {
        if self.cursor < self.len() {
            let at = self.byte_index(self.cursor);
            self.text.remove(at);
        }
    }

    pub fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn right(&mut self) {
        self.cursor = (self.cursor + 1).min(self.len());
    }

    /// Start of the current line.
    pub fn home(&mut self) {
        let before: Vec<char> = self.text.chars().take(self.cursor).collect();
        self.cursor = before
            .iter()
            .rposition(|c| *c == '\n')
            .map_or(0, |idx| idx + 1);
    }

    /// End of the current line.
    pub fn end(&mut self) {
        let rest = self.text.chars().skip(self.cursor).position(|c| c == '\n');
        self.cursor = match rest {
            Some(offset) => self.cursor + offset,
            None => self.len(),
        };
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    /// Returns the text and empties the buffer.
    pub fn take(&mut self) -> String {
        self.cursor = 0;
        std::mem::take(&mut self.text)
    }

    /// Cursor as (line, column), both in chars.
    pub fn cursor_line_col(&self) -> (usize, usize) {
        let before: String = self.text.chars().take(self.cursor).collect();
        let line = before.matches('\n').count();
        let col = before
            .rsplit('\n')
            .next()
            .unwrap_or_default()
            .chars()
            .count();
        (line, col)
    }

    fn len(&self) -> usize {
        self.text.chars().count()
    }

    fn byte_index(&self, char_idx: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_idx)
            .map_or(self.text.len(), |(idx, _)| idx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(text: &str) -> Composer {
        let mut composer = Composer::default();
        for c in text.chars() {
            composer.insert_char(c);
        }
        composer
    }

    #[test]
    fn edits_multibyte_text_by_char() {
        let mut composer = typed("añb");
        composer.left();
        composer.backspace();
        assert_eq!(composer.text(), "ab");
        composer.insert_char('é');
        assert_eq!(composer.text(), "aéb");
        composer.delete();
        assert_eq!(composer.text(), "aé");
        composer.delete();
        assert_eq!(composer.text(), "aé");
    }

    #[test]
    fn home_end_and_cursor_position_follow_the_current_line() {
        let mut composer = typed("ab\ncde");
        assert_eq!(composer.cursor_line_col(), (1, 3));
        composer.home();
        assert_eq!(composer.cursor_line_col(), (1, 0));
        composer.left();
        assert_eq!(composer.cursor_line_col(), (0, 2));
        composer.home();
        composer.end();
        assert_eq!(composer.cursor_line_col(), (0, 2));
    }

    #[test]
    fn take_returns_text_and_resets_the_cursor() {
        let mut composer = typed("hi");
        assert_eq!(composer.take(), "hi");
        assert_eq!(composer.text(), "");
        assert_eq!(composer.cursor_line_col(), (0, 0));
        assert!(composer.is_blank());
    }
}
