import { t } from '#lib/i18n';
import type { Anchor } from '#lib/chat/anchors';
import type { AnchorTarget } from '#lib/chat/transcript-view';
import { createChatAnchor, deleteChatAnchor, fetchChatAnchors } from '#lib/services/chat-sessions';
import { toasts } from '#lib/stores/toast.svelte';

/** Folding anchors of the open session.
 *
 * Anchors are session state, not transcript state: both transcript shapes read
 * the same list and create through the same entry, which is why the tree shape
 * finally gets the anchor affordance the linear shape always had.
 */
export class SessionAnchors {
	/** User-defined folding anchors of the open session, oldest first. */
	anchors = $state<Anchor[]>([]);
	/** Message the inline anchor editor is open for, if any. */
	draftFor = $state<string | null>(null);

	/** Guards against a late answer landing on a session that already changed. */
	private ticket = 0;

	openDraft(messageId: string): void {
		this.draftFor = messageId;
	}

	closeDraft(): void {
		this.draftFor = null;
	}

	/** Drop every anchor and pending draft; used when the session changes. */
	clear(): void {
		this.ticket += 1;
		this.anchors = [];
		this.draftFor = null;
	}

	async refresh(sessionId: string | null, directory?: string): Promise<void> {
		if (!sessionId) {
			this.clear();
			return;
		}
		const ticket = ++this.ticket;
		try {
			const anchors = await fetchChatAnchors(sessionId, directory);
			if (ticket !== this.ticket) return;
			this.anchors = anchors;
		} catch {
			if (ticket !== this.ticket) return;
			this.anchors = [];
		}
	}

	/** Anchor history through one target; returns false when the call failed. */
	async create(
		sessionId: string,
		target: AnchorTarget,
		summary: string,
		directory?: string,
	): Promise<boolean> {
		const text = summary.trim();
		if (!text) return false;
		try {
			await createChatAnchor(
				sessionId,
				target.kind === 'node'
					? { nodeId: target.id, summary: text }
					: { endMessageId: target.id, summary: text },
				directory,
			);
			this.draftFor = null;
			await this.refresh(sessionId, directory);
			return true;
		} catch (error) {
			toasts.error(
				t('chat.anchors.createFailed'),
				error instanceof Error ? error.message : undefined,
			);
			return false;
		}
	}

	/** Drop one anchor; history is untouched. */
	async remove(sessionId: string, anchorId: string, directory?: string): Promise<boolean> {
		try {
			await deleteChatAnchor(sessionId, anchorId, directory);
			await this.refresh(sessionId, directory);
			return true;
		} catch (error) {
			toasts.error(
				t('chat.anchors.deleteFailed'),
				error instanceof Error ? error.message : undefined,
			);
			return false;
		}
	}
}
