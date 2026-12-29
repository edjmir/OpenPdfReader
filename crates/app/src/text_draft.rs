//! The text of the box being typed: its words, how each looks, where the
//! caret is, and its own undo history.
//!
//! The interface's text field edits the plain words; [`TextDraft::sync`]
//! works out from each new state what was typed or deleted, so that the
//! looks follow. Undo is kept here because the field's own would bring back
//! the words without their looks.

use std::ops::Range;

use pdf_core::{look_before, merged_runs, runs_in, with_runs_replaced, TextLook, TextRun};

const MAX_STEPS: usize = 200;

#[derive(Debug, Clone, PartialEq)]
struct Snapshot {
    text: String,
    runs: Vec<TextRun>,
    anchor: usize,
    cursor: usize,
}

#[derive(Debug, Clone)]
pub struct TextDraft {
    now: Snapshot,
    /// The look chosen for the next characters, until the caret moves.
    next: Option<TextLook>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// Where the last typed character ended: typing on from there is the
    /// same undo step.
    typing_at: Option<usize>,
}

impl TextDraft {
    /// `runs` cover `text`; with no text, the one run tells the look to
    /// start in. The caret is at the end.
    pub fn new(text: String, runs: Vec<TextRun>) -> Self {
        let end = text.len();
        Self {
            now: Snapshot { text, runs: merged_runs(runs), anchor: end, cursor: end },
            next: None,
            undo: Vec::new(),
            redo: Vec::new(),
            typing_at: None,
        }
    }

    pub fn text(&self) -> &str {
        &self.now.text
    }

    pub fn runs(&self) -> &[TextRun] {
        &self.now.runs
    }

    /// Where the selection was started from; at the caret without one.
    pub fn anchor(&self) -> usize {
        self.now.anchor
    }

    pub fn cursor(&self) -> usize {
        self.now.cursor
    }

    pub fn selection(&self) -> Range<usize> {
        self.now.anchor.min(self.now.cursor)..self.now.anchor.max(self.now.cursor)
    }

    /// The runs the text controls stand for: the selected ones, else the
    /// look the next character gets.
    pub fn current_runs(&self) -> Vec<TextRun> {
        let selection = self.selection();
        if selection.is_empty() {
            vec![TextRun { len: 0, look: self.look_at_caret() }]
        } else {
            runs_in(&self.now.runs, selection)
        }
    }

    fn look_at_caret(&self) -> TextLook {
        self.next
            .clone()
            .or_else(|| look_before(&self.now.runs, self.now.cursor).cloned())
            .unwrap_or_default()
    }

    /// Takes over the state of the text field after a key, a paste or a
    /// caret move.
    pub fn sync(&mut self, text: &str, anchor: usize, cursor: usize) {
        let clamp = |offset: usize| {
            let mut offset = offset.min(text.len());
            while !text.is_char_boundary(offset) {
                offset -= 1;
            }
            offset
        };
        let (anchor, cursor) = (clamp(anchor), clamp(cursor));
        if text != self.now.text {
            let (removed, inserted) = difference(&self.now.text, text, cursor);
            // Typing over a selection goes on in the look it had.
            let look = if removed.is_empty() || self.next.is_some() {
                self.look_at_caret()
            } else {
                runs_in(&self.now.runs, removed.clone())
                    .first()
                    .map_or_else(|| self.look_at_caret(), |run| run.look.clone())
            };
            let typed = &text[inserted.clone()];
            let one_character = removed.is_empty() && typed.chars().count() == 1;
            let continues = one_character
                && self.typing_at == Some(inserted.start)
                && !typed.starts_with(char::is_whitespace);
            if !continues {
                self.push_undo();
            }
            self.redo.clear();
            self.typing_at = one_character.then_some(inserted.end);
            let run = TextRun { len: inserted.len(), look: look.clone() };
            self.now.runs = with_runs_replaced(&self.now.runs, removed, vec![run]);
            self.now.text = text.to_owned();
            // Deleting everything must not forget the look; what is typed
            // next takes it from the runs.
            self.next = None;
        } else if cursor != self.now.cursor || anchor != self.now.anchor {
            self.next = None;
            self.typing_at = None;
        }
        self.now.anchor = anchor;
        self.now.cursor = cursor;
    }

    /// Gives the selected words new `runs` (covering all the text), as an
    /// undo step of its own.
    pub fn set_runs(&mut self, runs: Vec<TextRun>) {
        if runs != self.now.runs {
            self.push_undo();
            self.redo.clear();
            self.typing_at = None;
            self.now.runs = runs;
        }
    }

