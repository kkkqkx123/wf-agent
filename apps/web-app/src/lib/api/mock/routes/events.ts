/**
 * Mock routes: the event stream list with execution and type filters.
 * Rows use the backend BaseEvent wire shape; filtering mirrors the
 * server semantics (execution match, comma-separated type names).
 */

import { eventFixtureRows } from '#lib/fixtures/events';
import { camelToSnakeDeep, cursorPageView, type MockRouter } from '../router';

export function registerEvents(router: MockRouter): void {
	router.on('GET', '/api/v1/events', (_params, query) => {
		const executionId = typeof query.execution_id === 'string' ? query.execution_id : '';
		const typeFilter = typeof query.event_types === 'string' ? query.event_types : '';
		const types = typeFilter
			.split(',')
			.map((name) => name.trim().toUpperCase())
			.filter(Boolean);
		const rows = eventFixtureRows.filter((row) => {
			if (executionId && row.executionId !== executionId && row.agentLoopId !== executionId) {
				return false;
			}
			if (types.length > 0 && !types.includes(row.type)) return false;
			return true;
		});
		const limit = Number(query.limit ?? 50);
		return cursorPageView(
			camelToSnakeDeep(rows),
			Number.isFinite(limit) && limit > 0 ? limit : 50,
			query.cursor,
		);
	});
}
