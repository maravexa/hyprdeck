//! GUI acceptance fixture; run only in a disposable isolated KWin session.
use std::num::{NonZeroU32, NonZeroU64};
use std::time::{Duration, Instant};

use hyprdeck_core::handoff::{HandoffTarget, TargetObservation};
use hyprdeck_core::handoff_broker::{BrokerError, InvokeHandle, LocalHandoffBroker};
use tokio::process::Command;
use tokio::time::{sleep, timeout};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var("WAYLAND_DISPLAY").as_deref() != Ok("hyprdeck-background")
        || std::env::var_os("DISPLAY").is_some()
        || std::env::var("HOME").as_deref() != Ok("/home/background")
        || std::path::Path::new("/dev/input").exists()
    {
        return Err("refusing to run outside the private compositor".into());
    }
    let result_dir = std::env::temp_dir().join(format!("visible-handoff-{}", std::process::id()));
    std::fs::create_dir(&result_dir)?;
    let receipt = result_dir.join("receipt");
    let blocked = result_dir.join("blocked");
    let mut app = Command::new("/usr/bin/python3")
        .args(["-c", include_str!("fixtures/visible_handoff_app.py")])
        .env("HYPRDECK_FIXTURE_RECEIPT", &receipt)
        .kill_on_drop(true)
        .spawn()?;
    let pid = app.id().ok_or("GTK app not running")?;
    let target = HandoffTarget {
        compositor: "private-fixture-not-hyprland".into(),
        surface: NonZeroU64::new(1).unwrap(),
        pid: NonZeroU32::new(pid).unwrap(),
        process_start: NonZeroU64::new(1).unwrap(),
    };
    let observe = || TargetObservation::Visible {
        identity: &target,
        workspace: 1,
        focused: true,
    };
    let mut adapter = Command::new("/usr/bin/python3");
    adapter
        .args(["-c", include_str!("fixtures/visible_handoff_adapter.py")])
        .env("HYPRDECK_FIXTURE_PID", pid.to_string())
        .env("HYPRDECK_FIXTURE_RECEIPT", &receipt)
        .env("HYPRDECK_FIXTURE_STALL", &blocked);
    let mut broker = LocalHandoffBroker::default();
    let id = broker.start_local(
        target.clone(),
        "Sentinel".into(),
        Duration::from_secs(10),
        Instant::now(),
        observe(),
        adapter,
    )?;
    broker.invoke(id, Instant::now(), observe(), InvokeHandle(42))?;
    timeout(Duration::from_secs(5), async {
        loop {
            match broker.invoke(id, Instant::now(), observe(), InvokeHandle(43)) {
                Ok(()) => return Ok(()),
                Err(BrokerError::Busy) => sleep(Duration::from_millis(15)).await,
                Err(err) => return Err(err),
            }
        }
    })
    .await??;
    let adapter_pid = timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(pid) = std::fs::read_to_string(&blocked)
                .and_then(|p| p.parse::<u32>().map_err(std::io::Error::other))
            {
                break pid;
            }
            sleep(Duration::from_millis(15)).await;
        }
    })
    .await?;
    assert_eq!(
        std::fs::read_to_string(&receipt)?,
        "GTK clicked signal delivered\n"
    );
    let stop_at = Instant::now();
    assert!(broker.stop_local(id));
    assert!(stop_at.elapsed() < Duration::from_millis(100));
    assert!(broker.view(Instant::now()).is_none());
    assert!(
        broker
            .invoke(id, Instant::now(), observe(), InvokeHandle(42))
            .is_err()
    );
    timeout(Duration::from_secs(3), async {
        while std::path::Path::new(&format!("/proc/{adapter_pid}/stat")).exists() {
            sleep(Duration::from_millis(15)).await;
        }
    })
    .await?;
    assert!(app.try_wait()?.is_none(), "Stop must not close the GTK app");
    app.kill().await?;
    std::fs::remove_dir_all(&result_dir)?;
    println!("PASS: real GTK named action delivered; local Stop killed stalled writer, not GTK");
    Ok(())
}
