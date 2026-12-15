<script lang="ts">
	import { page } from '$app/state';
	import { goto } from '$app/navigation';
	import { api } from '$lib/api/client';
	import { orgStore } from '$lib/stores/org.store';
	import { projectStore } from '$lib/stores/project.store';
	import {
		FolderOpen, Server, Activity, Users, Plus, ArrowRight,
		Zap, GitBranch, Box, Settings, ChevronRight,
		CheckCircle2, XCircle, Clock
	} from '@lucide/svelte';
	import {
		HeroCard, StatCard, Card, ListRow, ActivityList, Button, EmptyState,
		Badge, Avatar, Skeleton, Spinner, SectionLabel, IconBadge
	} from '$lib/components/ui';
	import type { Deployment, Project, Service } from '$lib/api/types';

	let orgSlug = $derived(page.params.orgSlug ?? '');
	let org     = $derived($orgStore.activeOrg);
	let projects = $derived($projectStore.projects);

	type RichDeployment = Deployment & { serviceName: string; projectName: string; projectSlug: string };

	let recentDeployments = $state<RichDeployment[]>([]);
	let allServices       = $state<Service[]>([]);
	let memberCount       = $state(0);
	let servicesByProject = $state<Record<string, Service[]>>({});
	let loading           = $state(true);

	let totalServices   = $derived(allServices.length);
	let runningServices = $derived(allServices.filter((s) => s.status === 'running').length);
	let failedServices  = $derived(allServices.filter((s) => s.status === 'failed').length);
	let successDeploys  = $derived(recentDeployments.filter((d) => d.status === 'success').length);

	async function fetchStats(activeOrgId: string, projectsList: Project[]) {
		loading = true;
		try {
			const membersRes = await api.getMembers(activeOrgId);
			if (membersRes.data) memberCount = membersRes.data.length;

			const svcs: Service[] = [];
			const deploys: RichDeployment[] = [];
			const byProject: Record<string, Service[]> = {};

			await Promise.all(
				projectsList.slice(0, 10).map(async (p: Project) => {
					const svcsRes = await api.getServices(p.id);
					const pSvcs = svcsRes.data ?? [];
					svcs.push(...pSvcs);
					byProject[p.id] = pSvcs;

					await Promise.all(
						pSvcs.slice(0, 4).map(async (svc) => {
							const depRes = await api.getDeployments(svc.id);
							const recent = (depRes.data ?? []).slice(0, 2);
							deploys.push(...recent.map((d) => ({
								...d,
								serviceName: svc.name,
								projectName: p.name,
								projectSlug: p.slug,
							})));
						})
					);
				})
			);

			allServices = svcs;
			servicesByProject = byProject;
			recentDeployments = deploys
				.sort((a, b) => new Date(b.created_at).getTime() - new Date(a.created_at).getTime())
				.slice(0, 8);
		} catch (err) {
			console.error('Failed to fetch homepage stats:', err);
		} finally {
			loading = false;
		}
	}

	$effect(() => {
		const activeOrgId = org?.id;
		const projectsList = projects;
		if (activeOrgId) {
			void fetchStats(activeOrgId, projectsList);
		}
	});

	function statusTone(status: string): 'green' | 'red' | 'blue' | 'yellow' {
		switch (status) {
			case 'success': return 'green';
			case 'failed':  return 'red';
			case 'running': return 'blue';
			default:        return 'yellow';
		}
	}

	function timeAgo(dateStr: string | null | undefined): string {
		if (!dateStr) return '';
		const diff = Date.now() - new Date(dateStr).getTime();
		const m = Math.floor(diff / 60000);
		if (m < 1)  return 'just now';
		if (m < 60) return `${m}m ago`;
		const h = Math.floor(m / 60);
		if (h < 24) return `${h}h ago`;
		return `${Math.floor(h / 24)}d ago`;
	}

	const AVATAR_TONES = ['blue', 'green', 'yellow', 'red', 'purple'] as const;
	function projectTone(name: string) {
		let h = 0;
		for (let i = 0; i < name.length; i++) h = (h * 31 + name.charCodeAt(i)) & 0xffff;
		return AVATAR_TONES[h % AVATAR_TONES.length];
	}
