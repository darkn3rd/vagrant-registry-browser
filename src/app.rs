//! Application state and key handling.

use crate::actions::{self, BoxSpec, ExportSpec};
use crate::api::{
    BoxSummary, Client, MAX_SEARCH_LIMIT, Provider, SearchParams, ServerSort, Version,
};
use crate::jobs::{self, Load, Msg, Ticket};
use crate::pattern::{SearchIntent, glob_match, parse_search};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::widgets::{ListState, TableState};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;

pub const PROVIDERS: &[&str] = &[
    "virtualbox",
    "libvirt",
    "vmware_desktop",
    "hyperv",
    "parallels",
    "qemu",
    "utm",
    "docker",
];
pub const ARCHS: &[&str] = &["amd64", "arm64", "i386"];
/// `limit` of a new search; each load of more boxes doubles it.
const FIRST_LIMIT: u32 = 30;
/// Wait after `s`, `r` or `p` before searching again, so pressing them several
/// times sends one request.
const KEY_DELAY: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortCol {
    Downloads,
    Updated,
    Created,
    Name,
    Version,
}

impl SortCol {
    pub const ALL: [SortCol; 5] = [
        SortCol::Downloads,
        SortCol::Updated,
        SortCol::Created,
        SortCol::Name,
        SortCol::Version,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SortCol::Downloads => "downloads",
            SortCol::Updated => "updated",
            SortCol::Created => "created",
            SortCol::Name => "name",
            SortCol::Version => "version",
        }
    }

    fn server(self) -> Option<ServerSort> {
        match self {
            SortCol::Downloads => Some(ServerSort::Downloads),
            SortCol::Updated => Some(ServerSort::Updated),
            SortCol::Created => Some(ServerSort::Created),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Search,
    User(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    List,
    Detail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Versions,
    Providers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptKind {
    Search,
    Filter,
    User,
    InitDir,
    DownloadPath,
    ExportDir,
}

impl PromptKind {
    pub fn title(self) -> &'static str {
        match self {
            PromptKind::Search => "Search registry (Enter to run)",
            PromptKind::Filter => "Filter loaded rows",
            PromptKind::User => "Browse all boxes of user / org",
            PromptKind::InitDir => "Directory for the Vagrantfile",
            PromptKind::DownloadPath => "Save box file to",
            PromptKind::ExportDir => "Export destination directory",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Prompt {
    pub kind: PromptKind,
    pub input: String,
    /// Cursor position, in characters from the start of `input`.
    pub cursor: usize,
}

impl Prompt {
    fn new(kind: PromptKind, input: String) -> Self {
        let cursor = input.chars().count();
        Prompt {
            kind,
            input,
            cursor,
        }
    }

    fn len(&self) -> usize {
        self.input.chars().count()
    }

    /// Byte offset of character `i`.
    fn byte(&self, i: usize) -> usize {
        self.input
            .char_indices()
            .nth(i)
            .map_or(self.input.len(), |(b, _)| b)
    }

    fn insert(&mut self, c: char) {
        let b = self.byte(self.cursor);
        self.input.insert(b, c);
        self.cursor += 1;
    }

    /// Removes the characters in `from..to`.
    fn delete(&mut self, from: usize, to: usize) {
        let (a, b) = (self.byte(from), self.byte(to));
        self.input.replace_range(a..b, "");
        self.cursor = from;
    }

    /// Start of the word before the cursor, as Ctrl-W sees it.
    fn word_start(&self) -> usize {
        let chars: Vec<char> = self.input.chars().collect();
        let mut i = self.cursor;
        while i > 0 && chars[i - 1] == ' ' {
            i -= 1;
        }
        while i > 0 && chars[i - 1] != ' ' {
            i -= 1;
        }
        i
    }

    /// Line editing: arrows, Home/End, Backspace/Delete and the usual
    /// readline keys (Ctrl-A/E/B/F/U/K/W). Returns false for keys it ignores.
    fn edit(&mut self, k: KeyEvent) -> bool {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(self.len()),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.len(),
            KeyCode::Backspace if self.cursor > 0 => self.delete(self.cursor - 1, self.cursor),
            KeyCode::Delete if self.cursor < self.len() => {
                self.delete(self.cursor, self.cursor + 1)
            }
            KeyCode::Char('a') if ctrl => self.cursor = 0,
            KeyCode::Char('e') if ctrl => self.cursor = self.len(),
            KeyCode::Char('b') if ctrl => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Char('f') if ctrl => self.cursor = (self.cursor + 1).min(self.len()),
            KeyCode::Char('u') if ctrl => self.delete(0, self.cursor),
            KeyCode::Char('k') if ctrl => self.delete(self.cursor, self.len()),
            KeyCode::Char('w') if ctrl => self.delete(self.word_start(), self.cursor),
            KeyCode::Char(_) if ctrl => return false,
            KeyCode::Char(c) => self.insert(c),
            KeyCode::Backspace | KeyCode::Delete => {}
            _ => return false,
        }
        true
    }
}

#[derive(Debug, Clone)]
pub enum Pending {
    WriteVagrantfile {
        path: PathBuf,
        content: String,
    },
    RunExports {
        program: PathBuf,
        runs: Vec<Vec<String>>,
    },
    BoxAdd {
        args: Vec<String>,
        label: String,
    },
}

#[derive(Debug, Clone)]
pub enum Modal {
    Help,
    Log,
    Message {
        title: String,
        lines: Vec<String>,
    },
    Confirm {
        title: String,
        lines: Vec<String>,
        action: Pending,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobState {
    Running,
    Done(String),
    Failed(String),
}

pub struct Job {
    pub label: String,
    pub done: u64,
    pub total: Option<u64>,
    pub state: JobState,
    pub last_line: Option<String>,
    pub cancel: Option<Arc<AtomicBool>>,
}

pub struct Detail {
    pub tag: String,
    pub data: Option<BoxSummary>,
    pub error: Option<String>,
    /// `R` was pressed while the page was shown.
    pub reloading: bool,
    pub versions: ListState,
    pub providers: TableState,
    pub focus: Focus,
    pub desc_scroll: u16,
}

impl Detail {
    pub fn version(&self) -> Option<&Version> {
        let d = self.data.as_ref()?;
        let list = self.version_list(d);
        list.get(self.versions.selected().unwrap_or(0)).copied()
    }

    /// Versions as shown: the detail's list, or just the current version as a fallback.
    pub fn version_list<'a>(&self, d: &'a BoxSummary) -> Vec<&'a Version> {
        if d.versions.is_empty() {
            d.current_version.iter().collect()
        } else {
            d.versions.iter().collect()
        }
    }

    pub fn provider(&self) -> Option<&Provider> {
        self.version()?
            .providers
            .get(self.providers.selected().unwrap_or(0))
    }
}

/// How the rows in the list were loaded.
#[derive(Clone)]
struct Loaded {
    source: Source,
    query: String,
    server_query: String,
    glob: Option<String>,
    /// The search that gave the rows; none for a user listing.
    search: Option<SearchParams>,
    provider: Option<&'static str>,
    /// The search returned every match, not just the first ones.
    complete: bool,
    limit: u32,
    has_more: bool,
    note: &'static str,
}

pub struct App {
    pub client: Client,
    pub tx: Sender<Msg>,
    pub quit: bool,
    pub screen: Screen,

    pub source: Source,
    /// The search shown in the header.
    pub query: String,
    /// What was last typed at the `/` prompt, even if it failed.
    typed: String,
    /// What is sent to the registry search; `query` minus any glob syntax.
    server_query: String,
    pub provider: Option<&'static str>,
    pub arch: Option<&'static str>,
    pub sort: SortCol,
    pub descending: bool,
    pub filter: String,
    /// Tag glob from the `/` prompt, such as `bento/ubuntu*26.04*`.
    pub glob: Option<String>,
    pub rows: Vec<BoxSummary>,
    pub view: Vec<usize>,
    pub table: TableState,
    pub selected: BTreeSet<String>,
    /// `limit` of the last search that worked.
    limit: u32,
    pub has_more: bool,
    pub loading: bool,
    /// Number of the newest load; answers to older ones are dropped.
    generation: Arc<AtomicU64>,
    loaded: Option<Loaded>,

    pub detail: Option<Detail>,
    pub prompt: Option<Prompt>,
    pub modal: Option<Modal>,
    pub status: String,
    pub jobs: Vec<Job>,
    pub log: Vec<String>,
    pub download_root: PathBuf,
    pub export_bin: Option<PathBuf>,
    pub vagrant_bin: Option<PathBuf>,
}

impl App {
    pub fn new(client: Client, tx: Sender<Msg>, query: String, download_root: PathBuf) -> Self {
        App {
            client,
            tx,
            quit: false,
            screen: Screen::List,
            source: Source::Search,
            server_query: query.clone(),
            typed: query.clone(),
            query,
            provider: None,
            arch: None,
            sort: SortCol::Downloads,
            descending: true,
            filter: String::new(),
            glob: None,
            rows: Vec::new(),
            view: Vec::new(),
            table: TableState::default(),
            selected: BTreeSet::new(),
            limit: FIRST_LIMIT,
            has_more: false,
            loading: false,
            generation: Arc::default(),
            loaded: None,
            detail: None,
            prompt: None,
            modal: None,
            status: String::new(),
            jobs: Vec::new(),
            log: Vec::new(),
            download_root,
            export_bin: actions::find_on_path("vagrant-registry-export"),
            vagrant_bin: actions::find_on_path("vagrant"),
        }
    }

    /// Kicks off the first fetch.
    pub fn start(&mut self, user: Option<String>) {
        match user {
            Some(u) => self.load_user(u, false),
            None => self.search(self.query.clone()),
        }
    }

    // ---------------------------------------------------------------- loading

    fn search_params(&self, limit: u32) -> SearchParams {
        SearchParams {
            query: self.server_query.clone(),
            provider: self.provider.map(str::to_string),
            sort: self.sort.server().unwrap_or(ServerSort::Downloads),
            descending: self.descending,
            limit,
        }
    }

    /// Starts a new load, which makes the answer of any running one stale.
    fn new_ticket(&mut self) -> Ticket {
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        Ticket {
            generation,
            latest: self.generation.clone(),
        }
    }

    fn run_search(&mut self, client: Client, delay: Duration) {
        self.source = Source::Search;
        self.limit = FIRST_LIMIT;
        self.has_more = false;
        self.loading = true;
        self.status = format!("searching \"{}\"…", self.server_query);
        let ticket = self.new_ticket();
        jobs::spawn_search(
            client,
            self.tx.clone(),
            self.search_params(FIRST_LIMIT),
            ticket,
            false,
            delay,
        );
    }

    /// True when the rows hold every box that a search for `query` and the current
    /// provider can find, and are recent enough to reuse.
    fn rows_cover(&self, query: &str) -> bool {
        let Some(l) = &self.loaded else { return false };
        let Some(search) = &l.search else {
            return false;
        };
        // Extra words only narrow a search, so its rows also answer the longer one.
        let words: Vec<&str> = query.split_whitespace().collect();
        !self.loading
            && self.source == Source::Search
            && l.complete
            && l.server_query
                .split_whitespace()
                .all(|w| words.contains(&w))
            && (l.provider.is_none() || l.provider == self.provider)
            && self.client.has_search(search)
    }

    /// Repeats the search with a larger `limit`, since the API cannot page.
    fn load_more(&mut self) {
        if self.loading || !self.has_more || self.source != Source::Search {
            return;
        }
        let limit = (self.limit * 2).min(MAX_SEARCH_LIMIT);
        self.loading = true;
        self.status = format!("loading up to {limit} boxes…");
        jobs::spawn_search(
            self.client.clone(),
            self.tx.clone(),
            self.search_params(limit),
            Ticket {
                generation: self.generation.load(Ordering::SeqCst),
                latest: self.generation.clone(),
            },
            true,
            Duration::ZERO,
        );
    }

    /// Lists a user's boxes. `fresh` asks the registry even for a cached list.
    pub fn load_user(&mut self, user: String, fresh: bool) {
        self.loading = true;
        self.has_more = false;
        self.status = format!("loading boxes of {user}…");
        self.source = Source::User(user.clone());
        let ticket = self.new_ticket();
        let client = self.client_for(fresh);
        jobs::spawn_user(client, self.tx.clone(), user, ticket);
    }

    fn client_for(&self, fresh: bool) -> Client {
        if fresh {
            self.client.fresh()
        } else {
            self.client.clone()
        }
    }

    fn open_detail(&mut self, tag: String) {
        self.detail = Some(Detail {
            tag: tag.clone(),
            data: None,
            error: None,
            reloading: false,
            versions: ListState::default().with_selected(Some(0)),
            providers: TableState::default().with_selected(Some(0)),
            focus: Focus::Versions,
            desc_scroll: 0,
        });
        self.screen = Screen::Detail;
        jobs::spawn_detail(self.client.clone(), self.tx.clone(), tag);
    }

    // ------------------------------------------------------------- messages

    pub fn on_msg(&mut self, msg: Msg) {
        match msg {
            Msg::Boxes {
                generation,
                kind,
                result,
            } => {
                if generation != self.generation.load(Ordering::SeqCst) {
                    return;
                }
                self.loading = false;
                match result {
                    Ok(boxes) => {
                        let n = boxes.len() as u32;
                        let before = self.rows.len();
                        if matches!(kind, Load::More { .. }) {
                            let known: BTreeSet<String> =
                                self.rows.iter().map(|b| b.tag.clone()).collect();
                            self.rows
                                .extend(boxes.into_iter().filter(|b| !known.contains(&b.tag)));
                        } else {
                            self.rows = boxes;
                            // The old view points into the old rows, so there is no row to keep.
                            self.view.clear();
                        }
                        self.rebuild_view();
                        let mut note = "";
                        let mut search = None;
                        let mut complete = true;
                        self.has_more = false;
                        match kind {
                            Load::Search { limit } | Load::More { limit } => {
                                self.limit = limit;
                                search = Some(self.search_params(limit));
                                complete = n < limit;
                                let grew =
                                    matches!(kind, Load::Search { .. }) || self.rows.len() > before;
                                if n >= limit && limit >= MAX_SEARCH_LIMIT {
                                    note = " (search maximum; narrow the search to see others)";
                                } else if n >= limit && grew {
                                    self.has_more = true;
                                    note = " (n: more)";
                                }
                            }
                            Load::User => {}
                            Load::UserSearch => {
                                note = " by search (full list too large, some may be missing)";
                            }
                        }
                        self.loaded = Some(Loaded {
                            source: self.source.clone(),
                            query: self.query.clone(),
                            server_query: self.server_query.clone(),
                            glob: self.glob.clone(),
                            search,
                            provider: self.provider,
                            complete,
                            limit: self.limit,
                            has_more: self.has_more,
                            note,
                        });
                        self.show_loaded();
                    }
                    Err(e) => {
                        self.restore_loaded();
                        self.error(format!("{e:#}"));
                    }
                }
            }
            Msg::LoadStatus { generation, text } => {
                if generation == self.generation.load(Ordering::SeqCst) {
                    self.status = text;
                }
            }
            Msg::Detail { tag, result } => {
                if let Some(d) = self.detail.as_mut().filter(|d| d.tag == tag) {
                    let reloading = std::mem::take(&mut d.reloading);
                    match result {
                        Ok(b) => {
                            d.data = Some(*b);
                            if reloading {
                                self.status = format!("reloaded {tag}");
                            }
                        }
                        // Keep showing the page that could not be reloaded.
                        Err(e) if d.data.is_some() => self.error(format!("{e:#}")),
                        Err(e) => d.error = Some(format!("{e:#}")),
                    }
                }
            }
            Msg::Progress { job, done, total } => {
                if let Some(j) = self.jobs.get_mut(job) {
                    j.done = done;
                    j.total = total;
                }
            }
            Msg::Line { job, line } => {
                if let Some(j) = self.jobs.get_mut(job) {
                    self.log.push(format!("[{}] {line}", j.label));
                    j.last_line = Some(line);
                }
            }
            Msg::Finished { job, result } => {
                if let Some(j) = self.jobs.get_mut(job) {
                    let (state, text) = match result {
                        Ok(s) => (JobState::Done(s.clone()), format!("✔ {}: {s}", j.label)),
                        Err(e) => (
                            JobState::Failed(format!("{e:#}")),
                            format!("✘ {}: {e:#}", j.label),
                        ),
                    };
                    j.state = state;
                    j.cancel = None;
                    self.log.push(text.clone());
                    self.status = text;
                }
            }
        }
    }

    fn show_loaded(&mut self) {
        let matched = match &self.glob {
            Some(g) => format!(", {} match {g}", self.view.len()),
            None => String::new(),
        };
        let note = self.loaded.as_ref().map_or("", |l| l.note);
        self.status = format!("{} boxes loaded{matched}{note}", self.rows.len());
    }

    /// After a failed load, goes back to describing the rows still in the list.
    fn restore_loaded(&mut self) {
        let Some(l) = self.loaded.clone() else { return };
        self.source = l.source;
        self.query = l.query;
        self.server_query = l.server_query;
        self.glob = l.glob;
        self.limit = l.limit;
        self.has_more = l.has_more;
        // Rows searched for one provider cannot show another.
        if l.search.is_some() && l.provider.is_some() {
            self.provider = l.provider;
        }
        self.rebuild_view();
    }

    fn error(&mut self, e: String) {
        self.log.push(format!("error: {e}"));
        self.status = format!("error: {e}");
    }

    // ---------------------------------------------------------- list model

    /// Re-applies the local filter and sort, keeping the highlighted row if possible.
    pub fn rebuild_view(&mut self) {
        let keep = self.current_row().map(|b| b.tag.clone());
        let f = self.filter.to_lowercase();
        let mut v: Vec<usize> = (0..self.rows.len())
            .filter(|&i| {
                let b = &self.rows[i];
                let glob_ok = self.glob.as_deref().is_none_or(|g| glob_match(g, &b.tag));
                let text_ok = f.is_empty()
                    || b.tag.to_lowercase().contains(&f)
                    || b.short_desc().to_lowercase().contains(&f);
                let prov_ok = self
                    .provider
                    .is_none_or(|p| b.provider_names().iter().any(|n| n == p));
                let arch_ok = self
                    .arch
                    .is_none_or(|a| b.arch_names().iter().any(|n| n == a));
                glob_ok && text_ok && prov_ok && arch_ok
            })
            .collect();
        let rows = &self.rows;
        v.sort_by(|&a, &b| {
            let (x, y) = (&rows[a], &rows[b]);
            let o = match self.sort {
                SortCol::Downloads => x.downloads.cmp(&y.downloads),
                SortCol::Updated => x.updated_at.cmp(&y.updated_at),
                SortCol::Created => x.created_at.cmp(&y.created_at),
                SortCol::Name => x.tag.to_lowercase().cmp(&y.tag.to_lowercase()),
                SortCol::Version => version_cmp(x.version_str(), y.version_str()),
            };
            if self.descending { o.reverse() } else { o }
        });
        self.view = v;
        let idx = keep
            .and_then(|t| self.view.iter().position(|&i| self.rows[i].tag == t))
            .unwrap_or(0);
        self.table.select(if self.view.is_empty() {
            None
        } else {
            Some(idx)
        });
    }

    pub fn current_row(&self) -> Option<&BoxSummary> {
        let i = *self.view.get(self.table.selected()?)?;
        self.rows.get(i)
    }

    fn move_list(&mut self, delta: i64) {
        if self.view.is_empty() {
            return;
        }
        let cur = self.table.selected().unwrap_or(0) as i64;
        let max = self.view.len() as i64 - 1;
        let next = (cur + delta).clamp(0, max);
        self.table.select(Some(next as usize));
        if next == max && delta > 0 {
            self.load_more();
        }
    }

    /// Tags of marked boxes, or the highlighted one when nothing is marked.
    fn targets(&self) -> Vec<String> {
        if self.selected.is_empty() {
            self.current_row()
                .map(|b| vec![b.tag.clone()])
                .unwrap_or_default()
        } else {
            self.selected.iter().cloned().collect()
        }
    }

    fn row_by_tag(&self, tag: &str) -> Option<&BoxSummary> {
        self.rows.iter().find(|b| b.tag == tag)
    }

    // -------------------------------------------------------------- keys

    pub fn on_key(&mut self, k: KeyEvent) {
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if self.prompt.is_some() {
            self.prompt_key(k);
        } else if self.modal.is_some() {
            self.modal_key(k);
        } else {
            match self.screen {
                Screen::List => self.list_key(k),
                Screen::Detail => self.detail_key(k),
            }
        }
    }

    fn open_prompt(&mut self, kind: PromptKind, input: String) {
        self.prompt = Some(Prompt::new(kind, input));
    }

    fn prompt_key(&mut self, k: KeyEvent) {
        let Some(p) = self.prompt.as_mut() else {
            return;
        };
        match k.code {
            KeyCode::Esc => {
                if p.kind == PromptKind::Filter {
                    self.filter.clear();
                    self.rebuild_view();
                }
                self.prompt = None;
            }
            KeyCode::Enter => {
                let p = self.prompt.take().unwrap();
                self.submit_prompt(p);
            }
            _ => {
                p.edit(k);
            }
        }
        if let Some(p) = &self.prompt
            && p.kind == PromptKind::Filter
        {
            self.filter = p.input.clone();
            self.rebuild_view();
        }
    }

    fn submit_prompt(&mut self, p: Prompt) {
        let input = p.input.trim().to_string();
        match p.kind {
            PromptKind::Search => self.search(input),
            PromptKind::Filter => {}
            PromptKind::User => {
                if !input.is_empty() {
                    self.glob = None;
                    self.load_user(input, false);
                }
            }
            PromptKind::InitDir => self.prepare_vagrantfile(PathBuf::from(input)),
            PromptKind::DownloadPath => self.start_download(PathBuf::from(input)),
            PromptKind::ExportDir => self.prepare_export(input),
        }
    }

    /// Runs what was typed at the `/` prompt; see `pattern` for the syntax.
    fn search(&mut self, input: String) {
        self.typed = input.clone();
        match parse_search(&input) {
            SearchIntent::Jump(tag) => self.open_detail(tag),
            SearchIntent::Group { user, glob } => {
                self.query = input;
                self.glob = glob;
                self.load_user(user, false);
            }
            SearchIntent::Glob { query, glob } => {
                let reuse = self.rows_cover(&query);
                self.query = input;
                self.glob = Some(glob);
                if reuse {
                    self.rebuild_view();
                    if let Some(l) = self.loaded.as_mut() {
                        l.query = self.query.clone();
                        l.glob = self.glob.clone();
                    }
                    self.show_loaded();
                } else {
                    self.server_query = query;
                    self.run_search(self.client.clone(), Duration::ZERO);
                }
            }
            SearchIntent::Text(q) => {
                self.query = input;
                self.glob = None;
                self.server_query = q;
                self.run_search(self.client.clone(), Duration::ZERO);
            }
        }
    }

    fn modal_key(&mut self, k: KeyEvent) {
        let Some(m) = self.modal.take() else { return };
        match m {
            Modal::Confirm { action, .. } => match k.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    self.run_pending(action)
                }
                _ => self.status = "cancelled".into(),
            },
            Modal::Log => {
                if let KeyCode::Char('C') = k.code {
                    self.log.clear();
                    self.modal = Some(Modal::Log);
                }
            }
            _ => {}
        }
    }

    fn list_key(&mut self, k: KeyEvent) {
        match k.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Esc => {
                if !self.filter.is_empty() {
                    self.filter.clear();
                    self.rebuild_view();
                } else if !self.selected.is_empty() {
                    self.selected.clear();
                }
            }
            KeyCode::Char('?') => self.modal = Some(Modal::Help),
            KeyCode::Char('l') => self.modal = Some(Modal::Log),
            KeyCode::Down | KeyCode::Char('j') => self.move_list(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_list(-1),
            KeyCode::PageDown => self.move_list(15),
            KeyCode::PageUp => self.move_list(-15),
            KeyCode::Home | KeyCode::Char('g') => self.move_list(i64::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => self.move_list(i64::MAX / 2),
            KeyCode::Char('/') => self.open_prompt(PromptKind::Search, self.typed.clone()),
            KeyCode::Char('f') => self.open_prompt(PromptKind::Filter, self.filter.clone()),
            KeyCode::Char('u') => {
                let seed = self
                    .current_row()
                    .map(|b| b.username.clone())
                    .unwrap_or_default();
                self.open_prompt(PromptKind::User, seed)
            }
            KeyCode::Char('U') => {
                if let Some(u) = self.current_row().map(|b| b.username.clone()) {
                    self.glob = None;
                    self.load_user(u, false);
                }
            }
            KeyCode::Char('n') => self.load_more(),
            KeyCode::Char('R') => match self.source.clone() {
                Source::Search => self.run_search(self.client.fresh(), Duration::ZERO),
                Source::User(u) => self.load_user(u, true),
            },
            KeyCode::Char('s') => {
                let i = SortCol::ALL
                    .iter()
                    .position(|c| *c == self.sort)
                    .unwrap_or(0);
                self.sort = SortCol::ALL[(i + 1) % SortCol::ALL.len()];
                self.descending = !matches!(self.sort, SortCol::Name);
                self.resort();
            }
            KeyCode::Char('r') => {
                self.descending = !self.descending;
                self.resort();
            }
            KeyCode::Char('p') => {
                self.provider = cycle(PROVIDERS, self.provider);
                self.refine(true);
            }
            KeyCode::Char('a') => {
                self.arch = cycle(ARCHS, self.arch);
                self.rebuild_view();
            }
            KeyCode::Char(' ') => {
                if let Some(t) = self.current_row().map(|b| b.tag.clone()) {
                    if !self.selected.remove(&t) {
                        self.selected.insert(t);
                    }
                    self.move_list(1);
                }
            }
            KeyCode::Char('v') => {
                let all: Vec<String> = self
                    .view
                    .iter()
                    .map(|&i| self.rows[i].tag.clone())
                    .collect();
                if all.iter().all(|t| self.selected.contains(t)) {
                    for t in &all {
                        self.selected.remove(t);
                    }
                } else {
                    self.selected.extend(all);
                }
            }
            KeyCode::Char('c') => self.selected.clear(),
            KeyCode::Enter | KeyCode::Right => {
                if let Some(t) = self.current_row().map(|b| b.tag.clone()) {
                    self.open_detail(t);
                }
            }
            KeyCode::Char('o') => {
                if let Some(url) = self.current_row().map(|b| b.portal_url()) {
                    self.open_url(&url);
                }
            }
            KeyCode::Char('i') => self.ask_vagrantfile(),
            KeyCode::Char('x') => self.ask_export(),
            _ => {}
        }
    }

    /// Searches again after a server-side sort, so the order covers the whole registry.
    fn resort(&mut self) {
        self.refine(self.sort.server().is_some());
    }

    /// Applies a new sort or provider: with a new search when `server_side` and the
    /// rows are only part of the results, otherwise on the loaded rows.
    fn refine(&mut self, server_side: bool) {
        if server_side && self.source == Source::Search && !self.rows_cover(&self.server_query) {
            self.run_search(self.client.clone(), KEY_DELAY);
        } else {
            self.rebuild_view();
        }
    }

    fn detail_key(&mut self, k: KeyEvent) {
        let Some(d) = self.detail.as_mut() else {
            self.screen = Screen::List;
            return;
        };
        let nver = d
            .data
            .as_ref()
            .map(|b| d.version_list(b).len())
            .unwrap_or(0);
        let nprov = d.version().map(|v| v.providers.len()).unwrap_or(0);
        let step = |st: Option<usize>, n: usize, delta: i64| -> Option<usize> {
            if n == 0 {
                return None;
            }
            Some((st.unwrap_or(0) as i64 + delta).clamp(0, n as i64 - 1) as usize)
        };
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Backspace | KeyCode::Left => {
                self.screen = Screen::List;
            }
            KeyCode::Char('?') => self.modal = Some(Modal::Help),
            KeyCode::Char('l') => self.modal = Some(Modal::Log),
            KeyCode::Tab | KeyCode::BackTab => {
                d.focus = if d.focus == Focus::Versions {
                    Focus::Providers
                } else {
                    Focus::Versions
                };
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Up | KeyCode::Char('k') => {
                let delta = if matches!(k.code, KeyCode::Down | KeyCode::Char('j')) {
                    1
                } else {
                    -1
                };
                match d.focus {
                    Focus::Versions => {
                        d.versions.select(step(d.versions.selected(), nver, delta));
                        d.providers.select(Some(0));
                    }
                    Focus::Providers => {
                        d.providers
                            .select(step(d.providers.selected(), nprov, delta))
                    }
                }
            }
            KeyCode::PageDown => d.desc_scroll = d.desc_scroll.saturating_add(5),
            KeyCode::PageUp => d.desc_scroll = d.desc_scroll.saturating_sub(5),
            KeyCode::Char('o') => {
                if let Some(url) = d.data.as_ref().map(|b| b.portal_url()) {
                    self.open_url(&url);
                }
            }
            KeyCode::Char('R') => {
                d.error = None;
                d.reloading = true;
                let tag = d.tag.clone();
                self.status = format!("reloading {tag}…");
                jobs::spawn_detail(self.client.fresh(), self.tx.clone(), tag);
            }
            KeyCode::Char('d') => self.ask_download(),
            KeyCode::Char('b') => self.ask_box_add(),
            KeyCode::Char('i') => self.ask_vagrantfile(),
            KeyCode::Char('x') => self.ask_export(),
            KeyCode::Char('U') => {
                if let Some(u) = d.tag.split('/').next().map(str::to_string) {
                    self.screen = Screen::List;
                    self.load_user(u, false);
                }
            }
            KeyCode::Char('C') => self.cancel_jobs(),
            _ => {}
        }
    }

    fn open_url(&mut self, url: &str) {
        match open::that_detached(url) {
            Ok(()) => self.status = format!("opened {url}"),
            Err(e) => self.error(format!("opening {url}: {e}")),
        }
    }

    fn cancel_jobs(&mut self) {
        let mut n = 0;
        for j in &self.jobs {
            if let Some(c) = &j.cancel {
                c.store(true, Ordering::Relaxed);
                n += 1;
            }
        }
        self.status = format!("cancelling {n} download(s)");
    }

    // ------------------------------------------------------------ actions

    /// What the Vagrantfile / export actions apply to: on the detail page the chosen
    /// version and provider, on the list the marked (or highlighted) boxes.
    fn specs(&self) -> Vec<BoxSpec> {
        if self.screen == Screen::Detail
            && let Some(d) = &self.detail
        {
            let v = d.version();
            let p = d.provider();
            return vec![BoxSpec {
                tag: d.tag.clone(),
                version: v.map(|v| v.version.clone()),
                provider: p.map(|p| p.name.clone()),
                arch: p.map(|p| p.arch().to_string()),
            }];
        }
        self.targets()
            .into_iter()
            .map(|tag| {
                let row = self.row_by_tag(&tag);
                let prov = self
                    .provider
                    .map(str::to_string)
                    .or_else(|| row.and_then(|r| r.provider_names().into_iter().next()));
                BoxSpec {
                    version: row
                        .map(|r| r.version_str().to_string())
                        .filter(|v| v != "-"),
                    provider: prov,
                    arch: self.arch.map(str::to_string),
                    tag,
                }
            })
            .collect()
    }

    fn ask_vagrantfile(&mut self) {
        let specs = self.specs();
        if specs.is_empty() {
            self.status = "nothing selected".into();
            return;
        }
        let dir = if specs.len() == 1 {
            specs[0].name().to_string()
        } else {
            "multi-box".into()
        };
        self.open_prompt(PromptKind::InitDir, format!("./{dir}"));
    }

    fn prepare_vagrantfile(&mut self, dir: PathBuf) {
        let specs = self.specs();
        let content = actions::vagrantfile(&specs);
        let path = dir.join("Vagrantfile");
        let mut lines: Vec<String> = Vec::new();
        if path.exists() {
            lines.push(format!(
                "⚠ {} exists and will be OVERWRITTEN.",
                path.display()
            ));
            lines.push(String::new());
        }
        lines.extend(content.lines().map(str::to_string));
        self.modal = Some(Modal::Confirm {
            title: format!("Write {}?", path.display()),
            lines,
            action: Pending::WriteVagrantfile { path, content },
        });
    }

    fn ask_download(&mut self) {
        let Some(d) = &self.detail else { return };
        let (Some(v), Some(p)) = (d.version(), d.provider()) else {
            self.status = "pick a version and provider first".into();
            return;
        };
        if p.url().is_none() {
            self.status = "this provider has no download URL".into();
            return;
        }
        let path =
            actions::download_path(&self.download_root, &d.tag, &v.version, &p.name, p.arch());
        self.open_prompt(PromptKind::DownloadPath, path.display().to_string());
    }

    fn start_download(&mut self, dest: PathBuf) {
        let Some(d) = &self.detail else { return };
        let (Some(v), Some(p)) = (d.version(), d.provider()) else {
            return;
        };
        let Some(url) = p.url().map(str::to_string) else {
            return;
        };
        let label = format!("download {} {} {}/{}", d.tag, v.version, p.name, p.arch());
        let cancel = Arc::new(AtomicBool::new(false));
        let id = self.push_job(label, Some(cancel.clone()));
        self.log.push(format!("GET {url} -> {}", dest.display()));
        jobs::spawn_download(self.client.clone(), self.tx.clone(), id, url, dest, cancel);
        self.status = "download started (C on box page cancels)".into();
    }

    fn ask_box_add(&mut self) {
        let Some(d) = &self.detail else { return };
        let (Some(v), Some(p)) = (d.version(), d.provider()) else {
            self.status = "pick a version and provider first".into();
            return;
        };
        let args = actions::box_add_args(&d.tag, &v.version, &p.name, p.arch());
        let cmd = actions::shell_join("vagrant", &args);
        if self.vagrant_bin.is_none() {
            self.modal = Some(Modal::Message {
                title: "vagrant not found on PATH".into(),
                lines: vec![
                    "Run this yourself once Vagrant is installed:".into(),
                    String::new(),
                    cmd,
                ],
            });
            return;
        }
        self.modal = Some(Modal::Confirm {
            title: "Add box to the local Vagrant box store?".into(),
            lines: vec![cmd],
            action: Pending::BoxAdd {
                args,
                label: format!("box add {} {}", d.tag, v.version),
            },
        });
    }

    fn ask_export(&mut self) {
        if self.specs().is_empty() {
            self.status = "nothing selected".into();
            return;
        }
        self.open_prompt(PromptKind::ExportDir, "./export".into());
    }

    fn prepare_export(&mut self, dest: String) {
        let exports: Vec<ExportSpec> = if self.screen == Screen::Detail {
            self.specs()
                .into_iter()
                .filter_map(|s| {
                    let (u, n) = s.tag.split_once('/')?;
                    Some(ExportSpec {
                        registry: u.into(),
                        boxes: vec![n.into()],
                        version: s.version,
                        provider: s.provider,
                        arch: s.arch,
                    })
                })
                .collect()
        } else {
            let mut ex = actions::group_exports(&self.targets());
            for e in &mut ex {
                e.provider = self.provider.map(str::to_string);
                e.arch = self.arch.map(str::to_string);
            }
            ex
        };
        let runs: Vec<Vec<String>> = exports
            .iter()
            .map(|e| actions::export_args(e, &dest))
            .collect();
        let shown: Vec<String> = runs
            .iter()
            .map(|a| actions::shell_join("vagrant-registry-export", a))
            .collect();
        match self.export_bin.clone() {
            Some(program) => {
                let mut lines = shown;
                lines.push(String::new());
                lines.push("Box files can be several GiB each.".into());
                self.modal = Some(Modal::Confirm {
                    title: format!("Run {} export(s)?", runs.len()),
                    lines,
                    action: Pending::RunExports { program, runs },
                });
            }
            None => {
                self.log.extend(shown.iter().cloned());
                let mut lines = vec![
                    "vagrant-registry-export is not on PATH. Get it from".into(),
                    "https://github.com/hashicorp/vagrant-registry-export/releases".into(),
                    "then run (also copied to the log, key l):".into(),
                    String::new(),
                ];
                lines.extend(shown);
                self.modal = Some(Modal::Message {
                    title: "Export commands".into(),
                    lines,
                });
            }
        }
    }

    fn push_job(&mut self, label: String, cancel: Option<Arc<AtomicBool>>) -> usize {
        self.jobs.push(Job {
            label,
            done: 0,
            total: None,
            state: JobState::Running,
            last_line: None,
            cancel,
        });
        self.jobs.len() - 1
    }

    fn run_pending(&mut self, p: Pending) {
        match p {
            Pending::WriteVagrantfile { path, content } => {
                let res = path
                    .parent()
                    .map(std::fs::create_dir_all)
                    .unwrap_or(Ok(()))
                    .and_then(|_| std::fs::write(&path, content));
                match res {
                    Ok(()) => {
                        self.status = format!("wrote {}", path.display());
                        self.log.push(self.status.clone());
                    }
                    Err(e) => self.error(format!("writing {}: {e}", path.display())),
                }
            }
            Pending::RunExports { program, runs } => {
                for args in runs {
                    let label = format!("export {}", args.get(2).cloned().unwrap_or_default());
                    let id = self.push_job(label, None);
                    self.log
                        .push(actions::shell_join(&program.display().to_string(), &args));
                    jobs::spawn_command(self.tx.clone(), id, program.clone(), args, None);
                }
                self.status = "export started".into();
            }
            Pending::BoxAdd { args, label } => {
                let Some(program) = self.vagrant_bin.clone() else {
                    return;
                };
                let id = self.push_job(label, None);
                jobs::spawn_command(self.tx.clone(), id, program, args, None);
                self.status = "vagrant box add started".into();
            }
        }
    }

    pub fn running_jobs(&self) -> usize {
        self.jobs
            .iter()
            .filter(|j| j.state == JobState::Running)
            .count()
    }
}

fn cycle(options: &'static [&'static str], cur: Option<&'static str>) -> Option<&'static str> {
    match cur {
        None => options.first().copied(),
        Some(c) => {
            let i = options.iter().position(|o| *o == c)?;
            options.get(i + 1).copied()
        }
    }
}

/// Compares dotted versions numerically where possible (`10.0` > `9.1`).
pub fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let pa: Vec<&str> = a.split(['.', '-']).collect();
    let pb: Vec<&str> = b.split(['.', '-']).collect();
    for (x, y) in pa.iter().zip(pb.iter()) {
        let o = match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(m), Ok(n)) => m.cmp(&n),
            _ => x.cmp(y),
        };
        if o != std::cmp::Ordering::Equal {
            return o;
        }
    }
    pa.len().cmp(&pb.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    fn row(tag: &str, downloads: u64, version: &str, providers: &[(&str, &str)]) -> BoxSummary {
        let (u, n) = tag.split_once('/').unwrap();
        BoxSummary {
            tag: tag.into(),
            username: u.into(),
            name: n.into(),
            downloads,
            short_description: Some(format!("desc of {n}")),
            current_version: Some(Version {
                version: version.into(),
                providers: providers
                    .iter()
                    .map(|(p, a)| Provider {
                        name: p.to_string(),
                        architecture: Some(a.to_string()),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn app() -> App {
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut a = App::new(
            Client::new().unwrap(),
            tx,
            String::new(),
            PathBuf::from("dl"),
        );
        a.rows = vec![
            row("bento/ubuntu", 100, "9.1", &[("virtualbox", "amd64")]),
            row(
                "generic/debian",
                300,
                "10.0",
                &[("libvirt", "amd64"), ("virtualbox", "arm64")],
            ),
            row("bento/alma", 200, "2.0", &[("vmware_desktop", "arm64")]),
        ];
        a.rebuild_view();
        a
    }

    fn tags(a: &App) -> Vec<&str> {
        a.view.iter().map(|&i| a.rows[i].tag.as_str()).collect()
    }

    #[test]
    fn sorts_and_filters() {
        let mut a = app();
        assert_eq!(
            tags(&a),
            vec!["generic/debian", "bento/alma", "bento/ubuntu"]
        );
        a.sort = SortCol::Name;
        a.descending = false;
        a.rebuild_view();
        assert_eq!(
            tags(&a),
            vec!["bento/alma", "bento/ubuntu", "generic/debian"]
        );
        a.sort = SortCol::Version;
        a.descending = true;
        a.rebuild_view();
        assert_eq!(
            tags(&a),
            vec!["generic/debian", "bento/ubuntu", "bento/alma"]
        );
        a.filter = "BENTO".into();
        a.rebuild_view();
        assert_eq!(tags(&a), vec!["bento/ubuntu", "bento/alma"]);
        a.filter.clear();
        a.arch = Some("arm64");
        a.rebuild_view();
        assert_eq!(tags(&a), vec!["generic/debian", "bento/alma"]);
        a.provider = Some("virtualbox");
        a.rebuild_view();
        assert_eq!(tags(&a), vec!["generic/debian"]);
    }

    #[test]
    fn glob_narrows_rows() {
        let mut a = app();
        a.glob = Some("bento/*".into());
        a.rebuild_view();
        assert_eq!(tags(&a), vec!["bento/alma", "bento/ubuntu"]);
        a.glob = Some("*/deb*".into());
        a.rebuild_view();
        assert_eq!(tags(&a), vec!["generic/debian"]);
    }

    #[test]
    fn search_prompt_sets_glob() {
        let mut a = app();
        a.search("bento/ubuntu*26.04*".into());
        assert_eq!(a.source, Source::User("bento".into()));
        assert_eq!(a.glob.as_deref(), Some("bento/ubuntu*26.04*"));
        a.search("ubuntu".into());
        assert_eq!(a.source, Source::Search);
        assert_eq!(a.glob, None);
        assert_eq!(a.server_query, "ubuntu");
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::from(code)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    #[test]
    fn prompt_edits_at_cursor() {
        let mut p = Prompt::new(PromptKind::Search, "^bento/ubuntu-26.04".into());
        assert_eq!(p.cursor, 19);
        for _ in 0..3 {
            p.edit(key(KeyCode::Left));
        }
        p.edit(key(KeyCode::Backspace));
        p.edit(key(KeyCode::Char('4')));
        assert_eq!(p.input, "^bento/ubuntu-24.04");
        assert_eq!(p.cursor, 16);

        p.edit(key(KeyCode::Home));
        p.edit(key(KeyCode::Delete));
        assert_eq!(p.input, "bento/ubuntu-24.04");
        p.edit(key(KeyCode::Left));
        p.edit(key(KeyCode::Backspace));
        assert_eq!(p.input, "bento/ubuntu-24.04");
        p.edit(key(KeyCode::End));
        p.edit(key(KeyCode::Right));
        p.edit(key(KeyCode::Delete));
        assert_eq!(p.cursor, 18);

        p.edit(ctrl('a'));
        for _ in 0..6 {
            p.edit(key(KeyCode::Right));
        }
        p.edit(ctrl('k'));
        assert_eq!(p.input, "bento/");
        p.edit(ctrl('u'));
        assert_eq!((p.input.as_str(), p.cursor), ("", 0));
    }

    #[test]
    fn prompt_word_delete_and_unicode() {
        let mut p = Prompt::new(PromptKind::Search, "ubuntu 26.04  ".into());
        p.edit(ctrl('w'));
        assert_eq!(p.input, "ubuntu ");
        let mut p = Prompt::new(PromptKind::Filter, "café".into());
        p.edit(key(KeyCode::Left));
        p.edit(key(KeyCode::Backspace));
        p.edit(key(KeyCode::Char('ﬀ')));
        assert_eq!(p.input, "caﬀé");
        assert!(!p.edit(ctrl('x')));
    }

    #[test]
    fn filter_follows_cursor_edits() {
        let mut a = app();
        a.on_key(key(KeyCode::Char('f')));
        for c in "bento".chars() {
            a.on_key(key(KeyCode::Char(c)));
        }
        assert_eq!(a.view.len(), 2);
        a.on_key(key(KeyCode::Home));
        a.on_key(key(KeyCode::Delete));
        assert_eq!(a.filter, "ento");
    }

    #[test]
    fn selection_and_specs() {
        let mut a = app();
        // Highlighted row is the target when nothing is marked.
        assert_eq!(a.targets(), vec!["generic/debian"]);
        a.on_key(KeyEvent::from(KeyCode::Char(' ')));
        a.on_key(KeyEvent::from(KeyCode::Char(' ')));
        assert_eq!(a.selected.len(), 2);
        let specs = a.specs();
        assert_eq!(specs.len(), 2);
        let alma = specs.iter().find(|s| s.tag == "bento/alma").unwrap();
        assert_eq!(alma.provider.as_deref(), Some("vmware_desktop"));
        assert_eq!(alma.version.as_deref(), Some("2.0"));
        a.on_key(KeyEvent::from(KeyCode::Char('c')));
        assert!(a.selected.is_empty());
    }

    /// An app whose registry gives these replies, plus the request paths it gets.
    fn fake_app(
        replies: Vec<(u16, String)>,
    ) -> (
        App,
        std::sync::mpsc::Receiver<Msg>,
        std::sync::mpsc::Receiver<String>,
    ) {
        let (base, requests) = crate::api::fake::serve(replies);
        let (tx, rx) = std::sync::mpsc::channel();
        let client = Client::with_base(base);
        let app = App::new(client, tx, "debian".into(), PathBuf::from("dl"));
        (app, rx, requests)
    }

    /// Handles messages until the running load ends.
    fn finish_load(a: &mut App, rx: &std::sync::mpsc::Receiver<Msg>) {
        while a.loading {
            a.on_msg(rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap());
        }
    }

    /// A reply with `n` boxes, `u/0` first.
    fn numbered(n: usize) -> (u16, String) {
        let tags: Vec<String> = (0..n).map(|i| format!("u/{i}")).collect();
        let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
        (200, crate::api::fake::boxes(&tags))
    }

    #[test]
    fn load_more_grows_limit_up_to_the_maximum() {
        let (mut a, rx, requests) = fake_app(vec![
            numbered(30),
            numbered(60),
            (504, String::new()),
            numbered(120),
            numbered(200),
        ]);
        a.start(None);
        finish_load(&mut a, &rx);
        assert!(a.has_more);
        for _ in 0..7 {
            a.on_key(KeyEvent::from(KeyCode::Down));
        }
        let tag = a.current_row().unwrap().tag.clone();
        // The 504 changes nothing, so the next `n` asks for the same limit again.
        for (rows, more) in [(60, true), (60, true), (120, true), (200, false)] {
            a.on_key(KeyEvent::from(KeyCode::Char('n')));
            finish_load(&mut a, &rx);
            assert_eq!((a.rows.len(), a.has_more), (rows, more));
            assert_eq!(a.current_row().unwrap().tag, tag);
        }
        assert!(!a.status.contains("n: more"));
        assert!(a.status.contains("search maximum"));
        a.on_key(KeyEvent::from(KeyCode::Char('n')));
        assert!(!a.loading);
        let limits: Vec<String> = requests
            .try_iter()
            .map(|r| r.split("limit=").nth(1).unwrap().to_string())
            .collect();
        assert_eq!(limits, vec!["30", "60", "120", "120", "200"]);
    }

    #[test]
    fn list_bottom_loads_more_until_the_results_end() {
        let (mut a, rx, _requests) = fake_app(vec![numbered(30), numbered(45)]);
        a.start(None);
        finish_load(&mut a, &rx);
        a.on_key(KeyEvent::from(KeyCode::End));
        assert!(a.loading);
        finish_load(&mut a, &rx);
        assert_eq!((a.rows.len(), a.has_more), (45, false));
        assert_eq!(a.status, "45 boxes loaded");
    }

    #[test]
    fn nothing_more_when_a_larger_limit_adds_no_rows() {
        let (mut a, rx, _requests) = fake_app(vec![numbered(30), numbered(30)]);
        a.start(None);
        finish_load(&mut a, &rx);
        a.on_key(KeyEvent::from(KeyCode::Char('n')));
        finish_load(&mut a, &rx);
        assert_eq!((a.rows.len(), a.has_more), (30, false));
    }

    #[test]
    fn too_large_user_falls_back_to_search() {
        use crate::api::fake;
        let (mut a, rx, requests) = fake_app(vec![
            (429, fake::TOO_LARGE.into()),
            (200, fake::boxes(&["generic/a", "generic-x32/b"])),
        ]);
        a.start(Some("generic".into()));
        finish_load(&mut a, &rx);
        assert_eq!(tags(&a), vec!["generic/a"]);
        assert!(a.status.contains("some may be missing"), "{}", a.status);
        assert!(!a.has_more);
        assert_eq!(requests.recv().unwrap(), "/user/generic");
        assert!(requests.recv().unwrap().starts_with("/search?"));
    }

    #[test]
    fn too_large_group_search_falls_back_once_and_keeps_the_glob() {
        use crate::api::fake;
        let (mut a, rx, requests) = fake_app(vec![
            (429, fake::TOO_LARGE.into()),
            (
                200,
                fake::boxes(&["generic/debian12", "generic/alma9", "generic-x32/debian9"]),
            ),
        ]);
        a.search("generic/deb*".into());
        finish_load(&mut a, &rx);
        assert_eq!(tags(&a), vec!["generic/debian12"]);
        assert!(a.status.starts_with("2 boxes loaded, 1 match"));
        assert_eq!(requests.recv().unwrap(), "/user/generic");
        assert!(requests.recv().unwrap().contains("q=generic%2F&"));
        assert!(requests.recv().is_err(), "no further requests");
    }

    #[test]
    fn new_results_highlight_the_top_row() {
        use crate::api::fake;
        let (mut a, rx, _requests) =
            fake_app(vec![(200, fake::boxes(&["new/c", "new/a", "new/b"]))]);
        a.sort = SortCol::Name;
        a.descending = false;
        a.rows = vec![
            row("old/b", 1, "1", &[]),
            row("old/c", 1, "1", &[]),
            row("old/a", 1, "1", &[]),
        ];
        a.rebuild_view();
        // The old top row is `old/a`, in the place `new/b` gets.
        a.load_user("new".into(), false);
        finish_load(&mut a, &rx);
        assert_eq!(tags(&a), vec!["new/a", "new/b", "new/c"]);
        assert_eq!(a.current_row().unwrap().tag, "new/a");
    }

    #[test]
    fn normal_user_needs_no_search() {
        use crate::api::fake;
        let (mut a, rx, requests) = fake_app(vec![(200, fake::boxes(&["bento/a", "bento/b"]))]);
        a.has_more = true;
        a.start(Some("bento".into()));
        assert!(!a.has_more);
        finish_load(&mut a, &rx);
        assert_eq!(a.status, "2 boxes loaded");
        assert_eq!(requests.try_iter().count(), 1);
    }

    fn press(a: &mut App, keys: &str) {
        for c in keys.chars() {
            a.on_key(KeyEvent::from(KeyCode::Char(c)));
        }
    }

    #[test]
    fn group_globs_reuse_the_group_list() {
        use crate::api::fake;
        let (mut a, rx, requests) = fake_app(vec![
            (200, fake::boxes(&["bento/ubuntu", "bento/alma"])),
            (
                200,
                fake::boxes(&["bento/ubuntu", "bento/alma", "bento/arch"]),
            ),
        ]);
        for (typed, rows) in [("bento/", 2), ("bento/ubuntu*", 1), ("^bento", 2)] {
            a.search(typed.into());
            finish_load(&mut a, &rx);
            assert_eq!(a.view.len(), rows, "{typed}");
        }
        assert_eq!(requests.try_iter().count(), 1);
        press(&mut a, "R");
        finish_load(&mut a, &rx);
        assert_eq!(a.view.len(), 3);
        assert_eq!(requests.try_iter().count(), 1);
    }

    #[test]
    fn complete_results_narrow_and_sort_without_requests() {
        use crate::api::fake;
        let (mut a, rx, requests) = fake_app(vec![
            (200, fake::boxes(&["a/void-1", "b/void-2", "c/avoid"])),
            (200, fake::boxes(&["a/other"])),
        ]);
        a.search("void*".into());
        finish_load(&mut a, &rx);
        assert_eq!(tags(&a), vec!["a/void-1", "b/void-2"]);
        press(&mut a, "ssrp");
        assert!(!a.loading);
        press(&mut a, &"p".repeat(PROVIDERS.len()));
        assert_eq!((a.provider, a.loading), (None, false));
        a.search("void*2*".into());
        // This sends "void 2", which only narrows "void".
        assert!(!a.loading);
        assert_eq!(tags(&a), vec!["b/void-2"]);
        assert_eq!(a.query, "void*2*");
        assert_eq!(a.status, "3 boxes loaded, 1 match */void*2*");
        assert_eq!(requests.try_iter().count(), 1);
        // A search that is not narrower needs a request.
        a.search("oth*".into());
        assert!(a.loading);
        finish_load(&mut a, &rx);
        assert_eq!(requests.try_iter().count(), 1);
    }

    #[test]
    fn partial_results_need_a_request_to_narrow() {
        use crate::api::fake;
        let (mut a, rx, requests) = fake_app(vec![numbered(30), (200, fake::boxes(&["z/u-26"]))]);
        a.search("u*".into());
        finish_load(&mut a, &rx);
        a.search("u*26".into());
        assert!(a.loading);
        finish_load(&mut a, &rx);
        assert_eq!(tags(&a), vec!["z/u-26"]);
        assert_eq!(requests.try_iter().count(), 2);
    }

    #[test]
    fn results_for_one_provider_do_not_cover_another() {
        use crate::api::fake;
        let (mut a, rx, requests) = fake_app(vec![
            numbered(30),
            (200, fake::boxes(&["a/x"])),
            (200, fake::boxes(&["a/y"])),
        ]);
        a.start(None);
        finish_load(&mut a, &rx);
        for _ in 0..2 {
            press(&mut a, "p");
            assert!(a.loading);
            finish_load(&mut a, &rx);
        }
        let sent: Vec<String> = requests.try_iter().collect();
        assert!(sent[1].contains("provider=virtualbox"), "{sent:?}");
        assert!(sent[2].contains("provider=libvirt"), "{sent:?}");
    }

    #[test]
    fn quick_key_presses_send_one_request() {
        let (mut a, rx, requests) = fake_app(vec![numbered(30), numbered(30)]);
        a.start(None);
        finish_load(&mut a, &rx);
        press(&mut a, "ssr");
        finish_load(&mut a, &rx);
        std::thread::sleep(KEY_DELAY * 2);
        let sent: Vec<String> = requests.try_iter().collect();
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert!(sent[1].contains("sort=created&order=asc"), "{sent:?}");
        // Going back to the first order is answered from the cache.
        press(&mut a, "sss");
        finish_load(&mut a, &rx);
        std::thread::sleep(KEY_DELAY * 2);
        assert_eq!(a.sort, SortCol::Downloads);
        assert_eq!(requests.try_iter().count(), 0);
    }

    #[test]
    fn rate_limit_keeps_the_list() {
        use crate::api::fake;
        let (mut a, rx, requests) = fake_app(vec![numbered(30), (429, fake::RATE_LIMITED.into())]);
        a.start(None);
        finish_load(&mut a, &rx);
        for typed in ["other/", "foo*", "bar"] {
            a.search(typed.into());
            finish_load(&mut a, &rx);
            assert!(a.status.contains("limiting requests"), "{}", a.status);
            assert_eq!((a.view.len(), a.has_more), (30, true));
            assert_eq!(
                (a.source.clone(), a.query.as_str()),
                (Source::Search, "debian")
            );
            assert_eq!((a.glob.clone(), a.server_query.as_str()), (None, "debian"));
        }
        // The failed search is still there to try again.
        press(&mut a, "/");
        assert_eq!(a.prompt.as_ref().unwrap().input, "bar");
        assert!(a.client.pause_left().is_some());
        assert_eq!(requests.try_iter().count(), 2);
    }

    #[test]
    fn box_pages_are_cached_and_survive_a_failed_reload() {
        use crate::api::fake;
        let page = r#"{"tag":"a/b","username":"a","name":"b","downloads":"1"}"#;
        let (mut a, rx, requests) =
            fake_app(vec![(200, page.into()), (429, fake::RATE_LIMITED.into())]);
        let next = |a: &mut App| a.on_msg(rx.recv_timeout(Duration::from_secs(10)).unwrap());
        for _ in 0..2 {
            a.search("a/b".into());
            assert!(a.detail.as_ref().unwrap().data.is_none());
            next(&mut a);
            assert!(a.detail.as_ref().unwrap().data.is_some());
        }
        assert_eq!(requests.try_iter().count(), 1);
        press(&mut a, "R");
        next(&mut a);
        let d = a.detail.as_ref().unwrap();
        assert!(d.data.is_some() && d.error.is_none());
        assert!(a.status.contains("limiting requests"), "{}", a.status);
    }

    /// `cargo test live_loading -- --ignored --nocapture`, about 45 s.
    #[test]
    #[ignore]
    fn live_loading() {
        let (tx, rx) = std::sync::mpsc::channel();
        let client = Client::new().unwrap();
        let mut a = App::new(client, tx, "generic".into(), PathBuf::from("dl"));
        let finish = |a: &mut App| {
            while a.loading {
                a.on_msg(rx.recv().unwrap());
                println!("{}", a.status);
            }
        };
        a.start(None);
        finish(&mut a);
        assert_eq!(a.rows.len(), 30);
        a.on_key(KeyEvent::from(KeyCode::Char('n')));
        finish(&mut a);
        assert_eq!(a.rows.len(), 60);
        a.search("generic/".into());
        finish(&mut a);
        assert!(a.rows.len() > 50);
        assert!(a.rows.iter().all(|b| b.username == "generic"));
    }

    #[test]
    fn version_ordering() {
        assert_eq!(version_cmp("10.0", "9.1"), Ordering::Greater);
        assert_eq!(version_cmp("202606.01.0", "202510.26.0"), Ordering::Greater);
        assert_eq!(version_cmp("1.0", "1.0.1"), Ordering::Less);
    }

    #[test]
    fn provider_cycle_wraps_to_none() {
        let mut p = None;
        for _ in 0..PROVIDERS.len() {
            p = cycle(PROVIDERS, p);
            assert!(p.is_some());
        }
        assert_eq!(cycle(PROVIDERS, p), None);
    }
}
