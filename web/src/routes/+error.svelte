<script lang="ts">
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { navHistory } from '#lib/navHistory.ts';

	const is5xx = $derived(page.status >= 500);
	const message = $derived.by(() => {
		const raw = page.error?.message?.trim();
		if (page.status === 404) return !raw || raw === 'Not Found' ? '找不到这个页面' : raw;
		if (raw) return raw;
		return is5xx ? '服务器暂时无法处理这个请求' : '无法打开这个页面';
	});
	const hint = $derived.by(() => {
		if (page.status === 404) return '这本书或链接可能已被移动、合并或删除，可以返回书库继续浏览。';
		if (is5xx) return '请稍后刷新重试，或返回书库继续浏览。';
		return '可以返回书库，或退回上一页。';
	});

	function goBack() {
		if (navHistory.canGoBack()) history.back();
		else void goto('/', { replace: true });
	}
</script>

<svelte:head>
	<title>{page.status} · Shuku</title>
</svelte:head>

<main>
	<section class="card" aria-labelledby="error-heading">
		<div class="brand">
			<img class="mark" src="/icon-192.png" alt="" width="40" height="40" />
			<span class="wordmark">Shuku <span class="sep" aria-hidden="true">·</span> 书库</span>
		</div>
		<p class="code tabular" class:danger={is5xx}>{page.status}</p>
		<h1 id="error-heading">{message}</h1>
		<p class="hint">{hint}</p>
		<div class="actions">
			<a class="btn primary" href="/">返回书库</a>
			<button class="btn" type="button" onclick={goBack}>后退</button>
		</div>
	</section>
</main>

<style>
	main {
		display: grid;
		place-items: center;
		min-height: 100dvh;
		padding: 1rem;
	}

	.card {
		display: grid;
		gap: 0.9rem;
		width: min(26rem, 100%);
		padding: 1.5rem 1.75rem;
		border: 1px solid var(--border);
		border-radius: var(--r-md);
		background: var(--surface);
		box-shadow: var(--shadow-pop);
	}

	.brand {
		display: flex;
		align-items: center;
		gap: 0.75rem;
	}

	.mark {
		display: block;
		flex: none;
		width: 40px;
		height: 40px;
		border-radius: var(--r-md);
	}

	.wordmark {
		font-family: var(--font-serif);
		font-size: var(--fs-lg);
		font-weight: 600;
		letter-spacing: 0.02em;
	}

	.sep {
		margin-inline: 0;
		color: var(--muted);
		font-weight: 400;
	}

	.code {
		margin: 0.25rem 0 0;
		color: var(--faint);
		font-family: var(--font-mono);
		font-size: 3rem;
		font-weight: 600;
		line-height: 1;
	}

	.code.danger {
		color: var(--danger);
	}

	h1 {
		margin: 0;
		font-family: var(--font-serif);
		font-size: var(--fs-xl);
		font-weight: 600;
		line-height: 1.35;
	}

	.hint {
		margin: 0;
		color: var(--muted);
		font-size: var(--fs-sm);
		line-height: 1.65;
	}

	.actions {
		display: flex;
		flex-wrap: wrap;
		gap: 0.6rem;
		margin-top: 0.35rem;
	}

	.actions .btn.primary {
		font-weight: 600;
	}
</style>
