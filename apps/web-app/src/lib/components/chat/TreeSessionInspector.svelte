<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import { t } from '#lib/i18n';
	import type { ChatSessionController } from '#lib/chat/chat-session.svelte';
	import type { TreeNodeView, TreePoolView } from '#lib/services/conversation-tree';

	interface Props {
		controller: ChatSessionController;
	}

	let { controller }: Props = $props();

	const tree = $derived(controller.tree);
	const selected = $derived<TreeNodeView | null>(
		tree.selectedNodeId ? (tree.nodeById.get(tree.selectedNodeId) ?? null) : null,
	);
	const reparentOptions = $derived(
		tree.nodes.filter((node) => !node.deleted && node.id !== selected?.id),
	);
	let editText = $state('');
	let replyText = $state('');
	let reparentTarget = $state('root');
	let grafts = $state<TreePoolView[]>([]);
	let graftId = $state('');

	function flatten(content: unknown): string {
		if (typeof content === 'string') return content;
		if (!Array.isArray(content)) return '';
		return content
			.map((part) => {
				if (typeof part !== 'object' || part === null) return '';
				const value = part as Record<string, unknown>;
				return typeof value.text === 'string' ? value.text : '';
			})
			.filter(Boolean)
			.join('\n');
	}

	$effect(() => {
		const node = selected;
		if (!node) {
			editText = '';
			replyText = '';
			reparentTarget = 'root';
			return;
		}
		const userEntry = tree.path.find((item) => item.node_id === node.id && item.role === 'user');
		const replyEntry = tree.path.find((item) => item.node_id === node.id && item.role === 'reply');
		editText = userEntry ? flatten(userEntry.message.content) : (node.label ?? '');
		replyText = replyEntry ? flatten(replyEntry.message.content) : '';
		reparentTarget = node.parent === 'root' ? 'root' : node.parent;
	});

	$effect(() => {
		if (controller.viewKind !== 'tree' || !tree.sessionId) return;
		void tree.refreshGrafts().then((items) => {
			grafts = items;
			if (!items.some((item) => item.graft_id === graftId)) {
				graftId = items[0]?.graft_id ?? '';
			}
		});
	});

	function run(action: () => Promise<void>): void {
		void action().finally(() => {
			if (controller.viewKind !== 'tree' || !tree.sessionId) return;
			void tree.refreshGrafts().then((items) => {
				grafts = items;
				if (!items.some((item) => item.graft_id === graftId)) {
					graftId = items[0]?.graft_id ?? '';
				}
			});
		});
	}
</script>

