import { MAX_VOICE_AUDIO, MAX_VOICE_TEXT } from "@gentle-dot/protocol";
import { useCallback, useEffect, useRef, useState } from "react";
import { newRequestId, type Send } from "./components/types.ts";
import { inDesktop } from "./desktop.ts";
import { pickVoice, speakableText } from "./speech.ts";
import { takeSentences } from "./speech-chunks.ts";
import { type DotState, isBusy } from "./store.ts";
import { speechLanguage, voiceLanguage } from "./voice-language.ts";
import {
	cancelNativeVoice,
	type ContinuousVoiceStatus,
	type NativeVoiceStatus,
	nativeVoiceStatus,
	onNativeVoice,
	onVoiceModel,
	onVoiceSession,
	speakText,
	startNativeVoice,
	startRefusal,
	stopNativeVoice,
	stopSpeakingNative,
	VOICE_CONTINUOUS_CHANGED_EVENT,
	voiceContinuousStatus,
	voiceSessionListen,
	voiceSessionStart,
	voiceSessionStop,
} from "./voice-native.ts";

export type VoicePhase = "idle" | "recording" | "transcribing";
export type VoiceSessionPhase = "listening" | "waiting" | "closed";
export type VoiceSessionDisplay = "listening" | "thinking" | "speaking";

/** The continuous voice mode's state and timings (S1, S2, S7). */
export interface VoiceContinuous {
	enabled: boolean;
	available: boolean;
	reason?: string;
	silenceMs: number;
	idleMs: number;
	/** Whether a continuous session speaks replies aloud; off by default keeps the turn loop silent and fast. */
	speak: boolean;
}

/** The continuous voice session as the chat shows it (S2, S3, S9). */
export interface VoiceSession {
	active: boolean;
	phase: VoiceSessionPhase;
	reason?: string;
	/** What to show while active: listening, waiting for the reply, or speaking it. */
	display?: VoiceSessionDisplay;
}

/** The mic button: usable, or disabled with the reason. */
export type MicState = { available: true } | { available: false; reason: string };

/** Talking to the assistant (S30.2–S30.4), as the composer and the header use it. */
export interface VoiceControls {
	/** Undefined when the mic is not offered at all (the web without an OpenAI key). */
	mic?: MicState;
	phase: VoicePhase;
	/** Seconds since recording started. */
	elapsed: number;
	/** Microphone level, 0 to 1. */
	level: number;
	/** Live text from the desktop recognizer. */
	partial: string;
	/** Why the last attempt did not work. */
	note?: string;
	speaking: boolean;
	muted: boolean;
	/** Whether continuous voice mode is on and usable (S1, S2, S7). */
	continuous: VoiceContinuous;
	/** The continuous voice session (S2, S3, S9). */
	session: VoiceSession;
	start(): void;
	stop(): void;
	cancel(): void;
	stopSpeaking(): void;
	setMuted(muted: boolean): void;
	/** The user sent a typed message: its reply is not read aloud. */
	typed(): void;
	/** Whether a dictation is sent when recording stops, or left in the input for review. */
	sendOnStop: boolean;
	setSendOnStop(send: boolean): void;
	/** A dictation waiting in the input for review; `id` changes with each one. */
	draft?: { id: number; text: string };
	/** The input took the draft. */
	draftTaken(id: number): void;
	/** The user sent the input: its reply is read aloud when it included a dictation. */
	sent(): void;
}

/** Recordings stop on their own so they fit the daemon's WebSocket limit (S30.2). */
const MAX_RECORDING_MS = 60_000;
const MUTED_KEY = "gentle-dot-voice-muted";
/** Set when a dictation is sent on stop; otherwise it stays in the input for review. */
const SEND_KEY = "gentle-dot-voice-send";
const RECORDING_TYPES = ["audio/webm;codecs=opus", "audio/webm", "audio/mp4", "audio/ogg;codecs=opus"];
const REASONS = {
	insecure: "Voice needs a secure page (HTTPS or localhost).",
	noRecorder: "This browser cannot record audio.",
	denied: "Microphone access was denied. Allow it to talk to the assistant.",
	tooLong: "That recording is too long. Keep it under a minute.",
	empty: "I didn't catch anything. Try again.",
} as const;

