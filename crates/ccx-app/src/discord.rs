//! Discord Rich Presence ("Playing ccx"), on by default, switch off in Settings > Window (`discord_rpc`).
//!
//! One background thread per ccx process ([`start`] from `main`, never with `--mock` and never in tests). It polls the
//! setting, connects to the local Discord client over its IPC pipe when switched on, and drops the connection when
//! switched off. Discord not running is normal: it just retries on the next poll. By default only a static line and the
//! elapsed time are shown. With `discord_details` switched on, the chat view also [`publish`]es the session on screen
//! (title, status, folder name, model, context use); message text and full paths are never sent.
//!
//! The application id is ccx's built-in [`APP_ID`]. Power users can override it in Settings > Window (`discord_app_id`)
//! or with `CCX_DISCORD_APP_ID` at launch.

use discord_rich_presence::{activity::{Activity, Assets, Button, Timestamps}, DiscordIpc, DiscordIpcClient};
use std::{sync::Mutex, time::{Duration, SystemTime, UNIX_EPOCH}};

/// ccx's own Discord application id, shipped in the binary so users set nothing up. It is a public identifier, not a
/// secret. The id of the "ccx" application at discord.com/developers/applications (set
/// `CCX_DISCORD_APP_ID` at build time to override it).
const APP_ID: &str = match option_env!("CCX_DISCORD_APP_ID") { Some(id) => id, None => "1579044857345740850" };
/// Cover art and icon, served from the repo (Discord fetches https urls given as image keys).
const COVER: &str = "https://raw.githubusercontent.com/R-unic/ccx/master/assets/brand/discord-rpc-cover.png";
const REPO: &str = "https://github.com/R-unic/ccx";
const RELEASES: &str = "https://github.com/R-unic/ccx/releases";
const POLL: Duration = Duration::from_secs(5);

/// The session on screen, as shown when `discord_details` is on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Presence {
    pub title: String,
    pub status: &'static str,
    /// Folder name only, never the path.
    pub project: String,
    pub model: String,
    /// Share of the context window in use, percent.
    pub context: Option<u8>,
    pub prompts: u64,
    pub sessions: usize,
    pub working: usize,
}

static SHOWN: Mutex<Option<Presence>> = Mutex::new(None);

/// Called by the chat view after every pump; the thread picks it up on its next poll.
pub fn publish(p: Option<Presence>) {
    if let Ok(mut shown) = SHOWN.lock() {
        *shown = p;
    }
}

/// Discord rejects fields over 128 characters.
fn clip(s: String) -> String {
    if s.chars().count() > 128 { format!("{}…", s.chars().take(127).collect::<String>()) } else { s }
}

/// The activity's (first line, second line, cover art hover text).
fn lines(p: Option<&Presence>) -> (String, String, String) {
    let Some(p) = p else {
        return ("Coding with Claude in ccx".into(), "Fast desktop client for Claude Code".into(), "ccx, a native desktop client for Claude Code".into());
    };
    let join = |parts: &[String]| parts.iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" · ");
    let plural = |n: u64, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    let context = p.context.map_or(String::new(), |c| format!("{c}% context"));
    let state = join(&[p.status.to_owned(), p.project.clone(), p.model.clone(), context]);
    let prompts = if p.prompts > 0 { plural(p.prompts, "prompt") } else { String::new() };
    let sessions = if p.sessions > 1 { format!("{}, {} working", plural(p.sessions as u64, "session"), p.working) } else { String::new() };
    let hover = join(&[prompts, sessions]);
    let hover = if hover.is_empty() { "ccx, a native desktop client for Claude Code".into() } else { hover };
    // Discord also rejects a one-character first line.
    let title = if p.title.chars().count() < 2 { "Coding with Claude in ccx".into() } else { p.title.clone() };
    (clip(title), clip(state), clip(hover))
}

/// The id to use: the override pasted in Settings, else `CCX_DISCORD_APP_ID`, else the built-in one.
pub fn app_id(setting: &str) -> Option<String> {
    let setting = setting.trim();
    (!setting.is_empty()).then(|| setting.to_owned()).or_else(|| std::env::var("CCX_DISCORD_APP_ID").ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())).or_else(|| (!APP_ID.is_empty()).then(|| APP_ID.to_owned()))
}

/// What the thread asks for on every poll: `(switched on, id pasted in settings)`.
pub fn start(config: impl Fn() -> (bool, String) + Send + 'static) {
    let started = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let spawned = std::thread::Builder::new().name("discord-rpc".into()).spawn(move || {
        let mut client: Option<(DiscordIpcClient, String)> = None;
        loop {
            let (on, pasted) = config();
            let want = if on { app_id(&pasted) } else { None };
            // Switched off, or a different id: drop the current connection first.
            if client.as_ref().is_some_and(|(_, cur)| want.as_ref() != Some(cur)) {
                if let Some((mut c, _)) = client.take() {
                    let _ = c.clear_activity();
                    let _ = c.close();
                }
            }
            let (details, state, hover) = lines(SHOWN.lock().ok().and_then(|p| p.clone()).as_ref());
            let activity = || Activity::new()
                .details(details.as_str())
                .state(state.as_str())
                .assets(Assets::new().large_image(COVER).large_text(hover.as_str()))
                .buttons(vec![Button::new("Releases", RELEASES), Button::new("GitHub", REPO)])
                .timestamps(Timestamps::new().start(started));
            // Read Discord's reply each time, so replies do not pile up unread in the pipe.
            let send = |c: &mut DiscordIpcClient| c.set_activity(activity()).and_then(|()| c.recv()).is_ok();
            match (want, client.as_mut()) {
                (Some(id), None) => {
                    let mut c = DiscordIpcClient::new(&id);
                    if c.connect().is_ok() && send(&mut c) {
                        client = Some((c, id));
                    }
                }
                // Discord quit or the pipe broke: reconnect on the next poll.
                (Some(_), Some((c, _))) => {
                    if !send(c) {
                        client = None;
                    }
                }
                (None, _) => {}
            }
            std::thread::sleep(POLL);
        }
    });
    if spawned.is_err() {
        ccx_log::info!("could not start the Discord presence thread");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presence_lines() {
        assert_eq!(lines(None).0, "Coding with Claude in ccx");
        let p = Presence { title: "Fix the parser".into(), status: "Working", project: "ccx".into(), model: "Sonnet 5.5".into(), context: Some(42), prompts: 1, sessions: 3, working: 2 };
        assert_eq!(lines(Some(&p)), ("Fix the parser".into(), "Working · ccx · Sonnet 5.5 · 42% context".into(), "1 prompt · 3 sessions, 2 working".into()));
        let bare = Presence { title: "x".repeat(200), status: "Idle", sessions: 1, ..Default::default() };
        let (title, state, hover) = lines(Some(&bare));
        assert_eq!((title.chars().count(), state.as_str(), hover.as_str()), (128, "Idle", "ccx, a native desktop client for Claude Code"));
    }
}
