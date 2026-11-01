/** Turns a Markdown reply into plain text worth reading aloud: no code, links, or markup. */
export function speakableText(markdown: string): string {
	return (
		markdown
			.replace(/```[\s\S]*?(```|$)/g, " ")
			.replace(/`[^`\n]*`/g, "")
			.replace(/!\[[^\]]*\]\([^)]*\)/g, "")
			.replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
			.replace(/https?:\/\/\S+/g, "")
			.replace(/<[^>]+>/g, "")
			.replace(/^\s{0,3}(#{1,6}|>|[-*+]|\d+[.)])\s+/gm, "")
			.replace(/[*_~|]/g, "")
			.replace(/^\s*-{3,}\s*$/gm, "")
			.replace(/\s+/g, " ")
			// A space left where something was removed, before punctuation.
			.replace(/\s+([.,;:!?])/g, "$1")
			.trim()
	);
}

/** A system voice for the language (`es`), preferring the full locale the user chose (`es-ES`). */
export function pickVoice<V extends { lang: string }>(
	voices: readonly V[],
	language: string,
	preferred = "",
): V | undefined {
	const matching = voices.filter((v) => v.lang.toLowerCase().startsWith(language));
	return matching.find((v) => v.lang.toLowerCase() === preferred.toLowerCase()) ?? matching[0];
}
