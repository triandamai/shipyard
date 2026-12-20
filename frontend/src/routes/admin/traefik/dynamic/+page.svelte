<script lang="ts">
	import { onMount } from 'svelte';
	import { api } from '$lib/api/client';
	import {
		FileText,
		RefreshCw,
		Copy,
		Check,
		RotateCcw,
		Save,
		ChevronLeft,
		Lock
	} from '@lucide/svelte';
	import {
		Badge,
		Button,
		Card,
		EmptyState,
		InlineAlert,
		SearchInput,
		Skeleton,
		Spinner
	} from '$lib/components/ui';
	import CodeEditor from '$lib/components/CodeEditor.svelte';
	import { authStore } from '$lib/stores/auth.store';

	interface TraefikFileResponse {
		content: string;
		path: string;
	}
	interface TraefikDynamicResponse {
		dir: string;
		files: { name: string }[];
	}

	let dynamicDir = $state<TraefikDynamicResponse | null>(null);
	let loading = $state(true);
	let error = $state('');
	let fileError = $state('');
	let successMsg = $state('');
	let selectedFile = $state<string | null>(null);
	let selectedContent = $state<TraefikFileResponse | null>(null);
	let editorContent = $state('');
	let fileLoading = $state(false);
	let saving = $state(false);
	let copied = $state(false);
	let search = $state('');
	let mobilePane = $state<'list' | 'editor'>('list');

	const canManage = $derived(
		$authStore.user?.is_superadmin === true ||
			($authStore.user?.staff_permissions ?? []).includes('shipyard:admin:infra:traefik:manage')
	);

	let hasChanges = $derived(
		selectedContent?.content !== undefined && editorContent !== selectedContent.content
	);

	let filteredFiles = $derived(
		(dynamicDir?.files ?? []).filter(
			(f) => !search.trim() || f.name.toLowerCase().includes(search.trim().toLowerCase())
		)
	);

	async function load(autoSelect = false) {
		loading = true;
		error = '';
		const r = await api.get<TraefikDynamicResponse>('/settings/traefik/dynamic');
		if (r.data) {
			dynamicDir = r.data;
			if (autoSelect && !selectedFile && r.data.files.length > 0) {
				const isDesktop =
					typeof window === 'undefined' || window.matchMedia('(min-width: 821px)').matches;
				if (isDesktop) {
					const preferred =
						r.data.files.find((f) => f.name === 'shipyard.yml') ?? r.data.files[0];
					void openFile(preferred.name, false);
				}
			}
		} else {
			error = r.error?.message ?? 'Failed to load dynamic directory';
		}
		loading = false;
	}

	async function openFile(name: string, switchMobile = true) {
		selectedFile = name;
		if (switchMobile) mobilePane = 'editor';
		fileLoading = true;
		fileError = '';
		successMsg = '';
		selectedContent = null;
		const r = await api.get<TraefikFileResponse>(
			`/settings/traefik/dynamic/${encodeURIComponent(name)}`
		);
		if (r.data) {
			selectedContent = r.data;
			editorContent = r.data.content ?? '';
		} else {
			fileError = r.error?.message ?? 'Failed to read file';
		}
		fileLoading = false;
	}

	function revertFile() {
		if (selectedContent?.content !== undefined) {
			editorContent = selectedContent.content;
			fileError = '';
		}
	}

	async function saveFile() {
		if (!canManage || !selectedFile || saving || !hasChanges) return;
		saving = true;
		fileError = '';
		successMsg = '';
		const r = await api.put<TraefikFileResponse>(
			`/settings/traefik/dynamic/${encodeURIComponent(selectedFile)}`,
			{ content: editorContent }
		);
		if (r.data) {
			selectedContent = r.data;
			editorContent = r.data.content ?? '';
			successMsg = 'Dynamic configuration saved. Traefik reloads watched files automatically.';
			setTimeout(() => {
				successMsg = '';
			}, 3500);
		} else {
			fileError = r.error?.message ?? 'Failed to save file';
		}
		saving = false;
	}

	async function copyCode() {
		try {
			await navigator.clipboard.writeText(editorContent);
			copied = true;
			setTimeout(() => (copied = false), 2000);
		} catch {
			// clipboard unavailable
		}
	}

	onMount(() => load(true));
