//! Discord Rich Presence ("Playing ccx"), on by default, switch off in Settings > Window (`discord_rpc`).
//!
//! One background thread per ccx process ([`start`] from `main`, never with `--mock` and never in tests). It polls the
//! setting, connects to the local Discord client over its IPC pipe when switched on, and drops the connection when
//! switched off. Discord not running is normal: it just retries on the next poll. Only a static line and the elapsed
//! time are shown, never project names, prompts or paths.
//!
//! The application id is ccx's built-in [`APP_ID`]. Power users can override it in Settings > Window (`discord_app_id`)
//! or with `CCX_DISCORD_APP_ID` at launch.

use discord_rich_presence::{activity::{Activity, Assets, Button, Timestamps}, DiscordIpc, DiscordIpcClient};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// ccx's own Discord application id, shipped in the binary so users set nothing up. It is a public identifier, not a
/// secret. The id of the "ccx" application at discord.com/developers/applications (set
/// `CCX_DISCORD_APP_ID` at build time to override it).
const APP_ID: &str = match option_env!("CCX_DISCORD_APP_ID") { Some(id) => id, None => "1579044857345740850" };
/// Cover art and icon, served from the repo (Discord fetches https urls given as image keys).
const COVER: &str = "https://raw.githubusercontent.com/R-unic/ccx/master/assets/brand/discord-rpc-cover.png";
const REPO: &str = "https://github.com/R-unic/ccx";
const RELEASES: &str = "https://github.com/R-unic/ccx/releases";
const POLL: Duration = Duration::from_secs(5);

/// The id to use: the override pasted in Settings, else `CCX_DISCORD_APP_ID`, else the built-in one.
pub fn app_id(setting: &str) -> Option<String> {
    let setting = setting.trim();
    (!setting.is_empty()).then(|| setting.to_owned()).or_else(|| std::env::var("CCX_DISCORD_APP_ID").ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())).or_else(|| (!APP_ID.is_empty()).then(|| APP_ID.to_owned()))
}

/// What the thread asks for on every poll: `(switched on, id pasted in settings)`.
pub fn start(config: impl Fn() -> (bool, String) + Send + 'static) {
    let started = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let activity = move || Activity::new()
        .details("Coding with Claude in ccx")
        .state("Fast desktop client for Claude Code")
        .assets(Assets::new().large_image(COVER).large_text("ccx, a native desktop client for Claude Code"))
        .buttons(vec![Button::new("Releases", RELEASES), Button::new("GitHub", REPO)])
        .timestamps(Timestamps::new().start(started));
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
            match (want, client.as_mut()) {
                (Some(id), None) => {
                    let mut c = DiscordIpcClient::new(&id);
                    if c.connect().is_ok() && c.set_activity(activity()).is_ok() {
                        client = Some((c, id));
                    }
                }
                // Discord quit or the pipe broke: reconnect on the next poll.
                (Some(_), Some((c, _))) => {
                    if c.set_activity(activity()).is_err() {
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
