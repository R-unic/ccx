//! Discord Rich Presence ("Playing ccx"), on by default, switch off in Settings > Window (`discord_rpc`).
//!
//! One background thread per ccx process ([`start`] from `main`, never with `--mock` and never in tests). It polls the
//! setting, connects to the local Discord client over its IPC pipe when switched on, and drops the connection when
//! switched off. Discord not running is normal: it just retries on the next poll. By default only a static line and the
//! elapsed time are shown. With `discord_details` switched on, the chat view also [`publish`]es the session on screen
//! (title, status, folder name, model); message text and full paths are never sent.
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
/// First line when there is no session title to show.
const HEADLINE: &str = "Coding with Claude in ccx";
/// Hover text of the cover art, with or without session details.
const HOVER: &str = "ccx, a native desktop client for Claude Code";
pub const NEEDS_APPROVAL: &str = "Needs approval";
const POLL: Duration = Duration::from_secs(5);

/// The session on screen, as shown when `discord_details` is on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Presence {
    pub title: String,
    pub status: &'static str,
    /// Folder name only, never the path.
    pub project: String,
    pub model: String,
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

/// Roughly what one line of the profile card shows before Discord cuts it off.
const LINE: usize = 40;

/// `s` on one line of at most `max` characters, cut at a word boundary where there is one.
fn clip(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= max {
        return s;
    }
    let cut: String = s.chars().take(max - 1).collect();
    // Keep the word if cutting at the last space would lose more than half the line.
    let cut = cut.rfind(' ').filter(|&i| i > cut.len() / 2).map_or(cut.as_str(), |i| &cut[..i]);
    format!("{}…", cut.trim_end())
}

/// The activity's two text lines. The cover art's hover text is always [`HOVER`].
fn lines(p: Option<&Presence>) -> (String, String) {
    let Some(p) = p else {
        return (HEADLINE.into(), "Fast desktop client for Claude Code".into());
    };
    // An unnamed session says nothing, and Discord rejects a one-character line.
    let title = if p.title.trim().chars().count() < 2 || p.title == "New session" { HEADLINE.into() } else { clip(&p.title, LINE) };
    let status = if p.working > 1 && p.status != NEEDS_APPROVAL { format!("{} sessions working", p.working) } else { p.status.to_owned() };
    // "Opus · latest" and "(1M)" are picker detail; the family and version are enough here.
    let model = p.model.split(" · ").next().unwrap_or_default().split(" (").next().unwrap_or_default();
    let join = |parts: &[&str]| parts.iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" · ");
    let mut state = join(&[&status, &p.project, model]);
    // Too long: the model goes first, then the folder name is shortened.
    if state.chars().count() > LINE {
        state = clip(&join(&[&status, &p.project]), LINE);
    }
    (title, state)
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
            let (details, state) = lines(SHOWN.lock().ok().and_then(|p| p.clone()).as_ref());
            let activity = || Activity::new()
                .details(details.as_str())
                .state(state.as_str())
                .assets(Assets::new().large_image(COVER).large_text(HOVER))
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
        assert_eq!(lines(None).0, HEADLINE);
        let p = Presence { title: "Fix the parser".into(), status: "Working", project: "ccx".into(), model: "Sonnet 5.5 (1M)".into(), sessions: 3, working: 1 };
        assert_eq!(lines(Some(&p)), ("Fix the parser".into(), "Working · ccx · Sonnet 5.5".into()));
        let busy = Presence { working: 3, model: "Opus · latest".into(), ..p.clone() };
        assert_eq!(lines(Some(&busy)).1, "3 sessions working · ccx · Opus");
        let blocked = Presence { status: NEEDS_APPROVAL, ..busy };
        assert_eq!(lines(Some(&blocked)).1, "Needs approval · ccx · Opus");
    }

    #[test]
    fn presence_lines_fit() {
        let long = Presence { title: "refine the rpc details to make sure hovering the icon still works".into(), status: "Working", project: "a-rather-long-folder-name".into(), model: "Sonnet 5.5".into(), ..Default::default() };
        assert_eq!(lines(Some(&long)), ("refine the rpc details to make sure…".into(), "Working · a-rather-long-folder-name".into()));
        let unnamed = Presence { title: "New session".into(), status: "Idle", project: "x".repeat(200), ..Default::default() };
        let (title, state) = lines(Some(&unnamed));
        assert_eq!((title.as_str(), state.chars().count()), (HEADLINE, LINE));
    }
}
