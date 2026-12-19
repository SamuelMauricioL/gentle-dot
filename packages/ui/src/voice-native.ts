import { invoke } from "@tauri-apps/api/core";

/**
 * The desktop app's speech recognizer (S30.1, contract in L88): the commands
 * `voice_status`, `voice_start`, `voice_stop`, `voice_cancel`, and the events
 * `voice://partial`, `voice://level`, `voice://error`. Desktop only.
 */
export interface NativeVoiceStatus {
	available: boolean;
	reason?: string;
}

const UNAVAILABLE = "Voice is not available on this computer.";

export async function nativeVoiceStatus(): Promise<NativeVoiceStatus> {
	try {
		const status = await invoke<Partial<NativeVoiceStatus> | undefined>("voice_status");
		if (status?.available === true) return { available: true };
		return { available: false, reason: typeof status?.reason === "string" ? status.reason : UNAVAILABLE };
	} catch {
		return { available: false, reason: UNAVAILABLE };
	}
}

/** Starts listening; rejects with the app's reason (for example a denied permission). */
export function startNativeVoice(locale?: string): Promise<void> {
	return invoke<void>("voice_start", locale ? { locale } : {});
}

/** Stops listening and resolves with the final text. */
export async function stopNativeVoice(): Promise<string> {
	const result = await invoke<{ text?: unknown } | undefined>("voice_stop");
	return typeof result?.text === "string" ? result.text : "";
}

export function cancelNativeVoice(): Promise<void> {
	return invoke<void>("voice_cancel");
}

/** One shared load of the event module (under Vitest mocks, a second concurrent import got the real one). */
let events: Promise<typeof import("@tauri-apps/api/event")> | undefined;
const tauriEvents = () => {
	events ??= import("@tauri-apps/api/event");
	return events;
};

export interface NativeVoiceHandlers {
	partial: (text: string) => void;
	level: (level: number) => void;
	error: (message: string) => void;
	/** The wake word started a note the panel did not ask for (S30.7). */
	started?: () => void;
	/** The transcript of a note the wake word ended by itself (S30.7). */
	transcript?: (text: string) => void;
	/** The backend's own truth about voice input: the panel mirrors it instead of keeping its own. */
	state?: (state: VoiceState) => void;
}

/** What `voice://state` carries: the wake word's switch and what the capture is doing. */
export interface VoiceState {
	wake?: { enabled?: unknown; available?: unknown; reason?: unknown; phrase?: unknown };
	capture?: { phase?: unknown; device?: unknown };
}

/** Listens to the recognizer's events; resolves with a function that stops listening. */
export async function onNativeVoice(handlers: NativeVoiceHandlers): Promise<() => void> {
	const { listen } = await tauriEvents();
	const stops = await Promise.all([
		listen<{ text?: unknown }>("voice://partial", (event) => {
			if (typeof event.payload?.text === "string") handlers.partial(event.payload.text);
		}),
		listen<{ level?: unknown }>("voice://level", (event) => {
			const level = event.payload?.level;
			if (typeof level === "number" && Number.isFinite(level))
				handlers.level(Math.min(1, Math.max(0, level)));
		}),
		listen<{ message?: unknown }>("voice://error", (event) => {
			const message = event.payload?.message;
			handlers.error(typeof message === "string" && message ? message : "Listening stopped.");
		}),
		listen<Record<string, never>>("voice://started", () => handlers.started?.()),
		listen<{ text?: unknown }>("voice://transcript", (event) => {
			if (typeof event.payload?.text === "string") handlers.transcript?.(event.payload.text);
		}),
		listen<VoiceState>("voice://state", (event) => handlers.state?.(event.payload ?? {})),
	]);
	return () => {
		for (const stop of stops) stop();
	};
}

/**
 * The event the app pushes the whole list on whenever the Mac's devices change (S1, S2): the
 * panel's microphone picker follows it instead of the snapshot it read when it opened.
 */
export const VOICE_DEVICES_EVENT = "voice://devices";

/**
 * The input devices the app offers and the one chosen (S1, S4): the stored identity is the device
 * UID and the name is display only. `chosen` is `null` when following the system default.
 */
