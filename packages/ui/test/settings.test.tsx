import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { formatShortcut, recordKey } from "../src/shortcut.ts";
import { type DotState, initialState } from "../src/store.ts";
import { deviceLabel, deviceValue, missingChoice } from "../src/voice-device.ts";

/** The Settings screen and its keyboard shortcut (S33), through the panel and mocked Tauri commands. */
const h = vi.hoisted(() => ({
	tauri: true,
	shortcut: "Alt+Space",
	memory: "shared" as "shared" | "private",
	memoryError: undefined as string | undefined,
	setResult: undefined as undefined | ((shortcut: string) => Promise<unknown>),
	devices: [
		{ uid: "uid-1", name: "MacBook Pro Microphone" },
		{ uid: "uid-2", name: "Shure MV7" },
	],
	chosen: null as string | null,
	inputSetResult: undefined as undefined | ((uid: string | null) => Promise<unknown>),
	invoke: vi.fn(),
	/** The panel's `listen` calls by event name, so a test can push what the app would (S1). */
	listeners: new Map<string, (event: { payload: unknown }) => void>(),
	state: undefined as unknown as DotState,
	continuousEnabled: false,
	continuousAvailable: true,
	continuousReason: undefined as string | undefined,
	silenceMs: 700,
	idleMs: 20_000,
	speak: false,
	continuousSetResult: undefined as undefined | ((args: Record<string, unknown>) => Promise<unknown>),
}));

vi.mock("@tauri-apps/api/core", () => ({
	isTauri: () => h.tauri,
	invoke: (command: string, args?: unknown) => h.invoke(command, args),
}));

vi.mock("@tauri-apps/api/event", () => ({
	listen: async (name: string, handler: (event: { payload: unknown }) => void) => {
		h.listeners.set(name, handler);
		return () => {
			h.listeners.delete(name);
		};
	},
}));

// As in computer.test.tsx: the panel's other desktop events are not under test.
vi.mock("../src/desktop.ts", async (importOriginal) => ({
	...(await importOriginal<typeof import("../src/desktop.ts")>()),
	onDesktopEvent: async () => () => {},
}));

vi.mock("../src/useDot.ts", () => ({
	useDot: () => ({ state: h.state, send: () => {}, dismiss: () => {}, dispatch: () => {} }),
}));

const MAC_AGENT = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko)";
const LINUX_AGENT = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko)";

async function renderApp(search: string) {
	window.history.replaceState(null, "", `/${search}`);
	const { App } = await import("../src/App.tsx");
	return render(<App />);
}

const invoked = (command: string) => h.invoke.mock.calls.filter(([c]) => c === command);

async function openSettings() {
	await renderApp("?surface=panel");
	await userEvent.click(await screen.findByRole("button", { name: "Settings" }));
	return screen.findByRole("region", { name: "Settings" });
}

const microphoneSection = () => screen.getByRole("region", { name: "Microphone" });

/** The app pushing a list to the panel, the way `voice://devices` does (S1, S2). */
async function push(name: string, payload: unknown) {
	await waitFor(() => expect(h.listeners.has(name)).toBe(true));
	act(() => {
		h.listeners.get(name)?.({ payload });
	});
}

/** The microphone picker, once the app has answered and it stops being disabled. */
async function openMicrophone() {
	await openSettings();
	const section = microphoneSection();
	const picker = within(section).getByRole("combobox", { name: "Microphone" });
	await waitFor(() => expect(picker).toBeEnabled());
	return { section, picker };
}

async function startRecording() {
	await openSettings();
	await screen.findByText("⌥ Space");
	await userEvent.click(screen.getByRole("button", { name: "Change" }));
	await screen.findByText(/Press the new shortcut/);
}

