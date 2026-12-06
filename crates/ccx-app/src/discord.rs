//! Discord Rich Presence ("Playing ccx"), opt-in via Settings > Window (`discord_rpc`, off by default).
//!
//! One background thread per ccx process ([`start`] from `main`, never with `--mock` and never in tests). It polls the
//! setting, connects to the local Discord client over its IPC pipe when switched on, and drops the connection when
//! switched off. Discord not running is normal: it just retries on the next poll. Only a static line and the elapsed
//! time are shown, never project names, prompts or paths.
//!
//! The application id comes from Settings > Window (`discord_app_id`), else `CCX_DISCORD_APP_ID`, else the build-time [`APP_ID`].

use discord_rich_presence::{activity::{Activity, Timestamps}, DiscordIpc, DiscordIpcClient};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Build-time application id (optional fallback; normally the id is pasted in Settings > Window).
const APP_ID: &str = "";
const POLL: Duration = Duration::from_secs(5);

/// The id to use: the one pasted in Settings, else `CCX_DISCORD_APP_ID`, else the build-time one.
pub fn app_id(setting: &str) -> Option<String> {
    let setting = setting.trim();
    (!setting.is_empty()).then(|| setting.to_owned()).or_else(|| std::env::var("CCX_DISCORD_APP_ID").ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())).or_else(|| (!APP_ID.is_empty()).then(|| APP_ID.to_owned()))
}

/// What the thread asks for on every poll: `(switched on, id pasted in settings)`.
pub fn start(config: impl Fn() -> (bool, String) + Send + 'static) {
    let started = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let activity = move || Activity::new().details("Coding with Claude").state("in ccx").timestamps(Timestamps::new().start(started));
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
