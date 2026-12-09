//! On-demand snapshots for the independent Daemons drawer.
use std::{
    future::Future,
    os::unix::fs::MetadataExt,
    path::Path,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use tokio::{
    sync::{mpsc, oneshot},
    task::{JoinHandle, JoinSet},
    time::{sleep_until, timeout, timeout_at},
};
use zbus::{
    Connection, OwnedVariant, fdo::DBusProxy, names::OwnedUniqueName, wire::OwnedObjectPath,
};

use crate::service_inventory::{
    CpuReading, ProcessRow, SCOPE_LIMIT, ServiceMetrics, ServiceScope, cgroup_dir, read_bounded,
    read_cpu, run_systemctl, valid_unit,
};

const BUS_NAME: &str = "org.freedesktop.systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";
const MANAGER_PATH: &str = "/org/freedesktop/systemd1";
const UNIT: &str = "org.freedesktop.systemd1.Unit";
const SERVICE: &str = "org.freedesktop.systemd1.Service";
const CPU_WINDOW: Duration = Duration::from_millis(350);
const REPLY_LIMIT: usize = 512 * 1024;

#[derive(Clone)]
pub(super) struct Unit {
    pub(super) name: String,
    pub(super) scope: ServiceScope,
    path: Option<OwnedObjectPath>,
}

pub(super) struct Snapshot {
    pub(super) units: Vec<Unit>,
    pub(super) truncated: bool,
    manager: Option<Manager>,
}

#[derive(Clone)]
struct Manager {
    bus: Connection,
    owner: OwnedUniqueName,
}

type ListedUnit = (
    String,
    String,
    String,
    String,
    String,
    String,
    OwnedObjectPath,
    u32,
    String,
    OwnedObjectPath,
);

async fn snapshot_bus(scope: ServiceScope) -> Option<Snapshot> {
    let bus = match scope {
        ServiceScope::User => Connection::session().await,
        ServiceScope::System => Connection::system().await,
    }
    .ok()?;
    // Address the existing owner so introspection cannot activate a bus service.
    let owner = DBusProxy::new(&bus)
        .await
        .ok()?
        .get_name_owner(BUS_NAME.try_into().ok()?)
        .await
        .ok()?;
    let reply = bus
        .call_method(
            Some(owner.as_str()),
            MANAGER_PATH,
            Some(MANAGER),
            "ListUnitsByPatterns",
            &(&["running"][..], &["*.service"][..]),
        )
        .await
        .ok()?;
    // zbus has already received the message. Bound the application-level decode.
    if reply.data().bytes().len() > REPLY_LIMIT {
        return None;
    }
    let units: Vec<ListedUnit> = reply.body().deserialize().ok()?;
    Some(snapshot_from_rows(scope, Manager { bus, owner }, units))
}

fn bus_rows(scope: ServiceScope, rows: Vec<ListedUnit>) -> impl Iterator<Item = Unit> {
    rows.into_iter()
        .filter_map(move |(name, _, load, active, sub, following, path, ..)| {
            (load == "loaded"
                && active == "active"
                && sub == "running"
                && following.is_empty()
                && valid_unit(&name))
            .then_some(Unit {
                name,
                scope,
                path: Some(path),
            })
        })
}

fn snapshot_from_rows(scope: ServiceScope, manager: Manager, rows: Vec<ListedUnit>) -> Snapshot {
    finish(bus_rows(scope, rows).collect(), false, Some(manager))
}

fn finish(mut units: Vec<Unit>, truncated: bool, manager: Option<Manager>) -> Snapshot {
    units.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    units.dedup_by(|a, b| a.name == b.name);
    let truncated = truncated || units.len() > SCOPE_LIMIT;
    units.truncate(SCOPE_LIMIT);
    Snapshot {
        units,
        truncated,
        manager,
    }
}

fn parse_cli(scope: ServiceScope, stdout: &str, truncated: bool) -> Snapshot {
    let units = stdout
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_ascii_whitespace();
            let name = fields.next()?;
            (valid_unit(name)
                && fields.next()? == "loaded"
                && fields.next()? == "active"
                && fields.next()? == "running")
                .then(|| Unit {
                    name: name.to_owned(),
                    scope,
                    path: None,
                })
        })
        .collect();
    finish(units, truncated, None)
}

