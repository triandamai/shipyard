<script lang="ts">
	import { SvelteFlow, Controls, Background, MiniMap, Panel, SelectionMode, type NodeTypes, type Node } from '@xyflow/svelte';
	import '@xyflow/svelte/dist/style.css';
	import { Plus, ChevronDown, RefreshCw, Settings2, ShieldOff, MousePointerSquareDashed, Hand, Workflow, Sparkles, Moon } from '@lucide/svelte';
	import { goto } from '$app/navigation';
	import { Button, Badge, Spinner, EmptyState, Dropdown, InlineAlert, SegmentedButtons } from '$lib/components/ui';

	import { page } from '$app/state';
	import { api } from '$lib/api/client';
	import { topologyStore } from '$lib/stores/topology.store';
	import { projectStore } from '$lib/stores/project.store';
	import { orgStore } from '$lib/stores/org.store';
	import { uiStore } from '$lib/stores/ui.store';
	import { toastStore } from '$lib/stores/toast.store';
	import { subscribeToTopology } from '$lib/mqtt/subscriptions';
	import { eventBus } from '$lib/mqtt/eventBus';
	import type { Topology, MqttPayload, Project } from '$lib/api/types';
	import { isAdminRole, hasProjectAccess, hasProjectEditAccess } from '$lib/auth/permissions';

	import ServiceNode from '$lib/flows/ServiceNode.svelte';
	import NetworkNode from '$lib/flows/NetworkNode.svelte';
	import VolumeNode from '$lib/flows/VolumeNode.svelte';
	import DomainNode from '$lib/flows/DomainNode.svelte';
	import StaticSiteNode from '$lib/flows/StaticSiteNode.svelte';
	import PortalNode from '$lib/flows/PortalNode.svelte';
	import AddResourceNode from '$lib/flows/AddResourceNode.svelte';
	import EdgeFunctionNode from '$lib/flows/EdgeFunctionNode.svelte';
	import SandboxAppNode from '$lib/flows/SandboxAppNode.svelte';
	import ServiceDetailPanel from '$lib/panels/ServiceDetailPanel.svelte';
	import NetworkDetailPanel from '$lib/panels/NetworkDetailPanel.svelte';
	import VolumeDetailPanel from '$lib/panels/VolumeDetailPanel.svelte';
	import StaticSiteDetailPanel from '$lib/panels/StaticSiteDetailPanel.svelte';
	import AddResourcePanel from '$lib/panels/AddResourcePanel.svelte';
	import EdgeFunctionDetailPanel from '$lib/panels/EdgeFunctionDetailPanel.svelte';
	import SandboxAppDetailPanel from '$lib/panels/SandboxAppDetailPanel.svelte';

	let orgSlug = $derived(page.params.orgSlug ?? '');
	let projectSlug = $derived(page.params.projectSlug ?? '');

	// Resolve UUIDs from slugs for API calls and MQTT topics
	let orgId = $derived($orgStore.activeOrg?.id ?? '');
	let projectId = $derived(
		$projectStore.projects.find((p) => p.slug === projectSlug)?.id ?? ''
	);

	// ── Permission gates ───────────────────────────────────────────────────────
	let myRole       = $derived($orgStore.myMembership?.role ?? null);
	let myPerms      = $derived($orgStore.myMembership?.permissions ?? []);
	let memberLoaded = $derived($orgStore.membershipLoaded ?? false);

	// Admins/owners always have full access.
	// Regular members need either an org-level projects:read permission or a
	// project-scoped shipyard:<orgId>:<projectId>:* permission.
	let canViewProject = $derived(hasProjectAccess(myRole, myPerms, orgId, projectId));
	let canEditProject = $derived(hasProjectEditAccess(myRole, myPerms, orgId, projectId));

	// ── Dormancy ───────────────────────────────────────────────────────────────
	// The project record carries `state`; the store copy goes stale, so we read it
	// fresh here and poll every 3s while a wake is in flight.
	let projectInfo = $state<Project | null>(null);
	let waking = $state(false);
	let wakeError = $state<string | null>(null);
	let wakePosting = $state(false);
	const WAKE_FAIL_MSG = 'Wake did not complete. Try again.';
	const WAKE_TIMEOUT_MS = 3 * 60 * 1000;
	let wakeInFlight = $derived((waking || projectInfo?.state === 'waking') && !wakeError);
	let isDormant = $derived(projectInfo?.state === 'dormant' || projectInfo?.state === 'waking' || waking || !!wakeError);

	async function refreshProject() {
		if (!orgId || !projectId) return;
		try {
			const res = await api.getProject(orgId, projectId);
			if (res.data) projectInfo = res.data;
		} catch {
			/* transient; the next poll retries */
		}
	}

	async function wakeEnv() {
		wakeError = null;
		waking = true;
		wakePosting = true;
		try {
			const res = await api.wakeProject(projectId);
			if (res.data?.state === 'running') {
				waking = false;
				await refreshProject();
			}
		} catch (e) {
			waking = false;
			wakeError = e instanceof Error ? e.message : 'Failed to wake the environment';
		} finally {
			wakePosting = false;
		}
	}

	$effect(() => {
		if (orgId && projectId) void refreshProject();
	});

	// Starts once when a wake is in flight (the condition is a boolean, so polls
	// don't re-create the interval); stops on success, failure, timeout or destroy.
	$effect(() => {
		if (!wakeInFlight) return;
		const startedAt = Date.now();
		const timer = setInterval(async () => {
			await refreshProject();
			const st = projectInfo?.state;
			if (st === 'running') {
				waking = false;
				syncTopology(orgId, projectId);
			} else if ((st === 'dormant' && !wakePosting) || Date.now() - startedAt > WAKE_TIMEOUT_MS) {
				// The server only reports dormant again if the background wake failed;
				// until the wake POST has answered (202), dormant is just the old state.
				waking = false;
				wakeError = WAKE_FAIL_MSG;
			}
		}, 3000);
		return () => clearInterval(timer);
	});

	let isLoading = $state(true);
	let error = $state<string | null>(null);
	let interactionMode = $state<'pan' | 'select'>('pan');

	// SvelteFlow requires $state.raw for both arrays — deep reactivity causes
	// internal mutation warnings and performance issues inside the flow library.
	let nodes = $state.raw<Node[]>([]);
	let edges = $state.raw<import('@xyflow/svelte').Edge[]>([]);

	// Keep local arrays in sync with topology store
	$effect(() => {
		const rawNodes = $topologyStore.flowNodes;
		if (rawNodes.length === 0) {
			nodes = [
				{
					id: 'add_resource_virtual',
					type: 'add_resource',
					position: { x: 350, y: 180 },
					draggable: false,
					selectable: true,
					data: {}
				}
			];
		} else {
			nodes = rawNodes;
		}
	});
	$effect(() => {
		edges = $topologyStore.flowEdges;
	});

	const nodeTypes: NodeTypes = {
		service:       ServiceNode as any,
		network:       NetworkNode as any,
		volume:        VolumeNode as any,
		domain:        DomainNode as any,
		static_site:   StaticSiteNode as any,
		portal:        PortalNode as any,
		add_resource:  AddResourceNode as any,
		edge_function: EdgeFunctionNode as any,
		sandbox_app:   SandboxAppNode as any,
	};

	function openAddResource() {
		uiStore.pushPanel({
			component: AddResourcePanel,
			props: { projectId, orgId, onCreated: () => syncTopology(orgId, projectId) },
			title: 'Add Resource'
		});
	}

	function handleNodeClick({ node, event }: { node: Node; event: MouseEvent | TouchEvent }) {
		if (node.type === 'add_resource') {
			openAddResource();
		} else if (node.type === 'service') {
			const serviceId = node.id.replace(/^svc_/, '');
			const target = event.target instanceof Element ? event.target : null;
			let initialTab: 'replicas' | 'volumes' | 'domains' | undefined;
			if (target?.closest('.replica-stack-peek')) initialTab = 'replicas';
			uiStore.pushPanel({
				key: `service:${serviceId}`,
				component: ServiceDetailPanel,
				props: {
					serviceId,
					projectId,
					orgId,
					initialTab,
					onDeleted: () => {
						uiStore.popPanel();
						syncTopology(orgId, projectId);
					}
				},
				title: (node.data?.name as string) || 'Service'
			});
		} else if (node.type === 'domain') {
			const serviceId = ((node.data?.service_id as string) ?? node.id).replace(/^dom_svc_/, '').replace(/^svc_/, '');
			uiStore.pushPanel({
				key: `service:${serviceId}`,
				component: ServiceDetailPanel,
				props: {
					serviceId,
					projectId,
					orgId,
					initialTab: 'domains',
					onDeleted: () => {
						uiStore.popPanel();
						syncTopology(orgId, projectId);
					}
				},
				title: 'Domains'
			});
		} else if (node.type === 'volume') {
			const isServiceVolume = node.id.startsWith('vol_svc_') || Boolean(node.data?.service_id);
			if (isServiceVolume) {
				const serviceId = ((node.data?.service_id as string) ?? node.id).replace(/^vol_svc_/, '').replace(/^svc_/, '');
				uiStore.pushPanel({
					key: `service:${serviceId}`,
					component: ServiceDetailPanel,
					props: {
						serviceId,
						projectId,
						orgId,
						initialTab: 'volumes',
						onDeleted: () => {
							uiStore.popPanel();
							syncTopology(orgId, projectId);
						}
					},
					title: 'Volumes'
				});
			} else {
				const volumeId = node.id.replace(/^vol_/, '');
				uiStore.pushPanel({
					key: `volume:${volumeId}`,
					component: VolumeDetailPanel,
					props: {
						volumeId,
						projectId,
						onDeleted: () => syncTopology(orgId, projectId),
					},
					title: (node.data?.name as string) || 'Volume'
				});
			}
		} else if (node.type === 'network') {
			const networkId = node.id.replace(/^net_/, '');
			uiStore.pushPanel({
				key: `network:${networkId}`,
				component: NetworkDetailPanel,
				props: {
					networkId,
					projectId,
					onDeleted: () => syncTopology(orgId, projectId),
				},
				title: (node.data?.name as string) || 'Network'
			});
		} else if (node.type === 'volume') {
			const volumeId = node.id.replace(/^vol_/, '');
			uiStore.pushPanel({
				key: `volume:${volumeId}`,
				component: VolumeDetailPanel,
				props: {
					volumeId,
					projectId,
					onDeleted: () => syncTopology(orgId, projectId),
				},
				title: (node.data?.name as string) || 'Volume'
			});
		} else if (node.type === 'static_site') {
			const serviceId = node.id.replace(/^svc_/, '');
			uiStore.pushPanel({
				key: `static_site:${serviceId}`,
				component: StaticSiteDetailPanel,
				props: {
					serviceId,
					projectId,
					orgId,
					onDeployed: () => syncTopology(orgId, projectId),
					onDeleted:  () => syncTopology(orgId, projectId),
				},
				title: (node.data?.name as string) || 'Static Site'
			});
		} else if (node.type === 'edge_function') {
			const groupId = (node.data?.group_id as string) ?? node.id.replace(/^efg_/, '');
			uiStore.pushPanel({
				key: `edge_fn:${groupId}`,
				component: EdgeFunctionDetailPanel,
				props: {
					groupId,
					orgId,
					projectId,
					onDeleted: () => {
						uiStore.popPanel();
						syncTopology(orgId, projectId);
					},
				},
				title: (node.data?.repo_name as string) || 'Edge Functions',
			});
		} else if (node.type === 'sandbox_app') {
			const serviceId = node.id.replace(/^svc_/, '');
			uiStore.pushPanel({
				key: `sandbox_app:${serviceId}`,
				component: SandboxAppDetailPanel,
				props: {
					serviceId,
					projectId,
					orgSlug,
					projectSlug,
					onDeleted: () => syncTopology(orgId, projectId)
				},
				title: (node.data?.name as string) || 'App'
			});
		} else if (node.type === 'portal') {
			// Handled by the node component with confirmation dialog
			return;
		}
	}

	// ── Node position persistence ──────────────────────────────────────────────
	// Collect every node's current canvas position and debounce-save to the DB.
	// 800 ms after the last drag-stop or layout adjustment, one PATCH request is sent.
	let _saveTimer: ReturnType<typeof setTimeout> | null = null;

	function persistPositions(positions: Record<string, { x: number; y: number }>) {
		if (!orgId || !projectId || !canEditProject) return;
		if (_saveTimer) clearTimeout(_saveTimer);

		_saveTimer = setTimeout(async () => {
			const res = await api.patchNodePositions(orgId, projectId, positions);
			if (!res.error) {
				projectStore.updateNodePositions(projectId, positions);
				for (const [id, pos] of Object.entries(positions)) {
					topologyStore.updateNodePosition(id, pos.x, pos.y);
				}
			}
		}, 800);
	}

	function handleNodeDragStop(_: { targetNode: Node | null; nodes: Node[]; event: MouseEvent | TouchEvent }) {
		if (!orgId || !projectId || !canEditProject) return;

		// Immediately update the store and LocalStorage for all dragged nodes
		for (const n of _.nodes) {
			topologyStore.updateNodePosition(n.id, n.position.x, n.position.y);
		}

		const positions: Record<string, { x: number; y: number }> = {};
		for (const n of nodes) positions[n.id] = n.position;
		persistPositions(positions);
	}

	/**
	 * Connection handler triggered when user connects handles in the canvas.
	 * 1. Checks node types and invokes the backend attachment API (Network / Volume).
	 * 2. Adds the edge to SvelteFlow.
	 * 3. Auto-positions the target node nearby the source node avoiding collisions.
	 * 4. Persists the new positions.
	 */
	async function handleConnect(connection: import('@xyflow/svelte').Connection) {
		if (!canEditProject || !orgId || !projectId) return;
		const { source, target } = connection;
		if (!source || !target || source === target) return;

		// Attach service ↔ network or service ↔ volume
		if (source.startsWith('svc_') && target.startsWith('net_')) {
			const serviceId = source.replace(/^svc_/, '');
			const networkId = target.replace(/^net_/, '');
			const res = await api.attachNetwork(projectId, networkId, serviceId);
			if (res.error) {
				toastStore.add({ type: 'error', title: 'Failed to attach network', message: res.error.message });
				return;
			}
			toastStore.add({ type: 'success', title: 'Network Attached', message: 'Service attached to network and auto-positioned nearby.' });
		} else if (source.startsWith('net_') && target.startsWith('svc_')) {
			const networkId = source.replace(/^net_/, '');
			const serviceId = target.replace(/^svc_/, '');
			const res = await api.attachNetwork(projectId, networkId, serviceId);
			if (res.error) {
				toastStore.add({ type: 'error', title: 'Failed to attach network', message: res.error.message });
				return;
			}
			toastStore.add({ type: 'success', title: 'Network Attached', message: 'Network attached to service and auto-positioned nearby.' });
		} else if (source.startsWith('svc_') && target.startsWith('vol_')) {
			const serviceId = source.replace(/^svc_/, '');
			const volumeId = target.replace(/^vol_/, '');
			const res = await api.attachVolumeToService(projectId, volumeId, serviceId);
			if (res.error) {
				toastStore.add({ type: 'error', title: 'Failed to attach volume', message: res.error.message });
				return;
			}
			toastStore.add({ type: 'success', title: 'Volume Attached', message: 'Service attached to volume and auto-positioned nearby.' });
		} else if (source.startsWith('vol_') && target.startsWith('svc_')) {
			const volumeId = source.replace(/^vol_/, '');
			const serviceId = target.replace(/^svc_/, '');
			const res = await api.attachVolumeToService(projectId, volumeId, serviceId);
			if (res.error) {
				toastStore.add({ type: 'error', title: 'Failed to attach volume', message: res.error.message });
				return;
			}
			toastStore.add({ type: 'success', title: 'Volume Attached', message: 'Volume attached to service and auto-positioned nearby.' });
		} else if ((source.startsWith('svc_') && target.startsWith('portal_')) || (source.startsWith('portal_') && target.startsWith('svc_'))) {
			toastStore.add({ type: 'success', title: 'Project Connected', message: 'Service connected to linked project.' });
		} else {
			toastStore.add({ type: 'info', title: 'Nodes Connected', message: 'Connected and auto-positioned nearby.' });
		}

		// Register edge in store
		topologyStore.addEdge({
			id: `edge_${source}_${target}_${Date.now()}`,
			source,
			target,
			type: 'connection'
		});

		// Auto-position target node nearby source node
		const updatedPositions = topologyStore.autoPositionConnected(source, target);
		if (updatedPositions) {
			persistPositions(updatedPositions);
		}
	}

	function handleAutoLayout() {
		if (!canEditProject) return;
		const newPositions = topologyStore.recomputeLayout();
		persistPositions(newPositions);
		toastStore.add({ type: 'info', title: 'Auto Layout', message: 'Nodes neatly aligned with collision-free nearby spacing.' });
	}

	let unsubscribeTopology: (() => void) | null = null;

	// Debounce MQTT-triggered topology syncs: rapid-fire events (deployment steps,
	// container status flips) collapse into a single fetch after 400 ms of quiet.
	let _topoDebounce: ReturnType<typeof setTimeout> | null = null;
	function debouncedSyncTopology(oid: string, pid: string) {
		if (_topoDebounce) clearTimeout(_topoDebounce);
		_topoDebounce = setTimeout(() => {
			_topoDebounce = null;
			syncTopology(oid, pid);
		}, 400);
	}

	function handleTopologyMqtt(payload: MqttPayload) {
		if (payload.event === 'service.deleted') {
			// Optimistically remove the deleted service node and its edges
			// immediately, then sync in the background to catch any dangling nodes.
			const serviceId = payload.meta?.service_id as string | undefined;
			if (serviceId) {
				topologyStore.removeNode(`svc_${serviceId}`);
			}
			debouncedSyncTopology(orgId, projectId);
			return;
		}
		if (payload.event === 'topology.changed') {
			// Silent background sync — no loading state, no node movement.
			debouncedSyncTopology(orgId, projectId);
			return;
		}
	}

	/** Initial full load — shows the loading spinner, replaces all nodes. */
	async function loadTopology(oid: string, pid: string) {
		isLoading = true;
		error = null;
		const res = await api.get<Topology>(`/projects/${pid}/topology`);
		if (res.error) {
			error = res.error.message;
		} else if (res.data) {
			const proj = $projectStore.projects.find((p) => p.id === pid) ?? $projectStore.activeProject;
			topologyStore.loadForProject(res.data, proj?.node_positions ?? null);
		}
		isLoading = false;
	}

	/**
	 * Silent background sync triggered by MQTT events or resource creation.
	 * Merges fresh data into the canvas without hiding it or moving any nodes.
	 * Passes the current canvas positions so user-dragged positions are preserved
	 * even when they haven't been saved to the DB yet.
	 */
	async function syncTopology(oid: string, pid: string) {
		const res = await api.get<Topology>(`/projects/${pid}/topology`);
		if (res.data) {
			const canvasPositions: Record<string, { x: number; y: number }> = {};
			for (const n of nodes) canvasPositions[n.id] = n.position;
			topologyStore.mergeTopology(res.data, canvasPositions);

			// Persist updated positions (e.g. for any newly auto-positioned nodes)
			setTimeout(() => {
				const currentPositions: Record<string, { x: number; y: number }> = {};
				for (const n of nodes) currentPositions[n.id] = n.position;
				persistPositions(currentPositions);
			}, 300);
		}
	}

	// ── App bar state ──────────────────────────────────────────────────────────
	let activeOrgName = $derived($orgStore.activeOrg?.name ?? orgSlug);
	let activeProjectName = $derived(
		$projectStore.projects.find((p) => p.slug === projectSlug)?.name ?? projectSlug
	);
	let allProjects = $derived($projectStore.projects);

	function switchProject(slug: string) {
		if (slug !== projectSlug) {
			import('$app/navigation').then(({ goto }) => goto(`/orgs/${orgSlug}/projects/${slug}`));
		}
	}

	// Set active project whenever the slug resolves in the store
	$effect(() => {
		const project = $projectStore.projects.find((p) => p.slug === projectSlug);
		if (project && project.id !== $projectStore.activeProject?.id) {
			projectStore.setActiveProject(project);
		}
	});

	// Load topology and wire up MQTT as soon as org + project UUIDs are both available.
	// This fires again whenever orgId or projectId changes (e.g. after layout finishes
	// loading on a hard refresh), so there's no race condition.
	$effect(() => {
		const oid = orgId;
		const pid = projectId;
		if (!oid || !pid) return;

		loadTopology(oid, pid);

		const sub = subscribeToTopology(oid, pid);
		const topoTopic = `platform/orgs/${oid}/projects/${pid}/topology`;
		eventBus.on(topoTopic, handleTopologyMqtt);

		// Service runtime status — carries authoritative status + replica count.
		const svcStatusPrefix = `platform/orgs/${oid}/projects/${pid}/services/`;
		const handleServiceStatus = (topic: string, payload: MqttPayload) => {
			if (!topic.startsWith(svcStatusPrefix) || !topic.endsWith('/status')) return;
			// Skip if this is a deployment sub-topic (contains /deployments/)
			if (topic.includes('/deployments/')) return;
			const serviceId = topic.slice(svcStatusPrefix.length, -'/status'.length);
			const meta = payload.meta as Record<string, unknown> | undefined;
			if (meta?.status) {
				topologyStore.refreshNode(`svc_${serviceId}`, {
					data: { status: meta.status as string, replicas: (meta.replicas as number) ?? 0 }
				});
			}
		};

		// Deployment pipeline status — drives "Deploying" / "Need attention" overlays on nodes.
		const deployRx = new RegExp(
			`^platform/orgs/${oid}/projects/${pid}/services/([^/]+)/deployments/[^/]+/status$`
		);
		const handleDeployStatus = (topic: string, payload: MqttPayload) => {
			const m = topic.match(deployRx);
			if (!m) return;
			const serviceId = m[1];
			const dStatus = ((payload.meta as Record<string, unknown>)?.status as string) ?? payload.event;

			if (dStatus === 'running' || dStatus === 'pending' || dStatus === 'queued') {
				// Deployment in progress — show deploying on both service and static-site nodes
				topologyStore.refreshNode(`svc_${serviceId}`, {
					data: { status: 'deploying', deploy_status: 'running' }
				});
			} else if (dStatus === 'failed' || dStatus === 'cancelled') {
				topologyStore.refreshNode(`svc_${serviceId}`, {
					data: { status: 'need_attention', deploy_status: 'need_attention' }
				});
			}
			// success → service status event will update to 'running'; topology.changed re-syncs
		};

		eventBus.on('*', handleServiceStatus);
		eventBus.on('*', handleDeployStatus);

		const handleSyncTopologyEvent = () => syncTopology(oid, pid);
		window.addEventListener('shipyard:sync-topology', handleSyncTopologyEvent);

		return () => {
			sub?.();
			eventBus.off(topoTopic, handleTopologyMqtt);
			eventBus.off('*', handleServiceStatus);
			eventBus.off('*', handleDeployStatus);
			window.removeEventListener('shipyard:sync-topology', handleSyncTopologyEvent);
			if (_topoDebounce) { clearTimeout(_topoDebounce); _topoDebounce = null; }
			topologyStore.setLoading(false);
		};
	});
