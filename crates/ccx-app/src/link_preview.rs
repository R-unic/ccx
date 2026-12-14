//! Link hover cards: after a short rest on a link, a small bubble shows the page's embed data (site, title,
//! description, thumbnail). The page is fetched with Windows' own `curl.exe`, hidden, without cookies, with size and
//! time limits, and never from this machine or a private network. Settings > Appearance turns it off.

use crate::theme;
use crate::ui;
#[allow(unused_imports)]
use crate::ui::px;
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::net::Ipv4Addr;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long the pointer rests on a link before the card shows (and before anything is requested).
pub const DELAY: Duration = Duration::from_millis(600);

const PAGE_CAP: u64 = 1_500_000;
const IMAGE_CAP: u64 = 4_000_000;
const CACHE_MAX: usize = 100;
const REDIRECTS: usize = 5;
const USER_AGENT: &str = "Mozilla/5.0 (compatible; LinkPreview/1.0)";

static ENABLED: AtomicBool = AtomicBool::new(true);

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

/// What the card shows for one page.
#[derive(Default)]
pub struct Preview {
    pub site: String,
    pub title: String,
    pub description: String,
    pub image: Option<Arc<Image>>,
}

#[derive(Clone)]
enum Entry {
    Loading,
    Done(Option<Arc<Preview>>),
}

static CACHE: Mutex<BTreeMap<String, Entry>> = Mutex::new(BTreeMap::new());

fn cached(url: &str) -> Option<Entry> {
    CACHE.lock().ok()?.get(url).cloned()
}

fn store(url: &str, e: Entry) {
    if let Ok(mut c) = CACHE.lock() {
        if c.len() >= CACHE_MAX && !c.contains_key(url) {
            c.clear();
        }
        c.insert(url.to_owned(), e);
    }
}

// --- hover state ---

struct Hover {
    /// The text piece and which of its links the pointer is on.
    key: (usize, u32),
    link: usize,
    url: SharedString,
    at: Point<Pixels>,
    generation: u64,
    view: Option<AnyView>,
}

thread_local! {
    static HOVER: RefCell<Option<Hover>> = const { RefCell::new(None) };
    static GENERATION: Cell<u64> = const { Cell::new(0) };
}

fn next_generation() -> u64 {
    GENERATION.with(|g| {
        g.set(g.get() + 1);
        g.get()
    })
}

/// Told by every text piece with links where the pointer is: `over` is the link of piece `key` under it, if any.
/// Returns true when a card that was showing is gone, so the window needs another frame.
pub fn hover(key: (usize, u32), over: Option<(usize, &SharedString)>, at: Point<Pixels>, cx: &mut App) -> bool {
    let armed = HOVER.with(|h| h.borrow().as_ref().map(|h| (h.key, h.link, h.url.clone(), h.view.is_some())));
    match over {
        Some((link, url)) => {
            if armed.as_ref().is_some_and(|(k, l, u, _)| *k == key && *l == link && u == url) {
                return false;
            }
            let shown = armed.is_some_and(|a| a.3);
            let is_web = {
                let l = url.to_ascii_lowercase();
                l.starts_with("http://") || l.starts_with("https://")
            };
            if !ENABLED.load(Ordering::Relaxed) || !is_web {
                HOVER.with(|h| *h.borrow_mut() = None);
                return shown;
            }
            let generation = next_generation();
            let at = point(at.x - px(8.), at.y + px(16.));
            HOVER.with(|h| *h.borrow_mut() = Some(Hover { key, link, url: url.clone(), at, generation, view: None }));
            cx.spawn(async move |cx| {
                cx.background_executor().timer(DELAY).await;
                let _ = cx.update(|cx| show(generation, cx));
            })
            .detach();
            shown
        }
        None => match armed {
            Some((k, _, _, shown)) if k == key => {
                HOVER.with(|h| *h.borrow_mut() = None);
                shown
            }
            _ => false,
        },
    }
}

