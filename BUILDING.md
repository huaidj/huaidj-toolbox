# Build on Windows / Windows 建置

Use PowerShell 7.2 or later, the pinned Rust 1.98.1 x64 MSVC toolchain, Visual Studio 2022 C++ Build Tools, a Windows SDK and x64 static OpenSSL. Keep build output in a separate data directory. The repository includes Cargo.lock, the app source, fixtures and the public build script.

To repeat the verified offline check, supply a vendor directory populated from Cargo.lock and an OpenSSL installation with `include/openssl` and `lib/libssl.lib` plus `lib/libcrypto.lib`.

```powershell
$buildRoot = Join-Path (Split-Path -Parent (Get-Location).Path) 'huaidj-build'
$vendor = 'D:\path\to\locked-vendor'
$openssl = 'D:\path\to\static-openssl'
pwsh -NoProfile -File .\scripts\build-public.ps1 `
  -Operation Check -Package huaidj-dj-tools -Profile debug `
  -BuildRoot $buildRoot -VendorDir $vendor -OpenSslDir $openssl
```

On a connected build machine, `-Online` allows Cargo registry access. For an offline build, prepare the vendor directory with `cargo vendor --locked --versioned-dirs <vendor-dir>` in a connected environment. Select `-Operation Build` to build binaries. A build does not configure the external media tools, model weights or a music library. See the [third-party notices](THIRD_PARTY_NOTICES.md) for the external runtime requirements.

繁中摘要。需要 PowerShell 7.2 以上、指定的 Rust 1.98.1 x64 MSVC 工具鏈、Visual Studio 2022 C++ Build Tools、Windows SDK 及 x64 靜態 OpenSSL。先準備與 Cargo.lock 相符的 vendor 目錄，再按上方指令離線檢查。可連網時可用 `-Online` 讓 Cargo 取得相依項目。切換為 `-Operation Build` 方會編譯執行檔。媒體工具、模型和音樂資料另行設定。
