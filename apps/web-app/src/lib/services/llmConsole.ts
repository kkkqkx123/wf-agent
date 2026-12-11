import { API_BASE_URL, request, resolveApiKey } from '#lib/api/client';
import { ApiHttpError } from '#lib/api/envelope';

/**
 * DTOs mirror the backend wire shapes. The generated schema leaves these
 * bodies as `unknown` (the handlers take a free-form JSON value), so the
 * fields the console actually reads are declared here.
 */
export interface ProbeTargetDto {
	profile_id?: string;
	model?: string;
	endpoint?: { base_url: string; api_key?: string; auth_type?: string };
}

export interface ProbeCaseDto {
	target: ProbeTargetDto;
	request: {
		method: string;
		path: string;
		headers: Record<string, string>;
		body?: string;
		stream?: boolean;
		timeout_ms?: number;
	};
	asserts: string[];
	vars?: Record<string, string>;
}

export interface RequestEchoDto {
	method: string;
	url: string;
	headers: Record<string, string>;
	body?: string;
	masked_headers?: string[];
}

export interface StreamEventDto {
	seq: number;
	at_ms: number;
	text: string;
	truncated?: boolean;
}

export interface ProbeResponseDto {
	status: number;
	status_text: string;
	headers: Record<string, string>;
	content_type?: string;
	body: string;
	body_bytes: number;
	body_truncated: boolean;
	elapsed_ms: number;
	ttft_ms?: number;
	stream_events?: StreamEventDto[];
	network_error?: string;
}

export interface AssertOutcomeDto {
	expr: string;
	passed: boolean;
	actual?: string;
	reason?: string;
}

export type ProbeVerdict = 'passed' | 'failed' | 'observed';

export interface ProbeRunReportDto {
	verdict: ProbeVerdict;
	request: RequestEchoDto;
	response: ProbeResponseDto;
	asserts: AssertOutcomeDto[];
	model?: string;
	base_url?: string;
}

export interface BatchRowDto {
	model?: string;
	endpoint?: string;
	verdict: ProbeVerdict;
	status?: number;
	ttft_ms?: number;
	elapsed_ms?: number;
	failed_asserts?: string[];
	error?: string;
}

export interface BatchReportDto {
	rows: BatchRowDto[];
	summary: { passed: number; failed: number; skipped: number; total: number };
	truncated: boolean;
	note?: string;
}

export interface ModelsReportDto {
	models: string[];
	detected_by?: string;
	hint?: string;
	request: RequestEchoDto;
	response: ProbeResponseDto;
}

/** One frame pushed by the streaming endpoint. */
export type ProbeFrameDto =
	| { frame: 'meta'; request: RequestEchoDto }
	| { frame: 'chunk'; seq: number; at_ms: number; text: string }
	| {
			frame: 'done';
			verdict: ProbeVerdict;
			status: number;
			elapsed_ms: number;
			ttft_ms?: number;
			body_bytes: number;
			asserts: AssertOutcomeDto[];
	  }
	| { frame: 'failed'; error: string };

/**
 * POST a probe body and unwrap the `{ success, data }` envelope.
 *
 * These routes answer 200 even when the endpoint is unreachable: a failed
 * probe is a result. Only parameter, syntax and server faults surface as
 * HTTP errors here.
 */
async function postProbe<T>(path: string, body: unknown): Promise<T> {
	const res = await request('POST', path, { body });
	if (res.error) {
		const envelope = res.error as { error?: { code?: string; message?: string } } | null;
		throw new ApiHttpError(
			res.status,
			envelope?.error?.code ?? 'PROBE_FAILED',
			envelope?.error?.message ?? `probe request failed (${res.status})`,
		);
	}
	const envelope = res.data as { success?: boolean; data?: T } | null;
	if (!envelope || envelope.success === false || envelope.data === undefined) {
		throw new ApiHttpError(res.status, 'PROBE_EMPTY', 'probe returned no payload');
	}
	return envelope.data;
}

/** Send one request and judge its assertions. */
export function runProbe(body: ProbeCaseDto): Promise<ProbeRunReportDto> {
	return postProbe<ProbeRunReportDto>('/api/v1/llm/probe/run', body);
}

/** Sweep one case across a model matrix. */
export function runProbeBatch(body: {
	case: ProbeCaseDto;
	matrix: { models: string[] };
	concurrency?: number;
}): Promise<BatchReportDto> {
	return postProbe<BatchReportDto>('/api/v1/llm/probe/batch', body);
}

/** Fetch the model list of a target, keeping the raw response. */
export function fetchProbeModels(body: {
	profile_id?: string;
	base_url?: string;
	api_key?: string;
	path?: string;
	headers?: Record<string, string>;
}): Promise<ModelsReportDto> {
	return postProbe<ModelsReportDto>('/api/v1/llm/probe/models', body);
}

/**
 * Stream one request, invoking `onFrame` per server-sent frame.
 *
 * `EventSource` cannot be used: it only issues GET without a body, while a
 * probe is a POST carrying the operator's payload. The reader therefore
 * parses `data:` lines out of the raw byte stream itself.
 */
export async function streamProbe(
	body: ProbeCaseDto,
	onFrame: (frame: ProbeFrameDto) => void,
	signal?: AbortSignal,
): Promise<void> {
	const key = resolveApiKey();
	const response = await fetch(`${API_BASE_URL}/api/v1/llm/probe/stream`, {
		method: 'POST',
		headers: {
			'Content-Type': 'application/json',
			...(key ? { 'x-api-key': key } : {}),
		},
		body: JSON.stringify(body),
		signal,
	});
	if (!response.ok || !response.body) {
		throw new ApiHttpError(
			response.status,
			'PROBE_STREAM_FAILED',
			`probe stream failed (${response.status})`,
		);
	}

	const reader = response.body.getReader();
	const decoder = new TextDecoder();
	let buffer = '';
	for (;;) {
		const { done, value } = await reader.read();
		if (done) break;
		buffer += decoder.decode(value, { stream: true });
		let boundary = buffer.indexOf('\n\n');
		while (boundary >= 0) {
			const raw = buffer.slice(0, boundary);
			buffer = buffer.slice(boundary + 2);
			for (const line of raw.split('\n')) {
				if (!line.startsWith('data:')) continue;
				const payload = line.slice(5).trim();
				if (!payload) continue;
				onFrame(JSON.parse(payload) as ProbeFrameDto);
			}
			boundary = buffer.indexOf('\n\n');
		}
	}
}
