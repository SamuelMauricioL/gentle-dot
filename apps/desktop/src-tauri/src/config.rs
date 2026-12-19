//! Desktop view of `~/.gentle-dot/config.json` and the connection details the UI needs.

use serde::Serialize;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub const DEFAULT_PORT: u16 = 4317;

/// The panel shortcut a fresh install binds, per platform (Windows avoids `Alt+Space`, its
/// window-menu key). See [`crate::platform::Os::default_shortcut`].
pub fn default_shortcut() -> &'static str {
    crate::platform::Os::CURRENT.default_shortcut()
}

/// The assistant's memory mode (SW9), spelled `shared`/`private` in `config.json`: the user's own
/// Engram (`Shared`, the default) or a private store of the assistant's own (`Private`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryMode {
    Shared,
    Private,
}

impl MemoryMode {
    pub const DEFAULT: MemoryMode = MemoryMode::Shared;

    pub fn as_str(self) -> &'static str {
        match self {
            MemoryMode::Shared => "shared",
            MemoryMode::Private => "private",
        }
    }

    /// The mode a `memory_set` call asked for, or the named error that refuses anything else.
    pub fn parse(value: &str) -> Result<MemoryMode, String> {
        match value {
            "shared" => Ok(MemoryMode::Shared),
            "private" => Ok(MemoryMode::Private),
            other => Err(invalid_memory(other)),
        }
    }
}

/// The named error for a `memory` value that is neither `shared` nor `private` (SW9): it names the
/// file and the value with the daemon's own wording. Known divergence from the daemon's JS
/// `String(value)`: a JSON object or array renders as Rust JSON (`{"a":1}`, `[1,2]`) where the
/// daemon renders `[object Object]` / `1,2`; scalars and `null` match exactly.
pub fn invalid_memory(value: &str) -> String {
    format!("Invalid memory in config.json: {value}")
}

#[derive(Debug, Clone, PartialEq)]
pub struct DesktopConfig {
    pub data_dir: PathBuf,
    pub port: u16,
    pub shortcut: String,
    /// The mode `config.json` names, or the daemon's own error for a `memory` value it refuses.
    /// Never a mode in disguise: the app starts, the UI shows the error, and nothing treats it as
    /// shared (SW9).
    pub memory: Result<MemoryMode, String>,
    /// The microphone to record from; `None` follows the system default.
    pub voice_input: Option<VoiceInput>,
    /// Whether the wake word listens (S1, S30.7). Off until the user turns it on in Settings, and
    /// only then does the detector ever run.
    pub wake_word: bool,
    /// The words the detector listens for, editable in Settings so a phrase can be tried before
    /// it is worth training anything (S30.7).
    pub wake_phrase: String,
    /// Continuous voice mode (S1): off until the user turns it on in Settings.
    pub continuous_voice: bool,
    /// Silence that ends a continuous listening turn (S4), in milliseconds.
    pub continuous_silence_ms: u64,
    /// How long a listening session waits without speech before it closes on its own (S8).
    pub continuous_idle_ms: u64,
    /// Whether a continuous session speaks replies aloud; off by default so a session stays
    /// silent and fast until the user turns “Speak replies aloud” on.
    pub continuous_speak: bool,
}

/// The microphone chosen in Settings (S4): the CoreAudio UID is the identity, the name is for
/// display only.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceInput {
    pub uid: String,
    pub name: String,
}

/// Result of the `connection_info` command (design §9).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionInfo {
    pub url: String,
    pub token: String,
    pub web_url: String,
}

/// `GENTLE_DOT_DATA_DIR` (with `~` expanded) or `~/.gentle-dot`.
pub fn data_dir(env: impl Fn(&str) -> Option<String>, home: &Path) -> PathBuf {
    match env("GENTLE_DOT_DATA_DIR").filter(|v| !v.is_empty()) {
        Some(dir) if dir == "~" => home.to_path_buf(),
        Some(dir) => match dir.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(dir),
        },
        None => home.join(".gentle-dot"),
    }
}

fn valid_port(value: Option<u64>) -> Option<u16> {
    value.and_then(|port| u16::try_from(port).ok())
}

/// The file's `memory` as the daemon reads it: absent is `shared`; anything else that is not
/// `shared` or `private` (`null`, a typo, `"Private"`, a number) is its named error (SW9).
fn file_memory(file: &serde_json::Value) -> Result<MemoryMode, String> {
    match file.get("memory") {
        None => Ok(MemoryMode::DEFAULT),
        Some(serde_json::Value::String(text)) => MemoryMode::parse(text),
        Some(other) => Err(invalid_memory(&other.to_string())),
    }
}

