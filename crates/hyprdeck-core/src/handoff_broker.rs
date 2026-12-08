//! Local, supervised writer for a single visible handoff.
//!
//! There is no socket listener or command parser. Only trusted application code
//! can construct a writer. The agent never receives its process or pipe handles.

use std::io;
use std::process::Stdio;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::handoff::{
    HandoffAuthority, HandoffError, HandoffId, HandoffMode, HandoffTarget, HandoffView,
    TargetObservation,
};

/// A single opaque adapter handle (not raw keyboard, mouse, or shell input).
/// Its issuer must bind it to the observed UI tree, target and handoff.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvokeHandle(pub u64);

#[derive(thiserror::Error, Debug)]
pub enum BrokerError {
    #[error(transparent)]
    Authority(#[from] HandoffError),
    #[error("the handoff writer has not processed its previous action")]
    Busy,
    #[error(transparent)]
    Io(#[from] io::Error),
}

struct Writer {
    id: HandoffId,
    child: Child,
    sender: mpsc::Sender<InvokeHandle>,
    pump: JoinHandle<()>,
    outstanding: Arc<AtomicBool>,
}

impl Drop for Writer {
    fn drop(&mut self) {
        // Never let desktop/UI Stop wait for a reading subprocess or the agent.
        self.pump.abort();
        let _ = self.child.start_kill();
        // kill_on_drop also covers process teardown. Tokio reaps the child.
    }
}

#[derive(Default)]
pub struct LocalHandoffBroker {
    authority: HandoffAuthority,
    writer: Option<Writer>,
}

impl LocalHandoffBroker {
    /// Launch a trusted, single-purpose adapter with an anonymous control pipe.
    /// Adapters must never fork an input-capable child or hold global input.
    /// The adapter must itself verify focus, target identity and handle lifetime
    /// immediately before invoking a named action on the bound UI element.
    /// After effect verification, the adapter echoes the 8-byte input handle
    /// on stdout. No second action is accepted until receipt; malformed or
    /// missing receipt ends the adapter, never retries the action.
    pub fn start_local(
        &mut self,
        target: HandoffTarget,
        agent: String,
        duration: Duration,
        now: Instant,
        observed: TargetObservation<'_>,
        mut adapter: Command,
    ) -> Result<HandoffId, BrokerError> {
        self.reap(now);
        if !matches!(observed, TargetObservation::Visible { focused: true, .. }) {
            return Err(HandoffError::NotFocused.into());
        }
        let id = self
            .authority
            .start(target, agent, duration, now, observed)?;
        let spawn = adapter
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match spawn {
            Ok(child) => child,
            Err(err) => {
                self.authority.stop(id);
                return Err(err.into());
            }
        };
        let mut stdin = child.stdin.take().expect("piped stdin set by the broker");
        let mut stdout = child.stdout.take().expect("piped stdout set by the broker");
        let outstanding = Arc::new(AtomicBool::new(false));
        let pump_outstanding = Arc::clone(&outstanding);
        let (sender, mut queue) = mpsc::channel::<InvokeHandle>(1);
        let pump = tokio::spawn(async move {
            while let Some(handle) = queue.recv().await {
                let bytes = handle.0.to_le_bytes();
                let mut receipt = [0; 8];
                if stdin.write_all(&bytes).await.is_err()
                    || !matches!(
                        tokio::time::timeout(
                            Duration::from_secs(3),
                            stdout.read_exact(&mut receipt)
                        )
                        .await,
                        Ok(Ok(_))
                    )
                    || receipt != bytes
                {
                    break;
                }
                pump_outstanding.store(false, Ordering::Release);
            }
        });
        self.writer = Some(Writer {
            id,
            child,
            sender,
            pump,
            outstanding,
        });
        Ok(id)
    }

    pub fn stop_local(&mut self, id: HandoffId) -> bool {
        if !self.authority.stop(id) {
            return false;
        }
        self.writer.take();
        true
    }

    /// Run this from the independent local UI event loop, not the agent.
    pub fn reconcile(&mut self, now: Instant, observed: TargetObservation<'_>) {
        self.authority.reconcile(now, observed);
        self.reap(now);
    }

    pub fn view(&mut self, now: Instant) -> Option<HandoffView<'_>> {
        self.reap(now);
        self.authority.view(now)
    }

    /// Whether a previous invocation is awaiting a verified adapter receipt.
    /// A closed writer is distinct from a successful receipt.
    pub fn action_pending(&mut self, id: HandoffId, now: Instant) -> Option<bool> {
        self.reap(now);
        let writer = self.writer.as_ref().filter(|w| w.id == id)?;
        Some(writer.outstanding.load(Ordering::Acquire))
    }

    pub fn invoke(
        &mut self,
        id: HandoffId,
        now: Instant,
        observed: TargetObservation<'_>,
        handle: InvokeHandle,
    ) -> Result<(), BrokerError> {
        let allowed = self.authority.check_dispatch(id, now, observed);
        self.reap(now);
        allowed?;
        let writer = self
            .writer
            .as_ref()
            .filter(|w| w.id == id)
            .ok_or(HandoffError::Ended)?;
        if writer.outstanding.swap(true, Ordering::AcqRel) {
            return Err(BrokerError::Busy);
        }
        writer.sender.try_send(handle).map_err(|err| {
            writer.outstanding.store(false, Ordering::Release);
            match err {
                mpsc::error::TrySendError::Full(_) => BrokerError::Busy,
                mpsc::error::TrySendError::Closed(_) => HandoffError::Ended.into(),
            }
        })
    }

    fn reap(&mut self, now: Instant) {
        // End the process even on mere focus loss: flushing already-written pipe
        // bytes is not an adequate pause. Local restart obtains a new generation
        // and a new adapter, so those handles cannot ever be used after refocus.
        let driving = self
            .authority
            .view(now)
            .is_some_and(|v| v.mode == HandoffMode::Driving);
        if let Some(writer) = self.writer.as_mut()
            && (!driving
                || !matches!(writer.child.try_wait(), Ok(None))
                || writer.pump.is_finished())
        {
            self.authority.stop(writer.id);
            self.writer.take();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::num::{NonZeroU32, NonZeroU64};

    use super::*;

    fn target() -> HandoffTarget {
        HandoffTarget {
            compositor: "isolated-fixture".into(),
            surface: NonZeroU64::new(10).unwrap(),
            pid: NonZeroU32::new(std::process::id()).unwrap(),
            process_start: NonZeroU64::new(1).unwrap(),
        }
    }

    fn seen(target: &HandoffTarget, focused: bool) -> TargetObservation<'_> {
        TargetObservation::Visible {
            identity: target,
            workspace: 4,
            focused,
        }
    }

    fn stalled() -> Command {
        // One real writer process deliberately not reading from its pipe.
        let mut command = Command::new("/bin/sleep");
        command.arg("120");
        command
    }

    async fn verify_exited(pid: u32) {
        tokio::time::timeout(Duration::from_secs(3), async {
            let status = format!("/proc/{pid}/stat");
            loop {
                if std::fs::read_to_string(&status).is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("unresponsive writer survived local stop");
    }

    #[tokio::test]
    async fn local_stop_revokes_and_kills_stalled_writer_without_waiting_for_ack() {
        let target = target();
        let now = Instant::now();
        let mut broker = LocalHandoffBroker::default();
        let id = broker
            .start_local(
                target.clone(),
                "Sentinel".into(),
                Duration::from_secs(30),
                now,
                seen(&target, true),
                stalled(),
            )
            .unwrap();
        let pid = broker.writer.as_ref().unwrap().child.id().unwrap();
        // Accept an action while the actual writer is blocked. Stop is
        // serviced locally, not by that writer or by the agent.
        broker
            .invoke(id, now, seen(&target, true), InvokeHandle(42))
            .unwrap();
        assert!(matches!(
            broker.invoke(id, now, seen(&target, true), InvokeHandle(99)),
            Err(BrokerError::Busy)
        ));
        let before = Instant::now();
        assert!(broker.stop_local(id));
        assert!(before.elapsed() < Duration::from_secs(1));
        assert!(broker.view(now).is_none());
        assert!(matches!(
            broker.invoke(id, now, seen(&target, true), InvokeHandle(43)),
            Err(BrokerError::Authority(HandoffError::Ended))
        ));
        verify_exited(pid).await;
        // The mock target is this test process. It was not killed.
        assert_eq!(target.pid.get(), std::process::id());

        let next = broker
            .start_local(
                target.clone(),
                "Sentinel".into(),
                Duration::from_secs(30),
                now,
                seen(&target, true),
                stalled(),
            )
            .unwrap();
        assert_ne!(id, next);
        assert!(!broker.stop_local(id));
        assert!(broker.stop_local(next));
    }

    #[tokio::test]
    async fn focus_loss_expiry_and_invalid_writer_do_not_leave_a_live_view() {
        let target = target();
        let now = Instant::now();
        let ttl = Duration::from_secs(3);
        let mut broker = LocalHandoffBroker::default();
        assert!(
            broker
                .start_local(
                    target.clone(),
                    "Sentinel".into(),
                    ttl,
                    now,
                    seen(&target, true),
                    Command::new("/no-such-hyprdeck-adapter")
                )
                .is_err()
        );
        assert!(broker.view(now).is_none());
        broker
            .start_local(
                target.clone(),
                "Sentinel".into(),
                ttl,
                now,
                seen(&target, true),
                stalled(),
            )
            .unwrap();
        let pid = broker.writer.as_ref().unwrap().child.id().unwrap();
        broker.reconcile(now, seen(&target, false));
        assert!(broker.view(now).is_none());
        verify_exited(pid).await;

        broker
            .start_local(
                target.clone(),
                "Sentinel".into(),
                ttl,
                now,
                seen(&target, true),
                stalled(),
            )
            .unwrap();
        let pid = broker.writer.as_ref().unwrap().child.id().unwrap();
        assert!(broker.view(now + ttl).is_none());
        verify_exited(pid).await;
    }
}
