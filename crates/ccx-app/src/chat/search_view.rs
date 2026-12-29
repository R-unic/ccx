//! Cross-session search (X3): the Ctrl+Shift+F overlay over `ccx-index`, and the background indexer that feeds it
//! (and the usage analytics in `usage_view.rs`).
//!
//! Every query and every index run opens its own SQLite connection on a background thread (WAL lets readers and the
//! one writer work at once), so the UI thread never waits on the database.

use super::*;
use crate::composer::MenuKey;
use ccx_index::{Hit, Index, Options};

pub(super) struct IndexUi {
    pub db: PathBuf,
    pub projects: Option<PathBuf>,
    pub running: bool,
    /// Bumped whenever an index run finishes, so views know to re-query.
    pub version: u64,
    pub last: Option<Result<ccx_index::Progress, String>>,
    pub messages: Option<u64>,
    pub db_bytes: Option<u64>,
    /// Set by Settings > Usage: leave tool results out of the index (needs a rebuild to take effect).
    pub include_tool_results: bool,
    /// Set to stop the running build between files; what was finished is kept and a later run continues from there.
    cancel: Arc<AtomicBool>,
    /// The user paused the build: turn ends and opening search do not restart it, only Resume does.
    pub paused: bool,
    started_once: bool,
}

impl IndexUi {
    pub fn new() -> Self {
        let db = crate::settings::Settings::path().and_then(|p| p.parent().map(|d| d.join("index.db"))).unwrap_or_else(|| std::env::temp_dir().join("ccx-index.db"));
        // Tests set their own folder: indexing the real history here would run it all on the test's thread.
        let projects = if cfg!(test) { None } else { ccx_history::LocalBackend::default_dir() };
        IndexUi { db, projects, running: false, version: 0, last: None, messages: None, db_bytes: None, include_tool_results: true, cancel: Arc::new(AtomicBool::new(false)), paused: false, started_once: false }
    }
}

pub(super) struct SearchUi {
    pub open: bool,
    pub input: Option<Entity<Composer>>,
    pub hits: Vec<Hit>,
    pub sel: usize,
    pub gen: u64,
    pub busy: bool,
    pub error: Option<String>,
    /// The query the current `hits` answer.
    pub shown_for: String,
}

impl SearchUi {
    pub fn new() -> Self {
        SearchUi { open: false, input: None, hits: vec![], sel: 0, gen: 0, busy: false, error: None, shown_for: String::new() }
    }
}

/// Keep the best-first order but put hits of one session together: sessions in the order their best hit appeared,
/// hits inside a session in their original order.
pub(super) fn group_by_session(hits: Vec<Hit>) -> Vec<Hit> {
    let mut order: Vec<String> = Vec::new();
    for h in &hits {
        if !order.contains(&h.session) {
            order.push(h.session.clone());
        }
    }
    let mut out = Vec::with_capacity(hits.len());
    for s in &order {
        out.extend(hits.iter().filter(|h| &h.session == s).cloned());
    }
    out
}

/// `«match»` markers to `(text, highlighted)` runs.
pub(super) fn highlight_runs(s: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut on = false;
    for c in s.chars() {
        match c {
            '«' | '»' => {
                if !cur.is_empty() {
                    out.push((std::mem::take(&mut cur), on));
                }
                on = c == '«';
            }
            c => cur.push(if c == '\n' { ' ' } else { c }),
        }
    }
    if !cur.is_empty() {
        out.push((cur, on));
    }
    out
}

#[cfg(test)]
mod group_tests {
    use super::*;
    use core::prelude::v1::test; // `gpui::*` also exports a `test` macro

    fn hit(session: &str, n: &str) -> Hit {
        Hit { session: session.into(), env: "e".into(), env_name: "e".into(), ts: 0, role: "user".into(), kind: "user".into(), tool: String::new(), uuid: n.into(), snippet: n.into() }
    }

    #[test]
    fn groups_keep_the_best_session_first_and_inner_order() {
        let g = group_by_session(vec![hit("a", "1"), hit("b", "2"), hit("a", "3"), hit("c", "4"), hit("b", "5")]);
        let ids: Vec<&str> = g.iter().map(|h| h.uuid.as_str()).collect();
        assert_eq!(ids, ["1", "3", "2", "5", "4"]);
        assert!(group_by_session(vec![]).is_empty());
    }
}

