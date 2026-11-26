# 主 Rust 重构线程的整合交接

本交接仅描述独立集成候选。本线程没有写旧项目（legacy:scripts 来源树）活动源码、SSOT、正式包、客户端凭据或生产 rekordbox 曲库，也没有未经用户授权向其他聊天发送消息。

## 组件与来源

宿主与主 Rust 核心基于 `win-x64-v16-rust-tags-20261003/SOURCE_CODE.zip`；对应源码保留在 `baseline/`。原核心在工作树重新构建，扩展手动格式和输入白名单，保留 v16 Rust 执行/标签职责。FFmpeg 保持原哈希。新 Rust crate 为 `dj-audio-bridge`，桌面候选 `MixtapeDjIntegrator.exe` 使用单独的自动导入队列目录；GUI 仍 WinForms。

新解密移植自三个上游项目：`vendor/qmc1.rs`、`qmc2.rs` 为 qmc-decoder；`src/legacy_kgm.rs` 为 MusicUnlock 旧 KGM/VPR 表算法；`container.rs` 的 KGM v3/v5、KWM 和 `kgg_database.rs` 来源于 KGG-Decryptor。完整来源 SHA、原哈希、现哈希和改动状态见 `UPSTREAM_MANIFEST.json`。`vendor/musicunlock-KgmDecoder.kt` 是未修改的独立夹具参考，不是运行时组件。GPL-3.0-or-later 与原 MIT/Apache 通知均保留。

公开 MusicUnlock golden vectors证明 qmc-decoder 静态掩码在首个 `0x7fff` 位置不该提前取模；修正为仅 `offset > 0x7fff` 时取模。五组独立预期字节全部匹配。KGG 真实客户端密钥/数据库未读取，验证采用自制数据库和音频。

## 桥接接口

- `unpack --input ABSOLUTE_FILE --out NEW_ABSOLUTE_DIRECTORY [--key-file FILE] [--database DATABASE_COPY]`：输出单一 JSON 回执 `mixtape.dj-audio-unpack.v1`，带输入/输出 SHA-256、音频字节数、识别格式。只有解密、头部识别成功才创建输出目录；拒绝现有目录，不覆盖源文件。开发没有账号登录、API 取钥或客户端路径自动扫描。
- 原核心 `conversion plan/run/inspect`：使用 v16 Rust 设备规则、转换执行和标签处理，对常用设备决策不另写一份 C# 规则。桥接器已移除 conversion plan 接口；旧 v14 规则仅归档在 baseline/verification/integration-v14-policy，不编译。新增普通扩展输入和 AAC/OGG/OPUS/WMA/WavPack/CAF 手动输出。WavPack 使用固定 `-frame_size 4096`，防止 MP3 gapless 首帧过短导致编码器失败。设备档位对非 MP3/FLAC/WAV 来源仍保持未验收时拒绝，用户可切换手动格式。
- `quality --input AUDIO --ffmpeg FFmpeg --ffprobe FFprobe`：只对已经解包的真实音频或最终转码产物检查。`mixtape.audio-quality.v1` 含实际 codec/container、规格、数值网格、抽样频谱、各窗口依据和有限结论。FFprobe JSON 只选一条音频流；不从文件名/宣传档位猜编码。完整解码由转换入口单独运行。

GUI 配置只存当前运行的单曲 ekey 和显式数据库副本；密钥临时文件随工作目录清理，不入报告。Rust 输入锁拒绝正在写入的文件。输出回执由宿主重新验证源哈希、输出目录、格式、字节数和音频哈希。

## 音质必须保留的语义

`SourceQuality` 是解包之后实际音频；`OutputQuality` 是最终封面处理后、发布前的音频。存在 SHA 不匹配就不能沿用。扩展名伪装先提示，再把本次工作副本改成检测出的扩展名供转换策略使用；原文件不改名。

