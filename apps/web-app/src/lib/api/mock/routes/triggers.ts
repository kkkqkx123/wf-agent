/**
 * Mock routes: trigger firing records scoped to one execution.
 *
 * Preview mirrors the backend semantics: a fire is looked up by the
 * execution that emitted it or the execution it created. There is no
 * global ledger listing, aggregate, cleanup or hook-dispatch surface.
 */

import { triggerRecords } from '#lib/fixtures/triggers';
import { camelToSnakeDeep, pageView, type MockRouter } from '../router';

export function registerTriggers(router: MockRouter): void {
	router.on('GET', '/api/v1/trigger-executions/by-execution/{executionId}', (params) => {
		const rows = triggerRecords.filter(
			(row) =>
				row.executionId === params.executionId ||
				row.childExecutionId === params.executionId,
		);
		return pageView(camelToSnakeDeep(rows), 50, 0);
	});
}
