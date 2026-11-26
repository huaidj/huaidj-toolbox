fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        for lib in ["user32", "advapi32", "crypt32", "ws2_32"] {
            println!("cargo:rustc-link-lib={lib}");
        }
    }
}
