<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import Segmented from '#lib/ui/components/Segmented.svelte';
	import type { IconName } from '#lib/ui/icons/paths';
	import { ide } from '#lib/stores/ide.svelte';
	import type { ProblemEntry } from '#lib/ide/file-decorations';
	import { runEditorActionAt } from '#lib/ide/editor-actions';
	import { t } from '#lib/i18n';

	interface ProblemRow {
		conn: string;
		path: string;
		entry: ProblemEntry;
	}

	let query = $state('');
	let filter = $state('all');

	// Rows arrive sorted by path/position from the store; group
	// consecutive rows of one file under a single header.
	const rows = $derived(ide.allProblems());
	const counts = $derived.by(() => {
		let errors = 0;
		let warnings = 0;
		let info = 0;
		for (const row of rows) {
			if (row.entry.severity === 1) errors += 1;
			else if (row.entry.severity === 2) warnings += 1;
			else info += 1;
		}
		return { errors, warnings, info };
	});
	const filterItems = $derived([
		{ id: 'all', label: t('page.ide.problemsFilterAll'), count: rows.length },
		{ id: 'error', label: t('page.ide.problemsFilterErrors'), count: counts.errors },
		{ id: 'warning', label: t('page.ide.problemsFilterWarnings'), count: counts.warnings },
		{ id: 'info', label: t('page.ide.problemsFilterInfo'), count: counts.info },
	]);
	const filteredRows = $derived.by(() => {
		const needle = query.trim().toLowerCase();
		return rows.filter((row) => {
			const severity = row.entry.severity;
			if (filter === 'error' && severity !== 1) return false;
			if (filter === 'warning' && severity !== 2) return false;
			if (filter === 'info' && severity !== 3 && severity !== 4) return false;
			if (!needle) return true;
			const haystack = `${row.entry.message} ${row.entry.source ?? ''} ${row.entry.code ?? ''} ${row.path}`;
			return haystack.toLowerCase().includes(needle);
		});
	});
	const groups = $derived.by(() => {
		const grouped: Array<{ conn: string; path: string; items: ProblemRow[] }> = [];
		for (const row of filteredRows) {
			const last = grouped[grouped.length - 1];
			if (last && last.conn === row.conn && last.path === row.path) {
				last.items.push(row);
			} else {
				grouped.push({ conn: row.conn, path: row.path, items: [row] });
			}
		}
		return grouped;
	});

	function iconFor(severity: number): { name: IconName; class: string } {
		if (severity === 1) return { name: 'alert-circle', class: 'text-destructive' };
		if (severity === 2) return { name: 'alert-triangle', class: 'text-warning' };
		return { name: 'alert-circle', class: 'text-muted-foreground' };
	}

	function jump(row: ProblemRow): void {
		void ide.openFile(row.path, false, row.entry.line + 1, row.entry.col + 1, row.conn);
	}

	function quickFix(row: ProblemRow): void {
		const line = row.entry.line + 1;
		const col = row.entry.col + 1;
		void ide
			.openFile(row.path, false, line, col, row.conn)
			.then(() => runEditorActionAt(row.conn, row.path, line, col, 'editor.action.quickFix'));
	}
</script>

<div class="flex h-full min-h-0 flex-col">
	{#if rows.length === 0}
		<p class="px-3 py-4 text-caption text-muted-foreground">{t('page.ide.problemsEmpty')}</p>
	{:else}
		<div class="space-y-1 border-b border-border p-2">
			<Input
				size="sm"
				bind:value={query}
				placeholder={t('page.ide.problemsSearchPlaceholder')}
				aria-label={t('page.ide.problemsSearchPlaceholder')}
			/>
			<Segmented items={filterItems} bind:value={filter} size="sm" class="border-b-0" />
		</div>
		{#if filteredRows.length === 0}
			<p class="px-3 py-4 text-caption text-muted-foreground">{t('page.ide.problemsNoMatch')}</p>
		{:else}
			<div class="min-h-0 flex-1 overflow-y-auto py-1">
				{#each groups as group (`${group.conn}\n${group.path}`)}
					<p class="px-2 pt-2 pb-1 text-micro font-medium text-muted-foreground" title={group.path}>
						<span class="block truncate">{group.path}</span>
					</p>
					{#each group.items as row (`${row.entry.line}:${row.entry.col}:${row.entry.severity}:${row.entry.code ?? ''}:${row.entry.message}`)}
						{@const icon = iconFor(row.entry.severity)}
						<div
							class="flex w-full items-center gap-1 rounded px-2 py-1 text-caption text-foreground transition-colors hover:bg-[hsl(var(--state-hover))]"
						>
							<button
								type="button"
								onclick={() => jump(row)}
								class="flex min-w-0 flex-1 items-center gap-1.5 text-left"
							>
								<Icon name={icon.name} size="xs" class="shrink-0 {icon.class}" />
								<span class="min-w-0 flex-1 truncate">{row.entry.message}</span>
								{#if row.entry.code}
									<span class="shrink-0 text-micro text-muted-foreground">{row.entry.code}</span>
								{/if}
								{#if row.entry.source}
									<span class="shrink-0 text-micro text-muted-foreground">{row.entry.source}</span>
								{/if}
								<span class="shrink-0 text-micro tabular-nums text-muted-foreground">
									{row.entry.line + 1}:{row.entry.col + 1}
								</span>
							</button>
							<IconButton
								icon="sparkles"
								label={t('page.ide.problemsQuickFix')}
								compact
								variant="ghost"
								onclick={() => quickFix(row)}
							/>
						</div>
					{/each}
				{/each}
			</div>
		{/if}
	{/if}
</div>
