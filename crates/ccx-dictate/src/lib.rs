//! Voice dictation. On Windows this drives the built-in `Windows.Media.SpeechRecognition` dictation engine
//! (no model to bundle); elsewhere it reports that dictation is unavailable.
//!
//! `Dictation::start` returns at once; recognition runs on a worker thread and reports through the channel.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The microphone is open and listening.
    Listening,
    /// A guess at what is being said right now; replaced by the next `Partial` or by a `Final`.
    Partial(String),
    /// A warning about the audio (muted, too quiet, noisy); dictation keeps running.
    Notice(String),
    /// A finished phrase to insert.
    Final(String),
    /// Dictation stopped on its own or failed; no more events follow.
    Failed(String),
    /// Stopped after `Dictation::stop` (or drop); no more events follow.
    Stopped,
}

/// Joins a dictated phrase onto existing text with one space where needed.
pub fn join(existing_before_cursor: &str, phrase: &str) -> String {
    let phrase = phrase.trim();
    if phrase.is_empty() {
        return String::new();
    }
    match existing_before_cursor.chars().last() {
        Some(c) if !c.is_whitespace() => format!(" {phrase}"),
        _ => phrase.to_owned(),
    }
}

#[cfg(windows)]
mod imp;
#[cfg(not(windows))]
mod imp {
    use super::*;
    use async_channel::Sender;
    pub struct Dictation;
    impl Dictation {
        pub fn start(_: Sender<Event>) -> Result<Self, String> {
            Err("Dictation is only available on Windows".into())
        }
        pub fn stop(self) {}
    }
}

pub use imp::Dictation;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_adds_one_space_only_when_needed() {
        assert_eq!(join("", " hello "), "hello");
        assert_eq!(join("fix", "the bug"), " the bug");
        assert_eq!(join("fix ", "the bug"), "the bug");
        assert_eq!(join("line\n", "next"), "next");
        assert_eq!(join("x", "  "), "");
    }
}
