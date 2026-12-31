<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import type { IconName } from '#lib/ui/icons/paths';
	import { ide } from '#lib/stores/ide.svelte';
	import { fetchLspDocumentSymbols } from '#lib/ide/lsp-providers';
	import { t } from '#lib/i18n';

	interface SymbolItem {
		line: number;
		label: string;
		depth: number;
		kind: 'heading' | 'function' | 'class' | 'type' | 'module';
	}

	const active = $derived(ide.active());

	type LspOutlineSymbol = {
		name: string;
		line: number;
		endLine: number;
		depth: number;
		kind: string;
	};
	let lspSymbols = $state<LspOutlineSymbol[] | null>(null);
	let lspSymbolKey = '';

	function outlineKind(kind: string): SymbolItem['kind'] {
		if (kind === 'function' || kind === 'method' || kind === 'constructor') return 'function';
		if (kind === 'class' || kind === 'struct' || kind === 'enum' || kind === 'enumMember')
			return 'class';
		if (kind === 'module' || kind === 'namespace' || kind === 'package') return 'module';
		return 'type';
	}

	const symbols = $derived.by<SymbolItem[]>(() => {
		if (!active || active.isBinary) return [];
		if (lspSymbols) {
			return lspSymbols.map((symbol) => ({
				line: symbol.line,
				label: symbol.name,
				depth: symbol.depth,
				kind: outlineKind(symbol.kind),
			}));
		}
		return extractSymbols(active.content, active.language, active.path);
	});

	// Prefer the language server's document symbols; the regex
	// extraction above stays as the fallback until (and unless) a
	// server answers. Debounced so typing does not flood queries.
	$effect(() => {
		const current = active;
		if (!current || current.isBinary) {
			lspSymbols = null;
			lspSymbolKey = '';
			return;
		}
		const { conn, path, language, content } = current;
		void content;
		const key = `${conn}\n${path}`;
		if (key !== lspSymbolKey) {
			lspSymbolKey = key;
			lspSymbols = null;
		}
		let cancelled = false;
		const timer = setTimeout(() => {
			void fetchLspDocumentSymbols(conn, path, language).then((result) => {
				if (!cancelled && result) lspSymbols = result;
			});
		}, 400);
		return () => {
			cancelled = true;
			clearTimeout(timer);
		};
	});

	function indentation(line: string): number {
		const match = /^[ \t]*/.exec(line);
		if (!match) return 0;
		const width = match[0].replace(/\t/g, '  ').length;
		return Math.min(6, Math.floor(width / 2));
	}

	function extractSymbols(content: string, language: string, path: string): SymbolItem[] {
		const items: SymbolItem[] = [];
		const lines = content.split('\n', 4000);
		const lowerPath = path.toLowerCase();
		const isMarkdown =
			language === 'markdown' ||
			lowerPath.endsWith('.md') ||
			lowerPath.endsWith('.mdx') ||
			lowerPath.endsWith('.markdown');

		if (isMarkdown) {
			let fenced = false;
			for (let index = 0; index < lines.length; index += 1) {
				const line = lines[index] ?? '';
				if (/^\s*(```|~~~)/.test(line)) {
					fenced = !fenced;
					continue;
				}
				if (fenced) continue;
				const heading = /^(#{1,6})\s+(.+?)\s*#*\s*$/.exec(line);
				if (heading?.[2]) {
					items.push({
						line: index + 1,
						label: heading[2],
						depth: (heading[1]?.length ?? 1) - 1,
						kind: 'heading',
					});
				}
			}
			return items.slice(0, 500);
		}

		const tsLike =
			language === 'typescript' ||
			language === 'javascript' ||
			language === 'typescriptreact' ||
			language === 'javascriptreact' ||
			/\.(ts|tsx|js|jsx|mts|cts|mjs|cjs)$/.test(lowerPath);
		const rust = language === 'rust' || lowerPath.endsWith('.rs');
		const python = language === 'python' || lowerPath.endsWith('.py');

		for (let index = 0; index < lines.length; index += 1) {
			const line = lines[index] ?? '';
			const trimmed = line.trim();
			if (!trimmed || trimmed.startsWith('//') || trimmed.startsWith('#')) continue;
			const depth = indentation(line);
			let item: SymbolItem | null = null;

			if (rust) {
				const declaration =
					/^(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(fn|struct|enum|trait|mod)\s+([A-Za-z0-9_]+)/.exec(
						trimmed,
					);
				const implementation =
					/^impl(?:<[^>]*>)?\s+(?:[A-Za-z0-9_:<>]+\s+for\s+)?([A-Za-z0-9_]+)/.exec(trimmed);
				if (declaration?.[2]) {
					item = {
						line: index + 1,
						label: `${declaration[1] ?? ''} ${declaration[2]}`.trim(),
						depth,
						kind: declaration[1] === 'mod' ? 'module' : 'type',
					};
				} else if (implementation?.[1]) {
					item = {
						line: index + 1,
						label: `impl ${implementation[1]}`,
						depth,
						kind: 'class',
					};
				}
			} else if (python) {
				const declaration = /^(?:async\s+)?(def|class)\s+([A-Za-z0-9_]+)/.exec(trimmed);
				if (declaration?.[2]) {
					item = {
						line: index + 1,
						label: declaration[2],
						depth,
						kind: declaration[1] === 'class' ? 'class' : 'function',
					};
				}
			} else if (tsLike) {
				const declaration =
					/^(?:export\s+)?(?:default\s+)?(?:declare\s+)?(?:abstract\s+)?(class|interface|type|enum)\s+([A-Za-z0-9_$]+)/.exec(
						trimmed,
					);
				const fn = /^(?:export\s+)?(?:default\s+)?(?:async\s+)?function\s+([A-Za-z0-9_$]+)/.exec(
					trimmed,
				);
				const arrow =
					/^(?:export\s+)?(?:const|let|var)\s+([A-Za-z0-9_$]+)\s*=\s*(?:async\s*)?(?:\([^)]*\)|[A-Za-z0-9_$]+)\s*=>/.exec(
						trimmed,
					);
				if (declaration?.[2]) {
					item = {
						line: index + 1,
						label: `${declaration[1]} ${declaration[2]}`,
						depth,
						kind: declaration[1] === 'class' ? 'class' : 'type',
					};
				} else if (fn?.[1]) {
					item = { line: index + 1, label: fn[1], depth, kind: 'function' };
				} else if (arrow?.[1]) {
					item = { line: index + 1, label: arrow[1], depth, kind: 'function' };
				}
			}

			if (!item) {
				const generic =
					/^(?:export\s+)?(function|class|interface|type|enum|struct|trait|def|fn)\s+([A-Za-z0-9_$]+)/.exec(
						trimmed,
					);
				if (generic?.[2]) {
					item = {
						line: index + 1,
						label: `${generic[1]} ${generic[2]}`,
						depth,
						kind: generic[1] === 'class' ? 'class' : 'function',
					};
				}
			}

			if (item) {
				items.push(item);
				if (items.length >= 500) break;
			}
		}
		return items;
	}

	function iconFor(kind: SymbolItem['kind']): IconName {
		if (kind === 'heading') return 'hash';
		if (kind === 'class') return 'blocks';
		if (kind === 'type') return 'layers';
		if (kind === 'module') return 'folder';
		return 'code';
	}

	function jump(line: number): void {
		if (!active) return;
		void ide.openFile(active.path, false, line, 1, active.conn);
	}
</script>

<div class="flex h-full min-h-0 flex-col">
	{#if !active}
		<p class="px-3 py-4 text-caption text-muted-foreground">{t('page.ide.outlineNoFile')}</p>
	{:else if symbols.length === 0}
		<p class="px-3 py-4 text-caption text-muted-foreground">{t('page.ide.outlineEmpty')}</p>
	{:else}
		<div class="min-h-0 flex-1 overflow-y-auto py-1">
			{#each symbols as symbol (`${symbol.line}:${symbol.label}`)}
				<button
					type="button"
					onclick={() => jump(symbol.line)}
					class="flex w-full items-center gap-1.5 rounded px-2 py-1 text-left text-caption text-foreground transition-colors hover:bg-[hsl(var(--state-hover))]"
					style:padding-left={`${8 + symbol.depth * 12}px`}
				>
					<Icon name={iconFor(symbol.kind)} size="xs" class="shrink-0 text-muted-foreground" />
					<span class="min-w-0 flex-1 truncate">{symbol.label}</span>
					<span class="shrink-0 text-micro tabular-nums text-muted-foreground">{symbol.line}</span>
				</button>
			{/each}
		</div>
	{/if}
</div>