/// Resolves the port, shortcut and memory mode: environment first, then the file, then defaults.
/// A missing or invalid file never prevents the app from starting, and neither does an invalid
/// value in it: `port` and `shortcut` fall back to their defaults, while an invalid `memory` is
/// kept as an error for the UI to show, because falling back would turn a privacy setting into
/// shared memory (SW9).
pub fn parse_config(
    data_dir: PathBuf,
    file: Option<&str>,
    env: impl Fn(&str) -> Option<String>,
) -> DesktopConfig {
    let file: serde_json::Value = file
        .and_then(|text| serde_json::from_str(text).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_default();
    let port = valid_port(env("GENTLE_DOT_PORT").and_then(|v| v.trim().parse().ok()))
        .or_else(|| valid_port(file["port"].as_u64()))
        .unwrap_or(DEFAULT_PORT);
    let shortcut = file["shortcut"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_shortcut())
        .to_string();
    let memory = file_memory(&file);
    // A malformed, empty or partial entry is no choice at all: following the default beats
    // recording from half a device.
    let voice_input = file.get("voiceInput").and_then(|value| {
        let uid = value.get("uid")?.as_str()?.trim();
        let name = value.get("name")?.as_str()?.trim();
        (!uid.is_empty() && !name.is_empty()).then(|| VoiceInput { uid: uid.to_string(), name: name.to_string() })
    });
    let wake_word = file["wake_word"].as_bool().unwrap_or(false);
    // An empty or missing phrase is the default: listening for nothing would be worse.
    let wake_phrase = file["wake_phrase"].as_str().map(str::trim).filter(|text| !text.is_empty()).unwrap_or(DEFAULT_WAKE_PHRASE).to_string();
    let continuous_voice = file["continuous_voice"].as_bool().unwrap_or(false);
    let continuous_silence_ms = file["continuous_silence_ms"]
        .as_u64()
        .filter(|ms| valid_continuous_silence(*ms))
        .unwrap_or(DEFAULT_CONTINUOUS_SILENCE_MS);
    let continuous_idle_ms = file["continuous_idle_ms"]
        .as_u64()
        .filter(|ms| valid_continuous_idle(*ms))
        .unwrap_or(DEFAULT_CONTINUOUS_IDLE_MS);
    // Missing or malformed reads as the default: silent until the user turns speech on.
    let continuous_speak = file["continuous_speak"].as_bool().unwrap_or(DEFAULT_CONTINUOUS_SPEAK);
    DesktopConfig {
        data_dir,
        port,
        shortcut,
        memory,
        voice_input,
        wake_word,
        wake_phrase,
        continuous_voice,
        continuous_silence_ms,
        continuous_idle_ms,
        continuous_speak,
    }
}

/// Nothing names a home folder, so there is nowhere to keep the app's data.
pub const NO_HOME: &str =
    "Gentle Dot cannot find your home folder, so there is nowhere to keep its data. Set GENTLE_DOT_DATA_DIR to a folder and start it again.";

/// The data dir. `GENTLE_DOT_DATA_DIR` wins and needs no home unless its value names one with
/// `~`; otherwise the home comes from [`crate::platform::home_dir`], and a home that cannot be
/// resolved is an error rather than a relative `.gentle-dot` resolved against the working
/// directory — which is what made the app miss its own token on Windows (W22). The environment is
/// read as OS strings so a non-UTF-8 `HOME` on POSIX still names the home.
pub fn resolve_data_dir(os: crate::platform::Os, env: impl Fn(&str) -> Option<OsString>) -> Result<PathBuf, String> {
    let text = |key: &str| env(key).and_then(|value| value.into_string().ok());
    match text("GENTLE_DOT_DATA_DIR").filter(|value| !value.is_empty()) {
        Some(dir) if !dir.starts_with('~') => Ok(PathBuf::from(dir)),
        _ => {
            let home = crate::platform::home_dir(os, &env).ok_or_else(|| NO_HOME.to_string())?;
            Ok(data_dir(text, &home))
        }
    }
}

/// Reads the real environment and `<data dir>/config.json`.
pub fn load_config() -> Result<DesktopConfig, String> {
    let env = |key: &str| std::env::var(key).ok();
    // OS strings preserve non-UTF-8 Unix HOME paths too.
    let dir = resolve_data_dir(crate::platform::Os::CURRENT, |key| std::env::var_os(key))?;
    let file = std::fs::read_to_string(dir.join("config.json")).ok();
    Ok(parse_config(dir, file.as_deref(), &env))
}

/// The phrase the detector listens for until the user types another one.
pub const DEFAULT_WAKE_PHRASE: &str = "oye Doti";

/// Continuous voice (S1, S4, S8): the defaults a fresh or partial `config.json` falls back to.
pub const DEFAULT_CONTINUOUS_SILENCE_MS: u64 = 700;
pub const DEFAULT_CONTINUOUS_IDLE_MS: u64 = 20_000;
pub const DEFAULT_CONTINUOUS_SPEAK: bool = false;
pub const MIN_CONTINUOUS_SILENCE_MS: u64 = 300;
pub const MAX_CONTINUOUS_SILENCE_MS: u64 = 3_000;
pub const MIN_CONTINUOUS_IDLE_MS: u64 = 5_000;
pub const MAX_CONTINUOUS_IDLE_MS: u64 = 300_000;

pub fn valid_continuous_silence(ms: u64) -> bool {
    (MIN_CONTINUOUS_SILENCE_MS..=MAX_CONTINUOUS_SILENCE_MS).contains(&ms)
}

pub fn valid_continuous_idle(ms: u64) -> bool {
    (MIN_CONTINUOUS_IDLE_MS..=MAX_CONTINUOUS_IDLE_MS).contains(&ms)
}

/// What the panel may type as a phrase: one to four words of letters and digits, each at least
/// two characters. Long phrases are a paragraph, and one-letter words are noise.
pub fn valid_wake_phrase(text: &str) -> Result<String, String> {
    let trimmed = text.trim();
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    let shaped = (1..=4).contains(&words.len())
        && words.iter().all(|word| word.chars().count() >= 2 && word.chars().all(|c| c.is_alphanumeric()));
    if !shaped {
        return Err("Type one to four words, letters and numbers only, two characters or more each.".to_string());
    }
    Ok(trimmed.split_whitespace().collect::<Vec<_>>().join(" "))
}

pub const INVALID_CONFIG: &str =
    "config.json is not valid JSON, so Gentle Dot left it as it is. Fix or remove it, then try again.";

/// The text of `config.json` with one key set and every other key kept. A file that is not a JSON
/// object is refused rather than replaced.
fn with_key(file: Option<&str>, key: &str, value: serde_json::Value) -> Result<String, String> {
    let mut json = match file {
        Some(text) => serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .filter(serde_json::Value::is_object)
            .ok_or(INVALID_CONFIG)?,
        None => serde_json::json!({}),
    };
    json[key] = value;
    let text = serde_json::to_string_pretty(&json).map_err(|e| e.to_string())?;
    Ok(text + "\n")
}

/// The text of `config.json` with `shortcut` set and every other key kept.
pub fn with_shortcut(file: Option<&str>, shortcut: &str) -> Result<String, String> {
    with_key(file, "shortcut", shortcut.into())
}

/// The `voiceInput` value for a chosen microphone, or `null` for the system default.
fn voice_input_value(input: Option<&VoiceInput>) -> serde_json::Value {
    match input {
        Some(input) => serde_json::json!({ "uid": input.uid, "name": input.name }),
        None => serde_json::Value::Null,
    }
}

/// The text of `config.json` with `voiceInput` set and every other key kept; `None` follows the
/// system default.
pub fn with_voice_input(file: Option<&str>, input: Option<&VoiceInput>) -> Result<String, String> {
    with_key(file, "voiceInput", voice_input_value(input))
}

/// The text of `config.json` with `memory` set and every other key kept (SW9).
pub fn with_memory(file: Option<&str>, memory: MemoryMode) -> Result<String, String> {
    with_key(file, "memory", memory.as_str().into())
}

/// Reads `config.json`, changes one key, then writes a private temporary file and renames it over
/// the old one (S33.3), so a crash never leaves half a file.
fn save_key(path: &Path, key: &str, what: &str, value: serde_json::Value) -> Result<(), String> {
    let file = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("Gentle Dot cannot read config.json ({error}), so the {what} was not saved.")),
    };
    let text = with_key(file.as_deref(), key, value)?;
    write_private(path, &text).map_err(|error| format!("Gentle Dot cannot save config.json ({error})."))
}