async fn snapshot(scope: ServiceScope, cancel: Arc<AtomicBool>) -> Option<Snapshot> {
    if let Ok(Some(rows)) = timeout(Duration::from_millis(1200), snapshot_bus(scope)).await {
        return Some(rows);
    }
    tokio::task::spawn_blocking(move || {
        let (stdout, truncated) = run_systemctl(
            scope,
            &cancel,
            &[
                "--plain",
                "--no-legend",
                "--full",
                "--type=service",
                "--state=running",
                "list-units",
            ],
            Duration::from_millis(800),
        )
        .ok()?;
        Some(parse_cli(
            scope,
            &String::from_utf8_lossy(&stdout),
            truncated,
        ))
    })
    .await
    .ok()
    .flatten()
}

impl Manager {
    async fn property<T: TryFrom<OwnedVariant>>(
        &self,
        path: &OwnedObjectPath,
        interface: &str,
        name: &str,
    ) -> Result<T, MetricStatus> {
        let reply = self
            .bus
            .call_method(
                Some(self.owner.as_str()),
                path.as_str(),
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &(interface, name),
            )
            .await
            .map_err(|err| match err {
                zbus::Error::FDO(error) if matches!(*error, zbus::fdo::Error::UnknownObject(_)) => {
                    MetricStatus::Ended
                }
                zbus::Error::MethodError(name, ..)
                    if name.as_str() == "org.freedesktop.systemd1.NoSuchUnit" =>
                {
                    MetricStatus::Ended
                }
                _ => MetricStatus::Unavailable,
            })?;
        if reply.data().bytes().len() > 8192 {
            return Err(MetricStatus::Unavailable);
        }
        let value: OwnedVariant = reply
            .body()
            .deserialize()
            .map_err(|_| MetricStatus::Unavailable)?;
        T::try_from(value).map_err(|_| MetricStatus::Unavailable)
    }

    async fn get<T: TryFrom<OwnedVariant>>(
        &self,
        path: &OwnedObjectPath,
        interface: &str,
        name: &str,
    ) -> Option<T> {
        self.property(path, interface, name).await.ok()
    }

    async fn invocation(&self, path: &OwnedObjectPath) -> Option<[u8; 16]> {
        let id: [u8; 16] = self
            .get::<Vec<u8>>(path, UNIT, "InvocationID")
            .await?
            .try_into()
            .ok()?;
        (id != [0; 16]).then_some(id)
    }

    async fn details(&self, path: &OwnedObjectPath, cancel: Arc<AtomicBool>) -> Option<Details> {
        let invocation = self.invocation(path).await?;
        let (kind, group, main_pid) = tokio::join!(
            self.get::<String>(path, SERVICE, "Type"),
            self.get::<String>(path, SERVICE, "ControlGroup"),
            self.get::<u32>(path, SERVICE, "MainPID"),
        );
        let main_pid = main_pid.filter(|pid| *pid > 0);
        let processes = if let Some(group) = group {
            tokio::task::spawn_blocking(move || read_processes(&group, main_pid, &cancel))
                .await
                .ok()?
        } else {
            Vec::new()
        };
        let state = self.get::<String>(path, UNIT, "SubState").await?;
        if state != "running" || self.invocation(path).await? != invocation {
            return None;
        }
        Some(Details {
            oneshot: kind.as_deref() == Some("oneshot"),
            main_pid,
            processes,
        })
    }
}

pub(super) const SWEEP_LIMIT: usize = 256;
const BATCH_SIZE: usize = 16;
const TREND_POINTS: [u64; 4] = [15, 30, 45, 58];
const SWEEP_BUDGET: Duration = Duration::from_secs(60);

#[derive(Clone, Copy)]
pub(super) enum MetricStatus {
    Pending,
    Available(ServiceMetrics),
    Unavailable,
    Ended,
}