</script>

<div class="dash">
	<div class="dash-inner">
		<HeroCard
			eyebrow="Organization Overview"
			title={org?.name ?? 'Organization'}
			subtitle="{projects.length} project{projects.length !== 1 ? 's' : ''} · {totalServices} service{totalServices !== 1 ? 's' : ''}{runningServices > 0 ? ` · ${runningServices} running` : ''}"
		>
			{#snippet leading()}
				<Avatar initials={org?.name?.charAt(0) ?? '?'} size={54} />
			{/snippet}
			{#snippet actions()}
				<Button href="/orgs/{orgSlug}/projects?new=1">
					<Plus size={15} />
					New Project
				</Button>
				<Button variant="tonal" href="/orgs/{orgSlug}/settings">
					<Settings size={15} />
					Settings
				</Button>
				<Button variant="secondary" href="/orgs/{orgSlug}/logs">
					<Activity size={15} />
					Live Logs
				</Button>
			{/snippet}
		</HeroCard>

		<!-- Stat cards -->
		<div class="stats-grid">
			<a class="stat-link" href="/orgs/{orgSlug}/projects">
				<StatCard tone="blue" value={projects.length} label="Projects" sub="Active workspaces">
					{#snippet icon()}<FolderOpen size={18} />{/snippet}
				</StatCard>
			</a>

			<StatCard
				tone="green"
				value={loading ? '—' : totalServices}
				label="Services"
				sub={loading ? 'Loading…' : `${runningServices} running${failedServices > 0 ? ` · ${failedServices} failed` : ''}`}
			>
				{#snippet icon()}<Server size={18} />{/snippet}
			</StatCard>

			<a class="stat-link" href="/orgs/{orgSlug}/settings/deployments">
				<StatCard
					tone="yellow"
					value={loading ? '—' : recentDeployments.length}
					label="Recent Deployments"
					sub={loading ? 'Loading…' : `${successDeploys} succeeded`}
				>
					{#snippet icon()}<Activity size={18} />{/snippet}
				</StatCard>
			</a>

			<a class="stat-link" href="/orgs/{orgSlug}/settings/members" aria-label="Members: manage team">
				<StatCard tone="purple" value={memberCount || '—'} label="Team Members" sub="Manage roles & access">
					{#snippet icon()}<Users size={18} />{/snippet}
				</StatCard>
			</a>
		</div>

		<!-- Main grid -->
		<div class="main-grid">
			<!-- Projects showcase -->
			<Card padding="0">
				<div class="panel-header">
					<span class="panel-title">
						<IconBadge tone="blue" size={28}><FolderOpen size={14} /></IconBadge>
						Projects
					</span>
					<Button variant="tonal" size="sm" href="/orgs/{orgSlug}/projects">
						View all <ArrowRight size={13} />
					</Button>
				</div>

				{#if projects.length === 0}
					<EmptyState message="No projects yet" sub="Create your first project to deploy services, databases, or static sites.">
						{#snippet icon()}<FolderOpen size={26} />{/snippet}
						{#snippet action()}
							<Button size="sm" href="/orgs/{orgSlug}/projects?new=1">
								<Plus size={14} /> Create first project
							</Button>
						{/snippet}
					</EmptyState>
				{:else}
					<div class="project-grid">
						{#each projects.slice(0, 6) as project (project.id)}
							{@const pSvcs = servicesByProject[project.id] ?? []}
							{@const running = pSvcs.filter((s) => s.status === 'running').length}
							<a class="project-card" href="/orgs/{orgSlug}/projects/{project.slug}">
								<div class="project-card-top">
									<Avatar initials={project.name.split(/\s+/).map((w) => w[0]).join('')} tone={projectTone(project.name)} size={38} />
									<span class="project-chevron"><ChevronRight size={15} /></span>
								</div>
								<div class="project-card-body">
									<span class="project-name">{project.name}</span>
									<span class="project-slug">{project.slug}</span>
								</div>
								<div class="project-card-footer">
									<span class="project-stat">
										<Box size={12} />
										{loading ? '…' : pSvcs.length} service{pSvcs.length !== 1 ? 's' : ''}
									</span>
									{#if running > 0}
										<Badge tone="green">{running} up</Badge>
									{/if}
								</div>
							</a>
						{/each}
					</div>
				{/if}
			</Card>

			<!-- Right column -->
			<div class="right-col">
				<section>
					<div class="section-head">
						<SectionLabel><Activity size={13} /> Recent Deployments</SectionLabel>
						{#if loading}<Spinner size={14} />{/if}
					</div>

					{#if loading}
						<div class="skeleton-list">
							{#each [1, 2, 3, 4] as _}
								<Skeleton variant="row" />
							{/each}
						</div>
					{:else if recentDeployments.length === 0}
						<Card padding="0">
							<EmptyState message="No deployments yet" sub="Deploy a service to see activity here.">
								{#snippet icon()}<Activity size={24} />{/snippet}
							</EmptyState>
						</Card>
					{:else}
						<ActivityList>
							{#each recentDeployments as dep (dep.id)}
								<ListRow
									iconTone={statusTone(dep.status)}
									title={dep.serviceName}
									meta="{dep.projectName} · {dep.source_ref}"
									onclick={() => goto(`/orgs/${orgSlug}/projects/${dep.projectSlug}`)}
								>
									{#snippet icon()}
										{#if dep.status === 'success'}<CheckCircle2 size={15} />
										{:else if dep.status === 'failed'}<XCircle size={15} />
										{:else if dep.status === 'running'}<Activity size={15} />
										{:else}<Clock size={15} />{/if}
									{/snippet}
									{#snippet trailing()}
										<span class="dep-right">
											<Badge tone={statusTone(dep.status)}>{dep.status}</Badge>
											<span class="dep-time">{timeAgo(dep.created_at)}</span>
										</span>
									{/snippet}
								</ListRow>
							{/each}
						</ActivityList>
					{/if}
				</section>

				<section>
					<SectionLabel><Zap size={13} /> Quick Actions</SectionLabel>
					<div class="qa-grid">
						<a class="qa-tile" href="/orgs/{orgSlug}/projects?new=1">
							<IconBadge tone="blue" size={34}><Plus size={16} /></IconBadge>
							<span class="qa-title">New Project</span>
							<span class="qa-desc">Launch a service canvas</span>
						</a>
						<a class="qa-tile" href="/orgs/{orgSlug}/settings/members">
							<IconBadge tone="purple" size={34}><Users size={16} /></IconBadge>
							<span class="qa-title">Invite Member</span>
							<span class="qa-desc">Grant team permissions</span>
						</a>
						<a class="qa-tile" href="/orgs/{orgSlug}/settings/providers">
							<IconBadge tone="green" size={34}><GitBranch size={16} /></IconBadge>
							<span class="qa-title">Git Providers</span>
							<span class="qa-desc">GitHub &amp; GitLab OAuth</span>
						</a>
						<a class="qa-tile" href="/orgs/{orgSlug}/settings">
							<IconBadge tone="yellow" size={34}><Settings size={16} /></IconBadge>
							<span class="qa-title">Org Settings</span>
							<span class="qa-desc">Domains, keys &amp; audit</span>
						</a>
					</div>
				</section>
			</div>
		</div>
	</div>
</div>

<style>
	.dash {
		padding: 28px 32px 48px;
		height: 100%;
		overflow-y: auto;
		overflow-x: hidden;
		width: 100%;
		max-width: 100%;
		min-width: 0;
	}
	.dash-inner {
		max-width: 1160px;
		margin: 0 auto;
		display: flex;
		flex-direction: column;
		gap: 22px;
	}

	.stats-grid {
		display: grid;
		grid-template-columns: repeat(4, 1fr);
		gap: 14px;
	}
	@media (max-width: 960px) {
		.stats-grid { grid-template-columns: repeat(2, 1fr); }
	}
	.stat-link { text-decoration: none; display: block; border-radius: var(--radius-lg); }
	.stat-link:hover :global(.ui-stat-card) {
		border-color: var(--accent);
		transform: translateY(-2px);
		box-shadow: var(--shadow-md);
	}

	.main-grid {
		display: grid;
		grid-template-columns: 1fr 400px;
		gap: 20px;
		align-items: start;
	}
	@media (max-width: 1080px) {
		.main-grid { grid-template-columns: 1fr; }
	}

	.right-col { display: flex; flex-direction: column; gap: 20px; }

	.panel-header {
		display: flex;
		align-items: center;
		justify-content: space-between;
		padding: 14px 18px;
		border-bottom: 1px solid var(--border);
	}
	.panel-title {
		display: flex;
		align-items: center;
		gap: 10px;
		font-size: 15px;
		font-weight: 700;
		color: var(--text-primary);
	}

	.section-head { display: flex; align-items: center; justify-content: space-between; }
	.skeleton-list { display: flex; flex-direction: column; gap: 8px; }

	.project-grid {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(210px, 1fr));
		gap: 12px;
		padding: 16px;
	}
	.project-card {
		display: flex;
		flex-direction: column;
		gap: 12px;
		padding: 16px;
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
		background: var(--md-sys-color-surface-container-low);
		text-decoration: none;
		color: inherit;
		transition:
			background var(--transition-fast),
			border-color var(--transition-fast),
			transform var(--spring-fast),
			box-shadow var(--transition-fast);
	}
	.project-card:hover {
		background: var(--bg-surface);
		border-color: var(--accent);
		transform: translateY(-2px);
		box-shadow: var(--shadow-md);
	}
	.project-card-top { display: flex; align-items: center; justify-content: space-between; }
	.project-chevron {
		width: 28px; height: 28px; border-radius: var(--radius-full);
		display: inline-flex; align-items: center; justify-content: center;
		color: var(--text-dim);
		transition: background var(--transition-fast), color var(--transition-fast);
	}
	.project-card:hover .project-chevron {
		background: var(--md-sys-color-primary-container);
		color: var(--md-sys-color-on-primary-container);
	}
	.project-card-body { display: flex; flex-direction: column; gap: 2px; min-width: 0; }
	.project-name { font-size: 14.5px; font-weight: 700; color: var(--text-primary); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
	.project-slug { font-family: var(--font-mono); font-size: 11px; color: var(--text-muted); }
	.project-card-footer { display: flex; align-items: center; justify-content: space-between; margin-top: auto; }
	.project-stat { display: flex; align-items: center; gap: 5px; font-size: 12px; color: var(--text-muted); font-weight: 500; }

	.dep-right { display: flex; flex-direction: column; align-items: flex-end; gap: 4px; }
	.dep-time { font-size: 11px; color: var(--text-dim); }

	.qa-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 10px; }
	.qa-tile {
		display: flex;
		flex-direction: column;
		gap: 6px;
		padding: 14px;
		border-radius: var(--radius-lg);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		text-decoration: none;
		box-shadow: var(--shadow-sm);
		transition: border-color var(--transition-fast), transform var(--spring-fast), box-shadow var(--transition-fast);
	}
	.qa-tile:hover {
		border-color: var(--accent);
		transform: translateY(-2px);
		box-shadow: var(--shadow-md);
	}
	.qa-title { font-size: 13px; font-weight: 700; color: var(--text-primary); margin-top: 2px; }
	.qa-desc { font-size: 11.5px; color: var(--text-muted); }

	@media (max-width: 639px) {
		.dash { padding: 16px 14px 32px; }
		.stats-grid { grid-template-columns: 1fr 1fr; }
		.qa-grid { grid-template-columns: 1fr; }
	}
</style>
