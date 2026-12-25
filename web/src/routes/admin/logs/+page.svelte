<script lang="ts">
	import { untrack } from 'svelte';
	import { logs, type LogEntry, type LogLevel } from '#lib/admin.ts';
	import { clock } from '#lib/format.ts';
	import { appendLogs } from '#lib/logBuffer.ts';

	const INTERVAL = 3000;
	const levels: { key: LogLevel; label: string }[] = [
		{ key: 'info', label: '全部' },
		{ key: 'warn', label: '警告和错误' },
		{ key: 'error', label: '只看错误' }
	];

	let level = $state<LogLevel>('info');
	let follow = $state(true);
	let keyword = $state('');
	let entries = $state<LogEntry[]>([]);
	let error = $state<string | null>(null);
	/** 显示中的日志来自哪个服务端进程。 */
	let instance = 0;
	let requestSeq = 0;
	let inFlight = false;

	async function fetchNew(current: LogLevel, force = false) {
		if (!force && (inFlight || document.hidden)) return;
		const seq = ++requestSeq;
		inFlight = true;
		try {
			let response = await logs(current, entries.at(-1)?.seq ?? 0);
			if (seq !== requestSeq || current !== level) return;
			// 服务端重启过：旧游标比新进程的序号大，会把新日志全部滤掉，从头再取。
			if (instance !== 0 && response.started_at !== instance) {
				response = await logs(current, 0);
				if (seq !== requestSeq || current !== level) return;
				entries = [];
			}
			instance = response.started_at;
			entries = appendLogs(entries, response.entries);
			error = null;
		} catch (cause) {
			if (seq !== requestSeq || current !== level) return;
			error = cause instanceof Error ? cause.message : String(cause);
		} finally {
			if (seq === requestSeq) inFlight = false;
		}
	}

	// 切换级别时从头取；开着自动刷新时之后只取序号更大的新日志。这两个 effect 只依赖
	// level 和 follow：fetchNew 读写 entries，不 untrack 的话每次取到日志都会重新触发。
	$effect(() => {
		const current = level;
		untrack(() => {
			requestSeq += 1;
			inFlight = false;
			entries = [];
			error = null;
			void fetchNew(current, true);
		});
		return () => {
			requestSeq += 1;
		};
	});

	$effect(() => {
		if (!follow) return;
		const current = level;
		const timer = setInterval(() => void fetchNew(current, false), INTERVAL);
		const onVisibility = () => {
			if (!document.hidden) void fetchNew(current, true);
		};
		document.addEventListener('visibilitychange', onVisibility);
		return () => {
			clearInterval(timer);
			document.removeEventListener('visibilitychange', onVisibility);
		};
	});

	// 最新的在最上面，不用滚到底；支持客户端关键字筛选。
	let shown = $derived.by(() => {
		const needle = keyword.trim().toLowerCase();
		const reversed = [...entries].reverse();
		if (!needle) return reversed;
		return reversed.filter(
			(entry) =>
				entry.message.toLowerCase().includes(needle) ||
				entry.level.toLowerCase().includes(needle)
		);
	});
</script>

<div class="adm-head">
	<h1>日志</h1>
	<span class="adm-sub">进程内最近 1000 条，重启后清空</span>
</div>

<div class="adm-stack">
	<div class="toolbar">
		<div class="adm-tabs" role="group" aria-label="日志级别">
			{#each levels as item (item.key)}
				<button class="adm-tab" aria-pressed={level === item.key} onclick={() => (level = item.key)}>
					{item.label}
				</button>
			{/each}
		</div>
		<input
			type="search"
			class="adm-input filter-input"
			bind:value={keyword}
			placeholder="筛选关键字…"
			aria-label="筛选日志关键字"
			spellcheck="false"
		/>
		<label class="adm-check follow"><input type="checkbox" bind:checked={follow} />自动刷新</label>
		{#if !follow}
			<button class="adm-button sm" onclick={() => fetchNew(level, true)}>取新日志</button>
		{/if}
	</div>
	{#if error}<p class="error">加载失败：{error}</p>{/if}
	<div class="log adm-mono" role="log" aria-live="off">
		{#each shown as entry (entry.seq)}
			<div class="line" class:row-warn={entry.level === 'warn'} class:row-error={entry.level === 'error'}>
				<span class="time">{clock(entry.time)}</span>
				<span class="level {entry.level}">{entry.level.toUpperCase()}</span>
				<span class="message">{entry.message}</span>
			</div>
		{:else}
			<p class="adm-empty">
				{entries.length > 0 && keyword.trim() ? `没有匹配「${keyword.trim()}」的日志。` : '没有日志。'}
			</p>
		{/each}
	</div>
</div>

<style>
	.toolbar {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.6rem 0.9rem;
	}

	.filter-input {
		flex: 1 1 11rem;
		max-width: 18rem;
		min-height: 2.3rem;
		background: var(--surface);
	}

	.follow {
		margin-left: auto;
		color: var(--muted);
	}

	.log {
		padding: 0.45rem 0;
		border: 1px solid color-mix(in srgb, var(--border) 60%, transparent);
		border-radius: var(--r-md);
		background: var(--sunken);
		line-height: 1.5;
		overflow: hidden;
	}

	.line {
		display: grid;
		grid-template-columns: 5.5rem 3.5rem minmax(0, 1fr);
		gap: 0.6rem;
		padding: 0.2rem 1rem 0.2rem 0.85rem;
		border-left: 3px solid transparent;
	}

	.line.row-warn {
		background: color-mix(in srgb, var(--new) 10%, transparent);
		border-left-color: var(--new);
	}

	.line.row-error {
		background: color-mix(in srgb, var(--danger) 10%, transparent);
		border-left-color: var(--danger);
	}

	.time {
		color: var(--muted);
		white-space: nowrap;
	}

	.level {
		font-weight: 600;
		color: var(--muted);
	}

	.level.warn {
		color: var(--new);
	}

	.level.error {
		color: var(--danger);
	}

	.message {
		white-space: pre-wrap;
	}

	@media (max-width: 600px) {
		.filter-input {
			max-width: none;
			flex-basis: 100%;
		}

		.line {
			grid-template-columns: auto minmax(0, 1fr);
			row-gap: 0.1rem;
			padding: 0.4rem 0.85rem;
		}

		.message {
			grid-column: 1 / -1;
		}
	}
</style>
