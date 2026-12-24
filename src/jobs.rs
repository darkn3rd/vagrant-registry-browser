//! Background work: API fetches, box downloads and external commands.
//! Every worker reports back to the UI thread over an mpsc channel.

use crate::api::{BoxSummary, Client, SearchParams, is_too_large};
use anyhow::{Context, Result, bail};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant};

pub enum Msg {
    /// Result of a search or user listing. `generation` lets the UI drop stale answers.
    Boxes {
        generation: u64,
        kind: Load,
        result: Result<Vec<BoxSummary>>,
    },
    /// What a running search or user listing is doing now.
    LoadStatus {
        generation: u64,
        text: String,
    },
    Detail {
        tag: String,
        result: Result<Box<BoxSummary>>,
    },
    Progress {
        job: usize,
        done: u64,
        total: Option<u64>,
    },
    Line {
        job: usize,
        line: String,
    },
    Finished {
        job: usize,
        result: Result<String>,
    },
}

/// What a `Msg::Boxes` answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Load {
    /// A new search for up to `limit` boxes.
    Search { limit: u32 },
    /// The same search again with a larger `limit`.
    More { limit: u32 },
    /// Every box of a user.
    User,
    /// Boxes of a user found by searching, because the full list is too large.
    UserSearch,
}

/// Identifies one load, so it can stop once a newer one has replaced it.
pub struct Ticket {
    pub generation: u64,
    pub latest: Arc<AtomicU64>,
}

impl Ticket {
    fn is_current(&self) -> bool {
        self.latest.load(Ordering::SeqCst) == self.generation
    }
}

/// Runs a search. If it needs a request, waits for `delay` first and sends nothing
/// when a newer load has started by then.
pub fn spawn_search(
    client: Client,
    tx: Sender<Msg>,
    params: SearchParams,
    ticket: Ticket,
    more: bool,
    delay: Duration,
) {
    thread::spawn(move || {
        if !delay.is_zero() && !client.has_search(&params) {
            thread::sleep(delay);
            if !ticket.is_current() {
                return;
            }
        }
        let limit = params.limit;
        let kind = if more {
            Load::More { limit }
        } else {
            Load::Search { limit }
        };
        let result = client.search(&params);
        let _ = tx.send(Msg::Boxes {
            generation: ticket.generation,
            kind,
            result,
        });
    });
}

pub fn spawn_user(client: Client, tx: Sender<Msg>, user: String, ticket: Ticket) {
    thread::spawn(move || {
        let generation = ticket.generation;
        let mut kind = Load::User;
        let mut result = client.user_boxes(&user);
        if result.as_ref().is_err_and(is_too_large) {
            if !ticket.is_current() {
                return;
            }
            let _ = tx.send(Msg::LoadStatus {
                generation,
                text: format!("box list of {user} is too large, searching (up to a minute)…"),
            });
            kind = Load::UserSearch;
            result = client.search_owner(&user);
        }
        let _ = tx.send(Msg::Boxes {
            generation,
            kind,
            result,
        });
    });
}

pub fn spawn_detail(client: Client, tx: Sender<Msg>, tag: String) {
    thread::spawn(move || {
        let result = match crate::api::split_tag(&tag) {
            Some((u, n)) => client.box_detail(u, n),
            None => Err(anyhow::anyhow!("bad box tag {tag}")),
        };
        let _ = tx.send(Msg::Detail {
            tag,
            result: result.map(Box::new),
        });
    });
}

/// Streams `url` to `dest` (via a `.part` file), reporting progress.
pub fn spawn_download(
    client: Client,
    tx: Sender<Msg>,
    job: usize,
    url: String,
    dest: PathBuf,
    cancel: Arc<AtomicBool>,
) {
    thread::spawn(move || {
        let result = download(&client, &tx, job, &url, &dest, &cancel);
        if result.is_err() {
            let _ = std::fs::remove_file(part_path(&dest));
        }
        let _ = tx.send(Msg::Finished {
            job,
            result: result.map(|n| {
                format!(
                    "saved {} ({})",
                    dest.display(),
                    crate::actions::human_bytes(n)
                )
            }),
        });
    });
}

