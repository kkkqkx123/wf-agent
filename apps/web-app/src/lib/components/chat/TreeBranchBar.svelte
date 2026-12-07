<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import { t } from '#lib/i18n';
	import { cn } from '#lib/ui/cn';
	import type { ChatSessionController } from '#lib/chat/chat-session.svelte';
	import type { TreeNodeView } from '#lib/services/conversation-tree';

	interface Props {
		controller: ChatSessionController;
	}

	let { controller }: Props = $props();

	const tree = $derived(controller.tree);

	function leafLabel(node: TreeNodeView, index: number): string {
		if (node.label) return node.label;
		return t('chat.treeBranchBar.branchLabel', { index: index + 1 });
	}

	function isActive(nodeId: string): boolean {
		return tree.activeLeaf === nodeId;
	}

	function isPreview(nodeId: string): boolean {
		return tree.selectedNodeId === nodeId;
	}
</script>

<div class="shrink-0 border-t border-border bg-muted/20 px-3 py-2">
	<div class="mb-1.5 flex items-center gap-2 text-micro text-muted-foreground">
		<Icon name="git-branch" size={12} />
		<span class="font-semibold uppercase tracking-wide">{t('chat.treeBranchBar.title')}</span>
		<span
			>{t('chat.treeBranchBar.nodesCount', {
				count: tree.nodes.filter((node) => !node.deleted).length,
			})}</span
		>
		{#if tree.dirtyCount > 0}
			<span class="rounded-full bg-warning/15 px-1.5 py-0.5 text-warning">
				{t('chat.treeBranchBar.staleCount', { count: tree.dirtyCount })}
			</span>
		{/if}
		{#if tree.step}
			<span class="rounded-full bg-info/15 px-1.5 py-0.5 text-info">
				{t('chat.treeBranchBar.stepped', { done: tree.step.done, total: tree.step.total })}
			</span>
		{/if}
		{#if tree.selectedNodeId && tree.selectedNodeId !== tree.activeLeaf}
			<span class="truncate">
				· {t('chat.treeBranchBar.replyingUnder', { id: tree.selectedNodeId.slice(0, 8) })}
			</span>
		{/if}
	</div>
	<div class="flex gap-1.5 overflow-x-auto pb-0.5">
		{#each tree.leaves as leaf, index (leaf.id)}
			<button
				type="button"
				disabled={tree.busy}
				onclick={() => void tree.setActiveLeaf(leaf.id)}
				class={cn(
					'flex max-w-48 shrink-0 items-center gap-1.5 rounded-md border px-2 py-1 text-caption transition-colors disabled:opacity-50',
					isActive(leaf.id)
						? 'border-primary bg-primary/10 text-foreground'
						: isPreview(leaf.id)
							? 'border-primary/60 bg-primary/5 text-foreground'
							: 'border-border bg-card text-muted-foreground hover:text-foreground',
				)}
				title={leaf.label ?? leaf.id}
			>
				{#if isActive(leaf.id)}
					<Icon name="check" size={11} class="shrink-0 text-primary" />
				{/if}
				<span class="truncate">{leafLabel(leaf, index)}</span>
				{#if leaf.dirty}
					<span
						class="size-1.5 shrink-0 rounded-full bg-warning"
						title={t('chat.treeBranchBar.staleTitle')}
					></span>
				{/if}
			</button>
		{:else}
			<span class="text-caption text-muted-foreground">
				{t('chat.treeBranchBar.empty')}
			</span>
		{/each}
		{#if tree.pool.length > 0}
			<span class="ml-1 flex shrink-0 items-center gap-1 text-micro text-muted-foreground">
				<Icon name="archive" size={11} />
				{t('chat.treeBranchBar.graftedCount', { count: tree.pool.length })}
			</span>
		{/if}
	</div>
	{#if tree.error}
		<p class="mt-1.5 flex items-center gap-1 text-micro text-error">
			<Icon name="alert-triangle" size={11} />
			<span class="truncate">{tree.error}</span>
			<button type="button" class="underline" onclick={() => void tree.refresh()}
				>{t('common.retry')}</button
			>
		</p>
	{/if}
</div>
