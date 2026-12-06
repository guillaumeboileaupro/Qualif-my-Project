//! Lancement de commandes hôte par argv fixe (jamais `sh -c`), environnement réduit, délai borné.

use std::{
    ffi::OsStr,
    io::Read,
    path::Path,
    process::{Child, ChildStdout, Command, ExitStatus, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

/// Variables transmises aux commandes : de quoi trouver les exécutables et les identifiants de
/// l'hôte (agent SSH, configuration Git et `gh` sous `HOME`). Tout le reste est retiré, notamment
/// les clés d'API et secrets éventuellement présents dans l'environnement de la passerelle.
const PASSTHROUGH_ENV: [&str; 3] = ["PATH", "HOME", "SSH_AUTH_SOCK"];

/// Taille maximale conservée de stderr (diagnostic local, jamais renvoyé au client).
const MAX_STDERR: u64 = 16 * 1024;

#[derive(Debug)]
pub enum RunError {
    Spawn(std::io::Error),
    Io(std::io::Error),
    Timeout,
    TooLarge,
}

/// Commande prête : argv fixe, environnement réduit.
pub fn command(program: &Path, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Command {
    let mut cmd = Command::new(program);
    cmd.args(args).env_clear();
    for key in PASSTHROUGH_ENV {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd.env("LC_ALL", "C").env("GIT_TERMINAL_PROMPT", "0");
    cmd
}

/// Tue l'enfant à l'échéance ; s'arrête dès que [`Watchdog::finish`] est appelé.
pub struct Watchdog {
    done: Arc<AtomicBool>,
    timed_out: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Watchdog {
    pub fn start(child: Arc<Mutex<Child>>, timeout: Duration) -> Self {
        let done = Arc::new(AtomicBool::new(false));
        let timed_out = Arc::new(AtomicBool::new(false));
        let (d, t) = (done.clone(), timed_out.clone());
        let handle = thread::spawn(move || {
            let deadline = Instant::now() + timeout;
            while !d.load(Ordering::Acquire) {
                if Instant::now() >= deadline {
                    t.store(true, Ordering::Release);
                    if let Ok(mut c) = child.lock() {
                        let _ = c.kill();
                    }
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
        });
        Self {
            done,
            timed_out,
            handle: Some(handle),
        }
    }

    /// Arrête la surveillance ; indique si le délai a été dépassé.
    pub fn finish(mut self) -> bool {
        self.done.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        self.timed_out.load(Ordering::Acquire)
    }
}

/// Processus lancé avec stdout à lire par l'appelant et stderr drainé en tâche de fond.
pub struct Running {
    pub child: Arc<Mutex<Child>>,
    pub stdout: ChildStdout,
    pub stdin: Option<std::process::ChildStdin>,
    stderr: thread::JoinHandle<Vec<u8>>,
    watchdog: Watchdog,
}

impl Running {
    pub fn spawn(mut cmd: Command, timeout: Duration, with_stdin: bool) -> Result<Self, RunError> {
        cmd.stdin(if with_stdin {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(RunError::Spawn)?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| RunError::Io(std::io::Error::other("stdout")))?;
        let stdin = child.stdin.take();
        let stderr = child.stderr.take();
        let stderr = thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(err) = stderr {
                let mut limited = err.take(MAX_STDERR);
                let _ = limited.read_to_end(&mut buf);
                // Draine le reste sans le garder, pour ne pas bloquer l'enfant.
                let _ = std::io::copy(&mut limited.into_inner(), &mut std::io::sink());
            }
            buf
        });
        let child = Arc::new(Mutex::new(child));
        let watchdog = Watchdog::start(child.clone(), timeout);
        Ok(Self {
            child,
            stdout,
            stdin,
            stderr,
            watchdog,
        })
    }

    /// Attend la fin du processus ; `Timeout` si le chien de garde l'a tué.
    pub fn wait(self) -> Result<(ExitStatus, Vec<u8>), RunError> {
        drop(self.stdin);
        let status = loop {
            let polled = self
                .child
                .lock()
                .map_err(|_| RunError::Io(std::io::Error::other("verrou")))?
                .try_wait()
                .map_err(RunError::Io)?;
            if let Some(status) = polled {
                break status;
            }
            thread::sleep(Duration::from_millis(5));
        };
        let stderr = self.stderr.join().unwrap_or_default();
        if self.watchdog.finish() {
            return Err(RunError::Timeout);
        }
        Ok((status, stderr))
    }

    /// Tue le processus (abandon volontaire, par exemple dépassement de taille).
    pub fn kill(&self) {
        if let Ok(mut c) = self.child.lock() {
            let _ = c.kill();
        }
    }
}

/// Exécute une commande et renvoie sa sortie standard, bornée en taille.
pub fn output(
    cmd: Command,
    timeout: Duration,
    max_stdout: u64,
) -> Result<(ExitStatus, Vec<u8>), RunError> {
    let mut running = Running::spawn(cmd, timeout, false)?;
    let mut out = Vec::new();
    let read = (&mut running.stdout)
        .take(max_stdout + 1)
        .read_to_end(&mut out);
    if let Err(e) = read {
        running.kill();
        let _ = running.wait();
        return Err(RunError::Io(e));
    }
    if out.len() as u64 > max_stdout {
        running.kill();
        let _ = running.wait();
        return Err(RunError::TooLarge);
    }
    let (status, _) = running.wait()?;
    Ok((status, out))
}