/// A word from the hit to look for in the loaded transcript: the first highlighted one, else the longest.
fn needle_for(h: &Hit) -> Option<String> {
    let runs = highlight_runs(&h.snippet);
    let words = |hl: bool| runs.iter().filter(|(_, o)| *o == hl).flat_map(|(t, _)| t.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 3).map(str::to_lowercase).collect::<Vec<_>>()).collect::<Vec<_>>();
    words(true).into_iter().next().or_else(|| words(false).into_iter().max_by_key(|w| w.len()))
}

fn human_n(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{:.1}K", n as f64 / 1e3).replace(".0K", "K"),
        1_000_000..=999_999_999 => format!("{:.1}M", n as f64 / 1e6).replace(".0M", "M"),
        _ => format!("{:.2}B", n as f64 / 1e9),
    }
}

pub(super) fn fmt_n(n: u64) -> String {
    human_n(n)
}

/// Who or what a hit comes from, in words: the index's own kinds (`tool_use`, `assistant`) are not meant for people.
fn hit_label(kind: &str, tool: &str) -> String {
    match kind {
        "user" => "You".to_owned(),
        "assistant" => "Reply".to_owned(),
        "peer" => "Another session".to_owned(),
        "tool_use" => format!("{tool} call"),
        "tool_result" => format!("{tool} result"),
        k => format!("{tool} {}", k.replace('_', " ")).trim().to_owned(),
    }
}

impl ChatView {
    // ---- indexer ------------------------------------------------------------------------------------------------

