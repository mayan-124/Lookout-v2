//! Browser bookmarks in normal search, off until turned on in Settings.
//!
//! Read-only. Chromium browsers keep a `Bookmarks` JSON file per profile;
//! Chrome and Edge may keep a second one, `AccountBookmarks`, for the ones that
//! belong to the signed-in account only. Firefox keeps bookmarks in `places.sqlite`, which also holds history: it is
//! copied to a temporary file, only the bookmark rows are read, and the copy is
//! deleted. History, cookies and passwords are never read.
//!
//! Titles and addresses live in memory only: they are not written to the index,
//! the database or the logs (pinning one is the exception, asked for by the
//! user). Turning the setting off frees them.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use memchr::memmem;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::actions::disk::TextClipboard;
use crate::actions::open::Launcher;
use crate::actions::{Action, ActionError, Authorized, Executed, Plan, Preview, Risk, Target};
use crate::item::{Item, Kind};
use crate::query::ParsedQuery;
use crate::quick::{parse_web_url, strip_controls};
use crate::ranking;
use crate::saved::SavedStore;
use crate::sources::{QueryContext, Source, Tier};

pub const SOURCE: &str = "bookmarks";
pub const KIND: &str = "bookmark";
pub const OPEN: &str = "bookmark_open";
pub const COPY: &str = "bookmark_copy";
pub const PIN: &str = "bookmark_pin";

/// Most bookmarks one search returns.
pub const LIMIT: usize = 20;
/// Taken off a bookmark whose title does not hold the typed words as whole
/// words: every app, file and folder then ranks above it.
const LOW_RANK: f32 = 10.0;
/// How often a search may look whether the files changed.
const CHECK_EVERY: Duration = Duration::from_secs(2);
/// Firefox writes its file all the time while browsing; it is copied at most
/// this often.
const FIREFOX_PAUSE: Duration = Duration::from_secs(60);
/// A file that could not be read is tried again after this long.
const RETRY: Duration = Duration::from_secs(30);
const MAX_FILE: u64 = 64 * 1024 * 1024;
/// The signed-in account's own bookmarks, in the same format as `Bookmarks`.
const ACCOUNT_FILE: &str = "AccountBookmarks";

/// What the user chose: the master switch, and the browsers unticked.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choice {
    pub on: bool,
    pub skip: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Browser {
    Chrome,
    Edge,
    Brave,
    Vivaldi,
    Firefox,
}

impl Browser {
    pub const ALL: [Browser; 5] = [
        Browser::Chrome,
        Browser::Edge,
        Browser::Brave,
        Browser::Vivaldi,
        Browser::Firefox,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Browser::Chrome => "chrome",
            Browser::Edge => "edge",
            Browser::Brave => "brave",
            Browser::Vivaldi => "vivaldi",
            Browser::Firefox => "firefox",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Browser::Chrome => "Chrome",
            Browser::Edge => "Edge",
            Browser::Brave => "Brave",
            Browser::Vivaldi => "Vivaldi",
            Browser::Firefox => "Firefox",
        }
    }
}

/// Where the browsers keep their profiles.
#[derive(Debug, Clone)]
pub struct Places {
    /// `%LOCALAPPDATA%`
    pub local: Option<PathBuf>,
    /// `%APPDATA%`
    pub roaming: Option<PathBuf>,
    /// Where the short-lived copy of Firefox's database goes.
    pub scratch: PathBuf,
}

/// The browser's folder is there but could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unreadable;

impl<E: std::error::Error> From<E> for Unreadable {
    fn from(_: E) -> Self {
        Unreadable
    }
}

/// One bookmark file of one profile.
struct Found {
    profile: String,
    path: PathBuf,
}

