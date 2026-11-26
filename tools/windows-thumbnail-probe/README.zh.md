# Windows 缩略图只读检查器

用于核验 Windows 是否真的为 WAV 产生封面缩略图。调用系统 `IShellItemImageFactory::GetImage`，仅请求缩略图，禁止图标回退；不是图片是否嵌入 WAV 的检查，也不能据此宣称 rekordbox 已识别。

执行 `build.cmd` 后，EXE 在 checkout 隔离的构建缓存目录中（位置可用环境变量覆盖，见 `BUILDING.md`）。运行契约：

```text
MixtapeThumbnailProbe.exe INPUT_FILE <受控测试根目录>\NEW_THUMBNAIL.bmp
```

受控输出根由环境变量 `MIXTAPE_THUMBNAIL_ROOT` 指定（示例：`set "MIXTAPE_THUMBNAIL_ROOT=D:/mixtape-thumbnails"`）；
输出必须位于该根下。未设置时检查器以退出码 2 拒绝运行并打印变量名与示例值——源码中不再有写死的机器路径。

退出码 0 表示得到一次系统观察，仍须核对 JSON 的 `thumbnail_available` 与 HRESULT；2 表示参数拒绝，3 表示 COM 初始化或输出失败。输出必须新建，不能覆盖。输入只读，不改注册表、文件关联、原音乐或数据库。Windows 自己的缩略图缓存属于系统行为。

参考接口与验证方法来自 [微软 Explorer thumbnail provider 文档](https://learn.microsoft.com/en-us/samples/microsoft/windows-classic-samples/recipethumbnailprovider/)；实现调用系统 SDK，不复制该示例代码。若尝试新的 Provider，先在独立测试程序中验证，再在真实 Explorer 验证，并保留进程隔离。
