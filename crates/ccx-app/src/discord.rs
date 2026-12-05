//! Discord Rich Presence ("Playing ccx"), opt-in via Settings > Window (`discord_rpc`, off by default).
//!
//! One background thread per ccx process ([`start`] from `main`, never with `--mock` and never in tests). It polls the
//! setting, connects to the local Discord client over its IPC pipe when switched on, and drops the connection when
//! switched off. Discord not running is normal: it just retries on the next poll. Only a static line and the elapsed
//! time are shown, never project names, prompts or paths.
//!
//! The Discord application id comes from `CCX_DISCORD_APP_ID` or, failing that, the build-time [`APP_ID`].

use discord_rich_presence::{activity::{Activity, Timestamps}, DiscordIpc, DiscordIpcClient};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Build-time application id (create one at discord.com/developers and set it here or via `CCX_DISCORD_APP_ID`).
const APP_ID: &str = "";
const POLL: Duration = Duration::from_secs(15);

pub fn app_id() -> Option<String> {
    std::env::var("CCX_DISCORD_APP_ID").ok().filter(|s| !s.trim().is_empty()).or_else(|| (!APP_ID.is_empty()).then(|| APP_ID.to_owned()))
}

pub fn start(enabled: impl Fn() -> bool + Send + 'static) {
    let Some(id) = app_id() else { return };
    let started = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let spawned = std::thread::Builder::new().name("discord-rpc".into()).spawn(move || {
        let mut client: Option<DiscordIpcClient> = None;
        loop {
            match (enabled(), client.is_some()) {
                (true, false) => {
                    let mut c = DiscordIpcClient::new(&id);
                    let act = Activity::new().details("Coding with Claude").state("in ccx").timestamps(Timestamps::new().start(started));
                    if c.connect().is_ok() && c.set_activity(act).is_ok() {
                        client = Some(c);
                    }
                }
                (false, true) => {
                    if let Some(mut c) = client.take() {
                        let _ = c.clear_activity();
                        let _ = c.close();
                    }
                }
                // Discord quit or the pipe broke: reconnect on the next poll.
                (true, true) => {
                    if client.as_mut().is_some_and(|c| c.set_activity(Activity::new().details("Coding with Claude").state("in ccx").timestamps(Timestamps::new().start(started))).is_err()) {
                        client = None;
                    }
                }
                (false, false) => {}
            }
            std::thread::sleep(POLL);
        }
    });
    if spawned.is_err() {
        ccx_log::info!("could not start the Discord presence thread");
    }
}
