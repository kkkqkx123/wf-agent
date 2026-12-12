<script lang="ts">
	import Card from '#lib/ui/components/Card.svelte';
	import Badge from '#lib/ui/components/Badge.svelte';
	import { t } from '#lib/i18n';
	import {
		fetchProbeModels,
		runProbe,
		runProbeBatch,
		streamProbe,
		type AssertOutcomeDto,
		type BatchReportDto,
		type ModelsReportDto,
		type ProbeCaseDto,
		type ProbeRunReportDto,
		type ProbeVerdict,
		type RequestEchoDto
	} from '#lib/services/llmConsole';

	interface Props {
		profiles: { id: string; name: string }[];
	}

	let { profiles }: Props = $props();

	let targetMode = $state<'profile' | 'adhoc'>('profile');
	let profileId = $state('');
	let baseUrl = $state('https://api.openai.com/v1');
	let apiKey = $state('');
	let authType = $state('bearer');
	let model = $state('');
	let method = $state('POST');
	let path = $state('chat/completions');
	let headersText = $state('');
	let bodyText = $state(
		'{\n  "model": "{{model}}",\n  "messages": [{ "role": "user", "content": "Reply with exactly: OK" }],\n  "max_tokens": 16\n}'
	);
	let assertsText = $state('status == 200\njsonpath $.choices[0].message.content exists');
	// The fixture-backed preview has no byte-stream route, so streaming is
	// disabled there instead of failing at click time.
	const streamingSupported = import.meta.env.MODE !== 'preview';
	let streamEnabled = $state(false);

	let busy = $state(false);
	let errorMsg = $state<string | null>(null);
	let report = $state<ProbeRunReportDto | null>(null);

	let streamEcho = $state<RequestEchoDto | null>(null);
	let streamChunks = $state<{ seq: number; at_ms: number; text: string }[]>([]);
	let streamAsserts = $state<AssertOutcomeDto[]>([]);
	let streamVerdict = $state<ProbeVerdict | null>(null);
	let streamStatus = $state<number | null>(null);
	let streamElapsed = $state<number | null>(null);
	let streamTtft = $state<number | null>(null);

	let modelsReport = $state<ModelsReportDto | null>(null);
	let modelsBusy = $state(false);

	let batchModels = $state('');
	let batchReport = $state<BatchReportDto | null>(null);
	let batchBusy = $state(false);

	const verdictClass = $derived.by(() => {
		const verdict = report?.verdict ?? streamVerdict;
		if (verdict === 'passed') return 'text-success';
		if (verdict === 'failed') return 'text-destructive';
		return 'text-muted-foreground';
	});

	function verdictText(verdict: ProbeVerdict | null | undefined): string {
		if (verdict === 'passed') return t('page.resources.probe.verdict.passed');
		if (verdict === 'failed') return t('page.resources.probe.verdict.failed');
		if (verdict === 'observed') return t('page.resources.probe.verdict.observed');
		return '';
	}

	function parseHeaders(text: string): Record<string, string> {
		const out: Record<string, string> = {};
		for (const line of text.split('\n')) {
			const trimmed = line.trim();
			if (!trimmed) continue;
			const index = trimmed.indexOf(':');
			if (index <= 0) continue;
			out[trimmed.slice(0, index).trim()] = trimmed.slice(index + 1).trim();
		}
		return out;
	}

	function buildCase(): ProbeCaseDto {
		const target =
			targetMode === 'profile'
				? { profile_id: profileId.trim(), model: model.trim() || undefined }
				: {
						model: model.trim() || undefined,
						endpoint: {
							base_url: baseUrl.trim(),
							api_key: apiKey.trim() || undefined,
							auth_type: authType
						}
					};
		return {
			target,
			request: {
				method,
				path,
				headers: parseHeaders(headersText),
				body: bodyText.trim() ? bodyText : undefined,
				stream: streamEnabled
			},
			asserts: assertsText
				.split('\n')
				.map((line) => line.trim())
				.filter((line) => line.length > 0)
		};
	}

	function resetOutput(): void {
		errorMsg = null;
		report = null;
		streamEcho = null;
		streamChunks = [];
		streamAsserts = [];
		streamVerdict = null;
		streamStatus = null;
		streamElapsed = null;
		streamTtft = null;
	}

	async function send(): Promise<void> {
		if (targetMode === 'profile' && !profileId.trim()) {
			errorMsg = t('page.resources.probe.errorNoTarget');
			return;
		}
		if (targetMode === 'adhoc' && !baseUrl.trim()) {
			errorMsg = t('page.resources.probe.errorNoTarget');
			return;
		}
		resetOutput();
		busy = true;
		try {
			const body = buildCase();
			if (streamEnabled) {
				await streamProbe(body, (frame) => {
					if (frame.frame === 'meta') streamEcho = frame.request;
					else if (frame.frame === 'chunk')
						streamChunks = [...streamChunks, frame].slice(-500);
					else if (frame.frame === 'done') {
						streamVerdict = frame.verdict;
						streamStatus = frame.status;
						streamElapsed = frame.elapsed_ms;
						streamTtft = frame.ttft_ms ?? null;
						streamAsserts = frame.asserts;
					} else if (frame.frame === 'failed') errorMsg = frame.error;
				});
			} else {
				report = await runProbe(body);
			}
		} catch (error) {
			errorMsg = error instanceof Error ? error.message : String(error);
		} finally {
			busy = false;
		}
	}

	async function loadModels(): Promise<void> {
		modelsBusy = true;
		errorMsg = null;
		try {
			modelsReport = await fetchProbeModels({
				profile_id: targetMode === 'profile' ? profileId.trim() || undefined : undefined,
				base_url: targetMode === 'adhoc' ? baseUrl.trim() : undefined,
				api_key: targetMode === 'adhoc' ? apiKey.trim() || undefined : undefined,
				headers: parseHeaders(headersText)
			});
		} catch (error) {
			errorMsg = error instanceof Error ? error.message : String(error);
		} finally {
			modelsBusy = false;
		}
	}

	async function runBatch(): Promise<void> {
		const models = batchModels
			.split(',')
			.map((item) => item.trim())
			.filter((item) => item.length > 0);
		if (models.length === 0) {
			errorMsg = t('page.resources.probe.errorNoModels');
			return;
		}
		batchBusy = true;
		errorMsg = null;
		try {
			batchReport = await runProbeBatch({
				case: buildCase(),
				matrix: { models },
				concurrency: 4
			});
		} catch (error) {
			errorMsg = error instanceof Error ? error.message : String(error);
		} finally {
			batchBusy = false;
		}
	}
