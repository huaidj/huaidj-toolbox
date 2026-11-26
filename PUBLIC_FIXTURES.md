# Public and private regression resources

The source distribution includes generated test resources, not the user's DJ
library, accounts, database, downloaded artwork or historical recorded music.

`third_party/dj-audio-bridge/fixtures/synthetic-qmc` contains a deterministic
three-second PCM tone, generated encrypted wrappers and invented test-only keys.
`PROVENANCE.json` binds each byte stream. The generator is
`third_party/dj-audio-bridge/examples/public_vectors.rs`; it accepts one new
absolute output directory and refuses to overwrite earlier data. Its output
is a generated round trip, not an independent historical oracle.

The original QMC oracle resources remain unchanged in the developer's private
`fixtures/qmc` directory and are excluded from public source export. To repeat
the exact historical byte and stream-boundary assertions, set
`MIXTAPE_QMC_TEST_FIXTURES` to an authorized, pinned copy of that directory and
run the bridge's `golden_vectors` and `streaming` tests. Do not acquire or
redistribute recordings merely because they appeared in an upstream test set.
The tests preserve their complete comparisons in both resource modes, and
results must record which resource manifest was used.

`fixtures/history/synthetic-v2/original.ncm` is a 624-byte synthetic parser
fixture with an intentionally invalid audio key. It tests error/metadata paths,
not successful audio decoding. `crates/audio-check-native/evidence` contains
generated tones with their established fixture manifest; runtime logs and
private paths from the original evidence folder are not public test inputs.

Historical safe-copy plan snapshots stay private. Public counterparts replace
song, artist, playlist, ID and path fields with invented labels while preserving
the structural cases: selection and skip counts, ordering, stale dates and
duplicate groups. Their provenance records content hashes and the applicable
test scope. No source data is modified or deleted by public export.

Other historical integration suites still require their explicit input
contracts. A public library test or generated sample does not establish
Rekordbox display, full-library quality, genuine source provenance or device
acceptance. Source publication and binary redistribution remain separate.