beforeEach(() => {
	h.tauri = true;
	h.shortcut = "Alt+Space";
	h.memory = "shared";
	h.memoryError = undefined;
	h.setResult = undefined;
	h.devices = [
		{ uid: "uid-1", name: "MacBook Pro Microphone" },
		{ uid: "uid-2", name: "Shure MV7" },
	];
	h.chosen = null;
	h.inputSetResult = undefined;
	h.continuousEnabled = false;
	h.continuousAvailable = true;
	h.continuousReason = undefined;
	h.silenceMs = 700;
	h.idleMs = 20_000;
	h.speak = false;
	h.continuousSetResult = undefined;
	h.listeners = new Map();
	h.state = { ...initialState, connection: "open", agentState: "idle" };
	vi.spyOn(navigator, "userAgent", "get").mockReturnValue(MAC_AGENT);
	h.invoke = vi.fn(async (command: string, args?: Record<string, unknown>) => {
		switch (command) {
			case "connection_info":
				return new Promise(() => {});
			case "shortcut_get":
				return { shortcut: h.shortcut, default: "Alt+Space" };
			case "shortcut_set": {
				const shortcut = String(args?.shortcut);
				if (h.setResult) return h.setResult(shortcut);
				h.shortcut = shortcut;
				return { shortcut };
			}
			case "voice_input_options":
				return { devices: h.devices, chosen: h.chosen, default: "uid-1" };
			case "voice_input_set": {
				const uid = args?.uid === null ? null : String(args?.uid);
				if (h.inputSetResult) return h.inputSetResult(uid);
				h.chosen = uid;
				return { chosen: uid };
			}
			case "memory_get":
				return h.memoryError ? { memory: null, error: h.memoryError } : { memory: h.memory };
			case "memory_set": {
				const memory = String(args?.memory) as "shared" | "private";
				h.memory = memory;
				h.memoryError = undefined;
				return { memory };
			}
			case "voice_continuous_status":
				return {
					enabled: h.continuousEnabled,
					available: h.continuousAvailable,
					...(h.continuousReason ? { reason: h.continuousReason } : {}),
					silenceMs: h.silenceMs,
					idleMs: h.idleMs,
					speak: h.speak,
				};
			case "voice_continuous_set": {
				const patch = (args ?? {}) as Record<string, unknown>;
				if (h.continuousSetResult) return h.continuousSetResult(patch);
				if (patch.enabled === true && !h.continuousAvailable)
					throw "No local speech recognizer is available.";
				if (typeof patch.enabled === "boolean") h.continuousEnabled = patch.enabled;
				if (typeof patch.silenceMs === "number") h.silenceMs = patch.silenceMs;
				if (typeof patch.idleMs === "number") h.idleMs = patch.idleMs;
				if (typeof patch.speak === "boolean") h.speak = patch.speak;
				return {
					enabled: h.continuousEnabled,
					available: h.continuousAvailable,
					...(h.continuousReason ? { reason: h.continuousReason } : {}),
					silenceMs: h.silenceMs,
					idleMs: h.idleMs,
					speak: h.speak,
				};
			}
			default:
				return null;
		}
	});
});

afterEach(() => {
	vi.restoreAllMocks();
	window.history.replaceState(null, "", "/");
	window.sessionStorage.clear();
});

describe("showing a shortcut", () => {
	it("uses the macOS symbols on macOS", () => {
		expect(formatShortcut("Alt+Space", true)).toBe("⌥ Space");
		expect(formatShortcut("Shift+Super+K", true)).toBe("⇧⌘K");
		expect(formatShortcut("Ctrl+Alt+Shift+Super+1", true)).toBe("⌃⌥⇧⌘1");
		// Any spelling of config.json shows the same way, in the macOS order.
		expect(formatShortcut("cmd+shift+k", true)).toBe("⇧⌘K");
		expect(formatShortcut("F5", true)).toBe("F5");
		expect(formatShortcut("Ctrl+Escape", true)).toBe("⌃ Esc");
	});

	it("uses key names elsewhere", () => {
		expect(formatShortcut("Alt+Space", false)).toBe("Alt+Space");
		expect(formatShortcut("Shift+Super+K", false)).toBe("Shift+Super+K");
		expect(formatShortcut("control+option+k", false)).toBe("Ctrl+Alt+K");
	});
});

