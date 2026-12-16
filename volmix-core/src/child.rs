//! Kurze Hilfsprozesse sicher ausführen, etwa für die Plugin-Suche, wo fremder Code läuft.
//!
//! Ein Plugin kann im Hilfsprozess tun, was es will. Damit VolMix davon unberührt
//! bleibt, gilt hier:
//! - Eine Zeitgrenze: Hängt der Prozess, wird er beendet.
//! - Begrenzte Ausgabe: Mehr als `max_stdout` bzw. `max_stderr` Bytes werden nicht
//!   gelesen. Ein Plugin kann VolMix so nicht mit riesiger Ausgabe den Speicher füllen.
//! - Keine Reste: Der Prozess bekommt eine eigene Prozessgruppe, die am Ende ganz
//!   beendet wird. Startet ein Plugin weitere Prozesse, die die Ausgabe offen halten,
//!   blockiert das VolMix nicht: Gewartet wird höchstens bis zur Zeitgrenze.

use std::io::{self, Read};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Grenzen für einen Hilfsprozess.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub timeout: Duration,
    pub max_stdout: u64,
    pub max_stderr: u64,
}

/// Wie ein Hilfsprozess ausgegangen ist.
#[derive(Debug)]
pub enum Outcome {
    /// Der Prozess hat sich beendet. Die Ausgabe ist höchstens so lang wie erlaubt.
    Exited { status: ExitStatus, stdout: Vec<u8>, stderr: Vec<u8> },
    /// Keine Antwort innerhalb der Zeitgrenze; der Prozess wurde beendet.
    TimedOut,
}

/// So lange wird nach dem Ende des Prozesses höchstens noch auf seine Ausgabe gewartet,
/// auch wenn die Zeitgrenze schon fast um ist.
const GRACE: Duration = Duration::from_millis(500);

/// Führt `cmd` aus (ohne Eingabe) und liest seine Ausgabe in den Grenzen von `limits`.
pub fn run(cmd: &mut Command, limits: Limits) -> io::Result<Outcome> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(cmd, 0);
    let mut child = cmd.spawn()?;
    let end = Instant::now() + limits.timeout;
    let out = reader(child.stdout.take(), limits.max_stdout);
    let err = reader(child.stderr.take(), limits.max_stderr);
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    // Alles beenden, was der Prozess zurückgelassen hat (hält sonst die Ausgabe offen).
    kill_group(child.id());
    let Some(status) = status else {
        return Ok(Outcome::TimedOut);
    };
    let wait = |rx: mpsc::Receiver<Vec<u8>>| {
        let left = end.saturating_duration_since(Instant::now()).max(GRACE);
        rx.recv_timeout(left).unwrap_or_default()
    };
    let stdout = wait(out);
    let stderr = wait(err);
    Ok(Outcome::Exited { status, stdout, stderr })
}

/// Liest höchstens `max` Bytes in einem eigenen Thread und schickt sie, sobald die
/// Ausgabe zu ist oder die Grenze erreicht. Danach wird nicht weitergelesen.
fn reader<R: Read + Send + 'static>(pipe: Option<R>, max: u64) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new().name("child-output".into()).spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = pipe {
            let _ = p.take(max).read_to_end(&mut buf);
        }
        let _ = tx.send(buf);
    });
    if spawned.is_err() {
        log::warn!("child process: output not read (no thread)");
    }
    rx
}

#[cfg(unix)]
fn kill_group(pid: u32) {
    if let Ok(pid) = libc::pid_t::try_from(pid)
        && pid > 0
    {
        // Prozessgruppe mit der Nummer des Prozesses (siehe process_group(0)).
        unsafe { libc::kill(-pid, libc::SIGKILL) };
    }
}

#[cfg(not(unix))]
fn kill_group(_pid: u32) {}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str, limits: Limits) -> Outcome {
        run(Command::new("/bin/sh").arg("-c").arg(script), limits).expect("sh startet")
    }

    const LIMITS: Limits = Limits { timeout: Duration::from_secs(10), max_stdout: 1024, max_stderr: 64 };

    #[test]
    fn normal_output() {
        match sh("echo eins; echo zwei; echo fehler >&2; exit 3", LIMITS) {
            Outcome::Exited { status, stdout, stderr } => {
                assert_eq!(status.code(), Some(3));
                assert_eq!(stdout, b"eins\nzwei\n");
                assert_eq!(stderr, b"fehler\n");
            }
            o => panic!("{o:?}"),
        }
    }

    /// Red-Team: riesige Ausgabe ohne Zeilenende (wie ein bösartiges Plugin).
    #[test]
    fn huge_output_is_capped() {
        let start = Instant::now();
        match sh("head -c 50000000 /dev/zero | tr '\\0' A; head -c 100000 /dev/zero >&2", LIMITS) {
            Outcome::Exited { stdout, stderr, .. } => {
                assert_eq!(stdout.len(), 1024);
                assert_eq!(stderr.len(), 64);
            }
            Outcome::TimedOut => {}
        }
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    /// Red-Team: Ein Enkel-Prozess hält die Ausgabe offen, der Prozess selbst endet.
    #[test]
    fn leftover_process_does_not_block() {
        let start = Instant::now();
        match sh("echo fertig; sleep 60 & exit 0", LIMITS) {
            Outcome::Exited { status, stdout, .. } => {
                assert!(status.success());
                assert_eq!(stdout, b"fertig\n");
            }
            o => panic!("{o:?}"),
        }
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    }

    /// Red-Team: Der Enkel verlässt die Prozessgruppe. Dann hilft die Zeitgrenze.
    #[test]
    fn escaped_leftover_waits_at_most_until_timeout() {
        let limits = Limits { timeout: Duration::from_secs(2), ..LIMITS };
        let start = Instant::now();
        let script = "echo fertig; if command -v setsid >/dev/null; then setsid sleep 60 & else sleep 60 & fi; exit 0";
        match sh(script, limits) {
            Outcome::Exited { status, .. } => assert!(status.success()),
            o => panic!("{o:?}"),
        }
        assert!(start.elapsed() < Duration::from_secs(4), "{:?}", start.elapsed());
    }

    #[test]
    fn hanging_process_times_out() {
        let limits = Limits { timeout: Duration::from_millis(300), ..LIMITS };
        let start = Instant::now();
        assert!(matches!(sh("sleep 60", limits), Outcome::TimedOut));
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn missing_program_is_an_error() {
        assert!(run(&mut Command::new("/nonexistent/volmix-test"), LIMITS).is_err());
    }
}
