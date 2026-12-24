//! SWARM-RUN-01: one question, a list of allowed sites, many workers.
//!
//! The plan is split into scopes (one page for one question). Workers claim
//! a scope on the swarm ledger before they read it, so two workers, or two
//! `nexus` processes on this machine, never read the same page for the same
//! question. A worker that dies keeps its scope only until its lease ends.
//!
//! The run goes level by level: all pages of one depth, then the next depth
//! chosen from what they linked to. That makes the pages that are read, and
//! the digest, the same for 1 worker and for 16.
//!
//! No model runs here. Page text is data: it can add a link to follow inside
//! the allowed sites and limits, and nothing else.

pub mod cli;
pub mod facts;
pub mod net;
pub mod page;
pub mod store;
#[cfg(test)]
mod tests;

pub use facts::digest;
pub use net::Fetch;
#[cfg(test)]
use net::Got;

use crate::bundle::site_matches_origin;
use crate::ledger::{self, ClaimError, NoteKind};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use url::Url;

pub const MAX_WORKERS: usize = 16;
pub const MAX_PAGES: usize = 500;
pub const MAX_DEPTH: usize = 5;
pub const MAX_SECONDS: u64 = 1800;
const PAGE_WAIT: Duration = Duration::from_secs(15);
/// A page kept for this question is read again after a day.
const FRESH_SECS: u64 = 86_400;
/// Pages whose addresses differ only in digits, per site: ends calendars.
const PER_SHAPE: usize = 8;
/// A site that asks for longer pauses than this is left alone.
const MAX_GAP_MS: u64 = 30_000;

#[derive(Debug, Clone)]
pub struct Plan {
    pub question: String,
    pub starts: Vec<Url>,
    pub sites: Vec<String>,
    pub workers: usize,
    pub depth: usize,
    pub pages: usize,
    pub seconds: u64,
    /// Pause between two requests to one site.
    pub gap_ms: u64,
    pub lease_secs: u64,
    pub ledger: PathBuf,
}

impl Plan {
    pub fn new(question: &str, starts: &[String], sites: &[String]) -> Result<Self, String> {
        if question.len() > 512 || facts::terms(question).is_empty() {
            return Err("SWARM_QUESTION_INVALID".into());
        }
        let mut sites = sites.to_vec();
        let mut urls = Vec::new();
        for raw in starts {
            let u = Url::parse(raw)
                .ok()
                .and_then(|u| page::clean(&u, raw))
                .filter(|u| matches!(u.host(), Some(url::Host::Domain(_))))
                .ok_or("SWARM_START_INVALID")?;
            if urls.len() == 50 {
                return Err("SWARM_START_INVALID".into());
            }
            urls.push(u);
        }
        if urls.is_empty() {
            return Err("SWARM_START_INVALID".into());
        }
        if sites.is_empty() {
            sites = urls
                .iter()
                .map(|u| u.origin().ascii_serialization())
                .collect();
        }
        if sites.iter().any(|s| !crate::bundle::valid_site_pattern(s)) {
            return Err("SWARM_SITE_INVALID".into());
        }
        let plan = Self {
            question: question.to_string(),
            starts: urls,
            sites,
            workers: 4,
            depth: 2,
            pages: 40,
            seconds: 120,
            gap_ms: 1000,
            lease_secs: 60,
            ledger: ledger::ledger_path(),
        };
        if plan.starts.iter().any(|u| !plan.inside(u)) {
            return Err("SWARM_START_OUTSIDE_SITES".into());
        }
        Ok(plan)
    }

    fn check(&self) -> Result<(), String> {
        let ok = (1..=MAX_WORKERS).contains(&self.workers)
            && (1..=MAX_PAGES).contains(&self.pages)
            && self.depth <= MAX_DEPTH
            && (1..=MAX_SECONDS).contains(&self.seconds);
        ok.then_some(()).ok_or_else(|| "SWARM_LIMIT_INVALID".into())
    }

    fn inside(&self, u: &Url) -> bool {
        let (Some(host), Some(port)) = (u.host_str(), u.port_or_known_default()) else {
            return false;
        };
        self.sites
            .iter()
            .any(|s| site_matches_origin(s, u.scheme(), host, port))
    }

