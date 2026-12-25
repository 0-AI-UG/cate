//! A stand-in for the parts of GitHub that skills are read from.

use std::{
    collections::BTreeMap,
    io::{self, BufRead, BufReader, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

const INDEX: &str = "/raw/0-AI-UG/cate/skills-index/skills-index.json";

struct Member {
    mode: &'static str,
    kind: &'static str,
    /// The size the tree gives.
    size: usize,
    sha: String,
    bytes: Vec<u8>,
}

struct Repo {
    stars: u64,
    commit: String,
    truncated: bool,
    members: BTreeMap<String, Member>,
}

#[derive(Default)]
struct State {
    commits: u64,
    repos: BTreeMap<String, Repo>,
    index: Option<String>,
    refuse: Option<u16>,
    refuse_once: Option<u16>,
    running: usize,
    most_at_once: usize,
    requests: Vec<String>,
}

pub struct GitHubStandIn {
    address: SocketAddr,
    state: Arc<Mutex<State>>,
    held: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

fn locked(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

fn blob_sha(bytes: &[u8]) -> io::Result<String> {
    let mut git = Command::new("/usr/bin/git")
        .args(["hash-object", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    git.stdin.take().expect("a pipe").write_all(bytes)?;
    let output = git.wait_with_output()?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

impl State {
    fn repo(&mut self, name: &str) -> &mut Repo {
        self.repos.get_mut(name).expect("a repository")
    }

    fn answer(&self, path: &str) -> (u16, Vec<u8>) {
        if let Some(status) = self.refuse {
            return (status, Vec::new());
        }
        if path == INDEX {
            return match &self.index {
                Some(index) => (200, index.clone().into_bytes()),
                None => (404, Vec::new()),
            };
        }
        let api = path.strip_prefix("/api/repos/");
        let Some(rest) = api.or_else(|| path.strip_prefix("/raw/")) else {
            return (404, Vec::new());
        };
        let mut parts = rest.splitn(3, '/');
        let name = [parts.next(), parts.next()].map(Option::unwrap_or_default);
        let Some(repo) = self.repos.get(&name.join("/")) else {
            return (404, Vec::new());
        };
        let route = parts.next().unwrap_or_default();
        if api.is_none() {
            let file = route
                .strip_prefix(&format!("{}/", repo.commit))
                .or_else(|| route.strip_prefix("main/"));
            return match file.and_then(|path| repo.members.get(path)) {
                Some(member) => (200, member.bytes.clone()),
                None => (404, Vec::new()),
            };
        }
        let answer = if route.is_empty() {
            serde_json::json!({
                "stargazers_count": repo.stars,
                "default_branch": "main",
                "pushed_at": "2026-12-01T00:00:00Z",
            })
        } else if ["commits/main", "commits/HEAD"].contains(&route) {
            serde_json::json!({
                "sha": repo.commit,
                "commit": { "tree": { "sha": repo.commit } },
            })
        } else if route == format!("git/trees/{}", repo.commit) || route == "git/trees/main" {
            let member = |(path, member): (&String, &Member)| {
                serde_json::json!({
                    "path": path, "mode": member.mode, "type": member.kind,
                    "size": member.size, "sha": member.sha,
                })
            };
            let tree: Vec<_> = repo.members.iter().map(member).collect();
            serde_json::json!({ "truncated": repo.truncated, "tree": tree })
        } else {
            return (404, Vec::new());
        };
        (200, answer.to_string().into_bytes())
    }
}

fn serve(mut stream: TcpStream, state: &Mutex<State>, held: &AtomicBool, stop: &AtomicBool) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut lines = BufReader::new(&stream).lines();
    let Some(Ok(first)) = lines.next() else {
        return;
    };
    // The rest of the request says nothing the stand-in needs.
    for line in lines.by_ref() {
        if line.is_ok_and(|line| !line.is_empty()) {
            continue;
        }
        break;
    }
    drop(lines);
    let target = first.split(' ').nth(1).unwrap_or_default();
    let path = target.split('?').next().unwrap_or_default().to_owned();
    {
        let mut state = locked(state);
        state.requests.push(path.clone());
        state.running += 1;
        state.most_at_once = state.most_at_once.max(state.running);
    }
    while held.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(5));
    }
    // Long enough for others to come meanwhile.
    std::thread::sleep(Duration::from_millis(5));
    let (status, body) = {
        let mut state = locked(state);
        state.running -= 1;
        match state.refuse_once.take() {
            Some(status) => (status, Vec::new()),
            None => state.answer(&path),
        }
    };
    let head = format!(
        "HTTP/1.1 {status} Answer\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
}

impl GitHubStandIn {
    pub fn start() -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        let state = Arc::new(Mutex::new(State::default()));
        let held = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = std::thread::spawn({
            let (state, held, stop) = (state.clone(), held.clone(), Arc::clone(&stop));
            move || {
                for stream in listener.incoming().flatten() {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let (state, held, stop) = (state.clone(), held.clone(), stop.clone());
                    std::thread::spawn(move || serve(stream, &state, &held, &stop));
                }
            }
        });
        Ok(Self {
            address,
            state,
            held,
            stop,
            thread: Some(thread),
        })
    }

    pub fn port(&self) -> u16 {
        self.address.port()
    }

    /// Puts a new commit with exactly these files into a repository.
    pub fn commit(&self, repo: &str, stars: u64, files: &[(&str, &str)]) -> io::Result<()> {
        let mut members = BTreeMap::new();
        for (path, text) in files {
            let bytes = text.as_bytes().to_vec();
            let member = Member {
                mode: "100644",
                kind: "blob",
                size: bytes.len(),
                sha: blob_sha(&bytes)?,
                bytes,
            };
            members.insert((*path).to_owned(), member);
        }
        let mut state = locked(&self.state);
        state.commits += 1;
        let repository = Repo {
            stars,
            commit: format!("{:040x}", state.commits),
            truncated: false,
            members,
        };
        state.repos.insert(repo.to_owned(), repository);
        Ok(())
    }

    /// Adds a symbolic link to the last commit.
    pub fn link(&self, repo: &str, path: &str, target: &str) -> io::Result<()> {
        let bytes = target.as_bytes().to_vec();
        let member = Member {
            mode: "120000",
            kind: "blob",
            size: bytes.len(),
            sha: blob_sha(&bytes)?,
            bytes,
        };
        let mut state = locked(&self.state);
        state.repo(repo).members.insert(path.to_owned(), member);
        Ok(())
    }

    /// Lets a file of the last commit arrive as something else.
    pub fn damage(&self, repo: &str, path: &str) {
        let mut state = locked(&self.state);
        let member = state.repo(repo).members.get_mut(path).expect("a file");
        member.bytes.fill(b'x');
    }

    /// Makes the tree say a file is that large.
    pub fn claim_size(&self, repo: &str, path: &str, size: usize) {
        let mut state = locked(&self.state);
        let member = state.repo(repo).members.get_mut(path).expect("a file");
        member.size = size;
    }

    /// Makes GitHub cut the list of files short.
    pub fn truncate(&self, repo: &str) {
        locked(&self.state).repo(repo).truncated = true;
    }

    /// The published skills index.
    pub fn publish_index(&self, index: &serde_json::Value) {
        locked(&self.state).index = Some(index.to_string());
    }

    /// Answers everything with that status until it is `None` again.
    pub fn refuse(&self, status: Option<u16>) {
        locked(&self.state).refuse = status;
    }

    /// Answers the next request with that status.
    pub fn refuse_once(&self, status: u16) {
        locked(&self.state).refuse_once = Some(status);
    }

    /// The most requests that were open together.
    pub fn most_at_once(&self) -> usize {
        locked(&self.state).most_at_once
    }

    /// Keeps every answer back while `held`.
    pub fn hold(&self, held: bool) {
        self.held.store(held, Ordering::Relaxed);
    }

    /// The paths asked for since the last call.
    pub fn requests(&self) -> Vec<String> {
        std::mem::take(&mut locked(&self.state).requests)
    }
}

impl Drop for GitHubStandIn {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(self.address);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