export interface VoiceInputDevice {
	uid: string;
	name: string;
}

export interface VoiceInputOptions {
	devices: VoiceInputDevice[];
	chosen: string | null;
	default: string | null;
}

/** The devices and the stored choice; a malformed answer reads as no devices yet and the system default. */
export async function loadVoiceInputOptions(): Promise<VoiceInputOptions> {
	return optionsOf(await invoke<Payload | undefined>("voice_input_options"));
}

type Payload = { devices?: unknown; chosen?: unknown; default?: unknown };

/** The reply, or the payload the app pushes, read one way: the two are the same shape (S1). */
function optionsOf(answer: Payload | undefined | null): VoiceInputOptions {
	const list: unknown[] = Array.isArray(answer?.devices) ? answer.devices : [];
	const devices: VoiceInputDevice[] = [];
	for (const entry of list) {
		const device = entry as { uid?: unknown; name?: unknown } | null | undefined;
		if (typeof device?.uid !== "string" || !device.uid) continue;
		devices.push({ uid: device.uid, name: typeof device.name === "string" ? device.name : "" });
	}
	return { devices, chosen: deviceId(answer?.chosen), default: deviceId(answer?.default) };
}

/**
 * The whole list the app pushes whenever the Mac's devices change (S1, S2): a headset connected,
 * paired or unplugged re-renders the picker without anything being restarted.
 */
export async function onVoiceDevices(handler: (options: VoiceInputOptions) => void): Promise<() => void> {
	const { listen } = await tauriEvents();
	return listen<Payload>(VOICE_DEVICES_EVENT, (event) => handler(optionsOf(event.payload)));
}

/** A device UID the app gave, or `null` (the system default) when it gave none. */
function deviceId(value: unknown): string | null {
	return typeof value === "string" && value ? value : null;
}

/** Stores the chosen microphone by UID (`null` follows the system default); rejects with the app's reason. */
export async function saveVoiceInput(uid: string | null): Promise<string | null> {
	const result = await invoke<{ chosen?: string | null } | undefined>("voice_input_set", { uid });
	return result?.chosen ?? null;
}

/** Why `voice_start` refused, in the app's words when it gave some. */
export function startRefusal(error: unknown): string {
	if (typeof error === "string" && error) return error;
	if (error instanceof Error && error.message) return error.message;
	return "Could not start listening.";
}

/**
 * The optional local voice model (S30.5): `voice_model_status|download|cancel|remove` and the
 * `voice://model` event. Nothing downloads unless the user asks.
 */
export interface VoiceModelStatus {
	installed: boolean;
	bytes?: number;
	downloading: boolean;
	received?: number;
	total?: number;
	engine: "parakeet" | "apple" | "none";
}

export interface VoiceModelEvent {
	state: "downloading" | "verifying" | "installed" | "failed" | "removed";
	received?: number;
	total?: number;
	message?: string;
}

export const voiceModelStatus = () => invoke<VoiceModelStatus>("voice_model_status");
export const downloadVoiceModel = () => invoke<void>("voice_model_download");
export const cancelVoiceModel = () => invoke<void>("voice_model_cancel");
export const removeVoiceModel = () => invoke<void>("voice_model_remove");

/** Listens to the model's download and install progress. */
export async function onVoiceModel(handler: (event: VoiceModelEvent) => void): Promise<() => void> {
	const { listen } = await tauriEvents();
	return listen<VoiceModelEvent>("voice://model", (event) => {
		if (event.payload && typeof event.payload.state === "string") handler(event.payload);
	});
}

/**
 * Reads `text` with the app's own voice (the system one) and resolves when it stops. No cloud key.
 * `locale` is the language the panel chose for that text (`es`, `es_MX`, …): the app picks a voice
 * for it, so a Spanish answer is not read with an English voice.
 */
export function speakText(text: string, locale?: string): Promise<void> {
	return invoke<void>("speak_text", { text, ...(locale ? { locale } : {}) });
}

/** Stops whatever the app is reading, for a Stop and before a new turn is read. */
export function stopSpeakingNative(): Promise<void> {
	return invoke<void>("stop_speaking");
}