/// The folders in `dir`; a folder that is not there has none.
fn folders(dir: &Path) -> Result<Vec<PathBuf>, Unreadable> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(Unreadable),
    };
    let mut out = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.is_dir() {
            out.push(path);
        }
    }
    Ok(out)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl Places {
    pub fn from_env() -> Self {
        let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
        Self {
            local: var("LOCALAPPDATA"),
            roaming: var("APPDATA"),
            scratch: std::env::temp_dir().join("Lookout-bookmarks"),
        }
    }

    fn chromium_root(&self, browser: Browser) -> Option<PathBuf> {
        let below = match browser {
            Browser::Chrome => "Google/Chrome/User Data",
            Browser::Edge => "Microsoft/Edge/User Data",
            Browser::Brave => "BraveSoftware/Brave-Browser/User Data",
            Browser::Vivaldi => "Vivaldi/User Data",
            Browser::Firefox => return None,
        };
        Some(self.local.as_ref()?.join(below))
    }

    /// The installer's folder and the Microsoft Store version's.
    fn firefox_roots(&self) -> Vec<PathBuf> {
        let mut roots: Vec<PathBuf> = self
            .roaming
            .iter()
            .map(|r| r.join("Mozilla/Firefox"))
            .collect();
        if let Some(local) = &self.local {
            let packages = folders(&local.join("Packages")).unwrap_or_default();
            roots.extend(
                packages
                    .into_iter()
                    .filter(|p| file_name(p).starts_with("Mozilla.Firefox_"))
                    .map(|p| p.join("LocalCache/Roaming/Mozilla/Firefox")),
            );
        }
        roots
    }

    /// Whether the browser has profiles on this PC. Nothing is read.
    pub fn found(&self, browser: Browser) -> bool {
        match self.chromium_root(browser) {
            Some(root) => root.is_dir(),
            None => {
                browser == Browser::Firefox
                    && self
                        .firefox_roots()
                        .iter()
                        .any(|r| r.join("profiles.ini").is_file() || r.join("Profiles").is_dir())
            }
        }
    }

    /// The bookmark files of every profile; a profile without one is left out.
    fn files(&self, browser: Browser) -> Result<Vec<Found>, Unreadable> {
        let (dirs, names): (Vec<PathBuf>, &[&str]) = match self.chromium_root(browser) {
            Some(root) => {
                let names: &[&str] = match browser {
                    Browser::Chrome | Browser::Edge => &["Bookmarks", ACCOUNT_FILE],
                    _ => &["Bookmarks"],
                };
                (folders(&root)?, names)
            }
            None if browser == Browser::Firefox => {
                let mut dirs = BTreeSet::new();
                for root in self.firefox_roots() {
                    dirs.extend(folders(&root.join("Profiles"))?);
                    // A profile kept somewhere else is named here.
                    if let Ok(ini) = std::fs::read_to_string(root.join("profiles.ini")) {
                        dirs.extend(
                            ini.lines()
                                .filter_map(|l| l.trim().strip_prefix("Path="))
                                .map(|p| root.join(p).components().collect::<PathBuf>()),
                        );
                    }
                }
                (dirs.into_iter().collect(), &["places.sqlite"])
            }
            None => return Ok(Vec::new()),
        };
        Ok(dirs
            .iter()
            .flat_map(|dir| names.iter().map(move |name| (dir, dir.join(name))))
            // One that cannot even be looked at is kept, so it is reported.
            .filter(|(_, path)| !matches!(path.try_exists(), Ok(false)))
            .map(|(dir, path)| Found {
                profile: file_name(dir),
                path,
            })
            .collect())
    }
}

/// A bookmark as a parser gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bookmark {
    pub title: String,
    pub url: String,
    pub folder: String,
}

/// Only what Lookout may open (`http` and `https`) is kept. An unnamed
/// bookmark is called by its site.
fn bookmark(title: &str, url: &str, folder: &str) -> Option<Bookmark> {
    let url = parse_web_url(url)?.url;
    let mut title = strip_controls(title).trim().to_owned();
    if title.is_empty() {
        let host = url.split_once("://").map_or("", |(_, rest)| rest);
        let host = host.split(['/', '?', '#']).next().unwrap_or_default();
        title = host.strip_prefix("www.").unwrap_or(host).to_owned();
    }
    Some(Bookmark {
        title,
        url,
        folder: strip_controls(folder).trim().to_owned(),
    })
}

fn walk(node: &Value, folder: &str, out: &mut Vec<Bookmark>) {
    let text = |key: &str| node.get(key).and_then(Value::as_str).unwrap_or_default();
    match text("type") {
        "url" => out.extend(bookmark(text("name"), text("url"), folder)),
        "folder" => {
            let name = text("name");
            for child in node
                .get("children")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                walk(child, name, out);
            }
        }
        _ => {}
    }
}

