//! Session authority for the HyprDeck agent handoff broker.
//!
//! The panel and input transport must use the same authority. This module
//! changes no desktop state; only the local broker may feed it observations.
use std::num::{NonZeroU32, NonZeroU64};
use std::time::{Duration, Instant};

use thiserror::Error;

/// Bound to a single compositor and process lifetime, not a window title.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct HandoffTarget {
    pub compositor: String,
    pub surface: NonZeroU64,
    pub pid: NonZeroU32,
    pub process_start: NonZeroU64,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct HandoffId(u64);

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum HandoffMode {
    Driving,
    Paused,
}

#[derive(Debug)]
pub enum TargetObservation<'a> {
    /// Unknown and ambiguous observations are handled identically to disappearance.
    Unavailable,
    Visible {
        identity: &'a HandoffTarget,
        workspace: i32,
        focused: bool,
    },
}

#[derive(Debug, Eq, PartialEq)]
pub struct HandoffView<'a> {
    pub id: HandoffId,
    pub agent: &'a str,
    pub target: &'a HandoffTarget,
    pub workspace: i32,
    pub mode: HandoffMode,
}

#[derive(Debug, Error, Eq, PartialEq)]
pub enum HandoffError {
    #[error("an agent already has a handoff")]
    Busy,
    #[error("invalid handoff name, target or duration")]
    Invalid,
    #[error("no matching live handoff")]
    Ended,
    #[error("the selected window is not focused")]
    NotFocused,
}

struct Live {
    id: HandoffId,
    agent: String,
    target: HandoffTarget,
    deadline: Instant,
    workspace: i32,
    mode: HandoffMode,
}

/// Single writer. A stale id must never act on or stop a newer handoff.
#[derive(Default)]
pub struct HandoffAuthority {
    generation: u64,
    live: Option<Live>,
}

impl HandoffAuthority {
    pub const MAX_DURATION: Duration = Duration::from_secs(15 * 60);

    /// Call only following trusted local user intent for a specific app. The
    /// time limit caps a grant; it is not extended by agent activity.
    pub fn start(
        &mut self,
        target: HandoffTarget,
        agent: String,
        duration: Duration,
        now: Instant,
        observed: TargetObservation<'_>,
    ) -> Result<HandoffId, HandoffError> {
        self.expire(now);
        if self.live.is_some() {
            return Err(HandoffError::Busy);
        }
        let TargetObservation::Visible {
            identity,
            workspace,
            focused,
        } = observed
        else {
            return Err(HandoffError::Invalid);
        };
        if *identity != target
            || target.compositor.is_empty()
            || agent.trim().is_empty()
            || agent.chars().count() > 48
            || agent.chars().any(char::is_control)
            || duration.is_zero()
            || duration > Self::MAX_DURATION
        {
            return Err(HandoffError::Invalid);
        }
        let deadline = now.checked_add(duration).ok_or(HandoffError::Invalid)?;
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or(HandoffError::Invalid)?;
        let id = HandoffId(self.generation);
        self.live = Some(Live {
            id,
            target,
            agent,
            deadline,
            workspace,
            mode: if focused {
                HandoffMode::Driving
            } else {
                HandoffMode::Paused
            },
        });
        Ok(id)
    }

    /// Revoke before shutting down the input writer. Do not wait for the
    /// agent to acknowledge this operation, and do not close the user's app.
    pub fn stop(&mut self, id: HandoffId) -> bool {
        if self.live.as_ref().is_some_and(|live| live.id == id) {
            self.live = None;
            return true;
        }
        false
    }

    /// Invalidate immediately when a window is gone, ambiguous, or reused.
    /// A verified workspace move updates the indicator, not the grant target.
    /// Focus loss latches pause; focus return alone never resumes input.
    pub fn reconcile(&mut self, now: Instant, observed: TargetObservation<'_>) {
        self.expire(now);
        let Some(live) = self.live.as_mut() else {
            return;
        };
        match observed {
            TargetObservation::Visible {
                identity,
                workspace,
                focused,
            } if live.target == *identity => {
                live.workspace = workspace;
                if !focused {
                    live.mode = HandoffMode::Paused;
                }
            }
            _ => self.live = None,
        }
    }

    /// Resume is a local control action, not available to an agent using an
    /// old grant. The broker must query the trusted target again.
    pub fn resume_local(
        &mut self,
        id: HandoffId,
        now: Instant,
        observed: TargetObservation<'_>,
    ) -> Result<(), HandoffError> {
        if !self.live.as_ref().is_some_and(|live| live.id == id) {
            return Err(HandoffError::Ended);
        }
        let focused = matches!(observed, TargetObservation::Visible { focused: true, .. });
        self.reconcile(now, observed);
        let live = self
            .live
            .as_mut()
            .filter(|live| live.id == id)
            .ok_or(HandoffError::Ended)?;
        if !focused {
            return Err(HandoffError::NotFocused);
        }
        live.mode = HandoffMode::Driving;
        Ok(())
    }

