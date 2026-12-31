<script module lang="ts">
	// Single editor instance per component: switching files swaps the model
	// instead of rebuilding the whole editor, so cursor, scroll and workers
	// survive tab switches. Models live in the editor-models registry keyed
	// by file URI and are released when their tab closes.
	type Monaco = typeof import('monaco-editor');
	type MonacoEditorInstance = ReturnType<Monaco['editor']['create']>;
	type MonacoDecoration = Parameters<MonacoEditorInstance['deltaDecorations']>[1][number];
</script>

<script lang="ts">
	import { onDestroy, onMount, untrack } from 'svelte';
	import { resolvedTheme } from '#lib/stores/theme.svelte';
	import { preferences } from '#lib/stores/preferences.svelte';
	import {
		connPathFromFileUri,
		ensureIdeWorkers,
		getOrCreateFileModel,
		recallViewState,
		stashViewState,
	} from '#lib/ide/editor-models';
	import { resolvedTokenHex, syncIdeTheme } from '#lib/ide/monaco-theme';
	import { ensureCustomLanguages } from '#lib/ide/monaco-languages';
	import {
		applyLspCodeActionsOnSave,
		ensureLspForModel,
		lspModelChanged,
		lspModelSaved,
	} from '#lib/ide/lsp-providers';
	import { registerEditorInstance, setActiveEditor } from '#lib/ide/editor-actions';
	import type { ProblemEntry } from '#lib/ide/file-decorations';
	import { ide } from '#lib/stores/ide.svelte';
	import { gitPrefs } from '#lib/stores/git-prefs.svelte';
	import { getBlame, type BlameLine } from '#lib/services/git';
	import { relativeTimeText } from '#lib/git/log';
	import type { GutterMark } from '#lib/ide/git-diff-lines';
	import { currentLocale, t } from '#lib/i18n';
	import Button from '#lib/ui/components/Button.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import Textarea from '#lib/ui/components/Textarea.svelte';
	import { parseConflictBlocks, type ConflictBlock } from '#lib/git/conflicts';
	import { blameColumnRows } from '#lib/ide/blame';
	import { buildMergeSides } from '#lib/ide/merge';
	import ConflictMergeView from './ConflictMergeView.svelte';
	import { gitActions } from '#lib/git/action-channel.svelte';
	import { toasts } from '#lib/stores/toast.svelte';

	interface Props {
		filePath: string;
		/** Owning connection directory; models stay isolated per connection. */
		conn?: string;
		/** Editor group id; scopes cursor/scroll state so panes stay independent. */
		paneId?: number;
		value: string;
		language?: string;
		readOnly?: boolean;
		contentReady?: boolean;
		revealLine?: number | null;
		revealCol?: number | null;
		gutterMarks?: GutterMark[];
		/** Full-buffer replacement requested by the change card; applied as one
		 * undoable edit so the normal undo stack keeps working. */
		replaceRequest?: { nonce: number; text: string } | null;
		onChange?: (value: string) => void;
		onSave?: () => void | boolean | Promise<void | boolean>;
		onCursor?: (line: number, col: number) => void;
		onGutterClick?: (line: number) => void;
	}

	let {
		filePath,
		conn = '',
		paneId = 0,
		value,
		language = 'plaintext',
		readOnly = false,
		contentReady = true,
		revealLine = null,
		revealCol = null,
		gutterMarks = [],
		replaceRequest = null,
		onChange,
		onSave,
		onCursor,
		onGutterClick,
	}: Props = $props();

	let container: HTMLDivElement | undefined = $state();
	let failed = $state(false);
	let loading = $state(true);
	let mountError = $state<string | null>(null);
	let retryNonce = $state(0);
	let editorReady = $state(false);
	let textareaValue = $state('');
	let editor: MonacoEditorInstance | null = null;
	let changeDisposable: { dispose(): void } | null = null;
	let cursorDisposable: { dispose(): void } | null = null;
	let markersDisposable: { dispose(): void } | null = null;
	let mouseDisposable: { dispose(): void } | null = null;
	let scrollDisposable: { dispose(): void } | null = null;
	let focusDisposable: { dispose(): void } | null = null;
	let unregisterEditor: (() => void) | null = null;
	let decorationIds: string[] = [];
	let appliedReplaceNonce = 0;
	let blameDecorations: string[] = [];
	let blameLines = $state<BlameLine[]>([]);
	let blameTimer: ReturnType<typeof setTimeout> | null = null;
	let blameSeq = 0;
	let currentLine = $state(1);
	let savedNonce = $state(0);
	let conflictDecorations: string[] = [];
	let conflictZones: string[] = [];
	let lastZoneKey = '';
	let hadConflict = $state(false);
	let resolvedPending = $state(false);
	let stagingResolved = $state(false);
	let activeConflictIndex = $state(0);
	let mergeMode = $state(false);
	let columnScrollTop = $state(0);
	let editorLineHeight = $state(18);

	const conflictBlocks = $derived(parseConflictBlocks(value.split('\n')));
	const mergeSides = $derived(mergeMode ? buildMergeSides(value) : null);
	const blameRows = $derived(blameColumnRows(blameLines, Math.max(1, value.split('\n').length)));
	let lastEmitted = $state('');
	let disposed = false;
	let lastRevealedKey = '';
	let attachedKey: string | null = null;

	let monacoNs: Monaco | null = null;

	async function ensureMonaco(): Promise<void> {
		try {
			await ensureIdeWorkers();
			const monaco = await import('monaco-editor');
			if (disposed) return;
			ensureCustomLanguages(monaco);
			monacoNs = monaco;
			loading = false;
		} catch {
			if (!disposed) {
				failed = true;
				loading = false;
			}
		}
	}

	/** Create the single editor instance once the runtime and container exist. */
	function createEditor(): void {
		if (!monacoNs || !container) return;
		const themeName = syncIdeTheme(monacoNs, resolvedTheme());
		const instance = monacoNs.editor.create(container, {
			readOnly,
			automaticLayout: true,
			minimap: { enabled: preferences.minimapMode !== 'off' },
			fontSize: preferences.editorFontSize,
			wordWrap: preferences.editorWordWrap ? 'on' : 'off',
			fontFamily: "'JetBrains Mono', 'SF Mono', Menlo, Consolas, monospace",
			scrollBeyondLastLine: false,
			theme: themeName,
			'semanticHighlighting.enabled': true,
		});
		editor = instance;
		unregisterEditor = registerEditorInstance(monacoNs, instance);
		try {
			focusDisposable = instance.onDidFocusEditorWidget(() => {
				if (monacoNs) setActiveEditor(monacoNs, instance);
			});
		} catch {
			focusDisposable = null;
		}
		changeDisposable = instance.onDidChangeModelContent((event) => {
			const next = instance.getValue();
			lastEmitted = next;
			onChange?.(next);
			const model = instance.getModel();
			if (model) lspModelChanged(model, event.changes, next);
		});
		try {
			cursorDisposable = instance.onDidChangeCursorPosition((e) => {
				currentLine = e.position.lineNumber;
				onCursor?.(e.position.lineNumber, e.position.column);
			});
		} catch {
			cursorDisposable = null;
		}
		try {
			instance.addCommand(monacoNs.KeyMod.CtrlCmd | monacoNs.KeyCode.KeyS, () => {
				// Notify servers only after the write landed; a
				// failed save (false) must not reach didSave.
				void (async () => {
					const model = instance.getModel();
					if (model && monacoNs) {
						if (preferences.editorFormatOnSave) {
							try {
								await instance.getAction('editor.action.formatDocument')?.run();
							} catch {
								// Formatting is best-effort; saving still proceeds.
							}
						}
						if (preferences.editorCodeActionsOnSave) {
							try {
								await applyLspCodeActionsOnSave(monacoNs, model);
							} catch {
								// Save-time code actions are best-effort.
							}
						}
					}
					savedNonce += 1;
					const ok = await onSave?.();
					if (ok === false) return;
					const savedModel = instance.getModel();
					if (savedModel) lspModelSaved(savedModel);
				})();
			});
		} catch {
			// Save shortcut inside the editor is best-effort.
		}
		try {
			markersDisposable = monacoNs.editor.onDidChangeMarkers((resources) => {
				for (const resource of resources) publishMarkersFor(resource);
			});
		} catch {
			markersDisposable = null;
		}
		try {
			const types = monacoNs.editor.MouseTargetType;
			const gutterTargets = new Set<number>([
				types.GUTTER_LINE_NUMBERS,
				types.GUTTER_GLYPH_MARGIN,
				types.GUTTER_LINE_DECORATIONS,
			]);
			mouseDisposable = instance.onMouseDown((event) => {
				if (!event.target || !gutterTargets.has(event.target.type)) return;
				const line = event.target.position?.lineNumber;
				if (typeof line === 'number' && line > 0) onGutterClick?.(line);
			});
		} catch {
			mouseDisposable = null;
		}
		try {
			scrollDisposable = instance.onDidScrollChange((event) => {
				columnScrollTop = event.scrollTop;
			});
		} catch {
			scrollDisposable = null;
		}
		try {
			const height = instance.getOption(monacoNs.editor.EditorOption.lineHeight);
			if (typeof height === 'number' && height > 0) editorLineHeight = height;
		} catch {
			// Line height stays at the default fallback.
		}
		editorReady = true;
	}

	/**
	 * Attach the file model to the persistent editor, preserving the
	 * previous file's view state and restoring this file's. Decorations
	 * belong to one model, so they reset on every switch and the gutter
	 * effect repopulates them.
	 */
	function attachModel(targetConn: string, targetPath: string): void {
		if (!monacoNs || !editor) return;
		const targetKey = `${targetConn}\n${targetPath}`;
		try {
			if (attachedKey && attachedKey !== targetKey) {
				try {
					const [prevConn = '', ...rest] = attachedKey.split('\n');
					stashViewState(prevConn, rest.join('\n'), paneId, editor.saveViewState());
				} catch {
					// View-state capture is best-effort.
				}
			}
			// Keystrokes must not re-attach: the value is read untracked so
			// this effect only depends on the file identity.
			const currentValue = untrack(() => value);
			const model = getOrCreateFileModel(monacoNs, targetConn, targetPath, currentValue, language);
			editor.setModel(model);
			const recalled = recallViewState(targetConn, targetPath, paneId);
			if (recalled) {
				try {
					editor.restoreViewState(recalled);
				} catch {
					// A stale view state never blocks the file from opening.
				}
			}
			decorationIds = [];
			blameDecorations = [];
			blameLines = [];
			conflictDecorations = [];
			for (const id of conflictZones) {
				try {
					editor.changeViewZones((accessor) => accessor.removeZone(id));
				} catch {
					// Zones belong to the previous model; disposal is best-effort.
				}
			}
			conflictZones = [];
			lastZoneKey = '';
			hadConflict = false;
			resolvedPending = false;
			activeConflictIndex = 0;
			attachedKey = targetKey;
			publishMarkersFor(model.uri);
			lastEmitted = model.getValue();
			ensureLspForModel(monacoNs, model);
			mountError = null;
			const marks = untrack(() => gutterMarks);
			applyGutter(marks);
			if (typeof requestAnimationFrame !== 'undefined') {
				const settled = editor;
				requestAnimationFrame(() => {
					try {
						settled.layout();
					} catch {
						// Layout recovery is best-effort.
					}
				});
			}
		} catch (e) {
			mountError = e instanceof Error ? e.message : String(e);
		}
	}

	$effect(() => {
		const theme = resolvedTheme();
		// Track preset, accent and custom theme so a token change re-syncs the
		// generated Monaco theme instead of keeping stale computed colors.
		void preferences.themePreset;
		void preferences.accent;
		void preferences.customTheme;
		if (editor && monacoNs) {
			const name = syncIdeTheme(monacoNs, theme);
			monacoNs.editor.setTheme(name);
			// The ruler colors are baked into the decorations, so they are
			// rebuilt from the freshly applied tokens after every theme change.
			applyGutter(untrack(() => gutterMarks));
		}
	});

	$effect(() => {
		// Create once: the instance survives file switches, so this effect
		// only depends on runtime readiness, never on the file identity.
		// Reactive reads stay above the plain-variable guards: an effect
		// only subscribes to what it actually reads, so an early return on
		// `monacoNs`/`editor` alone would leave it deaf forever.
		const blocked = loading || failed;
		const host = container;
		void retryNonce;
		if (!monacoNs || blocked || !host || editor) return;
		try {
			createEditor();
			mountError = null;
		} catch (e) {
			mountError = e instanceof Error ? e.message : String(e);
		}
	});

	$effect(() => {
		// Attach only when switching files: keystrokes change `value` but
		// must never re-attach, which would reset the undo stack. Same
		// subscription rule as above: reactive reads stay above the guards.
		const currentConn = conn;
		const currentPath = filePath;
		const blocked = loading || failed;
		void retryNonce;
		if (!monacoNs || blocked || !editor || !editorReady) return;
		attachModel(currentConn, currentPath);
	});

	$effect(() => {
		const current = value;
		const blocked = failed || loading;
		if (!editor || blocked) return;
		if (current !== lastEmitted) {
			editor.setValue(current);
			lastEmitted = current;
		}
	});

	$effect(() => {
		const opts = {
			readOnly,
			fontSize: preferences.editorFontSize,
			wordWrap: (preferences.editorWordWrap ? 'on' : 'off') as 'on' | 'off',
			minimap: { enabled: preferences.minimapMode !== 'off' },
		};
		if (!editor) return;
		editor.updateOptions(opts);
	});

	$effect(() => {
		// Reveal after the file finished loading so the position is not lost.
		// Keystrokes must not re-trigger this: the effect only depends on the
		// load-ready flag, never on the edited value.
		const line = revealLine;
		const col = revealCol;
		const path = filePath;
		const ready = contentReady;
		if (!monacoNs || loading || failed || !editor || !ready || line === null || line === undefined)
			return;
		const key = `${path}:${String(line)}:${String(col ?? '')}`;
		if (key === lastRevealedKey) return;
		lastRevealedKey = key;
		untrack(() => revealAt(line, col));
	});

	$effect(() => {
		applyGutter(gutterMarks);
	});

	$effect(() => {
		const request = replaceRequest;
		if (!request || !editor || !monacoNs) return;
		if (request.nonce === appliedReplaceNonce) return;
		appliedReplaceNonce = request.nonce;
		const model = editor.getModel();
		if (!model || model.getValue() === request.text) return;
		const position = editor.getPosition();
		editor.executeEdits('ide-git-card', [
			{ range: model.getFullModelRange(), text: request.text, forceMoveMarkers: true },
		]);
		if (position) editor.setPosition(position);
	});

	function applyGutter(marks: GutterMark[]): void {
		const instance = editor;
		if (!monacoNs || loading || failed || !instance) return;
		try {
			const RangeCtor = monacoNs.Range;
			const lane = monacoNs.editor.OverviewRulerLane.Right;
			const theme = resolvedTheme();
			const rulerColor: Record<GutterMark['kind'], string> = {
				add: resolvedTokenHex(theme, 'diff-add'),
				change: resolvedTokenHex(theme, 'diff-change'),
				delete: resolvedTokenHex(theme, 'diff-delete'),
			};
			const decs = marks.map((mark: GutterMark) => ({
				range: new RangeCtor(mark.line, 1, mark.line, 1),
				options: {
					linesDecorationsClassName:
						mark.kind === 'add'
							? 'ide-gutter-add'
							: mark.kind === 'change'
								? 'ide-gutter-change'
								: 'ide-gutter-delete',
					hoverMessage: mark.hover
						? { value: ['```diff', mark.hover, '```'].join('\n') }
						: undefined,
					overviewRuler: {
						color: rulerColor[mark.kind],
						position: lane,
					},
				},
			}));
			decorationIds = instance.deltaDecorations(decorationIds, decs);
		} catch {
			// Gutter decorations are advisory; the file stays editable.
		}
	}

	function isUncommitted(entry: BlameLine): boolean {
		return !entry.commit || /^0+$/.test(entry.commit) || entry.author === 'Not Committed Yet';
	}

	function blameLabel(entry: BlameLine): string {
		if (isUncommitted(entry)) return t('page.ide.inlineBlameUncommitted');
		const when = relativeTimeText(entry.timestamp, Date.now(), currentLocale());
		const summary = entry.summary.length > 48 ? `${entry.summary.slice(0, 47)}…` : entry.summary;
		return [entry.author, when, summary].filter(Boolean).join(' · ');
	}

	function blameHover(entry: BlameLine): string {
		if (isUncommitted(entry)) return t('page.ide.inlineBlameUncommitted');
		const when = new Date(entry.timestamp * 1000).toLocaleString(currentLocale());
		return [`**${entry.author}** · ${when}`, '', `${entry.shortCommit} ${entry.summary}`].join(
			'\n',
		);
	}

	function applyInlineBlame(): void {
		const instance = editor;
		if (!monacoNs || !instance) return;
		try {
			if (!gitPrefs.inlineBlame || blameLines.length === 0) {
				blameDecorations = instance.deltaDecorations(blameDecorations, []);
				return;
			}
			const model = instance.getModel();
			const lineCount = Math.max(1, model?.getLineCount() ?? 1);
			const lineNo = Math.min(Math.max(1, currentLine), lineCount);
			const entry = blameLines[lineNo - 1];
			if (!entry) {
				blameDecorations = instance.deltaDecorations(blameDecorations, []);
				return;
			}
			const maxCol = model ? model.getLineMaxColumn(lineNo) : 1;
			blameDecorations = instance.deltaDecorations(blameDecorations, [
				{
					range: new monacoNs.Range(lineNo, maxCol, lineNo, maxCol),
					options: {
						after: { content: `  ${blameLabel(entry)}`, inlineClassName: 'ide-inline-blame' },
						hoverMessage: { value: blameHover(entry) },
					},
				},
			]);
		} catch {
			// Inline blame is advisory; editing never depends on it.
		}
	}

	async function loadBlame(
		targetPath: string,
		targetConn: string,
		contents: string,
	): Promise<void> {
		const seq = ++blameSeq;
		try {
			const rows = await getBlame(targetPath, { contents }, targetConn || undefined);
			if (seq !== blameSeq || filePath !== targetPath || conn !== targetConn) return;
			blameLines = rows;
			applyInlineBlame();
		} catch {
			if (seq !== blameSeq || filePath !== targetPath || conn !== targetConn) return;
			blameLines = [];
			applyInlineBlame();
		}
	}

	$effect(() => {
		const enabled = gitPrefs.inlineBlame || gitPrefs.blameColumn;
		const path = filePath;
		const currentConn = conn;
		const contents = value;
		const blocked = loading || failed;
		void savedNonce;
		void retryNonce;
		// Any dependency change invalidates in-flight attribution so a slow
		// response for the previous file or buffer never lands.
		blameSeq += 1;
		if (blameTimer !== null) {
			clearTimeout(blameTimer);
			blameTimer = null;
		}
		if (!enabled || !path || blocked) {
			blameLines = [];
			untrack(() => applyInlineBlame());
			return;
		}
		blameTimer = setTimeout(() => {
			blameTimer = null;
			void loadBlame(path, currentConn, contents);
		}, 320);
		return () => {
			if (blameTimer !== null) {
				clearTimeout(blameTimer);
				blameTimer = null;
			}
		};
	});

	$effect(() => {
		void gitPrefs.inlineBlame;
		void currentLine;
		void blameLines;
		void editorReady;
		applyInlineBlame();
	});

	$effect(() => {
		if (conflictBlocks.length === 0 && mergeMode) mergeMode = false;
	});

	type ConflictChoice = 'ours' | 'theirs' | 'both';

	function choiceLines(block: ConflictBlock, choice: ConflictChoice): string[] {
		if (choice === 'ours') return block.oursLines;
		if (choice === 'theirs') return block.theirsLines;
		return [...block.oursLines, ...block.theirsLines];
	}

	function applyModelText(next: string): void {
		if (!editor || !monacoNs) return;
		const model = editor.getModel();
		if (!model) return;
		const position = editor.getPosition();
		editor.executeEdits('ide-conflict', [
			{ range: model.getFullModelRange(), text: next, forceMoveMarkers: true },
		]);
		if (position) editor.setPosition(position);
	}

	function resolveConflict(block: ConflictBlock, choice: ConflictChoice): void {
		const model = editor?.getModel();
		const current = model ? model.getValue() : value;
		const lines = current.split('\n');
		const next = [
			...lines.slice(0, block.startLine - 1),
			...choiceLines(block, choice),
			...lines.slice(block.endLine),
		];
		applyModelText(next.join('\n'));
	}

	function resolveAllConflicts(choice: ConflictChoice): void {
		const model = editor?.getModel();
		const current = model ? model.getValue() : value;
		const lines = current.split('\n');
		const blocks = parseConflictBlocks(lines);
		for (let i = blocks.length - 1; i >= 0; i -= 1) {
			const block = blocks[i]!;
			lines.splice(
				block.startLine - 1,
				block.endLine - block.startLine + 1,
				...choiceLines(block, choice),
			);
		}
		applyModelText(lines.join('\n'));
	}

	function stepConflict(direction: 1 | -1): void {
		const blocks = conflictBlocks;
		if (blocks.length === 0 || !editor) return;
		const next = (activeConflictIndex + direction + blocks.length) % blocks.length;
		activeConflictIndex = next;
		const block = blocks[next];
		if (!block) return;
		editor.revealLineInCenter(block.startLine);
		editor.setPosition({ lineNumber: block.startLine, column: 1 });
	}

	function buildConflictZone(block: ConflictBlock): HTMLElement {
		const host = document.createElement('div');
		host.className = 'flex items-center gap-2 px-3 py-0.5 text-micro';
		host.addEventListener('mousedown', (event) => event.preventDefault());
		const label = document.createElement('span');
		label.className = 'text-muted-foreground';
		label.textContent = `#${block.index + 1}`;
		host.appendChild(label);
		const addButton = (text: string, choice: ConflictChoice): void => {
			const button = document.createElement('button');
			button.type = 'button';
			button.className = 'cursor-pointer rounded border border-border px-1.5 py-0.5 hover:bg-muted';
			button.textContent = text;
			button.addEventListener('click', () => resolveConflict(block, choice));
			host.appendChild(button);
		};
		addButton(t('page.ide.conflictTakeOurs'), 'ours');
		addButton(t('page.ide.conflictTakeTheirs'), 'theirs');
		addButton(t('page.ide.conflictTakeBoth'), 'both');
		return host;
	}

	async function markResolved(): Promise<void> {
		if (!filePath || stagingResolved) return;
		stagingResolved = true;
		try {
			await gitActions.runGitAction({
				action: 'stage.toggle',
				params: { path: filePath },
				directory: conn || undefined,
			});
			resolvedPending = false;
		} catch (e) {
			toasts.error(t('page.ide.markResolved'), e instanceof Error ? e.message : undefined);
		} finally {
			stagingResolved = false;
		}
	}

	$effect(() => {
		const blocks = conflictBlocks;
		const attached = `${filePath}\n${conn}`;
		const ready = editorReady && !loading && !failed;
		const instance = editor;
		if (!instance || !monacoNs || !ready) return;
		const signature = `${attached}|${blocks
			.map((block) =>
				[
					block.index,
					block.startLine,
					block.endLine,
					block.oursLines.join('\n'),
					block.baseLines.join('\n'),
					block.theirsLines.join('\n'),
				].join('\u0001'),
			)
			.join('\u0002')}`;
		if (signature === lastZoneKey) return;
		lastZoneKey = signature;
		instance.changeViewZones((accessor) => {
			for (const id of conflictZones) accessor.removeZone(id);
			conflictZones = [];
			for (const block of blocks) {
				const node = buildConflictZone(block);
				const id = accessor.addZone({
					afterLineNumber: Math.max(0, block.startLine - 1),
					heightInLines: 1,
					domNode: node,
				});
				conflictZones.push(id);
			}
		});
		if (blocks.length > 0) {
			hadConflict = true;
			resolvedPending = false;
			activeConflictIndex = Math.min(activeConflictIndex, blocks.length - 1);
		} else if (hadConflict) {
			resolvedPending = true;
		}
	});

	$effect(() => {
		const blocks = conflictBlocks;
		void filePath;
		void conn;
		const instance = editor;
		if (!monacoNs || !instance || loading || failed) return;
		try {
			const model = instance.getModel();
			const decs: MonacoDecoration[] = [];
			for (const block of blocks) {
				decs.push({
					range: new monacoNs.Range(block.startLine, 1, block.startLine, 1),
					options: { isWholeLine: true, className: 'ide-conflict-marker' },
				});
				decs.push({
					range: new monacoNs.Range(block.endLine, 1, block.endLine, 1),
					options: { isWholeLine: true, className: 'ide-conflict-marker' },
				});
				const addBlock = (start: number, end: number, className: string): void => {
					const lineCount = model?.getLineCount() ?? end;
					const safeStart = Math.min(Math.max(1, start), Math.max(1, lineCount));
					const safeEnd = Math.min(Math.max(safeStart, end), Math.max(1, lineCount));
					const maxCol = model ? model.getLineMaxColumn(safeEnd) : 1;
					decs.push({
						range: new monacoNs!.Range(safeStart, 1, safeEnd, maxCol),
						options: { className },
					});
				};
				if (block.oursLines.length > 0)
					addBlock(block.oursStart, block.oursEnd, 'ide-conflict-ours');
				if (block.hasBase && block.baseLines.length > 0)
					addBlock(block.baseStart, block.baseEnd, 'ide-conflict-base');
				if (block.theirsLines.length > 0)
					addBlock(block.theirsStart, block.theirsEnd, 'ide-conflict-theirs');
			}
			conflictDecorations = instance.deltaDecorations(conflictDecorations, decs);
		} catch {
			// Conflict decorations are advisory; editing never depends on them.
		}
	});

	function publishMarkersFor(resource: { scheme: string; path: string }): void {
		if (!monacoNs) return;
		const location = connPathFromFileUri(resource);
		if (!location) return;
		const { conn: markerConn, path } = location;
		const entries: ProblemEntry[] = [];
		try {
			const markers = monacoNs.editor.getModelMarkers({
				resource: resource as unknown as Parameters<
					typeof monacoNs.editor.getModelMarkers
				>[0]['resource'],
			});
			const severity = monacoNs.MarkerSeverity;
			for (const marker of markers) {
				const lspSeverity =
					marker.severity === severity.Error
						? 1
						: marker.severity === severity.Warning
							? 2
							: marker.severity === severity.Info
								? 3
								: 4;
				const rawCode = marker.code;
				const code =
					typeof rawCode === 'string'
						? rawCode
						: rawCode && typeof rawCode === 'object' && typeof rawCode.value === 'string'
							? rawCode.value
							: undefined;
				const tags = marker.tags?.filter((tag) => tag === 1 || tag === 2).map((tag) => Number(tag));
				entries.push({
					severity: lspSeverity,
					message: marker.message,
					source: marker.source,
					code,
					tags: tags && tags.length > 0 ? tags : undefined,
					line: marker.startLineNumber - 1,
					col: marker.startColumn - 1,
					endLine: marker.endLineNumber - 1,
					endCol: marker.endColumn - 1,
				});
			}
		} catch {
			return;
		}
		ide.setProblemEntries(markerConn, path, entries);
	}

	function revealAt(line: number, col?: number | null): void {
		try {
			if (!editor) return;
			const model = editor.getModel();
			const lineCount = model?.getLineCount() ?? null;
			const safeLine =
				typeof lineCount === 'number'
					? Math.min(Math.max(1, Math.floor(line)), Math.max(1, lineCount))
					: Math.max(1, Math.floor(line));
			let safeCol = Math.max(1, Math.floor(col ?? 1));
			try {
				if (model) {
					const maxCol = model.getLineMaxColumn(safeLine);
					if (Number.isFinite(maxCol)) safeCol = Math.min(safeCol, Math.max(1, maxCol));
				}
			} catch {
				// Column clamping is best-effort.
			}
			editor?.revealLineInCenter(safeLine);
			editor?.setPosition({ lineNumber: safeLine, column: safeCol });
		} catch {
			// Reveal is best-effort; the file stays open without positioning.
		}
	}

	onMount(() => {
		textareaValue = value;
		void ensureMonaco();
	});

	onDestroy(() => {
		disposed = true;
		if (blameTimer !== null) {
			clearTimeout(blameTimer);
			blameTimer = null;
		}
		// Models belong to their tabs and are released when the tab closes;
		// only the transient view state is stashed here.
		if (editor && attachedKey) {
			try {
				const [prevConn = '', ...rest] = attachedKey.split('\n');
				stashViewState(prevConn, rest.join('\n'), paneId, editor.saveViewState());
			} catch {
				// View-state capture is best-effort.
			}
		}
		changeDisposable?.dispose();
		cursorDisposable?.dispose();
		markersDisposable?.dispose();
		markersDisposable = null;
		mouseDisposable?.dispose();
		mouseDisposable = null;
		scrollDisposable?.dispose();
		scrollDisposable = null;
		focusDisposable?.dispose();
		focusDisposable = null;
		unregisterEditor?.();
		unregisterEditor = null;
		editor?.dispose();
		editor = null;
	});
