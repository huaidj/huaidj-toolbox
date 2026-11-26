# Contributing to 坏DJ工具箱

坏DJ工具箱 welcomes fixes, tests, documentation and usability improvements for DJ workflows.

By intentionally submitting a contribution for inclusion, you offer your original contribution under GPL-3.0-or-later. You retain copyright. Submit only material you authored or have authority to contribute under compatible terms; identify borrowed code, its exact origin and its license, and preserve all required notices. No copyright assignment or separate CLA is introduced here.

Keep changes focused and retain existing tests and safety checks. Describe the problem, resulting behavior, applicable tests, and any untested compatibility claims. Synthetic samples and user-authorized controlled samples have different publication rights: do not attach real songs, downloaded artwork, private libraries, credentials or unredacted user logs to issues or pull requests.

Rekordbox integration defaults to reading. Changes involving writes must preserve identities, manual metadata and restoration evidence, and should first be tested against isolated copies. A decoded image or embedded image is not proof of Windows/rekordbox display; suspicious spectrum evidence is not proof of a recording's authenticity.

Dependency changes must update Cargo.lock and the generated third-party inventory/notices. Do not remove an attribution merely because a dependency or implementation was rewritten. See OPEN_SOURCE.zh.md for the public-source and binary-release boundaries.
