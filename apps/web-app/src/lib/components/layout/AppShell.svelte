<script lang="ts">
	import { setContext } from 'svelte';
	import type { Snippet } from 'svelte';
	import { browser } from '$app/env';
	import Sidebar from './Sidebar.svelte';
	import WorkspaceSwitcher from './WorkspaceSwitcher.svelte';
	import TopBar from './TopBar.svelte';
	import StatusBar from './StatusBar.svelte';
	import HelpModal from './HelpModal.svelte';
	import QuickSettings from './QuickSettings.svelte';
	import Sheet from '#lib/ui/components/Sheet.svelte';
	import { NAV_FOOTER, NAV_GROUPS, navItemFor } from '#lib/config/navigation';
	import { resolveAppPath } from '#lib/utils/route';
	import { page } from '$app/state';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import { ui } from '#lib/stores/ui.svelte';
	import { preferences } from '#lib/stores/preferences.svelte';
	import { behavior } from '#lib/stores/behavior.svelte';
	import { cn } from '#lib/ui/cn';
	import { createHotkey } from '@tanstack/svelte-hotkeys';
	import { effectiveHotkey, isShortcutDisabled } from '#lib/shortcuts/registry';
	import { t } from '#lib/i18n';
	import { PAGE_BAR_KEY, PageBar } from './page-bar.svelte';

	interface Props {
		children: Snippet;
	}

	let { children }: Props = $props();

	// Workbench pages lift their title-row controls into the top bar.
	const pageBar = new PageBar();
	setContext(PAGE_BAR_KEY, pageBar);

	const pathname = $derived(page.url.pathname);

	$effect(() => {
		if (!browser) return;
		const onresize = (): void => ui.syncViewport(window.innerWidth);
		onresize();
		window.addEventListener('resize', onresize);
		return () => window.removeEventListener('resize', onresize);
	});

	// Composite motion preference: an explicit user setting (server behavior
	// track) forces reduce even when the OS query disagrees, and the OS query
	// alone applies until that preference loads. The effective value is
	// mirrored onto <html> so CSS and canvas code share one source of truth.
	$effect(() => {
		if (!browser) return;
		const media = window.matchMedia('(prefers-reduced-motion: reduce)');
		const sync = (): void => {
			document.documentElement.dataset.reduceMotion = String(
				behavior.reduceMotion === true || media.matches,
			);
		};
		sync();
		media.addEventListener('change', sync);
		return () => media.removeEventListener('change', sync);
	});

	function isActive(href: string): boolean {
		const item = navItemFor(pathname);
		return !!item && (item.href === href || item.href.startsWith(href));
	}

	function isTypingTarget(target: EventTarget | null): boolean {
		if (!(target instanceof HTMLElement)) return false;
		return (
			target.tagName === 'INPUT' ||
			target.tagName === 'TEXTAREA' ||
			target.tagName === 'SELECT' ||
			target.isContentEditable
		);
	}

	/**
	 * Whether the event comes from an embedded terminal. Terminals own
	 * their keys: Ctrl/Meta bindings default to firing inside inputs
	 * (the xterm hidden textarea is a TEXTAREA), so global actions must
	 * explicitly stand down here instead of relying on input-skipping.
	 */
	function isTerminalTarget(target: EventTarget | null): boolean {
		const element = target as HTMLElement | null;
		return !!element?.closest?.('.xterm');
	}

	// Global help toggle: the F1 binding follows the shortcut catalog (user
	// overrides apply); the bare `?` alias is fixed so help stays reachable
	// from any layout. createHotkey manages its own lifecycle and is a
	// no-op during SSR.
	//
	// Bindings and enabled flags are getters over the reactive override
	// store: saving a shortcut override re-runs these effects, which
	// re-registers only the affected hotkeys — no reload needed.
	createHotkey(
		() => effectiveHotkey('app.help'),
		(event) => {
			if (isTerminalTarget(event.target)) return;
			ui.toggleHelp();
		},
		() => ({ enabled: !isShortcutDisabled('app.help') }),
	);
	createHotkey(
		() => effectiveHotkey('app.commandPalette'),
		(event) => {
			if (isTerminalTarget(event.target)) return;
			event.preventDefault();
			ui.toggleCommand();
		},
		() => ({ enabled: !isShortcutDisabled('app.commandPalette') }),
	);
	createHotkey(
		() => effectiveHotkey('app.quickSettings'),
		(event) => {
			if (isTerminalTarget(event.target)) return;
			event.preventDefault();
			ui.toggleQuickSettings();
		},
		() => ({ enabled: !isShortcutDisabled('app.quickSettings') }),
	);
	createHotkey('?', (event) => {
		if (isTerminalTarget(event.target)) return;
		if (isTypingTarget(event.target)) return;
		event.preventDefault();
		ui.toggleHelp();
	});
	// Tool output detail cycles through the same presets the settings page
	// exposes, so the transcript can be tightened without leaving it.
	createHotkey(
		() => effectiveHotkey('transcript.detailLevel'),
		(event) => {
			if (isTerminalTarget(event.target)) return;
			preferences.cycleToolOutputDetail();
		},
		() => ({ enabled: !isShortcutDisabled('transcript.detailLevel') }),
	);
