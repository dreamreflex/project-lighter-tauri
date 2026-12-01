use anyhow::{Context, Result};
use cpui::{
    App, Appearance, Color, FileDialog, Font, IconName, Key, Painter, Rect, Shortcut, Sizing, Ui,
    Window,
};
use project_launcher::{
    Wake,
    batch::{self, Batch},
    config::{self, Config, ConfigStore, Project, ProjectType, Step},
    logs::{Line, Log},
    ports::{self, Snapshot},
    runner::{Event, Runner},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, mpsc},
    thread,
};

#[derive(Default, Serialize, Deserialize)]
pub struct Preferences {
    pub dark: bool,
    #[serde(default = "yes")]
    pub follow: bool,
}
fn yes() -> bool {
    true
}
#[derive(Clone, Copy, PartialEq)]
enum Page {
    Projects,
    Ports,
    Config,
}
enum Action {
    Delete(String),
    Replace(Config),
    Reload,
    Quit,
    Kill(Snapshot),
    Batch,
}
struct Confirmation {
    action: Action,
    description: String,
}
enum PortEvent {
    Query(Snapshot),
    Killed,
}
struct PortTask {
    rx: mpsc::Receiver<Result<PortEvent>>,
    worker: thread::JoinHandle<()>,
}

pub struct ProjectLauncher {
    pub config: Config,
    pub preferences: Preferences,
    valid: bool,
    runner: Runner,
    batch: Batch,
    wake: Wake,
    waker: Arc<Mutex<Option<cpui::Waker>>>,
    page: Page,
    selected: String,
    search: String,
    filter: usize,
    logs: HashMap<String, Log>,
    exit_codes: HashMap<String, i32>,
    editor: Option<Project>,
    editing_existing: bool,
    editor_error: String,
    json: String,
    startup_ports: String,
    port: String,
    port_result: Option<Snapshot>,
    port_task: Option<PortTask>,
    status: String,
    error: String,
    confirmation: Option<Confirmation>,
    open_confirmation: bool,
    pending_replace: Option<(Config, bool)>,
    quit_when_stopped: bool,
    focus_search: bool,
    log_export: Option<String>,
    pub store: ConfigStore,
}
impl ProjectLauncher {
    pub fn new(store: ConfigStore) -> Self {
        let loaded = store.load();
        let valid = loaded.is_ok();
        let error = loaded
            .as_ref()
            .err()
            .map(|e| format!("读取配置失败：{e:#}。可在配置管理中修复 JSON 或导入备份。"))
            .unwrap_or_default();
        let config = loaded.unwrap_or_default();
        let json = std::fs::read_to_string(&store.path)
            .unwrap_or_else(|_| String::from_utf8(config.json().unwrap()).unwrap());
        let preferences = std::fs::read(config::sidecar(&store.path, ".ui.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or(Preferences {
                dark: false,
                follow: true,
            });
        let waker: Arc<Mutex<Option<cpui::Waker>>> = Arc::default();
        let slot = waker.clone();
        let wake: Wake = Arc::new(move || {
            if let Ok(slot) = slot.lock()
                && let Some(waker) = &*slot
            {
                waker.wake();
            }
        });
        Self {
            selected: config
                .projects
                .first()
                .map(|p| p.id.clone())
                .unwrap_or_default(),
            startup_ports: config
                .startup_ports
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(", "),
            store,
            config,
            preferences,
            valid,
            error,
            runner: Runner::new(wake.clone()),
            batch: Batch::default(),
            wake,
            waker,
            page: if valid { Page::Projects } else { Page::Config },
            search: String::new(),
            filter: 0,
            logs: HashMap::new(),
            exit_codes: HashMap::new(),
            editor: None,
            editing_existing: false,
            editor_error: String::new(),
            json,
            port: "3000".into(),
            port_result: None,
            port_task: None,
            status: "就绪".into(),
            confirmation: None,
            open_confirmation: false,
            pending_replace: None,
            quit_when_stopped: false,
            focus_search: false,
            log_export: None,
        }
    }
    fn active(&self) -> bool {
        self.runner.count() > 0 || self.batch.busy()
    }
    fn fail(&mut self, error: impl std::fmt::Display) {
        self.error = error.to_string();
    }
    fn ask(&mut self, action: Action, description: impl Into<String>) {
        self.confirmation = Some(Confirmation {
            action,
            description: description.into(),
        });
        self.open_confirmation = true;
    }
    fn persist_preferences(&mut self) {
        let result = serde_json::to_vec_pretty(&self.preferences)
            .map_err(anyhow::Error::from)
            .and_then(|b| config::atomic_write(&config::sidecar(&self.store.path, ".ui.json"), &b));
        if let Err(e) = result {
            self.fail(e);
        }
    }
    fn commit(&mut self, config: Config) -> bool {
        if let Err(e) = self.store.save(&config) {
            self.fail(format!("保存失败：{e:#}"));
            return false;
        }
        self.apply(config);
        self.status = "配置已保存".into();
        true
    }
    fn apply(&mut self, config: Config) {
        if !config.projects.iter().any(|p| p.id == self.selected) {
            self.selected = config
                .projects
                .first()
                .map(|p| p.id.clone())
                .unwrap_or_default();
        }
        self.json = String::from_utf8(config.json().unwrap()).unwrap();
        self.startup_ports = config
            .startup_ports
            .iter()
            .map(u16::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        self.logs
            .retain(|id, _| config.projects.iter().any(|p| &p.id == id));
        self.exit_codes
            .retain(|id, _| config.projects.iter().any(|p| &p.id == id));
        self.config = config;
        self.valid = true;
        self.error.clear();
    }
    fn start(&mut self, project: &Project) {
        match self.runner.start(project) {
            Ok(()) => {
                self.exit_codes.remove(&project.id);
                let log = self.logs.entry(project.id.clone()).or_default();
                log.finish();
                log.append(&format!(
                    "\n── {} ──\n工作目录：{}\n",
                    project.name,
                    if project.working_dir.is_empty() {
                        "."
                    } else {
                        &project.working_dir
                    }
                ));
            }
            Err(e) => self.fail(format!("启动失败：{e:#}")),
        }
    }
    fn begin_edit(&mut self, ui: &mut Ui<'_>, project: Option<Project>) {
        self.editing_existing = project.is_some();
        self.editor = Some(project.unwrap_or_else(|| Project {
            id: format!(
                    "project-{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos()
                ),
            commands: vec![Step {
                name: "启动".into(),
                ..Step::default()
            }],
            ..Project::default()
        }));
        self.editor_error.clear();
        ui.open_dialog("editor");
    }
    fn execute(&mut self, action: Action, ui: &mut Ui<'_>) {
        match action {
            Action::Delete(id) => {
                if self.runner.running(&id) {
                    self.fail("请先停止项目");
                    return;
                }
                let mut config = self.config.clone();
                config.projects.retain(|p| p.id != id);
                self.commit(config);
            }
            Action::Replace(config) => {
                self.batch.cancel();
                self.runner.stop_all();
                if self.runner.count() == 0 {
                    self.commit(config);
                } else {
                    self.pending_replace = Some((config, true));
                }
            }
            Action::Reload => match self.store.load() {
                Ok(config) => {
                    self.batch.cancel();
                    self.runner.stop_all();
                    // Reload never writes to disk. Delay applying until processes finish.
                    if self.runner.count() == 0 {
                        self.apply(config);
                    } else {
                        self.pending_replace = Some((config, false));
                    }
                    self.status = "配置已刷新".into();
                }
                Err(e) => self.fail(format!("刷新失败：{e:#}")),
            },
            Action::Quit => {
                self.batch.cancel();
                self.runner.stop_all();
                self.quit_when_stopped = true;
                if !self.active() {
                    ui.quit();
                }
            }
            Action::Kill(snapshot) => self.spawn_port(move || {
                ports::terminate(&snapshot)?;
                Ok(PortEvent::Killed)
            }),
            Action::Batch => self.batch.confirm(true, self.wake.clone()),
        }
    }
    fn spawn_port(&mut self, work: impl FnOnce() -> Result<PortEvent> + Send + 'static) {
        if self.port_task.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let wake = self.wake.clone();
        self.port_task = Some(PortTask {
            rx,
            worker: thread::spawn(move || {
                let _ = tx.send(work());
                wake();
            }),
        });
    }
    fn query_port(&mut self) {
        match self.port.trim().parse::<u16>() {
            Ok(port) if port > 0 => {
                self.port_result = None;
                self.spawn_port(move || Ok(PortEvent::Query(ports::query(port)?)));
            }
            _ => self.fail("请输入 1–65535 的端口号"),
        }
    }
    fn poll(&mut self, ui: &mut Ui<'_>) {
        *self.waker.lock().unwrap() = Some(ui.waker());
        for event in self.runner.poll() {
            match event {
                Event::Output { id, stderr, bytes } => {
                    self.logs.entry(id).or_default().feed(stderr, &bytes)
                }
                Event::Finished { id, code } => {
                    let log = self.logs.entry(id.clone()).or_default();
                    log.finish();
                    log.append(&format!("\n[进程已退出，退出码：{code}]\n"));
                    self.exit_codes.insert(id, code);
                }
            }
        }
        if let Some(event) = self.batch.poll() {
            match event {
                batch::Event::Checked(snapshots) => {
                    let details = snapshots
                        .iter()
                        .filter(|s| s.occupied)
                        .map(|s| {
                            format!(
                                "TCP {}：{}",
                                s.port,
                                s.owners
                                    .iter()
                                    .map(|o| format!("{} (PID {})", o.name, o.pid))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    self.ask(Action::Batch, format!("一键启动需要先结束以下端口占用进程：\n{details}\n确认后释放端口并启动全部项目。"));
                }
                batch::Event::Ready => {
                    for p in std::mem::take(&mut self.batch.pending) {
                        self.start(&p);
                    }
                }
                batch::Event::Failed(e) => self.fail(e),
                batch::Event::Cancelled => self.status = "已取消一键启动".into(),
            }
        }
        let result = self
            .port_task
            .as_ref()
            .and_then(|task| task.rx.try_recv().ok());
        if let Some(result) = result {
            if let Some(task) = self.port_task.take() {
                let _ = task.worker.join();
            }
            match result {
                Ok(PortEvent::Query(snapshot)) => {
                    if self.port.trim().parse::<u16>().ok() == Some(snapshot.port) {
                        self.port_result = Some(snapshot);
                    }
                }
                Ok(PortEvent::Killed) => {
                    self.port_result = None;
                    self.status = "已结束占用进程，请重新查询端口".into();
                }
                Err(e) => self.fail(format!("端口操作失败：{e:#}")),
            }
        }
        if !self.active() {
            if let Some((config, save)) = self.pending_replace.take() {
                if save {
                    self.commit(config);
                } else {
                    self.apply(config);
                }
            }
            if self.quit_when_stopped {
                ui.quit();
            }
        }
        if let Some(paths) = ui.file_dialog_result("folder")
            && let (Some(path), Some(editor)) = (paths.first(), self.editor.as_mut())
        {
            editor.working_dir = path.to_string_lossy().into_owned();
        }
        if let Some(path) = ui
            .file_dialog_result("import")
            .and_then(|p| p.first())
            .cloned()
        {
            match std::fs::read(path)
                .map_err(anyhow::Error::from)
                .and_then(|bytes| Config::parse(&bytes))
            {
                Ok(config) => self.ask(
                    Action::Replace(config),
                    "导入会覆盖当前配置，并停止正在运行的项目。原配置将在首次写入前备份。",
                ),
                Err(e) => self.fail(format!("导入失败：{e:#}")),
            }
        }
        if let Some(path) = ui
            .file_dialog_result("export")
            .and_then(|p| p.first())
            .cloned()
        {
            let result = self
                .config
                .json()
                .and_then(|bytes| self.export(&path, &bytes));
            match result {
                Ok(()) => self.status = "配置已导出".into(),
                Err(e) => self.fail(e),
            }
        }
        if let Some(path) = ui
            .file_dialog_result("log-export")
            .and_then(|p| p.first())
            .cloned()
            && let Some(text) = self.log_export.take()
        {
            match self.export(&path, text.as_bytes()) {
                Ok(()) => self.status = "日志已保存".into(),
                Err(e) => self.fail(e),
            }
        }
    }
    fn export(&self, path: &std::path::Path, bytes: &[u8]) -> Result<()> {
        let absolute = std::path::absolute(path)?;
        let destination = if absolute.exists() {
            absolute.canonicalize()?
        } else {
            absolute
                .parent()
                .context("导出目录不存在")?
                .canonicalize()?
                .join(absolute.file_name().context("导出文件名无效")?)
        };
        anyhow::ensure!(
            destination != self.store.path,
            "导出请使用其他文件名；修改当前配置请使用保存 JSON"
        );
        config::atomic_write(path, bytes)
    }
    fn sidebar(&mut self, ui: &mut Ui<'_>) {
        ui.column()
            .w(240)
            .h_fill()
            .p(18)
            .gap(12)
            .bg_surface()
            .bordered()
            .children(|ui| {
                ui.row().gap(10).items_center().children(|ui| {
                    ui.icon(IconName::Zap).size(26);
                    ui.heading("ProjectLauncher");
                });
                ui.text("项目启动器").muted().text_sm();
                ui.separator();
                ui.sidebar_item(&mut self.page, Page::Projects, "项目工作台")
                    .icon(IconName::Folder);
                ui.sidebar_item(&mut self.page, Page::Ports, "端口工具")
                    .icon(IconName::Search);
                ui.sidebar_item(&mut self.page, Page::Config, "配置管理")
                    .icon(IconName::Settings);
                ui.spacer();
                if ui
                    .button(if self.preferences.dark {
                        "切换浅色主题"
                    } else {
                        "切换深色主题"
                    })
                    .ghost()
                    .w_fill()
                    .clicked()
                {
                    self.preferences.dark = !self.preferences.dark;
                    ui.set_appearance(if self.preferences.dark {
                        Appearance::Dark
                    } else {
                        Appearance::Light
                    });
                    self.persist_preferences();
                }
                ui.text(format!("v{} · Rust + CPUI", env!("CARGO_PKG_VERSION")))
                    .text_sm()
                    .muted();
            });
    }
    fn projects_page(&mut self, ui: &mut Ui<'_>) {
        ui.row()
            .w_fill()
            .justify_between()
            .items_center()
            .children(|ui| {
                ui.column().gap(4).children(|ui| {
                    ui.heading("项目工作台");
                    ui.text("管理命令与脚本，让开发环境随时就绪。").muted();
                });
                ui.row().gap(8).children(|ui| {
                    if ui
                        .button(if self.active() {
                            "一键关闭"
                        } else {
                            "一键启动"
                        })
                        .primary()
                        .disabled(!self.valid || self.config.projects.is_empty())
                        .clicked()
                    {
                        if self.active() {
                            self.batch.cancel();
                            self.runner.stop_all();
                        } else if let Err(e) = self.batch.start(&self.config, self.wake.clone()) {
                            self.fail(format!("{e:#}"));
                        }
                    }
                    if ui
                        .button("新建项目")
                        .disabled(!self.valid || self.batch.busy())
                        .clicked()
                    {
                        self.begin_edit(ui, None);
                    }
                });
            });
        ui.row().w_fill().gap(12).children(|ui| {
            for (label, value) in [
                ("全部项目", self.config.projects.len()),
                ("正在运行", self.runner.count()),
                (
                    "已停止",
                    self.config
                        .projects
                        .len()
                        .saturating_sub(self.runner.count()),
                ),
            ] {
                ui.card().w_fill().p(14).gap(4).children(|ui| {
                    ui.text(label).muted().text_sm();
                    ui.heading(value);
                });
            }
        });
        ui.row().fill().gap(16).children(|ui| {
            ui.column().w(250).h_fill().gap(10).children(|ui| {
                let search = ui
                    .text_input(&mut self.search)
                    .placeholder("搜索项目或工作目录…")
                    .clearable()
                    .w_fill()
                    .response();
                if self.focus_search {
                    ui.focus(&search);
                    self.focus_search = false;
                }
                ui.select(
                    &mut self.filter,
                    &[(0, "全部项目"), (1, "正在运行"), (2, "已停止")],
                )
                .w_fill();
                let query = self.search.to_lowercase();
                let projects: Vec<_> = self
                    .config
                    .projects
                    .iter()
                    .filter(|p| {
                        let running = self.runner.running(&p.id);
                        (self.filter == 0
                            || (self.filter == 1 && running)
                            || (self.filter == 2 && !running))
                            && format!("{} {}", p.name, p.working_dir)
                                .to_lowercase()
                                .contains(&query)
                    })
                    .map(|p| (p.id.clone(), p.name.clone()))
                    .collect();
                if projects.is_empty() {
                    ui.text("没有匹配的项目").muted();
                }
                ui.list(projects.len())
                    .h_fill()
                    .row_height(58)
                    .show(|ui, index| {
                        let (id, name) = &projects[index];
                        ui.key(id, |ui| {
                            ui.column().w_fill().gap(2).children(|ui| {
                                ui.sidebar_item(&mut self.selected, id.clone(), name).icon(
                                    if self.runner.running(id) {
                                        IconName::Play
                                    } else {
                                        IconName::Folder
                                    },
                                );
                                ui.text(if self.runner.running(id) {
                                    "运行中".to_owned()
                                } else if let Some(code) = self.exit_codes.get(id) {
                                    format!("已退出 · {code}")
                                } else {
                                    "待启动".into()
                                })
                                .text_sm()
                                .muted();
                            });
                        });
                    });
                if ui
                    .button("刷新配置 · F5")
                    .w_fill()
                    .disabled(self.batch.busy())
                    .clicked()
                {
                    self.request_reload();
                }
            });
            ui.column().fill().gap(12).children(|ui| {
                let project = self
                    .config
                    .projects
                    .iter()
                    .find(|p| p.id == self.selected)
                    .cloned();
                if let Some(project) = project {
                    self.project_detail(ui, &project);
                    self.log_view(ui, &project.id);
                } else {
                    ui.card()
                        .fill()
                        .p(32)
                        .justify_center()
                        .gap(12)
                        .children(|ui| {
                            ui.heading("从一个项目开始");
                            ui.text("添加工作目录和启动命令，或导入现有配置。").muted();
                            if ui
                                .button("添加第一个项目")
                                .primary()
                                .disabled(!self.valid)
                                .clicked()
                            {
                                self.begin_edit(ui, None);
                            }
                        });
                }
            });
        });
    }
    fn request_reload(&mut self) {
        self.ask(
            Action::Reload,
            "重新读取磁盘配置将放弃 JSON 编辑区的未保存内容，并停止正在运行的项目。",
        );
    }
    fn project_detail(&mut self, ui: &mut Ui<'_>, project: &Project) {
        let running = self.runner.running(&project.id);
        ui.card().w_fill().p(16).gap(10).children(|ui| {
            ui.row()
                .w_fill()
                .justify_between()
                .items_center()
                .children(|ui| {
                    ui.heading(&project.name);
                    ui.badge(if running { "运行中" } else { "已停止" });
                });
            ui.text(if project.working_dir.is_empty() {
                "工作目录：继承启动器当前目录".into()
            } else {
                format!("工作目录：{}", project.working_dir)
            })
            .text_sm()
            .muted()
            .w_fill()
            .truncate();
            ui.row().gap(8).children(|ui| {
                if ui
                    .button(if running {
                        "停止项目"
                    } else {
                        "启动项目"
                    })
                    .primary()
                    .disabled(self.batch.busy() || self.pending_replace.is_some())
                    .clicked()
                {
                    if running {
                        self.runner.stop(&project.id);
                    } else {
                        self.start(project);
                    }
                }
                if ui
                    .button("编辑")
                    .disabled(running || self.batch.busy())
                    .clicked()
                {
                    self.begin_edit(ui, Some(project.clone()));
                }
                if ui
                    .button("删除")
                    .ghost()
                    .disabled(running || self.batch.busy())
                    .clicked()
                {
                    self.ask(
                        Action::Delete(project.id.clone()),
                        format!("删除项目“{}”？项目目录中的文件会保留。", project.name),
                    );
                }
            });
            ui.scroll().w_fill().h(80).children(|ui| {
                if project.kind == ProjectType::Script {
                    ui.text(&project.script).mono().text_sm().selectable();
                } else {
                    for (index, step) in project.commands.iter().enumerate() {
                        ui.text(format!("{}. {}  ›  {}", index + 1, step.name, step.command))
                            .mono()
                            .text_sm()
                            .selectable();
                    }
                }
            });
        });
    }
    fn log_view(&mut self, ui: &mut Ui<'_>, id: &str) {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text("实时日志").font_bold();
            ui.spacer();
            if ui
                .checkbox(&mut self.preferences.follow, "自动跟随")
                .tooltip("关闭后可滚动查看完整历史日志")
                .changed()
            {
                self.persist_preferences();
            }
            if ui.button("复制").ghost().small().clicked() {
                ui.copy_text(self.logs.get(id).map(Log::text).unwrap_or_default());
            }
            if ui.button("保存").ghost().small().clicked() {
                self.log_export = Some(self.logs.get(id).map(Log::text).unwrap_or_default());
                ui.show_file_dialog(
                    "log-export",
                    FileDialog::save_file()
                        .title("保存日志")
                        .file_name("project-launcher.log"),
                );
            }
            if ui.button("清空").ghost().small().clicked() {
                self.logs.insert(id.to_owned(), Log::default());
            }
        });
        let follow = self.preferences.follow;
        let log = self.logs.entry(id.to_owned()).or_default();
        ui.key(("log", id, follow), |ui| {
            ui.column()
                .fill()
                .p(10)
                .bg(Color::hex(0x111827))
                .rounded_md()
                .children(|ui| {
                    if follow {
                        ui.canvas(Sizing::FILL, Sizing::FILL)
                            .aria_label("实时日志，使用复制或保存按钮获取文本")
                            .paint(|p| {
                                let count = (p.size().1 / 22.0).floor().max(1.0) as usize;
                                let start = log.lines.len().saturating_sub(count);
                                for (index, line) in log.lines.iter().skip(start).enumerate() {
                                    paint_line(p, line, index as f32 * 22.0);
                                }
                            });
                    } else {
                        ui.list(log.lines.len())
                            .fill()
                            .row_height(22)
                            .show(|ui, index| {
                                let line = &log.lines[index];
                                ui.canvas(Sizing::FILL, 22)
                                    .aria_label(line.text())
                                    .paint(|p| paint_line(p, line, 0.0));
                            });
                    }
                });
        });
    }
    fn ports_page(&mut self, ui: &mut Ui<'_>) {
        ui.heading("端口工具");
        ui.text("查询 TCP LISTEN 端口的 IPv4 / IPv6 占用情况。")
            .muted();
        ui.card().w_fill().p(20).gap(16).children(|ui| {
            ui.row().gap(10).items_center().children(|ui| {
                ui.text("TCP 端口");
                let response = ui
                    .text_input(&mut self.port)
                    .w(160)
                    .placeholder("1–65535")
                    .response();
                if response.changed() {
                    self.port_result = None;
                }
                if ui
                    .button("查询占用")
                    .primary()
                    .disabled(self.port_task.is_some())
                    .clicked()
                    || (response.submitted() && self.port_task.is_none())
                {
                    self.query_port();
                }
                if self.port_task.is_some() {
                    ui.spinner();
                    ui.text("正在处理…").muted();
                }
            });
            if let Some(snapshot) = self.port_result.clone() {
                ui.text(if snapshot.occupied {
                    format!("TCP {} 正在被占用", snapshot.port)
                } else {
                    format!("TCP {} 当前空闲", snapshot.port)
                })
                .font_bold();
                for owner in &snapshot.owners {
                    ui.text(format!("{}  ·  PID {}", owner.name, owner.pid))
                        .mono()
                        .selectable();
                }
                if snapshot.occupied && (snapshot.owners.is_empty() || snapshot.unidentified) {
                    ui.text("无法识别占用进程，请使用有权限的系统工具检查。")
                        .muted();
                }
                if ui
                    .button("结束占用进程")
                    .disabled(
                        !snapshot.occupied
                            || snapshot.owners.is_empty()
                            || snapshot.unidentified
                            || self.port_task.is_some(),
                    )
                    .clicked()
                {
                    let details = snapshot
                        .owners
                        .iter()
                        .map(|o| format!("{} (PID {})", o.name, o.pid))
                        .collect::<Vec<_>>()
                        .join("\n");
                    self.ask(
                        Action::Kill(snapshot),
                        format!("结束以下进程？未保存的数据可能丢失。\n{details}"),
                    );
                }
            }
        });
        ui.text("查询与结束操作在后台执行；结束前重新核对端口和进程身份。")
            .text_sm()
            .muted();
    }
    fn config_page(&mut self, ui: &mut Ui<'_>) {
        ui.heading("配置管理");
        ui.text(self.store.path.display())
            .mono()
            .text_sm()
            .selectable()
            .w_fill()
            .truncate();
        ui.row().gap(8).children(|ui| {
            if ui
                .button("导入配置")
                .disabled(self.batch.busy() || self.pending_replace.is_some())
                .clicked()
            {
                ui.show_file_dialog(
                    "import",
                    FileDialog::open_file()
                        .title("导入配置")
                        .filter("JSON 配置", &["json"]),
                );
            }
            if ui.button("导出配置").disabled(!self.valid).clicked() {
                ui.show_file_dialog(
                    "export",
                    FileDialog::save_file()
                        .title("导出配置")
                        .file_name("project-launcher-config.json")
                        .filter("JSON 配置", &["json"]),
                );
            }
            if ui.button("刷新配置").disabled(self.batch.busy()).clicked() {
                self.request_reload();
            }
        });
        ui.card().w_fill().p(14).gap(8).children(|ui| {
            ui.text("一键启动前检查的 TCP 端口").font_bold();
            ui.row().w_fill().gap(8).children(|ui| {
                ui.text_input(&mut self.startup_ports)
                    .w_fill()
                    .placeholder("例如：3000, 8080（留空表示不检查）");
                if ui
                    .button("保存端口")
                    .disabled(!self.valid || self.active())
                    .clicked()
                {
                    let parsed = parse_ports(&self.startup_ports);
                    match parsed {
                        Ok(ports) => {
                            let mut c = self.config.clone();
                            c.startup_ports = ports;
                            self.commit(c);
                        }
                        Err(e) => self.fail(e),
                    }
                }
            });
        });
        ui.row()
            .w_fill()
            .justify_between()
            .items_center()
            .children(|ui| {
                ui.text("JSON 配置编辑器").font_bold();
                if ui
                    .button("校验并保存 JSON")
                    .primary()
                    .disabled(self.batch.busy() || self.pending_replace.is_some())
                    .clicked()
                {
                    match Config::parse(self.json.as_bytes()) {
                        Ok(config) => self.ask(
                            Action::Replace(config),
                            "保存 JSON 将替换当前配置，并停止正在运行的项目。确认保存？",
                        ),
                        Err(e) => self.fail(format!("配置校验失败：{e:#}")),
                    }
                }
            });
        ui.textarea(&mut self.json).multiline(15).w_fill();
        ui.text("首次启动自动迁移旧配置；首次写入备份为 .pre-cpui.bak。命令项目的每个步骤共享同一个 Shell。").text_sm().muted();
    }
    fn editor_dialog(&mut self, ui: &mut Ui<'_>) {
        let Some(mut draft) = self.editor.take() else {
            return;
        };
        let mut save = false;
        ui.sheet("editor")
            .side(cpui::Side::Right)
            .size(740)
            .title(if self.editing_existing {
                "编辑项目"
            } else {
                "新建项目"
            })
            .children(|ui| {
                ui.column().w_fill().gap(10).children(|ui| {
                    ui.text("项目名称");
                    ui.text_input(&mut draft.name)
                        .w_fill()
                        .placeholder("例如：API 服务");
                    ui.text("工作目录");
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.text_input(&mut draft.working_dir)
                            .w_fill()
                            .placeholder("留空继承启动器目录");
                        if ui.button("选择目录").clicked() {
                            ui.show_file_dialog(
                                "folder",
                                FileDialog::open_folder().title("选择工作目录"),
                            );
                        }
                    });
                    let mut kind = usize::from(draft.kind == ProjectType::Script);
                    ui.select(&mut kind, &[(0, "命令项目"), (1, "脚本项目")])
                        .w_fill();
                    draft.kind = if kind == 0 {
                        ProjectType::Command
                    } else {
                        ProjectType::Script
                    };
                    ui.scroll().w_fill().h(250).children(|ui| {
                        if draft.kind == ProjectType::Script {
                            ui.text("多行脚本 · 每轮执行一次").muted();
                            ui.textarea(&mut draft.script).multiline(9).w_fill();
                        } else {
                            let mut movement = None;
                            let mut remove = None;
                            let count = draft.commands.len();
                            for (index, step) in draft.commands.iter_mut().enumerate() {
                                ui.key(index, |ui| {
                                    ui.column().w_fill().gap(6).pb(12).children(|ui| {
                                        ui.row().w_fill().gap(6).children(|ui| {
                                            ui.text(format!("步骤 {}", index + 1));
                                            ui.text_input(&mut step.name)
                                                .w_fill()
                                                .placeholder("步骤名称");
                                            if ui
                                                .button("上移")
                                                .small()
                                                .disabled(index == 0)
                                                .clicked()
                                            {
                                                movement = Some((index, index - 1));
                                            }
                                            if ui
                                                .button("下移")
                                                .small()
                                                .disabled(index + 1 == count)
                                                .clicked()
                                            {
                                                movement = Some((index, index + 1));
                                            }
                                            if ui.button("移除").small().clicked() {
                                                remove = Some(index);
                                            }
                                        });
                                        ui.textarea(&mut step.command)
                                            .multiline(2)
                                            .w_fill()
                                            .placeholder("启动命令");
                                    });
                                });
                            }
                            if let Some((a, b)) = movement {
                                draft.commands.swap(a, b);
                            }
                            if let Some(index) = remove {
                                draft.commands.remove(index);
                            }
                            if ui.button("添加步骤").clicked() {
                                draft.commands.push(Step::default());
                            }
                        }
                    });
                    if !self.editor_error.is_empty() {
                        ui.text(&self.editor_error).text_color(Color::hex(0xef4444));
                    }
                    ui.row().w_fill().justify_end().gap(8).children(|ui| {
                        if ui.button("取消").clicked() {
                            ui.close_dialog("editor");
                        }
                        if ui.button("保存项目").primary().clicked() {
                            save = true;
                        }
                    });
                });
            });
        if save {
            match draft.validate().and_then(|_| draft.validate_directory()) {
                Ok(()) => {
                    let mut config = self.config.clone();
                    if let Some(project) = config.projects.iter_mut().find(|p| p.id == draft.id) {
                        *project = draft.clone();
                    } else {
                        config.projects.push(draft.clone());
                    }
                    // Remove inactive fields while preserving extension fields.
                    for project in &mut config.projects {
                        if project.kind == ProjectType::Script {
                            project.commands.clear();
                        } else {
                            project.script.clear();
                        }
                    }
                    if self.commit(config) {
                        self.selected = draft.id.clone();
                        ui.close_dialog("editor");
                    }
                }
                Err(e) => self.editor_error = format!("{e:#}"),
            }
        }
        if ui.is_dialog_open("editor") {
            self.editor = Some(draft);
        }
    }
    fn confirmation_dialog(&mut self, ui: &mut Ui<'_>) {
        if self.open_confirmation {
            ui.open_dialog("confirm");
            self.open_confirmation = false;
        }
        if let Some(confirmation) = &self.confirmation {
            let confirmed = ui
                .alert_dialog("confirm", "请确认")
                .description(&confirmation.description)
                .cancel("取消")
                .confirm("确认")
                .danger()
                .confirmed();
            if confirmed {
                let confirmation = self.confirmation.take().unwrap();
                self.execute(confirmation.action, ui);
            } else if !ui.is_dialog_open("confirm") {
                if matches!(
                    self.confirmation.as_ref().map(|c| &c.action),
                    Some(Action::Batch)
                ) {
                    self.batch.cancel();
                }
                self.confirmation = None;
            }
        }
    }
}
impl App for ProjectLauncher {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.poll(ui);
        if ui.shortcut_pressed(Shortcut::command('n')) && self.valid && !self.batch.busy() {
            self.begin_edit(ui, None);
        }
        if ui.shortcut_pressed(Shortcut::command('f')) {
            self.page = Page::Projects;
            self.focus_search = true;
        }
        if ui.shortcut_pressed(Shortcut::new(Key::F5)) && !self.batch.busy() {
            self.request_reload();
        }
        ui.row()
            .fill()
            .disabled(self.pending_replace.is_some() || self.quit_when_stopped)
            .children(|ui| {
                self.sidebar(ui);
                ui.column().fill().p(24).gap(16).children(|ui| {
                    if !self.error.is_empty() {
                        ui.row().w_fill().gap(8).children(|ui| {
                            ui.text(&self.error)
                                .text_color(Color::hex(0xef4444))
                                .w_fill();
                            if ui.button("关闭提示").ghost().small().clicked() {
                                self.error.clear();
                            }
                        });
                    }
                    match self.page {
                        Page::Projects => self.projects_page(ui),
                        Page::Ports => self.ports_page(ui),
                        Page::Config => {
                            ui.scroll()
                                .fill()
                                .gap(14)
                                .children(|ui| self.config_page(ui));
                        }
                    }
                    ui.text(if self.batch.busy() {
                        "正在检查或释放启动端口，可用“一键关闭”取消"
                    } else if self.pending_replace.is_some() {
                        "正在停止项目，随后保存配置…"
                    } else {
                        &self.status
                    })
                    .muted()
                    .text_sm()
                    .w_fill()
                    .truncate();
                });
            });
        self.editor_dialog(ui);
        self.confirmation_dialog(ui);
    }
    fn close_requested(&mut self, _window: Window) -> bool {
        if self.active() {
            self.ask(
                Action::Quit,
                "仍有运行任务或端口操作。确认停止全部项目及其子进程并退出？",
            );
            false
        } else {
            true
        }
    }
}
fn paint_line(painter: &mut Painter<'_>, line: &Line, y: f32) {
    let mut x = 0.0;
    for span in &line.spans {
        if x >= painter.size().0 {
            break;
        }
        let mut font = Font::mono(13.0);
        if span.style.bold {
            font = font.bold();
        }
        if span.style.italic {
            font = font.italic();
        }
        // Bound measurement work for an extremely long unbroken line.
        let end = span
            .text
            .char_indices()
            .nth((painter.size().0 / 4.0).ceil() as usize + 1)
            .map(|(i, _)| i)
            .unwrap_or(span.text.len());
        let text = &span.text[..end];
        let width = painter.measure(font, text);
        if let Some(color) = span.style.background {
            painter.rect(Rect::new(x, y, width, 22.0), Color::hex(color));
        }
        let color = Color::hex(span.style.foreground.unwrap_or(0xd8e2ee));
        painter.text(font, (x, y + 3.0), text, color);
        if span.style.underline {
            painter.line((x, y + 19.0), (x + width, y + 19.0), 1.0, color);
        }
        x += width;
    }
}
fn parse_ports(text: &str) -> Result<Vec<u16>> {
    let mut ports = Vec::new();
    for token in text
        .split(|c: char| c == ',' || c == '，' || c == ';' || c.is_whitespace())
        .filter(|s| !s.is_empty())
    {
        let port: u16 = token.parse().context("端口必须是 1–65535 的整数")?;
        anyhow::ensure!(port > 0, "端口必须在 1–65535 之间");
        if !ports.contains(&port) {
            ports.push(port);
        }
    }
    Ok(ports)
}
impl Drop for ProjectLauncher {
    fn drop(&mut self) {
        self.batch.cancel();
        if let Some(task) = self.port_task.take() {
            let _ = task.worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::{Context as UiContext, Offscreen, Theme};
    fn fixture() -> (tempfile::TempDir, ProjectLauncher) {
        let dir = tempfile::tempdir().unwrap();
        let store = ConfigStore::open(dir.path().join("config.json")).unwrap();
        let config = Config::parse(r#"{"startupPorts":[3000,8080],"projects":[{"id":"api","name":"API 服务","workingDir":"","commands":[{"name":"启动服务","command":"echo '你好，ProjectLauncher'"}]},{"id":"web","name":"Web 前端","commands":[{"name":"开发环境","command":"npm run dev"}]},{"id":"script","name":"准备环境","type":"script","script":"echo preparing\necho ready"}]}"#.as_bytes()).unwrap();
        store.save(&config).unwrap();
        let mut app = ProjectLauncher::new(store);
        app.logs.entry("api".into()).or_default().append("\u{1b}[1;34mProjectLauncher 开发工作台\u{1b}[0m\n\u{1b}[32m✓\u{1b}[0m 配置加载成功\n\u{1b}[38;2;130;170;255mINFO\u{1b}[0m  你好，世界！\n\u{1b}[33mWARN\u{1b}[0m  等待项目启动…\n");
        (dir, app)
    }
    fn snapshot(name: &str, target: &Offscreen) {
        let Some(dir) = std::env::var_os("PROJECT_LAUNCHER_SCREENSHOT_DIR") else {
            return;
        };
        std::fs::create_dir_all(&dir).unwrap();
        let file =
            std::fs::File::create(std::path::Path::new(&dir).join(format!("{name}.png"))).unwrap();
        let snapshot = target.snapshot();
        let mut encoder = png::Encoder::new(file, snapshot.width, snapshot.height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let bytes: Vec<_> = snapshot
            .pixels
            .iter()
            .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
            .collect();
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&bytes)
            .unwrap();
    }
    #[test]
    fn render_pages_themes_compact_and_modal() {
        for (name, page, dark, width, height, editor) in [
            ("projects", Page::Projects, false, 1240., 820., false),
            ("projects-dark", Page::Projects, true, 1240., 820., false),
            (
                "projects-compact",
                Page::Projects,
                false,
                1000.,
                700.,
                false,
            ),
            ("ports", Page::Ports, false, 1240., 820., false),
            ("config", Page::Config, false, 1240., 820., false),
            ("editor", Page::Projects, false, 1000., 700., true),
        ] {
            let (_dir, mut app) = fixture();
            app.page = page;
            let mut theme = if dark { Theme::dark() } else { Theme::light() };
            theme.motion = 0.0;
            let mut ctx = UiContext::new(theme);
            let mut target = Offscreen::new(width, height, 1.).unwrap();
            assert!(ctx.frame(&mut target, &mut app).drawn);
            if editor {
                ctx.input.shortcuts.push(Shortcut::command('n'));
            }
            ctx.frame(&mut target, &mut app);
            ctx.input.time = Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
            ctx.frame(&mut target, &mut app);
            snapshot(name, &target);
            let pixels = &target.snapshot().pixels;
            assert!(
                pixels.windows(2).any(|p| p[0] != p[1]),
                "blank page: {name}"
            );
        }
    }
    #[test]
    fn keyboard_search_editor_and_close_confirmation() {
        let (_dir, mut app) = fixture();
        let mut ctx = UiContext::new(Theme::light());
        let mut target = Offscreen::new(1240., 820., 1.).unwrap();
        ctx.frame(&mut target, &mut app);
        ctx.input.shortcuts.push(Shortcut::command('f'));
        ctx.frame(&mut target, &mut app);
        ctx.input.text.push_str("API");
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.search, "API");
        ctx.input.shortcuts.push(Shortcut::command('n'));
        ctx.frame(&mut target, &mut app);
        assert!(app.editor.is_some());
        ctx.input.keys.push(Key::Escape);
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(app.editor.is_none());
        #[cfg(unix)]
        let command = "sleep 30";
        #[cfg(windows)]
        let command = "Start-Sleep 30";
        let mut project = app.config.projects[0].clone();
        project.commands[0].command = command.into();
        app.start(&project);
        assert!(!app.close_requested(Window::MAIN));
        assert!(matches!(
            app.confirmation.as_ref().map(|c| &c.action),
            Some(Action::Quit)
        ));
        ctx.frame(&mut target, &mut app);
        snapshot("close-confirmation", &target);
        app.runner.stop_all();
    }
    #[test]
    fn invalid_configuration_is_repairable_and_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, b"{broken").unwrap();
        let mut app = ProjectLauncher::new(ConfigStore::open(path.clone()).unwrap());
        assert!(!app.valid);
        assert!(app.page == Page::Config);
        assert_eq!(app.json, "{broken");
        let mut ctx = UiContext::new(Theme::light());
        let mut target = Offscreen::new(1000., 700., 1.).unwrap();
        ctx.frame(&mut target, &mut app);
        assert_eq!(std::fs::read(path).unwrap(), b"{broken");
        snapshot("invalid-config", &target);
    }
}