pub(super) struct MetricUpdate {
    pub(super) rows: Vec<((ServiceScope, String), MetricStatus)>,
    pub(super) elapsed: Duration,
}

#[derive(Clone, Copy)]
struct Counters {
    at: Instant,
    identity: (u64, u64),
    cpu: Option<CpuReading>,
    memory: Option<u64>,
}

#[derive(Default)]
struct Average {
    cpu_usec: f64,
    cpu_seconds: f64,
    memory_integral: f64,
    memory_seconds: f64,
}

impl Average {
    fn observe(&mut self, before: Counters, after: Counters) {
        if let Some((usage, interval)) = after.cpu.and_then(|cpu| cpu.delta_since(before.cpu?)) {
            self.cpu_usec += usage as f64;
            self.cpu_seconds += interval.as_secs_f64();
        }
        if let (Some(a), Some(b)) = (before.memory, after.memory) {
            let elapsed = after.at.saturating_duration_since(before.at).as_secs_f64();
            self.memory_integral += (a as f64 + b as f64) * 0.5 * elapsed;
            self.memory_seconds += elapsed;
        }
    }

    fn metrics(&self, latest: Counters) -> ServiceMetrics {
        let cpu_percent = (latest.cpu.is_some() && self.cpu_seconds > 0.)
            .then(|| self.cpu_usec / (10_000. * self.cpu_seconds));
        let memory_bytes = if self.memory_seconds > 0. {
            latest
                .memory
                .map(|_| (self.memory_integral / self.memory_seconds).round() as u64)
        } else {
            latest.memory
        };
        ServiceMetrics {
            cpu_percent,
            memory_bytes,
        }
    }
}

async fn read_counters(dir: &Path, cancel: &Arc<AtomicBool>) -> Option<Counters> {
    let dir = dir.to_path_buf();
    let cancel = Arc::clone(cancel);
    tokio::task::spawn_blocking(move || {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let metadata = dir.metadata().ok()?;
        Some(Counters {
            at: Instant::now(),
            identity: (metadata.dev(), metadata.ino()),
            cpu: read_cpu(&dir),
            memory: read_bounded(&dir.join("memory.current"), 64)
                .and_then(|value| value.trim().parse().ok()),
        })
    })
    .await
    .ok()
    .flatten()
}

struct Track {
    unit: Unit,
    manager: Manager,
    path: OwnedObjectPath,
    dir: PathBuf,
    invocation: [u8; 16],
    previous: Counters,
    average: Average,
}

impl Track {
    async fn check(&self, sample: Option<Counters>) -> Result<Counters, MetricStatus> {
        let (state, invocation) = tokio::join!(
            self.manager
                .property::<String>(&self.path, UNIT, "SubState"),
            self.manager
                .property::<Vec<u8>>(&self.path, UNIT, "InvocationID"),
        );
        if state? != "running" || invocation? != self.invocation {
            return Err(MetricStatus::Ended);
        }
        let sample = sample.ok_or(MetricStatus::Unavailable)?;
        if sample.identity != self.previous.identity {
            return Err(MetricStatus::Ended);
        }
        Ok(sample)
    }

    async fn initial(
        unit: Unit,
        manager: Option<Manager>,
        cancel: &Arc<AtomicBool>,
    ) -> Result<(Self, MetricStatus), MetricStatus> {
        let (manager, path) = (
            manager.ok_or(MetricStatus::Unavailable)?,
            unit.path.clone().ok_or(MetricStatus::Unavailable)?,
        );
        let (invocation, group) = tokio::join!(
            manager.invocation(&path),
            manager.property::<String>(&path, SERVICE, "ControlGroup"),
        );
        let invocation = invocation.ok_or(MetricStatus::Unavailable)?;
        let dir =
            cgroup_dir(Path::new("/sys/fs/cgroup"), &group?).ok_or(MetricStatus::Unavailable)?;
        let previous = read_counters(&dir, cancel)
            .await
            .ok_or(MetricStatus::Unavailable)?;
        let mut track = Track {
            unit,
            manager,
            path,
            dir,
            invocation,
            previous,
            average: Average::default(),
        };
        if previous.cpu.is_some() {
            tokio::time::sleep(CPU_WINDOW).await;
        }
        let status = track.sample(cancel).await?;
        Ok((track, status))
    }

