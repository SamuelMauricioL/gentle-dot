//! Reads an assistant answer aloud with the system voice (macOS `say`), so a spoken reply never
//! depends on a cloud key, and so the panel has a voice even where the webview has no Web Speech API.
//! The panel asks for this only for turns nobody typed: the answers to the daemon's notices.

use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::State;

const SAY: &str = "/usr/bin/say";
/// The Spanish voices macOS ships, in the order a Spanish answer should prefer them.
const PREFERRED: [&str; 2] = ["Mónica", "Paulina"];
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

/// Reads `text` with the system voice and resolves once it stops speaking. `locale` is the language
/// the panel picked for the text (`es`, `es_MX`, …); without it the system voice stays as configured.
#[tauri::command]
pub async fn speak_text(
    speaker: State<'_, Speaker>,
    text: String,
    locale: Option<String>,
) -> Result<(), String> {
    let speaker = speaker.inner().clone();
    tauri::async_runtime::spawn_blocking(move || speak(&speaker, &text, locale.as_deref()))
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
fn speak(speaker: &Speaker, text: &str, locale: Option<&str>) -> Result<(), String> {
    silence(speaker.take());
    let spoken = text.trim();
    if spoken.is_empty() {
        note("speak_text chars=0 (the panel is muted, or it asked for silence)");
        return Ok(());
    }
    let voice = locale.and_then(|wanted| pick_voice(&installed_voices(), wanted));
    note(&format!(
        "speak_text chars={} locale={} voice={}",
        spoken.chars().count(),
        locale.unwrap_or("-"),
        voice.as_deref().unwrap_or("the system default")
    ));
    let mut command = Command::new(SAY);
    if let Some(name) = voice.as_deref() {
        command.args(["-v", name]);
    }
    let mut child = command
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

/// The voices the machine has, as `(name, locale)`, read from `say -v ?`.
fn installed_voices() -> Vec<(String, String)> {
    let Ok(output) = Command::new(SAY).arg("-v").arg("?").output() else {
        return Vec::new();
    };
    parse_voices(&String::from_utf8_lossy(&output.stdout))
}

/// One `Name<space>locale<space># example` line each; names may contain spaces and parentheses.
fn parse_voices(listing: &str) -> Vec<(String, String)> {
    listing
        .lines()
        .filter_map(|line| {
            let spoken = line.split('#').next().unwrap_or("").trim_end();
            let (name, locale) = spoken.rsplit_once(char::is_whitespace)?;
            let name = name.trim();
            // A locale always carries a region (`es_MX`); that is what tells a voice line from noise.
            if name.is_empty() || !locale.trim().contains('_') {
                return None;
            }
            Some((name.to_string(), locale.trim().to_string()))
        })
        .collect()
}

/// The voice to read `locale` with: the exact region first, then the language's preferred voices by
/// name (Mónica and Paulina for Spanish), then any voice of that language, else the system default.
fn pick_voice(voices: &[(String, String)], locale: &str) -> Option<String> {
    let wanted = locale.replace('-', "_");
    let language = wanted
        .split('_')
        .next()
        .unwrap_or(&wanted)
        .to_lowercase();
    if let Some((name, _)) = voices
        .iter()
        .find(|(_, voice_locale)| voice_locale.eq_ignore_ascii_case(&wanted))
    {
        return Some(name.clone());
    }
    let same_language: Vec<&(String, String)> = voices
        .iter()
        .filter(|(_, voice_locale)| voice_locale.to_lowercase().starts_with(&language))
        .collect();
    if language == "es" {
        for preferred in PREFERRED {
            if let Some((name, _)) = same_language
                .iter()
                .find(|(voice, _)| voice.eq_ignore_ascii_case(preferred))
            {
                return Some(name.clone());
            }
        }
    }
    same_language.first().map(|(name, _)| name.clone())
}

#[cfg(test)]
mod tests {
    use super::{parse_voices, pick_voice, Speaker};

    const LISTING: &str = "Samantha            en_US    # Hello! My name is Samantha.\n\
Mónica              es_ES    # ¡Hola! Me llamo Mónica.\n\
Paulina             es_MX    # ¡Hola! Me llamo Paulina.\n\
Eddy (Spanish (Spain)) es_ES    # ¡Hola! Me llamo Eddy.\n";

    #[test]
    fn an_empty_answer_says_nothing_and_leaves_no_process() {
        let speaker = Speaker::new();
        super::speak(&speaker, "   ", None).expect("empty text is not an error");
        assert!(speaker.take().is_none());
    }

    #[test]
    fn a_listing_keeps_the_name_with_spaces_and_its_region() {
        let voices = parse_voices(LISTING);
        assert!(voices.contains(&("Eddy (Spanish (Spain))".to_string(), "es_ES".to_string())));
        assert!(voices.contains(&("Mónica".to_string(), "es_ES".to_string())));
        assert_eq!(voices.len(), 4);
    }

    #[test]
    fn the_exact_region_wins() {
        let voices = parse_voices(LISTING);
        assert_eq!(pick_voice(&voices, "es_MX"), Some("Paulina".to_string()));
        assert_eq!(pick_voice(&voices, "en_US"), Some("Samantha".to_string()));
    }

    #[test]
    fn spanish_prefers_the_voices_macos_ships_for_it() {
        let voices = parse_voices(LISTING);
        // No `es_AR` is installed, so the language's preferred voice reads it.
        assert_eq!(pick_voice(&voices, "es_AR"), Some("Mónica".to_string()));
    }

    #[test]
    fn a_language_without_its_own_voice_falls_back_to_the_system_default() {
        let voices = parse_voices(LISTING);
        assert_eq!(pick_voice(&voices, "fr_FR"), None);
    }
}
