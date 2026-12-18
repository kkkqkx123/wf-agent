import type { IconName } from './icons/paths';
import { t } from '#lib/i18n';

export type StatusTone = 'success' | 'danger' | 'running' | 'warning' | 'info' | 'neutral';

export interface StatusMeta {
	tone: StatusTone;
	icon: IconName;
	label: string;
}

/**
 * Explicit status dictionary. Color never stands alone: list rows pair the
 * icon below with the label so boundary states stay scannable.
 */
const STATUS_META: Record<string, StatusMeta> = {
	completed: { tone: 'success', icon: 'check-circle', label: t('common.status.completed') },
	complete: { tone: 'success', icon: 'check-circle', label: t('common.status.completed') },
	success: { tone: 'success', icon: 'check-circle', label: t('common.status.succeeded') },
	succeeded: { tone: 'success', icon: 'check-circle', label: t('common.status.succeeded') },
	done: { tone: 'success', icon: 'check-circle', label: t('common.status.done') },
	ok: { tone: 'success', icon: 'check-circle', label: t('common.status.ok') },
	healthy: { tone: 'success', icon: 'check-circle', label: t('common.status.healthy') },
	active: { tone: 'success', icon: 'check-circle', label: t('common.status.active') },
	enabled: { tone: 'success', icon: 'check-circle', label: t('common.status.enabled') },
	approved: { tone: 'success', icon: 'check-circle', label: t('common.status.approved') },
	failed: { tone: 'danger', icon: 'alert-triangle', label: t('common.status.failed') },
	failure: { tone: 'danger', icon: 'alert-triangle', label: t('common.status.failure') },
	error: { tone: 'danger', icon: 'alert-triangle', label: t('common.status.error') },
	errored: { tone: 'danger', icon: 'alert-triangle', label: t('common.status.errored') },
	crashed: { tone: 'danger', icon: 'alert-circle', label: t('common.status.crashed') },
	timeout: { tone: 'danger', icon: 'clock', label: t('common.status.timedOut') },
	timed_out: { tone: 'danger', icon: 'clock', label: t('common.status.timedOut') },
	aborted: { tone: 'danger', icon: 'x', label: t('common.status.aborted') },
	rejected: { tone: 'danger', icon: 'x', label: t('common.status.rejected') },
	unhealthy: { tone: 'danger', icon: 'alert-circle', label: t('common.status.unhealthy') },
	running: { tone: 'running', icon: 'loader', label: t('common.status.running') },
	in_progress: { tone: 'running', icon: 'loader', label: t('common.status.inProgress') },
	executing: { tone: 'running', icon: 'loader', label: t('common.status.executing') },
	streaming: { tone: 'running', icon: 'loader', label: t('common.status.streaming') },
	started: { tone: 'running', icon: 'loader', label: t('common.status.started') },
	resumed: { tone: 'running', icon: 'loader', label: t('common.status.resumed') },
	paused: { tone: 'warning', icon: 'pause', label: t('common.status.paused') },
	pending: { tone: 'warning', icon: 'clock', label: t('common.status.pending') },
	queued: { tone: 'warning', icon: 'clock', label: t('common.status.queued') },
	waiting: { tone: 'warning', icon: 'clock', label: t('common.status.waiting') },
	suspended: { tone: 'warning', icon: 'pause', label: t('common.status.suspended') },
	retrying: { tone: 'warning', icon: 'refresh', label: t('common.status.retrying') },
	degraded: { tone: 'warning', icon: 'activity', label: t('common.status.degraded') },
	cancelled: { tone: 'neutral', icon: 'minus', label: t('common.status.cancelled') },
	canceled: { tone: 'neutral', icon: 'minus', label: t('common.status.canceled') },
	skipped: { tone: 'neutral', icon: 'eye-off', label: t('common.status.skipped') },
	draft: { tone: 'neutral', icon: 'pencil', label: t('common.status.draft') },
	archived: { tone: 'neutral', icon: 'archive', label: t('common.status.archived') },
	disabled: { tone: 'neutral', icon: 'minus', label: t('common.status.disabled') },
	idle: { tone: 'neutral', icon: 'clock', label: t('common.status.idle') },
	unknown: { tone: 'neutral', icon: 'info', label: t('common.status.unknown') },
	new: { tone: 'info', icon: 'plus', label: t('common.status.new') },
	created: { tone: 'info', icon: 'plus', label: t('common.status.created') },
	scheduled: { tone: 'info', icon: 'clock', label: t('common.status.scheduled') },
	stopped: { tone: 'neutral', icon: 'square', label: t('common.status.stopped') },
	cached: { tone: 'info', icon: 'zap', label: t('common.status.cached') },
};

/** Resolves a raw status onto its semantic tone. */
export function statusTone(status: string | null | undefined): StatusTone {
	if (!status) return 'neutral';
	return STATUS_META[status.trim().toLowerCase()]?.tone ?? 'neutral';
}

/** Dictionary entry for a raw status; unknown values keep their own text. */
export function statusMeta(status: string | null | undefined): StatusMeta {
	if (!status) return { tone: 'neutral', icon: 'info', label: t('common.status.unknown') };
	const key = status.trim().toLowerCase();
	const hit = STATUS_META[key];
	if (hit) return hit;
	const normalized = status.replace(/[_-]+/g, ' ').trim();
	const label = normalized.charAt(0).toUpperCase() + normalized.slice(1);
	return { tone: statusTone(status), icon: 'info', label };
}

/** Icon for a raw status value. */
export function statusIcon(status: string | null | undefined): IconName {
	return statusMeta(status).icon;
}

/** Maps a tone onto the semantic color tokens declared in app.css. */
export function toneColorVar(tone: StatusTone): string {
	switch (tone) {
		case 'success':
			return 'var(--color-success)';
		case 'danger':
			return 'var(--color-destructive)';
		case 'running':
			return 'var(--color-running)';
		case 'warning':
			return 'var(--color-warning)';
		case 'info':
			return 'var(--color-info)';
		default:
			return 'var(--color-muted-foreground)';
	}
}

/** Readable label for a raw status value, keeping unknown values verbatim. */
export function statusLabel(status: string | null | undefined): string {
	if (!status) return t('common.status.unknown');
	return statusMeta(status).label;
}

/** Whether the status marks an error row background. */
export function isErrorStatus(status: string | null | undefined): boolean {
	return statusTone(status) === 'danger';
}
