<script lang="ts">
	import { onMount } from 'svelte';
	import { api } from '$lib/api/client';
	import { authStore } from '$lib/stores/auth.store';
	import LogViewerOverlay, { type ParsedLine } from '$lib/components/LogViewerOverlay.svelte';
	import CodeEditor from '$lib/components/CodeEditor.svelte';
	import {
		FileText,
		RefreshCw,
		ScrollText,
		Globe,
		FolderOpen,
		Container,
		Copy,
		Check,
		RotateCcw,
		Save,
		ChevronLeft,
		Lock,
		Layers
	} from '@lucide/svelte';
	import {
		Badge,
		Button,
		Card,
		EmptyState,
		InlineAlert,
		PageHeader,
		SearchInput,
		Skeleton,
		Spinner,
		StatusDot
	} from '$lib/components/ui';

	interface NginxConfEntry {
		name: string;
	}
	interface NginxConfList {
		dir: string;
		files: NginxConfEntry[];
		error?: string;
	}
	interface NginxConfFile {
		name: string;
		content?: string;
		exists: boolean;
		error?: string;
	}

	let confList = $state<NginxConfList | null>(null);
	let loading = $state(true);
	let listError = $state('');
	let selected = $state<string | null>(null);
	let fileContent = $state<NginxConfFile | null>(null);
	let editorContent = $state('');
	let loadingFile = $state(false);
	let saving = $state(false);
	let fileError = $state('');
	let successMsg = $state('');
	let copied = $state(false);
	let search = $state('');
	let showLogs = $state(false);
	let mobilePane = $state<'list' | 'editor'>('list');

	const canManage = $derived(
		$authStore.user?.is_superadmin === true ||
			($authStore.user?.staff_permissions ?? []).includes('shipyard:admin:infra:static:manage')
	);

	let hasChanges = $derived(
		fileContent?.content !== undefined && editorContent !== fileContent.content
	);

	let filteredFiles = $derived(
		(confList?.files ?? []).filter(
			(f) => !search.trim() || f.name.toLowerCase().includes(search.trim().toLowerCase())
		)
	);

	function isSystemConf(name: string): boolean {
		const lower = name.toLowerCase();
		return lower === 'default.conf' || lower.startsWith('00-') || lower.includes('error');
	}

	let parsedVhost = $derived.by(() => {
		if (!editorContent) return { domains: [] as string[], root: '' };
		const domains = new Set<string>();
		const serverNameMatches = editorContent.matchAll(/^\s*server_name\s+([^;]+);/gm);
		for (const m of serverNameMatches) {
			for (const token of m[1].trim().split(/\s+/)) {
				if (token && token !== '_' && token !== '""') {
					domains.add(token);
				}
			}
		}
		const rootMatch = editorContent.match(/^\s*root\s+([^;]+);/m);
		return {
			domains: [...domains],
			root: rootMatch?.[1]?.trim() ?? ''
		};
	});

	let lineCount = $derived(editorContent ? editorContent.split('\n').length : 0);
	let byteSize = $derived.by(() => {
		if (!editorContent) return '0 B';
		const bytes = new Blob([editorContent]).size;
		if (bytes < 1024) return `${bytes} B`;
		return `${(bytes / 1024).toFixed(1)} KB`;
	});

	async function loadList(autoSelect = false) {
		loading = true;
		listError = '';
		const res = await api.get<NginxConfList>('/admin/nginx-static/confs');
		if (res.data) {
			confList = res.data;
			if (res.data.error) listError = res.data.error;
			if (autoSelect && !selected && res.data.files.length > 0) {
				const isDesktop =
					typeof window === 'undefined' || window.matchMedia('(min-width: 821px)').matches;
				if (isDesktop) {
					void openFile(res.data.files[0].name, false);
				}
			}
		} else {
			listError = res.error?.message ?? 'Failed to load static Nginx configs';
		}
		loading = false;
	}

	async function openFile(name: string, switchMobile = true) {
		selected = name;
		if (switchMobile) mobilePane = 'editor';
		fileContent = null;
		editorContent = '';
		loadingFile = true;
		fileError = '';
		successMsg = '';
		const res = await api.get<NginxConfFile>(
			`/admin/nginx-static/confs/${encodeURIComponent(name)}`
		);
		if (res.data) {
			fileContent = res.data;
			editorContent = res.data.content ?? '';
			if (res.data.error) fileError = res.data.error;
		} else {
			fileError = res.error?.message ?? 'Failed to read configuration file';
		}
		loadingFile = false;
	}

	function revertFile() {
		if (fileContent?.content !== undefined) {
			editorContent = fileContent.content;
			fileError = '';
		}
	}

	async function saveFile() {
		if (!canManage || !selected || saving || !hasChanges) return;
		saving = true;
		fileError = '';
		successMsg = '';
		const res = await api.put<NginxConfFile>(
			`/admin/nginx-static/confs/${encodeURIComponent(selected)}`,
			{ content: editorContent }
		);
		if (res.data) {
			fileContent = res.data;
			editorContent = res.data.content ?? '';
			successMsg = 'Nginx configuration saved and container reloaded.';
			setTimeout(() => {
				successMsg = '';
			}, 3500);
		} else {
			fileError = res.error?.message ?? 'Failed to save configuration';
		}
		saving = false;
	}

	async function copyContent() {
		if (!editorContent) return;
		try {
			await navigator.clipboard.writeText(editorContent);
			copied = true;
			setTimeout(() => (copied = false), 2000);
		} catch {
			// clipboard unavailable
		}
	}

	function handleKeydown(e: KeyboardEvent) {
		if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 's') {
			if (selected && canManage && hasChanges && !saving) {
				e.preventDefault();
				void saveFile();
			}
		}
	}

	function normalizeNginxLevel(raw: string): ParsedLine['level'] {
		const l = raw.toLowerCase();
		if (l === 'error' || l === 'err' || l === 'emerg' || l === 'crit' || l === 'alert') {
			return 'error';
		}
		if (l === 'warn' || l === 'warning' || l === 'notice') return 'warn';
		if (l === 'debug') return 'debug';
		return 'info';
	}

	function parseNginxLine(raw: string): ParsedLine {
		const errMatch = raw.match(/^(\d{4}\/\d{2}\/\d{2} \d{2}:\d{2}:\d{2}) \[(\w+)\] (.*)$/);
		if (errMatch) {
			return {
				ts: errMatch[1].replace(/\//g, '-').replace(' ', 'T') + 'Z',
				level: normalizeNginxLevel(errMatch[2]),
				content: errMatch[3]
			};
		}

		const accessMatch = raw.match(
			/^([\d.]+|[a-fA-F\d:]+) - - \[(.*?)\] "([^"]*)" (\d{3})\b(.*)$/
		);
		if (accessMatch) {
			const status = Number(accessMatch[4]);
			const level: ParsedLine['level'] =
				status >= 500 ? 'error' : status >= 400 ? 'warn' : 'info';
			return {
				ts: accessMatch[2],
				level,
				content: `${accessMatch[1]} "${accessMatch[3]}" → ${status}${accessMatch[5]}`
			};
		}

		return { level: 'info', content: raw };
	}

	onMount(() => loadList(true));
