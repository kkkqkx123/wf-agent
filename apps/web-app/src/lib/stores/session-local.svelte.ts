import { browser } from '$app/env';
import type {
	ImageAttachment,
	MessageAttachment,
	OutgoingMessage,
	PastedPart,
} from '#lib/types/models';

/** Draft key for a composer that has not produced a loop yet. */
export const NEW_SESSION = 'new';

const TITLES_KEY = 'wf-session-titles';
const RECENTS_KEY = 'wf-session-recents';
const DRAFTS_KEY = 'wf-session-drafts';
const DRAFT_ATTACHMENTS_KEY = 'wf-session-draft-attachments';
const DRAFT_IMAGES_KEY = 'wf-session-draft-images';
const DRAFT_PASTED_KEY = 'wf-session-draft-pasted';
const DRAFT_QUEUES_KEY = 'wf-session-draft-queues';

export const RECENT_LIMIT = 12;

/** Upper bound on persisted draft image payloads per session. Larger stages
 * stay memory-only so base64 drafts cannot exhaust the storage quota. */
export const DRAFT_IMAGES_PERSIST_LIMIT = 300_000;

/** Upper bound on persisted queued-message image payloads per session.
 * Larger queues stay memory-only for the same quota reason as images. */
export const DRAFT_QUEUES_PERSIST_LIMIT = 300_000;

function readRecord(key: string): Record<string, string> {
	if (!browser) return {};
	try {
		const raw = localStorage.getItem(key);
		return raw ? (JSON.parse(raw) as Record<string, string>) : {};
	} catch {
		return {};
	}
}

function readList(key: string): string[] {
	if (!browser) return [];
	try {
		const raw = localStorage.getItem(key);
		return raw ? (JSON.parse(raw) as string[]) : [];
	} catch {
		return [];
	}
}

function readFileRecord(key: string): Record<string, MessageAttachment[]> {
	if (!browser) return {};
	try {
		const raw = localStorage.getItem(key);
		const parsed = raw ? (JSON.parse(raw) as Record<string, unknown>) : {};
		const next: Record<string, MessageAttachment[]> = {};
		for (const [id, value] of Object.entries(parsed)) {
			if (!Array.isArray(value)) continue;
			const files = (value as unknown[]).filter(
				(item): item is MessageAttachment =>
					typeof item === 'object' &&
					item !== null &&
					typeof (item as { name?: unknown }).name === 'string' &&
					typeof (item as { content?: unknown }).content === 'string',
			);
			if (files.length > 0) next[id] = files;
		}
		return next;
	} catch {
		return {};
	}
}

function readPastedRecord(key: string): Record<string, PastedPart[]> {
	if (!browser) return {};
	try {
		const raw = localStorage.getItem(key);
		const parsed = raw ? (JSON.parse(raw) as Record<string, unknown>) : {};
		const next: Record<string, PastedPart[]> = {};
		for (const [id, value] of Object.entries(parsed)) {
			if (!Array.isArray(value)) continue;
			const parts = (value as unknown[]).filter(
				(item): item is PastedPart =>
					typeof item === 'object' &&
					item !== null &&
					typeof (item as { index?: unknown }).index === 'number' &&
					(item as { index: number }).index > 0 &&
					typeof (item as { label?: unknown }).label === 'string' &&
					typeof (item as { body?: unknown }).body === 'string',
			);
			if (parts.length > 0) next[id] = parts;
		}
		return next;
	} catch {
		return {};
	}
}

function readImageRecord(key: string): Record<string, ImageAttachment[]> {
	if (!browser) return {};
	try {
		const raw = localStorage.getItem(key);
		const parsed = raw ? (JSON.parse(raw) as Record<string, unknown>) : {};
		const next: Record<string, ImageAttachment[]> = {};
		for (const [id, value] of Object.entries(parsed)) {
			if (!Array.isArray(value)) continue;
			const images = (value as unknown[]).filter(
				(item): item is ImageAttachment =>
					typeof item === 'object' &&
					item !== null &&
					typeof (item as { name?: unknown }).name === 'string' &&
					typeof (item as { dataUrl?: unknown }).dataUrl === 'string',
			);
			if (images.length > 0) next[id] = images;
		}
		return next;
	} catch {
		return {};
	}
}

