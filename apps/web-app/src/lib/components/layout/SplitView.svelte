<script lang="ts">
	import type { Snippet } from 'svelte';
	import Sheet from '#lib/ui/components/Sheet.svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import ResizeHandle from '#lib/components/layout/ResizeHandle.svelte';
	import { buttonClass } from '#lib/ui/components/variants';
	import { resolveHref } from '#lib/ui/link';
	import { ui } from '#lib/stores/ui.svelte';
	import { preferences, INSPECTOR_WIDTH_DEFAULT } from '#lib/stores/preferences.svelte';
	import { clampSheetWidth, computeColumnsBudget } from '#lib/layout/columns-budget';
	import { cn } from '#lib/ui/cn';
	import { t } from '#lib/i18n';

	interface Props {
		inspectorTitle?: string;
		/** Route of the full-page view of the same detail. When set, the pane
		 * header offers a link that leaves the split layout, which is the only
		 * way to reach the detail's full tab strip and wide canvas. */
		inspectorHref?: string;
		secondaryHref?: string;
		inspectorOpen?: boolean;
		oninspectorclose?: () => void;
		/** Dual compare: a second inspector pane beside the first.
		 * Wide viewports dock both; narrower ones stack both in one sheet. */
		dual?: boolean;
		secondaryTitle?: string;
		secondary?: Snippet;
		secondaryOpen?: boolean;
		class?: string;
		children: Snippet;
		inspector?: Snippet;
	}

	let {
		inspectorTitle = '',
		inspectorHref,
		secondaryHref,
		inspectorOpen = false,
		oninspectorclose,
		dual = false,
		secondaryTitle = '',
		secondary,
		secondaryOpen,
		class: className = '',
		children,
		inspector,
	}: Props = $props();

	// Defaults resolve at render time so they follow the active locale.
	const resolvedInspectorTitle = $derived(inspectorTitle || t('layout.splitView.details'));
	const resolvedSecondaryTitle = $derived(secondaryTitle || t('layout.splitView.compare'));

	// The pane width is one persisted value: dragging its edge is the only way
	// to change it, so the divider needs no separate toggle. Dragging writes
	// the preference; the column budget decides the rendered docked width,
	// and the overlay sheet width is clamped to the live viewport.
	const layoutBudget = $derived(
		computeColumnsBudget({
			containerWidth: ui.viewportWidth,
			sidebarWidth: preferences.sidebarWidth,
			sidebarCollapsed: preferences.sidebarCollapsed,
			inspectorWidth: preferences.inspectorWidth,
			inspectorOpen,
			inspectorPinned: preferences.inspectorPinned,
		}),
	);
	const dockedWidthCss = $derived(`${layoutBudget.inspectorWidth}px`);
	const sheetWidthCss = $derived(
		`${clampSheetWidth(preferences.inspectorWidth, ui.viewportWidth)}px`,
	);

	let collapsed = $state(false);

	$effect(() => {
		if (!inspectorOpen) collapsed = false;
	});

	// The budget owns the mode: wide viewports dock the inspector, narrower
	// ones overlay it as a sheet, and a pinned inspector keeps its dock below
	// the breakpoint until even minimum widths no longer fit.
	const docked = $derived(layoutBudget.inspectorMode === 'docked' && !collapsed);
	const secondaryVisible = $derived(
		!collapsed && dual && secondary !== undefined && (secondaryOpen ?? true),
	);
	const dockedSecondary = $derived(layoutBudget.inspectorMode === 'docked' && secondaryVisible);
	const sheetTitle = $derived(
		secondaryVisible
			? `${resolvedInspectorTitle} · ${resolvedSecondaryTitle}`
			: resolvedInspectorTitle,
	);

	// Mirror the open state unconditionally so the top bar inspector toggle
	// only shows on pages that actually provide inspector content, whatever
	// mode the budget picked.
	$effect(() => {
		const anyOpen = (inspectorOpen && !collapsed) || secondaryVisible;
		if (!anyOpen) {
			ui.closeInspector();
		} else {
			ui.openInspector(resolvedInspectorTitle);
		}
	});
</script>