/// A click or the pointer leaving the window: no card until the pointer finds a link again.
pub fn dismiss() -> bool {
    let generation = next_generation();
    HOVER.with(|h| {
        h.borrow_mut().as_mut().is_some_and(|h| {
            h.generation = generation;
            h.view.take().is_some()
        })
    })
}

fn show(generation: u64, cx: &mut App) {
    let Some(url) = HOVER.with(|h| h.borrow().as_ref().filter(|h| h.generation == generation).map(|h| h.url.clone())) else { return };
    let view: AnyView = cx.new(|_| Card { url: url.clone() }).into();
    HOVER.with(|h| {
        if let Some(h) = h.borrow_mut().as_mut() {
            h.view = Some(view);
        }
    });
    if cached(&url).is_none() {
        store(&url, Entry::Loading);
        cx.spawn(async move |cx| {
            let target = url.to_string();
            let found = cx.background_executor().spawn(async move { fetch(&target) }).await;
            store(&url, Entry::Done(found.map(Arc::new)));
            let _ = cx.update(|cx| cx.refresh_windows());
        })
        .detach();
    }
    cx.refresh_windows();
}

/// The card to hand to `Window::set_tooltip` while piece `key` is prepainted.
pub fn card_for(key: (usize, u32)) -> Option<AnyTooltip> {
    HOVER.with(|h| {
        let h = h.borrow();
        let h = h.as_ref().filter(|h| h.key == key)?;
        Some(AnyTooltip { view: h.view.clone()?, mouse_position: h.at, check_visible_and_update: Rc::new(|_, _, _| true) })
    })
}

// --- the card ---

struct Card {
    url: SharedString,
}

impl Render for Card {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let entry = cached(&self.url);
        let found = match &entry {
            Some(Entry::Done(p)) => p.clone(),
            _ => None,
        };
        let loading = matches!(entry, Some(Entry::Loading));
        let host = host(&self.url).unwrap_or_default();
        let site = found.as_ref().map(|p| p.site.clone()).filter(|s| !s.is_empty()).unwrap_or(host);
        let title = found.as_ref().map(|p| p.title.clone()).unwrap_or_default();
        let description = found.as_ref().map(|p| p.description.clone()).unwrap_or_default();
        // Without embed data the address itself is the useful thing to see.
        let address = (title.is_empty() && description.is_empty()).then(|| clip(&self.url, 200));
        let image = found.as_ref().and_then(|p| p.image.clone());
        div()
            .debug_selector(|| "link-card".into())
            .w(px(340.))
            .p_2()
            .flex()
            .gap_2()
            .rounded(ui::radius(8.))
            .bg(theme::surface())
            .border_1()
            .border_color(theme::border())
            .shadow(theme::elevation(2))
            .font_family(ui::SANS)
            .text_xs()
            .text_color(theme::text())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(div().text_color(theme::dim()).truncate().child(site))
                    .when(!title.is_empty(), |d| d.child(div().font_weight(FontWeight::BOLD).line_clamp(2).child(title)))
                    .when(!description.is_empty(), |d| d.child(div().text_color(theme::dim()).line_clamp(3).child(description)))
                    .children(address.map(|a| div().line_clamp(3).child(a)))
                    .when(loading, |d| d.child(div().text_color(theme::dim()).child("Loading…"))),
            )
            .children(image.map(|i| img(i).flex_none().size(px(64.)).rounded(ui::radius(6.)).object_fit(ObjectFit::Cover)))
    }
}

// --- addresses ---

