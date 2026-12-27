<script lang="ts">
	import { cn } from '../cn';

	interface Props {
		message: string;
		class?: string;
	}

	let { message, class: className = '' }: Props = $props();
</script>

<p
	role="alert"
	class={cn(
		'rounded-md border border-destructive/40 bg-destructive/10 px-2 py-1.5 text-caption text-destructive',
		className,
	)}
>
	{message}
</p>
