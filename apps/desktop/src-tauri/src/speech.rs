//! Reads an assistant answer aloud with the system voice (macOS `say`), so a spoken reply never
//! depends on a cloud key, and so the panel has a voice even where the webview has no Web Speech API.
//! The panel asks for this only for turns nobody typed: the answers to the daemon's notices.

use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::State;

const SAY: &str = "/usr/bin/say";
/// The voices macOS ships, per language, in the order that language should prefer them: adding a
/// language is a row here, never another condition in `pick_voice`.
const PREFERRED: &[(&str, &[&str])] = &[("es", &["Mónica", "Paulina"])];
/// Where a run records each request and failure, written only when `GENTLE_DOT_SPEECH_LOG` is set.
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

/// One line per attempt, so a missing sound can be traced to the panel or to the voice; nothing is
/// written unless the run asked for it, because a line per reply is not worth a `/tmp` write.
fn note(line: &str) {
    use std::io::Write as _;
    if std::env::var_os("GENTLE_DOT_SPEECH_LOG").is_none() {
        return;
    }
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

/// The voice to read `locale` with: the language's own voice for that exact region (Mónica for `es_ES`,
/// Paulina for `es_MX`), then any voice of that region, then the language's preferred voices by name,
/// then any voice of that language, else the system default. The names come before the installed order
/// because a novelty voice can claim the region a language ships with (`say -v ?` lists "Eddy (Spanish
/// (Spain))" before Mónica).
fn pick_voice(voices: &[(String, String)], locale: &str) -> Option<String> {
    pick_voice_in(PREFERRED, voices, locale)
}

/// A preferred name matches a plain voice or one macOS lists with its region in the name,
/// as in `Mónica (Spanish (Spain))`.
fn preferred_name_matches(voice: &str, wanted: &str) -> bool {
    let voice = voice.to_lowercase();
    let wanted = wanted.to_lowercase();
    if voice == wanted {
        return true;
    }
    voice
        .strip_prefix(&wanted)
        .is_some_and(|rest| rest.starts_with(' ') || rest.starts_with('('))
}

/// `pick_voice` with the table passed in, so a test can prove a row it does not ship with is
/// honoured.
fn pick_voice_in(preferred: &[(&str, &[&str])], voices: &[(String, String)], locale: &str) -> Option<String> {
    let wanted = locale.replace('-', "_");
    let language = wanted
        .split('_')
        .next()
        .unwrap_or(&wanted)
        .to_lowercase();
    let same_language: Vec<&(String, String)> = voices
        .iter()
        .filter(|(_, voice_locale)| voice_locale.to_lowercase().starts_with(&language))
        .collect();
    let names: &[&str] = preferred
        .iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(&language))
        .map(|(_, names)| *names)
        .unwrap_or(&[]);
    let in_region = |voice: &String, voice_locale: &String| voice_locale.eq_ignore_ascii_case(&wanted);
    for wanted_name in names {
        if let Some((name, _)) = same_language
            .iter()
            .find(|(voice, voice_locale)| preferred_name_matches(voice, wanted_name) && in_region(voice, voice_locale))
        {
            return Some(name.clone());
        }
    }
    if let Some((name, _)) = same_language
        .iter()
        .find(|(_, voice_locale)| voice_locale.eq_ignore_ascii_case(&wanted))
    {
        return Some(name.clone());
    }
    for wanted_name in names {
        if let Some((name, _)) = same_language
            .iter()
            .find(|(voice, _)| preferred_name_matches(voice, wanted_name))
        {
            return Some(name.clone());
        }
    }
    same_language.first().map(|(name, _)| name.clone())
}

#[cfg(test)]
mod tests {
    use super::{parse_voices, pick_voice, pick_voice_in, Speaker};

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
    fn the_shipped_spanish_voice_wins_over_a_novelty_voice_of_the_same_region() {
        // The machine's own order: `say -v ?` lists Eddy before Mónica for the same region.
        let voices = parse_voices(
            "Eddy (Spanish (Spain)) es_ES    # ¡Hola! Me llamo Eddy.\n\
Mónica              es_ES    # ¡Hola! Me llamo Mónica.\n",
        );
        assert_eq!(pick_voice(&voices, "es-ES"), Some("Mónica".to_string()));
    }

    #[test]
    fn spanish_prefers_the_voices_macos_ships_for_it() {
        let voices = parse_voices(LISTING);
        // No `es_AR` is installed, so the language's preferred voice reads it.
        assert_eq!(pick_voice(&voices, "es_AR"), Some("Mónica".to_string()));
    }

    #[test]
    fn a_region_voice_whose_name_carries_the_region_still_matches_the_preferred_name() {
        // macOS lists the Spanish voices with their region in the name, and puts novelty voices
        // (Eddy, Reed, Rocko) before them for the same locale.
        let voices = parse_voices(
            "Eddy (Spanish (Spain)) es_ES    # ¡Hola! Me llamo Eddy.\n\
Mónica (Spanish (Spain)) es_ES    # ¡Hola! Me llamo Mónica.\n\
Paulina (Spanish (Mexico)) es_MX    # ¡Hola! Me llamo Paulina.\n",
        );
        assert_eq!(
            pick_voice(&voices, "es_ES"),
            Some("Mónica (Spanish (Spain))".to_string())
        );
        assert_eq!(
            pick_voice(&voices, "es_MX"),
            Some("Paulina (Spanish (Mexico))".to_string())
        );
    }

    #[test]
    fn a_second_language_in_the_table_is_honoured_without_a_new_condition() {
        // A row the app does not ship with: the name it lists wins over the installed order, which
        // is all that adding a language to the table has to do.
        let table: &[(&str, &[&str])] = &[("it", &["Luca", "Alice"])];
        let voices = parse_voices(
            "Alice               it_IT    # Ciao! Mi chiamo Alice.\n\
Luca                it_IT    # Ciao! Mi chiamo Luca.\n\
Samantha            en_US    # Hello! My name is Samantha.\n",
        );
        assert_eq!(pick_voice_in(table, &voices, "it_CH"), Some("Luca".to_string()));
        // A language the table does not name still falls back to its first installed voice.
        assert_eq!(pick_voice_in(table, &voices, "en_GB"), Some("Samantha".to_string()));
    }

    #[test]
    fn a_language_without_its_own_voice_falls_back_to_the_system_default() {
        let voices = parse_voices(LISTING);
        assert_eq!(pick_voice(&voices, "fr_FR"), None);
    }
}
