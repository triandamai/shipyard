<script lang="ts" generics="T">
	import type { Snippet } from 'svelte';
	import SearchInput from './SearchInput.svelte';
	import Pagination from './Pagination.svelte';
	import Skeleton from './Skeleton.svelte';
	import EmptyState from './EmptyState.svelte';
	import InlineAlert from './InlineAlert.svelte';

	interface Column {
		key: string;
		label: string;
		width?: string;
	}

	interface FetchPageParams {
		page: number;
		pageSize: number;
		search: string;
	}

	interface FetchPageResult<T> {
		rows: T[];
		total: number;
	}

	interface Props {
		columns: Column[];
		rowKey: (row: T) => string;
		items?: T[];
		fetchPage?: (params: FetchPageParams) => Promise<FetchPageResult<T>>;
		searchable?: boolean;
		searchFields?: (keyof T)[];
		pageSize?: number;
		emptyMessage?: string;
		toolbar?: Snippet;
		row: Snippet<[T]>;
	}

	let {
		columns,
		rowKey,
		items,
		fetchPage,
		searchable = true,
		searchFields,
		pageSize = 25,
		emptyMessage = 'No results.',
		toolbar,
		row
	}: Props = $props();

	if (import.meta.env.DEV) {
		if ((items && fetchPage) || (!items && !fetchPage)) {
			console.error('DataTable: pass exactly one of `items` (client mode) or `fetchPage` (server mode), not both or neither.');
		}
		if (items && searchable && !searchFields) {
			console.error('DataTable: `searchFields` is required in client mode when `searchable` is true.');
		}
	}

	let search = $state('');
	let page = $state(0);
	let currentPageSize = $state(pageSize);

	let serverRows = $state<T[]>([]);
	let serverTotal = $state(0);
	let loading = $state(false);
	let error = $state('');
	let appliedSearch = $state('');
	let requestId = 0;

	async function loadServerPage() {
		if (!fetchPage) return;
		const id = ++requestId;
		loading = true;
		error = '';
		try {
			const result = await fetchPage({ page, pageSize: currentPageSize, search: appliedSearch });
			if (id !== requestId) return;
			serverRows = result.rows;
			serverTotal = result.total;
			if (result.rows.length === 0 && result.total > 0 && page > 0) {
				const last = Math.max(0, Math.ceil(result.total / currentPageSize) - 1);
				if (last < page) {
					page = last;
					return;
				}
			}
		} catch (e) {
			if (id !== requestId) return;
			error = e instanceof Error ? e.message : 'Failed to load data.';
		}
		if (id === requestId) loading = false;
	}

	export async function reload(): Promise<void> {
		await loadServerPage();
	}

	$effect(() => {
		page; currentPageSize; appliedSearch;
		if (fetchPage) loadServerPage();
	});

	let clientFiltered = $derived.by(() => {
		if (!items) return [];
		if (!search || !searchFields) return items;
		const q = search.toLowerCase();
		return items.filter((it) =>
			searchFields!.some((f) => String(it[f] ?? '').toLowerCase().includes(q))
		);
	});
	let clientTotal = $derived(items ? clientFiltered.length : 0);
	let clientPageRows = $derived(
		items ? clientFiltered.slice(page * currentPageSize, (page + 1) * currentPageSize) : []
	);

	$effect(() => {
		const s = search;
		if (!fetchPage) {
			page = 0;
			return;
		}
		const t = setTimeout(() => {
			if (s !== appliedSearch) {
				page = 0;
				appliedSearch = s;
			}
		}, 300);
		return () => clearTimeout(t);
	});

	$effect(() => {
		if (!items) return;
		const last = Math.max(0, Math.ceil(clientTotal / currentPageSize) - 1);
		if (page > last) page = last;
	});

	let displayRows = $derived(items ? clientPageRows : serverRows);
	let displayTotal = $derived(items ? clientTotal : serverTotal);
	let isEmpty = $derived(!loading && !error && displayRows.length === 0);
</script>

