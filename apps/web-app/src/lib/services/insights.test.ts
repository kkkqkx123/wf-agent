import { describe, expect, it } from 'vitest';
import { toIntegrationDiagnostic } from './insights';
import type { Diagnostic } from '#lib/types/models';

function entry(overrides: Record<string, unknown> = {}): Record<string, unknown> {
	return {
		id: 'computer',
		name: 'Computer use',
		enabled: true,
		ready: true,
		degraded: false,
		blocking: false,
		summary: '8 computer tools registered',
		detail: null,
		...overrides,
	};
}

describe('toIntegrationDiagnostic', () => {
	it('a ready backend renders healthy with its summary', () => {
		const row = toIntegrationDiagnostic(entry() as never);
		expect(row.status).toBe('healthy');
		expect(row.value).toBe('ready');
		expect(row.detail).toBe('8 computer tools registered');
	});

	it('a switched-off integration stays informational', () => {
		const row = toIntegrationDiagnostic(
			entry({ enabled: false, ready: false, summary: 'computer tools are disabled' }) as never,
		);
		expect(row.status).toBe('info');
		expect(row.value).toBe('disabled');
	});

	it('a degraded optional backend keeps the degraded color and names the failure', () => {
		const row = toIntegrationDiagnostic(
			entry({
				ready: false,
				degraded: true,
				summary: 'enabled but degraded: continuing without computer tools',
				detail: 'HandshakeFailed: probe timed out',
			}) as never,
		);
		expect(row.status).toBe('degraded');
		expect(row.value).toBe('degraded');
		expect(row.detail).toContain('HandshakeFailed');
	});

	it('a blocking hard dependency keeps the degraded color but spells out blocking', () => {
		const row = toIntegrationDiagnostic(
			entry({
				ready: false,
				degraded: true,
				blocking: true,
				summary: 'enabled and required: this failure blocks startup',
			}) as never,
		);
		expect(row.status).toBe('degraded');
		expect(row.value).toBe('blocking');
		expect(row.detail).toContain('blocks startup');
	});

	it('summary and detail collapse to one dash-joined detail line', () => {
		const row = toIntegrationDiagnostic(entry({ summary: 'a', detail: 'b' }) as never);
		expect(row.detail).toBe('a — b');
	});
});

