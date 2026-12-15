<script lang="ts">
	import { Container, GitBranch, Database, FileCode, HardDrive, Network, LayoutTemplate, Globe, Zap, Code2, FolderGit2 } from '@lucide/svelte';
	import { uiStore } from '$lib/stores/ui.store';
	import type { Service } from '$lib/api/types';
	import { IconBadge, SearchInput, SectionLabel, EmptyState } from '$lib/components/ui';
	import DockerImagePanel from './resources/DockerImagePanel.svelte';
	import GitRepoPanel from './resources/GitRepoPanel.svelte';
	import DatabasePanel from './resources/DatabasePanel.svelte';
	import DockerComposePanel from './resources/DockerComposePanel.svelte';
	import VolumePanel from './resources/VolumePanel.svelte';
	import NetworkPanel from './resources/NetworkPanel.svelte';
	import TemplatePanel from './resources/TemplatePanel.svelte';
	import StaticSitePanel from './resources/StaticSitePanel.svelte';
	import EdgeFunctionPanel from './resources/EdgeFunctionPanel.svelte';
	import SandboxAppTemplatePanel from './resources/SandboxAppTemplatePanel.svelte';
	import PortalAddPanel from './resources/PortalAddPanel.svelte';

	interface Props {
		projectId: string;
		orgId: string;
		onCreated?: (service: Service) => void;
	}

	let { projectId, orgId, onCreated }: Props = $props();

	type ResourceType = 'docker' | 'git' | 'database' | 'compose' | 'static' | 'volume' | 'network' | 'template' | 'edge-function' | 'sandbox-app' | 'portal';
	type Tone = 'blue' | 'green' | 'yellow' | 'purple';

	interface ResourceMeta {
		id: ResourceType;
		label: string;
		description: string;
		icon: typeof Container;
		tone: Tone;
		group: 'Workloads & Apps' | 'Data & Storage' | 'Networking & Blueprints';
	}

	const PANELS: Record<ResourceType, { component: any; title: string }> = {
		docker:          { component: DockerImagePanel,  title: 'Docker Image' },
		git:             { component: GitRepoPanel,       title: 'Git Repository' },
		database:        { component: DatabasePanel,      title: 'Database' },
		compose:         { component: DockerComposePanel, title: 'Docker Compose' },
		static:          { component: StaticSitePanel,    title: 'Static Site' },
		volume:          { component: VolumePanel,        title: 'Volume' },
		network:         { component: NetworkPanel,       title: 'Network' },
		template:        { component: TemplatePanel,      title: 'Templates' },
		'edge-function': { component: EdgeFunctionPanel,  title: 'Edge Function' },
		'sandbox-app':   { component: SandboxAppTemplatePanel, title: 'Sandbox App' },
		portal:          { component: PortalAddPanel,     title: 'Link Project' },
	};

	const resourceTypes: ResourceMeta[] = [
		{ id: 'git',           label: 'Git Repository', description: 'Build & deploy from source',         icon: GitBranch,      tone: 'blue',   group: 'Workloads & Apps' },
		{ id: 'docker',        label: 'Docker Image',   description: 'Deploy any container image',         icon: Container,      tone: 'blue',   group: 'Workloads & Apps' },
		{ id: 'static',        label: 'Static Site',    description: 'Host HTML/CSS/JS via shared nginx',  icon: Globe,          tone: 'green',  group: 'Workloads & Apps' },
		{ id: 'edge-function', label: 'Edge Function',  description: 'Serverless functions from Git',      icon: Zap,            tone: 'yellow', group: 'Workloads & Apps' },
		{ id: 'sandbox-app',   label: 'Sandbox App',    description: 'Live coding with in-browser IDE',    icon: Code2,          tone: 'purple', group: 'Workloads & Apps' },
		{ id: 'database',      label: 'Database',       description: 'PostgreSQL, MySQL, Redis, MongoDB',  icon: Database,       tone: 'green',  group: 'Data & Storage' },
		{ id: 'volume',        label: 'Volume',         description: 'Persistent storage mount',           icon: HardDrive,      tone: 'yellow', group: 'Data & Storage' },
		{ id: 'network',       label: 'Network',        description: 'Private overlay network',            icon: Network,        tone: 'purple', group: 'Networking & Blueprints' },
		{ id: 'portal',        label: 'Project Link',   description: 'Connect to another project',         icon: FolderGit2,     tone: 'blue',   group: 'Networking & Blueprints' },
		{ id: 'compose',       label: 'Docker Compose', description: 'Import a docker-compose.yml',        icon: FileCode,       tone: 'blue',   group: 'Networking & Blueprints' },
		{ id: 'template',      label: 'Template',       description: 'Start from a pre-built stack',       icon: LayoutTemplate, tone: 'purple', group: 'Networking & Blueprints' },
	];

	let query = $state('');
	let filtered = $derived(
		query.trim()
			? resourceTypes.filter((r) => {
					const q = query.toLowerCase();
					return r.label.toLowerCase().includes(q) || r.description.toLowerCase().includes(q);
				})
			: resourceTypes
	);

	const GROUPS: ResourceMeta['group'][] = ['Workloads & Apps', 'Data & Storage', 'Networking & Blueprints'];

	function open(type: ResourceType) {
		const { component, title } = PANELS[type];
		uiStore.pushPanel({ component, props: { projectId, orgId, onCreated }, title });
	}