    /// The question's own mark, as the ledger writes it into a scope.
    pub fn key(&self) -> Result<String, String> {
        let k = ledger::scope_key("http://x.test/", Some(&self.question))?;
        Ok(k.rsplit('#').next().unwrap_or_default().to_string())
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub workers: usize,
    /// Requests sent for pages (robots.txt not counted).
    pub fetched: usize,
    pub reused: usize,
    pub bytes_read: u64,
    /// Why pages gave no evidence, by reason.
    pub refused: BTreeMap<String, usize>,
    pub outside_links: usize,
    pub skipped_links: usize,
    pub dead_workers: usize,
    /// Pages planned but not finished when the run stopped.
    pub pending: usize,
    /// done | page_limit | time_limit
    pub stopped: &'static str,
}

/// (action, scheme, host, port), asked again before every page.
pub type Permit<'a> = &'a (dyn Fn(&str, &str, &str, u16) -> Result<(), String> + Sync);

struct Site {
    next: Instant,
    gap: Duration,
    robots: Arc<OnceLock<net::Robots>>,
    refusals: usize,
    closed: bool,
}

struct Item {
    url: Url,
    not_before: Instant,
    tries: usize,
}

struct Wave {
    queue: Vec<(usize, Item)>,
    running: usize,
    done: Vec<Option<Done>>,
    sites: HashMap<String, Site>,
    dead: usize,
}

enum Done {
    Page {
        page: Box<store::Page>,
        reused: bool,
    },
    /// Nothing kept; `asked` when a request was sent.
    Refused { code: String, asked: bool },
    /// Someone else holds this page.
    Held,
}

/// Links that could change something or lead into an account.
fn risky(u: &Url) -> bool {
    const WORDS: [&str; 22] = [
        "logout",
        "signout",
        "login",
        "signin",
        "signup",
        "register",
        "account",
        "password",
        "cart",
        "checkout",
        "buy",
        "order",
        "pay",
        "delete",
        "remove",
        "unsubscribe",
        "subscribe",
        "vote",
        "confirm",
        "accept",
        "approve",
        "cancel",
    ];
    let whole = format!("{}?{}", u.path(), u.query().unwrap_or("")).to_ascii_lowercase();
    whole
        .replace("log-out", "logout")
        .replace("sign-in", "signin")
        .replace("sign-up", "signup")
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| WORDS.contains(&w))
}

fn is_file(u: &Url) -> bool {
    let p = u.path().to_ascii_lowercase();
    let ext = p.rsplit('/').next().and_then(|n| n.rsplit_once('.'));
    ext.is_some_and(|(_, e)| {
        matches!(
            e,
            "pdf"
                | "zip"
                | "gz"
                | "jpg"
                | "jpeg"
                | "png"
                | "gif"
                | "webp"
                | "svg"
                | "mp3"
                | "mp4"
                | "css"
                | "js"
                | "json"
                | "xml"
                | "exe"
                | "dmg"
                | "doc"
                | "docx"
                | "xls"
                | "xlsx"
        )
    })
}

fn shape(u: &Url) -> String {
    let mut out = u.origin().ascii_serialization();
    for c in u.path().chars().chain(u.query().unwrap_or("").chars()) {
        if !c.is_ascii_digit() {
            out.push(c);
        } else if !out.ends_with('0') {
            out.push('0');
        }
    }
    out
}

fn now() -> u64 {
    crate::schedule::now_unix()
}

struct Run<'a> {
    plan: &'a Plan,
    net: &'a dyn Fetch,
    permit: Permit<'a>,
    until: Instant,
    wave: Mutex<Wave>,
    id: String,
}

