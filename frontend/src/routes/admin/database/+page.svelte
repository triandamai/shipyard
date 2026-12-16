<script lang="ts">
	import { onMount } from 'svelte';
	import { page } from '$app/state';
	import {
		Table2,
		KeyRound,
		RefreshCw,
		Trash2,
		Layers,
		Terminal,
		Play,
		Users,
		Shield,
		User,
		ChevronDown,
		ChevronRight,
		Edit2
	} from '@lucide/svelte';
	import { api } from '$lib/api/client';
	import type { DbQueryResult, DbRoleInfo } from '$lib/api/types';
	import CodeEditor from '$lib/components/CodeEditor.svelte';
	import DbQueryResults from '$lib/components/DbQueryResults.svelte';
	import {
		SearchInput,
		ActivityList,
		ListRow,
		DataTable,
		Modal,
		ConfirmDialog,
		Button,
		Badge,
		FormField,
		TextField,
		Select,
		InlineAlert,
		EmptyState,
		Skeleton,
		PageHeader,
		Tabs
	} from '$lib/components/ui';

	interface ColMeta {
		name: string;
		data_type: string;
		udt_name: string;
		is_nullable: boolean;
		is_primary_key: boolean;
	}
	interface RowsResponse {
		columns: ColMeta[];
		rows: (string | null)[][];
		total: number;
		page: number;
		per_page: number;
	}
	interface TableItem {
		name: string;
		row_count: number;
		is_partition?: boolean;
		parent_table?: string;
	}
	interface RedisInfo {
		key: string;
		value: string;
	}

	type DbType = 'postgres' | 'redis';
	type StudioMode = 'data' | 'schema' | 'sql' | 'users';

	let dbType = $state<DbType>('postgres');
	let studioMode = $state<StudioMode>('data');

	// Tables explorer state
	let tableItems = $state<TableItem[]>([]);
	let tablesLoading = $state(true);
	let tablesError = $state('');
	let hidePartitions = $state(true);
	let search = $state('');
	let tablesSectionOpen = $state(true);
	let usersSectionOpen = $state(true);

	let selected = $state<string | null>(null);
	let columnsCache = $state<Record<string, ColMeta[]>>({});
	let columns = $state<ColMeta[]>([]);
	let colLoading = $state(false);
	let colError = $state('');

	// Rows DataTable state
	let rowsColumns = $state<ColMeta[]>([]);
	let totalRows = $state(0);
	let rowsNonce = $state(0);

	// Users / Roles state
	let dbUsers = $state<DbRoleInfo[]>([]);
	let usersLoading = $state(true);
	let usersError = $state('');
	let selectedUser = $state<string | null>(null);

	// SQL Editor state
	let sqlText = $state('SELECT * FROM "organizations" LIMIT 50;');
	let sqlRunning = $state(false);
	let sqlResult = $state<DbQueryResult | null>(null);
	let sqlError = $state('');
	let sqlHistory = $state<string[]>([]);

	// Redis state
	let redisInfo = $state<RedisInfo[]>([]);
	let redisLoading = $state(false);
	let redisError = $state('');

	// Row Edit & Delete state
	let editModalOpen = $state(false);
	let editRow = $state<(string | null)[] | null>(null);
	let editDraft = $state<Record<string, string>>({});
	let saving = $state(false);
	let saveErr = $state('');

	let deleteRowTarget = $state<(string | null)[] | null>(null);
	let deleteRowError = $state('');

	// Table drop state
	let deleteTarget = $state<string | null>(null);
	let dropConfirmOpen = $state(false);

	// Clear logs modal state
	let clearLogsModalOpen = $state(false);
	let clearPreset = $state('older_than_7d');
	let customFrom = $state('');
	let customTo = $state('');
	let clearingLogs = $state(false);
	let clearError = $state('');
	let clearSuccess = $state('');

	let partitionCount = $derived(tableItems.filter((t) => t.is_partition).length);
	let parentPartitionCounts = $derived(
		tableItems.reduce((acc, t) => {
			if (t.parent_table) acc[t.parent_table] = (acc[t.parent_table] || 0) + 1;
			return acc;
		}, {} as Record<string, number>)
	);

	let visibleTables = $derived(tableItems.filter((t) => !hidePartitions || !t.is_partition));
	let filteredTables = $derived(
		search.trim()
			? visibleTables.filter((t) => t.name.toLowerCase().includes(search.trim().toLowerCase()))
			: visibleTables
	);
	let filteredUsers = $derived(
		search.trim()
			? dbUsers.filter((u) => u.name.toLowerCase().includes(search.trim().toLowerCase()))
			: dbUsers
	);

	let selectedTableMeta = $derived(tableItems.find((t) => t.name === selected) ?? null);
	let activeRowCount = $derived(totalRows || selectedTableMeta?.row_count || 0);

	let pkColIdx = $derived(rowsColumns.findIndex((c) => c.is_primary_key));
	let rowsTableColumns = $derived([
		...rowsColumns.map((c) => ({ key: c.name, label: c.name })),
		{ key: '__actions', label: '' }
	]);

	// Build autocomplete schema map from known tables and cached columns.
	let sqlSchema = $derived.by(() => {
		const map: Record<string, string[]> = {};
		for (const t of visibleTables) {
			map[t.name] = (columnsCache[t.name] ?? []).map((c) => c.name);
		}
		if (selected && rowsColumns.length > 0) {
			map[selected] = rowsColumns.map((c) => c.name);
		}
		return map;
	});

	function isLogTable(name: string | null): boolean {
		return !!name && (name === 'log_entries' || name.startsWith('log_entries_'));
	}

	function formatCount(n: number): string {
		if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
		if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
		return n.toString();
	}

	function rowKeyFor(r: (string | null)[]): string {
		return pkColIdx >= 0 ? String(r[pkColIdx] ?? '') : JSON.stringify(r);
	}

	function cellVal(v: string | null | undefined): string {
		if (v === null || v === undefined) return 'NULL';
		return v;
	}

	function quotePgIdent(name: string): string {
		return `"${name.replace(/"/g, '""')}"`;
	}

	async function loadTables(preferTable?: string | null, initialMode?: StudioMode) {
		tablesLoading = true;
		tablesError = '';
		const r = await api.get<TableItem[]>('/admin/db/tables');
		if (r.data) {
			tableItems = Array.isArray(r.data)
				? r.data.map((t: any) => ({
						name: typeof t === 'string' ? t : (t.name ?? String(t)),
						row_count: typeof t === 'object' && t.row_count != null ? Number(t.row_count) : 0,
						is_partition: !!t.is_partition,
						parent_table: t.parent_table
					}))
				: [];

			const targetName =
				(preferTable && tableItems.some((t) => t.name === preferTable) ? preferTable : null) ??
				(selected && tableItems.some((t) => t.name === selected) ? selected : null) ??
				visibleTables[0]?.name ??
				null;

			if (targetName && !selected) {
				await selectTable(targetName, initialMode ?? studioMode);
			}
		} else {
			tablesError = r.error?.message ?? 'Failed to load tables';
		}
		tablesLoading = false;
	}

	async function loadDbUsers() {
		usersLoading = true;
		usersError = '';
		const r = await api.getAdminDbUsers();
		if (r.data) {
			dbUsers = Array.isArray(r.data) ? r.data : [];
		} else {
			usersError = r.error?.message ?? 'Failed to load PostgreSQL roles';
		}
		usersLoading = false;
	}

	async function loadRedisInfo() {
		redisLoading = true;
		redisError = '';
		const r = await api.get<RedisInfo[]>('/admin/redis/info');
		if (r.data) redisInfo = Array.isArray(r.data) ? r.data : [];
		else redisError = r.error?.message ?? 'Failed to load Redis info';
		redisLoading = false;
	}

	async function selectTable(name: string, nextMode: StudioMode = 'data') {
		selected = name;
		studioMode = nextMode;
		colError = '';
		rowsColumns = columnsCache[name] ?? [];
		totalRows = tableItems.find((t) => t.name === name)?.row_count ?? 0;
		rowsNonce++;
		void loadColumns(name);
	}

	async function loadColumns(name: string) {
		if (columnsCache[name]) {
			columns = columnsCache[name];
		}
		colLoading = true;
		colError = '';
		const r = await api.get<ColMeta[]>(`/admin/db/tables/${encodeURIComponent(name)}/columns`);
		if (r.data) {
			columns = r.data;
			columnsCache = { ...columnsCache, [name]: r.data };
			if (rowsColumns.length === 0) rowsColumns = r.data;
		} else {
			colError = r.error?.message ?? 'Failed to load columns';
		}
		colLoading = false;
	}

	async function fetchRowsPage(params: { page: number; pageSize: number; search: string }) {
		if (!selected) return { rows: [], total: 0 };
		const qs = new URLSearchParams({
			page: String(params.page + 1),
			per_page: String(params.pageSize),
			search: params.search
		});
		const res = await api.get<RowsResponse>(
			`/admin/db/tables/${encodeURIComponent(selected)}/rows?${qs}`
		);
		if (!res.data) throw new Error(res.error?.message ?? 'Failed to load rows');
		rowsColumns = res.data.columns;
		columnsCache = { ...columnsCache, [selected]: res.data.columns };
		totalRows = res.data.total;
		return { rows: res.data.rows, total: res.data.total };
	}

	async function runSqlQuery(overrideSql?: string) {
		const query = (overrideSql ?? sqlText).trim();
		if (!query || sqlRunning) return;
		if (overrideSql !== undefined) sqlText = overrideSql;

		sqlRunning = true;
		sqlError = '';
		const res = await api.runAdminDbQuery(query);
		sqlRunning = false;

		if (res.error) {
			sqlError = res.error.message;
			sqlResult = null;
			return;
		}
		sqlResult = res.data;
		sqlHistory = [query, ...sqlHistory.filter((q) => q !== query)].slice(0, 10);
	}

	function querySelectedTableInSql() {
		const target = selected ?? visibleTables[0]?.name ?? 'organizations';
		const q = `SELECT * FROM ${quotePgIdent(target)} LIMIT 100;`;
		sqlText = q;
		studioMode = 'sql';
		void runSqlQuery(q);
	}

	function applySnippet(kind: 'select' | 'counts' | 'sizes' | 'activity') {
		const target = selected ?? visibleTables[0]?.name ?? 'organizations';
		if (kind === 'select') {
			sqlText = `SELECT * FROM ${quotePgIdent(target)} LIMIT 100;`;
		} else if (kind === 'counts') {
			sqlText =
				"SELECT relname AS table_name, n_live_tup AS est_rows\nFROM pg_stat_user_tables\nORDER BY n_live_tup DESC;";
		} else if (kind === 'sizes') {
			sqlText =
				"SELECT relname AS table_name,\n       pg_size_pretty(pg_total_relation_size(relid)) AS total_size\nFROM pg_catalog.pg_statio_user_tables\nORDER BY pg_total_relation_size(relid) DESC\nLIMIT 25;";
		} else {
			sqlText =
				"SELECT pid, usename, state, LEFT(query, 120) AS query\nFROM pg_stat_activity\nWHERE datname = current_database()\nORDER BY backend_start DESC;";
		}
	}

	function openUsersTab(roleName?: string) {
		selectedUser = roleName ?? null;
		studioMode = 'users';
	}

	async function refreshStudio() {
		if (dbType === 'redis') {
			await loadRedisInfo();
			return;
		}
		await Promise.all([loadTables(selected, studioMode), loadDbUsers()]);
		if (studioMode === 'data' && selected) rowsNonce++;
	}

	function startEdit(row: (string | null)[]) {
		editRow = row;
		editDraft = Object.fromEntries(rowsColumns.map((col, i) => [col.name, row[i] ?? '']));
		saveErr = '';
		editModalOpen = true;
	}

	async function saveEdit() {
		if (!editRow || !selected || pkColIdx < 0) return;
		saving = true;
		saveErr = '';
		try {
			const pkVal = String(editRow[pkColIdx] ?? '');
			const r = await api.patch(
				`/admin/db/tables/${encodeURIComponent(selected)}/rows/${encodeURIComponent(pkVal)}`,
				{ updates: editDraft }
			);
			if (r.error) {
				saveErr = r.error.message;
				return;
			}
			editModalOpen = false;
			editRow = null;
			rowsNonce++;
		} catch (e) {
			saveErr = e instanceof Error ? e.message : 'Failed to save row.';
		} finally {
			saving = false;
		}
	}

	function askDeleteRow(row: (string | null)[]) {
		if (pkColIdx < 0) return;
		deleteRowTarget = row;
		deleteRowError = '';
	}

	async function confirmDeleteRow(): Promise<boolean> {
		if (!selected || !deleteRowTarget || pkColIdx < 0) return false;
		const pkVal = String(deleteRowTarget[pkColIdx] ?? '');
		deleteRowError = '';
		const r = await api.delete(
			`/admin/db/tables/${encodeURIComponent(selected)}/rows/${encodeURIComponent(pkVal)}`
		);
		if (r.error) {
			deleteRowError = r.error.message;
			return false;
		}
		deleteRowTarget = null;
		rowsNonce++;
		return true;
	}

	async function dropTable() {
		if (!deleteTarget) return;
		try {
			const r = await api.delete(`/admin/db/tables/${encodeURIComponent(deleteTarget)}`);
			if (!r.error) {
				tableItems = tableItems.filter((t) => t.name !== deleteTarget);
				if (selected === deleteTarget) {
					selected = null;
					columns = [];
					rowsColumns = [];
					totalRows = 0;
				}
			}
		} finally {
			deleteTarget = null;
		}
	}

	async function executeClearLogs() {
		clearingLogs = true;
		clearError = '';
		clearSuccess = '';
		try {
			let payload: Record<string, any> = { preset: clearPreset };
			if (clearPreset === 'custom') {
				payload = {
					preset: 'custom',
					from: customFrom ? new Date(customFrom).toISOString() : undefined,
					to: customTo ? new Date(customTo).toISOString() : undefined
				};
			}
			const res = await api.post<{ partitions_dropped: number; rows_deleted: number; message: string }>(
				'/admin/db/logs/clear',
				payload
			);
			if (res.error) {
				clearError = res.error.message;
				return;
			}
			clearSuccess = res.data?.message || 'Logs successfully cleared.';
			await loadTables(selected, studioMode);
			if (isLogTable(selected)) {
				rowsNonce++;
				if (selected !== 'log_entries' && !tableItems.some((t) => t.name === selected)) {
					await selectTable('log_entries', studioMode);
				}
			}
			setTimeout(() => {
				if (!clearError) clearLogsModalOpen = false;
			}, 1500);
		} catch (e) {
			clearError = e instanceof Error ? e.message : 'Failed to clear logs.';
		} finally {
			clearingLogs = false;
		}
	}

	onMount(async () => {
		const tabParam = page.url.searchParams.get('tab');
		const tableParam = page.url.searchParams.get('table');
		let initialMode: StudioMode = 'data';
		if (tabParam === 'data' || tabParam === 'schema' || tabParam === 'sql' || tabParam === 'users') {
			initialMode = tabParam;
			studioMode = tabParam;
		}

		await Promise.all([
			loadTables(tableParam, initialMode),
			loadDbUsers(),
			loadRedisInfo()
		]);

		if (initialMode === 'sql') {
			const defaultTarget = tableParam ?? selected ?? visibleTables[0]?.name ?? 'organizations';
			const initialQuery = `SELECT * FROM ${quotePgIdent(defaultTarget)} LIMIT 50;`;
			sqlText = initialQuery;
			void runSqlQuery(initialQuery);
		}
	});
