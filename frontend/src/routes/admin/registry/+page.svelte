<script lang="ts">
	import { onMount } from 'svelte';
	import { api } from '$lib/api/client';
	import { Package, HardDrive, Layers, Archive, RefreshCw, Trash2, ChevronRight } from '@lucide/svelte';
	import {
		PageHeader,
		StatCard,
		SectionLabel,
		Button,
		Badge,
		DataTable,
		ActivityList,
		ListRow,
		EmptyState,
		InlineAlert,
		Spinner,
		Skeleton,
		ConfirmDialog,
		Card,
		Toggle,
		FormField,
		TextField
	} from '$lib/components/ui';

	// ── Types ─────────────────────────────────────────────────────────────────────
	interface NsRow {
		id: string;
		slug: string;
		artifact_count: number;
		total_size: number;
		last_pushed: string | null;
		created_at?: string;
	}
	interface RepoRow {
		repo: string;
		kind: string;
		tag_count: number;
		total_size: number;
		last_pushed: string;
	}

	// ── State ─────────────────────────────────────────────────────────────────────
	interface RegistryStats {
		total_blobs: number;
		total_blob_size: number;
		total_artifacts: number;
		total_namespaces: number;
		hostname: string;
		storage_type: string;
	}

	interface CleanupSettings {
		orphan_retention_days: number;
		orphan_auto_destruct_enabled: boolean;
		registry_unused_retention_days: number;
		registry_auto_removal_enabled: boolean;
		docker_image_prune_enabled?: boolean;
		docker_image_prune_interval_days?: number;
	}

	let stats           = $state<RegistryStats | null>(null);
	let cleanupSettings = $state<CleanupSettings | null>(null);
	let cleaningUnused  = $state(false);
	let cleanupSuccessMsg = $state('');

	// Editable registry retention settings
	let savingSettings             = $state(false);
	let settingsSavedMsg           = $state('');
	let editRegistryRetention      = $state('90');
	let editRegistryRemovalEnabled = $state(true);
	let editOrphanRetention        = $state('30');
	let editOrphanDestructEnabled  = $state(true);

	function syncFormFromSettings(s: CleanupSettings) {
		editRegistryRetention = String(s.registry_unused_retention_days);
		editRegistryRemovalEnabled = s.registry_auto_removal_enabled;
		editOrphanRetention = String(s.orphan_retention_days);
		editOrphanDestructEnabled = s.orphan_auto_destruct_enabled;
	}

	let namespaces = $state<NsRow[]>([]);
	let loading    = $state(true);

	// Expanded namespaces → lazily loaded repos. Follows the Set<string> expand
	// pattern established in Tasks 31/35/36/48: a Set of expanded row ids,
	// replaced (never mutated) so Svelte 5 picks up the change. Repos for each
	// expanded namespace are fetched once and cached by namespace id.
	let expanded        = $state(new Set<string>());
	let nsRepos         = $state<Record<string, RepoRow[]>>({});
	let reposLoadingFor = $state(new Set<string>());

	// Delete confirmation (namespace or repo)
	let deleteTarget = $state<{ type: 'ns'; nsId: string; slug: string } | { type: 'repo'; nsId: string; repo: string } | null>(null);
	let confirmOpen  = $state(false);
	let deleteError  = $state('');

	// ── Helpers ───────────────────────────────────────────────────────────────────
	function fmtBytes(n: number): string {
		if (!n) return '0 B';
		if (n < 1024) return `${n} B`;
		if (n < 1024 ** 2) return `${(n / 1024).toFixed(1)} KB`;
		if (n < 1024 ** 3) return `${(n / 1024 / 1024).toFixed(1)} MB`;
		return `${(n / 1024 / 1024 / 1024).toFixed(2)} GB`;
	}
	function timeAgo(dateStr: string | null): string {
		if (!dateStr) return '—';
		const s = Math.floor((Date.now() - new Date(dateStr).getTime()) / 1000);
		if (s < 60)    return 'just now';
		if (s < 3600)  return `${Math.floor(s / 60)}m ago`;
		if (s < 86400) return `${Math.floor(s / 3600)}h ago`;
		return `${Math.floor(s / 86400)}d ago`;
	}
	function kindTone(kind: string): 'blue' | 'green' | 'yellow' | 'red' {
		if (kind === 'docker_image')  return 'blue';
		if (kind === 'static_bundle') return 'green';
		if (kind === 'edge_function') return 'yellow';
		return 'red';
	}

	// ── Data loading ──────────────────────────────────────────────────────────────
	async function load() {
		loading = true;
		const [sRes, nRes, cRes] = await Promise.all([
			api.get<RegistryStats>('/admin/registry/stats'),
			api.get<NsRow[]>('/admin/registry/namespaces'),
			api.get<CleanupSettings>('/admin/orphans/settings')
		]);
		stats           = sRes.data ?? null;
		namespaces      = nRes.data ?? [];
		cleanupSettings = cRes.data ?? null;
		if (cRes.data) syncFormFromSettings(cRes.data);
		loading         = false;
	}

	async function saveSettings() {
		const regDays = parseInt(editRegistryRetention, 10);
		const orphanDays = parseInt(editOrphanRetention, 10);
		if (isNaN(regDays) || regDays < 1) {
			deleteError = 'Registry retention days must be at least 1 day';
			return;
		}
		if (isNaN(orphanDays) || orphanDays < 1) {
			deleteError = 'Orphan retention days must be at least 1 day';
			return;
		}

		savingSettings = true;
		deleteError = '';
		settingsSavedMsg = '';
		try {
			const payload: CleanupSettings = {
				orphan_retention_days: orphanDays,
				orphan_auto_destruct_enabled: editOrphanDestructEnabled,
				registry_unused_retention_days: regDays,
				registry_auto_removal_enabled: editRegistryRemovalEnabled,
				docker_image_prune_enabled: cleanupSettings?.docker_image_prune_enabled ?? true,
				docker_image_prune_interval_days: cleanupSettings?.docker_image_prune_interval_days ?? 1
			};
			const res = await api.put<CleanupSettings>('/admin/orphans/settings', payload);
			if (res.error) {
				deleteError = res.error.message;
			} else {
				if (res.data) {
					cleanupSettings = res.data;
					syncFormFromSettings(res.data);
				}
				settingsSavedMsg = 'Registry retention and auto-removal settings saved successfully.';
				setTimeout(() => { settingsSavedMsg = ''; }, 4000);
			}
		} catch (e: any) {
			deleteError = e.message;
		} finally {
			savingSettings = false;
		}
	}

	async function runRegistryCleanup() {
		cleaningUnused = true;
		cleanupSuccessMsg = '';
		deleteError = '';
		try {
			const res = await api.post<{
				unused_artifacts_deleted: number;
				manifests_deleted: number;
				blobs_deleted: number;
				freed_blob_bytes: number;
			}>('/admin/orphans/cleanup-registry');
			if (res.error) {
				deleteError = res.error.message;
			} else {
				const d = res.data;
				cleanupSuccessMsg = `Cleanup completed: ${d?.unused_artifacts_deleted ?? 0} unused artifacts deleted, ${d?.blobs_deleted ?? 0} blobs purged from storage (${fmtBytes(d?.freed_blob_bytes ?? 0)} reclaimed).`;
				await load();
			}
		} catch (e: any) {
			deleteError = e.message;
		} finally {
			cleaningUnused = false;
		}
	}

	async function loadRepos(nsId: string) {
		const startLoading = new Set(reposLoadingFor);
		startLoading.add(nsId);
		reposLoadingFor = startLoading;

		const res = await api.get<RepoRow[]>(`/admin/registry/namespaces/${nsId}/repos`);
		nsRepos = { ...nsRepos, [nsId]: res.data ?? [] };

		const doneLoading = new Set(reposLoadingFor);
		doneLoading.delete(nsId);
		reposLoadingFor = doneLoading;
	}

	function toggleExpand(ns: NsRow) {
		const next = new Set(expanded);
		if (next.has(ns.id)) {
			next.delete(ns.id);
		} else {
			next.add(ns.id);
			// Lazily load this namespace's repos the first time it is expanded.
			if (!(ns.id in nsRepos)) loadRepos(ns.id);
		}
		expanded = next;
	}

	// ── Delete ────────────────────────────────────────────────────────────────────
	function askDeleteNs(ns: NsRow) {
		deleteError = '';
		deleteTarget = { type: 'ns', nsId: ns.id, slug: ns.slug };
		confirmOpen = true;
	}
	function askDeleteRepo(ns: NsRow, r: RepoRow) {
		deleteError = '';
		deleteTarget = { type: 'repo', nsId: ns.id, repo: r.repo };
		confirmOpen = true;
	}

	async function executeDelete() {
		if (!deleteTarget) return;
		const target = deleteTarget;

		const res = target.type === 'ns'
			? await api.delete(`/admin/registry/namespaces/${target.nsId}`)
			: await api.delete(`/admin/registry/namespaces/${target.nsId}/repos/${encodeURIComponent(target.repo)}`);

		if (res.error) {
			deleteError = res.error.message;
			return;
		}

		if (target.type === 'ns') {
			const next = new Set(expanded);
			next.delete(target.nsId);
			expanded = next;
			const { [target.nsId]: _dropped, ...rest } = nsRepos;
			nsRepos = rest;
		} else {
			// Repo deleted — refresh that namespace's (still expanded) repo list.
			await loadRepos(target.nsId);
		}

		deleteTarget = null;
		await load();
	}

	onMount(load);
