#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
mod app;

use anyhow::{Context, Result, bail};
use cpui::{Appearance, Bitmap, Color, Locale, Options, Theme};
use project_launcher::config::ConfigStore;
use std::path::PathBuf;

fn main() {
    if let Err(error) = run() {
        eprintln!("ProjectLauncher: {error:#}");
        std::process::exit(1);
    }
}
fn run() -> Result<()> {
    let mut path = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--version" | "-V") => {
                println!(
                    "ProjectLauncher {} (Rust + CPUI 0.1.2)",
                    env!("CARGO_PKG_VERSION")
                );
                return Ok(());
            }
            Some("--help" | "-h") => {
                println!(
                    "ProjectLauncher · Rust + CPUI 项目启动器\n\n用法：project-launcher [--config PATH]\n  --config PATH  使用指定 JSON 配置\n  --version      输出版本\n  --help         显示帮助"
                );
                return Ok(());
            }
            Some("--config") => {
                path = Some(PathBuf::from(args.next().context("--config 需要文件路径")?))
            }
            _ => bail!("未知参数：{}", arg.to_string_lossy()),
        }
    }
    let opened = match path {
        Some(path) => ConfigStore::open(path),
        None => ConfigStore::open_default(),
    };
    let store = match opened {
        Ok(store) => store,
        Err(error) => {
            // Desktop launches on Windows do not have a console for stderr.
            struct StartupError(String);
            impl cpui::App for StartupError {
                fn ui(&mut self, ui: &mut cpui::Ui<'_>) {
                    ui.column().fill().p(24).gap(16).children(|ui| {
                        ui.heading("无法打开配置");
                        ui.text(&self.0).w_fill().selectable();
                        if ui.button("关闭").primary().clicked() {
                            ui.quit();
                        }
                    });
                }
            }
            cpui::run(
                Options::new("ProjectLauncher · 无法启动")
                    .size(640, 280)
                    .locale(Locale::zh_cn()),
                StartupError(format!("{error:#}")),
            )?;
            return Err(error);
        }
    };
    let app = app::ProjectLauncher::new(store);
    let appearance = if app.preferences.dark {
        Appearance::Dark
    } else {
        Appearance::Light
    };
    let options = Options::new("ProjectLauncher · 项目启动器")
        .size(1240, 820)
        .min_size(1000, 700)
        .appearance(appearance)
        .locale(Locale::zh_cn())
        .themes(
            Theme::light().with_accent(Color::hex(0x2563eb)),
            Theme::dark().with_accent(Color::hex(0x60a5fa)),
        )
        .icon(Bitmap::from_png(include_bytes!("../assets/icon.png"))?);
    cpui::run(options, app)?;
    Ok(())
}