<div class="ui-data-table">
	{#if searchable || toolbar}
		<div class="ui-data-table-toolbar">
			{#if toolbar}
				<div class="ui-data-table-toolbar-left">{@render toolbar()}</div>
			{/if}
			{#if searchable}
				<div class="ui-data-table-search">
					<SearchInput bind:value={search} />
				</div>
			{/if}
		</div>
	{/if}

	{#if loading && displayRows.length === 0}
		<div class="ui-data-table-skeleton">
			{#each Array(5) as _}
				<Skeleton variant="row" />
			{/each}
		</div>
	{:else if error}
		<div class="ui-data-table-alert"><InlineAlert tone="error">{error}</InlineAlert></div>
	{:else if isEmpty}
		<EmptyState message={emptyMessage} />
	{:else}
		<div class="ui-data-table-scroll">
			<table class="ui-data-table-el">
				<thead>
					<tr>
						{#each columns as col (col.key)}
							<th style={col.width ? `width:${col.width}` : undefined}>{col.label}</th>
						{/each}
					</tr>
				</thead>
				<tbody>
					{#each displayRows as r (rowKey(r))}
						{@render row(r)}
					{/each}
				</tbody>
			</table>
		</div>
		<Pagination
			{page}
			pageSize={currentPageSize}
			total={displayTotal}
			onPageChange={(p) => (page = p)}
			onPageSizeChange={(s) => (currentPageSize = s)}
		/>
	{/if}
</div>

<style>
	.ui-data-table {
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
		overflow: hidden;
		width: 100%;
		max-width: 100%;
		min-width: 0;
		box-shadow: var(--shadow-sm);
	}
	.ui-data-table-toolbar {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		flex-wrap: wrap;
		padding: 14px 18px;
		border-bottom: 1px solid var(--border);
		background: var(--bg-surface);
	}
	.ui-data-table-toolbar-left {
		display: flex;
		align-items: center;
		gap: 8px;
		flex-wrap: wrap;
	}
	.ui-data-table-search {
		margin-left: auto;
		width: 260px;
		max-width: 100%;
	}
	.ui-data-table-skeleton {
		display: flex;
		flex-direction: column;
		gap: 8px;
		padding: 16px 18px;
	}
	.ui-data-table-alert { padding: 16px 18px; }
	.ui-data-table-scroll {
		overflow-x: auto;
		max-width: 100%;
		-webkit-overflow-scrolling: touch;
	}
	.ui-data-table-el {
		width: 100%;
		border-collapse: collapse;
		font-size: 13px;
	}
	.ui-data-table-el thead th {
		text-align: left;
		padding: 12px 18px;
		background: var(--md-sys-color-surface-container-low);
		border-bottom: 1px solid var(--border);
		font-size: 11.5px;
		font-weight: 700;
		letter-spacing: 0.015em;
		color: var(--text-muted);
		white-space: nowrap;
	}
	.ui-data-table-el :global(tbody tr) {
		border-bottom: 1px solid var(--border);
		transition: background var(--transition-fast);
	}
	.ui-data-table-el :global(tbody tr:last-child) {
		border-bottom: none;
	}
	.ui-data-table-el :global(tbody tr:hover) {
		background: var(--md-sys-color-surface-container-low);
	}
	.ui-data-table-el :global(td) {
		padding: 13px 18px;
		color: var(--text-secondary);
	}
	.ui-data-table-el :global(td[colspan] > *) {
		contain: inline-size;
		overflow-wrap: anywhere;
	}
	:global(.ui-data-table) :global(.ui-pagination) {
		padding: 10px 18px;
		border-top: 1px solid var(--border);
		background: var(--md-sys-color-surface-container-low);
	}
	@media (max-width: 639px) {
		.ui-data-table-toolbar { padding: 10px 12px; gap: 8px; }
		.ui-data-table-search { width: 100%; margin-left: 0; }
		.ui-data-table-el thead th,
		.ui-data-table-el :global(td) { padding: 10px 12px; }
		:global(.ui-data-table) :global(.ui-pagination) { padding: 10px 12px; }
	}
</style>