describe("recording a key combination", () => {
	const key = (init: Partial<KeyboardEvent>) =>
		recordKey({ key: "", code: "", metaKey: false, ctrlKey: false, altKey: false, shiftKey: false, ...init });

	it("turns modifiers and the key into the app's accelerator, by physical key", () => {
		// ⌥K types "˚" on a US Mac; the shortcut is still ⌥K.
		expect(key({ key: "˚", code: "KeyK", altKey: true })).toEqual({ kind: "shortcut", accelerator: "Alt+K" });
		expect(key({ key: "!", code: "Digit1", ctrlKey: true, shiftKey: true, metaKey: true })).toEqual({
			kind: "shortcut",
			accelerator: "Ctrl+Shift+Super+1",
		});
		expect(key({ key: " ", code: "Space", altKey: true })).toEqual({
			kind: "shortcut",
			accelerator: "Alt+Space",
		});
		expect(key({ key: "F5", code: "F5" })).toEqual({ kind: "shortcut", accelerator: "F5" });
	});

	it("keeps waiting while only modifiers are held", () => {
		expect(key({ key: "Alt", code: "AltLeft", altKey: true })).toEqual({ kind: "waiting" });
		expect(key({ key: "Meta", code: "MetaRight", metaKey: true })).toEqual({ kind: "waiting" });
		expect(key({ key: "Shift", code: "ShiftLeft", shiftKey: true })).toEqual({ kind: "waiting" });
	});

	it("cancels on Esc alone", () => {
		expect(key({ key: "Escape", code: "Escape" })).toEqual({ kind: "cancel" });
		expect(key({ key: "Escape", code: "Escape", ctrlKey: true })).toEqual({
			kind: "shortcut",
			accelerator: "Ctrl+Escape",
		});
	});
});

describe("when the app cannot reach its assistant (S35.2)", () => {
	it("the panel shows the app's own reason, not the browser's access-key note", async () => {
		const reason =
			"Another Gentle Dot assistant is already running on port 4317. Stop it, then choose Restart assistant.";
		const fallback = h.invoke.getMockImplementation();
		h.invoke = vi.fn(async (command: string, args?: Record<string, unknown>) => {
			if (command === "connection_info") throw reason;
			return fallback?.(command, args);
		});
		await renderApp("?surface=panel");
		expect(await screen.findByRole("status")).toHaveTextContent(reason);
		expect(screen.queryByText(/needs your access key/)).toBeNull();
	});
});

describe("when the web page has no access key", () => {
	it("tells both a computer user and a server user how to open it", async () => {
		h.tauri = false;
		await renderApp("?surface=web");
		const status = await screen.findByRole("status");
		expect(status).toHaveTextContent(
			"This page needs your access key. On your computer, open it from the Gentle Dot menu (Open in browser); on a server, open the link with #token=<your access key>.",
		);
	});
});

describe("the Settings screen (S33.1)", () => {
	it("opens from a gear in the desktop panel header", async () => {
		const settings = await openSettings();
		expect(settings).toHaveTextContent("Keyboard shortcut");
		expect(await screen.findByText("⌥ Space")).toBeInTheDocument();
		await userEvent.click(screen.getByRole("button", { name: "Close settings" }));
		expect(screen.queryByRole("region", { name: "Settings" })).toBeNull();
	});

	it("the web UI shows no gear", async () => {
		h.tauri = false;
		await renderApp("?surface=web#token=abc");
		await screen.findByRole("button", { name: "Accounts" });
		expect(screen.queryByRole("button", { name: "Settings" })).toBeNull();
		expect(invoked("shortcut_get")).toHaveLength(0);
	});

	it("shows key names off macOS", async () => {
		vi.spyOn(navigator, "userAgent", "get").mockReturnValue(LINUX_AGENT);
		h.shortcut = "Shift+Super+K";
		await openSettings();
		expect(await screen.findByText("Shift+Super+K")).toBeInTheDocument();
	});
});

describe("the Private memory toggle (SW9)", () => {
	it("shows the stored value and flips it through the app", async () => {
		h.memory = "private";
		await openSettings();
		const toggle = await screen.findByRole("switch", { name: "Private memory" });
		await waitFor(() => expect(toggle).toBeEnabled());
		expect(toggle).toBeChecked();
		expect(invoked("memory_set")).toHaveLength(0);
		await userEvent.click(toggle);
		await waitFor(() => expect(invoked("memory_set")).toHaveLength(1));
		expect(invoked("memory_set")[0]?.[1]).toEqual({ memory: "shared" });
		await waitFor(() => expect(toggle).not.toBeChecked());
	});

	it("defaults to the shared Engram and turns private memory on", async () => {
		await openSettings();
		const toggle = await screen.findByRole("switch", { name: "Private memory" });
		await waitFor(() => expect(toggle).toBeEnabled());
		expect(toggle).not.toBeChecked();
		await userEvent.click(toggle);
		await waitFor(() => expect(invoked("memory_set")).toHaveLength(1));
		expect(invoked("memory_set")[0]?.[1]).toEqual({ memory: "private" });
		await waitFor(() => expect(toggle).toBeChecked());
	});
});

