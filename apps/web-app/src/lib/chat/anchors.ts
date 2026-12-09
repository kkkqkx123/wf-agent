/** Manual folding anchors: user-defined segment boundaries with caller-written summaries. */

export type AnchorPosition =
	| { kind: 'messageRange'; start_message_id?: string | null; end_message_id: string }
	| { kind: 'seqRange'; start_seq: number; end_seq: number }
	| { kind: 'treeNode'; node_id: string };

export interface Anchor {
	id: string;
	position: AnchorPosition;
	summary: string;
	author: string;
	created_at: number;
}

/** Linear message the anchor covers through, if any. */
export function anchorEndMessageId(anchor: Anchor): string | null {
	return anchor.position.kind === 'messageRange' ? anchor.position.end_message_id : null;
}

/** Tree node the anchor folds, if any. */
export function anchorNodeId(anchor: Anchor): string | null {
	return anchor.position.kind === 'treeNode' ? anchor.position.node_id : null;
}

/** Short position label for anchor lists. */
export function describeAnchorPosition(anchor: Anchor): string {
	const position = anchor.position;
	switch (position.kind) {
		case 'messageRange':
			return position.start_message_id
				? `${position.start_message_id}…${position.end_message_id}`
				: `…${position.end_message_id}`;
		case 'seqRange':
			return `#${position.start_seq}…#${position.end_seq}`;
		case 'treeNode':
			return position.node_id;
	}
}

/** Anchor with its range resolved to the message ids surfaces display. */
export interface AnchorView {
	anchor: Anchor;
	start_message_id?: string | null;
	end_message_id?: string | null;
}

/** Anchor of a view that folds through one message, if any. */
export function viewForMessage(views: AnchorView[], messageId: string): AnchorView | undefined {
	return views.find((view) => view.end_message_id === messageId);
}
