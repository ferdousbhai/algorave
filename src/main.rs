//! Algorave — native Omarchy live-coding music studio over Strudel Web Audio
//! and a continuous local AI DJ.

mod agent;
mod engine;
mod model;
mod presets;
mod samples;
mod skills;
mod store;
mod ui;

use omui::gtk::{self, prelude::*};

const APP_ID: &str = "com.ferdousbhai.Algorave";
const APP_NAME: &str = "algorave";
const APP_TITLE: &str = "Algorave";

fn main() -> gtk::glib::ExitCode {
    if std::env::args().any(|a| a == "--version" || a == "-V") {
        println!("algorave {}", env!("CARGO_PKG_VERSION"));
        return gtk::glib::ExitCode::SUCCESS;
    }

    omui::i18n::register_all(&[("en", include_str!("i18n/en.json"))]);

    omui::application(APP_ID, APP_NAME, APP_TITLE, include_str!("style.css"), |app| {
        if let Some(win) = app.active_window() {
            win.present();
            return;
        }
        let _studio = ui::Studio::build(app);
    })
    .run()
}

#[cfg(test)]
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