    async fn sample(&mut self, cancel: &Arc<AtomicBool>) -> Result<MetricStatus, MetricStatus> {
        let this = self.check(read_counters(&self.dir, cancel).await).await?;
        self.average.observe(self.previous, this);
        self.previous = this;
        let metrics = self.average.metrics(this);
        if metrics.cpu_percent.is_none() && metrics.memory_bytes.is_none() {
            return Err(MetricStatus::Unavailable);
        }
        Ok(MetricStatus::Available(metrics))
    }
}

pub(super) struct Sweep {
    _job: Job<()>,
    pub(super) updates: mpsc::Receiver<MetricUpdate>,
}

pub(super) fn metrics(units: Vec<(&Snapshot, &Unit)>) -> Option<Sweep> {
    let targets: Vec<_> = units
        .into_iter()
        .take(SWEEP_LIMIT)
        .map(|(snapshot, unit)| (snapshot.manager.clone(), unit.clone()))
        .collect();
    if targets.is_empty() {
        return None;
    }
    let (send, updates) = mpsc::channel(32);
    let job = Job::start(move |cancel| async move {
        let start = tokio::time::Instant::now();
        let work = async {
            let mut tracks = Vec::new();
            for batch in targets.chunks(BATCH_SIZE) {
                let mut tasks = JoinSet::new();
                for (manager, unit) in batch.iter().cloned() {
                    let cancel = Arc::clone(&cancel);
                    tasks.spawn(async move {
                        let key = (unit.scope, unit.name.clone());
                        let result = timeout(
                            Duration::from_millis(900),
                            Track::initial(unit, manager, &cancel),
                        )
                        .await
                        .unwrap_or(Err(MetricStatus::Unavailable));
                        (key, result)
                    });
                }
                let mut rows = Vec::new();
                while let Some(Ok((key, result))) = tasks.join_next().await {
                    let status = match result {
                        Ok((track, status)) => {
                            tracks.push(track);
                            status
                        }
                        Err(status) => status,
                    };
                    rows.push((key, status));
                }
                send.send(MetricUpdate {
                    rows,
                    elapsed: Duration::ZERO,
                })
                .await
                .ok()?;
            }
            for seconds in TREND_POINTS {
                if tracks.is_empty() {
                    break;
                }
                let time = start + Duration::from_secs(seconds);
                if time <= tokio::time::Instant::now() {
                    continue;
                }
                sleep_until(time).await;
                let mut next = Vec::with_capacity(tracks.len());
                let mut tracked = tracks.into_iter();
                loop {
                    let mut tasks = JoinSet::new();
                    for mut track in tracked.by_ref().take(BATCH_SIZE) {
                        let cancel = Arc::clone(&cancel);
                        tasks.spawn(async move {
                            let result = timeout(Duration::from_millis(500), track.sample(&cancel))
                                .await
                                .unwrap_or(Err(MetricStatus::Unavailable));
                            (track, result.unwrap_or_else(|status| status))
                        });
                    }
                    if tasks.is_empty() {
                        break;
                    }
                    let mut rows = Vec::new();
                    while let Some(Ok((track, status))) = tasks.join_next().await {
                        rows.push(((track.unit.scope, track.unit.name.clone()), status));
                        if !matches!(status, MetricStatus::Ended) {
                            next.push(track);
                        }
                    }
                    send.send(MetricUpdate {
                        rows,
                        elapsed: start.elapsed(),
                    })
                    .await
                    .ok()?;
                }
                tracks = next;
            }
            Some(())
        };
        let _ = timeout_at(start + SWEEP_BUDGET, work).await;
        cancel.store(true, Ordering::Relaxed);
        Some(())
    })?;
    Some(Sweep { _job: job, updates })
}

pub(super) struct Details {
    pub(super) oneshot: bool,
    pub(super) main_pid: Option<u32>,
    pub(super) processes: Vec<ProcessRow>,
}

