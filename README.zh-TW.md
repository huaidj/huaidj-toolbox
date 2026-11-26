# 壞 DJ 工具箱桌面原始碼預覽

[English](README.md) · [建置說明](BUILDING.md) · [較新的 CLI 元件](https://github.com/huaidj/huaidj-toolbox-components)

壞 DJ 工具箱是 Windows 桌面工具，用於準備音訊、整理 DJ 曲庫檔案及檢查曲庫健康。這次公開的是保存下來的 **0.1.7-curation.5** 原始碼，包含統一工具箱入口、配套前端、Rust 工作流程與自製測試資料。

此原始碼以指定 Rust 1.98.1 工具鏈和外部相依項目完成 Windows x64 離線 Cargo Check。驗證範圍為編譯檢查與建置資源。安裝及真實曲庫運行仍待另外驗證。

- 主程式入口 `apps/dj-tools/src/toolbox.rs`
- [Windows 建置步驟](BUILDING.md)
- [公開測試資料範圍](PUBLIC_FIXTURES.md)
- [GPL-3.0-or-later](LICENSE) 與 [著作權聲明](NOTICE)
- [圖示與素材](ASSET-NOTICE.md) 和 [第三方聲明](THIRD_PARTY_NOTICES.md)

本預覽是獨立的歷史基線。本機交付的 0.2.0 桌面候選另有自己的驗收紀錄。較新的 MP3 幀掃描器已單獨公開於[工具箱元件倉庫](https://github.com/huaidj/huaidj-toolbox-components)。