/// Saves the shortcut in `config.json` (S33.3): read, change one key, then write a private
/// temporary file and rename it over the old one, so a crash never leaves half a file.
pub fn save_shortcut(path: &Path, shortcut: &str) -> Result<(), String> {
    save_key(path, "shortcut", "shortcut", shortcut.into())
}

/// Saves the memory mode in `config.json` (SW9), the shortcut's way: one key changed, every other
/// key kept, written privately and renamed over the old file.
pub fn save_memory(path: &Path, memory: MemoryMode) -> Result<(), String> {
    save_key(path, "memory", "memory mode", memory.as_str().into())
}

/// Saves the chosen microphone in `config.json`; `None` follows the system default.
pub fn save_voice_input(path: &Path, input: Option<&VoiceInput>) -> Result<(), String> {
    save_key(path, "voiceInput", "microphone", voice_input_value(input))
}
/// The text of `config.json` with `wake_word` set and every other key kept (S1).
pub fn with_wake_word(file: Option<&str>, wake_word: bool) -> Result<String, String> {
    let mut json = match file {
        Some(text) => serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .filter(serde_json::Value::is_object)
            .ok_or(INVALID_CONFIG)?,
        None => serde_json::json!({}),
    };
    json["wake_word"] = wake_word.into();
    let text = serde_json::to_string_pretty(&json).map_err(|e| e.to_string())?;
    Ok(text + "\n")
}

/// The text of `config.json` with the phrase set and every other key kept (S30.7).
pub fn with_wake_phrase(file: Option<&str>, phrase: &str) -> Result<String, String> {
    let mut json = match file {
        Some(text) => serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .filter(serde_json::Value::is_object)
            .ok_or(INVALID_CONFIG)?,
        None => serde_json::json!({}),
    };
    json["wake_phrase"] = phrase.into();
    let text = serde_json::to_string_pretty(&json).map_err(|e| e.to_string())?;
    Ok(text + "\n")
}

/// The flag `config.json` holds right now, for the app to compare with the one in memory: a save
/// that failed, or a file edited by hand, leaves the switch saying one thing and the disk another.
pub fn stored_wake_word(path: &Path) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|json| json["wake_word"].as_bool())
        .unwrap_or(false)
}

/// Saves the phrase in `config.json`, privately and in place like every other key.
pub fn save_wake_phrase(path: &Path, phrase: &str) -> Result<(), String> {
    let file = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("Gentle Dot cannot read config.json ({error}), so the phrase was not saved.")),
    };
    let text = with_wake_phrase(file.as_deref(), phrase)?;
    write_private(path, &text).map_err(|error| format!("Gentle Dot cannot save config.json ({error})."))
}

/// Saves the wake word's flag in `config.json`, the way the shortcut is saved (S33.3): one key
/// changes, and a private temporary file is renamed over the old one.
pub fn save_wake_word(path: &Path, wake_word: bool) -> Result<(), String> {
    let file = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("Gentle Dot cannot read config.json ({error}), so the wake word was not saved.")),
    };
    let text = with_wake_word(file.as_deref(), wake_word)?;
    write_private(path, &text).map_err(|error| format!("Gentle Dot cannot save config.json ({error})."))
}

/// The text of `config.json` with `continuous_voice` set and every other key kept.
pub fn with_continuous_voice(file: Option<&str>, enabled: bool) -> Result<String, String> {
    with_key(file, "continuous_voice", enabled.into())
}

/// The text of `config.json` with `continuous_silence_ms` set and every other key kept.
pub fn with_continuous_silence_ms(file: Option<&str>, silence_ms: u64) -> Result<String, String> {
    with_key(file, "continuous_silence_ms", silence_ms.into())
}

/// The text of `config.json` with `continuous_idle_ms` set and every other key kept.
pub fn with_continuous_idle_ms(file: Option<&str>, idle_ms: u64) -> Result<String, String> {
    with_key(file, "continuous_idle_ms", idle_ms.into())
}

/// The text of `config.json` with `continuous_speak` set and every other key kept.
pub fn with_continuous_speak(file: Option<&str>, speak: bool) -> Result<String, String> {
    with_key(file, "continuous_speak", speak.into())
}

