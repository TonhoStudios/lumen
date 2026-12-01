//! UTF-8 byte offsets for a textarea's fixed anchor and moving caret.

use lumen_window::KeyCode;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Selection {
    pub anchor: usize,
    pub caret: usize,
}

impl Selection {
    pub fn collapsed(offset: usize) -> Self {
        Self {
            anchor: offset,
            caret: offset,
        }
    }

    pub fn bounded(self, text: &str) -> Self {
        Self {
            anchor: text.floor_char_boundary(self.anchor.min(text.len())),
            caret: text.floor_char_boundary(self.caret.min(text.len())),
        }
    }

    pub fn range(self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    pub fn navigate(&mut self, text: &str, key: KeyCode, extend: bool, control: bool) -> bool {
        let before = &text[..self.caret];
        let after = &text[self.caret..];
        let line_start = before.rfind('\n').map_or(0, |i| i + 1);
        let line_end = self.caret + after.find('\n').unwrap_or(after.len());
        let range = self.range();
        let next = match key {
            KeyCode::Left if !extend && !range.is_empty() => range.start,
            KeyCode::Right if !extend && !range.is_empty() => range.end,
            KeyCode::Left if control => before
                .trim_end()
                .rfind(char::is_whitespace)
                .map_or(0, |i| i + text[i..].chars().next().unwrap().len_utf8()),
            KeyCode::Right if control => {
                let end = after.find(char::is_whitespace).unwrap_or(after.len());
                text.len() - after[end..].trim_start().len()
            }
            KeyCode::Left => before.char_indices().next_back().map_or(0, |(i, _)| i),
            KeyCode::Right => self.caret + after.chars().next().map_or(0, char::len_utf8),
            KeyCode::Home if control => 0,
            KeyCode::End if control => text.len(),
            KeyCode::Home => line_start,
            KeyCode::End => line_end,
            KeyCode::Up | KeyCode::Down => {
                let column = text[line_start..self.caret].chars().count();
                let (start, end) = if key == KeyCode::Up {
                    if line_start == 0 {
                        (0, 0)
                    } else {
                        let end = line_start - 1;
                        (text[..end].rfind('\n').map_or(0, |i| i + 1), end)
                    }
                } else if line_end == text.len() {
                    (line_end, line_end)
                } else {
                    let start = line_end + 1;
                    (
                        start,
                        start + text[start..].find('\n').unwrap_or(text.len() - start),
                    )
                };
                text[start..end]
                    .char_indices()
                    .nth(column)
                    .map_or(end, |(i, _)| start + i)
            }
            _ => return false,
        };
        self.caret = next;
        if !extend {
            self.anchor = next;
        }
        true
    }
}