/// The lower-case host of an http(s) URL; `None` for anything with a user name, an IPv6 literal or odd characters.
fn host(url: &str) -> Option<String> {
    let l = url.to_ascii_lowercase();
    let rest = l.strip_prefix("https://").or_else(|| l.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.contains(['@', '\\', '%', '[']) || authority.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let h = match authority.split_once(':') {
        Some((h, port)) if port.bytes().all(|b| b.is_ascii_digit()) => h,
        Some(_) => return None,
        None => authority,
    };
    let h = h.trim_end_matches('.');
    (!h.is_empty()).then(|| h.to_owned())
}

/// Public web addresses only: hovering a link must not make this machine call itself or a box on the local network.
fn fetchable(url: &str) -> bool {
    let Some(h) = host(url) else { return false };
    if !h.contains('.') || [".local", ".localhost", ".internal", ".lan", ".home.arpa"].iter().any(|s| h.ends_with(s)) {
        return false;
    }
    let last = h.rsplit('.').next().unwrap_or("");
    let numeric = !last.is_empty() && (last.bytes().all(|b| b.is_ascii_digit()) || last.starts_with("0x"));
    !numeric
        || h.parse::<Ipv4Addr>().is_ok_and(|ip| {
            let [a, b, ..] = ip.octets();
            !(ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_broadcast() || ip.is_multicast() || a == 0 || (a == 100 && (64..128).contains(&b)))
        })
}

/// `rel` (a redirect target or image address) resolved against the page it came from.
fn join(base: &str, rel: &str) -> Option<String> {
    let rel = rel.trim();
    let l = rel.to_ascii_lowercase();
    if l.starts_with("http://") || l.starts_with("https://") {
        return Some(rel.to_owned());
    }
    let (scheme, rest) = base.split_once("://")?;
    if let Some(r) = rel.strip_prefix("//") {
        return Some(format!("{scheme}://{r}"));
    }
    // Another scheme (`data:`, `javascript:`): a colon before any slash.
    if rel.is_empty() || rel.split(['/', '?', '#']).next().is_some_and(|s| s.contains(':')) {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    let path = rest[authority.len()..].split(['?', '#']).next().unwrap_or("");
    if rel.starts_with('/') {
        return Some(format!("{scheme}://{authority}{rel}"));
    }
    let dir = path.rfind('/').map_or("/", |i| &path[..=i]);
    Some(format!("{scheme}://{authority}{dir}{rel}"))
}

// --- fetching ---

struct Response<'a> {
    status: u16,
    content_type: String,
    location: Option<String>,
    body: &'a [u8],
}

/// Splits `curl -i` output, skipping interim and proxy header blocks.
fn split_response(mut raw: &[u8]) -> Option<Response<'_>> {
    loop {
        let end = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
        let head = String::from_utf8_lossy(&raw[..end]).into_owned();
        let body = &raw[end + 4..];
        let mut lines = head.split("\r\n");
        let first = lines.next()?;
        if !first.starts_with("HTTP/") {
            return None;
        }
        let status: u16 = first.split_ascii_whitespace().nth(1)?.parse().ok()?;
        if body.starts_with(b"HTTP/") && (status < 200 || first.to_ascii_lowercase().contains("connection established")) {
            raw = body;
            continue;
        }
        let (mut content_type, mut location) = (String::new(), None);
        for l in lines {
            if let Some((k, v)) = l.split_once(':') {
                if k.eq_ignore_ascii_case("content-type") {
                    content_type = v.trim().to_ascii_lowercase();
                } else if k.eq_ignore_ascii_case("location") {
                    location = Some(v.trim().to_owned());
                }
            }
        }
        return Some(Response { status, content_type, location, body });
    }
}

/// `(final address, content type, at most `cap` bytes of body)`.
fn get(url: &str, cap: u64) -> Option<(String, String, Vec<u8>)> {
    let curl = std::path::PathBuf::from(std::env::var_os("SystemRoot")?).join("System32").join("curl.exe");
    let mut url = url.to_owned();
    for _ in 0..=REDIRECTS {
        if !fetchable(&url) {
            return None;
        }
        // `-q` first: ignore any curlrc. Redirects are followed here so each target is checked.
        let spec = ccx_proc::SpawnSpec::new(&curl)
            .args(["-q", "-sS", "-g", "-i", "--compressed", "--max-time", "8", "--proto", "=http,https", "-A", USER_AGENT, "-H", "Accept: text/html,image/*;q=0.9,*/*;q=0.5", "--url"])
            .arg(&url);
        let mut child = ccx_proc::spawn_hidden(&spec).ok()?;
        drop(child.stdin.take());
        let mut out = Vec::new();
        child.stdout.take()?.take(cap + 64 * 1024).read_to_end(&mut out).ok()?;
        child.kill_tree();
        let r = split_response(&out)?;
        match r.status {
            200..=299 => return Some((url, r.content_type, r.body[..r.body.len().min(cap as usize)].to_vec())),
            300..=399 => url = join(&url, &r.location?)?,
            _ => return None,
        }
    }
    None
}

