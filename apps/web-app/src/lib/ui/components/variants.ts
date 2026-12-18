import type { StatusTone } from '../status';
import { cn } from '../cn';

export type Size = 'sm' | 'md' | 'lg';

const BASE_FOCUS =
	'inline-flex items-center justify-center gap-1.5 whitespace-nowrap rounded-md font-medium transition-colors select-none duration-150 disabled:pointer-events-none disabled:opacity-50 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring';

const BUTTON_VARIANT = {
	default: 'bg-primary text-primary-foreground hover:bg-primary/90',
	brand: 'bg-brand text-brand-foreground hover:bg-brand/90',
	secondary: 'bg-secondary text-secondary-foreground hover:bg-secondary/80',
	outline:
		'border border-border bg-card text-foreground hover:bg-[hsl(var(--state-hover))] hover:text-foreground',
	ghost: 'text-foreground hover:bg-[hsl(var(--state-hover))] hover:text-foreground',
	destructive: 'bg-destructive text-destructive-foreground hover:bg-destructive/90',
	link: 'text-info underline-offset-4 hover:underline',
} as const;

const BUTTON_SIZE = {
	sm: 'h-[var(--control-h-sm)] px-2.5 text-small',
	md: 'h-[var(--control-h-md)] px-3 text-body',
	lg: 'h-[var(--control-h-lg)] px-4 text-title',
	icon: 'h-[var(--control-h-md)] w-[var(--control-h-md)]',
	'icon-sm': 'h-[var(--control-h-sm)] w-[var(--control-h-sm)]',
} as const;

export type ButtonVariant = keyof typeof BUTTON_VARIANT;
export type ButtonSize = keyof typeof BUTTON_SIZE;

export function buttonClass(
	variant: ButtonVariant = 'default',
	size: ButtonSize = 'md',
	extra?: string,
): string {
	return cn(BASE_FOCUS, BUTTON_VARIANT[variant], BUTTON_SIZE[size], extra);
}

const BADGE_VARIANT = {
	default: 'bg-primary text-primary-foreground',
	secondary: 'bg-secondary text-secondary-foreground',
	outline: 'border border-border text-foreground',
	success: 'bg-success/12 text-success border border-success/25',
	danger: 'bg-destructive/12 text-destructive border border-destructive/25',
	warning: 'bg-warning/12 text-warning border border-warning/25',
	info: 'bg-info/12 text-info border border-info/25',
	running: 'bg-running/12 text-running border border-running/25',
	neutral: 'bg-muted text-muted-foreground border border-border',
} as const;

export type BadgeVariant = keyof typeof BADGE_VARIANT;

export function badgeClass(variant: BadgeVariant = 'neutral', extra?: string): string {
	return cn(
		'inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-micro leading-5 font-medium whitespace-nowrap select-none',
		BADGE_VARIANT[variant],
		extra,
	);
}

export const INPUT_BASE =
	'w-full rounded-md border border-input bg-card px-2.5 text-body text-foreground select-text placeholder:text-muted-foreground transition-colors duration-150 focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-ring disabled:cursor-not-allowed disabled:opacity-60';

const CHIP_TONE = {
	neutral: 'border-border text-muted-foreground',
	warning: 'border-warning/40 bg-warning/10 text-warning',
	danger: 'border-destructive/40 text-destructive',
} as const;

export type ChipTone = keyof typeof CHIP_TONE;

/**
 * Micro inline label: a bordered fragment that sits inside body text or a
 * metadata row. Its lightweight sibling of Badge (no pill shape, no fill).
 */
export function chipClass(tone: ChipTone = 'neutral', mono = false, extra?: string): string {
	return cn(
		'inline-flex items-center gap-1 rounded border px-1.5 py-0.5 text-micro',
		CHIP_TONE[tone],
		mono && 'font-mono',
		extra,
	);
}

/** Keyboard hint cap; the key label itself stays monospace and muted. */
export function kbdClass(extra?: string): string {
	return cn(
		'inline-flex items-center rounded border border-border bg-muted px-1.5 py-0.5 font-mono text-micro text-muted-foreground',
		extra,
	);
}

/**
 * Radius convention. Panels and floating layers use rounded-lg, controls
 * use rounded-md, pills and badges use rounded-full. The bare `rounded`
 * utility (4px) is reserved for micro inline chips such as mention tokens,
 * kbd hints and table status fragments; do not "upgrade" those to rounded-md.
 */
export const SURFACE_PANEL = 'surface text-card-foreground';

/** Standard card grid for browse lists (templates, tools, skills, diagnostics). */
export const LIST_GRID = 'grid gap-2 sm:grid-cols-2 xl:grid-cols-3';

/** Dense auto-fill grid for large selectable collections (executions). */
export const LIST_GRID_DENSE =
	'grid gap-2 grid-cols-[repeat(auto-fill,minmax(min(100%,260px),1fr))]';

/** Standard row list container. Pair with Card bodyClass="p-0" for
 * clickable rows with their own padding, or with default Card padding
 * for static info rows that only need vertical dividers. */
export const ROW_LIST = 'divide-y divide-border';

/** Clickable row inside a p-0 Card or a standalone surface list. */
export const ROW_ITEM_BUTTON =
	'flex w-full items-center gap-3 px-3 py-2 text-left transition-colors hover:bg-[hsl(var(--state-hover))]';

/** Floating canvas layers: half-pixel border with popover shadow. */
export const SURFACE_FLOAT =
	'rounded-lg border border-border bg-popover text-popover-foreground shadow-md';

export const MUTED_TEXT = 'text-muted-foreground';

/**
 * Text color per state tone. The neutral tone is deliberately omitted so each
 * surface chooses its own fallback: "no tone" reads as muted next to a hint,
 * but a metric value stays at full foreground strength.
 */
const TONE_TEXT: Partial<Record<StatusTone, string>> = {
	success: 'text-success',
	danger: 'text-destructive',
	warning: 'text-warning',
	info: 'text-info',
	running: 'text-running',
};

/** Resolves a state tone onto its text color class. */
export function toneText(
	tone: StatusTone | null | undefined,
	fallback: string = MUTED_TEXT,
): string {
	return (tone && TONE_TEXT[tone]) || fallback;
}