fn read_processes(group: &str, main_pid: Option<u32>, cancel: &AtomicBool) -> Vec<ProcessRow> {
    let Some(dir) = cgroup_dir(Path::new("/sys/fs/cgroup"), group) else {
        return Vec::new();
    };
    if cancel.load(Ordering::Relaxed) {
        return Vec::new();
    }
    let members = read_bounded(&dir.join("cgroup.procs"), 4096).unwrap_or_default();
    let mut pids: Vec<u32> = main_pid.into_iter().collect();
    for line in members.split_inclusive('\n').take(64) {
        if let Some(pid) = line.strip_suffix('\n').and_then(|value| value.parse().ok())
            && pid > 0
            && !pids.contains(&pid)
        {
            pids.push(pid);
        }
    }
    // SAFETY: these sysconf selectors take no pointers and return scalar values.
    let clock = unsafe { nix::libc::sysconf(nix::libc::_SC_CLK_TCK) };
    // SAFETY: same as above.
    let page = unsafe { nix::libc::sysconf(nix::libc::_SC_PAGESIZE) };
    pids.into_iter()
        .take(12)
        .take_while(|_| !cancel.load(Ordering::Relaxed))
        .filter_map(|pid| process(pid, group, clock, page))
        .take(6)
        .collect()
}

struct ProcessStat {
    start: u64,
    cpu_ticks: Option<u64>,
    resident_pages: Option<u64>,
}

fn process_stat(stat: &str) -> Option<ProcessStat> {
    let (_, fields) = stat.rsplit_once(") ")?;
    let mut fields = fields.split_ascii_whitespace();
    if matches!(fields.next()?, "Z" | "X" | "x") {
        return None;
    }
    // /proc/PID/stat fields 14, 15, 22 and 24; omit children's CPU time.
    let user = fields.nth(10)?.parse::<u64>().ok();
    let system = fields.next()?.parse::<u64>().ok();
    let start = fields.nth(6)?.parse().ok()?;
    let resident_pages = fields.nth(1).and_then(|pages| pages.parse().ok());
    Some(ProcessStat {
        start,
        cpu_ticks: user
            .zip(system)
            .and_then(|(user, system)| user.checked_add(system)),
        resident_pages,
    })
}

fn in_group(links: &str, group: &str) -> bool {
    links
        .split_inclusive('\n')
        .filter_map(|line| line.strip_suffix('\n')?.strip_prefix("0::"))
        .any(|path| {
            path == group
                || path
                    .strip_prefix(group)
                    .is_some_and(|suffix| suffix.starts_with('/'))
        })
}

fn process(
    pid: u32,
    group: &str,
    clock: nix::libc::c_long,
    page: nix::libc::c_long,
) -> Option<ProcessRow> {
    let dir = Path::new("/proc").join(pid.to_string());
    let stat = || process_stat(&read_bounded(&dir.join("stat"), 4096)?);
    let start = stat()?.start;
    if !in_group(&read_bounded(&dir.join("cgroup"), 4096)?, group) {
        return None;
    }
    let name = read_bounded(&dir.join("comm"), 128)?
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(48)
        .collect::<String>();
    let sample = stat()?;
    if sample.start != start || name.is_empty() {
        return None;
    }
    Some(ProcessRow {
        pid,
        name,
        cpu_seconds: (clock > 0)
            .then(|| sample.cpu_ticks.map(|ticks| ticks / clock as u64))
            .flatten(),
        resident_bytes: (page > 0)
            .then(|| sample.resident_pages?.checked_mul(page as u64))
            .flatten(),
    })
}

pub(super) struct Job<T> {
    task: JoinHandle<()>,
    cancel: Arc<AtomicBool>,
    result: oneshot::Receiver<Option<T>>,
}