fn part_path(dest: &Path) -> PathBuf {
    let mut s = dest.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

fn download(
    client: &Client,
    tx: &Sender<Msg>,
    job: usize,
    url: &str,
    dest: &Path,
    cancel: &AtomicBool,
) -> Result<u64> {
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let mut resp = client
        .http()
        .get(url)
        .send()
        .with_context(|| format!("GET {url}"))?;
    if !resp.status().is_success() {
        bail!("GET {url}: HTTP {}", resp.status());
    }
    let total = resp.content_length();
    let part = part_path(dest);
    let mut file =
        std::fs::File::create(&part).with_context(|| format!("creating {}", part.display()))?;
    let mut buf = vec![0u8; 256 * 1024];
    let mut done: u64 = 0;
    let mut last = Instant::now();
    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!("cancelled");
        }
        let n = resp.read(&mut buf).context("reading response")?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).context("writing box file")?;
        done += n as u64;
        if last.elapsed() > Duration::from_millis(200) {
            last = Instant::now();
            let _ = tx.send(Msg::Progress { job, done, total });
        }
    }
    file.flush()?;
    drop(file);
    if let Some(t) = total
        && t != done
    {
        bail!("short download: got {done} of {t} bytes");
    }
    std::fs::rename(&part, dest).with_context(|| format!("renaming to {}", dest.display()))?;
    let _ = tx.send(Msg::Progress {
        job,
        done,
        total: Some(done),
    });
    Ok(done)
}

/// Runs an external program, forwarding its output line by line.
pub fn spawn_command(
    tx: Sender<Msg>,
    job: usize,
    program: PathBuf,
    args: Vec<String>,
    cwd: Option<PathBuf>,
) {
    thread::spawn(move || {
        let result = run_command(&tx, job, &program, &args, cwd.as_deref());
        let _ = tx.send(Msg::Finished { job, result });
    });
}

fn run_command(
    tx: &Sender<Msg>,
    job: usize,
    program: &Path,
    args: &[String],
    cwd: Option<&Path>,
) -> Result<String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(d) = cwd {
        std::fs::create_dir_all(d)?;
        cmd.current_dir(d);
    }
    let mut child = cmd
        .spawn()
        .with_context(|| format!("starting {}", program.display()))?;
    let forward = |r: Box<dyn Read + Send>, tx: Sender<Msg>| {
        thread::spawn(move || {
            for line in BufReader::new(r).lines().map_while(Result::ok) {
                // Progress bars redraw with \r; keep only the latest segment.
                let line = line
                    .rsplit('\r')
                    .next()
                    .unwrap_or("")
                    .trim_end()
                    .to_string();
                if !line.is_empty() {
                    let _ = tx.send(Msg::Line { job, line });
                }
            }
        })
    };
    let h1 = forward(Box::new(child.stdout.take().unwrap()), tx.clone());
    let h2 = forward(Box::new(child.stderr.take().unwrap()), tx.clone());
    let status = child.wait()?;
    let _ = h1.join();
    let _ = h2.join();
    if status.success() {
        Ok("completed".into())
    } else {
        bail!("exited with {status}")
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;

    /// `cargo test live_download -- --ignored`
    #[test]
    #[ignore]
    fn live_download_small_file() {
        let (tx, rx) = std::sync::mpsc::channel();
        let dir = std::env::temp_dir().join("vrb_dl_test");
        let dest = dir.join("sub").join("detail.json");
        let _ = std::fs::remove_dir_all(&dir);
        spawn_download(
            Client::new().unwrap(),
            tx,
            0,
            "https://vagrantcloud.com/api/v2/box/bento/ubuntu-26.04".into(),
            dest.clone(),
            Arc::new(AtomicBool::new(false)),
        );
        loop {
            if let Msg::Finished { result, .. } = rx.recv().unwrap() {
                result.unwrap();
                break;
            }
        }
        assert!(std::fs::metadata(&dest).unwrap().len() > 100);
        assert!(!part_path(&dest).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
