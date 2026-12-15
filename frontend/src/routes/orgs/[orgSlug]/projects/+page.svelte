<script lang="ts">
	import { onMount } from 'svelte';
	import { goto, replaceState } from '$app/navigation';
	import { page } from '$app/state';
	import { api } from '$lib/api/client';
	import { authStore } from '$lib/stores/auth.store';
	import { orgStore } from '$lib/stores/org.store';
	import { projectStore } from '$lib/stores/project.store';
	import { get } from 'svelte/store';
	import type { Project } from '$lib/api/types';
	import { Plus, Package, ArrowRight, Moon, Loader } from '@lucide/svelte';
	import {
		PageHeader, Button, Modal, FormField, TextField, InlineAlert,
		EmptyState, Spinner, Avatar, LabelChips, Badge, SearchInput
	} from '$lib/components/ui';

	let orgSlug = $derived(page.params.orgSlug ?? '');

	let storeState = $state(get(projectStore));
	let orgState = $state(get(orgStore));

	$effect(() => {
		const unsub = projectStore.subscribe((s) => (storeState = s));
		return unsub;
	});

	$effect(() => {
		const unsub = orgStore.subscribe((s) => (orgState = s));
		return unsub;
	});

	let currentOrg = $derived(
		orgState.activeOrg ??
			orgState.organizations.find((o) => o.slug === orgSlug || o.id === orgSlug) ??
			null
	);

	let projects = $derived(storeState.projects);
	let loading = $derived(storeState.isLoading);

	let searchQuery = $state('');
	let filteredProjects = $derived(
		searchQuery.trim()
			? projects.filter((p) => {
					const q = searchQuery.toLowerCase();
					return p.name.toLowerCase().includes(q) || p.slug.toLowerCase().includes(q);
				})
			: projects
	);

	let fetchError = $state('');

	// New project modal
	let showModal = $state(false);
	let newProjectName = $state('');
	let newProjectSlug = $state('');
	let creating = $state(false);
	let createError = $state('');
	let createForm = $state<HTMLFormElement>();

	$effect(() => {
		newProjectSlug = newProjectName
			.toLowerCase()
			.replace(/\s+/g, '-')
			.replace(/[^a-z0-9-]/g, '');
	});

	onMount(() => {
		const auth = get(authStore);
		if (!auth.token) {
			goto('/login');
			return;
		}
		if (page.url.searchParams.get('new') === '1') {
			openModal();
			const url = new URL(page.url);
			url.searchParams.delete('new');
			replaceState(url, page.state);
		}
	});

	async function handleCreateProject(e: SubmitEvent) {
		e.preventDefault();
		createError = '';
		creating = true;

		try {
			const res = await api.createProject(currentOrg?.id ?? orgSlug, newProjectName, newProjectSlug);

			if (res.error || !res.data) {
				createError = res.error?.message ?? 'Failed to create project.';
				return;
			}

			projectStore.addProject(res.data);
			closeModal();
			goto(`/orgs/${orgSlug}/projects/${res.data.slug}`);
		} finally {
			creating = false;
		}
	}

	function openModal() {
		newProjectName = '';
		newProjectSlug = '';
		createError = '';
		showModal = true;
	}

	function closeModal() {
		showModal = false;
		newProjectName = '';
		newProjectSlug = '';
		createError = '';
	}

	function goToProject(project: Project) {
		projectStore.setActiveProject(project);
		goto(`/orgs/${orgSlug}/projects/${project.slug}`);
	}

	const AVATAR_TONES = ['blue', 'green', 'yellow', 'red', 'purple'] as const;
	function projectTone(name: string) {
		let h = 0;
		for (let i = 0; i < name.length; i++) h = (h * 31 + name.charCodeAt(i)) & 0xffff;
		return AVATAR_TONES[h % AVATAR_TONES.length];
	}
</script>

