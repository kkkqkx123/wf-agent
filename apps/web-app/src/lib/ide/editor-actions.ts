import { connPathFromFileUri } from './editor-models';

/**
 * Bridge between non-editor UI (command palette, Problems panel) and the
 * live Monaco editors. The editor component registers its instance here
 * so actions can target the focused editor without importing the component
 * or coupling the page to Monaco. Built-in editor action ids are used so
 * Monaco keeps owning its default key bindings.
 */

type Monaco = typeof import('monaco-editor');
type EditorInstance = ReturnType<Monaco['editor']['create']>;

interface RegisteredEditor {
	monaco: Monaco;
	editor: EditorInstance;
}

const editors = new Set<RegisteredEditor>();
let active: RegisteredEditor | null = null;

/** Register an editor instance; returns a disposer that clears it. */
export function registerEditorInstance(monaco: Monaco, editor: EditorInstance): () => void {
	const entry: RegisteredEditor = { monaco, editor };
	editors.add(entry);
	if (!active) active = entry;
	return () => {
		editors.delete(entry);
		if (active === entry) {
			const next = [...editors][editors.size - 1];
			active = next ?? null;
		}
	};
}

/** Mark one registered editor as the focused one. */
export function setActiveEditor(monaco: Monaco, editor: EditorInstance): void {
	for (const entry of editors) {
		if (entry.editor === editor) {
			active = entry;
			return;
		}
	}
	const entry: RegisteredEditor = { monaco, editor };
	editors.add(entry);
	active = entry;
}

function editorMatches(entry: RegisteredEditor, conn: string, path: string): boolean {
	const model = entry.editor.getModel();
	if (!model) return false;
	const location = connPathFromFileUri(model.uri);
	return location !== null && location.conn === conn && location.path === path;
}

/** Run one Monaco editor action on the focused editor. */
export function runEditorAction(action: string): boolean {
	const target = active;
	if (!target) return false;
	try {
		target.editor.trigger('ide-editor-actions', action, null);
		return true;
	} catch {
		return false;
	}
}

/**
 * Run an editor action once the editor showing `conn`/`path` is attached
 * and positioned at the requested one-based line and column. Used by the
 * Problems panel to open a file and immediately invoke quick fix.
 */
export function runEditorActionAt(
	conn: string,
	path: string,
	line: number,
	col: number,
	action: string,
	timeoutMs = 2500,
): Promise<boolean> {
	const deadline = Date.now() + timeoutMs;
	return new Promise<boolean>((resolve) => {
		const attempt = () => {
			const candidates = active ? [active, ...editors] : [...editors];
			const target = candidates.find((entry) => editorMatches(entry, conn, path));
			if (target) {
				try {
					const position = { lineNumber: line, column: col };
					target.editor.setPosition(position);
					target.editor.revealLineInCenterIfOutsideViewport(line);
					target.editor.focus();
					target.editor.trigger('ide-editor-actions', action, null);
					resolve(true);
				} catch {
					resolve(false);
				}
				return;
			}
			if (Date.now() >= deadline) {
				resolve(false);
				return;
			}
			setTimeout(attempt, 50);
		};
		attempt();
	});
}
