# v42 reuse coverage in AudioCheck0.3.1

The sealed v42 product remains independent; no v42/v43 owner source or runtime is overwritten. SOURCE_LINEAGE.json validates the exact previous0.3.0 source/EXE/ZIP pins and the new fork's unchanged PCM accumulator. PCM_PROVENANCE.json pins the original full source and original notices without ownership inference.

| Capability | Actual reuse/coverage | Evidence and limit |
| --- | --- | --- |
| PcmStats/pcm_stats | Directly adapted sealed accumulation algorithm: f64-le eight-byte carry, finite validation, checked count, max magnitude, sumSquares, abs>=1 and20log10.0.3.1 PCM source identical to0.3.0 | Original full audio_check.rs SHA ca93008ab19d64c76ffcc79aae5df1feb5ed46c4203f756f29e60a1f26bc9d85; adapted pcm.rs SHA a220694be5e0a4fa01294dc51cb014f99271976998289b736b00c8fc92c0f7a8. Chunk adapter adds typed/latched errors, actual-rate24h ceiling, channel-frame/zero-energy precision states |
| Same-byte actual PCM results | Four WAV/FLAC/MP3/renamed-MP3 reports agree with sealed v42 counts, threshold counts and peak/RMS dB within1e-6 | V42_COMPARISON.json is actual historical execution, decoder builds differ. Final native acceptance repeats numeric comparisons; first audio stream only |
| Full MP3 traversal | Existing owned huaidj-mp3-frames0.1.0 library shared directly in the same entry | Not a v42 full-parser reuse. The bounded sealed-source review found a first-header probe but no full traversal; cut tail116 complete frames/109-byte remainder remains failure despite completed decode |
| Decode/source handles/process supervision/progress | Existing owned Rust job/engine/supervisor retained; first valid PCM output produces an advisory event; bounded optional stderr queue | These are current owned adapters, not a claim that the entire v42 CLI/GUI was ported. Exact native STOP, CRC retention and held-child exit are measured separately |
| v42 converter/quality/playlists/byte-bound evidence/budget/workflow/offers | Existing implementations retained for future scoped reuse; not compiled or integrated in this AudioCheck binary | Earlier V42_REUSE_DECISION source pins. No duplicate implementations or new production-integration claim |
| Spectrum/true peak/LUFS/DC/valid bits/source authenticity | Not covered in this delivery | Peak/RMS/threshold counts alone cannot certify a master, source history or genuine losslessness |
| v42 GUI and production library/account/DB/USB | Not integrated or visibly tested | No supported GUI automation tool exposed in this environment. No screenshot substituted for interaction |

Generated original Cargo.toml declares GPL-3.0-or-later, while original Cargo.toml.orig declares MIT OR Apache-2.0. Original full file and both notices are preserved. No aggregate licensing clearance or external distribution permission is inferred.

The exact0.3.0 independent dynamic review now proves actual native CLI PCM STOP and timeout; its former 'not_proved' receipt fields are historical and superseded by the external ACK.0.3.1 has author native progress/STOP and pipe-backpressure evidence; independent dynamic execution of this new exact package remains for parent coordination.