describe("an invalid memory setting (S9)", () => {
	const ERROR = "Invalid memory in config.json: Private";

	it("shows the error and never presents the setting as shared", async () => {
		h.memoryError = ERROR;
		await openSettings();
		const alert = await screen.findByText(new RegExp(ERROR));
		expect(alert).toHaveAttribute("role", "alert");
		expect(alert).toHaveTextContent(/"shared" or "private"/);
		// No switch to read as "Shared": the user picks a valid value explicitly.
		expect(screen.queryByRole("switch", { name: "Private memory" })).toBeNull();
		expect(invoked("memory_set")).toHaveLength(0);
	});

	it("repairs the value with either choice and goes back to the switch", async () => {
		h.memoryError = ERROR;
		await openSettings();
		await userEvent.click(await screen.findByRole("button", { name: "Use private memory" }));
		await waitFor(() => expect(invoked("memory_set")).toHaveLength(1));
		expect(invoked("memory_set")[0]?.[1]).toEqual({ memory: "private" });
		const toggle = await screen.findByRole("switch", { name: "Private memory" });
		expect(toggle).toBeChecked();
		expect(screen.queryByText(new RegExp(ERROR))).toBeNull();
	});

	it("offers shared memory too", async () => {
		h.memoryError = ERROR;
		await openSettings();
		await userEvent.click(await screen.findByRole("button", { name: "Use shared memory" }));
		await waitFor(() => expect(invoked("memory_set")[0]?.[1]).toEqual({ memory: "shared" }));
		expect(await screen.findByRole("switch", { name: "Private memory" })).not.toBeChecked();
	});

	it("keeps the error when saving fails", async () => {
		h.memoryError = ERROR;
		const base = h.invoke.getMockImplementation() as (command: string, args?: unknown) => Promise<unknown>;
		h.invoke.mockImplementation(async (command: string, args?: unknown) => {
			if (command === "memory_set") throw "Gentle Dot cannot save config.json (denied).";
			return base(command, args);
		});
		await openSettings();
		await userEvent.click(await screen.findByRole("button", { name: "Use shared memory" }));
		expect(await screen.findByText("Gentle Dot cannot save config.json (denied).")).toBeInTheDocument();
		expect(screen.getByText(new RegExp(ERROR))).toBeInTheDocument();
		expect(screen.queryByRole("switch", { name: "Private memory" })).toBeNull();
	});
});

describe("voice language (S30.6)", () => {
	it("does not offer macOS voice language on Windows", async () => {
		vi.spyOn(navigator, "userAgent", "get").mockReturnValue("Windows NT 10.0");
		await openSettings();
		expect(screen.queryByRole("combobox", { name: "Voice language" })).toBeNull();
	});
	it("defaults to the system language and remembers the one chosen for macOS speech", async () => {
		await openSettings();
		const picker = screen.getByRole("combobox", { name: "Voice language" });
		expect(picker).toHaveValue("");
		await userEvent.selectOptions(picker, "es-ES");
		expect(localStorage.getItem("gentle-dot-voice-language")).toBe("es-ES");
		await userEvent.selectOptions(picker, "");
		expect(localStorage.getItem("gentle-dot-voice-language")).toBeNull();
	});
});

