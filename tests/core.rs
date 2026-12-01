use project_launcher::{
    batch::{Batch, Event as BatchEvent},
    config::{Config, ConfigStore, Project, ProjectType, Step},
    logs::Log,
    ports,
    runner::{Event, Runner},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

fn project(id: &str, commands: &[&str]) -> Project {
    Project {
        id: id.into(),
        name: id.into(),
        commands: commands
            .iter()
            .map(|s| Step {
                command: s.to_string(),
                ..Step::default()
            })
            .collect(),
        ..Project::default()
    }
}
fn runner() -> Runner {
    Runner::new(Arc::new(|| {}))
}
fn wait(runner: &mut Runner, timeout: Duration) -> Vec<Event> {
    let deadline = Instant::now() + timeout;
    let mut events = Vec::new();
    while runner.count() > 0 {
        assert!(Instant::now() < deadline, "process did not finish");
        events.extend(runner.poll());
        std::thread::sleep(Duration::from_millis(10));
    }
    events
}
fn output(events: &[Event]) -> String {
    let mut log = Log::default();
    for event in events {
        if let Event::Output { stderr, bytes, .. } = event {
            log.feed(*stderr, bytes);
        }
    }
    log.finish();
    log.text()
}
fn codes(events: &[Event]) -> Vec<i32> {
    events
        .iter()
        .filter_map(|e| {
            if let Event::Finished { code, .. } = e {
                Some(*code)
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn config_compatibility_and_extensions() {
    let config = Config::parse(br#"{"future":true,"startupPorts":[3000,8080,3000],"projects":[{"id":"old","name":"old","workingDir":null,"command":"echo ok","future":{"x":1}},{"id":"new","name":"new","commands":[{"name":null,"command":"echo new","future":2}]},{"id":"script","name":"script","type":"script","script":"echo first\necho second"}]}"#).unwrap();
    assert_eq!(config.startup_ports, vec![3000, 8080]);
    assert_eq!(
        Config::parse(b"\xef\xbb\xbf{\"projects\":[],\"startupPorts\":[3000.0]}")
            .unwrap()
            .startup_ports,
        vec![3000]
    );
    assert_eq!(config.projects[0].commands[0].command, "echo ok");
    assert_eq!(Config::parse(&config.json().unwrap()).unwrap(), config);
    let saved = String::from_utf8(config.json().unwrap()).unwrap();
    assert!(saved.contains("future"));
    assert!(!saved.contains("\"command\": \"echo ok\",\n    \"future"));
}
#[test]
fn config_rejects_invalid_data() {
    for data in [
        "{}",
        "[]",
        r#"{"projects":null}"#,
        r#"{"projects":[],"startupPorts":[0]}"#,
        r#"{"projects":[],"startupPorts":[65536]}"#,
        r#"{"projects":[],"startupPorts":[1.5]}"#,
        r#"{"projects":[{"id":"a","name":"a","commands":[] }]}"#,
        r#"{"projects":[{"id":"a","name":"a","type":"script","script":" "}]}"#,
        r#"{"projects":[{"id":"a","name":"a","type":"other","command":"ok"}]}"#,
        r#"{"projects":[{"id":"a","name":"a","command":"ok"},{"id":"a","name":"a","command":"ok"}]}"#,
    ] {
        assert!(Config::parse(data.as_bytes()).is_err(), "accepted {data}");
    }
}
#[test]
fn store_backup_lock_and_invalid_save() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.json");
    std::fs::write(&path, b"{broken original").unwrap();
    let store = ConfigStore::open(path.clone()).unwrap();
    assert!(store.load().is_err());
    assert!(ConfigStore::open(path.clone()).is_err());
    #[cfg(unix)]
    {
        let alias = temp.path().join("alias.json");
        std::os::unix::fs::symlink(&path, &alias).unwrap();
        assert!(ConfigStore::open(alias).is_err());
    }
    let config = Config {
        projects: vec![project("test", &["echo ok"])],
        ..Config::default()
    };
    store.save(&config).unwrap();
    assert_eq!(store.load().unwrap(), config);
    assert_eq!(
        std::fs::read(temp.path().join("config.json.pre-cpui.bak")).unwrap(),
        b"{broken original"
    );
    let mut invalid = config.clone();
    invalid.projects[0].name.clear();
    assert!(store.save(&invalid).is_err());
    assert_eq!(store.load().unwrap(), config);
    store.save(&Config::default()).unwrap();
    assert_eq!(
        std::fs::read(temp.path().join("config.json.pre-cpui.bak")).unwrap(),
        b"{broken original"
    );
    drop(store);
    assert!(ConfigStore::open(path).is_ok());
}
#[test]
fn ansi_utf8_split_styles_and_progress() {
    let mut log = Log::default();
    for byte in "\u{1b}[31m中文\u{1b}[0m plain\rprogress\r\n\u{1b}[38;2;1;2;3mRGB\u{1b}[48;5;196m!\u{1b}]0;title\u{7}".as_bytes() { log.feed(false, &[*byte]); }
    assert_eq!(log.text(), "progress\nRGB!");
    let line = log.lines.back().unwrap();
    assert_eq!(line.spans[0].style.foreground, Some(0x010203));
    assert_eq!(line.spans[1].style.background, Some(0xff0000));
    log.feed(true, "错误".as_bytes());
    assert_eq!(
        log.lines
            .back()
            .unwrap()
            .spans
            .last()
            .unwrap()
            .style
            .foreground,
        None
    );
}
#[test]
fn log_is_bounded_and_incomplete_utf8_flushes() {
    let mut log = Log::default();
    log.append(&"line\n".repeat(12000));
    assert!(log.lines.len() <= 10000);
    log.append(&"长".repeat(400000));
    assert!(log.text().len() <= 1_000_000);
    log.feed(false, &[0xe4]);
    log.finish();
    assert!(log.text().ends_with('\u{fffd}'));
}
#[test]
fn commands_share_environment_and_stop_after_failure() {
    let mut runner = runner();
    #[cfg(unix)]
    let p = project(
        "shell",
        &[
            "value=中文",
            "printf '%s\\n' \"$value\"",
            "false",
            "echo SHOULD_NOT_RUN",
        ],
    );
    #[cfg(windows)]
    let p = project(
        "shell",
        &[
            "$value='中文'",
            "Write-Output $value",
            "cmd /c exit 7",
            "Write-Output SHOULD_NOT_RUN",
        ],
    );
    runner.start(&p).unwrap();
    assert!(runner.start(&p).is_err());
    let events = wait(&mut runner, Duration::from_secs(20));
    assert!(output(&events).contains("中文"));
    assert!(!output(&events).contains("SHOULD_NOT_RUN"));
    assert_ne!(codes(&events), vec![0]);
}
#[test]
fn scripts_run_once_and_projects_run_concurrently() {
    let temp = tempfile::tempdir().unwrap();
    let mut script = project("script", &[]);
    script.kind = ProjectType::Script;
    script.working_dir = temp.path().to_string_lossy().into_owned();
    #[cfg(unix)]
    {
        script.script = "echo once >> count.txt\necho 中文".into();
    }
    #[cfg(windows)]
    {
        script.script = "Add-Content count.txt once\nWrite-Output 中文".into();
    }
    let mut runner = runner();
    runner.start(&script).unwrap();
    runner
        .start(&project("command", &["echo command"]))
        .unwrap();
    assert_eq!(runner.count(), 2);
    let events = wait(&mut runner, Duration::from_secs(20));
    assert_eq!(codes(&events), vec![0, 0]);
    assert!(output(&events).contains("中文"));
    assert_eq!(
        std::fs::read_to_string(temp.path().join("count.txt"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}
#[test]
fn stop_and_drop_clean_up_processes_without_log_deadlock() {
    #[cfg(unix)]
    let p = project("sleep", &["echo ready; sleep 30"]);
    #[cfg(windows)]
    let p = project("sleep", &["Write-Output ready; Start-Sleep 30"]);
    let mut runner = runner();
    runner.start(&p).unwrap();
    runner.stop_all();
    let events = wait(&mut runner, Duration::from_secs(10));
    assert_eq!(codes(&events), vec![-1]);
    #[cfg(unix)]
    let p = project(
        "flood",
        &["while :; do printf 'a lot of output to fill the bounded log channel\\n'; done"],
    );
    #[cfg(windows)]
    let p = project("flood", &["while ($true) { Write-Output ('x' * 8192) }"]);
    runner.start(&p).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let start = Instant::now();
    drop(runner);
    assert!(start.elapsed() < Duration::from_secs(10));
}
#[test]
fn tcp_query_ipv4_ipv6_and_self_protection() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let snapshot = ports::query(port).unwrap();
    assert!(snapshot.occupied);
    assert!(snapshot.owners.iter().any(|o| o.pid == std::process::id()));
    assert!(ports::terminate(&snapshot).is_err());
    drop(listener);
    assert!(!ports::query(port).unwrap().occupied);
    if let Ok(listener) = std::net::TcpListener::bind("[::1]:0") {
        assert!(
            ports::query(listener.local_addr().unwrap().port())
                .unwrap()
                .occupied
        );
    }
}
fn batch_event(batch: &mut Batch) -> BatchEvent {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(e) = batch.poll() {
            return e;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
}
#[test]
fn batch_checks_ports_requires_confirmation_and_can_cancel() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let config = Config {
        startup_ports: vec![listener.local_addr().unwrap().port()],
        projects: vec![project("p", &["echo ready"])],
        ..Config::default()
    };
    let mut batch = Batch::default();
    let wake = Arc::new(|| {});
    batch.start(&config, wake.clone()).unwrap();
    assert!(batch.start(&config, wake.clone()).is_err());
    assert!(matches!(batch_event(&mut batch), BatchEvent::Checked(_)));
    assert!(batch.busy());
    batch.confirm(false, wake.clone());
    assert!(!batch.busy());
    assert!(batch.pending.is_empty());
    batch.start(&config, wake.clone()).unwrap();
    batch.cancel();
    assert!(matches!(batch_event(&mut batch), BatchEvent::Cancelled));
    batch.start(&config, wake.clone()).unwrap();
    assert!(matches!(batch_event(&mut batch), BatchEvent::Checked(_)));
    batch.confirm(true, wake);
    assert!(matches!(batch_event(&mut batch), BatchEvent::Failed(_))); // own process is protected
    assert!(ports::query(config.startup_ports[0]).unwrap().occupied);
}
#[test]
fn batch_rejects_bad_directories_before_touching_ports() {
    let mut p = project("p", &["echo no"]);
    p.working_dir = "/not/a/real/project-launcher/working/directory".into();
    let config = Config {
        projects: vec![p],
        ..Config::default()
    };
    let mut batch = Batch::default();
    assert!(batch.start(&config, Arc::new(|| {})).is_err());
    assert!(!batch.busy());
}

#[test]
fn listener_helper() {
    let Some(path) = std::env::var_os("PROJECT_LAUNCHER_TEST_LISTEN_FILE") else {
        return;
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let second = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let second_path = project_launcher::config::sidecar(std::path::Path::new(&path), ".second");
    std::fs::write(second_path, second.local_addr().unwrap().port().to_string()).unwrap();
    std::fs::write(path, listener.local_addr().unwrap().port().to_string()).unwrap();
    loop {
        std::thread::sleep(Duration::from_secs(1));
        std::hint::black_box((&listener, &second));
    }
}
#[test]
fn terminate_real_port_owner_and_batch_release() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("port.txt");
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "listener_helper", "--nocapture"])
        .env("PROJECT_LAUNCHER_TEST_LISTEN_FILE", &file)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    struct Cleanup<'a>(&'a mut std::process::Child);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let cleanup = Cleanup(&mut child);
    let deadline = Instant::now() + Duration::from_secs(15);
    while !file.exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let port = std::fs::read_to_string(&file).unwrap().parse().unwrap();
    let snapshot = ports::query(port).unwrap();
    assert!(snapshot.owners.iter().any(|o| o.pid == cleanup.0.id()));
    let mut stale = snapshot.clone();
    stale.owners[0].started += 1;
    assert!(ports::terminate(&stale).is_err());
    let config = Config {
        projects: vec![project("p", &["echo ready"])],
        startup_ports: vec![
            port,
            std::fs::read_to_string(project_launcher::config::sidecar(&file, ".second"))
                .unwrap()
                .parse()
                .unwrap(),
        ],
        ..Config::default()
    };
    let mut batch = Batch::default();
    let wake = Arc::new(|| {});
    batch.start(&config, wake.clone()).unwrap();
    assert!(matches!(batch_event(&mut batch), BatchEvent::Checked(_)));
    batch.confirm(true, wake);
    assert!(matches!(batch_event(&mut batch), BatchEvent::Ready));
    assert!(!ports::query(port).unwrap().occupied);
    assert!(!cleanup.0.wait().unwrap().success());
}
#[cfg(unix)]
#[test]
fn shell_exit_and_stop_clean_descendant_process_groups() {
    for early_exit in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pid");
        let source = format!(
            "sleep 30 &\necho $! > '{}'\n{}",
            file.display(),
            if early_exit { "exit 0" } else { "wait" }
        );
        let mut runner = runner();
        runner.start(&project("tree", &[&source])).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !file.exists() {
            assert!(Instant::now() < deadline);
            runner.poll();
            std::thread::sleep(Duration::from_millis(10));
        }
        if !early_exit {
            runner.stop_all();
        }
        wait(&mut runner, Duration::from_secs(10));
        let pid: i32 = std::fs::read_to_string(file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // A killed orphan may remain a zombie until the system's init reaps it.
        let running = || {
            if unsafe { libc::kill(pid, 0) } != 0 {
                return false;
            }
            #[cfg(target_os = "linux")]
            {
                std::fs::read_to_string(format!("/proc/{pid}/stat"))
                    .is_ok_and(|s| !s.split(") ").nth(1).unwrap_or("").starts_with('Z'))
            }
            #[cfg(not(target_os = "linux"))]
            {
                true
            }
        };
        while running() {
            assert!(Instant::now() < deadline, "descendant survived");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn renamed_config_migrates_original_bytes_and_keeps_existing_data() {
    let dir = tempfile::tempdir().unwrap();
    let legacy_path = dir.path().join("previous/config.json");
    std::fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
    let original = b"{\"projects\":[],\"future\":true}\n";
    std::fs::write(&legacy_path, original).unwrap();
    let store = ConfigStore::open(dir.path().join("ProjectLauncher/config.json")).unwrap();
    assert!(store.migrate_legacy(&legacy_path).unwrap());
    assert_eq!(std::fs::read(&store.path).unwrap(), original);
    assert_eq!(std::fs::read(&legacy_path).unwrap(), original);
    let current = Config {
        projects: vec![project("current", &["echo current"])],
        ..Config::default()
    };
    store.save(&current).unwrap();
    assert!(!store.migrate_legacy(&legacy_path).unwrap());
    assert_eq!(store.load().unwrap(), current);
}

#[test]
fn renamed_config_respects_legacy_locks_and_keeps_damaged_json_repairable() {
    let dir = tempfile::tempdir().unwrap();
    let legacy_path = dir.path().join("previous/config.json");
    std::fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
    std::fs::write(&legacy_path, b"{damaged original").unwrap();
    let old = ConfigStore::open(legacy_path.clone()).unwrap();
    let store = ConfigStore::open(dir.path().join("ProjectLauncher/config.json")).unwrap();
    assert!(store.migrate_legacy(&legacy_path).is_err());
    assert!(!store.path.exists());
    drop(old);
    let qt_lock = project_launcher::config::sidecar(&legacy_path, ".lock");
    std::fs::write(&qt_lock, b"legacy lock").unwrap();
    assert!(store.migrate_legacy(&legacy_path).is_err());
    assert!(!store.path.exists());
    std::fs::remove_file(qt_lock).unwrap();
    assert!(store.migrate_legacy(&legacy_path).unwrap());
    assert!(store.load().is_err());
    assert_eq!(std::fs::read(&store.path).unwrap(), b"{damaged original");
    assert_eq!(std::fs::read(&legacy_path).unwrap(), b"{damaged original");
}