    /// Call at dispatch time for every operation, not only at enqueue time.
    /// This is not a reusable permit and does not lock the compositor focus.
    pub fn check_dispatch(
        &mut self,
        id: HandoffId,
        now: Instant,
        observed: TargetObservation<'_>,
    ) -> Result<(), HandoffError> {
        if !self.live.as_ref().is_some_and(|live| live.id == id) {
            return Err(HandoffError::Ended);
        }
        self.reconcile(now, observed);
        match self.live.as_ref().map(|live| live.mode) {
            Some(HandoffMode::Driving) => Ok(()),
            Some(HandoffMode::Paused) => Err(HandoffError::NotFocused),
            None => Err(HandoffError::Ended),
        }
    }

    pub fn view(&mut self, now: Instant) -> Option<HandoffView<'_>> {
        self.expire(now);
        self.live.as_ref().map(|live| HandoffView {
            id: live.id,
            agent: &live.agent,
            target: &live.target,
            workspace: live.workspace,
            mode: live.mode,
        })
    }

    fn expire(&mut self, now: Instant) {
        if self.live.as_ref().is_some_and(|live| now >= live.deadline) {
            self.live = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(pid: u32, start: u64) -> HandoffTarget {
        HandoffTarget {
            compositor: "test-session".to_owned(),
            surface: NonZeroU64::new(4).unwrap(),
            pid: NonZeroU32::new(pid).unwrap(),
            process_start: NonZeroU64::new(start).unwrap(),
        }
    }

    fn seen(identity: &HandoffTarget, workspace: i32, focused: bool) -> TargetObservation<'_> {
        TargetObservation::Visible {
            identity,
            workspace,
            focused,
        }
    }

    fn start(a: &mut HandoffAuthority, t: &HandoffTarget, now: Instant) -> HandoffId {
        a.start(
            t.clone(),
            "Sentinel".to_owned(),
            Duration::from_secs(10),
            now,
            seen(t, 1, true),
        )
        .unwrap()
    }

    #[test]
    fn stop_rejects_the_queued_action_and_cannot_stop_the_next_session() {
        let mut a = HandoffAuthority::default();
        let t = target(22, 11);
        let now = Instant::now();
        let id = start(&mut a, &t, now);
        assert!(a.check_dispatch(id, now, seen(&t, 1, true)).is_ok());
        assert!(a.stop(id));
        assert!(a.view(now).is_none());
        assert_eq!(
            a.check_dispatch(id, now, seen(&t, 1, true)),
            Err(HandoffError::Ended)
        );
        let next = start(&mut a, &t, now);
        assert_ne!(id, next);
        assert!(!a.stop(id));
        assert_eq!(
            a.resume_local(id, now, TargetObservation::Unavailable),
            Err(HandoffError::Ended)
        );
        assert_eq!(
            a.check_dispatch(id, now, TargetObservation::Unavailable),
            Err(HandoffError::Ended)
        );
        assert!(a.check_dispatch(next, now, seen(&t, 1, true)).is_ok());
    }

    #[test]
    fn focus_loss_pauses_until_local_resume_and_move_updates_display() {
        let mut a = HandoffAuthority::default();
        let t = target(22, 11);
        let now = Instant::now();
        let id = start(&mut a, &t, now);
        assert_eq!(
            a.check_dispatch(id, now, seen(&t, 8, false)),
            Err(HandoffError::NotFocused)
        );
        let view = a.view(now).unwrap();
        assert_eq!((view.workspace, view.mode), (8, HandoffMode::Paused));
        assert_eq!(
            a.check_dispatch(id, now, seen(&t, 8, true)),
            Err(HandoffError::NotFocused)
        );
        assert!(a.resume_local(id, now, seen(&t, 8, true)).is_ok());
        assert!(a.check_dispatch(id, now, seen(&t, 8, true)).is_ok());
    }

    #[test]
    fn reuse_disappearance_and_expiry_fail_closed() {
        let mut a = HandoffAuthority::default();
        let t = target(22, 11);
        let now = Instant::now();
        let id = start(&mut a, &t, now);
        assert_eq!(
            a.check_dispatch(id, now, seen(&target(22, 12), 1, true)),
            Err(HandoffError::Ended)
        );
        let id = start(&mut a, &t, now);
        assert_eq!(
            a.check_dispatch(id, now, TargetObservation::Unavailable),
            Err(HandoffError::Ended)
        );
        let id = start(&mut a, &t, now);
        assert_eq!(
            a.check_dispatch(id, now + Duration::from_secs(10), seen(&t, 1, true)),
            Err(HandoffError::Ended)
        );
    }

    #[test]
    fn reject_invalid_grants_and_second_driver() {
        let mut a = HandoffAuthority::default();
        let t = target(22, 11);
        let now = Instant::now();
        for duration in [
            Duration::ZERO,
            HandoffAuthority::MAX_DURATION + Duration::from_secs(1),
        ] {
            assert_eq!(
                a.start(
                    t.clone(),
                    "Sentinel".to_owned(),
                    duration,
                    now,
                    seen(&t, 1, true)
                ),
                Err(HandoffError::Invalid)
            );
        }
        start(&mut a, &t, now);
        assert_eq!(
            a.start(
                t.clone(),
                "Second agent".to_owned(),
                Duration::from_secs(5),
                now,
                seen(&t, 1, true)
            ),
            Err(HandoffError::Busy)
        );
    }
}
