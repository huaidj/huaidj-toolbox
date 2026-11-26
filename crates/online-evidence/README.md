# huaidj-online-evidence（CLI：`HuaiDJEvidence`）

在线证据提供方：把「模型 + 权威网站交叉验证」里的**在线那一半**做成独立组件，
输出 `mixtape.style-evidence.v1`，可直接作为 `HuaiDJStyle <request.json> <report.json> [evidence.json]`
的第 4 个参数使用。本组件**不写任何数据库**，不读音频，不上传音频。

```
HuaiDJEvidence <request.json> <evidence.json> [evidence-full.json]
               [--online] [--cache <dir>] [--no-probe]
               [--require-discogs-token] [--forward-musicbrainz-tags-as <discogs|bandcamp|beatport>]
```

## 三个源与各自的角色

| 源 | 角色 | 认证 | 实测（2026-10-14，本机 WinHTTP 直连） |
|---|---|---|---|
| MusicBrainz | 实体解析 + **版本核对** + 时长核对 + release-group genres/tags | 无（限速 1 req/s，需真实 User-Agent） | 200，recording search / release-group 均可用 |
| Discogs | `style` 标签（Discogs-400 词表的来源） | 可选 token（`Authorization: Discogs token=…`，**不进 URL/缓存键/日志**） | **无 token 也可用**：search / releases 均 200 并带 `styles`、tracklist 时长 |
| Bandcamp | 政策上优先，但本机不可达 | — | HTTP 403 + `403 Forbidden`（另一次用 curl 实测是 200 + Cloudflare `Client Challenge`）→ `bot_wall` |
| Beatport | 不可达 | — | HTTP 403 + `Too Many Requests`/`Just a moment...` 挑战页 → `blocked` |

**不绕过**：不换代理、不伪装身份、不重放 cookie、不重试到打穿。墙就是事实，写进证据。

## 输入（`mixtape.online-evidence-request.v1`）

```json
{"schema":"mixtape.online-evidence-request.v1","note":"…",
 "approve_online":true,"cache_dir":"F:/…/cache","discogs_token_env":"DISCOGS_TOKEN",
 "discogs_require_token":false,"probe_blocked_sites":true,
 "tracks":[{"id":"t1","title":"Clump","artist":"Batu","album":"Question Mark","duration_ms":285800}]}
```

上屏字段只有 `id/title/artist/album/duration_ms`；`deny_unknown_fields` 保证不会偷偷带别的字段。
`approve_online=false`（且没有 `--online`）时**完全不发请求**：每首标 `network_unavailable`
（`reason=online_approval_missing`），两个文档照出，本地能力不被阻断。计划 §09 O2 要求的
「目的/数据/接收方」在第一次请求前先打印（`online_disclosure`），并写进 `evidence-full.json`。

## 输出

- `<evidence.json>` —— `mixtape.style-evidence.v1`，给 `HuaiDJStyle` 直接吃：
  每首 `{id, online_available, online:[{tag,source,score}], note}`。
  转发的标签**永远来自它自己的站点**（`source` 不挂名）。
- `<evidence-full.json>` —— `mixtape.online-evidence.v1`，本组件自己的全量记录：
  逐首 `status` / `status_reason` / `musicbrainz_status` / `discogs_status`、
  匹配实体 id+URL、匹配标题/艺人、时长差与容差、版本标记对比、
  原始标签（带真实来源与映射结果）、映射到的 Discogs-400 候选类名、
  每个 HTTP 请求的 URL/状态/字节/缓存/重试/等待、站点探测原始证据、disclosure。

## 状态词汇（逐首 `status`）

`ok` · `not_found` · `version_mismatch` · `rate_limited` · `network_unavailable` · `bot_wall` ·
`blocked` · `not_configured`。逐源另有 `musicbrainz_status` / `discogs_status`
（后者可为 `not_checked`：MusicBrainz 未通过版本/实体核对时不去查标签）。

## 判定规则（都在 `src/version.rs`，纯函数、可单测）

- **时长容差** = max(2000 ms, 文件时长的 1.5%)；边界含等号；候选无长度 → `unknown_length`。
- **版本标记**（原版/Live/Remix/Edit/Remaster 不得混）：从文件标题+专辑与候选标题+disambiguation+
  release/track 标题里抽取，比较两侧标记集合的差集。容器级 secondary type 只有
  `Live / DJ-mix / Mixtape/Street / Demo …` 参与判定；`Compilation` 与 `Remix` 是**容器**，
  不代表某一首的版本（实测 `Deft - Grip (Instrumental)` 就在 `RMXS-2 (Instrumentals)` 这种
  混音合辑里，若按容器判定会误报）。