<div class="flex h-full min-h-0 flex-col overflow-y-auto p-3">
	<section class="mb-4">
		<h3 class="mb-2 text-caption font-semibold uppercase tracking-wide text-muted-foreground">
			{t('chat.treeInspector.sessionTitle')}
		</h3>
		<dl class="grid grid-cols-2 gap-x-3 gap-y-1.5 text-caption">
			<dt class="text-muted-foreground">{t('chat.treeInspector.session')}</dt>
			<dd class="truncate font-mono">{tree.sessionId ?? '-'}</dd>
			<dt class="text-muted-foreground">{t('common.version')}</dt>
			<dd>{tree.version}</dd>
			<dt class="text-muted-foreground">{t('chat.treeInspector.nodes')}</dt>
			<dd>{tree.nodes.filter((node) => !node.deleted).length}</dd>
			<dt class="text-muted-foreground">{t('chat.treeInspector.branches')}</dt>
			<dd>{tree.leaves.length}</dd>
			<dt class="text-muted-foreground">{t('chat.treeInspector.activeLeaf')}</dt>
			<dd class="truncate font-mono">{tree.activeLeaf ?? '-'}</dd>
			<dt class="text-muted-foreground">{t('chat.treeInspector.stale')}</dt>
			<dd>{tree.dirtyCount}</dd>
			<dt class="text-muted-foreground">{t('chat.treeInspector.grafts')}</dt>
			<dd>{tree.pool.length}</dd>
			<dt class="text-muted-foreground">{t('chat.treeInspector.stream')}</dt>
			<dd>{tree.streamState}</dd>
		</dl>
		<div class="mt-2 flex flex-wrap gap-1.5">
			<Button size="sm" variant="outline" onclick={() => controller.refresh()}
				>{t('common.refresh')}</Button
			>
			<Button
				size="sm"
				variant="outline"
				disabled={tree.busy}
				onclick={() => run(() => tree.undo())}
			>
				<Icon name="undo" size={12} />
				{t('chat.treeInspector.undoSurgery')}
			</Button>
			<Button
				size="sm"
				variant="destructive"
				disabled={tree.busy}
				onclick={() =>
					run(async () => {
						if (await tree.deleteSession()) await goto(resolve('/chat'));
					})}
			>
				{t('chat.treeInspector.deleteSession')}
			</Button>
		</div>
	</section>

	<section class="mb-4">
		<h3 class="mb-2 text-caption font-semibold uppercase tracking-wide text-muted-foreground">
			{t('chat.treeInspector.nodeTitle')}
		</h3>
		{#if selected}
			<div class="mb-2 rounded-md border border-border bg-muted/20 p-2 text-caption">
				<div class="flex items-center gap-2">
					<span class="font-mono text-micro text-muted-foreground">{selected.id}</span>
					<span class="rounded-full bg-muted px-1.5 py-0.5 text-micro">{selected.kind}</span>
					{#if selected.dirty}
						<span class="rounded-full bg-warning/15 px-1.5 py-0.5 text-micro text-warning"
							>{t('chat.treeInspector.staleBadge')}</span
						>
					{/if}
					{#if selected.id === tree.activeLeaf}
						<span class="rounded-full bg-primary/15 px-1.5 py-0.5 text-micro text-primary"
							>{t('chat.treeInspector.activeBadge')}</span
						>
					{/if}
				</div>
				<p class="mt-1 text-micro text-muted-foreground">
					{selected.reply
						? t('chat.treeInspector.replyState', { state: selected.reply.state })
						: t('chat.treeInspector.noReplyYet')}
					{selected.reply?.model_drift ? ` · ${t('chat.treeInspector.modelDrifted')}` : ''}
				</p>
			</div>
			<textarea
				bind:value={editText}
				rows="4"
				aria-label={t('chat.treeInspector.nodeMessageText')}
				class="mb-2 w-full resize-y rounded-md border border-input bg-card px-2 py-1.5 text-caption focus:outline-none"
			></textarea>
			{#if selected.reply}
				<textarea
					bind:value={replyText}
					rows="3"
					aria-label={t('chat.treeInspector.nodeReplyText')}
					class="mb-2 w-full resize-y rounded-md border border-input bg-card px-2 py-1.5 text-caption focus:outline-none"
				></textarea>
			{/if}
			<div class="mb-2 flex items-center gap-2">
				<select
					bind:value={reparentTarget}
					aria-label={t('chat.treeInspector.newParentNode')}
					class="min-w-0 flex-1 rounded-md border border-input bg-card px-2 py-1 text-caption"
				>
					<option value="root">{t('chat.treeInspector.rootOption')}</option>
					{#each reparentOptions as node (node.id)}
						<option value={node.id}>{node.label ?? node.id}</option>
					{/each}
				</select>
				<Button
					size="sm"
					variant="outline"
					disabled={tree.busy || reparentTarget === selected.parent}
					onclick={() => run(() => tree.reparentNode(selected.id, reparentTarget))}
				>
					{t('chat.treeInspector.reparent')}
				</Button>
			</div>
			<div class="flex flex-wrap gap-1.5">
				<Button
					size="sm"
					variant="outline"
					disabled={!editText.trim() || tree.busy}
					onclick={() => selected && run(() => tree.insertBefore(selected.id, editText.trim()))}
				>
					{t('chat.treeInspector.insertBefore')}
				</Button>
				<Button
					size="sm"
					variant="outline"
					disabled={!editText.trim() || tree.busy}
					onclick={() => selected && run(() => tree.editNode(selected.id, editText.trim()))}
				>
					{t('chat.treeInspector.editAsBranch')}
				</Button>
				<Button
					size="sm"
					variant="outline"
					disabled={!editText.trim() || tree.busy}
					onclick={() => selected && run(() => tree.rewriteNode(selected.id, editText.trim()))}
				>
					{t('chat.treeInspector.rewriteInPlace')}
				</Button>
				{#if selected.reply}
					<Button
						size="sm"
						variant="outline"
						disabled={!replyText.trim() || tree.busy}
						onclick={() => selected && run(() => tree.writeReply(selected.id, replyText.trim()))}
					>
						{t('chat.treeInspector.writeReply')}
					</Button>
					{#if selected.reply.state === 'discarded'}
						<Button
							size="sm"
							variant="outline"
							disabled={tree.busy}
							onclick={() => selected && run(() => tree.restoreReply(selected.id))}
						>
							{t('chat.treeInspector.restoreReply')}
						</Button>
					{:else}
						<Button
							size="sm"
							variant="outline"
							disabled={tree.busy}
							onclick={() => selected && run(() => tree.discardReply(selected.id))}
						>
							{t('chat.treeInspector.discardReply')}
						</Button>
					{/if}
				{/if}
				<Button
					size="sm"
					variant="outline"
					disabled={tree.busy}
					onclick={() => selected && run(() => tree.stepNode(selected.id))}
				>
					{t('chat.treeInspector.regenerate')}
				</Button>
				<Button
					size="sm"
					variant="outline"
					disabled={tree.busy}
					onclick={() => run(() => tree.stepForward())}
				>
					{t('chat.treeInspector.regenerateForward')}
				</Button>
				{#if selected.dirty}
					<Button
						size="sm"
						variant="outline"
						disabled={tree.busy}
						onclick={() => selected && run(() => tree.acknowledgeNode(selected.id))}
					>
						{t('chat.treeInspector.acknowledgeStale')}
					</Button>
				{/if}
				<Button
					size="sm"
					variant="outline"
					disabled={tree.busy || selected.id === 'root'}
					onclick={() => selected && run(() => tree.spliceNode(selected.id))}
				>
					{t('chat.treeInspector.spliceOut')}
				</Button>
				<Button
					size="sm"
					variant="outline"
					disabled={tree.busy || selected.id === 'root'}
					onclick={() => selected && run(() => tree.detachNode(selected.id))}
				>
					{t('chat.treeInspector.detachSubtree')}
				</Button>
				<Button
					size="sm"
					variant="destructive"
					disabled={tree.busy || selected.id === 'root'}
					onclick={() => selected && run(() => tree.deleteNode(selected.id))}
				>
					{t('chat.treeInspector.deleteSubtree')}
				</Button>
			</div>
		{:else}
			<p class="text-caption text-muted-foreground">{t('chat.treeInspector.noNodeSelected')}</p>
		{/if}
	</section>

	<section class="mb-4">
		<h3 class="mb-2 text-caption font-semibold uppercase tracking-wide text-muted-foreground">
			{t('chat.treeInspector.grafts')}
		</h3>
		{#if grafts.length === 0}
			<p class="text-caption text-muted-foreground">{t('chat.treeInspector.noGrafts')}</p>
		{:else}
			<div class="flex items-center gap-2">
				<select
					bind:value={graftId}
					aria-label={t('chat.treeInspector.detachedSubtree')}
					class="min-w-0 flex-1 rounded-md border border-input bg-card px-2 py-1 text-caption"
				>
					{#each grafts as graft (graft.graft_id)}
						<option value={graft.graft_id}>
							{t('chat.treeInspector.graftNodes', {
								label: graft.label ?? graft.graft_id,
								count: graft.node_count,
							})}
						</option>
					{/each}
				</select>
				<Button
					size="sm"
					variant="outline"
					disabled={!graftId || !selected || tree.busy}
					onclick={() => selected && graftId && run(() => tree.attachGraft(graftId, selected.id))}
				>
					{t('chat.treeInspector.attachHere')}
				</Button>
			</div>
		{/if}
	</section>

	<section class="mb-4">
		<h3 class="mb-2 text-caption font-semibold uppercase tracking-wide text-muted-foreground">
			{t('chat.treeInspector.dirtyTitle')}
		</h3>
		{#if tree.snapshot?.dirty.entries.length}
			<ul class="space-y-1 text-caption">
				{#each tree.snapshot.dirty.entries as entry (entry.node_id)}
					<li class="flex items-center gap-2">
						<span class="font-mono text-micro text-muted-foreground">{entry.node_id}</span>
						<span class="text-warning">{t('chat.treeInspector.staleReply')}</span>
					</li>
				{/each}
			</ul>
		{:else}
			<p class="text-caption text-muted-foreground">{t('chat.treeInspector.allCurrent')}</p>
		{/if}
	</section>

	<section>
		<h3 class="mb-2 text-caption font-semibold uppercase tracking-wide text-muted-foreground">
			{t('chat.treeInspector.toolsTitle')}
		</h3>
		{#if tree.tools.length === 0}
			<p class="text-caption text-muted-foreground">{t('chat.treeInspector.noTools')}</p>
		{:else}
			<ul class="space-y-1 text-caption">
				{#each tree.tools as tool (tool.callId)}
					<li class="flex items-center gap-2">
						<Icon name="terminal" size={11} class="text-muted-foreground" />
						<span class="truncate">{tool.toolName}</span>
						<span class={tool.success ? 'text-success' : 'text-error'}>
							{tool.success ? t('chat.treeInspector.okBadge') : t('chat.treeInspector.failedBadge')}
						</span>
					</li>
				{/each}
			</ul>
		{/if}
	</section>
</div>
