//! The voice state machine: one recording at a time, between a `Microphone` and a `Recognizer`.
//!
//! Idle → Starting (permissions, locale, recognition, the capture) → Recording → Stopping → Idle.
//! Cancel works in every state. Platform callbacks arrive on arbitrary threads through a
//! `Sink` bound to one recording, so results from an earlier recording are ignored. No
//! platform call or event is made while the state lock is held.
//!
//! One capture serves the whole machine (T9): it is opened when the microphone is first needed and
//! kept until the switch goes off or the device changes. A note and the wake word's listener (`arm`,
//! S2) are sinks it is pointed at, so nothing opens the device per note — measured as a mute capture
//! 16 times out of 18 on this machine. A note the wake word starts ends itself by energy
//! (`start_woken`, S6).

use super::wake::WakeWord;
use super::{audio, locale, AudioSink, Authorization, Events, Listener, Microphone, NativeAudio, Recognition, Recognizer, SessionEvent, SinkSlot, Stream, Transcript};
use super::{VoiceError, VoiceEvent, VoiceStatus};
use crate::computer::Clock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

/// About 15 levels a second.
pub const LEVEL_INTERVAL_MS: u64 = 1_000 / 15;
/// How long `stop` waits for the final transcript before using the latest partial.
pub const FINAL_TIMEOUT: Duration = Duration::from_secs(3);
/// How long a capture may deliver nothing before `arm` or `begin` replace it: the engine the app
/// keeps runs from the first note until the switch goes off, and one that stopped delivering lost
/// the device (a route change that stopped it, a Bluetooth input that slept). The tap delivers
/// about fifty buffers a second, so this is two orders of magnitude of slack, and far below the
/// supervisor's own tolerance, so recovery still has room to act.
pub const CAPTURE_DEAD_MS: u64 = 1_000;

/// Nothing quieter than this counts as speech, whatever the room claims (-50 dBFS): the floor
/// measured in a quiet room sits at rms 0.003, twenty times below ordinary speech.
pub const SPEECH_MIN_RMS: f32 = 0.01;
/// Speech has to stand this far above the room's own floor. One measurement of this machine's
/// room, 867 chunks of 30 ms taken while nothing but background was happening: median 0.003,
/// speech from 0.028 up. A fixed threshold between the two kept the note open whenever a fan, an
/// air conditioner or a keyboard was louder than that line, because their noise counted as
/// speech and the silence never started. Judging the room instead of a constant fixes that.
const SPEECH_OVER_FLOOR: f32 = 3.0;
/// The room's floor follows quiet audio down at once (quiet audio *is* the room) and creeps up
/// while it is louder, so one loud sentence does not redefine the room.
const FLOOR_RISE: f32 = 1.002;
/// A floor above this is a room too noisy to speak in, not a signal: nothing else would ever be
/// speech again.
const FLOOR_MAX: f32 = 0.03;
/// Silence that ends a wake-word note, counted only after the speaker has been heard.
pub const SILENCE_MS: u64 = 1_500;
/// Speech a wake-word note needs before silence can end it, so a pause right after the wake word
/// does not cut the sentence.
pub const MIN_SPEECH_MS: u64 = 1_000;
/// A note that never heard a word ends here instead of running to the cap: with a noisy room the
/// old rule could keep the microphone open for a full minute after the phrase alone.
pub const NO_SPEECH_MS: u64 = 4_000;
/// The hard cap on a wake-word note, the same one the panel's own recordings get.
pub const MAX_RECORDING_MS: u64 = 60_000;

/// What an armed listener reports (S30.7), on a thread of its own.
#[derive(Debug, Clone, PartialEq)]
pub enum ListenEvent {
    Detected(super::wake::Detection),
    /// A wake-word note heard `SILENCE_MS` of silence after speech, or reached the hard cap (S6).
    Silent,
}

/// Where the wake word's findings go; called from any thread, never from the audio thread.
pub type ListenEvents = Arc<dyn Fn(ListenEvent) + Send + Sync>;

#[derive(Clone)]
pub struct Voice {
    inner: Arc<Inner>,
    final_timeout: Duration,
}

struct Inner {
    microphone: Arc<dyn Microphone>,
    recognizer: Arc<dyn Recognizer>,
    clock: Arc<dyn Clock>,
    state: Mutex<State>,
    changed: Condvar,
    /// Ids the listener's audio is checked against, so audio from a closed listener is ignored.
    next_listen: AtomicU64,
    /// The one capture, opened when the microphone is first needed and kept across notes until the
    /// switch goes off or the device changes (T9). It belongs to the machine, not to a state, so no
    /// transition can drop it: opening one per note produced a mute capture 16 times out of 18.
    capture: Mutex<Option<Capture>>,
    /// How long a capture may deliver nothing before it is replaced, shortened so a test does not
    /// wait a second.
    capture_dead_ms: AtomicU64,
    /// Allocates ids for continuous session turns, so late results from an earlier turn are
    /// ignored when the next one starts (S3).
    next_turn: AtomicU64,
    /// The final-transcript timeout, shared with the session finalize worker.
    final_timeout_ms: AtomicU64,
}

/// The microphone the machine owns: one engine, its tap, and the count of buffers it delivered.
struct Capture {
    stream: Box<dyn Stream>,
    /// The device it was opened for (`None` is the system default input): asking for another one
    /// replaces it.
    device: Option<String>,
    /// The engine's buffer count when it was last read, and when it last moved.
    frames: u64,
    moved_ms: u64,
}

impl Capture {
    /// The engine's buffer count, remembering when it last moved. Every reader goes through here,
    /// so the clock is touched once per observation and not on the audio thread.
    fn frames_now(&mut self) -> u64 {
        let frames = self.stream.frames();
        if frames > self.frames {
            self.frames = frames;
            self.moved_ms = millis();
        }
        frames
    }

    /// Whether it is still the capture to use: the device asked for, and still delivering.
    fn usable(&self, device: Option<&str>, dead_ms: u64) -> bool {
        self.device.as_deref() == device && millis().saturating_sub(self.moved_ms) <= dead_ms
    }
}

enum State {
    /// Nothing is recording. `armed` is the wake word's listener, when one is waiting.
    Idle { next: u64, armed: Option<Armed> },
    Starting { recording: u64, cancelled: bool, failure: Option<String> },
    Recording(Session),
    Stopping(Session),
    /// A continuous session is opening (permissions, locale, first recognition, the capture).
    SessionStarting { turn: u64, cancelled: bool, failure: Option<String> },
    /// A continuous session owns the one capture and cycles Listening -> Waiting (S3, S6).
    Session(ContinuousSession),
}

struct ContinuousSession {
    next_note: u64,
    events: Events,
    locale: String,
    device: Option<String>,
    silence_ms: u64,
    idle_ms: u64,
    phase: Phase,
}

enum Phase {
    Listening(Turn),
    Finalizing(Finishing),
    StartingListen { turn: u64 },
    Waiting,
}

struct Turn {
    sink_id: u64,
    feed: Arc<Mutex<Feed>>,
    transcript: String,
    last_level_ms: Option<u64>,
    peak: f32,
    vad: ContinuousVad,
}

struct Finishing {
    sink_id: u64,
    feed: Arc<Mutex<Feed>>,
    transcript: String,
    final_text: Option<String>,
}

enum VadAction {
    None,
    EndTurn,
    Idle,
}

/// Energy VAD for continuous turns (S4, S8): any speech followed by `silence_ms` of silence ends
/// the turn; `idle_ms` without ever hearing speech closes the session.
struct ContinuousVad {
    speech_detected: bool,
    silence_ms: u64,
    heard_ms: u64,
    floor: f32,
}

impl ContinuousVad {
    fn new() -> Self {
        ContinuousVad { speech_detected: false, silence_ms: 0, heard_ms: 0, floor: SPEECH_MIN_RMS }
    }

    fn accept(&mut self, samples: &[f32], silence_ms: u64, idle_ms: u64) -> VadAction {
        let chunk_ms = samples.len() as u64 * 1_000 / u64::from(audio::SAMPLE_RATE);
        self.heard_ms += chunk_ms;
        let rms = audio::rms(samples);
        if rms < self.floor {
            self.floor = rms.max(1e-6);
        } else {
            self.floor = (self.floor * FLOOR_RISE).min(FLOOR_MAX);
        }
        let speech = rms >= (self.floor * SPEECH_OVER_FLOOR).max(SPEECH_MIN_RMS);
        if speech {
            self.speech_detected = true;
            self.silence_ms = 0;
        } else {
            self.silence_ms += chunk_ms;
        }
        if self.speech_detected && self.silence_ms >= silence_ms {
            return VadAction::EndTurn;
        }
        if !self.speech_detected && self.heard_ms >= idle_ms {
            return VadAction::Idle;
        }
        VadAction::None
    }
}

enum SessionEffect {
    Push { feed: Arc<Mutex<Feed>>, level: Option<(Events, VoiceEvent)> },
    Finalize { feed: Arc<Mutex<Feed>>, level: Option<(Events, VoiceEvent)> },
    Idle { session: ContinuousSession, level: Option<(Events, VoiceEvent)> },
}

/// Waiting for the wake word on the machine's capture, so the detector reads the microphone the app
/// already has instead of opening one of its own (S2, T9).
struct Armed {
    id: u64,
    /// Set once the capture delivers to the listener: an arm still opening is not listening yet.
    attached: bool,
    /// Reset when the listener is disarmed, so the next note never starts with old audio in it.
    wake: Arc<dyn WakeWord>,
}

struct Session {
    recording: u64,
    events: Events,
    feed: Arc<Mutex<Feed>>,
    transcript: String,
    final_text: Option<String>,
    last_level_ms: Option<u64>,
    /// The loudest chunk since the last level.
    peak: f32,
    /// Set only for the note the wake word started (S6): it ends itself, and says so here.
    woken: Option<Woken>,
}

/// A note the wake word started: it reports its own end, and the machine cuts it by energy.
struct Woken {
    listen: ListenEvents,
    stop: AutoStop,
}

/// Energy over the same stream (S6): speech and silence, in milliseconds of audio heard.
struct AutoStop {
    speech_ms: u64,
    silence_ms: u64,
    heard_ms: u64,
    /// The room's own level, learned while the note runs.
    floor: f32,
    fired: bool,
}

impl AutoStop {
    fn new() -> Self {
        AutoStop { speech_ms: 0, silence_ms: 0, heard_ms: 0, floor: SPEECH_MIN_RMS, fired: false }
    }

