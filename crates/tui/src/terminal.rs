//! Terminal modes the TUI turns on, and their restore on exit, error, signal
//! or panic. Whichever path gets there first restores; the others do nothing,
//! so the kitty keyboard flags are never popped twice (a second pop would
//! drop flags the shell pushed).

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use ratatui::crossterm::cursor::Show;
use ratatui::crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen};

/// Alternate screen, bracketed paste, kitty keyboard flags and mouse capture.
///
/// Bracketed paste keeps pasted newlines out of Enter-to-send. The kitty
/// keyboard protocol (Ghostty, kitty, …) lets Shift+Enter be told apart from
/// Enter; terminals without it ignore the request, and Alt+Enter remains the
/// portable newline key. The flags are pushed without querying support first:
/// the query blocks for seconds on terminals that never answer it. Mouse
/// capture makes the wheel scroll the chat stream; while it is on, the
/// terminal's own text selection needs Shift+drag. Raw mode is separate
/// (it is not an escape sequence).
pub fn enter_modes(out: &mut impl Write) -> io::Result<()> {
    execute!(
        out,
        EnterAlternateScreen,
        EnableBracketedPaste,
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES),
        EnableMouseCapture
    )
}

/// Undoes [`enter_modes`] in reverse order and shows the cursor.
pub fn leave_modes(out: &mut impl Write) -> io::Result<()> {
    execute!(
        out,
        DisableMouseCapture,
        PopKeyboardEnhancementFlags,
        DisableBracketedPaste,
        LeaveAlternateScreen,
        Show
    )
}

/// Restores the terminal at most once after [`Restorer::arm`].
#[derive(Debug)]
pub struct Restorer {
    restored: AtomicBool,
}

impl Default for Restorer {
    fn default() -> Self {
        Self::new()
    }
}

impl Restorer {
    /// Nothing to restore until [`Restorer::arm`].
    pub const fn new() -> Self {
        Self {
            restored: AtomicBool::new(true),
        }
    }

    /// Call once raw mode and the modes are on.
    pub fn arm(&self) {
        self.restored.store(false, Ordering::SeqCst);
    }

    /// Leaves the modes and calls `disable_raw` the first time after
    /// [`Restorer::arm`]; returns whether it did.
    pub fn restore(&self, out: &mut impl Write, disable_raw: impl FnOnce()) -> bool {
        if self.restored.swap(true, Ordering::SeqCst) {
            return false;
        }
        // Best effort: a broken stdout must not stop raw mode from going.
        let _ = leave_modes(out);
        let _ = out.flush();
        disable_raw();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).into_owned()
    }

    #[test]
    fn entering_turns_on_every_mode() {
        let mut out = Vec::new();
        enter_modes(&mut out).unwrap();
        let out = text(&out);
        for (seq, what) in [
            ("\x1b[?1049h", "alternate screen"),
            ("\x1b[?2004h", "bracketed paste"),
            ("\x1b[>1u", "kitty keyboard flags"),
            ("\x1b[?1000h", "mouse capture"),
        ] {
            assert!(out.contains(seq), "{what} missing: {out:?}");
        }
    }

    #[test]
    fn restore_undoes_every_mode_once_after_arming() {
        let restorer = Restorer::new();
        let mut out = Vec::new();
        let mut raw_off = 0;
        assert!(!restorer.restore(&mut out, || raw_off += 1), "not armed");
        assert!(out.is_empty());
        assert_eq!(raw_off, 0);

        restorer.arm();
        assert!(restorer.restore(&mut out, || raw_off += 1));
        let first = text(&out);
        for (seq, what) in [
            ("\x1b[?1000l", "mouse capture"),
            ("\x1b[<1u", "kitty keyboard flags"),
            ("\x1b[?2004l", "bracketed paste"),
            ("\x1b[?1049l", "alternate screen"),
            ("\x1b[?25h", "cursor"),
        ] {
            assert!(first.contains(seq), "{what} not restored: {first:?}");
        }
        assert_eq!(first.matches("\x1b[<1u").count(), 1);
        assert!(
            first.find("\x1b[?1000l") < first.find("\x1b[?1049l"),
            "modes are left before the alternate screen: {first:?}"
        );
        assert_eq!(raw_off, 1);

        out.clear();
        assert!(!restorer.restore(&mut out, || raw_off += 1), "only once");
        assert!(out.is_empty());
        assert_eq!(raw_off, 1);
    }
}
