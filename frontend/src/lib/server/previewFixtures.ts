import type { RequestEvent } from '@sveltejs/kit';

function json(data: unknown, status = 200): Response {
	return new Response(JSON.stringify({ data, error: null }), {
		status,
		headers: {
			'content-type': 'application/json',
			'cache-control': 'no-store'
		}
	});
}

function rawJson(payload: unknown, status = 200): Response {
	return new Response(JSON.stringify(payload), {
		status,
		headers: {
			'content-type': 'application/json',
			'cache-control': 'no-store'
		}
	});
}

function sse(events: Array<{ event?: string; data: unknown }>): Response {
	const initial = events
		.map((ev) => {
			const payload = typeof ev.data === 'string' ? ev.data : JSON.stringify(ev.data);
			return `${ev.event ? `event: ${ev.event}\n` : ''}data: ${payload}\n\n`;
		})
		.join('');
	const encoder = new TextEncoder();
	let timer: ReturnType<typeof setInterval> | undefined;
	const stream = new ReadableStream<Uint8Array>({
		start(controller) {
			controller.enqueue(encoder.encode(initial));
			timer = setInterval(() => {
				try {
					controller.enqueue(encoder.encode(': ping\n\n'));
				} catch {
					if (timer) clearInterval(timer);
				}
			}, 15_000);
		},
		cancel() {
			if (timer) clearInterval(timer);
		}
	});
	return new Response(stream, {
		status: 200,
		headers: {
			'content-type': 'text/event-stream',
			'cache-control': 'no-cache',
			connection: 'keep-alive'
		}
	});
}

const now = Date.now();
const minsAgo = (m: number) => new Date(now - m * 60_000).toISOString();
const hoursAgo = (h: number) => new Date(now - h * 3600_000).toISOString();
const daysAgo = (d: number) => new Date(now - d * 86400_000).toISOString();
const daysAhead = (d: number) => new Date(now + d * 86400_000).toISOString();

const USER_ME = {
	id: 'usr-1',
	email: 'alex.rivera@acme.cloud',
	is_superadmin: true,
	staff_permissions: ['admin:*'],
	permissions: ['*'],
	created_at: daysAgo(120),
	updated_at: hoursAgo(2)
};

const ORGS = [
	{
		id: 'org-1',
		name: 'Acme Cloud',
		slug: 'acme-cloud',
		plan_id: 'plan-pro',
		created_at: daysAgo(90),
		integration: null,
		labels: { 'shipyard.io/tier': 'pro' }
	},
	{
		id: 'org-2',
		name: 'Starlight Labs',
		slug: 'starlight-labs',
		plan_id: 'plan-scale',
		created_at: daysAgo(45),
		integration: 'nomi',
		labels: {}
	},
	{
		id: 'org-3',
		name: 'Harbor Ops Sandbox',
		slug: 'harbor-ops',
		plan_id: 'plan-free',
		created_at: daysAgo(14),
		integration: null,
		labels: {}
	}
];

const PLANS = [
	{
		id: 'plan-free',
		name: 'Starter',
		enabled: true,
		cpu_cores: 2,
		memory_mb: 2048,
		max_replicas: 2,
		node_count: 1,
		max_members: 3,
		max_projects: 2,
		max_orgs: 1,
		max_parallel_deployments: 1,
		max_git_providers: 2,
		dormant_after_days: 7,
		price_monthly: 0
	},
	{
		id: 'plan-pro',
		name: 'Harbor Pro',
		enabled: true,
		cpu_cores: 8,
		memory_mb: 16384,
		max_replicas: 10,
		node_count: 3,
		max_members: 15,
		max_projects: 12,
		max_orgs: 5,
		max_parallel_deployments: 4,
		max_git_providers: 10,
		dormant_after_days: 30,
		price_monthly: 29
	},
	{
		id: 'plan-scale',
		name: 'Fleet Scale',
		enabled: true,
		cpu_cores: 32,
		memory_mb: 65536,
		max_replicas: 40,
		node_count: 10,
		max_members: 100,
		max_projects: 50,
		max_orgs: 20,
		max_parallel_deployments: 12,
		max_git_providers: 25,
		dormant_after_days: null,
		price_monthly: 99
	}
];

const PROJECTS = [
	{
		id: 'proj-1',
		org_id: 'org-1',
		name: 'Core Platform',
		slug: 'core-platform',
		directory_path: '/var/lib/shipyard/acme-cloud/core-platform',
		node_positions: {
			'dom-1': { x: 20, y: 80 },
			'ef-1': { x: 20, y: 310 },
			'svc-1': { x: 330, y: 80 },
			'svc-2': { x: 330, y: 310 },
			'svc-sandbox-1': { x: 330, y: 520 },
			'net-1': { x: 640, y: 200 },
			'svc-db': { x: 910, y: 80 },
			'svc-static': { x: 910, y: 310 },
			'portal-1': { x: 910, y: 520 },
			'vol-1': { x: 1220, y: 80 }
		},
		created_at: daysAgo(60),
		updated_at: minsAgo(14),
		state: 'running',
		dormant_at: null,
		dormant_after_days: 30
	},
	{
		id: 'proj-2',
		org_id: 'org-1',
		name: 'Analytics Core',
		slug: 'analytics-core',
		directory_path: '/var/lib/shipyard/acme-cloud/analytics-core',
		node_positions: null,
		created_at: daysAgo(25),
		updated_at: hoursAgo(4),
		state: 'running',
		dormant_at: null,
		dormant_after_days: 30
	},
	{
		id: 'proj-3',
		org_id: 'org-1',
		name: 'Staging Preview',
		slug: 'staging-preview',
		directory_path: '/var/lib/shipyard/acme-cloud/staging-preview',
		node_positions: null,
		created_at: daysAgo(12),
		updated_at: daysAgo(9),
		state: 'dormant',
		dormant_at: daysAgo(2),
		dormant_after_days: 7
	}
];

const SERVICES = [
	{
		id: 'svc-1',
		project_id: 'proj-1',
		name: 'API Gateway',
		slug: 'api-gateway',
		type: 'git',
		image: 'registry.acme.cloud/core/api-gateway:v2.14.0',
		git_repo_url: 'https://github.com/acme-cloud/api-gateway',
		git_branch: 'main',
		auto_deploy: true,
		directory_path: '/',
		ports: ['8080:8080'],
		status: 'running',
		replicas: 3,
		service_parent_id: null,
		git_deploy_strategy: 'push',
		git_deploy_branch: 'main',
		git_deploy_tag_pattern: null,
		git_provider_id: 'gp-1',
		icon: 'rust',
		created_at: daysAgo(55),
		updated_at: minsAgo(14)
	},
	{
		id: 'svc-2',
		project_id: 'proj-1',
		name: 'Worker Queue',
		slug: 'worker-queue',
		type: 'docker',
		image: 'registry.acme.cloud/core/worker:v1.9.2',
		git_repo_url: null,
		git_branch: 'main',
		auto_deploy: false,
		directory_path: '/',
		ports: ['9090:9090'],
		status: 'running',
		replicas: 2,
		service_parent_id: null,
		git_deploy_strategy: 'push',
		git_deploy_branch: null,
		git_deploy_tag_pattern: null,
		git_provider_id: null,
		icon: 'nodejs',
		created_at: daysAgo(45),
		updated_at: hoursAgo(3)
	},
	{
		id: 'svc-db',
		project_id: 'proj-1',
		name: 'Primary Postgres',
		slug: 'primary-db',
		type: 'database',
		image: 'postgres:16-alpine',
		git_repo_url: null,
		git_branch: 'main',
		auto_deploy: false,
		directory_path: '/',
		ports: ['5432:5432'],
		status: 'running',
		replicas: 1,
		service_parent_id: null,
		git_deploy_strategy: 'push',
		git_deploy_branch: null,
		git_deploy_tag_pattern: null,
		git_provider_id: null,
		icon: 'postgres',
		created_at: daysAgo(58),
		updated_at: daysAgo(1)
	},
	{
		id: 'svc-static',
		project_id: 'proj-1',
		name: 'Docs & Marketing',
		slug: 'marketing-web',
		type: 'static',
		image: '',
		git_repo_url: 'https://github.com/acme-cloud/marketing-web',
		git_branch: 'main',
		auto_deploy: true,
		directory_path: '/',
		ports: [],
		status: 'running',
		replicas: 1,
		service_parent_id: null,
		git_deploy_strategy: 'push',
		git_deploy_branch: 'main',
		git_deploy_tag_pattern: null,
		git_provider_id: 'gp-1',
		icon: 'svelte',
		created_at: daysAgo(40),
		updated_at: hoursAgo(5)
	},
	{
		id: 'svc-sandbox-1',
		project_id: 'proj-1',
		name: 'AI Playground',
		slug: 'ai-playground',
		type: 'sandbox_app',
		image: 'node:22-alpine',
		git_repo_url: null,
		git_branch: 'main',
		auto_deploy: false,
		directory_path: '/',
		ports: ['5173:5173'],
		status: 'running',
		replicas: 1,
		service_parent_id: null,
		git_deploy_strategy: 'push',
		git_deploy_branch: null,
		git_deploy_tag_pattern: null,
		git_provider_id: null,
		icon: 'react',
		created_at: daysAgo(10),
		updated_at: minsAgo(22)
	},
	{
		id: 'svc-a1',
		project_id: 'proj-2',
		name: 'Event Ingestor',
		slug: 'event-ingestor',
		type: 'docker',
		image: 'registry.acme.cloud/analytics/ingestor:v1.4.0',
		git_repo_url: null,
		git_branch: 'main',
		auto_deploy: false,
		directory_path: '/',
		ports: ['8081:8081'],
		status: 'running',
		replicas: 2,
		service_parent_id: null,
		git_deploy_strategy: 'push',
		git_deploy_branch: null,
		git_deploy_tag_pattern: null,
		git_provider_id: null,
		icon: 'go',
		created_at: daysAgo(24),
		updated_at: hoursAgo(4)
	},
	{
		id: 'svc-a2',
		project_id: 'proj-2',
		name: 'ClickHouse Store',
		slug: 'clickhouse-store',
		type: 'database',
		image: 'clickhouse/clickhouse-server:24-alpine',
		git_repo_url: null,
		git_branch: 'main',
		auto_deploy: false,
		directory_path: '/',
		ports: ['8123:8123'],
		status: 'running',
		replicas: 1,
		service_parent_id: null,
		git_deploy_strategy: 'push',
		git_deploy_branch: null,
		git_deploy_tag_pattern: null,
		git_provider_id: null,
		icon: 'postgres',
		created_at: daysAgo(24),
		updated_at: daysAgo(2)
	},
	{
		id: 'svc-s1',
		project_id: 'proj-3',
		name: 'Preview Frontend',
		slug: 'preview-frontend',
		type: 'git',
		image: 'registry.acme.cloud/staging/frontend:latest',
		git_repo_url: 'https://github.com/acme-cloud/frontend',
		git_branch: 'feat/m3',
		auto_deploy: true,
		directory_path: '/',
		ports: ['3000:3000'],
		status: 'stopped',
		replicas: 0,
		service_parent_id: null,
		git_deploy_strategy: 'push',
		git_deploy_branch: 'feat/m3',
		git_deploy_tag_pattern: null,
		git_provider_id: 'gp-1',
		icon: 'svelte',
		created_at: daysAgo(12),
		updated_at: daysAgo(2)
	}
];