describe("changing the shortcut (S33.2, S33.3)", () => {
	it("records the next combination and applies it", async () => {
		await startRecording();
		fireEvent.keyDown(window, { key: "˚", code: "KeyK", altKey: true, ctrlKey: true });
		await waitFor(() => expect(invoked("shortcut_set")).toHaveLength(1));
		expect(invoked("shortcut_set")[0]?.[1]).toEqual({ shortcut: "Ctrl+Alt+K" });
		expect(await screen.findByText("⌃⌥K")).toBeInTheDocument();
		expect(screen.getByRole("status")).toHaveTextContent("Saved. It works right away.");
	});

	it("shows that the change is pending until the app answers", async () => {
		let answer: (value: unknown) => void = () => {};
		h.setResult = () => new Promise((resolve) => (answer = resolve));
		await startRecording();
		fireEvent.keyDown(window, { key: "k", code: "KeyK", metaKey: true, shiftKey: true });
		expect(await screen.findByRole("status")).toHaveTextContent("Applying ⇧⌘K…");
		await act(async () => answer({ shortcut: "Shift+Super+K" }));
		expect(screen.getByRole("status")).toHaveTextContent("Saved. It works right away.");
	});

	it("Esc cancels recording without hiding the panel", async () => {
		await startRecording();
		fireEvent.keyDown(window, { key: "Escape", code: "Escape" });
		await waitFor(() => expect(screen.queryByText(/Press the new shortcut/)).toBeNull());
		expect(invoked("hide_panel")).toHaveLength(0);
		expect(invoked("shortcut_set")).toHaveLength(0);
		expect(screen.getByText("⌥ Space")).toBeInTheDocument();
		// Not recording any more: the next Esc hides the panel as usual.
		fireEvent.keyDown(window, { key: "Escape", code: "Escape" });
		expect(invoked("hide_panel")).toHaveLength(1);
	});

	it("keys pressed while recording do nothing else in the panel", async () => {
		await startRecording();
		// ⌘⇧F would toggle full screen.
		fireEvent.keyDown(window, { key: "f", code: "KeyF", metaKey: true, shiftKey: true });
		await waitFor(() => expect(invoked("shortcut_set")).toHaveLength(1));
		expect(invoked("set_panel_fullscreen")).toHaveLength(0);
	});

	it("keeps recording while only modifiers are held", async () => {
		await startRecording();
		fireEvent.keyDown(window, { key: "Alt", code: "AltLeft", altKey: true });
		expect(screen.getByText(/Press the new shortcut/)).toBeInTheDocument();
		expect(invoked("shortcut_set")).toHaveLength(0);
	});

	it("shows the app's reason when it refuses a shortcut and keeps the current one", async () => {
		h.setResult = async () => {
			throw "That shortcut is taken by the system or another app.";
		};
		await startRecording();
		fireEvent.keyDown(window, { key: " ", code: "Space", metaKey: true });
		expect(await screen.findByRole("alert")).toHaveTextContent(
			"That shortcut is taken by the system or another app.",
		);
		expect(screen.getByText("⌥ Space")).toBeInTheDocument();
	});

	it("resets to the default shortcut", async () => {
		h.shortcut = "Shift+Super+K";
		await openSettings();
		await screen.findByText("⇧⌘K");
		await userEvent.click(screen.getByRole("button", { name: "Reset to default" }));
		await waitFor(() => expect(invoked("shortcut_set")).toHaveLength(1));
		expect(invoked("shortcut_set")[0]?.[1]).toEqual({ shortcut: "Alt+Space" });
		expect(await screen.findByText("⌥ Space")).toBeInTheDocument();
		expect(screen.getByRole("button", { name: "Reset to default" })).toBeDisabled();
	});
});