impl Run<'_> {
    fn lock(&self) -> std::sync::MutexGuard<'_, Wave> {
        self.wave.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn may(&self, u: &Url) -> Result<(), String> {
        let host = u.host_str().ok_or("SWARM_START_INVALID")?;
        let port = u.port_or_known_default().ok_or("SWARM_START_INVALID")?;
        for action in ["navigate", "extract"] {
            (self.permit)(action, u.scheme(), host, port)?;
        }
        Ok(())
    }

    fn wait(&self) -> Duration {
        PAGE_WAIT.min(self.until.saturating_duration_since(Instant::now()))
    }

    fn robots(&self, u: &Url) -> net::Robots {
        let Ok(mut at) = u.join("/robots.txt") else {
            return net::Robots::closed();
        };
        for _ in 0..3 {
            let got = match self.net.get(&at, self.wait()) {
                Ok(g) => g,
                Err(_) => return net::Robots::closed(),
            };
            match got.status {
                200..=299 => return net::Robots::parse(&String::from_utf8_lossy(&got.body)),
                300..=399 => {
                    let to = got.location.and_then(|l| page::clean(&at, &l));
                    match to.filter(|t| self.plan.inside(t) && self.may(t).is_ok()) {
                        Some(t) => at = t,
                        None => return net::Robots::closed(),
                    }
                }
                429 => return net::Robots::closed(),
                400..=499 => return net::Robots::default(),
                _ => return net::Robots::closed(),
            }
        }
        net::Robots::closed()
    }

    /// The next page whose site may be asked now, or how long to wait.
    fn take(&self) -> Result<(usize, Item), Option<Duration>> {
        let mut w = self.lock();
        let now = Instant::now();
        if now >= self.until || (w.queue.is_empty() && w.running == 0) {
            return Err(None);
        }
        let ready = |w: &Wave, it: &Item| {
            let site = w.sites.get(&it.url.origin().ascii_serialization());
            it.not_before.max(site.map_or(now, |s| s.next))
        };
        let best =
            (0..w.queue.len()).min_by_key(|i| (ready(&w, &w.queue[*i].1).max(now), w.queue[*i].0));
        let Some(best) = best else {
            return Err(Some(Duration::from_millis(5)));
        };
        let at = ready(&w, &w.queue[best].1);
        if at > now {
            return Err(Some((at - now).min(Duration::from_millis(50))));
        }
        let got = w.queue.swap_remove(best);
        w.running += 1;
        let gap = Duration::from_millis(self.plan.gap_ms);
        let site = w
            .sites
            .entry(got.1.url.origin().ascii_serialization())
            .or_insert_with(|| Site {
                next: now,
                gap,
                robots: Default::default(),
                refusals: 0,
                closed: false,
            });
        site.next = now + site.gap;
        Ok(got)
    }

    fn work(&self, n: usize) {
        let mut life = 0;
        loop {
            let (i, item) = match self.take() {
                Ok(got) => got,
                Err(Some(d)) => {
                    std::thread::sleep(d);
                    continue;
                }
                Err(None) => return,
            };
            let agent = format!("swarm-{}-w{n}-{life}", self.id);
            let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.one(&item.url, &agent)
            }));
            let mut w = self.lock();
            w.running -= 1;
            let again = |w: &mut Wave, mut item: Item, ms| {
                item.not_before = Instant::now() + Duration::from_millis(ms);
                w.queue.push((i, item));
            };
            match out {
                Ok(Done::Held) => again(&mut w, item, 250),
                Ok(done) => w.done[i] = Some(done),
                Err(_) => {
                    // The dead worker's lease stands until it ends; a new
                    // worker takes its seat under a new name.
                    w.dead += 1;
                    life += 1;
                    if item.tries < 2 {
                        let tries = item.tries + 1;
                        again(&mut w, Item { tries, ..item }, 250);
                    } else {
                        w.done[i] = Some(Done::Refused {
                            code: "SWARM_WORKER_DIED".into(),
                            asked: false,
                        });
                    }
                }
            }
        }
    }

    fn one(&self, url: &Url, agent: &str) -> Done {
        let refused = |code: String| Done::Refused { code, asked: false };
        if let Err(code) = self.may(url) {
            return refused(code);
        }
        if let Some(done) = self.kept(url, agent) {
            return done;
        }
        let origin = url.origin().ascii_serialization();
        let (robots, closed) = {
            let w = self.lock();
            let s = &w.sites[&origin];
            (s.robots.clone(), s.closed)
        };
        if closed {
            return refused("SWARM_SITE_CLOSED".into());
        }
        let rules = robots.get_or_init(|| self.robots(url));
        let mut path = url.path().to_string();
        if let Some(q) = url.query() {
            path = format!("{path}?{q}");
        }
        if !rules.allows(&path) {
            return refused("SWARM_ROBOTS".into());
        }
        if rules.delay_ms > MAX_GAP_MS {
            return refused("SWARM_SITE_WANTS_SLOWER".into());
        }
        if let Some(s) = self.lock().sites.get_mut(&origin) {
            s.gap = s.gap.max(Duration::from_millis(rules.delay_ms));
        }
        let scope = match ledger::scope_key(url.as_str(), Some(&self.plan.question)) {
            Ok(s) => s,
            Err(e) => return refused(e),
        };
        let path = &self.plan.ledger;
        let claimed = ledger::with_locked_ledger(path, |l| {
            match l.claim(agent, &scope, self.plan.lease_secs, now()) {
                Ok(note) => Ok((true, Some(note))),
                Err(ClaimError::Conflict(_)) => Ok((false, None)),
                Err(ClaimError::Invalid(e)) => Err(e),
            }
        });
        match claimed {
            Ok(true) => {}
            Ok(false) => return Done::Held,
            Err(e) => return refused(e),
        }
        // Another process may have finished it just before this claim.
        let done = match self.kept(url, agent) {
            Some(done) => done,
            None => self.ask(url, &origin, &scope, agent),
        };
        let _ =
            ledger::with_locked_ledger(path, |l| Ok(((), Some(l.release(agent, &scope, now())?))));
        done
    }

    fn kept(&self, url: &Url, agent: &str) -> Option<Done> {
        let page = store::load(self.plan, url.as_str())?;
        if now().saturating_sub(page.ts) > FRESH_SECS {
            return None;
        }
        // The first reader may have died between keeping the page and
        // writing its facts; writing them twice is not possible.
        if let Err(code) = post(self.plan, &page, agent) {
            return Some(Done::Refused { code, asked: false });
        }
        Some(Done::Page {
            page: Box::new(page),
            reused: true,
        })
    }

    fn ask(&self, url: &Url, origin: &str, scope: &str, agent: &str) -> Done {
        let got = self.net.get(url, self.wait());
        let mut page = store::Page {
            url: url.to_string(),
            ts: now(),
            ..Default::default()
        };
        // What will not change by asking again soon is kept as a refusal.
        let (code, keep) = match &got {
            Err(e) => (
                e.as_str(),
                matches!(&**e, "SWARM_PAGE_TOO_LARGE" | "SWARM_PRIVATE_ADDRESS"),
            ),
            Ok(g) => {
                page.bytes = g.body.len() as u64;
                let readable = g.kind.is_empty()
                    || ["text/html", "text/plain", "application/xhtml"]
                        .iter()
                        .any(|k| g.kind.starts_with(k));
                match g.status {
                    200..=299 if readable => ("", true),
                    200..=299 => ("SWARM_NOT_A_PAGE", true),
                    300..=399 => {
                        page.to = g
                            .location
                            .as_ref()
                            .and_then(|l| page::clean(url, l))
                            .map(String::from);
                        ("SWARM_MOVED", true)
                    }
                    429 | 503 => ("SWARM_SITE_BUSY", false),
                    401 | 403 | 451 => ("SWARM_REFUSED_BY_SITE", true),
                    400..=499 => ("SWARM_PAGE_MISSING", true),
                    _ => ("SWARM_SITE_ERROR", false),
                }
            }
        };
        if matches!(code, "SWARM_SITE_BUSY" | "SWARM_REFUSED_BY_SITE") {
            if let Some(s) = self.lock().sites.get_mut(origin) {
                s.refusals += 1;
                s.closed |= code == "SWARM_SITE_BUSY" || s.refusals >= 3;
            }
        }
        if let (true, Ok(g)) = (code.is_empty(), &got) {
            let body = if g.kind.contains("8859-1") || g.kind.contains("1252") {
                g.body.iter().map(|b| *b as char).collect()
            } else {
                String::from_utf8_lossy(&g.body).into_owned()
            };
            if g.kind.starts_with("text/plain") {
                page.text = page::redact(&body);
            } else {
                let p = page::parse(&body, url);
                page.refused = p.noindex.then(|| "SWARM_NOINDEX".into());
                (page.title, page.text) = (p.title, p.text);
                (page.links, page.canonical) = (p.links, p.canonical);
            }
            if page.text.trim().is_empty() {
                // Pages that a script builds need a browser.
                page.refused = Some("SWARM_NO_TEXT".into());
            } else if facts::gives_orders(&page.text) {
                page.refused = Some("SWARM_PAGE_GIVES_ORDERS".into());
            }
            page.hash = ledger::extract_hash(&page.text);
        } else {
            page.refused = Some(code.to_string());
            if code != "SWARM_MOVED" {
                let _ = ledger::with_locked_ledger(&self.plan.ledger, |l| {
                    let n = l.note(NoteKind::Fail, agent, scope, Some(code), None, None, now())?;
                    Ok(((), Some(n)))
                });
            }
        }
        let kept = if keep {
            let known = match page.refused {
                Some(_) => Ok(()),
                None => vouch(self.plan, &page),
            };
            known
                .and_then(|()| store::save(self.plan, &page))
                .and_then(|()| post(self.plan, &page, agent))
        } else {
            Err(code.to_string())
        };
        match kept {
            Ok(()) => Done::Page {
                page: Box::new(page),
                reused: false,
            },
            Err(code) => Done::Refused { code, asked: true },
        }
    }
}

