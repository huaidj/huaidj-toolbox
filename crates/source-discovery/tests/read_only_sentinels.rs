//! 只读守卫：逐字扫描本 crate 的源码，断言硬约束没有被后续改动破坏。
//!
//! 这是「不改注册表 / 不提权 / 不联网 / 不写用户音乐库」的**代码级证据**，
//! 与真机只读证据（`findings/D14-source-discovery.md`）互补。

/// 被扫描的源码文件（改动新增文件时同步更新）。
const SOURCES: [(&str, &str); 8] = [
    ("lib.rs", include_str!("../src/lib.rs")),
    ("model.rs", include_str!("../src/model.rs")),
    ("env.rs", include_str!("../src/env.rs")),
    ("registry.rs", include_str!("../src/registry.rs")),
    ("probe.rs", include_str!("../src/probe.rs")),
    ("platforms.rs", include_str!("../src/platforms.rs")),
    ("settings.rs", include_str!("../src/settings.rs")),
    ("cli.rs", include_str!("../src/cli.rs")),
];

/// 唯一允许做写入的模块。
const WRITE_POINT: &str = "out.rs";

/// 任何文件都不允许出现的调用（注册表写入 / 提权 / 联网 / 子进程 / 打开曲库数据库）。
const FORBIDDEN_ALWAYS: [&str; 22] = [
    // 注册表写入与删除
    "RegSetValue",
    "RegSetKeyValue",
    "RegCreateKey",
    "RegDeleteKey",
    "RegDeleteTree",
    "RegSaveKey",
    "RegLoadKey",
    "RegReplaceKey",
    "RegRestoreKey",
    "RegUnLoadKey",
    "KEY_SET_VALUE",
    "KEY_CREATE_SUB_KEY",
    "KEY_ALL_ACCESS",
    "KEY_WRITE",
    // 提权
    "ShellExecute",
    "runas",
    "AdjustTokenPrivileges",
    "OpenProcessToken",
    // 联网
    "WinHttp",
    "TcpStream",
    // 子进程
    "Command::new",
    // 打开曲库数据库
    "rusqlite",
];

/// 除写入点（`out.rs`）外不允许出现的写文件调用。
const FORBIDDEN_OUTSIDE_WRITE_POINT: [&str; 7] = [
    "fs::write",
    "File::create",
    "OpenOptions",
    "create_dir",
    "create_dir_all",
    "remove_file",
    "remove_dir_all",
];

/// 必须存在的**只读**注册表 API（防止「守卫通过但其实什么都没读」）。
const REQUIRED_READONLY_APIS: [&str; 4] = [
    "RegOpenKeyExW",
    "RegQueryValueExW",
    "RegEnumKeyExW",
    "RegCloseKey",
];

#[test]
fn no_forbidden_calls_anywhere() {
    for (name, body) in SOURCES {
        for bad in FORBIDDEN_ALWAYS {
            assert!(
                !body.contains(bad),
                "{name} 出现了被禁的调用：{bad}（只读硬约束）"
            );
        }
    }
}

#[test]
fn writes_only_happen_in_the_single_write_point() {
    for (name, body) in SOURCES {
        if name == WRITE_POINT {
            continue;
        }
        for bad in FORBIDDEN_OUTSIDE_WRITE_POINT {
            assert!(
                !body.contains(bad),
                "{name} 出现了写文件调用：{bad}（只允许 {WRITE_POINT}）"
            );
        }
    }
}

#[test]
fn registry_layer_really_uses_readonly_apis() {
    let registry = SOURCES
        .iter()
        .find(|(n, _)| *n == "registry.rs")
        .expect("registry.rs 必须在扫描列表里")
        .1;
    for api in REQUIRED_READONLY_APIS {
        assert!(registry.contains(api), "registry.rs 缺少只读 API {api}");
    }
    assert!(
        registry.contains("KEY_READ"),
        "registry.rs 必须以 KEY_READ 打开键"
    );
}

#[test]
fn write_point_refuses_to_overwrite() {
    let out = include_str!("../src/out.rs");
    assert!(
        out.contains("create_new(true)"),
        "写入点必须用 create_new，绝不覆盖已有文件"
    );
}

#[test]
fn no_full_disk_walk_helpers() {
    for (name, body) in SOURCES {
        for bad in ["WalkDir", "walkdir", "glob(", "fs::read_dir(\"/\")"] {
            assert!(!body.contains(bad), "{name} 出现了全盘遍历相关调用：{bad}");
        }
    }
}
