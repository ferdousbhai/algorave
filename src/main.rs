//! Algorave — native live-coding music studio for Omarchy and macOS over Strudel Web Audio,
//! a time-aware local AI DJ, and a JSON CLI + skill for any coding agent harness.

mod agent;
mod cli;
mod control;
mod curl;
#[cfg(target_os = "linux")]
mod engine;
mod http;
mod model;
mod omarchy_agent;
mod presets;
mod private_file;
mod samples;
mod skills;
mod store;
#[cfg(target_os = "linux")]
mod ui;
mod xdg;

#[cfg(target_os = "linux")]
const APP_ID: &str = "com.ferdousbhai.Algorave";
#[cfg(target_os = "linux")]
const APP_NAME: &str = "algorave";
#[cfg(target_os = "linux")]
const APP_TITLE: &str = "Algorave";

#[cfg(target_os = "linux")]
fn main() -> omui::gtk::glib::ExitCode {
    use omui::gtk::{self, prelude::*};

    let args: Vec<String> = std::env::args().skip(1).collect();
    match cli::parse_start(&args) {
        cli::Start::Window => {}
        cli::Start::Help => {
            println!("{}", cli::HELP);
            return gtk::glib::ExitCode::SUCCESS;
        }
        cli::Start::Version => {
            println!("algorave {}", env!("CARGO_PKG_VERSION"));
            return gtk::glib::ExitCode::SUCCESS;
        }
        cli::Start::Command(cmd_args) => {
            std::process::exit(cli::run_command(&cmd_args));
        }
    }

    engine::configure_audio_env();
    cli::ensure_skill();
    omui::i18n::register_all(&[("en", include_str!("i18n/en.json"))]);

    omui::application(APP_ID, APP_NAME, APP_TITLE, include_str!("style.css"), |app| {
        if let Some(win) = app.active_window() {
            win.present();
            return;
        }
        let _studio = ui::Studio::build(app);
    })
    .run_with_args::<&str>(&[])
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match cli::parse_start(&args) {
        cli::Start::Window => {
            cli::ensure_skill();
            cli::open_window()
        }
        cli::Start::Help => {
            println!("{}", cli::HELP);
            0
        }
        cli::Start::Version => {
            println!("algorave {}", env!("CARGO_PKG_VERSION"));
            0
        }
        cli::Start::Command(cmd_args) => cli::run_command(&cmd_args),
    };
    std::process::ExitCode::from(u8::try_from(code).unwrap_or(1))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::path::Path;

    #[test]
    fn i18n_catalog_matches_all_translated_strings() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        omui::i18n::CatalogCheck::new(root.join("src"), root.join("src/i18n")).assert_ok();
    }

    #[test]
    fn shortcuts_table_matches_readme() {
        let readme = include_str!("../README.md");
        for (_, rows) in crate::ui::SHORTCUT_SECTIONS {
            for (key, desc) in *rows {
                let expected = format!("| `{key}` | {desc} |");
                assert!(readme.contains(&expected), "README.md missing shortcut row: {expected}");
            }
        }
    }
}
