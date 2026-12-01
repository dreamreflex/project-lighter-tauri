use crate::{
    Wake,
    config::{Project, ProjectType},
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashMap,
    io::Read,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, Sender, SyncSender},
    thread::{self, JoinHandle},
    time::Duration,
};

#[derive(Debug)]
pub enum Event {
    Output {
        id: String,
        stderr: bool,
        bytes: Vec<u8>,
    },
    Finished {
        id: String,
        code: i32,
    },
}
struct Job {
    stop: Sender<()>,
    thread: JoinHandle<()>,
}
pub struct Runner {
    jobs: HashMap<String, Job>,
    tx: SyncSender<Event>,
    rx: Option<Receiver<Event>>,
    wake: Wake,
}
pub fn script(project: &Project) -> String {
    let commands = match project.kind {
        ProjectType::Script => vec![project.script.as_str()],
        ProjectType::Command => project
            .commands
            .iter()
            .map(|c| c.command.as_str())
            .collect(),
    };
    #[cfg(unix)]
    {
        format!("set -e\n{}\n", commands.join("\n"))
    }
    #[cfg(windows)]
    {
        // The shell waits until it has been assigned to the kill-on-close Job.
        let mut source = String::from(
            "[void][Console]::ReadLine();\n[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false);\n$OutputEncoding = [Console]::OutputEncoding;\n$ErrorActionPreference = 'Stop';\ntry {\n",
        );
        for command in commands {
            source.push_str(command);
            source.push_str("\nif (!$?) { if ($LASTEXITCODE) { exit $LASTEXITCODE }; exit 1 }\n");
        }
        source.push_str("} catch { [Console]::Error.WriteLine($_); exit 1 }; exit 0\n");
        source
    }
}
impl Runner {
    pub fn new(wake: Wake) -> Self {
        let (tx, rx) = mpsc::sync_channel(128);
        Self {
            jobs: HashMap::new(),
            tx,
            rx: Some(rx),
            wake,
        }
    }
    pub fn running(&self, id: &str) -> bool {
        self.jobs.contains_key(id)
    }
    pub fn count(&self) -> usize {
        self.jobs.len()
    }
    pub fn start(&mut self, project: &Project) -> Result<()> {
        ensure!(!self.running(&project.id), "项目已运行");
        project.validate()?;
        project.validate_directory()?;
        #[cfg(unix)]
        let mut command = {
            use std::os::unix::process::CommandExt;
            let mut c = Command::new("/bin/sh");
            c.arg("-c").arg(script(project));
            // SAFETY: setsid is async-signal-safe and touches no Rust runtime state.
            unsafe {
                c.pre_exec(|| {
                    if libc::setsid() < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            c
        };
        #[cfg(windows)]
        let mut command = {
            use base64::Engine;
            use std::os::windows::process::CommandExt;
            let source: Vec<u8> = script(project)
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect();
            let mut c = Command::new("powershell.exe");
            c.args([
                "-NoLogo",
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-EncodedCommand",
                &base64::engine::general_purpose::STANDARD.encode(source),
            ]);
            c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            c
        };
        if !project.working_dir.is_empty() {
            command.current_dir(&project.working_dir);
        }
        command
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUTF8", "1");
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        command.stdin(if cfg!(windows) {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        let mut child = command.spawn().context("无法启动项目 Shell")?;
        let tree = match ProcessTree::new(&mut child) {
            Ok(tree) => tree,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        let stdout = child.stdout.take().context("无法读取 stdout")?;
        let stderr = child.stderr.take().context("无法读取 stderr")?;
        let (stop, stopped) = mpsc::channel();
        let tx = self.tx.clone();
        let wake = self.wake.clone();
        let id = project.id.clone();
        let worker = thread::spawn(move || {
            let out = read_pipe(stdout, false, id.clone(), tx.clone(), wake.clone());
            let err = read_pipe(stderr, true, id.clone(), tx.clone(), wake.clone());
            let code = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break status.code().unwrap_or(-1),
                    Err(_) => {
                        tree.kill();
                        let _ = child.kill();
                        let _ = child.wait();
                        break -1;
                    }
                    _ => {}
                }
                match stopped.recv_timeout(Duration::from_millis(25)) {
                    Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                        tree.kill();
                        let _ = child.kill();
                        let _ = child.wait();
                        break -1;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            };
            // Also clean descendants left behind by an already exited shell.
            tree.kill();
            let _ = out.join();
            let _ = err.join();
            let _ = tx.send(Event::Finished { id, code });
            wake();
        });
        self.jobs.insert(
            project.id.clone(),
            Job {
                stop,
                thread: worker,
            },
        );
        Ok(())
    }
    pub fn stop(&self, id: &str) {
        if let Some(job) = self.jobs.get(id) {
            let _ = job.stop.send(());
        }
    }
    pub fn stop_all(&self) {
        for id in self.jobs.keys() {
            self.stop(id);
        }
    }
    pub fn poll(&mut self) -> Vec<Event> {
        // Limit work per frame, while retaining backpressure for verbose programs.
        let events: Vec<_> = self.rx.as_ref().unwrap().try_iter().take(256).collect();
        for event in &events {
            if let Event::Finished { id, .. } = event
                && let Some(job) = self.jobs.remove(id)
            {
                let _ = job.thread.join();
            }
        }
        if events.len() == 256 {
            (self.wake)();
        }
        events
    }
}
impl Drop for Runner {
    fn drop(&mut self) {
        self.stop_all();
        // Disconnect before joining so a full log channel cannot deadlock shutdown.
        self.rx.take();
        for (_, job) in self.jobs.drain() {
            let _ = job.thread.join();
        }
    }
}
fn read_pipe(
    mut pipe: impl Read + Send + 'static,
    stderr: bool,
    id: String,
    tx: SyncSender<Event>,
    wake: Wake,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut bytes = [0; 8192];
        loop {
            match pipe.read(&mut bytes) {
                Ok(0) => break,
                Ok(n) => {
                    if tx
                        .send(Event::Output {
                            id: id.clone(),
                            stderr,
                            bytes: bytes[..n].to_vec(),
                        })
                        .is_err()
                    {
                        break;
                    }
                    wake();
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    })
}

#[cfg(unix)]
struct ProcessTree(u32);
#[cfg(unix)]
impl ProcessTree {
    fn new(child: &mut Child) -> Result<Self> {
        Ok(Self(child.id()))
    }
    fn kill(&self) {
        unsafe {
            libc::kill(-(self.0 as i32), libc::SIGKILL);
        }
    }
}

#[cfg(windows)]
struct ProcessTree(usize);
#[cfg(windows)]
impl ProcessTree {
    fn new(child: &mut Child) -> Result<Self> {
        use std::{io::Write, os::windows::io::AsRawHandle};
        use windows_sys::Win32::System::JobObjects::*;
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            ensure!(!handle.is_null(), "无法创建 Windows Job");
            let tree = Self(handle as usize);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as _,
                std::mem::size_of_val(&limits) as u32,
            ) == 0
            {
                return Err(std::io::Error::last_os_error().into());
            }
            if AssignProcessToJobObject(handle, child.as_raw_handle()) == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            child
                .stdin
                .take()
                .context("无法释放 Shell 启动门")?
                .write_all(b"\n")?;
            Ok(tree)
        }
    }
    fn kill(&self) {
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0 as _, 1);
        }
    }
}
#[cfg(windows)]
impl Drop for ProcessTree {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0 as _);
        }
    }
}
