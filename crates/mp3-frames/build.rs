// SPDX-License-Identifier: GPL-3.0-or-later
//! EXE resource icon (`warning`) and the git short hash for `--version`.
//! See `assets/huaidj-app-icons-v1/manifest.json` for the tool → icon mapping.
fn main() {
    huaidj_app_icon_resources::embed_icon(
        "HuaiDJMp3Check",
        "assets/huaidj-app-icons-v1/ico/HuaiDJMp3Check.ico",
    );
    huaidj_app_icon_resources::inject_git_short();
}
