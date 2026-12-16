<script lang="ts">
	import { onMount } from 'svelte';
	import {
		X,
		Database,
		Play,
		AlertTriangle,
		Info,
		RefreshCw,
		Table2,
		Users,
		Terminal,
		Shield
	} from '@lucide/svelte';
	import {
		Button,
		Badge,
		Select,
		TextField,
		FormField,
		InlineAlert,
		Spinner,
		ConfirmDialog,
		Tabs,
		SearchInput,
		EmptyState
	} from '$lib/components/ui';
	import { api } from '$lib/api/client';
	import type { DbEngine, DbMeta, DbQueryResult } from '$lib/api/types';
	import CodeEditor from '$lib/components/CodeEditor.svelte';
	import type { EditorLanguage } from '$lib/components/CodeEditor.svelte';
	import DbQueryResults from '$lib/components/DbQueryResults.svelte';

	interface Props {
		serviceId: string;
		onClose: () => void;
	}

	interface BrowserEntry {
		name: string;
		rowCount?: number;
	}

	type StudioTab = 'data' | 'schema' | 'query' | 'users';

	let { serviceId, onClose }: Props = $props();

	let dialogEl: HTMLDialogElement | undefined = $state();
	let pressedOutside = false;

	// Connection form state
	let meta = $state<DbMeta | null>(null);
	let metaLoading = $state(true);
	let metaError = $state('');

	let engine = $state<DbEngine>('postgres');
	let host = $state('');
	let port = $state(5432);
	let database = $state('');
	let username = $state('');
	let password = $state('');

	let connected = $state(false);
	let connecting = $state(false);
	let connectError = $state('');

	// Studio navigation state
	let studioTab = $state<StudioTab>('data');
	let sidebarSearch = $state('');

	// Schema browser
	let browserItems = $state<BrowserEntry[]>([]);
	let browserLoading = $state(false);
	let browserError = $state('');
	let selectedItem = $state<string | null>(null);

	// Data tab state
	let rowLimit = $state('100');
	let tableDataLoading = $state(false);
	let tableDataResult = $state<DbQueryResult | null>(null);
	let tableDataError = $state('');

	// Schema tab state
	let schemaLoading = $state(false);
	let schemaResult = $state<DbQueryResult | null>(null);
	let schemaError = $state('');
	let columnMap = $state<Record<string, string[]>>({});

	// Users tab state
	let usersLoading = $state(false);
	let usersResult = $state<DbQueryResult | null>(null);
	let usersError = $state('');

	// SQL / Query editor state
	let sql = $state('');
	let running = $state(false);
	let result = $state<DbQueryResult | null>(null);
	let queryError = $state('');
	let queryHistory = $state<string[]>([]);

	// Close confirmation
	let showCloseConfirm = $state(false);

	const ENGINE_OPTIONS: { value: DbEngine; label: string; defaultPort: number }[] = [
		{ value: 'postgres', label: 'PostgreSQL', defaultPort: 5432 },
		{ value: 'mysql', label: 'MySQL', defaultPort: 3306 },
		{ value: 'mariadb', label: 'MariaDB', defaultPort: 3306 },
		{ value: 'redis', label: 'Redis', defaultPort: 6379 },
		{ value: 'mongodb', label: 'MongoDB', defaultPort: 27017 }
	];

	const ENGINE_PLACEHOLDER: Record<DbEngine, string> = {
		postgres: 'SELECT * FROM users LIMIT 100;',
		mysql: 'SELECT * FROM users LIMIT 100;',
		mariadb: 'SELECT * FROM users LIMIT 100;',
		redis: 'KEYS *',
		mongodb: '{\n  "collection": "users",\n  "filter": {},\n  "sort": { "_id": -1 },\n  "limit": 100\n}'
	};

	const ENGINE_TONE: Record<DbEngine, 'blue' | 'yellow' | 'neutral' | 'red' | 'green'> = {
		postgres: 'blue',
		mysql: 'yellow',
		mariadb: 'neutral',
		redis: 'red',
		mongodb: 'green'
	};

	const isSqlEngine = $derived(engine === 'postgres' || engine === 'mysql' || engine === 'mariadb');
	const isRedis = $derived(engine === 'redis');
	const isMongo = $derived(engine === 'mongodb');

	const editorLanguage = $derived<EditorLanguage>(
		engine === 'postgres'
			? 'postgres'
			: engine === 'mysql'
				? 'mysql'
				: engine === 'mariadb'
					? 'mariadb'
					: engine === 'mongodb'
						? 'json'
						: 'plain'
	);

	const dbFieldLabel = $derived(isRedis ? 'DB Index (0–15)' : 'Database');
	const queryLabel = $derived(isRedis ? 'Redis Command' : isMongo ? 'MongoDB Query (JSON)' : 'SQL Query');
	const queryHint = $derived(isRedis ? 'Enter to run' : 'Cmd/Ctrl+Enter to run');
	const browserLabel = $derived(isMongo ? 'Collections' : isRedis ? 'Keys' : 'Tables');

	let filteredItems = $derived(
		sidebarSearch.trim()
			? browserItems.filter((item) =>
					item.name.toLowerCase().includes(sidebarSearch.trim().toLowerCase())
				)
			: browserItems
	);

	let userNames = $derived.by(() => {
		if (!usersResult || usersResult.rows.length === 0) return [];
		return usersResult.rows
			.map((row) => {
				const u = String(row[0] ?? '');
				const h = engine !== 'postgres' && row[1] ? `@${row[1]}` : '';
				return u + h;
			})
			.filter(Boolean);
	});

	let sqlSchema = $derived.by(() => {
		const map: Record<string, string[]> = {};
		for (const item of browserItems) {
			map[item.name] = columnMap[item.name] ?? [];
		}
		return map;
	});

	let studioTabs = $derived(
		isSqlEngine
			? [
					{ id: 'data', label: 'Data' },
					{ id: 'schema', label: 'Schema' },
					{ id: 'query', label: 'SQL Editor' },
					{ id: 'users', label: 'Users' }
				]
			: [
					{ id: 'data', label: 'Data' },
					{ id: 'query', label: 'Query Editor' }
				]
	);

	let isDockerInternalHost = $derived(
		!!host && !host.match(/^\d+\.\d+\.\d+\.\d+$/) && host !== 'localhost'
	);

	function quoteIdent(name: string): string {
		if (engine === 'postgres') return `"${name.replace(/"/g, '""')}"`;
		return `\`${name.replace(/`/g, '``')}\``;
	}

	function escapeSqlLiteral(val: string): string {
		return val.replace(/'/g, "''");
	}

	function buildSelectQuery(name: string, limitNum: string): string {
		if (isSqlEngine) return `SELECT * FROM ${quoteIdent(name)} LIMIT ${limitNum};`;
		if (isMongo) {
			return JSON.stringify(
				{ collection: name, filter: {}, sort: { _id: -1 }, limit: Number(limitNum) || 100 },
				null,
				2
			);
		}
		return `GET ${name}`;
	}

	onMount(async () => {
		if (dialogEl && !dialogEl.open) {
			dialogEl.showModal();
		}
		const res = await api.getDbMeta(serviceId);
		metaLoading = false;
		if (res.error) {
			metaError = res.error.message;
			return;
		}
		meta = res.data;
		if (meta) {
			if (meta.engine) engine = meta.engine;
			if (meta.host) host = meta.host;
			if (meta.port) port = meta.port;
			if (meta.username) username = meta.username;
			if (meta.password) password = meta.password;
			if (meta.database) database = meta.database;
		}
	});

	function onEngineChange() {
		const opt = ENGINE_OPTIONS.find((o) => o.value === engine);
		if (opt) port = opt.defaultPort;
	}

	function execServiceQuery(queryStr: string) {
		return api.runDbQuery(serviceId, {
			engine,
			host: host.trim(),
			port,
			database: database.trim(),
			username: username.trim(),
			password,
			sql: queryStr
		});
	}

	async function connect() {
		if (!host.trim()) {
			connectError = 'Host is required.';
			return;
		}
		if (isSqlEngine && !database.trim()) {
			connectError = 'Database name is required.';
			return;
		}
		if (isSqlEngine && !username.trim()) {
			connectError = 'Username is required.';
			return;
		}
		if (isMongo && !database.trim()) {
			connectError = 'Database name is required.';
			return;
		}

		connecting = true;
		connectError = '';

		const testSql = isRedis
			? 'PING'
			: isMongo
				? JSON.stringify({ $ping: true })
				: 'SELECT 1';

		const res = await execServiceQuery(testSql);
		connecting = false;
		if (res.error) {
			connectError = res.error.message;
			return;
		}
		connected = true;
		studioTab = 'data';
		sql = ENGINE_PLACEHOLDER[engine];
		void loadBrowser();
		if (isSqlEngine) void loadUsers();
	}

	async function loadBrowser() {
		browserLoading = true;
		browserError = '';
		browserItems = [];
		selectedItem = null;

		if (engine === 'postgres') {
			const res = await execServiceQuery(
				"SELECT t.table_name, COALESCE(s.n_live_tup, 0)::bigint AS row_count FROM information_schema.tables t LEFT JOIN pg_stat_user_tables s ON s.relname = t.table_name WHERE t.table_schema = 'public' AND t.table_type = 'BASE TABLE' ORDER BY t.table_name"
			);
			browserLoading = false;
			if (res.error) {
				browserError = res.error.message;
				return;
			}
			browserItems = (res.data?.rows ?? [])
				.map((row) => ({
					name: String(row[0] ?? ''),
					rowCount: row[1] !== null && row[1] !== undefined ? Number(row[1]) : undefined
				}))
				.filter((item) => !!item.name)
				.slice(0, 300);
		} else {
			const listSql =
				engine === 'mysql' || engine === 'mariadb'
					? 'SHOW TABLES'
					: engine === 'mongodb'
						? JSON.stringify({ $listCollections: true })
						: 'KEYS *';

			const res = await execServiceQuery(listSql);
			browserLoading = false;
			if (res.error) {
				browserError = res.error.message;
				return;
			}
			browserItems = (res.data?.rows ?? [])
				.map((row) => ({ name: String(row[0] ?? '') }))
				.filter((item) => !!item.name)
				.slice(0, 300);
		}

		if (browserItems.length > 0) {
			await selectObject(browserItems[0].name);
		}
	}

	async function loadUsers() {
		if (!isSqlEngine) return;
		usersLoading = true;
		usersError = '';
		const usersSql =
			engine === 'postgres'
				? "SELECT rolname AS role, rolsuper AS superuser, rolcanlogin AS can_login, rolcreatedb AS create_db, rolcreaterole AS create_role, rolconnlimit AS conn_limit, rolvaliduntil::text AS valid_until FROM pg_roles WHERE rolname NOT LIKE 'pg_%' ORDER BY rolsuper DESC, rolname"
				: 'SELECT User AS user, Host AS host, account_locked FROM mysql.user ORDER BY User, Host';

		const res = await execServiceQuery(usersSql);
		usersLoading = false;
		if (res.error) {
			usersError = res.error.message;
			usersResult = null;
			return;
		}
		usersResult = res.data;
	}

	async function selectObject(name: string) {
		selectedItem = name;
		if (studioTab !== 'data' && studioTab !== 'schema') {
			studioTab = 'data';
		}
		if (studioTab === 'schema' && isSqlEngine) {
			await Promise.all([loadTableData(name), loadTableSchema(name)]);
		} else {
			await loadTableData(name);
			if (isSqlEngine && !columnMap[name]) {
				void loadTableSchema(name);
			}
		}
	}

	async function loadTableData(name: string) {
		tableDataLoading = true;
		tableDataError = '';
		const res = await execServiceQuery(buildSelectQuery(name, rowLimit));
		tableDataLoading = false;
		if (res.error) {
			tableDataError = res.error.message;
			tableDataResult = null;
			return;
		}
		tableDataResult = res.data;
	}

	async function loadTableSchema(name: string) {
		if (!isSqlEngine) return;
		schemaLoading = true;
		schemaError = '';
		const escName = escapeSqlLiteral(name);
		const schemaSql =
			engine === 'postgres'
				? `SELECT column_name, data_type, udt_name, is_nullable, column_default FROM information_schema.columns WHERE table_schema = 'public' AND table_name = '${escName}' ORDER BY ordinal_position`
				: `SELECT column_name, data_type, column_type, is_nullable, column_default FROM information_schema.columns WHERE table_schema = '${escapeSqlLiteral(database.trim())}' AND table_name = '${escName}' ORDER BY ordinal_position`;

		const res = await execServiceQuery(schemaSql);
		schemaLoading = false;
		if (res.error) {
			schemaError = res.error.message;
			schemaResult = null;
			return;
		}
		schemaResult = res.data;
		if (res.data) {
			columnMap = {
				...columnMap,
				[name]: res.data.rows.map((r) => String(r[0] ?? '')).filter(Boolean)
			};
		}
	}

	async function runQuery() {
		if (!sql.trim() || running) return;
		const trimmed = sql.trim();
		running = true;
		queryError = '';
		result = null;

		const res = await execServiceQuery(trimmed);
		running = false;

		if (res.error) {
			queryError = res.error.message;
			return;
		}
		result = res.data;
		queryHistory = [trimmed, ...queryHistory.filter((q) => q !== trimmed)].slice(0, 10);
	}

	function openInSqlEditor(name?: string) {
		const target = name ?? selectedItem ?? browserItems[0]?.name;
		if (target) {
			sql = buildSelectQuery(target, rowLimit);
		}
		studioTab = 'query';
		void runQuery();
	}

	function applySnippet(kind: 'select' | 'count' | 'tables') {
		const target = selectedItem ?? browserItems[0]?.name ?? 'users';
		if (isMongo) {
			sql = buildSelectQuery(target, '100');
			return;
		}
		if (isRedis) {
			sql = kind === 'tables' ? 'KEYS *' : `GET ${target}`;
			return;
		}
		if (kind === 'select') {
			sql = `SELECT * FROM ${quoteIdent(target)} LIMIT 100;`;
		} else if (kind === 'count') {
			sql = `SELECT COUNT(*) AS total_rows FROM ${quoteIdent(target)};`;
		} else {
			sql =
				engine === 'postgres'
					? "SELECT table_name FROM information_schema.tables WHERE table_schema = 'public' ORDER BY table_name;"
					: 'SHOW TABLES;';
		}
	}

	function handleKeydown(e: KeyboardEvent) {
		if (isRedis && e.key === 'Enter' && !e.shiftKey) {
			e.preventDefault();
			runQuery();
			return;
		}
		if (!isRedis && (e.ctrlKey || e.metaKey) && e.key === 'Enter') {
			e.preventDefault();
			runQuery();
		}
	}

	function disconnect() {
		connected = false;
		result = null;
		queryError = '';
		connectError = '';
		browserItems = [];
		browserError = '';
		browserLoading = false;
		selectedItem = null;
		tableDataResult = null;
		tableDataError = '';
		schemaResult = null;
		schemaError = '';
		usersResult = null;
		usersError = '';
	}

	function requestClose() {
		showCloseConfirm = true;
	}

	function confirmClose() {
		dialogEl?.close();
		onClose();
	}

	function isOutsideDialog(e: PointerEvent): boolean {
		if (!dialogEl) return false;
		const r = dialogEl.getBoundingClientRect();
		return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
	}

	function onDialogPointerDown(e: PointerEvent) {
		if (showCloseConfirm) return;
		pressedOutside = isOutsideDialog(e);
	}

	function onDialogPointerUp(e: PointerEvent) {
		if (showCloseConfirm) return;
		if (pressedOutside && isOutsideDialog(e)) {
			requestClose();
		}
		pressedOutside = false;
	}

	function onTabChange(nextId: string) {
		const next = nextId as StudioTab;
		studioTab = next;
		if (next === 'schema' && selectedItem && isSqlEngine) {
			void loadTableSchema(selectedItem);
		}
	}
</script>

<dialog
	bind:this={dialogEl}
	class="studio-dialog"
	class:connected
	aria-labelledby="db-studio-title"
	oncancel={(e) => {
		e.preventDefault();
		requestClose();
	}}
	onpointerdown={onDialogPointerDown}
	onpointerup={onDialogPointerUp}
>
	<!-- Header -->
	<div class="modal-header">
		<div class="modal-title">
			<Database size={16} />
			<span id="db-studio-title">Database Studio</span>
			{#if connected}
				<Badge tone="green">Connected</Badge>
				<Badge tone={ENGINE_TONE[engine]}>{engine}</Badge>
			{/if}
		</div>
		<Button variant="ghost" size="icon" onclick={requestClose} aria-label="Close Database Studio">
			<X size={15} />
		</Button>
	</div>

	{#if metaLoading}
		<div class="state-center">
			<Spinner size={18} />
			<span>Detecting database…</span>
		</div>
	{:else if metaError}
		<div class="state-pad" role="alert">
			<InlineAlert tone="error">
				<span class="alert-row"><AlertTriangle size={16} /><span>{metaError}</span></span>
			</InlineAlert>
		</div>
	{:else if !connected}
		<div class="modal-body">
			<section class="conn-section">
				{#if isDockerInternalHost}
					<InlineAlert tone="warning">
						<span class="alert-row">
							<AlertTriangle size={13} />
							<span>
								This service has no published port. The host <code>{host}</code> is a Docker-internal name — it resolves when Shipyard runs inside Docker. To connect in local dev, publish the port in service settings first.
							</span>
						</span>
					</InlineAlert>
				{:else if meta?.detected}
					<InlineAlert tone="info">
						<span class="alert-row">
							<Info size={13} />
							<span>
								Auto-detected <strong>{meta.engine}</strong> at <code>{meta.host}:{meta.port}</code>.
								{#if meta.password}Credentials prefilled from the service — click Connect to open Database Studio.{:else}Enter credentials to connect.{/if}
							</span>
						</span>
					</InlineAlert>
				{/if}

				<div class="form-grid">
					<div class="field">
						<FormField label="Engine" for="db-engine">
							<Select
								id="db-engine"
								bind:value={() => engine, (v) => { engine = v as DbEngine; onEngineChange(); }}
								options={ENGINE_OPTIONS.map((o) => ({ value: o.value, label: o.label }))}
							/>
						</FormField>
					</div>

					<div class="field field-wide">
						<FormField label="Host" for="db-host">
							<TextField id="db-host" type="text" bind:value={host} placeholder="platform-uuid" spellcheck="false" />
						</FormField>
					</div>

					<div class="field field-narrow">
						<FormField label="Port" for="db-port">
							<TextField
								id="db-port"
								type="number"
								bind:value={() => port as unknown as string, (v) => { port = Number(v) || 0; }}
								min="1"
								max="65535"
							/>
						</FormField>
					</div>

					<div class="field {isSqlEngine || isMongo ? 'field-wide' : ''}">
						<FormField label={dbFieldLabel} for="db-database">
							<TextField
								id="db-database"
								type="text"
								bind:value={database}
								placeholder={isRedis ? '0' : 'mydb'}
								spellcheck="false"
							/>
						</FormField>
					</div>

					{#if !isRedis}
						<div class="field">
							<FormField label="Username" for="db-user">
								<TextField
									id="db-user"
									type="text"
									bind:value={username}
									placeholder={isMongo ? 'admin' : 'postgres'}
									autocomplete="off"
									spellcheck="false"
								/>
							</FormField>
						</div>
					{/if}

					<div class="field">
						<FormField label="Password{isRedis ? ' (optional)' : ''}" for="db-pass">
							<TextField id="db-pass" type="password" bind:value={password} autocomplete="new-password" />
						</FormField>
					</div>
				</div>

				{#if connectError}
					<div role="alert">
						<InlineAlert tone="error">
							<span class="alert-row"><AlertTriangle size={13} /><span>{connectError}</span></span>
						</InlineAlert>
					</div>
				{/if}

				<div class="conn-footer">
					<Button variant="primary" onclick={connect} disabled={connecting}>
						{#if connecting}
							<Spinner size={13} tone="current" />
							Connecting…
						{:else}
							<Play size={13} />
							Connect
						{/if}
					</Button>
				</div>
			</section>
		</div>
	{:else}
		<div class="modal-body">
			<!-- Connection & Studio Navigation Bar -->
			<div class="conn-bar">
				<span class="conn-detail">
					<code>{host}:{port}</code>
					<span class="sep">&middot;</span>
					<code>{database}</code>
					{#if username}
						<span class="sep">&middot;</span>
						<span>{username}</span>
					{/if}
				</span>

				<div class="conn-bar-right">
					<Tabs
						variant="pill"
						tabs={studioTabs}
						value={studioTab}
						onChange={onTabChange}
						ariaLabel="Database Studio view"
					/>
					<Button variant="ghost" size="sm" onclick={disconnect}>Disconnect</Button>
				</div>
			</div>

			<!-- Studio Split Layout -->
			<div class="browser-layout">
				<!-- Left Sidebar: Tables & Users -->
				<aside class="browser-sidebar">
					<div class="sidebar-filter">
						<SearchInput bind:value={sidebarSearch} placeholder="Filter {browserLabel.toLowerCase()}…" />
					</div>

					<div class="sidebar-scroll">
						<div class="browser-header">
							<span>{browserLabel} ({browserItems.length})</span>
							<Button variant="ghost" size="icon" onclick={loadBrowser} title="Refresh {browserLabel}" aria-label="Refresh {browserLabel}">
								<RefreshCw size={11} />
							</Button>
						</div>

						{#if browserLoading}
							<div class="browser-state"><Spinner size={14} /></div>
						{:else if browserError}
							<div class="browser-state browser-err" title={browserError}>
								<AlertTriangle size={13} />
								<span>Failed to load</span>
							</div>
						{:else if filteredItems.length === 0}
							<div class="browser-state"><span>No {browserLabel.toLowerCase()}</span></div>
						{:else}
							<div class="browser-list">
								{#each filteredItems as item (item.name)}
									<button
										type="button"
										class="browser-item"
										class:active={selectedItem === item.name && (studioTab === 'data' || studioTab === 'schema')}
										onclick={() => selectObject(item.name)}
										title={item.name}
									>
										<Table2 size={12} />
										<span class="item-name">{item.name}</span>
										{#if item.rowCount !== undefined}
											<span class="item-count">{item.rowCount}</span>
										{/if}
									</button>
								{/each}
							</div>
						{/if}

						{#if isSqlEngine}
							<div class="browser-header browser-header-users">
								<span>Database Users ({userNames.length})</span>
								<button type="button" class="users-view-btn" onclick={() => (studioTab = 'users')}>
									View
								</button>
							</div>
							{#if usersLoading}
								<div class="sidebar-note">Loading roles…</div>
							{:else if usersError}
								<button type="button" class="sidebar-note sidebar-note-btn" onclick={() => (studioTab = 'users')}>
									Restricted (click for details)
								</button>
							{:else if userNames.length === 0}
								<div class="sidebar-note">No roles returned</div>
							{:else}
								<div class="browser-list">
									{#each userNames as uName (uName)}
										<button
											type="button"
											class="browser-item"
											class:active={studioTab === 'users'}
											onclick={() => (studioTab = 'users')}
											title={uName}
										>
											<Shield size={12} />
											<span class="item-name">{uName}</span>
										</button>
									{/each}
								</div>
							{/if}
						{/if}
					</div>
				</aside>

				<!-- Right Studio Workspace -->
				<main class="browser-main">
					{#if studioTab === 'data'}
						{#if !selectedItem}
							<div class="workspace-empty">
								<EmptyState message="Select an item" sub="Click any table in the sidebar to view its row data immediately.">
									{#snippet icon()}<Table2 size={28} />{/snippet}
								</EmptyState>
							</div>
						{:else}
							<div class="workspace-subhdr">
								<div class="subhdr-title">
									<Table2 size={14} />
									<code>{selectedItem}</code>
									{#if tableDataResult}
										<Badge tone="neutral">{tableDataResult.row_count} rows</Badge>
									{/if}
								</div>
								<div class="subhdr-actions">
									{#if isSqlEngine || isMongo}
										<label class="limit-wrap">
											<span>Limit</span>
											<select
												class="limit-select"
												bind:value={rowLimit}
												onchange={() => { if (selectedItem) void loadTableData(selectedItem); }}
											>
												<option value="100">100</option>
												<option value="250">250</option>
												<option value="500">500</option>
												<option value="1000">1000</option>
											</select>
										</label>
									{/if}
									<Button variant="secondary" size="sm" onclick={() => openInSqlEditor(selectedItem!)}>
										<Terminal size={12} />
										Open in SQL Editor
									</Button>
									<Button variant="ghost" size="icon" onclick={() => { if (selectedItem) void loadTableData(selectedItem); }} title="Reload rows" aria-label="Reload rows">
										<RefreshCw size={12} />
									</Button>
								</div>
							</div>
							<div class="workspace-pad">
								<DbQueryResults
									result={tableDataResult}
									error={tableDataError}
									loading={tableDataLoading}
									filterable
									emptyHint="No rows loaded yet."
									ariaLabel="Table row data"
								/>
							</div>
						{/if}
					{:else if studioTab === 'schema'}
						{#if !selectedItem}
							<div class="workspace-empty">
								<EmptyState message="Select a table" sub="Choose a table from the sidebar to inspect its columns and data types.">
									{#snippet icon()}<Table2 size={28} />{/snippet}
								</EmptyState>
							</div>
						{:else}
							<div class="workspace-subhdr">
								<div class="subhdr-title">
									<Table2 size={14} />
									<code>{selectedItem}</code>
									<Badge tone="blue">Schema</Badge>
								</div>
								<Button variant="ghost" size="icon" onclick={() => { if (selectedItem) void loadTableSchema(selectedItem); }} title="Reload schema" aria-label="Reload schema">
									<RefreshCw size={12} />
								</Button>
							</div>
							<div class="workspace-pad">
								<DbQueryResults
									result={schemaResult}
									error={schemaError}
									loading={schemaLoading}
									emptyHint="Loading table columns…"
									ariaLabel="Table schema columns"
								/>
							</div>
						{/if}
					{:else if studioTab === 'query'}
						<div class="editor-wrap">
							<div class="editor-toolbar">
								<div class="snippet-row">
									<span class="editor-label">{queryLabel}</span>
									<Button variant="ghost" size="sm" onclick={() => applySnippet('select')}>SELECT *</Button>
									{#if isSqlEngine}
										<Button variant="ghost" size="sm" onclick={() => applySnippet('count')}>COUNT(*)</Button>
										<Button variant="ghost" size="sm" onclick={() => applySnippet('tables')}>Tables</Button>
									{/if}
								</div>
								<div class="run-row">
									{#if queryHistory.length > 0}
										<select
											class="limit-select history-select"
											aria-label="Recent queries"
											onchange={(e) => {
												const v = e.currentTarget.value;
												if (v) sql = v;
												e.currentTarget.value = '';
											}}
										>
											<option value="">Recent ({queryHistory.length})</option>
											{#each queryHistory as h}
												<option value={h}>{h.replace(/\s+/g, ' ').slice(0, 56)}</option>
											{/each}
										</select>
									{/if}
									<span class="editor-hint">{queryHint}</span>
									<Button variant="primary" size="sm" onclick={runQuery} disabled={running || !sql.trim()}>
										{#if running}
											<Spinner size={12} tone="current" />
											Running…
										{:else}
											<Play size={12} />
											Run Query
										{/if}
									</Button>
								</div>
							</div>

							{#if isRedis}
								<textarea
									class="sql-editor redis-editor"
									bind:value={sql}
									onkeydown={handleKeydown}
									placeholder={ENGINE_PLACEHOLDER[engine]}
									spellcheck="false"
									autocomplete="off"
								></textarea>
							{:else}
								<div class="cm-wrap">
									<CodeEditor
										value={sql}
										onChange={(val) => { sql = val; }}
										onRun={runQuery}
										language={editorLanguage}
										schema={sqlSchema}
										height="200px"
									/>
								</div>
							{/if}
						</div>

						<div class="workspace-pad">
							<DbQueryResults
								{result}
								error={queryError}
								loading={running}
								filterable
								emptyHint="Run a query to inspect results."
								ariaLabel="Query execution results"
							/>
						</div>
					{:else if studioTab === 'users'}
						<div class="workspace-subhdr">
							<div class="subhdr-title">
								<Users size={14} />
								<span>Database Users &amp; Roles</span>
							</div>
							<Button variant="ghost" size="sm" onclick={loadUsers}>
								<RefreshCw size={12} />
								Refresh
							</Button>
						</div>
						<div class="workspace-pad">
							{#if usersError}
								<InlineAlert tone="warning">
									Could not list database users with current credentials: {usersError}
								</InlineAlert>
							{:else}
								<DbQueryResults
									result={usersResult}
									loading={usersLoading}
									filterable
									emptyHint="No database roles returned."
									ariaLabel="Database users and roles"
								/>
							{/if}
						</div>
					{/if}
				</main>
			</div>
		</div>
	{/if}

	<!-- Confirm close inside dialog so it sits in the top layer -->
	<ConfirmDialog
		bind:open={showCloseConfirm}
		title="Close Database Studio?"
		message="Your connection and any unsaved query editor state will be closed."
		confirmLabel="Close"
		onConfirm={confirmClose}
	/>
</dialog>

<style>
	dialog.studio-dialog {
		margin: auto;
		padding: 0;
		width: min(600px, calc(100vw - 32px));
		max-width: calc(100vw - 32px);
		max-height: calc(100vh - 36px);
		max-height: calc(100dvh - 36px);
		background: var(--bg-surface);
		color: var(--text-primary);
		border: 1px solid var(--border);
		border-radius: var(--radius-xl);
		box-shadow: var(--shadow-lg);
		overflow: hidden;
		transition: width var(--transition-base), height var(--transition-base);
	}

	dialog.studio-dialog[open] {
		display: flex;
		flex-direction: column;
	}

	dialog.studio-dialog.connected {
		width: min(1280px, calc(100vw - 32px));
		height: min(820px, calc(100vh - 36px));
		height: min(820px, calc(100dvh - 36px));
	}

	dialog.studio-dialog:modal {
		overscroll-behavior: contain;
	}

	dialog.studio-dialog::backdrop {
		overflow: hidden;
		overscroll-behavior: contain;
		background: rgba(13, 17, 24, 0.54);
		backdrop-filter: blur(4px);
		-webkit-backdrop-filter: blur(4px);
	}

	.modal-header {
		display: flex;
		align-items: center;
		justify-content: space-between;
		padding: 10px 18px;
		border-bottom: 1px solid var(--border);
		flex-shrink: 0;
	}

	.modal-title {
		display: flex;
		align-items: center;
		gap: 8px;
		font-size: 14px;
		font-weight: 600;
		color: var(--text-primary);
	}

	.modal-body {
		flex: 1;
		display: flex;
		flex-direction: column;
		overflow: hidden;
		min-height: 0;
	}

	.state-center {
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		gap: 10px;
		height: 220px;
		color: var(--text-muted);
		font-size: 13px;
	}
	.state-pad { padding: 20px; }

	.alert-row { display: flex; align-items: flex-start; gap: 8px; }
	.alert-row :global(svg) { flex-shrink: 0; margin-top: 2px; }
	.alert-row code { font-family: var(--font-mono); font-size: 12px; }

	/* Connection form */
	.conn-section {
		flex: 1;
		padding: 20px;
		display: flex;
		flex-direction: column;
		gap: 16px;
		overflow-y: auto;
	}

	.form-grid {
		display: grid;
		grid-template-columns: 1fr 1fr 90px;
		gap: 12px;
	}

	.field { min-width: 0; }
	.field-wide { grid-column: span 2; }
	.field-narrow { grid-column: span 1; }
	.conn-footer { display: flex; justify-content: flex-end; }

	/* Connected studio bar */
	.conn-bar {
		display: flex;
		align-items: center;
		justify-content: space-between;
		padding: 8px 16px;
		background: var(--bg-elevated);
		border-bottom: 1px solid var(--border);
		font-size: 12px;
		flex-shrink: 0;
		gap: 10px;
		flex-wrap: wrap;
	}

	.conn-detail {
		display: flex;
		align-items: center;
		gap: 6px;
		color: var(--text-muted);
		min-width: 0;
		flex-wrap: wrap;
	}
	.conn-detail code { font-family: var(--font-mono); color: var(--text-primary); }
	.sep { color: var(--border-hover); }
	.conn-bar-right { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }

	/* Split Studio Layout */
	.browser-layout {
		flex: 1;
		display: flex;
		overflow: hidden;
		min-height: 0;
	}

	.browser-sidebar {
		width: 248px;
		flex-shrink: 0;
		border-right: 1px solid var(--border);
		display: flex;
		flex-direction: column;
		overflow: hidden;
		background: var(--bg-elevated);
	}

	.sidebar-filter {
		padding: 8px;
		border-bottom: 1px solid var(--border);
	}

	.sidebar-scroll {
		flex: 1;
		overflow-y: auto;
	}

	.browser-header {
		display: flex;
		align-items: center;
		justify-content: space-between;
		padding: 6px 8px 6px 12px;
		border-bottom: 1px solid var(--border);
		font-size: 10.5px;
		font-weight: 700;
		text-transform: uppercase;
		letter-spacing: 0.04em;
		color: var(--text-dim);
		background: var(--md-sys-color-surface-container-low, var(--bg-elevated));
	}

	.browser-header-users {
		margin-top: 6px;
		border-top: 1px solid var(--border);
	}

	.users-view-btn {
		background: none;
		border: none;
		padding: 2px 4px;
		font-size: 10.5px;
		font-weight: 600;
		color: var(--accent);
		cursor: pointer;
		text-transform: none;
		letter-spacing: normal;
	}
	.users-view-btn:hover { text-decoration: underline; }

	.browser-state {
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		gap: 6px;
		padding: 18px 12px;
		color: var(--text-muted);
		font-size: 12px;
		text-align: center;
	}
	.browser-state.browser-err { color: var(--accent-red); }

	.sidebar-note {
		padding: 10px 12px;
		font-size: 11.5px;
		color: var(--text-dim);
	}
	.sidebar-note-btn {
		display: block;
		width: 100%;
		text-align: left;
		background: none;
		border: none;
		cursor: pointer;
		color: var(--accent-yellow);
	}
	.sidebar-note-btn:hover { text-decoration: underline; }

	.browser-list {
		padding: 4px 6px;
		display: flex;
		flex-direction: column;
		gap: 2px;
	}

	.browser-item {
		display: flex;
		align-items: center;
		gap: 7px;
		width: 100%;
		padding: 6px 8px;
		border-radius: var(--radius-sm);
		font-size: 12px;
		font-family: var(--font-mono);
		color: var(--text-primary);
		background: transparent;
		border: none;
		text-align: left;
		cursor: pointer;
		transition: background var(--transition-fast);
	}
	.browser-item:hover { background: var(--bg-hover); }
	.browser-item.active {
		background: var(--accent-muted);
		color: var(--accent);
	}

	.item-name {
		flex: 1;
		min-width: 0;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.item-count {
		font-size: 11px;
		color: var(--text-dim);
		font-variant-numeric: tabular-nums;
	}

	/* Main Workspace */
	.browser-main {
		flex: 1;
		display: flex;
		flex-direction: column;
		overflow: hidden;
		min-width: 0;
		background: var(--bg-base);
	}

	.workspace-empty {
		flex: 1;
		display: flex;
		align-items: center;
		justify-content: center;
		padding: 24px;
	}

	.workspace-subhdr {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 10px;
		flex-wrap: wrap;
		padding: 10px 14px;
		background: var(--bg-surface);
		border-bottom: 1px solid var(--border);
		flex-shrink: 0;
	}

	.subhdr-title,
	.subhdr-actions {
		display: flex;
		align-items: center;
		gap: 8px;
		flex-wrap: wrap;
	}

	.subhdr-title code {
		font-family: var(--font-mono);
		font-size: 13px;
		font-weight: 600;
		color: var(--text-primary);
	}

	.limit-wrap {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		font-size: 11.5px;
		color: var(--text-muted);
	}

	.limit-select {
		height: 28px;
		padding: 0 8px;
		border-radius: var(--radius-sm);
		border: 1px solid var(--border);
		background: var(--bg-elevated);
		color: var(--text-primary);
		font-size: 12px;
	}

	.history-select {
		max-width: 190px;
	}

	.workspace-pad {
		flex: 1;
		min-height: 0;
		padding: 12px 14px;
		display: flex;
		flex-direction: column;
	}

	/* SQL Editor */
	.editor-wrap {
		display: flex;
		flex-direction: column;
		border-bottom: 1px solid var(--border);
		background: var(--bg-surface);
		flex-shrink: 0;
	}

	.editor-toolbar {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 8px;
		flex-wrap: wrap;
		padding: 8px 14px;
		background: var(--bg-elevated);
		border-bottom: 1px solid var(--border);
	}

	.snippet-row,
	.run-row {
		display: flex;
		align-items: center;
		gap: 6px;
		flex-wrap: wrap;
	}

	.editor-label {
		font-size: 11.5px;
		font-weight: 600;
		color: var(--text-secondary);
		margin-right: 4px;
	}

	.editor-hint {
		font-size: 11px;
		color: var(--text-dim);
	}

	.cm-wrap {
		padding: 10px 14px;
	}

	.sql-editor {
		width: 100%;
		padding: 12px 14px;
		background: var(--bg-base);
		border: none;
		outline: none;
		font-family: var(--font-mono);
		font-size: 13px;
		color: var(--text-primary);
		line-height: 1.6;
		box-sizing: border-box;
	}

	.redis-editor {
		min-height: 48px;
		max-height: 48px;
		resize: none;
		font-size: 14px;
	}

	@media (max-width: 760px) {
		.form-grid { grid-template-columns: 1fr; }
		.field-wide, .field-narrow { grid-column: span 1; }
		.browser-layout { flex-direction: column; }
		.browser-sidebar {
			width: 100%;
			max-height: 170px;
			border-right: none;
			border-bottom: 1px solid var(--border);
		}
	}
	@media (max-width: 639px) {
		dialog.studio-dialog,
		dialog.studio-dialog.connected {
			width: 100vw;
			max-width: 100vw;
			height: 100dvh;
			max-height: 100dvh;
			margin: 0;
			border-radius: 0;
			border: none;
		}
		.modal-header { padding: 10px 12px; }
		.conn-bar,
		.workspace-subhdr,
		.editor-toolbar { padding: 8px 12px; }
		.workspace-pad,
		.cm-wrap { padding: 10px 12px; }
		.history-select { max-width: 100%; }
	}
</style>