    /// Index whatever is new. Cheap when nothing changed (a stat per history file), so it runs after every turn.
    pub(super) fn index_update(&mut self, cx: &mut Context<Self>) {
        if self.idx.running || self.idx.paused {
            return;
        }
        let Some(dir) = self.idx.projects.clone() else { return };
        self.idx.running = true;
        self.idx.started_once = true;
        let db = self.idx.db.clone();
        let opts = Options { include_tool_results: self.idx.include_tool_results };
        let cancel = self.idx.cancel.clone();
        cancel.store(false, Ordering::Relaxed);
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_executor()
                .spawn(async move {
                    let mut ix = Index::open(&db).map_err(|e| e.to_string())?;
                    let p = ix.update(&dir, opts, &cancel).map_err(|e| e.to_string())?;
                    let n = ix.message_count().map_err(|e| e.to_string())?;
                    Ok::<_, String>((p, n, std::fs::metadata(&db).map(|m| m.len()).ok()))
                })
                .await;
            let _ = this.update(cx, |t, cx| {
                t.idx.running = false;
                match r {
                    Ok((p, n, bytes)) => {
                        t.idx.last = Some(Ok(p));
                        t.idx.messages = Some(n);
                        t.idx.db_bytes = bytes;
                    }
                    Err(e) => t.idx.last = Some(Err(e)),
                }
                t.idx.version += 1;
                if t.gsearch.open {
                    t.search_run(cx);
                }
                if t.usage.open {
                    t.usage_load(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Stop the running build after the current file. Nothing is lost; Resume continues where it stopped.
    pub(super) fn index_pause(&mut self, cx: &mut Context<Self>) {
        self.idx.paused = true;
        self.idx.cancel.store(true, Ordering::Relaxed);
        cx.notify();
    }

    pub(super) fn index_resume(&mut self, cx: &mut Context<Self>) {
        self.idx.paused = false;
        self.index_update(cx);
    }

    /// Throw the index away and build it again (it is derived data).
    pub(super) fn index_rebuild(&mut self, cx: &mut Context<Self>) {
        if self.idx.running {
            return;
        }
        self.idx.paused = false;
        let _ = std::fs::remove_file(&self.idx.db);
        for ext in ["-wal", "-shm"] {
            let mut p = self.idx.db.clone().into_os_string();
            p.push(ext);
            let _ = std::fs::remove_file(p);
        }
        self.idx.messages = None;
        self.index_update(cx);
    }

    // ---- overlay ------------------------------------------------------------------------------------------------

    pub(super) fn toggle_search(&mut self, prefill: Option<&str>, w: &mut Window, cx: &mut Context<Self>) {
        if self.gsearch.open && prefill.is_none() {
            return self.close_search(w, cx);
        }
        if self.gsearch.input.is_none() {
            let input = cx.new(|cx| Composer::new(cx, "Search every session"));
            cx.subscribe(&input, |this, _, ev: &ComposerEvent, cx| match ev {
                ComposerEvent::Changed => this.search_schedule(cx),
                ComposerEvent::Menu(MenuKey::Up) => this.search_move(-1, cx),
                ComposerEvent::Menu(MenuKey::Down) => this.search_move(1, cx),
                ComposerEvent::Menu(MenuKey::Accept) | ComposerEvent::Submit(_) => this.search_open_selected(cx),
                _ => {}
            })
            .detach();
            self.gsearch.input = Some(input);
        }
        self.gsearch.open = true;
        self.only_dialog(pages::Dialog::Search, cx);
        if let Some(input) = self.gsearch.input.clone() {
            input.update(cx, |c, cx| {
                c.menu_open = true;
                if let Some(p) = prefill {
                    c.set_text(p, cx);
                }
            });
            w.focus(&input.focus_handle(cx));
        }
        if !self.idx.started_once || self.idx.version == 0 {
            self.index_update(cx);
        }
        self.search_run(cx);
        cx.notify();
    }

    pub(super) fn close_search(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.gsearch.open = false;
        if let Some(i) = &self.gsearch.input {
            i.update(cx, |c, _| c.menu_open = false);
        }
        w.focus(&self.composer.focus_handle(cx));
        cx.notify();
    }

    fn search_schedule(&mut self, cx: &mut Context<Self>) {
        self.gsearch.gen += 1;
        let gen = self.gsearch.gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(120)).await;
            let _ = this.update(cx, |t, cx| {
                if t.gsearch.gen == gen {
                    t.search_run(cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn search_run(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.gsearch.input.clone() else { return };
        let q = input.read(cx).text().trim().to_owned();
        self.gsearch.gen += 1;
        let gen = self.gsearch.gen;
        self.gsearch.busy = true;
        let db = self.idx.db.clone();
        let codex = self.codex_programs();
        cx.spawn(async move |this, cx| {
            let qq = q.clone();
            let r = cx
                .background_executor()
                .spawn(async move {
                    let mut hits = if db.exists() { Index::open(&db).and_then(|ix| ix.search(&qq, 40)).map_err(|e| e.to_string())? } else { vec![] };
                    for (login, program) in &codex {
                        hits.extend(super::chatgpt_history::codex_overlay_hits(program, *login, &qq));
                    }
                    Ok::<_, String>(hits)
                })
                .await;
            let _ = this.update(cx, |t, cx| {
                if t.gsearch.gen != gen {
                    return;
                }
                t.gsearch.busy = false;
                match r {
                    Ok(h) => {
                        t.gsearch.hits = group_by_session(h);
                        t.gsearch.error = None;
                    }
                    Err(e) => t.gsearch.error = Some(e),
                }
                t.gsearch.shown_for = q;
                t.gsearch.sel = 0;
                cx.notify();
            });
        })
        .detach();
    }

    fn search_move(&mut self, d: i32, cx: &mut Context<Self>) {
        let n = self.gsearch.hits.len();
        if n > 0 {
            self.gsearch.sel = (self.gsearch.sel as i32 + d).rem_euclid(n as i32) as usize;
            cx.notify();
        }
    }

    pub(super) fn search_open_selected(&mut self, cx: &mut Context<Self>) {
        let Some(hit) = self.gsearch.hits.get(self.gsearch.sel).cloned() else { return };
        self.open_hit(&hit, cx);
    }

    /// Open the hit's session and scroll to the message.
    pub(super) fn open_hit(&mut self, hit: &Hit, cx: &mut Context<Self>) {
        if hit.kind == super::chatgpt_history::CODEX_HIT_KIND {
            self.gsearch.open = false;
            if let Some(i) = &self.gsearch.input {
                i.update(cx, |c, _| c.menu_open = false);
            }
            let info = super::chatgpt_history::codex_hit_info(hit);
            let live = self.current_session_id().as_deref() == Some(info.id.as_str()) && self.turns > 0 || self.parked.iter().any(|p| p.session_id().as_deref() == Some(info.id.as_str()));
            if live {
                self.open_saved(info, cx);
            } else {
                self.open_codex_thread(info, super::chatgpt_history::OpenAt { turn: None, find: needle_for(hit) }, cx);
            }
            return cx.notify();
        }
        let Some(root) = self.idx.projects.clone() else { return };
        let Some(path) = ccx_history::session_path(&root, &hit.session) else {
            self.transcript.push_notice(Notice::Error("That session's history file is gone.".into()));
            return cx.notify();
        };
        let meta = std::fs::metadata(&path).ok();
        let info = ccx_history::SessionInfo {
            id: hit.session.clone(),
            path,
            env: ccx_history::Environment::from_path(&hit.env),
            title: hit.env_name.clone(),
            renamed: false,
            last_prompt: None,
            modified: meta.as_ref().and_then(|m| m.modified().ok()).unwrap_or(SystemTime::UNIX_EPOCH),
            bytes: meta.map_or(0, |m| m.len()),
        };
        self.gsearch.open = false;
        if let Some(i) = &self.gsearch.input {
            i.update(cx, |c, _| c.menu_open = false);
        }
        self.open_saved(info, cx);
        let (needle, kind, tool) = (needle_for(hit), hit.kind.clone(), hit.tool.clone());
        let session_path = ccx_history::session_path(&root, &hit.session);
        // The list measures its rows on the next frames; scroll once they exist.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(200)).await;
            let _ = this.update(cx, |t, cx| {
                let mut found = t.find_item(needle.as_deref(), &kind, &tool);
                // Opening a session loads only its last entries; a hit further back needs the whole file.
                if found.is_none() {
                    if let Some(path) = session_path.filter(|_| t.session.is_none() && t.turns == 0) {
                        t.transcript = Transcript::new(Some(t.waker.highlighter(t.uid)));
                        t.user_images.clear();
                        load_history_into_max(&mut t.transcript, &mut t.user_images, &path, FULL_HISTORY);
                        t.live_from = t.transcript.items.len();
                        t.snap.clear();
                        t.starts = vec![0];
                        t.list.reset(0);
                        found = t.find_item(needle.as_deref(), &kind, &tool);
                        t.transcript.push_notice(Notice::Info("Loaded the whole session to reach that message.".into()));
                    }
                }
                if let Some(ix) = found {
                    // Rows were rebuilt if the whole file was loaded; give the list a frame, then scroll.
                    t.scroll_to_item(ix, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Bring transcript item `ix` into view once the list has measured its rows.
    pub(super) fn scroll_to_item(&self, ix: usize, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(150)).await;
            let _ = this.update(cx, |t, cx| {
                if let Some(row) = t.starts.get(ix).copied() {
                    t.list.scroll_to_reveal_item(row);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The first message with `needle` (lower case) in it, whoever wrote it.
    pub(super) fn find_text(&self, needle: &str) -> Option<usize> {
        ["user", "assistant", "peer"].iter().filter_map(|k| self.find_item(Some(needle), k, "")).min()
    }

    /// Index of the loaded transcript item that best matches a hit (kind, tool and one telling word).
    pub(super) fn find_item(&self, needle: Option<&str>, kind: &str, tool: &str) -> Option<usize> {
        let has = |hay: &str| needle.is_none_or(|n| hay.to_lowercase().contains(n));
        self.transcript.items.iter().position(|it| match (it, kind) {
            (Item::User { text }, "user") => has(text),
            // Rows indexed before peer messages had a kind of their own are "user" ones.
            (Item::Peer { text, .. }, "peer" | "user") => has(text),
            (Item::Text { md, .. }, "assistant") => has(&format!("{:?}", md.committed())),
            (Item::Tool(t), "tool_use") => t.name == tool && has(&format!("{} {:?}", t.summary, t.input)),
            (Item::Tool(t), "tool_result") => t.name == tool && has(t.result.as_deref().unwrap_or("")),
            _ => false,
        })
    }

    // ---- view ---------------------------------------------------------------------------------------------------

    pub(super) fn search_overlay(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.gsearch.open {
            return None;
        }
        let input = self.gsearch.input.clone()?;
        let empty_q = self.gsearch.shown_for.is_empty();
        let status = match (&self.idx.last, self.idx.running, self.idx.messages) {
            (_, true, n) => format!("Indexing history…{}", n.map_or(String::new(), |n| format!("  ({} messages so far)", fmt_n(n)))),
            (Some(Err(e)), _, _) => format!("Index error: {e}"),
            (_, _, Some(n)) => format!("{} messages indexed{}", fmt_n(n), self.idx.db_bytes.map_or(String::new(), |b| format!("  ·  index {:.0} MB", b as f64 / 1e6))),
            _ => "Index not built yet".into(),
        };
        let rows = self.gsearch.hits.iter().enumerate().map(|(i, h)| {
            let on = i == self.gsearch.sel;
            let hit = h.clone();
            let when = if h.ts > 0 { ccx_index::day_string(h.ts) } else { String::new() };
            let what = hit_label(&h.kind, &h.tool);
            let first_of_session = i == 0 || self.gsearch.hits[i - 1].session != h.session;
            let in_session = self.gsearch.hits.iter().filter(|x| x.session == h.session).count();
            let when_s = if h.ts > 0 { ccx_index::day_string(h.ts) } else { String::new() };
            div().w_full().flex().flex_col().children(first_of_session.then(|| {
                div().px_3().pt_2().pb_0p5().flex().gap_2().text_xs().text_color(theme::dim()).child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).text_color(theme::text()).child(ui::ellipsis(h.env_name.clone()))).child(format!("{in_session} match{}", if in_session == 1 { "" } else { "es" })).child(when_s)
            })).child(
            div()
                .id(("hit", i))
                .w_full()
                .flex()
                .flex_col()
                .gap_0p5()
                .px_3()
                .py_1p5()
                .rounded(ui::radius(8.))
                .cursor_pointer()
                .when(on, |d| d.bg(theme::selected_bg()))
                .hover(|s| s.bg(theme::selected_bg()))
                .on_click(cx.listener(move |t, _, _, cx| t.open_hit(&hit, cx)))
                .child(div().flex().gap_2().text_xs().text_color(theme::dim()).child(what).child(when))
                .child(
                    // Exactly two lines, so the cut falls between lines and not through the second one.
                    div().w_full().flex().flex_wrap().gap_x_1().line_height(rems(1.25)).overflow_hidden().max_h(rems(2.5)).children(highlight_runs(&h.snippet).into_iter().flat_map(|(t, hl)| {
                        t.split_whitespace().map(|w| w.to_owned()).collect::<Vec<_>>().into_iter().map(move |w| if hl { div().font_weight(FontWeight::BOLD).text_color(theme::accent()).child(w) } else { div().child(w) })
                    })),
                ))
        });
        Some(
            div()
                .id("search-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .justify_center()
                .pt(px(70.))
                .px_4()
                .bg(theme::scrim())
                .on_click(cx.listener(|t, _, w, cx| t.close_search(w, cx)))
                .child(ui::enter(
                    div()
                        .id("search-card")
                        .w(px(760.))
                        .max_w_full()
                        .max_h(px(560.))
                        .flex()
                        .flex_col()
                        .rounded(ui::radius(16.))
                        .overflow_hidden()
                        .bg(theme::bg())
                        .border_1()
                        .border_color(theme::border())
                        .shadow(theme::elevation(3))
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(div().flex().items_center().gap_2().px_4().py_3().border_b_1().border_color(theme::border()).child(ui::glyph("⌕", 16., theme::dim())).child(div().flex_1().min_w_0().child(input)))
                        .child(
                            div()
                                .id("search-results")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .p_2()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .children(rows)
                                .children(self.gsearch.error.clone().map(|e| div().p_3().text_color(theme::danger()).child(e)))
                                .children((self.gsearch.hits.is_empty() && self.gsearch.error.is_none()).then(|| div().p_3().text_color(theme::dim()).child(if empty_q { "Type to search, or use filters: tool:Bash  file:chat.rs  env:ccx  role:user  kind:tool_use  after:2026-11-01  before:2026-12-01" } else if self.idx.running { "No matches so far. History is still being indexed." } else { "No matches." }))),
                        )
                        .child(div().flex().justify_between().px_4().py_2().border_t_1().border_color(theme::border()).text_xs().text_color(theme::dim()).child(if self.idx.running { ui::loading(status) } else { div().child(status) }).child("↑↓ choose  ·  Enter open  ·  Esc close")),
                    "search-in",
                    160,
                    6.,
                )),
        )
    }
}
