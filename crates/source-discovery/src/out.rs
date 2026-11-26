//! 报告落盘：**全模块唯一**的写入点。
//!
//! 计划 §08 C1 的硬约束是「不改注册表、不写音乐库」；本模块连自己的输出也只做一件事：
//! 把调用者**明确指定的新文件**写成报告（`create_new`，已存在就拒绝，绝不覆盖别人已有的证据）。
//! `tests/read_only_sentinels.rs` 会断言除本文件外没有任何源码做写入。

/// 把报告写到调用者指定的新文件。已存在、非绝对路径、目录不存在都直接报错。
pub fn write_new_file(path: &str, contents: &str) -> Result<(), String> {
    use std::io::Write;
    let p = std::path::Path::new(path);
    if !p.is_absolute() {
        return Err(format!("输出路径必须是绝对路径：{path}"));
    }
    if let Some(parent) = p.parent() {
        if !parent.exists() {
            return Err(format!("输出目录不存在：{}", parent.display()));
        }
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(p)
        .map_err(|e| {
            format!(
                "拒绝写入 {}：{e}（只写新文件，绝不覆盖已有文件）",
                p.display()
            )
        })?;
    file.write_all(contents.as_bytes())
        .map_err(|e| format!("写入失败 {}：{e}", p.display()))?;
    file.write_all(b"\n")
        .map_err(|e| format!("写入失败 {}：{e}", p.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> String {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "huaidj-source-discovery-test-{}-{}.json",
            std::process::id(),
            name
        ));
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn writes_a_new_file_once() {
        let path = temp_path("once");
        let _ = std::fs::remove_file(&path);
        write_new_file(&path, "{\"a\":1}").expect("首次写入应成功");
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(body.starts_with("{\"a\":1}"));
        let err = write_new_file(&path, "{\"a\":2}").expect_err("已存在的文件必须拒绝");
        assert!(err.contains("绝不覆盖"));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn refuses_relative_paths() {
        let err = write_new_file("relative.json", "{}").expect_err("相对路径必须拒绝");
        assert!(err.contains("绝对路径"));
    }
}
