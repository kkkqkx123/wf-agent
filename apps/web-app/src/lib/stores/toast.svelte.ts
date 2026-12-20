export type ToastTone = 'success' | 'danger' | 'warning' | 'info';

export interface ToastAction {
	label: string;
	run: () => void;
}

export interface Toast {
	id: number;
	title: string;
	description?: string;
	tone: ToastTone;
	action?: ToastAction;
	timeout: number;
}

interface ToastInput {
	title: string;
	description?: string;
	tone?: ToastTone;
	action?: ToastAction;
	timeout?: number;
}

/**
 * Auto-dismiss durations. Errors stay up longer so users can read the
 * failure; a per-push `timeout` still overrides either value.
 */
export const TOAST_TIMEOUT_MS = {
	default: 4000,
	error: 8000,
} as const;

/** Cap on simultaneously visible toasts; overflow drops the oldest. */
export const TOAST_MAX_VISIBLE = 4;

class ToastStore {
	items = $state<Toast[]>([]);

	private counter = 0;
	private timers = new Map<number, ReturnType<typeof setTimeout>>();
	/** Absolute expiry per running toast, so a duplicate push can re-arm it. */
	private deadlines = new Map<number, number>();
	/** Remaining ms frozen at pause time; resume re-bases it from "now". */
	private pausedRemaining = new Map<number, number>();

	push(input: ToastInput): number {
		const tone = input.tone ?? 'info';
		const existing = this.items.find(
			(item) =>
				item.tone === tone &&
				item.title === input.title &&
				(item.description ?? '') === (input.description ?? ''),
		);
		// Re-showing an identical message refreshes its timer instead of stacking.
		if (existing) {
			this.refresh(existing.id, existing.timeout);
			return existing.id;
		}
		const id = (this.counter += 1);
		const toast: Toast = {
			id,
			title: input.title,
			description: input.description,
			tone,
			action: input.action,
			timeout: input.timeout ?? TOAST_TIMEOUT_MS.default,
		};
		this.items = [...this.items, toast];
		this.schedule(id, toast.timeout);
		if (this.items.length > TOAST_MAX_VISIBLE) {
			for (const dropped of this.items.slice(0, this.items.length - TOAST_MAX_VISIBLE)) {
				this.dismiss(dropped.id);
			}
		}
		return id;
	}

	success(title: string, description?: string): number {
		return this.push({ title, description, tone: 'success' });
	}

	error(title: string, description?: string): number {
		return this.push({ title, description, tone: 'danger', timeout: TOAST_TIMEOUT_MS.error });
	}

	warning(title: string, description?: string): number {
		return this.push({ title, description, tone: 'warning' });
	}

	info(title: string, description?: string): number {
		return this.push({ title, description, tone: 'info' });
	}

	/** Stops the countdown for one toast while the pointer or focus rests on it. */
	pause(id: number): void {
		const timer = this.timers.get(id);
		if (!timer) return;
		clearTimeout(timer);
		this.timers.delete(id);
		const deadline = this.deadlines.get(id);
		if (deadline === undefined) return;
		// Freeze the remaining time so a long hover never skews the countdown.
		this.pausedRemaining.set(id, Math.max(0, deadline - Date.now()));
		this.deadlines.delete(id);
	}

	/** Restarts the countdown with the time that was left when `pause` fired. */
	resume(id: number): void {
		const remaining = this.pausedRemaining.get(id);
		if (remaining === undefined) return;
		this.pausedRemaining.delete(id);
		if (remaining <= 0) {
			this.dismiss(id);
			return;
		}
		this.deadlines.set(id, Date.now() + remaining);
		this.setTimer(id, remaining);
	}

	dismiss(id: number): void {
		const timer = this.timers.get(id);
		if (timer) {
			clearTimeout(timer);
			this.timers.delete(id);
		}
		this.deadlines.delete(id);
		this.pausedRemaining.delete(id);
		this.items = this.items.filter((item) => item.id !== id);
	}

	clear(): void {
		this.timers.forEach((timer) => clearTimeout(timer));
		this.timers.clear();
		this.deadlines.clear();
		this.pausedRemaining.clear();
		this.items = [];
	}

	private schedule(id: number, timeout: number): void {
		if (timeout <= 0) return;
		this.deadlines.set(id, Date.now() + timeout);
		this.setTimer(id, timeout);
	}

	/** Resets the countdown of an already visible toast after a duplicate push. */
	private refresh(id: number, timeout: number): void {
		if (timeout <= 0) return;
		const timer = this.timers.get(id);
		if (timer) {
			clearTimeout(timer);
			this.timers.delete(id);
		}
		// An in-progress pause stays paused; the refresh re-arms the full timeout.
		if (this.pausedRemaining.has(id)) {
			this.pausedRemaining.set(id, timeout);
			return;
		}
		this.deadlines.set(id, Date.now() + timeout);
		if (timer) this.setTimer(id, timeout);
	}

	private setTimer(id: number, durationMs: number): void {
		this.timers.set(
			id,
			setTimeout(() => this.dismiss(id), durationMs),
		);
	}
}

export const toasts = new ToastStore();
