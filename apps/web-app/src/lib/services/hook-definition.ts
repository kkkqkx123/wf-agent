import type { TemplateKind } from '#lib/types/models';

/**
 * Structured view of the hooks configured inside a workflow or agent
 * definition. Workflow definitions carry `hooks` at the top level;
 * agent definitions carry it under `config`. Both forms share the
 * canonical hook fields; unknown entry keys (event payload templates,
 * checkpoint descriptions) survive edits untouched.
 */

export interface HookEntryView {
	hookType: string;
	handler: string;
	condition: string;
	priority: number;
	enabled: boolean;
	createCheckpoint: boolean;
	/**
	 * Index of this entry in the stored hooks array it was parsed from;
	 * -1 for entries created in the form. Write-back merges over the raw
	 * entry at this identity, so deleting or reordering entries never
	 * grafts one entry's unedited keys onto another.
	 */
	sourceIndex: number;
}

/** Source marker for an entry created in the form, with no stored raw entry. */
export const NEW_HOOK_SOURCE_INDEX = -1;

function asRecord(value: unknown): Record<string, unknown> {
	return value && typeof value === 'object' && !Array.isArray(value)
		? (value as Record<string, unknown>)
		: {};
}

function textField(record: Record<string, unknown>, key: string): string {
	const value = record[key];
	return typeof value === 'string' ? value : '';
}

/** The raw hooks array stored for the kind, or an empty list. */
export function definitionHooks(kind: TemplateKind, definition: unknown): unknown[] {
	const def = asRecord(definition);
	if (kind === 'agent') {
		const hooks = asRecord(def.config).hooks;
		return Array.isArray(hooks) ? hooks : [];
	}
	if (kind === 'workflow') {
		return Array.isArray(def.hooks) ? def.hooks : [];
	}
	return [];
}

/** Parse stored hook entries into editable views; malformed entries drop. */
export function parseDefinitionHooks(kind: TemplateKind, definition: unknown): HookEntryView[] {
	const views: HookEntryView[] = [];
	const raw = definitionHooks(kind, definition);
	for (let index = 0; index < raw.length; index++) {
		const entry = raw[index];
		if (!entry || typeof entry !== 'object' || Array.isArray(entry)) continue;
		const record = entry as Record<string, unknown>;
		views.push({
			hookType: textField(record, 'hook_type'),
			handler: textField(record, 'handler'),
			condition: textField(record, 'condition'),
			priority: typeof record.priority === 'number' ? record.priority : 0,
			enabled: record.enabled !== false,
			createCheckpoint: record.create_checkpoint === true,
			sourceIndex: index,
		});
	}
	return views;
}

function entryRecord(existing: unknown, view: HookEntryView): Record<string, unknown> {
	const record: Record<string, unknown> = { ...asRecord(existing) };
	record.hook_type = view.hookType;
	if (view.handler === '') {
		delete record.handler;
	} else {
		record.handler = view.handler;
	}
	if (view.condition === '') {
		delete record.condition;
	} else {
		record.condition = view.condition;
	}
	if (view.priority !== 0) {
		record.priority = view.priority;
	} else {
		delete record.priority;
	}
	if (view.enabled === false) {
		record.enabled = false;
	} else {
		delete record.enabled;
	}
	if (view.createCheckpoint) {
		record.create_checkpoint = true;
	} else {
		delete record.create_checkpoint;
	}
	return record;
}

/**
 * Write hook entries back to the kind's storage path. Entry views are
 * merged over the raw entry they were parsed from (their sourceIndex)
 * so keys the form does not edit (payload, checkpoint description)
 * survive under their own entry; an empty list removes the field,
 * matching the backend's optional arrays. Malformed stored entries
 * have no view and drop out on the first write-back.
 */
export function withDefinitionHooks(
	kind: TemplateKind,
	definition: unknown,
	views: HookEntryView[],
): Record<string, unknown> {
	const def = { ...asRecord(definition) };
	const existing = definitionHooks(kind, definition);
	const entries = views.map((view) =>
		entryRecord(view.sourceIndex >= 0 ? existing[view.sourceIndex] : undefined, view),
	);
	if (kind === 'agent') {
		const config: Record<string, unknown> = { ...asRecord(def.config) };
		if (entries.length === 0) {
			delete config.hooks;
		} else {
			config.hooks = entries;
		}
		if (Object.keys(config).length === 0) {
			delete def.config;
		} else {
			def.config = config;
		}
		return def;
	}
	if (entries.length === 0) {
		delete def.hooks;
	} else {
		def.hooks = entries;
	}
	return def;
}