type Source = { kind: "daemon" | "native" } | { kind: "none"; reason?: string };

/**
 * Where speech becomes text: the daemon (an OpenAI key) when it can and the page may record,
 * else the desktop recognizer. The web offers only the daemon, over HTTPS or localhost.
 */
function chooseSource(desktop: boolean, transcribe: boolean, native: NativeVoiceStatus | undefined): Source {
	const secure = desktop || window.isSecureContext === true;
	const recorder = typeof MediaRecorder !== "undefined" && navigator.mediaDevices?.getUserMedia !== undefined;
	if (transcribe && secure && recorder) return { kind: "daemon" };
	if (desktop) {
		if (!native) return { kind: "none" };
		return native.available
			? { kind: "native" }
			: { kind: "none", reason: native.reason ?? REASONS.noRecorder };
	}
	if (!transcribe) return { kind: "none" };
	return { kind: "none", reason: secure ? REASONS.noRecorder : REASONS.insecure };
}

interface Recording {
	kind: "daemon" | "native";
	cancelled: boolean;
	recorder?: MediaRecorder;
	ticker?: ReturnType<typeof setInterval>;
	limit?: ReturnType<typeof setTimeout>;
	stopMeter?: () => void;
}

/** Stops the elapsed-time ticker, the length limit, and the level meter. */
function stopTimers(entry: Recording): void {
	clearInterval(entry.ticker);
	clearTimeout(entry.limit);
	entry.stopMeter?.();
}

interface SessionSnapshot {
	active: boolean;
	phase: VoiceSessionPhase;
	reason?: string;
}

/** One spoken turn while a continuous session streams its reply (S6). */
interface StreamSpeech {
	before: Set<string>;
	messageId: string;
	consumed: number;
	buffer: string;
	queue: string[];
	done: boolean;
	cancelled: boolean;
	finished: boolean;
	running: boolean;
}

const NO_CONTINUOUS: ContinuousVoiceStatus = {
	enabled: false,
	available: false,
	silenceMs: 700,
	idleMs: 20_000,
	speak: false,
};
const CLOSED_SESSION: SessionSnapshot = { active: false, phase: "closed" };