<div class={cn('flex h-full min-h-0 w-full', className)}>
	<div class="min-w-0 flex-1 overflow-hidden">
		{@render children()}
	</div>

	{#if inspectorOpen && collapsed}
		<button
			type="button"
			class="flex w-8 shrink-0 items-center justify-center border-l border-border bg-card text-muted-foreground hover:text-foreground"
			onclick={() => (collapsed = false)}
			aria-label={t('layout.splitView.showDetails')}
			title={t('layout.splitView.showDetails')}
		>
			<Icon name="panel-right" size="sm" />
		</button>
	{/if}

	{#if inspector && docked}
		{@render divider()}
		<aside style:width={dockedWidthCss} class="flex min-h-0 shrink-0 flex-col overflow-hidden bg-card">
			<div class="flex h-full min-h-0 flex-col">
				<div
					class="flex h-11 shrink-0 items-center justify-between gap-2 border-b border-border px-3"
				>
					<h2 class="truncate text-title font-semibold">
						{resolvedInspectorTitle}
					</h2>
					<span class="flex shrink-0 items-center gap-1">
						{#if inspectorHref}
							<a
								href={resolveHref(inspectorHref)}
								class={buttonClass('ghost', 'icon-sm')}
								aria-label={t('layout.splitView.openFullPage')}
								title={t('layout.splitView.openFullPage')}
							>
								<Icon name="external-link" size="sm" />
							</a>
						{/if}
						<IconButton
							icon="chevron-right"
							label={t('layout.splitView.hideDetails')}
							onclick={() => (collapsed = true)}
						/>
					</span>
				</div>
				<div class="min-h-0 flex-1 overflow-y-auto">
					{@render inspector()}
				</div>
			</div>
		</aside>
	{/if}
	{#if secondary && dockedSecondary}
		{@render divider()}
		<aside style:width={dockedWidthCss} class="flex min-h-0 shrink-0 flex-col overflow-hidden bg-card">
			<div class="flex h-full min-h-0 flex-col">
				<div
					class="flex h-11 shrink-0 items-center justify-between gap-2 border-b border-border px-3"
				>
					<h2 class="truncate text-title font-semibold">
						{resolvedSecondaryTitle}
					</h2>
					{#if secondaryHref}
						<a
							href={resolveHref(secondaryHref)}
							class={buttonClass('ghost', 'icon-sm')}
							aria-label={t('layout.splitView.openFullPage')}
							title={t('layout.splitView.openFullPage')}
						>
							<Icon name="external-link" size="sm" />
						</a>
					{/if}
				</div>
				<div class="min-h-0 flex-1 overflow-y-auto">
					{@render secondary()}
				</div>
			</div>
		</aside>
	{/if}
</div>

{#if (inspector || secondaryVisible) && !ui.inspectorDocked}
	<Sheet
		open={ui.inspectorOpen}
		title={sheetTitle}
		side="right"
		width={sheetWidthCss}
		onclose={() => {
			ui.closeInspector();
			oninspectorclose?.();
		}}
	>
		{#snippet action()}
			{#if inspectorHref}
				<a
					href={resolveHref(inspectorHref)}
					class={buttonClass('ghost', 'icon-sm')}
					aria-label={t('layout.splitView.openFullPage')}
					title={t('layout.splitView.openFullPage')}
				>
					<Icon name="external-link" size="sm" />
				</a>
			{/if}
		{/snippet}
		{#if inspector}
			{@render inspector()}
		{/if}
		{#if secondary && secondaryVisible}
			<div class="mt-4 border-t border-border pt-3">
				<h3 class="mb-2 truncate text-title font-semibold">
					{resolvedSecondaryTitle}
				</h3>
				{@render secondary()}
			</div>
		{/if}
	</Sheet>
{/if}

{#snippet divider()}
	<ResizeHandle
		label={t('layout.splitView.resizeDetails')}
		axis="x"
		invert
		class="w-2 shrink-0 text-muted-foreground hover:text-foreground"
		pillClass="h-16 w-1 bg-border"
		onResize={(delta) => preferences.setInspectorWidth(preferences.inspectorWidth + delta)}
		onReset={() => preferences.setInspectorWidth(INSPECTOR_WIDTH_DEFAULT)}
	/>
{/snippet}