function isOutgoingMessage(value: unknown): value is OutgoingMessage {
	if (typeof value !== 'object' || value === null) return false;
	const message = value as { text?: unknown; attachments?: unknown; images?: unknown };
	return (
		typeof message.text === 'string' &&
		Array.isArray(message.attachments) &&
		Array.isArray(message.images)
	);
}

function readQueueRecord(key: string): Record<string, OutgoingMessage[]> {
	if (!browser) return {};
	try {
		const raw = localStorage.getItem(key);
		const parsed = raw ? (JSON.parse(raw) as Record<string, unknown>) : {};
		const next: Record<string, OutgoingMessage[]> = {};
		for (const [id, value] of Object.entries(parsed)) {
			if (!Array.isArray(value)) continue;
			const messages = (value as unknown[]).filter(isOutgoingMessage);
			if (messages.length > 0) next[id] = messages;
		}
		return next;
	} catch {
		return {};
	}
}

function write(key: string, value: unknown): void {
	if (!browser) return;
	try {
		localStorage.setItem(key, JSON.stringify(value));
	} catch {
		// Storage may be unavailable; the store still works in memory.
	}
}

/**
 * Local session conventions the backend does not model: display titles,
 * recently opened ids and unsent composer drafts.
 */
export class SessionLocalState {
	private titles = $state<Record<string, string>>(readRecord(TITLES_KEY));
	private recents = $state<string[]>(readList(RECENTS_KEY));
	private draftTexts = $state<Record<string, string>>(readRecord(DRAFTS_KEY));
	private draftFiles = $state<Record<string, MessageAttachment[]>>(
		readFileRecord(DRAFT_ATTACHMENTS_KEY),
	);
	private draftImageMap = $state<Record<string, ImageAttachment[]>>(
		readImageRecord(DRAFT_IMAGES_KEY),
	);
	private draftPastedMap = $state<Record<string, PastedPart[]>>(
		readPastedRecord(DRAFT_PASTED_KEY),
	);
	private draftQueues = $state<Record<string, OutgoingMessage[]>>(
		readQueueRecord(DRAFT_QUEUES_KEY),
	);

	get recentIds(): string[] {
		return this.recents;
	}

	get draftIds(): string[] {
		return Object.keys(this.draftTexts).filter(
			(id) =>
				id !== NEW_SESSION &&
				(this.draftTexts[id].trim() !== '' ||
					(this.draftFiles[id]?.length ?? 0) > 0 ||
					(this.draftImageMap[id]?.length ?? 0) > 0),
		);
	}

	label(id: string): string {
		return this.titles[id] ?? id;
	}

	/** Whether a display title was recorded for the session. */
	hasTitle(id: string): boolean {
		return this.titles[id] !== undefined;
	}

	/** First user message names the session; a recorded title is never rewritten. */
	recordTitle(id: string, content: string): void {
		if (this.titles[id]) return;
		const line = content.trim().split('\n', 1)[0];
		if (!line) return;
		this.titles = { ...this.titles, [id]: line.slice(0, 60) };
		write(TITLES_KEY, this.titles);
	}

	/**
	 * Apply a server-confirmed title (LLM generation or manual rename).
	 * Unlike the truncation placeholder this overwrites, so a late LLM
	 * answer can upgrade the first-message label.
	 */
	applyTitle(id: string, title: string): void {
		const line = title.trim().split('\n', 1)[0] ?? '';
		if (!line) return;
		this.titles = { ...this.titles, [id]: line.slice(0, 80) };
		write(TITLES_KEY, this.titles);
	}

	touch(id: string): void {
		// Selecting the session that already heads the recents list must not
		// assign a fresh array: effects call this on every selection, and a new
		// identity would invalidate the same effect forever.
		if (this.recents[0] === id) return;
		const next = [id, ...this.recents.filter((entry) => entry !== id)];
		this.recents = next.slice(0, RECENT_LIMIT);
		write(RECENTS_KEY, this.recents);
	}

