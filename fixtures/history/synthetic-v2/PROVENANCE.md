# Archived synthetic parser fixture

`original.ncm` is a 624-byte synthetic NCM parser/cover fixture with the deliberately invalid `BAD` audio key, retained read-only from the earlier 坏DJ工具箱 source fixture. Its original local path and copy evidence are preserved privately.

SHA256: `99210c2a405c52989703a82aec9fecafeeb01ec3228a1944bb1dc3d9242c337e`.

It restores the existing CLI tests' include_bytes input that was absent from the inherited source package. It does not validate audio decryption or production library behavior. The failed missing-fixture attempts are retained in this executor's evidence logs. This is the sole newly added binary fixture; private real audio is held under task work only and excluded from source/runtime ZIPs.