</script>

<svelte:window onkeydown={handleKeydown} />

<div class="st-page">
	<PageHeader
		eyebrow="Infrastructure"
		title="Static Sites & Nginx"
		subtitle="Inspect, edit, and hot-reload virtual host configurations inside shipyard-nginx-static."
	>
		{#snippet actions()}
			{#if confList}
				<Badge tone="neutral">{confList.files.length} config{confList.files.length === 1 ? '' : 's'}</Badge>
			{/if}
			{#if !canManage}
				<Badge tone="neutral"><Lock size={11} /> Read-only</Badge>
			{/if}
			<Button type="button" variant="secondary" size="sm" onclick={() => (showLogs = true)}>
				<ScrollText size={14} />
				Live Nginx Logs
			</Button>
			<Button
				type="button"
				variant="secondary"
				size="sm"
				onclick={() => loadList(false)}
				disabled={loading}
			>
				{#if loading}
					<Spinner size={13} tone="current" />
				{:else}
					<RefreshCw size={14} />
				{/if}
				Refresh
			</Button>
		{/snippet}
	</PageHeader>

	<!-- Summary / VHost Metadata Strip -->
	<div class="st-kpi-grid" aria-label="Static Nginx runtime overview">
		<div class="st-kpi">
			<div class="st-kpi-head">
				<span class="st-kpi-icon st-kpi-icon--blue"><Container size={15} /></span>
				<span class="st-kpi-label">Runtime Container</span>
				<StatusDot status={loading ? 'pending' : listError ? 'failed' : 'running'} />
			</div>
			<div class="st-kpi-val mono">shipyard-nginx-static</div>
			<div class="st-kpi-sub">{listError ? 'Unreachable' : 'Hot reload on save enabled'}</div>
		</div>

		<div class="st-kpi">
			<div class="st-kpi-head">
				<span class="st-kpi-icon st-kpi-icon--purple"><FolderOpen size={15} /></span>
				<span class="st-kpi-label">Config Directory</span>
			</div>
			<div class="st-kpi-val mono">{confList?.dir ?? '/etc/nginx/conf.d'}</div>
			<div class="st-kpi-sub">Virtual host drop-in location</div>
		</div>

		<div class="st-kpi">
			<div class="st-kpi-head">
				<span class="st-kpi-icon st-kpi-icon--green"><Layers size={15} /></span>
				<span class="st-kpi-label">Virtual Hosts</span>
			</div>
			<div class="st-kpi-val">
				{filteredFiles.length} shown
				{#if confList && search.trim()}
					<span class="st-kpi-muted">/ {confList.files.length} total</span>
				{/if}
			</div>
			<div class="st-kpi-sub">Active .conf definitions loaded</div>
		</div>

		<div class="st-kpi">
			<div class="st-kpi-head">
				<span class="st-kpi-icon st-kpi-icon--yellow"><Globe size={15} /></span>
				<span class="st-kpi-label">Selected VHost Domains</span>
			</div>
			<div class="st-kpi-domains">
				{#if !selected}
					<span class="st-kpi-muted">No file selected</span>
				{:else if parsedVhost.domains.length > 0}
					{#each parsedVhost.domains.slice(0, 2) as d (d)}
						<Badge tone="blue">{d}</Badge>
					{/each}
					{#if parsedVhost.domains.length > 2}
						<Badge tone="neutral">+{parsedVhost.domains.length - 2}</Badge>
					{/if}
				{:else}
					<Badge tone="neutral">Catch-all / System</Badge>
				{/if}
			</div>
			<div class="st-kpi-sub mono">
				{parsedVhost.root || (selected ? 'Default server block' : 'Pick a .conf file to inspect')}
			</div>
		</div>
	</div>

	{#if loading}
		<Skeleton variant="card" height="520px" />
	{:else if listError}
		<div role="alert">
			<InlineAlert tone="error">
				<div class="st-err-row">
					<span>{listError}</span>
					<Button variant="ghost" size="sm" onclick={() => loadList(true)}>
						<RefreshCw size={13} /> Retry
					</Button>
				</div>
			</InlineAlert>
		</div>
	{:else}
		<Card padding="0">
			<div class="st-shell" class:st-shell--editor={mobilePane === 'editor'}>
				<!-- Left: Virtual Host Explorer -->
				<aside class="st-list" aria-label="Nginx virtual host config files">
					<div class="st-list-hdr">
						<span class="st-list-title">Virtual Hosts</span>
						<Badge tone="neutral">{filteredFiles.length}</Badge>
					</div>
					<search class="st-search" aria-label="Filter Nginx config files">
						<SearchInput bind:value={search} placeholder="Filter .conf files…" />
					</search>
					<div class="st-list-body">
						{#if filteredFiles.length === 0}
							<EmptyState
								message="No matching configs"
								sub={search.trim() ? 'Try a different filter.' : 'No .conf files exist yet.'}
							/>
						{:else}
							{#each filteredFiles as f (f.name)}
								{@const active = selected === f.name}
								{@const isSys = isSystemConf(f.name)}
								<button
									type="button"
									class="st-item"
									class:st-item--active={active}
									onclick={() => openFile(f.name)}
								>
									<span class="st-item-icon" class:st-item-icon--sys={isSys}>
										{#if isSys}<FileText size={13} />{:else}<Globe size={13} />{/if}
									</span>
									<span class="st-item-meta">
										<span class="st-item-name mono" title={f.name}>{f.name}</span>
										<span class="st-item-kind">{isSys ? 'System config' : 'Static site vhost'}</span>
									</span>
									{#if active && hasChanges}
										<span class="st-dirty-dot" title="Unsaved changes"></span>
									{/if}
								</button>
							{/each}
						{/if}
					</div>
				</aside>

				<!-- Right: Editor Studio -->
				<section class="st-editor">
					{#if !selected}
						<div class="st-placeholder">
							<EmptyState
								message="Select a virtual host config"
								sub="Pick a .conf file from the left panel to inspect domains, root path, and directives."
							>
								{#snippet icon()}<Globe size={26} />{/snippet}
							</EmptyState>
						</div>
					{:else if loadingFile}
						<div class="st-placeholder">
							<Spinner size={22} />
						</div>
					{:else if fileContent}
						<div class="st-editor-hdr">
							<div class="st-editor-left">
								<button
									type="button"
									class="st-back-btn"
									onclick={() => (mobilePane = 'list')}
									aria-label="Back to config list"
								>
									<ChevronLeft size={15} /> Files
								</button>
								<span class="st-file-path mono" title="{confList?.dir ?? '/etc/nginx/conf.d'}/{fileContent.name}">
									{confList?.dir ?? '/etc/nginx/conf.d'}/{fileContent.name}
								</span>
								<Badge tone="neutral">{lineCount} lines · {byteSize}</Badge>
								{#if hasChanges}
									<Badge tone="yellow">Unsaved changes</Badge>
								{/if}
							</div>

							<div class="st-editor-actions">
								<Button
									type="button"
									variant="ghost"
									size="sm"
									onclick={() => openFile(selected!, false)}
								>
									<RefreshCw size={13} /> Reload File
								</Button>
								{#if fileContent.content !== undefined}
									<Button type="button" variant="secondary" size="sm" onclick={copyContent}>
										{#if copied}<Check size={13} /> Copied{:else}<Copy size={13} /> Copy{/if}
									</Button>
									{#if canManage}
										<Button
											type="button"
											variant="ghost"
											size="sm"
											disabled={!hasChanges || saving}
											onclick={revertFile}
										>
											<RotateCcw size={13} /> Revert
										</Button>
										<Button
											type="button"
											variant="primary"
											size="sm"
											onclick={saveFile}
											disabled={saving || !hasChanges}
										>
											{#if saving}
												<Spinner size={13} tone="current" /> Saving…
											{:else}
												<Save size={13} /> Save &amp; Reload Nginx
											{/if}
										</Button>
									{/if}
								{/if}
							</div>
						</div>

						{#if parsedVhost.domains.length > 0 || parsedVhost.root}
							<div class="st-directive-bar">
								{#if parsedVhost.domains.length > 0}
									<div class="st-directive-group">
										<span class="st-dir-label">server_name:</span>
										{#each parsedVhost.domains as d (d)}
											<Badge tone="blue">{d}</Badge>
										{/each}
									</div>
								{/if}
								{#if parsedVhost.root}
									<div class="st-directive-group">
										<span class="st-dir-label">root:</span>
										<code class="st-dir-code">{parsedVhost.root}</code>
									</div>
								{/if}
							</div>
						{/if}

						{#if fileError}
							<div role="alert" class="st-alert">
								<InlineAlert tone="error">{fileError}</InlineAlert>
							</div>
						{/if}
						{#if successMsg}
							<div role="status" class="st-alert">
								<InlineAlert tone="success">{successMsg}</InlineAlert>
							</div>
						{/if}

						<div class="st-editor-body">
							{#if fileContent.content !== undefined}
								<CodeEditor
									value={editorContent}
									onChange={(v) => {
										editorContent = v;
									}}
									onRun={saveFile}
									language="nginx"
									readonly={!canManage}
									height="520px"
								/>
							{:else}
								<div class="st-placeholder">
									<EmptyState message="File is empty or could not be read." />
								</div>
							{/if}
						</div>

						<div class="st-studio-foot">
							<span>
								Saving writes to <code class="mono">{confList?.dir ?? '/etc/nginx/conf.d'}/{fileContent.name}</code> and runs <code class="mono">nginx -s reload</code> inside <code class="mono">shipyard-nginx-static</code>.
							</span>
							{#if canManage}
								<span class="mono">⌘/Ctrl + S or ⌘/Ctrl + Enter to save</span>
							{/if}
						</div>
					{/if}
				</section>
			</div>
		</Card>
	{/if}
</div>

<LogViewerOverlay
	open={showLogs}
	title="Nginx Static Site Logs"
	subtitle="Live stream from shipyard-nginx-static container"
	streamUrl="/api/admin/nginx-static/logs/stream"
	parseLine={parseNginxLine}
	onClose={() => (showLogs = false)}
	fetchFn={async () => []}
/>

<style>
	.st-page {
		width: 100%;
		min-width: 0;
		display: flex;
		flex-direction: column;
		gap: 18px;
	}

	.st-err-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		width: 100%;
	}

	/* KPI Strip */
	.st-kpi-grid {
		display: grid;
		grid-template-columns: repeat(4, minmax(0, 1fr));
		gap: 12px;
	}
	.st-kpi {
		display: flex;
		flex-direction: column;
		gap: 6px;
		padding: 14px 16px;
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
		box-shadow: var(--shadow-sm);
		min-width: 0;
	}
	.st-kpi-head {
		display: flex;
		align-items: center;
		gap: 8px;
		min-width: 0;
	}
	.st-kpi-icon {
		width: 26px;
		height: 26px;
		border-radius: var(--radius-sm);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
	}
	.st-kpi-icon--blue {
		background: var(--accent-blue-muted);
		color: var(--accent-blue-text);
	}
	.st-kpi-icon--purple {
		background: var(--accent-purple-muted);
		color: var(--accent-purple-text);
	}
	.st-kpi-icon--green {
		background: var(--accent-green-muted);
		color: var(--accent-green-text);
	}
	.st-kpi-icon--yellow {
		background: var(--accent-yellow-muted);
		color: var(--accent-yellow-text);
	}
	.st-kpi-label {
		font-size: 11.5px;
		font-weight: 700;
		color: var(--text-muted);
		flex: 1;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.st-kpi-val {
		font-size: 13.5px;
		font-weight: 600;
		color: var(--text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.st-kpi-muted {
		font-size: 12px;
		font-weight: 500;
		color: var(--text-dim);
	}
	.st-kpi-domains {
		display: flex;
		align-items: center;
		gap: 5px;
		flex-wrap: wrap;
		min-height: 22px;
	}
	.st-kpi-sub {
		font-size: 11.5px;
		color: var(--text-dim);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	/* Master-Detail Studio */
	.st-shell {
		display: grid;
		grid-template-columns: 300px minmax(0, 1fr);
		min-height: 580px;
		width: 100%;
	}

	.st-list {
		border-right: 1px solid var(--border);
		background: var(--md-sys-color-surface-container-low);
		display: flex;
		flex-direction: column;
		min-width: 0;
	}
	.st-list-hdr {
		display: flex;
		align-items: center;
		justify-content: space-between;
		padding: 12px 14px;
		border-bottom: 1px solid var(--border);
	}
	.st-list-title {
		font-size: 12px;
		font-weight: 700;
		text-transform: uppercase;
		letter-spacing: 0.04em;
		color: var(--text-muted);
	}
	.st-search {
		display: block;
		padding: 10px;
		border-bottom: 1px solid var(--border);
	}
	.st-list-body {
		flex: 1;
		overflow-y: auto;
		padding: 6px;
		display: flex;
		flex-direction: column;
		gap: 2px;
		max-height: 580px;
	}
	.st-item {
		display: flex;
		align-items: center;
		gap: 10px;
		width: 100%;
		padding: 9px 10px;
		border: none;
		border-radius: var(--radius-md);
		background: transparent;
		text-align: left;
		cursor: pointer;
		transition: background var(--transition-fast), color var(--transition-fast);
	}
	.st-item:hover {
		background: var(--md-sys-color-surface-container-high);
	}
	.st-item--active {
		background: var(--md-sys-color-secondary-container);
		color: var(--md-sys-color-on-secondary-container);
	}
	.st-item-icon {
		width: 28px;
		height: 28px;
		border-radius: var(--radius-sm);
		background: var(--accent-green-muted);
		color: var(--accent-green-text);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
	}
	.st-item-icon--sys {
		background: var(--accent-blue-muted);
		color: var(--accent-blue-text);
	}
	.st-item-meta {
		display: flex;
		flex-direction: column;
		min-width: 0;
		flex: 1;
	}
	.st-item-name {
		font-size: 12px;
		font-weight: 600;
		color: var(--text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.st-item-kind {
		font-size: 11px;
		color: var(--text-muted);
	}
	.st-dirty-dot {
		width: 8px;
		height: 8px;
		border-radius: 50%;
		background: var(--accent-yellow);
		flex-shrink: 0;
	}

	/* Editor Pane */
	.st-editor {
		display: flex;
		flex-direction: column;
		min-width: 0;
	}
	.st-editor-hdr {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 10px;
		padding: 12px 16px;
		border-bottom: 1px solid var(--border);
		background: var(--md-sys-color-surface-container-low);
		flex-wrap: wrap;
	}
	.st-editor-left {
		display: flex;
		align-items: center;
		gap: 8px;
		flex-wrap: wrap;
		min-width: 0;
		flex: 1;
	}
	.st-back-btn {
		display: none;
		align-items: center;
		gap: 4px;
		padding: 4px 10px;
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--bg-surface);
		color: var(--text-primary);
		font-size: 12px;
		font-weight: 600;
		font-family: var(--font-sans);
		cursor: pointer;
	}
	.st-file-path {
		font-size: 12px;
		font-weight: 600;
		color: var(--text-primary);
		overflow-wrap: anywhere;
	}
	.st-editor-actions {
		display: flex;
		align-items: center;
		gap: 6px;
		flex-wrap: wrap;
		flex-shrink: 0;
	}
	.st-directive-bar {
		display: flex;
		align-items: center;
		gap: 14px;
		padding: 8px 16px;
		border-bottom: 1px solid var(--border);
		background: var(--bg-surface);
		flex-wrap: wrap;
	}
	.st-directive-group {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		flex-wrap: wrap;
	}
	.st-dir-label {
		font-size: 11px;
		font-weight: 700;
		color: var(--text-dim);
		font-family: var(--font-mono);
	}
	.st-dir-code {
		font-size: 11.5px;
		font-family: var(--font-mono);
		color: var(--text-secondary);
		background: var(--md-sys-color-surface-container);
		padding: 2px 7px;
		border-radius: var(--radius-xs);
	}
	.st-alert {
		padding: 12px 16px 0;
	}
	.st-editor-body {
		padding: 12px;
		flex: 1;
	}
	.st-placeholder {
		display: flex;
		align-items: center;
		justify-content: center;
		flex: 1;
		padding: 56px 24px;
	}
	.st-studio-foot {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		padding: 10px 16px;
		border-top: 1px solid var(--border);
		background: var(--md-sys-color-surface-container-low);
		font-size: 11.5px;
		color: var(--text-dim);
		flex-wrap: wrap;
	}

	.mono {
		font-family: var(--font-mono);
	}

	@media (max-width: 1140px) {
		.st-kpi-grid {
			grid-template-columns: repeat(2, minmax(0, 1fr));
		}
	}
	@media (max-width: 820px) {
		.st-shell {
			grid-template-columns: minmax(0, 1fr);
		}
		.st-list {
			border-right: none;
		}
		.st-back-btn {
			display: inline-flex;
		}
		.st-shell:not(.st-shell--editor) .st-editor {
			display: none;
		}
		.st-shell.st-shell--editor .st-list {
			display: none;
		}
	}
	@media (max-width: 640px) {
		.st-kpi-grid {
			grid-template-columns: minmax(0, 1fr);
		}
	}
</style>
