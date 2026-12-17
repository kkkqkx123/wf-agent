/** Cross-session input history for the web composer. */

import { directoryNamespace, resolveDirectory } from '#lib/api/workspace';

export const COMPOSER_HISTORY_LIMIT = 200;

export const COMPOSER_HISTORY_KEY = 'wf-composer-history-v1';

/**
 * Storage key for one workspace: a namespace suffix derived from the
 * resolved workspace directory keeps prompts isolated between workspaces
 * sharing one browser profile. Directory-less mode yields the bare key so
 * previous single-workspace histories keep working.
 */
export function composerHistoryKey(): string {
	let namespace = '';
	try {
		namespace = directoryNamespace(resolveDirectory());
	} catch {
		namespace = '';
	}
	return `${COMPOSER_HISTORY_KEY}${namespace}`;
}

/** Trimmed entry, empty when the input carries no recallable text. */
export function normalizeHistoryEntry(text: string): string {
	return text.trim();
}

/**
 * Append one entry to an oldest-first list. Empty inputs and consecutive
 * duplicates are skipped; overflow drops the oldest entry.
 */
export function pushHistoryEntry(entries: string[], text: string): string[] {
	const normalized = normalizeHistoryEntry(text);
	if (!normalized) return entries;
	if (entries.length > 0 && entries[entries.length - 1] === normalized) return entries;
	const next = [...entries, normalized];
	if (next.length > COMPOSER_HISTORY_LIMIT) {
		return next.slice(next.length - COMPOSER_HISTORY_LIMIT);
	}
	return next;
}

function storageAvailable(): boolean {
	try {
		return typeof localStorage !== 'undefined';
	} catch {
		return false;
	}
}

/** Best-effort load of the persisted history tail. Missing or corrupt reads as empty. */
export function loadComposerHistory(): string[] {
	if (!storageAvailable()) return [];
	try {
		const raw = localStorage.getItem(composerHistoryKey());
		if (!raw) return [];
		const parsed: unknown = JSON.parse(raw);
		if (!Array.isArray(parsed)) return [];
		const cleaned = (parsed as unknown[])
			.filter((item): item is string => typeof item === 'string')
			.map((item) => item.trim())
			.filter((item) => item !== '');
		if (cleaned.length > COMPOSER_HISTORY_LIMIT) {
			return cleaned.slice(cleaned.length - COMPOSER_HISTORY_LIMIT);
		}
		return cleaned;
	} catch {
		return [];
	}
}

/** Best-effort persist of the history tail. Storage failures never surface. */
export function saveComposerHistory(entries: string[]): void {
	if (!storageAvailable()) return;
	try {
		localStorage.setItem(composerHistoryKey(), JSON.stringify(entries));
	} catch {
		// Quota or privacy mode: memory history still serves this session.
	}
}

/**
 * Record one submitted input and persist the result. Returns the new list;
 * callers replace their state with it.
 */
export function recordComposerHistory(entries: string[], text: string): string[] {
	const next = pushHistoryEntry(entries, text);
	if (next !== entries) saveComposerHistory(next);
	return next;
}

/**
 * Remove the recalled entry at a browse position (0 is the most recent).
 * Draft positions and out-of-range positions leave the list unchanged.
 */
export function forgetHistoryEntry(entries: string[], index: HistoryBrowseIndex): string[] {
	if (index < 0 || index >= entries.length) return entries;
	const pos = entries.length - 1 - index;
	const next = [...entries.slice(0, pos), ...entries.slice(pos + 1)];
	saveComposerHistory(next);
	return next;
}

/** Drop all entries and persist the empty list. Returns the empty list. */
export function clearComposerHistory(): string[] {
	saveComposerHistory([]);
	return [];
}

/**
 * Browse position: -1 holds the live draft, 0 is the most recent entry and
 * larger values walk older. Mirrors the ref/pi index direction.
 */
export type HistoryBrowseIndex = number;

/** Entry text for a browse position; null when the position holds the draft. */
export function historyTextAt(entries: string[], index: HistoryBrowseIndex): string | null {
	if (index < 0 || entries.length === 0) return null;
	if (index >= entries.length) return null;
	return entries[entries.length - 1 - index] ?? null;
}

/** Next position for one Up step. Stays at the oldest entry instead of wrapping. */
export function historyPrevIndex(entries: string[], index: HistoryBrowseIndex): HistoryBrowseIndex {
	if (entries.length === 0) return -1;
	if (index < 0) return 0;
	return Math.min(index + 1, entries.length - 1);
}

/** Next position for one Down step. Past the newest entry returns to the draft. */
export function historyNextIndex(index: HistoryBrowseIndex): HistoryBrowseIndex {
	if (index < 0) return -1;
	return index - 1;
}

/** Whether a collapsed caret sits on the first visual line (no newline before it). */
export function isOnFirstLine(text: string, cursor: number): boolean {
	const clamped = Math.max(0, Math.min(cursor, text.length));
	return !text.slice(0, clamped).includes('\n');
}

/** Whether a collapsed caret sits on the last visual line (no newline after it). */
export function isOnLastLine(text: string, cursor: number): boolean {
	const clamped = Math.max(0, Math.min(cursor, text.length));
	return !text.slice(clamped).includes('\n');
}