    /// Chooses the look of what is typed next at the caret.
    pub fn set_next_look(&mut self, look: TextLook) {
        self.redo.clear();
        if self.now.text.is_empty() {
            self.now.runs = vec![TextRun { len: 0, look }];
        } else {
            self.next = Some(look);
        }
    }

    /// Something about the box itself changed, such as its size of letter:
    /// what was undone belongs to how it was.
    pub fn forget_undone(&mut self) {
        self.redo.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Takes back (or with `redo`, brings back) one step. Returns whether
    /// there was one.
    pub fn step_history(&mut self, redo: bool) -> bool {
        let (from, to) =
            if redo { (&mut self.redo, &mut self.undo) } else { (&mut self.undo, &mut self.redo) };
        let Some(snapshot) = from.pop() else {
            return false;
        };
        to.push(std::mem::replace(&mut self.now, snapshot));
        self.next = None;
        self.typing_at = None;
        true
    }

    fn push_undo(&mut self) {
        if self.undo.len() == MAX_STEPS {
            self.undo.remove(0);
        }
        self.undo.push(self.now.clone());
    }
}

/// The word (or the run of blanks, or of punctuation) at `offset`: what a
/// double click there selects.
pub fn word_around(text: &str, offset: usize) -> Range<usize> {
    let kind = |character: char| match character {
        '\n' => 0,
        character if character.is_whitespace() => 1,
        character if character.is_alphanumeric() || character == '_' => 2,
        _ => 3,
    };
    let (before, after) = text.split_at(offset);
    // After the last letter of a word, the word wins over the blank.
    let here = after.chars().next().map_or(0, kind).max(before.chars().next_back().map_or(0, kind));
    let here = if after.starts_with(char::is_alphanumeric) { 2 } else { here };
    if here == 0 {
        return offset..offset; // an empty line
    }
    let len = |characters: &mut dyn Iterator<Item = char>| -> usize {
        characters.take_while(|&character| kind(character) == here).map(char::len_utf8).sum()
    };
    offset - len(&mut before.chars().rev())..offset + len(&mut after.chars())
}

/// What turned `old` into `new`, an edit that left the caret at `cursor`: the
/// range removed from `old` and the one inserted in `new`. The caret settles
/// what the texts alone cannot ("aa" typed after an "a").
fn difference(old: &str, new: &str, cursor: usize) -> (Range<usize>, Range<usize>) {
    let after_caret = &new[cursor..];
    let suffix = if old.ends_with(after_caret) {
        after_caret.len()
    } else {
        let same = |(one, other): &(char, char)| one == other;
        old.chars().rev().zip(new.chars().rev()).take_while(same).map(|(one, _)| one.len_utf8()).sum()
    };
    let (old_end, new_end) = (old.len() - suffix, new.len() - suffix);
    let prefix: usize = old[..old_end]
        .chars()
        .zip(new[..new_end].chars())
        .take_while(|(one, other)| one == other)
        .map(|(one, _)| one.len_utf8())
        .sum();
    (prefix..old_end, prefix..new_end)
}

#[cfg(test)]
mod tests {
    use pdf_core::{runs_fit, FontStyle};

    use super::*;

    fn bold() -> TextLook {
        TextLook { style: FontStyle { bold: true, italic: false }, ..TextLook::default() }
    }

    fn draft(text: &str) -> TextDraft {
        TextDraft::new(text.to_owned(), vec![TextRun { len: text.len(), look: TextLook::default() }])
    }

    /// (length, bold) of every run, checked to fit the text.
    fn runs(draft: &TextDraft) -> Vec<(usize, bool)> {
        assert!(runs_fit(draft.runs(), draft.text()), "{draft:?}");
        draft.runs().iter().map(|run| (run.len, run.look.style.bold)).collect()
    }

    #[test]
    fn typing_takes_the_look_at_the_caret() {
        let mut draft = draft("one two");
        draft.set_runs(vec![
            TextRun { len: 4, look: TextLook::default() },
            TextRun { len: 3, look: bold() },
        ]);
        // At the end of the bold word, then at its start (after a space).
        draft.sync("one twoñ", 9, 9);
        assert_eq!(runs(&draft), [(4, false), (5, true)]);
        draft.sync("one twoñ", 4, 4);
        draft.sync("one xtwoñ", 5, 5);
        assert_eq!(runs(&draft), [(5, false), (5, true)]);
        // Typing over the bold word stays bold.
        draft.sync("one xtwoñ", 5, 10);
        draft.sync("one xz", 6, 6);
        assert_eq!(runs(&draft), [(5, false), (1, true)]);
    }