export function useVoice(state: DotState, send: Send): VoiceControls {
	const desktop = inDesktop();
	const [native, setNative] = useState<NativeVoiceStatus | undefined>(undefined);
	const [phase, setPhaseState] = useState<VoicePhase>("idle");
	const [elapsed, setElapsed] = useState(0);
	const [level, setLevel] = useState(0);
	const [partial, setPartial] = useState("");
	const [note, setNote] = useState<string | undefined>(undefined);
	const [speaking, setSpeaking] = useState(false);
	const [muted, setMutedState] = useState(() => readFlag(MUTED_KEY));
	const [continuousState, setContinuousState] = useState<ContinuousVoiceStatus>(NO_CONTINUOUS);
	const [sessionState, setSessionState] = useState<SessionSnapshot>(CLOSED_SESSION);

	const phaseNow = useRef<VoicePhase>("idle");
	const recording = useRef<Recording | undefined>(undefined);
	const starting = useRef(false);
	const pendingTranscript = useRef<string | undefined>(undefined);
	const pendingSpeech = useRef<{ requestId: string; text: string } | undefined>(undefined);
	const audio = useRef<HTMLAudioElement | undefined>(undefined);
	/** A reply to a spoken message is awaited: the ids of the messages shown before it. */
	const voiceTurn = useRef<Set<string> | undefined>(undefined);
	/** A notice the watcher injected: its reply is spoken with the same mechanism. */
	const noticeTurn = useRef<Set<string> | undefined>(undefined);
	const seenNotices = useRef<Set<string>>(new Set());
	const continuousNow = useRef<ContinuousVoiceStatus>(continuousState);
	const sessionNow = useRef<SessionSnapshot>(sessionState);
	const streamRef = useRef<StreamSpeech | undefined>(undefined);
	const streamToken = useRef(0);
	const listenRequested = useRef(false);
	const latest = useRef(state);
	latest.current = state;
	const mutedNow = useRef(muted);
	mutedNow.current = muted;

	const source = chooseSource(desktop, state.voice.transcribe, native);

	const setSession = useCallback((next: SessionSnapshot) => {
		sessionNow.current = next;
		setSessionState(next);
	}, []);

	const setPhase = useCallback((next: VoicePhase) => {
		phaseNow.current = next;
		setPhaseState(next);
	}, []);

	const finish = useCallback(
		(reason?: string) => {
			if (recording.current) stopTimers(recording.current);
			recording.current = undefined;
			pendingTranscript.current = undefined;
			setPhase("idle");
			setElapsed(0);
			setLevel(0);
			setPartial("");
			setNote(reason);
		},
		[setPhase],
	);

	const silenceSpeech = useCallback(() => {
		pendingSpeech.current = undefined;
		audio.current?.pause();
		audio.current = undefined;
		globalThis.speechSynthesis?.cancel();
		// The desktop reads with the system voice, so it has its own process to stop.
		if (inDesktop()) void stopSpeakingNative().catch(() => undefined);
		setSpeaking(false);
	}, []);

	const applyContinuous = useCallback(
		(status: ContinuousVoiceStatus) => {
			const previous = continuousNow.current;
			continuousNow.current = status;
			setContinuousState(status);
			// Turning spoken replies off mid-turn silences what is sounding; the turn still ends by
			// returning the session to listening.
			if (previous.speak && !status.speak && sessionNow.current.active) silenceSpeech();
		},
		[silenceSpeech],
	);

	const cancelStream = useCallback(() => {
		const current = streamRef.current;
		if (current) {
			current.cancelled = true;
			current.queue.length = 0;
			current.finished = true;
		}
		streamRef.current = undefined;
		streamToken.current += 1;
	}, []);

	const stopSpeakingOnly = useCallback(() => {
		cancelStream();
		silenceSpeech();
	}, [cancelStream, silenceSpeech]);

	/** Returns the session to listening after a reply, unless the session closed meanwhile (S3, S6). */
	const requestListen = useCallback(() => {
		if (!desktop || !sessionNow.current.active) return;
		if (listenRequested.current) return;
		listenRequested.current = true;
		void voiceSessionListen().then(
			() => {
				if (!sessionNow.current.active) return;
				setSession({ ...sessionNow.current, phase: "listening" });
			},
			() => {
				listenRequested.current = false;
			},
		);
	}, [desktop, setSession]);

	const finishStreamTurn = useCallback(
		(state: StreamSpeech) => {
			if (state.finished) return;
			state.finished = true;
			state.cancelled = true;
			if (streamRef.current === state) streamRef.current = undefined;
			if (voiceTurn.current === state.before) voiceTurn.current = undefined;
			if (noticeTurn.current === state.before) noticeTurn.current = undefined;
			setSpeaking(false);
			requestListen();
		},
		[requestListen],
	);

	const pumpStream = useCallback(
		async (state: StreamSpeech) => {
			if (state.running || state.cancelled || state.finished) return;
			state.running = true;
			const token = streamToken.current;
			try {
				while (
					!state.cancelled &&
					!state.finished &&
					streamRef.current === state &&
					state.queue.length > 0
				) {
					const sentence = state.queue.shift()!;
					if (mutedNow.current || !continuousNow.current.speak) continue;
					setSpeaking(true);
					try {
						// The desktop's `say` resolves when it finishes, so the sentences play in order (S6).
						await speakText(sentence, speechLanguage());
					} catch {
						// A sentence that failed to sound does not stop the rest of the turn.
					}
					if (
						state.cancelled ||
						state.finished ||
						streamRef.current !== state ||
						token !== streamToken.current
					)
						return;
					if (state.queue.length === 0) setSpeaking(false);
				}
				if (state.cancelled || state.finished || streamRef.current !== state) return;
				if (state.done && state.queue.length === 0) {
					setSpeaking(false);
					finishStreamTurn(state);
				}
			} finally {
				state.running = false;
			}
		},
		[finishStreamTurn],
	);

	const stopSpeaking = useCallback(() => {
		const activeSession = sessionNow.current.active;
		stopSpeakingOnly();
		if (activeSession) requestListen();
	}, [stopSpeakingOnly, requestListen]);

	const speakWithSystem = useCallback((text: string) => {
		// The language chosen in Settings, else the system's: nothing guesses it from the reply, so a
		// Spanish user reads every answer in Spanish even when the answer names an English file (S2).
		const locale = speechLanguage();
		// In the desktop app the webview's Web Speech API is absent or a stub that never sounds, and
		// the cloud voice needs a key: the app speaks with its own system voice, always. The browser
		// keeps the Web Speech API below.
		if (inDesktop()) {
			setSpeaking(true);
			void speakText(text, locale)
				.catch(() => undefined)
				.finally(() => setSpeaking(false));
			return;
		}
		const synth = globalThis.speechSynthesis;
		if (!synth || typeof SpeechSynthesisUtterance === "undefined") return;
		const utterance = new SpeechSynthesisUtterance(text);
		utterance.lang = locale;
		const voice = pickVoice(synth.getVoices(), locale.slice(0, 2).toLowerCase(), locale);
		if (voice) utterance.voice = voice;
		utterance.onend = () => setSpeaking(false);
		synth.speak(utterance);
		setSpeaking(true);
	}, []);

	const speak = useCallback(
		(reply: string) => {
			const text = speakableText(reply).slice(0, MAX_VOICE_TEXT);
			if (!text || mutedNow.current) return;
			if (!latest.current.voice.speak) {
				speakWithSystem(text);
				return;
			}
			const requestId = newRequestId();
			pendingSpeech.current = { requestId, text };
			send({ type: "voice_speak", requestId, text, locale: speechLanguage() });
		},
		[send, speakWithSystem],
	);

	const [sendOnStop, setSendOnStopState] = useState(readFlag(SEND_KEY));
	const sendOnStopNow = useRef(sendOnStop);
	sendOnStopNow.current = sendOnStop;
	const [draft, setDraft] = useState<{ id: number; text: string }>();
	/** The input holds dictated text that has not been sent yet. */
	const dictated = useRef(false);

	/** `always` is the wake word's note: nobody is at the keyboard, so its text is sent, not drafted. */
	const sendTranscript = useCallback(
		(transcript: string, always = false) => {
			const text = transcript.trim();
			if (!text) {
				if (always && desktop && continuousNow.current.enabled && sessionNow.current.active) {
					requestListen();
					return;
				}
				finish(REASONS.empty);
				return;
			}
			if (always || sendOnStopNow.current) {
				voiceTurn.current = new Set(latest.current.messages.map((m) => m.id));
				if (continuousNow.current.enabled && sessionNow.current.active) listenRequested.current = false;
				send({ type: "send", text, requestId: newRequestId() });
			} else {
				dictated.current = true;
				setDraft((previous) => ({ id: (previous?.id ?? 0) + 1, text }));
			}
			finish();
		},
		[send, finish, requestListen, desktop],
	);

	const setSendOnStop = useCallback((next: boolean) => {
		setSendOnStopState(next);
		try {
			if (next) localStorage.setItem(SEND_KEY, "1");
			else localStorage.removeItem(SEND_KEY);
		} catch {
			// Private browsing: the choice lasts for this window only.
		}
	}, []);

	const draftTaken = useCallback((id: number) => {
		setDraft((current) => (current?.id === id ? undefined : current));
	}, []);

	const sent = useCallback(() => {
		voiceTurn.current = dictated.current ? new Set(latest.current.messages.map((m) => m.id)) : undefined;
		dictated.current = false;
	}, []);

	const begin = useCallback(
		(entry: Recording) => {
			const started = Date.now();
			entry.ticker = setInterval(() => setElapsed(Math.floor((Date.now() - started) / 1000)), 250);
			recording.current = entry;
			setNote(undefined);
			setPartial("");
			setElapsed(0);
			setPhase("recording");
		},
		[setPhase],
	);

	const upload = useCallback(
		async (blob: Blob, mime: string) => {
			setPhase("transcribing");
			const data = await toBase64(blob);
			if (data.length > MAX_VOICE_AUDIO) {
				finish(REASONS.tooLong);
				return;
			}
			const requestId = newRequestId();
			pendingTranscript.current = requestId;
			send({ type: "voice_transcribe", requestId, mime: mime.replace(/\s+/g, ""), data });
		},
		[send, finish, setPhase],
	);

	const startSession = useCallback(async () => {
		if (starting.current) return;
		const status = continuousNow.current;
		if (!status.available) {
			setNote(status.reason ?? "Continuous voice mode is not available on this computer.");
			return;
		}
		starting.current = true;
		stopSpeakingOnly();
		try {
			await voiceSessionStart();
			voiceTurn.current = undefined;
			noticeTurn.current = undefined;
			listenRequested.current = false;
			setSession({ active: true, phase: "listening" });
			setNote(undefined);
		} catch (error) {
			setNote(startRefusal(error));
		} finally {
			starting.current = false;
		}
	}, [setSession, stopSpeakingOnly]);

	const stopSession = useCallback(() => {
		stopSpeakingOnly();
		voiceTurn.current = undefined;
		noticeTurn.current = undefined;
		listenRequested.current = false;
		setSession({ active: false, phase: "closed" });
		void voiceSessionStop().catch((error: unknown) => setNote(startRefusal(error)));
	}, [setSession, stopSpeakingOnly]);

	const stop = useCallback(() => {
		if (desktop && continuousNow.current.enabled) {
			if (sessionNow.current.active) stopSession();
			return;
		}
		const current = recording.current;
		if (!current || phaseNow.current !== "recording") return;
		stopTimers(current);
		if (current.kind === "daemon") {
			current.recorder?.stop();
			return;
		}
		setPhase("transcribing");
		stopNativeVoice().then(sendTranscript, (error: unknown) => finish(startRefusal(error)));
	}, [desktop, finish, sendTranscript, setPhase, stopSession]);

	const startDaemon = useCallback(async () => {
		let stream: MediaStream;
		try {
			stream = await navigator.mediaDevices.getUserMedia({ audio: true });
		} catch {
			finish(REASONS.denied);
			return;
		}
		const type = RECORDING_TYPES.find((t) => MediaRecorder.isTypeSupported?.(t));
		const recorder = new MediaRecorder(stream, type ? { mimeType: type } : undefined);
		const entry: Recording = { kind: "daemon", cancelled: false, recorder };
		const chunks: Blob[] = [];
		recorder.ondataavailable = (event) => {
			if (event.data.size > 0) chunks.push(event.data);
		};
		recorder.onstop = () => {
			for (const track of stream.getTracks()) track.stop();
			if (entry.cancelled) return;
			const mime = recorder.mimeType || type || "audio/webm";
			void upload(new Blob(chunks, { type: mime }), mime);
		};
		recorder.start();
		entry.stopMeter = startMeter(stream, setLevel);
		begin(entry);
		entry.limit = setTimeout(stop, MAX_RECORDING_MS);
	}, [begin, finish, stop, upload]);

	const startNative = useCallback(async () => {
		try {
			// Apple's recognizer listens in one language: the one chosen in Settings, else the system's.
			await startNativeVoice(voiceLanguage() ?? navigator.language);
		} catch (error) {
			finish(startRefusal(error));
			return;
		}
		begin({ kind: "native", cancelled: false });
	}, [begin, finish]);

	const start = useCallback(() => {
		if (phaseNow.current !== "idle" || starting.current) return;
		if (desktop && continuousNow.current.enabled) {
			void startSession();
			return;
		}
		stopSpeakingOnly();
		if (source.kind === "none") return;
		starting.current = true;
		const run = source.kind === "daemon" ? startDaemon() : startNative();
		void run.finally(() => {
			starting.current = false;
		});
	}, [desktop, source.kind, startDaemon, startNative, startSession, stopSpeakingOnly]);

	const cancel = useCallback(() => {
		const current = recording.current;
		if (!current) return;
		current.cancelled = true;
		if (current.kind === "daemon") current.recorder?.stop();
		else void cancelNativeVoice().catch(() => {});
		finish();
	}, [finish]);

	const setMuted = useCallback(
		(next: boolean) => {
			setMutedState(next);
			try {
				if (next) localStorage.setItem(MUTED_KEY, "1");
				else localStorage.removeItem(MUTED_KEY);
			} catch {
				// Private browsing: the choice lasts for this window only.
			}
			if (next) stopSpeaking();
		},
		[stopSpeaking],
	);

	const typed = useCallback(() => {
		voiceTurn.current = undefined;
	}, []);

	// The listeners keep working across renders even though `send` changes identity.
	const finishNow = useRef(finish);
	finishNow.current = finish;
	const sendTranscriptNow = useRef(sendTranscript);
	sendTranscriptNow.current = sendTranscript;

	// The desktop recognizer's status and live events.
	useEffect(() => {
		if (!desktop) return;
		let live = true;
		void nativeVoiceStatus().then((status) => {
			if (live) setNative(status);
		});
		const refreshContinuous = () => {
			void voiceContinuousStatus().then((status) => {
				if (live) applyContinuous(status);
			});
		};
		refreshContinuous();
		window.addEventListener(VOICE_CONTINUOUS_CHANGED_EVENT, refreshContinuous);
		const off = onNativeVoice({
			partial: (text) => {
				if (phaseNow.current === "recording") setPartial(text);
			},
			level: (value) => {
				if (phaseNow.current === "recording") setLevel(value);
			},
			error: (message) => {
				// A note the wake word started has no button press behind it, so the recording state is
				// the panel's phase, not a `recording` entry: both end here.
				if (phaseNow.current === "recording" || recording.current?.kind === "native")
					finishNow.current(message);
			},
			// The wake word (S30.7): nobody pressed the button, so the panel mirrors the state the
			// app already entered and sends the transcript through the same path a stopped note uses.
			started: () => {
				if (phaseNow.current === "idle" && !continuousNow.current.enabled) setPhase("recording");
			},
			// A note the phrase started has no hands on the keyboard: it goes to the chat. A
			// continuous session's transcript always goes straight out as a turn (S3, S4).
			transcript: (text) => sendTranscriptNow.current(text, true),
			// The backend owns the state; the panel only follows it. A recording phase the backend
			// no longer reports is over, whatever the panel believed.
			state: (state) => {
				const phase = state.capture?.phase;
				if (typeof phase === "string" && phase !== "recording" && phaseNow.current === "recording")
					finishNow.current();
			},
		}).catch(() => () => {});
		let stopSessionEvents: (() => void) | undefined;
		void onVoiceSession((event) => {
			if (!live) return;
			const closed = !event.active || event.phase === "closed";
			setSession({
				active: !closed,
				phase: event.phase,
				...(event.reason ? { reason: event.reason } : {}),
			});
			if (closed) {
				// No session survives its close, and nothing is left talking (S8).
				stopSpeakingOnly();
				voiceTurn.current = undefined;
				noticeTurn.current = undefined;
				listenRequested.current = false;
			} else if (event.phase === "listening") {
				listenRequested.current = false;
			}
			void voiceContinuousStatus().then((status) => {
				if (live) applyContinuous(status);
			});
		})
			.then((stop) => {
				stopSessionEvents = stop;
				if (!live) stop();
			})
			.catch(() => undefined);
		return () => {
			live = false;
			window.removeEventListener(VOICE_CONTINUOUS_CHANGED_EVENT, refreshContinuous);
			void off.then((stopListening) => stopListening());
			stopSessionEvents?.();
		};
	}, [desktop, setPhase, applyContinuous, setSession, stopSpeakingOnly]);

	// Installing or removing the local model changes what the recognizer can do (#25).
	useEffect(() => {
		if (!desktop) return;
		let live = true;
		const off = onVoiceModel((event) => {
			if (event.state !== "installed" && event.state !== "removed") return;
			void nativeVoiceStatus().then((status) => {
				if (live) setNative(status);
			});
		}).catch(() => () => {});
		return () => {
			live = false;
			void off.then((stopListening) => stopListening());
		};
	}, [desktop]);

	// Answers to voice requests.
	useEffect(() => {
		for (const reply of state.voiceReplies) {
			if (reply.requestId === pendingTranscript.current) {
				pendingTranscript.current = undefined;
				if (reply.type === "voice_transcript") sendTranscript(reply.text);
				else if (reply.type === "voice_unavailable") finish(reply.reason);
			}
			const speech = pendingSpeech.current;
			if (speech && reply.requestId === speech.requestId) {
				pendingSpeech.current = undefined;
				if (reply.type === "voice_speech") {
					const player = new Audio(`data:${reply.mime};base64,${reply.data}`);
					audio.current = player;
					player.onended = () => setSpeaking(false);
					setSpeaking(true);
					void player.play().catch(() => setSpeaking(false));
				} else if (reply.type === "voice_unavailable") {
					speakWithSystem(speech.text);
				}
			}
		}
	}, [state.voiceReplies, sendTranscript, finish, speakWithSystem]);

	// A notice the watcher injected is answered aloud: the user needs to hear it and never typed it.
	// A turn the daemon injected is answered aloud with the same mechanism as a dictation: the ids
	// that existed when the notice arrived, and whatever answer is not among them. The wire flag is
	// only read here, at arrival, because chat history does not carry it back.
	useEffect(() => {
		if (noticeTurn.current) return;
		// Found by id, not by position: a batch of frames can land the notice before the answer in
		// the same commit, and then it is no longer the last message.
		const notice = state.messages.findLast(
			(message) => message.role === "user" && message.notice && !seenNotices.current.has(message.id),
		);
		if (!notice) return;
		seenNotices.current.add(notice.id);
		const arrival = state.messages.findIndex((message) => message.id === notice.id);
		noticeTurn.current = new Set(state.messages.slice(0, arrival).map((message) => message.id));
		if (continuousNow.current.enabled && sessionNow.current.active) listenRequested.current = false;
	}, [state.messages]);

	// Read the reply to a spoken message aloud. In a continuous session the reply is spoken while
	// it streams, sentence by sentence (S6); otherwise it is read once the assistant finished it.
	useEffect(() => {
		const before = voiceTurn.current ?? noticeTurn.current;
		if (!before) return;
		const reply = state.messages.findLast((m) => m.role === "assistant" && !before.has(m.id));
		if (!reply) return;

		if (desktop && continuousNow.current.enabled && sessionNow.current.active) {
			let stream = streamRef.current;
			if (!stream || stream.before !== before) {
				if (stream) {
					stream.cancelled = true;
					stream.queue.length = 0;
					stream.finished = true;
				}
				stream = {
					before,
					messageId: reply.id,
					consumed: 0,
					buffer: "",
					queue: [],
					done: false,
					cancelled: false,
					finished: false,
					running: false,
				};
				streamRef.current = stream;
			} else if (stream.messageId !== reply.id) {
				const previousId = stream.messageId;
				const earlier = state.messages.find((m) => m.id === previousId);
				if (!earlier || !earlier.streaming) {
					// The message the stream followed finished (a tool-call preamble before the answer):
					// flush what is left of it as complete sentences, then follow the new reply.
					const { sentences } = takeSentences(stream.buffer, true);
					for (const sentence of sentences) {
						const piece = speakableText(sentence).slice(0, MAX_VOICE_TEXT);
						if (piece) stream.queue.push(piece);
					}
					stream.messageId = reply.id;
					stream.consumed = 0;
					stream.buffer = "";
					stream.done = false;
				} else if (stream.consumed === 0 && stream.queue.length === 0 && !stream.running) {
					// A tool call can leave an empty assistant message before the answer: retarget the
					// stream when nothing from the earlier message has been spoken yet.
					stream.messageId = reply.id;
					stream.consumed = 0;
					stream.buffer = "";
					stream.done = false;
				}
			}
			if (stream.messageId === reply.id && !stream.done && !stream.cancelled) {
				const fresh = reply.text.slice(stream.consumed);
				if (fresh) stream.buffer += fresh;
				stream.consumed = reply.text.length;
				const replyDone = !reply.streaming && !isBusy(state.agentState);
				if (replyDone && reply.note) {
					// An errored or stopped reply is not read: silence it and go back to listening.
					stream.cancelled = true;
					stream.queue.length = 0;
					stream.buffer = "";
					stream.done = true;
					silenceSpeech();
					finishStreamTurn(stream);
					return;
				}
				const { sentences, rest } = takeSentences(stream.buffer, replyDone);
				stream.buffer = rest;
				for (const sentence of sentences) {
					const piece = speakableText(sentence).slice(0, MAX_VOICE_TEXT);
					if (piece) stream.queue.push(piece);
				}
				if (replyDone) stream.done = true;
				if (stream.done && stream.queue.length === 0) {
					if (!stream.running) finishStreamTurn(stream);
				} else if (stream.queue.length > 0 || stream.running) {
					void pumpStream(stream);
				}
			}
			return;
		}

		if (isBusy(state.agentState)) return;
		if (reply.streaming) return;
		if (voiceTurn.current === before) voiceTurn.current = undefined;
		if (noticeTurn.current === before) noticeTurn.current = undefined;
		// A turn that ends with nothing to say is consumed, so a later unrelated answer is not read.
		if (!reply.text.trim()) return;
		if (!reply.note) speak(reply.text);
	}, [state.messages, state.agentState, desktop, speak, finishStreamTurn, pumpStream, silenceSpeech]);

	// Esc cancels a recording before the panel sees it (it would hide the panel).
	useEffect(() => {
		if (phase !== "recording") return;
		const onKey = (event: KeyboardEvent) => {
			if (event.key !== "Escape") return;
			event.preventDefault();
			cancel();
		};
		window.addEventListener("keydown", onKey, true);
		return () => window.removeEventListener("keydown", onKey, true);
	}, [phase, cancel]);

	// Leaving the chat drops a recording and silences the voice.
	const cancelNow = useRef(cancel);
	cancelNow.current = cancel;
	const stopSpeakingNow = useRef(stopSpeakingOnly);
	stopSpeakingNow.current = stopSpeakingOnly;
	useEffect(
		() => () => {
			cancelNow.current();
			stopSpeakingNow.current();
		},
		[],
	);

	const continuousOn = desktop && continuousState.enabled;
	const mic: MicState | undefined = continuousOn
		? continuousState.available
			? { available: true }
			: {
					available: false,
					reason: continuousState.reason ?? "Continuous voice mode is not available on this computer.",
				}
		: source.kind === "none"
			? source.reason
				? { available: false, reason: source.reason }
				: undefined
			: { available: true };

	const display: VoiceSessionDisplay | undefined = sessionState.active
		? sessionState.phase === "listening"
			? "listening"
			: sessionState.phase === "waiting"
				? speaking
					? "speaking"
					: "thinking"
				: undefined
		: undefined;
	const session: VoiceSession = {
		...sessionState,
		...(display ? { display } : {}),
	};

	return {
		...(mic ? { mic } : {}),
		phase,
		elapsed,
		level,
		partial,
		...(note ? { note } : {}),
		speaking,
		muted,
		continuous: continuousState,
		session,
		start,
		stop,
		cancel,
		stopSpeaking,
		setMuted,
		typed,
		sendOnStop,
		setSendOnStop,
		...(draft ? { draft } : {}),
		draftTaken,
		sent,
	};
}

function readFlag(key: string): boolean {
	try {
		return localStorage.getItem(key) === "1";
	} catch {
		return false;
	}
}

async function toBase64(blob: Blob): Promise<string> {
	const bytes = new Uint8Array(await blob.arrayBuffer());
	let binary = "";
	for (let i = 0; i < bytes.length; i += 0x8000)
		binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
	return btoa(binary);
}

/** The microphone level from the recording's stream, where the browser can measure it. */
function startMeter(stream: MediaStream, onLevel: (level: number) => void): () => void {
	const Context = globalThis.AudioContext;
	if (!Context) return () => {};
	try {
		const context = new Context();
		const analyser = context.createAnalyser();
		analyser.fftSize = 512;
		context.createMediaStreamSource(stream).connect(analyser);
		const samples = new Uint8Array(analyser.fftSize);
		const timer = setInterval(() => {
			analyser.getByteTimeDomainData(samples);
			let sum = 0;
			for (const sample of samples) sum += ((sample - 128) / 128) ** 2;
			onLevel(Math.min(1, Math.sqrt(sum / samples.length) * 3));
		}, 100);
		return () => {
			clearInterval(timer);
			void context.close();
		};
	} catch {
		return () => {};
	}
}