const TOPOLOGY = {
	nodes: [
		{
			id: 'dom-1',
			type: 'domain',
			data: {
				service_id: 'svc-1',
				domains: [
					{ id: 'd-1', hostname: 'api.acme.cloud', tls_enabled: true, port: 8080 },
					{ id: 'd-2', hostname: 'edge.acme.cloud', tls_enabled: true, port: 8080 }
				]
			}
		},
		{
			id: 'svc-1',
			type: 'service',
			data: {
				id: 'svc-1',
				name: 'API Gateway',
				slug: 'api-gateway',
				type: 'git',
				status: 'running',
				replicas: 3,
				running_replicas: 3,
				ports: ['8080:8080'],
				icon: 'rust'
			}
		},
		{
			id: 'svc-2',
			type: 'service',
			data: {
				id: 'svc-2',
				name: 'Worker Queue',
				slug: 'worker-queue',
				type: 'docker',
				status: 'running',
				replicas: 2,
				running_replicas: 2,
				ports: ['9090:9090'],
				icon: 'nodejs'
			}
		},
		{
			id: 'svc-db',
			type: 'service',
			data: {
				id: 'svc-db',
				name: 'Primary Postgres',
				slug: 'primary-db',
				type: 'database',
				status: 'running',
				replicas: 1,
				running_replicas: 1,
				ports: ['5432:5432'],
				icon: 'postgres'
			}
		},
		{
			id: 'net-1',
			type: 'network',
			data: {
				id: 'net-1',
				name: 'backend-mesh',
				driver: 'overlay',
				subnet: '10.24.8.0/24'
			}
		},
		{
			id: 'vol-1',
			type: 'volume',
			data: {
				service_id: 'svc-db',
				volumes: [
					{ id: 'v-1', name: 'pgdata-primary', mount_path: '/var/lib/postgresql/data', size_mb: 18420 }
				]
			}
		},
		{
			id: 'svc-static',
			type: 'static_site',
			data: {
				id: 'svc-static',
				name: 'Docs & Marketing',
				slug: 'marketing-web',
				deploy_status: 'success',
				source: 'git',
				domains: ['acme.cloud', 'docs.acme.cloud'],
				icon: 'svelte'
			}
		},
		{
			id: 'ef-1',
			type: 'edge_function',
			data: {
				id: 'ef-1',
				repo_name: 'auth-edge-hooks',
				branch: 'main',
				provider: 'github',
				function_count: 6,
				active_count: 6,
				last_deployed_sha: '9f4a21c'
			}
		},
		{
			id: 'svc-sandbox-1',
			type: 'sandbox_app',
			data: {
				id: 'svc-sandbox-1',
				name: 'AI Playground',
				slug: 'ai-playground',
				status: 'running'
			}
		},
		{
			id: 'portal-1',
			type: 'portal',
			data: {
				resource_type: 'project',
				resource_name: 'Analytics Core',
				source_project_id: 'proj-2',
				source_project_name: 'Analytics Core',
				source_project_slug: 'analytics-core'
			}
		}
	],
	edges: [
		{ id: 'e-dom-svc1', source: 'dom-1', target: 'svc-1', type: 'domain' },
		{ id: 'e-svc1-net', source: 'svc-1', target: 'net-1', type: 'network' },
		{ id: 'e-svc2-net', source: 'svc-2', target: 'net-1', type: 'network' },
		{ id: 'e-net-db', source: 'net-1', target: 'svc-db', type: 'network' },
		{ id: 'e-db-vol', source: 'svc-db', target: 'vol-1', type: 'volume' },
		{ id: 'e-ef-svc1', source: 'ef-1', target: 'svc-1', type: 'connection' }
	]
};

const DEPLOYMENTS = [
	{
		id: 'dep-1',
		service_id: 'svc-1',
		project_id: 'proj-1',
		triggered_by: 'alex.rivera@acme.cloud',
		source_ref: 'main@9f4a21c',
		status: 'success',
		deployed_image: 'registry.acme.cloud/core/api-gateway:v2.14.0',
		created_at: minsAgo(14),
		finished_at: minsAgo(12)
	},
	{
		id: 'dep-2',
		service_id: 'svc-2',
		project_id: 'proj-1',
		triggered_by: 'github-webhook',
		source_ref: 'main@71c03ba',
		status: 'running',
		deployed_image: 'registry.acme.cloud/core/worker:v1.9.3-rc1',
		created_at: minsAgo(3),
		finished_at: null
	},
	{
		id: 'dep-3',
		service_id: 'svc-static',
		project_id: 'proj-1',
		triggered_by: 'maya.lin@acme.cloud',
		source_ref: 'main@4a82de1',
		status: 'success',
		deployed_image: null,
		created_at: hoursAgo(5),
		finished_at: hoursAgo(5)
	}
];

const LOG_ENTRIES = [
	{
		id: 1001,
		ts: minsAgo(1),
		org_id: 'org-1',
		project_id: 'proj-1',
		service_id: 'svc-1',
		deployment_id: 'dep-1',
		source: 'app',
		container_id: 'ctr-api-01',
		replica: 1,
		stream: 'stdout',
		level: 'info',
		trace_id: 'tr_92ab4f01',
		span_id: 'sp_101',
		message: 'HTTP/2 request completed POST /v1/deployments 201 Created latency=14.2ms',
		fields: { route: '/v1/deployments', status: 201 }
	},
	{
		id: 1002,
		ts: minsAgo(2),
		org_id: 'org-1',
		project_id: 'proj-1',
		service_id: 'svc-2',
		deployment_id: 'dep-2',
		source: 'traefik',
		container_id: 'ctr-proxy-01',
		replica: 1,
		stream: 'stdout',
		level: 'info',
		trace_id: 'tr_88cc10e2',
		span_id: 'sp_202',
		message: 'TLS handshake completed host=api.acme.cloud tls=TLSv1.3 cipher=AES_256_GCM',
		fields: { host: 'api.acme.cloud' }
	},
	{
		id: 1003,
		ts: minsAgo(4),
		org_id: 'org-1',
		project_id: 'proj-1',
		service_id: 'svc-db',
		deployment_id: null,
		source: 'postgres',
		container_id: 'ctr-pg-01',
		replica: 1,
		stream: 'stdout',
		level: 'warn',
		trace_id: null,
		span_id: null,
		message: 'checkpoint complete: wrote 412 buffers (2.5%); 0 WAL file(s) added',
		fields: null
	},
	{
		id: 1004,
		ts: minsAgo(7),
		org_id: 'org-1',
		project_id: 'proj-1',
		service_id: 'svc-2',
		deployment_id: 'dep-2',
		source: 'app',
		container_id: 'ctr-wrk-02',
		replica: 2,
		stream: 'stderr',
		level: 'error',
		trace_id: 'tr_651fa910',
		span_id: 'sp_309',
		message:
			"Webhook delivery failed after 3 retries: upstream returned 502 Bad Gateway\nTraceback (most recent call last):\n  File \"/app/workers/webhook_dispatcher.py\", line 88, in dispatch_event\n    resp = await client.post(target_url, headers={\"Authorization\": \"••• [secret]\"}, json=payload)\n  File \"/app/workers/http_pool.py\", line 142, in post\n    raise UpstreamGatewayError(status=502, endpoint=target_url)\nUpstreamGatewayError: 502 Bad Gateway (attempt=3, url=https://hooks.acme.cloud/deploy)",
		fields: { attempt: 3, status: 502, worker: 'webhook_dispatcher' }
	},
	{
		id: 1005,
		ts: minsAgo(10),
		org_id: 'org-1',
		project_id: 'proj-1',
		service_id: 'svc-1',
		deployment_id: 'dep-1',
		source: 'app',
		container_id: 'ctr-api-01',
		replica: 1,
		stream: 'stdout',
		level: 'info',
		trace_id: 'tr_4410be21',
		span_id: null,
		message: JSON.stringify(
			{
				event: 'deployment.succeeded',
				service: 'api-gateway',
				revision: 'v2.14.0',
				replicas_ready: 3,
				urls: ['https://api.acme.cloud'],
				duration_ms: 14280
			},
			null,
			2
		),
		fields: { event: 'deployment.succeeded', revision: 'v2.14.0' }
	},
	{
		id: 1006,
		ts: minsAgo(12),
		org_id: 'org-1',
		project_id: null,
		service_id: null,
		deployment_id: null,
		source: 'backend',
		container_id: null,
		replica: null,
		stream: 'stdout',
		level: 'info',
		trace_id: null,
		span_id: null,
		message: 'Swarm reconciler converged 3 nodes in 48ms (all replicas healthy)',
		fields: null
	}
];

