<script lang="ts">
	import { onMount } from 'svelte';
	import { api } from '$lib/api/client';
	import { authStore } from '$lib/stores/auth.store';
	import CodeEditor from '$lib/components/CodeEditor.svelte';
	import {
		Globe,
		Network,
		ShieldCheck,
		ArrowRightLeft,
		Copy,
		Check,
		Download,
		RotateCcw,
		Save,
		ExternalLink,
		Lock,
		RefreshCw
	} from '@lucide/svelte';
	import {
		Badge,
		Button,
		Card,
		FormField,
		InlineAlert,
		SegmentedButtons,
		Skeleton,
		Spinner,
		StatusDot,
		TextField
	} from '$lib/components/ui';

	interface TraefikSettings {
		main_domain: string;
		traefik_network: string;
		traefik_entrypoint_http: string;
		traefik_entrypoint_https: string;
		traefik_cert_resolver: string;
	}

	const EMPTY_SETTINGS: TraefikSettings = {
		main_domain: '',
		traefik_network: '',
		traefik_entrypoint_http: '',
		traefik_entrypoint_https: '',
		traefik_cert_resolver: ''
	};

	let settings = $state<TraefikSettings>({ ...EMPTY_SETTINGS });
	let initialSettings = $state<TraefikSettings>({ ...EMPTY_SETTINGS });
	let loading = $state(true);
	let loadError = $state('');
	let saving = $state(false);
	let saved = $state(false);
	let saveError = $state('');
	let copied = $state(false);
	let activeTemplate = $state<'traefik' | 'stack'>('traefik');

	const canManage = $derived(
		$authStore.user?.is_superadmin === true ||
			($authStore.user?.staff_permissions ?? []).includes('shipyard:admin:infra:traefik:manage')
	);

	let network = $derived(settings.traefik_network.trim() || 'platform_proxy');
	let httpEp = $derived(settings.traefik_entrypoint_http.trim() || 'web');
	let httpsEp = $derived(settings.traefik_entrypoint_https.trim() || 'websecure');
	let certResolver = $derived(settings.traefik_cert_resolver.trim() || 'letsencrypt');
	let domain = $derived(settings.main_domain.trim() || 'example.com');

	let isDirty = $derived(
		settings.main_domain !== initialSettings.main_domain ||
			settings.traefik_network !== initialSettings.traefik_network ||
			settings.traefik_entrypoint_http !== initialSettings.traefik_entrypoint_http ||
			settings.traefik_entrypoint_https !== initialSettings.traefik_entrypoint_https ||
			settings.traefik_cert_resolver !== initialSettings.traefik_cert_resolver
	);

	async function load() {
		loading = true;
		loadError = '';
		const res = await api.get<TraefikSettings>('/settings');
		if (res.data) {
			const normalized: TraefikSettings = {
				main_domain: res.data.main_domain ?? '',
				traefik_network: res.data.traefik_network ?? '',
				traefik_entrypoint_http: res.data.traefik_entrypoint_http ?? '',
				traefik_entrypoint_https: res.data.traefik_entrypoint_https ?? '',
				traefik_cert_resolver: res.data.traefik_cert_resolver ?? ''
			};
			settings = { ...normalized };
			initialSettings = { ...normalized };
		} else {
			loadError = res.error?.message ?? 'Failed to load Traefik settings.';
		}
		loading = false;
	}

	function resetForm() {
		settings = { ...initialSettings };
		saveError = '';
		saved = false;
	}

	async function save(e: SubmitEvent) {
		e.preventDefault();
		if (!canManage || saving) return;
		saving = true;
		saved = false;
		saveError = '';

		const payload: TraefikSettings = {
			main_domain: settings.main_domain.trim(),
			traefik_network: settings.traefik_network.trim(),
			traefik_entrypoint_http: settings.traefik_entrypoint_http.trim(),
			traefik_entrypoint_https: settings.traefik_entrypoint_https.trim(),
			traefik_cert_resolver: settings.traefik_cert_resolver.trim()
		};

		const res = await api.put<TraefikSettings>('/settings', payload);
		if (res.error) {
			saveError = res.error.message;
		} else {
			const savedState = res.data
				? {
						main_domain: res.data.main_domain ?? '',
						traefik_network: res.data.traefik_network ?? '',
						traefik_entrypoint_http: res.data.traefik_entrypoint_http ?? '',
						traefik_entrypoint_https: res.data.traefik_entrypoint_https ?? '',
						traefik_cert_resolver: res.data.traefik_cert_resolver ?? ''
					}
				: payload;
			settings = { ...savedState };
			initialSettings = { ...savedState };
			saved = true;
			setTimeout(() => {
				saved = false;
			}, 3500);
		}
		saving = false;
	}

	let traefikYaml = $derived(`# Traefik v3 — Static Configuration
# Place at /etc/traefik/traefik.yml on every Swarm manager node.
api:
  dashboard: true
  insecure: false

entryPoints:
  ${httpEp}:
    address: ":80"
    http:
      redirections:
        entryPoint:
          to: ${httpsEp}
          scheme: https
  ${httpsEp}:
    address: ":443"

providers:
  docker:
    swarmMode: true
    exposedByDefault: false
    network: ${network}
    endpoint: "unix:///var/run/docker.sock"
    watch: true
  file:
    directory: /etc/traefik/dynamic
    watch: true

certificatesResolvers:
  ${certResolver}:
    acme:
      email: "admin@${domain}"
      storage: /letsencrypt/acme.json
      httpChallenge:
        entryPoint: ${httpEp}

log:
  level: INFO

accessLog:
  format: json
  fields:
    defaultMode: keep
    headers:
      defaultMode: drop
      names:
        User-Agent: keep
        traceparent: keep
        X-Request-Id: keep`);

	let stackYaml = $derived(`# Docker Swarm Stack — Traefik v3 global manager proxy
# Prerequisites:
#   docker network create --driver overlay --attachable ${network}
# Deploy:
#   docker stack deploy -c docker-stack.yml traefik

services:
  traefik:
    image: traefik:v3.0
    command:
      - "--configFile=/etc/traefik/traefik.yml"
    ports:
      - target: 80
        published: 80
        protocol: tcp
        mode: host
      - target: 443
        published: 443
        protocol: tcp
        mode: host
    volumes:
      - /var/run/docker.sock:/var/run/docker.sock:ro
      - /etc/traefik:/etc/traefik:ro
      - traefik-certs:/letsencrypt
    networks:
      - ${network}
    deploy:
      mode: global
      placement:
        constraints:
          - node.role == manager
      restart_policy:
        condition: on-failure
        delay: 5s
      update_config:
        parallelism: 1
        delay: 10s

networks:
  ${network}:
    external: true

volumes:
  traefik-certs:
    driver: local`);

	let activeTemplateYaml = $derived(activeTemplate === 'traefik' ? traefikYaml : stackYaml);
	let activeTemplateFilename = $derived(
		activeTemplate === 'traefik' ? 'traefik.yml' : 'docker-stack.yml'
	);

	async function copyCode() {
		try {
			await navigator.clipboard.writeText(activeTemplateYaml);
			copied = true;
			setTimeout(() => (copied = false), 2000);
		} catch {
			// clipboard unavailable
		}
	}

	function downloadYaml() {
		const blob = new Blob([activeTemplateYaml], { type: 'application/x-yaml;charset=utf-8' });
		const url = URL.createObjectURL(blob);
		const a = document.createElement('a');
		a.href = url;
		a.download = activeTemplateFilename;
		document.body.appendChild(a);
		a.click();
		a.remove();
		URL.revokeObjectURL(url);
	}

	onMount(load);
