import { SvelteMap } from 'svelte/reactivity';
import {
	clearComposerHistory,
	composerHistoryKey,
	forgetHistoryEntry,
	historyNextIndex,
	historyPrevIndex,
	historyTextAt,
	loadComposerHistory,
	recordComposerHistory,
} from '#lib/chat/composer-history';
import { currentMediaLimits, loadMediaLimits, type MediaLimits } from '#lib/config/media';
import { sessions } from '#lib/stores/sessions.svelte';
import { toasts } from '#lib/stores/toast.svelte';
import {
	imageExtMime,
	imageMimeAllowed as isImageMimeAllowed,
	preflightImage,
	stagedDecodedBytes,
} from '#lib/utils/image-preflight';
import { textRuns } from '#lib/utils/mentions';
import {
	describePastedPart,
	expandPastedText as expandPastedBody,
	pasteShouldCollapse,
	pastedLabel,
	sanitizePastedText,
	textChars,
} from '#lib/chat/composer-pasted';
import type {
	ImageAttachment,
	ImageDetail,
	MessageAttachment,
	OutgoingMessage,
	PastedPart,
} from '#lib/types/models';
import { t } from '#lib/i18n';

/** Turn cap shared with the server (`TURN_MENTION_LIMIT` in wf-common):
 * display-only pre-send hint, never blocks sending. */
const MENTION_TURN_LIMIT = 8;

/** Render detail applied to newly staged images; null means provider default. */
const IMAGE_DETAIL_KEY = 'wf-image-detail';
const IMAGE_DETAILS: ImageDetail[] = ['auto', 'low', 'high', 'original'];

function loadImageDetail(): ImageDetail | null {
	try {
		const raw = typeof localStorage !== 'undefined' ? localStorage.getItem(IMAGE_DETAIL_KEY) : null;
		return (IMAGE_DETAILS as string[]).includes(raw ?? '') ? (raw as ImageDetail) : null;
	} catch {
		// Storage may be unavailable; fall back to the provider default.
		return null;
	}
}

/**
 * Draft state for one composer: text, history recall, staged files and the
 * outgoing queue. Each draft key (session id, or `new`) persists separately,
 * so switching sessions keeps what the user typed in both. The outgoing queue
 * is keyed the same way: queued turns always belong to the session that
 * queued them and never leak into another one.
 *
 * Caret placement is left to the editor: text mutations return the caret offset
 * they produced instead of touching the DOM.
 */
export class ComposerDraft {
	draft = $state('');
	attachments = $state<MessageAttachment[]>([]);
	images = $state<ImageAttachment[]>([]);
	pastedParts = $state<PastedPart[]>([]);
	historyIndex = $state(-1);
	imageDetail = $state<ImageDetail | null>(loadImageDetail());
	mediaLimits = $state<MediaLimits>(currentMediaLimits());

	#history = $state<string[]>([]);
	#historyDraft = $state('');
	#historyLoaded = false;
	#historyKey = '';
	#key = $state('');
	/** Queued messages per draft key; the queue follows the same per-key
	 * persistence as the rest of the draft. */
	#queues = new SvelteMap<string, OutgoingMessage[]>();

	readonly mentionChips = $derived(textRuns(this.draft).filter((run) => run.kind !== null));

	/** Registered fold chips still referenced by the draft text. */
	readonly pastedViews = $derived(
		this.pastedParts
			.filter((part) => this.draft.includes(part.label))
			.map(describePastedPart),
	);

	/** Positive when the draft references more distinct entities than the cap. */
	readonly mentionOverLimit = $derived(
		this.mentionChips.reduce(
			(unique, chip) => (unique.includes(chip.text) ? unique : [...unique, chip.text]),
			[] as string[],
		).length - MENTION_TURN_LIMIT,
	);

	readonly historyBrowsing = $derived(this.historyIndex !== -1);

	readonly stagedBudget = $derived.by(() => {
		const imageBytes = stagedDecodedBytes(this.images);
		const attachmentBytes = this.attachments.reduce(
			(total, item) => total + item.content.length,
			0,
		);
		return {
			imageBytes,
			attachmentBytes,
			imageCount: this.images.length,
			attachmentCount: this.attachments.length,
			imageRemaining: Math.max(0, this.mediaLimits.imageTotalLimit - imageBytes),
			attachmentRemaining: Math.max(0, this.mediaLimits.attachmentTotalLimit - attachmentBytes),
		};
	});