fn post_quote(plan: &Plan, page: &store::Page, agent: &str, quote: &str) -> Result<(), String> {
    // The ledger refuses a hash that no fetch recorded, so a page file
    // edited by hand cannot become evidence here.
    if ledger::extract_hash(&page.text) != page.hash {
        return Err("SWARM_PAGE_CHANGED".into());
    }
    let scope = ledger::scope_key(&page.url, Some(&plan.question))?;
    ledger::with_locked_ledger(&plan.ledger, |l| {
        let there = l.notes().iter().any(|n| {
            n.kind == NoteKind::Fact
                && n.scope == scope
                && n.extract_hash.as_deref() == Some(&page.hash)
                && n.text.as_deref() == Some(quote)
        });
        if there {
            return Ok(((), None));
        }
        let (url, hash) = (Some(page.url.as_str()), Some(page.hash.as_str()));
        let n = l.note(NoteKind::Fact, agent, &scope, Some(quote), url, hash, now())?;
        Ok(((), Some(n)))
    })
}

/// Only a fetch calls this: it records that Nexus read this text there.
fn vouch(plan: &Plan, page: &store::Page) -> Result<(), String> {
    let registry = ledger::registry_path_for(&plan.ledger);
    ledger::record_extract(&registry, &page.url, &page.text, false, page.ts).map(|_| ())
}

