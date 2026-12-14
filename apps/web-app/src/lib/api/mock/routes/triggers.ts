/** Mock routes: trigger firing ledger, aggregate and hooks. */

import { triggerRecords } from '#lib/fixtures/triggers';
import { camelToSnakeDeep, pageView, type MockRouter } from '../router';

export function registerTriggers(router: MockRouter): void {
	router.on('GET', '/api/v1/trigger-executions', (_p, query) => {
		const outcome = typeof query.outcome === 'string' ? query.outcome : '';
		const triggerName = typeof query.trigger_name === 'string' ? query.trigger_name : '';
		const executionId = typeof query.execution_id === 'string' ? query.execution_id : '';
		const workflowId = typeof query.workflow_id === 'string' ? query.workflow_id : '';
		const rows = triggerRecords.filter(
			(row) =>
				(!outcome || row.outcome === outcome) &&
				(!triggerName || row.triggerName.includes(triggerName)) &&
				(!executionId || row.executionId === executionId) &&
				(!workflowId || row.workflowId === workflowId),
		);
		return pageView(camelToSnakeDeep(rows), +(query.limit ?? 50), +(query.offset ?? 0));
	});
	router.on('GET', '/api/v1/trigger-executions/stats', () => {
		const stats: Record<string, number> = {};
		for (const row of triggerRecords) {
			stats[row.outcome] = (stats[row.outcome] ?? 0) + 1;
		}
		return stats;
	});
	router.on('GET', '/api/v1/trigger-executions/by-execution/{executionId}', (params) => {
		const rows = triggerRecords.filter((row) => row.executionId === params.executionId);
		return pageView(camelToSnakeDeep(rows), 50, 0);
	});
	router.on('POST', '/api/v1/trigger-executions/cleanup', () => {
		// The backend answers with a bare removed-count number; the
		// fixture sandbox reports the fixture size as removed.
		return triggerRecords.length;
	});
	router.on('POST', '/api/v1/hooks/{name}', () => ({
		status: 'fired',
		detail: 'Preview dispatch accepted; no live hook endpoint behind the mock.',
	}));
}