/// A Chrome or Edge `Bookmarks` file.
pub fn parse_chromium(bytes: &[u8]) -> Result<Vec<Bookmark>, Unreadable> {
    let file: Value = serde_json::from_slice(bytes)?;
    let roots = file
        .get("roots")
        .and_then(Value::as_object)
        .ok_or(Unreadable)?;
    let mut out = Vec::new();
    for root in roots.values() {
        walk(root, "", &mut out);
    }
    Ok(out)
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// The temporary copy of `places.sqlite`, deleted when dropped.
struct Copied(PathBuf);

impl Copied {
    fn of(places: &Path, scratch: &Path) -> Result<Self, Unreadable> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        if std::fs::metadata(places)?.len() > MAX_FILE * 8 {
            return Err(Unreadable);
        }
        std::fs::create_dir_all(scratch)?;
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let copy = Copied(scratch.join(format!("places-{}-{n}.sqlite", std::process::id())));
        // Read with the default sharing, so a running Firefox is not disturbed.
        let copy_file = |from: &Path, to: &Path| -> std::io::Result<()> {
            let mut from = std::fs::File::open(from)?;
            let mut to = std::fs::File::create(to)?;
            std::io::copy(&mut from, &mut to).map(drop)
        };
        copy_file(places, &copy.0)?;
        // The newest changes may still be in the write-ahead log.
        match copy_file(&with_suffix(places, "-wal"), &with_suffix(&copy.0, "-wal")) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(Unreadable),
            _ => Ok(copy),
        }
    }
}

impl Drop for Copied {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(with_suffix(&self.0, suffix));
        }
    }
}

