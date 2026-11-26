//! Plain-language Chinese copy for encrypted-audio outcomes.
//!
//! Rules (asserted by tests below, and by the platform tests):
//! - never use the "请提供密钥" jargon on its own; always say what the user
//!   should actually do;
//! - whenever a key file must be chosen, state that it is NOT a music file;
//! - no key values ever appear here (these are static strings).
//!
//! UI layers should render these constants (or the error strings built from
//! them) instead of inventing their own wording.

/// Shown next to any "选择密钥文件" entry point.
pub const KEY_FILE_PICK_HINT_ZH: &str =
    "密钥文件不是音乐文件：它是一小段解密数据（例如 *.key 或酷狗的 KGMusicV3.db），不是歌曲本身。";

/// The three common cases, phrased as "你什么都不用做".
pub const NO_ACTION_NEEDED_ZH: &str =
    "大多数加密文件（网易云 NCM、QQ 音乐 QMC 全系、酷狗老版 KGM/VPR、酷我 KWM）拖进来即可，不需要你提供任何密钥。";

/// Kugou auto-discovery availability (category ② in the E1 table).
pub const KUGOU_AUTO_DISCOVERY_ZH: &str =
    "酷狗新版（KGM v5 / KGG / KGMA）：只要你在这台电脑上装过并登录过一次酷狗音乐，程序就会自动取用它的数据，不需要手动选密钥。";

/// QQ Music MusicEx (category ③): the file carries no key at all.
pub const QQ_MUSICEX_REDOWNLOAD_ZH: &str =
    "这个文件里没有解密用的钥匙，电脑上无法直接解开；请用 QQ 音乐 19.51 或更早的版本重新下载这首歌，再把新文件拖进来（重下后不需要任何密钥文件）。";

/// QQ Music STag (category ③): newer container with no offline key.
pub const QQ_STAG_REDOWNLOAD_ZH: &str =
    "这是 QQ 音乐新版（STag）加密：文件里没有钥匙，本工具也无法离线解开；请用 QQ 音乐 19.51 或更早的版本重新下载这首歌后再试。";

/// A supplied key file that cannot unlock the container.
pub const INVALID_KEY_FILE_ZH: &str =
    "这个密钥用不了：请确认选的是「密钥文件」（不是音乐文件），并且是本曲对应的密钥。";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_never_uses_jargon_and_always_names_the_action() {
        for text in [
            KEY_FILE_PICK_HINT_ZH,
            NO_ACTION_NEEDED_ZH,
            KUGOU_AUTO_DISCOVERY_ZH,
            QQ_MUSICEX_REDOWNLOAD_ZH,
            QQ_STAG_REDOWNLOAD_ZH,
            INVALID_KEY_FILE_ZH,
        ] {
            assert!(!text.contains("请提供密钥"), "{text}");
            assert!(!text.contains("提供密钥"), "{text}");
        }
        // Any wording that asks for a key file must say it is not a music file.
        assert!(KEY_FILE_PICK_HINT_ZH.contains("不是音乐文件"));
        assert!(INVALID_KEY_FILE_ZH.contains("不是音乐文件"));
        // The re-download guidance must name the platform and the action.
        assert!(QQ_MUSICEX_REDOWNLOAD_ZH.contains("QQ 音乐") && QQ_MUSICEX_REDOWNLOAD_ZH.contains("重新下载"));
        assert!(QQ_STAG_REDOWNLOAD_ZH.contains("QQ 音乐") && QQ_STAG_REDOWNLOAD_ZH.contains("重新下载"));
    }
}