</script>

<div class="space-y-4">
	<Card>
		<div class="space-y-3">
			<div class="flex flex-wrap items-center gap-2">
				<div class="inline-flex rounded-md border border-border p-0.5">
					<button
						class="rounded-md px-3 py-1 text-caption {targetMode === 'profile'
							? 'bg-accent text-accent-foreground'
							: 'text-muted-foreground'}"
						onclick={() => (targetMode = 'profile')}
					>
						{t('page.resources.probe.targetProfile')}
					</button>
					<button
						class="rounded-md px-3 py-1 text-caption {targetMode === 'adhoc'
							? 'bg-accent text-accent-foreground'
							: 'text-muted-foreground'}"
						onclick={() => (targetMode = 'adhoc')}
					>
						{t('page.resources.probe.targetAdhoc')}
					</button>
				</div>
				{#if targetMode === 'profile'}
					<select
						class="rounded-md border border-border bg-transparent px-2 py-1 text-caption"
						bind:value={profileId}
					>
						<option value="">{t('page.resources.probe.pickProfile')}</option>
						{#each profiles as profile (profile.id)}
							<option value={profile.id}>{profile.name}</option>
						{/each}
					</select>
				{:else}
					<input
						class="min-w-64 flex-1 rounded-md border border-border bg-transparent px-2 py-1 font-mono text-caption"
						placeholder={t('page.resources.probe.baseUrlPlaceholder')}
						bind:value={baseUrl}
					/>
					<input
						class="w-48 rounded-md border border-border bg-transparent px-2 py-1 font-mono text-caption"
						placeholder={t('page.resources.probe.apiKeyPlaceholder')}
						bind:value={apiKey}
					/>
					<select
						class="rounded-md border border-border bg-transparent px-2 py-1 text-caption"
						bind:value={authType}
					>
						<option value="bearer">bearer</option>
						<option value="native">native</option>
						<option value="x-api-key">x-api-key</option>
						<option value="x-goog-api-key">x-goog-api-key</option>
					</select>
				{/if}
				<input
					class="w-40 rounded-md border border-border bg-transparent px-2 py-1 font-mono text-caption"
					placeholder={t('page.resources.probe.modelPlaceholder')}
					bind:value={model}
				/>
			</div>

			<div class="flex items-center gap-2">
				<select
					class="rounded-md border border-border bg-transparent px-2 py-1 font-mono text-caption"
					bind:value={method}
				>
					{#each ['GET', 'POST', 'PUT', 'PATCH', 'DELETE'] as verb (verb)}
						<option value={verb}>{verb}</option>
					{/each}
				</select>
				<input
					class="flex-1 rounded-md border border-border bg-transparent px-2 py-1 font-mono text-caption"
					placeholder={t('page.resources.probe.pathPlaceholder')}
					bind:value={path}
				/>
				<label class="flex items-center gap-1 text-caption text-muted-foreground">
					<input type="checkbox" bind:checked={streamEnabled} disabled={!streamingSupported} />
					{t('page.resources.probe.stream')}
				</label>
				<button
					class="rounded-md bg-accent px-3 py-1 text-caption text-accent-foreground disabled:opacity-50"
					disabled={busy}
					onclick={() => void send()}
				>
					{busy ? t('page.resources.probe.sending') : t('page.resources.probe.send')}
				</button>
				<button
					class="rounded-md border border-border px-3 py-1 text-caption disabled:opacity-50"
					disabled={modelsBusy}
					onclick={() => void loadModels()}
				>
					{modelsBusy ? t('page.resources.probe.loadingModels') : t('page.resources.probe.loadModels')}
				</button>
			</div>

			{#if errorMsg}
				<p class="text-caption text-destructive">{errorMsg}</p>
			{/if}
		</div>
	</Card>

	<div class="grid gap-4 lg:grid-cols-2">
		<Card>
			<div class="space-y-3">
				<label class="block text-caption text-muted-foreground" for="probe-headers">
					{t('page.resources.probe.headers')}
				</label>
				<textarea
					id="probe-headers"
					class="h-24 w-full rounded-md border border-border bg-transparent p-2 font-mono text-caption"
					placeholder={t('page.resources.probe.headersPlaceholder')}
					bind:value={headersText}
				></textarea>
				<label class="block text-caption text-muted-foreground" for="probe-body">
					{t('page.resources.probe.body')}
				</label>
				<textarea
					id="probe-body"
					class="h-56 w-full rounded-md border border-border bg-transparent p-2 font-mono text-caption"
					bind:value={bodyText}
				></textarea>
				<label class="block text-caption text-muted-foreground" for="probe-asserts">
					{t('page.resources.probe.assertions')}
				</label>
				<textarea
					id="probe-asserts"
					class="h-24 w-full rounded-md border border-border bg-transparent p-2 font-mono text-caption"
					placeholder={t('page.resources.probe.assertionsPlaceholder')}
					bind:value={assertsText}
				></textarea>
				<p class="text-caption text-muted-foreground">{t('page.resources.probe.assertionsHint')}</p>
			</div>
		</Card>

		<Card>
			<div class="space-y-3">
				<div class="flex flex-wrap items-center gap-2 text-caption">
					{#if report || streamVerdict}
						<span class="font-semibold {verdictClass}">
							{verdictText(report?.verdict ?? streamVerdict)}
						</span>
					{/if}
					{#if report}
						<Badge>{report.response.status}</Badge>
						<span class="text-muted-foreground"
							>{report.response.elapsed_ms} ms</span
						>
						{#if report.response.ttft_ms}
							<span class="text-muted-foreground"
								>TTFT {report.response.ttft_ms} ms</span
							>
						{/if}
						<span class="text-muted-foreground"
							>{report.response.body_bytes} B</span
						>
					{:else if streamStatus !== null}
						<Badge>{streamStatus}</Badge>
						<span class="text-muted-foreground">{streamElapsed ?? 0} ms</span>
						{#if streamTtft}
							<span class="text-muted-foreground">TTFT {streamTtft} ms</span>
						{/if}
					{/if}
				</div>

				{#if report?.response.network_error}
					<p class="text-caption text-destructive">{report.response.network_error}</p>
				{/if}

				{#if report}
					<p class="break-all font-mono text-caption text-muted-foreground">
						{report.request.method} {report.request.url}
					</p>
					{#if report.response.headers}
						<div class="max-h-40 overflow-auto rounded-md border border-border p-2">
							<table class="w-full text-caption">
								<tbody>
									{#each Object.entries(report.response.headers) as [name, value] (name)}
										<tr>
											<td class="pr-2 font-mono text-muted-foreground">{name}</td>
											<td class="break-all font-mono">{value}</td>
										</tr>
									{/each}
								</tbody>
							</table>
						</div>
					{/if}
					{#if report.response.body_truncated}
						<p class="text-caption text-warning">{t('page.resources.probe.truncated')}</p>
					{/if}
					<pre
						class="max-h-80 overflow-auto rounded-md border border-border p-2 font-mono text-caption whitespace-pre-wrap">{report.response.body}</pre>
				{:else if streamChunks.length > 0}
					<div class="max-h-96 space-y-1 overflow-auto rounded-md border border-border p-2">
						{#each streamChunks as chunk (chunk.seq)}
							<div class="flex gap-2 font-mono text-caption">
								<span class="w-16 shrink-0 text-muted-foreground"
									>{chunk.at_ms} ms</span
								>
								<span class="break-all whitespace-pre-wrap">{chunk.text}</span>
							</div>
						{/each}
					</div>
				{:else if streamEcho}
					<p class="break-all font-mono text-caption text-muted-foreground">
						{streamEcho.method} {streamEcho.url}
					</p>
				{:else}
					<p class="text-caption text-muted-foreground">{t('page.resources.probe.noResponse')}</p>
				{/if}

				{#if report?.asserts?.length}
					<ul class="space-y-1">
						{#each report.asserts as outcome (outcome.expr)}
							<li class="flex items-start gap-2 text-caption">
								<span class={outcome.passed ? 'text-success' : 'text-destructive'}>
									{outcome.passed ? '✓' : '✗'}
								</span>
								<span class="font-mono">{outcome.expr}</span>
								{#if !outcome.passed && outcome.reason}
									<span class="text-muted-foreground">{outcome.reason}</span>
								{/if}
							</li>
						{/each}
					</ul>
				{:else if streamAsserts.length}
					<ul class="space-y-1">
						{#each streamAsserts as outcome (outcome.expr)}
							<li class="flex items-start gap-2 text-caption">
								<span class={outcome.passed ? 'text-success' : 'text-destructive'}>
									{outcome.passed ? '✓' : '✗'}
								</span>
								<span class="font-mono">{outcome.expr}</span>
							</li>
						{/each}
					</ul>
				{/if}
			</div>
		</Card>
	</div>

	{#if modelsReport}
		<Card>
			<div class="space-y-2">
				<div class="flex flex-wrap items-center gap-2 text-caption">
					<span class="font-semibold">{t('page.resources.probe.modelsTitle')}</span>
					<Badge>{modelsReport.models.length}</Badge>
					{#if modelsReport.detected_by}
						<span class="font-mono text-muted-foreground">{modelsReport.detected_by}</span>
					{/if}
				</div>
				{#if modelsReport.hint}
					<p class="text-caption text-warning">{modelsReport.hint}</p>
				{/if}
				<div class="flex max-h-40 flex-wrap gap-1 overflow-auto">
					{#each modelsReport.models as name (name)}
						<span class="rounded border border-border px-1.5 py-0.5 font-mono text-caption"
							>{name}</span
						>
					{/each}
				</div>
			</div>
		</Card>
	{/if}

	<Card>
		<div class="space-y-3">
			<div class="flex flex-wrap items-center gap-2">
				<span class="text-caption font-semibold">{t('page.resources.probe.batchTitle')}</span>
				<input
					class="min-w-64 flex-1 rounded-md border border-border bg-transparent px-2 py-1 font-mono text-caption"
					placeholder={t('page.resources.probe.batchPlaceholder')}
					bind:value={batchModels}
				/>
				<button
					class="rounded-md border border-border px-3 py-1 text-caption disabled:opacity-50"
					disabled={batchBusy}
					onclick={() => void runBatch()}
				>
					{batchBusy ? t('page.resources.probe.batchRunning') : t('page.resources.probe.batchRun')}
				</button>
			</div>
			{#if batchReport}
				<div class="flex flex-wrap gap-3 text-caption text-muted-foreground">
					<span>{t('page.resources.probe.batchTotal')}: {batchReport.summary.total}</span>
					<span class="text-success"
						>{t('page.resources.probe.batchPassed')}: {batchReport.summary.passed}</span
					>
					<span class="text-destructive"
						>{t('page.resources.probe.batchFailed')}: {batchReport.summary.failed}</span
					>
					{#if batchReport.truncated}
						<span class="text-warning">{t('page.resources.probe.truncated')}</span>
					{/if}
				</div>
				<div class="max-h-72 overflow-auto rounded-md border border-border">
					<table class="w-full text-caption">
						<thead class="text-muted-foreground">
							<tr>
								<th class="p-2 text-left">{t('page.resources.probe.columnModel')}</th>
								<th class="p-2 text-left">{t('page.resources.probe.columnVerdict')}</th>
								<th class="p-2 text-right">{t('page.resources.probe.columnStatus')}</th>
								<th class="p-2 text-right">TTFT</th>
								<th class="p-2 text-left">{t('page.resources.probe.columnNote')}</th>
							</tr>
						</thead>
						<tbody>
							{#each batchReport.rows as row, index (index)}
								<tr class="border-t border-border">
									<td class="p-2 font-mono">{row.model ?? row.endpoint ?? '-'}</td>
									<td
										class="p-2 {row.verdict === 'passed'
											? 'text-success'
											: 'text-destructive'}"
									>
										{verdictText(row.verdict)}
									</td>
									<td class="p-2 text-right tabular-nums">{row.status ?? '-'}</td>
									<td class="p-2 text-right tabular-nums">{row.ttft_ms ?? '-'}</td>
									<td class="p-2 text-muted-foreground">
										{row.error ?? (row.failed_asserts ?? []).join('; ')}
									</td>
								</tr>
							{/each}
						</tbody>
					</table>
				</div>
			{/if}
		</div>
	</Card>
</div>

<style>
	/* Dense console keeps its own compact sizing; only the focus ring
	follows the shared control treatment. */
	input:focus-visible,
	select:focus-visible,
	textarea:focus-visible,
	button:focus-visible {
		outline: 2px solid hsl(var(--ring));
		outline-offset: 1px;
	}
</style>
