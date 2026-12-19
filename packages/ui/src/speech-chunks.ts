/**
 * Splits a streaming reply into sentences worth reading aloud (S6). Returns the sentences that
 * are ready to speak and the remainder still waiting for more text. With `final`, the remainder
 * is flushed so the end of a short reply is not swallowed.
 */
export interface SentenceChunks {
	sentences: string[];
	rest: string;
}

/** Shortest piece spoken before the reply ends, so a "Hi." does not become its own clip. */
const MIN_CHUNK = 12;

const ABBREVIATIONS = new Set([
	"e.g",
	"i.e",
	"etc",
	"mr",
	"mrs",
	"ms",
	"dr",
	"prof",
	"sr",
	"sra",
	"vs",
	"fig",
	"st",
	"no",
]);

export function takeSentences(buffer: string, final = false): SentenceChunks {
	const sentences: string[] = [];
	let pendingStart = 0;
	let i = 0;

	const maybeEmit = (end: number) => {
		const text = buffer.slice(pendingStart, end).trim();
		if (!text) {
			pendingStart = end;
			return;
		}
		if (text.length >= MIN_CHUNK) {
			sentences.push(text);
			pendingStart = end;
		}
	};

	while (i < buffer.length) {
		const ch = buffer[i]!;
		if (ch === "\n") {
			maybeEmit(i + 1);
			i++;
			continue;
		}
		if (!isTerminator(ch)) {
			i++;
			continue;
		}
		if (ch === "." && isDecimal(buffer, i)) {
			i++;
			continue;
		}
		if (ch === "." && isAbbreviation(buffer, i)) {
			i++;
			continue;
		}
		let end = i + 1;
		while (end < buffer.length && /["')\]]/.test(buffer[end]!)) end++;
		const next = buffer[end];
		// Only a terminator followed by whitespace (or the end of the text so far) ends a sentence.
		if (next !== undefined && !/\s/.test(next)) {
			i++;
			continue;
		}
		maybeEmit(end);
		i = end;
	}

	if (final) {
		const tail = buffer.slice(pendingStart).trim();
		if (tail) sentences.push(tail);
		return { sentences, rest: "" };
	}
	const rest = buffer.slice(pendingStart);
	return { sentences, rest: rest.trim() ? rest : "" };
}

function isTerminator(ch: string): boolean {
	return ch === "." || ch === "!" || ch === "?" || ch === "…";
}

/** "3.14" and "v1.2" are not sentence ends. */
function isDecimal(buffer: string, dot: number): boolean {
	const before = buffer[dot - 1];
	const after = buffer[dot + 1];
	return before !== undefined && after !== undefined && /\d/.test(before) && /\d/.test(after);
}

/** "Mr." or "e.g." is not a sentence end when it is cheap to tell. */
function isAbbreviation(buffer: string, dot: number): boolean {
	const match = /([A-Za-zÁÉÍÓÚÜÑáéíóúüñ]+)$/.exec(buffer.slice(0, dot));
	if (!match) return false;
	const word = match[1]!.toLowerCase();
	// A single letter is an initial ("J. Smith") or the tail of a dotted abbreviation ("e.g.").
	if (word.length === 1) return true;
	return ABBREVIATIONS.has(word);
}
