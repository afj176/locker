//! One terminal per window. Pipes carry untrusted terminal bytes as data,
//! never script. Dropping the bridge closes stdin and hangs up the guest.
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    thread,
};

pub(super) struct Terminal {
    pub id: u64,
    pub launch: String,
    input: SyncSender<String>,
    output: Receiver<Vec<u8>>,
}

impl Terminal {
    pub fn start(mut command: Command, id: u64, launch: String) -> Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("Opening container terminal")?;
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let (input, writes) = mpsc::sync_channel::<String>(64);
        let (reads, output) = mpsc::sync_channel(16);
        // The CLI worker also handles project switching and inspections.
        // Keep both pipe directions off it, with bounded backpressure.
        thread::spawn(move || {
            for frame in writes {
                if writeln!(stdin, "{frame}").is_err() {
                    break;
                }
            }
        });
        thread::spawn(move || {
            let mut buffer = [0; 8192];
            while let Ok(count) = stdout.read(&mut buffer) {
                if count == 0 || reads.send(buffer[..count].to_vec()).is_err() {
                    break;
                }
            }
            drop(stdout);
            let mut error = Vec::new();
            let _ = stderr.take(4096).read_to_end(&mut error);
            if !error.is_empty() {
                let _ = reads.send(error);
            }
            let _ = child.wait();
        });
        Ok(Self {
            id,
            launch,
            input,
            output,
        })
    }

    pub fn send(&self, frame: Value) -> Result<()> {
        if self.input.try_send(frame.to_string()).is_err() {
            bail!("Terminal closed or input queue full")
        }
        Ok(())
    }

    pub fn read(&self) -> Value {
        let mut buffer = Vec::new();
        let mut done = false;
        while buffer.len() < 16384 {
            match self.output.try_recv() {
                Ok(bytes) => buffer.extend(bytes),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    done = true;
                    break;
                }
            }
        }
        json!({"bytes":buffer,"done":done})
    }
}
