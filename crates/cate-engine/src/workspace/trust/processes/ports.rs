//! Listening TCP ports anywhere in a terminal's process tree (legacy
//! `procScan.listeningPorts`), for the sidebar's port mark. One scan runs
//! off the process worker at most every few seconds; a catalog shows the
//! last finished scan and never waits for one. It also reads each root's
//! working directory, which shells save for restart. Linux reads `/proc`; other
//! Unix systems run one `ps` and one `lsof`.

use cate_protocol::terminal_rpc::MAX_TERMINAL_PORTS;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const SCAN_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct ListeningPorts {
    scan: Arc<Mutex<Scan>>,
}

#[derive(Default)]
struct Scan {
    started: Option<Instant>,
    running: bool,
    by_root: BTreeMap<u32, Vec<u16>>,
    directories: BTreeMap<u32, PathBuf>,
}

/// Reads the ports and the working directory of each root process.
type ScanRoots = fn(&BTreeSet<u32>) -> (Scanned, BTreeMap<u32, PathBuf>);

impl ListeningPorts {
    /// The ports the last scan found under `root`, starting a scan of
    /// `roots` when the last one is due.
    pub(super) fn refresh(&self, roots: &BTreeSet<u32>) {
        self.refresh_with(roots, |roots| {
            let directories = roots
                .iter()
                .filter_map(|root| Some((*root, super::links::working_directory(*root)?)))
                .collect();
            (scan_roots(roots), directories)
        });
    }

    fn refresh_with(&self, roots: &BTreeSet<u32>, scan: ScanRoots) {
        let mut state = self.scan.lock().unwrap_or_else(|p| p.into_inner());
        state.by_root.retain(|root, _| roots.contains(root));
        state.directories.retain(|root, _| roots.contains(root));
        if roots.is_empty()
            || state.running
            || state
                .started
                .is_some_and(|started| started.elapsed() < SCAN_INTERVAL)
        {
            return;
        }
        state.running = true;
        state.started = Some(Instant::now());
        let slot = Arc::clone(&self.scan);
        let roots = roots.clone();
        let spawned = thread::Builder::new()
            .name("cate-terminal-ports".into())
            .spawn(move || {
                let (found, directories) = scan(&roots);
                let mut state = slot.lock().unwrap_or_else(|p| p.into_inner());
                state.running = false;
                state.by_root = found;
                state.directories = directories;
            });
        if spawned.is_err() {
            state.running = false;
        }
    }

    pub(super) fn of(&self, root: u32) -> Vec<u16> {
        self.scan
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .by_root
            .get(&root)
            .cloned()
            .unwrap_or_default()
    }

    /// The working directory the last scan found for `root`.
    pub(super) fn directory(&self, root: u32) -> Option<PathBuf> {
        self.scan
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .directories
            .get(&root)
            .cloned()
    }
}

type Scanned = BTreeMap<u32, Vec<u16>>;

/// Each root with the listening ports of its whole tree, ascending.
fn scan_roots(roots: &BTreeSet<u32>) -> Scanned {
    let Some(parents) = process_parents() else {
        return Scanned::new();
    };
    let root_of = tree_roots(roots, &parents);
    let mut found = Scanned::new();
    for (pid, port) in listening(&root_of) {
        if let Some(root) = root_of.get(&pid) {
            found.entry(*root).or_default().push(port);
        }
    }
    for ports in found.values_mut() {
        ports.sort_unstable();
        ports.dedup();
        ports.truncate(MAX_TERMINAL_PORTS);
    }
    found
}

/// Every process in the trees under `roots`, mapped to its root.
fn tree_roots(roots: &BTreeSet<u32>, parents: &[(u32, u32)]) -> BTreeMap<u32, u32> {
    let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for (pid, parent) in parents {
        children.entry(*parent).or_default().push(*pid);
    }
    let mut root_of = BTreeMap::new();
    for root in roots {
        let mut stack = vec![*root];
        while let Some(pid) = stack.pop() {
            if root_of.insert(pid, *root).is_none() {
                stack.extend(children.get(&pid).into_iter().flatten());
            }
        }
    }
    root_of
}

