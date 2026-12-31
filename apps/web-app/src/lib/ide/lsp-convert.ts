/**
 * Pure LSP-to-editor conversion helpers shared by the provider bridge
 * and its unit tests. Kept free of Monaco and Svelte runtime imports so
 * the mapping rules stay testable in a plain node environment.
 */

export interface LspPosition {
	line: number;
	character: number;
}

export interface LspRange {
	start: LspPosition;
	end: LspPosition;
}

export type FoldingKind = 'comment' | 'imports' | 'region';

/** Map an LSP folding range kind string onto the editor's known kinds. */
export function foldingKindFor(kind: unknown): FoldingKind | null {
	if (kind === 'comment' || kind === 'imports' || kind === 'region') return kind;
	return null;
}

export interface SemanticTokensEditLike {
	start: number;
	deleteCount: number;
	data?: Uint32Array | number[];
}

/**
 * Apply LSP semantic-token edits to the previously returned data array.
 * Returns null when an edit points outside the current buffer so the
 * caller can fall back to a full request.
 */
export function applySemanticTokenEdits(
	data: Uint32Array,
	edits: ReadonlyArray<SemanticTokensEditLike>,
): Uint32Array | null {
	let current = Array.from(data);
	for (const edit of edits) {
		const { start, deleteCount, data: insertData } = edit;
		if (!Number.isInteger(start) || !Number.isInteger(deleteCount)) return null;
		if (start < 0 || deleteCount < 0 || start + deleteCount > current.length) return null;
		const insert = insertData ? Array.from(insertData) : [];
		current = [...current.slice(0, start), ...insert, ...current.slice(start + deleteCount)];
	}
	return Uint32Array.from(current);
}

const DECLARATION_PATTERN =
	'^\\s*(?:(?:export|default|pub(?:\\([^)]*\\))?|private|public|protected|static|async|declare|abstract|final|readonly|unsafe|extern)\\s+)*(?:fn|func|def|function|class|interface|type|struct|enum|trait|const|let|var|namespace|module|impl|macro_rules!|object|record|protocol|extension|union)\\s+(?:<[^>]*>\\s*)?(?:mut\\s+)?';

function escapeRegExp(text: string): string {
	return text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

/**
 * Find a same-file declaration for `word` using a light keyword regex.
 * Returns the identifier range of the closest declaration, or null.
 */
export function sameFileDefinitionRange(
	text: string,
	word: string,
	positionLine: number,
): LspRange | null {
	if (!word) return null;
	const pattern = new RegExp(`${DECLARATION_PATTERN}(${escapeRegExp(word)})\\b`);
	const lines = text.split('\n');
	let best: { line: number; character: number } | null = null;
	let bestDistance = Number.POSITIVE_INFINITY;
	for (let line = 0; line < lines.length; line += 1) {
		const match = pattern.exec(lines[line]);
		if (!match) continue;
		const character = match.index + match[0].length - match[1].length;
		const distance = Math.abs(line - positionLine);
		if (distance < bestDistance) {
			bestDistance = distance;
			best = { line, character };
		}
	}
	if (!best) return null;
	return {
		start: { line: best.line, character: best.character },
		end: { line: best.line, character: best.character + word.length },
	};
}

/** Normalize an LSP diagnostic code (string, number, or object) to text. */
export function lspDiagnosticCode(code: unknown): string | undefined {
	if (typeof code === 'string' && code.length > 0) return code;
	if (typeof code === 'number' && Number.isFinite(code)) return String(code);
	if (code !== null && typeof code === 'object') {
		const value = (code as { value?: unknown }).value;
		if (typeof value === 'string' && value.length > 0) return value;
		if (typeof value === 'number' && Number.isFinite(value)) return String(value);
	}
	return undefined;
}

/** Keep LSP diagnostic tags (1 unnecessary, 2 deprecated). */
export function lspDiagnosticTags(tags: unknown): number[] | undefined {
	if (!Array.isArray(tags)) return undefined;
	const kept = tags.filter((tag): tag is number => tag === 1 || tag === 2);
	return kept.length > 0 ? kept : undefined;
}

/** Map LSP DocumentHighlightKind (1 text, 2 read, 3 write) to Monaco's 0-based enum. */
export function documentHighlightKind(kind: unknown): 0 | 1 | 2 {
	if (kind === 2) return 1;
	if (kind === 3) return 2;
	return 0;
}
