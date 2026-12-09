import type { MessageKey } from '#lib/i18n';

/** Single-entry send gating.
 *
 * Every executor shares one ordering of the mutual-exclusion rules, so a
 * message is never rejected by two different code paths with two different
 * explanations, and nothing starts a run before the rules passed.
 */

export type SendExecutor = 'agent' | 'chat' | 'tree' | 'workflow';

/** How a blocked send should be surfaced. */
export type SendBlockerLevel = 'error' | 'info' | 'silent';

export type SendBlockerCode =
	| 'empty'
	| 'tree-busy'
	| 'run-active'
	| 'model'
	| 'workflow'
	| 'workflow-images'
	| 'tree-files'
	| 'workflow-input';

export interface SendBlocker {
	code: SendBlockerCode;
	level: SendBlockerLevel;
	messageKey?: MessageKey;
	/** Server- or validator-provided text, shown verbatim. */
	detail?: string;
}

export interface SendGuardInput {
	executor: SendExecutor;
	text: string;
	attachmentCount: number;
	imageCount: number;
	model: string;
	workflowId: string;
	/** The session already runs a turn. */
	running: boolean;
	/** The tree session already runs a turn or a step job. */
	treeBusy: boolean;
}

/**
 * First blocking rule for this message, or null when the send may proceed.
 *
 * Order matters: an empty message is a no-op without feedback, a busy session
 * only gets an informational note, and configuration gaps are errors.
 */
export function guardSend(input: SendGuardInput): SendBlocker | null {
	const hasPayload = input.text.trim() !== '' || input.attachmentCount > 0 || input.imageCount > 0;
	if (!hasPayload) return { code: 'empty', level: 'silent' };
	if (input.executor === 'tree' && input.treeBusy) {
		return {
			code: 'tree-busy',
			level: 'info',
			messageKey: 'chat.session.treeTurnRunning',
		};
	}
	if (input.running) {
		const staged = input.attachmentCount > 0 || input.imageCount > 0;
		return staged
			? {
					code: 'run-active',
					level: 'info',
					messageKey: 'chat.session.turnRunningFilesWait',
				}
			: { code: 'run-active', level: 'silent' };
	}
	if (input.model.trim() === '') {
		return { code: 'model', level: 'error', messageKey: 'chat.session.chooseModel' };
	}
	if (input.executor === 'workflow') {
		if (input.workflowId.trim() === '') {
			return { code: 'workflow', level: 'error', messageKey: 'chat.session.chooseWorkflow' };
		}
		if (input.imageCount > 0) {
			return {
				code: 'workflow-images',
				level: 'error',
				messageKey: 'chat.session.workflowImagesBlocked',
			};
		}
	}
	if (input.executor === 'tree' && input.attachmentCount > 0) {
		return { code: 'tree-files', level: 'error', messageKey: 'chat.session.treeFilesBlocked' };
	}
	return null;
}

export interface WorkflowInputGuardInput {
	imageCount: number;
	jsonError: string | null;
	problems: readonly string[];
}

/** Rules that can only be checked after the variable declaration is loaded. */
export function guardWorkflowInput(input: WorkflowInputGuardInput): SendBlocker | null {
	if (input.imageCount > 0) {
		return {
			code: 'workflow-images',
			level: 'error',
			messageKey: 'chat.session.workflowImagesBlocked',
		};
	}
	if (input.jsonError) {
		return { code: 'workflow-input', level: 'error', detail: input.jsonError };
	}
	if (input.problems.length > 0) {
		return { code: 'workflow-input', level: 'error', detail: input.problems.join('; ') };
	}
	return null;
}
