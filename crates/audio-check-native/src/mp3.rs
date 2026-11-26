//! Deadline adapter for the existing, separately verified MP3 library.
use crate::error;
use huaidj_job_core::{ErrorCode, JobError};
use huaidj_mp3_frames::{FrameStats, ScanPolicy, analyze};
use std::{
    io::{Read, Seek},
    time::Instant,
};

pub(crate) fn scan<R: Read + Seek, F: FnMut() -> bool>(
    reader: &mut R,
    size: u64,
    policy: ScanPolicy,
    deadline: Instant,
    mut cancel: F,
) -> Result<FrameStats, JobError> {
    let mut timed_out = false;
    let result = analyze(reader, size, policy, || {
        if cancel() {
            true
        } else if Instant::now() >= deadline {
            timed_out = true;
            true
        } else {
            false
        }
    });
    if timed_out {
        return Err(error(
            ErrorCode::Timeout,
            "MP3 frame audit exceeded per-item deadline",
        ));
    }
    let result = result?;
    if cancel() {
        return Err(error(
            ErrorCode::Cancelled,
            "cancelled after MP3 frame traversal",
        ));
    }
    if Instant::now() >= deadline {
        return Err(error(
            ErrorCode::Timeout,
            "MP3 frame audit exceeded per-item deadline",
        ));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::{io::Cursor, time::Duration};
    fn frames() -> Vec<u8> {
        let mut v = vec![0; 834];
        v[..4].copy_from_slice(&[255, 251, 144, 192]);
        v[417..421].copy_from_slice(&[255, 251, 144, 192]);
        v
    }
    struct HookedReader<'a> {
        inner: Cursor<Vec<u8>>,
        reads: u32,
        triggered: &'a Cell<bool>,
        delay: Duration,
    }
    impl Read for HookedReader<'_> {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            self.reads += 1;
            let n = self.inner.read(b)?;
            // Header and trailing-tag reads occur first; trigger on frame-window data.
            if self.reads == 3 {
                self.triggered.set(true);
                std::thread::sleep(self.delay);
            }
            Ok(n)
        }
    }
    impl Seek for HookedReader<'_> {
        fn seek(&mut self, p: std::io::SeekFrom) -> std::io::Result<u64> {
            self.inner.seek(p)
        }
    }
    #[test]
    fn shared_audit_cancellation_during_frame_window_read_is_typed() {
        let triggered = Cell::new(false);
        let b = frames();
        let n = b.len() as u64;
        let mut r = HookedReader {
            inner: Cursor::new(b),
            reads: 0,
            triggered: &triggered,
            delay: Duration::ZERO,
        };
        let e = scan(
            &mut r,
            n,
            ScanPolicy::default(),
            Instant::now() + Duration::from_secs(1),
            || triggered.get(),
        )
        .unwrap_err();
        assert!(triggered.get() && r.reads >= 3);
        assert_eq!(e.code, ErrorCode::Cancelled);
    }
    #[test]
    fn shared_audit_deadline_during_frame_window_read_is_timeout() {
        let triggered = Cell::new(false);
        let b = frames();
        let n = b.len() as u64;
        let mut r = HookedReader {
            inner: Cursor::new(b),
            reads: 0,
            triggered: &triggered,
            delay: Duration::from_millis(250),
        };
        let e = scan(
            &mut r,
            n,
            ScanPolicy::default(),
            Instant::now() + Duration::from_millis(100),
            || false,
        )
        .unwrap_err();
        assert!(triggered.get() && r.reads >= 3);
        assert_eq!(e.code, ErrorCode::Timeout);
    }
    #[test]
    fn shared_audit_deadline_is_timeout_not_cancellation() {
        let b = frames();
        let n = b.len() as u64;
        let e = scan(
            &mut Cursor::new(b),
            n,
            ScanPolicy::default(),
            Instant::now() - Duration::from_millis(1),
            || false,
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::Timeout);
    }
    #[test]
    fn shared_audit_real_cancellation_remains_cancelled() {
        let b = frames();
        let n = b.len() as u64;
        let e = scan(
            &mut Cursor::new(b),
            n,
            ScanPolicy::default(),
            Instant::now() + Duration::from_secs(1),
            || true,
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::Cancelled);
    }
    #[test]
    fn shared_library_limit_retains_unknown_and_complete_frame_count() {
        let b = frames();
        let n = b.len() as u64;
        let s = scan(
            &mut Cursor::new(b),
            n,
            ScanPolicy {
                max_frames: 1,
                max_scan_bytes: 1024,
            },
            Instant::now() + Duration::from_secs(1),
            || false,
        )
        .unwrap();
        assert_eq!(s.frame_count, 1);
        assert!(!s.full_frame_scan);
        assert_eq!(s.frame_integrity, "unknown");
        assert_eq!(s.limit_reason.as_deref(), Some("max_frames"));
    }
}
