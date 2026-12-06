import type {
	ConversationViewKind,
	ExecutionKind,
	SessionShape,
	SessionExecutorType,
} from '#lib/types/models';

/** Narrow one wire value to a known conversation shape. */
export function toSessionShape(value: unknown): SessionShape | null {
	return value === 'linear' || value === 'tree' ? value : null;
}

/**
 * Resolve the UI kind of one execution instance.
 *
 * Tree is not a fourth executor: it is the chat executor with a tree-shaped
 * session. An unresolved chat shape falls back to linear so a missing marker
 * never opens tree controls or sends tree requests by guess.
 */
export function conversationViewKind(
	executionType: SessionExecutorType | ExecutionKind,
	shape?: SessionShape | null,
): ConversationViewKind {
	if (executionType === 'agent') return 'agent';
	if (executionType === 'workflow') return 'workflow';
	return shape === 'tree' ? 'tree' : 'chat';
}