</script>

<Modal bind:open={editModalOpen} title="Edit Row{selected ? ` — ${selected}` : ''}">
	{#if editRow}
		<div class="edit-fields">
			{#each rowsColumns as col (col.name)}
				<FormField
					label={col.name}
					for="edit-{col.name}"
					hint="{col.udt_name || col.data_type}{col.is_primary_key ? ' · PK' : ''}"
				>
					<TextField
						id="edit-{col.name}"
						bind:value={editDraft[col.name]}
						readonly={col.is_primary_key}
					/>
				</FormField>
			{/each}
		</div>
		{#if saveErr}<InlineAlert tone="error">{saveErr}</InlineAlert>{/if}
	{/if}
	{#snippet footer()}
		<Button variant="ghost" onclick={() => (editModalOpen = false)}>Cancel</Button>
		<Button variant="primary" disabled={saving} onclick={saveEdit}>
			{saving ? 'Saving…' : 'Save Changes'}
		</Button>
	{/snippet}
</Modal>

<ConfirmDialog
	bind:open={() => deleteRowTarget !== null, (v) => { if (!v) { deleteRowTarget = null; deleteRowError = ''; } }}
	title="Delete row?"
	message={deleteRowTarget && pkColIdx >= 0
		? `Permanently delete row where ${rowsColumns[pkColIdx]?.name} = ${deleteRowTarget[pkColIdx]} from "${selected}"?`
		: 'This action cannot be undone.'}
	confirmLabel="Delete Row"
	error={deleteRowError}
	onConfirm={confirmDeleteRow}
/>

<ConfirmDialog
	bind:open={dropConfirmOpen}
	title={deleteTarget ? `Drop table "${deleteTarget}"?` : 'Drop table'}
	message={deleteTarget
		? `This will permanently delete the "${deleteTarget}" table and all of its data. This is irreversible.`
		: ''}
	confirmLabel="Drop Table"
	onConfirm={dropTable}
/>

<Modal bind:open={clearLogsModalOpen} title="Clear Observability Logs">
	<div class="clear-logs-body">
		<p class="clear-logs-desc">
			Clear observability log entries and permanently drop expired daily partition tables (<span class="db-mono">log_entries_y*</span>) to reclaim disk space.
		</p>

		<FormField label="Range Preset" for="log-preset">
			<Select
				id="log-preset"
				bind:value={clearPreset}
				options={[
					{ value: 'older_than_24h', label: 'Older than 24 hours' },
					{ value: 'older_than_7d', label: 'Older than 7 days (Recommended)' },
					{ value: 'older_than_14d', label: 'Older than 14 days' },
					{ value: 'older_than_30d', label: 'Older than 30 days' },
					{ value: 'older_than_90d', label: 'Older than 90 days' },
					{ value: 'custom', label: 'Custom Date Range…' },
					{ value: 'all', label: 'All logs (Drop all daily partitions)' }
				]}
			/>
		</FormField>

		{#if clearPreset === 'custom'}
			<div class="clear-logs-custom-range">
				<FormField label="From (UTC)" for="log-from">
					<TextField id="log-from" type="datetime-local" bind:value={customFrom} />
				</FormField>
				<FormField label="To (UTC)" for="log-to">
					<TextField id="log-to" type="datetime-local" bind:value={customTo} />
				</FormField>
			</div>
		{/if}

		<InlineAlert tone={clearPreset === 'all' ? 'error' : 'info'}>
			{#if clearPreset === 'all'}
				Warning: All existing daily log partition tables and records will be dropped. Current and tomorrow's partitions will be recreated automatically for ongoing logging.
			{:else if clearPreset === 'custom'}
				Partitions fully within this date range will be dropped instantaneously. Partial days and default partition rows will be deleted.
			{:else}
				Daily partition tables older than the selected threshold will be dropped, freeing disk space immediately without table bloat.
			{/if}
		</InlineAlert>

		{#if clearError}
			<InlineAlert tone="error">{clearError}</InlineAlert>
		{/if}
		{#if clearSuccess}
			<InlineAlert tone="success">{clearSuccess}</InlineAlert>
		{/if}
	</div>
	{#snippet footer()}
		<Button variant="ghost" onclick={() => (clearLogsModalOpen = false)}>Cancel</Button>
		<Button variant="danger" disabled={clearingLogs} onclick={executeClearLogs}>
			{clearingLogs ? 'Clearing…' : 'Clear Logs'}
		</Button>
	{/snippet}
</Modal>

<div class="db-page">
	<PageHeader
		eyebrow="Services"
		title="Database Studio"
		subtitle="Browse tables, inspect row data, review PostgreSQL roles, and run syntax-highlighted SQL queries."
	>
		{#snippet actions()}
			{#if dbType === 'postgres'}
				<Button
					variant="tonal"
					size="sm"
					onclick={() => {
						studioMode = 'sql';
						if (!sqlText.trim() && selected) {
							sqlText = `SELECT * FROM ${quotePgIdent(selected)} LIMIT 100;`;
						}
					}}
				>
					<Terminal size={13} />
					SQL Editor
				</Button>
			{/if}
			<Button variant="secondary" size="sm" onclick={refreshStudio}>
				<RefreshCw size={13} />
				Refresh
			</Button>
		{/snippet}
	</PageHeader>

	<div class="db-top-bar">
		<Tabs
			variant="pill"
			tabs={[
				{ id: 'postgres', label: 'PostgreSQL' },
				{ id: 'redis', label: 'Redis' }
			]}
			value={dbType}
			onChange={(id) => (dbType = id as DbType)}
			ariaLabel="Database engine"
		/>
	</div>

	{#if dbType === 'redis'}
		{#if redisLoading}
			<div class="db-redis-skeleton">
				{#each Array(6) as _}<Skeleton variant="row" />{/each}
			</div>
		{:else if redisError}
			<InlineAlert tone="error">{redisError}</InlineAlert>
		{:else if redisInfo.length === 0}
			<EmptyState
				message="No Redis info available."
				sub="Make sure the backend can connect to Redis."
			/>
		{:else}
			<ActivityList>
				{#each redisInfo as item (item.key)}
					<ListRow iconTone="red" title={item.key} meta={item.value}>
						{#snippet icon()}<KeyRound size={13} />{/snippet}
					</ListRow>
				{/each}
			</ActivityList>
		{/if}
	{:else}
		<div class="studio-shell">
			<!-- Left Explorer Sidebar -->
			<aside class="studio-sidebar" aria-label="Database objects">
				<div class="sidebar-search">
					<SearchInput bind:value={search} placeholder="Filter tables & users…" />
				</div>

				<div class="sidebar-scroll">
					<!-- Tables section -->
					<div class="sidebar-section">
						<div class="sidebar-sec-hdr">
							<button
								type="button"
								class="sec-toggle"
								onclick={() => (tablesSectionOpen = !tablesSectionOpen)}
								aria-expanded={tablesSectionOpen}
							>
								{#if tablesSectionOpen}<ChevronDown size={13} />{:else}<ChevronRight size={13} />{/if}
								<span>Tables</span>
								<Badge tone="neutral">{visibleTables.length}</Badge>
							</button>
							<div class="sec-actions">
								{#if partitionCount > 0}
									<button
										type="button"
										class="mini-chip"
										class:active={!hidePartitions}
										onclick={() => (hidePartitions = !hidePartitions)}
										title={hidePartitions ? `Show ${partitionCount} partition tables` : 'Hide partition tables'}
									>
										<Layers size={10} />
										<span>{hidePartitions ? `+${partitionCount}` : 'Hide'}</span>
									</button>
								{/if}
								<button
									type="button"
									class="mini-chip"
									onclick={() => (clearLogsModalOpen = true)}
									title="Clear observability logs"
								>
									<Trash2 size={10} />
								</button>
							</div>
						</div>

						{#if tablesSectionOpen}
							{#if tablesLoading}
								<div class="sidebar-skeleton">
									{#each Array(6) as _}<Skeleton variant="row" height="28px" />{/each}
								</div>
							{:else if tablesError}
								<div class="sidebar-pad"><InlineAlert tone="error">{tablesError}</InlineAlert></div>
							{:else if filteredTables.length === 0}
								<div class="sidebar-empty">No matching tables</div>
							{:else}
								<div class="obj-list">
									{#each filteredTables as t (t.name)}
										{@const isActive = selected === t.name && (studioMode === 'data' || studioMode === 'schema')}
										<button
											type="button"
											class="obj-item"
											class:active={isActive}
											onclick={() => selectTable(t.name, 'data')}
											title="{t.name} ({t.row_count.toLocaleString()} rows)"
										>
											<span class="obj-icon" class:part={t.is_partition}><Table2 size={13} /></span>
											<span class="obj-name">{t.name}</span>
											<span class="obj-meta">
												{#if parentPartitionCounts[t.name]}
													<span class="obj-part-tag">{parentPartitionCounts[t.name]}p</span>
												{:else if t.is_partition}
													<span class="obj-part-tag">part</span>
												{/if}
												<span class="obj-count">{formatCount(t.row_count)}</span>
											</span>
										</button>
									{/each}
								</div>
							{/if}
						{/if}
					</div>

					<!-- Users & Roles section -->
					<div class="sidebar-section">
						<div class="sidebar-sec-hdr">
							<button
								type="button"
								class="sec-toggle"
								onclick={() => (usersSectionOpen = !usersSectionOpen)}
								aria-expanded={usersSectionOpen}
							>
								{#if usersSectionOpen}<ChevronDown size={13} />{:else}<ChevronRight size={13} />{/if}
								<span>Users &amp; Roles</span>
								<Badge tone="neutral">{dbUsers.length}</Badge>
							</button>
							<button
								type="button"
								class="mini-link"
								onclick={() => openUsersTab()}
							>
								View all
							</button>
						</div>

						{#if usersSectionOpen}
							{#if usersLoading}
								<div class="sidebar-skeleton">
									{#each Array(3) as _}<Skeleton variant="row" height="26px" />{/each}
								</div>
							{:else if usersError}
								<div class="sidebar-empty">{usersError}</div>
							{:else if filteredUsers.length === 0}
								<div class="sidebar-empty">No matching roles</div>
							{:else}
								<div class="obj-list">
									{#each filteredUsers as u (u.name)}
										<button
											type="button"
											class="obj-item"
											class:active={studioMode === 'users' && selectedUser === u.name}
											onclick={() => openUsersTab(u.name)}
											title={u.name}
										>
											<span class="obj-icon user">
												{#if u.is_superuser}<Shield size={13} />{:else}<User size={13} />{/if}
											</span>
											<span class="obj-name">{u.name}</span>
											<span class="obj-meta">
												{#if u.is_superuser}
													<Badge tone="purple">SU</Badge>
												{:else if u.can_login}
													<span class="obj-count">login</span>
												{:else}
													<span class="obj-count">role</span>
												{/if}
											</span>
										</button>
									{/each}
								</div>
							{/if}
						{/if}
					</div>
				</div>
			</aside>

			<!-- Right Studio Workspace -->
			<section class="studio-workspace" aria-label="Database workspace">
				<header class="workspace-hdr">
					<div class="workspace-title">
						{#if studioMode === 'sql'}
							<Terminal size={15} />
							<span class="ws-name">SQL Query Editor</span>
							<Badge tone="blue">PostgreSQL</Badge>
						{:else if studioMode === 'users'}
							<Users size={15} />
							<span class="ws-name">Database Users &amp; Roles</span>
							<Badge tone="neutral">{dbUsers.length} roles</Badge>
						{:else if selected}
							<Table2 size={15} />
							<span class="ws-name db-mono">{selected}</span>
							<Badge tone="neutral">{activeRowCount.toLocaleString()} rows</Badge>
							{#if isLogTable(selected)}
								<Badge tone="blue">Logs</Badge>
							{/if}
						{:else}
							<Table2 size={15} />
							<span class="ws-name">Database Explorer</span>
						{/if}
					</div>

					<div class="workspace-controls">
						<Tabs
							variant="pill"
							tabs={[
								{ id: 'data', label: 'Data' },
								{ id: 'schema', label: 'Schema' },
								{ id: 'sql', label: 'SQL Editor' },
								{ id: 'users', label: 'Users' }
							]}
							bind:value={studioMode}
							ariaLabel="Database studio mode"
						/>

						{#if (studioMode === 'data' || studioMode === 'schema') && selected}
							<div class="ws-actions">
								<Button variant="secondary" size="sm" onclick={querySelectedTableInSql}>
									<Terminal size={12} />
									Query Table
								</Button>
								{#if isLogTable(selected)}
									<Button variant="secondary" size="sm" onclick={() => (clearLogsModalOpen = true)}>
										<Trash2 size={12} />
										Clear Logs
									</Button>
								{/if}
								<Button
									variant="danger-outline"
									size="sm"
									onclick={() => {
										deleteTarget = selected;
										dropConfirmOpen = true;
									}}
								>
									<Trash2 size={12} />
									Drop
								</Button>
							</div>
						{/if}
					</div>
				</header>

				<div class="workspace-body">
					{#if studioMode === 'data'}
						{#if !selected}
							<EmptyState message="Select a table" sub="Pick any table from the left sidebar to inspect its row data.">
								{#snippet icon()}<Table2 size={28} />{/snippet}
							</EmptyState>
						{:else}
							<div class="data-meta-bar">
								<span>
									Showing live rows from <strong class="db-mono">{selected}</strong>
									{#if pkColIdx >= 0}
										&middot; Primary Key: <span class="db-mono">{rowsColumns[pkColIdx].name}</span>
									{/if}
								</span>
								<Button variant="ghost" size="sm" onclick={() => rowsNonce++}>
									<RefreshCw size={12} />
									Reload
								</Button>
							</div>
							{#key selected + '-' + rowsNonce}
								<DataTable
									fetchPage={fetchRowsPage}
									rowKey={rowKeyFor}
									columns={rowsTableColumns}
									pageSize={25}
									emptyMessage="Table is empty."
								>
									{#snippet row(r)}
										<tr class="studio-row" onclick={() => startEdit(r)}>
											{#each r as cell}
												<td class="db-mono db-cell-trunc" class:db-null={cell === null || cell === undefined} title={cell ?? 'NULL'}>
													{cellVal(cell)}
												</td>
											{/each}
											<td class="db-row-actions" onclick={(e) => e.stopPropagation()}>
												<Button variant="ghost" size="sm" onclick={() => startEdit(r)}>
													<Edit2 size={11} />
													Edit
												</Button>
												{#if pkColIdx >= 0}
													<Button variant="danger-outline" size="sm" onclick={() => askDeleteRow(r)}>
														Delete
													</Button>
												{/if}
											</td>
										</tr>
									{/snippet}
								</DataTable>
							{/key}
						{/if}
					{:else if studioMode === 'schema'}
						{#if !selected}
							<EmptyState message="Select a table" sub="Pick any table from the left sidebar to inspect its columns and types.">
								{#snippet icon()}<Table2 size={28} />{/snippet}
							</EmptyState>
						{:else if colError}
							<InlineAlert tone="error">{colError}</InlineAlert>
						{:else}
							<DataTable
								items={columns}
								rowKey={(c) => c.name}
								searchable={false}
								columns={[
									{ key: 'name', label: 'Column' },
									{ key: 'type', label: 'Type' },
									{ key: 'nullable', label: 'Nullable' },
									{ key: 'pk', label: 'Key' }
								]}
								emptyMessage={colLoading ? 'Loading columns…' : 'No columns found.'}
							>
								{#snippet row(c)}
									<tr>
										<td class="db-mono">{c.name}</td>
										<td class="db-mono db-dim">{c.udt_name || c.data_type}</td>
										<td>
											{#if c.is_nullable}
												<Badge tone="yellow">nullable</Badge>
											{:else}
												<Badge tone="green">required</Badge>
											{/if}
										</td>
										<td>
											{#if c.is_primary_key}<Badge tone="blue">PK</Badge>{/if}
										</td>
									</tr>
								{/snippet}
							</DataTable>
						{/if}
					{:else if studioMode === 'sql'}
						<div class="sql-studio">
							<div class="sql-toolbar">
								<div class="sql-snippets">
									<span class="sql-label">Snippets</span>
									<Button variant="ghost" size="sm" onclick={() => applySnippet('select')}>SELECT *</Button>
									<Button variant="ghost" size="sm" onclick={() => applySnippet('counts')}>Row Counts</Button>
									<Button variant="ghost" size="sm" onclick={() => applySnippet('sizes')}>Table Sizes</Button>
									<Button variant="ghost" size="sm" onclick={() => applySnippet('activity')}>Active Queries</Button>
								</div>

								<div class="sql-run-group">
									{#if sqlHistory.length > 0}
										<select
											class="history-select"
											aria-label="Recent SQL queries"
											onchange={(e) => {
												const val = e.currentTarget.value;
												if (val) sqlText = val;
												e.currentTarget.value = '';
											}}
										>
											<option value="">Recent ({sqlHistory.length})</option>
											{#each sqlHistory as q}
												<option value={q}>{q.replace(/\s+/g, ' ').slice(0, 64)}</option>
											{/each}
										</select>
									{/if}
									<Button variant="ghost" size="sm" onclick={() => { sqlText = ''; sqlResult = null; sqlError = ''; }}>
										Clear
									</Button>
									<Button variant="primary" size="sm" onclick={() => runSqlQuery()} disabled={sqlRunning || !sqlText.trim()}>
										<Play size={12} />
										{sqlRunning ? 'Running…' : 'Run Query (⌘↵)'}
									</Button>
								</div>
							</div>

							<CodeEditor
								value={sqlText}
								onChange={(val) => (sqlText = val)}
								onRun={() => runSqlQuery()}
								language="postgres"
								schema={sqlSchema}
								height="220px"
							/>

							<div class="sql-results-wrap">
								<DbQueryResults
									result={sqlResult}
									error={sqlError}
									loading={sqlRunning}
									filterable
									emptyHint="Write a PostgreSQL query above and press Cmd/Ctrl+Enter or click Run Query."
									ariaLabel="SQL query results"
								/>
							</div>
						</div>
					{:else if studioMode === 'users'}
						{#if usersError}
							<InlineAlert tone="error">{usersError}</InlineAlert>
						{:else}
							<div class="data-meta-bar">
								<span>PostgreSQL cluster roles and memberships from <code class="db-mono">pg_roles</code></span>
								<Button variant="ghost" size="sm" onclick={loadDbUsers}>
									<RefreshCw size={12} />
									Refresh Roles
								</Button>
							</div>
							<DataTable
								items={dbUsers}
								rowKey={(u) => u.name}
								searchFields={['name']}
								columns={[
									{ key: 'name', label: 'Role' },
									{ key: 'login', label: 'Login' },
									{ key: 'privs', label: 'Privileges' },
									{ key: 'limit', label: 'Limit' },
									{ key: 'member', label: 'Member Of' },
									{ key: 'valid', label: 'Valid Until' }
								]}
								emptyMessage={usersLoading ? 'Loading roles…' : 'No database roles found.'}
							>
								{#snippet row(u)}
									<tr class:role-highlight={selectedUser === u.name}>
										<td class="db-mono">
											<span class="role-cell">
												{#if u.is_superuser}<Shield size={13} />{:else}<User size={13} />{/if}
												<strong>{u.name}</strong>
											</span>
										</td>
										<td>
											{#if u.can_login}
												<Badge tone="green">can login</Badge>
											{:else}
												<Badge tone="neutral">nologin</Badge>
											{/if}
										</td>
										<td>
											<div class="priv-badges">
												{#if u.is_superuser}<Badge tone="purple">SUPERUSER</Badge>{/if}
												{#if u.can_create_db}<Badge tone="blue">CREATEDB</Badge>{/if}
												{#if u.can_create_role}<Badge tone="yellow">CREATEROLE</Badge>{/if}
												{#if u.bypass_rls}<Badge tone="neutral">BYPASSRLS</Badge>{/if}
												{#if !u.is_superuser && !u.can_create_db && !u.can_create_role && !u.bypass_rls}
													<span class="db-dim">standard</span>
												{/if}
											</div>
										</td>
										<td class="db-mono">{u.conn_limit < 0 ? 'unlimited' : u.conn_limit}</td>
										<td class="db-mono">{u.member_of.length > 0 ? u.member_of.join(', ') : '—'}</td>
										<td class="db-mono db-dim" title={u.valid_until ?? 'never'}>{u.valid_until ? u.valid_until.slice(0, 10) : 'never'}</td>
									</tr>
								{/snippet}
							</DataTable>
						{/if}
					{/if}
				</div>
			</section>
		</div>
	{/if}
</div>

<style>
	.db-page {
		width: 100%;
		padding: 4px 0 28px;
		min-width: 0;
		display: flex;
		flex-direction: column;
		gap: 14px;
	}

	.db-top-bar {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
	}

	.db-redis-skeleton {
		display: flex;
		flex-direction: column;
		gap: 8px;
	}

	.studio-shell {
		display: grid;
		grid-template-columns: 276px minmax(0, 1fr);
		gap: 16px;
		align-items: stretch;
		min-height: 640px;
	}

	/* Left Explorer */
	.studio-sidebar {
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
		display: flex;
		flex-direction: column;
		overflow: hidden;
		max-height: calc(100vh - 200px);
		min-height: 540px;
	}

	.sidebar-search {
		padding: 10px;
		border-bottom: 1px solid var(--border);
		background: var(--bg-elevated);
	}

	.sidebar-scroll {
		flex: 1;
		overflow-y: auto;
		display: flex;
		flex-direction: column;
	}

	.sidebar-section {
		border-bottom: 1px solid var(--border);
		padding-bottom: 6px;
	}
	.sidebar-section:last-child {
		border-bottom: none;
	}

	.sidebar-sec-hdr {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 6px;
		padding: 8px 10px;
		background: var(--md-sys-color-surface-container-low, var(--bg-elevated));
		position: sticky;
		top: 0;
		z-index: 1;
	}

	.sec-toggle {
		display: inline-flex;
		align-items: center;
		gap: 5px;
		background: none;
		border: none;
		padding: 0;
		cursor: pointer;
		font-size: 11px;
		font-weight: 700;
		letter-spacing: 0.04em;
		text-transform: uppercase;
		color: var(--text-dim);
		font-family: var(--font-sans);
	}
	.sec-toggle:hover { color: var(--text-primary); }

	.sec-actions {
		display: inline-flex;
		align-items: center;
		gap: 4px;
	}

	.mini-chip {
		display: inline-flex;
		align-items: center;
		gap: 3px;
		padding: 2px 6px;
		border-radius: var(--radius-sm);
		border: 1px solid var(--border);
		background: var(--bg-surface);
		color: var(--text-muted);
		font-size: 10px;
		font-weight: 600;
		cursor: pointer;
	}
	.mini-chip:hover { color: var(--text-primary); border-color: var(--border-hover); }
	.mini-chip.active { background: var(--accent-muted); color: var(--accent); border-color: var(--accent); }

	.mini-link {
		background: none;
		border: none;
		padding: 2px 4px;
		font-size: 11px;
		font-weight: 600;
		color: var(--accent);
		cursor: pointer;
		font-family: var(--font-sans);
	}
	.mini-link:hover { text-decoration: underline; }

	.sidebar-skeleton {
		display: flex;
		flex-direction: column;
		gap: 6px;
		padding: 8px 10px;
	}
	.sidebar-pad { padding: 8px 10px; }
	.sidebar-empty {
		padding: 12px 14px;
		font-size: 12px;
		color: var(--text-dim);
	}

	.obj-list {
		display: flex;
		flex-direction: column;
		gap: 2px;
		padding: 4px 6px;
	}

	.obj-item {
		display: flex;
		align-items: center;
		gap: 8px;
		width: 100%;
		padding: 6px 8px;
		border-radius: var(--radius-sm);
		border: none;
		background: transparent;
		cursor: pointer;
		text-align: left;
		color: var(--text-primary);
		transition: background var(--transition-fast);
	}
	.obj-item:hover { background: var(--bg-hover); }
	.obj-item.active {
		background: var(--accent-muted);
		color: var(--accent);
	}

	.obj-icon {
		display: inline-flex;
		align-items: center;
		color: var(--accent-blue);
		flex-shrink: 0;
	}
	.obj-icon.part { color: var(--accent-yellow); }
	.obj-icon.user { color: var(--accent); }

	.obj-name {
		flex: 1;
		min-width: 0;
		font-family: var(--font-mono);
		font-size: 12px;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.obj-meta {
		display: inline-flex;
		align-items: center;
		gap: 4px;
		flex-shrink: 0;
	}
	.obj-part-tag {
		font-size: 10px;
		padding: 1px 5px;
		border-radius: var(--radius-xs);
		background: var(--bg-elevated);
		color: var(--text-dim);
	}
	.obj-count {
		font-size: 11px;
		color: var(--text-muted);
		font-variant-numeric: tabular-nums;
	}

	/* Right Workspace */
	.studio-workspace {
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
		display: flex;
		flex-direction: column;
		min-width: 0;
		overflow: hidden;
	}

	.workspace-hdr {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		flex-wrap: wrap;
		padding: 12px 16px;
		background: var(--bg-elevated);
		border-bottom: 1px solid var(--border);
	}

	.workspace-title {
		display: flex;
		align-items: center;
		gap: 8px;
		min-width: 0;
		color: var(--text-primary);
	}

	.ws-name {
		font-size: 14px;
		font-weight: 600;
	}

	.workspace-controls {
		display: flex;
		align-items: center;
		gap: 10px;
		flex-wrap: wrap;
	}

	.ws-actions {
		display: flex;
		align-items: center;
		gap: 6px;
	}

	.workspace-body {
		flex: 1;
		padding: 14px 16px;
		display: flex;
		flex-direction: column;
		gap: 12px;
		min-height: 0;
		min-width: 0;
	}

	.data-meta-bar {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 8px;
		flex-wrap: wrap;
		font-size: 12px;
		color: var(--text-muted);
	}

	.studio-row {
		cursor: pointer;
	}

	.studio-workspace :global(th),
	.studio-workspace :global(td) {
		padding: 8px 10px;
	}

	.db-mono { font-family: var(--font-mono); color: var(--text-primary); }
	.db-dim { color: var(--text-dim); }
	.db-null { color: var(--text-dim) !important; font-style: italic; }
	.db-cell-trunc { max-width: 150px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	.db-row-actions { white-space: nowrap; display: flex; align-items: center; gap: 4px; }

	/* SQL Studio */
	.sql-studio {
		display: flex;
		flex-direction: column;
		gap: 10px;
		flex: 1;
		min-height: 500px;
	}

	.sql-toolbar {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 10px;
		flex-wrap: wrap;
	}

	.sql-snippets,
	.sql-run-group {
		display: flex;
		align-items: center;
		gap: 6px;
		flex-wrap: wrap;
	}

	.sql-label {
		font-size: 11px;
		font-weight: 600;
		color: var(--text-dim);
		margin-right: 2px;
	}

	.history-select {
		height: 30px;
		padding: 0 8px;
		border-radius: var(--radius-sm);
		border: 1px solid var(--border);
		background: var(--bg-elevated);
		color: var(--text-primary);
		font-size: 12px;
		max-width: 200px;
	}

	.sql-results-wrap {
		flex: 1;
		min-height: 240px;
		display: flex;
		flex-direction: column;
	}

	/* Users table */
	.role-cell {
		display: inline-flex;
		align-items: center;
		gap: 6px;
	}
	.priv-badges {
		display: flex;
		align-items: center;
		gap: 4px;
		flex-wrap: wrap;
	}
	.role-highlight {
		background: color-mix(in srgb, var(--accent) 8%, transparent);
	}

	.edit-fields {
		display: flex;
		flex-direction: column;
		gap: 10px;
		max-height: 55vh;
		overflow-y: auto;
	}

	.clear-logs-body { display: flex; flex-direction: column; gap: 14px; }
	.clear-logs-desc { font-size: 13px; color: var(--text-muted); margin: 0; line-height: 1.5; }
	.clear-logs-custom-range { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; }

	@media (max-width: 900px) {
		.studio-shell { grid-template-columns: 1fr; }
		.studio-sidebar { max-height: 280px; min-height: 0; }
		.clear-logs-custom-range { grid-template-columns: 1fr; }
	}
	@media (max-width: 639px) {
		.studio-sidebar { max-height: 220px; }
		.workspace-hdr,
		.workspace-body { padding: 10px 12px; }
		.workspace-controls { width: 100%; min-width: 0; }
		.sql-studio { min-height: 360px; }
		.history-select { max-width: 100%; flex: 1 1 160px; }
	}
</style>
