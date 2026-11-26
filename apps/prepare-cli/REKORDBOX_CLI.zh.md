# Rekordbox 自动读取与内部会话 CLI

当前功能支持已有任务及新曲库首次初始化。新曲库自动生成“未检测”的质量清单和“待检查本地来源”的缺图清单；初始化不打开音频，不联网，也不修改正式数据库。

正常入口：

~~~text
HuaiDJPrepare.exe guided rekordbox --workdir OWNED_JOB --state-root APP_WORK_ROOT --json
HuaiDJPrepare.exe guided quality-auto --workdir OWNED_JOB --run REKORDBOX_SESSION --session-sha SESSION_SHA --scope all --json
HuaiDJPrepare.exe guided history-auto --workdir OWNED_JOB --run REKORDBOX_SESSION --session-sha SESSION_SHA --playlist-id EXACT_PLAYLIST_ID --json
HuaiDJPrepare.exe guided status --workdir OWNED_JOB --run REKORDBOX_SESSION --session-sha SESSION_SHA --json
~~~

首次初始化需要正常入口的 --state-root APP_WORK_ROOT，用于保存内部资料和排除策略。已有元数据快照可用 guided rekordbox-initialize --workdir OWNED_JOB --run REKORDBOX_SESSION --session-sha SESSION_SHA --state-root APP_WORK_ROOT --json 接入；返回新的会话和 SHA，旧快照保持不变。已绑定的内部资料变化时拒绝执行，不能用初始化来清空或绕过旧绑定。

quality-auto 返回 quality_session；明确执行 guided quality-scan --workdir OWNED_JOB --run QUALITY_SESSION --playlist-id EXACT_PLAYLIST_ID --fresh yes --json 可检测该歌单。原生界面在首次空清单点击检测时使用相同扫描契约；初始化本身不会启动扫描。已有曲库仍默认核验历史缓存，新任务完成后可复用当前缓存。此处原生连接已实现，前台验收仍暂停。

数据库更新后，首次初始化按同一数据库路径核验已有上下文及审计，继承被排除的 UUID、旧路径和移动后路径的别名。旧证据损坏时暂缓初始化，不能把排除项重新变成可读。元数据中“待明确选择后只读检查”与过去已经核验可读的事实分开记录，不声称音频大小或哈希已检查。已有图片引用保留为未核验状态；本地来源待检查的曲目不自动进入网络查询或写入队列。

也可使用 HuaiDJWorkbench.exe --cli 加同一组命令；这一路径不会创建原生窗口。原生入口启动时自动读取当前配置库，检测及封面入口使用绑定的内部资料；无需挑选 inventory、audit 或 cache JSON。最终 UI 设计待用户方案，最新前台验证暂停。

自动读取复用现行 masterDbDirectory 配置解析和数据库导出。有效歌单保留层级、原位置、重复与缺曲，已删除成员过滤；没有已保存成员的智能歌单保持待解析。读取只做元数据工作，扫描仍需明确操作。

内部迁移入口（已有任务导入，不作为普通 DJ 的日常操作）：

歌单联网封面批量入口：`guided cover-search-batch --workdir OWNED_ROOT --run SIGNED_HISTORY --route direct --json`。从原 history 的固定范围创建独立签名队列，跳过排除对象、人工复核及显式已有候选，不读取音频或加密原文。`--skip-track-id` 可重复；`--skip-manifest` 的 schema 为 `mixtape.online-cover-skip.v1`，`objects` 为 object_ref 字符串数组，必须同时提供 `--skip-sha`。范围外对象拒绝。

逐曲保存后，`guided status|cancel|resume --workdir OWNED_ROOT --run SAVED_QUEUE_OR_RUN --json` 回读、暂停或继续；离线回读缓存使用 `resume ... --route offline`。默认 resume 走 direct，不继承过期的取消标记。已完成结果不重发；无完整结果的未知在途请求标记 held。离线缓存缺失保留 pending，可日后主动联网续查。结果中 `network_requests_is_complete=false` 表示部分网络结果未知，计数不能当作全量网络审计。退出 0 仅表示队列与报告已保存，仍须看 pending、held 和逐曲状态；不会自动套用图片或写入原库。

~~~text
HuaiDJPrepare.exe guided rekordbox-context --workdir OWNED_JOB --state-root APP_WORK_ROOT --input REKORDBOX_SESSION --session-sha SESSION_SHA --run QUALITY_SESSION --source-session CURRENT_HISTORY_SESSION --history-session ADDITIONAL_ACTIVITY_SESSION --json
~~~

--history-session 可省略，用于合并已有来源查询进度。返回新的不可变 Rekordbox 会话和 SHA；quality-auto/history-auto 使用这对返回值。上下文按数据库 SHA 保存在 APP_WORK_ROOT/坏DJ工具箱-State/rekordbox 中，只追加新记录。启动读取会把具体上下文的 SHA 绑定到新会话；上下文变化后拒绝执行，不退回旧资料或暗中扫描。

迁移核对 ID、UUID、路径、原文件预期、手工字段、ImagePath 与数据库身份，旧审计中的排除项及路径别名保留。输入文档分别绑定 SHA，限制 32 MiB。相同正确决定和相同精确图片选择的旧说明作为历史复核保存，当前主会话的决定继续生效；图片、用途、身份或决定冲突时拒绝合并。来源日志和 provider_stop 保留，不生成新查询。

返回 JSON 状态及保存报告。成功退出 0；无效身份、变更的输入、未知范围、不可用上下文等退出 2。错误保留具体 error 和 recovery。所有新任务创建新目录，原文件、正式曲库、旧会话和旧封包保持保留。

本次实测：5289 记录、795 排除、4494 可检测记录；763 位置歌单；75 当前复核、1 旧说明、21 来源记录和 503 停止状态。仅后台元数据，没有网络或新音频扫描。证据见当前执行计划引用的 auto-context-r3/READBACK.json。此证据不是首次安装、原生 UI、rekordbox WAV 显图或生产验收。