</script>

{#if loading}
	<div class="flex h-full items-center justify-center text-caption text-muted-foreground">
		{t('domain.ide.loadingEditor')}
	</div>
{:else if failed}
	<Textarea
		class="h-full min-h-64 resize-none p-3 font-mono"
		bind:value={textareaValue}
		readonly={readOnly}
		spellcheck={false}
		oninput={(e) => onChange?.((e.target as HTMLTextAreaElement).value)}
	/>
{:else}
	<div class="flex h-full min-h-0 flex-col">
		{#if conflictBlocks.length > 0 || resolvedPending}
			<div class="flex items-center gap-2 border-b border-border bg-muted/30 px-3 py-1 text-micro">
				{#if conflictBlocks.length > 0}
					<span class="font-medium">
						{t('page.ide.conflictCount', { count: conflictBlocks.length })}
					</span>
					<IconButton
						icon="chevron-up"
						label={t('page.ide.prevChange')}
						compact
						variant="ghost"
						onclick={() => stepConflict(-1)}
					/>
					<IconButton
						icon="chevron-down"
						label={t('page.ide.nextChange')}
						compact
						variant="ghost"
						onclick={() => stepConflict(1)}
					/>
					<span class="flex-1"></span>
					<Button size="sm" variant="ghost" onclick={() => (mergeMode = !mergeMode)}>
						{mergeMode ? t('page.ide.mergeExit') : t('page.ide.mergeView')}
					</Button>
					<Button size="sm" variant="ghost" onclick={() => resolveAllConflicts('ours')}>
						{t('page.ide.conflictAllOurs')}
					</Button>
					<Button size="sm" variant="ghost" onclick={() => resolveAllConflicts('theirs')}>
						{t('page.ide.conflictAllTheirs')}
					</Button>
				{:else}
					<span class="min-w-0 flex-1">{t('page.ide.conflictResolved')}</span>
					<Button
						size="sm"
						variant="outline"
						disabled={stagingResolved}
						onclick={() => void markResolved()}
					>
						{t('page.ide.markResolved')}
					</Button>
				{/if}
			</div>
		{/if}
		{#if mountError}
			<div
				class="flex items-center gap-2 border-b border-destructive/30 bg-destructive/10 px-3 py-1 text-micro text-destructive"
			>
				<span class="min-w-0 flex-1">{mountError}</span>
				<button
					type="button"
					class="cursor-pointer underline hover:no-underline"
					onclick={() => {
						mountError = null;
						retryNonce += 1;
					}}
				>
					{t('common.retry')}
				</button>
			</div>
		{/if}
		<div class="flex min-h-0 flex-1">
			<div class="relative min-w-0 flex-1">
				<div
					bind:this={container}
					class="h-full min-h-64 w-full overflow-hidden {mergeMode ? 'invisible' : ''}"
				></div>
				{#if mergeMode && mergeSides}
					<div class="absolute inset-0 z-canvas-float bg-background">
						<ConflictMergeView
							{value}
							ours={mergeSides.ours}
							theirs={mergeSides.theirs}
							onInput={(next) => applyModelText(next)}
							onTakeAll={(choice) => resolveAllConflicts(choice)}
							onClose={() => (mergeMode = false)}
						/>
					</div>
				{/if}
			</div>
			{#if gitPrefs.blameColumn && blameRows.length > 0}
				<div
					class="relative w-56 shrink-0 overflow-hidden border-l border-border bg-muted/20 font-mono text-micro"
					aria-label={t('page.ide.blameColumn')}
				>
					<div style="transform: translateY(-{columnScrollTop}px)">
						{#each blameRows as row, index (index)}
							<div
								class="flex items-center gap-1 whitespace-nowrap px-1 {index + 1 === currentLine
									? 'bg-primary/10'
									: ''}"
								style="height: {editorLineHeight}px; line-height: {editorLineHeight}px"
							>
								<span class="w-8 shrink-0 text-right text-muted-foreground">{index + 1}</span>
								<span class="min-w-0 flex-1 truncate text-muted-foreground"
									>{row ? blameLabel(row) : ''}</span
								>
							</div>
						{/each}
					</div>
				</div>
			{/if}
		</div>
	</div>
{/if}