fn post(plan: &Plan, page: &store::Page, agent: &str) -> Result<(), String> {
    if page.refused.is_some() {
        return Ok(());
    }
    let quotes = facts::pick(&page.text, &plan.question);
    if quotes.is_empty() {
        return Ok(());
    }
    quotes
        .iter()
        .try_for_each(|q| post_quote(plan, page, agent, q))
}

/// The place for the user's own AI: it may add a quote the rules missed.
/// It cannot add words that are not on a page this question has read.
pub fn add_quote(plan: &Plan, agent: &str, url: &str, quote: &str) -> Result<(), String> {
    let page = store::load(plan, url).ok_or("SWARM_PAGE_NOT_READ")?;
    if let Some(code) = page.refused {
        return Err(code);
    }
    let quote = quote.trim();
    let whole = (12..=400).contains(&quote.len()) && !quote.contains(page::REMOVED);
    if !whole || quote.contains('\n') || !page.text.contains(quote) {
        return Err("SWARM_QUOTE_NOT_ON_PAGE".into());
    }
    post_quote(plan, &page, agent, quote)
}

pub fn run(plan: &Plan, net: &dyn Fetch, permit: Permit) -> Result<Report, String> {
    plan.check()?;
    // A broken ledger stops the run before anything is asked.
    ledger::load_ledger(&plan.ledger)?;
    let terms = facts::terms(&plan.question);
    let started = Instant::now();
    let run = Run {
        plan,
        net,
        permit,
        until: started + Duration::from_secs(plan.seconds),
        wave: Mutex::new(Wave {
            queue: Vec::new(),
            running: 0,
            done: Vec::new(),
            sites: HashMap::new(),
            dead: 0,
        }),
        id: format!("{}-{}", std::process::id(), now() % 100_000),
    };
    let mut rep = Report {
        workers: plan.workers,
        stopped: "done",
        ..Default::default()
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut shapes: HashMap<String, usize> = HashMap::new();
    let mut texts: HashSet<String> = HashSet::new();
    let mut left = plan.pages;
    // (score, address, depth)
    let mut next: Vec<(usize, Url, usize)> = Vec::new();
    for u in &plan.starts {
        if seen.insert(ledger::scope_key(u.as_str(), None)?) {
            next.push((usize::MAX, u.clone(), 0));
        }
    }
    while !next.is_empty() {
        next.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.as_str().cmp(b.1.as_str())));
        if next.len() > left {
            rep.stopped = "page_limit";
            rep.pending += next.len() - left;
            next.truncate(left);
        }
        if next.is_empty() {
            break;
        }
        left -= next.len();
        let level = std::mem::take(&mut next);
        {
            let mut w = run.lock();
            w.done = level.iter().map(|_| None).collect();
            w.queue = level
                .iter()
                .enumerate()
                .map(|(i, (_, url, _))| {
                    let url = url.clone();
                    (
                        i,
                        Item {
                            url,
                            not_before: started,
                            tries: 0,
                        },
                    )
                })
                .collect();
        }
        std::thread::scope(|s| {
            for n in 0..plan.workers.min(level.len()) {
                let run = &run;
                s.spawn(move || run.work(n + 1));
            }
        });
        let done = std::mem::take(&mut run.lock().done);
        for ((score, from, depth), done) in level.into_iter().zip(done) {
            let (page, reused) = match done {
                None | Some(Done::Held) => {
                    rep.pending += 1;
                    rep.stopped = "time_limit";
                    continue;
                }
                Some(Done::Refused { code, asked }) => {
                    rep.fetched += usize::from(asked);
                    *rep.refused.entry(code).or_default() += 1;
                    continue;
                }
                Some(Done::Page { page, reused }) => (page, reused),
            };
            if reused {
                rep.reused += 1;
            } else {
                rep.fetched += 1;
                rep.bytes_read += page.bytes;
            }
            if let Some(code) = &page.refused {
                *rep.refused.entry(code.clone()).or_default() += 1;
            }
            // The same text with the same links leads nowhere new. The links
            // count too: plain index pages often share their few words.
            let whole: String = page.links.iter().map(|l| format!("{}\n", l.url)).collect();
            let fresh = texts.insert(ledger::extract_hash(&format!("{}\n{whole}", page.hash)));
            let moved = page.to.iter().map(|to| (to.clone(), score, depth));
            let links = page
                .links
                .iter()
                .filter(|_| fresh && depth < plan.depth)
                .map(|l| (l.url.clone(), usize::MAX, depth + 1));
            let words: HashMap<&str, &str> = page
                .links
                .iter()
                .rev()
                .map(|l| (&*l.url, &*l.text))
                .collect();
            for (to, score, depth) in moved.chain(links) {
                let Ok(u) = Url::parse(&to) else { continue };
                if !plan.inside(&u) {
                    rep.outside_links += 1;
                    continue;
                }
                let Ok(key) = ledger::scope_key(&to, None) else {
                    continue;
                };
                if u == from || seen.contains(&key) {
                    continue;
                }
                let kind = shapes.entry(shape(&u)).or_default();
                if risky(&u) || is_file(&u) || *kind >= PER_SHAPE {
                    rep.skipped_links += 1;
                    seen.insert(key);
                    continue;
                }
                *kind += 1;
                seen.insert(key);
                let score = if score == usize::MAX && depth > 0 {
                    let about = words.get(&*to).copied().unwrap_or("");
                    facts::score(
                        &format!("{about} {}", u.path().replace(['/', '-', '_'], " ")),
                        &terms,
                    )
                } else {
                    score
                };
                next.push((score, u, depth));
            }
        }
        if Instant::now() >= run.until && !next.is_empty() {
            rep.stopped = "time_limit";
            rep.pending += next.len();
            break;
        }
    }
    rep.dead_workers = run.lock().dead;
    Ok(rep)
}
