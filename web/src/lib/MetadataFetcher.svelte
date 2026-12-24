<script lang="ts">
	// 详情页里对这本书手动运行一个元数据功能。和 LRR 的插件一样只加标签，标题按控制台的设置决定
	// 换不换。写入后重新载入这一页，标签表和标题马上是新的。
	import { refreshAll } from '$app/navigation';
	import { ApiError, fetchMetadata, type FoundMetadata, type MetadataProvider } from '#lib/api.ts';

	let { archive }: { archive: number } = $props();

	let open = $state(false);
	let url = $state('');
	let running = $state<MetadataProvider | null>(null);
	let result = $state('');
	let error = $state('');

	const onlineProviders: [MetadataProvider, string][] = [
		['ehentai', 'E-Hentai'],
		['bangumi', 'Bangumi'],
		['anilist', 'AniList']
	];
	const localProviders: [MetadataProvider, string][] = [
		['filename', '文件名'],
		['comicinfo', 'ComicInfo']
	];
	const online: MetadataProvider[] = ['ehentai', 'bangumi', 'anilist'];

	function describe(found: FoundMetadata) {
		const parts = [`加了 ${found.tags.length} 个标签`];
		if (found.title) parts.push(`标题改为“${found.title}”`);
		if (found.summary) parts.push('写了简介');
		if (found.source_url) parts.push('记下了来源');
		return parts.join('，');
	}

	async function run(provider: MetadataProvider) {
		if (running) return;
		const target = archive;
		running = provider;
		result = '';
		error = '';
		try {
			const found = await fetchMetadata(target, provider, online.includes(provider) ? url.trim() : undefined);
			if (target !== archive) return;
			result = describe(found);
			await refreshAll();
		} catch (cause) {
			if (target === archive) error = cause instanceof ApiError ? cause.message : '网络错误';
		} finally {
			running = null;
		}
	}
</script>

<div class="fetcher">
	<button type="button" class="btn sm fetcher-toggle" aria-expanded={open} onclick={() => (open = !open)}
		>获取元数据</button
	>
	{#if open}
		<div class="panel surface-box">
			<label class="url-field">
				<span>E-Hentai 画廊、Bangumi 或 AniList 条目地址（可选，填了就不搜索，点下方对应在线来源）</span>
				<input
					class="input-box"
					type="url"
					bind:value={url}
					placeholder="https://exhentai.org/g/…/…/ 或 https://bgm.tv/subject/…"
					autocomplete="off"
				/>
			</label>
			<div class="provider-groups">
				<div class="provider-group">
					<span class="group-label">在线来源</span>
					<div class="buttons">
						{#each onlineProviders as [provider, label] (provider)}
							<button type="button" class="btn sm" disabled={running !== null} onclick={() => run(provider)}>
								{running === provider ? `${label}…` : label}
							</button>
						{/each}
					</div>
				</div>
				<div class="provider-group">
					<span class="group-label">本地提取</span>
					<div class="buttons">
						{#each localProviders as [provider, label] (provider)}
							<button type="button" class="btn sm" disabled={running !== null} onclick={() => run(provider)}>
								{running === provider ? `${label}…` : label}
							</button>
						{/each}
					</div>
				</div>
			</div>
			{#if result}<p class="result tight" role="status">{result}</p>{/if}
			{#if error}<p class="error tight" role="alert">{error}</p>{/if}
		</div>
	{/if}
</div>

<style>
	.fetcher-toggle {
		background: var(--surface);
	}

	.fetcher-toggle[aria-expanded='true'] {
		border-color: var(--accent);
	}

	.panel {
		display: grid;
		gap: 0.75rem;
		margin-top: 0.5rem;
		border: 1px solid var(--border);
	}

	.url-field {
		display: grid;
		gap: 0.3rem;
		color: var(--muted);
		font-size: var(--fs-xs);
	}

	.url-field input {
		font-size: var(--fs-sm);
	}

	.provider-groups {
		display: flex;
		flex-wrap: wrap;
		gap: 0.75rem 1.25rem;
	}

	.provider-group {
		display: grid;
		gap: 0.35rem;
	}

	.group-label {
		color: var(--muted);
		font-size: var(--fs-xs);
		font-weight: 600;
	}

	.buttons {
		display: flex;
		flex-wrap: wrap;
		gap: 0.45rem;
	}

	.buttons .btn {
		background: var(--raised);
	}

	.result,
	.error {
		font-size: var(--fs-xs);
	}
</style>
