// SPDX-License-Identifier: GPL-3.0-or-later
//! EXE resource icon: delivered official app-icon set (`list`), see
//! `assets/huaidj-app-icons-v1/manifest.json` for the tool → icon mapping.
fn main() {
    huaidj_app_icon_resources::embed_icon(
        "HuaiDJInventoryPilot",
        "assets/huaidj-app-icons-v1/ico/HuaiDJInventoryPilot.ico",
    );
}