/// The text of `config.json` with every continuous voice setting set and every other key kept.
pub fn with_continuous_settings(
    file: Option<&str>,
    enabled: bool,
    silence_ms: u64,
    idle_ms: u64,
    speak: bool,
) -> Result<String, String> {
    let text = with_continuous(file, enabled, silence_ms, idle_ms)?;
    with_continuous_speak(Some(&text), speak)
}

/// The text of `config.json` with the whole continuous voice setting set and every other key kept.
pub fn with_continuous(file: Option<&str>, enabled: bool, silence_ms: u64, idle_ms: u64) -> Result<String, String> {
    let text = with_continuous_voice(file, enabled)?;
    let text = with_continuous_silence_ms(Some(&text), silence_ms)?;
    with_continuous_idle_ms(Some(&text), idle_ms)
}

/// Saves the continuous voice flag in `config.json`.
pub fn save_continuous_voice(path: &Path, enabled: bool) -> Result<(), String> {
    save_key(path, "continuous_voice", "continuous voice mode", enabled.into())
}

/// Saves the continuous voice end-of-turn silence in `config.json`.
pub fn save_continuous_silence_ms(path: &Path, silence_ms: u64) -> Result<(), String> {
    save_key(path, "continuous_silence_ms", "continuous silence", silence_ms.into())
}

/// Saves the continuous voice idle timeout in `config.json`.
pub fn save_continuous_idle_ms(path: &Path, idle_ms: u64) -> Result<(), String> {
    save_key(path, "continuous_idle_ms", "continuous idle timeout", idle_ms.into())
}

/// Saves whether continuous voice speaks replies aloud in `config.json`.
pub fn save_continuous_speak(path: &Path, speak: bool) -> Result<(), String> {
    save_key(path, "continuous_speak", "continuous speak replies", speak.into())
}

/// Saves every continuous voice setting in `config.json` in one private write, keeping every other
/// key.
pub fn save_continuous_settings(
    path: &Path,
    enabled: bool,
    silence_ms: u64,
    idle_ms: u64,
    speak: bool,
) -> Result<(), String> {
    let file = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(format!(
                "Gentle Dot cannot read config.json ({error}), so the continuous voice settings were not saved."
            ))
        }
    };
    let text = with_continuous_settings(file.as_deref(), enabled, silence_ms, idle_ms, speak)?;
    write_private(path, &text).map_err(|error| format!("Gentle Dot cannot save config.json ({error})."))
}

/// Saves the continuous voice settings in `config.json` in one private write, keeping every other
/// key (the way `save_wake_word` does).
pub fn save_continuous(path: &Path, enabled: bool, silence_ms: u64, idle_ms: u64) -> Result<(), String> {
    let file = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(format!(
                "Gentle Dot cannot read config.json ({error}), so the continuous voice settings were not saved."
            ))
        }
    };
    let text = with_continuous(file.as_deref(), enabled, silence_ms, idle_ms)?;
    write_private(path, &text).map_err(|error| format!("Gentle Dot cannot save config.json ({error})."))
}
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("config.json");
    let temp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&temp).and_then(|mut out| {
        // `mode` only applies to a new file; a leftover temporary file is made private too.
        #[cfg(unix)]
        std::fs::set_permissions(&temp, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        out.write_all(text.as_bytes())?;
        out.sync_all()
    });
    let renamed = written.and_then(|()| std::fs::rename(&temp, path));
    if renamed.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    renamed
}

