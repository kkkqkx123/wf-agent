<script lang="ts">
	import type { Snippet } from 'svelte';
	import { chipClass, type ChipTone } from './variants';
	import { cn } from '../cn';

	interface Props {
		tone?: ChipTone;
		mono?: boolean;
		class?: string;
		title?: string;
		children: Snippet;
	}

	let { tone = 'neutral', mono = false, class: className = '', title, children }: Props = $props();
</script>

<span {title} class={cn(chipClass(tone, mono), className)}>
	{@render children()}
</span>