规格与来源分开：解码的 96 kHz 是该编码的采样规格，不等于已证明原母带含 48 kHz 高频。频谱最多三段、每段六秒，16384 点 Hann FFT、250 Hz 分频段；保守条件包括多个窗口的稳定陡峭边缘、宽带能量、静音及窄频保护。16-bit 网格指采样值数值精度，不能排除更早制作、增益、抖动或伪装。绝不输出“母带真无损已证明”或推测精确原始 MP3 码率。

本次已确认有损输入，或匹配音频 SHA 的本工具旧转换记录，应在后续 WAV/FLAC 转码中保留。`.quality.json` 不依赖绝对路径，可随整文件夹移动；内容不匹配拒绝沿用，不能静默退回“高质量”。记录是本工具本次处理历史的证据，不是对外部母带来源的认证。

## 接回主线程的顺序

1. 在主线程完成当前名称迁移后，按 MAIN_INTEGRATION.patch 三方合并本工作树，保留新命名回执及标签读取，不整目录覆盖主线程。
2. 本工作树已统一到主项目 conversion_plan/conversion_execute，桥接器只解密和检测。合并时继承新增预设与参数白名单，并保留主线程名称字段。
3. 继承 `SourceQuality/OutputQuality`、`.quality.json`、原封面传递与边界回读；避免 UI 接上新字段却丢掉来源事实。
4. 目录监控仅产生稳定输入事件，继续使用唯一队列与转换入口；新文件自动处理不重复转换旧成功行。监控输出目录不能在输入目录之内。
5. Rekordbox 继续使用已有单写者、备份、CAS、正常退出等待与独立回读。先做隔离数据库测试，不能把离屏渲染或模拟 runner 当真实曲库验收。
6. GUI 最终 Rust 化继续由原线程推进；工作树的 WinForms 仅为当前入口，不另起播放器或大型曲库系统。

## 证据和未验收项

`evidence/RUST_TESTS.log`：Rust 单元、公开向量及坏容器边界，另有 1 个外部大规模策略 oracle 测试显式忽略。

`HOST_TESTS.log`：来源绑定、音质记录、防重复目录监控、下载句柄与模拟导入队列。

`FORMAT_MATRIX.json`：10 个普通源格式 × 13 个手动预设，加上封面链、搬家、重复和坏图，共 141 项。

`INTEGRATION_TESTS.json`：NCM/QQ/KGM/VPR/KGG/KWM 合成文件、密钥数据库、错钥/缺钥/碰撞/坏音频，共 30 项。

`QUALITY_TESTS.json`：改名伪装、位深补零、升采样、宽带、MP3 转 FLAC、反相、静音、窄频、来源跨格式/搬家保留，以及标注母带却装入 192 kbps MP3 的 NCM、内装 MP3 转制 FLAC 的 NCM，共 14 项。192 kbps MP3 明确有损；转制 FLAC 解包后分析，只能给出转制嫌疑。MP3/AAC 等有损平均码率从全文件音频包统计，不仅信任单个 VBR/名义码率头。AI 增强无法由此可靠认定，界面与报告明确提醒高频完整也不能排除 AI。

`offscreen/UI_RENDER.json` 只证明离屏布局与控件选择。真实客户端 MusicEx/KGG、可见 GUI、生产 rekordbox、波形/USB/CDJ/XDJ/试听均 NOT RUN。生产写入零，不以自动测试替代这些验收。

源码不在当前知识图谱索引中，相关判断以直接源码与测试回执为依据。当前构建脚本固定本机 VS Build Tools 路径；另机重建需要调整工具位置。发行包仅是可运行的集成候选，没有公开发布或推送 GitHub。
`MAIN_INTEGRATION.patch` 是基于 v16 ZIP 的文本合并补丁；二进制公开测试夹具需从 SOURCE_CODE.zip 的 fixtures 目录一起复制到 third_party/dj-audio-bridge/fixtures。先保留当前名称/回执改动再逐项合并，不直接对活动目录执行历史集成脚本。