</script>

{#if loading}
	<div class="tf-loading">
		<div class="tf-kpi-grid">
			{#each Array(4) as _}
				<Skeleton variant="card" height="84px" />
			{/each}
		</div>
		<div class="tf-workspace">
			<Skeleton variant="card" height="440px" />
			<Skeleton variant="card" height="440px" />
		</div>
	</div>
{:else if loadError}
	<div role="alert">
		<InlineAlert tone="error">
			<div class="tf-err-row">
				<span>{loadError}</span>
				<Button variant="ghost" size="sm" onclick={load}>
					<RefreshCw size={13} /> Retry
				</Button>
			</div>
		</InlineAlert>
	</div>
{:else}
	<!-- Active Ingress Topology Strip -->
	<div class="tf-kpi-grid" aria-label="Active Traefik topology summary">
		<div class="tf-kpi">
			<div class="tf-kpi-head">
				<span class="tf-kpi-icon tf-kpi-icon--blue"><Globe size={15} /></span>
				<span class="tf-kpi-label">Primary Domain</span>
				<StatusDot status={settings.main_domain.trim() ? 'running' : 'pending'} />
			</div>
			<div class="tf-kpi-val mono">
				{settings.main_domain.trim() || 'Not configured'}
			</div>
			<div class="tf-kpi-sub">
				{settings.main_domain.trim()
					? 'Base host for platform & default routing'
					: 'Set a domain for ACME email & links'}
			</div>
		</div>

		<div class="tf-kpi">
			<div class="tf-kpi-head">
				<span class="tf-kpi-icon tf-kpi-icon--purple"><Network size={15} /></span>
				<span class="tf-kpi-label">Overlay Network</span>
			</div>
			<div class="tf-kpi-val mono">{network}</div>
			<div class="tf-kpi-sub">Docker Swarm attachable ingress network</div>
		</div>

		<div class="tf-kpi">
			<div class="tf-kpi-head">
				<span class="tf-kpi-icon tf-kpi-icon--green"><ArrowRightLeft size={15} /></span>
				<span class="tf-kpi-label">Entrypoints</span>
			</div>
			<div class="tf-kpi-val mono">{httpEp} (:80) → {httpsEp} (:443)</div>
			<div class="tf-kpi-sub">Automatic HTTP to HTTPS redirection</div>
		</div>

		<div class="tf-kpi">
			<div class="tf-kpi-head">
				<span class="tf-kpi-icon tf-kpi-icon--yellow"><ShieldCheck size={15} /></span>
				<span class="tf-kpi-label">TLS Cert Resolver</span>
			</div>
			<div class="tf-kpi-val mono">{certResolver}</div>
			<div class="tf-kpi-sub mono">ACME HTTP-01 · admin@{domain}</div>
		</div>
	</div>

	<!-- Two-Column Workspace -->
	<div class="tf-workspace">
		<!-- Left: Settings Form -->
		<Card padding="0">
			<div class="tf-card-hdr">
				<div class="tf-card-title-wrap">
					<h2 class="tf-card-title">Ingress Routing &amp; TLS Parameters</h2>
					<p class="tf-card-sub">
						Shipyard applies these defaults when generating service labels and dynamic router rules.
					</p>
				</div>
				<div class="tf-card-badges">
					{#if !canManage}
						<Badge tone="neutral"><Lock size={11} /> Read-only</Badge>
					{:else if isDirty}
						<Badge tone="yellow">Unsaved changes</Badge>
					{/if}
				</div>
			</div>

			<form class="tf-form" onsubmit={save} aria-label="Traefik ingress settings">
				{#if !canManage}
					<div class="tf-alert-wrap">
						<InlineAlert tone="info">
							You have read-only access. Superadmin or <code>shipyard:admin:infra:traefik:manage</code> permission is required to save changes.
						</InlineAlert>
					</div>
				{/if}

				<fieldset class="tf-fieldset" disabled={!canManage || saving}>
					<legend class="tf-legend">Domain &amp; Docker Network</legend>
					<div class="tf-row2">
						<FormField
							label="Main Domain"
							for="tf-domain"
							hint="Used for platform links and the ACME contact email."
						>
							<TextField
								id="tf-domain"
								name="main_domain"
								bind:value={settings.main_domain}
								placeholder="example.com"
								autocorrect="off"
								autocapitalize="none"
								spellcheck="false"
							/>
						</FormField>
						<FormField
							label="Traefik Overlay Network"
							for="tf-network"
							hint="External Docker network shared by Traefik and apps."
						>
							<TextField
								id="tf-network"
								name="traefik_network"
								bind:value={settings.traefik_network}
								placeholder="platform_proxy"
								autocorrect="off"
								autocapitalize="none"
								spellcheck="false"
							/>
						</FormField>
					</div>
				</fieldset>

				<fieldset class="tf-fieldset" disabled={!canManage || saving}>
					<legend class="tf-legend">Entrypoints &amp; Certificate Automation</legend>
					<div class="tf-row2">
						<FormField
							label="HTTP Entrypoint"
							for="tf-http-ep"
							hint="Listens on port 80 for ACME challenges & redirects."
						>
							<TextField
								id="tf-http-ep"
								name="traefik_entrypoint_http"
								bind:value={settings.traefik_entrypoint_http}
								placeholder="web"
								autocorrect="off"
								autocapitalize="none"
								spellcheck="false"
							/>
						</FormField>
						<FormField
							label="HTTPS Entrypoint"
							for="tf-https-ep"
							hint="Terminates TLS traffic on port 443."
						>
							<TextField
								id="tf-https-ep"
								name="traefik_entrypoint_https"
								bind:value={settings.traefik_entrypoint_https}
								placeholder="websecure"
								autocorrect="off"
								autocapitalize="none"
								spellcheck="false"
							/>
						</FormField>
					</div>

					<FormField
						label="ACME Cert Resolver"
						for="tf-cert"
						hint="Must match the certificatesResolvers key defined in traefik.yml."
					>
						<TextField
							id="tf-cert"
							name="traefik_cert_resolver"
							bind:value={settings.traefik_cert_resolver}
							placeholder="letsencrypt"
							autocorrect="off"
							autocapitalize="none"
							spellcheck="false"
						/>
					</FormField>
				</fieldset>

				{#if saveError}
					<div role="alert" class="tf-alert-wrap">
						<InlineAlert tone="error">{saveError}</InlineAlert>
					</div>
				{/if}

				{#if saved}
					<div role="status" class="tf-alert-wrap">
						<InlineAlert tone="success">
							Traefik settings saved. Updates will be used on subsequent route reconciliations.
						</InlineAlert>
					</div>
				{/if}

				<div class="tf-form-foot">
					<span class="tf-foot-note">
						Changes update platform defaults; edit the live container YAML in the Static File tab.
					</span>
					<div class="tf-foot-actions">
						<Button
							type="button"
							variant="ghost"
							size="sm"
							disabled={!isDirty || saving || !canManage}
							onclick={resetForm}
						>
							<RotateCcw size={13} />
							Reset
						</Button>
						<Button type="submit" disabled={!canManage || saving || !isDirty}>
							{#if saving}
								<Spinner size={14} tone="current" /> Saving…
							{:else if saved}
								<Check size={14} /> Saved
							{:else}
								<Save size={14} /> Save Settings
							{/if}
						</Button>
					</div>
				</div>
			</form>
		</Card>

		<!-- Right: Generated Bootstrap Reference Studio -->
		<Card padding="0">
			<div class="tf-card-hdr tf-studio-hdr">
				<div class="tf-card-title-wrap">
					<h2 class="tf-card-title">Generated Bootstrap Reference</h2>
					<p class="tf-card-sub">
						Live preview synchronized with the parameters on the left.
					</p>
				</div>
				<a href="/admin/traefik/static" class="tf-live-link">
					Edit live file <ExternalLink size={12} />
				</a>
			</div>

			<div class="tf-studio-bar">
				<SegmentedButtons
					value={activeTemplate}
					onChange={(id) => (activeTemplate = id as 'traefik' | 'stack')}
					options={[
						{ id: 'traefik', label: 'traefik.yml' },
						{ id: 'stack', label: 'docker-stack.yml' }
					]}
					size="sm"
					ariaLabel="Bootstrap template selector"
				/>
				<div class="tf-studio-actions">
					<Button type="button" variant="secondary" size="sm" onclick={copyCode}>
						{#if copied}<Check size={13} /> Copied{:else}<Copy size={13} /> Copy{/if}
					</Button>
					<Button type="button" variant="secondary" size="sm" onclick={downloadYaml}>
						<Download size={13} /> Download
					</Button>
				</div>
			</div>

			<div class="tf-editor-box">
				<CodeEditor
					value={activeTemplateYaml}
					language="yaml"
					readonly={true}
					height="440px"
				/>
			</div>
		</Card>
	</div>
{/if}

<style>
	.tf-loading {
		display: flex;
		flex-direction: column;
		gap: 18px;
	}
	.tf-err-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		width: 100%;
	}

	/* KPI Topology Strip */
	.tf-kpi-grid {
		display: grid;
		grid-template-columns: repeat(4, minmax(0, 1fr));
		gap: 12px;
		margin-bottom: 18px;
	}
	.tf-kpi {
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
	.tf-kpi-head {
		display: flex;
		align-items: center;
		gap: 8px;
		min-width: 0;
	}
	.tf-kpi-icon {
		width: 26px;
		height: 26px;
		border-radius: var(--radius-sm);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
	}
	.tf-kpi-icon--blue {
		background: var(--accent-blue-muted);
		color: var(--accent-blue-text);
	}
	.tf-kpi-icon--purple {
		background: var(--accent-purple-muted);
		color: var(--accent-purple-text);
	}
	.tf-kpi-icon--green {
		background: var(--accent-green-muted);
		color: var(--accent-green-text);
	}
	.tf-kpi-icon--yellow {
		background: var(--accent-yellow-muted);
		color: var(--accent-yellow-text);
	}
	.tf-kpi-label {
		font-size: 11.5px;
		font-weight: 700;
		color: var(--text-muted);
		flex: 1;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.tf-kpi-val {
		font-size: 13.5px;
		font-weight: 600;
		color: var(--text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.tf-kpi-sub {
		font-size: 11.5px;
		color: var(--text-dim);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	/* 2-Column Workspace */
	.tf-workspace {
		display: grid;
		grid-template-columns: minmax(0, 1.05fr) minmax(0, 0.95fr);
		gap: 18px;
		align-items: start;
		width: 100%;
	}

	.tf-card-hdr {
		display: flex;
		align-items: flex-start;
		justify-content: space-between;
		gap: 12px;
		padding: 16px 20px;
		border-bottom: 1px solid var(--border);
		background: var(--md-sys-color-surface-container-low);
		flex-wrap: wrap;
	}
	.tf-card-title-wrap {
		min-width: 0;
		flex: 1;
	}
	.tf-card-title {
		margin: 0;
		font-size: 14.5px;
		font-weight: 700;
		color: var(--text-primary);
	}
	.tf-card-sub {
		margin: 3px 0 0;
		font-size: 12px;
		color: var(--text-muted);
		line-height: 1.4;
	}
	.tf-card-badges {
		display: flex;
		align-items: center;
		gap: 6px;
		flex-shrink: 0;
	}
	.tf-live-link {
		display: inline-flex;
		align-items: center;
		gap: 5px;
		font-size: 12px;
		font-weight: 600;
		color: var(--accent);
		text-decoration: none;
		white-space: nowrap;
	}
	.tf-live-link:hover {
		text-decoration: underline;
	}

	.tf-form {
		padding: 20px;
		display: flex;
		flex-direction: column;
		gap: 18px;
	}
	.tf-alert-wrap {
		width: 100%;
	}
	.tf-fieldset {
		border: none;
		margin: 0;
		padding: 0;
		display: flex;
		flex-direction: column;
		gap: 14px;
	}
	.tf-fieldset + .tf-fieldset {
		padding-top: 16px;
		border-top: 1px solid var(--border);
	}
	.tf-legend {
		font-size: 11px;
		font-weight: 700;
		letter-spacing: 0.05em;
		text-transform: uppercase;
		color: var(--text-muted);
		margin-bottom: 10px;
		padding: 0;
	}
	.tf-row2 {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 14px;
	}

	.tf-form-foot {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		padding-top: 16px;
		border-top: 1px solid var(--border);
		flex-wrap: wrap;
	}
	.tf-foot-note {
		font-size: 11.5px;
		color: var(--text-dim);
		flex: 1;
		min-width: 180px;
	}
	.tf-foot-actions {
		display: flex;
		align-items: center;
		gap: 8px;
		flex-shrink: 0;
	}

	/* Reference Studio */
	.tf-studio-bar {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 10px;
		padding: 12px 16px;
		border-bottom: 1px solid var(--border);
		flex-wrap: wrap;
	}
	.tf-studio-actions {
		display: flex;
		align-items: center;
		gap: 6px;
		flex-shrink: 0;
	}
	.tf-editor-box {
		padding: 12px;
	}

	.mono {
		font-family: var(--font-mono);
	}

	@media (max-width: 1140px) {
		.tf-workspace {
			grid-template-columns: minmax(0, 1fr);
		}
		.tf-kpi-grid {
			grid-template-columns: repeat(2, minmax(0, 1fr));
		}
	}
	@media (max-width: 640px) {
		.tf-kpi-grid {
			grid-template-columns: minmax(0, 1fr);
		}
		.tf-row2 {
			grid-template-columns: minmax(0, 1fr);
		}
		.tf-form {
			padding: 16px;
		}
		.tf-form-foot {
			flex-direction: column;
			align-items: stretch;
		}
		.tf-foot-actions {
			justify-content: flex-end;
		}
	}
</style>