	draft(id: string): string {
		return this.draftTexts[id] ?? '';
	}

	setDraft(id: string, text: string): void {
		const next = { ...this.draftTexts };
		if (text.trim()) next[id] = text;
		else if (
			(this.draftFiles[id]?.length ?? 0) === 0 &&
			(this.draftImageMap[id]?.length ?? 0) === 0
		)
			delete next[id];
		else next[id] = text;
		this.draftTexts = next;
		write(DRAFTS_KEY, next);
	}

	draftAttachments(id: string): MessageAttachment[] {
		return this.draftFiles[id] ?? [];
	}

	setDraftAttachments(id: string, files: MessageAttachment[]): void {
		const next = { ...this.draftFiles };
		if (files.length > 0) next[id] = files;
		else delete next[id];
		this.draftFiles = next;
		write(DRAFT_ATTACHMENTS_KEY, next);
	}

	draftImages(id: string): ImageAttachment[] {
		return this.draftImageMap[id] ?? [];
	}

	setDraftImages(id: string, images: ImageAttachment[]): void {
		const next = { ...this.draftImageMap };
		if (images.length > 0) next[id] = images;
		else delete next[id];
		this.draftImageMap = next;
		// Full data URLs stay memory-only past the persist budget: writing
		// multi-megabyte base64 on every keystroke would exhaust the storage
		// quota and evict unrelated keys, so oversized stages skip persistence.
		const payloadBytes = images.reduce((total, image) => total + image.dataUrl.length, 0);
		if (payloadBytes > DRAFT_IMAGES_PERSIST_LIMIT) {
			try {
				const stored = readImageRecord(DRAFT_IMAGES_KEY);
				delete stored[id];
				write(DRAFT_IMAGES_KEY, stored);
			} catch {
				// Storage may be unavailable; the memory stage still sends.
			}
			return;
		}
		write(DRAFT_IMAGES_KEY, next);
	}

	draftPastedParts(id: string): PastedPart[] {
		return this.draftPastedMap[id] ?? [];
	}

	setDraftPastedParts(id: string, parts: PastedPart[]): void {
		const next = { ...this.draftPastedMap };
		if (parts.length > 0) next[id] = parts;
		else delete next[id];
		this.draftPastedMap = next;
		write(DRAFT_PASTED_KEY, next);
	}

	clearDraftFiles(id: string): void {
		const files = { ...this.draftFiles };
		delete files[id];
		this.draftFiles = files;
		write(DRAFT_ATTACHMENTS_KEY, files);
		const images = { ...this.draftImageMap };
		delete images[id];
		this.draftImageMap = images;
		write(DRAFT_IMAGES_KEY, images);
		const pasted = { ...this.draftPastedMap };
		delete pasted[id];
		this.draftPastedMap = pasted;
		write(DRAFT_PASTED_KEY, pasted);
	}

	draftQueue(id: string): OutgoingMessage[] {
		return this.draftQueues[id] ?? [];
	}

	setDraftQueue(id: string, messages: OutgoingMessage[]): void {
		const next = { ...this.draftQueues };
		if (messages.length > 0) next[id] = messages;
		else delete next[id];
		this.draftQueues = next;
		// Queues carrying large image payloads stay memory-only past the
		// persist budget: writing multi-megabyte base64 on every queue edit
		// would exhaust the storage quota and evict unrelated keys.
		const payloadBytes = messages.reduce(
			(total, message) =>
				total + message.images.reduce((sum, image) => sum + image.dataUrl.length, 0),
			0,
		);
		if (payloadBytes > DRAFT_QUEUES_PERSIST_LIMIT) {
			try {
				const stored = readQueueRecord(DRAFT_QUEUES_KEY);
				delete stored[id];
				write(DRAFT_QUEUES_KEY, stored);
			} catch {
				// Storage may be unavailable; the memory queue still sends.
			}
			return;
		}
		write(DRAFT_QUEUES_KEY, next);
	}
}
