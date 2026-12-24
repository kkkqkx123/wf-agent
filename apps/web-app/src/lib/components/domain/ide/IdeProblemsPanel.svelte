<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import type { IconName } from '#lib/ui/icons/paths';
	import { ide } from '#lib/stores/ide.svelte';
	import type { ProblemEntry } from '#lib/ide/file-decorations';
	import { t } from '#lib/i18n';

	interface ProblemRow {
		conn: string;
		path: string;
		entry: ProblemEntry;
	}

	// Rows arrive sorted by path/position from the store; group
	// consecutive rows of one file under a single header.
	const rows = $derived(ide.allProblems());
	const groups = $derived.by(() => {
		const grouped: Array<{ conn: string; path: string; items: ProblemRow[] }> = [];
		for (const row of rows) {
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
</script>

<div class="flex h-full min-h-0 flex-col">
	{#if rows.length === 0}
		<p class="px-3 py-4 text-caption text-muted-foreground">{t('page.ide.problemsEmpty')}</p>
	{:else}
		<div class="min-h-0 flex-1 overflow-y-auto py-1">
			{#each groups as group (`${group.conn}\n${group.path}`)}
				<p class="px-2 pt-2 pb-1 text-micro font-medium text-muted-foreground" title={group.path}>
					<span class="block truncate">{group.path}</span>
				</p>
				{#each group.items as row (`${row.entry.line}:${row.entry.col}:${row.entry.severity}:${row.entry.message}`)}
					{@const icon = iconFor(row.entry.severity)}
					<button
						type="button"
						onclick={() => jump(row)}
						class="flex w-full items-center gap-1.5 rounded px-2 py-1 text-left text-caption text-foreground transition-colors hover:bg-[hsl(var(--state-hover))]"
					>
						<Icon name={icon.name} size="xs" class="shrink-0 {icon.class}" />
						<span class="min-w-0 flex-1 truncate">{row.entry.message}</span>
						{#if row.entry.source}
							<span class="shrink-0 text-micro text-muted-foreground">{row.entry.source}</span>
						{/if}
						<span class="shrink-0 text-micro tabular-nums text-muted-foreground">
							{row.entry.line + 1}:{row.entry.col + 1}
						</span>
					</button>
				{/each}
			{/each}
		</div>
	{/if}
</div>
