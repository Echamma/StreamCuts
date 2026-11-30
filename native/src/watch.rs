//! Work on another thread, seen from both ends: the thread says how it's going and asks whether it's been stopped, and
//! the editor shows the one and does the other. Stopping work also ends the program it's running (FFmpeg, Python,
//! Codex), with whatever that has started.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// What stopped work ends with.
pub const STOPPED: &str = "Stopped.";

/// What work is doing now, and how much of it is done (0 to 1) when there's telling.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Step {
    pub text: String,
    pub progress: Option<f32>,
}

#[derive(Debug, Clone, Default)]
pub struct Watch(Arc<Shared>);

#[derive(Debug, Default)]
struct Shared {
    stopped: AtomicBool,
    /// The program the work is running now.
    program: Mutex<Option<u32>>,
    step: Mutex<Step>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Watch {
    /// Stops the work: for good, so it doesn't go on to its next step either.
    pub fn stop(&self) {
        self.0.stopped.store(true, Ordering::SeqCst);
        // Ending a program takes a moment, which whoever stops the work shouldn't have to wait for.
        let shared = self.0.clone();
        std::thread::spawn(move || {
            // Locked meanwhile, so it's still the same program (see `Program`).
            let program = lock(&shared.program);
            if let Some(id) = *program {
                end(id);
            }
        });
    }

    pub fn stopped(&self) -> bool {
        self.0.stopped.load(Ordering::SeqCst)
    }

    /// An error once the work has been stopped, for `?` between its steps.
    pub fn check(&self) -> Result<(), String> {
        if self.stopped() { Err(STOPPED.into()) } else { Ok(()) }
    }

    /// What the work is doing now. How much of it is done isn't known until it says so again.
    pub fn say(&self, text: impl Into<String>) {
        *lock(&self.0.step) = Step { text: text.into(), progress: None };
    }

    /// How much of the work is done, 0 to 1.
    pub fn progress(&self, done: f32) {
        lock(&self.0.step).progress = Some(if done.is_finite() { done.clamp(0.0, 1.0) } else { 0.0 });
    }

    pub fn step(&self) -> Step {
        lock(&self.0.step).clone()
    }

    /// Starts a program that stopping the work ends.
    pub fn start(&self, command: &mut Command) -> std::io::Result<Program> {
        let child = command.spawn()?;
        let mut program = lock(&self.0.program);
        *program = Some(child.id());
        // Stopped before this was known about.
        if self.stopped() {
            end(child.id());
        }
        drop(program);
        Ok(Program { child, shared: self.0.clone() })
    }

    /// Runs a program until it's over, or the work is stopped. It's given `input` to read, and each line it prints goes
    /// to `line` as it comes. `missing` says what to do when it can't be started.
    pub fn run(
        &self,
        command: &mut Command,
        input: &str,
        missing: impl FnOnce(std::io::Error) -> String,
        mut line: impl FnMut(&str),
    ) -> Result<Ran, String> {
        self.check()?;
        command
            .stdin(if input.is_empty() { Stdio::null() } else { Stdio::piped() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut program = self.start(command).map_err(missing)?;
        // Each of its pipes has a thread, so neither end waits on a full one.
        let (stdin, input) = (program.child.stdin.take(), input.as_bytes().to_vec());
        let writing = std::thread::spawn(move || {
            if let Some(mut stdin) = stdin {
                let _ = stdin.write_all(&input);
            }
        });
        let mut stderr = program.child.stderr.take().expect("piped");
        let complaining = std::thread::spawn(move || {
            let mut errors = Vec::new();
            let _ = stderr.read_to_end(&mut errors);
            errors
        });
        let mut stdout = BufReader::new(program.child.stdout.take().expect("piped"));
        let mut output = Vec::new();
        loop {
            let from = output.len();
            match stdout.read_until(b'\n', &mut output) {
                Ok(0) | Err(_) => break,
                Ok(_) => line(String::from_utf8_lossy(&output[from..]).trim_end()),
            }
        }
        let status = program.child.wait();
        drop(program);
        let _ = writing.join();
        let errors = complaining.join().unwrap_or_default();
        self.check()?;
        Ok(Ran {
            worked: status.is_ok_and(|status| status.success()),
            output,
            errors: String::from_utf8_lossy(&errors).into_owned(),
        })
    }
}

/// A program some work is running.
pub struct Program {
    pub child: Child,
    shared: Arc<Shared>,
}

impl Drop for Program {
    fn drop(&mut self) {
        // Windows doesn't give its number to another program while `child` is open, which it is until after this.
        *lock(&self.shared.program) = None;
    }
}

/// How a program went.
#[derive(Debug, Default)]
pub struct Ran {
    pub worked: bool,
    /// What it printed, and what it complained about.
    pub output: Vec<u8>,
    pub errors: String,
}

impl Ran {
    /// The last thing it complained about.
    pub fn complaint(&self) -> Option<&str> {
        self.errors.lines().map(str::trim).rfind(|line| !line.is_empty())
    }
}

/// Ends a program and everything it has started (Codex and Python can be launchers for the real thing).
fn end(id: u32) {
    let id = id.to_string();
    #[cfg(windows)]
    let _ = crate::ffmpeg::command(std::path::Path::new("taskkill")).args(["/PID", &id, "/T", "/F"]).output();
    #[cfg(not(windows))]
    let _ = Command::new("kill").args(["-9", &id]).output();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::{Duration, Instant};

    fn ffmpeg(args: &[&str]) -> Command {
        let mut command = crate::ffmpeg::command(&crate::ffmpeg::ffmpeg());
        command.args(args);
        command
    }

    fn missing(error: std::io::Error) -> String {
        format!("missing: {error}")
    }

    #[test]
    fn a_program_gets_its_input_and_its_lines_come_as_it_prints_them() {
        let watch = Watch::default();
        let mut lines = Vec::new();
        // FFmpeg reads a subtitle file from its input and prints it back.
        let srt = "1\n00:00:01,000 --> 00:00:02,000\nhello\n\n";
        let ran = watch
            .run(&mut ffmpeg(&["-v", "error", "-f", "srt", "-i", "pipe:0", "-f", "srt", "pipe:1"]), srt, missing, |line| lines.push(line.to_owned()))
            .unwrap();
        assert!(ran.worked, "{}", ran.errors);
        assert!(lines.contains(&"hello".to_owned()), "{lines:?}");
        assert!(String::from_utf8_lossy(&ran.output).contains("00:00:01,000 --> 00:00:02,000"));
        let ran = watch.run(&mut ffmpeg(&["-v", "error", "-i", "Z:/nowhere.mp4"]), "", missing, |_| ()).unwrap();
        assert!(!ran.worked && ran.errors.contains("nowhere.mp4"), "{}", ran.errors);
        assert_eq!(ran.complaint(), ran.errors.trim().lines().next_back());
        let error = watch.run(&mut crate::ffmpeg::command(Path::new("no-such-program")), "", missing, |_| ()).unwrap_err();
        assert!(error.starts_with("missing: "), "{error}");
    }

    #[test]
    fn stopping_ends_what_is_running_and_starts_nothing_more() {
        let watch = Watch::default();
        let endless = ["-v", "error", "-re", "-f", "lavfi", "-i", "anullsrc", "-progress", "pipe:1", "-f", "null", "-"];
        let (running, began) = (watch.clone(), Instant::now());
        // Stopped as soon as it says something.
        let result = watch.run(&mut ffmpeg(&endless), "", missing, |_| if !running.stopped() { running.stop() });
        assert_eq!(result.unwrap_err(), STOPPED);
        assert!(began.elapsed() < Duration::from_secs(20));
        assert!(lock(&watch.0.program).is_none());
        // Nothing more starts, and something that had just been started is ended.
        assert_eq!(watch.check(), Err(STOPPED.into()));
        assert_eq!(watch.run(&mut ffmpeg(&endless), "", missing, |_| ()).unwrap_err(), STOPPED);
        let mut late = watch.start(ffmpeg(&endless).stdout(Stdio::null()).stderr(Stdio::null())).unwrap();
        assert!(!late.child.wait().unwrap().success());
    }

    #[test]
    #[cfg(windows)]
    fn stopping_ends_what_the_program_started_too() {
        let watch = Watch::default();
        let (stopper, began) = (watch.clone(), Instant::now());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            stopper.stop();
        });
        // Ping shares cmd's output: if only cmd went, this would wait for ping to finish, a minute later.
        let mut command = crate::ffmpeg::command(Path::new("cmd"));
        assert_eq!(watch.run(command.args(["/c", "ping -n 60 127.0.0.1"]), "", missing, |_| ()).unwrap_err(), STOPPED);
        assert!(began.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn a_new_step_starts_without_progress() {
        let watch = Watch::default();
        assert_eq!(watch.step(), Step::default());
        watch.progress(0.5);
        watch.say("Listening");
        assert_eq!(watch.step(), Step { text: "Listening".into(), progress: None });
        watch.progress(7.0);
        assert_eq!(watch.step(), Step { text: "Listening".into(), progress: Some(1.0) });
        watch.progress(f32::NAN);
        assert_eq!(watch.step().progress, Some(0.0));
    }
}