</script>

<div class="page">
	<PageHeader title="Registry" subtitle="Artifact storage — blobs, manifests, namespaces">
		{#snippet actions()}
			<Button
				variant="secondary"
				size="sm"
				disabled={cleaningUnused}
				onclick={runRegistryCleanup}
			>
				<Trash2 size={13} />
				<span>{cleaningUnused ? 'Cleaning...' : `Clean Unused (${cleanupSettings?.registry_unused_retention_days ?? 90}d+)`}</span>
			</Button>
			<Button variant="secondary" size="icon" onclick={load}>
				<RefreshCw size={14} />
			</Button>
		{/snippet}
	</PageHeader>

	{#if deleteError}
		<InlineAlert tone="error">{deleteError}</InlineAlert>
	{/if}
	{#if cleanupSuccessMsg}
		<InlineAlert tone="success">{cleanupSuccessMsg}</InlineAlert>
	{/if}

	{#if loading}
		<div class="reg-grid4">
			{#each Array(4) as _}<Skeleton variant="card" height="88px" />{/each}
		</div>
	{:else if stats}
		<!-- Stat cards -->
		<div class="reg-grid4">
			<StatCard tone="blue" value={stats.total_blobs.toLocaleString()} label="Total Blobs">
				{#snippet icon()}<Layers size={16} />{/snippet}
			</StatCard>
			<StatCard tone="yellow" value={fmtBytes(stats.total_blob_size)} label="Blob Storage Used">
				{#snippet icon()}<HardDrive size={16} />{/snippet}
			</StatCard>
			<StatCard tone="green" value={stats.total_artifacts.toLocaleString()} label="Artifacts (tags)">
				{#snippet icon()}<Package size={16} />{/snippet}
			</StatCard>
			<StatCard tone="red" value={stats.total_namespaces.toLocaleString()} label="Namespaces">
				{#snippet icon()}<Archive size={16} />{/snippet}
			</StatCard>
		</div>

		<!-- Config -->
		<div class="reg-config">
			<div class="reg-config-row">
				<span class="reg-config-key">Hostname</span>
				<code class="reg-config-val">{stats.hostname || '(not set)'}</code>
			</div>
			<div class="reg-config-row">
				<span class="reg-config-key">Storage Backend</span>
				<Badge tone={stats.storage_type === 's3' ? 'blue' : 'neutral'}>
					{stats.storage_type === 's3' ? 'S3 / MinIO' : 'Local Disk'}
				</Badge>
			</div>
			{#if stats.hostname}
				<div class="reg-config-row">
					<span class="reg-config-key">Login Command</span>
					<code class="reg-config-val">docker login {stats.hostname}</code>
				</div>
			{/if}
		</div>

		<!-- Registry Retention & Auto-Removal Configuration -->
		<div class="reg-section">
			<SectionLabel>Registry Retention & Garbage Collection Configuration</SectionLabel>
			<Card variant="default">
				<div class="reg-settings-card">
					<div class="reg-settings-header">
						<div class="reg-settings-title-wrap">
							<h3 class="reg-settings-title">Automatic Image Removal (Garbage Collection)</h3>
							<p class="reg-settings-desc">
								Automatically scan and prune unreferenced container images, old tags, and orphan blob layers older than the retention threshold. Artifacts actively used by any running service or container will never be deleted.
							</p>
						</div>
						<div class="reg-settings-toggle-wrap">
							<Toggle
								bind:checked={editRegistryRemovalEnabled}
								label="Enable automatic pruning of unused registry artifacts"
							/>
							<span class="reg-toggle-label">{editRegistryRemovalEnabled ? 'Auto-prune Active' : 'Auto-prune Disabled'}</span>
						</div>
					</div>

					<div class="reg-settings-grid">
						<div class="reg-field-wrap">
							<FormField
								label="Unused Image Retention Threshold (Days)"
								hint="Default: 90 days (3 months). Unreferenced artifacts older than this are safely pruned."
							>
								<TextField
									type="number"
									min="1"
									max="730"
									bind:value={editRegistryRetention}
									placeholder="90"
								/>
							</FormField>
						</div>
						<div class="reg-field-wrap">
							<FormField
								label="Orphan Auto-Destruct Window (Days)"
								hint="Default: 30 days. Orphan directories, files, and git repos older than this are permanently deleted."
							>
								<TextField
									type="number"
									min="1"
									max="365"
									bind:value={editOrphanRetention}
									placeholder="30"
								/>
							</FormField>
						</div>
					</div>

					{#if settingsSavedMsg}
						<InlineAlert tone="success">{settingsSavedMsg}</InlineAlert>
					{/if}

					<div class="reg-settings-actions">
						<Button
							variant="primary"
							size="sm"
							disabled={savingSettings}
							onclick={saveSettings}
						>
							{savingSettings ? 'Saving...' : 'Save Registry Config'}
						</Button>
						<Button
							variant="secondary"
							size="sm"
							disabled={cleaningUnused}
							onclick={runRegistryCleanup}
						>
							<Trash2 size={13} />
							<span>{cleaningUnused ? 'Pruning...' : 'Prune Unused Images Now'}</span>
						</Button>
					</div>
				</div>
			</Card>
		</div>

		<!-- Namespaces -->
		<div class="reg-section">
			<SectionLabel>Namespaces</SectionLabel>
			<DataTable
				items={namespaces}
				rowKey={(ns) => ns.id}
				searchFields={['slug']}
				columns={[
					{ key: 'slug', label: 'Namespace', width: '46%' },
					{ key: 'artifact_count', label: 'Artifacts', width: '14%' },
					{ key: 'total_size', label: 'Size', width: '14%' },
					{ key: 'last_pushed', label: 'Last Pushed', width: '18%' },
					{ key: 'actions', label: '', width: '8%' }
				]}
				emptyMessage="No namespaces yet. Artifacts are registered here when the build engine first pushes to a project."
			>
				{#snippet row(ns)}
					<!-- svelte-ignore a11y_click_events_have_key_events -->
					<!-- svelte-ignore a11y_no_static_element_interactions -->
					<tr class="reg-row" onclick={() => toggleExpand(ns)}>
						<td class="reg-mono reg-trunc">
							<span class="reg-expand-cell">
								<ChevronRight size={12} class={expanded.has(ns.id) ? 'reg-chevron reg-chevron-expanded' : 'reg-chevron'} />
								{ns.slug}
							</span>
						</td>
						<td>{ns.artifact_count}</td>
						<td>{fmtBytes(ns.total_size)}</td>
						<td>{timeAgo(ns.last_pushed)}</td>
						<td class="reg-actions">
							<button
								type="button"
								class="reg-delete-btn"
								title="Delete namespace"
								aria-label="Delete namespace {ns.slug}"
								onclick={(e) => { e.stopPropagation(); askDeleteNs(ns); }}
							>
								<Trash2 size={13} />
							</button>
						</td>
					</tr>
					{#if expanded.has(ns.id)}
						<tr class="reg-detail-row">
							<td colspan="5">
								<div class="reg-repo-sublist">
									{#if reposLoadingFor.has(ns.id)}
										<div class="reg-repo-loading"><Spinner size={13} /> Loading repositories…</div>
									{:else if (nsRepos[ns.id] ?? []).length === 0}
										<EmptyState message="No repositories in this namespace." />
									{:else}
										<ActivityList>
											{#each nsRepos[ns.id] as r (r.repo)}
												<ListRow
													iconTone={kindTone(r.kind)}
													title={r.repo}
													meta="{r.kind} · {r.tag_count} tag{r.tag_count !== 1 ? 's' : ''} · {fmtBytes(r.total_size)} · {timeAgo(r.last_pushed)}"
												>
													{#snippet icon()}<Package size={12} />{/snippet}
													{#snippet trailing()}
														<button
															type="button"
															class="reg-delete-btn"
															title="Delete repository"
															onclick={() => askDeleteRepo(ns, r)}
														>
															<Trash2 size={13} />
														</button>
													{/snippet}
												</ListRow>
											{/each}
										</ActivityList>
									{/if}
								</div>
							</td>
						</tr>
					{/if}
				{/snippet}
			</DataTable>
		</div>
	{/if}
</div>

<ConfirmDialog
	bind:open={confirmOpen}
	title={deleteTarget?.type === 'ns'
		? `Delete namespace "${deleteTarget.slug}"?`
		: deleteTarget?.type === 'repo'
			? `Delete repository "${deleteTarget.repo}"?`
			: 'Delete'}
	message={deleteTarget?.type === 'ns'
		? 'This will permanently remove the namespace and all artifacts inside it. Blob data will be cleaned up by the next GC run. This cannot be undone.'
		: deleteTarget?.type === 'repo'
			? `All tags for "${deleteTarget.repo}" will be permanently deleted. This cannot be undone.`
			: ''}
	confirmLabel="Delete"
	onConfirm={executeDelete}
/>

<style>
	.page {
		padding: 4px 0 32px;
		display: flex;
		flex-direction: column;
		gap: 24px;
		width: 100%;
		box-sizing: border-box;
	}

	/* ── Stat cards ── */
	.reg-grid4 { display: grid; grid-template-columns: repeat(auto-fit, minmax(180px, 1fr)); gap: 12px; }

	/* ── Config box ── */
	.reg-config { background: var(--bg-surface); border: 1px solid var(--border); border-radius: var(--radius-lg); padding: 0 16px; }
	.reg-config-row { display: flex; align-items: center; gap: 12px; padding: 11px 0; border-bottom: 1px solid var(--border); font-size: 13px; }
	.reg-config-row:last-child { border-bottom: none; }
	.reg-config-key { width: 140px; flex-shrink: 0; color: var(--text-secondary); font-weight: 500; }
	.reg-config-val { font-family: var(--font-mono); font-size: 12px; color: var(--text-primary); background: var(--bg-elevated); padding: 2px 8px; border-radius: var(--radius-sm); max-width: 100%; overflow-wrap: anywhere; }

	/* ── Section ── */
	.reg-section { display: flex; flex-direction: column; gap: 10px; }

	/* ── Settings Card ── */
	.reg-settings-card { padding: 18px 20px; display: flex; flex-direction: column; gap: 16px; }
	.reg-settings-header { display: flex; align-items: flex-start; justify-content: space-between; gap: 16px; flex-wrap: wrap; }
	.reg-settings-title-wrap { flex: 1; min-width: 0; }
	.reg-settings-title { font-size: 14px; font-weight: 600; color: var(--text-primary); margin: 0 0 4px; }
	.reg-settings-desc { font-size: 12.5px; color: var(--text-muted); line-height: 1.5; margin: 0; }
	.reg-settings-toggle-wrap { display: flex; align-items: center; gap: 10px; padding-top: 2px; }
	.reg-toggle-label { font-size: 12.5px; font-weight: 500; color: var(--text-secondary); white-space: nowrap; }
	.reg-settings-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(260px, 100%), 1fr)); gap: 16px; }
	.reg-field-wrap { display: flex; flex-direction: column; }
	.reg-settings-actions { display: flex; align-items: center; gap: 10px; margin-top: 4px; flex-wrap: wrap; }

	/* ── Namespace rows ── */
	.reg-row { cursor: pointer; }
	.reg-mono { font-family: var(--font-mono); }
	.reg-trunc { text-overflow: ellipsis; white-space: nowrap; overflow: hidden; max-width: 0; }
	.reg-expand-cell { display: flex; align-items: center; gap: 6px; min-width: 0; }
	:global(.reg-chevron) { color: var(--text-dim); transition: transform 0.2s; flex-shrink: 0; }
	:global(.reg-chevron-expanded) { transform: rotate(90deg); }
	.reg-actions { text-align: right; }
	.reg-actions .reg-delete-btn { margin-left: auto; }
	.reg-detail-row td { background: var(--bg-elevated); border-top: 1px solid var(--border); padding: 10px 16px 12px; }
	.reg-repo-loading { display: flex; align-items: center; gap: 8px; font-size: 12px; color: var(--text-muted); padding: 6px 0; }

	/* ── Delete button ── */
	.reg-delete-btn {
		display: flex; align-items: center; justify-content: center;
		width: 26px; height: 26px; border: none; background: transparent;
		color: var(--text-muted); cursor: pointer; border-radius: var(--radius-sm);
		flex-shrink: 0; transition: background var(--transition-fast), color var(--transition-fast);
	}
	.reg-delete-btn:hover { background: var(--accent-red-muted); color: var(--accent-red); }

	/* ── Repo sublist (expanded) ── */
	.reg-repo-sublist { margin: 0 0 0 18px; }

	@media (max-width: 768px) {
		.page { padding: 4px 0 32px; }
	}
	@media (max-width: 600px) {
		.reg-config-row { flex-direction: column; align-items: flex-start; gap: 4px; }
		.reg-config-key { width: auto; }
		.reg-repo-sublist { margin-left: 16px; }
	}
</style>
