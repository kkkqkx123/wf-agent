/**
 * Workflow input form state for the chat composer: variable definitions,
 * the strict flag, staged input values and the JSON editor error. The chat
 * session controller owns the workflow id and the run itself; this store
 * only tracks the form that feeds it. `load` guards against a stale answer
 * landing after the user already switched to another workflow.
 */

import {
	getWorkflowInputStrict,
	getWorkflowVariables,
	type WorkflowVariableDefinition,
} from '#lib/services/run';

export class WorkflowFormStore {
	variables = $state<WorkflowVariableDefinition[]>([]);
	strict = $state(false);
	inputs = $state<Record<string, unknown>>({});
	jsonError = $state<string | null>(null);
	loading = $state(false);
	loadedId = $state('');

	/**
	 * Pull the variable definitions for one workflow. `currentId` reports the
	 * workflow the composer points at right now, so a late response for a
	 * workflow the user already left is discarded.
	 */
	async load(workflowId: string, currentId: () => string): Promise<void> {
		const id = workflowId.trim();
		if (!id) {
			this.variables = [];
			this.strict = false;
			this.loadedId = '';
			return;
		}
		if (this.loadedId !== '' && this.loadedId !== id) {
			this.variables = [];
			this.strict = false;
			this.inputs = {};
			this.jsonError = null;
		}
		this.loading = true;
		try {
			const variables = await getWorkflowVariables(id);
			const strict = await getWorkflowInputStrict(id);
			if (currentId() !== id) return;
			this.variables = variables;
			this.strict = strict;
			this.loadedId = id;
			// Staged values survive a reload when the variable still exists;
			// defaults fill whatever the user never touched.
			const next: Record<string, unknown> = {};
			for (const variable of variables) {
				if (variable.name in this.inputs) {
					next[variable.name] = this.inputs[variable.name];
				} else if (variable.value !== undefined && variable.value !== null) {
					next[variable.name] = variable.value;
				}
			}
			this.inputs = next;
		} catch {
			if (currentId() !== id) return;
			this.variables = [];
			this.strict = false;
			this.loadedId = '';
		} finally {
			this.loading = false;
		}
	}
}
