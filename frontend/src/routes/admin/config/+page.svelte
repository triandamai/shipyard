<script lang="ts">
	import { onMount } from 'svelte';
	import { api } from '$lib/api/client';
	import { Eye, EyeOff, ShieldAlert, Check } from '@lucide/svelte';
	import {
		PageHeader,
		Card,
		Badge,
		IconBadge,
		SectionLabel,
		Textarea,
		Toggle,
		Button,
		InlineAlert,
		EmptyState,
		Skeleton
	} from '$lib/components/ui';

	let config = $state<Record<string, unknown>>({});
	let edits = $state<Record<string, string>>({});
	let saving = $state<string | null>(null);
	let saved = $state<string | null>(null);
	let loading = $state(true);
	let error = $state<string | null>(null);
	let saveErrors = $state<Record<string, string>>({});

	let revealed = $state(new Set<string>());
	function toggleReveal(key: string) {
		const next = new Set(revealed);
		if (next.has(key)) next.delete(key);
		else next.add(key);
		revealed = next;
	}

	let maintMode = $state(false);
	let savingMaint = $state(false);
	let savedMaint = $state(false);

	onMount(async () => {
		const res = await api.getSystemConfig();
		if (res.data) {
			config = res.data;
			for (const [k, v] of Object.entries(res.data)) {
				edits[k] = JSON.stringify(v, null, 2);
			}
			if (typeof res.data['maintenance_mode'] === 'boolean') {
				maintMode = res.data['maintenance_mode'] as boolean;
			}
		} else {
			error = res.error?.message ?? 'Failed to load system config';
		}
		loading = false;
	});

	async function saveMaintenance() {
		savingMaint = true;
		savedMaint = false;
		await api.patchSystemConfig('maintenance_mode', maintMode);
		savingMaint = false;
		savedMaint = true;
		setTimeout(() => (savedMaint = false), 2500);
	}

	async function save(key: string) {
		saving = key;
		saveErrors = { ...saveErrors, [key]: '' };
		let parsed: unknown;
		try {
			parsed = JSON.parse(edits[key]);
		} catch {
			saveErrors = { ...saveErrors, [key]: 'Invalid JSON' };
			saving = null;
			return;
		}
		const res = await api.patchSystemConfig(key, parsed);
		if (res.error) {
			saveErrors = { ...saveErrors, [key]: res.error.message };
		} else {
			saved = key;
			setTimeout(() => { if (saved === key) saved = null; }, 2500);
		}
		saving = null;
	}

	function typeOf(v: unknown): string {
		if (v === null) return 'null';
		if (Array.isArray(v)) return 'array';
		return typeof v;
	}

	const typeTone: Record<string, 'green' | 'blue' | 'yellow' | 'neutral'> = {
		string: 'green',
		number: 'blue',
		boolean: 'yellow',
		object: 'neutral',
		array: 'neutral',
		null: 'neutral'
	};

	function rowsFor(key: string): number {
		return Math.min(Math.max(edits[key]?.split('\n').length ?? 1, 1), 8);
	}

	function onEditorKeydown(e: KeyboardEvent, key: string) {
		if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) save(key);
	}
</script>

