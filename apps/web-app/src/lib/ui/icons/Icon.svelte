<script lang="ts">
	import { ICON_PATHS, type IconName } from './paths';
	import { iconPixels, type IconSizeLike } from './sizes';

	interface Props {
		name: IconName;
		/** Scale step, or an explicit pixel value for measured contexts. */
		size?: IconSizeLike;
		strokeWidth?: number;
		class?: string;
	}

	let { name, size = 'md', strokeWidth = 1.5, class: className = '' }: Props = $props();

	const paths = $derived(ICON_PATHS[name] ?? []);
	const pixels = $derived(iconPixels(size));
</script>

<svg
	viewBox="0 0 24 24"
	width={pixels}
	height={pixels}
	fill="none"
	stroke="currentColor"
	stroke-width={strokeWidth}
	stroke-linecap="round"
	stroke-linejoin="round"
	aria-hidden="true"
	focusable="false"
	class={className}
>
	{#each paths as d (d)}
		<path {d} />
	{/each}
</svg>