pub fn connection_info(port: u16, token: &str) -> ConnectionInfo {
    ConnectionInfo {
        url: format!("ws://127.0.0.1:{port}/ws"),
        token: token.to_string(),
        web_url: format!("http://127.0.0.1:{port}/#token={token}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |key| pairs.iter().find(|(k, _)| *k == key).map(|(_, v)| v.to_string())
    }

    fn os_env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        move |key| env_of(pairs)(key).map(Into::into)
    }

    fn dir() -> PathBuf {
        PathBuf::from("/data")
    }

    #[test]
    fn data_dir_defaults_to_home_dot_folder() {
        assert_eq!(data_dir(env_of(&[]), Path::new("/Users/me")), PathBuf::from("/Users/me/.gentle-dot"));
    }

    #[test]
    fn data_dir_honors_env_and_expands_home() {
        let home = Path::new("/Users/me");
        assert_eq!(data_dir(env_of(&[("GENTLE_DOT_DATA_DIR", "/tmp/dot")]), home), PathBuf::from("/tmp/dot"));
        assert_eq!(data_dir(env_of(&[("GENTLE_DOT_DATA_DIR", "~/other")]), home), PathBuf::from("/Users/me/other"));
        assert_eq!(data_dir(env_of(&[("GENTLE_DOT_DATA_DIR", "")]), home), PathBuf::from("/Users/me/.gentle-dot"));
    }

    #[test]
    fn the_data_dir_never_falls_back_to_a_relative_path() {
        use crate::platform::Os;
        let windows = |pairs: &'static [(&'static str, &'static str)]| resolve_data_dir(Os::Windows, os_env_of(pairs));
        // Built with Path::join rather than written as a literal: this test drives the Windows
        // resolution on every host, and on macOS and Linux a backslash is not a separator, so the
        // literal is one component there while the resolved value is two. Comparing the two
        // constructions is the only portable way to assert the exact result (POSIX run 39869942335).
        let expected = Path::new(r"C:\Users\me").join(".gentle-dot");
        assert_eq!(windows(&[("USERPROFILE", r"C:\Users\me")]), Ok(expected.clone()));
        assert_eq!(
            windows(&[("HOMEDRIVE", "C:"), ("HOMEPATH", r"\Users\me")]),
            Ok(expected.clone())
        );
        // The W22 bug: a Windows GUI launch has no HOME. That is an error, never `.gentle-dot`.
        assert_eq!(windows(&[]), Err(NO_HOME.to_string()));
        // `HOME` wins on Windows too (Git Bash, MSYS), so their data dir keeps being found.
        assert_eq!(
            windows(&[("HOME", r"C:\Users\me"), ("USERPROFILE", r"D:\profile")]),
            Ok(Path::new(r"C:\Users\me").join(".gentle-dot"))
        );
        // An explicit absolute dir needs no home; a `~` value still does.
        assert_eq!(windows(&[("GENTLE_DOT_DATA_DIR", r"D:\dot")]), Ok(PathBuf::from(r"D:\dot")));
        assert_eq!(
            resolve_data_dir(Os::Linux, os_env_of(&[("HOME", "/home/me"), ("GENTLE_DOT_DATA_DIR", "~/dot")])),
            Ok(PathBuf::from("/home/me/dot"))
        );
        assert_eq!(resolve_data_dir(Os::Linux, os_env_of(&[])), Err(NO_HOME.to_string()));
        assert_eq!(resolve_data_dir(Os::MacOs, os_env_of(&[("HOME", "/Users/me")])), Ok(PathBuf::from("/Users/me/.gentle-dot")));
    }

    #[test]
    fn defaults_without_file() {
        let config = parse_config(dir(), None, env_of(&[]));
        assert_eq!(
            config,
            DesktopConfig {
                data_dir: dir(),
                port: DEFAULT_PORT,
                shortcut: default_shortcut().into(),
                memory: Ok(MemoryMode::DEFAULT),
                voice_input: None,
                wake_word: false,
                wake_phrase: DEFAULT_WAKE_PHRASE.into(),
                continuous_voice: false,
                continuous_silence_ms: DEFAULT_CONTINUOUS_SILENCE_MS,
                continuous_idle_ms: DEFAULT_CONTINUOUS_IDLE_MS,
                continuous_speak: DEFAULT_CONTINUOUS_SPEAK,
            }
        );
    }

    #[test]
    fn reads_port_and_shortcut_from_file() {
        let config = parse_config(dir(), Some(r#"{ "port": 5000, "shortcut": "Cmd+Shift+K", "workspace": "~" }"#), env_of(&[]));
        assert_eq!(config.port, 5000);
        assert_eq!(config.shortcut, "Cmd+Shift+K");
    }

    #[test]
    fn memory_defaults_to_shared_and_reads_from_the_file() {
        assert_eq!(parse_config(dir(), None, env_of(&[])).memory, Ok(MemoryMode::Shared));
        let private = parse_config(dir(), Some(r#"{ "memory": "private" }"#), env_of(&[]));
        assert_eq!(private.memory, Ok(MemoryMode::Private));
        let shared = parse_config(dir(), Some(r#"{ "memory": "shared" }"#), env_of(&[]));
        assert_eq!(shared.memory, Ok(MemoryMode::Shared));
    }

    #[test]
    fn an_invalid_memory_value_is_an_error_and_never_shared() {
        // The app must still start, so the other keys resolve as usual; but `memory` is the
        // daemon's own error, not a mode: a typo in a privacy setting never reads as shared.
        let cases = [
            (r#"{ "memory": "privat" }"#, "privat"),
            (r#"{ "memory": "Private" }"#, "Private"),
            (r#"{ "memory": null }"#, "null"),
            (r#"{ "memory": 3 }"#, "3"),
            (r#"{ "memory": true }"#, "true"),
        ];
        for (file, shown) in cases {
            let config = parse_config(dir(), Some(file), env_of(&[("GENTLE_DOT_PORT", "6000")]));
            assert_eq!(config.memory, Err(format!("Invalid memory in config.json: {shown}")), "{file}");
            assert_eq!(config.port, 6000, "{file}");
            assert_eq!(config.shortcut, default_shortcut(), "{file}");
        }
    }

    #[test]
    fn env_port_overrides_file() {
        let config = parse_config(dir(), Some(r#"{ "port": 5000 }"#), env_of(&[("GENTLE_DOT_PORT", "6000")]));
        assert_eq!(config.port, 6000);
    }

    #[test]
    fn invalid_values_fall_back() {
        let config = parse_config(dir(), Some(r#"{ "port": 70000, "shortcut": 3 }"#), env_of(&[("GENTLE_DOT_PORT", "abc")]));
        assert_eq!(config.port, DEFAULT_PORT);
        assert_eq!(config.shortcut, default_shortcut());
        let config = parse_config(dir(), Some(r#"{ "port": "5001", "shortcut": "  " }"#), env_of(&[]));
        assert_eq!(config.port, DEFAULT_PORT);
        assert_eq!(config.shortcut, default_shortcut());
    }

    #[test]
    fn corrupt_file_falls_back_to_defaults() {
        let config = parse_config(dir(), Some("{ not json"), env_of(&[]));
        assert_eq!(config.port, DEFAULT_PORT);
        let config = parse_config(dir(), Some("[1, 2]"), env_of(&[]));
        assert_eq!(config.shortcut, default_shortcut());
    }

    #[test]
    fn saving_a_shortcut_keeps_every_other_key() {
        let text = with_shortcut(Some(r#"{ "port": 5000, "shortcut": "Alt+Space", "workspace": "~", "extra": { "a": [1] } }"#), "Ctrl+Alt+K").unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json, serde_json::json!({ "port": 5000, "shortcut": "Ctrl+Alt+K", "workspace": "~", "extra": { "a": [1] } }));
        let json: serde_json::Value = serde_json::from_str(&with_shortcut(None, "F5").unwrap()).unwrap();
        assert_eq!(json, serde_json::json!({ "shortcut": "F5" }));
    }

    #[test]
    fn an_invalid_file_is_not_overwritten() {
        assert_eq!(with_shortcut(Some("{ not json"), "F5"), Err(INVALID_CONFIG.to_string()));
        assert_eq!(with_shortcut(Some("[1, 2]"), "F5"), Err(INVALID_CONFIG.to_string()));
    }

    #[test]
    fn parsing_is_unchanged_after_saving_a_shortcut() {
        // The file the app writes reads back like any hand-written one: port, shortcut, defaults.
        let text = with_shortcut(Some(r#"{ "port": 5000, "workspace": "~" }"#), "Shift+Super+K").unwrap();
        let config = parse_config(dir(), Some(&text), env_of(&[]));
        assert_eq!(
            config,
            DesktopConfig {
                data_dir: dir(),
                port: 5000,
                shortcut: "Shift+Super+K".into(),
                memory: Ok(MemoryMode::DEFAULT),
                voice_input: None,
                wake_word: false,
                wake_phrase: DEFAULT_WAKE_PHRASE.into(),
                continuous_voice: false,
                continuous_silence_ms: DEFAULT_CONTINUOUS_SILENCE_MS,
                continuous_idle_ms: DEFAULT_CONTINUOUS_IDLE_MS,
                continuous_speak: DEFAULT_CONTINUOUS_SPEAK,
            }
        );
        let config = parse_config(dir(), Some(&text), env_of(&[("GENTLE_DOT_PORT", "6000")]));
        assert_eq!(config.port, 6000);
        let text = with_shortcut(None, "F5").unwrap();
        assert_eq!(parse_config(dir(), Some(&text), env_of(&[])).port, DEFAULT_PORT);
    }

    #[test]
    fn the_chosen_microphone_survives_a_read_and_a_write() {
        let chosen = VoiceInput { uid: "BuiltInMic:1".into(), name: "MacBook Pro Microphone".into() };
        let text = with_voice_input(Some(r#"{ "port": 5000, "shortcut": "F5" }"#), Some(&chosen)).unwrap();
        // Every other key is kept.
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["port"], 5000);
        assert_eq!(json["shortcut"], "F5");
        assert_eq!(json["voiceInput"], serde_json::json!({ "uid": "BuiltInMic:1", "name": "MacBook Pro Microphone" }));
        // And it reads back as the same choice.
        assert_eq!(parse_config(dir(), Some(&text), env_of(&[])).voice_input, Some(chosen));
        // The same through the file, where the private write is what makes it stick.
        let dir = scratch("voice-input");
        let file = dir.join("config.json");
        std::fs::write(&file, r#"{ "port": 5000 }"#).unwrap();
        let chosen = VoiceInput { uid: "USB:2".into(), name: "Yeti".into() };
        save_voice_input(&file, Some(&chosen)).unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert_eq!(parse_config(dir, Some(&saved), env_of(&[])).voice_input, Some(chosen));
    }

    #[test]
    fn a_malformed_voice_input_reads_as_no_choice() {
        let read = |file: &str| parse_config(dir(), Some(file), env_of(&[])).voice_input;
        assert_eq!(read(r#"{ "port": 5000 }"#), None);
        assert_eq!(read(r#"{ "voiceInput": null }"#), None);
        assert_eq!(read(r#"{ "voiceInput": "BuiltInMic:1" }"#), None);
        assert_eq!(read(r#"{ "voiceInput": { "uid": "BuiltInMic:1" } }"#), None);
        assert_eq!(read(r#"{ "voiceInput": { "name": "MacBook Pro Microphone" } }"#), None);
        assert_eq!(read(r#"{ "voiceInput": { "uid": "", "name": "MacBook Pro Microphone" } }"#), None);
        assert_eq!(read(r#"{ "voiceInput": { "uid": "BuiltInMic:1", "name": "  " } }"#), None);
        assert_eq!(read(r#"{ "voiceInput": { "uid": 1, "name": 2 } }"#), None);
        // A complete entry, with the whitespace the panel may leave around it, is a choice.
        assert_eq!(
            read(r#"{ "voiceInput": { "uid": " BuiltInMic:1 ", "name": " MacBook Pro Microphone " } }"#),
            Some(VoiceInput { uid: "BuiltInMic:1".into(), name: "MacBook Pro Microphone".into() })
        );
    }

    #[test]
    fn saving_no_choice_writes_null_and_reads_back_as_the_default() {
        let text = with_voice_input(Some(r#"{ "port": 5000, "voiceInput": { "uid": "a", "name": "b" } }"#), None).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["voiceInput"], serde_json::Value::Null);
        assert_eq!(json["port"], 5000);
        assert_eq!(parse_config(dir(), Some(&text), env_of(&[])).voice_input, None);
        // The same through the file, where the other keys survive it.
        let dir = scratch("voice-input-none");
        let file = dir.join("config.json");
        let chosen = VoiceInput { uid: "USB:2".into(), name: "Yeti".into() };
        save_voice_input(&file, Some(&chosen)).unwrap();
        save_voice_input(&file, None).unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert_eq!(parse_config(dir, Some(&saved), env_of(&[])).voice_input, None);
        // A file that is not JSON is refused, as for every other key.
        assert_eq!(with_voice_input(Some("{ not json"), None), Err(INVALID_CONFIG.to_string()));
    }

    #[test]
    fn a_typed_phrase_is_one_to_four_words() {
        assert_eq!(valid_wake_phrase("  oye   Doti "), Ok("oye Doti".to_string()));
        assert_eq!(valid_wake_phrase("hey dot"), Ok("hey dot".to_string()));
        assert!(valid_wake_phrase("").is_err(), "nothing to listen for");
        assert!(valid_wake_phrase("o").is_err(), "one letter is not a word");
        assert_eq!(valid_wake_phrase("oye"), Ok("oye".to_string()), "one word is enough");
        assert!(valid_wake_phrase("oye doti ahora mismo ya").is_err(), "five words is a paragraph");
        assert!(valid_wake_phrase("oye, doti").is_err(), "punctuation is not a word");
    }

    #[test]
    fn the_phrase_survives_a_read_and_a_write() {
        assert_eq!(parse_config(dir(), None, env_of(&[])).wake_phrase, DEFAULT_WAKE_PHRASE);
        let text = with_wake_phrase(Some(r#"{ "port": 5000, "wake_word": true }"#), "hey dot").unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["wake_phrase"], "hey dot");
        assert_eq!(json["port"], 5000);
        assert_eq!(json["wake_word"], true, "the other keys stay");
        assert_eq!(parse_config(dir(), Some(&text), env_of(&[])).wake_phrase, "hey dot");
        // An empty one in the file reads as the default, never as silence.
        assert_eq!(parse_config(dir(), Some(r#"{ "wake_phrase": "  " }"#), env_of(&[])).wake_phrase, DEFAULT_WAKE_PHRASE);
    }

    #[test]
    fn the_wake_word_is_off_unless_the_file_says_so() {
        assert!(!parse_config(dir(), None, env_of(&[])).wake_word);
        assert!(!parse_config(dir(), Some(r#"{ "port": 5000 }"#), env_of(&[])).wake_word);
        assert!(!parse_config(dir(), Some(r#"{ "wake_word": "yes" }"#), env_of(&[])).wake_word);
        assert!(parse_config(dir(), Some(r#"{ "wake_word": true }"#), env_of(&[])).wake_word);
    }

    #[test]
    fn saving_the_wake_word_keeps_every_other_key_and_reads_back() {
        let text = with_wake_word(Some(r#"{ "port": 5000, "shortcut": "F5" }"#), true).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json, serde_json::json!({ "port": 5000, "shortcut": "F5", "wake_word": true }));
        assert!(parse_config(dir(), Some(&text), env_of(&[])).wake_word);
        let off = with_wake_word(Some(&text), false).unwrap();
        assert!(!parse_config(dir(), Some(&off), env_of(&[])).wake_word);
        assert_eq!(with_wake_word(Some("{ not json"), true), Err(INVALID_CONFIG.to_string()));
    }

    #[test]
    fn the_wake_word_is_saved_next_to_the_shortcut() {
        let dir = scratch("wake");
        let file = dir.join("config.json");
        std::fs::write(&file, r#"{ "port": 5000 }"#).unwrap();
        save_wake_word(&file, true).unwrap();
        assert!(parse_config(dir.clone(), std::fs::read_to_string(&file).ok().as_deref(), env_of(&[])).wake_word);
        std::fs::write(&file, "{ not json").unwrap();
        assert_eq!(save_wake_word(&file, false), Err(INVALID_CONFIG.to_string()));
    }

    #[test]
    fn saving_a_memory_mode_keeps_every_other_key() {
        let text = with_memory(
            Some(r#"{ "port": 5000, "shortcut": "Alt+Space", "memory": "shared", "extra": { "a": [1] } }"#),
            MemoryMode::Private,
        )
        .unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "port": 5000, "shortcut": "Alt+Space", "memory": "private", "extra": { "a": [1] } })
        );
        let json: serde_json::Value = serde_json::from_str(&with_memory(None, MemoryMode::Private).unwrap()).unwrap();
        assert_eq!(json, serde_json::json!({ "memory": "private" }));
        // A file that is not an object is refused, exactly as the shortcut's writer refuses it.
        assert_eq!(with_memory(Some("{ not json"), MemoryMode::Private), Err(INVALID_CONFIG.to_string()));
        assert_eq!(with_memory(Some("[1, 2]"), MemoryMode::Private), Err(INVALID_CONFIG.to_string()));
    }

    #[test]
    fn saving_a_memory_mode_repairs_an_invalid_value() {
        let text = with_memory(Some(r#"{ "port": 5000, "memory": "Private" }"#), MemoryMode::Private).unwrap();
        let config = parse_config(dir(), Some(&text), env_of(&[]));
        assert_eq!(config.memory, Ok(MemoryMode::Private));
        assert_eq!(config.port, 5000);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/test-scratch/config").join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn saves_the_shortcut_privately_in_place() {
        let dir = scratch("save");
        let file = dir.join("config.json");
        std::fs::write(&file, r#"{ "port": 5000 }"#).unwrap();
        save_shortcut(&file, "Ctrl+Alt+K").unwrap();
        let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(json, serde_json::json!({ "port": 5000, "shortcut": "Ctrl+Alt+K" }));
        // Nothing else is left in the folder (the temporary file was renamed over the old one).
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // A missing file is created.
        let fresh = scratch("fresh").join("config.json");
        save_shortcut(&fresh, "F5").unwrap();
        assert_eq!(parse_config(dir.clone(), std::fs::read_to_string(&fresh).ok().as_deref(), env_of(&[])).shortcut, "F5");
    }

    #[test]
    fn saves_the_memory_mode_privately_in_place() {
        let dir = scratch("memory");
        let file = dir.join("config.json");
        std::fs::write(&file, r#"{ "port": 5000, "shortcut": "Alt+Space" }"#).unwrap();
        save_memory(&file, MemoryMode::Private).unwrap();
        let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(json, serde_json::json!({ "port": 5000, "shortcut": "Alt+Space", "memory": "private" }));
        // Nothing else is left in the folder (the temporary file was renamed over the old one).
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // The file the app wrote reads back as the private mode, with the other keys kept.
        let config = parse_config(dir.clone(), std::fs::read_to_string(&file).ok().as_deref(), env_of(&[]));
        assert_eq!(config.memory, Ok(MemoryMode::Private));
        assert_eq!(config.shortcut, "Alt+Space");
        // A missing file is created with just the key.
        let fresh = scratch("memory-fresh").join("config.json");
        save_memory(&fresh, MemoryMode::Private).unwrap();
        let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&fresh).unwrap()).unwrap();
        assert_eq!(json, serde_json::json!({ "memory": "private" }));
    }

    #[test]
    fn a_bad_file_is_reported_and_left_untouched() {
        let dir = scratch("bad");
        let file = dir.join("config.json");
        std::fs::write(&file, "{ not json").unwrap();
        assert_eq!(save_shortcut(&file, "F5"), Err(INVALID_CONFIG.to_string()));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ not json");
        // A folder where the file should be cannot be read as one.
        let unreadable = scratch("unreadable").join("config.json");
        std::fs::create_dir_all(&unreadable).unwrap();
        let error = save_shortcut(&unreadable, "F5").unwrap_err();
        assert!(error.starts_with("Gentle Dot cannot read config.json"), "{error}");
        assert!(unreadable.is_dir());
    }

    #[test]
    fn continuous_voice_parses_defaults_and_overrides() {
        let defaults = parse_config(dir(), None, env_of(&[]));
        assert!(!defaults.continuous_voice);
        assert_eq!(defaults.continuous_silence_ms, DEFAULT_CONTINUOUS_SILENCE_MS);
        assert_eq!(defaults.continuous_idle_ms, DEFAULT_CONTINUOUS_IDLE_MS);
        let overrides = parse_config(
            dir(),
            Some(r#"{ "continuous_voice": true, "continuous_silence_ms": 1200, "continuous_idle_ms": 45000 }"#),
            env_of(&[]),
        );
        assert!(overrides.continuous_voice);
        assert_eq!(overrides.continuous_silence_ms, 1200);
        assert_eq!(overrides.continuous_idle_ms, 45000);
    }

    #[test]
    fn invalid_continuous_voice_values_fall_back_to_the_defaults() {
        for file in [
            r#"{ "continuous_voice": "yes", "continuous_silence_ms": "700", "continuous_idle_ms": null }"#,
            r#"{ "continuous_silence_ms": 100, "continuous_idle_ms": 1000 }"#,
            r#"{ "continuous_silence_ms": 9000, "continuous_idle_ms": 999999 }"#,
        ] {
            let config = parse_config(dir(), Some(file), env_of(&[]));
            assert!(!config.continuous_voice, "{file}");
            assert_eq!(config.continuous_silence_ms, DEFAULT_CONTINUOUS_SILENCE_MS, "{file}");
            assert_eq!(config.continuous_idle_ms, DEFAULT_CONTINUOUS_IDLE_MS, "{file}");
        }
    }

    #[test]
    fn continuous_voice_setting_survives_a_save_and_reload() {
        let text = with_continuous(Some(r#"{ "port": 5000, "wake_word": true }"#), true, 900, 30000).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["port"], 5000);
        assert_eq!(json["wake_word"], true, "the other keys stay");
        let config = parse_config(dir(), Some(&text), env_of(&[]));
        assert!(config.continuous_voice);
        assert_eq!(config.continuous_silence_ms, 900);
        assert_eq!(config.continuous_idle_ms, 30000);

        let dir = scratch("continuous");
        let file = dir.join("config.json");
        std::fs::write(&file, r#"{ "port": 5000 }"#).unwrap();
        save_continuous(&file, true, 1100, 15000).unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        let config = parse_config(dir, Some(&saved), env_of(&[]));
        assert!(config.continuous_voice);
        assert_eq!(config.continuous_silence_ms, 1100);
        assert_eq!(config.continuous_idle_ms, 15000);
        assert_eq!(config.port, 5000, "every other key is kept");
    }

    #[test]
    fn continuous_speak_defaults_false_and_parses_true() {
        let defaults = parse_config(dir(), None, env_of(&[]));
        assert!(!defaults.continuous_speak);
        let missing = parse_config(dir(), Some(r#"{ "continuous_voice": true }"#), env_of(&[]));
        assert!(!missing.continuous_speak, "a missing key keeps continuous voice silent");
        let off = parse_config(dir(), Some(r#"{ "continuous_speak": false }"#), env_of(&[]));
        assert!(!off.continuous_speak);
        let on = parse_config(dir(), Some(r#"{ "continuous_speak": true }"#), env_of(&[]));
        assert!(on.continuous_speak);
        // Anything that is not a JSON boolean is no choice at all: the silent default wins.
        for file in [
            r#"{ "continuous_speak": "no" }"#,
            r#"{ "continuous_speak": 0 }"#,
            r#"{ "continuous_speak": null }"#,
            r#"{ "continuous_speak": [] }"#,
        ] {
            assert!(!parse_config(dir(), Some(file), env_of(&[])).continuous_speak, "{file}");
        }
    }

    #[test]
    fn continuous_speak_survives_a_save_and_reload() {
        let text = with_continuous_speak(Some(r#"{ "port": 5000, "continuous_voice": true }"#), true).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["continuous_speak"], serde_json::json!(true));
        assert_eq!(json["port"], 5000, "the other keys stay");
        assert_eq!(json["continuous_voice"], true);
        assert!(parse_config(dir(), Some(&text), env_of(&[])).continuous_speak);

        let dir = scratch("continuous-speak");
        let file = dir.join("config.json");
        std::fs::write(&file, r#"{ "port": 5000 }"#).unwrap();
        save_continuous_speak(&file, true).unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        let config = parse_config(dir.clone(), Some(&saved), env_of(&[]));
        assert!(config.continuous_speak);
        assert_eq!(config.port, 5000, "every other key is kept");
        save_continuous_speak(&file, false).unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(!parse_config(dir, Some(&saved), env_of(&[])).continuous_speak);
    }

    #[test]
    fn connection_info_builds_ws_and_web_urls() {
        let info = connection_info(4317, "abc_-9");
        assert_eq!(info.url, "ws://127.0.0.1:4317/ws");
        assert_eq!(info.token, "abc_-9");
        assert_eq!(info.web_url, "http://127.0.0.1:4317/#token=abc_-9");
        let json = serde_json::to_value(&info).unwrap();
        assert_eq!(json["webUrl"], "http://127.0.0.1:4317/#token=abc_-9");
    }
}