fn thumbnail(bytes: &[u8]) -> Option<Arc<Image>> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8000);
    limits.max_image_height = Some(8000);
    reader.limits(limits);
    let small = reader.decode().ok()?.thumbnail(192, 192);
    let mut out = Cursor::new(Vec::new());
    small.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(Arc::new(Image::from_bytes(ImageFormat::Png, out.into_inner())))
}

fn fetch(url: &str) -> Option<Preview> {
    let (at, content_type, body) = get(url, PAGE_CAP)?;
    let file = || clip(at.split(['?', '#']).next().unwrap_or("").rsplit('/').next().unwrap_or(""), 120);
    if content_type.starts_with("image/") {
        return Some(Preview { site: host(&at)?, title: file(), image: thumbnail(&body), ..Default::default() });
    }
    if !(content_type.is_empty() || content_type.contains("html")) {
        return Some(Preview { site: host(&at)?, title: file(), description: clip(content_type.split(';').next().unwrap_or(""), 80), image: None });
    }
    let meta = parse_meta(&String::from_utf8_lossy(&body));
    let image = meta.image.and_then(|i| join(&at, &i)).and_then(|i| get(&i, IMAGE_CAP)).and_then(|(_, _, b)| thumbnail(&b));
    let p = Preview { site: meta.site, title: meta.title, description: meta.description, image };
    (!(p.title.is_empty() && p.description.is_empty() && p.image.is_none())).then_some(p)
}

// --- embed data ---

#[derive(Default, Debug)]
struct Meta {
    site: String,
    title: String,
    description: String,
    image: Option<String>,
}

fn parse_meta(html: &str) -> Meta {
    // Same byte offsets as `html`.
    let lower = html.to_ascii_lowercase();
    // Open Graph, then Twitter, then the plain HTML tags.
    let mut title: [Option<String>; 3] = Default::default();
    let mut description: [Option<String>; 3] = Default::default();
    let (mut site, mut image) = (None::<String>, None::<String>);
    let mut i = 0;
    while let Some(o) = lower[i..].find('<') {
        i += o;
        let rest = &lower[i..];
        let skip_to = |end: &str| rest.find(end).map_or(rest.len(), |e| e + end.len());
        if rest.starts_with("<!--") {
            i += skip_to("-->");
        } else if rest.starts_with("<script") {
            i += skip_to("</script");
        } else if rest.starts_with("<style") {
            i += skip_to("</style");
        } else if rest.starts_with("<title") {
            if let Some(open) = rest.find('>') {
                if let Some(close) = rest[open..].find("</title") {
                    title[2].get_or_insert_with(|| html[i + open + 1..i + open + close].to_owned());
                }
            }
            i += 1;
        } else if rest.starts_with("<meta") && rest[5..].starts_with(|c: char| c.is_ascii_whitespace()) {
            let (attrs, len) = attributes(&html[i + 5..]);
            i += 5 + len;
            let find = |n: &str| attrs.iter().find(|a| a.0 == n).map(|a| a.1.as_str());
            let (Some(name), Some(content)) = (find("property").or_else(|| find("name")), find("content")) else { continue };
            if content.trim().is_empty() {
                continue;
            }
            let slot = match name.to_ascii_lowercase().as_str() {
                "og:title" => &mut title[0],
                "twitter:title" => &mut title[1],
                "og:description" => &mut description[0],
                "twitter:description" => &mut description[1],
                "description" => &mut description[2],
                "og:site_name" => &mut site,
                "og:image" | "og:image:url" | "og:image:secure_url" | "twitter:image" => &mut image,
                _ => continue,
            };
            slot.get_or_insert_with(|| content.to_owned());
        } else {
            i += 1;
        }
    }
    let text = |v: Option<String>, max| v.map(|s| clip(&decode(&s), max)).unwrap_or_default();
    Meta {
        site: text(site, 60),
        title: text(title.into_iter().flatten().next(), 140),
        description: text(description.into_iter().flatten().next(), 240),
        image: image.map(|s| decode(&s)),
    }
}

