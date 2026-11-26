//! Cooperative cancellation keeps rollback guards alive until all children exit.
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    process::{Child, ExitStatus},
    time::{Duration, Instant},
};
// One stage (one child-process wait, one full-file hash pass, one copy) may run
// this long before checkpoint() fails. The deadline is renewed at stage
// boundaries so the budget bounds a single stage, not a whole track.
const STAGE_BUDGET: Duration = Duration::from_secs(30);
thread_local! {static DEADLINE:RefCell<Option<Instant>>=const{RefCell::new(None)};static BUDGET:Cell<Duration>=const{Cell::new(STAGE_BUDGET)};static MARKER:RefCell<Option<PathBuf>>=const{RefCell::new(None)};}
pub struct Scope(Option<PathBuf>, Option<Instant>);
impl Scope {
    pub fn new(marker: Option<PathBuf>) -> Self {
        Self(
            MARKER.with(|m| m.replace(marker)),
            DEADLINE.with(|d| d.replace(Some(Instant::now() + BUDGET.with(Cell::get)))),
        )
    }
    /// Restart the stage budget from now. Call at pipeline stage boundaries
    /// (before each decode/encode/hash/copy stage): a single stage still cannot
    /// exceed the budget, but one track may take longer overall. Never call
    /// this inside a polling loop; a hung child must hit the deadline and be
    /// killed.
    pub fn renew(&self) {
        renew();
    }
}
/// Restart the active stage deadline from now. No-op without a live `Scope`,
/// so helpers that are also used outside a pipeline keep their old semantics.
pub fn renew() {
    let budget = BUDGET.with(Cell::get);
    DEADLINE.with(|d| {
        if let Some(deadline) = d.borrow_mut().as_mut() {
            *deadline = Instant::now() + budget;
        }
    });
}
#[cfg(test)]
fn set_stage_budget(duration: Duration) {
    BUDGET.with(|b| b.set(duration));
}
impl Drop for Scope {
    fn drop(&mut self) {
        MARKER.with(|m| {
            m.replace(self.0.take());
            DEADLINE.with(|d| d.replace(self.1.take()));
        });
    }
}
#[derive(Debug)]
pub struct Cancelled;
impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("用户取消")
    }
}
impl std::error::Error for Cancelled {}
pub fn checkpoint() -> anyhow::Result<()> {
    if DEADLINE.with(|d| d.borrow().is_some_and(|v| Instant::now() >= v)) {
        anyhow::bail!("native_stage_timeout");
    }
    if MARKER.with(|m| m.borrow().as_ref().is_some_and(|p| p.exists())) {
        Err(Cancelled.into())
    } else {
        Ok(())
    }
}
pub(crate) fn wait(child: &mut Child) -> anyhow::Result<ExitStatus> {
    // Waiting for one child is one stage: give it a fresh full budget before
    // polling. The loop itself never renews, so a hung child still dies at the
    // deadline.
    renew();
    loop {
        if let Err(error) = checkpoint() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn marker_is_scoped_and_does_not_leak_to_following_work() {
        let marker = std::env::temp_dir().join(format!("cancel-{}", crate::unique_id()));
        {
            let _scope = Scope::new(Some(marker.clone()));
            checkpoint().unwrap();
            std::fs::write(&marker, []).unwrap();
            assert!(checkpoint().unwrap_err().is::<Cancelled>());
        }
        checkpoint().unwrap();
        std::fs::remove_file(marker).unwrap();
    }
    #[test]
    fn renewed_stages_do_not_time_out_but_a_stuck_stage_still_does() {
        set_stage_budget(Duration::from_millis(500));
        let scope = Scope::new(None);
        let started = Instant::now();
        // Six 100 ms stages: the whole track runs longer than one 500 ms budget,
        // but every stage renews first and stays inside its own budget.
        for stage in 0..6 {
            std::thread::sleep(Duration::from_millis(100));
            checkpoint().unwrap_or_else(|e| panic!("renewed stage {stage} timed out: {e}"));
            scope.renew();
        }
        assert!(
            started.elapsed() > Duration::from_millis(500),
            "the test must outlive one stage budget"
        );
        // A stage that never renews still hits the deadline.
        std::thread::sleep(Duration::from_millis(900));
        assert_eq!(
            checkpoint().unwrap_err().to_string(),
            "native_stage_timeout"
        );
        // renew() restores a full budget for the next legitimate stage.
        scope.renew();
        checkpoint().expect("a renewed stage after a timeout must run again");
        drop(scope);
        set_stage_budget(Duration::from_secs(30));
    }
    #[cfg(windows)]
    #[test]
    fn a_hung_child_is_killed_when_its_stage_budget_expires() {
        set_stage_budget(Duration::from_millis(300));
        let scope = Scope::new(None);
        let started = Instant::now();
        let mut child = std::process::Command::new("cmd")
            .args(["/c", "ping", "-n", "6", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn sleeping child");
        let error = wait(&mut child).expect_err("a stuck child must hit the stage deadline");
        assert_eq!(error.to_string(), "native_stage_timeout");
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "the killed child must not be waited out"
        );
        assert!(child.try_wait().unwrap().is_some(), "child must be reaped");
        drop(scope);
        set_stage_budget(Duration::from_secs(30));
    }
}
