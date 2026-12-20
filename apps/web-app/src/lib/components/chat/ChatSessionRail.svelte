<script lang="ts">
	import { onMount } from 'svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import { sessions } from '#lib/stores/sessions.svelte';
	import ResizeHandle from '#lib/components/layout/ResizeHandle.svelte';
	import ChatSessionList from '#lib/components/chat/ChatSessionList.svelte';
	import { t } from '#lib/i18n';

	const WIDTH_KEY = 'wf.chat.sessionRail.width';
	const COLLAPSED_KEY = 'wf.chat.sessionRail.collapsed';
	const DEFAULT_WIDTH = 264;
	const MIN_WIDTH = 200;
	const MAX_WIDTH = 360;

	let width = $state(DEFAULT_WIDTH);
	let collapsed = $state(false);

	onMount(() => {
		try {
			const raw = localStorage.getItem(WIDTH_KEY);
			const parsed = raw === null ? NaN : Number.parseInt(raw, 10);
			if (Number.isFinite(parsed)) width = Math.min(MAX_WIDTH, Math.max(MIN_WIDTH, parsed));
			collapsed = localStorage.getItem(COLLAPSED_KEY) === '1';
		} catch {
			// Storage may be unavailable; defaults still apply.
		}
		void sessions.refresh();
	});

	function persistWidth(next: number): void {
		width = Math.min(MAX_WIDTH, Math.max(MIN_WIDTH, Math.round(next)));
		try {
			localStorage.setItem(WIDTH_KEY, String(width));
		} catch {
			// Storage may be unavailable; the in-memory width still applies.
		}
	}

	function persistCollapsed(next: boolean): void {
		collapsed = next;
		try {
			if (next) localStorage.setItem(COLLAPSED_KEY, '1');
			else localStorage.removeItem(COLLAPSED_KEY);
		} catch {
			// Storage may be unavailable; the in-memory state still applies.
		}
	}

	function resetWidth(): void {
		persistWidth(DEFAULT_WIDTH);
	}
</script>

{#if collapsed}
	<div
		class="hidden w-10 shrink-0 cursor-default flex-col items-center gap-1 border-r border-border bg-card py-2 select-none lg:flex"
	>
		<IconButton
			icon="plus"
			label={t('chat.sessionRail.newSession')}
			onclick={() => sessions.startDraft()}
		/>
		<IconButton
			icon="panel-left"
			label={t('chat.sessionRail.expand')}
			onclick={() => persistCollapsed(false)}
		/>
	</div>
{:else}
	<aside
		class="relative hidden min-h-0 shrink-0 cursor-default flex-col border-r border-border bg-card select-none lg:flex"
		style:width={`${width}px`}
	>
		<div class="flex h-12 shrink-0 items-center gap-1 border-b border-border px-2">
			<button
				type="button"
				onclick={() => sessions.startDraft()}
				class="flex min-w-0 flex-1 items-center gap-1.5 rounded-md px-2 py-1.5 text-body font-medium transition-colors hover:bg-[hsl(var(--state-hover))]"
			>
				<Icon name="plus" size="sm" class="shrink-0" />
				<span class="truncate">{t('chat.sessionRail.newSession')}</span>
			</button>
			<IconButton
				icon="refresh"
				label={t('chat.sessionRail.refresh')}
				compact
				onclick={() => void sessions.refresh()}
			/>
			<IconButton
				icon="panel-left"
				label={t('chat.sessionRail.collapse')}
				compact
				onclick={() => persistCollapsed(true)}
			/>
		</div>
		<ChatSessionList />
		<ResizeHandle
			label={t('layout.sidebar.resize')}
			axis="x"
			step={8}
			class="absolute top-0 right-0 z-canvas h-full w-1.5"
			pillClass="h-full w-full bg-transparent hover:bg-primary/20"
			pillActiveClass="bg-primary/20"
			onResize={(delta) => persistWidth(width + delta)}
			onReset={resetWidth}
		/>
	</aside>
{/if}
