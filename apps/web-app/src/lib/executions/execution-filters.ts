/**
 * Filter model for the unified executions list. Pure functions so both the
 * page and the list controller share one definition of how URL params and
 * filter state map onto the server query.
 */

export type EngineFilter = 'all' | 'workflow' | 'agent' | 'chat';
export type ShapeFilter = 'all' | 'linear' | 'tree';
export type RangeFilter = 'all' | 'today' | 'last7' | 'last30';

export function engineFrom(value: string | undefined): EngineFilter {
	return value === 'workflow' || value === 'agent' || value === 'chat' ? value : 'all';
}

/** Chat-only narrowing; tree sessions are chat executions with a shape. */
export function shapeFrom(value: string | undefined): ShapeFilter {
	return value === 'linear' || value === 'tree' ? value : 'all';
}

export function rangeFrom(value: string | undefined): RangeFilter {
	return value === 'today' || value === 'last7' || value === 'last30' ? value : 'all';
}

export function rangeStart(range: RangeFilter): number | undefined {
	if (range === 'all') return undefined;
	const dayMs = 24 * 60 * 60 * 1000;
	const days = range === 'today' ? 1 : range === 'last7' ? 7 : 30;
	return Date.now() - days * dayMs;
}

/** Server-side filters shared by the first page, load-more and inserts. */
export interface ExecutionListFilters {
	status?: string;
	executionType?: string;
	sessionShape?: string;
	startedFrom?: number;
}

export function buildListFilters(input: {
	status: string;
	engine: EngineFilter;
	shape: ShapeFilter;
	timeRange: RangeFilter;
}): ExecutionListFilters {
	return {
		status: input.status || undefined,
		executionType:
			input.shape !== 'all' ? 'chat' : input.engine === 'all' ? undefined : input.engine,
		sessionShape: input.shape === 'all' ? undefined : input.shape,
		startedFrom: rangeStart(input.timeRange),
	};
}