</script>

<div class="canvas-container">
	<!-- Canvas app bar -->
	<div class="canvas-appbar">
		<nav class="appbar-breadcrumb" aria-label="Breadcrumb">
			<a
				href="/orgs/{orgSlug}"
				class="breadcrumb-org-link"
				title="Back to {activeOrgName} overview"
			>
				{activeOrgName}
			</a>
			<span class="breadcrumb-separator" aria-hidden="true">/</span>
			<div class="project-switcher">
				<Dropdown triggerLabel="Switch project">
					{#snippet trigger()}
						<span class="project-btn">
							<span class="project-name">{activeProjectName}</span>
							<ChevronDown size={14} />
						</span>
					{/snippet}
					{#snippet menu(close)}
						{#each allProjects as project}
							<button
								type="button"
								class={project.slug === projectSlug ? 'ui-dropdown-item project-menu-item active' : 'ui-dropdown-item project-menu-item'}
								onclick={() => { close(); switchProject(project.slug); }}
								role="menuitem"
							>
								{project.name}
							</button>
						{/each}
						{#if allProjects.length === 0}
							<div class="project-menu-empty">No projects</div>
						{/if}
					{/snippet}
				</Dropdown>
			</div>
		</nav>

		<div class="appbar-spacer"></div>

		<Button
			variant="ghost"
			size="icon"
			onclick={() => syncTopology(orgId, projectId)}
			title="Reload topology"
			aria-label="Reload topology"
		>
			<RefreshCw size={15} />
		</Button>

		{#if canEditProject}
			<Button
				variant="ghost"
				size="icon"
				onclick={handleAutoLayout}
				title="Auto-align canvas nodes neatly"
				aria-label="Auto-align canvas nodes"
			>
				<Workflow size={15} />
			</Button>

			<div class="appbar-mode-wrap">
				<SegmentedButtons
					size="sm"
					ariaLabel="Canvas interaction mode"
					value={interactionMode}
					onChange={(id) => (interactionMode = id as 'pan' | 'select')}
					options={[
						{ id: 'pan', label: 'Pan', icon: Hand },
						{ id: 'select', label: 'Select', icon: MousePointerSquareDashed }
					]}
				/>
			</div>

			<Button size="sm" onclick={openAddResource}>
				<Plus size={14} />
				Add Resource
			</Button>

			<Button
				variant="tonal"
				size="icon"
				onclick={() => goto(`/orgs/${orgSlug}/projects/${projectSlug}/settings`)}
				title="Project settings"
				aria-label="Project settings"
			>
				<Settings2 size={15} />
			</Button>
		{/if}
	</div>

	{#if isDormant}
		<div class="dormant-banner" role="status">
			<InlineAlert tone="info">
				<div class="dormant-row">
					<span class="dormant-msg">
						{#if wakeInFlight}
							<Sparkles size={14} /> Waking environment…
						{:else}
							<Moon size={14} /> This environment is sleeping.{#if projectInfo?.dormant_after_days} It had no visitors for {projectInfo.dormant_after_days} days.{/if}
						{/if}
					</span>
					{#if !wakeInFlight}
						<Button size="sm" onclick={wakeEnv} disabled={wakePosting}>Wake</Button>
					{/if}
				</div>
				{#if wakeError}<div>{wakeError}</div>{/if}
			</InlineAlert>
		</div>
	{/if}

	<div class="canvas-wrapper">
		{#if memberLoaded && !canViewProject}
			<!-- Access denied — user has no project permissions -->
			<div class="access-denied">
				<EmptyState message="Access Restricted" sub="You don't have permission to view this project. Contact your organization admin to request access.">
					{#snippet icon()}<ShieldOff size={36} />{/snippet}
				</EmptyState>
				<Button variant="secondary" size="sm" onclick={() => goto(`/orgs/${orgSlug}`)}>
					Back to overview
				</Button>
			</div>
		{:else if isLoading}
			<div class="canvas-loading">
				<Spinner size={32} />
				<span>Loading topology…</span>
			</div>
		{:else if error}
			<div class="canvas-error">
				<span>Failed to load topology: {error}</span>
				<Button variant="secondary" size="sm" onclick={() => loadTopology(orgId, projectId)}>
					Retry
				</Button>
			</div>
		{:else}
			<SvelteFlow
				bind:nodes
				bind:edges
				{nodeTypes}
				fitView
				nodesDraggable={canEditProject}
				nodesConnectable={canEditProject}
				elementsSelectable={canEditProject}
				panOnDrag={interactionMode === 'pan'}
				selectionOnDrag={interactionMode === 'select'}
				selectionMode={SelectionMode.Partial}
				onnodeclick={handleNodeClick}
				onnodedragstop={handleNodeDragStop}
				onconnect={handleConnect}
			>
				<Controls />
				<Background />
				<MiniMap
					style="background: var(--bg-surface); border: 1px solid var(--border); border-radius: var(--radius-md);"
				/>
				{#if interactionMode === 'select'}
					<Panel position="top-center" class="selection-banner">
						<div class="selection-banner-content">
							<MousePointerSquareDashed size={14} class="banner-icon" />
							<span><strong>Select Mode Active</strong>: Drag on the canvas to draw a selection box. Hold Space or use right-click to pan.</span>
							<Button variant="secondary" size="sm" onclick={() => interactionMode = 'pan'}>Exit</Button>
						</div>
					</Panel>
				{/if}
			</SvelteFlow>

			{#if !canEditProject && canViewProject}
				<div class="view-only-badge"><Badge tone="neutral">View only</Badge></div>
			{/if}
		{/if}
	</div>
</div>

<style>
	.dormant-banner { padding: 10px 16px; }
	.dormant-row { display: flex; align-items: center; justify-content: space-between; gap: 12px; }
	.dormant-msg { display: inline-flex; align-items: center; gap: 8px; }
	.canvas-container {
		width: 100%;
		height: 100%;
		flex: 1;
		min-height: 0;
		display: flex;
		flex-direction: column;
		overflow: hidden;
		position: relative;
	}

	.canvas-wrapper {
		width: 100%;
		flex: 1;
		position: relative;
		background: var(--bg-base);
	}

	/* ── Access denied ──────────────────────────────────────────────── */
	.access-denied {
		position: absolute;
		inset: 0;
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		gap: 12px;
		background: var(--bg-base);
		color: var(--text-primary);
		text-align: center;
		padding: 32px;
	}
		/* ── View-only badge ────────────────────────────────────────────── */
	.view-only-badge {
		position: absolute;
		bottom: 16px;
		left: 50%;
		transform: translateX(-50%);
		pointer-events: none;
		z-index: 10;
	}

	/* Override @xyflow background and edge-label CSS vars with Shipyard design tokens.
	   xyflow only applies dark-mode defaults when its own .svelte-flow.dark class is set,
	   which Shipyard never adds — so we override the variables directly here. */
	.canvas-wrapper :global(.svelte-flow) {
		background: var(--bg-base);
		--xy-edge-label-background-color: var(--bg-surface);
		--xy-edge-label-color: var(--text-secondary);
		--xy-minimap-background-color: var(--bg-surface);
		--xy-minimap-mask-background-color: color-mix(in srgb, var(--bg-base) 70%, transparent);
		--xy-minimap-node-background-color: var(--border-hover);
		--xy-controls-button-background-color: var(--bg-surface);
		--xy-controls-button-background-color-hover: var(--bg-hover);
		--xy-controls-button-color: var(--text-secondary);
		--xy-controls-button-color-hover: var(--text-primary);
		--xy-controls-button-border-color: var(--border);
		--xy-attribution-background-color: transparent;
	}

	/* Edge label pill — HTML div rendered via portal inside .svelte-flow */
	.canvas-wrapper :global(.svelte-flow__edge-label) {
		background: var(--bg-surface);
		color: var(--text-secondary);
		border: 1px solid var(--border);
		border-radius: 4px;
		padding: 1px 6px;
		font-size: 10px;
		font-family: var(--font-sans);
		font-weight: 500;
		white-space: nowrap;
		line-height: 1.6;
	}

	.canvas-wrapper :global(.svelte-flow__edge-path) {
		stroke: var(--border-hover);
	}
	.canvas-wrapper :global(.svelte-flow__edge.selected .svelte-flow__edge-path) {
		stroke: var(--accent);
	}

	/* Background dot/grid pattern respects theme */
	.canvas-wrapper :global(.svelte-flow__background pattern circle),
	.canvas-wrapper :global(.svelte-flow__background pattern rect) {
		fill: var(--border);
	}

	.canvas-wrapper :global(.svelte-flow__minimap) {
		border-radius: var(--radius-lg);
		box-shadow: var(--shadow-md);
		overflow: hidden;
	}

	@media (max-width: 640px) {
		.canvas-wrapper :global(.svelte-flow__minimap) {
			display: none;
		}
		.appbar-mode-wrap { display: none; }
		.canvas-appbar {
			height: 52px;
			padding: 0 10px;
			gap: 6px;
			overflow-x: auto;
			scrollbar-width: none;
		}
		.canvas-appbar::-webkit-scrollbar { display: none; }
		.breadcrumb-org-link,
		.breadcrumb-separator { display: none; }
		.project-btn { padding: 5px 10px; font-size: 12.5px; }
		.project-name { max-width: 120px; }
	}

	.canvas-wrapper :global(.svelte-flow__controls) {
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
		box-shadow: var(--shadow-md);
		overflow: hidden;
	}

	.canvas-wrapper :global(.svelte-flow__controls-button) {
		background: transparent;
		border-bottom: 1px solid var(--border);
		color: var(--text-muted);
	}

	.canvas-wrapper :global(.svelte-flow__controls-button:hover) {
		background: var(--bg-elevated);
		color: var(--text-primary);
	}

	.canvas-wrapper :global(.svelte-flow__controls-button:last-child) {
		border-bottom: none;
	}

	.canvas-loading,
	.canvas-error {
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		gap: 12px;
		height: 100%;
		color: var(--text-muted);
		font-size: 13px;
	}

	/* ── Canvas app bar ── */
	.canvas-appbar {
		height: 58px;
		flex-shrink: 0;
		display: flex;
		align-items: center;
		gap: 8px;
		background: var(--bg-surface);
		border-bottom: 1px solid var(--border);
		padding: 0 18px;
		box-shadow: var(--shadow-sm);
	}

	.appbar-breadcrumb {
		display: flex;
		align-items: center;
		gap: 8px;
	}

	.breadcrumb-org-link {
		display: inline-flex;
		align-items: center;
		font-family: var(--font-sans);
		font-size: 13.5px;
		font-weight: 600;
		color: var(--text-secondary);
		padding: 6px 12px;
		border-radius: var(--radius-md);
		text-decoration: none;
		transition: color var(--transition-fast), background var(--transition-fast);
		max-width: 160px;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.breadcrumb-org-link:hover {
		color: var(--text-primary);
		background: var(--md-sys-color-surface-container);
	}

	.breadcrumb-separator {
		font-size: 13px;
		color: var(--text-dim);
		user-select: none;
	}

	.project-switcher { position: relative; }

	.project-btn {
		display: flex;
		align-items: center;
		gap: 7px;
		padding: 6px 14px;
		background: var(--md-sys-color-secondary-container);
		border: 1px solid transparent;
		border-radius: var(--radius-md);
		font-size: 13.5px;
		font-weight: 700;
		color: var(--md-sys-color-on-secondary-container);
		transition: background var(--transition-fast), transform var(--spring-fast);
	}

	.project-btn:hover {
		background: color-mix(in srgb, var(--md-sys-color-secondary-container) 82%, var(--accent) 18%);
	}

	.appbar-mode-wrap { display: inline-flex; align-items: center; margin: 0 4px; }

	.project-name { max-width: 160px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }

	.project-switcher :global(.project-menu-item.active) { color: var(--accent); font-weight: 600; background: var(--accent-muted); }

	.project-menu-empty {
		padding: 8px 10px;
		font-size: 12px;
		color: var(--text-muted);
	}

	.appbar-spacer { flex: 1; }

	:global(.svelte-flow .selection-banner) {
		background: var(--bg-surface);
		border: 1px solid var(--accent);
		border-radius: var(--radius-md);
		padding: 8px 14px;
		box-shadow: var(--shadow-md);
		color: var(--text-primary);
		font-size: 12px;
		pointer-events: auto;
		animation: slide-down 0.2s ease-out;
		z-index: 10;
		margin-top: 10px;
	}

	.selection-banner-content {
		display: flex;
		align-items: center;
		gap: 8px;
		white-space: nowrap;
	}

	:global(.selection-banner .banner-icon) {
		color: var(--accent);
		flex-shrink: 0;
	}

	@keyframes slide-down {
		from { transform: translateY(-10px); opacity: 0; }
		to { transform: translateY(0); opacity: 1; }
	}
</style>
