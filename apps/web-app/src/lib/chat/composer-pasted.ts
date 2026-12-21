import type { PastedPart } from '#lib/types/models';

/** Folds a paste once it spans this many lines or exceeds this many characters. */
export const PASTE_COLLAPSE_LINES = 3;
export const PASTE_COLLAPSE_CHARS = 150;

const PASTED_PREVIEW_CHARS = 10;
const PASTED_PREVIEW_MAX_CHARS = 64;

const PASTED_TOKEN_RE = /\[Pasted (\d+) ~(\d+) lines(?: \| [^\[\]\n\r]*)?\]/g;

export interface PastedSpan {
	start: number;
	end: number;
	index: number;
	label: string;
}

export interface PastedPartView extends PastedPart {
	lines: number;
	chars: number;
	preview: string;
}

/** Strip terminal escape sequences and control characters, folding CRLF to LF. */
export function sanitizePastedText(text: string): string {
	return text
		.replace(/\r\n?/g, '\n')
		.replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, '')
		.replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, '')
		.replace(/\x1b./g, '')
		.replace(/[\u0000-\u0008\u000b-\u001f\u007f]/g, '');
}

export function textChars(text: string): number {
	return Array.from(text).length;
}

/** Whether a paste body is large enough to fold behind a placeholder. */
export function pasteShouldCollapse(text: string): boolean {
	const trimmed = text.trim();
	if (trimmed === '') return false;
	return trimmed.split('\n').length >= PASTE_COLLAPSE_LINES || textChars(trimmed) > PASTE_COLLAPSE_CHARS;
}

/** Single-line bracket-safe head/tail preview matching the TUI label format. */
export function pastedPreview(body: string): string {
	const normalized = Array.from(body, (char) => {
		if (char === '[') return '(';
		if (char === ']') return ')';
		if (/[\u0000-\u001f\u007f]/.test(char)) return ' ';
		return char;
	})
		.join('')
		.trim()
		.split(/\s+/)
		.filter(Boolean)
		.join(' ');
	if (!normalized) return '';
	const chars = Array.from(normalized);
	const preview =
		chars.length <= PASTED_PREVIEW_CHARS * 2
			? normalized
			: `${chars.slice(0, PASTED_PREVIEW_CHARS).join('')}… …${chars
					.slice(-PASTED_PREVIEW_CHARS)
					.join('')}`;
	return Array.from(preview).slice(0, PASTED_PREVIEW_MAX_CHARS).join('');
}

export function pastedLabel(index: number, body: string): string {
	const lines = body.split('\n').length;
	const preview = pastedPreview(body);
	return preview
		? `[Pasted ${index} ~${lines} lines | ${preview}]`
		: `[Pasted ${index} ~${lines} lines]`;
}

export function describePastedPart(part: PastedPart): PastedPartView {
	return {
		...part,
		lines: part.body.split('\n').length,
		chars: textChars(part.body),
		preview: pastedPreview(part.body),
	};
}

/** Every syntactically valid pasted placeholder in `text`. */
export function pastedSpans(text: string): PastedSpan[] {
	const spans: PastedSpan[] = [];
	PASTED_TOKEN_RE.lastIndex = 0;
	for (const match of text.matchAll(PASTED_TOKEN_RE)) {
		const start = match.index ?? 0;
		const label = match[0];
		spans.push({
			start,
			end: start + label.length,
			index: Number.parseInt(match[1], 10),
			label,
		});
	}
	return spans;
}

/** Registered spans only, so prose shaped like a label is never treated as a chip. */
export function registeredPastedSpans(text: string, parts: PastedPart[]): PastedSpan[] {
	if (parts.length === 0) return [];
	return pastedSpans(text).filter((span) => parts.some((part) => part.label === span.label));
}

export function expandPastedText(text: string, parts: PastedPart[]): string {
	let out = text;
	for (const part of parts) {
		const at = out.indexOf(part.label);
		if (at < 0) continue;
		out = out.slice(0, at) + part.body + out.slice(at + part.label.length);
	}
	return out;
}

/** Expand a selection range outward when it only partially covers a chip. */
export function atomicPastedRange(
	start: number,
	end: number,
	spans: PastedSpan[],
): { start: number; end: number } {
	let lo = start;
	let hi = end;
	for (const span of spans) {
		if (span.start < hi && span.end > lo) {
			lo = Math.min(lo, span.start);
			hi = Math.max(hi, span.end);
		}
	}
	return { start: lo, end: hi };
}