/// The attributes of a tag (text starting after its name), and how many bytes they took up to the closing `>`.
fn attributes(s: &str) -> (Vec<(String, String)>, usize) {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let space = |c: u8| c.is_ascii_whitespace();
    while i < b.len() && b[i] != b'>' {
        if space(b[i]) || b[i] == b'/' {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < b.len() && !space(b[i]) && !matches!(b[i], b'=' | b'>' | b'/') {
            i += 1;
        }
        let name = String::from_utf8_lossy(&b[start..i]).to_ascii_lowercase();
        while i < b.len() && space(b[i]) {
            i += 1;
        }
        if i >= b.len() || b[i] != b'=' {
            out.push((name, String::new()));
            continue;
        }
        i += 1;
        while i < b.len() && space(b[i]) {
            i += 1;
        }
        let (from, to) = match b.get(i) {
            Some(&q @ (b'"' | b'\'')) => {
                let from = i + 1;
                let to = b[from..].iter().position(|&c| c == q).map_or(b.len(), |p| from + p);
                i = (to + 1).min(b.len());
                (from, to)
            }
            _ => {
                let from = i;
                while i < b.len() && !space(b[i]) && b[i] != b'>' {
                    i += 1;
                }
                (from, i)
            }
        };
        // Cuts are next to ASCII bytes, so they are character boundaries.
        out.push((name, s[from..to].to_owned()));
    }
    (out, i)
}

/// The character references that turn up in titles and descriptions.
fn decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(a) = rest.find('&') {
        out.push_str(&rest[..a]);
        rest = &rest[a..];
        let c = rest.bytes().take(12).position(|b| b == b';').and_then(|end| {
            let c = match &rest[1..end] {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                "mdash" => '—',
                "ndash" => '–',
                "hellip" => '…',
                "middot" => '·',
                n => {
                    let n = n.strip_prefix('#')?;
                    let v = match n.strip_prefix(['x', 'X']) {
                        Some(h) => u32::from_str_radix(h, 16).ok()?,
                        None => n.parse().ok()?,
                    };
                    char::from_u32(v)?
                }
            };
            Some((c, end + 1))
        });
        let (c, used) = c.unwrap_or(('&', 1));
        out.push(c);
        rest = &rest[used..];
    }
    out.push_str(rest);
    out
}

