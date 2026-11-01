import { describe, expect, it } from "vitest";
import { answerToNotice } from "../src/speech.ts";

const notice = {
	id: "u1",
	role: "user",
	text: "[gentle-dot] Pane w7:pC finished",
	streaming: false,
	notice: true as const,
};
const typed = { id: "u2", role: "user", text: "hola", streaming: false };
const answer = { id: "m1", role: "assistant", text: "El pane w7:pC terminó la tarea.", streaming: false };

describe("answerToNotice", () => {
	it("reads the answer to a notice the daemon injected", () => {
		expect(answerToNotice([notice, answer])).toEqual({ id: "u1", text: answer.text });
	});

	it("never reads the answer to something the user typed", () => {
		expect(answerToNotice([typed, answer])).toBeUndefined();
	});

	it("waits until the answer is finished", () => {
		expect(answerToNotice([notice, { ...answer, streaming: true }])).toBeUndefined();
	});

	it("does not read the same notice twice", () => {
		expect(answerToNotice([notice, answer], "u1")).toBeUndefined();
	});

	it("ignores an answer that belongs to an earlier notice", () => {
		const second = { ...notice, id: "u3", text: "[gentle-dot] Pane w7:pE finished" };
		expect(answerToNotice([notice, answer, second])).toBeUndefined();
	});
});
