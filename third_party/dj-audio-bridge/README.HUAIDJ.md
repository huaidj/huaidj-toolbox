# 主 Rust 核心接入：开发候选

此目录来自独立 `dj-audio-main-integration-20261003` 候选，仅按源码合入当前 v20 的主 Rust 核心。原宿主、第二套队列和历史集成脚本未合入。

当前使用库接口；`autobins=false`，不生成独立 bridge EXE。主核心开启纯 signal 特性；旧 quality 子进程 inspector 仍关闭。音质/来源记录由主 Rust conversion_quality 的有界执行器实现，显式 AnalyzeQuality=true。普通用户界面也尚未开放新增解包格式。

已合入 QQ 静态/Map/RC4/QTag、显式 MusicEx key、旧 KGM/VPR、KGM v3/v5、KWM 和 KGG 数据库读取。KGM v5 / KGG / KGMA / VPR-v5 在未显式提供密钥时，按白名单目录（`%APPDATA%`/`%LOCALAPPDATA%` 的 `KuGou8`、`KuGou`，常见安装位置，输入文件同目录及其父目录）非递归地自动发现本机酷狗密钥库 `KGMusicV3.db`，经内容校验（页解密到 SQLite 魔数 + `ShareFileItems` 查询）后采用；不扫描内存、不注入、不联网、不读取账号凭据、不登录获取密钥，发现事实只记路径与数量、不落密钥值。缺钥或不支持的容器明确失败，并给出中文可执行指引。STag 不支持；长度 301–511 的 RC4 密钥因不满足段表要求拒绝，防止越界。

上游来源与原哈希见 docs/UPSTREAM_MANIFEST.json；本机移植前源码哈希见主项目证据 INTAKE_SOURCE.json。主项目 DEPENDENCY_CHANGE.json 列出修改及最终 SHA。rusqlite 与主核心统一到 0.40，复用同一 SQLCipher，实现没有第二份 SQLite。

GPL-3.0-or-later、MIT 及上游通知均保留。组合可执行程序遵循 GPL-3.0-or-later，不能只发 EXE 而遗漏相应源码和许可。原 rekord-ripper 文件的 MIT/Apache 授权仍保留。

主 CLI：`rekord-ripper-mixtape dj unpack --input ABS --out NEW_ABS [--key-file ABS] [--database ABS] [--cancel-marker ABS]`。回执在 `ok/receipt` 中，携带输入及解出的实际音频 SHA。新文件完整保留解密后的音频容器和内嵌图；当前 conversion convert/batch 和 preview 已能直接接原加密文件，复用此库；可显式传 KeyFile/Database。这里不是新增音频格式的 GUI 集成已完成。

512 MiB 的输入限制仍在；目前解密主体采用内存缓冲，取消在读取、暂存及解密前后检查，单次密码循环尚未流式中断。文件头识别不代替完整音频解码，后续转换仍必须完整解码。

测试仅公开向量、自制音频和私有数据库。真实客户端 MusicEx/KGG、真人界面、朋友机器、生产 rekordbox、USB/碟机验收未运行。全量 Rust 目标仍在进行。
# Public regression resources (2026-10-13)

Default QMC tests and the synthetic-file generator use `fixtures/synthetic-qmc`:
an invented tone and test-only keys. Set `MIXTAPE_QMC_TEST_FIXTURES` explicitly to
the preserved historical vector directory to repeat the independent oracle.
No original vector or valid assertion is removed. Generated round trips and
independent golden results are recorded separately; see `../../PUBLIC_FIXTURES.md`.

