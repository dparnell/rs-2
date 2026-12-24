//! What rs2's programs with Servo in them share (docs/SERVO.md).

extern crate fontconfig as _;

pub mod gl;
pub mod roots;

use std::path::{Path, PathBuf};

/// Servo's settings, with what it has but leaves off by itself:
/// what servoshell's "experimental features" turn on, and a little more.
pub fn preferences() -> servo::Preferences {
    servo::Preferences {
        dom_adoptedstylesheet_enabled: true,
        dom_async_clipboard_enabled: true,
        dom_entries_api_enabled: true,
        dom_exec_command_enabled: true,
        dom_fontface_enabled: true,
        dom_indexeddb_enabled: true,
        dom_intersection_observer_enabled: true,
        dom_navigator_protocol_handlers_enabled: true,
        dom_offscreen_canvas_enabled: true,
        dom_permissions_enabled: true,
        dom_sanitizer_enabled: true,
        dom_storage_manager_api_enabled: true,
        dom_visual_viewport_enabled: true,
        dom_web_animations_enabled: true,
        dom_webgl2_enabled: true,
        layout_css_aspect_ratio_enabled: true,
        layout_css_backdrop_filter_enabled: true,
        layout_css_columns_enabled: true,
        layout_css_container_queries_enabled: true,
        layout_css_ellipse_corners_enabled: true,
        layout_css_font_variations_enabled: true,
        layout_css_writing_mode_enabled: true,
        ..Default::default()
    }
}

/// A folder for Servo's files while it runs. Their names are long, which FAT
/// drives do not take: TEMP, TMP, /tmp or else `beside`.
pub fn temporary_folder(beside: Option<&Path>) -> Result<tempfile::TempDir, String> {
    let beside = match beside {
        Some(p) if !p.as_os_str().is_empty() => p.into(),
        _ => PathBuf::from("."),
    };
    let set = ["TEMP", "TMP"].iter().filter_map(std::env::var_os).map(PathBuf::from);
    set.chain([std::env::temp_dir(), beside])
        .find_map(|d| tempfile::Builder::new().prefix("servo-").tempdir_in(d).ok())
        .ok_or("no folder for temporary files with long names: set TEMP to one, or use --profile".into())
}
