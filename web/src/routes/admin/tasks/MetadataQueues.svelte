<script lang="ts">
	// 任务页的“元数据队列”卡片：每个在线来源排队、候选、完成和失败的本数，暂停时可以继续，可以清空队列。
	import { onMount } from 'svelte';
	import {
		clearMetadataQueue,
		metadataStatus,
		resumeMetadataQueue,
		type MetadataStatus,
		type OnlineProvider,
		type ProviderStatus
	} from '#lib/admin.ts';
	import { ApiError } from '#lib/api.ts';

	/** 队列在跑时多久刷新一次状态。 */
	const STATUS_INTERVAL_MS = 5000;

	const providers: [OnlineProvider, string][] = [
		['ehentai', 'E-Hentai'],
		['bangumi', 'Bangumi'],
		['anilist', 'AniList']
	];

	let status = $state<MetadataStatus | null>(null);
	let now = $state(Date.now());
	/** 最近一次刷新状态失败的原因；成功后清空。失败时仍显示上一次的状态，标明已过期。 */
	let statusError = $state('');
	let error = $state('');
	let busy = $state(false);
	let refreshSeq = 0;
	let refreshing = false;

	function describe(cause: unknown) {
		return cause instanceof ApiError ? cause.message : '网络错误';
	}

	function formatRemaining(targetMs: number, currentMs: number) {
		const secs = Math.max(1, Math.ceil((targetMs - currentMs) / 1000));
		if (secs < 60) return `${secs} 秒`;
		const mins = Math.ceil(secs / 60);
		if (mins < 60) return `${mins} 分钟`;
		const hours = Math.floor(mins / 60);
		const rem = mins % 60;
		return rem === 0 ? `${hours} 小时` : `${hours} 小时 ${rem} 分钟`;
	}

	function formatClock(targetMs: number) {
		return new Date(targetMs).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
	}

	async function refreshStatus(force = false) {
		if (!force && (refreshing || document.hidden)) return;
		const seq = ++refreshSeq;
		refreshing = true;
		now = Date.now();
		try {
			const next = await metadataStatus();
			if (seq !== refreshSeq) return;
			status = next;
			now = Date.now();
			statusError = '';
		} catch (cause) {
			if (seq !== refreshSeq) return;
			statusError = describe(cause);
		} finally {
			if (seq === refreshSeq) refreshing = false;
		}
	}

	onMount(() => {
		void refreshStatus(true);
		const timer = setInterval(() => void refreshStatus(false), STATUS_INTERVAL_MS);
		const onVisibility = () => {
			if (!document.hidden) void refreshStatus(true);
		};
		document.addEventListener('visibilitychange', onVisibility);
		return () => {
			clearInterval(timer);
			document.removeEventListener('visibilitychange', onVisibility);
			refreshSeq += 1;
		};
	});

	function queueState(queue: ProviderStatus): { label: string; cls: string } {
		if (queue.paused) return { label: '已暂停', cls: 'paused' };
		if (queue.current !== null) return { label: '运行中', cls: 'running' };
		if (queue.queued > 0 && queue.quota?.reset_at) return { label: '配额等待', cls: 'paused' };
		if (queue.queued > 0 && queue.cooldown_until && queue.cooldown_until > now) {
			return { label: '冷却中', cls: 'paused' };
		}
		if (queue.queued > 0) return { label: '排队中', cls: 'running' };
		return { label: '空闲', cls: '' };
	}

	async function resume(provider: OnlineProvider) {
		if (busy) return;
		busy = true;
		error = '';
		try {
			await resumeMetadataQueue(provider).catch((cause) => (error = describe(cause)));
			await refreshStatus(true);
		} finally {
			busy = false;
		}
	}

	async function clearQueue(provider: OnlineProvider, label: string) {
		if (busy || !confirm(`清空 ${label} 的队列？队列里的书不会再去查。`)) return;
		busy = true;
		error = '';
		try {
			await clearMetadataQueue(provider).catch((cause) => (error = describe(cause)));
			await refreshStatus(true);
		} finally {
			busy = false;
		}
	}
</script>

<section class="adm-card">
	<div class="adm-row"><h2>元数据队列</h2></div>
	{#if statusError}
		<p class="error" role="alert">
			读不到队列状态：{statusError}{status ? '。下面是上一次读到的，可能已经过期' : ''}
		</p>
	{/if}
	{#if error}<p class="error" role="alert">{error}</p>{/if}
	{#if status}
		{#each providers as [provider, label] (provider)}
			{@const queue = status.providers[provider]}
			{@const state = queueState(queue)}
			<div class="queue">
				<div class="adm-row">
					<span class="provider-head">
						<strong class="name">{label}</strong>
						<span class="adm-state {state.cls}">{state.label}</span>
					</span>
					{#if queue.paused || queue.queued > 0}
						<span class="adm-actions">
							{#if queue.paused}
								<button class="adm-button sm" disabled={busy} onclick={() => resume(provider)}>继续</button>
							{/if}
							{#if queue.queued > 0}
								<button
									class="adm-button danger sm"
									disabled={busy}
									onclick={() => clearQueue(provider, label)}>清空…</button
								>
							{/if}
						</span>
					{/if}
				</div>
				<span class="adm-label"
					>排队 {queue.queued} 本 · 候选 {queue.candidates} 条 · 本次启动后完成 {queue.done}、失败 {queue.failed}{#if queue.quota}{' · '}最近 {queue.quota.window_minutes} 分钟已查 {queue.quota.used}{#if queue.quota.limit > 0}/{queue.quota
								.limit}{/if} 本{#if queue.quota.limit === 0}（不限）{/if}{/if}</span
				>
				{#if queue.paused}
					<p class="error">已暂停：{queue.paused}</p>
				{:else if queue.current !== null}
					<p class="adm-note">正在查 <a href="/a/{queue.current}">#{queue.current}</a></p>
				{:else if queue.queued > 0 && queue.quota?.reset_at}
					<p class="adm-note">
						已达时间窗口配额上限，约 {formatRemaining(queue.quota.reset_at, now)} 后自动继续（{formatClock(
							queue.quota.reset_at
						)}）
					</p>
				{:else if queue.queued > 0 && queue.cooldown_until && queue.cooldown_until > now}
					<p class="adm-note">
						请求冷却中，约 {formatRemaining(queue.cooldown_until, now)} 后继续
					</p>
				{/if}
				{#if queue.last_error}
					<p class="adm-note">最近一次失败：{queue.last_error}</p>
				{/if}
			</div>
		{/each}
	{/if}
	<p class="adm-note footer-note">
		队列里的书不管自动运行开没开都会查。候选是“先放候选”时查到、等确认的结果，可通过 HTTP API 读取、改写后批准。来源的开关在设置的<a href="/admin/settings#metadata">“元数据来源”</a>里。
	</p>
</section>

<style>
	.queue {
		display: grid;
		gap: 0.25rem;
		padding-top: 0.55rem;
		border-top: 1px solid var(--border);
	}

	.provider-head {
		display: inline-flex;
		align-items: center;
		gap: 0.5rem;
	}

	.name {
		font-weight: 700;
	}

	.queue .adm-actions {
		margin-top: 0;
		padding-top: 0;
	}

	.queue p {
		margin: 0;
	}

	.footer-note {
		padding-top: 0.6rem;
		border-top: 1px solid var(--border);
	}
</style>
