<script lang="ts">
	import { Copy, Check, AlertTriangle, Terminal, Search } from '@lucide/svelte';
	import type { DbQueryResult } from '$lib/api/types';
	import { Badge, Button, InlineAlert, Spinner } from '$lib/components/ui';

	interface Props {
		result: DbQueryResult | null;
		error?: string;
		loading?: boolean;
		emptyHint?: string;
		filterable?: boolean;
		ariaLabel?: string;
	}

	let {
		result,
		error = '',
		loading = false,
		emptyHint = 'Run a query to inspect results.',
		filterable = false,
		ariaLabel = 'Query results table',
	}: Props = $props();

	let filterText = $state('');
	let copiedKind = $state<'csv' | 'json' | null>(null);

	function isNull(val: unknown): boolean {
		return val === null || val === undefined;
	}

	function formatCell(val: unknown): string {
		if (val === null || val === undefined) return 'NULL';
		if (typeof val === 'object') return JSON.stringify(val);
		return String(val);
	}

	let filteredRows = $derived.by(() => {
		if (!result) return [];
		const q = filterText.trim().toLowerCase();
		if (!q) return result.rows;
		return result.rows.filter((row) =>
			row.some((cell) => cell !== null && cell !== undefined && formatCell(cell).toLowerCase().includes(q))
		);
	});

	function escapeCsv(val: unknown): string {
		if (val === null || val === undefined) return '';
		const str = typeof val === 'object' ? JSON.stringify(val) : String(val);
		if (/[",\n\r]/.test(str)) {
			return `"${str.replace(/"/g, '""')}"`;
		}
		return str;
	}

	async function copyAs(kind: 'csv' | 'json') {
		if (!result) return;
		const rows = filteredRows;
		let text = '';
		if (kind === 'csv') {
			const header = result.columns.map(escapeCsv).join(',');
			const body = rows.map((r) => r.map(escapeCsv).join(',')).join('\n');
			text = body ? `${header}\n${body}` : header;
		} else {
			const objects = rows.map((r) => {
				const obj: Record<string, unknown> = {};
				result.columns.forEach((col, i) => {
					obj[col] = r[i] ?? null;
				});
				return obj;
			});
			text = JSON.stringify(objects, null, 2);
		}
		await navigator.clipboard.writeText(text);
		copiedKind = kind;
		setTimeout(() => {
			if (copiedKind === kind) copiedKind = null;
		}, 1500);
	}
</script>

<div class="db-res">
	{#if loading}
		<div class="db-res-state">
			<Spinner size={18} />
			<span>Executing query…</span>
		</div>
	{:else if error}
		<div class="db-res-error" role="alert">
			<InlineAlert tone="error">
				<div class="db-res-err-row">
					<AlertTriangle size={14} />
					<pre class="db-res-err-pre">{error}</pre>
				</div>
			</InlineAlert>
		</div>
	{:else if !result}
		<div class="db-res-state db-res-empty">
			<Terminal size={22} />
			<span>{emptyHint}</span>
		</div>
	{:else}
		<div class="db-res-meta">
			<div class="db-res-meta-left">
				<span class="db-res-count">
					{#if filterText.trim()}
						{filteredRows.length} / {result.row_count}
					{:else}
						{result.row_count}
					{/if}
					row{result.row_count === 1 ? '' : 's'}
				</span>
				{#if result.truncated}
					<Badge tone="yellow">Limited to 1,000 rows</Badge>
				{/if}
				<span class="db-res-time">{result.execution_time_ms} ms</span>
			</div>

			<div class="db-res-meta-right">
				{#if filterable && result.columns.length > 0 && result.rows.length > 0}
					<label class="db-res-filter">
						<Search size={12} />
						<input
							type="search"
							bind:value={filterText}
							placeholder="Filter rows…"
							aria-label="Filter result rows"
						/>
					</label>
				{/if}
				{#if result.columns.length > 0}
					<Button variant="ghost" size="sm" onclick={() => copyAs('csv')}>
						{#if copiedKind === 'csv'}<Check size={12} />Copied{:else}<Copy size={12} />CSV{/if}
					</Button>
					<Button variant="ghost" size="sm" onclick={() => copyAs('json')}>
						{#if copiedKind === 'json'}<Check size={12} />Copied{:else}<Copy size={12} />JSON{/if}
					</Button>
				{/if}
			</div>
		</div>

		{#if result.columns.length === 0}
			<div class="db-res-success">Statement executed successfully — no rows returned.</div>
		{:else if filteredRows.length === 0}
			<div class="db-res-success">No rows match "{filterText}".</div>
		{:else}
			<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
			<div class="db-res-scroll" tabindex="0" role="region" aria-label={ariaLabel}>
				<table class="db-res-table">
					<thead>
						<tr>
							<th class="db-res-idx" scope="col">#</th>
							{#each result.columns as col}
								<th scope="col">{col}</th>
							{/each}
						</tr>
					</thead>
					<tbody>
						{#each filteredRows as row, idx}
							<tr>
								<td class="db-res-idx">{idx + 1}</td>
								{#each row as cell}
									{@const display = formatCell(cell)}
									<td class:db-res-null={isNull(cell)} title={isNull(cell) ? 'NULL' : display}>
										{display}
									</td>
								{/each}
							</tr>
						{/each}
					</tbody>
				</table>
			</div>
		{/if}
	{/if}
</div>

<style>
	.db-res {
		display: flex;
		flex-direction: column;
		flex: 1;
		min-height: 0;
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
		overflow: hidden;
	}

	.db-res-state {
		flex: 1;
		min-height: 150px;
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		gap: 8px;
		padding: 24px;
		font-size: 13px;
		color: var(--text-muted);
		text-align: center;
	}

	.db-res-empty {
		color: var(--text-dim);
	}

	.db-res-error {
		padding: 14px;
	}

	.db-res-err-row {
		display: flex;
		align-items: flex-start;
		gap: 8px;
	}

	.db-res-err-row :global(svg) {
		flex-shrink: 0;
		margin-top: 2px;
	}

	.db-res-err-pre {
		margin: 0;
		font-family: var(--font-mono);
		font-size: 12px;
		white-space: pre-wrap;
		word-break: break-word;
	}

	.db-res-meta {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 10px;
		flex-wrap: wrap;
		padding: 8px 12px;
		background: var(--bg-elevated);
		border-bottom: 1px solid var(--border);
		font-size: 12px;
		flex-shrink: 0;
	}

	.db-res-meta-left,
	.db-res-meta-right {
		display: flex;
		align-items: center;
		gap: 8px;
		flex-wrap: wrap;
	}

	.db-res-count {
		font-weight: 600;
		color: var(--text-primary);
		font-variant-numeric: tabular-nums;
	}

	.db-res-time {
		color: var(--text-dim);
		font-family: var(--font-mono);
		font-size: 11px;
		font-variant-numeric: tabular-nums;
	}

	.db-res-filter {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		height: 28px;
		padding: 0 9px;
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--bg-surface);
		color: var(--text-muted);
	}

	.db-res-filter:focus-within {
		border-color: var(--accent);
	}

	.db-res-filter input {
		border: none;
		background: transparent;
		outline: none;
		color: var(--text-primary);
		font-size: 12px;
		width: 140px;
		font-family: var(--font-sans);
	}

	.db-res-filter input::placeholder {
		color: var(--text-dim);
	}

	.db-res-success {
		padding: 18px 14px;
		font-size: 13px;
		color: var(--text-muted);
	}

	.db-res-scroll {
		flex: 1;
		min-height: 0;
		overflow: auto;
	}

	.db-res-scroll:focus-visible {
		outline: 2px solid var(--accent);
		outline-offset: -2px;
	}

	.db-res-table {
		width: 100%;
		border-collapse: separate;
		border-spacing: 0;
		font-size: 12px;
		font-family: var(--font-mono);
	}

	.db-res-table thead {
		position: sticky;
		inset-block-start: 0;
		z-index: 1;
	}

	.db-res-table th {
		background: var(--bg-elevated);
		border-bottom: 1px solid var(--border);
		border-right: 1px solid var(--border);
		padding: 7px 12px;
		text-align: left;
		font-size: 11px;
		font-weight: 600;
		color: var(--text-secondary);
		white-space: nowrap;
	}

	.db-res-table th:last-child,
	.db-res-table td:last-child {
		border-right: none;
	}

	.db-res-table td {
		padding: 6px 12px;
		border-bottom: 1px solid var(--border);
		border-right: 1px solid color-mix(in srgb, var(--border) 60%, transparent);
		color: var(--text-primary);
		white-space: nowrap;
		max-width: 340px;
		overflow: hidden;
		text-overflow: ellipsis;
		font-variant-numeric: tabular-nums;
	}

	.db-res-table tbody tr:last-child td {
		border-bottom: none;
	}

	.db-res-table tbody tr:hover td {
		background: var(--bg-hover);
	}

	.db-res-idx {
		width: 44px;
		min-width: 44px;
		text-align: right !important;
		color: var(--text-dim) !important;
		background: var(--bg-elevated);
		user-select: none;
	}

	.db-res-null {
		color: var(--text-dim) !important;
		font-style: italic;
	}

	@media (max-width: 639px) {
		.db-res-meta { padding: 8px 10px; gap: 8px; }
		.db-res-meta-right { width: 100%; justify-content: space-between; }
		.db-res-filter { flex: 1 1 140px; }
		.db-res-filter input { width: 100%; min-width: 0; }
		.db-res-table th,
		.db-res-table td { padding: 6px 8px; max-width: 220px; }
	}
</style>