describe("the microphone (S1, S3, S4)", () => {
	it("starts on the system default, which is always the first choice", async () => {
		const { picker } = await openMicrophone();
		expect(picker).toHaveValue("");
		expect(
			within(picker)
				.getAllByRole("option")
				.map((option) => option.textContent),
		).toEqual(["System default", "MacBook Pro Microphone", "Shure MV7"]);
	});

	it("renders with no devices yet, as the first release reports them", async () => {
		h.devices = [];
		const { picker } = await openMicrophone();
		expect(picker).toHaveValue("");
		expect(within(picker).getAllByRole("option")).toHaveLength(1);
	});

	it("shows the stored device by its name, selected by its UID", async () => {
		h.chosen = "uid-2";
		const { picker } = await openMicrophone();
		expect(picker).toHaveValue("uid-2");
		expect(within(picker).getByRole("option", { name: "Shure MV7" })).toHaveProperty("selected", true);
	});

	it("saves the choice by UID and says when it applies", async () => {
		const { section, picker } = await openMicrophone();
		await userEvent.selectOptions(picker, "uid-2");
		await waitFor(() => expect(invoked("voice_input_set")).toHaveLength(1));
		expect(invoked("voice_input_set")[0]?.[1]).toEqual({ uid: "uid-2" });
		expect(within(section).getByRole("status")).toHaveTextContent("Saved. It applies to the next recording.");
		expect(picker).toHaveValue("uid-2");

		// The system-default option is the reset: no button, `null` follows the system again.
		await userEvent.selectOptions(picker, "");
		await waitFor(() => expect(invoked("voice_input_set")).toHaveLength(2));
		expect(invoked("voice_input_set")[1]?.[1]).toEqual({ uid: null });
	});

	it("shows the app's reason when it refuses the choice and keeps the current one", async () => {
		h.inputSetResult = async () => {
			throw "That microphone is no longer connected.";
		};
		const { section, picker } = await openMicrophone();
		await userEvent.selectOptions(picker, "uid-2");
		expect(await within(section).findByRole("alert")).toHaveTextContent(
			"That microphone is no longer connected.",
		);
		expect(picker).toHaveValue("");
	});

	it("warns when the stored device is gone, without clearing the choice (S3)", async () => {
		h.chosen = "uid-gone";
		const { section, picker } = await openMicrophone();
		expect(within(section).getByRole("alert")).toHaveTextContent(
			"The chosen microphone is not connected. The system default is used instead.",
		);
		// Nothing is blocked and nothing is rewritten: the browser falls back to the default
		// option because the stored UID is not offered; the choice itself stays stored.
		expect(picker).toHaveValue("");
		expect(invoked("voice_input_set")).toHaveLength(0);
		await userEvent.selectOptions(picker, "uid-1");
		await waitFor(() => expect(invoked("voice_input_set")).toHaveLength(1));
	});

	it("follows the system instead of the snapshot it read when it opened (S1)", async () => {
		const { picker } = await openMicrophone();
		expect(
			within(picker)
				.getAllByRole("option")
				.map((option) => option.textContent),
		).toEqual(["System default", "MacBook Pro Microphone", "Shure MV7"]);
		// A headset is connected or paired and the app pushes the whole list again.
		await push("voice://devices", {
			devices: [...h.devices, { uid: "uid-3", name: "AirPods Pro" }],
			chosen: null,
			default: "uid-3",
		});
		expect(
			within(picker)
				.getAllByRole("option")
				.map((option) => option.textContent),
		).toEqual(["System default", "MacBook Pro Microphone", "Shure MV7", "AirPods Pro"]);
		expect(invoked("voice_input_set")).toHaveLength(0);
	});

	it("warns as soon as a pushed list loses the chosen device (S3)", async () => {
		h.chosen = "uid-2";
		const { section, picker } = await openMicrophone();
		expect(picker).toHaveValue("uid-2");
		await push("voice://devices", {
			devices: [{ uid: "uid-1", name: "MacBook Pro Microphone" }],
			chosen: "uid-2",
			default: "uid-1",
		});
		expect(await within(section).findByRole("alert")).toHaveTextContent(
			"The chosen microphone is not connected. The system default is used instead.",
		);
		// The choice stays stored and nothing is asked again: the recording falls back on its own.
		expect(invoked("voice_input_set")).toHaveLength(0);
	});
});

describe("how a microphone is shown (S4)", () => {
	it("labels a device by its trimmed name, never by its UID", () => {
		expect(deviceLabel({ uid: "uid-1", name: "  Shure MV7  " })).toBe("Shure MV7");
		expect(deviceLabel({ uid: "uid-2", name: "   " })).toBe("Unnamed microphone");
	});

	it("knows when a stored choice is gone and what the select shows", () => {
		const devices = [{ uid: "uid-1", name: "Built-in" }];
		expect(missingChoice({ devices, chosen: null, default: "uid-1" })).toBe(false);
		expect(missingChoice({ devices, chosen: "uid-1", default: "uid-1" })).toBe(false);
		expect(missingChoice({ devices, chosen: "uid-gone", default: "uid-1" })).toBe(true);
		// No devices yet: nothing can have gone missing.
		expect(missingChoice({ devices: [], chosen: "uid-gone", default: null })).toBe(false);
		expect(deviceValue({ devices, chosen: null, default: "uid-1" })).toBe("");
		expect(deviceValue({ devices, chosen: "uid-1", default: "uid-1" })).toBe("uid-1");
	});
});