const LOG_STATS = {
	total: 18420,
	errors: 42,
	points: Array.from({ length: 12 }, (_, i) => ({
		bucket_start: new Date(now - (11 - i) * 3600_000).toISOString(),
		source: 'app',
		level: i === 7 ? 'error' : 'info',
		count: 1100 + ((i * 237) % 640)
	}))
};

const MEMBERS = [
	{
		id: 'mem-1',
		org_id: 'org-1',
		user_id: 'usr-1',
		email: 'alex.rivera@acme.cloud',
		role: 'owner',
		permissions: ['shipyard:org-1:settings:read', 'shipyard:org-1:settings:write', 'shipyard:org-1:members:manage'],
		created_at: daysAgo(90)
	},
	{
		id: 'mem-2',
		org_id: 'org-1',
		user_id: 'usr-2',
		email: 'maya.lin@acme.cloud',
		role: 'admin',
		permissions: ['shipyard:org-1:projects:write', 'shipyard:org-1:deployments:write'],
		created_at: daysAgo(62)
	},
	{
		id: 'mem-3',
		org_id: 'org-1',
		user_id: 'usr-3',
		email: 'devon.patel@acme.cloud',
		role: 'member',
		permissions: ['shipyard:org-1:projects:read'],
		created_at: daysAgo(18)
	}
];

const COMPUTE_NODES = [
	{
		id: 'node-1',
		org_id: 'org-1',
		org_name: 'Acme Cloud',
		name: 'us-east-mgr-01',
		provider: 'hetzner',
		provider_vm_id: 'hcloud-489120',
		region: 'ash-us-1',
		ip_address: '10.200.0.10',
		public_ip: '5.161.212.44',
		status: 'active',
		last_heartbeat_at: minsAgo(1),
		cpu_cores: 8,
		ram_mb: 16384,
		provision_error: null,
		provision_attempts: 1,
		created_at: daysAgo(88),
		updated_at: minsAgo(1)
	},
	{
		id: 'node-2',
		org_id: 'org-1',
		org_name: 'Acme Cloud',
		name: 'eu-central-wrk-02',
		provider: 'hetzner',
		provider_vm_id: 'hcloud-489411',
		region: 'fsn1',
		ip_address: '10.200.0.11',
		public_ip: '116.203.98.17',
		status: 'active',
		last_heartbeat_at: minsAgo(1),
		cpu_cores: 8,
		ram_mb: 16384,
		provision_error: null,
		provision_attempts: 1,
		created_at: daysAgo(40),
		updated_at: minsAgo(1)
	},
	{
		id: 'node-3',
		org_id: 'org-2',
		org_name: 'Starlight Labs',
		name: 'ap-sg-wrk-01',
		provider: 'digitalocean',
		provider_vm_id: 'do-99182',
		region: 'sgp1',
		ip_address: '10.200.0.12',
		public_ip: '159.89.194.82',
		status: 'cloud_init_running',
		last_heartbeat_at: minsAgo(3),
		cpu_cores: 4,
		ram_mb: 8192,
		provision_error: null,
		provision_attempts: 1,
		created_at: minsAgo(12),
		updated_at: minsAgo(1)
	}
];

const SANDBOX_FILES: Record<string, string> = {
	'package.json': JSON.stringify(
		{
			name: 'ai-playground',
			version: '0.4.2',
			private: true,
			scripts: { dev: 'vite dev --host', build: 'vite build' },
			dependencies: { react: '^19.0.0', 'react-dom': '^19.0.0' }
		},
		null,
		2
	),
	'src/App.tsx': `import { useState } from 'react';\n\nexport default function App() {\n  const [prompt, setPrompt] = useState('Deploy edge gateway on Harbor cluster');\n  return (\n    <main className="app-shell">\n      <h1>AI Playground</h1>\n      <textarea value={prompt} onChange={(e) => setPrompt(e.target.value)} />\n      <button type="button">Run Workflow</button>\n    </main>\n  );\n}\n`,
	'src/index.css': `:root {\n  font-family: 'IBM Plex Sans', sans-serif;\n  color-scheme: light dark;\n}\n`,
	'README.md': `# AI Playground\n\nInteractive live sandbox running inside Shipyard Swarm.\n`
};

const PLATFORM_SETTINGS = {
	main_domain: 'acme.cloud',
	traefik_network: 'shipyard_proxy',
	traefik_entrypoint_http: 'web',
	traefik_entrypoint_https: 'websecure',
	traefik_cert_resolver: 'letsencrypt',
	max_parallel_deployments: 4,
	smtp_enabled: true,
	smtp_host: 'smtp.postmarkapp.com',
	smtp_port: '587',
	smtp_username: 'pm_live_harbor_01',
	smtp_password: '••••••••••••••••',
	smtp_from_address: 'noreply@acme.cloud',
	smtp_from_name: 'Acme Cloud via Shipyard',
	smtp_security: 'starttls',
	github_oauth_enabled: true
};

const DB_TABLES = [
	{ name: 'organizations', row_count: 142, is_partition: false },
	{ name: 'users', row_count: 684, is_partition: false },
	{ name: 'projects', row_count: 318, is_partition: false },
	{ name: 'services', row_count: 1204, is_partition: false },
	{ name: 'deployments', row_count: 9840, is_partition: false },
	{ name: 'compute_nodes', row_count: 27, is_partition: false },
	{ name: 'log_entries', row_count: 142890, is_partition: false },
	{ name: 'log_entries_2026_12_15', row_count: 24110, is_partition: true, parent_table: 'log_entries' },
	{ name: 'audit_logs', row_count: 4215, is_partition: false }
];

const DB_USERS = [
	{ name: 'postgres', is_superuser: true, can_login: true, can_create_db: true, can_create_role: true, bypass_rls: true, conn_limit: -1, valid_until: null, member_of: [] },
	{ name: 'shipyard', is_superuser: false, can_login: true, can_create_db: true, can_create_role: false, bypass_rls: false, conn_limit: 50, valid_until: null, member_of: ['pg_read_all_data'] },
	{ name: 'shipyard_worker', is_superuser: false, can_login: true, can_create_db: false, can_create_role: false, bypass_rls: false, conn_limit: 25, valid_until: null, member_of: ['shipyard'] },
	{ name: 'readonly_analytics', is_superuser: false, can_login: true, can_create_db: false, can_create_role: false, bypass_rls: false, conn_limit: 10, valid_until: '2027-01-01T00:00:00Z', member_of: [] }
];

function getPreviewTableFixture(tableName: string) {
	if (tableName === 'users') {
		return {
			columns: [
				{ name: 'id', data_type: 'uuid', udt_name: 'uuid', is_nullable: false, is_primary_key: true },
				{ name: 'email', data_type: 'text', udt_name: 'text', is_nullable: false, is_primary_key: false },
				{ name: 'name', data_type: 'text', udt_name: 'text', is_nullable: false, is_primary_key: false },
				{ name: 'role', data_type: 'text', udt_name: 'text', is_nullable: false, is_primary_key: false },
				{ name: 'created_at', data_type: 'timestamptz', udt_name: 'timestamptz', is_nullable: false, is_primary_key: false }
			],
			rows: [
				['usr-1', 'trian@acme.cloud', 'Trian Damai', 'superadmin', daysAgo(120)],
				['usr-2', 'maya@acme.cloud', 'Maya Chen', 'admin', daysAgo(64)],
				['usr-3', 'alex@starlight.dev', 'Alex Rivera', 'developer', daysAgo(21)]
			]
		};
	}
	if (tableName === 'projects') {
		return {
			columns: [
				{ name: 'id', data_type: 'uuid', udt_name: 'uuid', is_nullable: false, is_primary_key: true },
				{ name: 'org_id', data_type: 'uuid', udt_name: 'uuid', is_nullable: false, is_primary_key: false },
				{ name: 'name', data_type: 'text', udt_name: 'text', is_nullable: false, is_primary_key: false },
				{ name: 'slug', data_type: 'text', udt_name: 'text', is_nullable: false, is_primary_key: false },
				{ name: 'created_at', data_type: 'timestamptz', udt_name: 'timestamptz', is_nullable: false, is_primary_key: false }
			],
			rows: [
				['proj-1', 'org-1', 'Core Platform', 'core-platform', daysAgo(88)],
				['proj-2', 'org-1', 'Edge AI Workers', 'edge-workers', daysAgo(32)],
				['proj-3', 'org-2', 'Analytics Core', 'analytics-core', daysAgo(15)]
			]
		};
	}
	if (tableName === 'services') {
		return {
			columns: [
				{ name: 'id', data_type: 'uuid', udt_name: 'uuid', is_nullable: false, is_primary_key: true },
				{ name: 'name', data_type: 'text', udt_name: 'text', is_nullable: false, is_primary_key: false },
				{ name: 'type', data_type: 'text', udt_name: 'text', is_nullable: false, is_primary_key: false },
				{ name: 'image', data_type: 'text', udt_name: 'text', is_nullable: false, is_primary_key: false },
				{ name: 'status', data_type: 'text', udt_name: 'text', is_nullable: false, is_primary_key: false }
			],
			rows: [
				['svc-api', 'api-gateway', 'app', 'ghcr.io/acme/api-gateway:v2.14.0', 'running'],
				['svc-db', 'postgres-primary', 'database', 'postgres:16-alpine', 'running'],
				['svc-redis', 'cache-redis', 'database', 'redis:7-alpine', 'running']
			]
		};
	}
	return {
		columns: [
			{ name: 'id', data_type: 'uuid', udt_name: 'uuid', is_nullable: false, is_primary_key: true },
			{ name: 'name', data_type: 'text', udt_name: 'text', is_nullable: false, is_primary_key: false },
			{ name: 'slug', data_type: 'text', udt_name: 'text', is_nullable: false, is_primary_key: false },
			{ name: 'plan_id', data_type: 'text', udt_name: 'text', is_nullable: true, is_primary_key: false },
			{ name: 'created_at', data_type: 'timestamptz', udt_name: 'timestamptz', is_nullable: false, is_primary_key: false }
		],
		rows: [
			['org-1', 'Acme Cloud', 'acme-cloud', 'plan-pro', daysAgo(90)],
			['org-2', 'Starlight Labs', 'starlight-labs', 'plan-scale', daysAgo(45)],
			['org-3', 'Harbor Ops Sandbox', 'harbor-ops', 'plan-free', daysAgo(14)]
		]
	};
}