/// `(pid, parent)` for every process.
#[cfg(target_os = "linux")]
fn process_parents() -> Option<Vec<(u32, u32)>> {
    let mut parents = Vec::new();
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse().ok()) else {
            continue;
        };
        if let Some(parent) = std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| stat_parent(&stat))
        {
            parents.push((pid, parent));
        }
    }
    Some(parents)
}

/// The parent field of `/proc/<pid>/stat`, after the parenthesized name.
#[cfg(any(target_os = "linux", test))]
fn stat_parent(stat: &str) -> Option<u32> {
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(not(target_os = "linux"))]
fn process_parents() -> Option<Vec<(u32, u32)>> {
    let output = std::process::Command::new("/bin/ps")
        .args(["-axo", "pid=,ppid="])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| parse_ps(&String::from_utf8_lossy(&output.stdout)))
}

#[cfg(any(not(target_os = "linux"), test))]
fn parse_ps(stdout: &str) -> Vec<(u32, u32)> {
    stdout
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
        })
        .collect()
}

/// `(pid, port)` for each listening TCP socket the processes hold.
#[cfg(target_os = "linux")]
fn listening(processes: &BTreeMap<u32, u32>) -> Vec<(u32, u16)> {
    let mut ports = BTreeMap::new();
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        if let Ok(text) = std::fs::read_to_string(table) {
            ports.extend(listening_inodes(&text));
        }
    }
    let mut found = Vec::new();
    for pid in processes.keys() {
        let Ok(descriptors) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            continue;
        };
        for descriptor in descriptors.flatten() {
            let Ok(target) = std::fs::read_link(descriptor.path()) else {
                continue;
            };
            let inode = target
                .to_str()
                .and_then(|t| t.strip_prefix("socket:["))
                .and_then(|t| t.strip_suffix(']'))
                .and_then(|t| t.parse::<u64>().ok());
            if let Some(port) = inode.and_then(|inode| ports.get(&inode)) {
                found.push((*pid, *port));
            }
        }
    }
    found
}

/// Socket inodes in the LISTEN state (`0A`) of a `/proc/net/tcp*` table.
#[cfg(any(target_os = "linux", test))]
fn listening_inodes(table: &str) -> BTreeMap<u64, u16> {
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.get(3) != Some(&"0A") {
                return None;
            }
            let port = u16::from_str_radix(fields.get(1)?.rsplit(':').next()?, 16).ok()?;
            let inode = fields.get(9)?.parse().ok()?;
            (port != 0 && inode != 0).then_some((inode, port))
        })
        .collect()
}

