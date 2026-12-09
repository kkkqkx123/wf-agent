import { toasts } from '#lib/stores/toast.svelte';
import { t } from '#lib/i18n';
import type { AnchorView } from '#lib/chat/anchors';
import { viewForMessage } from '#lib/chat/anchors';

/** Backend wiring for one foldable message list. Surfaces address history
 * purely by message id; sequence coordinates never reach the UI. */
export interface AnchorFoldIO {
	load(): Promise<AnchorView[]>;
	create(input: {
		summary: string;
		endMessageId: string;
		startMessageId?: string;
	}): Promise<unknown>;
	remove(id: string): Promise<unknown>;
}

/** Folding anchors of one loop/array message list: list state, inline
 * editor target and create/delete with user-facing errors. */
export class LoopAnchorStore {
	anchors = $state<AnchorView[]>([]);
	draftFor = $state<string | null>(null);
	busy = $state(false);

	constructor(private io: AnchorFoldIO) {}

	async refresh(): Promise<void> {
		try {
			this.anchors = await this.io.load();
		} catch {
			this.anchors = [];
		}
	}

	/** Anchor view folding through one message, if any. */
	anchorForMessage(messageId: string): AnchorView | undefined {
		return viewForMessage(this.anchors, messageId);
	}

	/** Fold the history prefix ending at one message. The summary is
	 * caller-written; the server never invents segment text. */
	async createToMessage(messageId: string, summary: string): Promise<void> {
		const text = summary.trim();
		if (!text || this.busy) return;
		this.busy = true;
		try {
			await this.io.create({ summary: text, endMessageId: messageId });
			this.draftFor = null;
			await this.refresh();
		} catch (error) {
			toasts.error(
				t('domain.anchors.createFailed'),
				error instanceof Error ? error.message : undefined,
			);
		} finally {
			this.busy = false;
		}
	}

	/** Drop one anchor; history is untouched. */
	async remove(anchorId: string): Promise<void> {
		try {
			await this.io.remove(anchorId);
			await this.refresh();
		} catch (error) {
			toasts.error(
				t('domain.anchors.deleteFailed'),
				error instanceof Error ? error.message : undefined,
			);
		}
	}
}
