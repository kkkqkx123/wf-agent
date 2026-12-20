<script lang="ts">
	import { page } from '$app/state';
	import { resolve } from '$app/paths';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import ResizeHandle from '#lib/components/layout/ResizeHandle.svelte';
	import WorkspaceSwitcher from '#lib/components/layout/WorkspaceSwitcher.svelte';
	import Tooltip from '#lib/ui/components/Tooltip.svelte';
	import { NAV_FOOTER, NAV_GROUPS, navItemFor } from '#lib/config/navigation';
	import { resolveAppPath } from '#lib/utils/route';
	import {
		SIDEBAR_WIDTH_MAX,
		SIDEBAR_WIDTH_MIN,
		preferences,
	} from '#lib/stores/preferences.svelte';
	import { ui } from '#lib/stores/ui.svelte';
	import { computeColumnsBudget } from '#lib/layout/columns-budget';
	import { tick } from 'svelte';
	import { cn } from '#lib/ui/cn';
	import { t } from '#lib/i18n';

	const RAIL_WIDTH = '3.5rem';
	const SIDEBAR_DEFAULT_WIDTH = 212;
	// Fixed horizontal chrome around a nav label, in CSS px: nav px-2 (16)
	// + row px-2 (16) + icon (15) + gap-2 (8) + aside border-r (1).
	const SIDEBAR_LABEL_CHROME = 56;
	// Breathing room after the longest label so text never kisses the edge.
	const SIDEBAR_CONTENT_FUDGE = 8;

	// Dragging writes the persisted preference; the column budget decides the
	// rendered width and can force the rail while the inspector needs room.
	// The suggestion is never persisted: it yields as space recovers.
	const layoutBudget = $derived(
		computeColumnsBudget({
			containerWidth: ui.viewportWidth,
			sidebarWidth: preferences.sidebarWidth,
			sidebarCollapsed: preferences.sidebarCollapsed,
			inspectorWidth: preferences.inspectorWidth,
			inspectorOpen: ui.inspectorOpen,
			inspectorPinned: preferences.inspectorPinned,
		}),
	);

	let navElement: HTMLElement | null = $state(null);
	let headerElement: HTMLElement | null = $state(null);
	// Widest rendered nav label, in CSS px. Labels are static for the page
	// lifetime (a locale switch reloads the tab), so this is measured on mount
	// and when the font scale changes, not on every width change.
	let widestLabel = $state(0);
	// The brand title drops out instead of truncating once the header itself
	// overflows; brandNeed caches the width required to show it again.
	let brandHidden = $state(false);
	let brandNeed = $state(0);

	function measureLabels(): void {
		if (!navElement) return;
		let widest = 0;
		for (const node of navElement.querySelectorAll('[data-nav-label]')) {
			if (node instanceof HTMLElement) widest = Math.max(widest, node.scrollWidth);
		}
		widestLabel = widest;
	}

	/** Narrowest width that still fits the longest label without truncation. */
	function sidebarFloor(): number {
		const content = Math.ceil(widestLabel) + SIDEBAR_LABEL_CHROME + SIDEBAR_CONTENT_FUDGE;
		return Math.min(SIDEBAR_WIDTH_MAX, Math.max(SIDEBAR_WIDTH_MIN, content));
	}

	function syncBrandVisibility(): void {
		if (!headerElement) return;
		if (brandHidden) {
			if (layoutBudget.sidebarWidth < brandNeed) return;
			brandHidden = false;
			// The title renders on the next flush; verify the fit afterwards.
			void tick().then(() => {
				const header = headerElement;
				if (!brandHidden && header && header.scrollWidth > header.clientWidth + 1) {
					brandNeed = Math.ceil(header.scrollWidth) + 4;
					brandHidden = true;
				}
			});
			return;
		}
		if (headerElement.scrollWidth > headerElement.clientWidth + 1) {
			brandNeed = Math.ceil(headerElement.scrollWidth) + 4;
			brandHidden = true;
		}
	}

	function resetSidebarWidth(): void {
		preferences.setSidebarWidth(SIDEBAR_DEFAULT_WIDTH);
	}

	const activeItem = $derived(navItemFor(page.url.pathname));

	$effect(() => {
		// Text metrics follow the font scale; chrome (rem padding, fixed icons)
		// does not, so re-measure labels only when type changes.
		void preferences.fontSize;
		void preferences.density;
		measureLabels();
		syncBrandVisibility();
	});

	$effect(() => {
		// The brand title drops out or returns as the width crosses its need;
		// the budget width is what actually renders.
		void layoutBudget.sidebarWidth;
		void layoutBudget.sidebarCollapsed;
		syncBrandVisibility();
	});

	function isActive(href: string): boolean {
		const item = activeItem;
		return !!item && (item.href === href || item.href.startsWith(href));
	}

	function navigate(): void {
		ui.closeMobileNav();
	}
</script>