impl<T: Send + 'static> Job<T> {
    fn start<F>(work: impl FnOnce(Arc<AtomicBool>) -> F) -> Option<Self>
    where
        F: Future<Output = Option<T>> + Send + 'static,
    {
        let runtime = tokio::runtime::Handle::try_current().ok()?;
        let cancel = Arc::new(AtomicBool::new(false));
        let (send, result) = oneshot::channel();
        let work = work(cancel.clone());
        let task = runtime.spawn(async move {
            let _ = send.send(work.await);
        });
        Some(Self {
            task,
            result,
            cancel,
        })
    }

    pub(super) fn poll(&mut self) -> Poll<T> {
        match self.result.try_recv() {
            Ok(result) => Poll::Done(result),
            Err(oneshot::error::TryRecvError::Closed) => Poll::Done(None),
            Err(oneshot::error::TryRecvError::Empty) => Poll::Pending,
        }
    }
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.task.abort();
    }
}

pub(super) enum Poll<T> {
    Pending,
    Done(Option<T>),
}

pub(super) fn list(scope: ServiceScope) -> Option<Job<Snapshot>> {
    Job::start(move |cancel| snapshot(scope, cancel))
}

pub(super) fn details(snapshot: &Snapshot, unit: &Unit) -> Option<Job<Details>> {
    let manager = snapshot.manager.clone()?;
    let path = unit.path.clone()?;
    Job::start(move |cancel| async move {
        timeout(Duration::from_secs(2), manager.details(&path, cancel))
            .await
            .ok()
            .flatten()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_stat_reads_only_own_cpu_and_resident_pages() {
        let line = "12 (worker) one) S 0 0 0 0 0 0 0 0 0 0 35 4 999 999 0 0 0 0 2345 0 27";
        let stat = process_stat(line).unwrap();
        assert_eq!(stat.start, 2345);
        assert_eq!(stat.cpu_ticks, Some(39));
        assert_eq!(stat.resident_pages, Some(27));
    }

    #[test]
    fn summary_filtering_is_bounded_and_keeps_scope() {
        let stdout = format!(
            "same.service loaded active running First\nsame.service loaded active running Alias\n\
             exited.service loaded active exited Finished\nwaiting.socket loaded active running Socket\n\
             bad/id.service loaded active running Invalid\n{}",
            (0..600)
                .map(|i| format!("unit-{i:03}.service loaded active running Test\n"))
                .collect::<String>()
        );
        for scope in [ServiceScope::User, ServiceScope::System] {
            let result = parse_cli(scope, &stdout, false);
            assert!(result.truncated);
            assert_eq!(result.units.len(), SCOPE_LIMIT);
            assert_eq!(result.units[0].name, "same.service");
            assert!(
                result
                    .units
                    .iter()
                    .all(|row| row.scope == scope && row.path.is_none())
            );
        }
    }

    #[test]
    fn group_membership_does_not_confuse_sibling_units_or_v1() {
        assert!(in_group("0::/a.service/sub\n", "/a.service"));
        assert!(in_group("0::/a.service\n", "/a.service"));
        assert!(!in_group("0::/a.service-other\n", "/a.service"));
        assert!(!in_group("1:cpu:/a.service\n", "/a.service"));
        assert!(!in_group("0::/a.service", "/a.service"));
    }

    #[test]
    fn sampled_memory_is_weighted_by_elapsed_time() {
        let mut trend = Average::default();
        let start = Counters {
            at: Instant::now(),
            identity: (1, 2),
            cpu: None,
            memory: Some(100),
        };
        let middle = Counters {
            at: start.at + Duration::from_secs(1),
            memory: Some(300),
            ..start
        };
        let end = Counters {
            at: start.at + Duration::from_secs(4),
            ..middle
        };
        trend.observe(start, middle);
        trend.observe(middle, end);
        assert_eq!(trend.metrics(end).memory_bytes, Some(275));
        assert_eq!(trend.metrics(end).cpu_percent, None);
        assert_eq!(
            trend
                .metrics(Counters {
                    memory: None,
                    ..end
                })
                .memory_bytes,
            None
        );
    }

    #[tokio::test]
    async fn drop_signals_cancellation_to_blocking_work() {
        let (started, ready) = oneshot::channel();
        let job: Job<()> = Job::start(move |cancel| async move {
            let _ = started.send(cancel);
            std::future::pending().await
        })
        .unwrap();
        let cancel = ready.await.unwrap();
        drop(job);
        assert!(cancel.load(Ordering::Relaxed));
    }
}