function runPreviewSql(sql: string) {
	const q = sql.toLowerCase();
	if (q.includes('information_schema.tables')) {
		return {
			columns: ['table_name', 'row_count'],
			rows: [
				['users', 3],
				['organizations', 3],
				['projects', 3],
				['services', 3],
				['deployments', 42],
				['audit_logs', 118]
			],
			row_count: 6,
			truncated: false,
			execution_time_ms: 8
		};
	}
	if (q.includes('information_schema.columns')) {
		const m = sql.match(/table_name\s*=\s*'([^']+)'/i);
		const tbl = m?.[1] ?? 'organizations';
		const fx = getPreviewTableFixture(tbl);
		return {
			columns: ['column_name', 'data_type', 'udt_name', 'is_nullable', 'column_default'],
			rows: fx.columns.map((c) => [c.name, c.data_type, c.udt_name, c.is_nullable ? 'YES' : 'NO', null]),
			row_count: fx.columns.length,
			truncated: false,
			execution_time_ms: 6
		};
	}
	if (q.includes('pg_roles')) {
		return {
			columns: ['role', 'superuser', 'can_login', 'create_db', 'create_role', 'conn_limit', 'valid_until'],
			rows: DB_USERS.map((u) => [u.name, u.is_superuser, u.can_login, u.can_create_db, u.can_create_role, u.conn_limit, u.valid_until]),
			row_count: DB_USERS.length,
			truncated: false,
			execution_time_ms: 5
		};
	}
	if (q.includes('pg_stat_user_tables')) {
		return {
			columns: ['table_name', 'est_rows'],
			rows: DB_TABLES.filter((t) => !t.is_partition).map((t) => [t.name, t.row_count]),
			row_count: DB_TABLES.filter((t) => !t.is_partition).length,
			truncated: false,
			execution_time_ms: 11
		};
	}
	const tableMatch = sql.match(/\bfrom\s+["`]?([a-zA-Z0-9_]+)["`]?/i);
	const tblName = tableMatch?.[1] ?? 'organizations';
	const fx = getPreviewTableFixture(tblName);
	return {
		columns: fx.columns.map((c) => c.name),
		rows: fx.rows,
		row_count: fx.rows.length,
		truncated: false,
		execution_time_ms: 9
	};
}

export async function handlePreviewRequest(event: RequestEvent): Promise<Response | null> {
	const pathname = event.url.pathname;
	const method = event.request.method.toUpperCase();
	const url = event.url;

	if (!pathname.startsWith('/api') && !pathname.startsWith('/apps/preview/') && !pathname.startsWith('/integrations')) {
		return null;
	}

	if (pathname.startsWith('/apps/preview/')) {
		return new Response(
			`<!doctype html><html><body style="font-family:sans-serif;padding:32px;background:#f4f7ff;color:#141b2c"><h1>AI Playground Preview</h1><p>Live sandbox preview running on port 5173.</p></body></html>`,
			{ status: 200, headers: { 'content-type': 'text/html' } }
		);
	}

	const apiPath = pathname.replace(/^\/api/, '') || '/';
	const referer = event.request.headers.get('referer') ?? '';

	// ── Setup / Auth ────────────────────────────────────────────────────────────
	if (apiPath === '/setup/status') {
		const isSetupRoute = referer.includes('/setup') || url.searchParams.get('uninit') === '1';
		return json({ initialized: !isSetupRoute });
	}
	if (apiPath === '/setup/check-docker') {
		return json({ available: true, version: '27.4.1', swarm_active: true });
	}
	if (apiPath === '/setup/init' || apiPath === '/setup/restore') {
		return json({ access_token: 'preview-jwt-token', user: USER_ME });
	}
	if (apiPath === '/auth/me') return json(USER_ME);
	if (apiPath === '/auth/refresh' || apiPath === '/auth/login' || apiPath === '/auth/register') {
		return json({ access_token: 'preview-jwt-token', user: USER_ME });
	}
	if (apiPath === '/auth/logout' || apiPath === '/auth/me/password') return json({ ok: true });

	// ── Invites & Plans ─────────────────────────────────────────────────────────
	if (apiPath.startsWith('/invite/') || apiPath.startsWith('/invites/')) {
		return json({
			token: apiPath.split('/').pop() ?? 'demo-invite-token',
			org_id: 'org-1',
			org_name: 'Acme Cloud',
			email: 'new.teammate@acme.cloud',
			role: 'admin',
			permissions: ['shipyard:org-1:projects:read', 'shipyard:org-1:deployments:read'],
			project_assignments: [{ project_id: 'proj-1', permissions: ['deploy'] }],
			expires_at: daysAhead(5),
			is_expired: false,
			is_accepted: false
		});
	}
	if (apiPath === '/plans' || apiPath === '/admin/plans') return json(PLANS);
	if (apiPath.startsWith('/admin/plans/')) return json(PLANS[1]);

	// ── Orgs & Org Sub-resources ────────────────────────────────────────────────
	if (apiPath === '/orgs' && method === 'GET') {
		if (referer.includes('/onboarding')) return json([]);
		return json(ORGS);
	}
	if (apiPath === '/orgs' && method === 'POST') return json(ORGS[0], 201);
	if (apiPath === '/orgs/search') return json(ORGS.map((o) => ({ id: o.id, name: o.name, slug: o.slug })));

	if (/^\/orgs\/[^/]+$/.test(apiPath)) return json(ORGS[0]);
	if (/^\/orgs\/[^/]+\/quota$/.test(apiPath)) {
		return json({
			org_id: 'org-1',
			plan_id: 'plan-pro',
			max_projects: 12,
			max_members: 15,
			max_replicas: 10,
			max_parallel_deployments: 4,
			max_git_providers: 10,
			max_orgs: 5,
			node_count: 3,
			cpu_cores: 8,
			memory_mb: 16384,
			dormant_after_days: 30,
			projects_used: 3,
			members_used: 3
		});
	}
	if (/^\/orgs\/[^/]+\/billing$/.test(apiPath)) {
		return json({
			org_id: 'org-1',
			stripe_customer_id: 'cus_HarborDemo99',
			stripe_sub_id: 'sub_HarborPro2026',
			tier: 'pro',
			sub_status: 'active',
			current_period_end: daysAhead(19),
			updated_at: daysAgo(1)
		});
	}
	if (/^\/orgs\/[^/]+\/billing\/history$/.test(apiPath)) {
		return json([
			{ id: 'pay-1', org_id: 'org-1', plan_id: 'plan-pro', plan_name: 'Harbor Pro', stripe_payment_intent_id: 'pi_3Qa991x', amount: 4900, currency: 'usd', status: 'succeeded', description: 'Monthly subscription — Harbor Pro', created_at: daysAgo(11) },
			{ id: 'pay-2', org_id: 'org-1', plan_id: 'plan-pro', plan_name: 'Harbor Pro', stripe_payment_intent_id: 'pi_3Pa104k', amount: 4900, currency: 'usd', status: 'succeeded', description: 'Monthly subscription — Harbor Pro', created_at: daysAgo(41) }
		]);
	}
	if (/^\/orgs\/[^/]+\/nodes$/.test(apiPath)) return json(COMPUTE_NODES.filter((n) => n.org_id === 'org-1'));
	if (/^\/orgs\/[^/]+\/members\/me$/.test(apiPath)) return json(MEMBERS[0]);
	if (/^\/orgs\/[^/]+\/members$/.test(apiPath)) return json(MEMBERS);
	if (/^\/orgs\/[^/]+\/invitations$/.test(apiPath)) {
		return json([
			{
				id: 'inv-1',
				org_id: 'org-1',
				email: 'sre-lead@acme.cloud',
				role: 'admin',
				permissions: ['shipyard:org-1:settings:read'],
				project_assignments: [],
				token: 'tok_pending_01',
				expires_at: daysAhead(4),
				accepted_at: null,
				created_at: daysAgo(1)
			}
		]);
	}
	if (/^\/orgs\/[^/]+\/git-providers$/.test(apiPath)) {
		return json([
			{ id: 'gp-1', org_id: 'org-1', name: 'Acme GitHub', provider_type: 'github', auth_type: 'oauth', token: '••••••••', username: 'acme-cloud', created_at: daysAgo(80), updated_at: daysAgo(10) },
			{ id: 'gp-2', org_id: 'org-1', name: 'Internal GitLab', provider_type: 'gitlab', auth_type: 'pat', token: '••••••••', username: 'shipyard-bot', created_at: daysAgo(32), updated_at: daysAgo(5) }
		]);
	}
	if (/^\/orgs\/[^/]+\/cloudflare$/.test(apiPath)) {
		return json({
			id: 'cf-1',
			org_id: 'org-1',
			api_token: 'cf_live_••••••••',
			account_id: '9a8b7c6d5e4f3a2b1c0d',
			account_name: 'Acme Cloud DNS',
			created_at: daysAgo(60),
			zones: [
				{ id: 'zone-1', name: 'acme.cloud' },
				{ id: 'zone-2', name: 'harbor.dev' }
			]
		});
	}
	if (/^\/orgs\/[^/]+\/transfers$/.test(apiPath)) {
		return json({
			incoming_service_transfers: [
				{
					id: 'trf-in-1',
					service_id: 'svc-99',
					service_name: 'billing-webhook',
					service_slug: 'billing-webhook',
					source_project_id: 'proj-ext',
					source_project_name: 'Legacy Monolith',
					source_org_id: 'org-2',
					source_org_name: 'Starlight Labs',
					source_org_slug: 'starlight-labs',
					target_org_id: 'org-1',
					target_org_name: 'Acme Cloud',
					target_org_slug: 'acme-cloud',
					target_project_id: null,
					target_project_name: null,
					status: 'pending_claim',
					error_message: null,
					created_at: hoursAgo(6),
					updated_at: hoursAgo(6)
				}
			],
			outgoing_service_transfers: [
				{
					id: 'trf-out-1',
					service_id: 'svc-2',
					service_name: 'worker-queue',
					service_slug: 'worker-queue',
					source_project_id: 'proj-1',
					source_project_name: 'Core Platform',
					source_org_id: 'org-1',
					source_org_name: 'Acme Cloud',
					source_org_slug: 'acme-cloud',
					target_org_id: 'org-2',
					target_org_name: 'Starlight Labs',
					target_org_slug: 'starlight-labs',
					target_project_id: 'proj-2',
					target_project_name: 'Analytics Core',
					status: 'completed',
					error_message: null,
					created_at: daysAgo(3),
					updated_at: daysAgo(3)
				}
			],
			project_transfers: [
				{
					id: 'ptrf-1',
					project_id: 'proj-2',
					project_name: 'Analytics Core',
					project_slug: 'analytics-core',
					source_org_id: 'org-2',
					source_org_name: 'Starlight Labs',
					source_org_slug: 'starlight-labs',
					target_org_id: 'org-1',
					target_org_name: 'Acme Cloud',
					target_org_slug: 'acme-cloud',
					status: 'completed',
					error_message: null,
					created_at: daysAgo(25),
					updated_at: daysAgo(25)
				}
			]
		});
	}
	if (/^\/orgs\/[^/]+\/audit-logs$/.test(apiPath) || apiPath === '/admin/audit-logs') {
		return json([
			{ id: 'aud-1', user_id: 'usr-1', action: 'service.deploy', resource_type: 'service', resource_id: 'svc-1', ip_address: '198.51.100.24', metadata: { branch: 'main', image: 'api-gateway:v2.14.0' }, created_at: minsAgo(14) },
			{ id: 'aud-2', user_id: 'usr-2', action: 'domain.create', resource_type: 'domain', resource_id: 'dom-1', ip_address: '198.51.100.81', metadata: { hostname: 'api.acme.cloud', tls: true }, created_at: hoursAgo(3) },
			{ id: 'aud-3', user_id: 'usr-1', action: 'member.invite', resource_type: 'invitation', resource_id: 'inv-1', ip_address: '198.51.100.24', metadata: { email: 'sre-lead@acme.cloud', role: 'admin' }, created_at: daysAgo(1) }
		]);
	}
	if (/^\/orgs\/[^/]+\/logs\/stats$/.test(apiPath) || apiPath === '/admin/logs/stats') return json(LOG_STATS);
	if (/^\/orgs\/[^/]+\/logs$/.test(apiPath) || /^\/projects\/[^/]+\/logs$/.test(apiPath) || /^\/services\/[^/]+\/logs$/.test(apiPath) || apiPath === '/admin/logs') {
		return json({ entries: LOG_ENTRIES, next_cursor: null });
	}

	// ── Registry (Org & Admin) ──────────────────────────────────────────────────
	if (/^\/orgs\/[^/]+\/registry\/info$/.test(apiPath)) {
		return json({
			hostname: 'registry.acme.cloud',
			storage_type: 's3',
			total_namespaces: 2,
			total_artifacts: 18,
			total_blobs: 64,
			total_blob_size: 1_840_000_000
		});
	}
	if (/^\/orgs\/[^/]+\/registry\/external-registries$/.test(apiPath)) {
		return json([
			{ id: 'ext-1', name: 'GitHub Container Registry', url: 'ghcr.io', username: 'acme-cloud', created_at: daysAgo(40) },
			{ id: 'ext-2', name: 'Docker Hub', url: 'registry-1.docker.io', username: 'acmeops', created_at: daysAgo(15) }
		]);
	}
	if (/^\/orgs\/[^/]+\/registry\/namespaces$/.test(apiPath)) {
		return json({
			items: [
				{ id: 'ns-1', slug: 'core', artifact_count: 12, total_size: 1_240_000_000, last_pushed: minsAgo(14), created_at: daysAgo(60) },
				{ id: 'ns-2', slug: 'edge', artifact_count: 6, total_size: 600_000_000, last_pushed: hoursAgo(8), created_at: daysAgo(22) }
			],
			total: 2
		});
	}
	if (/^\/orgs\/[^/]+\/registry\/namespaces\/[^/]+\/repos$/.test(apiPath) || /^\/admin\/registry\/namespaces\/[^/]+\/repos$/.test(apiPath)) {
		return json([
			{ repo: 'api-gateway', kind: 'docker_image', tag_count: 8, total_size: 740_000_000, last_pushed: minsAgo(14) },
			{ repo: 'worker-queue', kind: 'docker_image', tag_count: 4, total_size: 500_000_000, last_pushed: hoursAgo(3) }
		]);
	}
	if (/^\/orgs\/[^/]+\/registry\/namespaces\/[^/]+\/repos\/[^/]+\/tags$/.test(apiPath)) {
		return json([
			{ id: 'tag-1', tag: 'v2.14.0', kind: 'docker_image', size_bytes: 94_200_000, manifest_digest: 'sha256:9f4a21c8e0b2a31c98ff2014c8812a', metadata: { arch: 'amd64', os: 'linux' }, pushed_at: minsAgo(14) },
			{ id: 'tag-2', tag: 'latest', kind: 'docker_image', size_bytes: 94_200_000, manifest_digest: 'sha256:9f4a21c8e0b2a31c98ff2014c8812a', metadata: { arch: 'amd64', os: 'linux' }, pushed_at: minsAgo(14) },
			{ id: 'tag-3', tag: 'v2.13.4', kind: 'docker_image', size_bytes: 91_800_000, manifest_digest: 'sha256:4b120ef73a90c81102fe84a2d9041b', metadata: { arch: 'amd64', os: 'linux' }, pushed_at: daysAgo(2) }
		]);
	}

	// ── Projects, Services, Deployments, Edge Functions & Sandbox ───────────────
	if (/^\/orgs\/[^/]+\/projects$/.test(apiPath)) return json(PROJECTS);
	if (/^\/orgs\/[^/]+\/projects\/[^/]+$/.test(apiPath)) return json(PROJECTS[0]);
	if (/^\/projects\/[^/]+\/topology$/.test(apiPath)) return json(TOPOLOGY);
	if (/^\/projects\/([^/]+)\/services$/.test(apiPath)) {
		const pid = apiPath.split('/')[2];
		return json(SERVICES.filter((s) => s.project_id === pid));
	}
	const svcDetailMatch = apiPath.match(/^\/projects\/[^/]+\/services\/([^/]+)$/);
	if (svcDetailMatch) {
		const sid = decodeURIComponent(svcDetailMatch[1]);
		return json(SERVICES.find((s) => s.id === sid) ?? SERVICES[0]);
	}
	if (/^\/projects\/[^/]+\/networks$/.test(apiPath)) {
		return json([
			{ id: 'net-1', project_id: 'proj-1', name: 'backend-mesh', driver: 'overlay', subnet: '10.24.8.0/24', created_at: daysAgo(55) }
		]);
	}
	if (/^\/projects\/[^/]+\/volumes$/.test(apiPath) || /^\/services\/[^/]+\/volumes$/.test(apiPath)) {
		return json([
			{ id: 'v-1', service_id: 'svc-db', name: 'pgdata-primary', mount_path: '/var/lib/postgresql/data', driver: 'local', size_mb: 18420, created_at: daysAgo(58) }
		]);
	}
	if (/^\/services\/[^/]+\/domains$/.test(apiPath)) {
		return json([
			{ id: 'd-1', service_id: 'svc-1', hostname: 'api.acme.cloud', tls_enabled: true, traefik_router_name: 'svc-1-api', cert_provider: 'letsencrypt', port: 8080, created_at: daysAgo(50), cloudflare_zone_id: 'zone-1', cloudflare_record_id: 'rec-1' }
		]);
	}
	if (/^\/services\/([^/]+)\/deployments$/.test(apiPath)) {
		const sid = apiPath.split('/')[2];
		return json(DEPLOYMENTS.filter((d) => d.service_id === sid));
	}
	if (/^\/services\/[^/]+\/containers$/.test(apiPath)) {
		return json([
			{ id: 'c-1', docker_container_id: 'f91a2e4c8b01', docker_task_id: 'task-01', node_id: 'node-1', replica_index: 1, status: 'running', status_message: 'Up 3 hours (healthy)', image: 'registry.acme.cloud/core/api-gateway:v2.14.0', started_at: hoursAgo(3), finished_at: null, exit_code: null }
		]);
	}
	if (/^\/services\/[^/]+\/env$/.test(apiPath)) {
		return json([
			{ id: 'env-1', service_id: 'svc-1', key: 'PORT', value_encrypted: '8080', is_secret: false, created_at: daysAgo(30) },
			{ id: 'env-2', service_id: 'svc-1', key: 'DATABASE_URL', value_encrypted: '••••••••', is_secret: true, created_at: daysAgo(30) }
		]);
	}
	if (/^\/services\/[^/]+\/static\/config$/.test(apiPath)) {
		return json({ service_id: 'svc-static', source: 'git', build_command: 'npm run build', output_dir: 'build', node_version: '22', install_command: 'npm ci', framework: 'sveltekit', deploy_config: null, git_deploy_strategy: 'push', git_deploy_branch: 'main', git_deploy_tag_pattern: null });
	}
	if (/^\/deployments\/[^/]+$/.test(apiPath)) return json(DEPLOYMENTS[0]);
	if (/^\/deployments\/[^/]+\/steps$/.test(apiPath)) {
		return json([
			{ id: 'st-1', deployment_id: 'dep-1', name: 'Clone repository', status: 'success', order_index: 1, started_at: minsAgo(14), finished_at: minsAgo(14) },
			{ id: 'st-2', deployment_id: 'dep-1', name: 'Build OCI image', status: 'success', order_index: 2, started_at: minsAgo(14), finished_at: minsAgo(13) },
			{ id: 'st-3', deployment_id: 'dep-1', name: 'Roll out Swarm service', status: 'success', order_index: 3, started_at: minsAgo(13), finished_at: minsAgo(12) }
		]);
	}
	if (/^\/deployments\/[^/]+\/logs$/.test(apiPath)) {
		return json([
			{ id: 'dl-1', deployment_id: 'dep-1', step_id: 'st-1', level: 'info', message: 'Checked out branch main at 9f4a21c', timestamp: minsAgo(14) },
			{ id: 'dl-2', deployment_id: 'dep-1', step_id: 'st-2', level: 'info', message: 'Successfully pushed registry.acme.cloud/core/api-gateway:v2.14.0', timestamp: minsAgo(13) },
			{ id: 'dl-3', deployment_id: 'dep-1', step_id: 'st-3', level: 'info', message: 'Service converged 3/3 replicas healthy', timestamp: minsAgo(12) }
		]);
	}

	// ── Sandbox Editor ──────────────────────────────────────────────────────────
	if (/^\/apps\/[^/]+\/sandbox\/start$/.test(apiPath) || /^\/apps\/[^/]+\/sandbox\/status$/.test(apiPath)) {
		return json({
			service_id: 'svc-sandbox-1',
			status: 'running',
			container_id: 'sbx-ctr-01',
			container_name: 'shipyard-sandbox-ai-playground',
			preview_url: '/apps/preview/svc-sandbox-1/',
			last_heartbeat_at: minsAgo(1),
			started_at: minsAgo(18),
			pending: false,
			last_error: null
		});
	}
	if (/^\/apps\/[^/]+\/files\/tree$/.test(apiPath)) {
		return json({
			entries: [
				{ path: 'src', name: 'src', is_dir: true },
				{ path: 'src/App.tsx', name: 'App.tsx', is_dir: false },
				{ path: 'src/index.css', name: 'index.css', is_dir: false },
				{ path: 'package.json', name: 'package.json', is_dir: false },
				{ path: 'README.md', name: 'README.md', is_dir: false }
			],
			truncated: false
		});
	}
	if (/^\/apps\/[^/]+\/files\/content$/.test(apiPath)) {
		const path = url.searchParams.get('path') ?? 'src/App.tsx';
		return json(SANDBOX_FILES[path] ?? SANDBOX_FILES['src/App.tsx']);
	}
	if (/^\/apps\/[^/]+\/sandbox\/heartbeat$/.test(apiPath)) return json({ ok: true });

	// ── Platform / Settings Shared ──────────────────────────────────────────────
	if (apiPath === '/settings' && method === 'GET') return json(PLATFORM_SETTINGS);
	if (apiPath === '/settings' && method === 'PUT') return json(PLATFORM_SETTINGS);
	if (apiPath === '/settings/deployments') return json({ max_parallel_deployments: 4 });
	if (apiPath === '/settings/traefik/static') {
		return json({
			path: '/etc/traefik/traefik.yml',
			exists: true,
			error: null,
			content: `api:\n  dashboard: true\nproviders:\n  swarm:\n    exposedByDefault: false\nentryPoints:\n  web:\n    address: ":80"\n  websecure:\n    address: ":443"\n`
		});
	}
	if (apiPath === '/settings/traefik/dynamic') {
		return json({
			dir: '/etc/traefik/dynamic',
			error: null,
			files: [{ name: 'shipyard-routes.yml' }, { name: 'tls-options.yml' }]
		});
	}
	if (apiPath.startsWith('/settings/traefik/dynamic/')) {
		return json({
			path: '/etc/traefik/dynamic/shipyard-routes.yml',
			exists: true,
			error: null,
			content: `http:\n  routers:\n    acme-api:\n      rule: "Host(\`api.acme.cloud\`)"\n      service: api-gateway\n      tls:\n        certResolver: letsencrypt\n`
		});
	}

	// ── Admin Endpoints ─────────────────────────────────────────────────────────
	if (apiPath === '/admin/stats') {
		return json({ total_orgs: 142, total_users: 684, paid_orgs: 58, active_nodes: 27 });
	}
	if (apiPath === '/admin/orgs') {
		return json([
			{ id: 'org-1', name: 'Acme Cloud', slug: 'acme-cloud', tier: 'Harbor Pro', sub_status: 'active', member_count: 14, node_count: 4, created_at: daysAgo(90) },
			{ id: 'org-2', name: 'Starlight Labs', slug: 'starlight-labs', tier: 'Fleet Scale', sub_status: 'active', member_count: 32, node_count: 9, created_at: daysAgo(45) },
			{ id: 'org-3', name: 'Harbor Ops Sandbox', slug: 'harbor-ops', tier: 'Starter', sub_status: 'active', member_count: 2, node_count: 1, created_at: daysAgo(14) }
		]);
	}
	if (apiPath === '/admin/users') {
		return json([
			{ id: 'usr-1', email: 'alex.rivera@acme.cloud', is_superadmin: true, is_suspended: false, org_count: 3, created_at: daysAgo(120) },
			{ id: 'usr-2', email: 'maya.lin@acme.cloud', is_superadmin: false, is_suspended: false, org_count: 2, created_at: daysAgo(62) },
			{ id: 'usr-3', email: 'devon.patel@acme.cloud', is_superadmin: false, is_suspended: false, org_count: 1, created_at: daysAgo(18) }
		]);
	}
	if (apiPath === '/admin/staff') {
		return json([
			{ id: 'usr-1', email: 'alex.rivera@acme.cloud', staff_permissions: ['admin:*'], created_at: daysAgo(120) },
			{ id: 'usr-4', email: 'ops.oncall@harbor.dev', staff_permissions: ['admin:nodes:read', 'admin:logs:read', 'admin:deployments:read'], created_at: daysAgo(55) }
		]);
	}
	if (apiPath === '/admin/projects') {
		return json({
			items: [
				{ id: 'proj-1', name: 'Core Platform', slug: 'core-platform', org_id: 'org-1', org_name: 'Acme Cloud', org_slug: 'acme-cloud', service_count: 5, created_at: daysAgo(60) },
				{ id: 'proj-2', name: 'Analytics Core', slug: 'analytics-core', org_id: 'org-1', org_name: 'Acme Cloud', org_slug: 'acme-cloud', service_count: 3, created_at: daysAgo(25) },
				{ id: 'proj-4', name: 'Inference Mesh', slug: 'inference-mesh', org_id: 'org-2', org_name: 'Starlight Labs', org_slug: 'starlight-labs', service_count: 7, created_at: daysAgo(30) }
			],
			total: 3
		});
	}
	if (apiPath === '/admin/integrations') {
		return json([
			{
				id: 'int-1',
				name: 'Nomi Control Plane',
				created_at: daysAgo(45),
				org_count: 2,
				keys: [{ id: 'ik-1', name: 'prod-sync', prefix: 'sy_int_8f2a', scopes: ['orgs:write', 'deployments:read'], created_at: daysAgo(45), last_used_at: minsAgo(6), revoked_at: null }],
				orgs: [{ id: 'org-2', name: 'Starlight Labs', slug: 'starlight-labs', external_id: 'nomi_org_814' }]
			}
		]);
	}
	if (/^\/admin\/integrations\/[^/]+\/orgs$/.test(apiPath)) {
		return json({
			items: [{ id: 'org-2', name: 'Starlight Labs', slug: 'starlight-labs', external_id: 'nomi_org_814' }],
			total: 1,
			page: 1,
			limit: 20,
			total_pages: 1
		});
	}
	if (/^\/admin\/integrations\/[^/]+\/webhooks$/.test(apiPath)) {
		return json([
			{ id: 'wh-1', url: 'https://nomi.acme.cloud/webhooks/shipyard', events: ['deployment.succeeded', 'deployment.failed'], enabled: true, org: null, created_at: daysAgo(20) }
		]);
	}
	if (apiPath === '/admin/deployments/app') {
		return json({
			items: [
				{ id: 'dep-1', org_name: 'Acme Cloud', org_slug: 'acme-cloud', service_name: 'API Gateway', status: 'success', triggered_by: 'alex.rivera@acme.cloud', created_at: minsAgo(14), finished_at: minsAgo(12) },
				{ id: 'dep-2', org_name: 'Acme Cloud', org_slug: 'acme-cloud', service_name: 'Worker Queue', status: 'running', triggered_by: 'github-webhook', created_at: minsAgo(3), finished_at: null },
				{ id: 'dep-4', org_name: 'Starlight Labs', org_slug: 'starlight-labs', service_name: 'Model Router', status: 'success', triggered_by: 'ci-bot', created_at: hoursAgo(2), finished_at: hoursAgo(2) }
			],
			total: 3
		});
	}
	if (apiPath === '/admin/deployments/provisioning') {
		return json({
			items: [
				{ id: 'node-3', org_name: 'Starlight Labs', org_slug: 'starlight-labs', name: 'ap-sg-wrk-01', provider: 'digitalocean', region: 'sgp1', status: 'cloud_init_running', created_at: minsAgo(12) }
			],
			total: 1
		});
	}
	if (apiPath === '/admin/deployments') {
		return rawJson({ data: DEPLOYMENTS, stats: { total: 3, running: 1, queued: 0, failed: 0, success: 2 }, page: 1, per_page: 20, total: 3 });
	}
	if (apiPath === '/admin/telemetry/installs/summary') {
		return json({
			fresh_installs: 1284,
			reinstalls: 194,
			worker_installs: 842,
			failed_installs: 23,
			failed_shipyard_installs: 14,
			failed_worker_installs: 9,
			total_events: 2343,
			by_os: [
				{ label: 'Ubuntu 24.04', count: 1420 },
				{ label: 'Debian 12', count: 612 },
				{ label: 'Rocky Linux 9', count: 311 }
			],
			by_version: [
				{ label: 'v0.18.2', count: 1640 },
				{ label: 'v0.18.1', count: 520 },
				{ label: 'v0.17.9', count: 183 }
			],
			by_failed_step: [
				{ label: 'docker-swarm-join', count: 14 },
				{ label: 'traefik-acme', count: 9 }
			],
			daily: Array.from({ length: 14 }, (_, i) => ({
				date: daysAgo(13 - i).slice(0, 10),
				fresh_installs: 12 + ((i * 5) % 18),
				reinstalls: 2 + (i % 5),
				worker_installs: 8 + ((i * 3) % 12),
				failed_installs: i % 4 === 0 ? 2 : 0
			}))
		});
	}
	if (apiPath === '/admin/telemetry/installs') {
		return json({
			items: [
				{ id: 'ins-1', install_id: 'inst_88fa10c', install_type: 'fresh_install', status: 'succeeded', version: 'v0.18.2', os_id: 'ubuntu', os_version: '24.04', arch: 'x86_64', step: 'complete', exit_code: 0, error_message: null, created_at: hoursAgo(1) },
				{ id: 'ins-2', install_id: 'inst_419cc01', install_type: 'worker_install', status: 'succeeded', version: 'v0.18.2', os_id: 'debian', os_version: '12', arch: 'arm64', step: 'complete', exit_code: 0, error_message: null, created_at: hoursAgo(4) }
			],
			total: 2,
			page: 1,
			limit: 25
		});
	}
	if (apiPath === '/admin/nodes') return json(COMPUTE_NODES);
	if (apiPath === '/admin/swarm/nodes' || apiPath === '/admin/docker/nodes') {
		return json([
			{ id: 'swm-node-1', hostname: 'us-east-mgr-01', role: 'manager', status: 'ready', availability: 'active', engine_version: '27.4.1', addr: '10.200.0.10' },
			{ id: 'swm-node-2', hostname: 'eu-central-wrk-02', role: 'worker', status: 'ready', availability: 'active', engine_version: '27.4.1', addr: '10.200.0.11' }
		]);
	}
	if (apiPath === '/admin/docker/swarm/join-tokens') {
		return json({ worker: 'SWMTKN-1-4previewworker892a-abcdef123456', manager: 'SWMTKN-1-4previewmgr892a-fedcba654321', addr: '10.200.0.10:2377' });
	}
	if (apiPath === '/admin/infra/core-services') {
		return json([
			{ id: 'core-api', name: 'shipyard-api', state: 'running', status: 'Up 21 days (healthy)', image: 'ghcr.io/shipyard/api:v0.18.2' },
			{ id: 'core-proxy', name: 'traefik', state: 'running', status: 'Up 21 days (healthy)', image: 'traefik:v3.2' },
			{ id: 'core-pg', name: 'postgres', state: 'running', status: 'Up 21 days (healthy)', image: 'postgres:16-alpine' },
			{ id: 'core-redis', name: 'redis', state: 'running', status: 'Up 21 days (healthy)', image: 'redis:7-alpine' }
		]);
	}
	if (apiPath === '/admin/docker/containers/resource-stats') {
		return json({
			'shipyard-api': { cpu_pct: 6.4, mem_used_mb: 148 },
			traefik: { cpu_pct: 3.1, mem_used_mb: 82 },
			postgres: { cpu_pct: 8.7, mem_used_mb: 512 },
			redis: { cpu_pct: 1.2, mem_used_mb: 44 }
		});
	}
	if (apiPath === '/admin/host-ip') return json({ ip: '5.161.212.44' });
	if (apiPath === '/admin/system/stream') {
		return sse([
			{
				data: {
					cpu_usage_pct: 24.8,
					memory_total_mb: 32768,
					memory_used_mb: 14220,
					memory_used_pct: 43.4,
					swap_total_mb: 4096,
					swap_used_mb: 180,
					uptime_secs: 1843200,
					disks: [
						{ mount: '/', used_pct: 38.2, used_gb: 61.1, total_gb: 160.0 },
						{ mount: '/var/lib/docker', used_pct: 52.6, used_gb: 210.4, total_gb: 400.0 }
					],
					networks: [
						{ iface: 'eth0', rx_bytes: 94_210_000_000, tx_bytes: 128_440_000_000 },
						{ iface: 'wg0', rx_bytes: 18_400_000_000, tx_bytes: 16_920_000_000 }
					],
					container_stats: {
						'shipyard-api': { cpu_pct: 6.4, mem_used_mb: 148, mem_limit_mb: 1024, mem_pct: 14.4 },
						traefik: { cpu_pct: 3.1, mem_used_mb: 82, mem_limit_mb: 512, mem_pct: 16.0 },
						postgres: { cpu_pct: 8.7, mem_used_mb: 512, mem_limit_mb: 2048, mem_pct: 25.0 },
						redis: { cpu_pct: 1.2, mem_used_mb: 44, mem_limit_mb: 512, mem_pct: 8.6 }
					},
					cluster: {
						cpu_usage_pct: 24.8,
						cpu_cores: 16,
						live_nodes: 2,
						total_nodes: 2,
						memory_used_mb: 14220,
						memory_total_mb: 32768,
						memory_used_pct: 43.4,
						disk_used_gb: 271.5,
						disk_total_gb: 560.0,
						disk_used_pct: 48.5
					},
					nodes: [
						{
							node_id: 'swm-node-1',
							hostname: 'us-east-mgr-01',
							role: 'manager',
							status: 'ready',
							live: true,
							cpu_cores: 8,
							cpu_usage_pct: 28.4,
							memory_total_mb: 16384,
							memory_used_mb: 7940,
							memory_used_pct: 48.5,
							swap_total_mb: 2048,
							swap_used_mb: 120,
							uptime_secs: 1843200,
							disks: [{ mount: '/', used_pct: 38.2, used_gb: 61.1, total_gb: 160.0 }],
							networks: [{ iface: 'eth0', rx_bytes: 62_100_000_000, tx_bytes: 84_200_000_000 }]
						},
						{
							node_id: 'swm-node-2',
							hostname: 'eu-central-wrk-02',
							role: 'worker',
							status: 'ready',
							live: true,
							cpu_cores: 8,
							cpu_usage_pct: 21.2,
							memory_total_mb: 16384,
							memory_used_mb: 6280,
							memory_used_pct: 38.3,
							swap_total_mb: 2048,
							swap_used_mb: 60,
							uptime_secs: 1204000,
							disks: [{ mount: '/', used_pct: 52.6, used_gb: 210.4, total_gb: 400.0 }],
							networks: [{ iface: 'eth0', rx_bytes: 32_110_000_000, tx_bytes: 44_240_000_000 }]
						}
					]
				}
			}
		]);
	}
	if (apiPath === '/admin/docker/containers') {
		return json([
			{ id: 'f91a2e4c8b01a111', names: ['/api-gateway.1.9x2a'], image: 'registry.acme.cloud/core/api-gateway:v2.14.0', status: 'Up 3 hours (healthy)', state: 'running', created: Math.floor(now / 1000) - 10800, ports: ['0.0.0.0:8080->8080/tcp'], labels: { 'com.docker.swarm.service.name': 'api-gateway' } },
			{ id: 'c42b9d107e33b222', names: ['/worker-queue.1.8k1p'], image: 'registry.acme.cloud/core/worker:v1.9.2', status: 'Up 5 hours', state: 'running', created: Math.floor(now / 1000) - 18000, ports: ['9090/tcp'], labels: { 'com.docker.swarm.service.name': 'worker-queue' } },
			{ id: 'a10e44b19c02d333', names: ['/traefik-proxy'], image: 'traefik:v3.2', status: 'Up 21 days (healthy)', state: 'running', created: Math.floor(now / 1000) - 1814400, ports: ['80/tcp', '443/tcp'], labels: { 'shipyard.core': 'true' } }
		]);
	}
	if (apiPath === '/admin/docker/services') {
		return json([
			{ id: 'ds-1', name: 'api-gateway', image: 'registry.acme.cloud/core/api-gateway:v2.14.0', replicas: '3/3', running_tasks: 3, desired_tasks: 3, mode: 'replicated', ports: ['8080:8080'], updated_at: minsAgo(14) },
			{ id: 'ds-2', name: 'worker-queue', image: 'registry.acme.cloud/core/worker:v1.9.2', replicas: '2/2', running_tasks: 2, desired_tasks: 2, mode: 'replicated', ports: [], updated_at: hoursAgo(3) }
		]);
	}
	if (apiPath === '/admin/docker/volumes') {
		return json([
			{ name: 'pgdata-primary', driver: 'local', mountpoint: '/var/lib/docker/volumes/pgdata-primary/_data', scope: 'local', created_at: daysAgo(58), labels: {} },
			{ name: 'traefik-letsencrypt', driver: 'local', mountpoint: '/var/lib/docker/volumes/traefik-letsencrypt/_data', scope: 'local', created_at: daysAgo(90), labels: {} }
		]);
	}
	if (apiPath === '/admin/docker/networks') {
		return json([
			{ id: 'dn-1', name: 'shipyard_proxy', driver: 'overlay', scope: 'swarm', subnet: '10.20.0.0/24', internal: false, attachable: true },
			{ id: 'dn-2', name: 'backend-mesh', driver: 'overlay', scope: 'swarm', subnet: '10.24.8.0/24', internal: true, attachable: false }
		]);
	}
	if (apiPath === '/admin/docker/images') {
		return json([
			{ id: 'sha256:9f4a21c8', repo_tags: ['registry.acme.cloud/core/api-gateway:v2.14.0'], size: 94_200_000, created: Math.floor(now / 1000) - 840 },
			{ id: 'sha256:31be820a', repo_tags: ['postgres:16-alpine'], size: 248_000_000, created: Math.floor(now / 1000) - 5011200 },
			{ id: 'sha256:71c9920f', repo_tags: ['traefik:v3.2'], size: 162_400_000, created: Math.floor(now / 1000) - 7776000 }
		]);
	}
	if (apiPath === '/admin/migration/status') {
		return json({
			maintenance_mode: false,
			maintenance_reason: null,
			secret_key_fingerprint: 'sha256:4f91c20b...e812',
			registry_backend: 's3',
			counts: { users: 684, organizations: 142, projects: 318, services: 1204, dormant_projects: 19, domains: 412, volumes: 186 }
		});
	}
	if (apiPath === '/admin/migration/jobs') {
		return json([
			{
				id: 'mig-1',
				direction: 'export',
				transport: 's3',
				status: 'completed',
				scope_project_id: null,
				storage_key: 'migrations/harbor-snapshot-2026-12-15.tar.zst',
				size_bytes: 482_100_000,
				checksum_sha256: '8d9c4f119b2a44c1e0ff9a21b40812c4',
				manifest: { version: 2 },
				logs: [{ ts: hoursAgo(6), level: 'info', message: 'Snapshot verified and uploaded to S3' }],
				error_message: null,
				started_at: hoursAgo(6),
				finished_at: hoursAgo(6),
				created_at: hoursAgo(6)
			}
		]);
	}
	if (apiPath === '/admin/orphans') {
		return json({
			items: [
				{
					id: 'orp-1',
					resource_type: 'volume',
					path: 'legacy-redis-cache-04',
					size_bytes: 842_000_000,
					detected_at: daysAgo(4),
					auto_destruct_at: daysAhead(10),
					reason: 'Parent service deleted 4d ago'
				},
				{
					id: 'orp-2',
					resource_type: 'directory',
					path: '/var/lib/shipyard/tmp-build-981a',
					size_bytes: 312_000_000,
					detected_at: daysAgo(1),
					auto_destruct_at: daysAhead(2),
					reason: 'Failed build workspace'
				}
			],
			total_count: 2,
			total_size_bytes: 1_154_000_000
		});
	}
	if (apiPath === '/admin/orphans/settings') {
		return json({ orphan_retention_days: 14, auto_destruct_enabled: true, registry_gc_enabled: true });
	}
	if (apiPath === '/admin/registry/stats') {
		return json({ total_blobs: 64, total_blob_size: 1_840_000_000, total_artifacts: 18, total_namespaces: 4, hostname: 'registry.acme.cloud', storage_type: 's3' });
	}
	if (apiPath === '/admin/registry/namespaces') {
		return json([
			{ id: 'ns-1', slug: 'core', artifact_count: 12, total_size: 1_240_000_000, last_pushed: minsAgo(14), created_at: daysAgo(60) },
			{ id: 'ns-2', slug: 'edge', artifact_count: 6, total_size: 600_000_000, last_pushed: hoursAgo(8), created_at: daysAgo(22) }
		]);
	}
	if (apiPath === '/admin/storage/buckets') {
		return json([
			{ backend: 's3-r2', bucket: 'shipyard-artifacts-prod', endpoint: 'https://s3.us-east.acme.cloud' },
			{ backend: 's3-r2', bucket: 'shipyard-migrations', endpoint: 'https://s3.us-east.acme.cloud' }
		]);
	}
	if (apiPath === '/admin/storage/list') {
		return json({
			common_prefixes: ['artifacts/', 'migrations/', 'static-sites/'],
			objects: [
				{ key: 'manifest.json', size: 4218, last_modified: hoursAgo(2) },
				{ key: 'harbor-snapshot-latest.tar.zst', size: 482_100_000, last_modified: hoursAgo(6) }
			]
		});
	}
	if (apiPath === '/admin/storage/test') {
		return json({ ok: true, latency_ms: 24, bucket: 'shipyard-artifacts-prod' });
	}
	if (apiPath === '/admin/mqtt/clients') {
		return json([
			{ client_id: 'node-us-east-mgr-01', username: 'shipyard-node', remote_addr: '10.200.0.10:51240', proto_ver: 'MQTT v5', connected_at: daysAgo(4) },
			{ client_id: 'node-eu-central-wrk-02', username: 'shipyard-node', remote_addr: '10.200.0.11:49812', proto_ver: 'MQTT v5', connected_at: daysAgo(4) }
		]);
	}
	if (apiPath === '/admin/mqtt/subscriptions') {
		return json([
			{ client_id: 'node-us-east-mgr-01', topic: 'shipyard/deployments/#', qos: 1 },
			{ client_id: 'node-eu-central-wrk-02', topic: 'shipyard/nodes/eu-central-wrk-02/cmd', qos: 1 }
		]);
	}
	if (apiPath === '/admin/mqtt/topics') {
		return json([
			{ topic: 'shipyard/deployments/dep-1', messages: 24, last_published: minsAgo(12) },
			{ topic: 'shipyard/nodes/heartbeat', messages: 1842, last_published: minsAgo(1) }
		]);
	}
	if (apiPath === '/admin/mqtt/logs/stream') {
		return sse([
			{ data: `[${minsAgo(2)}] INFO mqtt_broker: client connected id=node-us-east-mgr-01 proto=5` },
			{ data: `[${minsAgo(1)}] INFO mqtt_broker: publish topic=shipyard/nodes/heartbeat qos=1` }
		]);
	}
	if (apiPath === '/admin/nginx-static/confs') {
		return json({ files: ['acme-marketing.conf', 'docs-acme-cloud.conf'], error: null });
	}
	if (apiPath.startsWith('/admin/nginx-static/confs/')) {
		return json({
			name: 'acme-marketing.conf',
			content: `server {\n  listen 80;\n  server_name acme.cloud docs.acme.cloud;\n  root /var/lib/shipyard/static/svc-static/dist;\n  try_files $uri $uri/ /index.html;\n}\n`
		});
	}
	if (apiPath === '/admin/db/tables') return json(DB_TABLES);
	if (apiPath === '/admin/db/users') return json(DB_USERS);
	if (apiPath === '/admin/db/query' && method === 'POST') {
		let bodySql = '';
		try {
			const body = (await event.request.json()) as { sql?: string };
			bodySql = body?.sql ?? '';
		} catch {
			bodySql = '';
		}
		return json(runPreviewSql(bodySql));
	}
	const colMatch = apiPath.match(/^\/admin\/db\/tables\/([^/]+)\/columns$/);
	if (colMatch) {
		return json(getPreviewTableFixture(decodeURIComponent(colMatch[1])).columns);
	}
	const rowsMatch = apiPath.match(/^\/admin\/db\/tables\/([^/]+)\/rows$/);
	if (rowsMatch) {
		const fx = getPreviewTableFixture(decodeURIComponent(rowsMatch[1]));
		return json({
			columns: fx.columns,
			rows: fx.rows,
			total: fx.rows.length,
			page: 1,
			per_page: 25
		});
	}
	if (/^\/services\/[^/]+\/db\/meta$/.test(apiPath)) {
		return json({
			engine: 'postgres',
			host: '127.0.0.1',
			port: 5432,
			username: 'postgres',
			password: 'demo-db-password',
			database: 'acme_prod',
			detected: true
		});
	}
	if (/^\/services\/[^/]+\/db\/query$/.test(apiPath) && method === 'POST') {
		let bodySql = '';
		try {
			const body = (await event.request.json()) as { sql?: string };
			bodySql = body?.sql ?? '';
		} catch {
			bodySql = '';
		}
		return json(runPreviewSql(bodySql));
	}
	if (apiPath === '/admin/redis/info') {
		return json([
			{ key: 'redis_version', value: '7.4.2' },
			{ key: 'connected_clients', value: '18' },
			{ key: 'used_memory_human', value: '44.21M' },
			{ key: 'uptime_in_days', value: '21' }
		]);
	}
	if (apiPath === '/admin/payments') {
		return json({
			items: [
				{ id: 'pay-1', org_id: 'org-1', org_name: 'Acme Cloud', stripe_payment_intent_id: 'pi_3Qa991x', amount: 4900, currency: 'usd', status: 'success', description: 'Harbor Pro Plan', created_at: daysAgo(11) },
				{ id: 'pay-3', org_id: 'org-2', org_name: 'Starlight Labs', stripe_payment_intent_id: 'pi_3Qa880z', amount: 19900, currency: 'usd', status: 'success', description: 'Fleet Scale Plan', created_at: daysAgo(5) }
			],
			total: 2
		});
	}
	if (apiPath === '/admin/version') {
		return json({
			current: 'v0.18.2',
			git_sha: '9f4a21c',
			build_date: daysAgo(3),
			update_available: true,
			latest: 'v0.19.0',
			remote_sha: 'c41d09e',
			release_url: 'https://github.com/shipyard-paas/shipyard/releases/tag/v0.19.0',
			changelog: [
				{
					version: 'v0.19.0',
					name: 'Harbor Expressive & Swarm Multi-Region',
					published_at: daysAgo(1),
					body: '<ul><li>Material 3 Expressive workspace and control-plane UI</li><li>Zero-downtime Swarm rolling updates and health checks</li></ul>',
					url: 'https://github.com/shipyard-paas/shipyard/releases/tag/v0.19.0'
				}
			]
		});
	}
	if (apiPath === '/admin/config') {
		return json({
			maintenance_mode: false,
			default_plan_id: 'plan-free',
			sandbox_idle_timeout_mins: 30,
			telemetry_enabled: true
		});
	}
	if (apiPath === '/admin/api-keys') {
		return json([
			{ id: 'key-1', name: 'CI Deploy Bot', key_prefix: 'sy_live_9a2c', scopes: ['deploy', 'read'], last_used_at: minsAgo(28), expires_at: daysAhead(90), created_at: daysAgo(30) },
			{ id: 'key-2', name: 'Terraform Provider', key_prefix: 'sy_live_3e71', scopes: ['write', 'read'], last_used_at: hoursAgo(12), expires_at: null, created_at: daysAgo(65) }
		]);
	}
	if (apiPath === '/admin/sandbox/preview-dns') {
		return json({
			preview_base_domain: 'preview.acme.cloud',
			owner_org_id: 'org-1',
			cloudflare_zone_id: 'zone-1',
			cloudflare_record_id: 'rec-wildcard-1',
			proxied: true
		});
	}

	// Safe generic fallback for preview mode only
	return json({});
}
