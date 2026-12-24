/**
 * Parsing for server-pushed workspace edits (`workspace/applyEdit`).
 *
 * Language servers push edits for operations the editor did not ask
 * for directly (code actions with edits, refactors triggered by
 * diagnostics, rename propagation). This module turns an
 * `ApplyWorkspaceEditParams` payload into a flat, per-file edit list
 * the Monaco layer can apply to open models, and flags the shapes it
 * cannot land (file create/rename/delete operations, foreign URIs)
 * so the caller answers `applied: false` instead of half-applying.
 * Pure and dependency-free apart from the URI helpers, so the
 * parsing rules are unit-testable without a Monaco runtime.
 */

import { relPathFromWfUri } from './lsp-uri';

export interface LspRange {
	start: { line: number; character: number };
	end: { line: number; character: number };
}

export interface CollectedLspEdit {
	/** Workspace-relative path of the target document. */
	relPath: string;
	range: LspRange;
	newText: string;
}

export interface CollectedWorkspaceEdit {
	edits: CollectedLspEdit[];
	/** True when the payload carries operations this client cannot land. */
	unsupported: boolean;
}

function isRecord(value: unknown): value is Record<string, unknown> {
	return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function asRange(value: unknown): LspRange | null {
	if (!isRecord(value)) return null;
	const start = value.start;
	const end = value.end;
	if (!isRecord(start) || !isRecord(end)) return null;
	const point = (p: Record<string, unknown>) => {
		const line = typeof p.line === 'number' ? p.line : null;
		const character = typeof p.character === 'number' ? p.character : null;
		return line === null || character === null ? null : { line, character };
	};
	const s = point(start);
	const e = point(end);
	return s && e ? { start: s, end: e } : null;
}

function collectTextEdits(
	uri: string,
	edits: unknown,
	out: CollectedLspEdit[],
): boolean {
	const relPath = relPathFromWfUri(uri);
	if (relPath === null || !Array.isArray(edits)) return false;
	for (const edit of edits) {
		if (!isRecord(edit)) return false;
		const range = asRange(edit.range);
		const newText = typeof edit.newText === 'string' ? edit.newText : null;
		if (!range || newText === null) return false;
		out.push({ relPath, range, newText });
	}
	return true;
}

/**
 * Flatten one `workspace/applyEdit` params payload. Accepts both the
 * enveloped `{ edit: WorkspaceEdit }` params shape and a bare
 * `WorkspaceEdit`. `unsupported` is set for create/rename/delete
 * document changes and for any edit that cannot be understood, in
 * which case the caller must refuse the whole edit.
 */
export function collectWorkspaceEdits(params: unknown): CollectedWorkspaceEdit {
	const edits: CollectedLspEdit[] = [];
	let unsupported = false;
	const root = isRecord(params) && isRecord(params.edit) ? params.edit : params;
	if (!isRecord(root)) return { edits, unsupported: true };

	const changes = root.changes;
	if (changes !== undefined) {
		if (!isRecord(changes)) {
			unsupported = true;
		} else {
			for (const [uri, list] of Object.entries(changes)) {
				if (!collectTextEdits(uri, list, edits)) unsupported = true;
			}
		}
	}

	const documentChanges = root.documentChanges;
	if (documentChanges !== undefined) {
		if (!Array.isArray(documentChanges)) {
			unsupported = true;
		} else {
			for (const change of documentChanges) {
				if (!isRecord(change) || typeof change.kind === 'string') {
					// CreateFile / RenameFile / DeleteFile operations
					// have no open-model landing in this client.
					unsupported = true;
					continue;
				}
				const textDocument = change.textDocument;
				const uri =
					isRecord(textDocument) && typeof textDocument.uri === 'string'
						? textDocument.uri
						: null;
				if (uri === null || !collectTextEdits(uri, change.edits, edits)) {
					unsupported = true;
				}
			}
		}
	}

	return { edits, unsupported };
}