    /// Counts one chunk and answers whether the note is over, once and only once.
    fn accept(&mut self, samples: &[f32]) -> bool {
        let chunk_ms = samples.len() as u64 * 1_000 / u64::from(audio::SAMPLE_RATE);
        self.heard_ms += chunk_ms;
        let rms = audio::rms(samples);
        if rms < self.floor {
            self.floor = rms.max(1e-6);
        } else {
            self.floor = (self.floor * FLOOR_RISE).min(FLOOR_MAX);
        }
        let speech = rms >= (self.floor * SPEECH_OVER_FLOOR).max(SPEECH_MIN_RMS);
        if speech {
            self.speech_ms += chunk_ms;
            self.silence_ms = 0;
        } else {
            self.silence_ms += chunk_ms;
        }
        // A pause after less than a second of speech is a pause, not a sentence: it gets the
        // no-speech wait instead of hanging until the cap.
        let due = self.heard_ms >= MAX_RECORDING_MS
            || (self.speech_ms >= MIN_SPEECH_MS && self.silence_ms >= SILENCE_MS)
            || (self.speech_ms < MIN_SPEECH_MS && self.silence_ms >= NO_SPEECH_MS);
        if due && !self.fired {
            self.fired = true;
            return true;
        }
        false
    }
}

/// The recognition, closed once finished or cancelled so no audio follows `finish`.
struct Feed {
    recognition: Box<dyn Recognition>,
    open: bool,
}

impl Feed {
    /// The device's own buffer when the recognition takes it, else the 16 kHz stream.
    fn push(&mut self, samples: &[f32], native: Option<&NativeAudio>) {
        if !self.open {
            return;
        }
        match native {
            Some(native) if self.recognition.wants_native() => self.recognition.feed_native(native),
            _ if !samples.is_empty() => self.recognition.feed(samples),
            _ => {}
        }
    }

    fn finish(&mut self) {
        if self.open {
            self.open = false;
            self.recognition.finish();
        }
    }

    fn cancel(&mut self) {
        self.open = false;
        self.recognition.cancel();
    }
}

impl State {
    fn recording(&self) -> Option<u64> {
        match self {
            State::Idle { .. } | State::SessionStarting { .. } | State::Session(_) => None,
            State::Starting { recording, .. } => Some(*recording),
            State::Recording(session) | State::Stopping(session) => Some(session.recording),
        }
    }

    fn idle(&self) -> State {
        // Nothing is recording, and the listener that made room for the recording stays disarmed:
        // whoever wants it back arms it again (the app, once the note is delivered).
        State::Idle { next: self.recording().map_or(0, |n| n + 1), armed: None }
    }
}

/// Points the one capture at `sink`, or at nothing, keeping the engine open (T9). Cheap on purpose:
/// the platform only writes a slot the tap reads per buffer, so this is safe to call while the
/// state lock is held, which is what keeps a swap ordered with the transition that caused it.
fn select(inner: &Inner, sink: Option<AudioSink>) {
    let mut capture = lock(&inner.capture);
    if let Some(capture) = capture.as_mut() {
        capture.frames_now();
        capture.stream.select(sink);
    }
}

/// Tears a session down outside the state lock: the capture stops delivering to it and the
/// recognition is cancelled. The capture itself stays open (T9).
fn discard(inner: &Inner, session: Session) {
    select(inner, None);
    lock(&session.feed).cancel();
}

/// Whether the listener `id` is still the one waiting: an id the machine dropped hears nothing.
fn armed(inner: &Inner, id: u64) -> bool {
    matches!(&*lock(&inner.state), State::Idle { armed: Some(armed), .. } if armed.id == id && armed.attached)
}

/// Milliseconds since the epoch, for the detector's audio clock.
fn millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn authorize(
    current: Authorization,
    request: impl FnOnce() -> Authorization,
    denied: VoiceError,
    restricted: VoiceError,
) -> Result<(), VoiceError> {
    let answer = if current == Authorization::NotDetermined { request() } else { current };
    match answer {
        Authorization::Authorized => Ok(()),
        Authorization::Restricted => Err(restricted),
        Authorization::Denied | Authorization::NotDetermined => Err(denied),
    }
}

/// The reason a permission blocks voice input, without prompting.
fn blocked(current: Authorization, denied: VoiceError, restricted: VoiceError) -> Option<VoiceError> {
    match current {
        Authorization::Denied => Some(denied),
        Authorization::Restricted => Some(restricted),
        Authorization::NotDetermined | Authorization::Authorized => None,
    }
}

impl Voice {
    pub fn new(microphone: Arc<dyn Microphone>, recognizer: Arc<dyn Recognizer>, clock: Arc<dyn Clock>) -> Self {
        let inner = Inner {
            microphone,
            recognizer,
            clock,
            state: Mutex::new(State::Idle { next: 0, armed: None }),
            changed: Condvar::new(),
            next_listen: AtomicU64::new(0),
            capture: Mutex::new(None),
            capture_dead_ms: AtomicU64::new(CAPTURE_DEAD_MS),
            next_turn: AtomicU64::new(0),
            final_timeout_ms: AtomicU64::new(FINAL_TIMEOUT.as_millis() as u64),
        };
        Voice { inner: Arc::new(inner), final_timeout: FINAL_TIMEOUT }
    }

    /// Waits for the wake word on the machine's own capture (S2), reporting through `events`.
    /// Only while idle: a recording owns the audio, and a second listener would answer `Busy`.
    pub fn arm(&self, device: Option<&str>, wake: Arc<dyn WakeWord>, events: ListenEvents) -> Result<(), VoiceError> {
        let id = self.inner.next_listen.fetch_add(1, Ordering::SeqCst);
        {
            let mut state = lock(&self.inner.state);
            let State::Idle { armed, .. } = &mut *state else { return Err(VoiceError::Busy) };
            if armed.is_some() {
                return Err(VoiceError::Busy);
            }
            *armed = Some(Armed { id, attached: false, wake: wake.clone() });
        }
        if let Err(error) = self.ensure_capture(device) {
            let mut state = lock(&self.inner.state);
            if matches!(&*state, State::Idle { armed: Some(armed), .. } if armed.id == id) {
                let idle = state.idle();
                *state = idle;
            }
            return Err(error);
        }
        // The capture is already open and only who it delivers to changes (T9). The check and the
        // swap share the state lock, so a note that started while the device opened keeps the audio.
        let mut state = lock(&self.inner.state);
        match &mut *state {
            State::Idle { armed: Some(armed), .. } if armed.id == id => armed.attached = true,
            // Disarmed or taken over while the capture was opening: the recording keeps the audio,
            // and the listener self-filters by id if a buffer still reaches it.
            _ => return Err(VoiceError::Cancelled),
        }
        select(&self.inner, Some(AudioSink::Listener(self.listener(id, wake, events))));
        Ok(())
    }

    /// Stops waiting for the wake word; harmless when it is not listening. The capture stays open:
    /// whoever wants it next points it at itself (T9).
    pub fn disarm(&self) {
        let Some(armed) = self.take_armed() else { return };
        armed.wake.reset();
        select(&self.inner, None);
    }

    /// Whether the detector is really listening right now (S1, S6): the app logs a resume only when
    /// the capture delivers to it, not when the call merely returned.
    pub fn listening(&self) -> bool {
        matches!(&*lock(&self.inner.state), State::Idle { armed: Some(armed), .. } if armed.attached)
    }

    /// Takes the listener out of the idle state so its detector can be reset outside the lock.
    fn take_armed(&self) -> Option<Armed> {
        let mut state = lock(&self.inner.state);
        let State::Idle { armed, .. } = &mut *state else { return None };
        armed.take()
    }

    /// The one capture, opened when it is missing, when the device changed, or when it stopped
    /// delivering (T9). Runs off the audio thread, with no state lock held; the capture lock is held
    /// across the open so two callers can never open the device twice.
    fn ensure_capture(&self, device: Option<&str>) -> Result<(), VoiceError> {
        let dead_ms = self.inner.capture_dead_ms.load(Ordering::SeqCst);
        // Decided and detached under the lock, but neither closing the old engine nor starting the
        // new one happens there: starting an engine can take seconds, and a lock held across it
        // would stall every swap and the supervisor with them.
        let (replace, stale) = {
            let mut capture = lock(&self.inner.capture);
            let replace = match capture.as_mut() {
                Some(current) => {
                    current.frames_now();
                    !current.usable(device, dead_ms)
                }
                None => true,
            };
            (replace, if replace { capture.take() } else { None })
        };
        if let Some(mut stale) = stale {
            stale.stream.close();
        }
        if !replace {
            return Ok(());
        }
        let opened = self.inner.microphone.open(device, SinkSlot::default());
        let mut capture = lock(&self.inner.capture);
        // Two callers can both find no capture and both open one; the loser is dropped here, and
        // `MacStream`'s own `drop` closes the engine it opened.
        *capture = match opened {
            Ok(stream) => Some(Capture { stream, device: device.map(str::to_string), frames: 0, moved_ms: millis() }),
            Err(error) => return Err(error),
        };
        Ok(())
    }

    /// The detector's end of the capture: it runs on the audio thread, so it only matches, and
    /// the handler gets its own thread (`ListenEvent` is never fired from the audio thread).
    fn listener(&self, id: u64, wake: Arc<dyn WakeWord>, events: ListenEvents) -> Listener {
        let inner = Arc::downgrade(&self.inner);
        Arc::new(move |samples: &[f32]| {
            let Some(inner) = inner.upgrade() else { return };
            // Outside the lock: matching must never wait for a command, and a command must never
            // wait for the detector.
            if !armed(&inner, id) {
                return;
            }
            let Some(detection) = wake.accept(samples) else { return };
            if !armed(&inner, id) {
                return;
            }
            let events = events.clone();
            // The handler starts a note, which can prompt for a permission: never here.
            std::thread::spawn(move || events(ListenEvent::Detected(detection)));
        })
    }

    pub fn with_final_timeout(mut self, timeout: Duration) -> Self {
        self.final_timeout = timeout;
        self.inner.final_timeout_ms.store(timeout.as_millis() as u64, Ordering::SeqCst);
        self
    }

    /// Whether an engine is selected and can run at all, apart from permissions (S5, S7).
    pub fn engine_available(&self) -> Result<(), VoiceError> {
        self.inner.recognizer.engine_available()
    }

    /// How many buffers the one capture has delivered since it opened, whoever its sink is (T9): the
    /// only measure of "the microphone is really capturing" that exists between notes too, and the
    /// one the supervisor compares with the value it saw when the note or the detector started.
    pub fn frames_seen(&self) -> u64 {
        let mut capture = lock(&self.inner.capture);
        capture.as_mut().map_or(0, Capture::frames_now)
    }

