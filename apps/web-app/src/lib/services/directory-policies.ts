/**
 * Directory-policy services: the read-only projection of the registered
 * persistent-directory policies the host enforces.
 */

import { client } from '#lib/api/client';
import { call, requireData } from '#lib/api/envelope';
import type { components } from '#lib/api/schema';

type DirectoryPolicyDoc = components['schemas']['DirectoryPolicyResponse'];
type DirectoryNamingDoc = NonNullable<DirectoryPolicyDoc['naming']>;

export interface DirectoryNaming {
	fileTemplate: string;
	sessionKeyInput: string;
	pathVariable: string;
	sessionDirVariable: string;
}

export interface DirectoryPolicy {
	id: string;
	root: string;
	displayName: string | null;
	description: string | null;
	agent: string;
	script: string;
	humanEditable: boolean;
	checkpointMode: string;
	checkpointIgnore: string[];
	conflictMode: string;
	naming: DirectoryNaming | null;
	source: string;
}

function toNaming(doc: DirectoryNamingDoc): DirectoryNaming {
	return {
		fileTemplate: doc.file_template,
		sessionKeyInput: doc.session_key_input,
		pathVariable: doc.path_variable,
		sessionDirVariable: doc.session_dir_variable,
	};
}

function toPolicy(doc: DirectoryPolicyDoc): DirectoryPolicy {
	return {
		id: doc.id,
		root: doc.root,
		displayName: doc.display_name ?? null,
		description: doc.description ?? null,
		agent: doc.agent,
		script: doc.script,
		humanEditable: doc.human_editable,
		checkpointMode: doc.checkpoint_mode,
		checkpointIgnore: doc.checkpoint_ignore ?? [],
		conflictMode: doc.conflict_mode,
		naming: doc.naming ? toNaming(doc.naming) : null,
		source: doc.source,
	};
}

/** List every registered directory policy, in registration order. */
export async function listDirectoryPolicies(): Promise<DirectoryPolicy[]> {
	const data = requireData(
		await call<DirectoryPolicyDoc[]>(client.GET('/api/v1/directory-policies', {})),
		'Directory policies missing',
	);
	return data.map(toPolicy);
}
