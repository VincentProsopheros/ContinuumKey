//! Copying secrets without leaving them on someone else's computer.

use std::time::{Duration, Instant};

use arboard::Clipboard;
use eframe::egui;
use zeroize::Zeroizing;

const KEEP: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct Clip {
    /// Kept open: on Linux the clipboard's contents vanish with its owner.
    board: Option<Clipboard>,
    secret: Option<(Zeroizing<String>, Instant)>,
}

impl Clip {
    /// Copies text and forgets it after 30 seconds, keeping it out of clipboard history
    /// and cloud clipboards.
    pub fn copy(&mut self, text: &str) {
        if self.board.is_none() {
            self.board = Clipboard::new().ok();
        }
        let Some(board) = &mut self.board else { return };
        let set = board.set();
        #[cfg(windows)]
        let set = {
            use arboard::SetExtWindows;
            set.exclude_from_history().exclude_from_cloud().exclude_from_monitoring()
        };
        #[cfg(target_os = "macos")]
        let set = {
            use arboard::SetExtApple;
            set.exclude_from_history()
        };
        #[cfg(all(unix, not(target_os = "macos")))]
        let set = {
            use arboard::SetExtLinux;
            set.exclude_from_history()
        };
        if set.text(text).is_ok() {
            self.secret = Some((Zeroizing::new(text.to_owned()), Instant::now()));
        }
    }

    pub fn tick(&mut self, ctx: &egui::Context) {
        if let Some((_, since)) = &self.secret {
            match KEEP.checked_sub(since.elapsed()) {
                Some(left) => ctx.request_repaint_after(left.min(Duration::from_secs(1))),
                None => self.clear(),
            }
        }
    }

    pub fn seconds_left(&self) -> Option<u64> {
        let (_, since) = self.secret.as_ref()?;
        Some(KEEP.saturating_sub(since.elapsed()).as_secs() + 1)
    }

    /// Empties the clipboard, unless something else has been copied since.
    pub fn clear(&mut self) {
        if let (Some(board), Some((secret, _))) = (&mut self.board, self.secret.take())
            && board.get_text().is_ok_and(|now| *secret == Zeroizing::new(now).as_str())
        {
            let _ = board.clear();
        }
    }
}