    /// How long a capture may deliver nothing before `arm` replaces it, shortened so a test does not
    /// wait a second (T9).
    pub fn set_capture_tolerance(&self, tolerance: Duration) {
        self.inner.capture_dead_ms.store(tolerance.as_millis() as u64, Ordering::SeqCst);
    }

    /// Closes the microphone: the switch went off, the device has to change, or the capture has
    /// delivered nothing for the whole chain. The only place a live capture is closed (T9).
    pub fn shutdown(&self) {
        self.disarm();
        // A note in flight goes with it: a capture that disappears under a note would never end it,
        // because nothing watches a note while the switch is off.
        let _ = self.cancel();
        let capture = lock(&self.inner.capture).take();
        if let Some(mut capture) = capture {
            capture.stream.close();
        }
    }

    /// Whether a start is in flight and has not become a recording yet: on a flaky input (a
    /// Bluetooth headset that sleeps) the capture can open and never finish starting, and the
    /// machine would otherwise look idle while it holds the microphone.
    pub fn starting(&self) -> bool {
        matches!(&*lock(&self.inner.state), State::Starting { .. })
    }

    /// Whether the microphone is held at all: recording, stopping, starting, or a continuous
    /// session. `arm` refuses anything but idle, and an arm that answers Busy is not a device
    /// problem.
    pub fn busy(&self) -> bool {
        self.recording() || self.starting() || self.session_active()
    }

    pub fn recording(&self) -> bool {
        matches!(&*lock(&self.inner.state), State::Recording(_) | State::Stopping(_))
    }

    /// Whether a continuous session is active or opening (S3).
    pub fn session_active(&self) -> bool {
        matches!(&*lock(&self.inner.state), State::Session(_) | State::SessionStarting { .. })
    }

    /// Whether a continuous session is in its Waiting phase (the assistant is speaking, S6).
    pub fn session_waiting(&self) -> bool {
        matches!(&*lock(&self.inner.state), State::Session(session) if matches!(session.phase, Phase::Waiting))
    }

    /// Whether voice input can work, without prompting: a permission the user denied, or no
    /// recognizer for the user's locale, makes it unavailable. Unasked permissions are asked
    /// on the first `start`.
    pub fn status(&self) -> VoiceStatus {
        let (recognizer, microphone) = (&self.inner.recognizer, &self.inner.microphone);
        let reason = recognizer
            .availability()
            .err()
            .or_else(|| blocked(recognizer.authorization(), VoiceError::SpeechDenied, VoiceError::SpeechRestricted))
            .or_else(|| blocked(microphone.authorization(), VoiceError::MicrophoneDenied, VoiceError::MicrophoneRestricted))
            .or_else(|| locale::resolve(None, &recognizer.current_locale(), &recognizer.supported_locales()).err());
        match reason {
            Some(reason) => VoiceStatus::unavailable(reason.to_string()),
            None => VoiceStatus::available(),
        }
    }

    /// Starts recording, prompting for permissions first when they were never asked. Blocks
    /// while a prompt is open, so it runs off the main thread. `events` reach the caller. The
    /// wake word's listener is dropped first: two captures never overlap (S2).
    pub fn start(&self, requested: Option<&str>, device: Option<&str>, events: Events) -> Result<(), VoiceError> {
        self.begin(requested, device, events, None)
    }

    /// Starts the note the wake word asked for (S3): the same path as the panel's button, plus
    /// the automatic stop, which reports through `listen` (S6).
    pub fn start_woken(&self, requested: Option<&str>, device: Option<&str>, events: Events, listen: ListenEvents) -> Result<(), VoiceError> {
        self.begin(requested, device, events, Some(Woken { listen, stop: AutoStop::new() }))
    }