{#if layoutBudget.sidebarCollapsed}
	<aside
		class="flex shrink-0 cursor-default flex-col border-r border-sidebar-border bg-sidebar select-none"
		style:width={RAIL_WIDTH}
	>
		<div class="flex h-12 items-center justify-center border-b border-sidebar-border">
			<IconButton
				icon="panel-left"
				label={t('layout.sidebar.expand')}
				onclick={() => preferences.toggleSidebar()}
			/>
		</div>

		<nav class="flex flex-1 flex-col items-center gap-1 overflow-y-auto py-2 scrollbar-none">
			<div class="w-full px-1.5">
				<WorkspaceSwitcher compact />
			</div>
			{#each NAV_GROUPS as group (group.id)}
				<div class="mb-1 w-full px-1.5">
					<div class="mb-1 h-px bg-sidebar-border"></div>
					{#each group.items as item (item.href)}
						<Tooltip text={item.label()} side="right" class="w-full">
							<a
								href={resolveAppPath(item.href)}
								onclick={navigate}
								aria-label={item.label()}
								aria-current={isActive(item.href) ? 'page' : undefined}
								class={cn(
									'flex h-8 w-full items-center justify-center rounded-md transition-colors',
									isActive(item.href)
										? 'bg-[hsl(var(--state-selected))] text-foreground'
										: 'text-sidebar-foreground/70 hover:bg-[hsl(var(--state-hover))] hover:text-foreground',
								)}
							>
								<Icon name={item.icon} size="md" />
							</a>
						</Tooltip>
					{/each}
				</div>
			{/each}
			{#each NAV_FOOTER as item (item.href)}
				<div class="mb-1 w-full px-1.5">
					<div class="mb-1 h-px bg-sidebar-border"></div>
					<Tooltip text={item.label()} side="right" class="w-full">
						<a
							href={resolveAppPath(item.href)}
							onclick={navigate}
							aria-label={item.label()}
							aria-current={isActive(item.href) ? 'page' : undefined}
							class={cn(
								'flex h-8 w-full items-center justify-center rounded-md transition-colors',
								isActive(item.href)
									? 'bg-[hsl(var(--state-selected))] text-foreground'
									: 'text-sidebar-foreground/70 hover:bg-[hsl(var(--state-hover))] hover:text-foreground',
							)}
						>
							<Icon name={item.icon} size="md" />
						</a>
					</Tooltip>
				</div>
			{/each}
		</nav>
	</aside>
{:else}
	<aside
		class="relative flex shrink-0 cursor-default flex-col border-r border-sidebar-border bg-sidebar select-none"
		style:width={`${layoutBudget.sidebarWidth}px`}
	>
		<ResizeHandle
			label={t('layout.sidebar.resize')}
			axis="x"
			step={8}
			class="absolute top-0 right-0 z-canvas h-full w-1.5"
			pillClass="h-full w-full bg-transparent hover:bg-primary/20"
			pillActiveClass="bg-primary/20"
			onResize={(delta) =>
				preferences.setSidebarWidth(Math.max(sidebarFloor(), preferences.sidebarWidth + delta))}
			onReset={resetSidebarWidth}
		/>
		<div
			bind:this={headerElement}
			class="flex h-12 items-center justify-between gap-2 border-b border-sidebar-border px-3"
		>
			<a href={resolve('/')} class="flex min-w-0 items-center gap-2" onclick={navigate}>
				<span
					class="flex h-6 w-6 shrink-0 items-center justify-center rounded-md bg-brand text-brand-foreground"
				>
					<Icon name="workflow" size="sm" />
				</span>
				{#if !brandHidden}
					<span class="min-w-0 truncate text-title font-semibold text-sidebar-foreground"
						>wf-agent</span
					>
				{/if}
			</a>
			<IconButton
				icon="panel-left"
				label={t('layout.sidebar.collapse')}
				compact
				onclick={() => preferences.toggleSidebar()}
			/>
		</div>

		<div class="px-2 pt-2">
			<WorkspaceSwitcher />
		</div>

		<nav bind:this={navElement} class="flex-1 overflow-x-hidden overflow-y-auto px-2 py-2">
			{#each NAV_GROUPS as group (group.id)}
				<div class="mb-3">
					<p class="px-2 pb-1 text-micro uppercase tracking-wide text-muted-foreground">
						{group.label()}
					</p>
					<div class="space-y-0.5">
						{#each group.items as item (item.href)}
							<a
								href={resolveAppPath(item.href)}
								onclick={navigate}
								aria-current={isActive(item.href) ? 'page' : undefined}
								class={cn(
									'flex h-[var(--nav-row-h)] items-center gap-2 rounded-md px-2 text-body transition-colors',
									isActive(item.href)
										? 'bg-[hsl(var(--state-selected))] font-medium text-foreground'
										: 'text-sidebar-foreground/80 hover:bg-[hsl(var(--state-hover))] hover:text-foreground',
								)}
							>
								<Icon name={item.icon} size="md" class="shrink-0" />
								<span data-nav-label class="min-w-0 truncate">{item.label()}</span>
							</a>
						{/each}
					</div>
				</div>
			{/each}
			{#each NAV_FOOTER as item (item.href)}
				<div class="border-t border-sidebar-border pt-2">
					<a
						href={resolveAppPath(item.href)}
						onclick={navigate}
						aria-current={isActive(item.href) ? 'page' : undefined}
						class={cn(
							'flex h-[var(--nav-row-h)] items-center gap-2 rounded-md px-2 text-body transition-colors',
							isActive(item.href)
								? 'bg-[hsl(var(--state-selected))] font-medium text-foreground'
								: 'text-sidebar-foreground/80 hover:bg-[hsl(var(--state-hover))] hover:text-foreground',
						)}
					>
						<Icon name={item.icon} size="md" class="shrink-0" />
						<span data-nav-label class="min-w-0 truncate">{item.label()}</span>
					</a>
				</div>
			{/each}
		</nav>
	</aside>
{/if}