/// One line of at most `max` characters.
fn clip(s: &str, max: usize) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    match one.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &one[..i]),
        None => one,
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that brings in gpui's own `test` macro.
    use super::{cached, decode, fetch, fetchable, join, parse_meta, split_response, store, Entry, Preview, DELAY, HOVER};
    use gpui::{div, point, px, Context, IntoElement, Modifiers, ParentElement, Render, Styled, TestAppContext, Window};
    use std::sync::Arc;

    #[test]
    fn embed_data_prefers_open_graph() {
        let m = parse_meta(
            r#"<html><head><!-- <meta property="og:title" content="no"> --><script>"<meta property='og:title' content='no'>"</script>
            <title>Plain &amp; simple</title><meta name=description content='Fallback'>
            <META PROPERTY="og:title" CONTENT="The &#x2014; title"/><meta property="og:site_name" content="Site">
            <meta content="/pic.png?a=1&amp;b=2" property="og:image"></head></html>"#,
        );
        assert_eq!(m.title, "The — title");
        assert_eq!(m.description, "Fallback");
        assert_eq!(m.site, "Site");
        assert_eq!(m.image.as_deref(), Some("/pic.png?a=1&b=2"));
        assert_eq!(parse_meta("<title>\n  Only\n  this </title>").title, "Only this");
        assert_eq!(parse_meta("<meta property=\"og:title\" content=\"é").title, "é");
        assert_eq!(decode("a & b &bogus; &#65;"), "a & b &bogus; A");
    }

    #[test]
    fn only_public_web_addresses_are_fetched() {
        for ok in ["https://example.com/a?b#c", "http://8.8.8.8:8080/x", "https://sub.example.co.uk."] {
            assert!(fetchable(ok), "{ok}");
        }
        for no in ["http://localhost:3000", "http://127.0.0.1/", "http://10.0.0.1", "http://192.168.1.1", "http://169.254.169.254/", "http://2130706433", "http://127.1", "http://0x7f.0.0.0x1", "http://[::1]/", "http://printer.local", "http://user@example.com", "file://example.com/x", "http://example.com\\@localhost", "http://%6c%6fcalhost.com"] {
            assert!(!fetchable(no), "{no}");
        }
    }

    #[test]
    fn relative_addresses_resolve_against_the_page() {
        let base = "https://a.example/dir/page?q=/x";
        assert_eq!(join(base, "/i.png").as_deref(), Some("https://a.example/i.png"));
        assert_eq!(join(base, "i.png").as_deref(), Some("https://a.example/dir/i.png"));
        assert_eq!(join(base, "//b.example/i").as_deref(), Some("https://b.example/i"));
        assert_eq!(join(base, "HTTP://c.example").as_deref(), Some("HTTP://c.example"));
        assert_eq!(join("https://a.example", "i").as_deref(), Some("https://a.example/i"));
        assert_eq!(join(base, "data:image/png;base64,AA"), None);
    }

    #[test]
    fn curl_output_splits_into_headers_and_body() {
        let r = split_response(b"HTTP/1.1 200 Connection established\r\n\r\nHTTP/2 302 \r\nLocation: /next\r\nContent-Type: Text/HTML\r\n\r\nbody").unwrap();
        assert_eq!((r.status, r.location.as_deref(), r.content_type.as_str(), r.body), (302, Some("/next"), "text/html", &b"body"[..]));
        assert!(split_response(b"nothing").is_none());
    }

    struct Page;

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let blocks = ccx_md::parse_blocks("[a long link to rest on](https://example.com/hover)");
            div().w(px(400.)).children(blocks.iter().map(|b| crate::md_view::render_one(b, 7)))
        }
    }

    #[gpui::test]
    fn resting_on_a_link_shows_its_card_and_leaving_hides_it(cx: &mut TestAppContext) {
        let url = "https://example.com/hover";
        store(url, Entry::Done(Some(Arc::new(Preview { title: "Example".into(), ..Default::default() }))));
        assert!(cached(url).is_some());
        let (_, cx) = cx.add_window_view(|_, _| Page);
        cx.run_until_parked();
        cx.simulate_mouse_move(point(px(10.), px(8.)), None, Modifiers::default());
        cx.run_until_parked();
        assert!(HOVER.with(|h| h.borrow().is_some()), "the pointer is on the link");
        assert!(cx.debug_bounds("link-card").is_none(), "not before the delay");
        cx.executor().advance_clock(DELAY * 2);
        cx.run_until_parked();
        assert!(cx.debug_bounds("link-card").is_some());
        cx.simulate_mouse_move(point(px(390.), px(300.)), None, Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("link-card").is_none());
    }

    /// `cargo test -p ccx-app live_page -- --ignored --nocapture`: one real request.
    #[test]
    #[ignore = "uses the network"]
    fn live_page_gives_embed_data() {
        let p = fetch("https://github.com/rust-lang/rust").expect("a preview");
        println!("{} | {} | {} | image: {}", p.site, p.title, p.description, p.image.is_some());
        assert!(!p.title.is_empty());
    }
}