/**
 * Continuous voice mode (S1, S2, S7): whether it is on and usable, and its two timings. Only the
 * desktop app has it; the browser path is unchanged. Replies stay silent unless `speak` is on.
 */
export interface ContinuousVoiceStatus {
	enabled: boolean;
	available: boolean;
	reason?: string;
	silenceMs: number;
	idleMs: number;
	speak: boolean;
}

export interface ContinuousVoicePatch {
	enabled?: boolean;
	silenceMs?: number;
	idleMs?: number;
	speak?: boolean;
}

const CONTINUOUS_UNAVAILABLE = "Continuous voice mode is not available on this computer.";
const DEFAULT_SILENCE_MS = 700;
const DEFAULT_IDLE_MS = 20_000;
const DEFAULT_SPEAK = false;

function continuousStatusOf(
	status: Partial<ContinuousVoiceStatus> | undefined | null,
): ContinuousVoiceStatus {
	const silenceMs =
		typeof status?.silenceMs === "number" && Number.isFinite(status.silenceMs)
			? status.silenceMs
			: DEFAULT_SILENCE_MS;
	const idleMs =
		typeof status?.idleMs === "number" && Number.isFinite(status.idleMs) ? status.idleMs : DEFAULT_IDLE_MS;
	return {
		enabled: status?.enabled === true,
		available: status?.available === true,
		...(typeof status?.reason === "string" && status.reason ? { reason: status.reason } : {}),
		silenceMs,
		idleMs,
		speak: typeof status?.speak === "boolean" ? status.speak : DEFAULT_SPEAK,
	};
}

/** The mode's stored state and timings; a failure reads as off and unavailable. */
export async function voiceContinuousStatus(): Promise<ContinuousVoiceStatus> {
	try {
		return continuousStatusOf(await invoke<Partial<ContinuousVoiceStatus> | undefined>("voice_continuous_status"));
	} catch (error) {
		return {
			enabled: false,
			available: false,
			reason: typeof error === "string" && error ? error : CONTINUOUS_UNAVAILABLE,
			silenceMs: DEFAULT_SILENCE_MS,
			idleMs: DEFAULT_IDLE_MS,
			speak: DEFAULT_SPEAK,
		};
	}
}

/** Changes the mode or its timings; rejects with the app's reason when enabling is refused. */
export async function voiceContinuousSet(patch: ContinuousVoicePatch): Promise<ContinuousVoiceStatus> {
	return continuousStatusOf(
		await invoke<Partial<ContinuousVoiceStatus> | undefined>("voice_continuous_set", { ...patch }),
	);
}

/** Starts a continuous listening session; rejects with the app's reason when unavailable. */
export function voiceSessionStart(): Promise<void> {
	return invoke<void>("voice_session_start");
}

/** Closes the active continuous session. */
export function voiceSessionStop(): Promise<void> {
	return invoke<void>("voice_session_stop");
}

/** After a reply finished speaking: starts a fresh listening turn in the same session. */
export function voiceSessionListen(): Promise<void> {
	return invoke<void>("voice_session_listen");
}

export interface VoiceSessionEvent {
	active: boolean;
	phase: "listening" | "waiting" | "closed";
	reason?: string;
}

/** Tells the chat hook that Settings changed the mode, so the mic switches without a reload. */
export const VOICE_CONTINUOUS_CHANGED_EVENT = "gentle-dot:continuous-voice-changed";

/** Listens to the continuous session's state changes (`voice://session`). */
export async function onVoiceSession(handler: (event: VoiceSessionEvent) => void): Promise<() => void> {
	const { listen } = await tauriEvents();
	return listen<Partial<VoiceSessionEvent>>("voice://session", (event) => {
		const payload = event.payload;
		const phase = payload?.phase;
		if (phase !== "listening" && phase !== "waiting" && phase !== "closed") return;
		handler({
			active: payload?.active === true && phase !== "closed",
			phase,
			...(typeof payload?.reason === "string" && payload.reason ? { reason: payload.reason } : {}),
		});
	});
}