describe("continuous voice mode (S1, S7)", () => {
	async function openContinuous() {
		await openSettings();
		return screen.findByRole("region", { name: "Continuous voice mode" });
	}

	it("shows the toggle off by default and turns it on through the app", async () => {
		const section = await openContinuous();
		const toggle = within(section).getByRole("checkbox", { name: "Continuous voice mode" });
		await waitFor(() => expect(toggle).toBeEnabled());
		expect(toggle).not.toBeChecked();
		expect(within(section).queryByLabelText("End-of-turn silence (ms)")).toBeNull();
		await userEvent.click(toggle);
		await waitFor(() => expect(invoked("voice_continuous_set")).toHaveLength(1));
		expect(invoked("voice_continuous_set")[0]?.[1]).toEqual({ enabled: true });
		await waitFor(() => expect(toggle).toBeChecked());
	});

	it("disables the toggle and shows why when no local recognizer is available", async () => {
		h.continuousAvailable = false;
		h.continuousReason = "Download the local voice model in Connectors.";
		const section = await openContinuous();
		const toggle = within(section).getByRole("checkbox", { name: "Continuous voice mode" });
		await waitFor(() => expect(toggle).toBeDisabled());
		expect(within(section).getByText("Download the local voice model in Connectors.")).toBeInTheDocument();
	});

	it("shows the app's reason when enabling is refused", async () => {
		h.continuousSetResult = async () => {
			throw "No local speech recognizer is available.";
		};
		const section = await openContinuous();
		const toggle = within(section).getByRole("checkbox", { name: "Continuous voice mode" });
		await waitFor(() => expect(toggle).toBeEnabled());
		await userEvent.click(toggle);
		expect(await within(section).findByRole("alert")).toHaveTextContent(
			"No local speech recognizer is available.",
		);
		expect(toggle).not.toBeChecked();
	});

	it("exposes and saves the two timings when enabled", async () => {
		h.continuousEnabled = true;
		const section = await openContinuous();
		const silence = within(section).getByLabelText("End-of-turn silence (ms)");
		const idle = within(section).getByLabelText("Idle close (ms)");
		await waitFor(() => expect(silence).toHaveValue(700));
		expect(idle).toHaveValue(20_000);
		fireEvent.change(silence, { target: { value: "900" } });
		fireEvent.change(idle, { target: { value: "30000" } });
		await userEvent.click(within(section).getByRole("button", { name: "Save timings" }));
		await waitFor(() => expect(invoked("voice_continuous_set")).toHaveLength(1));
		expect(invoked("voice_continuous_set")[0]?.[1]).toEqual({ silenceMs: 900, idleMs: 30_000 });
		expect(h.silenceMs).toBe(900);
		expect(h.idleMs).toBe(30_000);
	});

	it("starts with Speak replies aloud unchecked, turns it on, and follows the returned status", async () => {
		h.continuousEnabled = true;
		const section = await openContinuous();
		const speak = within(section).getByLabelText("Speak replies aloud");
		await waitFor(() => expect(speak).toBeEnabled());
		expect(speak).not.toBeChecked();
		await userEvent.click(speak);
		await waitFor(() => expect(invoked("voice_continuous_set")).toHaveLength(1));
		expect(invoked("voice_continuous_set")[0]?.[1]).toEqual({ speak: true });
		await waitFor(() => expect(speak).toBeChecked());
		expect(h.speak).toBe(true);
		expect(within(section).getByRole("status")).toHaveTextContent("Saved. It applies right away.");
	});

	it("treats a status without a speak key as unchecked", async () => {
		h.continuousEnabled = true;
		const base = h.invoke.getMockImplementation() as (command: string, args?: unknown) => Promise<unknown>;
		h.invoke = vi.fn(async (command: string, args?: unknown) => {
			if (command === "voice_continuous_status")
				return { enabled: true, available: true, silenceMs: 700, idleMs: 20_000 };
			return base(command, args);
		});
		const section = await openContinuous();
		const speak = within(section).getByLabelText("Speak replies aloud");
		await waitFor(() => expect(speak).toBeEnabled());
		expect(speak).not.toBeChecked();
	});

	it("reflects the speak value the app returns from voice_continuous_set", async () => {
		h.continuousEnabled = true;
		h.speak = false;
		h.continuousSetResult = async () => ({
			enabled: true,
			available: true,
			speak: false,
			silenceMs: 700,
			idleMs: 20_000,
		});
		const section = await openContinuous();
		const speak = within(section).getByLabelText("Speak replies aloud");
		await waitFor(() => expect(speak).toBeEnabled());
		expect(speak).not.toBeChecked();
		await userEvent.click(speak);
		await waitFor(() => expect(invoked("voice_continuous_set")[0]?.[1]).toEqual({ speak: true }));
		await waitFor(() => expect(speak).not.toBeChecked());
	});
});
