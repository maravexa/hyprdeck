//! One opt-in local session; no daemon, desktop control, or global input.
use hyprdeck_core::ipc::{command::hyprctl, command_socket_path};
use serde::{Deserialize, Serialize};
use std::error::Error;
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::time::{Instant, sleep, timeout_at};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const USAGE: &str = "observe-target observe PID EXACT_APP_ID SECONDS(1..60) [SESSION] | correlate";
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Identity {
    session: String,
    pid: u32,
    start_ticks: u64,
}
#[derive(Deserialize)]
struct Client {
    address: String,
    pid: Option<u32>,
    class: String,
    mapped: bool,
    hidden: bool,
    xwayland: bool,
    fullscreen: serde_json::Value,
    workspace: Id,
    monitor: i32,
}
#[derive(Deserialize)]
struct Id {
    id: i32,
}
#[derive(Deserialize)]
struct Output {
    id: i32,
    scale: f64,
    #[serde(rename = "activeWorkspace")]
    workspace: Id,
    #[serde(rename = "specialWorkspace")]
    special: Option<Id>,
}
#[derive(Deserialize)]
struct Active {
    address: Option<String>,
}
#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Context {
    focused: bool,
    workspace: i32,
    visible_workspace: bool,
    fullscreen: bool,
    xwayland: bool,
    output_scale: f64,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sample {
    schema: u8,
    target: Identity,
    elapsed_ms: u64,
    epoch_ms: u64,
    context: Context,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    CameraMoved,
    MapOpened,
    MapClosed,
    FocusReleased,
    CaptureAcquired,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AppReceipt {
    schema: u8,
    session: String,
    pid: u32,
    start_ticks: u64,
    outcome: Outcome,
}
fn correlate(s: &Sample, r: AppReceipt) -> Result<Outcome> {
    if s.schema != 1
        || r.schema != 1
        || r.session != s.target.session
        || r.pid != s.target.pid
        || r.start_ticks != s.target.start_ticks
        || r.session.len() != 32
        || !r.session.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("receipt does not match target run".into());
    }
    Ok(r.outcome)
}
fn context(
    clients: &[Client],
    active: Active,
    outputs: &[Output],
    pid: u32,
    app: &str,
) -> Result<Context> {
    let mut matches = clients
        .iter()
        .filter(|c| c.pid == Some(pid) && c.class == app && c.mapped && !c.hidden);
    let c = matches.next().ok_or("target not mapped")?;
    if matches.next().is_some() {
        return Err("ambiguous target; no observation".into());
    }
    let o = outputs
        .iter()
        .find(|o| o.id == c.monitor)
        .ok_or("target output missing")?;
    if !o.scale.is_finite() || o.scale <= 0.0 {
        return Err("invalid output scale".into());
    }
    let fullscreen = match &c.fullscreen {
        serde_json::Value::Bool(b) => *b,
        serde_json::Value::Number(n) => n.as_u64().ok_or("bad fullscreen")? & 2 != 0,
        _ => return Err("unknown fullscreen format".into()),
    };
    Ok(Context {
        focused: active.address.as_deref() == Some(c.address.as_str()),
        workspace: c.workspace.id,
        visible_workspace: c.workspace.id == o.workspace.id
            || o.special
                .as_ref()
                .is_some_and(|s| s.id != 0 && s.id == c.workspace.id),
        fullscreen,
        xwayland: c.xwayland,
        output_scale: o.scale,
    })
}
async fn sample(sock: &Path, pid: u32, app: &str) -> Result<Context> {
    // Only these three literal read requests exist. Never print raw responses/errors.
    let (clients, active, outputs) = tokio::try_join!(
        hyprctl(sock, "j/clients"),
        hyprctl(sock, "j/activewindow"),
        hyprctl(sock, "j/monitors")
    )?;
    context(
        &serde_json::from_str::<Vec<Client>>(&clients)?,
        serde_json::from_str(&active)?,
        &serde_json::from_str::<Vec<Output>>(&outputs)?,
        pid,
        app,
    )
}
fn start_ticks(pid: u32) -> Result<u64> {
    let path = format!("/proc/{pid}");
    if fs::metadata(&path)?.uid() != fs::metadata("/proc/self")?.uid() {
        return Err("target is not owned by this account".into());
    }
    let stat = fs::read_to_string(format!("{path}/stat"))?;
    Ok(stat
        .rsplit_once(')')
        .ok_or("bad stat")?
        .1
        .split_whitespace()
        .nth(19)
        .ok_or("missing start time")?
        .parse()?)
}
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args == ["correlate"] {
        // Offline. Input is exactly [one observer sample, one separate app/test adapter receipt].
        let mut data = Vec::new();
        io::stdin().take(8193).read_to_end(&mut data)?;
        if data.len() > 8192 {
            return Err("input too large".into());
        }
        let (s, r): (Sample, AppReceipt) = serde_json::from_slice(&data)?;
        println!(
            "{}",
            serde_json::json!({"app_reported":correlate(&s,r)?,"input_delivery_independently_proven":false})
        );
        return Ok(());
    }
    let [cmd, pid, app, seconds, session_arg @ ..] = args.as_slice() else {
        return Err(USAGE.into());
    };
    let pid: u32 = pid.parse()?;
    let seconds: u64 = seconds.parse()?;
    if cmd != "observe"
        || pid == 0
        || !(1..=60).contains(&seconds)
        || app.is_empty()
        || app.len() > 128
        || app.chars().any(char::is_control)
        || session_arg.len() > 1
    {
        return Err(USAGE.into());
    }
    let sock = command_socket_path()?;
    let start_ticks_at_open = start_ticks(pid)?;
    let session = match session_arg {
        [] => {
            let mut nonce = [0u8; 16];
            fs::File::open("/dev/urandom")?.read_exact(&mut nonce)?;
            nonce.iter().map(|b| format!("{b:02x}")).collect()
        }
        [session] if session.len() == 32 && session.bytes().all(|b| b.is_ascii_hexdigit()) => {
            session.clone()
        }
        _ => return Err("SESSION must be exactly 32 hex digits".into()),
    };
    eprintln!(
        "Observing only {app} (PID {pid}) for {seconds}s. Ctrl-C stops. No input capture or control."
    );
    let begin = Instant::now();
    let end = begin + Duration::from_secs(seconds);
    while Instant::now() < end {
        if start_ticks(pid)? != start_ticks_at_open {
            return Err("target was replaced".into());
        }
        let value = timeout_at(
            end.min(Instant::now() + Duration::from_secs(1)),
            sample(&sock, pid, app),
        )
        .await??;
        if start_ticks(pid)? != start_ticks_at_open {
            return Err("target was replaced".into());
        }
        let sample = Sample {
            schema: 1,
            target: Identity {
                session: session.clone(),
                pid,
                start_ticks: start_ticks_at_open,
            },
            elapsed_ms: begin.elapsed().as_millis() as u64,
            epoch_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)?
                .as_millis()
                .try_into()?,
            context: value,
        };
        println!("{}", serde_json::to_string(&sample)?);
        sleep(Duration::from_millis(250).min(end.saturating_duration_since(Instant::now()))).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn raw() -> Client {
        serde_json::from_str(r#"{"address":"abc","pid":12,"class":"target","mapped":true,"hidden":false,"xwayland":false,"fullscreen":2,"workspace":{"id":2},"monitor":1,"title":"never export this title","focusHistoryID":0}"#).unwrap()
    }
    fn outputs() -> Vec<Output> {
        serde_json::from_str(r#"[{"id":1,"scale":1.5,"activeWorkspace":{"id":2}}]"#).unwrap()
    }
    fn a() -> Active {
        Active { address: None }
    }
    #[test]
    fn match_requires_pid_app_and_one_visible_client() {
        assert!(context(&[raw()], a(), &outputs(), 13, "target").is_err());
        assert!(context(&[raw()], a(), &outputs(), 12, "other").is_err());
        assert!(context(&[raw(), raw()], a(), &outputs(), 12, "target").is_err());
        let mut hidden = raw();
        hidden.hidden = true;
        assert!(context(&[hidden], a(), &outputs(), 12, "target").is_err());
    }
    #[test]
    fn active_not_focus_history_and_no_title() {
        let c = context(&[raw()], a(), &outputs(), 12, "target").unwrap();
        assert!(!c.focused && c.fullscreen && c.visible_workspace && c.output_scale == 1.5);
        let v = serde_json::to_value(c).unwrap();
        assert_eq!(v.as_object().unwrap().len(), 6);
        let mut w = raw();
        w.fullscreen = 1.into();
        let c = context(
            &[w],
            Active {
                address: Some("abc".into()),
            },
            &outputs(),
            12,
            "target",
        )
        .unwrap();
        assert!(c.focused && !c.fullscreen);
    }
    #[test]
    fn cannot_claim_app_outcome_from_focus_alone() {
        let nonce = "1".repeat(32);
        let s = Sample {
            schema: 1,
            target: Identity {
                session: nonce.clone(),
                pid: 12,
                start_ticks: 432,
            },
            elapsed_ms: 10,
            epoch_ms: 12345,
            context: context(&[raw()], a(), &outputs(), 12, "target").unwrap(),
        };
        let r = || AppReceipt {
            schema: 1,
            session: nonce.clone(),
            pid: 12,
            start_ticks: 432,
            outcome: Outcome::CameraMoved,
        };
        assert!(
            correlate(
                &s,
                AppReceipt {
                    session: "2".repeat(32),
                    ..r()
                }
            )
            .is_err()
        );
        assert!(
            correlate(
                &s,
                AppReceipt {
                    start_ticks: 433,
                    ..r()
                }
            )
            .is_err()
        );
        assert!(correlate(&s, AppReceipt { pid: 13, ..r() }).is_err());
        assert!(correlate(&s, AppReceipt { schema: 2, ..r() }).is_err());
        assert!(matches!(correlate(&s, r()), Ok(Outcome::CameraMoved)));
        assert!(serde_json::from_str::<AppReceipt>(r#"{"schema":1,"session":"1","pid":12,"start_ticks":432,"outcome":"camera_moved","keys":"secret"}"#).is_err());
    }
}
