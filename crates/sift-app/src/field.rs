//! A one-line text field's editing (gpui 0.2 has none of its own): the
//! text, a caret, a selection, and what the usual keys do to them.
//! Drawing is the caller's (see `parts`).

use gpui::Keystroke;

#[derive(Clone, Debug, Default)]
pub struct Field {
    pub text: String,
    /// In chars.
    pub cursor: usize,
    /// The other end of the selection, when there is one.
    pub anchor: Option<usize>,
}

#[allow(dead_code)]
pub enum Outcome {
    /// The text changed.
    Edited,
    /// Only the caret or selection moved.
    Moved,
    /// Copy this to the clipboard (Ctrl+C; Ctrl+X also edits).
    Copy(String, bool),
    Enter,
    Escape,
    /// Tab (true: backwards).
    Tab(bool),
    Ignored,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Field {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        Self { cursor: text.chars().count(), text, anchor: None }
    }

    fn len(&self) -> usize {
        self.text.chars().count()
    }

    fn byte(&self, c: usize) -> usize {
        self.text.char_indices().nth(c).map_or(self.text.len(), |(i, _)| i)
    }

    /// The selection as a char range, if it isn't empty.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let a = self.anchor?;
        (a != self.cursor).then(|| (a.min(self.cursor), a.max(self.cursor)))
    }

    pub fn select_all(&mut self) {
        self.anchor = Some(0);
        self.cursor = self.len();
    }

    fn selected_text(&self) -> Option<String> {
        let (a, b) = self.selection()?;
        Some(self.text[self.byte(a)..self.byte(b)].to_string())
    }

    /// Remove the selection; true if there was one.
    fn delete_selection(&mut self) -> bool {
        let Some((a, b)) = self.selection() else { return false };
        let (x, y) = (self.byte(a), self.byte(b));
        self.text.replace_range(x..y, "");
        self.cursor = a;
        self.anchor = None;
        true
    }

    /// Where Ctrl+← / Ctrl+→ go from the caret.
    fn word_left(&self) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        let mut i = self.cursor;
        while i > 0 && !is_word(chars[i - 1]) {
            i -= 1;
        }
        while i > 0 && is_word(chars[i - 1]) {
            i -= 1;
        }
        i
    }

    fn word_right(&self) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        let mut i = self.cursor;
        while i < chars.len() && !is_word(chars[i]) {
            i += 1;
        }
        while i < chars.len() && is_word(chars[i]) {
            i += 1;
        }
        i
    }

    /// Move the caret, extending the selection with Shift.
    fn move_to(&mut self, to: usize, shift: bool) {
        if shift {
            self.anchor.get_or_insert(self.cursor);
        } else {
            self.anchor = None;
        }
        self.cursor = to.min(self.len());
    }

    fn insert(&mut self, t: &str) {
        self.delete_selection();
        let at = self.byte(self.cursor);
        self.text.insert_str(at, t);
        self.cursor += t.chars().count();
    }

    /// Handles a key. `paste`: the clipboard's text, read by the caller
    /// (only used for Ctrl+V).
    pub fn key(&mut self, ks: &Keystroke, paste: impl FnOnce() -> Option<String>) -> Outcome {
        let m = &ks.modifiers;
        // Ctrl on Linux and Windows, ⌘ on macOS; ⌥ moves by word on macOS.
        let cmd = m.control || m.platform;
        let word = if cfg!(target_os = "macos") { m.alt } else { m.control };
        let shift = m.shift;
        match ks.key.as_str() {
            "escape" => return Outcome::Escape,
            "enter" => return Outcome::Enter,
            "tab" => return Outcome::Tab(shift),
            "a" if cmd => {
                self.select_all();
                return Outcome::Moved;
            }
            "c" if cmd => return self.selected_text().map_or(Outcome::Ignored, |t| Outcome::Copy(t, false)),
            "x" if cmd => {
                return match self.selected_text() {
                    Some(t) => {
                        self.delete_selection();
                        Outcome::Copy(t, true)
                    }
                    None => Outcome::Ignored,
                };
            }
            "v" if cmd => {
                return match paste() {
                    Some(t) => {
                        self.insert(&t.replace(['\n', '\r'], " "));
                        Outcome::Edited
                    }
                    None => Outcome::Ignored,
                };
            }
            "backspace" => {
                if !self.delete_selection() {
                    if self.cursor == 0 {
                        return Outcome::Ignored;
                    }
                    let from = if word { self.word_left() } else { self.cursor - 1 };
                    let (a, b) = (self.byte(from), self.byte(self.cursor));
                    self.text.replace_range(a..b, "");
                    self.cursor = from;
                }
                return Outcome::Edited;
            }
            "delete" => {
                if !self.delete_selection() {
                    if self.cursor >= self.len() {
                        return Outcome::Ignored;
                    }
                    let to = if word { self.word_right() } else { self.cursor + 1 };
                    let (a, b) = (self.byte(self.cursor), self.byte(to));
                    self.text.replace_range(a..b, "");
                }
                return Outcome::Edited;
            }
            "left" => {
                let to = match self.selection() {
                    Some((a, _)) if !shift && !word => a,
                    _ if word => self.word_left(),
                    _ => self.cursor.saturating_sub(1),
                };
                self.move_to(to, shift);
                return Outcome::Moved;
            }
            "right" => {
                let to = match self.selection() {
                    Some((_, b)) if !shift && !word => b,
                    _ if word => self.word_right(),
                    _ => self.cursor + 1,
                };
                self.move_to(to, shift);
                return Outcome::Moved;
            }
            "home" | "up" => {
                self.move_to(0, shift);
                return Outcome::Moved;
            }
            "end" | "down" => {
                self.move_to(self.len(), shift);
                return Outcome::Moved;
            }
            _ => {}
        }
        if cmd {
            return Outcome::Ignored;
        }
        match ks.key_char.clone().filter(|c| !c.chars().any(char::is_control)) {
            Some(t) => {
                self.insert(&t);
                Outcome::Edited
            }
            None => Outcome::Ignored,
        }
    }

    /// The text before the selection or caret, the selected text, and the
    /// text after: the caret sits after the first part when nothing is
    /// selected.
    pub fn parts(&self) -> (String, String, String) {
        let (a, b) = self.selection().unwrap_or((self.cursor, self.cursor));
        let (x, y) = (self.byte(a), self.byte(b));
        (self.text[..x].to_string(), self.text[x..y].to_string(), self.text[y..].to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Keystroke, Modifiers};

    fn key(f: &mut Field, k: &str, ctrl: bool, shift: bool) {
        // Moving by word is ⌥ on macOS, Ctrl elsewhere.
        let by_word = matches!(k, "left" | "right" | "backspace" | "delete");
        let modifiers = if cfg!(target_os = "macos") && by_word {
            Modifiers { alt: ctrl, shift, ..Default::default() }
        } else {
            Modifiers { control: ctrl, shift, ..Default::default() }
        };
        let ks = Keystroke {
            modifiers,
            key: k.into(),
            key_char: (k.chars().count() == 1 && !ctrl).then(|| k.to_string()),
        };
        f.key(&ks, || Some("pasted".into()));
    }

    #[test]
    fn select_all_then_type_replaces() {
        let mut f = Field::new("size>1G");
        key(&mut f, "a", true, false);
        assert_eq!(f.parts().1, "size>1G");
        key(&mut f, "x", false, false);
        assert_eq!(f.text, "x");
    }

    #[test]
    fn words_and_shift() {
        let mut f = Field::new("kind:video age>1y");
        key(&mut f, "left", true, false); // before "1y"
        key(&mut f, "left", true, true); // select "age>"
        assert_eq!(f.parts().1, "age>");
        key(&mut f, "backspace", false, false);
        assert_eq!(f.text, "kind:video 1y");
        key(&mut f, "end", false, false);
        key(&mut f, "backspace", true, false);
        assert_eq!(f.text, "kind:video ");
        key(&mut f, "v", true, false);
        assert_eq!(f.text, "kind:video pasted");
    }
}