<div class="cfg-page">
	<PageHeader
		eyebrow="Control Plane"
		title="System Config"
		subtitle="Platform-wide runtime flags and JSONB configuration entries. Changes take effect immediately."
	>
		{#snippet actions()}
			<Badge tone="yellow">Danger zone</Badge>
		{/snippet}
	</PageHeader>

	<Card padding="18px">
		<div class="maint-banner">
			<div class="maint-left">
				<IconBadge tone={maintMode ? 'red' : 'yellow'} size={38}>
					<ShieldAlert size={18} />
				</IconBadge>
				<div class="maint-text">
					<div class="maint-title">Maintenance Mode</div>
					<div class="maint-desc">
						{maintMode
							? 'Platform is currently in maintenance mode — non-admin users see a maintenance banner.'
							: 'Platform is operating normally for all workspaces.'}
					</div>
				</div>
			</div>
			<div class="maint-controls">
				<Toggle bind:checked={maintMode} label="Maintenance Mode" disabled={savingMaint} />
				<Button variant="primary" size="sm" onclick={saveMaintenance} disabled={savingMaint}>
					{#if savingMaint}Saving…{:else if savedMaint}<Check size={13} /> Saved{:else}Save Mode{/if}
				</Button>
			</div>
		</div>
	</Card>

	<section class="cfg-sec">
		<div class="cfg-sec-hdr">
			<SectionLabel>Configuration Entries</SectionLabel>
			{#if !loading}
				<Badge tone="neutral">{Object.keys(config).length} keys</Badge>
			{/if}
		</div>

		{#if loading}
			<div class="cfg-grid">
				{#each [0, 1, 2, 3] as _}
					<Card padding="16px">
						<Skeleton variant="text" width="140px" />
						<div class="cfg-sk-gap"></div>
						<Skeleton variant="row" height="52px" />
					</Card>
				{/each}
			</div>
		{:else if error}
			<InlineAlert tone="error">{error}</InlineAlert>
		{:else if Object.keys(config).length === 0}
			<EmptyState message="No configuration entries." />
		{:else}
			<div class="cfg-grid">
				{#each Object.entries(config) as [key, rawVal]}
					{@const t = typeOf(rawVal)}
					<Card padding="16px">
						<div class="cfg-head">
							<code class="cfg-key">{key}</code>
							<div class="cfg-head-right">
								<Badge tone={typeTone[t] ?? 'neutral'}>{t}</Badge>
								<Button
									variant="ghost"
									size="icon"
									aria-label={revealed.has(key) ? `Hide ${key}` : `Reveal ${key}`}
									onclick={() => toggleReveal(key)}
								>
									{#if revealed.has(key)}<EyeOff size={14} />{:else}<Eye size={14} />{/if}
								</Button>
							</div>
						</div>
						{#if revealed.has(key)}
							<!-- svelte-ignore a11y_no_static_element_interactions -->
							<div class="cfg-editor" onkeydown={(e) => onEditorKeydown(e, key)}>
								<Textarea bind:value={edits[key]} rows={rowsFor(key)} />
							</div>
							{#if saveErrors[key]}
								<InlineAlert tone="error">{saveErrors[key]}</InlineAlert>
							{/if}
							<div class="cfg-foot">
								<span class="cfg-hint">⌘+Enter</span>
								<Button variant="secondary" size="sm" onclick={() => save(key)} disabled={saving === key}>
									{#if saved === key}Saved{:else if saving === key}Saving…{:else}Save{/if}
								</Button>
							</div>
						{:else}
							<button type="button" class="cfg-masked" onclick={() => toggleReveal(key)}>
								<span class="cfg-masked-dots" aria-hidden="true">••••••••••••</span>
								<span class="cfg-masked-hint">Hidden — click to reveal &amp; edit</span>
							</button>
						{/if}
					</Card>
				{/each}
			</div>
		{/if}
	</section>
</div>

<style>
	.cfg-page {
		width: 100%;
		min-width: 0;
		display: flex;
		flex-direction: column;
		gap: 22px;
	}

	.maint-banner {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 16px;
		flex-wrap: wrap;
	}
	.maint-left {
		display: flex;
		align-items: center;
		gap: 14px;
		min-width: 0;
		flex: 1;
	}
	.maint-title { font-size: 14px; font-weight: 700; color: var(--text-primary); margin-bottom: 2px; }
	.maint-desc { font-size: 12.5px; color: var(--text-muted); line-height: 1.45; }
	.maint-controls {
		display: flex;
		align-items: center;
		gap: 14px;
		flex-shrink: 0;
	}

	.cfg-sec {
		display: flex;
		flex-direction: column;
		gap: 10px;
	}
	.cfg-sec-hdr {
		display: flex;
		align-items: center;
		gap: 8px;
	}
	.cfg-sec-hdr :global(.ui-section-label) { margin-bottom: 0; }

	.cfg-grid {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(400px, 1fr));
		gap: 14px;
	}
	@media (max-width: 560px) {
		.cfg-grid { grid-template-columns: 1fr; }
	}
	.cfg-sk-gap { height: 10px; }

	.cfg-head { display: flex; align-items: center; justify-content: space-between; gap: 10px; margin-bottom: 10px; }
	.cfg-key { font-size: 13px; font-weight: 600; color: var(--text-primary); font-family: var(--font-mono); word-break: break-all; }
	.cfg-head-right { display: flex; align-items: center; gap: 6px; flex-shrink: 0; }

	.cfg-editor :global(textarea) { font-family: var(--font-mono); }

	.cfg-masked {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		width: 100%;
		padding: 10px 12px;
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
		cursor: pointer;
		text-align: left;
		transition: border-color var(--transition-fast), background var(--transition-fast);
	}
	.cfg-masked:hover { border-color: var(--border-hover); background: var(--md-sys-color-surface-container); }
	.cfg-masked-dots { font-family: var(--font-mono); font-size: 13px; letter-spacing: 0.12em; color: var(--text-muted); }
	.cfg-masked-hint { font-size: 11.5px; color: var(--text-dim); }

	.cfg-foot { display: flex; align-items: center; justify-content: flex-end; gap: 10px; margin-top: 10px; }
	.cfg-hint { font-size: 11px; color: var(--text-dim); font-family: var(--font-mono); }
</style>
