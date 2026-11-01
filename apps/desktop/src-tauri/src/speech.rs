//! Reads an assistant answer aloud with the system voice (macOS `say`), so a spoken reply never
//! depends on a cloud key, and so the panel has a voice even where the webview has no Web Speech API.
//! The panel asks for this only for turns nobody typed: the answers to the daemon's notices.

use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::State;

const SAY: &str = "/usr/bin/say";
/// Where every request and failure is recorded while this path is being proven on the machine.
const LOG: &str = "/tmp/gentle-dot-speak.log";
const POLL: Duration = Duration::from_millis(80);

/// The `say` process that is speaking, so the next answer (or Stop) replaces it.
#[derive(Clone, Default)]
pub struct Speaker(Arc<Mutex<Option<Child>>>);

impl Speaker {
    pub fn new() -> Self {
        Self::default()
    }

    fn take(&self) -> Option<Child> {
        self.0.lock().ok().and_then(|mut slot| slot.take())
    }
}

/// One line per attempt, so a missing sound can be traced to the panel or to the voice.
fn note(line: &str) {
    use std::io::Write as _;
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(LOG) {
        let _ = writeln!(file, "{line}");
    }
}

fn silence(child: Option<Child>) {
    if let Some(mut child) = child {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Reads `text` with the system voice and resolves once it stops speaking.
#[tauri::command]
pub async fn speak_text(speaker: State<'_, Speaker>, text: String) -> Result<(), String> {
    let speaker = speaker.inner().clone();
    tauri::async_runtime::spawn_blocking(move || speak(&speaker, &text))
        .await
        .map_err(|error| format!("the system voice could not run: {error}"))?
}

/// Stops whatever is being read, for a Stop and for a new turn.
#[tauri::command]
pub fn stop_speaking(speaker: State<'_, Speaker>) -> Result<(), String> {
    note("stop_speaking");
    silence(speaker.take());
    Ok(())
}

/// Replaces the current sentence, hands the text to `say` on stdin (never as an argument, so the
/// text is not parsed as flags), and waits while keeping the child reachable for `stop_speaking`.
fn speak(speaker: &Speaker, text: &str) -> Result<(), String> {
    silence(speaker.take());
    let spoken = text.trim();
    if spoken.is_empty() {
        note("speak_text chars=0 (the panel is muted, or it asked for silence)");
        return Ok(());
    }
    note(&format!("speak_text chars={}", spoken.chars().count()));
    let mut child = Command::new(SAY)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|error| {
            note(&format!("say did not start: {error}"));
            format!("could not start the system voice: {error}")
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(spoken.as_bytes())
            .map_err(|error| format!("could not hand the text to the system voice: {error}"))?;
        // Closing stdin is what tells `say` the sentence is complete.
    }
    if let Ok(mut slot) = speaker.0.lock() {
        *slot = Some(child);
    }
    loop {
        let running = {
            let mut slot = speaker
                .0
                .lock()
                .map_err(|_| "the speaker became unavailable".to_string())?;
            let Some(child) = slot.as_mut() else {
                // Someone stopped it (Stop, or a newer answer): nothing left to wait for.
                return Ok(());
            };
            child
                .try_wait()
                .map_err(|error| format!("the system voice failed: {error}"))?
        };
        match running {
            Some(_) => {
                let _ = speaker.take();
                return Ok(());
            }
            None => std::thread::sleep(POLL),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Speaker;

    #[test]
    fn an_empty_answer_says_nothing_and_leaves_no_process() {
        let speaker = Speaker::new();
        super::speak(&speaker, "   ").expect("empty text is not an error");
        assert!(speaker.take().is_none());
    }
}
