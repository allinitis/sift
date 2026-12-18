//! A one-line text field's editing (gpui 0.2 has none of its own): the
#![allow(dead_code)]
//! text, a caret, and what the keys do to them. Drawing is the caller's.

use gpui::Keystroke;

#[derive(Clone, Debug, Default)]
pub struct Field {
    pub text: String,
    /// In chars.
    pub cursor: usize,
    /// Everything's selected: the next thing typed replaces it.
    pub fresh: bool,
}

pub enum Outcome {
    Edited,
    Enter,
    Escape,
    /// Tab (true: backwards).
    Tab(bool),
    Ignored,
}

impl Field {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        Self { cursor: text.chars().count(), text, fresh: false }
    }

    /// Handles a key. `paste`: the clipboard's text, read by the caller
    /// (only used for Ctrl+V).
    pub fn key(&mut self, ks: &Keystroke, paste: impl FnOnce() -> Option<String>) -> Outcome {
        let byte = |text: &str, c: usize| text.char_indices().nth(c).map_or(text.len(), |(i, _)| i);
        let ctrl = ks.modifiers.control || ks.modifiers.platform;
        let typed: Option<String> = if ctrl && ks.key == "v" {
            paste().map(|t| t.replace(['\n', '\r'], " "))
        } else if ctrl {
            None
        } else {
            ks.key_char.clone().filter(|c| !c.chars().any(char::is_control))
        };
        let outcome = match ks.key.as_str() {
            "escape" => return Outcome::Escape,
            "enter" => return Outcome::Enter,
            "tab" => return Outcome::Tab(ks.modifiers.shift),
            "backspace" if self.fresh => {
                self.text.clear();
                self.cursor = 0;
                Outcome::Edited
            }
            "backspace" if self.cursor > 0 => {
                let (a, b) = (byte(&self.text, self.cursor - 1), byte(&self.text, self.cursor));
                self.text.replace_range(a..b, "");
                self.cursor -= 1;
                Outcome::Edited
            }
            "delete" if self.cursor < self.text.chars().count() => {
                let (a, b) = (byte(&self.text, self.cursor), byte(&self.text, self.cursor + 1));
                self.text.replace_range(a..b, "");
                Outcome::Edited
            }
            "left" => {
                self.cursor = self.cursor.saturating_sub(1);
                Outcome::Edited
            }
            "right" => {
                self.cursor = (self.cursor + 1).min(self.text.chars().count());
                Outcome::Edited
            }
            "home" => {
                self.cursor = 0;
                Outcome::Edited
            }
            "end" => {
                self.cursor = self.text.chars().count();
                Outcome::Edited
            }
            "a" if ctrl => {
                self.fresh = true;
                return Outcome::Edited;
            }
            _ => match typed {
                Some(t) => {
                    if self.fresh {
                        self.text.clear();
                        self.cursor = 0;
                    }
                    let at = byte(&self.text, self.cursor);
                    self.text.insert_str(at, &t);
                    self.cursor += t.chars().count();
                    Outcome::Edited
                }
                None => Outcome::Ignored,
            },
        };
        self.fresh = false;
        outcome
    }

    /// The text either side of the caret.
    pub fn split(&self) -> (String, String) {
        let at = self.text.char_indices().nth(self.cursor).map_or(self.text.len(), |(i, _)| i);
        let (a, b) = self.text.split_at(at);
        (a.to_string(), b.to_string())
    }
}
