<script lang="ts">
	import Card from '#lib/ui/components/Card.svelte';
	import Badge from '#lib/ui/components/Badge.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import Select from '#lib/ui/components/Select.svelte';
	import Textarea from '#lib/ui/components/Textarea.svelte';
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
					<Button
						variant="ghost"
						size="sm"
						class={targetMode === 'profile' ? 'bg-accent text-accent-foreground' : ''}
						onclick={() => (targetMode = 'profile')}
					>
						{t('page.resources.probe.targetProfile')}
					</Button>
					<Button
						variant="ghost"
						size="sm"
						class={targetMode === 'adhoc' ? 'bg-accent text-accent-foreground' : ''}
						onclick={() => (targetMode = 'adhoc')}
					>
						{t('page.resources.probe.targetAdhoc')}
					</Button>
				</div>
				{#if targetMode === 'profile'}
					<Select
						size="sm"
						bind:value={profileId}
						options={profiles.map((profile) => ({ value: profile.id, label: profile.name }))}
						placeholder={t('page.resources.probe.pickProfile')}
					/>
				{:else}
					<Input
						size="sm"
						class="min-w-64 flex-1 font-mono"
						placeholder={t('page.resources.probe.baseUrlPlaceholder')}
						bind:value={baseUrl}
					/>
					<Input
						size="sm"
						class="w-48 font-mono"
						placeholder={t('page.resources.probe.apiKeyPlaceholder')}
						bind:value={apiKey}
					/>
					<Select
						size="sm"
						bind:value={authType}
						options={['bearer', 'native', 'x-api-key', 'x-goog-api-key'].map((kind) => ({
							value: kind,
							label: kind
						}))}
						placeholder=""
					/>
				{/if}
				<Input
					size="sm"
					class="w-40 font-mono"
					placeholder={t('page.resources.probe.modelPlaceholder')}
					bind:value={model}
				/>
			</div>

			<div class="flex items-center gap-2">
				<Select
					size="sm"
					bind:value={method}
					options={['GET', 'POST', 'PUT', 'PATCH', 'DELETE'].map((verb) => ({
						value: verb,
						label: verb
					}))}
					placeholder=""
				/>
				<Input
					size="sm"
					class="flex-1 font-mono"
					placeholder={t('page.resources.probe.pathPlaceholder')}
					bind:value={path}
				/>
				<label class="flex items-center gap-1 text-caption text-muted-foreground">
					<input type="checkbox" bind:checked={streamEnabled} disabled={!streamingSupported} />
					{t('page.resources.probe.stream')}
				</label>
				<Button variant="secondary" size="sm" disabled={busy} onclick={() => void send()}>
					{busy ? t('page.resources.probe.sending') : t('page.resources.probe.send')}
				</Button>
				<Button variant="outline" size="sm" disabled={modelsBusy} onclick={() => void loadModels()}>
					{modelsBusy ? t('page.resources.probe.loadingModels') : t('page.resources.probe.loadModels')}
				</Button>
			</div>

			{#if errorMsg}
				<p class="text-caption text-destructive">{errorMsg}</p>
			{/if}
		</div>
	</Card>

	<div class="grid gap-4 lg:grid-cols-2">
		<Card>
			<div class="space-y-3">
				<Textarea
					id="probe-headers"
					label={t('page.resources.probe.headers')}
					class="h-24 font-mono"
					placeholder={t('page.resources.probe.headersPlaceholder')}
					bind:value={headersText}
				/>
				<Textarea
					id="probe-body"
					label={t('page.resources.probe.body')}
					class="h-56 font-mono"
					bind:value={bodyText}
				/>
				<Textarea
					id="probe-asserts"
					label={t('page.resources.probe.assertions')}
					class="h-24 font-mono"
					placeholder={t('page.resources.probe.assertionsPlaceholder')}
					bind:value={assertsText}
				/>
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
				<Input
					size="sm"
					class="min-w-64 flex-1 font-mono"
					placeholder={t('page.resources.probe.batchPlaceholder')}
					bind:value={batchModels}
				/>
				<Button variant="outline" size="sm" disabled={batchBusy} onclick={() => void runBatch()}>
					{batchBusy ? t('page.resources.probe.batchRunning') : t('page.resources.probe.batchRun')}
				</Button>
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
	/* Only the native stream checkbox remains outside atomic controls. */
	input[type='checkbox']:focus-visible {
		outline: 2px solid hsl(var(--ring));
		outline-offset: 1px;
	}
</style>