<div class="projects-scroll">
	<div class="projects-inner">
		<PageHeader
			eyebrow={currentOrg?.name ?? 'Workspace'}
			title="Projects"
			subtitle="Open a project canvas to orchestrate services, volumes, networks, and domains."
		>
			{#snippet actions()}
				<LabelChips labels={currentOrg?.labels} integration={currentOrg?.integration} compact />
				<Button onclick={openModal}>
					<Plus size={15} />
					New Project
				</Button>
			{/snippet}
		</PageHeader>

		{#if !loading && projects.length > 0}
			<div class="projects-toolbar">
				<div class="projects-search">
					<SearchInput bind:value={searchQuery} placeholder="Filter projects…" />
				</div>
				<Badge tone="neutral">{filteredProjects.length} of {projects.length}</Badge>
			</div>
		{/if}

		{#if fetchError}
			<div role="alert"><InlineAlert tone="error">{fetchError}</InlineAlert></div>
		{/if}

		{#if loading}
			<div class="loading-wrap">
				<Spinner size={20} />
				Loading projects…
			</div>
		{:else if projects.length === 0}
			<div class="empty-wrap">
				<EmptyState message="No projects yet" sub="Create your first project to start deploying services">
					{#snippet icon()}<Package size={28} />{/snippet}
					{#snippet action()}
						<Button onclick={openModal}>
							<Plus size={15} />
							New Project
						</Button>
					{/snippet}
				</EmptyState>
			</div>
		{:else if filteredProjects.length === 0}
			<EmptyState message="No matching projects" sub="Try another search query." />
		{:else}
			<div class="project-grid">
				{#each filteredProjects as project (project.id)}
					<button class="project-card" onclick={() => goToProject(project)}>
						<div class="project-top">
							<Avatar initials={project.name[0] ?? '?'} tone={projectTone(project.name)} size={44} />
							<span class="project-arrow"><ArrowRight size={15} /></span>
						</div>
						<div class="project-text">
							<div class="project-name">{project.name}</div>
							<div class="project-slug">{project.slug}</div>
							<LabelChips labels={project.labels} />
							{#if project.state === 'dormant' || project.state === 'waking'}
								<div class="project-state">
									<Badge tone={project.state === 'waking' ? 'blue' : 'neutral'}>
										{#if project.state === 'waking'}
											<Loader size={11} /> Waking
										{:else}
											<Moon size={11} /> Sleeping
										{/if}
									</Badge>
								</div>
							{/if}
						</div>
					</button>
				{/each}
			</div>
		{/if}
	</div>
</div>

<Modal bind:open={showModal} title="New Project">
	{#if createError}
		<div role="alert"><InlineAlert tone="error">{createError}</InlineAlert></div>
	{/if}

	<form class="create-form" bind:this={createForm} onsubmit={handleCreateProject}>
		<FormField label="Project Name" for="project-name">
			<TextField
				id="project-name"
				type="text"
				placeholder="My Project"
				bind:value={newProjectName}
				required
			/>
		</FormField>

		<FormField label="Slug" for="project-slug" hint="Lowercase letters, numbers, and hyphens only">
			<TextField
				id="project-slug"
				type="text"
				placeholder="my-project"
				bind:value={newProjectSlug}
				required
				pattern="[a-z0-9-]+"
			/>
		</FormField>
	</form>

	{#snippet footer()}
		<Button variant="ghost" onclick={closeModal} disabled={creating}>Cancel</Button>
		<Button onclick={() => createForm?.requestSubmit()} disabled={creating || !newProjectName.trim()}>
			{#if creating}
				<Spinner size={14} tone="current" />
				Creating…
			{:else}
				Create Project
			{/if}
		</Button>
	{/snippet}
</Modal>

<style>
	.projects-scroll {
		padding: 32px;
		overflow-y: auto;
		overflow-x: hidden;
		width: 100%;
		max-width: 100%;
		min-width: 0;
		flex: 1;
		min-height: 0;
		height: 100%;
	}
	.projects-inner {
		max-width: 1080px;
		margin: 0 auto;
		width: 100%;
		min-width: 0;
		display: flex;
		flex-direction: column;
		gap: 18px;
	}
	.projects-inner :global(.ui-page-header) { margin-bottom: 4px; }

	.projects-toolbar {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		flex-wrap: wrap;
	}
	.projects-search { width: 300px; max-width: 100%; }

	.loading-wrap {
		display: flex; align-items: center; justify-content: center;
		padding: 80px 0; gap: 12px; color: var(--text-muted); font-size: 14px;
	}
	.empty-wrap { padding: 24px 0; }

	.project-grid {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(250px, 1fr));
		gap: 16px;
	}
	.project-card {
		width: 100%;
		text-align: left;
		cursor: pointer;
		display: flex;
		flex-direction: column;
		gap: 14px;
		padding: 20px;
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
		font-family: inherit;
		color: inherit;
		box-shadow: var(--shadow-sm);
		transition:
			border-color var(--transition-fast),
			transform var(--spring-fast),
			box-shadow var(--transition-fast);
	}
	.project-card:hover {
		border-color: var(--accent);
		transform: translateY(-2px);
		box-shadow: var(--shadow-md);
	}
	.project-card:active { transform: scale(0.985); }
	.project-top { display: flex; align-items: center; justify-content: space-between; }
	.project-arrow {
		width: 30px; height: 30px; border-radius: var(--radius-full);
		background: var(--md-sys-color-surface-container);
		color: var(--text-muted);
		display: inline-flex; align-items: center; justify-content: center;
		transition: background var(--transition-fast), color var(--transition-fast);
	}
	.project-card:hover .project-arrow {
		background: var(--md-sys-color-primary-container);
		color: var(--md-sys-color-on-primary-container);
	}
	.project-text { min-width: 0; display: flex; flex-direction: column; gap: 4px; }
	.project-name { font-size: 15.5px; font-weight: 700; color: var(--text-primary); overflow-wrap: anywhere; }
	.project-slug { font-size: 12px; color: var(--text-muted); font-family: var(--font-mono); margin-bottom: 4px; }
	.project-state { margin-top: 4px; }
	.create-form { display: flex; flex-direction: column; gap: 16px; }

	@media (max-width: 639px) {
		.projects-scroll { padding: 16px 14px 32px; }
		.projects-search { width: 100%; }
	}
</style>