</script>

<div class="add-panel">
	<p class="panel-desc">Choose a resource type to deploy or connect inside this project canvas.</p>

	<SearchInput bind:value={query} placeholder="Filter resource types…" />

	{#if filtered.length === 0}
		<EmptyState message="No matching resources" sub="Try a different keyword like docker, git, or database." />
	{:else}
		{#each GROUPS as groupName}
			{@const items = filtered.filter((r) => r.group === groupName)}
			{#if items.length > 0}
				<section class="resource-group">
					<SectionLabel>{groupName}</SectionLabel>
					<div class="resource-grid">
						{#each items as rt (rt.id)}
							{@const Icon = rt.icon}
							<button class="resource-card" onclick={() => open(rt.id)}>
								<IconBadge tone={rt.tone} size={38}><Icon size={18} /></IconBadge>
								<div class="card-text">
									<span class="card-label">{rt.label}</span>
									<span class="card-desc">{rt.description}</span>
								</div>
							</button>
						{/each}
					</div>
				</section>
			{/if}
		{/each}
	{/if}
</div>

<style>
	.add-panel {
		padding: 20px;
		display: flex;
		flex-direction: column;
		gap: 18px;
		height: 100%;
		overflow-y: auto;
	}

	.panel-desc { font-size: 13.5px; color: var(--text-muted); margin: 0; line-height: 1.5; }
	.resource-group { display: flex; flex-direction: column; }
	.resource-group :global(.ui-section-label) { margin-bottom: 10px; }

	.resource-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 10px; }

	.resource-card {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: 10px;
		padding: 14px;
		background: var(--md-sys-color-surface-container-low);
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
		cursor: pointer;
		transition:
			border-color var(--transition-fast),
			background var(--transition-fast),
			transform var(--spring-fast),
			box-shadow var(--transition-fast);
		text-align: left;
		font-family: inherit;
	}

	.resource-card:hover {
		border-color: var(--accent);
		background: var(--bg-surface);
		transform: translateY(-2px);
		box-shadow: var(--shadow-sm);
	}
	.resource-card:active { transform: scale(0.98); }

	.card-text { display: flex; flex-direction: column; gap: 3px; }
	.card-label { font-size: 13.5px; font-weight: 700; color: var(--text-primary); }
	.card-desc  { font-size: 11.5px; color: var(--text-muted); line-height: 1.4; }
</style>
