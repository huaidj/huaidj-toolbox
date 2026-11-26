// SPDX-License-Identifier: GPL-3.0-or-later
//! EXE resource icon (`check`) and the git short hash for `--version`.
//! See `assets/huaidj-app-icons-v1/manifest.json` for the tool → icon mapping.
fn main() {
    huaidj_app_icon_resources::embed_icon(
        "HuaiDJJobCheck",
        "assets/huaidj-app-icons-v1/ico/HuaiDJJobCheck.ico",
    );
    huaidj_app_icon_resources::inject_git_short();
}
