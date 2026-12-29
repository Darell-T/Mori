#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod access;
mod advisor;
mod advisor_settings;
mod agent;
mod agent_check;
mod alert;
mod answers;
mod antigravity_models;
mod appearance;
mod approval_box;
mod as_shown;
mod assets;
mod attached;
mod block_row;
mod blocks;
mod branch_pull;
mod checklist;
mod cli;
mod code;
mod compact_mark;
mod compacted;
mod compacting_blocks;
mod composer;
mod connect;
mod context_panel;
mod deleted;
mod desktop;
mod dictation;
mod diff;
mod editors;
mod effort;
mod empty_state;
mod engine;
mod environment;
mod escape;
mod file_icon;
mod file_link;
mod file_peek;
mod file_search;
mod files_tab;
mod find_in_chat;
mod frost;
mod git;
mod git_tab;
mod github;
mod helper_bar;
mod helper_line;
mod helper_models;
mod helper_panel;
mod helper_tiles;
mod helpers;
mod home;
mod kept;
mod keys;
mod language;
mod lift;
mod live;
mod live_line;
mod loading_animation;
mod markdown;
mod mention;
mod menu;
mod motion;
mod nearby;
mod notifications;
mod open_in;
mod palette;
#[cfg(test)]
mod perf;
mod picker;
mod picture;
mod plan;
mod plan_tab;
mod project_chip;
mod project_search;
mod projects;
mod proof;
mod proof_line;
mod provider;
mod pull_page;
mod pull_side;
mod pulls;
mod pulls_page;
mod question_box;
mod refresh;
mod reveal;
mod review;
mod review_line;
mod review_menu;
mod reviewer_settings;
mod ring;
mod saved;
mod selection;
mod session_card;
mod settings_page;
mod shell;
mod side_panel;
mod sidebar;
mod skills;
mod slider;
mod tabs;
mod takeover;
mod terminal;
mod terminal_panel;
mod test_row;
mod test_runs;
mod text_box;
mod text_match;
mod text_size;
mod theme;
mod theme_catalog;
mod thinking;
mod thread_list;
mod thread_view;
mod threads;
mod title_bar;
mod tool_rules;
mod tree;
mod trouble;
mod turn_marks;
mod ui;
mod unfolding_row;
mod updates;
mod usage;
mod usage_alerts;
mod viewer;
mod wallpaper;
mod zed;

use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui::{
    App, AppContext, Bounds, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowOptions, point, px, size,
};

use reqwest_client::ReqwestClient;

use crate::{
    assets::Assets,
    shell::{Root, Shell},
    wallpaper::Chosen,
};

fn main() {
    gpui_platform::application()
        .with_assets(Assets)
        .with_http_client(Arc::new(ReqwestClient::new()))
        .run(|cx: &mut App| {
            gpui_base::init(cx);
            if !cfg!(windows) {
                cx.set_app_identity("dev.kratos.app", "Kratos");
            }
            keys::bind(cx);
            assets::load_fonts(cx);
            cx.set_hover_fade(motion::HOVER);
            cx.set_reduce_motion(desktop::keeps_still());
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let settings_path = saved::path();
            if let Some(path) = &settings_path {
                antigravity_models::load_cached(&antigravity_models::cache_path(path));
            }
            let saved = settings_path
                .as_deref()
                .map(saved::load)
                .unwrap_or_default();
            let displays: Vec<_> = cx
                .displays()
                .iter()
                .map(|display| display.bounds())
                .collect();
            let window_bounds = saved
                .window
                .and_then(|place| place.on(&displays))
                .unwrap_or_else(|| {
                    WindowBounds::Windowed(Bounds::centered(None, size(px(1440.), px(900.)), cx))
                });
            let options = WindowOptions {
                window_bounds: Some(window_bounds),
                titlebar: Some(TitlebarOptions {
                    title: Some("Kratos".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(14.), px(13.))),
                }),
                window_decorations: Some(WindowDecorations::Client),
                window_background: WindowBackgroundAppearance::Blurred,
                window_min_size: Some(size(px(720.), px(480.))),
                ..Default::default()
            };
            let args: Vec<OsString> = env::args_os().skip(1).collect();
            let wallpaper = load_wallpaper(&args, saved.wallpaper.as_deref());
            let project = project_dir(&args);
            cx.open_window(options, |window, cx| {
                cx.new(|cx| {
                    Root::new(window, cx, |window, cx| {
                        let saved = (saved, settings_path);
                        let mode = shell::RunMode::Live;
                        Shell::new(mode, wallpaper, project, saved, window, cx)
                    })
                })
            })
            .expect("open the Kratos window");
            cx.activate(true);
        });
}

fn project_dir(args: &[OsString]) -> PathBuf {
    flag_value(args, "--project")
        .or_else(|| env::var_os("KRATOS_PROJECT"))
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn load_wallpaper(args: &[OsString], saved: Option<&Path>) -> Chosen {
    let Some(path) = flag_value(args, "--wallpaper")
        .or_else(|| env::var_os("KRATOS_WALLPAPER"))
        .map(PathBuf::from)
        .or_else(|| saved.map(Path::to_path_buf))
    else {
        return Chosen::None;
    };
    match wallpaper::measure(&path) {
        Ok(image) => Chosen::Loaded { path, image },
        Err(error) => {
            eprintln!(
                "kratos: no wallpaper, {} could not be read: {error}",
                path.display()
            );
            Chosen::Missing(path)
        }
    }
}

fn flag_value(args: &[OsString], name: &str) -> Option<OsString> {
    let index = args.iter().position(|arg| arg == name)?;
    args.get(index + 1).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn flag_value_returns_following_argument() {
        let given = args(&["--other", "x", "--wallpaper", "a.png"]);
        assert_eq!(flag_value(&given, "--wallpaper"), Some("a.png".into()));
        assert_eq!(flag_value(&given, "--other"), Some("x".into()));
        assert_eq!(flag_value(&args(&["--wallpaper"]), "--wallpaper"), None);
        assert_eq!(flag_value(&args(&[]), "--wallpaper"), None);
    }

    #[test]
    fn a_saved_wallpaper_that_cannot_be_read_stays_chosen() {
        let missing = Path::new("pictures/moved-away.png");
        let chosen = load_wallpaper(&[], Some(missing));
        assert_eq!(chosen.path(), Some(missing));
        assert!(chosen.image().is_none());
    }
}