#[cfg(not(target_os = "linux"))]
fn listening(processes: &BTreeMap<u32, u32>) -> Vec<(u32, u16)> {
    if processes.is_empty() {
        return Vec::new();
    }
    let pids = processes
        .keys()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    // `-a` ANDs the TCP filter with `-p`; lsof exits 1 when some processes
    // have no listeners but still prints the others.
    let Ok(output) = std::process::Command::new("/usr/sbin/lsof")
        .args([
            "-iTCP",
            "-sTCP:LISTEN",
            "-P",
            "-n",
            "-a",
            "-p",
            &pids,
            "-F",
            "pn",
        ])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    parse_lsof(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(any(not(target_os = "linux"), test))]
fn parse_lsof(stdout: &str) -> Vec<(u32, u16)> {
    let mut pid = None;
    let mut found = Vec::new();
    for line in stdout.lines() {
        if let Some(number) = line.strip_prefix('p') {
            pid = number.parse().ok();
        } else if let (Some(name), Some(pid)) = (line.strip_prefix('n'), pid)
            && let Some(port) = name.rsplit(':').next().and_then(|p| p.parse().ok())
            && port != 0
        {
            found.push((pid, port));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trees_map_every_descendant_to_its_terminal_once() {
        let parents = [(10, 1), (11, 10), (12, 11), (20, 1), (21, 20), (30, 1)];
        let roots = BTreeSet::from([10, 20]);
        let root_of = tree_roots(&roots, &parents);
        assert_eq!(
            root_of,
            BTreeMap::from([(10, 10), (11, 10), (12, 10), (20, 20), (21, 20)])
        );
        assert_eq!(
            parse_ps("  10     1\n 11 10\nbad\n"),
            vec![(10, 1), (11, 10)]
        );
        assert_eq!(stat_parent("12 (a (b) c) S 11 12 13"), Some(11));
    }

    #[test]
    fn lsof_and_proc_tables_name_only_listening_ports() {
        let lsof = "p11\nf5\nn*:3000\nf6\nn127.0.0.1:5173\np12\nn[::1]:8080\nnbad\n";
        assert_eq!(parse_lsof(lsof), vec![(11, 3000), (11, 5173), (12, 8080)]);
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   \
            0: 00000000:0BB8 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4242 1\n   \
            1: 0100007F:1F90 0100007F:9C40 01 00000000:00000000 00:00000000 00000000  1000        0 4343 1\n";
        assert_eq!(listening_inodes(table), BTreeMap::from([(4242, 3000)]));
    }

    #[test]
    fn legacy_proc_stat_names_do_not_change_the_decoded_parent() {
        for (record, parent) in [
            ("4242 (zsh) S 4200 4242 4242 0 -1 ...", 4200),
            ("99 (Web Content (1)) R 50 99 99", 50),
            ("7 (claude-code) S 1 7 7", 1),
        ] {
            assert_eq!(stat_parent(record), Some(parent), "{record}");
        }
    }

    #[test]
    fn legacy_procfs_decodes_ipv6_listening_inodes_and_rejects_malformed_stat() {
        let table = "sl local_address rem_address st tx_queue rx_queue tr tm->when retrnsmt uid timeout inode\n\
            2: 00000000000000000000000000000000:1F90 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000 1000 0 71717 1";
        assert_eq!(listening_inodes(table), BTreeMap::from([(71717, 8080)]));
        assert_eq!(stat_parent("not a stat line"), None);
        assert_eq!(stat_parent("123 (sh) S notanumber"), None);
    }

    #[test]
    fn legacy_procfs_maps_the_exact_ipv4_listener_and_ignores_established_connections() {
        let header = "sl local_address rem_address st tx_queue rx_queue tr tm->when retrnsmt uid timeout inode";
        let listening = "0: 0100007F:1538 00000000:0000 0A 00000000:00000000 00:00000000 00000000 1000 0 98765 1 ...";
        let established = "1: 0100007F:1538 0100007F:9999 01 00000000:00000000 00:00000000 00000000 1000 0 55555 1 ...";
        assert_eq!(
            listening_inodes(&format!("{header}\n{listening}\n{established}")),
            BTreeMap::from([(98765, 5432)]),
        );
        assert!(listening_inodes(&format!("{header}\n{established}")).is_empty());
    }

    #[test]
    fn legacy_ps_rows_keep_their_parent_links_when_the_command_contains_spaces() {
        let rows = "  1     0 /sbin/launchd\n 10     1 /bin/zsh\n 20    10 npm run dev\n";
        assert_eq!(parse_ps(rows), vec![(1, 0), (10, 1), (20, 10)]);
    }

    #[test]
    fn a_scan_runs_off_the_caller_and_at_most_once_per_interval() {
        fn fake(roots: &BTreeSet<u32>) -> (Scanned, BTreeMap<u32, PathBuf>) {
            (
                roots.iter().map(|root| (*root, vec![3000, 8080])).collect(),
                roots.iter().map(|root| (*root, "/work".into())).collect(),
            )
        }
        let ports = ListeningPorts::default();
        assert!(ports.of(7).is_empty());
        let roots = BTreeSet::from([7]);
        ports.refresh_with(&roots, fake);
        let deadline = Instant::now() + Duration::from_secs(5);
        while ports.of(7).is_empty() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(ports.of(7), vec![3000, 8080]);
        assert_eq!(ports.directory(7), Some("/work".into()));
        // Within the interval nothing rescans; a root that left is forgotten.
        ports.refresh_with(&BTreeSet::from([8]), fake);
        assert!(ports.of(7).is_empty() && ports.of(8).is_empty());
        assert!(ports.directory(7).is_none());
    }

    #[test]
    fn this_process_listening_shows_under_its_own_tree() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let me = std::process::id();
        let found = scan_roots(&BTreeSet::from([me]));
        assert!(
            found.get(&me).is_some_and(|ports| ports.contains(&port)),
            "{found:?} lacks {port}"
        );
    }
}
