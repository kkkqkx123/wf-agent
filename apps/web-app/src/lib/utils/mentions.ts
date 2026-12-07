export interface TextRun {
	text: string;
	/** Set when this run is a `@kind:value` reference. */
	kind: string | null;
}

/**
 * Reference syntax `@kind:value`. Entity values keep to word characters and
 * dots/dashes; file values may also carry path separators and an optional
 * `#start-end` line segment, matching the CLI mention grammar.
 */
/** Canonical `@kind:value` references plus file-path shorthand such as
 *  `@src/main.rs` or `@src/main.rs#10-20`, mirroring the shared workspace
 *  mention contract. Line ranges use the hash form; a colon suffix stays
 *  accepted as an alias so both surfaces classify the same input. */
const MENTION_PATTERN =
	/(?<![A-Za-z0-9_\\])@([a-z][a-z0-9_]*):([\w./-]+(?:[#:]#?\d+(?:-\d+)?)?)|(?<![A-Za-z0-9_\\])@([\w./-]*[./][\w./-]*(?:[#:]#?\d+(?:-\d+)?)?)/g;

/** Byte-free code mask: true while inside fenced or inline code. */
function codeSpans(text: string): Array<{ start: number; end: number }> {
	const spans: Array<{ start: number; end: number }> = [];
	let inFence = false;
	let fenceStart = -1;
	let inInline = false;
	let inlineStart = -1;
	let i = 0;
	const isEscaped = (pos: number): boolean => {
		let backslashes = 0;
		let cursor = pos - 1;
		while (cursor >= 0 && text[cursor] === '\\') {
			backslashes += 1;
			cursor -= 1;
		}
		return backslashes % 2 === 1;
	};
	while (i < text.length) {
		if (!inInline && text.startsWith('```', i)) {
			if (!inFence) {
				inFence = true;
				fenceStart = i;
			} else {
				spans.push({ start: fenceStart, end: i + 3 });
				inFence = false;
				fenceStart = -1;
			}
			i += 3;
			continue;
		}
		if (!inFence && text[i] === '`' && !isEscaped(i)) {
			if (!inInline) {
				inInline = true;
				inlineStart = i;
			} else {
				spans.push({ start: inlineStart, end: i + 1 });
				inInline = false;
				inlineStart = -1;
			}
			i += 1;
			continue;
		}
		i += 1;
	}
	if (inFence && fenceStart >= 0) spans.push({ start: fenceStart, end: text.length });
	if (inInline && inlineStart >= 0) spans.push({ start: inlineStart, end: text.length });
	return spans;
}

function inCode(at: number, spans: Array<{ start: number; end: number }>): boolean {
	return spans.some((span) => at >= span.start && at < span.end);
}

/** A mention value split into its target and optional 1-based line segment. */
export interface MentionTarget {
	value: string;
	lineStart: number | null;
	lineEnd: number | null;
}

/** Build a canonical entity reference from its backend id. The id is kept
 * verbatim so the reference can be resolved later; only surrounding
 * whitespace is trimmed. */
export function entityMention(kind: string, id: string): string {
	const value = id.trim();
	return value ? `@${kind}:${value}` : `@${kind}`;
}

/**
 * Build a file reference from a path and an optional inclusive line range.
 * Leading `./` and stray `#` are dropped so the reference re-parses cleanly.
 */
export function fileMentionRef(path: string, lineStart?: number, lineEnd?: number): string {
	const clean = path
		.trim()
		.replace(/^\.?\/+/, '')
		.replace(/#/g, '');
	if (!clean) return '@file';
	if (lineStart === undefined) return `@file:${clean}`;
	const end = lineEnd ?? lineStart;
	return end === lineStart ? `@file:${clean}#${lineStart}` : `@file:${clean}#${lineStart}-${end}`;
}

/** A file mention split into its workspace-relative target and 1-based line segment. */
export interface MentionFileTarget {
	path: string;
	lineStart: number | null;
	lineEnd: number | null;
}

/**
 * Resolve the file target behind a rendered badge. Accepts both the canonical
 * `@file:path#start-end` form and the `@path/with/slash` shorthand; every
 * other kind (workflow, tool, …) resolves to null.
 */
export function resolveMentionFileTarget(text: string, kind: string): MentionFileTarget | null {
	if (kind !== 'file') return null;
	let raw = text.trim();
	if (!raw.startsWith('@')) return null;
	raw = raw.slice(1);
	if (raw.startsWith('file:')) raw = raw.slice('file:'.length);
	else if (raw.startsWith('file')) {
		const rest = raw.slice('file'.length);
		if (rest === '') return null;
		if (!rest.startsWith(':')) return null;
		raw = rest.slice(1);
	}
	raw = raw.replace(/^\.?\/+/, '');
	if (!raw) return null;
	const target = parseMentionValue(raw);
	const path = target.value.replace(/^\.?\/+/, '');
	if (!path || path.includes('\0')) return null;
	return { path, lineStart: target.lineStart, lineEnd: target.lineEnd };
}

/** Split a reference value into its target and line segment. The hash form
 * is canonical; a colon suffix is accepted as an alias through the shared
 * workspace contract. */
export function parseMentionValue(raw: string): MentionTarget {
	const match = /^(.*?)[#:]#?(\d+)(?:-(\d+))?$/.exec(raw);
	if (!match) return { value: raw, lineStart: null, lineEnd: null };
	const start = Number.parseInt(match[2], 10);
	const end = match[3] ? Number.parseInt(match[3], 10) : start;
	return { value: match[1], lineStart: start, lineEnd: end };
}

/** Split message text so mention markers can be rendered as badges. Word
 * internal `@` (mails) and code spans never badge so the highlight matches
 * server injection. */
export function textRuns(text: string): TextRun[] {
	const runs: TextRun[] = [];
	const spans = codeSpans(text);
	let cursor = 0;
	for (const match of text.matchAll(MENTION_PATTERN)) {
		const start = match.index ?? 0;
		if (inCode(start, spans)) continue;
		if (start > cursor) {
			runs.push({ text: text.slice(cursor, start), kind: null });
		}
		// Canonical mentions carry their kind in group 1; file-path
		// shorthand (group 3) has no kind and is classified as `file`,
		// matching the TUI parser.
		const kind = match[1] ?? 'file';
		runs.push({ text: match[0], kind });
		cursor = start + match[0].length;
	}
	if (cursor < text.length || runs.length === 0) {
		runs.push({ text: text.slice(cursor), kind: null });
	}
	return runs;
}