</script>

{#if loading}
	<Skeleton variant="card" height="460px" />
{:else if error}
	<div role="alert">
		<InlineAlert tone="error">
			<div class="dyn-err-row">
				<span>{error}</span>
				<Button variant="ghost" size="sm" onclick={() => load(false)}>
					<RefreshCw size={13} /> Retry
				</Button>
			</div>
		</InlineAlert>
	</div>
{:else if dynamicDir}
	<Card padding="0">
		<div class="dyn-shell" class:dyn-shell--editor={mobilePane === 'editor'}>
			<aside class="dyn-list" aria-label="Dynamic Traefik configuration files">
				<div class="dyn-list-hdr">
					<span class="dyn-path mono" title={dynamicDir.dir}>{dynamicDir.dir}</span>
					<div class="dyn-list-hdr-right">
						<Badge tone="neutral">{filteredFiles.length}</Badge>
						<Button
							type="button"
							variant="ghost"
							size="icon"
							aria-label="Refresh directory"
							onclick={() => load(false)}
						>
							<RefreshCw size={14} />
						</Button>
					</div>
				</div>
				<search class="dyn-search" aria-label="Filter dynamic YAML files">
					<SearchInput bind:value={search} placeholder="Filter .yml files…" />
				</search>
				<div class="dyn-list-body">
					{#if filteredFiles.length === 0}
						<EmptyState message="No dynamic files match." />
					{:else}
						{#each filteredFiles as f (f.name)}
							{@const active = selectedFile === f.name}
							<button
								type="button"
								class="dyn-item"
								class:dyn-item--active={active}
								onclick={() => openFile(f.name)}
							>
								<FileText size={14} class="dyn-item-icon" />
								<span class="dyn-item-name mono">{f.name}</span>
								{#if active && hasChanges}
									<span class="dyn-dirty-dot" title="Unsaved changes"></span>
								{/if}
							</button>
						{/each}
					{/if}
				</div>
			</aside>

			<section class="dyn-editor">
				{#if !selectedFile}
					<div class="dyn-placeholder">
						<EmptyState
							message="Select a YAML file"
							sub="Choose a file from the dynamic directory to inspect or edit routes."
						>
							{#snippet icon()}<FileText size={24} />{/snippet}
						</EmptyState>
					</div>
				{:else if fileLoading}
					<div class="dyn-placeholder">
						<Spinner size={20} />
					</div>
				{:else if selectedContent}
					<div class="dyn-editor-hdr">
						<div class="dyn-editor-left">
							<button
								type="button"
								class="dyn-back-btn"
								onclick={() => (mobilePane = 'list')}
								aria-label="Back to file list"
							>
								<ChevronLeft size={15} /> All files
							</button>
							<span class="dyn-file-path mono" title={selectedContent.path}>
								{selectedContent.path}
							</span>
							{#if !canManage}
								<Badge tone="neutral"><Lock size={11} /> Read-only</Badge>
							{:else if hasChanges}
								<Badge tone="yellow">Unsaved</Badge>
							{/if}
						</div>

						<div class="dyn-editor-actions">
							<Button
								type="button"
								variant="ghost"
								size="sm"
								onclick={() => openFile(selectedFile!, false)}
							>
								<RefreshCw size={13} /> Reload
							</Button>
							<Button type="button" variant="secondary" size="sm" onclick={copyCode}>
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
										<Save size={13} /> Save
									{/if}
								</Button>
							{/if}
						</div>
					</div>

					{#if fileError}
						<div role="alert" class="dyn-alert">
							<InlineAlert tone="error">{fileError}</InlineAlert>
						</div>
					{/if}
					{#if successMsg}
						<div role="status" class="dyn-alert">
							<InlineAlert tone="success">{successMsg}</InlineAlert>
						</div>
					{/if}

					<div class="dyn-editor-body">
						<CodeEditor
							value={editorContent}
							onChange={(v) => {
								editorContent = v;
							}}
							onRun={saveFile}
							language="yaml"
							readonly={!canManage}
							height="520px"
						/>
					</div>
				{/if}
			</section>
		</div>
	</Card>
{:else}
	<EmptyState message="No dynamic config directory accessible." />
{/if}

<style>
	.dyn-err-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		width: 100%;
	}

	.dyn-shell {
		display: grid;
		grid-template-columns: 290px minmax(0, 1fr);
		min-height: 540px;
		width: 100%;
	}

	.dyn-list {
		border-right: 1px solid var(--border);
		display: flex;
		flex-direction: column;
		min-width: 0;
		background: var(--md-sys-color-surface-container-low);
	}
	.dyn-list-hdr {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 8px;
		padding: 10px 12px;
		border-bottom: 1px solid var(--border);
	}
	.dyn-list-hdr-right {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		flex-shrink: 0;
	}
	.dyn-path {
		font-size: 11px;
		color: var(--text-muted);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.dyn-search {
		display: block;
		padding: 10px;
		border-bottom: 1px solid var(--border);
	}
	.dyn-list-body {
		flex: 1;
		overflow-y: auto;
		padding: 6px;
		display: flex;
		flex-direction: column;
		gap: 2px;
		max-height: 540px;
	}
	.dyn-item {
		display: flex;
		align-items: center;
		gap: 9px;
		width: 100%;
		padding: 9px 10px;
		border: none;
		border-radius: var(--radius-md);
		background: transparent;
		color: var(--text-secondary);
		text-align: left;
		cursor: pointer;
		transition: background var(--transition-fast), color var(--transition-fast);
	}
	.dyn-item:hover {
		background: var(--md-sys-color-surface-container-high);
		color: var(--text-primary);
	}
	.dyn-item--active {
		background: var(--md-sys-color-secondary-container);
		color: var(--md-sys-color-on-secondary-container);
		font-weight: 600;
	}
	.dyn-item :global(.dyn-item-icon) {
		flex-shrink: 0;
		opacity: 0.8;
	}
	.dyn-item-name {
		font-size: 12px;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		flex: 1;
		min-width: 0;
	}
	.dyn-dirty-dot {
		width: 8px;
		height: 8px;
		border-radius: 50%;
		background: var(--accent-yellow);
		flex-shrink: 0;
	}

	.dyn-editor {
		display: flex;
		flex-direction: column;
		min-width: 0;
	}
	.dyn-editor-hdr {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 10px;
		padding: 12px 16px;
		border-bottom: 1px solid var(--border);
		background: var(--md-sys-color-surface-container-low);
		flex-wrap: wrap;
	}
	.dyn-editor-left {
		display: flex;
		align-items: center;
		gap: 8px;
		min-width: 0;
		flex: 1;
		flex-wrap: wrap;
	}
	.dyn-back-btn {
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
	.dyn-file-path {
		font-size: 12px;
		font-weight: 600;
		color: var(--text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.dyn-editor-actions {
		display: flex;
		align-items: center;
		gap: 6px;
		flex-wrap: wrap;
		flex-shrink: 0;
	}
	.dyn-alert {
		padding: 12px 16px 0;
	}
	.dyn-editor-body {
		padding: 12px;
	}
	.dyn-placeholder {
		display: flex;
		align-items: center;
		justify-content: center;
		flex: 1;
		padding: 48px 24px;
	}

	.mono {
		font-family: var(--font-mono);
	}

	@media (max-width: 820px) {
		.dyn-shell {
			grid-template-columns: minmax(0, 1fr);
		}
		.dyn-list {
			border-right: none;
		}
		.dyn-back-btn {
			display: inline-flex;
		}
		.dyn-shell:not(.dyn-shell--editor) .dyn-editor {
			display: none;
		}
		.dyn-shell.dyn-shell--editor .dyn-list {
			display: none;
		}
	}
</style>
