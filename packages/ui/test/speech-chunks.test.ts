import { describe, expect, it } from "vitest";
import { takeSentences } from "../src/speech-chunks.ts";

/** Splitting a streaming reply into sentences worth reading aloud (S6). */
describe("splitting reply text into spoken sentences", () => {
	it("emits complete sentences in order and keeps the trailing text as remainder", () => {
		const { sentences, rest } = takeSentences(
			"First sentence is here. Second sentence is also here! trailing",
		);
		expect(sentences).toEqual(["First sentence is here.", "Second sentence is also here!"]);
		expect(rest).toBe(" trailing");
	});

	it("waits for more text when a chunk is short or has no terminator", () => {
		expect(takeSentences("Short.")).toEqual({ sentences: [], rest: "Short." });
		expect(takeSentences("Short. Still being written")).toEqual({
			sentences: [],
			rest: "Short. Still being written",
		});
		expect(takeSentences("A whole sentence with no stop")).toEqual({
			sentences: [],
			rest: "A whole sentence with no stop",
		});
	});

	it("does not split decimals or common abbreviations", () => {
		const { sentences, rest } = takeSentences(
			"The value is 3.14 today and it works. Mr. Smith is here too.",
		);
		expect(sentences).toEqual([
			"The value is 3.14 today and it works.",
			"Mr. Smith is here too.",
		]);
		expect(rest).toBe("");
	});

	it("flushes the remainder when the reply ends", () => {
		expect(takeSentences("Short.", true)).toEqual({ sentences: ["Short."], rest: "" });
		expect(takeSentences("Hello", true)).toEqual({ sentences: ["Hello"], rest: "" });
		expect(takeSentences("", true)).toEqual({ sentences: [], rest: "" });
	});

	it("splits on newlines too", () => {
		const { sentences, rest } = takeSentences("First line is complete\nSecond line");
		expect(sentences).toEqual(["First line is complete"]);
		expect(rest).toBe("Second line");
	});

	it("returns nothing for empty or whitespace input", () => {
		expect(takeSentences("")).toEqual({ sentences: [], rest: "" });
		expect(takeSentences("   ")).toEqual({ sentences: [], rest: "" });
		expect(takeSentences("   ", true)).toEqual({ sentences: [], rest: "" });
	});
});