- **榜单选择**：base 标题与艺人（词级包含）先过关，再看版本标记、时长、MusicBrainz score，
  最后按 id 定序，保证可复现。
- **Discogs 佐证门**：模糊搜索命中的 release 只有在「MusicBrainz URL 关系直链 / 年份与
  MusicBrainz 首发日期一致（±1 年）/ 该曲出现在 Discogs tracklist 里」三者其一时，`style`
  才会被转发（实测：1936/1916 年老唱片会与 2021 年的专辑曲目“撞名”，没有这道门就会把
  `Vocal` 之类的标签挂到完全不相干的曲目上）。未佐证时原始标签仍记录（
  `origin=release.styles.uncorroborated`），但不进下游证据。

## 限速 / 缓存 / 退避

- 每主机 ≥ 1 请求/秒（`rate::*_MIN_INTERVAL_MS=1100`），实测启动间隔 ≈1.1 s。
- 磁盘缓存 `%LOCALAPPDATA%\Mixtape\online-evidence-cache\<provider>\<sha256(url)>.json`：
  自描述条目（schema/provider/**净化后的 URL**/抓取时间/TTL/HTTP 状态/正文哈希/正文），
  读时重验 schema+键+正文哈希，损坏=未命中；TTL：2xx 30 天、404 7 天、429/503 10 分钟、
  401/403/407 6 小时。键与记录**不含 token**。
- 退避有界：每逻辑请求最多 3 次尝试，1s→2s→4s（上限 8s），`Retry-After` 生效但上限 30s。
- 离线/被墙/未批准都不崩：状态如实落档，文档照出。

## 与 `huaidj-style-classifier` 的边界

`ONLINE_SOURCES` 白名单由本组件**从消费者自身读取**（`decision::ONLINE_SOURCES`），不复制常量。
今天白名单是 `bandcamp/discogs/beatport`，因此 MusicBrainz 的 genres/tags 默认**不进**
`evidence.json`（如实留在全量记录里）。上游一旦把 `musicbrainz` 加进白名单，本组件会自动
按真实来源转发，无需改代码。需要临时覆盖时可显式 `--forward-musicbrainz-tags-as <channel>`，
此时每首 `note` 会写明 `musicbrainz_tags_relabelled_to=…`。

### 两份请求的 id 空间（Q24/M9）

两份文档是**两个 schema、一个 id 空间**，靠 `id` 字符串手工对齐：

| | evidence 请求（`mixtape.online-evidence-request.v1`） | style 请求（`mixtape.style-request.v1`） |
|---|---|---|
| 键 | **元数据键**：`tracks[].id` + `title/artist/album/duration_ms` | **路径键**：`inputs[].id` + `uuid/path` |
| 用途 | 上游按标题/艺人/时长去权威站点核对 | 消费方按 `id` 把 evidence 并回自己的曲目 |

消费方 `HuaiDJStyle` 的并轨规则是 **`evidence.tracks[].id == style.inputs[].id`（字符串相等）**；
evidence 里出现的 id 必须全部来自 style 的 `inputs`，否则该条证据不生效，style 侧对应曲目
退化为 `skipped/limited`。把 style 请求喂给本组件（或反过来）会被 `deny_unknown_fields` 拒收。
手工对齐方法：两份文档用同一个 id（建议直接用库内曲目键，例如 `Downtempo-97/002 …mp3`），
顺序无所谓，id 必须逐字相同（大小写、空格、Unicode 归一）。

对齐检查（只读，不改写任何 id；改写会把元数据静默配到错误的曲目）：

```
HuaiDJEvidence check-ids <evidence-request.json> <style-request.json>
```

输出 `mixtape.id-alignment.v1`：`matched` / `only_in_evidence_request` / `only_in_style_request` /
`duplicate_evidence_ids` / `aligned`；`aligned=false` 时 exit 2（报告仍在 stdout）。

## 测试

```
MSYS_NO_PATHCONV=1 cmd /c "build.cmd test --offline -p huaidj-online-evidence --release"
```

50 个单测全部离线：解析（MusicBrainz/Discogs 真实响应夹具）、版本与时长判定、限速数学、
缓存 TTL/篡改/键稳定性、状态映射、墙页识别、disclosure、未批准时零请求、
以及「产出的 evidence.json 能被 `huaidj_style_classifier::load_evidence` 直接读回」。
真实网络只在一个 `#[ignore]` 用例里（`--ignored` 显式跑）。