    /// Opens a continuous session on the machine's one capture (S3, S4, S6): Listening starts
    /// immediately, and the session cycles through Waiting until `session_listen` or `stop_session`.
    pub fn start_session(
        &self,
        requested: Option<&str>,
        device: Option<&str>,
        silence_ms: u64,
        idle_ms: u64,
        events: Events,
    ) -> Result<(), VoiceError> {
        // The detector gives the audio to the session by pointing the one capture at it (T9).
        self.disarm();
        let (next_note, turn) = {
            let mut state = lock(&self.inner.state);
            let State::Idle { next, .. } = &mut *state else { return Err(VoiceError::Busy) };
            let next_note = *next;
            let turn = self.inner.next_turn.fetch_add(1, Ordering::SeqCst);
            *state = State::SessionStarting { turn, cancelled: false, failure: None };
            (next_note, turn)
        };
        let sink = Sink { inner: Arc::downgrade(&self.inner), recording: turn };
        let begun = self.prepare(requested, turn).and_then(|locale| {
            let mut recognition = self.inner.recognizer.begin(&locale, sink.clone())?;
            match self.ensure_capture(device) {
                Ok(()) => Ok((locale, recognition)),
                Err(error) => {
                    recognition.cancel();
                    Err(error)
                }
            }
        });
        let mut state = lock(&self.inner.state);
        let State::SessionStarting { cancelled, failure, .. } =
            std::mem::replace(&mut *state, State::Idle { next: next_note, armed: None })
        else {
            unreachable!("only start_session leaves SessionStarting");
        };
        let (locale, recognition) = match begun {
            Ok(begun) if !cancelled && failure.is_none() => begun,
            Ok((_, mut recognition)) => {
                recognition.cancel();
                let error = if cancelled { VoiceError::Cancelled } else { VoiceError::Failed(failure.unwrap_or_default()) };
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        let feed = Arc::new(Mutex::new(Feed { recognition, open: true }));
        let session = ContinuousSession {
            next_note,
            events: events.clone(),
            locale,
            device: device.map(str::to_string),
            silence_ms,
            idle_ms,
            phase: Phase::Listening(Turn {
                sink_id: turn,
                feed,
                transcript: String::new(),
                last_level_ms: None,
                peak: 0.0,
                vad: ContinuousVad::new(),
            }),
        };
        select(&self.inner, Some(AudioSink::Recording(sink)));
        *state = State::Session(session);
        drop(state);
        events(VoiceEvent::Session(SessionEvent::listening()));
        Ok(())
    }

    /// After a reply finished speaking (S3, S6): starts a fresh recognition on the same capture
    /// and goes back to Listening.
    pub fn session_listen(&self) -> Result<(), VoiceError> {
        let (turn_id, locale, device) = {
            let mut state = lock(&self.inner.state);
            let State::Session(session) = &mut *state else {
                return Err(VoiceError::Failed("Continuous voice mode is not active.".into()));
            };
            if !matches!(session.phase, Phase::Waiting) {
                return Err(VoiceError::Failed("Continuous voice mode is not waiting for the next turn.".into()));
            }
            let turn = self.inner.next_turn.fetch_add(1, Ordering::SeqCst);
            session.phase = Phase::StartingListen { turn };
            (turn, session.locale.clone(), session.device.clone())
        };
        let sink = Sink { inner: Arc::downgrade(&self.inner), recording: turn_id };
        let begun = self.ensure_capture(device.as_deref()).and_then(|()| self.inner.recognizer.begin(&locale, sink.clone()));
        let (result, events) = {
            let mut state = lock(&self.inner.state);
            match (&mut *state, begun) {
                (State::Session(session), Ok(recognition))
                    if matches!(session.phase, Phase::StartingListen { turn } if turn == turn_id) =>
                {
                    let feed = Arc::new(Mutex::new(Feed { recognition, open: true }));
                    session.phase = Phase::Listening(Turn {
                        sink_id: turn_id,
                        feed,
                        transcript: String::new(),
                        last_level_ms: None,
                        peak: 0.0,
                        vad: ContinuousVad::new(),
                    });
                    select(&self.inner, Some(AudioSink::Recording(sink)));
                    (Ok(()), Some(session.events.clone()))
                }
                (State::Session(session), Err(error))
                    if matches!(session.phase, Phase::StartingListen { turn } if turn == turn_id) =>
                {
                    session.phase = Phase::Waiting;
                    (Err(error), None)
                }
                (_, Ok(mut recognition)) => {
                    recognition.cancel();
                    (Err(VoiceError::Cancelled), None)
                }
                (_, Err(error)) => (Err(error), None),
            }
        };
        if let Some(events) = events {
            events(VoiceEvent::Session(SessionEvent::listening()));
        }
        result
    }

    /// Closes the active session immediately (S8): kills any in-flight recognition, detaches the
    /// capture and emits `voice://session` with `reason` ("user", "idle", "disabled", ...).
    pub fn stop_session(&self, reason: &str) -> Result<(), VoiceError> {
        let taken = {
            let mut state = lock(&self.inner.state);
            match &mut *state {
                State::SessionStarting { cancelled, .. } => {
                    *cancelled = true;
                    return Ok(());
                }
                State::Session(_) => {
                    let old = std::mem::replace(&mut *state, State::Idle { next: 0, armed: None });
                    let State::Session(session) = old else { unreachable!() };
                    *state = State::Idle { next: session.next_note, armed: None };
                    Some(session)
                }
                _ => None,
            }
        };
        if let Some(session) = taken {
            finish_close(&self.inner, session, reason);
        }
        Ok(())
    }

    fn begin(&self, requested: Option<&str>, device: Option<&str>, events: Events, woken: Option<Woken>) -> Result<(), VoiceError> {
        // The detector gives the audio to the note by pointing the one capture at it, not by
        // closing anything (T9).
        self.disarm();
        let recording = {
            let mut state = lock(&self.inner.state);
            let State::Idle { next, .. } = &mut *state else { return Err(VoiceError::Busy) };
            let recording = *next;
            *state = State::Starting { recording, cancelled: false, failure: None };
            recording
        };
        let sink = Sink { inner: Arc::downgrade(&self.inner), recording };
        let begun = self.prepare(requested, recording).and_then(|locale| {
            let mut recognition = self.inner.recognizer.begin(&locale, sink.clone())?;
            match self.ensure_capture(device) {
                Ok(()) => Ok(recognition),
                Err(error) => {
                    recognition.cancel();
                    Err(error)
                }
            }
        });
        let mut state = lock(&self.inner.state);
        let State::Starting { cancelled, failure, .. } = std::mem::replace(&mut *state, State::Idle { next: recording + 1, armed: None }) else {
            unreachable!("only start leaves Starting");
        };
        let recognition = begun?;
        let feed = Arc::new(Mutex::new(Feed { recognition, open: true }));
        let session = Session {
            recording,
            events,
            feed,
            transcript: String::new(),
            final_text: None,
            last_level_ms: None,
            peak: 0.0,
            woken,
        };
        let refused = if cancelled { Some(VoiceError::Cancelled) } else { failure.map(VoiceError::Failed) };
        if let Some(error) = refused {
            drop(state);
            discard(&self.inner, session);
            return Err(error);
        }
        // The note's audio starts here, on the capture the machine already has (T9).
        select(&self.inner, Some(AudioSink::Recording(sink)));
        *state = State::Recording(session);
        Ok(())
    }

    /// Availability and locale first (no point prompting without a recognizer), then Speech,
    /// then Microphone.
    fn prepare(&self, requested: Option<&str>, recording: u64) -> Result<String, VoiceError> {
        let (recognizer, microphone) = (&self.inner.recognizer, &self.inner.microphone);
        recognizer.availability()?;
        let locale = locale::resolve(requested, &recognizer.current_locale(), &recognizer.supported_locales())?;
        authorize(recognizer.authorization(), || recognizer.request_authorization(), VoiceError::SpeechDenied, VoiceError::SpeechRestricted)?;
        self.still_starting(recording)?;
        authorize(microphone.authorization(), || microphone.request_authorization(), VoiceError::MicrophoneDenied, VoiceError::MicrophoneRestricted)?;
        self.still_starting(recording)?;
        Ok(locale)
    }

    fn still_starting(&self, recording: u64) -> Result<(), VoiceError> {
        match &*lock(&self.inner.state) {
            State::Starting { recording: r, cancelled: false, .. } if *r == recording => Ok(()),
            State::SessionStarting { turn, cancelled: false, .. } if *turn == recording => Ok(()),
            _ => Err(VoiceError::Cancelled),
        }
    }

    /// Stops the microphone and resolves with the final transcript, or the latest partial when
    /// the recognizer does not answer within the timeout (the recognition's own, when it sets
    /// one, else the machine's). Blocks, so it runs off the main thread.
    pub fn stop(&self) -> Result<Transcript, VoiceError> {
        let (recording, feed) = {
            let mut state = lock(&self.inner.state);
            match std::mem::replace(&mut *state, State::Idle { next: 0, armed: None }) {
                State::Recording(session) => {
                    let taken = (session.recording, session.feed.clone());
                    *state = State::Stopping(session);
                    taken
                }
                State::Starting { recording, failure, .. } => {
                    // Stopping before the capture is up is a cancel with nothing said.
                    *state = State::Starting { recording, cancelled: true, failure };
                    return Ok(Transcript { text: String::new() });
                }
                other => {
                    let error = if matches!(other, State::Stopping(_)) { VoiceError::Stopping } else { VoiceError::NotRecording };
                    *state = other;
                    return Err(error);
                }
            }
        };
        // The note stops hearing the microphone; the engine stays open for the detector (T9).
        select(&self.inner, None);
        let timeout = {
            let mut feed = lock(&feed);
            feed.finish();
            feed.recognition.final_timeout().unwrap_or(self.final_timeout)
        };

        let deadline = Instant::now() + timeout;
        let mut state = lock(&self.inner.state);
        loop {
            let State::Stopping(session) = &*state else { return Err(VoiceError::Cancelled) };
            if session.recording != recording {
                return Err(VoiceError::Cancelled);
            }
            let now = Instant::now();
            if session.final_text.is_some() || now >= deadline {
                break;
            }
            state = self.inner.changed.wait_timeout(state, deadline - now).map(|(s, _)| s).unwrap_or_else(|p| p.into_inner().0);
        }
        let idle = state.idle();
        let State::Stopping(session) = std::mem::replace(&mut *state, idle) else { unreachable!() };
        drop(state);
        let answered = session.final_text.is_some();
        let text = session.final_text.unwrap_or(session.transcript).trim().to_string();
        if !answered {
            lock(&feed).cancel();
        }
        Ok(Transcript { text })
    }

    /// Stops and discards. Harmless when idle; during a permission prompt the start is aborted.
    pub fn cancel(&self) -> Result<(), VoiceError> {
        let mut state = lock(&self.inner.state);
        match &mut *state {
            State::Idle { .. } => Ok(()),
            State::Starting { cancelled, .. } | State::SessionStarting { cancelled, .. } => {
                *cancelled = true;
                Ok(())
            }
            State::Recording(_) | State::Stopping(_) => {
                let idle = state.idle();
                let (State::Recording(session) | State::Stopping(session)) = std::mem::replace(&mut *state, idle) else {
                    unreachable!()
                };
                drop(state);
                self.inner.changed.notify_all();
                discard(&self.inner, session);
                Ok(())
            }
            State::Session(_) => {
                let old = std::mem::replace(&mut *state, State::Idle { next: 0, armed: None });
                let State::Session(session) = old else { unreachable!() };
                *state = State::Idle { next: session.next_note, armed: None };
                drop(state);
                finish_close(&self.inner, session, "cancelled");
                Ok(())
            }
        }
    }
}

/// Closes a session outside the state lock: detaches the capture, cancels the recognition in
/// flight, wakes any finalize waiter and reports the close (S8).
fn finish_close(inner: &Inner, session: ContinuousSession, reason: &str) {
    select(inner, None);
    match &session.phase {
        Phase::Listening(turn) => lock(&turn.feed).cancel(),
        Phase::Finalizing(fin) => lock(&fin.feed).cancel(),
        Phase::StartingListen { .. } | Phase::Waiting => {}
    }
    inner.changed.notify_all();
    (session.events)(VoiceEvent::Session(SessionEvent::closed(reason)));
}

/// Finishes the turn's recognition off the audio thread, waits for its final text (or falls back
/// to the last partial on timeout), then moves the session to Waiting (S4, S6).
fn finalize_turn(inner: Arc<Inner>, sink_id: u64, feed: Arc<Mutex<Feed>>) {
    let timeout = {
        let mut feed_guard = lock(&feed);
        feed_guard.finish();
        feed_guard.recognition.final_timeout().unwrap_or_else(|| {
            Duration::from_millis(inner.final_timeout_ms.load(Ordering::SeqCst))
        })
    };
    let deadline = Instant::now() + timeout;
    let mut state = lock(&inner.state);
    loop {
        let State::Session(session) = &*state else { return };
        let Phase::Finalizing(fin) = &session.phase else { return };
        if fin.sink_id != sink_id {
            return;
        }
        if fin.final_text.is_some() {
            break;
        }
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        state = inner
            .changed
            .wait_timeout(state, deadline - now)
            .map(|(state, _)| state)
            .unwrap_or_else(|poisoned| poisoned.into_inner().0);
    }
    let (text, events, answered) = match &mut *state {
        State::Session(session) => match &mut session.phase {
            Phase::Finalizing(fin) if fin.sink_id == sink_id => {
                let answered = fin.final_text.is_some();
                let final_text = fin.final_text.as_deref().map(str::trim).filter(|text| !text.is_empty());
                let text = final_text.map(|text| text.to_string()).unwrap_or_else(|| fin.transcript.trim().to_string());
                session.phase = Phase::Waiting;
                (text, session.events.clone(), answered)
            }
            _ => return,
        },
        _ => return,
    };
    drop(state);
    if text.is_empty() {
        lock(&feed).cancel();
        let voice = Voice {
            inner: inner.clone(),
            final_timeout: Duration::from_millis(inner.final_timeout_ms.load(Ordering::SeqCst)),
        };
        let _ = voice.session_listen();
        return;
    }
    if !answered {
        lock(&feed).cancel();
    }
    events(VoiceEvent::Transcript(text));
    events(VoiceEvent::Session(SessionEvent::waiting()));
}

/// Runs the continuous VAD on one audio chunk and transitions the phase as needed.
fn session_capture(inner: &Arc<Inner>, state: &mut State, sink_id: u64, samples: &[f32]) -> Option<SessionEffect> {
    let State::Session(session) = state else { return None };
    let (action, level) = {
        let Phase::Listening(turn) = &mut session.phase else { return None };
        if turn.sink_id != sink_id {
            return None;
        }
        turn.peak = turn.peak.max(audio::rms(samples));
        let now = inner.clock.now_ms();
        let due = turn.last_level_ms.is_none_or(|last| now.saturating_sub(last) >= LEVEL_INTERVAL_MS);
        let level = due.then(|| {
            turn.last_level_ms = Some(now);
            let level = audio::level(std::mem::take(&mut turn.peak));
            (session.events.clone(), VoiceEvent::Level(level))
        });
        let action = turn.vad.accept(samples, session.silence_ms, session.idle_ms);
        (action, level)
    };
    match action {
        VadAction::None => {
            let Phase::Listening(turn) = &session.phase else { unreachable!() };
            Some(SessionEffect::Push { feed: turn.feed.clone(), level })
        }
        VadAction::EndTurn => {
            let phase = std::mem::replace(&mut session.phase, Phase::Waiting);
            let Phase::Listening(turn) = phase else { unreachable!() };
            let feed = turn.feed;
            session.phase = Phase::Finalizing(Finishing {
                sink_id: turn.sink_id,
                feed: feed.clone(),
                transcript: turn.transcript,
                final_text: None,
            });
            Some(SessionEffect::Finalize { feed, level })
        }
        VadAction::Idle => {
            let old = std::mem::replace(state, State::Idle { next: 0, armed: None });
            let State::Session(session) = old else { unreachable!() };
            let next = session.next_note;
            *state = State::Idle { next, armed: None };
            Some(SessionEffect::Idle { session, level })
        }
    }
}

/// The platform's way back into one recording: audio from the microphone, results and failures
/// from the recognizer. Cheap to clone; calls for an earlier recording are ignored.
#[derive(Clone)]
pub struct Sink {
    inner: Weak<Inner>,
    recording: u64,
}

impl Sink {
    /// A chunk of `audio::SAMPLE_RATE` mono PCM: fed to the recognizer, and metered.
    pub fn audio(&self, samples: &[f32]) {
        self.capture(samples, None);
    }

    /// The same, with the device's own buffer it came from: a recognition that wants it gets
    /// the buffer instead of the samples (S30.6); the meter still follows the samples, which
    /// may be empty while the resampler fills its first period.
    pub fn audio_native(&self, samples: &[f32], native: &NativeAudio) {
        self.capture(samples, Some(native));
    }

    fn capture(&self, samples: &[f32], native: Option<&NativeAudio>) {
        let Some(inner) = self.inner.upgrade() else { return };
        let mut level_event: Option<(Events, VoiceEvent)> = None;
        let mut feed_to_push: Option<Arc<Mutex<Feed>>> = None;
        let mut finalize_feed: Option<Arc<Mutex<Feed>>> = None;
        let mut silent: Option<ListenEvents> = None;
        let mut idle_session: Option<ContinuousSession> = None;
        {
            let mut state = lock(&inner.state);
            if matches!(&*state, State::Session(_)) {
                if let Some(effect) = session_capture(&inner, &mut state, self.recording, samples) {
                    match effect {
                        SessionEffect::Push { feed, level } => {
                            feed_to_push = Some(feed);
                            level_event = level;
                        }
                        SessionEffect::Finalize { feed, level } => {
                            finalize_feed = Some(feed);
                            level_event = level;
                        }
                        SessionEffect::Idle { session, level } => {
                            idle_session = Some(session);
                            level_event = level;
                        }
                    }
                }
            } else {
                let State::Recording(session) = &mut *state else { return };
                if session.recording != self.recording {
                    return;
                }
                session.peak = session.peak.max(audio::rms(samples));
                let now = inner.clock.now_ms();
                let due = session.last_level_ms.is_none_or(|last| now.saturating_sub(last) >= LEVEL_INTERVAL_MS);
                let level = due.then(|| {
                    session.last_level_ms = Some(now);
                    let level = audio::level(std::mem::take(&mut session.peak));
                    (session.events.clone(), VoiceEvent::Level(level))
                });
                // The automatic stop is only for the note the wake word started (S6).
                silent = session.woken.as_mut().and_then(|woken| woken.stop.accept(samples).then(|| woken.listen.clone()));
                level_event = level;
                feed_to_push = Some(session.feed.clone());
            }
        }
        if let Some((events, level)) = level_event {
            events(level);
        }
        if let Some(listen) = silent {
            // Stopping the note waits for the final transcript: never on the audio thread.
            std::thread::spawn(move || listen(ListenEvent::Silent));
        }
        if let Some(session) = idle_session {
            // Closing a session detaches the capture and re-arms the detector: never on the audio thread.
            let inner = inner.clone();
            std::thread::spawn(move || finish_close(&inner, session, "idle"));
            return;
        }
        if let Some(feed) = &feed_to_push {
            lock(feed).push(samples, native);
        }
        if let Some(feed) = finalize_feed {
            lock(&feed).push(samples, native);
            let sink_id = self.recording;
            std::thread::spawn(move || finalize_turn(inner, sink_id, feed));
        }
    }

    /// The text so far.
    pub fn partial(&self, text: &str) {
        let Some(inner) = self.inner.upgrade() else { return };
        let (events, event) = {
            let mut state = lock(&inner.state);
            match &mut *state {
                State::Session(session) => match &mut session.phase {
                    Phase::Listening(turn) if turn.sink_id == self.recording => {
                        turn.transcript = text.to_string();
                        (session.events.clone(), Some(VoiceEvent::Partial(text.to_string())))
                    }
                    Phase::Finalizing(fin) if fin.sink_id == self.recording => {
                        fin.transcript = text.to_string();
                        (session.events.clone(), None)
                    }
                    _ => return,
                },
                State::Recording(session) | State::Stopping(session) if session.recording == self.recording => {
                    session.transcript = text.to_string();
                    (session.events.clone(), Some(VoiceEvent::Partial(text.to_string())))
                }
                _ => return,
            }
        };
        inner.changed.notify_all();
        if let Some(event) = event {
            events(event);
        }
    }

    /// The final text: it resolves `stop`, or waits for it.
    pub fn finished(&self, text: &str) {
        let Some(inner) = self.inner.upgrade() else { return };
        {
            let mut state = lock(&inner.state);
            match &mut *state {
                State::Session(session) => match &mut session.phase {
                    Phase::Finalizing(fin) if fin.sink_id == self.recording => {
                        if !text.trim().is_empty() {
                            fin.transcript = text.to_string();
                        }
                        fin.final_text = Some(text.to_string());
                    }
                    _ => return,
                },
                State::Recording(session) | State::Stopping(session) if session.recording == self.recording => {
                    if !text.trim().is_empty() {
                        session.transcript = text.to_string();
                    }
                    session.final_text = Some(text.to_string());
                }
                _ => return,
            }
        }
        inner.changed.notify_all();
    }

    /// A failure. While recording it is reported and ends the recording; while stopping, `stop`
    /// resolves with the text so far (a recognizer that heard nothing reports an error).
    pub fn failed(&self, message: &str) {
        let Some(inner) = self.inner.upgrade() else { return };
        let mut state = lock(&inner.state);
        if matches!(&*state, State::Session(_)) {
            let listening = match &mut *state {
                State::Session(session) => match &mut session.phase {
                    Phase::Finalizing(fin) if fin.sink_id == self.recording => {
                        if fin.final_text.is_none() {
                            fin.final_text = Some(fin.transcript.clone());
                        }
                        drop(state);
                        inner.changed.notify_all();
                        return;
                    }
                    Phase::Listening(turn) if turn.sink_id == self.recording => true,
                    _ => false,
                },
                _ => false,
            };
            if !listening {
                return;
            }
            let old = std::mem::replace(&mut *state, State::Idle { next: 0, armed: None });
            let State::Session(session) = old else { unreachable!() };
            let next = session.next_note;
            *state = State::Idle { next, armed: None };
            drop(state);
            inner.changed.notify_all();
            (session.events)(VoiceEvent::Error(message.to_string()));
            let inner_thread = inner.clone();
            std::thread::spawn(move || finish_close(&inner_thread, session, "error"));
            return;
        }
        match &mut *state {
            State::Starting { recording, failure, .. } if *recording == self.recording => {
                failure.get_or_insert_with(|| message.to_string());
            }
            State::SessionStarting { turn, failure, .. } if *turn == self.recording => {
                failure.get_or_insert_with(|| message.to_string());
            }
            State::Stopping(session) if session.recording == self.recording => {
                if session.final_text.is_none() {
                    session.final_text = Some(session.transcript.clone());
                }
                drop(state);
                inner.changed.notify_all();
            }
            State::Recording(session) if session.recording == self.recording => {
                let idle = state.idle();
                let State::Recording(session) = std::mem::replace(&mut *state, idle) else { unreachable!() };
                drop(state);
                inner.changed.notify_all();
                (session.events)(VoiceEvent::Error(message.to_string()));
                // Nobody pressed the button for a note the wake word started, so the panel has no
                // reply to wait for: without the terminal event it stays recording forever when the
                // capture dies mid-note. An empty transcript is that event, and the panel already
                // knows what to do with it.
                if session.woken.is_some() {
                    (session.events)(VoiceEvent::Transcript(String::new()));
                }
                discard(&inner, session);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::fake::{FakeClock, FakeMicrophone, FakeNative, FakeRecognizer, Gate, Listenings, Recorder};
    use crate::voice::wake::FakeWake;
    use crate::voice::{Authorization, Detection, ListenEvent, Transcript, VoiceError, VoiceEvent, VoiceStatus};
    use std::sync::atomic::AtomicU64;
    use std::sync::Arc;
    use std::time::Duration;

    struct Rig {
        voice: Voice,
        mic: Arc<FakeMicrophone>,
        recognizer: Arc<FakeRecognizer>,
        clock: Arc<FakeClock>,
        recorder: Recorder,
        listenings: Listenings,
    }

    fn rig(mic: FakeMicrophone, recognizer: FakeRecognizer) -> Rig {
        let (mic, recognizer) = (Arc::new(mic), Arc::new(recognizer));
        let clock = Arc::new(FakeClock(AtomicU64::new(1_000)));
        let voice = Voice::new(mic.clone(), recognizer.clone(), clock.clone()).with_final_timeout(Duration::from_millis(50));
        Rig { voice, mic, recognizer, clock, recorder: Recorder::default(), listenings: Listenings::default() }
    }

    fn granted() -> Rig {
        rig(FakeMicrophone::granted(), FakeRecognizer::granted())
    }

    impl Rig {
        fn start(&self) -> Result<(), VoiceError> {
            self.voice.start(None, None, self.recorder.events())
        }

        fn listen(&self, wake: &Arc<FakeWake>) -> Result<(), VoiceError> {
            self.voice.arm(None, wake.clone(), self.listenings.events())
        }

        fn session_start(&self, silence_ms: u64, idle_ms: u64) -> Result<(), VoiceError> {
            self.voice.start_session(None, None, silence_ms, idle_ms, self.recorder.events())
        }

        fn session_events(&self) -> Vec<SessionEvent> {
            self.recorder
                .seen()
                .into_iter()
                .filter_map(|event| match event {
                    VoiceEvent::Session(session) => Some(session),
                    _ => None,
                })
                .collect()
        }

        fn transcripts(&self) -> Vec<String> {
            self.recorder
                .seen()
                .into_iter()
                .filter_map(|event| match event {
                    VoiceEvent::Transcript(text) => Some(text),
                    _ => None,
                })
                .collect()
        }

        /// Feeds the microphone's tap: 10 ms chunks of a constant level, so rms == `level`.
        fn feed(&self, level: f32, ms: u64) {
            let sink = self.mic.sink();
            for _ in 0..(ms / 10) {
                sink.audio(&[level; 160]);
            }
        }
    }

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !done() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(done(), "{what}");
    }

    #[test]
    fn status_is_available_when_permissions_are_granted_or_not_asked_yet() {
        assert_eq!(granted().voice.status(), VoiceStatus::available());
        let unasked = rig(
            FakeMicrophone::with(Authorization::NotDetermined, Authorization::Authorized),
            FakeRecognizer::with(Authorization::NotDetermined, Authorization::Authorized),
        );
        assert_eq!(unasked.voice.status(), VoiceStatus::available());
        assert_eq!(unasked.mic.log.lock().unwrap().requests + unasked.recognizer.log.lock().unwrap().requests, 0);
    }

    #[test]
    fn status_explains_a_denied_or_restricted_permission() {
        let speech = rig(FakeMicrophone::granted(), FakeRecognizer::with(Authorization::Denied, Authorization::Denied));
        assert_eq!(speech.voice.status(), VoiceStatus::unavailable(VoiceError::SpeechDenied.to_string()));
        let mic = rig(FakeMicrophone::with(Authorization::Restricted, Authorization::Restricted), FakeRecognizer::granted());
        assert_eq!(mic.voice.status(), VoiceStatus::unavailable(VoiceError::MicrophoneRestricted.to_string()));
    }

    #[test]
    fn status_explains_a_missing_recognizer_for_the_current_locale() {
        let mut recognizer = FakeRecognizer::granted();
        recognizer.current = "ja_JP".into();
        recognizer.supported = vec![];
        let rig = rig(FakeMicrophone::granted(), recognizer);
        assert_eq!(rig.voice.status(), VoiceStatus::unavailable("Speech recognition is not available for ja-JP."));
    }

    #[test]
    fn start_prompts_for_permissions_on_first_use_then_records() {
        let rig = rig(
            FakeMicrophone::with(Authorization::NotDetermined, Authorization::Authorized),
            FakeRecognizer::with(Authorization::NotDetermined, Authorization::Authorized),
        );
        rig.start().unwrap();
        assert_eq!(rig.recognizer.log.lock().unwrap().requests, 1);
        assert_eq!(rig.mic.log.lock().unwrap().requests, 1);
        assert_eq!(rig.mic.log.lock().unwrap().opened, 1);
        assert_eq!(rig.recognizer.log.lock().unwrap().locales, vec!["en-US".to_string()]);
    }

    #[test]
    fn a_denied_prompt_fails_the_start_and_frees_the_slot() {
        let rig = rig(
            FakeMicrophone::with(Authorization::NotDetermined, Authorization::Denied),
            FakeRecognizer::granted(),
        );
        assert_eq!(rig.start(), Err(VoiceError::MicrophoneDenied));
        assert_eq!(rig.mic.log.lock().unwrap().opened, 0);
        *rig.mic.answer.lock().unwrap() = Authorization::Authorized;
        *rig.mic.authorization.lock().unwrap() = Authorization::NotDetermined;
        assert_eq!(rig.start(), Ok(()));
    }

    #[test]
    fn the_requested_locale_reaches_the_recognizer() {
        let rig = granted();
        rig.voice.start(Some("es_AR"), None, rig.recorder.events()).unwrap();
        assert_eq!(rig.recognizer.log.lock().unwrap().locales, vec!["es-ES".to_string()]);
    }

    #[test]
    fn only_one_recording_at_a_time() {
        let rig = granted();
        rig.start().unwrap();
        assert_eq!(rig.start(), Err(VoiceError::Busy));
        assert_eq!(rig.mic.log.lock().unwrap().opened, 1);
    }

    #[test]
    fn partial_text_is_sent_while_recording() {
        let rig = granted();
        rig.start().unwrap();
        rig.recognizer.sink().partial("hello");
        rig.recognizer.sink().partial("hello there");
        assert_eq!(
            rig.recorder.seen(),
            vec![VoiceEvent::Partial("hello".into()), VoiceEvent::Partial("hello there".into())]
        );
    }

    #[test]
    fn stop_detaches_the_note_from_the_capture_without_closing_it() {
        let rig = granted();
        *rig.recognizer.final_text.lock().unwrap() = Some(" Hello there. ".into());
        rig.start().unwrap();
        rig.recognizer.sink().partial("hello");
        assert_eq!(rig.voice.stop(), Ok(Transcript { text: "Hello there.".into() }));
        let log = rig.mic.log.lock().unwrap();
        assert_eq!(log.closed, 0, "the engine is kept for the next note or the detector (T9)");
        assert!(log.sink.is_none(), "the note stops hearing the microphone");
        drop(log);
        assert_eq!(rig.recognizer.log.lock().unwrap().finished, 1);
        rig.start().unwrap();
        assert_eq!(rig.mic.log.lock().unwrap().opened, 1, "the second note reuses the same capture");
    }

    #[test]
    fn stop_falls_back_to_the_latest_partial_when_no_final_arrives() {
        let rig = granted();
        rig.start().unwrap();
        rig.recognizer.sink().partial("almost done");
        assert_eq!(rig.voice.stop(), Ok(Transcript { text: "almost done".into() }));
        assert_eq!(rig.recognizer.log.lock().unwrap().cancelled, 1);
    }

    #[test]
    fn stop_without_a_recording_is_an_error() {
        assert_eq!(granted().voice.stop(), Err(VoiceError::NotRecording));
    }

    #[test]
    fn cancel_discards_the_recording_and_ignores_its_late_results() {
        let rig = granted();
        rig.start().unwrap();
        let old = rig.recognizer.sink();
        assert_eq!(rig.voice.cancel(), Ok(()));
        assert_eq!(rig.mic.log.lock().unwrap().closed, 0, "the capture stays open (T9)");
        assert_eq!(rig.recognizer.log.lock().unwrap().cancelled, 1);
        rig.start().unwrap();
        old.partial("from before");
        old.failed("canceled");
        assert!(rig.recorder.seen().is_empty());
        assert_eq!(rig.mic.log.lock().unwrap().opened, 1, "no capture per note");
        assert_eq!(rig.voice.cancel(), Ok(()));
        assert_eq!(rig.voice.cancel(), Ok(()), "cancelling when idle is harmless");
    }

    #[test]
    fn cancel_during_a_permission_prompt_aborts_the_start() {
        let gate = Arc::new(Gate::default());
        let mut mic = FakeMicrophone::with(Authorization::NotDetermined, Authorization::Authorized);
        mic.gate = Some(gate.clone());
        let rig = Arc::new(rig(mic, FakeRecognizer::granted()));
        let starting = {
            let rig = rig.clone();
            std::thread::spawn(move || rig.start())
        };
        while rig.mic.log.lock().unwrap().requests == 0 {
            std::thread::yield_now();
        }
        assert_eq!(rig.start(), Err(VoiceError::Busy));
        assert_eq!(rig.voice.cancel(), Ok(()));
        gate.release();
        assert_eq!(starting.join().unwrap(), Err(VoiceError::Cancelled));
        assert_eq!(rig.mic.log.lock().unwrap().opened, 0);
        rig.start().unwrap();
    }

    #[test]
    fn audio_reaches_the_recognizer_and_levels_are_throttled() {
        let rig = granted();
        rig.start().unwrap();
        let sink = rig.mic.sink();
        for _ in 0..10 {
            sink.audio(&[0.5; 160]);
            rig.clock.advance(10);
        }
        assert_eq!(rig.recognizer.log.lock().unwrap().fed.len(), 1_600);
        assert_eq!(rig.recorder.levels(), 2, "one level now, the next after 1/15 s");
        rig.clock.advance(LEVEL_INTERVAL_MS);
        sink.audio(&[0.0; 160]);
        let last = rig.recorder.seen().into_iter().rev().find_map(|event| match event {
            VoiceEvent::Level(level) => Some(level),
            _ => None,
        });
        assert!(last.unwrap() > 0.5, "the meter shows the loudest chunk since the last level");
    }

    #[test]
    fn a_recognition_that_wants_native_audio_gets_the_device_buffers_instead_of_the_16k_stream() {
        let mut recognizer = FakeRecognizer::granted();
        recognizer.native = true;
        let rig = rig(FakeMicrophone::granted(), recognizer);
        rig.start().unwrap();
        let sink = rig.mic.sink();
        let buffer = FakeNative { rate: 48_000, frames: 480 };
        sink.audio_native(&[0.5; 160], &buffer);
        sink.audio_native(&[0.5; 160], &buffer);
        let log = rig.recognizer.log.lock().unwrap();
        assert_eq!(log.native, vec![buffer.clone(), buffer]);
        assert!(log.fed.is_empty(), "the 16 kHz stream is not fed as well");
        assert_eq!(rig.recorder.levels(), 1, "the meter still follows the 16 kHz stream");
    }

    #[test]
    fn the_16k_stream_feeds_a_recognition_that_does_not_want_native_audio() {
        let rig = granted();
        rig.start().unwrap();
        rig.mic.sink().audio_native(&[0.25; 160], &FakeNative { rate: 48_000, frames: 480 });
        let log = rig.recognizer.log.lock().unwrap();
        assert_eq!(log.fed, vec![0.25; 160]);
        assert!(log.native.is_empty());
    }

    #[test]
    fn without_device_buffers_a_recognition_that_wants_them_gets_the_16k_stream() {
        let mut recognizer = FakeRecognizer::granted();
        recognizer.native = true;
        let rig = rig(FakeMicrophone::granted(), recognizer);
        rig.start().unwrap();
        rig.mic.sink().audio(&[0.25; 160]);
        assert_eq!(rig.recognizer.log.lock().unwrap().fed.len(), 160);
    }

    #[test]
    fn a_device_buffer_with_no_16k_samples_yet_still_reaches_a_native_recognition() {
        let mut recognizer = FakeRecognizer::granted();
        recognizer.native = true;
        let rig = rig(FakeMicrophone::granted(), recognizer);
        rig.start().unwrap();
        rig.mic.sink().audio_native(&[], &FakeNative { rate: 48_000, frames: 2 });
        assert_eq!(rig.recognizer.log.lock().unwrap().native.len(), 1);
    }

    #[test]
    fn no_device_buffers_reach_the_recognizer_after_stop() {
        let mut recognizer = FakeRecognizer::granted();
        recognizer.native = true;
        let rig = rig(FakeMicrophone::granted(), recognizer);
        rig.start().unwrap();
        let sink = rig.mic.sink();
        rig.voice.stop().unwrap();
        sink.audio_native(&[0.5; 160], &FakeNative { rate: 48_000, frames: 480 });
        assert!(rig.recognizer.log.lock().unwrap().native.is_empty());
    }

    #[test]
    fn no_audio_reaches_the_recognizer_after_stop() {
        let rig = granted();
        rig.start().unwrap();
        let sink = rig.mic.sink();
        rig.voice.stop().unwrap();
        sink.audio(&[0.5; 160]);
        assert!(rig.recognizer.log.lock().unwrap().fed.is_empty());
    }

    #[test]
    fn a_failure_while_recording_is_reported_and_ends_the_recording() {
        let rig = granted();
        rig.start().unwrap();
        rig.mic.sink().failed(&VoiceError::Interrupted.to_string());
        assert_eq!(rig.recorder.seen(), vec![VoiceEvent::Error("The microphone was interrupted.".into())]);
        assert_eq!(rig.mic.log.lock().unwrap().closed, 0, "a dead capture is replaced later, not closed here (T9)");
        assert_eq!(rig.recognizer.log.lock().unwrap().cancelled, 1);
        assert_eq!(rig.voice.stop(), Err(VoiceError::NotRecording));
        rig.start().unwrap();
    }

    #[test]
    fn a_failure_while_stopping_resolves_with_the_text_so_far() {
        let rig = granted();
        *rig.recognizer.fail_on_finish.lock().unwrap() = Some("No speech detected".into());
        rig.start().unwrap();
        rig.recognizer.sink().partial("so far");
        assert_eq!(rig.voice.stop(), Ok(Transcript { text: "so far".into() }));
        assert!(rig.recorder.seen().iter().all(|event| !matches!(event, VoiceEvent::Error(_))));
    }

    #[test]
    fn a_microphone_that_cannot_open_cancels_the_recognition() {
        let rig = granted();
        *rig.mic.open_error.lock().unwrap() = Some(VoiceError::NoMicrophone);
        assert_eq!(rig.start(), Err(VoiceError::NoMicrophone));
        assert_eq!(rig.recognizer.log.lock().unwrap().cancelled, 1);
        *rig.mic.open_error.lock().unwrap() = None;
        rig.start().unwrap();
    }

    #[test]
    fn a_failure_reported_while_starting_fails_the_start() {
        let rig = granted();
        // The recognizer reports a failure before the capture is up (as Speech can, on its queue).
        let recognizer = rig.recognizer.clone();
        let mic = rig.mic.clone();
        *mic.open_error.lock().unwrap() = None;
        let voice = Voice::new(Arc::new(FailingOnOpen(mic, recognizer.clone())), recognizer.clone(), rig.clock.clone());
        assert_eq!(voice.start(None, None, rig.recorder.events()), Err(VoiceError::Failed("Siri and Dictation are disabled.".into())));
        assert_eq!(recognizer.log.lock().unwrap().cancelled, 1);
        assert_eq!(voice.stop(), Err(VoiceError::NotRecording));
    }

    /// Opens the fake microphone after the recognition reported a failure.
    struct FailingOnOpen(Arc<FakeMicrophone>, Arc<FakeRecognizer>);

    impl crate::voice::Microphone for FailingOnOpen {
        fn authorization(&self) -> Authorization {
            self.0.authorization()
        }

        fn request_authorization(&self) -> Authorization {
            self.0.request_authorization()
        }

        fn open(&self, device: Option<&str>, slot: crate::voice::SinkSlot) -> Result<Box<dyn crate::voice::Stream>, VoiceError> {
            self.1.sink().failed("Siri and Dictation are disabled.");
            self.0.open(device, slot)
        }
    }

    /// Speech at -26 dBFS: above `SPEECH_RMS` with room to spare, as measured on this machine.
    const SPEECH: f32 = 0.05;

    #[test]
    fn the_listener_owns_the_audio_until_a_recording_takes_it() {
        let rig = granted();
        let wake = Arc::new(FakeWake::default());
        rig.listen(&wake).unwrap();
        assert_eq!(rig.mic.log.lock().unwrap().opened, 1);
        assert_eq!(rig.listen(&wake), Err(VoiceError::Busy), "one listener at a time");
        assert_eq!(rig.start(), Ok(()));
        let log = rig.mic.log.lock().unwrap();
        assert_eq!((log.closed, log.opened), (0, 1), "the note takes the capture the detector had (T9)");
        assert!(log.recording(), "the note owns the audio now");
        drop(log);
        assert_eq!(wake.resets(), 1, "the detector drops what it had buffered");
    }

    #[test]
    fn arming_is_refused_while_recording() {
        let rig = granted();
        rig.start().unwrap();
        let wake = Arc::new(FakeWake::default());
        assert_eq!(rig.listen(&wake), Err(VoiceError::Busy));
        assert_eq!(rig.mic.log.lock().unwrap().opened, 1, "no second capture is opened");
    }

    #[test]
    fn a_detection_is_reported_once_and_off_the_audio_thread() {
        let rig = granted();
        let wake = Arc::new(FakeWake::default());
        rig.listen(&wake).unwrap();
        wake.detect(0.51);
        for _ in 0..3 {
            rig.mic.sink().audio(&[0.01; 160]);
        }
        let seen = rig.listenings.wait_for(1);
        assert_eq!(seen, vec![ListenEvent::Detected(Detection { name: "oye-doti".into(), score: 0.51, variant: None })]);
        assert_eq!(wake.heard(), 480, "every chunk reached the detector");
        assert_ne!(rig.listenings.threads()[0], std::thread::current().id(), "the handler gets its own thread");
    }

    #[test]
    fn a_disarmed_listener_hears_nothing_and_can_be_armed_again() {
        let rig = granted();
        let wake = Arc::new(FakeWake::default());
        rig.listen(&wake).unwrap();
        // The sink the detector had, kept so a buffer can still be handed to it after the swap.
        let stale = rig.mic.sink();
        rig.voice.disarm();
        assert_eq!(rig.mic.log.lock().unwrap().closed, 0, "the engine stays open between arms (T9)");
        let heard = wake.heard();
        // Audio that arrives after the listener was disarmed is ignored, not matched.
        stale.audio(&[0.1; 160]);
        assert_eq!(wake.heard(), heard);
        assert!(rig.listenings.settle().is_empty());
        rig.listen(&wake).unwrap();
        assert_eq!(rig.mic.log.lock().unwrap().opened, 1, "the same capture listens again");
    }

    #[test]
    fn the_wake_word_waits_again_once_a_recording_ends() {
        let rig = granted();
        let wake = Arc::new(FakeWake::default());
        rig.listen(&wake).unwrap();
        rig.start().unwrap();
        rig.voice.stop().unwrap();
        assert_eq!(rig.listen(&wake), Ok(()), "a finished recording leaves the listener disarmed");
        assert_eq!(rig.mic.log.lock().unwrap().opened, 1, "the capture is the machine's, not a note's");
    }

    #[test]
    fn a_note_and_the_detector_swap_inside_one_capture() {
        // The measured bug (T9): 16 of 18 capture re-opens were mute, so the device is opened once
        // and only the sink changes hands. Three cycles, then the invariant read off the fake.
        let rig = granted();
        let wake = Arc::new(FakeWake::default());
        for _ in 0..3 {
            rig.listen(&wake).unwrap();
            assert!(rig.mic.log.lock().unwrap().listening());
            rig.start().unwrap();
            assert!(rig.mic.log.lock().unwrap().recording());
            rig.feed(0.5, 10);
            rig.voice.stop().unwrap();
            assert!(rig.mic.log.lock().unwrap().sink.is_none(), "the note stops hearing the microphone");
        }
        rig.listen(&wake).unwrap();
        let log = rig.mic.log.lock().unwrap();
        assert_eq!((log.opened, log.closed), (1, 0), "one engine for the whole cycle: {:?}", log.history);
        assert_eq!(log.overlap, 0, "nothing is ever opened twice");
        assert_eq!(log.selected.iter().filter(|sink| **sink == "recording").count(), 3);
        assert_eq!(log.selected.iter().filter(|sink| **sink == "listener").count(), 4);
    }

    #[test]
    fn the_microphone_is_closed_only_by_shutdown() {
        let rig = granted();
        let wake = Arc::new(FakeWake::default());
        rig.listen(&wake).unwrap();
        rig.start().unwrap();
        rig.voice.stop().unwrap();
        rig.listen(&wake).unwrap();
        assert_eq!(rig.mic.log.lock().unwrap().closed, 0);
        rig.voice.shutdown();
        let log = rig.mic.log.lock().unwrap();
        assert_eq!((log.opened, log.closed), (1, 1), "shutdown is where the engine ends (T9)");
        assert!(log.sink.is_none(), "nothing is delivered to a closed capture");
    }

    #[test]
    fn a_capture_that_stopped_delivering_is_replaced_by_the_next_arm() {
        // The platform reports a lost device by no longer bumping the engine's own counter; with no
        // sink attached between notes that counter is the only witness there is (T9).
        let rig = granted();
        let wake = Arc::new(FakeWake::default());
        rig.listen(&wake).unwrap();
        // A capture that keeps delivering is reused: a swap must not reopen the device.
        rig.feed(0.5, 10);
        rig.voice.disarm();
        std::thread::sleep(Duration::from_millis(30));
        rig.listen(&wake).unwrap();
        assert_eq!(rig.mic.log.lock().unwrap().opened, 1, "a live capture is reused, not reopened");
        // One that delivered nothing for longer than the tolerance lost the device. The fake only
        // bumps its counter when audio is played, so time alone makes this capture dead.
        rig.voice.set_capture_tolerance(Duration::from_millis(20));
        rig.voice.disarm();
        std::thread::sleep(Duration::from_millis(40));
        rig.listen(&wake).unwrap();
        let log = rig.mic.log.lock().unwrap();
        assert_eq!((log.opened, log.closed), (2, 1), "the mute capture is replaced: {:?}", log.history);
        assert_eq!(log.overlap, 0, "the old engine is closed before the new one opens");
    }

    #[test]
    fn a_woken_note_the_engine_kills_still_tells_the_panel_it_ended() {
        // The third-note freeze: the capture died mid-note, the machine went idle on its own and the
        // panel was left recording with no reply to wait for. The failure now carries the terminal
        // transcript too, empty, which is the event the panel leaves its recording state on.
        let rig = granted();
        rig.voice.start_woken(None, None, rig.recorder.events(), rig.listenings.events()).unwrap();
        rig.feed(SPEECH, 500);
        // The capture's own failure callback, as the platform backend reports it.
        rig.mic.sink().failed("The microphone went away.");
        let seen = rig.recorder.seen();
        assert!(seen.iter().any(|event| matches!(event, VoiceEvent::Error(_))), "{seen:?}");
        assert!(
            seen.iter().any(|event| matches!(event, VoiceEvent::Transcript(text) if text.is_empty())),
            "the panel is told the note ended: {seen:?}"
        );
        assert_eq!(rig.voice.status().available, true, "the voice input is still usable");
    }

    #[test]
    fn a_woken_note_is_not_cut_before_a_second_of_speech() {
        let rig = granted();
        rig.voice.start_woken(None, None, rig.recorder.events(), rig.listenings.events()).unwrap();
        rig.feed(SPEECH, 900);
        rig.feed(0.0, 3_990);
        assert!(rig.listenings.settle().is_empty(), "a pause right after the phrase cannot cut the note");
        rig.feed(0.0, 20);
        assert_eq!(rig.listenings.wait_for(1), vec![ListenEvent::Silent], "four seconds of silence do");
    }

    #[test]
    fn a_note_that_heard_less_than_a_second_of_speech_still_ends_after_silence() {
        // The stuck note: once any speech was counted, neither the silence rule (it wanted a full
        // second of speech first) nor the no-speech rule (it wanted no speech at all) fired, so a
        // short or quiet word kept the microphone open until the minute-long cap.
        let rig = granted();
        rig.voice.start_woken(None, None, rig.recorder.events(), rig.listenings.events()).unwrap();
        rig.feed(SPEECH, 400);
        rig.feed(0.0, 1_500);
        assert!(rig.listenings.settle().is_empty(), "a short word is not cut like a sentence");
        rig.feed(0.0, 2_490);
        assert!(rig.listenings.settle().is_empty(), "the no-speech wait is four seconds in all");
        rig.feed(0.0, 20);
        assert_eq!(rig.listenings.wait_for(1), vec![ListenEvent::Silent]);
    }

    #[test]
    fn a_woken_note_is_cut_after_silence_that_follows_speech() {
        let rig = granted();
        rig.voice.start_woken(None, None, rig.recorder.events(), rig.listenings.events()).unwrap();
        rig.feed(SPEECH, 1_000);
        rig.feed(0.0, 1_490);
        assert!(rig.listenings.settle().is_empty(), "the cut waits for a second and a half of silence");
        rig.feed(0.0, 20);
        assert_eq!(rig.listenings.wait_for(1), vec![ListenEvent::Silent]);
        rig.feed(0.0, 1_000);
        assert_eq!(rig.listenings.settle().len(), 1, "the cut happens once");
    }

    #[test]
    fn a_noisy_room_does_not_count_as_speech_and_the_note_still_ends() {
        let rig = granted();
        rig.voice.start_woken(None, None, rig.recorder.events(), rig.listenings.events()).unwrap();
        // A fan or a keyboard louder than the old fixed threshold: speech has to stand above the
        // room, so none of this is a word.
        rig.feed(0.02, 3_900);
        assert!(rig.listenings.settle().is_empty(), "four seconds have not passed yet");
        rig.feed(0.02, 200);
        assert_eq!(rig.listenings.wait_for(1), vec![ListenEvent::Silent], "a note nobody spoke ends");
    }

    #[test]
    fn background_noise_after_speech_lets_the_silence_run() {
        let rig = granted();
        rig.voice.start_woken(None, None, rig.recorder.events(), rig.listenings.events()).unwrap();
        rig.feed(SPEECH, 1_000);
        // Louder than the old threshold, quiet for this room's scale: the cut must not wait for it.
        rig.feed(0.02, 1_400);
        assert!(rig.listenings.settle().is_empty(), "a second and a half of it is still needed");
        rig.feed(0.02, 150);
        assert_eq!(rig.listenings.wait_for(1), vec![ListenEvent::Silent]);
    }

    #[test]
    fn a_button_note_never_stops_itself() {
        let rig = granted();
        rig.start().unwrap();
        rig.feed(SPEECH, 2_000);
        rig.feed(0.0, 10_000);
        assert!(rig.listenings.settle().is_empty(), "the automatic stop is only for the wake word's note");
    }

    #[test]
    fn a_woken_note_still_stops_at_the_hard_cap() {
        let rig = granted();
        rig.voice.start_woken(None, None, rig.recorder.events(), rig.listenings.events()).unwrap();
        // Speech without a pause: nothing but the cap ends this note.
        rig.feed(SPEECH, MAX_RECORDING_MS + 100);
        assert_eq!(rig.listenings.wait_for(1), vec![ListenEvent::Silent]);
    }

    #[test]
    fn a_continuous_session_cycles_two_turns_on_one_capture() {
        let rig = granted();
        rig.recognizer.saying_each(&[" primera ", " segunda "]);
        rig.session_start(300, 5_000).unwrap();
        assert!(rig.voice.session_active());
        assert_eq!(rig.session_events(), vec![SessionEvent::listening()]);
        assert_eq!(rig.mic.log.lock().unwrap().opened, 1);

        // Partial transcripts reach the panel while listening (S4).
        rig.recognizer.sink().partial("pri");
        assert!(rig.recorder.seen().contains(&VoiceEvent::Partial("pri".into())));

        // Turn one ends on silence and its transcript arrives before Waiting.
        rig.feed(SPEECH, 200);
        rig.feed(0.0, 300);
        wait_until("the first transcript arrives", || rig.transcripts().len() == 1);
        assert_eq!(rig.transcripts(), vec!["primera"]);
        assert!(
            rig.recorder.seen().iter().any(|event| matches!(event, VoiceEvent::Level(_))),
            "levels are emitted while the session listens"
        );
        wait_until("the session waits", || rig.voice.session_waiting());
        assert!(rig.session_events().contains(&SessionEvent::waiting()));

        // Waiting ignores audio and late recognizer results (S6).
        let fed = rig.recognizer.log.lock().unwrap().fed.len();
        rig.feed(SPEECH, 200);
        rig.feed(0.0, 300);
        assert_eq!(rig.recognizer.log.lock().unwrap().fed.len(), fed, "waiting hears nothing");
        assert_eq!(rig.transcripts(), vec!["primera"]);

        // Back to listening: a fresh recognition answers the next turn (S3).
        rig.voice.session_listen().unwrap();
        assert_eq!(rig.session_events(), vec![SessionEvent::listening(), SessionEvent::waiting(), SessionEvent::listening()]);
        rig.feed(SPEECH, 200);
        rig.feed(0.0, 300);
        wait_until("the second transcript arrives", || rig.transcripts().len() == 2);
        assert_eq!(rig.transcripts(), vec!["primera", "segunda"]);

        let log = rig.mic.log.lock().unwrap();
        assert_eq!(log.overlap, 0, "two captures were open at once: {:?}", log.history);
        assert_eq!(log.opened, 1, "one capture for the whole session");
        assert_eq!(log.closed, 0, "the capture stays open between turns");
        assert_eq!(log.selected.iter().filter(|sink| **sink == "recording").count(), 2);
    }

    #[test]
    fn session_turn_keeps_the_partial_when_the_final_is_empty() {
        let rig = granted();
        rig.recognizer.saying_each(&[""]);
        rig.session_start(300, 5_000).unwrap();
        rig.recognizer.sink().partial(" hola ");
        rig.feed(SPEECH, 200);
        rig.feed(0.0, 300);
        wait_until("the partial transcript arrives", || rig.transcripts().len() == 1);
        assert_eq!(rig.transcripts(), vec!["hola"], "an empty final never replaces the partial");
        assert!(rig.transcripts().iter().all(|text| !text.is_empty()));
        wait_until("the session waits", || rig.voice.session_waiting());
    }

    #[test]
    fn an_empty_turn_without_a_partial_keeps_listening() {
        let rig = granted();
        rig.recognizer.saying_each(&["", " despues "]);
        rig.session_start(300, 5_000).unwrap();
        rig.feed(SPEECH, 200);
        rig.feed(0.0, 300);
        wait_until("the empty turn returns to listening", || rig.session_events().len() == 2);
        assert!(rig.transcripts().is_empty(), "an empty turn emits no transcript");
        assert!(
            rig.session_events().iter().all(|event| event.phase == "listening"),
            "the session listens again instead of waiting: {:?}",
            rig.session_events()
        );
        assert!(rig.voice.session_active());
        assert!(!rig.voice.session_waiting());

        rig.feed(SPEECH, 200);
        rig.feed(0.0, 300);
        wait_until("the next turn yields its transcript", || rig.transcripts() == vec!["despues"]);
        assert_eq!(rig.mic.log.lock().unwrap().opened, 1, "the session keeps its capture");
    }

    #[test]
    fn silence_without_speech_never_emits_a_transcript() {
        let rig = granted();
        rig.recognizer.saying_each(&["nunca"]);
        rig.session_start(300, 5_000).unwrap();
        rig.feed(0.0, 1_000);
        assert!(rig.transcripts().is_empty(), "silence-only emits no empty transcript");
        assert!(rig.session_events().iter().all(|event| event.phase != "waiting"));
        assert!(rig.voice.session_active());
        rig.voice.stop_session("user").unwrap();
    }

    #[test]
    fn end_of_turn_respects_continuous_silence_ms() {
        let rig = granted();
        rig.recognizer.saying_each(&["hola"]);
        rig.session_start(700, 5_000).unwrap();
        rig.feed(SPEECH, 100);
        rig.feed(0.0, 690);
        std::thread::sleep(Duration::from_millis(20));
        assert!(rig.transcripts().is_empty(), "690 ms of silence is not 700 ms");
        rig.feed(0.0, 20);
        wait_until("the turn ends after 700 ms", || rig.transcripts() == vec!["hola"]);
    }

    #[test]
    fn idle_closes_the_session_with_reason_idle() {
        let rig = granted();
        rig.session_start(700, 200).unwrap();
        rig.feed(0.0, 190);
        assert!(rig.voice.session_active(), "190 ms has not reached the 200 ms idle timeout");
        rig.feed(0.0, 20);
        wait_until("the session closes on idle", || !rig.voice.session_active());
        wait_until("the idle close is reported", || {
            rig.session_events().iter().any(|event| event.phase == "closed" && event.reason.as_deref() == Some("idle"))
        });
        assert!(rig.transcripts().is_empty(), "idle close emits no transcript");
        let log = rig.mic.log.lock().unwrap();
        assert!(log.sink.is_none(), "the capture is detached on close");
        assert_eq!(log.overlap, 0);
    }

    #[test]
    fn stop_closes_the_session_with_reason_user_and_cancels_the_recognition() {
        let rig = granted();
        rig.session_start(700, 5_000).unwrap();
        rig.voice.stop_session("user").unwrap();
        assert!(!rig.voice.session_active());
        assert_eq!(rig.recognizer.log.lock().unwrap().cancelled, 1, "in-flight recognition is cancelled cleanly");
        assert!(rig.mic.log.lock().unwrap().sink.is_none(), "the capture is detached");
        assert!(rig.session_events().iter().any(|event| {
            !event.active && event.phase == "closed" && event.reason.as_deref() == Some("user")
        }));
        assert!(rig.transcripts().is_empty());
    }

    #[test]
    fn waiting_phase_ignores_frames_and_late_results() {
        let rig = granted();
        rig.recognizer.saying_each(&["uno"]);
        rig.session_start(300, 5_000).unwrap();
        rig.feed(SPEECH, 100);
        rig.feed(0.0, 300);
        wait_until("the session waits", || rig.voice.session_waiting());
        let old = rig.recognizer.sink();
        let before = rig.recorder.seen();
        rig.feed(SPEECH, 300);
        rig.feed(0.0, 1_000);
        old.partial("tarde");
        old.finished("tarde");
        assert_eq!(rig.recorder.seen(), before, "waiting produces no partial, transcript or level");
        assert!(rig.voice.session_waiting());
    }

    #[test]
    fn session_start_refuses_while_another_capture_owner_is_active() {
        let rig = granted();
        rig.session_start(300, 5_000).unwrap();
        assert_eq!(rig.session_start(300, 5_000), Err(VoiceError::Busy));
        rig.voice.stop_session("user").unwrap();

        rig.recognizer.saying_each(&["nota"]);
        rig.start().unwrap();
        assert_eq!(rig.session_start(300, 5_000), Err(VoiceError::Busy), "a one-shot note owns the capture");
        rig.voice.cancel().unwrap();
    }
}