/// Firefox's bookmarks, from a copy of `places.sqlite` made in `scratch`.
pub fn read_firefox(places: &Path, scratch: &Path) -> Result<Vec<Bookmark>, Unreadable> {
    // Declared first, so the database is closed before the copy is deleted.
    let copy = Copied::of(places, scratch)?;
    let db = rusqlite::Connection::open(&copy.0)?;
    db.execute_batch("PRAGMA trusted_schema = OFF; PRAGMA cache_size = -512;")?;
    // Only the addresses bookmarks point at; tags are not bookmarks of their own.
    let mut statement = db.prepare(
        "SELECT b.title, p.url, f.title, f.guid
         FROM moz_bookmarks b
         JOIN moz_places p ON p.id = b.fk
         JOIN moz_bookmarks f ON f.id = b.parent
         LEFT JOIN moz_bookmarks g ON g.id = f.parent
         WHERE b.type = 1 AND IFNULL(g.guid, '') <> 'tags________'",
    )?;
    let rows = statement.query_map([], |r| {
        let text = |n| r.get::<_, Option<String>>(n).map(Option::unwrap_or_default);
        Ok((text(0)?, text(1)?, text(2)?, text(3)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (title, url, folder, guid) = row?;
        // The built-in folders have short internal names.
        let folder = match guid.as_str() {
            "menu________" => "Bookmarks Menu",
            "toolbar_____" => "Bookmarks Toolbar",
            "unfiled_____" => "Other Bookmarks",
            "mobile______" => "Mobile Bookmarks",
            _ => &folder,
        };
        out.extend(bookmark(&title, &url, folder));
    }
    Ok(out)
}

fn read_chromium(path: &Path) -> Result<Vec<Bookmark>, Unreadable> {
    if std::fs::metadata(path)?.len() > MAX_FILE {
        return Err(Unreadable);
    }
    parse_chromium(&std::fs::read(path)?)
}

/// Size and time of a file and of its write-ahead log.
type Stamp = [Option<(SystemTime, u64)>; 2];

fn stamp(path: &Path) -> Stamp {
    let one = |p: &Path| {
        let m = std::fs::metadata(p).ok()?;
        Some((m.modified().ok()?, m.len()))
    };
    [one(path), one(&with_suffix(path, "-wal"))]
}

/// A bookmark held for searching.
struct Held {
    id: u64,
    /// The title as names are compared (lowercase, no accents).
    folded: String,
    mark: Bookmark,
}

#[derive(Clone)]
struct FileState {
    browser: Browser,
    /// Empty when the browser's folder itself could not be listed.
    profile: String,
    path: PathBuf,
    stamp: Stamp,
    entries: Vec<Arc<Held>>,
    failed: bool,
    read_at: Instant,
}

#[derive(Default)]
struct State {
    choice: Choice,
    /// Raised by every change of the choice; a read begun before it is dropped.
    generation: u64,
    files: Vec<FileState>,
    all: Arc<Vec<Arc<Held>>>,
    checked: Option<Instant>,
    /// The files of the present choice have been read.
    read: bool,
}

impl State {
    /// One list, without the same bookmark twice (synced profiles). A
    /// profile's account file adds only addresses its `Bookmarks` file lacks.
    fn rebuild(&mut self) {
        let account = |f: &FileState| f.path.ends_with(ACCOUNT_FILE);
        let mut in_profile: HashSet<(Option<&Path>, &str)> = self
            .files
            .iter()
            .filter(|f| !account(f))
            .flat_map(|f| {
                f.entries
                    .iter()
                    .map(|h| (f.path.parent(), h.mark.url.as_str()))
            })
            .collect();
        let mut seen = HashSet::new();
        let mut all = Vec::new();
        for f in &self.files {
            for h in &f.entries {
                let url = h.mark.url.as_str();
                if account(f) && !in_profile.insert((f.path.parent(), url)) {
                    continue;
                }
                if seen.insert((url, h.mark.title.as_str())) {
                    all.push(h.clone());
                }
            }
        }
        self.all = Arc::new(all);
    }
}

/// One tick in Settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BrowserTick {
    pub id: &'static str,
    pub name: &'static str,
    pub ticked: bool,
}

/// What Settings shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    pub on: bool,
    /// The browsers found on this PC.
    pub browsers: Vec<BrowserTick>,
    /// One line about what could not be read.
    pub problem: Option<String>,
    /// One line about ticked browsers that were read and hold no bookmarks.
    pub note: Option<String>,
}

fn nothing_found(names: &[&str]) -> Option<String> {
    let (last, others) = names.split_last()?;
    let (list, profile) = if others.is_empty() {
        ((*last).to_owned(), *last)
    } else {
        (format!("{} and {last}", others.join(", ")), "browser")
    };
    Some(format!(
        "No bookmarks found in {list}. Sign-in bookmarks need the {profile} profile to be on this PC."
    ))
}

/// The bookmarks in memory, and the addresses waiting for an action.
pub struct Bookmarks {
    places: Places,
    state: Mutex<State>,
    /// One read at a time.
    loading: Mutex<()>,
    busy: AtomicBool,
    next_id: AtomicU64,
    /// Addresses of planned actions, by number: the plan (and so the action
    /// log) carries only the number.
    planned: Mutex<(u64, Vec<(u64, String)>)>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Bookmarks {
    /// Off, with nothing read, until [`apply`](Self::apply) says otherwise.
    pub fn new(places: Places) -> Arc<Self> {
        // A copy left behind by a crash.
        crate::dragtemp::clear(&places.scratch);
        Arc::new(Self {
            places,
            state: Mutex::default(),
            loading: Mutex::default(),
            busy: AtomicBool::new(false),
            next_id: AtomicU64::new(1),
            planned: Mutex::default(),
        })
    }

    /// Takes the user's choice. What is no longer wanted leaves memory at once;
    /// what is newly wanted is read by the next [`refresh`](Self::refresh).
    pub fn apply(&self, choice: &Choice) {
        {
            let mut s = lock(&self.state);
            if s.choice == *choice {
                return;
            }
            s.choice = choice.clone();
            s.generation += 1;
            s.checked = None;
            s.read = false;
            s.files
                .retain(|f| choice.on && !choice.skip.iter().any(|x| x == f.browser.id()));
            s.rebuild();
        }
        lock(&self.planned).1 = Vec::new();
        crate::memory::release_free_heap();
    }

    /// How many bookmarks are in memory.
    pub fn count(&self) -> usize {
        lock(&self.state).all.len()
    }

    /// Reads the files that are new or have changed. Does nothing while off.
    pub fn refresh(&self) {
        let _one = lock(&self.loading);
        let (generation, skip, before) = {
            let s = lock(&self.state);
            if !s.choice.on {
                return;
            }
            (s.generation, s.choice.skip.clone(), s.files.clone())
        };
        let mut files = Vec::new();
        let mut read_any = false;
        for browser in Browser::ALL {
            if skip.iter().any(|x| x == browser.id()) {
                continue;
            }
            let Ok(found) = self.places.files(browser) else {
                files.push(FileState {
                    browser,
                    profile: String::new(),
                    path: PathBuf::new(),
                    stamp: Stamp::default(),
                    entries: Vec::new(),
                    failed: true,
                    read_at: Instant::now(),
                });
                continue;
            };
            for f in found {
                let old = before.iter().find(|o| o.path == f.path);
                let now = stamp(&f.path);
                let due = old.is_none_or(|o| {
                    let firefox = browser == Browser::Firefox;
                    let changed = o.stamp != now;
                    if o.failed {
                        o.read_at.elapsed() >= RETRY || (changed && !firefox)
                    } else {
                        changed && (!firefox || o.read_at.elapsed() >= FIREFOX_PAUSE)
                    }
                });
                if let (false, Some(o)) = (due, old) {
                    files.push(o.clone());
                    continue;
                }
                read_any = true;
                let read = crate::guard::contain("a bookmark file could not be parsed", || {
                    if browser == Browser::Firefox {
                        read_firefox(&f.path, &self.places.scratch)
                    } else {
                        read_chromium(&f.path)
                    }
                })
                .unwrap_or(Err(Unreadable));
                let failed = read.is_err();
                let entries = match read {
                    Ok(marks) => marks.into_iter().map(|m| self.hold(m)).collect(),
                    // The last good reading stays.
                    Err(Unreadable) => old.map(|o| o.entries.clone()).unwrap_or_default(),
                };
                files.push(FileState {
                    browser,
                    profile: f.profile,
                    path: f.path,
                    stamp: now,
                    entries,
                    failed,
                    read_at: Instant::now(),
                });
            }
        }
        // Nothing to delete unless Firefox was read; the folder goes when empty.
        let _ = std::fs::remove_dir(&self.places.scratch);
        {
            let mut s = lock(&self.state);
            if s.generation == generation {
                s.files = files;
                s.read = true;
                s.rebuild();
            } else {
                drop(files);
            }
        }
        drop(before);
        if read_any {
            crate::memory::release_free_heap();
        }
    }

    fn hold(&self, mark: Bookmark) -> Arc<Held> {
        Arc::new(Held {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            folded: ranking::fold_lower(&mark.title),
            mark,
        })
    }

    /// [`refresh`](Self::refresh) on a thread of its own, if on and not looked
    /// at moments ago. A search calls this; it never waits.
    pub fn refresh_soon(self: &Arc<Self>) {
        {
            let mut s = lock(&self.state);
            if !s.choice.on || s.checked.is_some_and(|t| t.elapsed() < CHECK_EVERY) {
                return;
            }
            s.checked = Some(Instant::now());
        }
        if self.busy.swap(true, Ordering::AcqRel) {
            return;
        }
        let me = self.clone();
        let spawned = std::thread::Builder::new()
            .name("lookout-bookmarks".into())
            .spawn(move || {
                me.refresh();
                me.busy.store(false, Ordering::Release);
            });
        if spawned.is_err() {
            self.busy.store(false, Ordering::Release);
        }
    }

    pub fn report(&self) -> Report {
        let s = lock(&self.state);
        let found: Vec<Browser> = Browser::ALL
            .into_iter()
            .filter(|b| self.places.found(*b))
            .collect();
        let ticked = |b: Browser| !s.choice.skip.iter().any(|x| x == b.id());
        // One that could not be read has its own line.
        let empty: Vec<&str> = found
            .iter()
            .copied()
            .filter(|&b| s.choice.on && s.read && ticked(b))
            .filter(|&b| {
                s.files
                    .iter()
                    .filter(|f| f.browser == b)
                    .all(|f| !f.failed && f.entries.is_empty())
            })
            .map(Browser::name)
            .collect();
        let browsers = found
            .iter()
            .map(|&b| BrowserTick {
                id: b.id(),
                name: b.name(),
                ticked: ticked(b),
            })
            .collect();
        let mut failed: Vec<String> = s
            .files
            .iter()
            .filter(|f| f.failed)
            .map(|f| match f.profile.as_str() {
                "" => f.browser.name().to_owned(),
                p => format!("{} ({p})", f.browser.name()),
            })
            .collect();
        // Both of a profile's files may have failed: it is named once.
        failed.dedup();
        Report {
            on: s.choice.on,
            browsers,
            problem: (!failed.is_empty())
                .then(|| format!("Could not read bookmarks from {}.", failed.join(", "))),
            note: nothing_found(&empty),
        }
    }

    fn list(&self) -> Arc<Vec<Arc<Held>>> {
        lock(&self.state).all.clone()
    }

    fn plan_for(&self, url: String) -> u64 {
        let mut planned = lock(&self.planned);
        if let Some((n, _)) = planned.1.iter().find(|(_, u)| *u == url) {
            return *n;
        }
        planned.0 += 1;
        let n = planned.0;
        planned.1.push((n, url));
        if planned.1.len() > 8 {
            planned.1.remove(0);
        }
        n
    }

    fn planned(&self, n: u64) -> Option<String> {
        lock(&self.planned)
            .1
            .iter()
            .find(|(k, _)| *k == n)
            .map(|(_, u)| u.clone())
    }
}

/// Whether every typed word stands in the title as a whole word.
fn whole_words(title: &str, tokens: &[&[u8]]) -> bool {
    let inside = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    tokens.iter().all(|t| {
        memmem::find_iter(title.as_bytes(), t).any(|at| {
            let before = title.get(..at).and_then(|s| s.chars().next_back());
            let after = title.get(at + t.len()..).and_then(|s| s.chars().next());
            !inside(before) && !inside(after)
        })
    })
}

/// A clipboard or screenshot search is not a normal one.
fn other_search(typed: &str) -> bool {
    let mut words = typed.split_whitespace();
    let first = words.next().unwrap_or_default().to_ascii_lowercase();
    let more = typed.trim_start().len() > first.len();
    more && ["clip", "clips", "clipboard", "shot"].contains(&first.as_str())
}

pub struct BookmarkSource(pub Arc<Bookmarks>);

impl Source for BookmarkSource {
    fn id(&self) -> &'static str {
        SOURCE
    }

    fn tier(&self) -> Tier {
        Tier::Instant
    }

    fn query(&self, q: &ParsedQuery, ctx: &QueryContext, emit: &mut dyn FnMut(Vec<Item>)) {
        // Kinds, dates and operators ask for files.
        let filtered =
            q.kind.is_some() || q.time.is_some() || !q.exts.is_empty() || !q.ops.is_empty();
        if q.is_empty() || filtered || other_search(&q.raw) {
            return;
        }
        self.0.refresh_soon();
        let list = self.0.list();
        let folded: Vec<String> = q.tokens.iter().map(|t| ranking::fold_lower(t)).collect();
        let tokens: Vec<&[u8]> = folded.iter().map(String::as_bytes).collect();
        let mut found: Vec<(f32, f32, bool, &Held)> = Vec::new();
        for held in list.iter() {
            if ctx.is_cancelled() {
                return;
            }
            let title = held.folded.as_bytes();
            let Some(quality) = ranking::match_quality(title, &tokens) else {
                continue;
            };
            let whole = whole_words(&held.folded, &tokens);
            let (quality, score) = if whole {
                let covered: usize = tokens.iter().map(|t| t.len()).sum();
                let q = 0.85 + 0.15 * (covered as f32 / title.len() as f32).min(1.0);
                (q, q)
            } else {
                (quality, quality - LOW_RANK)
            };
            found.push((score, quality, whole, held));
        }
        found.sort_by(|a, b| {
            b.0.total_cmp(&a.0)
                .then_with(|| a.3.folded.cmp(&b.3.folded))
        });
        found.truncate(LIMIT);
        let items: Vec<Item> = found
            .into_iter()
            .map(|(score, quality, whole, held)| {
                let mut item = Item::new(
                    // A number, not the address: ids reach the action log.
                    format!("{KIND}:{}", held.id),
                    Kind::Custom(KIND.into()),
                    held.mark.title.clone(),
                    SOURCE,
                );
                item.subtitle = (!held.mark.folder.is_empty()).then(|| held.mark.folder.clone());
                item.uri = Some(held.mark.url.clone());
                item.metadata.insert("default_action".into(), OPEN.into());
                if !whole {
                    item.metadata.insert("low_rank".into(), true.into());
                }
                item.score = score;
                item.score_features.match_quality = quality;
                item
            })
            .collect();
        if !items.is_empty() {
            emit(items);
        }
    }
}

/// What a bookmark row can do.
pub enum Verb {
    Open(Arc<dyn Launcher>),
    Copy(Arc<dyn TextClipboard>),
    Pin(Arc<SavedStore>),
}

/// Open, Copy address and Pin. Unlike the actions for typed addresses, nothing
/// of the address or the title goes into the action log.
pub struct BookmarkAction {
    pub bookmarks: Arc<Bookmarks>,
    pub verb: Verb,
}

impl Action for BookmarkAction {
    fn id(&self) -> &str {
        match self.verb {
            Verb::Open(_) => OPEN,
            Verb::Copy(_) => COPY,
            Verb::Pin(_) => PIN,
        }
    }

    fn label(&self) -> &str {
        match self.verb {
            Verb::Open(_) => "Open",
            Verb::Copy(_) => "Copy address",
            Verb::Pin(_) => "Pin to Home",
        }
    }

    fn applies_to(&self, kind: &Kind) -> bool {
        matches!(kind, Kind::Custom(n) if n == KIND)
    }

    fn plan(&self, target: &Target) -> Result<Plan, ActionError> {
        let url = target
            .uri
            .as_deref()
            .and_then(parse_web_url)
            .ok_or_else(|| {
                ActionError::Refused("only http and https addresses can be opened".into())
            })?
            .url;
        if let Verb::Pin(saved) = &self.verb {
            if saved.get(&url).is_ok_and(|s| s.is_some()) {
                return Err(ActionError::NothingToDo("That is already pinned.".into()));
            }
        }
        let preview = Preview {
            from: None,
            title: self.label().to_owned(),
            lines: vec![url.clone()],
            warnings: Vec::new(),
        };
        let n = self.bookmarks.plan_for(url);
        Ok(Plan {
            risk: Risk::Safe,
            preview,
            undoable: false,
            snapshot: serde_json::json!({ "n": n }),
            fingerprint: format!("{}|{n}", self.id()),
        })
    }

    fn execute(&self, plan: &Plan, _proof: &Authorized) -> Result<Executed, ActionError> {
        let url = plan
            .snapshot
            .get("n")
            .and_then(Value::as_u64)
            .and_then(|n| self.bookmarks.planned(n))
            .ok_or_else(|| ActionError::Stale("that bookmark expired; search again".into()))?;
        let failed = |what: &str| ActionError::Failed(what.to_owned());
        let message = match &self.verb {
            Verb::Open(launcher) => {
                // No error detail: it could hold the address.
                launcher
                    .open(Path::new(&url))
                    .map_err(|_| failed("could not open the browser"))?;
                "Opened in your browser"
            }
            Verb::Copy(clipboard) => {
                clipboard
                    .set_text(&url)
                    .map_err(|_| failed("could not copy the address"))?;
                "Copied the address"
            }
            Verb::Pin(saved) => {
                saved
                    .pin_address(&url)
                    .map_err(|_| failed("could not update the pinned list"))?;
                "Pinned to Home"
            }
        };
        Ok(Executed {
            message: message.into(),
            undo_token: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHROME: &str = r#"{
      "checksum": "x",
      "roots": {
        "bookmark_bar": { "type": "folder", "name": "Bookmarks bar", "children": [
          { "type": "url", "name": "Rust Book", "url": "https://doc.rust-lang.org/book/" },
          { "type": "url", "name": "", "url": "https://www.example.com/a" },
          { "type": "url", "name": "A script", "url": "javascript:alert(1)" },
          { "type": "folder", "name": "Work", "children": [
            { "type": "url", "name": "Tracker", "url": "http://localhost:8080/issues?q=1" }
          ] }
        ] },
        "other": { "type": "folder", "name": "Other bookmarks", "children": [] },
        "synced": { "type": "folder", "name": "Mobile bookmarks" }
      },
      "version": 1
    }"#;

    fn named(title: &str, url: &str, folder: &str) -> Bookmark {
        Bookmark {
            title: title.into(),
            url: url.into(),
            folder: folder.into(),
        }
    }

    fn places(root: &Path) -> Places {
        Places {
            local: Some(root.join("local")),
            roaming: Some(root.join("roaming")),
            scratch: root.join("scratch"),
        }
    }

    fn write(path: &Path, text: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A small `places.sqlite` in write-ahead mode, still open, as a running
    /// Firefox leaves it.
    fn firefox_database(path: &Path) -> rusqlite::Connection {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let db = rusqlite::Connection::open(path).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE moz_places (id INTEGER PRIMARY KEY, url TEXT);
             CREATE TABLE moz_bookmarks (id INTEGER PRIMARY KEY, type INTEGER, fk INTEGER,
                 parent INTEGER, title TEXT, guid TEXT);
             INSERT INTO moz_places VALUES (1, 'https://www.mozilla.org/'),
                 (2, 'https://visited-only.example/'), (3, 'place:sort=8');
             INSERT INTO moz_bookmarks VALUES
                 (1, 2, NULL, 0, '', 'root________'),
                 (2, 2, NULL, 1, 'toolbar', 'toolbar_____'),
                 (3, 2, NULL, 1, 'tags', 'tags________'),
                 (4, 2, NULL, 3, 'a-tag', 'tag1'),
                 (5, 1, 1, 2, 'Mozilla', 'b1'),
                 (6, 1, 1, 4, NULL, 'b2'),
                 (7, 1, 3, 2, 'Most Visited', 'b3'),
                 (8, 2, NULL, 2, 'Reading', 'f1'),
                 (9, 1, 1, 8, 'Mozilla again', 'b4');",
        )
        .unwrap();
        db
    }

    #[test]
    fn a_chrome_file_gives_its_web_bookmarks_with_their_folders() {
        let mut found = parse_chromium(CHROME.as_bytes()).unwrap();
        found.sort_by(|a, b| a.title.cmp(&b.title));
        assert_eq!(
            found,
            [
                named(
                    "Rust Book",
                    "https://doc.rust-lang.org/book/",
                    "Bookmarks bar"
                ),
                named("Tracker", "http://localhost:8080/issues?q=1", "Work"),
                named("example.com", "https://www.example.com/a", "Bookmarks bar"),
            ]
        );
    }

    /// An account-only file: one address `CHROME` has too, and one it lacks.
    const ACCOUNT: &str = r#"{
      "roots": {
        "bookmark_bar": { "type": "folder", "name": "Bookmarks bar", "children": [
          { "type": "url", "name": "The book, again", "url": "https://doc.rust-lang.org/book/" },
          { "type": "url", "name": "Only in the account", "url": "https://account.example/" }
        ] },
        "other": { "type": "folder", "name": "Other bookmarks", "children": [] }
      },
      "version": 1
    }"#;

    #[test]
    fn the_account_file_is_merged_without_repeating_an_address() {
        let root = tempfile::tempdir().unwrap();
        let places = places(root.path());
        let profile = places
            .local
            .clone()
            .unwrap()
            .join("Google/Chrome/User Data/Default");
        write(&profile.join("Bookmarks"), CHROME.as_bytes());
        write(&profile.join("AccountBookmarks"), ACCOUNT.as_bytes());
        assert_eq!(parse_chromium(ACCOUNT.as_bytes()).unwrap().len(), 2);

        let marks = Bookmarks::new(places);
        marks.apply(&Choice {
            on: true,
            skip: Vec::new(),
        });
        marks.refresh();
        let mut titles: Vec<String> = marks.list().iter().map(|h| h.mark.title.clone()).collect();
        titles.sort();
        assert_eq!(
            titles,
            ["Only in the account", "Rust Book", "Tracker", "example.com"]
        );
    }

    #[test]
    fn a_firefox_copy_gives_bookmarks_only_and_is_deleted() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("profile").join("places.sqlite");
        let scratch = root.path().join("scratch");
        let _running = firefox_database(&file);
        let mut found = read_firefox(&file, &scratch).unwrap();
        found.sort_by(|a, b| a.title.cmp(&b.title));
        assert_eq!(
            found,
            [
                named("Mozilla", "https://www.mozilla.org/", "Bookmarks Toolbar"),
                named("Mozilla again", "https://www.mozilla.org/", "Reading"),
            ]
        );
        assert_eq!(std::fs::read_dir(&scratch).unwrap().count(), 0);
    }

    #[test]
    fn a_broken_file_is_reported_and_the_other_browsers_still_work() {
        let root = tempfile::tempdir().unwrap();
        let places = places(root.path());
        let local = places.local.clone().unwrap();
        write(
            &local.join("Google/Chrome/User Data/Default/Bookmarks"),
            CHROME.as_bytes(),
        );
        write(
            &local.join("Microsoft/Edge/User Data/Profile 1/Bookmarks"),
            b"{\"roots\": ",
        );
        let firefox = places
            .roaming
            .clone()
            .unwrap()
            .join("Mozilla/Firefox/Profiles/p.default/places.sqlite");
        write(&firefox, b"not a database, only some words");
        assert!(read_firefox(&firefox, &places.scratch).is_err());
        assert!(parse_chromium(b"[]").is_err());

        let marks = Bookmarks::new(places.clone());
        marks.refresh();
        assert_eq!(marks.count(), 0, "off reads nothing");
        marks.apply(&Choice {
            on: true,
            skip: Vec::new(),
        });
        marks.refresh();
        assert_eq!(marks.count(), 3);
        let report = marks.report();
        assert_eq!(
            report.problem.as_deref(),
            Some("Could not read bookmarks from Edge (Profile 1), Firefox (p.default).")
        );
        assert_eq!(report.browsers.len(), 3);
        assert!(!places.scratch.exists(), "no copy is left");

        marks.apply(&Choice::default());
        assert_eq!(marks.count(), 0);
        assert_eq!(marks.report().problem, None);
    }

    #[test]
    fn an_empty_file_is_unreadable() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("places.sqlite");
        write(&file, b"");
        assert!(parse_chromium(b"").is_err());
        assert!(read_firefox(&file, &root.path().join("scratch")).is_err());
    }
}