</script>

<div
	class="flex h-dvh w-full flex-col overflow-hidden bg-background pt-[env(safe-area-inset-top)] pb-[env(safe-area-inset-bottom)] text-foreground"
>
	<div class="flex min-h-0 flex-1">
		<div class="hidden lg:flex">
			<Sidebar />
		</div>

		<div class="flex min-w-0 flex-1 flex-col">
			<TopBar />
			<main class="min-h-0 min-w-0 flex-1 overflow-hidden">
				{@render children()}
			</main>
		</div>
	</div>
	<StatusBar />
</div>

<!-- Narrow viewports swap the rail for a drawer. -->
<HelpModal />
<QuickSettings />
<Sheet
	bind:open={ui.mobileNavOpen}
	title={t('layout.appShell.navigation')}
	side="left"
	width="17rem"
>
	<nav class="cursor-default space-y-3 select-none">
		<WorkspaceSwitcher />
		{#each NAV_GROUPS as group (group.id)}
			<div>
				<p class="px-2 pb-1 text-micro uppercase tracking-wide text-muted-foreground">
					{group.label()}
				</p>
				<div class="space-y-0.5">
					{#each group.items as item (item.href)}
						<a
							href={resolveAppPath(item.href)}
							onclick={() => ui.closeMobileNav()}
							aria-current={isActive(item.href) ? 'page' : undefined}
							class={cn(
								'flex h-[var(--nav-row-h)] items-center gap-2 rounded-md px-2 text-body transition-colors',
								isActive(item.href)
									? 'bg-[hsl(var(--state-selected))] font-medium text-foreground'
									: 'text-foreground hover:bg-[hsl(var(--state-hover))]',
							)}
						>
							<Icon name={item.icon} size="md" />
							<span class="truncate">{item.label()}</span>
						</a>
					{/each}
				</div>
			</div>
		{/each}
		{#each NAV_FOOTER as item (item.href)}
			<div class="border-t border-border pt-2">
				<a
					href={resolveAppPath(item.href)}
					onclick={() => ui.closeMobileNav()}
					aria-current={isActive(item.href) ? 'page' : undefined}
					class={cn(
						'flex h-[var(--nav-row-h)] items-center gap-2 rounded-md px-2 text-body transition-colors',
						isActive(item.href)
							? 'bg-[hsl(var(--state-selected))] font-medium text-foreground'
							: 'text-foreground hover:bg-[hsl(var(--state-hover))]',
					)}
				>
					<Icon name={item.icon} size="md" />
					<span class="truncate">{item.label()}</span>
				</a>
			</div>
		{/each}
	</nav>
</Sheet>
