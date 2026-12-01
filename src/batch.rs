use crate::{
    Wake,
    config::{Config, Project},
    ports::{self, Snapshot},
};
use anyhow::{Result, ensure};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

#[derive(Debug)]
pub enum Event {
    Checked(Vec<Snapshot>),
    Ready,
    Failed(String),
    Cancelled,
}
#[derive(Default)]
pub struct Batch {
    pub pending: Vec<Project>,
    pub snapshots: Vec<Snapshot>,
    worker: Option<JoinHandle<()>>,
    rx: Option<Receiver<Event>>,
    cancelled: Arc<AtomicBool>,
    busy: bool,
}
impl Batch {
    pub fn busy(&self) -> bool {
        self.busy
    }
    pub fn start(&mut self, config: &Config, wake: Wake) -> Result<()> {
        ensure!(!self.busy, "正在检查启动端口");
        config.validate()?;
        for p in &config.projects {
            p.validate_directory()?;
        }
        self.pending = config.projects.clone();
        self.snapshots.clear();
        self.busy = true;
        self.cancelled = Arc::new(AtomicBool::new(false));
        let ports = config.startup_ports.clone();
        let cancel = self.cancelled.clone();
        self.spawn(wake, move || {
            let mut snapshots = Vec::new();
            for port in ports {
                if cancel.load(Ordering::SeqCst) {
                    return Ok(Event::Cancelled);
                }
                let snapshot = ports::query(port)?;
                ensure!(
                    !snapshot.occupied || (!snapshot.owners.is_empty() && !snapshot.unidentified),
                    "TCP {port} 被占用但无法识别进程"
                );
                snapshots.push(snapshot);
            }
            if snapshots.iter().any(|s| s.occupied) {
                Ok(Event::Checked(snapshots))
            } else {
                Ok(Event::Ready)
            }
        });
        Ok(())
    }
    fn spawn(&mut self, wake: Wake, work: impl FnOnce() -> Result<Event> + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.worker = Some(thread::spawn(move || {
            let result = work().unwrap_or_else(|e| Event::Failed(format!("{e:#}")));
            let _ = tx.send(result);
            wake();
        }));
    }
    pub fn confirm(&mut self, accepted: bool, wake: Wake) {
        if !self.busy || self.snapshots.is_empty() {
            return;
        }
        if !accepted {
            self.cancel();
            return;
        }
        let snapshots = std::mem::take(&mut self.snapshots);
        let cancel = self.cancelled.clone();
        self.spawn(wake, move || {
            let mut terminated = std::collections::HashSet::new();
            for snapshot in &snapshots {
                if cancel.load(Ordering::SeqCst) {
                    return Ok(Event::Cancelled);
                }
                // A process may own several configured ports; an already free port is OK.
                if snapshot.occupied {
                    let current = ports::query(snapshot.port)?;
                    if !current.occupied {
                        continue;
                    }
                    if !current.unidentified
                        && !current.owners.is_empty()
                        && current.owners.iter().all(|o| terminated.contains(&o.pid))
                    {
                        continue;
                    }
                    let mut remaining = snapshot.clone();
                    remaining.owners.retain(|o| !terminated.contains(&o.pid));
                    ports::terminate(&remaining)?;
                    terminated.extend(remaining.owners.iter().map(|o| o.pid));
                }
            }
            for _ in 0..30 {
                if cancel.load(Ordering::SeqCst) {
                    return Ok(Event::Cancelled);
                }
                let all_free = snapshots
                    .iter()
                    .map(|s| ports::query(s.port))
                    .collect::<Result<Vec<_>>>()?
                    .iter()
                    .all(|s| !s.occupied);
                if all_free {
                    return Ok(Event::Ready);
                }
                thread::sleep(Duration::from_millis(100));
            }
            anyhow::bail!("端口仍被占用，未启动项目，请重新查询")
        });
    }
    pub fn poll(&mut self) -> Option<Event> {
        let event = self.rx.as_ref()?.try_recv().ok()?;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.rx = None;
        if self.cancelled.load(Ordering::SeqCst) {
            self.busy = false;
            self.pending.clear();
            return Some(Event::Cancelled);
        }
        if let Event::Checked(ref snapshots) = event {
            self.snapshots = snapshots.clone();
        } else {
            self.busy = false;
        }
        Some(event)
    }
    pub fn cancel(&mut self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if self.worker.is_none() {
            self.busy = false;
        }
        self.pending.clear();
        self.snapshots.clear();
    }
}
impl Drop for Batch {
    fn drop(&mut self) {
        self.cancel();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