	readonly hasContent = $derived(
		this.draft.trim().length > 0 || this.attachments.length > 0 || this.images.length > 0,
	);

	/** Point the composer at a draft key, persisting the one it leaves behind. */
	attach(key: string): void {
		if (this.#key === key) return;
		this.persist();
		this.#key = key;
		this.exitHistory();
		this.draft = sessions.draft(key);
		this.attachments = sessions.draftAttachments(key);
		this.images = sessions.draftImages(key);
		this.pastedParts = sessions.draftPastedParts(key);
		this.#queues.set(key, sessions.draftQueue(key));
	}

	/** Load server-reported media limits; the builtin set applies until then. */
	async loadLimits(): Promise<void> {
		this.mediaLimits = await loadMediaLimits();
	}

	persist(): void {
		if (!this.#key) return;
		sessions.setDraft(this.#key, this.draft);
		sessions.setDraftAttachments(this.#key, this.attachments);
		sessions.setDraftImages(this.#key, this.images);
		sessions.setDraftPastedParts(this.#key, this.pastedParts);
	}

	/** Reset the editor after a send, leaving the persisted draft empty too. */
	clearEditor(): void {
		this.exitHistory();
		this.draft = '';
		this.attachments = [];
		this.images = [];
		this.pastedParts = [];
		if (!this.#key) return;
		sessions.setDraft(this.#key, '');
		sessions.clearDraftFiles(this.#key);
	}

	setImageDetail(next: ImageDetail | null): void {
		this.imageDetail = next;
		try {
			if (next) localStorage.setItem(IMAGE_DETAIL_KEY, next);
			else localStorage.removeItem(IMAGE_DETAIL_KEY);
		} catch {
			// Storage may be unavailable; the detail still applies this session.
		}
	}

	// ---- text edits -------------------------------------------------------

	/** Delete a mention token in place; returns the caret offset to restore. */
	removeMentionAt(start: number, length: number): number {
		this.draft = this.draft.slice(0, start) + this.draft.slice(start + length);
		this.persist();
		return start;
	}

	removeMention(token: string): number | null {
		const index = this.draft.indexOf(token);
		if (index < 0) return null;
		return this.removeMentionAt(index, token.length);
	}

	/** Replace the `@…` fragment behind the caret with a full reference. */
	insertReference(reference: string, caret: number, separator = ' '): number {
		const before = this.draft.slice(0, caret).replace(/(?<![A-Za-z0-9_\\])@[\w./:-]*$/, reference);
		// A full reference is followed by a separator; a bare kind prefix stays
		// open so the value flows straight into the mention.
		const trailing = reference.endsWith(':') ? '' : separator;
		this.draft = `${before}${trailing}${this.draft.slice(caret)}`;
		return before.length + trailing.length;
	}

	/** Offset of a token in the draft, for focusing it in place. */
	offsetOf(token: string): number {
		return this.draft.indexOf(token);
	}

	// ---- folded pastes ---------------------------------------------------

	/** Replace the range with plain text, returning the new caret offset. */
	insertRaw(text: string, start: number, end: number): number {
		const lo = Math.max(0, Math.min(start, this.draft.length));
		const hi = Math.max(lo, Math.min(end, this.draft.length));
		this.draft = this.draft.slice(0, lo) + text + this.draft.slice(hi);
		this.persist();
		return lo + text.length;
	}

	/** Delete the range, returning the caret offset at its start. */
	deleteRange(start: number, end: number): number {
		return this.insertRaw('', start, end);
	}

	/**
	 * Insert pasted text at a selection. Large bodies fold behind a
	 * `[Pasted N ~L lines | preview]` label stored in the side table;
	 * small bodies insert inline. Returns the caret offset to restore.
	 */
	insertPasted(raw: string, start: number, end: number): number {
		const cleaned = sanitizePastedText(raw);
		if (!cleaned.trim()) return start;
		if (!pasteShouldCollapse(cleaned)) return this.insertRaw(cleaned, start, end);
		const body = cleaned.trim();
		const used = this.pastedParts.reduce((total, part) => total + textChars(part.body), 0);
		if (used + textChars(body) > this.mediaLimits.attachmentTotalLimit) {
			toasts.error(t('chat.composer.pastedOverBudget'));
			return this.insertRaw(cleaned, start, end);
		}
		const index = this.pastedParts.reduce((max, part) => Math.max(max, part.index), 0) + 1;
		const label = pastedLabel(index, body);
		this.pastedParts = [...this.pastedParts, { index, label, body }];
		return this.insertRaw(`${label} `, start, end);
	}

	/** Expand one folded paste back into the draft, returning its new caret. */
	expandPasted(index: number): number | null {
		const part = this.pastedParts.find((item) => item.index === index);
		if (!part) return null;
		const at = this.draft.indexOf(part.label);
		if (at < 0) {
			this.prunePastedParts();
			return null;
		}
		this.pastedParts = this.pastedParts.filter((item) => item !== part);
		const caret = this.insertRaw(part.body, at, at + part.label.length);
		return caret;
	}

	/** Remove one folded paste label, dropping its body with it. */
	removePasted(index: number): number | null {
		const part = this.pastedParts.find((item) => item.index === index);
		if (!part) return null;
		const at = this.draft.indexOf(part.label);
		this.pastedParts = this.pastedParts.filter((item) => item !== part);
		if (at < 0) {
			this.persist();
			return null;
		}
		let end = at + part.label.length;
		if (this.draft[end] === ' ') end += 1;
		return this.insertRaw('', at, end);
	}

	/** Text with every registered paste label replaced by its body. */
	expandPastedText(text: string): string {
		return expandPastedBody(text, this.pastedParts);
	}

	/**
	 * Drop parts whose label left the draft and remove a malformed label
	 * fragment so the buffer never keeps half a placeholder after its body
	 * was released.
	 */
	prunePastedParts(): void {
		if (this.pastedParts.length === 0) return;
		let text = this.draft;
		let changed = false;
		const kept: PastedPart[] = [];
		for (const part of this.pastedParts) {
			if (text.includes(part.label)) {
				kept.push(part);
				continue;
			}
			changed = true;
			const marker = `[Pasted ${part.index} `;
			const at = text.indexOf(marker);
			if (at < 0) continue;
			const close = text.indexOf(']', at + marker.length);
			let end = close >= 0 ? close + 1 : Math.min(text.length, at + marker.length + 128);
			if (text[end] === ' ') end += 1;
			text = text.slice(0, at) + text.slice(end);
		}
		if (kept.length !== this.pastedParts.length) {
			this.pastedParts = kept;
			changed = true;
		}
		if (changed) {
			this.draft = text;
			this.persist();
		}
	}

	// ---- history ---------------------------------------------------------

	#ensureHistory(): void {
		const key = composerHistoryKey();
		// Reload lazily when the workspace namespace changed: the composer
		// outlives a workspace switch and must not leak prompts across.
		if (this.#historyLoaded && this.#historyKey === key) return;
		this.#historyLoaded = true;
		this.#historyKey = key;
		this.#history = loadComposerHistory();
	}

	exitHistory(): void {
		this.historyIndex = -1;
		this.#historyDraft = '';
	}

	recordHistory(text: string): void {
		this.#ensureHistory();
		this.#history = recordComposerHistory(this.#history, text);
		this.exitHistory();
	}

	/** Forget the recalled entry; browsing continues on whatever slid into
	 * place, or falls back to the stashed draft when none remains. */
	forgetRecalled(): number | null {
		if (this.historyIndex === -1) return null;
		this.#ensureHistory();
		const next = forgetHistoryEntry(this.#history, this.historyIndex);
		this.#history = next;
		if (next.length === 0 || this.historyIndex >= next.length) {
			this.historyIndex = -1;
			this.draft = this.#historyDraft;
			this.#historyDraft = '';
			this.persist();
			return this.draft.length;
		}
		this.draft = historyTextAt(next, this.historyIndex) ?? '';
		this.persist();
		return this.draft.length;
	}

	clearHistory(): number {
		this.#ensureHistory();
		this.#history = clearComposerHistory();
		this.historyIndex = -1;
		this.draft = this.#historyDraft;
		this.#historyDraft = '';
		this.persist();
		return this.draft.length;
	}

	/** Step through recalled entries; returns the caret offset, or null when
	 * the history cannot move. */
	recall(direction: -1 | 1): number | null {
		this.#ensureHistory();
		if (this.#history.length === 0) return null;
		if (direction === -1) {
			if (this.historyIndex === -1) this.#historyDraft = this.draft;
			const next = historyPrevIndex(this.#history, this.historyIndex);
			if (next === this.historyIndex) return null;
			this.historyIndex = next;
			this.draft = historyTextAt(this.#history, next) ?? '';
		} else {
			if (this.historyIndex === -1) return null;
			const next = historyNextIndex(this.historyIndex);
			this.historyIndex = next;
			this.draft = next === -1 ? this.#historyDraft : (historyTextAt(this.#history, next) ?? '');
			if (next === -1) this.#historyDraft = '';
		}
		this.persist();
		return this.draft.length;
	}

	/** Abandon history browsing and restore the draft it interrupted. */
	abandonHistory(): number | null {
		if (this.historyIndex === -1) return null;
		this.historyIndex = -1;
		this.draft = this.#historyDraft;
		this.#historyDraft = '';
		this.persist();
		return this.draft.length;
	}

	// ---- queue -----------------------------------------------------------

	/** Queue of the attached draft key; each session keeps its own. */
	get queue(): OutgoingMessage[] {
		return this.#queues.get(this.#key) ?? [];
	}

	#persistQueue(): void {
		if (!this.#key) return;
		sessions.setDraftQueue(this.#key, this.#queues.get(this.#key) ?? []);
	}

	enqueue(message: OutgoingMessage): void {
		this.#queues.set(this.#key, [...this.queue, message]);
		this.#persistQueue();
	}

	/** Take the head of the queue after a successful send. */
	shiftQueue(): OutgoingMessage | undefined {
		const current = this.queue;
		const next = current[0];
		if (next === undefined) return undefined;
		this.#queues.set(this.#key, current.slice(1));
		this.#persistQueue();
		return next;
	}

	/** Move a queued message one slot toward the head or tail. */
	moveQueued(index: number, delta: number): void {
		const current = this.queue;
		const target = index + delta;
		if (target < 0 || target >= current.length) return;
		const next = [...current];
		const [item] = next.splice(index, 1);
		next.splice(target, 0, item);
		this.#queues.set(this.#key, next);
		this.#persistQueue();
	}

	/** Pull a queued message back into the editor; its attachments and images
	 * return with it so nothing is lost. */
	editQueued(index: number): void {
		const current = this.queue;
		const item = current[index];
		if (!item) return;
		this.draft = this.draft.trim() ? `${this.draft}\n${item.text}` : item.text;
		this.attachments = [...this.attachments, ...item.attachments];
		this.images = [...this.images, ...(item.images ?? [])];
		this.#queues.set(this.#key, current.filter((_, at) => at !== index));
		this.#persistQueue();
		this.persist();
	}

	removeQueued(index: number): void {
		this.#queues.set(this.#key, this.queue.filter((_, at) => at !== index));
		this.#persistQueue();
	}

	// ---- staged files ----------------------------------------------------

	removeAttachment(index: number): void {
		this.attachments = this.attachments.filter((_, current) => current !== index);
		this.persist();
	}

	removeImage(index: number): void {
		this.images = this.images.filter((_, current) => current !== index);
		this.persist();
	}

	imageMimeAllowed(file: File): boolean {
		return isImageMimeAllowed(file.type, file.name, this.mediaLimits);
	}

	/** Stage dropped, pasted or picked files: images become attachments with a
	 * preview, everything else becomes a text attachment when it reads as text. */
	async addFiles(files: FileList | File[], imagesBlocked: boolean): Promise<void> {
		for (const file of Array.from(files)) {
			if (file.type.startsWith('image/') || this.imageMimeAllowed(file)) {
				if (imagesBlocked) {
					toasts.error(t('chat.session.workflowImagesBlocked'));
					continue;
				}
				if (!this.imageMimeAllowed(file)) {
					toasts.error(
						t('chat.composer.unsupportedImageType', {
							name: file.name || t('chat.composer.pastedImage'),
						}),
					);
					continue;
				}
				this.#stageImage(file);
				continue;
			}
			this.#stageAttachment(file);
		}
	}

	async #stageAttachment(file: File): Promise<void> {
		if (this.attachments.length >= this.mediaLimits.attachmentMaxCount) {
			toasts.error(
				t('chat.composer.tooManyAttachments', { max: this.mediaLimits.attachmentMaxCount }),
			);
			return;
		}
		const stagedBytes = this.attachments.reduce((total, item) => total + item.content.length, 0);
		if (stagedBytes >= this.mediaLimits.attachmentTotalLimit) {
			toasts.error(t('chat.composer.attachmentsOverBudget'));
			return;
		}
		try {
			const text = await file.text();
			if (text.includes('\0')) {
				toasts.error(
					t('chat.composer.binarySkipped', {
						name: file.name || t('chat.composer.pastedText'),
					}),
				);
				return;
			}
			const truncated = text.length > this.mediaLimits.attachmentLimit;
			const originalChars = truncated ? text.length : undefined;
			this.attachments = [
				...this.attachments,
				{
					name: file.name || t('chat.composer.pastedText'),
					content: text.slice(0, this.mediaLimits.attachmentLimit),
					...(truncated ? { truncated: true, originalChars } : {}),
				},
			];
			this.persist();
		} catch {
			toasts.error(
				t('chat.composer.readFailed', {
					name: file.name || t('chat.composer.attachment'),
				}),
			);
		}
	}

	/** Stage one image file: type-checked, size-capped, previewable. */
	#stageImage(file: File): void {
		const rejection = preflightImage(
			{
				mime: file.type,
				name: file.name,
				size: file.size,
				stagedCount: this.images.length,
				stagedBytes: stagedDecodedBytes(this.images),
			},
			this.mediaLimits,
		);
		if (rejection === 'unsupported-type') {
			toasts.error(
				t('chat.composer.unsupportedImageType', {
					name: file.name || t('chat.composer.pastedImage'),
				}),
			);
			return;
		}
		if (rejection === 'too-many') {
			toasts.error(t('chat.composer.tooManyImages', { max: this.mediaLimits.maxImagesPerTurn }));
			return;
		}
		if (rejection === 'too-large') {
			toasts.error(
				t('chat.composer.imageTooLarge', {
					name: file.name || t('chat.composer.attachment'),
				}),
			);
			return;
		}
		if (rejection === 'total-too-large') {
			toasts.error(t('chat.composer.imagesTooLarge'));
			return;
		}
		const reader = new FileReader();
		reader.onload = () => {
			const dataUrl = typeof reader.result === 'string' ? reader.result : '';
			if (!dataUrl) {
				toasts.error(
					t('chat.composer.readFailed', {
						name: file.name || t('chat.composer.attachment'),
					}),
				);
				return;
			}
			// Re-pasting the identical screenshot must not spend budget twice.
			if (this.images.some((image) => image.dataUrl === dataUrl)) {
				toasts.info(t('chat.composer.duplicateImage'));
				return;
			}
			// A concurrent read may have filled the budget while this one was in
			// flight; re-check decoded bytes before staging.
			if (stagedDecodedBytes(this.images) + file.size > this.mediaLimits.imageTotalLimit) {
				toasts.error(t('chat.composer.imagesTooLarge'));
				return;
			}
			const mime = imageExtMime(file.type, file.name);
			this.images = [
				...this.images,
				{
					name: file.name || t('chat.composer.pastedImage'),
					dataUrl,
					...(mime ? { mediaType: mime } : {}),
					...(this.imageDetail ? { detail: this.imageDetail } : {}),
				},
			];
			this.persist();
		};
		reader.onerror = () => {
			toasts.error(
				t('chat.composer.readFailed', {
					name: file.name || t('chat.composer.attachment'),
				}),
			);
		};
		reader.readAsDataURL(file);
	}
}
