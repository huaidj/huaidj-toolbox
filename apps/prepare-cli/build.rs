// SPDX-License-Identifier: GPL-3.0-or-later
//! EXE resource icons for both binaries of this crate: delivered official
//! app-icon set (`start-convert` for the prepare backend, `layers` for the
//! desktop workbench). See `assets/huaidj-app-icons-v1/manifest.json`.
fn main() {
    huaidj_app_icon_resources::embed_icon(
        "HuaiDJPrepare",
        "assets/huaidj-app-icons-v1/ico/HuaiDJPrepare.ico",
    );
    huaidj_app_icon_resources::embed_icon(
        "HuaiDJWorkbench",
        "assets/huaidj-app-icons-v1/ico/HuaiDJWorkbench.ico",
    );
}