    #[test]
    fn a_look_chosen_at_the_caret_holds_until_the_caret_moves() {
        let mut draft = draft("ab");
        draft.set_next_look(bold());
        assert!(draft.current_runs()[0].look.style.bold);
        draft.sync("abc", 3, 3);
        draft.sync("abcd", 4, 4);
        assert_eq!(runs(&draft), [(2, false), (2, true)]);
        draft.set_next_look(TextLook::default());
        draft.sync("abcd", 1, 1);
        draft.sync("abcd", 4, 4);
        assert!(draft.current_runs()[0].look.style.bold);
        // In an empty box it is simply the look to start in.
        let mut empty = TextDraft::new(String::new(), vec![]);
        empty.set_next_look(bold());
        empty.sync("x", 1, 1);
        assert_eq!(runs(&empty), [(1, true)]);
    }

    #[test]
    fn the_caret_tells_which_of_equal_characters_changed() {
        let mut draft = draft("aaaa");
        draft.set_runs(vec![
            TextRun { len: 2, look: bold() },
            TextRun { len: 2, look: TextLook::default() },
        ]);
        // Backspace after the first "a"; then a paste after the third.
        draft.sync("aaaa", 1, 1);
        draft.sync("aaa", 0, 0);
        assert_eq!(runs(&draft), [(1, true), (2, false)]);
        draft.sync("aaa", 2, 2);
        draft.sync("aaaaa", 4, 4);
        assert_eq!(runs(&draft), [(1, true), (4, false)]);
    }

    #[test]
    fn a_double_click_takes_the_word_under_it() {
        let text = "uno, dos  ñú\ntres";
        let word = |offset: usize| &text[word_around(text, offset)];
        assert_eq!((word(0), word(1), word(5), word(7)), ("uno", "uno", "dos", "dos"));
        assert_eq!((word(9), word(12), word(14)), ("  ", "ñú", "ñú"));
        assert_eq!((word(15), word(text.len())), ("tres", "tres"));
        assert_eq!(word_around("", 0), 0..0);
        assert_eq!(word_around("a\n\nb", 2), 2..2);
    }

    #[test]
    fn undo_brings_words_back_with_their_looks_a_word_at_a_time() {
        let mut draft = draft("");
        for end in 1..=6 {
            draft.sync(&"ab cde"[..end], end, end);
        }
        draft.set_runs(vec![
            TextRun { len: 3, look: TextLook::default() },
            TextRun { len: 3, look: bold() },
        ]);
        draft.sync("ab cde", 0, 6);
        draft.sync("", 0, 0);
        assert!(draft.step_history(false));
        assert_eq!((draft.text(), draft.selection()), ("ab cde", 0..6));
        assert_eq!(runs(&draft), [(3, false), (3, true)]);
        assert!(draft.step_history(false));
        assert_eq!(runs(&draft), [(6, false)]);
        assert!(draft.step_history(false));
        assert_eq!(draft.text(), "ab");
        assert!(draft.step_history(true));
        assert_eq!(draft.text(), "ab cde");
        assert!(draft.step_history(false) && draft.step_history(false));
        assert_eq!(draft.text(), "");
        assert!(!draft.step_history(false));
        // A new edit forgets what was undone.
        assert!(draft.can_redo() && !draft.can_undo());
        draft.sync("z", 1, 1);
        assert!(!draft.can_redo() && draft.can_undo());
        assert!(!draft.step_history(true));
    }

    #[test]
    fn every_change_forgets_what_was_undone() {
        type Change = fn(&mut TextDraft);
        let changes: [(&str, Change); 5] = [
            ("typing", |draft| draft.sync("ax", 2, 2)),
            ("deleting", |draft| draft.sync("", 0, 0)),
            ("the look of words", |draft| draft.set_runs(vec![TextRun { len: 1, look: bold() }])),
            ("the look of what comes next", |draft| draft.set_next_look(bold())),
            ("the size", TextDraft::forget_undone),
        ];
        for (what, change) in changes {
            let mut draft = draft("");
            draft.sync("a", 1, 1);
            draft.sync("a ", 2, 2);
            assert!(draft.step_history(false) && draft.can_redo());
            // Going about with the caret changes nothing.
            draft.sync("a", 0, 0);
            assert!(draft.can_redo());
            change(&mut draft);
            assert!(!draft.can_redo(), "{what}");
        }
    }
}
